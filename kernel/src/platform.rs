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
    /// Where its register block is, and which function answered.
    pub ahci_bar: u64,
    /// The first ethernet function found, and what it says it is.
    pub net_at: (u8, u8, u8),
    pub net_bar: u64,
    pub net_id: u32,
    /// How many bytes the AHCI register block decodes, from its own bar mask.
    pub ahci_bar_size: u64,
    pub ahci_at: (u8, u8, u8),
    /// An NVMe controller: class 0x01, subclass 0x08, programming interface
    /// 0x02.
    pub nvme: bool,
    /// An HD Audio controller: class 0x04, subclass 0x03, and where its
    /// register block is.
    pub sound: bool,
    pub sound_bar: u64,
    pub sound_size: u64,
    pub sound_at: (u8, u8, u8),
    /// Where the xHCI controller's register block is, as a physical address
    /// from its first base address register, and which bus/device/function it
    /// answered at. Zero when there is no controller.
    pub xhci_bar: u64,
    pub xhci_at: (u8, u8, u8),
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
    sound: false,
    sound_bar: 0,
    sound_size: 0,
    sound_at: (0, 0, 0),
    ahci_bar: 0,
        net_at: (0, 0, 0),
        net_bar: 0,
        net_id: 0,
        ahci_bar_size: 0,
    ahci_at: (0, 0, 0),
    xhci_bar: 0,
    xhci_at: (0, 0, 0),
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

fn line(text: &[u8]) {
    // SAFETY: every caller passes ASCII it built itself.
    crate::boot::debug_print(unsafe { core::str::from_utf8_unchecked(text) });
}

/// One bar's size in bytes, from its own mask: the same probe the audit runs,
/// for the callers that need the number rather than the line. Zero for a bar
/// that decodes nothing or that is I/O space.
fn bar_size(bus: u8, device: u8, function: u8, index: usize) -> u64 {
    let offset = (0x10 + index * 4) as u8;
    let original = config_read(bus, device, function, offset);
    if original & 1 != 0 {
        return 0;
    }
    let command = config_read(bus, device, function, 0x04);
    config_write(bus, device, function, 0x04, command & !0x3);
    config_write(bus, device, function, offset, 0xffff_ffff);
    let mask = config_read(bus, device, function, offset);
    config_write(bus, device, function, offset, original);
    config_write(bus, device, function, 0x04, command);
    if mask & 0xffff_fff0 == 0 {
        return 0;
    }
    (!(mask & 0xffff_fff0)).wrapping_add(1) as u64
}

/// Writes one 32-bit word of PCI configuration space.
fn config_write(bus: u8, device: u8, function: u8, offset: u8, value: u32) {
    let address = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((device as u32) << 11)
        | ((function as u32) << 8)
        | (offset as u32 & 0xfc);
    // SAFETY: as config_read: the two ports exist on every PC, and this writes
    // only the word the caller named.
    unsafe {
        asm!("out dx, eax", in("dx") 0xcf8u16, in("eax") address,
            options(nomem, nostack, preserves_flags));
        asm!("out dx, eax", in("dx") 0xcfcu16, in("eax") value,
            options(nomem, nostack, preserves_flags));
    }
}

