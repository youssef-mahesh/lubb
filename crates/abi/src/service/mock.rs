//! The mock: every service, answered from memory.
//!
//! This is what the gallery runs the kit on. It is also what a port of the
//! desktop to another machine would start from: implement the five traits and
//! the shell comes up unchanged.

use super::clock::{ClockService, WallClock};
use super::display::{DisplayInfo, DisplayService};
use super::input::{Events, InputService, KeyEvent, Modifiers, Pointer};
use super::power::PowerService;
use super::storage::{Entry, EntryKind, StorageService};

const ENTRIES: [Entry; 4] = [
    Entry {
        name: "Mock volume",
        detail: "read only",
        kind: EntryKind::Volume,
    },
    Entry {
        name: "documents",
        detail: "3 items",
        kind: EntryKind::Folder,
    },
    Entry {
        name: "notes.txt",
        detail: "1.2 KiB",
        kind: EntryKind::File,
    },
    Entry {
        name: "readme.txt",
        detail: "0.4 KiB",
        kind: EntryKind::File,
    },
];

pub struct Mock {
    pub millis: u64,
    pub pointer: Pointer,
    /// Events the caller wants the mock to report on the next poll. The
    /// gallery and any test drive the desktop through this.
    pub pending: [KeyEvent; 8],
    pub pending_count: usize,
    pub shut_down: bool,
}

impl Mock {
    pub const fn new() -> Self {
        Self {
            millis: 0,
            pointer: Pointer {
                x: 640,
                y: 400,
                buttons: 0,
            },
            pending: [KeyEvent::NONE; 8],
            pending_count: 0,
            shut_down: false,
        }
    }

    pub fn push_key(&mut self, event: KeyEvent) {
        if self.pending_count < self.pending.len() {
            self.pending[self.pending_count] = event;
            self.pending_count += 1;
        }
    }
}

impl InputService for Mock {
    fn poll(&mut self, events: &mut Events) {
        for index in 0..self.pending_count {
            events.push_key(self.pending[index]);
        }
        self.pending_count = 0;
    }

    fn pointer(&self) -> Pointer {
        self.pointer
    }

    fn modifiers(&self) -> Modifiers {
        Modifiers::NONE
    }

    fn describe(&self) -> &'static str {
        "mock input"
    }
}

impl ClockService for Mock {
    fn millis(&self) -> u64 {
        self.millis
    }

    fn wall(&self) -> Option<WallClock> {
        Some(WallClock {
            hours: 19,
            minutes: 42,
            seconds: 0,
            label: "UTC",
        })
    }

    fn source(&self) -> &'static str {
        "mock clock"
    }
}

impl StorageService for Mock {
    fn entries(&self) -> &'static [Entry] {
        &ENTRIES
    }

    fn label(&self) -> &'static str {
        "mock volume, no filesystem yet"
    }
}

impl DisplayService for Mock {
    fn info(&self) -> DisplayInfo {
        DisplayInfo {
            width: 1280,
            height: 800,
            bits_per_pixel: 32,
            firmware: "gallery (no firmware)",
        }
    }
}

impl PowerService for Mock {
    fn shutdown(&mut self) {
        self.shut_down = true;
    }

    fn describe(&self) -> &'static str {
        "mock power"
    }
}
