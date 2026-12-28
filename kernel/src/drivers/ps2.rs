//! The PS/2 controller: a keyboard and a mouse, polled.
//!
//! Phase 1 polls. Interrupts arrive in phase 2, when there is an IDT and an
//! APIC to route them; until then the frame loop asks the controller whether
//! anything happened, which is slower but has no way to deadlock.
//!
//! The controller is the 8042 pair at ports 0x64 (status and commands) and
//! 0x60 (data). The keyboard is the primary device, the mouse hangs off the
//! auxiliary port, and the difference is one bit in the status register.

use ::core::arch::asm;

const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;
const COMMAND: u16 = 0x64;

/// Status bit: something is waiting in the data port.
const OUTPUT_FULL: u8 = 1;
/// Status bit: that something came from the auxiliary port (the mouse).
const FROM_MOUSE: u8 = 1 << 5;
/// Status bit: the controller will not accept a byte yet.
const INPUT_FULL: u8 = 1 << 1;

fn inb(port: u16) -> u8 {
    let value: u8;
    unsafe {
        asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags));
    }
    value
}

fn outb(port: u16, value: u8) {
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
    }
}

/// Waits until the controller will accept a byte, or gives up: a controller
/// that never drains must not hang the boot.
fn wait_to_write() -> bool {
    for _ in 0..100_000 {
        if inb(STATUS) & INPUT_FULL == 0 {
            return true;
        }
    }
    false
}

/// Waits until there is a byte to read, or gives up.
fn wait_to_read() -> bool {
    for _ in 0..100_000 {
        if inb(STATUS) & OUTPUT_FULL != 0 {
            return true;
        }
    }
    false
}

fn write_command(command: u8) -> bool {
    if !wait_to_write() {
        return false;
    }
    outb(COMMAND, command);
    true
}

fn write_data(value: u8) -> bool {
    if !wait_to_write() {
        return false;
    }
    outb(DATA, value);
    true
}

fn read_data() -> u8 {
    inb(DATA)
}

/// Throws away anything already waiting, including the mouse's leftovers.
fn flush() {
    for _ in 0..64 {
        if inb(STATUS) & OUTPUT_FULL == 0 {
            return;
        }
        let _ = read_data();
    }
}

/// One mouse packet: three bytes, the first of which says whether the packet
/// is the start of one.
#[derive(Clone, Copy)]
struct MousePacket {
    bytes: [u8; 3],
    filled: usize,
}

pub struct Ps2 {
    /// A packet is being assembled.
    packet: MousePacket,
    /// Where the pointer is, in screen pixels.
    pub x: i32,
    pub y: i32,
    pub buttons: u8,
    /// How many bytes have been thrown away because they did not look like a
    /// packet: a diagnostic the desktop can print.
    pub resynchronised: u32,
}

impl Ps2 {
    /// Brings the controller up: translation on, both devices enabled, mouse
    /// reporting on. Everything it reads while doing so is discarded, because
    /// there is no interpreter yet.
    pub fn init(width: i32, height: i32) -> Self {
        flush();

        // Read the configuration byte, then clear the two interrupt bits: this
        // kernel polls, so no interrupt should be enabled.
        if write_command(0x20) {
            if wait_to_read() {
                let mut config = read_data();
                config &= !0b0000_0011; // IRQ1 and IRQ12 off
                config |= 0b0100_0000; // translation on: scancode set 1
                if write_command(0x60) {
                    write_data(config);
                }
            }
        }

        // Enable both ports.
        write_command(0xAE);
        write_command(0xA8);
        flush();

        // The mouse: default settings, then data reporting on.
        write_command(0xD4);
        write_data(0xF6);
        flush();
        write_command(0xD4);
        write_data(0xF4);
        flush();

        Self {
            packet: MousePacket {
                bytes: [0; 3],
                filled: 0,
            },
            x: width / 2,
            y: height / 2,
            buttons: 0,
            resynchronised: 0,
        }
    }

    /// Drains everything the controller has, calling `key` for keyboard bytes
    /// and moving the pointer for mouse packets.
    pub fn poll(&mut self, mut key: impl FnMut(u8), width: i32, height: i32) {
        // A bounded number of bytes per frame: a stuck controller cannot then
        // starve the frame loop.
        for _ in 0..64 {
            let status = inb(STATUS);
            if status & OUTPUT_FULL == 0 {
                return;
            }
            let data = read_data();
            if status & FROM_MOUSE != 0 {
                self.mouse_byte(data, width, height);
            } else {
                key(data);
            }
        }
    }

    fn mouse_byte(&mut self, byte: u8, width: i32, height: i32) {
        // The first byte of a packet always has bit 3 set. If it is not set,
        // the stream is out of step: drop bytes until it is.
        if self.packet.filled == 0 && byte & 0x08 == 0 {
            self.resynchronised += 1;
            return;
        }
        self.packet.bytes[self.packet.filled] = byte;
        self.packet.filled += 1;
        if self.packet.filled < 3 {
            return;
        }
        self.packet.filled = 0;

        let flags = self.packet.bytes[0];
        let mut dx = self.packet.bytes[1] as i32;
        let mut dy = self.packet.bytes[2] as i32;
        if flags & 0x10 != 0 {
            dx -= 256;
        }
        if flags & 0x20 != 0 {
            dy -= 256;
        }
        // The mouse reports up as positive; the screen's y grows downwards.
        self.x = (self.x + dx).clamp(0, width - 1);
        self.y = (self.y - dy).clamp(0, height - 1);
        self.buttons = flags & 0b111;
    }
}
