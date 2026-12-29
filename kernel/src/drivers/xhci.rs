//! The xHCI controller, a step at a time.
//!
//! This is the beginning of the USB path: the controller is reset, its
//! operational registers are read at their natural width, and every port
//! register set is walked and printed - including the empty ones, because on a
//! real machine the keyboard may be on a port this emulator leaves empty and
//! the line is what says where to look.
//!
//! Nothing here addresses a device or sets up a ring yet. The order is the
//! order the specification describes it in, and each step prints what it
//! found, so a failure on hardware says where it stopped.

use crate::boot::debug_print;

/// Operational registers, at CAPLENGTH past the start of the block.
const USBCMD: usize = 0x00;
const USBSTS: usize = 0x04;
/// Device notification control, which says which notifications the host wants.
const DNCTRL: usize = 0x14;
/// Device slot enables: the low byte is how many slots are enabled.
const CONFIG: usize = 0x38;
/// Port register sets: the first at 0x400, one every 0x10 after it.
const PORT_BASE: usize = 0x400;
const PORT_STRIDE: usize = 0x10;

/// USBCMD: the controller is running, and the host wants a reset.
const CMD_RUN: u32 = 1 << 0;
const CMD_RESET: u32 = 1 << 1;
/// USBSTS: the controller has stopped.
const STS_HALTED: u32 = 1 << 0;
/// PORTSC: a device is present, the port is enabled, its link state and speed.
const PORT_CONNECTED: u32 = 1 << 0;
const PORT_ENABLED: u32 = 1 << 1;
/// PORTSC bit 4: reset the port. Bit 21: the reset finished (write one to
/// clear).
const PORT_RESET: u32 = 1 << 4;
const PORT_CHANGE_RESET: u32 = 1 << 21;
/// The bits of PORTSC a driver may write. The status bits are read only, and
/// the change bits are write-one-to-clear, so they go back as zero.
const PORT_WRITE_KEEP: u32 = (0x7ff << 16) | (1 << 9) | (0xf << 5) | PORT_RESET;

/// Capability registers: where the doorbell array and the runtime register
/// set begin, both as offsets from the start of the block.
const DBOFF: usize = 0x14;
const RTSOFF: usize = 0x18;
/// Operational registers: the command ring, the device context array, and the
/// slot enables.
const CRCR: usize = 0x18;
const DCBAAP: usize = 0x30;
/// Runtime registers: interrupter 0, one every 0x20 bytes from RTSOFF.
const IMAN: usize = 0x20;
const ERSTSZ: usize = 0x28;
const ERSTBA: usize = 0x30;
const ERDP: usize = 0x38;
/// A TRB is sixteen bytes; a ring of sixteen of them is one page, which is all
/// this driver needs to ask the controller a question.
const TRBS: usize = 16;
const TRB_BYTES: usize = 16;
/// TRB types this driver uses: a command that asks for a device slot, and the
/// completion event that answers it.
const TRB_ENABLE_SLOT: u32 = 9;
const TRB_COMMAND_COMPLETION: u32 = 33;

/// A mapped register block. Every access is a volatile 32-bit access at the
/// register's own width: a device register read at the wrong width does not
/// fault, it returns a plausible zero.
struct Registers {
    base: *mut u8,
}

impl Registers {
    fn read(&self, offset: usize) -> u32 {
        // SAFETY: the block is mapped cache-disabled and no-execute, one page,
        // and every offset used here is inside it.
        unsafe { core::ptr::read_volatile(self.base.add(offset) as *const u32) }
    }

    fn write(&self, offset: usize, value: u32) {
        // SAFETY: as above.
        unsafe { core::ptr::write_volatile(self.base.add(offset) as *mut u32, value) }
    }

    /// A 64-bit register: an address, written in one go so the controller never
    /// sees half of one. Every 64-bit register this driver touches is 8-byte
    /// aligned, which the specification requires.
    fn write64(&self, offset: usize, value: u64) {
        // SAFETY: as above, and the offset is 8-byte aligned by construction.
        unsafe { core::ptr::write_volatile(self.base.add(offset) as *mut u64, value) }
    }
}

fn line(bytes: &[u8]) {
    // SAFETY: every caller passes a slice of ASCII it built itself.
    debug_print(unsafe { core::str::from_utf8_unchecked(bytes) });
}