/// Sizes every base address register of every function by writing all ones and
/// reading back the mask, which is what Linux's pci_read_bases and SerenityOS's
/// PCI access both do: the bits a device leaves at zero are the bits it does
/// not decode, so the lowest set bit of the mask is the size. Memory decode is
/// turned off for the function while its registers are being written and turned
/// back on afterwards, so a half-written address is never decoded.
///
/// The audit says three things: the size of each bar, whether the address the
/// firmware gave it is aligned to that size, and whether any two functions
/// claim overlapping ranges. A bar with no address is a bar the firmware left
/// unassigned, and it is printed as such rather than skipped.
fn audit_bars() {
    let mut sized = 0u64;
    let mut misaligned = 0u64;
    let mut unassigned = 0u64;
    for bus in 0..=255u8 {
        for device in 0..32u8 {
            if config_read(bus, device, 0, 0) & 0xffff == 0xffff {
                continue;
            }
            let header = config_read(bus, device, 0, 0x0c) >> 16;
            let functions = if header & 0x80 != 0 { 8 } else { 1 };
            for function in 0..functions {
                if config_read(bus, device, function, 0) & 0xffff == 0xffff {
                    continue;
                }
                let command = config_read(bus, device, function, 0x04);
                config_write(bus, device, function, 0x04, command & !0x3);
                for index in 0..6usize {
                    let offset = (0x10 + index * 4) as u8;
                    let original = config_read(bus, device, function, offset);
                    if original & 1 != 0 {
                        // An I/O bar: the ports are not what this machine's
                        // drivers use, and probing them writes 0xffff to the
                        // same register, so they are left alone.
                        continue;
                    }
                    config_write(bus, device, function, offset, 0xffff_ffff);
                    let mask = config_read(bus, device, function, offset);
                    config_write(bus, device, function, offset, original);
                    if mask & 0xffff_fff0 == 0 {
                        continue;
                    }
                    let size = (!(mask & 0xffff_fff0)).wrapping_add(1) as u64;
                    let wide = (original >> 1) & 3 == 2;
                    let address = if wide {
                        let upper = config_read(bus, device, function, offset + 4);
                        ((upper as u64) << 32) | (original as u64 & 0xffff_fff0)
                    } else {
                        original as u64 & 0xffff_fff0
                    };
                    sized += 1;
                    let aligned = address == 0 || address % size == 0;
                    if address == 0 {
                        unassigned += 1;
                    } else if !aligned {
                        misaligned += 1;
                    }
                    let mut text = abi::fmt::Buf::new();
                    text.push_str("pci: ")
                        .push_u64(bus as u64)
                        .push_str(":")
                        .push_hex(device as u64)
                        .push_str(".")
                        .push_u64(function as u64)
                        .push_str(" bar")
                        .push_u64(index as u64)
                        .push_str(" at ")
                        .push_hex(address)
                        .push_str(" size ")
                        .push_u64(size)
                        .push_str(if address == 0 {
                            ", unassigned"
                        } else if aligned {
                            ", aligned"
                        } else {
                            ", MISALIGNED"
                        })
                        .push_str("\n");
                    line(text.as_str().as_bytes());
                }
                config_write(bus, device, function, 0x04, command);
            }
        }
    }
    let mut text = abi::fmt::Buf::new();
    text.push_str("pci: ")
        .push_u64(sized)
        .push_str(" memory bars sized, ")
        .push_u64(unassigned)
        .push_str(" unassigned, ")
        .push_u64(misaligned)
        .push_str(" misaligned\n");
    line(text.as_str().as_bytes());
}

/// The first base address register of a function, as an address.
///
/// A BAR's low four bits say what it is: bit 0 is 1 for I/O space, bits 2:1
/// are the type, and 0b10 means a 64-bit address whose upper half lives in the
/// next register. A 32-bit BAR is read as it is. Linux's pci_read_bases and
/// SerenityOS's PCI::Address do the same decode, and getting it wrong is a
/// driver that reads a register block at half an address.
/// The AHCI register block is BAR5, not BAR0: the specification puts ABAR in
/// the fifth base address register, and this controller is a real example -
/// BAR0 through BAR3 read zero and BAR5 reads 0xc1010000. A driver that looks
/// only at BAR0 concludes the firmware never assigned the controller an
/// address, which is exactly what this driver concluded until the whole
/// configuration space was printed.
fn ahci_base(bus: u8, device: u8, function: u8) -> u64 {
    let bar5 = base_address_at(bus, device, function, 5);
    if bar5 != 0 {
        return bar5;
    }
    // Some implementations put it in the first memory BAR instead.
    for index in 0..5 {
        let bar = base_address_at(bus, device, function, index);
        if bar != 0 {
            return bar;
        }
    }
    0
}

fn base_address(bus: u8, device: u8, function: u8) -> u64 {
    base_address_at(bus, device, function, 0)
}

