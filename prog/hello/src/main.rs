//! The smallest program the loader can be proved on.
//!
//! It is a real image: its own ELF, its own entry point, its own address, and
//! nothing linked in from the kernel. It writes one line to the serial port
//! and then parks. When the loader works, this line appears; when it does not,
//! nothing does, and the loader's refusal says why.

#![no_std]
#![no_main]

use core::arch::asm;

/// The one call this program needs: DEBUG_WRITE, number 60, with the pointer
/// in rdi and the length in rsi. Port I/O would need IOPL or a TSS bitmap; a
/// program asks the kernel instead, which is the whole point of having a
/// boundary.
fn debug_write(text: &[u8]) {
    unsafe {
        asm!(
            "syscall",
            in("rax") 60u64,
            in("rdi") text.as_ptr() as u64,
            in("rsi") text.len() as u64,
            in("rdx") 0u64,
            out("rcx") _,
            out("r11") _,
        );
    }
}

fn line(text: &[u8]) {
    debug_write(text);
    debug_write(b"\n");
}

/// Leave, so the kernel gets its thread back and the desktop still comes up
/// after this program has had its turn.
fn exit() -> ! {
    unsafe {
        asm!("syscall", in("rax") 0u64, in("rdi") 0u64, out("rcx") _, out("r11") _);
        asm!("ud2", options(noreturn));
    }
}

/// Where the machine publishes its counters: one page, mapped read-only into
/// this program's space. Reading it costs nothing, which is why the counters
/// are a page and not a call.
const STATS: *const u64 = 0x0000_0000_7000_0000usize as *const u64;

fn hex(value: u64) {
    let digits = b"0123456789ABCDEF";
    let mut out = [0u8; 16];
    for (index, slot) in out.iter_mut().enumerate() {
        let shift = (15 - index) * 4;
        *slot = digits[((value >> shift) & 0xf) as usize];
    }
    debug_write(&out);
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    line(b"hello: a program from its own image");
    debug_write(b"hello: before the page\n");
    // SAFETY: the page is mapped read-only by the loader before this runs.
    hex(unsafe { core::ptr::read_volatile(STATS) });
    debug_write(b"\nhello: after the page\n");
    exit();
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