/// A ring the controller reads and the CPU writes, and the memory it lives in.
///
/// The contract, written down before the code because it is the part that is
/// easy to get wrong: the command ring and the event ring are frames from the
/// kernel's own allocator, zeroed, physically consecutive. The controller is
/// given *physical* addresses and reads and writes that memory directly, so it
/// never goes through the CPU's caches. The CPU therefore writes a TRB through
/// the direct map and only then rings the doorbell, and reads an event only
/// after the controller has said there is one; the reads and writes here are
/// volatile and the doorbell write is the barrier that orders them, which is
/// what the specification requires and what Linux's xhci-ring does with its
/// read and write barriers.
struct Rings {
    command: usize,
    event: usize,
    erst: usize,
    contexts: usize,
    /// The TRB index the CPU will write next in the command ring.
    command_index: usize,
    /// The TRB index the CPU will read next in the event ring, and the cycle
    /// bit it expects: one until the ring wraps.
    event_index: usize,
    event_cycle: u32,
}

impl Rings {
    fn new() -> Option<Self> {
        Some(Self {
            command: crate::memory::user_frames_contiguous(1).ok()?,
            event: crate::memory::user_frames_contiguous(1).ok()?,
            erst: crate::memory::user_frames_contiguous(1).ok()?,
            contexts: crate::memory::user_frames_contiguous(1).ok()?,
            command_index: 0,
            event_index: 0,
            event_cycle: 1,
        })
    }

    /// Writes a TRB into the command ring and returns its physical address.
    fn push_command(&mut self, parameter: u64, status: u32, kind: u32) -> usize {
        let at = self.command + self.command_index * TRB_BYTES;
        let cycle = if (self.command_index / TRBS) % 2 == 0 { 1 } else { 0 };
        // SAFETY: the frame is the kernel's, zeroed, and the direct map reaches
        // it. The writes are volatile and ordered before the doorbell below.
        unsafe {
            let base = crate::memory::direct(at);
            core::ptr::write_volatile(base as *mut u64, parameter);
            core::ptr::write_volatile(base.add(8) as *mut u32, status);
            core::ptr::write_volatile(base.add(12) as *mut u32, (kind << 10) | cycle);
        }
        self.command_index += 1;
        at
    }

    /// Reads the next event TRB, if the controller has written one. Returns the
    /// control word and the status word.
    fn pop_event(&mut self) -> Option<(u32, u32)> {
        let at = self.event + self.event_index * TRB_BYTES;
        // SAFETY: as above; the cycle bit is what says the controller wrote it.
        let (status, control) = unsafe {
            let base = crate::memory::direct(at);
            (
                core::ptr::read_volatile(base.add(8) as *const u32),
                core::ptr::read_volatile(base.add(12) as *const u32),
            )
        };
        if control & 1 != self.event_cycle {
            return None;
        }
        self.event_index += 1;
        if self.event_index == TRBS {
            self.event_index = 0;
            self.event_cycle ^= 1;
        }
        Some((status, control))
    }
}

/// What the controller turned out to have, for the boot block.
pub struct Summary {
    pub ports: u32,
    pub devices: u32,
    pub enabled: u32,
}

