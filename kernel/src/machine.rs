//! The machine page: the facts a program cannot work out for itself.
//!
//! A program loaded into its own space has no clock it trusts, no counter it
//! can read and no way to see the mouse. This page is how the machine answers:
//! the kernel writes it, the program maps it read-only, and the direction of
//! the sharing is the whole point - a page both sides can write is not a
//! channel, it is a race with no owner.
//!
//! Two kinds of fact live here, and they are not the same kind:
//!
//! - Facts about the machine that do not change after boot: the screen's size,
//!   stride and channel order, and where the program's arena is. The loader
//!   writes them once, before the program runs.
//! - Facts that change: the interrupt counters, the memory figures, the uptime,
//!   the time of day, and where the mouse is. Those are rewritten from the
//!   timer interrupt, so what the program reads is never more than a tick old.
//!
//! Everything is one `u64` a slot, in the order named by the constants below.

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

pub use abi::machine::{
    ARENA, BLUE, BYTES_PER_PIXEL, GREEN, HEARTBEAT, HEIGHT, INTERRUPTS, MEMORY_FREE, MEMORY_RESERVED,
    MEMORY_USED, PLATFORM, FILE_CONTENT, FILE_LENGTH, FILE_SLOTS, STORAGE_BYTES, STORAGE_KERNEL_BYTES, NET_ADDRESS, NET_GATEWAY, POINTER_BUTTONS, POINTER_X, POINTER_Y, POLL_TICKS, POLL_WORST, RED, SLOTS,
    STRIDE, TIMER_LINE, UPTIME_MILLIS, WALL, WIDTH,
};

/// Where the page is, in the kernel's own map. Zero until a program is loaded.
static PAGE: AtomicUsize = AtomicUsize::new(0);
/// The two numbers an uptime is computed from, published by the loader.
static TICKS_PER_MILLISECOND: AtomicU64 = AtomicU64::new(1_000_000);
/// How many key events have been published into the ring, ever. Monotonic: the
/// ring's slot is this modulo its length.
static KEY_COUNT_STATE: AtomicU64 = AtomicU64::new(0);
/// What the platform layer found, as the bit field the page carries.
static PLATFORM_BITS: AtomicU64 = AtomicU64::new(0);

/// Milliseconds since the kernel's first instruction, from the same two numbers
/// the page publishes: how far the TSC has run, over its ticks per millisecond.
/// A driver that waits for a device measures the wait in these, because a count
/// of loop iterations is a different length of time on every machine.
pub fn millis() -> u64 {
    let per_millisecond = TICKS_PER_MILLISECOND.load(Ordering::Relaxed).max(1);
    crate::boot::rdtsc().saturating_sub(ENTRY_TICKS.load(Ordering::Relaxed)) / per_millisecond
}

/// Publishes what the platform layer found, once, at boot.
pub fn set_platform(bits: u64) {
    PLATFORM_BITS.store(bits, Ordering::Relaxed);
}

/// The volume the disk answered with, in bytes, and the size the kernel file's
/// own directory entry states. Zero when no volume answered.
static STORAGE_BYTES_STATE: AtomicU64 = AtomicU64::new(0);
static STORAGE_KERNEL_STATE: AtomicU64 = AtomicU64::new(0);

/// The lease: our address and the gateway's, four bytes each in the low half.
static NET_ADDRESS_STATE: AtomicU64 = AtomicU64::new(0);
static NET_GATEWAY_STATE: AtomicU64 = AtomicU64::new(0);

/// Publishes the lease once the network has one.
pub fn set_network(address: [u8; 4], gateway: [u8; 4]) {
    let pack = |value: [u8; 4]| -> u64 {
        (value[0] as u64) | ((value[1] as u64) << 8) | ((value[2] as u64) << 16)
            | ((value[3] as u64) << 24)
    };
    NET_ADDRESS_STATE.store(pack(address), Ordering::Relaxed);
    NET_GATEWAY_STATE.store(pack(gateway), Ordering::Relaxed);
}

/// Publishes what storage turned out to be, once, when the volume answers.
pub fn set_storage(bytes: u64, kernel_bytes: u64) {
    STORAGE_BYTES_STATE.store(bytes, Ordering::Relaxed);
    STORAGE_KERNEL_STATE.store(kernel_bytes, Ordering::Relaxed);
}
static ENTRY_TICKS: AtomicU64 = AtomicU64::new(0);

/// Points the updater at the page the loader mapped for a program.
pub fn publish(page: usize) {
    PAGE.store(page, Ordering::Relaxed);
    // The load-time facts the kernel holds rather than reads from hardware: the
    // file it read, which storage found before the program existed.
    write_file(page);
}

/// The file the kernel read for the program, held here until there is a page to
/// write it into: storage comes up before a program is loaded, so the write
/// happens at publish time.
static FILE_LENGTH_STATE: AtomicU64 = AtomicU64::new(0);
static FILE_BYTES_STATE: [AtomicU64; FILE_SLOTS] = [const { AtomicU64::new(0) }; FILE_SLOTS];

