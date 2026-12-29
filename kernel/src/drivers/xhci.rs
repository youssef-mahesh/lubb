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
}

fn line(bytes: &[u8]) {
    // SAFETY: every caller passes a slice of ASCII it built itself.
    debug_print(unsafe { core::str::from_utf8_unchecked(bytes) });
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
    let window = match crate::memory::map_mmio(bar as usize, 1) {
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
    Summary {
        ports: ports as u32,
        devices: connected,
        enabled: enabled_ports,
    }
}
