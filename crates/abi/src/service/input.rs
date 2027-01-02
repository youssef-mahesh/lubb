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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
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

/// A pointer button, at the place it was pressed or released. A button is an
/// event, not a bit to diff: a press and a release inside one frame are two
/// events, and a program that compares the button field between frames sees
/// neither.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Button {
    Left,
    Right,
    Middle,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ButtonEvent {
    pub x: i32,
    pub y: i32,
    pub button: Button,
    pub pressed: bool,
}

/// One turn of the wheel, at the place it happened. Positive is down the page,
/// which is the direction a reader means by scrolling down.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ScrollEvent {
    pub x: i32,
    pub y: i32,
    pub delta: i32,
}

/// Everything the machine can tell a program happened. One queue, one type: a
/// program that has to guess what happened from a mix of byte streams pays for
/// that guess in every input feature it adds later.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    Key(KeyEvent),
    Button(ButtonEvent),
    Scroll(ScrollEvent),
}

impl Event {
    pub const NONE: Event = Event::Key(KeyEvent::NONE);

    pub fn as_key(&self) -> Option<KeyEvent> {
        match self {
            Event::Key(event) => Some(*event),
            _ => None,
        }
    }

    pub fn as_button(&self) -> Option<ButtonEvent> {
        match self {
            Event::Button(event) => Some(*event),
            _ => None,
        }
    }

    pub fn as_scroll(&self) -> Option<ScrollEvent> {
        match self {
            Event::Scroll(event) => Some(*event),
            _ => None,
        }
    }
}

/// A fixed-size queue of the events that arrived since the last frame. A
/// kernel does not allocate, and a frame that produced more than this many
/// events has bigger problems than the ones it drops.
pub struct Events {
    items: [Event; Events::CAPACITY],
    count: usize,
}

impl Events {
    const CAPACITY: usize = 32;

    pub const fn new() -> Self {
        Self {
            items: [Event::NONE; Self::CAPACITY],
            count: 0,
        }
    }

    pub fn push(&mut self, event: Event) {
        if self.count < Self::CAPACITY {
            self.items[self.count] = event;
            self.count += 1;
        }
    }

    pub fn push_key(&mut self, event: KeyEvent) {
        self.push(Event::Key(event));
    }

    pub fn push_button(&mut self, event: ButtonEvent) {
        self.push(Event::Button(event));
    }

    pub fn push_scroll(&mut self, event: ScrollEvent) {
        self.push(Event::Scroll(event));
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = &Event> {
        self.items[..self.count].iter()
    }

    /// Only the keys, for a consumer that has not moved to the wider queue yet.
    pub fn keys(&self) -> impl Iterator<Item = &KeyEvent> {
        self.items[..self.count].iter().filter_map(|event| match event {
            Event::Key(key) => Some(key),
            _ => None,
        })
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
