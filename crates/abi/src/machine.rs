//! The machine page: what the machine tells a program about itself.
//!
//! One page, mapped read-only into a program's space, written by the kernel.
//! The slots are named here rather than in either side's source so that the
//! two cannot disagree about what is in slot 7.
//!
//! Two kinds of fact, and the difference matters:
//!
//! - Load-time facts, written once before the program runs: the screen's size,
//!   stride and channel order, and where the program's arena is. They cannot
//!   change while the program runs, so a snapshot is the truth.
//! - Live facts, rewritten while the machine runs: the interrupt counters, the
//!   memory figures, the uptime, the time of day and the pointer. Those are
//!   rewritten from the timer interrupt.
//!
//! The page is read-only in the program's map and writable only through the
//! kernel's own. A page both sides can write is not a channel between them; it
//! is a race with no owner, and the day it goes wrong nothing on either side
//! can say which wrote the wrong number.

/// Interrupts taken since boot. Live.
pub const INTERRUPTS: usize = 0;
/// Interrupts on the timer line. Live.
pub const TIMER_LINE: usize = 1;
/// Ticks spent polling input. Live.
pub const POLL_TICKS: usize = 2;
/// The worst poll. Live.
pub const POLL_WORST: usize = 3;
/// Frames the allocator has free. Live.
pub const MEMORY_FREE: usize = 4;
/// Frames in use. Live.
pub const MEMORY_USED: usize = 5;
/// Frames held back. Live.
pub const MEMORY_RESERVED: usize = 6;
/// Milliseconds since the kernel started. Live.
pub const UPTIME_MILLIS: usize = 7;

/// The screen's width in pixels. Load-time.
pub const WIDTH: usize = 8;
/// The screen's height in pixels. Load-time.
pub const HEIGHT: usize = 9;
/// Bytes from one row to the next. Load-time.
pub const STRIDE: usize = 10;
/// Red channel: shift in the low byte, maximum above it. Load-time.
pub const RED: usize = 11;
/// Green channel, packed as red is. Load-time.
pub const GREEN: usize = 12;
/// Blue channel, packed as red is. Load-time.
pub const BLUE: usize = 13;
/// Bytes a pixel. Load-time.
pub const BYTES_PER_PIXEL: usize = 14;
/// Where the program's arena is. Load-time.
pub const ARENA: usize = 15;

/// The pointer's x. Live.
pub const POINTER_X: usize = 16;
/// The pointer's y. Live.
pub const POINTER_Y: usize = 17;
/// Buttons held, bit zero the left. Live.
pub const POINTER_BUTTONS: usize = 18;
/// Time of day, hours in bits 16-23, minutes in 8-15, seconds in 0-7. Live.
pub const WALL: usize = 19;

/// How many time stamp counter ticks make a millisecond on this machine: what a
/// program needs to turn its own timings into milliseconds. Load-time.
pub const TICKS_PER_MILLISECOND: usize = 20;

/// Milliseconds from power-on to the program's first frame, as far as the
/// machine knows when it loads the program. Load-time.
pub const BOOT_MILLIS: usize = 21;

/// The time stamp counter at power-on, as the bootloader read it. A program
/// subtracts its own reading to say how long after power-on something happened
/// - which is how the first-frame number is measured now that the frame is the
/// program's and the kernel no longer paints one. Load-time.
pub const ENTRY_TICKS: usize = 22;

/// How many slots the page holds.
pub const SLOTS: usize = 24;

/// The last slot, which the updater writes every time it rewrites the page: a
/// program can tell a page that is being kept current from one that was filled
/// at load and left.
pub const HEARTBEAT: usize = SLOTS - 1;
