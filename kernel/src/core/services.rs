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
        let ps2 = ps2::init(width, height);
        // What this machine is, in one place, once: the screen the firmware
        // left, whether the 8042 answered, and which PCI controllers are on
        // the bus. Everything above asks this rather than finding out itself.
        let platform = crate::platform::probe(
            ps2,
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
        let mut usb = crate::drivers::xhci::Summary {
            ports: 0,
            devices: 0,
            enabled: 0,
        };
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
            usb = crate::drivers::xhci::probe(platform.xhci_bar);
        }
        if platform.ahci {
            let (line, length) = crate::platform::describe_ahci(&platform);
            crate::boot::debug_print(
                // SAFETY: as above.
                unsafe { core::str::from_utf8_unchecked(&line[..length]) },
            );
            let (config, length) = crate::platform::describe_config(&platform);
            crate::boot::debug_print(
                // SAFETY: as above.
                unsafe { core::str::from_utf8_unchecked(&config[..length]) },
            );
            crate::drivers::ahci::probe(platform.ahci_bar, platform.ahci_bar_size);
        }
        if platform.net_at != (0, 0, 0) {
            crate::drivers::net::start(platform.net_bar);
        }
        if platform.sound {
            let mut text = abi::fmt::Buf::new();
            text.push_str("hda: controller at ")
                .push_u64(platform.sound_at.0 as u64)
                .push_str(":")
                .push_u64(platform.sound_at.1 as u64)
                .push_str(".")
                .push_u64(platform.sound_at.2 as u64)
                .push_str(", bar ")
                .push_hex(platform.sound_bar)
                .push_str(" of ")
                .push_u64(platform.sound_size)
                .push_str(" bytes\n");
            crate::boot::debug_print(text.as_str());
            crate::drivers::hda::play(platform.sound_bar, platform.sound_size);
        }
        // The block: what machine this is and what the system did with it, in
        // one place, in order, short enough to read top to bottom. Everything
        // above it is the working; this is the answer, and it is what a person
        // sending us one line from a machine that failed will send.
        // One line at a time: the formatter has a fixed buffer, and a block
        // built as one string silently truncated at the end of that buffer -
        // which is how a boot log came out reading "machine: usinput:".
        let mut first = abi::fmt::Buf::new();
        first
            .push_str("machine: screen ")
            .push_u64(platform.screen_width as u64)
            .push_str("x")
            .push_u64(platform.screen_height as u64)
            .push_str(", stride ")
            .push_u64(platform.screen_stride as u64)
            .push_str(", ")
            .push_u64(platform.bytes_per_pixel as u64)
            .push_str(" bytes a pixel\n");
        crate::boot::debug_print(first.as_str());
        let mut controllers = abi::fmt::Buf::new();
        controllers.push_str("machine: ");
        if platform.ps2 {
            controllers.push_str("ps2 ");
        }
        if platform.xhci {
            controllers.push_str("xhci ");
        }
        if platform.ahci {
            controllers.push_str("ahci ");
        }
        if platform.nvme {
            controllers.push_str("nvme ");
        }
        if platform.bits() == 0 {
            controllers.push_str("no controller");
        }
        controllers.push_str("\n");
        crate::boot::debug_print(controllers.as_str());
        let mut input = abi::fmt::Buf::new();
        input.push_str("machine: input ");
        if platform.ps2 {
            input.push_str("ps2 keyboard and mouse");
        } else if platform.xhci {
            input.push_str("usb only, no HID driver yet");
        } else {
            input.push_str("none");
        }
        input.push_str("\n");
        crate::boot::debug_print(input.as_str());
        if platform.xhci {
            let mut usb_line = abi::fmt::Buf::new();
            usb_line
                .push_str("machine: usb ")
                .push_u64(usb.ports as u64)
                .push_str(" ports, ")
                .push_u64(usb.devices as u64)
                .push_str(" devices, ")
                .push_u64(usb.enabled as u64)
                .push_str(" enabled\n");
            crate::boot::debug_print(usb_line.as_str());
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