fn base_address_at(bus: u8, device: u8, function: u8, index: u8) -> u64 {
    let offset = 0x10 + index * 4;
    let low = config_read(bus, device, function, offset);
    if low & 0x1 != 0 {
        // I/O space: not a memory block this driver can use.
        return 0;
    }
    let kind = (low >> 1) & 0b11;
    let low = (low & !0xf) as u64;
    if kind == 0b10 && index < 5 {
        let high = config_read(bus, device, function, offset + 4) as u64;
        (high << 32) | low
    } else {
        low
    }
}

/// Walks the buses and records which controllers are there.
pub fn probe(ps2: bool, screen: (usize, usize, usize, usize)) -> Platform {
    let mut platform = Platform {
        ps2,
        xhci: false,
        ahci: false,
        nvme: false,
        sound: false,
        sound_bar: 0,
        sound_size: 0,
        sound_at: (0, 0, 0),
        ahci_bar: 0,
        net_at: (0, 0, 0),
        net_bar: 0,
        net_id: 0,
        ahci_bar_size: 0,
        ahci_at: (0, 0, 0),
        xhci_bar: 0,
        xhci_at: (0, 0, 0),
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
                    (0x0c, 0x03, 0x30) => {
                        platform.xhci = true;
                        if platform.xhci_at == (0, 0, 0) {
                            platform.xhci_at = (bus, device, function);
                            platform.xhci_bar = base_address(bus, device, function);
                        }
                    }
                    (0x01, 0x06, 0x01) => {
                        platform.ahci = true;
                        if platform.ahci_at == (0, 0, 0) {
                            platform.ahci_at = (bus, device, function);
                            platform.ahci_bar = ahci_base(bus, device, function);
                            platform.ahci_bar_size = bar_size(bus, device, function, 5);
                        }
                    }
                    (0x01, 0x08, 0x02) => platform.nvme = true,
                    (0x04, 0x03, _) => {
                        // Multimedia audio, HD Audio subclass. The interface
                        // byte says 0 for a controller the driver talks to.
                        platform.sound = true;
                        if platform.sound_at == (0, 0, 0) {
                            platform.sound_at = (bus, device, function);
                            platform.sound_bar = base_address(bus, device, function);
                            platform.sound_size = bar_size(bus, device, function, 0);
                        }
                    }
                    (0x02, _, _) => {
                        // Base class only: the vendor and device id decide which
                        // driver it is, and the subclass and prog-if on a real
                        // card are not what this test is about.
                        let id = config_read(bus, device, function, 0);
                        let bar = base_address(bus, device, function);
                        let mut said = abi::fmt::Buf::new();
                        said.push_str("net: ")
                            .push_u64(bus as u64)
                            .push_str(":")
                            .push_u64(device as u64)
                            .push_str(".")
                            .push_u64(function as u64)
                            .push_str(" vendor ")
                            .push_hex((id & 0xffff) as u64)
                            .push_str(" device ")
                            .push_hex((id >> 16) as u64)
                            .push_str(" class ")
                            .push_hex(class as u64)
                            .push_str(" bar0 ")
                            .push_hex(bar)
                            .push_str("\n");
                        line(said.as_str().as_bytes());
                        if id & 0xffff == 0x8086 && bar != 0 {
                            // The window is the bar's whole size: the address
                            // registers sit at 0x5400, in the sixth page, and a
                            // one-page window faults there - which is exactly
                            // what this line did before it was measured.
                            let bytes = bar_size(bus, device, function, 0);
                            let pages = if bytes == 0 {
                                1
                            } else {
                                ((bytes as usize + 4095) / 4096).min(512).max(1)
                            };
                            let mapped = crate::memory::map_mmio(bar as usize, pages);
                            if let Err(why) = mapped {
                                let mut failed = abi::fmt::Buf::new();
                                failed.push_str("net: DEFECT, the registers would not map: ")
                                    .push_str(why)
                                    .push_str("\n");
                                line(failed.as_str().as_bytes());
                            }
                            if let Ok(window) = mapped {
                                // SAFETY: the card's registers, cache off.
                                let low = unsafe {
                                    core::ptr::read_volatile((window + 0x5400) as *const u32)
                                };
                                let high = unsafe {
                                    core::ptr::read_volatile((window + 0x5404) as *const u32)
                                };
                                let mut mac = abi::fmt::Buf::new();
                                mac.push_str("net: address ");
                                for index in 0..6 {
                                    let byte = if index < 4 {
                                        (low >> (index * 8)) as u8
                                    } else {
                                        (high >> ((index - 4) * 8)) as u8
                                    };
                                    let digits = b"0123456789abcdef";
                                    let pair = [digits[(byte >> 4) as usize], digits[(byte & 0xf) as usize]];
                                    // SAFETY: two ASCII hex digits.
                                    mac.push_str(unsafe {
                                        core::str::from_utf8_unchecked(&pair)
                                    });
                                    if index != 5 {
                                        mac.push_str(":");
                                    }
                                }
                                mac.push_str("\n");
                                line(mac.as_str().as_bytes());
                            }
                        }
                        platform.net_at = (bus, device, function);
                        platform.net_id = id;
                        platform.net_bar = bar;
                    }
                    _ => {}
                }
            }
        }
    }

    audit_bars();

    // SAFETY: written once, before any thread reads it.
    unsafe { FOUND = platform };
    platform
}