/// Resets the controller, walks its ports and enables the ones with a device.
pub fn probe(bar: u64) -> Summary {
    let nothing = Summary {
        ports: 0,
        devices: 0,
        enabled: 0,
    };
    if bar == 0 {
        return nothing;
    }
    // Four pages: the capability and operational registers are in the first,
    // the runtime register set is at RTSOFF (0x1000 here) and the doorbell
    // array at DBOFF (0x2000). Mapping one page and then writing a doorbell is
    // a page fault at 0xffff900001001028, which is exactly what this did the
    // first time it ran.
    let window = match crate::memory::map_mmio(bar as usize, 4) {
        Ok(window) => window,
        Err(_) => {
            line(b"xhci: DEFECT, the register block could not be mapped\n");
            return nothing;
        }
    };
    let registers = Registers {
        base: window as *mut u8,
    };

    // The capability registers, again: the operational block starts at
    // CAPLENGTH, and the number of ports and slots comes from HCSPARAMS1.
    let first = registers.read(0x00);
    let caplength = (first & 0xff) as usize;
    let params1 = registers.read(0x04);
    let slots = (params1 & 0xff) as usize;
    let ports = ((params1 >> 24) & 0xff) as usize;

    // Stop the controller if the firmware left it running: a reset while it is
    // running is undefined, and the halted bit is how it says it has stopped.
    let mut polls = 0u32;
    if registers.read(caplength + USBCMD) & CMD_RUN != 0 {
        let command = registers.read(caplength + USBCMD) & !CMD_RUN;
        registers.write(caplength + USBCMD, command);
        while registers.read(caplength + USBSTS) & STS_HALTED == 0 && polls < 100_000 {
            polls += 1;
        }
    }

    // The reset itself, and the wait for the controller to clear the bit it
    // sets: it is done when it has cleared it, not when the write returns.
    registers.write(caplength + USBCMD, CMD_RESET);
    let mut reset_polls = 0u32;
    while registers.read(caplength + USBCMD) & CMD_RESET != 0 && reset_polls < 1_000_000 {
        reset_polls += 1;
    }
    let mut text = abi::fmt::Buf::new();
    text.push_str("xhci: reset after ")
        .push_u64(polls as u64)
        .push_str(" + ")
        .push_u64(reset_polls as u64)
        .push_str(" polls, ")
        .push_u64(slots as u64)
        .push_str(" slots, ")
        .push_u64(ports as u64)
        .push_str(" ports\n");
    line(text.as_str().as_bytes());

    // The notification control: ask for nothing yet, and say so by writing the
    // register rather than leaving whatever the firmware left in it.
    registers.write(caplength + DNCTRL, 0);
    // Slot enables wait for the device context array, which is the next step.
    registers.write(caplength + CONFIG, 0);

    // The extended capabilities, walked: the supported-protocol entries say
    // which port numbers are USB 2 and which are USB 3. Assuming the low
    // numbers are USB 2 because they read zero is a guess, and this driver
    // does not run on guesses about which port a keyboard is on.
    let hccparams1 = registers.read(0x10);
    if hccparams1 & (1 << 16) != 0 {
        let mut offset = ((hccparams1 >> 16) & 0xffff) as usize * 4;
        let mut guard = 0;
        while offset != 0 && guard < 16 {
            guard += 1;
            let header = registers.read(offset);
            let id = (header & 0xff) as u8;
            let next = ((header >> 8) & 0xff) as usize * 4;
            if id == 2 {
                // A supported-protocol entry: the port numbers it covers and
                // the protocol revision, 0x0200 for USB 2 and 0x0300 for USB 3.
                let ports_at = registers.read(offset + 8);
                let first = (ports_at & 0xff) as u64;
                let count = ((ports_at >> 8) & 0xff) as u64;
                let revision = registers.read(offset + 4) & 0xffff;
                let mut text = abi::fmt::Buf::new();
                text.push_str("xhci: usb ")
                    .push_u64((revision >> 8) as u64)
                    .push_str(" on ports ")
                    .push_u64(first)
                    .push_str(" to ")
                    .push_u64(first + count.saturating_sub(1))
                    .push_str("\n");
                line(text.as_str().as_bytes());
            }
            offset += next;
        }
    }

    // Reset every port that has a device and is not enabled. This is what
    // moves a port out of polling and into enabled, and it is the step before a
    // slot can be addressed. The reset is done when the port says so - the
    // change bit or the enabled bit - not when the write returns.
    let mut enabled_ports = 0u32;
    for index in 0..ports {
        let offset = caplength + PORT_BASE + index * PORT_STRIDE;
        let port = registers.read(offset);
        if port & PORT_CONNECTED == 0 || port & PORT_ENABLED != 0 {
            continue;
        }
        registers.write(offset, (port & PORT_WRITE_KEEP) | PORT_RESET);
        let mut polls = 0u32;
        let mut state = 0u32;
        while polls < 200_000 {
            state = registers.read(offset);
            if state & PORT_CHANGE_RESET != 0 || state & PORT_ENABLED != 0 {
                break;
            }
            polls += 1;
        }
        let mut text = abi::fmt::Buf::new();
        text.push_str("xhci: port ")
            .push_u64(index as u64 + 1)
            .push_str(" reset after ")
            .push_u64(polls as u64)
            .push_str(" polls, ");
        if state & PORT_ENABLED != 0 {
            text.push_str("enabled, speed ")
                .push_u64(((state >> 10) & 0xf) as u64);
        } else {
            text.push_str("not enabled, portsc ")
                .push_hex(state as u64);
        }
        text.push_str("\n");
        line(text.as_str().as_bytes());
        // Clear the change bit, or the next read thinks the port just changed.
        if state & PORT_CHANGE_RESET != 0 {
            registers.write(offset, (state & PORT_WRITE_KEEP) | PORT_CHANGE_RESET);
        }
    }

    let mut connected = 0u32;
    for index in 0..ports {
        // The port register sets live in the operational block, which begins
        // at CAPLENGTH - not at the start of the mapping. Reading them from
        // the start of the block returned other registers entirely, and a port
        // walk that reports a device on port 5 while the emulator has three on
        // ports 1 to 3 is a walk reading the wrong addresses.
        let offset = caplength + PORT_BASE + index * PORT_STRIDE;
        let port = registers.read(offset);
        let mut text = abi::fmt::Buf::new();
        text.push_str("xhci: port ")
            .push_u64(index as u64 + 1)
            .push_str(" ");
        if port & PORT_CONNECTED == 0 {
            text.push_str("empty");
        } else {
            connected += 1;
            text.push_str("device");
            if port & PORT_ENABLED != 0 {
                enabled_ports += 1;
                text.push_str(", enabled");
            }
            text.push_str(", speed ")
                .push_u64(((port >> 10) & 0xf) as u64)
                .push_str(", link ")
                .push_u64(((port >> 5) & 0xf) as u64);
        }
        text.push_str(", portsc ")
            .push_hex(port as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
    }
    let mut text = abi::fmt::Buf::new();
    text.push_str("xhci: ")
        .push_u64(connected as u64)
        .push_str(" of ")
        .push_u64(ports as u64)
        .push_str(" ports have a device\n");
    line(text.as_str().as_bytes());
    // The rings, and then one question: give me a device slot. This is the
    // first time the driver hands the controller memory, so the contract is
    // written at the top of `Rings` and the doorbell below is what makes the
    // write visible: a TRB written after the doorbell is a TRB the controller
    // never sees.
    if let Some(mut rings) = Rings::new() {
        let doorbell_array = (registers.read(DBOFF) & !3) as usize;
        let runtime = (registers.read(RTSOFF) & !0x1f) as usize;
        // SAFETY: both frames are the kernel's and zeroed; the direct map
        // reaches them.
        unsafe {
            let erst = crate::memory::direct(rings.erst);
            core::ptr::write_volatile(erst as *mut u64, rings.event as u64);
            core::ptr::write_volatile(erst.add(8) as *mut u16, TRBS as u16);
            core::ptr::write_volatile(erst.add(10) as *mut u16, 0);
        }
        // The command ring: its physical address with the ring cycle state
        // set, so the controller knows the first TRB is valid.
        registers.write64(caplength + CRCR, (rings.command as u64) | 1);
        registers.write64(caplength + DCBAAP, rings.contexts as u64);
        // One slot enabled: the array has room for every slot the controller
        // advertised, and this says how many the host will use.
        registers.write(caplength + CONFIG, 1);
        // Interrupter 0: one event ring segment, this one, and the dequeue
        // pointer at its start with the handler-busy bit clear.
        registers.write(runtime + ERSTSZ, 1);
        registers.write64(runtime + ERSTBA, rings.erst as u64);
        registers.write64(runtime + ERDP, rings.event as u64);
        registers.write(runtime + IMAN, 0);

        // The controller has to be running before it will look at a ring: the
        // reset left it halted, and a command written to the ring of a halted
        // controller is a command nobody reads. This is why the first attempt
        // sat for 500000 polls and got nothing.
        registers.write(caplength + USBCMD, CMD_RUN);
        let mut started = 0u32;
        while registers.read(caplength + USBSTS) & STS_HALTED != 0 && started < 100_000 {
            started += 1;
        }
        rings.push_command(0, 0, TRB_ENABLE_SLOT);
        // The barrier: every byte of that TRB is in memory before the doorbell
        // write tells the controller to look.
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        registers.write(doorbell_array, 0);

        let mut polls = 0u32;
        let mut completion = None;
        while polls < 500_000 {
            if let Some((status, control)) = rings.pop_event() {
                if (control >> 10) & 0x3f == TRB_COMMAND_COMPLETION {
                    completion = Some((status, control));
                    break;
                }
            }
            polls += 1;
        }
        let mut text = abi::fmt::Buf::new();
        text.push_str("xhci: running after ")
            .push_u64(started as u64)
            .push_str(" polls, command ring ")
            .push_hex(rings.command as u64)
            .push_str(", event ring ")
            .push_hex(rings.event as u64);
        match completion {
            Some((status, control)) => {
                text.push_str(", slot ")
                    .push_u64(((control >> 24) & 0xff) as u64)
                    .push_str(" after ")
                    .push_u64(polls as u64)
                    .push_str(" polls, code ")
                    .push_u64(((status >> 24) & 0xff) as u64);
            }
            None => {
                text.push_str(", no completion after ")
                    .push_u64(polls as u64)
                    .push_str(" polls");
            }
        }
        text.push_str("\n");
        line(text.as_str().as_bytes());
        // Acknowledge the event: the dequeue pointer moves past the TRB just
        // read, with the handler-busy bit set so the controller knows the
        // interrupt was handled.
        let next = rings.event + rings.event_index * TRB_BYTES;
        registers.write64(runtime + ERDP, (next as u64) | (1 << 3));
    } else {
        line(b"xhci: DEFECT, no memory for the rings\n");
    }

    Summary {
        ports: ports as u32,
        devices: connected,
        enabled: enabled_ports,
    }
}