/// Publishes the bytes of one named file for the program to read. Eight bytes a
/// slot, so the page carries 256 of them; a longer file reports its real length
/// and delivers its first 256.
pub fn set_file(bytes: &[u8]) {
    let length = bytes.len().min(FILE_SLOTS * 8);
    for index in 0..FILE_SLOTS {
        let mut value = 0u64;
        for byte in 0..8 {
            let at = index * 8 + byte;
            if at < length {
                value |= (bytes[at] as u64) << (byte * 8);
            }
        }
        FILE_BYTES_STATE[index].store(value, Ordering::Relaxed);
    }
    FILE_LENGTH_STATE.store(length as u64, Ordering::Relaxed);
    let page = PAGE.load(Ordering::Relaxed);
    if page != 0 {
        write_file(page);
    }
}

fn write_file(page: usize) {
    // SAFETY: the page is the one the loader mapped for the program, one page
    // wide, and these slots are inside it.
    unsafe {
        let base = page as *mut u64;
        core::ptr::write_volatile(base.add(FILE_LENGTH), FILE_LENGTH_STATE.load(Ordering::Relaxed));
        for index in 0..FILE_SLOTS {
            core::ptr::write_volatile(
                base.add(FILE_CONTENT + index),
                FILE_BYTES_STATE[index].load(Ordering::Relaxed),
            );
        }
    }
}


/// The clock an uptime is measured against.
pub fn set_clock(ticks_per_millisecond: u64, entry_ticks: u64) {
    TICKS_PER_MILLISECOND.store(ticks_per_millisecond.max(1), Ordering::Relaxed);
    ENTRY_TICKS.store(entry_ticks, Ordering::Relaxed);
}

/// Rewrites the live slots. Called from the timer interrupt, so it runs whether
/// or not any thread is scheduled.
pub fn update() {
    let page = PAGE.load(Ordering::Relaxed);
    if page == 0 {
        return;
    }
    // The USB keyboard, if there is one: its reports arrive as transfer events
    // on its own ring and are taken here, on the same path the machine page is
    // refreshed on, so both keyboards reach the same key ring from the same
    // place.
    crate::drivers::xhci::poll();
    let interrupts = crate::core::interrupts::total();
    let memory = crate::memory::stats();
    let device = crate::drivers::ps2::device();
    let per_millisecond = TICKS_PER_MILLISECOND.load(Ordering::Relaxed);
    let uptime = crate::boot::rdtsc()
        .saturating_sub(ENTRY_TICKS.load(Ordering::Relaxed))
        / per_millisecond;
    let wall = match crate::arch::clock::wall_now() {
        Some(wall) => (wall.hours as u64) << 16 | (wall.minutes as u64) << 8 | wall.seconds as u64,
        None => 0,
    };
    let live: [(usize, u64); 18] = [
        (INTERRUPTS, interrupts),
        (
            TIMER_LINE,
            crate::core::interrupts::line(crate::core::interrupts::TIMER_VECTOR) as u64,
        ),
        (POLL_TICKS, crate::core::interrupts::poll_ticks() as u64),
        (POLL_WORST, crate::core::interrupts::poll_worst() as u64),
        (MEMORY_FREE, memory.free as u64),
        (MEMORY_USED, memory.used as u64),
        (MEMORY_RESERVED, memory.reserved as u64),
        (UPTIME_MILLIS, uptime),
        (POINTER_X, device.x as u64),
        (POINTER_Y, device.y as u64),
        (POINTER_BUTTONS, device.buttons as u64),
        (WALL, wall),
        // The last slot says the page is being written, which is how a program
        // can tell a live page from one the loader filled and left.
        (PLATFORM, PLATFORM_BITS.load(Ordering::Relaxed)),
        (STORAGE_BYTES, STORAGE_BYTES_STATE.load(Ordering::Relaxed)),
        (NET_ADDRESS, NET_ADDRESS_STATE.load(Ordering::Relaxed)),
        (NET_GATEWAY, NET_GATEWAY_STATE.load(Ordering::Relaxed)),
        (STORAGE_KERNEL_BYTES, STORAGE_KERNEL_STATE.load(Ordering::Relaxed)),
        (HEARTBEAT, interrupts | 1),
    ];
    // SAFETY: the page is a frame the loader mapped for a program and the
    // kernel reaches through the direct map; each slot is written once, eight
    // bytes at a time, and a reader sees a torn value only across a rewrite it
    // cannot be hurt by - every slot is a counter or a coordinate.
    unsafe {
        let base = page as *mut u64;
        // The key events the interrupt handler queued, into the ring a program
        // reads. The count is raised after the event is written, so a reader
        // that sees the count sees the event; the slot is the count modulo the
        // ring, so a reader that falls behind loses the oldest rather than
        // reading a torn one. This is the only place the queue is drained now:
        // the desktop is a program, and a program's input comes through the
        // page it was given.
        let mut keys = KEY_COUNT_STATE.load(Ordering::Relaxed);
        while let Some(event) = crate::core::interrupts::pop() {
            let slot = abi::machine::KEY_RING + (keys as usize % abi::machine::KEY_RING_SLOTS);
            core::ptr::write_volatile(base.add(slot), abi::machine::encode_event(event));
            keys += 1;
        }
        KEY_COUNT_STATE.store(keys, Ordering::Relaxed);
        core::ptr::write_volatile(base.add(abi::machine::KEY_COUNT), keys);
        for (slot, value) in live {
            core::ptr::write_volatile(base.add(slot), value);
        }
    }
}
