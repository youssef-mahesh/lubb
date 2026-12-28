//! Input: key events, and where the pointer is.

/// A key, already resolved to what it means rather than what it is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Character(char),
    Enter,
    Escape,
    Backspace,
    Tab,
    Left,
    Right,
    Up,
    Down,
}

/// Which modifiers were held when an event happened.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub gui: bool,
}

impl Modifiers {
    pub const NONE: Modifiers = Modifiers {
        shift: false,
        ctrl: false,
        alt: false,
        gui: false,
    };
}

#[derive(Clone, Copy)]
pub struct KeyEvent {
    pub key: Key,
    pub pressed: bool,
    pub modifiers: Modifiers,
}

impl KeyEvent {
    pub const NONE: KeyEvent = KeyEvent {
        key: Key::Character('\0'),
        pressed: false,
        modifiers: Modifiers::NONE,
    };
}

/// The pointer, in screen pixels, with its buttons as a bit field: 1 left,
/// 2 right, 4 middle.
#[derive(Clone, Copy)]
pub struct Pointer {
    pub x: i32,
    pub y: i32,
    pub buttons: u8,
}

impl Pointer {
    pub const LEFT: u8 = 1;
}

/// A fixed-size queue of the events that arrived since the last frame. A
/// kernel does not allocate, and a frame that produced more than this many
/// events has bigger problems than the ones it drops.
pub struct Events {
    items: [KeyEvent; Events::CAPACITY],
    count: usize,
}

impl Events {
    const CAPACITY: usize = 32;

    pub const fn new() -> Self {
        Self {
            items: [KeyEvent::NONE; Self::CAPACITY],
            count: 0,
        }
    }

    pub fn push(&mut self, event: KeyEvent) {
        if self.count < Self::CAPACITY {
            self.items[self.count] = event;
            self.count += 1;
        }
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = &KeyEvent> {
        self.items[..self.count].iter()
    }

    pub fn clear(&mut self) {
        self.count = 0;
    }
}

pub trait InputService {
    /// Drains everything that has happened since the last call.
    fn poll(&mut self, events: &mut Events);
    fn pointer(&self) -> Pointer;
    fn modifiers(&self) -> Modifiers;
    /// What the desktop should say it is listening to, on screen.
    fn describe(&self) -> &'static str;
}
