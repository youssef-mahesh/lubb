//! The architecture: the parts that are x86_64 and nothing else.
//!
//! The clock is the TSC and the CMOS RTC, power is the ACPI shutdown port, and
//! the port IO the drivers use lives here. Anything above this directory talks
//! to a service trait instead.

pub mod acpi;
pub mod apic;
pub mod clock;
pub mod gdt;
pub mod power;

/// Turns on the floating point unit the compiler assumes exists.
///
/// SSE2 is part of the x86-64 baseline: every toolchain targeting this
/// architecture is entitled to emit `movaps` and `addss` on the first float it
/// sees, and with CR4.OSFXSR clear those are an invalid opcode. So this is not
/// an optimisation, it is the difference between a machine that can run a
/// program and one that faults on it.
///
/// It sets the two bits and nothing else. Per-thread state is the scheduler's
/// business: a thread's XMM registers are saved and restored around a switch
/// there, and no interrupt handler may use floating point.
pub fn enable_simd() -> Result<(), &'static str> {
    // SAFETY: leaf 1 exists on every x86_64, and this runs on the boot thread
    // before anything else can be using the registers.
    let leaf = unsafe { ::core::arch::x86_64::__cpuid(1) };
    let fxsr = leaf.edx & (1 << 24) != 0;
    let sse = leaf.edx & (1 << 25) != 0;
    let sse2 = leaf.edx & (1 << 26) != 0;
    if !(fxsr && sse && sse2) {
        return Err("simd: this cpu does not have fxsr, sse and sse2\n");
    }
    // SAFETY: reading and writing CR4 with fixed bit numbers, on the boot
    // thread, before the desktop is running.
    unsafe {
        let mut cr4: u64;
        ::core::arch::asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags));
        cr4 |= (1 << 9) | (1 << 10);
        ::core::arch::asm!("mov cr4, {}", in(reg) cr4, options(nomem, nostack, preserves_flags));
    }
    Ok(())
}
