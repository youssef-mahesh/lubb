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

/// What the platform layer found: a bit field, one bit a controller, so a
/// program reads one number instead of asking three questions.
pub const PLATFORM: usize = 25;
/// The 8042 answered and both of its ports came up.
pub const PLATFORM_PS2: u64 = 1 << 0;
/// A USB controller that speaks xHCI.
pub const PLATFORM_XHCI: u64 = 1 << 1;
/// An AHCI disk controller.
pub const PLATFORM_AHCI: u64 = 1 << 2;
/// An NVMe disk controller.
pub const PLATFORM_NVME: u64 = 1 << 3;

/// The size of the volume the disk answered with, in bytes, and the size of the
/// kernel file as its own directory entry states it. Zero when no volume
/// answered, so a program can tell a machine with no disk from a disk of size
/// zero. Load-time.
pub const STORAGE_BYTES: usize = 26;
/// The kernel file's size, from the directory entry on that volume. Load-time.
pub const STORAGE_KERNEL_BYTES: usize = 27;

/// The address a lease gave us and the gateway that handed it out, four bytes
/// each in the low half of the slot. Zero when no lease was taken. Load-time.
pub const NET_ADDRESS: usize = 28;
/// The gateway's address, four bytes in the low half. Load-time.
pub const NET_GATEWAY: usize = 29;

/// How many slots the page holds.
pub const SLOTS: usize = 24;

/// The file the kernel read on the program's behalf: its length in bytes, and
/// the bytes themselves packed eight to a slot from FILE_CONTENT. One named
/// file, read once, because a program that cannot read a file cannot be said to
/// have a filesystem under it. Load-time.
pub const FILE_LENGTH: usize = 30;
/// Where the file's bytes begin. The key ring ends at 480, so this is the tail
/// of the page and cannot collide with it.
pub const FILE_CONTENT: usize = 480;
/// How many slots the bytes occupy: 256 bytes. A longer file reports its true
/// length and delivers its first 256.
pub const FILE_SLOTS: usize = 32;

/// A monotonic count of the key events the kernel has published, and the
/// events themselves. The page is read-only in a program's map, so there is no
/// tail here: a reader remembers how far it has read and reads forward, which
/// is the contract a reader of a log has. An event is written to
/// `KEY_RING + count % KEY_RING_SLOTS` before the count is raised, so a reader
/// that sees the count sees the event.
pub const KEY_COUNT: usize = 24;
/// Where the events start. Slots 24 and 25 are the count and a spare.
pub const KEY_RING: usize = 32;
/// How many events the ring holds. A program that falls behind by more than
/// this loses the oldest, which is what a keyboard should do.
pub const KEY_RING_SLOTS: usize = 448;

/// A key event as one slot.
///
/// The key is in the low sixteen bits - the character itself for a character
/// key, and a number for the rest - then the pressed flag, then the modifiers.
/// One u64 an event is what makes the ring a straight write.
/// The kind of a slot in the input ring, in the top two bits. A key's own
/// encoding leaves those bits zero, so a ring written before this existed
/// still decodes as keys.
pub const KIND_KEY: u64 = 0;
pub const KIND_BUTTON: u64 = 1;
pub const KIND_SCROLL: u64 = 2;

/// One event as a slot: a key by its own encoding, a button as its position,
/// which button and whether it went down, a scroll as its position and delta.
///
/// One ring, one word, a kind in the top bits: a program that only reads keys
/// reads kind zero and is unaffected, and a program that reads everything
/// decodes one word with one function instead of guessing from byte streams.
pub fn encode_event(event: crate::service::Event) -> u64 {
    use crate::service::Event;
    match event {
        Event::Key(key) => encode_key(key),
        Event::Button(button) => {
            let index = match button.button {
                crate::service::Button::Left => 0u64,
                crate::service::Button::Right => 1,
                crate::service::Button::Middle => 2,
            };
            (KIND_BUTTON << 62)
                | ((button.x as u64 & 0x3fff))
                | ((button.y as u64 & 0x3fff) << 14)
                | (index << 28)
                | ((button.pressed as u64) << 30)
        }
        Event::Scroll(scroll) => {
            (KIND_SCROLL << 62)
                | ((scroll.x as u64 & 0x3fff))
                | ((scroll.y as u64 & 0x3fff) << 14)
                | (((scroll.delta as i64 as u64) & 0xffff) << 28)
        }
    }
}

/// The same slot, back as an event. A key's kind is zero, which is also what an
/// unwritten slot reads, so a zero slot is a key event of no key - which is
/// what `KeyEvent::NONE` is for.
pub fn decode_event(slot: u64) -> crate::service::Event {
    use crate::service::{Button, ButtonEvent, Event, ScrollEvent};
    let kind = slot >> 62;
    let x = (slot & 0x3fff) as i32;
    let y = ((slot >> 14) & 0x3fff) as i32;
    match kind {
        KIND_BUTTON => Event::Button(ButtonEvent {
            x,
            y,
            button: match (slot >> 28) & 0x3 {
                0 => Button::Left,
                1 => Button::Right,
                _ => Button::Middle,
            },
            pressed: (slot >> 30) & 1 != 0,
        }),
        KIND_SCROLL => Event::Scroll(ScrollEvent {
            x,
            y,
            delta: (((slot >> 28) & 0xffff) as u16 as i16) as i32,
        }),
        _ => Event::Key(decode_key(slot)),
    }
}

pub fn encode_key(event: crate::service::KeyEvent) -> u64 {
    use crate::service::Key;
    let code: u64 = match event.key {
        Key::Character(character) => 0x100 | character as u64,
        Key::Enter => 1,
        Key::Escape => 2,
        Key::Backspace => 3,
        Key::Tab => 4,
        Key::Left => 5,
        Key::Right => 6,
        Key::Up => 7,
        Key::Down => 8,
    };
    code | (event.pressed as u64) << 16
        | (event.modifiers.shift as u64) << 17
        | (event.modifiers.ctrl as u64) << 18
        | (event.modifiers.alt as u64) << 19
        | (event.modifiers.gui as u64) << 20
}

/// The same slot, back as a key event.
pub fn decode_key(slot: u64) -> crate::service::KeyEvent {
    use crate::service::{Key, KeyEvent, Modifiers};
    let code = slot & 0xffff;
    let key = match code {
        1 => Key::Enter,
        2 => Key::Escape,
        3 => Key::Backspace,
        4 => Key::Tab,
        5 => Key::Left,
        6 => Key::Right,
        7 => Key::Up,
        8 => Key::Down,
        _ => Key::Character((code & 0xff) as u8 as char),
    };
    KeyEvent {
        key,
        pressed: (slot >> 16) & 1 == 1,
        modifiers: Modifiers {
            shift: (slot >> 17) & 1 == 1,
            ctrl: (slot >> 18) & 1 == 1,
            alt: (slot >> 19) & 1 == 1,
            gui: (slot >> 20) & 1 == 1,
        },
    }
}


/// The last slot, which the updater writes every time it rewrites the page: a
/// program can tell a page that is being kept current from one that was filled
/// at load and left.
pub const HEARTBEAT: usize = SLOTS - 1;