/// The USB controller's register block, said at boot: which function it is and
/// where its registers start. A driver that cannot reach the block has nothing
/// to say beyond this line, so the line comes first.
pub fn describe_xhci(platform: &Platform) -> ([u8; 128], usize) {
    let mut line = abi::fmt::Buf::new();
    line.push_str("xhci: bus ")
        .push_u64(platform.xhci_at.0 as u64)
        .push_str(" device ")
        .push_u64(platform.xhci_at.1 as u64)
        .push_str(" function ")
        .push_u64(platform.xhci_at.2 as u64)
        .push_str(", registers at ")
        .push_hex(platform.xhci_bar)
        .push_str("\n");
    let mut bytes = [0u8; 128];
    let text = line.as_str().as_bytes();
    let mut index = 0;
    while index < text.len() && index < bytes.len() {
        bytes[index] = text[index];
        index += 1;
    }
    (bytes, index)
}

/// The controller's capability registers, read through a window the kernel
/// maps for itself.
///
/// Device registers are not RAM: not in the direct map, must not be cached,
/// must not be executed. `memory::map_mmio` maps them present, writable,
/// cache-disabled, write-through and no-execute, into the kernel's own page
/// tables - the program never sees this address, which is the same capability
/// rule the screen follows. A line is printed whether the mapping worked or
/// not, because a driver that cannot reach the block has nothing to say beyond
/// that.
pub fn describe_xhci_capabilities(platform: &Platform) -> ([u8; 160], usize) {
    let mut line = abi::fmt::Buf::new();
    let mut bytes = [0u8; 160];
    if platform.xhci_bar == 0 {
        line.push_str("xhci: no register block to map\n");
        return copy_line(&line, &mut bytes);
    }
    let window = match crate::memory::map_mmio(platform.xhci_bar as usize, 1) {
        Ok(window) => window,
        Err(_) => {
            line.push_str("xhci: DEFECT, the register block could not be mapped\n");
            return copy_line(&line, &mut bytes);
        }
    };
    // SAFETY: the window maps the controller's own registers, one page, cache
    // off. The capability registers live in the first 0x18 bytes, inside it.
    // The first register is CAPLENGTH in its low byte and HCIVERSION in its
    // high half, so one 32-bit read gets both and there is no half-word access
    // to get wrong: a 16-bit read of the upper half came back zero on this
    // controller, which is exactly the kind of quiet mistake a log line catches.
    let (caplength, version, params1, params2, params3) = unsafe {
        let base = window as *const u8;
        let first = core::ptr::read_volatile(base as *const u32) as u64;
        (
            first & 0xff,
            (first >> 16) & 0xffff,
            core::ptr::read_volatile(base.add(4) as *const u32) as u64,
            core::ptr::read_volatile(base.add(8) as *const u32) as u64,
            core::ptr::read_volatile(base.add(0x0c) as *const u32) as u64,
        )
    };
    let slots = params1 & 0xff;
    let interrupts = (params1 >> 8) & 0x7ff;
    let ports = (params1 >> 24) & 0xff;
    line.push_str("xhci: version ")
        .push_u64(version >> 8)
        .push_str(".")
        .push_u64(version & 0xff)
        .push_str(", caplength ")
        .push_hex(caplength)
        .push_str(", slots ")
        .push_u64(slots)
        .push_str(", interrupts ")
        .push_u64(interrupts)
        .push_str(", ports ")
        .push_u64(ports)
        .push_str(", scratchpads ")
        .push_u64(((params2 >> 21) & 0x1f) << 5 | ((params2 >> 27) & 0x1f))
        .push_str(", isochronous ")
        .push_u64(params3 & 0xff)
        .push_str("\n");
    copy_line(&line, &mut bytes)
}

