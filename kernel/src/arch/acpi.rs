//! Finding the machine's interrupt hardware in the firmware's own tables.
//!
//! The IOAPIC address, its global interrupt base and the interrupt source
//! overrides all live in the MADT, which hangs off the RSDP. None of it is
//! guessed: if the tables say nothing, the answer is "no IOAPIC", not a
//! remembered address.
//!
//! This runs before the kernel takes over the page tables, while the
//! bootloader's direct map still reaches every physical address, including
//! ACPI tables that sit above the top of RAM.

use crate::boot::Handover;

/// What the firmware says about interrupts.
#[derive(Clone, Copy)]
pub struct Machine {
    /// The IOAPIC's physical address and the first global interrupt it owns.
    pub ioapic: Option<(u32, u32)>,
    /// Which global interrupt each of the first 16 legacy IRQs became.
    pub gsi: [u32; 16],
    /// The MADT's own physical address, for the record.
    pub madt: u64,
}

fn read8(offset: usize) -> u8 {
    // SAFETY: the direct map reaches physical memory and the caller passed an
    // address inside a table the firmware described.
    unsafe { ::core::ptr::read_volatile(offset as *const u8) }
}

fn read16(offset: usize) -> u16 {
    unsafe { ::core::ptr::read_volatile(offset as *const u16) }
}

fn read32(offset: usize) -> u32 {
    unsafe { ::core::ptr::read_volatile(offset as *const u32) }
}

fn read64(offset: usize) -> u64 {
    unsafe { ::core::ptr::read_volatile(offset as *const u64) }
}

fn signature(offset: usize) -> [u8; 4] {
    [read8(offset), read8(offset + 1), read8(offset + 2), read8(offset + 3)]
}

fn checksum(offset: usize, length: usize) -> bool {
    let mut sum = 0u8;
    for index in 0..length {
        sum = sum.wrapping_add(read8(offset + index));
    }
    sum == 0
}

/// The RSDP, searched for where the specification says it can be: the first
/// kilobyte of the extended BIOS data area, then the BIOS read-only area.
///
/// Everything is reached through `reach`, because the BIOS area is not in the
/// kernel's direct map and the firmware's tables can sit above the top of RAM.
fn rsdp(reach: &impl Fn(usize, usize) -> Option<usize>) -> Option<usize> {
    let ebda = reach(0x40E, 2).map(|at| (read16(at) as usize) << 4).unwrap_or(0);
    for (physical, len) in [(ebda, 1024usize), (0xE_0000, 0x2_0000)] {
        if physical == 0 {
            continue;
        }
        let Some(base) = reach(physical, len) else {
            continue;
        };
        let mut at = 0;
        while at + 20 <= len {
            if signature(base + at) == *b"RSD "
                && signature(base + at + 4) == *b"PTR "
                && checksum(base + at, 20)
            {
                return Some(base + at);
            }
            at += 16;
        }
    }
    None
}

/// Reads the machine's interrupt description out of the firmware tables.
pub fn discover(reach: impl Fn(usize, usize) -> Option<usize>, hint: usize) -> Option<Machine> {
    // The bootloader knows where the firmware put the RSDP; under UEFI it is
    // not in the BIOS area at all, so its answer comes first and the legacy
    // search is only the fallback.
    let rsdp = match reach(hint, 36) {
        Some(at) if hint != 0 && signature(at) == *b"RSD " && signature(at + 4) == *b"PTR " => at,
        _ => rsdp(&reach)?,
    };
    let revision = read8(rsdp + 15);
    let (root_physical, entry_size) = if revision >= 2 {
        (read64(rsdp + 24) as usize, 8)
    } else {
        (read32(rsdp + 16) as usize, 4)
    };
    if root_physical == 0 {
        return None;
    }
    let root = reach(root_physical, 36)?;
    let length = read32(root + 4) as usize;
    let count = (length.saturating_sub(36)) / entry_size;
    let mut madt_physical = 0usize;
    for index in 0..count {
        let entry = root + 36 + index * entry_size;
        let address = if entry_size == 8 {
            read64(entry) as usize
        } else {
            read32(entry) as usize
        };
        if address == 0 {
            continue;
        }
        let Some(table) = reach(address, 8) else {
            continue;
        };
        if signature(table) == *b"APIC" {
            madt_physical = address;
            break;
        }
    }
    if madt_physical == 0 {
        return None;
    }
    let madt = reach(madt_physical, 44)?;

    let mut gsi = [0u32; 16];
    for (irq, slot) in gsi.iter_mut().enumerate() {
        *slot = irq as u32;
    }
    let mut ioapic = None;
    let length = read32(madt + 4) as usize;
    let mut at = madt + 44;
    let end = madt + length;
    while at + 2 <= end {
        let kind = read8(at);
        let size = read8(at + 1) as usize;
        if size < 2 {
            break;
        }
        match kind {
            // IOAPIC: id, address, global interrupt base.
            1 => {
                let address = read32(at + 4);
                let base = read32(at + 8);
                if ioapic.is_none() {
                    ioapic = Some((address, base));
                }
            }
            // Interrupt source override: bus, source IRQ, global interrupt.
            2 => {
                let source = read8(at + 3) as usize;
                let target = read32(at + 4);
                if source < 16 {
                    gsi[source] = target;
                }
            }
            _ => {}
        }
        at += size;
    }

    Some(Machine {
        ioapic,
        gsi,
        madt: madt_physical as u64,
    })
}
