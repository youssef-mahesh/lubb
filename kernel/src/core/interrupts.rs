//! What happens when hardware interrupts.
//!
//! One counter per line and one for the total, all of them read by the frame
//! loop: a stalled interrupt is then a number that stops moving, which is a
//! fact rather than a suspicion.
//!
//! The counters are atomics because an interrupt can land in the middle of a
//! read. They are not a lock: nothing here waits for anything.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Every interrupt the kernel took, of any kind.
static TOTAL: AtomicU64 = AtomicU64::new(0);
/// One counter per line, indexed by vector minus the first IRQ vector.
static LINES: [AtomicU32; 16] = [const { AtomicU32::new(0) }; 16];
/// Spurious interrupts the local APIC reported.
static SPURIOUS: AtomicU32 = AtomicU32::new(0);

/// The vector the local APIC timer fires on.
pub const TIMER_VECTOR: u8 = 32;

/// Counts the interrupt, acknowledges it, and hands it to whoever wants it.
pub fn dispatch(vector: u8) {
    TOTAL.fetch_add(1, Ordering::Relaxed);
    let index = vector as usize;
    if index >= crate::fault::IRQ_FIRST && index < crate::fault::IRQ_FIRST + 16 {
        LINES[index - crate::fault::IRQ_FIRST].fetch_add(1, Ordering::Relaxed);
    } else if vector == 0xFF {
        SPURIOUS.fetch_add(1, Ordering::Relaxed);
        // A spurious interrupt is not acknowledged: the APIC never raised it.
        return;
    }
    crate::arch::apic::eoi();
}

pub fn total() -> u64 {
    TOTAL.load(Ordering::Relaxed)
}

pub fn line(vector: u8) -> u32 {
    let index = vector as usize;
    if index >= crate::fault::IRQ_FIRST && index < crate::fault::IRQ_FIRST + 16 {
        LINES[index - crate::fault::IRQ_FIRST].load(Ordering::Relaxed)
    } else {
        0
    }
}

pub fn spurious() -> u32 {
    SPURIOUS.load(Ordering::Relaxed)
}
