//! The smallest program the loader can be proved on.
//!
//! It is a real image: its own ELF, its own entry point, its own address, and
//! nothing linked in from the kernel. It writes one line to the serial port
//! and then parks. When the loader works, this line appears; when it does not,
//! nothing does, and the loader's refusal says why.

#![no_std]
#![no_main]

use core::arch::asm;

const COM1: u16 = 0x3f8;

fn out(byte: u8) {
    unsafe {
        asm!("out dx, al", in("dx") COM1, in("al") byte, options(nomem, nostack, preserves_flags));
    }
}

fn line(text: &[u8]) {
    for &byte in text {
        out(byte);
    }
    out(b'\n');
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    line(b"hello: a program from its own image");
    loop {
        unsafe { asm!("hlt", options(nomem, nostack)) }
    }
}

#[panic_handler]
fn panicked(_: &core::panic::PanicInfo) -> ! {
    line(b"hello: panicked");
    loop {
        unsafe { asm!("hlt", options(nomem, nostack)) }
    }
}
