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
const TRB_ADDRESS_DEVICE: u32 = 11;
const TRB_CONFIGURE_ENDPOINT: u32 = 12;
const TRB_LINK: u32 = 6;
/// The highest event TRB type the controller posts (a No-Op event). A type
/// outside 1..=this is not an event, whatever its cycle bit says.
const TRB_NO_OP: u32 = 37;
/// The Device Context Index of endpoint one, IN: two times the endpoint number
/// plus one. This is the value a doorbell takes, not the slot number.
const DCI_OF_ENDPOINT_ONE_IN: u32 = 3;
const TRB_SETUP_STAGE: u32 = 2;
const TRB_DATA_STAGE: u32 = 3;
const TRB_STATUS_STAGE: u32 = 4;
const TRB_COMMAND_COMPLETION: u32 = 33;
const TRB_TRANSFER_EVENT: u32 = 32;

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
    /// The window's own address, for the places that keep a pointer to a
    /// register rather than an offset: a stored offset used as an address is a
    /// write to the bottom of memory, which is what a page fault at 0x2004 is.
    fn window(&self) -> usize {
        self.base as usize
    }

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
    /// The size of one context, which the controller declares and this driver
    /// no longer assumes: every context offset is a multiple of it.
    context: usize,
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
    /// Where the endpoint zero transfer ring has got to. The controller keeps
    /// its own dequeue pointer into that ring and advances it as it consumes
    /// TRBs, so the CPU has to keep writing at the next index rather than
    /// starting again at the front: a TRB written behind the controller's
    /// pointer is a TRB nobody reads, which is why the second transfer of this
    /// driver sat there forever.
    transfer_index: usize,
    transfer_cycle: u32,
}

impl Rings {
    fn new(context: usize) -> Option<Self> {
        Some(Self {
            context,
            command: crate::memory::user_frames_contiguous(1).ok()?,
            event: crate::memory::user_frames_contiguous(1).ok()?,
            erst: crate::memory::user_frames_contiguous(1).ok()?,
            contexts: crate::memory::user_frames_contiguous(1).ok()?,
            command_index: 0,
            event_index: 0,
            event_cycle: 1,
            transfer_index: 0,
            transfer_cycle: 1,
        })
    }

    /// Writes a command TRB into the command ring, for `slot` (zero for a
    /// command about the controller rather than a device).
    fn push_command_for(&mut self, parameter: u64, status: u32, kind: u32, slot: u32) -> usize {
        let at = self.command + self.command_index * TRB_BYTES;
        let cycle = if (self.command_index / TRBS) % 2 == 0 { 1 } else { 0 };
        // SAFETY: the frame is the kernel's, zeroed, and the direct map reaches
        // it. The writes are volatile and ordered before the doorbell.
        unsafe {
            let base = crate::memory::direct(at);
            core::ptr::write_volatile(base as *mut u64, parameter);
            core::ptr::write_volatile(base.add(8) as *mut u32, status);
            core::ptr::write_volatile(
                base.add(12) as *mut u32,
                (kind << 10) | (slot << 24) | cycle,
            );
        }
        self.command_index += 1;
        at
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
        // A caller of the ring's one reader, not a second reader: the position
        // in the ring lives in `EVENT_RING` and nowhere else. Anything the
        // keyboard's poll took and did not want is handed back first, so a
        // command completion is never lost to a consumer that was only looking
        // for a report.
        if let Some(event) = take_pending() {
            return Some(event);
        }
        next_event()
    }
}

/// Events the poll read out of the ring but does not own: a command completion
/// belongs to whoever is waiting for it, and the ring has one position, so the
/// poll has to put back what it takes.
const PENDING: usize = 8;
static mut PENDING_EVENTS: [Option<(u32, u32)>; PENDING] = [None; PENDING];

fn stash_pending(event: (u32, u32)) -> bool {
    // SAFETY: single core; the poll and the frame loop never run at once.
    unsafe {
        let queue = &mut *core::ptr::addr_of_mut!(PENDING_EVENTS);
        for slot in queue.iter_mut() {
            if slot.is_none() {
                *slot = Some(event);
                return true;
            }
        }
    }
    false
}

fn take_pending() -> Option<(u32, u32)> {
    // SAFETY: as above.
    unsafe {
        let queue = &mut *core::ptr::addr_of_mut!(PENDING_EVENTS);
        for slot in queue.iter_mut() {
            if let Some(event) = slot.take() {
                return Some(event);
            }
        }
    }
    None
}


/// What the disk driver has actually carried, counted rather than described: one
/// number per transfer it completed and per byte it moved, in each direction. A
/// claim about a storage path is a claim about how many transfers it survived.
static TRANSFERS: ::core::sync::atomic::AtomicU64 = ::core::sync::atomic::AtomicU64::new(0);
static BYTES_IN: ::core::sync::atomic::AtomicU64 = ::core::sync::atomic::AtomicU64::new(0);
static BYTES_OUT: ::core::sync::atomic::AtomicU64 = ::core::sync::atomic::AtomicU64::new(0);

/// The counts so far, as (transfers, bytes in, bytes out).
pub fn transfer_counts() -> (u64, u64, u64) {
    use ::core::sync::atomic::Ordering::Relaxed;
    (
        TRANSFERS.load(Relaxed),
        BYTES_IN.load(Relaxed),
        BYTES_OUT.load(Relaxed),
    )
}

/// Where the driver is in the event ring, kept in one place.
///
/// The controller writes into one event ring and every endpoint's completion
/// arrives in it: the keyboard's reports, the disk's transfers, command
/// completions. Two readers each holding their own index and cycle state is two
/// readers who each believe they moved the ring, and after the first time they
/// disagree the ring is read from a position the controller never wrote - which
/// is how this driver came to consume 501 events out of a sixteen-TRB ring and
/// report a device that had gone quiet. Linux has one consumer for the same
/// reason: `xhci_irq()` walks the ring once and hands each event to the code that
/// wants it. This is that, without the interrupt: one position, one dequeue
/// pointer, one reader at a time.
struct EventRing {
    base: usize,
    position: ring::EventRing,
    erdp: usize,
}

static mut EVENT_RING: Option<EventRing> = None;

