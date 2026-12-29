//! The platform layer: one place that works out what machine this is.
//!
//! Every driver above this file answers the same questions in its own way, and
//! every part of the system that needs one of them asks here instead of
//! knowing which. What is probed is what can be probed honestly today: the
//! screen the firmware handed over, whether the 8042 answered, and which PCI
//! controllers are on the bus. The list is not the point - the point is that
//! there is one list, and it is written once at boot.
//!
//! Nothing here is invented: a controller is "present" when the PCI
//! configuration space says its class, subclass and programming interface are
//! there, which is how Linux's `pci_device_id` tables and SerenityOS's
//! `PCI::enumerate` both decide it.

use core::arch::asm;

/// What this machine has, as one value.
#[derive(Clone, Copy)]
pub struct Platform {
    /// The 8042 answered at 0x64 and both ports came up.
    pub ps2: bool,
    /// A USB controller that speaks xHCI: class 0x0c, subclass 0x03,
    /// programming interface 0x30.
    pub xhci: bool,
    /// An AHCI controller: class 0x01, subclass 0x06, programming interface
    /// 0x01.
    pub ahci: bool,
    /// An NVMe controller: class 0x01, subclass 0x08, programming interface
    /// 0x02.
    pub nvme: bool,
    /// The screen, as the firmware left it.
    pub screen_width: usize,
    pub screen_height: usize,
    pub screen_stride: usize,
    pub bytes_per_pixel: usize,
}

impl Platform {
    /// The same facts as a bit field, for the machine page: a program reads a
    /// number rather than a struct, because the page is slots. The bits
    /// themselves are defined in the ABI, because both sides read them.
    pub fn bits(&self) -> u64 {
        use abi::machine::{PLATFORM_AHCI, PLATFORM_NVME, PLATFORM_PS2, PLATFORM_XHCI};
        (if self.ps2 { PLATFORM_PS2 } else { 0 })
            | (if self.xhci { PLATFORM_XHCI } else { 0 })
            | (if self.ahci { PLATFORM_AHCI } else { 0 })
            | (if self.nvme { PLATFORM_NVME } else { 0 })
    }
}

static mut FOUND: Platform = Platform {
    ps2: false,
    xhci: false,
    ahci: false,
    nvme: false,
    screen_width: 0,
    screen_height: 0,
    screen_stride: 0,
    bytes_per_pixel: 0,
};

/// What was found at boot. Before `probe` runs, everything is absent, which is
/// the safe answer: a caller that asks early is told the machine has nothing
/// rather than being told it has something that was never looked for.
pub fn found() -> Platform {
    // SAFETY: written once, in probe, before any thread reads it.
    unsafe { FOUND }
}

/// Reads one 32-bit word of PCI configuration space.
fn config_read(bus: u8, device: u8, function: u8, offset: u8) -> u32 {
    let address = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((device as u32) << 11)
        | ((function as u32) << 8)
        | (offset as u32 & 0xfc);
    // SAFETY: 0xcf8 and 0xcfc are the configuration address and data ports,
    // they exist on every PC, and reading them has no side effects.
    unsafe {
        asm!("out dx, eax", in("dx") 0xcf8u16, in("eax") address,
            options(nomem, nostack, preserves_flags));
        let value: u32;
        asm!("in eax, dx", in("dx") 0xcfcu16, out("eax") value,
            options(nomem, nostack, preserves_flags));
        value
    }
}

/// Walks the buses and records which controllers are there.
pub fn probe(ps2: bool, screen: (usize, usize, usize, usize)) -> Platform {
    let mut platform = Platform {
        ps2,
        xhci: false,
        ahci: false,
        nvme: false,
        screen_width: screen.0,
        screen_height: screen.1,
        screen_stride: screen.2,
        bytes_per_pixel: screen.3,
    };

    for bus in 0..=255u8 {
        for device in 0..32u8 {
            let identity = config_read(bus, device, 0, 0);
            if identity & 0xffff == 0xffff {
                continue;
            }
            // A device that says it has more than one function has them; one
            // that does not is one function and the rest of the eight reads
            // would be the same answer.
            let header = config_read(bus, device, 0, 0x0c) >> 16;
            let functions = if header & 0x80 != 0 { 8 } else { 1 };
            for function in 0..functions {
                let class = config_read(bus, device, function, 0x08);
                let base = (class >> 24) & 0xff;
                let sub = (class >> 16) & 0xff;
                let interface = (class >> 8) & 0xff;
                match (base, sub, interface) {
                    (0x0c, 0x03, 0x30) => platform.xhci = true,
                    (0x01, 0x06, 0x01) => platform.ahci = true,
                    (0x01, 0x08, 0x02) => platform.nvme = true,
                    _ => {}
                }
            }
        }
    }

    // SAFETY: written once, before any thread reads it.
    unsafe { FOUND = platform };
    platform
}

/// Which input path the system will take, said once at boot.
///
/// The platform layer is the only place that knows this, and a person reading
/// a boot log on a machine nobody has booted before wants one line that says
/// whether the machine was understood: ps2 when the 8042 answered, usb when
/// there is a USB controller and no PS/2 (a path that exists in the log
/// before it exists as a driver, and says so), none when there is neither.
pub fn describe_input(platform: &Platform) -> ([u8; 128], usize) {
    let mut line = abi::fmt::Buf::new();
    line.push_str("input: ");
    if platform.ps2 {
        line.push_str("ps2 keyboard and mouse, the 8042 answered");
    } else if platform.xhci {
        line.push_str("usb only, an xHCI controller with no HID driver yet");
    } else {
        line.push_str("none, no PS/2 and no USB controller");
    }
    line.push_str("\n");
    let mut bytes = [0u8; 128];
    let text = line.as_str().as_bytes();
    let mut index = 0;
    while index < text.len() && index < bytes.len() {
        bytes[index] = text[index];
        index += 1;
    }
    (bytes, index)
}

/// One line saying what the machine has, so a boot log can be read without a
/// driver having to speak first.
pub fn describe(platform: &Platform) -> ([u8; 128], usize) {
    let mut line = abi::fmt::Buf::new();
    line.push_str("platform: screen ")
        .push_u64(platform.screen_width as u64)
        .push_str("x")
        .push_u64(platform.screen_height as u64)
        .push_str(" stride ")
        .push_u64(platform.screen_stride as u64)
        .push_str(" bpp ")
        .push_u64(platform.bytes_per_pixel as u64)
        .push_str(", ");
    if platform.ps2 {
        line.push_str("ps2 ");
    }
    if platform.xhci {
        line.push_str("xhci ");
    }
    if platform.ahci {
        line.push_str("ahci ");
    }
    if platform.nvme {
        line.push_str("nvme ");
    }
    if platform.bits() == 0 {
        line.push_str("no controller");
    }
    line.push_str("\n");
    let mut bytes = [0u8; 128];
    let text = line.as_str().as_bytes();
    let mut index = 0;
    while index < text.len() && index < bytes.len() {
        bytes[index] = text[index];
        index += 1;
    }
    (bytes, index)
}
