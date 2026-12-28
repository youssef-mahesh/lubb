//! The real implementations of the five services, wired to this machine.

use crate::arch::clock::Clock;
use crate::drivers::keyboard::Keyboard;
use crate::arch::power::Power;
use crate::drivers::ps2::Ps2;
use abi::service::{
    DisplayInfo, DisplayService, Entry, EntryKind, Events, InputService, Modifiers, Pointer,
    StorageService,
};

/// The input devices: the PS/2 controller, and the keyboard's own state.
pub struct Input {
    pub ps2: Ps2,
    pub keyboard: Keyboard,
    pub width: i32,
    pub height: i32,
}

impl InputService for Input {
    fn poll(&mut self, events: &mut Events) {
        let width = self.width;
        let height = self.height;
        let keyboard = &mut self.keyboard;
        let mut collected = [None; 64];
        let mut count = 0;
        self.ps2.poll(
            |byte| {
                if count < collected.len() {
                    collected[count] = keyboard.byte(byte);
                    count += 1;
                }
            },
            width,
            height,
        );
        for event in collected[..count].iter().flatten() {
            events.push(*event);
        }
    }

    fn pointer(&self) -> Pointer {
        Pointer {
            x: self.ps2.x,
            y: self.ps2.y,
            buttons: self.ps2.buttons,
        }
    }

    fn modifiers(&self) -> Modifiers {
        self.keyboard.modifiers()
    }

    fn describe(&self) -> &'static str {
        "PS/2 keyboard + mouse"
    }
}

/// Storage: there is no filesystem yet, and the desktop says so.
pub struct Storage;

const ENTRIES: [Entry; 3] = [
    Entry {
        name: "no volume mounted",
        detail: "phase 2",
        kind: EntryKind::Volume,
    },
    Entry {
        name: "ata driver",
        detail: "not written",
        kind: EntryKind::Folder,
    },
    Entry {
        name: "filesystem",
        detail: "not written",
        kind: EntryKind::File,
    },
];

impl StorageService for Storage {
    fn entries(&self) -> &'static [Entry] {
        &ENTRIES
    }

    fn label(&self) -> &'static str {
        "none yet, no filesystem"
    }
}

/// The screen the firmware handed over.
pub struct Display {
    pub width: i32,
    pub height: i32,
    pub bits_per_pixel: u8,
    pub firmware: &'static str,
}

impl DisplayService for Display {
    fn info(&self) -> DisplayInfo {
        DisplayInfo {
            width: self.width,
            height: self.height,
            bits_per_pixel: self.bits_per_pixel,
            firmware: self.firmware,
        }
    }
}

/// Everything the machine can do, in one bundle.
pub struct Services {
    pub input: Input,
    pub clock: Clock,
    pub storage: Storage,
    pub display: Display,
    pub power: Power,
}

impl Services {
    pub fn new(
        screen: &abi::surface::Surface,
        handover: &crate::boot::Handover,
        entry_ticks: u64,
    ) -> Self {
        let width = screen.width as i32;
        let height = screen.height as i32;
        Self {
            input: Input {
                ps2: Ps2::init(width, height),
                keyboard: Keyboard::new(),
                width,
                height,
            },
            clock: Clock::new(&handover.timing, entry_ticks),
            storage: Storage,
            display: Display {
                width,
                height,
                bits_per_pixel: (screen.bytes_per_pixel() * 8) as u8,
                firmware: handover.firmware.name(),
            },
            power: Power::new(),
        }
    }
}
