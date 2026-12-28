//! The local APIC and the IOAPIC: where interrupts come from now.
//!
//! The 8259 pair is masked and left alone. Masking is reversible; removing it
//! would not be, and a machine that cannot get its interrupts back is a machine
//! that has to be rebooted to find out why.
//!
//! Both devices are memory-mapped, and neither lives in RAM, so neither is
//! reachable through the direct map. Each gets its own window of address space
//! from `memory::map_mmio`.

use crate::arch::acpi::Machine;
use crate::memory;

const MSR_APIC_BASE: u32 = 0x1B;

const LAPIC_ID: usize = 0x20;
const LAPIC_VERSION: usize = 0x30;
const LAPIC_TPR: usize = 0x80;
const LAPIC_EOI: usize = 0xB0;
const LAPIC_SVR: usize = 0xF0;
const LAPIC_LVT_TIMER: usize = 0x320;
const LAPIC_LVT_LINT0: usize = 0x350;
const LAPIC_LVT_LINT1: usize = 0x360;
const LAPIC_LVT_ERROR: usize = 0x370;
const LAPIC_TIMER_INIT: usize = 0x380;
const LAPIC_TIMER_CURRENT: usize = 0x390;
const LAPIC_TIMER_DIVIDE: usize = 0x3E0;

/// The vector the local APIC reports spurious interrupts on.
pub const SPURIOUS: u8 = 0xFF;

fn rdmsr(register: u32) -> u64 {
    let low: u32;
    let high: u32;
    // SAFETY: reading a model-specific register has no side effects.
    unsafe {
        ::core::arch::asm!("rdmsr", in("ecx") register, out("eax") low, out("edx") high,
            options(nomem, nostack, preserves_flags));
    }
    ((high as u64) << 32) | low as u64
}

fn wrmsr(register: u32, value: u64) {
    // SAFETY: writing the APIC base register is the documented way to enable
    // the local APIC, and the caller passes a value derived from its own read.
    unsafe {
        ::core::arch::asm!("wrmsr", in("ecx") register,
            in("eax") value as u32, in("edx") (value >> 32) as u32,
            options(nomem, nostack, preserves_flags));
    }
}

fn cpuid_has_apic() -> bool {
    // The intrinsic rather than inline assembly: CPUID writes ebx, and LLVM
    // will not let ebx be an operand, so hand-rolled asm either loses a live
    // register or needs a push and a pop around it.
    // SAFETY: leaf 1 always exists on x86_64.
    let leaf = unsafe { ::core::arch::x86_64::__cpuid(1) };
    leaf.edx & (1 << 9) != 0
}

/// One IOAPIC, addressed through its two registers.
pub struct IoApic {
    base: usize,
    gsi_base: u32,
}

impl IoApic {
    fn read(&self, index: u8) -> u32 {
        // SAFETY: the window was mapped writable and not cached for exactly
        // these two registers.
        unsafe {
            ::core::ptr::write_volatile(self.base as *mut u32, index as u32);
            ::core::ptr::read_volatile((self.base + 0x10) as *const u32)
        }
    }

    fn write(&self, index: u8, value: u32) {
        // SAFETY: as above.
        unsafe {
            ::core::ptr::write_volatile(self.base as *mut u32, index as u32);
            ::core::ptr::write_volatile((self.base + 0x10) as *mut u32, value);
        }
    }

    pub fn id(&self) -> u32 {
        self.read(0) >> 24
    }

    pub fn version(&self) -> u32 {
        self.read(1) & 0xFF
    }

    /// How many redirection entries this IOAPIC has.
    pub fn entries(&self) -> u32 {
        ((self.read(1) >> 16) & 0xFF) + 1
    }

    /// Points a global interrupt at a vector on one CPU, or masks it.
    pub fn route(&self, gsi: u32, vector: u8, destination: u32, masked: bool) {
        let index = (gsi - self.gsi_base) as u8;
        if index as u32 >= self.entries() {
            return;
        }
        let low = (vector as u32) | (if masked { 1 << 16 } else { 0 });
        let high = destination << 24;
        self.write(index * 2 + 0x10, low);
        self.write(index * 2 + 0x11, high);
    }

    pub fn mask(&self, gsi: u32) {
        let index = (gsi - self.gsi_base) as u8;
        if index as u32 >= self.entries() {
            return;
        }
        let low = self.read(index * 2 + 0x10);
        self.write(index * 2 + 0x10, low | (1 << 16));
    }
}

/// The interrupt hardware, once it is up.
pub struct Apic {
    base: usize,
    pub ioapic: Option<IoApic>,
    pub id: u32,
    pub version: u32,
    pub gsi: [u32; 16],
    pub spurious_seen: u32,
}

fn read(base: usize, register: usize) -> u32 {
    // SAFETY: `base` is the mapped LAPIC page.
    unsafe { ::core::ptr::read_volatile((base + register) as *const u32) }
}

fn write(base: usize, register: usize, value: u32) {
    // SAFETY: as above.
    unsafe { ::core::ptr::write_volatile((base + register) as *mut u32, value) };
}

/// Masks the legacy 8259 pair, both of them, every line.
fn mask_pic() {
    // SAFETY: writing the interrupt mask registers has no side effects beyond
    // masking, and the IOAPIC takes over the routing below.
    unsafe {
        ::core::arch::asm!("out dx, al", in("dx") 0x21u16, in("al") 0xFFu8, options(nomem, nostack, preserves_flags));
        ::core::arch::asm!("out dx, al", in("dx") 0xA1u16, in("al") 0xFFu8, options(nomem, nostack, preserves_flags));
    }
}

/// Brings up the local APIC, finds the IOAPIC and masks every line on it.
pub fn init(machine: &Machine) -> Result<Apic, &'static str> {
    if !cpuid_has_apic() {
        return Err("apic: this CPU reports no local APIC");
    }
    mask_pic();

    let base = rdmsr(MSR_APIC_BASE);
    if base & (1 << 11) == 0 {
        wrmsr(MSR_APIC_BASE, base | (1 << 11));
    }
    let physical = (base & 0xFFFF_F000) as usize;
    let page = memory::map_mmio(physical, 1)?;

    // Spurious vector 0xFF and the APIC enabled: the software-enable bit is
    // what lets it deliver anything at all.
    write(page, LAPIC_SVR, 0x100 | SPURIOUS as u32);
    write(page, LAPIC_TPR, 0);
    // Nothing else may interrupt us yet.
    write(page, LAPIC_LVT_TIMER, 1 << 16);
    write(page, LAPIC_LVT_LINT0, 1 << 16);
    write(page, LAPIC_LVT_LINT1, 1 << 16);
    write(page, LAPIC_LVT_ERROR, 1 << 16);

    let ioapic = match machine.ioapic {
        Some((address, gsi_base)) => {
            let window = memory::map_mmio(address as usize, 1)?;
            let ioapic = IoApic { base: window, gsi_base };
            // Every line masked until something asks for it.
            for gsi in 0..ioapic.entries() {
                ioapic.mask(gsi_base + gsi);
            }
            Some(ioapic)
        }
        None => None,
    };

    Ok(Apic {
        base: page,
        ioapic,
        id: read(page, LAPIC_ID) >> 24,
        version: read(page, LAPIC_VERSION) & 0xFF,
        gsi: machine.gsi,
        spurious_seen: 0,
    })
}

impl Apic {
    pub fn eoi(&self) {
        write(self.base, LAPIC_EOI, 0);
    }

    pub fn id(&self) -> u32 {
        self.id
    }
}