/// The next event the controller has written, or nothing if it has written none.
/// The position moves past the event before it is handed back, so the same event
/// is never read twice, whichever caller asks.
///
/// The rule for what counts as an event - the cycle bit, and the type that a
/// written TRB always has and a zeroed one never does - lives in the `ring`
/// crate, where the host tests can drive it against a ring of numbers. This
/// function is only the memory: read a control word, read a status word, move
/// the controller's dequeue pointer.
fn next_event() -> Option<(u32, u32)> {
    // SAFETY: single core, and the handler and the frame loop never run at once.
    unsafe {
        let shared = (*core::ptr::addr_of_mut!(EVENT_RING)).as_mut()?;
        let base = shared.base;
        let erdp = shared.erdp;
        let found = shared.position.next(|index| {
            let at = base + index * TRB_BYTES;
            // SAFETY: the event ring is a frame the kernel owns, reached through
            // the direct map.
            core::ptr::read_volatile(crate::memory::direct(at + 12) as *const u32)
        })?;
        let at = base + found * TRB_BYTES;
        // SAFETY: as above.
        let (status, control) = (
            core::ptr::read_volatile(crate::memory::direct(at + 8) as *const u32),
            core::ptr::read_volatile(crate::memory::direct(at + 12) as *const u32),
        );
        // The dequeue pointer moves past what was read, as a plain address. The
        // specification says bit 3 of this register is the event handler busy
        // bit, write-one-to-clear, and Linux's xhci_update_erst_dequeue() sets
        // it on every write. This controller does not: with the bit set it takes
        // the value as an address and writes its next event eight bytes into the
        // TRB, which is how the driver came to read zeroed TRBs as events. The
        // address is what both agree on, so the address is what is written.
        let next = (base + shared.position.index() * TRB_BYTES) as u64;
        core::ptr::write_volatile(erdp as *mut u64, next);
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
    // Bit 3 says whether the ports are switched on by software. A machine whose
    // firmware left them off reads every port as empty until this driver writes
    // the power bit, and an empty port is not a fault - it is a port nobody has
    // powered yet.
    let port_power_control = params1 & (1 << 3) != 0;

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
    // What the controller says about its own layout, read before a slot is
    // asked for. This driver lays out 32-byte contexts and sets up no scratchpad
    // buffers; a controller that declares otherwise would be driven into memory
    // it does not own and would answer with a parameter error that says nothing
    // about why. So the declaration is printed on every boot, and a controller
    // that declares something else is not driven at all until this code can lay
    // it out - a refusal that names the register is worth more than a fault that
    // does not.
    let context = usb::controller::context_bytes(hccparams1);
    let scratchpads = usb::controller::scratchpad_count(registers.read(0x08));
    let mut text = abi::fmt::Buf::new();
    text.push_str("xhci: contexts ")
        .push_u64(context as u64)
        .push_str(" bytes each, scratchpad buffers ")
        .push_u64(scratchpads as u64)
        .push_str(", scratchpad array ")
        .push_u64(usb::controller::scratchpad_array_bytes(scratchpads) as u64)
        .push_str(" bytes\n");
    line(text.as_str().as_bytes());
    // A refusal says what the controller declared as well as what this driver
    // does, because on a machine nobody here can boot the two readings a person
    // needs to tell apart are "refused, and here is the register value that did
    // it" and "never got that far".
    // Both are laid out now, so there is nothing to refuse here; what is left
    // is to say which layout this boot is using, because the two sizes put every
    // context at a different offset and a log that does not say which one is in
    // use cannot be compared with the specification.
    let mut text = abi::fmt::Buf::new();
    text.push_str("xhci: laying out ")
        .push_u64(context as u64)
        .push_str("-byte contexts, endpoint one in at ")
        .push_u64(usb::controller::endpoint_context(context, 3) as u64)
        .push_str(", scratchpad buffers ")
        .push_u64(scratchpads as u64)
        .push_str("\n");
    line(text.as_str().as_bytes());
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

    // Power, before anything is read as a fault: a port with no power has no
    // device whatever its connect bit says, and on a real machine the firmware
    // often leaves the ports off. The wait is bounded in milliseconds and says
    // what it saw, so a port that never comes up is evidence rather than a
    // silence.
    if port_power_control {
        for index in 0..ports {
            let offset = caplength + PORT_BASE + index * PORT_STRIDE;
            let port = registers.read(offset);
            if port & usb::controller::PP != 0 {
                continue;
            }
            registers.write(offset, usb::controller::power_on(port));
            let started = crate::machine::millis();
            let mut state = registers.read(offset);
            while state & usb::controller::PP == 0
                && crate::machine::millis().saturating_sub(started) < 100
            {
                state = registers.read(offset);
            }
            let mut text = abi::fmt::Buf::new();
            text.push_str("xhci: port ")
                .push_u64(index as u64 + 1)
                .push_str(" powered after ")
                .push_u64(crate::machine::millis().saturating_sub(started))
                .push_str(" ms, portsc 0x")
                .push_hex(state as u64)
                .push_str("\n");
            line(text.as_str().as_bytes());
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
        registers.write(offset, usb::controller::write_value(port, PORT_RESET));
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
            registers.write(offset, usb::controller::write_value(state, PORT_CHANGE_RESET));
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
        // Acknowledged after it is printed, never before: the change bits are
        // what the log is evidence of.
        registers.write(offset, usb::controller::clear_changes(port));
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
    if let Some(mut rings) = Rings::new(context) {
        let doorbell_array = (registers.read(DBOFF) & !3) as usize;
        let runtime = (registers.read(RTSOFF) & !0x1f) as usize;
        // The event ring's one owner, set before the first command can produce
        // an event, so nothing that arrives later is read from a position two
        // callers disagree about.
        // SAFETY: written once, before any event can arrive.
        unsafe {
            EVENT_RING = Some(EventRing {
                base: rings.event,
                position: ring::EventRing::new(rings.event_index, rings.event_cycle, TRBS),
                erdp: registers.window() + runtime + ERDP,
            });
        }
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
        // The scratchpad buffers, if the controller wants any: an array of
        // one address per buffer, page-aligned, whose address goes in the
        // device context array's entry zero. A controller that asks for them
        // and is handed none faults on its first command, and the fault reads
        // as a parameter error from a controller that is working.
        if scratchpads > 0 {
            let bytes = usb::controller::scratchpad_array_bytes(scratchpads);
            let pages = (bytes + 4095) / 4096;
            let array = match crate::memory::user_frames_contiguous(pages) {
                Ok(array) => array,
                Err(_) => {
                    line(b"xhci: DEFECT, no memory for the scratchpad array\n");
                    return nothing;
                }
            };
            for index in 0..scratchpads as usize {
                let buffer = match crate::memory::user_frames_contiguous(1) {
                    Ok(buffer) => buffer,
                    Err(_) => {
                        line(b"xhci: DEFECT, no memory for a scratchpad buffer\n");
                        return nothing;
                    }
                };
                write64(array, index * 8, buffer as u64);
            }
            write64(rings.contexts, 0, array as u64);
            let mut text = abi::fmt::Buf::new();
            text.push_str("xhci: ")
                .push_u64(scratchpads as u64)
                .push_str(" scratchpad buffers set up, array at 0x")
                .push_hex(array as u64)
                .push_str("\n");
            line(text.as_str().as_bytes());
        }
        registers.write64(caplength + DCBAAP, rings.contexts as u64);
        // How many slots the host will use. Two, not one: a machine with a stick
        // and a keyboard needs a device slot for each, and a slot count of one
        // makes the second ENABLE_SLOT a command the controller refuses.
        let wanted = if slots < 2 { slots } else { 2 };
        registers.write(caplength + CONFIG, wanted as u32);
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
        let mut granted = 0u32;
        match completion {
            Some((status, control)) => {
                granted = ((control >> 24) & 0xff) as u32;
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
        // ERDP with the event handler busy bit *clear*: clearing it is how
        // software says it has finished with the events and is ready for more.
        // Writing the bit set says the opposite, and the controller then stops
        // posting - which is what it did, after the first command's completion.
        let next = rings.event + rings.event_index * TRB_BYTES;
        registers.write64(runtime + ERDP, next as u64);

        // The rings above are the controller's rings - it is reading them. A
        // second set of frames would be a second set of rings nobody reads,
        // which is what the first version of this did: it built new ones for
        // the device work and waited half a million polls for an event from a
        // ring the controller had never been told about.
        // The disk first, and the keyboard after it: the keyboard's poll keeps
        // its own copy of where the event ring is, so anything that reads events
        // after the keyboard is armed leaves the keyboard reading a position
        // that has already gone by.
        let disk_port = probe_storage(
            &registers,
            caplength,
            doorbell_array,
            runtime,
            &mut rings,
            ports as u32,
        );
        if let Some((port, speed)) = first_hid_port(&registers, caplength, ports as u32, disk_port) {
            match address_device(&registers, caplength, doorbell_array, &mut rings, port, speed, granted) {
                Some(slot) => describe_device(&registers, caplength, doorbell_array, &mut rings, slot, port),
                None => line(b"xhci: DEFECT, the device would not take an address\n"),
            }
        }
    } else {
        line(b"xhci: DEFECT, no memory for the rings\n");
    }

    Summary {
        ports: ports as u32,
        devices: connected,
        enabled: enabled_ports,
    }
}

/// The first enabled port that is not the mass storage.
///
/// The speed is not part of the question. The earlier version of this asked for
/// `speed == 3`, high speed, on the reasoning that the keyboard and the mouse
/// were the high-speed devices and the stick was the SuperSpeed one. A keyboard
/// is a full-speed device on almost every machine ever built, and a mouse is
/// full speed too, so the driver sat behind a filter that could only ever find
/// the device it had already found. A HID device is a HID device at any speed,
/// and what it is is decided by its interface descriptor, which is read after it
/// has an address.
fn first_hid_port(
    registers: &Registers,
    caplength: usize,
    ports: u32,
    taken: Option<u32>,
) -> Option<(u32, u32)> {
    for index in 0..ports {
        let port = registers.read(caplength + PORT_BASE + index as usize * PORT_STRIDE);
        let speed = (port >> 10) & 0xf;
        if port & PORT_CONNECTED != 0 && port & PORT_ENABLED != 0 && taken != Some(index + 1) {
            let mut text = abi::fmt::Buf::new();
            text.push_str("usb: port ")
                .push_u64(index as u64 + 1)
                .push_str(" is a candidate at speed ")
                .push_u64(speed as u64)
                .push_str("\n");
            line(text.as_str().as_bytes());
            return Some((index + 1, speed));
        }
    }
    None
}

/// The frames a device needs: its context, the input context that describes
/// it, and the transfer ring its endpoint zero will use.
struct Device {
    context: usize,
    input: usize,
    transfer: usize,
    buffer: usize,
}

fn write32(physical: usize, offset: usize, value: u32) {
    // SAFETY: the frame is the kernel's, zeroed, and the direct map reaches it.
    unsafe { core::ptr::write_volatile(crate::memory::direct(physical + offset) as *mut u32, value) }
}

fn set_byte(physical: usize, offset: usize, value: u8) {
    // SAFETY: the frame is the kernel's and the direct map reaches it.
    unsafe { core::ptr::write_volatile(crate::memory::direct(physical + offset) as *mut u8, value) }
}

/// The bytes a device sent, sixteen to a line in hex. Printed rather than kept,
/// because a walk over descriptors that goes wrong is a walk over bytes nobody
/// has looked at.
fn dump_hex(label: &str, physical: usize, length: usize) {
    line(label.as_bytes());
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut at = 0usize;
    while at < length {
        let mut row = [b' '; 16 * 3];
        let mut used = 0usize;
        let mut index = 0usize;
        while index < 16 && at + index < length {
            let byte = get_byte(physical, at + index);
            row[used] = DIGITS[(byte >> 4) as usize];
            row[used + 1] = DIGITS[(byte & 0xf) as usize];
            used += 3;
            index += 1;
        }
        line(&row[..used]);
        at += 16;
    }
}

/// The largest configuration descriptor set this driver will read. A stick's
/// is a few dozen bytes; the bound is a stick that lies, not a device this
/// driver means to support.
const CONFIGURATION_BYTES: usize = 512;

fn walk_reason(reason: usb::Walk) -> &'static str {
    match reason {
        usb::Walk::TooShort => "fewer bytes than the descriptor's own header",
        usb::Walk::NotThatKind => "the bytes are not a configuration descriptor",
        usb::Walk::Truncated => "it says it is longer than the bytes that arrived",
        usb::Walk::BadLength(_) => "a length field points past the end of it",
    }
}

fn get_byte(physical: usize, offset: usize) -> u8 {
    // SAFETY: as above.
    unsafe { core::ptr::read_volatile(crate::memory::direct(physical + offset) as *const u8) }
}

fn write64(physical: usize, offset: usize, value: u64) {
    // SAFETY: as above; every offset used here is 8-byte aligned.
    unsafe { core::ptr::write_volatile(crate::memory::direct(physical + offset) as *mut u64, value) }
}

/// Addresses the device on `port`, and returns the slot it was given.
fn address_device(
    registers: &Registers,
    caplength: usize,
    doorbell_array: usize,
    rings: &mut Rings,
    port: u32,
    speed: u32,
    slot: u32,
) -> Option<u32> {
    let device = Device {
        context: crate::memory::user_frames_contiguous(1).ok()?,
        input: crate::memory::user_frames_contiguous(1).ok()?,
        transfer: crate::memory::user_frames_contiguous(1).ok()?,
        buffer: crate::memory::user_frames_contiguous(1).ok()?,
    };
    // The transfer ring is this device's, so its position starts at the front.
    // The index is kept on `Rings` because the ring is read through it, but the
    // ring it names belongs to one device: a second device addressed after the
    // first began its descriptor reads at whatever index the first had reached,
    // which is a transfer the controller never reads.
    rings.transfer_index = 0;
    rings.transfer_cycle = 1;
    // The slot's context pointer goes into the array the controller already
    // has; the array entry is one 64-bit address per slot, at the slot's own
    // index. Writing every device's pointer at entry one worked while there was
    // one device and the slot it was given happened to be one; the second device
    // gets a different slot, and its entry has to be its own.
    write64(rings.contexts, slot as usize * 8, device.context as u64);

    // The input context: what to add (slot and endpoint zero), then the slot
    // context and the endpoint context themselves.
    let slot_at = usb::controller::context_at(rings.context, 1);
    let zero_at = usb::controller::context_at(rings.context, 2);
    write32(device.input, 4, 0b11);
    // Slot context: one context entry, this speed, this root hub port.
    write32(device.input, slot_at, (1 << 27) | (speed << 20));
    write32(device.input, slot_at + 4, port << 16);
    // Endpoint zero: control, 64-byte packets, three retries, dequeue pointer
    // at the start of the transfer ring with the cycle state set.
    write32(device.input, zero_at, 64 << 16);
    write32(device.input, zero_at + 4, (3 << 1) | (4 << 3));
    write64(device.input, zero_at + 8, (device.transfer as u64) | 1);
    write32(device.input, zero_at + 16, 8);

    // The slot the controller gave us goes in the command's slot field: an
    // Address Device with slot zero is a command about no device, and the
    // controller answers TRB Error, which is what this did first.
    // The slot goes in its own field of the command: `kind` is shifted into
    // the type field, so folding the slot into `kind` produced a control word
    // that was neither the type nor the slot, and the controller answered TRB
    // Error for the second time in this file for exactly that reason.
    rings.push_command_for(device.input as u64, 0, TRB_ADDRESS_DEVICE, slot);
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    registers.write(doorbell_array, 0);
    let mut polls = 0u32;
    while polls < 500_000 {
        if let Some((status, control)) = rings.pop_event() {
            if (control >> 10) & 0x3f == TRB_COMMAND_COMPLETION {
                let code = (status >> 24) & 0xff;
                let slot = (control >> 24) & 0xff;
                let mut text = abi::fmt::Buf::new();
                text.push_str("xhci: address device on port ")
                    .push_u64(port as u64)
                    .push_str(", slot ")
                    .push_u64(slot as u64)
                    .push_str(", code ")
                    .push_u64(code as u64)
                    .push_str("\n");
                line(text.as_str().as_bytes());
                if code == 1 {
                    // Keep the frames alive: the controller is using them.
                    core::mem::forget(device);
                    return Some(slot);
                }
                return None;
            }
        }
        polls += 1;
    }
    None
}

/// One control transfer on endpoint zero: a setup stage, a data stage the
/// device writes into, and a status stage that ends it. Returns true when the
/// controller says the transfer completed.
///
/// `request` is the eight bytes of the setup packet, packed the way the TRB
/// wants them: request type, request, value, index, length. Packing the length
/// into the wrong half asks the device for nothing, and a device asked for
/// nothing answers correctly and immediately with nothing.
fn control_in(
    registers: &Registers,
    doorbell_array: usize,
    rings: &mut Rings,
    slot: u32,
    transfer: usize,
    buffer: usize,
    length: usize,
    request: u64,
) -> bool {
    crate::memory::flush_lines(buffer, 4096);
    let mut index = rings.transfer_index;
    let mut cycle = rings.transfer_cycle;
    let mut push = |parameter: u64, status: u32, control: u32| {
        let at = transfer + index * TRB_BYTES;
        write64(at, 0, parameter);
        write32(at, 8, status);
        write32(at, 12, control | cycle);
        index += 1;
        if index == TRBS {
            index = 0;
            cycle ^= 1;
        }
    };
    push(request, 8, (TRB_SETUP_STAGE << 10) | (1 << 6));
    push(buffer as u64, length as u32, (TRB_DATA_STAGE << 10) | (1 << 16));
    // A control IN transfer's status stage goes the other way: direction zero.
    push(0, 0, (TRB_STATUS_STAGE << 10) | (1 << 5));
    rings.transfer_index = index;
    rings.transfer_cycle = cycle;
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    // Doorbell for this slot, endpoint one: endpoint zero is target one.
    registers.write(doorbell_array + 4 * slot as usize, 1);

    // The wait is bounded in milliseconds, not in iterations: a count of polls
    // says something different on every machine, and a controller that never
    // completes looks exactly like one that completed with a success code until
    // something says otherwise. The line printed when the wait runs out carries
    // the ring's own position, so a dead end is evidence.
    let started = crate::machine::millis();
    let mut polls = 0u32;
    loop {
        if let Some((status, control)) = rings.pop_event() {
            let event = usb::event::decode(status, control);
            if event.kind == usb::event::TRANSFER {
                let mut text = abi::fmt::Buf::new();
                text.push_str("xhci: transfer event, code ")
                    .push_u64(event.code as u64)
                    .push_str(" (")
                    .push_str(usb::event::code_name(event.code))
                    .push_str("), ")
                    .push_u64(event.remaining as u64)
                    .push_str(" bytes left\n");
                line(text.as_str().as_bytes());
                return event.succeeded();
            }
        }
        polls += 1;
        if crate::machine::millis().saturating_sub(started) > 500 {
            let mut text = abi::fmt::Buf::new();
            text.push_str("xhci: DEFECT, no completion after ")
                .push_u64(crate::machine::millis().saturating_sub(started))
                .push_str(" ms and ")
                .push_u64(polls as u64)
                .push_str(" polls, event ring at 0x")
                .push_hex(rings.event as u64)
                .push_str(" head ")
                .push_u64(rings.event_index as u64)
                .push_str(" cycle ")
                .push_u64(rings.event_cycle as u64)
                .push_str(", transfer trb ")
                .push_u64(rings.transfer_index as u64)
                .push_str("\n");
            line(text.as_str().as_bytes());
            return false;
        }
    }
}

/// A control transfer with no data stage: a setup packet and a status stage
/// going the other way. This is the shape of every request that only tells the
/// device something.
fn control_out(
    registers: &Registers,
    doorbell_array: usize,
    rings: &mut Rings,
    slot: u32,
    transfer: usize,
    request: u64,
) -> bool {
    let mut index = rings.transfer_index;
    let mut cycle = rings.transfer_cycle;
    let mut push = |parameter: u64, status: u32, control: u32| {
        let at = transfer + index * TRB_BYTES;
        write64(at, 0, parameter);
        write32(at, 8, status);
        write32(at, 12, control | cycle);
        index += 1;
        if index == TRBS {
            index = 0;
            cycle ^= 1;
        }
    };
    push(request, 8, (TRB_SETUP_STAGE << 10) | (1 << 6));
    push(0, 0, (TRB_STATUS_STAGE << 10) | (1 << 5) | (1 << 16));
    rings.transfer_index = index;
    rings.transfer_cycle = cycle;
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    registers.write(doorbell_array + 4 * slot as usize, 1);
    let mut polls = 0u32;
    while polls < 1_000_000 {
        if let Some((status, control)) = rings.pop_event() {
            if (control >> 10) & 0x3f == TRB_TRANSFER_EVENT {
                return ((status >> 24) & 0xff) == 1;
            }
        }
        polls += 1;
    }
    false
}

/// Reads a block of bytes from the device into a frame, through a window the
/// CPU cannot cache, and returns how many were read.
fn read_into(buffer: usize, length: usize) -> usize {
    match crate::memory::map_mmio(buffer, 1) {
        Ok(window) => {
            for offset in 0..length.min(4096) {
                // SAFETY: the window maps the buffer's frame with the cache
                // off, so this reads what the device put in memory.
                let byte = unsafe { core::ptr::read_volatile((window + offset) as *const u8) };
                // The buffer itself is written back through the direct map so
                // the caller can walk it like any other slice of memory.
                unsafe { core::ptr::write_volatile(crate::memory::direct(buffer + offset), byte) };
            }
            length.min(4096)
        }
        Err(_) => 0,
    }
}


/// The device's own identity, read from its device descriptor and printed.
///
/// This is the claim "a device was discovered on this port": the vendor and
/// product ids the device reports, the USB version it speaks, and the class it
/// claims for itself. Whether it is a disk is a different claim, made later from
/// the interface descriptor and then from READ CAPACITY, and the log says which
/// is which. Nothing here is invented: every number is read from the device.
///
/// The descriptor is read on the device's own endpoint-zero ring at whatever
/// position that ring is at, and this function configures nothing - the earlier
/// attempt to reuse the keyboard's describe_device() from this path set the
/// configuration a second time and the next control transfer failed.
fn print_identity(
    registers: &Registers,
    doorbell_array: usize,
    rings: &mut Rings,
    slot: u32,
    port: u32,
    transfer: usize,
) {
    let buffer = match crate::memory::user_frames_contiguous(1) {
        Ok(buffer) => buffer,
        Err(_) => {
            line(b"usb: DEFECT, no memory to read a device descriptor\n");
            return;
        }
    };
    // GET_DESCRIPTOR(device, 0, 18): request type 0x80, request 6, value 0x0100,
    // index 0, length 18.
    let request = 0x80u64 | (6 << 8) | (0x0100 << 16) | (18u64 << 48);
    if !control_in(registers, doorbell_array, rings, slot, transfer, buffer, 18, request) {
        line(b"usb: identity: the device descriptor did not come back\n");
        return;
    }
    read_into(buffer, 18);
    let mut bytes = [0u8; 18];
    for (offset, byte) in bytes.iter_mut().enumerate() {
        *byte = crate::memory::read_word(buffer + offset) as u8;
    }
    let vendor = (bytes[9] as u64) << 8 | bytes[8] as u64;
    let product = (bytes[11] as u64) << 8 | bytes[10] as u64;
    let usb = (bytes[3] as u64) << 8 | bytes[2] as u64;
    let mut text = abi::fmt::Buf::new();
    text.push_str("usb: device discovered on port ")
        .push_u64(port as u64)
        .push_str(", slot ")
        .push_u64(slot as u64)
        .push_str(", vendor ")
        .push_hex(vendor)
        .push_str(", product ")
        .push_hex(product)
        .push_str(", usb ")
        .push_u64(usb >> 8)
        .push_str(".")
        .push_u64(usb & 0xff)
        .push_str(", class ")
        .push_u64(bytes[4] as u64)
        .push_str("\n");
    line(text.as_str().as_bytes());
}

/// Reads the device descriptor and the configuration, and prints what the
/// device says it is.
fn describe_device(
    registers: &Registers,
    caplength: usize,
    doorbell_array: usize,
    rings: &mut Rings,
    slot: u32,
    port: u32,
) {
    let _ = caplength;
    let context = crate::memory::read_word(rings.contexts + 8) as usize;
    let transfer = (crate::memory::read_word(context + 0x20 + 8) & !0xf) as usize;
    let buffer = match crate::memory::user_frames_contiguous(1) {
        Ok(buffer) => buffer,
        Err(_) => {
            line(b"xhci: DEFECT, no memory for the descriptor\n");
            return;
        }
    };

    // GET_DESCRIPTOR(device, 0, 18): request type 0x80, request 6, value 0x0100,
    // index 0, length 18.
    let request = 0x80u64 | (6 << 8) | (0x0100 << 16) | (18u64 << 48);
    if !control_in(registers, doorbell_array, rings, slot, transfer, buffer, 18, request) {
        line(b"xhci: DEFECT, the device descriptor did not come back\n");
        return;
    }
    read_into(buffer, 18);
    let mut bytes = [0u8; 18];
    for (offset, byte) in bytes.iter_mut().enumerate() {
        *byte = crate::memory::read_word(buffer + offset) as u8;
    }
    let vendor = (bytes[9] as u64) << 8 | bytes[8] as u64;
    let product = (bytes[11] as u64) << 8 | bytes[10] as u64;
    let usb = (bytes[3] as u64) << 8 | bytes[2] as u64;
    let mut text = abi::fmt::Buf::new();
    text.push_str("usb: port ")
        .push_u64(port as u64)
        .push_str(" slot ")
        .push_u64(slot as u64)
        .push_str(" vendor ")
        .push_hex(vendor)
        .push_str(" product ")
        .push_hex(product)
        .push_str(" usb ")
        .push_u64(usb >> 8)
        .push_str(".")
        .push_u64(usb & 0xff)
        .push_str(", class ")
        .push_u64(bytes[4] as u64)
        .push_str("\n");
    line(text.as_str().as_bytes());

    read_configuration(registers, doorbell_array, rings, slot, transfer, buffer);
    set_configuration(registers, doorbell_array, rings, slot, transfer);
    configure_endpoint(registers, doorbell_array, rings, slot, transfer);
}

/// Prints a context, one dword a line, so a context that the controller refuses
/// can be compared with the specification's field map in the log instead of in
/// somebody's head.
fn dump(label: &[u8], physical: usize, dwords: usize) {
    line(label);
    for index in 0..dwords {
        let value = crate::memory::read_word(physical + index * 4) as u32;
        let mut text = abi::fmt::Buf::new();
        text.push_str("  [")
            .push_u64(index as u64)
            .push_str("] ")
            .push_hex(value as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
    }
}

/// The interrupt IN endpoint: added to the device's context with a ring of its
/// own, then armed with one transfer so the first key has somewhere to land.
fn configure_endpoint(
    registers: &Registers,
    doorbell_array: usize,
    rings: &mut Rings,
    slot: u32,
    transfer: usize,
) {
    let input = match crate::memory::user_frames_contiguous(1) {
        Ok(input) => input,
        Err(_) => return,
    };
    let endpoint_ring = match crate::memory::user_frames_contiguous(1) {
        Ok(ring) => ring,
        Err(_) => return,
    };
    // Add the slot and endpoint one - and *not* endpoint zero. Bit 0 is the
    // slot, bit n+1 is endpoint n, so 0b101 supplies the slot context and
    // endpoint one's. Supplying endpoint zero as well (0b111) sends the
    // controller an all-zero endpoint zero context, because this function only
    // fills in the slot and endpoint one, and an all-zero control endpoint is
    // not a valid context: completion code 5, TRB Error, twice in a row.
    // The add flags are one bit per context index: bit 0 is the slot, bit n+1 is
    // endpoint n's context. Endpoint one IN is context index three, so the flag
    // is 0b1001. It was 0b101, which adds endpoint one *out*, and the controller
    // did exactly that: it configured an OUT endpoint from the context at index
    // two and left the IN endpoint's context zero, so every report the keyboard
    // sent had nowhere to land.
    write32(input, 4, 0b1001);
    // The slot context has to say how many contexts the device now has, and
    // everything else in it has to be what the device was addressed with: the
    // route, the speed, the port and the address the controller gave it. This
    // used to be written from scratch with the speed and the port and nothing
    // else, so the address was zero and the endpoint the command configured came
    // back in state zero, disabled, with the command reporting success.
    let slot_at = usb::controller::context_at(rings.context, 1);
    let context = crate::memory::read_word(rings.contexts + 8 * slot as usize) as usize;
    for dword in 0..8 {
        let value = crate::memory::read_word(context + dword * 4) as u32;
        write32(input, slot_at + dword * 4, value);
    }
    let entries = (crate::memory::read_word(input + slot_at) as u32 & !(0x1f << 27)) | (2 << 27);
    write32(input, slot_at, entries);
    // Endpoint one: interrupt IN, eight-byte packets, interval 7, three
    // retries, dequeue pointer at the start of its ring with the cycle state
    // set. Endpoint type 7 is interrupt IN; the interval lives in bits 16-23
    // of the second dword.
    // Endpoint one IN's context lives at byte 128 of the *input* context, not at
    // 96: the input context is the input control context (two dwords used, six
    // reserved, so 32 bytes) followed by the device context's own layout. Writing
    // it at 96 put an interrupt IN context where endpoint one OUT belongs, so the
    // controller configured an OUT endpoint and the reports the keyboard sent had
    // nowhere to land - the endpoint was configured, the command succeeded, and
    // the device context's endpoint one IN stayed zero.
    let one_at = usb::controller::endpoint_context(rings.context, 3);
    write32(input, one_at, 8 << 16);
    write32(input, one_at + 4, (3 << 1) | (7 << 3) | (7 << 16));
    write64(input, one_at + 8, (endpoint_ring as u64) | 1);
    write32(input, one_at + 16, 8);

    rings.push_command_for(input as u64, 0, TRB_CONFIGURE_ENDPOINT, slot);
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    registers.write(doorbell_array, 0);
    let mut polls = 0u32;
    let mut configured = false;
    while polls < 500_000 {
        if let Some((status, control)) = rings.pop_event() {
            if (control >> 10) & 0x3f == TRB_COMMAND_COMPLETION {
                let code = (status >> 24) & 0xff;
                let mut text = abi::fmt::Buf::new();
                text.push_str("usb: configure endpoint, code ")
                    .push_u64(code as u64)
                    .push_str("\n");
                line(text.as_str().as_bytes());
                configured = code == 1;
                if !configured {
                    // A refused context is dumped field by field, so the log
                    // can be compared with the specification instead of the
                    // driver being shuffled until the controller relents.
                    dump(b"usb: input context (control 0-7, slot 8-15, endpoint one 24-27):\n", input, 28);
                    let context = crate::memory::read_word(rings.contexts + 8) as usize;
                    dump(b"usb: device context (slot 0-7, ep0 8-15):\n", context, 16);
                }
                break;
            }
        }
        polls += 1;
    }
    if !configured {
        return;
    }
    // What the controller did with the contexts, read back: the device context
    // is the controller's own copy of the slot and its endpoints, and the input
    // context is what it was asked to accept.
    let device_context = crate::memory::read_word(rings.contexts + 8 * slot as usize) as usize;
    dump(b"usb: device context after configure (slot 0-7, ep0 8-15, ep1 out 16-23, ep1 in 24-31):\n", device_context, 32);
    dump(b"usb: input context as sent (control 0-7, slot 8-15, ep0 16-23, ep1 out 24-31, ep1 in 32-39):\n", input, 40);

    // Tell the keyboard which protocol to speak and how often to be idle. A
    // HID device comes up in report protocol with an idle rate of its own
    // choosing; a boot-protocol host that never says so is a host reading
    // reports in a format nobody agreed on.
    for (request_type, request, value, name) in [
        (0x21u64, 0x0bu64, 0u64, "SET_PROTOCOL boot"),
        (0x21, 0x0a, 0, "SET_IDLE 0"),
    ] {
        let packet = request_type | (request << 8) | (value << 16);
        // A control request goes on the default control pipe - the transfer
        // ring endpoint zero already uses - not on the endpoint's own ring.
        if !control_out(registers, doorbell_array, rings, slot, transfer, packet) {
            line(b"usb: DEFECT, a HID request was not answered\n");
            return;
        }
        let mut text = abi::fmt::Buf::new();
        text.push_str("usb: ")
            .push_str(name)
            .push_str("\n");
        line(text.as_str().as_bytes());
    }

    // The endpoint is armed from here on: the keyboard belongs to the
    // interrupt handler now, which is the same place the 8042's bytes are
    // taken. One transfer waits at a time; when it completes, the report is
    // read, the key is fed into the same ring the 8042 feeds, and the next
    // transfer is armed.
    // A transfer ring has to end with a link TRB pointing back at its start,
    // with the toggle cycle bit set so the controller flips the cycle when it
    // wraps. A bare ring of normal TRBs gives the controller nowhere to go
    // after the last one.
    write64(endpoint_ring + (TRBS - 1) * TRB_BYTES, 0, endpoint_ring as u64);
    write32(endpoint_ring + (TRBS - 1) * TRB_BYTES, 8, 0);
    write32(
        endpoint_ring + (TRBS - 1) * TRB_BYTES,
        12,
        (TRB_LINK << 10) | (1 << 1) | 1,
    );
    crate::memory::flush_lines(endpoint_ring, 4096);

    let report = match crate::memory::user_frames_contiguous(1) {
        Ok(report) => report,
        Err(_) => return,
    };
    let runtime = (registers.read(RTSOFF) & !0x1f) as usize;
    let keyboard = UsbKeyboard {
        event: rings.event,
        event_index: rings.event_index,
        event_cycle: rings.event_cycle,
        endpoint_ring,
        endpoint_index: 0,
        endpoint_cycle: 1,
        report,
        slot,
        // Both of these are kept as absolute addresses, into the window the
        // kernel mapped: the offsets the capability registers report are
        // offsets from the start of the block, not addresses.
        doorbell: registers.window() + doorbell_array + 4 * slot as usize,
        erdp: registers.window() + runtime + ERDP,
        held: 0,
        context: crate::memory::read_word(rings.contexts + 8 * slot as usize) as usize,
    };
    // SAFETY: written once, before the interrupt handler runs, and read from
    // the handler afterwards.
    unsafe { KEYBOARD = Some(keyboard) };
    arm();
}

/// The USB keyboard, once it exists: where its rings are and what it last sent.
struct UsbKeyboard {
    event: usize,
    event_index: usize,
    event_cycle: u32,
    endpoint_ring: usize,
    endpoint_index: usize,
    endpoint_cycle: u32,
    report: usize,
    slot: u32,
    doorbell: usize,
    erdp: usize,
    held: u8,
    /// The device context, so the poll can say what state the endpoint is in.
    context: usize,
}

static mut KEYBOARD: Option<UsbKeyboard> = None;

/// Events the USB keyboard's ring has delivered, and reports among them: two
/// numbers that say whether the endpoint is quiet or the driver is.
static EVENTS: ::core::sync::atomic::AtomicU64 = ::core::sync::atomic::AtomicU64::new(0);
static REPORTS: ::core::sync::atomic::AtomicU64 = ::core::sync::atomic::AtomicU64::new(0);
/// Whether a HID keyboard's interrupt endpoint was configured and armed. The
/// platform line uses it: a machine with no PS/2 controller and a keyboard that
/// answers is not a machine with "no HID driver yet".
static KEYBOARD_READY: ::core::sync::atomic::AtomicBool =
    ::core::sync::atomic::AtomicBool::new(false);

/// Whether a USB keyboard is configured and its transfer armed.
pub fn keyboard_present() -> bool {
    KEYBOARD_READY.load(::core::sync::atomic::Ordering::Relaxed)
}

pub fn events() -> (u64, u64) {
    (
        EVENTS.load(::core::sync::atomic::Ordering::Relaxed),
        REPORTS.load(::core::sync::atomic::Ordering::Relaxed),
    )
}

/// Puts one transfer in the endpoint's ring, waiting for the device to speak.
fn arm() {
    // SAFETY: the keyboard is set up before the interrupt handler can run.
    let keyboard = unsafe { (*core::ptr::addr_of_mut!(KEYBOARD)).as_mut() };
    let Some(keyboard) = keyboard else {
        return;
    };
    let at = keyboard.endpoint_ring + keyboard.endpoint_index * TRB_BYTES;
    write64(at, 0, keyboard.report as u64);
    write32(at, 8, 8);
    // Interrupt on completion, bit six, as well as interrupt on a short packet,
    // bit five. Without bit six a report that fills the eight bytes asked for is
    // not a short packet and the controller posts no event at all: the endpoint
    // was armed and the keyboard's every report landed in the buffer with nobody
    // told, which is the silence this produced.
    // The endpoint id goes in bits 16-20: three for endpoint one IN, the same
    // number the doorbell is rung with. A transfer TRB with that field zero is a
    // transfer for endpoint zero's context, and the controller has nothing armed
    // there - which is a TRB it takes and never completes.
    write32(
        at,
        12,
        (1 << 10) | (DCI_OF_ENDPOINT_ONE_IN << 16) | (1 << 6) | (1 << 5) | keyboard.endpoint_cycle,
    );
    keyboard.endpoint_index += 1;
    if keyboard.endpoint_index == TRBS {
        keyboard.endpoint_index = 0;
        keyboard.endpoint_cycle ^= 1;
    }
    // The TRB has to be in memory before the controller is told to look: the
    // ring is ordinary cacheable RAM and the controller does not read the CPU's
    // cache. Without this the doorbell can arrive before the TRB does, and the
    // controller fetches a TRB that is still all zeros.
    crate::memory::flush_lines(at, TRB_BYTES);
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    // The doorbell's value is the Device Context Index, which is two times the
    // endpoint number plus one for an IN endpoint: endpoint one IN is three,
    // and two is endpoint one OUT. Rung on the wrong DCI the controller never
    // looks at the endpoint at all, which is exactly the silence this produced
    // while the control pipe on the same slot kept working.
    let target = DCI_OF_ENDPOINT_ONE_IN;
    // SAFETY: a write to the doorbell array, which the driver mapped.
    unsafe {
        let doorbell = keyboard.doorbell as *mut u32;
        core::ptr::write_volatile(doorbell, target);
    }
    // Once, so the arm can be checked against what the controller holds: the
    // TRB as it went in, where the doorbell was rung, and which cycle bit the
    // driver is waiting for.
    static ARMED: ::core::sync::atomic::AtomicU64 = ::core::sync::atomic::AtomicU64::new(0);
    KEYBOARD_READY.store(true, ::core::sync::atomic::Ordering::Relaxed);
    if ARMED.fetch_add(1, ::core::sync::atomic::Ordering::Relaxed) == 0 {
        let mut text = abi::fmt::Buf::new();
        text.push_str("usb: armed trb ")
            .push_hex(at as u64)
            .push_str(" status ")
            .push_hex(unsafe {
                core::ptr::read_volatile(crate::memory::direct(at + 8) as *const u32)
            } as u64)
            .push_str(" control ")
            .push_hex(unsafe {
                core::ptr::read_volatile(crate::memory::direct(at + 12) as *const u32)
            } as u64)
            .push_str(", doorbell ")
            .push_hex(keyboard.doorbell as u64)
            .push_str(", event cycle ")
            .push_u64(keyboard.event_cycle as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
    }
}

/// Called from the timer interrupt: takes any report the keyboard has sent,
/// feeds it into the same key ring the 8042 feeds, and arms the next transfer.
static CALLS: ::core::sync::atomic::AtomicU64 = ::core::sync::atomic::AtomicU64::new(0);
static EMPTY: ::core::sync::atomic::AtomicU64 = ::core::sync::atomic::AtomicU64::new(0);

pub fn poll() {
    let calls = CALLS.fetch_add(1, ::core::sync::atomic::Ordering::Relaxed);
    if calls == 100 {
        let (events, reports) = events();
        let mut text = abi::fmt::Buf::new();
        text.push_str("usb: poll running, events ")
            .push_u64(events)
            .push_str(", reports ")
            .push_u64(reports)
            .push_str(", empty completions ")
            .push_u64(EMPTY.load(::core::sync::atomic::Ordering::Relaxed))
            .push_str("\n");
        line(text.as_str().as_bytes());
        // What the controller thinks of the endpoint, read back from its own
        // device context: the state field is the first three bits, one is
        // running. A transfer ring whose TRB was never taken is a ring the
        // controller is not reading, and this says which.
        if let Some(keyboard) = unsafe { (*core::ptr::addr_of_mut!(KEYBOARD)).as_mut() } {
            let endpoint = crate::memory::read_word(keyboard.context + 96) as u32;
            let mut text = abi::fmt::Buf::new();
            text.push_str("usb: endpoint one in state ")
                .push_u64((endpoint & 0x7) as u64)
                .push_str(", trb status ")
                .push_hex(unsafe {
                    core::ptr::read_volatile(crate::memory::direct(keyboard.endpoint_ring + 8) as *const u32)
                } as u64)
                .push_str("\n");
            line(text.as_str().as_bytes());
        }
    }
    // SAFETY: single core; the handler and the frame loop never run at once.
    let keyboard = unsafe { (*core::ptr::addr_of_mut!(KEYBOARD)).as_mut() };
    let Some(keyboard) = keyboard else {
        return;
    };
    let Some((status, control)) = next_event() else {
        return;
    };
    EVENTS.fetch_add(1, ::core::sync::atomic::Ordering::Relaxed);
    let kind = (control >> 10) & 0x3f;
    // The ring has one position and several owners. A command completion, a port
    // status change, or a transfer that belongs to the disk is not this
    // function's: it goes back in the queue for whoever is waiting for it, and
    // the poll returns without spending it.
    if kind != TRB_TRANSFER_EVENT || ((control >> 24) & 0xff) != keyboard.slot {
        if !stash_pending((status, control)) {
            let mut text = abi::fmt::Buf::new();
            text.push_str("usb: DEFECT, an event nobody owns and no room to keep it, kind ")
                .push_u64(kind as u64)
                .push_str("\n");
            line(text.as_str().as_bytes());
        }
        return;
    }
    let mut seen = abi::fmt::Buf::new();
    seen.push_str("usb: event kind ")
        .push_u64(kind as u64)
        .push_str(", code ")
        .push_u64(((status >> 24) & 0xff) as u64)
        .push_str("\n");
    line(seen.as_str().as_bytes());
    {
        let code = (status >> 24) & 0xff;
        // 1 is Success and 13 is Short Packet, and for an interrupt IN endpoint
        // a short packet is the normal way a report arrives: the keyboard sends
        // eight bytes and the transfer ends as soon as they are in. This machine
        // reported code 13 sixteen times and decoded none of them, because only
        // code 1 was treated as a report - so the endpoint was armed, the ring
        // was polled, the event arrived, and the key was dropped on the floor.
        // xHCI 6.4.2: a Short Packet completion on an IN transfer is a
        // successful transfer whose length is the event's Transfer Length.
        if code == 1 || code == 13 {
            // A boot-protocol keyboard report: modifiers, reserved, then up to
            // six key codes. Byte two is the first key held.
            let usage = unsafe {
                core::ptr::read_volatile(crate::memory::direct(keyboard.report + 2) as *const u8)
            };
            // A completion that moved no bytes is not a report, whatever its
            // code says: the emulator's keyboard answers an armed IN with a
            // zero-length packet when it has nothing to send, and counting
            // those as reports made sixteen "reports" of all zeros look like a
            // keyboard whose keys were being read and discarded.
            let moved = 8usize.saturating_sub((status & 0xffffff) as usize);
            if moved == 0 {
                EMPTY.fetch_add(1, ::core::sync::atomic::Ordering::Relaxed);
                arm();
                return;
            }
            REPORTS.fetch_add(1, ::core::sync::atomic::Ordering::Relaxed);
            // The whole report and the event's own length, not only the key
            // byte: a report of eight zero bytes and a completion that moved
            // no bytes look the same through the key byte, and they mean
            // different things - a keyboard nobody pressed, or a completion
            // that was not a report.
            let mut text = abi::fmt::Buf::new();
            text.push_str("usb: report modifiers ")
                .push_hex(unsafe {
                    core::ptr::read_volatile(crate::memory::direct(keyboard.report) as *const u8)
                } as u64)
                .push_str(", key ")
                .push_u64(usage as u64)
                .push_str(", event moved ")
                .push_u64((8 - (status & 0xffffff)) as u64)
                .push_str(" bytes on slot ")
                .push_u64(((control >> 24) & 0xff) as u64)
                .push_str(" endpoint ")
                .push_u64(((control >> 16) & 0x1f) as u64)
                .push_str(", raw");
            for index in 0..8 {
                let byte = unsafe {
                    core::ptr::read_volatile(crate::memory::direct(keyboard.report + index) as *const u8)
                };
                text.push_str(" ").push_hex(byte as u64);
            }
            text.push_str("\n");
            line(text.as_str().as_bytes());
            if usage != keyboard.held {
                if let Some(scancode) = scancode_for(usage) {
                    if usage != 0 {
                        crate::drivers::keyboard::feed(scancode);
                    } else {
                        // Release: the break code, the make code with the top
                        // bit set, which is what set one means by a release.
                        crate::drivers::keyboard::feed(scancode | 0x80);
                    }
                }
                keyboard.held = usage;
            }
        }
        arm();
    }
}

/// The set-one scancode for a HID keyboard usage. Only the keys this driver has
/// been shown to need: letters, the digits, space and return. A table that
/// claims more than it has been tested with is a table that lies on hardware.
fn scancode_for(usage: u8) -> Option<u8> {
    match usage {
        0x04..=0x1d => {
            // a to z, in the order set one puts them.
            const LETTERS: [u8; 26] = [
                0x1e, 0x30, 0x2e, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32,
                0x31, 0x18, 0x19, 0x10, 0x13, 0x1f, 0x14, 0x16, 0x2f, 0x11, 0x2d, 0x15, 0x2c,
            ];
            Some(LETTERS[(usage - 0x04) as usize])
        }
        0x1e..=0x26 => Some(0x02 + (usage - 0x1e) * 2),
        0x27 => Some(0x0b),
        0x28 => Some(0x1c),
        0x2c => Some(0x39),
        _ => None,
    }
}

/// SET_CONFIGURATION(1): a control transfer with no data stage, so the setup
/// stage is followed straight by a status stage going the other way.
fn set_configuration(
    registers: &Registers,
    doorbell_array: usize,
    rings: &mut Rings,
    slot: u32,
    transfer: usize,
) {
    // Request type 0, request 9, value 1 (the first configuration), no data.
    let request = 0x00u64 | (9 << 8) | (1 << 16);
    let mut index = rings.transfer_index;
    let mut cycle = rings.transfer_cycle;
    let mut push = |parameter: u64, status: u32, control: u32| {
        let at = transfer + index * TRB_BYTES;
        write64(at, 0, parameter);
        write32(at, 8, status);
        write32(at, 12, control | cycle);
        index += 1;
        if index == TRBS {
            index = 0;
            cycle ^= 1;
        }
    };
    push(request, 8, (TRB_SETUP_STAGE << 10) | (1 << 6));
    // No data stage, so the status stage is IN: direction bit set.
    push(0, 0, (TRB_STATUS_STAGE << 10) | (1 << 5) | (1 << 16));
    rings.transfer_index = index;
    rings.transfer_cycle = cycle;
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    registers.write(doorbell_array + 4 * slot as usize, 1);

    let mut polls = 0u32;
    while polls < 1_000_000 {
        if let Some((status, control)) = rings.pop_event() {
            if (control >> 10) & 0x3f == TRB_TRANSFER_EVENT {
                let mut text = abi::fmt::Buf::new();
                text.push_str("usb: set configuration, code ")
                    .push_u64(((status >> 24) & 0xff) as u64)
                    .push_str("\n");
                line(text.as_str().as_bytes());
                return;
            }
        }
        polls += 1;
    }
    line(b"xhci: DEFECT, SET_CONFIGURATION was never answered\n");
}

/// The configuration descriptor, in two transfers: the first nine bytes say how
/// long the whole thing is, then the whole thing arrives in one go, interface
/// and endpoint descriptors included. Reading it in pieces is how a driver ends
/// up with an interface and no endpoints.
fn read_configuration(
    registers: &Registers,
    doorbell_array: usize,
    rings: &mut Rings,
    slot: u32,
    transfer: usize,
    buffer: usize,
) {
    let request = 0x80u64 | (6 << 8) | (0x0200 << 16) | (9u64 << 48);
    if !control_in(registers, doorbell_array, rings, slot, transfer, buffer, 9, request) {
        line(b"xhci: DEFECT, the configuration header did not come back\n");
        return;
    }
    read_into(buffer, 9);
    let total = (crate::memory::read_word(buffer + 2) as u8 as usize)
        | ((crate::memory::read_word(buffer + 3) as u8 as usize) << 8);
    if total == 0 || total > 256 {
        line(b"xhci: DEFECT, the configuration length is not believable\n");
        return;
    }
    let request = 0x80u64 | (6 << 8) | (0x0200 << 16) | ((total as u64) << 48);
    if !control_in(registers, doorbell_array, rings, slot, transfer, buffer, total, request) {
        line(b"xhci: DEFECT, the configuration did not come back\n");
        return;
    }
    read_into(buffer, total);

    // Walk the descriptors: each one starts with its length and its type.
    let mut at = 0usize;
    let mut interface_class = 0u64;
    let mut interface_number = 0u64;
    let mut endpoint = 0u64;
    let mut endpoint_size = 0u64;
    let mut endpoint_interval = 0u64;
    let mut found_interface = false;
    while at + 2 <= total {
        let length = crate::memory::read_word(buffer + at) as u8 as usize;
        let kind = crate::memory::read_word(buffer + at + 1) as u8;
        if length < 2 {
            break;
        }
        match kind {
            4 if length >= 9 => {
                interface_number = crate::memory::read_word(buffer + at + 2) as u8 as u64;
                interface_class = crate::memory::read_word(buffer + at + 5) as u8 as u64;
                found_interface = true;
            }
            5 if length >= 7 => {
                let address = crate::memory::read_word(buffer + at + 2) as u8 as u64;
                let attributes = crate::memory::read_word(buffer + at + 3) as u8 as u64;
                if attributes & 0b11 == 0b11 && address & 0x80 != 0 && endpoint == 0 {
                    endpoint = address;
                    endpoint_size = (crate::memory::read_word(buffer + at + 4) as u8 as u64)
                        | ((crate::memory::read_word(buffer + at + 5) as u8 as u64) << 8);
                    endpoint_interval = crate::memory::read_word(buffer + at + 6) as u8 as u64;
                }
            }
            _ => {}
        }
        at += length;
    }
    let mut text = abi::fmt::Buf::new();
    text.push_str("usb: configuration ")
        .push_u64(total as u64)
        .push_str(" bytes, ");
    if found_interface {
        text.push_str("interface ")
            .push_u64(interface_number)
            .push_str(" class ")
            .push_u64(interface_class);
    } else {
        text.push_str("no interface");
    }
    if endpoint != 0 {
        text.push_str(", interrupt in ")
            .push_hex(endpoint)
            .push_str(" ")
            .push_u64(endpoint_size)
            .push_str(" bytes every ")
            .push_u64(endpoint_interval);
    } else {
        text.push_str(", no interrupt IN endpoint");
    }
    text.push_str("\n");
    line(text.as_str().as_bytes());
}


// ------------------------------------------------------------- mass storage
//
// A machine that boots from a stick has no ATA disk at all: the volume is behind
// the controller's bulk endpoints, spoken to in the Bulk-Only Transport the USB
// mass storage class defines, carrying SCSI commands. Without this path the
// kernel boots from a stick and finds nothing to read - which is what it did,
// and what a desktop drawing itself in the built-in font was the symptom of.
//
// What is here is what a boot needs: find the device, read a sector. Writes are
// not here yet, and the volume is mounted read-only until they are.

/// A normal TRB: the transfer a bulk endpoint carries.
const TRB_NORMAL: u32 = 1;
/// Bulk-Only Transport: the command block wrapper, the status wrapper, and the
/// signatures that tell them apart from anything else on the wire.
const BOT_CBW_SIGNATURE: u32 = 0x4342_5355;
const BOT_CSW_SIGNATURE: u32 = 0x5342_5355;
/// SCSI opcodes, the two a reader needs.
const SCSI_READ_CAPACITY: u8 = 0x25;
const SCSI_READ_10: u8 = 0x28;
/// WRITE(10): the same command block with the data stage going the other way.
const SCSI_WRITE_10: u8 = 0x2a;

/// One endpoint's transfer ring, and where the CPU has written up to.
struct BulkRing {
    ring: usize,
    index: usize,
    cycle: u32,
    /// The Device Context Index of the endpoint, which is what a doorbell takes
    /// and what a transfer event reports.
    dci: u32,
}

impl BulkRing {
    /// A ring of sixteen TRBs in one page, with the link TRB at the end that
    /// sends the controller back to the start. Without it the controller has
    /// nowhere to go after the last TRB, which is the same defect the keyboard's
    /// endpoint had.
    fn new(dci: u32) -> Option<BulkRing> {
        let ring = crate::memory::user_frames_contiguous(1).ok()?;
        write64(ring + (TRBS - 1) * TRB_BYTES, 0, ring as u64);
        write32(ring + (TRBS - 1) * TRB_BYTES, 8, 0);
        write32(ring + (TRBS - 1) * TRB_BYTES, 12, (TRB_LINK << 10) | (1 << 1) | 1);
        crate::memory::flush_lines(ring, 4096);
        Some(BulkRing { ring, index: 0, cycle: 1, dci })
    }

    fn push(&mut self, buffer: usize, length: usize) -> usize {
        // The last TRB of the ring is the link back to its start, so the ring
        // wraps *before* it: writing a normal TRB over the link leaves the
        // controller with no way round and it stops after the wrap. That is what
        // happened on the fourteenth transfer of the first version.
        if self.index == TRBS - 1 {
            // The link TRB is written again on every wrap, with the cycle the
            // controller is about to look for and the toggle bit that flips the
            // controller's own cycle as it follows the link. Linux's
            // xhci_inc_enq() does exactly this in drivers/usb/host/xhci-ring.c:
            // the link carries TRB_TOGGLE and the current cycle, and only then
            // does the producer's cycle flip. Leaving the link at the cycle it
            // was born with makes the second lap unreadable: the controller
            // follows the link, toggles its cycle, and finds TRBs written with a
            // cycle it no longer expects - so the ring looks empty and the
            // transfer is never picked up.
            write64(self.ring + (TRBS - 1) * TRB_BYTES, 0, self.ring as u64);
            write32(self.ring + (TRBS - 1) * TRB_BYTES, 8, 0);
            write32(
                self.ring + (TRBS - 1) * TRB_BYTES,
                12,
                (TRB_LINK << 10) | (1 << 1) | self.cycle,
            );
            crate::memory::flush_lines(self.ring + (TRBS - 1) * TRB_BYTES, 64);
            self.index = 0;
            self.cycle ^= 1;
        }
        let at = self.ring + self.index * TRB_BYTES;
        write64(at, 0, buffer as u64);
        write32(at, 8, length as u32);
        // Interrupt on completion: the event is how the CPU learns the transfer
        // is done, since nothing here waits on a completion by polling the
        // endpoint's own state.
        write32(at, 12, (TRB_NORMAL << 10) | (1 << 5) | self.cycle);
        self.index += 1;
        at
    }
}

/// The disk, once one was found and answered.
struct UsbDisk {
    slot: u32,
    event: usize,
    event_index: usize,
    event_cycle: u32,
    runtime: usize,
    doorbell: usize,
    in_ring: BulkRing,
    out_ring: BulkRing,
    /// The page the data stages land in.
    buffer: usize,
    /// The page the command and status wrappers live in.
    wrapper: usize,
    tag: u32,
    last_lba: u32,
    block: u32,
    /// The bulk IN endpoint's maximum packet. A transfer shorter than this is a
    /// short packet, and this controller will not complete one: it waits for a
    /// full packet that never comes. So a request is rounded up to a multiple of
    /// it and the residue says how much actually arrived.
    in_max: usize,
}

static mut DISK: Option<UsbDisk> = None;

/// Whether a USB disk answered at boot.
pub fn disk_present() -> bool {
    // SAFETY: written once during boot, read afterwards.
    unsafe { DISK.is_some() }
}

/// One sector from the USB disk, for the file layer above the filesystem.
pub fn disk_sector(lba: u64, out: &mut [u8; 512]) -> bool {
    // SAFETY: written once during boot, read afterwards.
    let disk = match unsafe { DISK.as_mut() } {
        Some(disk) => disk,
        None => return false,
    };
    read_sectors(disk, lba, out)
}

/// How many sectors the disk has, for the log line that says it was found.
/// Writes one sector to the USB disk: SCSI WRITE(10), the mirror of the read.
///
/// The data stage goes out, so the sector is copied into the page the bulk
/// transfers use before the command wrapper is sent - the controller reads that
/// page while the command is in flight, and a copy made afterwards would be a
/// copy the device never sees.
pub fn disk_store(lba: u64, bytes: &[u8; 512]) -> bool {
    // SAFETY: written once during boot, read afterwards.
    let disk = match unsafe { DISK.as_mut() } {
        Some(disk) => disk,
        None => return false,
    };
    write_sectors(disk, lba, bytes)
}

fn write_sectors(disk: &mut UsbDisk, lba: u64, bytes: &[u8; 512]) -> bool {
    for (index, byte) in bytes.iter().enumerate() {
        set_byte(disk.buffer, index, *byte);
    }
    crate::memory::flush_lines(disk.buffer, 512);
    let mut command = [0u8; 16];
    command[0] = SCSI_WRITE_10;
    command[2] = ((lba >> 24) & 0xff) as u8;
    command[3] = ((lba >> 16) & 0xff) as u8;
    command[4] = ((lba >> 8) & 0xff) as u8;
    command[5] = (lba & 0xff) as u8;
    // One block, big endian.
    command[8] = 1;
    bulk_only(disk, &command, 10, 512, false)
}

pub fn disk_sectors() -> u64 {
    // SAFETY: as above.
    unsafe {
        match DISK.as_ref() {
            Some(disk) => disk.last_lba as u64 + 1,
            None => 0,
        }
    }
}

fn read_sectors(disk: &mut UsbDisk, lba: u64, out: &mut [u8; 512]) -> bool {
    let mut command = [0u8; 16];
    command[0] = SCSI_READ_10;
    command[2] = ((lba >> 24) & 0xff) as u8;
    command[3] = ((lba >> 16) & 0xff) as u8;
    command[4] = ((lba >> 8) & 0xff) as u8;
    command[5] = (lba & 0xff) as u8;
    // One block, big endian.
    command[8] = 1;
    if !bulk_only(disk, &command, 10, 512, true) {
        return false;
    }
    for (index, byte) in out.iter_mut().enumerate() {
        *byte = get_byte(disk.buffer, index);
    }
    true
}

/// One Bulk-Only Transport transaction: the command wrapper out, the data stage
/// in the direction asked for, then the status wrapper back.
fn bulk_only(disk: &mut UsbDisk, command: &[u8], command_length: usize, data_length: usize, inward: bool) -> bool {
    disk.tag = disk.tag.wrapping_add(1);
    // The wrapper: signature, tag, the length the device should expect, whether
    // the data stage comes back or goes out, the LUN, and the command itself.
    for byte in 0..31 {
        set_byte(disk.wrapper, byte, 0);
    }
    for byte in 0..4 {
        set_byte(disk.wrapper, byte, ((BOT_CBW_SIGNATURE >> (byte * 8)) & 0xff) as u8);
        set_byte(disk.wrapper, 4 + byte, ((disk.tag >> (byte * 8)) & 0xff) as u8);
        set_byte(
            disk.wrapper,
            8 + byte,
            (((data_length as u32) >> (byte * 8)) & 0xff) as u8,
        );
    }
    set_byte(disk.wrapper, 12, if inward { 0x80 } else { 0 });
    set_byte(disk.wrapper, 13, 0);
    set_byte(disk.wrapper, 14, command_length as u8);
    for (index, byte) in command.iter().take(command_length).enumerate() {
        set_byte(disk.wrapper, 15 + index, *byte);
    }
    crate::memory::flush_lines(disk.wrapper, 64);

    if !bulk(disk, false, disk.wrapper, 31) {
        line(b"usb: DEFECT, the command wrapper was not sent\n");
        return false;
    }
    let mut stage = data_length;
    if inward && disk.in_max > 1 {
        let packets = (stage + disk.in_max - 1) / disk.in_max;
        stage = packets * disk.in_max;
    }
    if stage != 0 && !bulk(disk, inward, disk.buffer, stage) {
        line(b"usb: DEFECT, the data stage did not complete\n");
        return false;
    }
    let status_at = disk.wrapper + 64;
    for byte in 0..13 {
        set_byte(status_at, byte, 0);
    }
    crate::memory::flush_lines(status_at, 16);
    if !bulk(disk, true, status_at, 13) {
        line(b"usb: DEFECT, the status wrapper did not come back\n");
        return false;
    }
    let mut signature = 0u32;
    for byte in 0..4 {
        signature |= (get_byte(status_at, byte) as u32) << (byte * 8);
    }
    let status = get_byte(status_at, 12);
    if signature != BOT_CSW_SIGNATURE {
        line(b"usb: DEFECT, the status wrapper is not a status wrapper\n");
        return false;
    }
    // One line for the first transaction of the boot, so the exchange is
    // quotable rather than implied: the tag this side chose, the lengths of the
    // three stages, and the status byte the device answered with.
    static BOT_PRINTED: ::core::sync::atomic::AtomicBool =
        ::core::sync::atomic::AtomicBool::new(false);
    if !BOT_PRINTED.swap(true, ::core::sync::atomic::Ordering::Relaxed) {
        let mut text = abi::fmt::Buf::new();
        text.push_str("usb: bot tag ")
            .push_u64(disk.tag as u64)
            .push_str(", cbw 31 bytes out, data ")
            .push_u64(data_length as u64)
            .push_str(if inward { " bytes in" } else { " bytes out" })
            .push_str(", csw signature ")
            .push_hex(signature as u64)
            .push_str(", status ")
            .push_u64(status as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
    }
    if status != 0 {
        // The device refused the command. That is an answer, not a defect in the
        // driver: a read past the end of the device is refused exactly this way,
        // and the caller is the one that knows whether what it asked for exists.
        // So it is said once, and handed back as a failed transfer.
        let mut text = abi::fmt::Buf::new();
        text.push_str("usb: the device refused a command, status ")
            .push_u64(status as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
        return false;
    }
    true
}

/// One bulk transfer, and the wait for its event. The event ring is shared with
/// the controller's commands and with the keyboard, so an event that is not this
/// endpoint's is dropped rather than waited on again.
fn bulk(disk: &mut UsbDisk, inward: bool, buffer: usize, length: usize) -> bool {
    let dci = if inward { disk.in_ring.dci } else { disk.out_ring.dci };
    let ring = if inward { &mut disk.in_ring } else { &mut disk.out_ring };
    ring.push(buffer, length);
    crate::memory::flush_lines(ring.ring, 4096);
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    // SAFETY: the doorbell array is inside the mapped register block, and the
    // address kept here is the mapped one - not a physical address, which is why
    // it is written directly and not through the direct map. Adding the direct
    // map to it a second time produced an address that is not canonical, and the
    // CPU answered with a General Protection fault instead of a page fault.
    unsafe {
        core::ptr::write_volatile(disk.doorbell as *mut u32, dci);
    }
    // The wait is measured in time, not in iterations. A count of polls is a
    // number that means something different on every machine, and a transfer
    // that has not completed in a tenth of a second has not completed: the
    // controller's own clock is the only one that can say that.
    let started = crate::machine::millis();
    let mut seen = 0u32;
    let mut seen_type = 0u32;
    let mut seen_code = 0u32;
    let mut seen_endpoint = 0u32;
    // The doorbell, rung again if nothing comes back.
    //
    // A doorbell is a single bit per endpoint: the controller clears it when it
    // has looked at the ring. The transfer event can be posted while that bit is
    // still set, so a doorbell rung in that window is dropped and the TRB behind
    // it is never picked up - which is exactly the symptom this driver had: the
    // first transfer of a device works, and the one after a completed transfer
    // waits forever. Printing a line per transfer hid it, because the serial
    // write gave the controller time to clear the bit; a driver cannot rely on
    // its own logging to work.
    let mut rings_rung = 1u32;
    loop {
        let waited = crate::machine::millis().saturating_sub(started);
        if waited > 5 * rings_rung as u64 && rings_rung < 20 {
            rings_rung += 1;
            // SAFETY: the doorbell array is in the mapped register block.
            unsafe {
                core::ptr::write_volatile(disk.doorbell as *mut u32, dci);
            }
        }
        if waited > 500 {
            let mut text = abi::fmt::Buf::new();
            // The two numbers were the other way round, and the line read as
            // "0 ms, 501 events seen" when the truth was 501 ms and no events at
            // all - which sends the next reader after a flood of bad events
            // instead of a device that never answered. A diagnostic that swaps
            // its own numbers is worse than no diagnostic.
            text.push_str("usb: DEFECT, a bulk transfer on endpoint ")
                .push_u64(dci as u64)
                .push_str(" was never answered after ")
                .push_u64(crate::machine::millis().saturating_sub(started))
                .push_str(" ms, with ")
                .push_u64(seen as u64)
                .push_str(" events seen, last type ")
                .push_u64(seen_type as u64)
                .push_str(" code ")
                .push_u64(seen_code as u64)
                .push_str(" endpoint ")
                .push_u64(seen_endpoint as u64)
                .push_str("\n");
            line(text.as_str().as_bytes());
            return false;
        }
        // The stash first, for the same reason `Rings::pop_event` takes it
        // first: the keyboard's poll reads the one event ring too, and anything
        // it takes and does not own goes back in this queue. Reading the ring
        // directly here loses a bulk completion to the poll - which is exactly
        // the failure the keyboard job found on the runner: the stick worked for
        // a while, then a transfer waited 501 ms and saw no events at all, while
        // the keyboard was being serviced.
        if let Some((status, control)) = take_pending().or_else(next_event) {
            seen += 1;
            seen_type = (control >> 10) & 0x3f;
            seen_code = (status >> 24) & 0xff;
            seen_endpoint = (control >> 16) & 0x1f;
            if seen_type == TRB_TRANSFER_EVENT && seen_endpoint == dci {
                let code = (status >> 24) & 0xff;
                // 1 is success and 13 is a short packet: the device sent less
                // than was asked for and said so, which for a bulk IN is how a
                // transfer smaller than a packet finishes.
                if code == 1 || code == 13 {
                    use ::core::sync::atomic::Ordering::Relaxed;
                    TRANSFERS.fetch_add(1, Relaxed);
                    if inward {
                        BYTES_IN.fetch_add(length as u64, Relaxed);
                    } else {
                        BYTES_OUT.fetch_add(length as u64, Relaxed);
                    }
                    return true;
                }
                let mut text = abi::fmt::Buf::new();
                text.push_str("usb: DEFECT, a bulk transfer ended with code ")
                    .push_u64(code as u64)
                    .push_str("\n");
                line(text.as_str().as_bytes());
                return false;
            }
        }
    }
}


/// Finds a USB disk, if there is one, and gets it ready to read.
///
/// The device is identified by what it says it is - an interface of class 8,
/// subclass 6, protocol 0x50, which is mass storage, SCSI transparent command
/// set, bulk-only transport - and not by which port it is on or how fast it
/// negotiated. A driver that picks the disk by port number works until somebody
/// plugs the stick into the other socket.
fn probe_storage(
    registers: &Registers,
    caplength: usize,
    doorbell_array: usize,
    runtime: usize,
    rings: &mut Rings,
    ports: u32,
) -> Option<u32> {
    line(b"usb: looking for a disk\n");
    for index in 0..ports {
        let offset = caplength + PORT_BASE + index as usize * PORT_STRIDE;
        let port = registers.read(offset);
        if port & PORT_CONNECTED == 0 || port & PORT_ENABLED == 0 {
            continue;
        }
        let speed = (port >> 10) & 0xf;
        let port_number = index + 1;
        let slot = match enable_slot(registers, caplength, doorbell_array, rings) {
            Some(slot) => slot,
            None => {
                line(b"usb: DEFECT, the controller granted no slot for a disk\n");
                return None;
            }
        };
        if address_device(registers, caplength, doorbell_array, rings, port_number, speed, slot)
            .is_none()
        {
            line(b"usb: DEFECT, a device would not take an address\n");
            continue;
        }
        // The endpoint zero ring belongs to this device, so the position starts
        // at its beginning; carrying the previous device's position over would
        // write this device's first request behind where the controller reads.
        rings.transfer_index = 0;
        rings.transfer_cycle = 1;
        if let Some(disk) = prepare_disk(registers, doorbell_array, rings, slot, port_number, runtime) {
            // SAFETY: written once, during boot, before any program runs.
            unsafe { DISK = Some(disk) };
            return Some(port_number);
        }
    }
    None
}

/// Asks the controller for a device slot and waits for it to say which one.
fn enable_slot(
    registers: &Registers,
    caplength: usize,
    doorbell_array: usize,
    rings: &mut Rings,
) -> Option<u32> {
    let _ = caplength;
    rings.push_command(0, 0, TRB_ENABLE_SLOT);
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    registers.write(doorbell_array, 0);
    let mut polls = 0u32;
    while polls < 1_000_000 {
        if let Some((status, control)) = rings.pop_event() {
            if (control >> 10) & 0x3f == TRB_COMMAND_COMPLETION {
                if (status >> 24) & 0xff == 1 {
                    return Some((control >> 24) & 0xff);
                }
                return None;
            }
        }
        polls += 1;
    }
    None
}

/// Reads the descriptors of an addressed device and, when it turns out to be a
/// disk, sets up its two bulk endpoints and asks it how big it is.
fn prepare_disk(
    registers: &Registers,
    doorbell_array: usize,
    rings: &mut Rings,
    slot: u32,
    port: u32,
    runtime: usize,
) -> Option<UsbDisk> {
    let context = crate::memory::read_word(rings.contexts + 8 * slot as usize) as usize;
    let transfer = (crate::memory::read_word(context + 0x28) & !0xf) as usize;
    let buffer = crate::memory::user_frames_contiguous(1).ok()?;

    // The configuration descriptor, first its nine-byte head to learn how long
    // it is, then the whole of it: interface and endpoint descriptors included,
    // because a device's class lives on the interface, not on the device.
    let request = 0x80u64 | (6 << 8) | (0x0200 << 16) | (9u64 << 48);
    if !control_in(registers, doorbell_array, rings, slot, transfer, buffer, 9, request) {
        return None;
    }
    let total = get_byte(buffer, 2) as usize | ((get_byte(buffer, 3) as usize) << 8);
    if total < 9 || total > 4096 {
        let mut text = abi::fmt::Buf::new();
        text.push_str("usb: port ")
            .push_u64(port as u64)
            .push_str(" says its configuration is ")
            .push_u64(total as u64)
            .push_str(" bytes, which cannot be right\n");
        line(text.as_str().as_bytes());
        return None;
    }
    let request = 0x80u64 | (6 << 8) | (0x0200 << 16) | ((total as u64) << 48);
    if !control_in(registers, doorbell_array, rings, slot, transfer, buffer, total, request) {
        return None;
    }

    // The bytes themselves, sixteen to a line, before anything is made of them:
    // a walk can only be checked against what the device sent, and on a machine
    // nobody here can boot the log is the only copy of that.
    dump_hex("usb: the configuration descriptor, as it arrived", buffer, total.min(128));

    // The descriptors, walked by their own lengths in a crate that is tested on
    // the host: a walk that assumes a fixed stride reads a superspeed companion
    // descriptor as an endpoint, and that mistake is cheap to make and hard to
    // see on a boot.
    if total > CONFIGURATION_BYTES {
        let mut text = abi::fmt::Buf::new();
        text.push_str("usb: DEFECT, port ")
            .push_u64(port as u64)
            .push_str(" sent a configuration of ")
            .push_u64(total as u64)
            .push_str(" bytes, past the ")
            .push_u64(CONFIGURATION_BYTES as u64)
            .push_str(" this driver reads\n");
        line(text.as_str().as_bytes());
        return None;
    }
    let mut bytes = [0u8; CONFIGURATION_BYTES];
    for at in 0..total {
        bytes[at] = get_byte(buffer, at);
    }
    let configuration = match usb::descriptor::configuration(&bytes[..total]) {
        Ok(configuration) => configuration,
        Err(reason) => {
            let mut text = abi::fmt::Buf::new();
            text.push_str("usb: DEFECT, the configuration descriptor does not walk: ")
                .push_str(walk_reason(reason))
                .push_str("\n");
            line(text.as_str().as_bytes());
            return None;
        }
    };
    let interface = match configuration.storage() {
        Some(interface) => *interface,
        None => {
            let mut text = abi::fmt::Buf::new();
            text.push_str("usb: port ")
                .push_u64(port as u64)
                .push_str(" is not a bulk-only disk: interface class ")
                .push_u64(configuration.interfaces[0].class as u64)
                .push_str(" subclass ")
                .push_u64(configuration.interfaces[0].subclass as u64)
                .push_str(" protocol ")
                .push_hex(configuration.interfaces[0].protocol as u64)
                .push_str("\n");
            line(text.as_str().as_bytes());
            return None;
        }
    };
    // The identity this driver matched on, printed rather than implied: mass
    // storage, SCSI transparent command set, bulk-only transport. A log that
    // says "port 1 is a disk" without these three bytes is a log that asks to
    // be trusted.
    let mut text = abi::fmt::Buf::new();
    text.push_str("usb: mass storage initialised: interface class ")
        .push_u64(interface.class as u64)
        .push_str(" subclass ")
        .push_u64(interface.subclass as u64)
        .push_str(" protocol ")
        .push_hex(interface.protocol as u64)
        .push_str(", so this is a bulk-only disk\n");
    line(text.as_str().as_bytes());

    let (in_address, in_max, out_address, out_max) =
        match (interface.bulk_in(), interface.bulk_out()) {
            (Some(input), Some(output)) => (
                input.address,
                input.max_packet,
                output.address,
                output.max_packet,
            ),
            _ => {
                let mut text = abi::fmt::Buf::new();
                text.push_str("usb: DEFECT, port ")
                    .push_u64(port as u64)
                    .push_str(" is a disk without both bulk endpoints: ")
                    .push_u64(interface.endpoint_count as u64)
                    .push_str(" endpoints\n");
                line(text.as_str().as_bytes());
                return None;
            }
        };
    let mut text = abi::fmt::Buf::new();
    text.push_str("usb: port ")
        .push_u64(port as u64)
        .push_str(" is a disk, bulk in ")
        .push_hex(in_address as u64)
        .push_str(" ")
        .push_u64(in_max as u64)
        .push_str(" bytes, bulk out ")
        .push_hex(out_address as u64)
        .push_str(" ")
        .push_u64(out_max as u64)
        .push_str(" bytes\n");
    line(text.as_str().as_bytes());

    let in_dci = ((in_address & 0x0f) as u32) * 2 + 1;
    let out_dci = ((out_address & 0x0f) as u32) * 2;
    let in_ring = BulkRing::new(in_dci)?;
    let out_ring = BulkRing::new(out_dci)?;

    // Who answered: the device descriptor, read here because this is the last
    // point on this ring where a control transfer is safe to add - the
    // configuration is set next, and setting it is what the ring is for.
    print_identity(registers, doorbell_array, rings, slot, port, transfer);
    // The configuration, then the endpoints: a device's endpoints do not exist
    // until it has been told which configuration to be in.
    set_configuration(registers, doorbell_array, rings, slot, transfer);
    if !configure_bulk(registers, doorbell_array, rings, slot, in_dci, in_ring.ring, in_max, out_dci, out_ring.ring, out_max) {
        line(b"usb: DEFECT, the disk's endpoints were refused\n");
        return None;
    }

    let wrapper = crate::memory::user_frames_contiguous(1).ok()?;
    let mut disk = UsbDisk {
        slot,
        event: rings.event,
        event_index: rings.event_index,
        event_cycle: rings.event_cycle,
        // Both are addresses inside the mapped register block: the runtime
        // offset the capability register reports is an offset from the start of
        // the block, not an address, and using it as one faults at 0x1038.
        runtime: registers.window() + runtime,
        doorbell: registers.window() + doorbell_array + 4 * slot as usize,
        in_ring,
        out_ring,
        buffer,
        wrapper,
        tag: 1,
        last_lba: 0,
        block: 0,
        in_max: if in_max == 0 { 512 } else { in_max },
    };

    // How big it is: READ CAPACITY(10) answers eight bytes, the last addressable
    // block and the block length, both big endian.
    let mut command = [0u8; 16];
    command[0] = SCSI_READ_CAPACITY;
    if !bulk_only(&mut disk, &command, 10, 8, true) {
        line(b"usb: DEFECT, the disk would not say how big it is\n");
        return None;
    }
    let mut last = 0u32;
    let mut block = 0u32;
    for byte in 0..4 {
        last = (last << 8) | get_byte(buffer, byte) as u32;
        block = (block << 8) | get_byte(buffer, 4 + byte) as u32;
    }
    disk.last_lba = last;
    disk.block = block;
    let mut text = abi::fmt::Buf::new();
    text.push_str("usb: the disk is ")
        .push_u64(last as u64 + 1)
        .push_str(" blocks of ")
        .push_u64(block as u64)
        .push_str(" bytes\n");
    line(text.as_str().as_bytes());
    Some(disk)
}

/// Adds the two bulk endpoints to the device's context and asks the controller
/// to accept them. Endpoint type 6 is bulk IN, 2 is bulk OUT.
fn configure_bulk(
    registers: &Registers,
    doorbell_array: usize,
    rings: &mut Rings,
    slot: u32,
    in_dci: u32,
    in_ring: usize,
    in_max: usize,
    out_dci: u32,
    out_ring: usize,
    out_max: usize,
) -> bool {
    let input = match crate::memory::user_frames_contiguous(1) {
        Ok(input) => input,
        Err(_) => return false,
    };
    // The slot, and the two endpoints - not endpoint zero, whose context would
    // then be written as all zeros, which the controller refuses.
    write32(input, 4, 1 | (1 << in_dci) | (1 << out_dci));
    // How many contexts the device now has: the highest DCI in use.
    let entries = if in_dci > out_dci { in_dci } else { out_dci };
    write32(input, 32, (entries << 27) | (1 << 20));
    write32(input, 36, 0);
    for (dci, ring, max, kind) in [(in_dci, in_ring, in_max, 6u32), (out_dci, out_ring, out_max, 2u32)] {
        let at = 32 + 32 * dci as usize;
        write32(input, at, (max as u32) << 16);
        write32(input, at + 4, (3 << 1) | (kind << 3));
        write64(input, at + 8, (ring as u64) | 1);
        write32(input, at + 16, max as u32);
    }
    rings.push_command_for(input as u64, 0, TRB_CONFIGURE_ENDPOINT, slot);
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    registers.write(doorbell_array, 0);
    let mut polls = 0u32;
    while polls < 1_000_000 {
        if let Some((status, control)) = rings.pop_event() {
            if (control >> 10) & 0x3f == TRB_COMMAND_COMPLETION {
                let code = (status >> 24) & 0xff;
                let mut text = abi::fmt::Buf::new();
                text.push_str("usb: the disk's endpoints, code ")
                    .push_u64(code as u64)
                    .push_str("\n");
                line(text.as_str().as_bytes());
                return code == 1;
            }
        }
        polls += 1;
    }
    false
}
