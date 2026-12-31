//! What happens when hardware interrupts.
//!
//! One counter per line and one for the total, all of them read by the frame
//! loop: a stalled interrupt is then a number that stops moving, which is a
//! fact rather than a suspicion.
//!
//! The counters are atomics because an interrupt can land in the middle of a
//! read. They are not a lock: nothing here waits for anything.

use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use abi::service::KeyEvent;

/// Room for a burst of typing between two frames.
const QUEUE: usize = 128;

static mut EVENTS: [KeyEvent; QUEUE] = [KeyEvent::NONE; QUEUE];
static HEAD: AtomicUsize = AtomicUsize::new(0);
static TAIL: AtomicUsize = AtomicUsize::new(0);
/// Events dropped because the queue was full. A count nobody reads would be
/// decoration; the frame loop reads it.
static DROPPED: AtomicU32 = AtomicU32::new(0);

/// Queues one key event. Called from the interrupt handler, so it never waits
/// and never allocates.
pub fn push(event: KeyEvent) {
    let head = HEAD.load(Ordering::Relaxed);
    let tail = TAIL.load(Ordering::Acquire);
    if head.wrapping_sub(tail) >= QUEUE {
        DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    // SAFETY: the slot at `head` belongs to the producer and no consumer reads
    // it until the head is published.
    unsafe { *::core::ptr::addr_of_mut!(EVENTS[head % QUEUE]) = event };
    HEAD.store(head.wrapping_add(1), Ordering::Release);
}

pub fn pop() -> Option<KeyEvent> {
    let tail = TAIL.load(Ordering::Relaxed);
    if tail == HEAD.load(Ordering::Acquire) {
        return None;
    }
    // SAFETY: the slot at `tail` was published by the producer.
    let event = unsafe { *::core::ptr::addr_of!(EVENTS[tail % QUEUE]) };
    TAIL.store(tail.wrapping_add(1), Ordering::Release);
    Some(event)
}

/// Ticks the last input poll took, and the worst one since boot.
static POLL_TICKS: AtomicU64 = AtomicU64::new(0);
static POLL_WORST: AtomicU64 = AtomicU64::new(0);

pub fn record_poll(ticks: u64) {
    POLL_TICKS.store(ticks, Ordering::Relaxed);
    if ticks > POLL_WORST.load(Ordering::Relaxed) {
        POLL_WORST.store(ticks, Ordering::Relaxed);
    }
}

pub fn poll_ticks() -> u64 {
    POLL_TICKS.load(Ordering::Relaxed)
}

pub fn poll_worst() -> u64 {
    POLL_WORST.load(Ordering::Relaxed)
}

pub fn dropped() -> u32 {
    DROPPED.load(Ordering::Relaxed)
}

/// Every interrupt the kernel took, of any kind.
static TOTAL: AtomicU64 = AtomicU64::new(0);
/// One counter per line, indexed by vector minus the first IRQ vector.
static LINES: [AtomicU32; 16] = [const { AtomicU32::new(0) }; 16];
/// Spurious interrupts the local APIC reported.
static SPURIOUS: AtomicU32 = AtomicU32::new(0);

/// The vector the local APIC timer fires on.
pub const TIMER_VECTOR: u8 = 32;
/// The vector the keyboard line was routed to.
pub const KEYBOARD_VECTOR: u8 = 33;
/// The vector the mouse line was routed to.
pub const MOUSE_VECTOR: u8 = 44;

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
    // The two device lines: drain the controller before acknowledging, so the
    // byte that caused the interrupt is taken rather than left to raise
    // another one.
    if vector == KEYBOARD_VECTOR || vector == MOUSE_VECTOR {
        // SAFETY: written once before interrupts are enabled, read after.
        let (width, height) = unsafe { (SCREEN_WIDTH, SCREEN_HEIGHT) };
        crate::drivers::ps2::handle_interrupt(width, height);
    }
    // A heartbeat from interrupt context: while the desktop owns the frame
    // loop in its own process, this is the proof that the machine is still
    // taking its timer, which is what keeps every other thread alive.
    if vector == TIMER_VECTOR {
        // The USB controller's interrupt is never enabled and the device's line
        // is never routed, so its event ring is drained here, on the tick, the
        // way the disk's command completions are drained by the loop that waits
        // for them. A keyboard report has nowhere else to land.
        crate::drivers::xhci::poll();
        let so_far = TOTAL.load(Ordering::Relaxed);
        // The machine page is rewritten here rather than by any thread: while a
        // program owns the frame loop, no kernel thread runs between its turns,
        // and the interrupt is the only thing that is always true.
        if so_far % 8 == 0 {
            crate::machine::update();
        }
        if so_far % 20_000 == 0 {
            crate::memory::print_line("tick: interrupts so far ", so_far as usize, "");
        }
    }
    crate::arch::apic::eoi();
}

/// What the mouse is clamped to. Set once at boot, before interrupts are on.
///
/// Zero means "no screen yet", and zero is the only honest default: this was
/// 1280x800, a size nothing had measured, so a machine whose screen is smaller
/// let the pointer leave it and a machine whose screen is larger could not be
/// pointed at near its edges. The clamp below refuses to move a pointer it has
/// no box for, and says so once.
static mut SCREEN_WIDTH: i32 = 0;
static mut SCREEN_HEIGHT: i32 = 0;

pub fn set_screen(width: i32, height: i32) {
    // SAFETY: set once, before interrupts are enabled.
    unsafe {
        SCREEN_WIDTH = width;
        SCREEN_HEIGHT = height;
    }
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
