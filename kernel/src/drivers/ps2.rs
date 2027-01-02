//! The PS/2 controller: a keyboard and a mouse, on interrupts.
//!
//! IRQ1 (GSI 1) says a keyboard byte is waiting and IRQ12 (GSI 12) says a mouse
//! byte is. Both arrive per byte, not per key, so the handler reads the status
//! port and drains everything there before returning: a handler that takes one
//! byte per interrupt loses mouse packets under load, and a stuttering pointer
//! looks like a rendering problem rather than a lost packet.
//!
//! The controller is the 8042 pair at ports 0x64 (status and commands) and
//! 0x60 (data). The keyboard is the primary device, the mouse hangs off the
//! auxiliary port, and the difference is one bit in the status register.

use ::core::arch::asm;
use ::core::sync::atomic::{AtomicU32, Ordering};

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

/// The byte a device sends to say it has done what it was told, and the one it
/// sends to say it did not understand and wants the command again.
const ACK: u8 = 0xFA;
const RESEND: u8 = 0xFE;

/// Waits for a device's acknowledge after a command.
///
/// The controller is two devices on one data port, and a byte can arrive
/// between the command and its answer - a key pressed while the mouse was
/// being configured is the ordinary case. So this reads until it sees the
/// ack, answers a resend with a resend of its own, and gives up rather than
/// hanging the boot. QEMU answers in a handful of polls; VirtualBox's 8042 is
/// slower and this is the difference between a mouse that comes up there and
/// one that does not.
fn wait_ack(retries: u32) -> bool {
    for _ in 0..retries {
        if !wait_to_read() {
            return false;
        }
        match read_data() {
            ACK => return true,
            RESEND => return false,
            // Something else (a keystroke, a stray byte): keep waiting.
            _ => {}
        }
    }
    false
}

/// Sends a byte to the auxiliary port, waits for its ack, and retries once on
/// a resend: the sequence the OSDev controller notes and Linux's i8042 both
/// use, minus the retry loops that exist for broken hardware we have not met.
fn write_mouse(value: u8) -> bool {
    if !write_command(0xD4) {
        return false;
    }
    if !write_data(value) {
        return false;
    }
    if wait_ack(64) {
        return true;
    }
    // One retry: a device that asked for the byte again gets it again.
    if !write_command(0xD4) {
        return false;
    }
    if !write_data(value) {
        return false;
    }
    wait_ack(64)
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
    /// How many complete packets have arrived, ever.
    pub packets: u32,
    /// The mouse acknowledged its configuration. A controller that did not
    /// answer is reported rather than assumed.
    pub present: bool,
}

impl Ps2 {
    /// Brings the controller up: translation on, both devices enabled, mouse
    /// reporting on. Everything it reads while doing so is discarded, because
    /// there is no interpreter yet.
    pub fn init(width: i32, height: i32) -> Self {
        // Is there a controller at all? A machine with none leaves the port
        // floating, and a floating bus reads all ones - so 0xFF at the status
        // port is the same "there is nothing here" test Linux's i8042 makes
        // before it touches a byte (i8042.c, i8042_flush's sibling test). It
        // matters that this is asked rather than assumed: the kernel used to
        // pass "ps2" to the platform layer as a constant, so a machine with no
        // controller was reported as having one, and the boot log's input line
        // said the 8042 answered on a machine where it had been removed.
        CONTROLLER.store(false, Ordering::Relaxed);
        if inb(STATUS) == 0xFF {
            return Self::dead(width, height);
        }
        // Disable both ports and drain what is already there before touching
        // the configuration. A controller a bootloader left enabled can be
        // holding a byte, and the first byte read after that is not the answer
        // to the question just asked - Linux's i8042 does exactly this, and
        // says so in as many words.
        write_command(0xAD);
        write_command(0xA7);
        flush();

        // Read the configuration byte, then set the two interrupt bits: the
        // controller now raises IRQ1 and IRQ12 instead of being asked.
        let mut config_written = false;
        if write_command(0x20) {
            if wait_to_read() {
                let mut config = read_data();
                config |= 0b0000_0011; // IRQ1 and IRQ12 on
                config |= 0b0100_0000; // translation on: scancode set 1
                config &= !0b0001_0000; // the aux clock stays on
                if write_command(0x60) {
                    config_written = write_data(config);
                }
            }
        }
        CONTROLLER.store(config_written, Ordering::Relaxed);
        if !config_written {
            // Nothing here is worth a wrong configuration: say so and leave
            // the controller alone rather than writing half a byte.
            return Self::dead(width, height);
        }

        // Enable both ports.
        write_command(0xAE);
        write_command(0xA8);
        flush();

        // The mouse: default settings, then data reporting on, each one
        // acknowledged. A mouse that did not ack is a mouse that is not there.
        let mut reporting = false;
        if write_mouse(0xF6) {
            reporting = write_mouse(0xF4);
        }
        flush();

        let mut device = Self {
            packet: MousePacket {
                bytes: [0; 3],
                filled: 0,
            },
            x: width / 2,
            y: height / 2,
            buttons: 0,
            resynchronised: 0,
            packets: 0,
            present: reporting,
        };
        device.x = width / 2;
        device.y = height / 2;
        device
    }