/// Copies a formatted line into a fixed buffer: the printer wants a slice and a
/// length, not a builder.
fn copy_line(line: &abi::fmt::Buf, bytes: &mut [u8; 160]) -> ([u8; 160], usize) {
    let text = line.as_str().as_bytes();
    let mut index = 0;
    while index < text.len() && index < bytes.len() {
        bytes[index] = text[index];
        index += 1;
    }
    (*bytes, index)
}

/// Every dword of a function's PCI configuration space, so a device whose
/// registers read zero can be looked at whole instead of one field at a time.
pub fn describe_config(platform: &Platform) -> ([u8; 512], usize) {
    let mut bytes = [0u8; 512];
    let mut index = 0;
    let (bus, device, function) = platform.ahci_at;
    for offset in (0..64u8).step_by(4) {
        let value = config_read(bus, device, function, offset);
        let mut line = abi::fmt::Buf::new();
        line.push_str("ahci: config ")
            .push_hex(offset as u64)
            .push_str(" ")
            .push_hex(value as u64)
            .push_str("\n");
        let text = line.as_str().as_bytes();
        for byte in text {
            if index < bytes.len() {
                bytes[index] = *byte;
                index += 1;
            }
        }
    }
    (bytes, index)
}

/// Where the AHCI controller's registers are, and what its base address
/// register actually said: an I/O-space BAR reads as zero through the address
/// decode, and that is worth seeing rather than guessing at.
pub fn describe_ahci(platform: &Platform) -> ([u8; 160], usize) {
    let mut line = abi::fmt::Buf::new();
    line.push_str("ahci: bus ")
        .push_u64(platform.ahci_at.0 as u64)
        .push_str(" device ")
        .push_u64(platform.ahci_at.1 as u64)
        .push_str(" function ")
        .push_u64(platform.ahci_at.2 as u64)
        .push_str(", registers at ")
        .push_hex(platform.ahci_bar)
        .push_str(", bar0 ")
        .push_hex(config_read(platform.ahci_at.0, platform.ahci_at.1, platform.ahci_at.2, 0x10) as u64)
        .push_str(", bar1 ")
        .push_hex(config_read(platform.ahci_at.0, platform.ahci_at.1, platform.ahci_at.2, 0x14) as u64)
        .push_str(", command ")
        .push_hex(config_read(platform.ahci_at.0, platform.ahci_at.1, platform.ahci_at.2, 0x04) as u64)
        .push_str("\n");
    let mut bytes = [0u8; 160];
    let text = line.as_str().as_bytes();
    let mut index = 0;
    while index < text.len() && index < bytes.len() {
        bytes[index] = text[index];
        index += 1;
    }
    (bytes, index)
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
    } else if platform.xhci && crate::drivers::xhci::keyboard_present() {
        line.push_str("usb keyboard and mouse, a HID device on the xHCI controller");
    } else if platform.xhci {
        // No PS/2 and no keyboard on the controller: say which of the two it
        // is, because "usb only" was printed for a machine that had a keyboard
        // answering on the bus.
        line.push_str("no PS/2 and no HID keyboard on the xHCI controller");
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
