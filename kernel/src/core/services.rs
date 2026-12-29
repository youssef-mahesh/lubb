//! The real implementations of the five services, wired to this machine.

use crate::arch::clock::Clock;
use crate::arch::power::Power;
use crate::drivers::ps2;
use abi::service::{
    DisplayInfo, DisplayService, Entry, EntryKind, Events, InputService, Modifiers, Pointer,
    StorageService,
};

/// The input devices. The controller itself lives in the driver, because the
/// interrupt handler reaches it with no context to pass; what is here is the
/// queue between them and the frame loop.
pub struct Input {
    pub width: i32,
    pub height: i32,
}

impl InputService for Input {
    /// Takes what the interrupt handler queued. It never touches the hardware:
    /// if this returns nothing, nothing arrived.
    fn poll(&mut self, events: &mut Events) {
        // What the frame loop spends taking input, measured: with interrupts
        // this is a queue drain, and the number is small enough that a change
        // in it is worth knowing about.
        let start = crate::boot::rdtsc();
        while let Some(event) = crate::core::interrupts::pop() {
            events.push(event);
        }
        let elapsed = crate::boot::rdtsc().wrapping_sub(start);
        crate::core::interrupts::record_poll(elapsed);
    }

    fn pointer(&self) -> Pointer {
        let device = ps2::device();
        Pointer {
            x: device.x,
            y: device.y,
            buttons: device.buttons,
        }
    }

    fn modifiers(&self) -> Modifiers {
        crate::drivers::keyboard::keyboard().modifiers()
    }

    fn describe(&self) -> &'static str {
        "PS/2 keyboard + mouse, on IRQ1 and IRQ12"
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
        // The controller comes up here, in interrupt mode: from now on it
        // raises IRQ1 and IRQ12 and nothing polls it.
        ps2::init(width, height);
        // What this machine is, in one place, once: the screen the firmware
        // left, whether the 8042 answered, and which PCI controllers are on
        // the bus. Everything above asks this rather than finding out itself.
        let platform = crate::platform::probe(
            true,
            (
                screen.width,
                screen.height,
                screen.stride(),
                screen.bytes_per_pixel(),
            ),
        );
        crate::machine::set_platform(platform.bits());
        let (line, length) = crate::platform::describe(&platform);
        crate::boot::debug_print(
            // SAFETY: the line is a local the printer copies out of before this
            // returns, and the length is its own.
            unsafe { core::str::from_utf8_unchecked(&line[..length]) },
        );
        if platform.xhci {
            let (line, length) = crate::platform::describe_xhci(&platform);
            crate::boot::debug_print(
                // SAFETY: as above.
                unsafe { core::str::from_utf8_unchecked(&line[..length]) },
            );
            let (line, length) = crate::platform::describe_xhci_capabilities(&platform);
            crate::boot::debug_print(
                // SAFETY: as above.
                unsafe { core::str::from_utf8_unchecked(&line[..length]) },
            );
            // The controller, reset and walked: the first step that says
            // whether this machine presents a device at all.
            crate::drivers::xhci::probe(platform.xhci_bar);
        }
        // And which input path that adds up to: one line, so the first thing
        // a log says on a machine nobody has booted is whether it was read.
        let (line, length) = crate::platform::describe_input(&platform);
        crate::boot::debug_print(
            // SAFETY: as above.
            unsafe { core::str::from_utf8_unchecked(&line[..length]) },
        );
        Self {
            input: Input { width, height },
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