    /// A controller that did not answer: the pointer stays in the middle and
    /// says so, instead of pretending to be a mouse.
    fn dead(width: i32, height: i32) -> Self {
        Self {
            packet: MousePacket {
                bytes: [0; 3],
                filled: 0,
            },
            x: width / 2,
            y: height / 2,
            buttons: 0,
            resynchronised: 0,
            packets: 0,
            present: false,
        }
    }

    /// Drains everything the controller has. Called from the interrupt
    /// handler, which is why it takes no arguments and returns nothing.
    pub fn drain(&mut self, width: i32, height: i32) {
        // Bounded: a controller that never stops producing must not trap the
        // machine inside an interrupt.
        for _ in 0..64 {
            let status = inb(STATUS);
            if status & OUTPUT_FULL == 0 {
                return;
            }
            let data = read_data();
            if status & FROM_MOUSE != 0 {
                self.mouse_byte(data, width, height);
            } else {
                crate::drivers::keyboard::feed(data);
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
        // A button is an event with the place it happened at, not a bit a
        // program has to diff between frames: a press and a release inside one
        // frame are two events, and a diff sees neither.
        let buttons = flags & 0b111;
        let changed = buttons ^ self.buttons;
        if changed != 0 {
            for (bit, button) in [
                (1u8, abi::service::Button::Left),
                (2u8, abi::service::Button::Right),
                (4u8, abi::service::Button::Middle),
            ] {
                if changed & bit != 0 {
                    crate::core::interrupts::push(abi::service::Event::Button(
                        abi::service::ButtonEvent {
                            x: self.x,
                            y: self.y,
                            button,
                            pressed: buttons & bit != 0,
                        },
                    ));
                }
            }
        }
        self.buttons = buttons;

        // A pointer that does not move is either a mouse that is not there or a
        // packet that is not arriving, and the two look identical from the
        // screen. So the packets say so themselves: the first one, and then one
        // in every sixty-four, with what it asked for and where the pointer went.
        self.packets += 1;
        if self.packets == 1 || self.packets % 64 == 0 {
            let mut text = abi::fmt::Buf::new();
            text.push_str("ps2: mouse packet ")
                .push_u64(self.packets as u64)
                .push_str(" dx ")
                .push_u64((dx as i64 + 128) as u64)
                .push_str(" dy ")
                .push_u64((dy as i64 + 128) as u64)
                .push_str(" at ")
                .push_u64(self.x as u64)
                .push_str(",")
                .push_u64(self.y as u64)
                .push_str(" buttons ")
                .push_u64(self.buttons as u64)
                .push_str("\n");
            crate::boot::debug_print(text.as_str());
        }
    }
}

/// The one controller. Interrupts arrive with no context, so the device lives
/// here and the handler reaches it directly.
static mut DEVICE: Ps2 = Ps2 {
    packet: MousePacket { bytes: [0; 3], filled: 0 },
    x: 0,
    y: 0,
    buttons: 0,
    resynchronised: 0,
    packets: 0,
    present: false,
};

/// The controller, for anything that needs the pointer position.
pub fn device() -> &'static mut Ps2 {
    // SAFETY: single core; the handler and the frame loop never run at the same
    // time, because the handler returns before the loop continues.
    unsafe { &mut *::core::ptr::addr_of_mut!(DEVICE) }
}

/// Brings the controller up and leaves it in interrupt mode. Returns whether
/// there was a controller to bring up: the platform layer reports that answer
/// rather than a constant.
pub fn init(width: i32, height: i32) -> bool {
    let device = device();
    *device = Ps2::init(width, height);
    device.x = width / 2;
    device.y = height / 2;
    CONTROLLER.load(Ordering::Relaxed)
}

/// Whether the 8042 answered its configuration commands, which is what the
/// platform layer reports. It is not the same question as "did the mouse
/// acknowledge": a machine can have a working keyboard and a mouse that never
/// answers, and calling that machine "no PS/2" would be the same kind of lie
/// in the other direction.
static CONTROLLER: ::core::sync::atomic::AtomicBool =
    ::core::sync::atomic::AtomicBool::new(false);

/// What the keyboard and mouse interrupts call: drain the controller, which
/// queues key events and moves the pointer.
pub fn handle_interrupt(width: i32, height: i32) {
    if width <= 0 || height <= 0 {
        // No screen has been found, so there is no box to keep the pointer in.
        // Clamping to a guess is how a pointer ends up somewhere the screen is
        // not, and a clamp with no box at all is a panic: the packet is read and
        // dropped, and the first one says so rather than the screen quietly
        // doing nothing.
        let seen = BLIND.fetch_add(1, Ordering::Relaxed) + 1;
        if seen == 1 {
            crate::boot::debug_print(
                "ps2: a mouse packet arrived before any screen was known, so the pointer did not move\n",
            );
        }
        return;
    }
    device().drain(width, height);
}

/// How many mouse packets were dropped because no screen was known yet.
static BLIND: AtomicU32 = AtomicU32::new(0);
