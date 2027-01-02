//! Scancode set 1 to keys.
//!
//! The controller is left in its translated mode, so the keyboard speaks set 1:
//! one byte per key, `| 0x80` for a release, and `0xE0` in front of the keys
//! that were added later (the arrows, among them).
//!
//! The layout is US, because that is the only one a phase-1 keyboard can
//! honestly claim to have. A layout table per language belongs beside this one
//! when there is somewhere to keep it.

use abi::service::{Key, KeyEvent, Modifiers};

/// The one keyboard. Interrupts arrive with no context to hand it one, so it
/// lives here and the interrupt path reaches it directly.
static mut KEYBOARD: Keyboard = Keyboard::new();

/// The keyboard state, for anything that needs to read it.
pub fn keyboard() -> &'static mut Keyboard {
    // SAFETY: single core, and only the interrupt handler and the frame loop
    // touch it, never at the same time.
    unsafe { &mut *::core::ptr::addr_of_mut!(KEYBOARD) }
}

/// Turns one scancode into an event and queues it.
/// How many bytes this keyboard has been given, from either path: the 8042's
/// interrupts and the USB driver both end up here, and this is what says they
/// did.
static BYTES: ::core::sync::atomic::AtomicU64 = ::core::sync::atomic::AtomicU64::new(0);

pub fn bytes() -> u64 {
    BYTES.load(::core::sync::atomic::Ordering::Relaxed)
}

pub fn feed(byte: u8) {
    BYTES.fetch_add(1, ::core::sync::atomic::Ordering::Relaxed);
    if let Some(event) = keyboard().byte(byte) {
        crate::core::interrupts::push(abi::service::Event::Key(event));
    }
}

#[derive(Clone, Copy, Default)]
pub struct Keyboard {
    shift: bool,
    ctrl: bool,
    alt: bool,
    gui: bool,
    /// Set when the last byte was the `0xE0` prefix.
    extended: bool,
}

impl Keyboard {
    pub const fn new() -> Self {
        Self {
            shift: false,
            ctrl: false,
            alt: false,
            gui: false,
            extended: false,
        }
    }

    pub fn modifiers(&self) -> Modifiers {
        Modifiers {
            shift: self.shift,
            ctrl: self.ctrl,
            alt: self.alt,
            gui: self.gui,
        }
    }

    /// Feeds one byte from the controller. Returns an event when the byte
    /// completes one.
    pub fn byte(&mut self, byte: u8) -> Option<KeyEvent> {
        if byte == 0xE0 {
            self.extended = true;
            return None;
        }
        if byte == 0xE1 {
            // The pause key's sequence; nothing here uses it.
            self.extended = false;
            return None;
        }

        let released = byte & 0x80 != 0;
        let code = byte & 0x7f;
        let extended = self.extended;
        self.extended = false;

        // Modifiers first: they are state, not events.
        match (code, extended) {
            (0x2A, false) | (0x36, false) => {
                self.shift = !released;
                return None;
            }
            (0x1D, false) => {
                self.ctrl = !released;
                return None;
            }
            (0x38, false) => {
                self.alt = !released;
                return None;
            }
            (0x5B, true) | (0x5C, true) => {
                self.gui = !released;
                return None;
            }
            _ => {}
        }

        let key = if extended {
            match code {
                0x48 => Key::Up,
                0x50 => Key::Down,
                0x4B => Key::Left,
                0x4D => Key::Right,
                _ => return None,
            }
        } else {
            match code {
                0x1C => Key::Enter,
                0x01 => Key::Escape,
                0x0E => Key::Backspace,
                0x0F => Key::Tab,
                0x39 => Key::Character(' '),
                0x4B => Key::Left,
                0x4D => Key::Right,
                0x48 => Key::Up,
                0x50 => Key::Down,
                _ => match character(code, self.shift) {
                    Some(character) => Key::Character(character),
                    None => return None,
                },
            }
        };

        Some(KeyEvent {
            key,
            pressed: !released,
            modifiers: self.modifiers(),
        })
    }
}

/// The printable character a set-1 code means, with the shift state applied.
/// Scancode set 1 is laid out by keyboard row, not by alphabet, so this is a
/// table rather than arithmetic.
fn character(code: u8, shift: bool) -> Option<char> {
    let pair = match code {
        0x02 => ('1', '!'),
        0x03 => ('2', '@'),
        0x04 => ('3', '#'),
        0x05 => ('4', '$'),
        0x06 => ('5', '%'),
        0x07 => ('6', '^'),
        0x08 => ('7', '&'),
        0x09 => ('8', '*'),
        0x0A => ('9', '('),
        0x0B => ('0', ')'),
        0x0C => ('-', '_'),
        0x0D => ('=', '+'),
        0x10 => ('q', 'Q'),
        0x11 => ('w', 'W'),
        0x12 => ('e', 'E'),
        0x13 => ('r', 'R'),
        0x14 => ('t', 'T'),
        0x15 => ('y', 'Y'),
        0x16 => ('u', 'U'),
        0x17 => ('i', 'I'),
        0x18 => ('o', 'O'),
        0x19 => ('p', 'P'),
        0x1A => ('[', '{'),
        0x1B => (']', '}'),
        0x1E => ('a', 'A'),
        0x1F => ('s', 'S'),
        0x20 => ('d', 'D'),
        0x21 => ('f', 'F'),
        0x22 => ('g', 'G'),
        0x23 => ('h', 'H'),
        0x24 => ('j', 'J'),
        0x25 => ('k', 'K'),
        0x26 => ('l', 'L'),
        0x27 => (';', ':'),
        0x28 => ('\'', '"'),
        0x29 => ('`', '~'),
        0x2B => ('\\', '|'),
        0x2C => ('z', 'Z'),
        0x2D => ('x', 'X'),
        0x2E => ('c', 'C'),
        0x2F => ('v', 'V'),
        0x30 => ('b', 'B'),
        0x31 => ('n', 'N'),
        0x32 => ('m', 'M'),
        0x33 => (',', '<'),
        0x34 => ('.', '>'),
        0x35 => ('/', '?'),
        _ => return None,
    };
    Some(if shift { pair.1 } else { pair.0 })
}
