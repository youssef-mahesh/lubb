//! The second program this system runs, and the shape the next one copies.
//!
//! It is started with one handle in its bootstrap page: an endpoint it may
//! call. It calls it, is answered with a handle to a file, and then does the
//! four things that make a capability a capability rather than a number:
//!
//! - reads the file's bytes through the handle, and says how many and what they
//!   sum to, so the line is about the contents and not about a count;
//! - tries to write through it and is refused;
//! - seeks back to the start and reads the same bytes again, after the process
//!   that gave it the handle has exited;
//! - tries a handle it was never given and is refused.
//!
//! Every line it prints is the boot's own evidence: a summary of this program
//! would be a claim about it.
//!
//! The structure is deliberate: `_start` does nothing but call `main`, the
//! syscalls are in one place with their numbers named, and each check is one
//! function that returns whether it passed. A program that is copied should be
//! copied for its shape as much as for what it does.

#![no_std]
#![no_main]

use core::arch::asm;

/// The calls this program makes, by number, named once.
mod sys {
    pub const EXIT: u64 = 0;
    pub const IPC_CALL_HANDLE: u64 = 25;
    pub const FILE_READ: u64 = 31;
    pub const FILE_SEEK: u64 = 34;
    pub const FILE_WRITE: u64 = 35;
    pub const DEBUG_WRITE: u64 = 60;
}

/// One syscall with three arguments, returning what the kernel returned.
///
/// # Safety
/// The kernel checks every pointer it is given, so a wrong one is refused
/// rather than followed; the unsafety here is that a caller can ask for a call
/// that has effects.
unsafe fn syscall(number: u64, a: u64, b: u64, c: u64) -> i64 {
    let result: i64;
    asm!(
        "syscall",
        inlateout("rax") number => result,
        in("rdi") a,
        in("rsi") b,
        in("rdx") c,
        out("rcx") _,
        out("r11") _,
    );
    result
}



fn write(text: &[u8]) {
    // SAFETY: the text is this program's own memory, which the kernel checks.
    unsafe {
        syscall(sys::DEBUG_WRITE, text.as_ptr() as u64, text.len() as u64, 0);
    }
}

/// One check, one line, with the number it produced.
///
/// The whole line is built here and written with one call: three calls made
/// three lines on the serial port, because the kernel prefixes every write with
/// its own stamp, and a check that reads as three lines is a check nobody
/// reads twice.
fn report(label: &[u8], value: i64) {
    let mut line = [0u8; 96];
    let mut at = 0;
    let mut put = |byte: u8| {
        if at < line.len() {
            line[at] = byte;
            at += 1;
        }
    };
    for byte in label {
        put(*byte);
    }
    put(b' ');
    let magnitude = if value < 0 {
        put(b'-');
        (value as i128).unsigned_abs() as u64
    } else {
        value as u64
    };
    let mut digits = [0u8; 20];
    let mut count = 0;
    let mut rest = magnitude;
    loop {
        digits[count] = b'0' + (rest % 10) as u8;
        count += 1;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    while count > 0 {
        count -= 1;
        put(digits[count]);
    }
    put(b'\n');
    write(&line[..at]);
}

/// Reads into `buffer` through `handle`, returning what the kernel said: how
/// many bytes, or the negative error.
fn read(handle: u64, buffer: &mut [u8]) -> i64 {
    // SAFETY: the buffer is this program's own stack.
    unsafe {
        syscall(
            sys::FILE_READ,
            handle,
            buffer.as_mut_ptr() as u64,
            buffer.len() as u64,
        )
    }
}

/// The sum of the bytes that were read.
///
/// A count alone cannot tell a read that landed on the file from a read that
/// landed on the right number of zeroes; the fixture's every byte is a function
/// of its offset, so the sum names the contents.
fn sum(bytes: &[u8]) -> i64 {
    let mut total = 0i64;
    for byte in bytes {
        total += *byte as i64;
    }
    total
}

/// Moves the file's position back to the start, returning where it landed or
/// the negative error.
fn rewind(handle: u64) -> i64 {
    // SAFETY: a seek touches no memory of this program's.
    unsafe { syscall(sys::FILE_SEEK, handle, 0, 0) }
}

/// Tries to write one byte through `handle`.
fn write_one(handle: u64) -> i64 {
    let byte = [b'x'; 1];
    // SAFETY: as above.
    unsafe { syscall(sys::FILE_WRITE, handle, byte.as_ptr() as u64, 1) }
}

fn exit() -> ! {
    // SAFETY: the kernel ends the thread; the program has nothing left to run.
    unsafe {
        syscall(sys::EXIT, 0, 0, 0);
        asm!("ud2", options(noreturn));
    }
}

fn main() -> ! {
    // SAFETY: the loader maps the bootstrap page before this program runs.
    let endpoint = unsafe { abi::bootstrap::handle() };
    report(b"peer: started, the endpoint handle is", endpoint as i64);
    if endpoint == 0 {
        write(b"peer: DEFECT, no handle to start with\n");
        exit();
    }
    // The call that carries a handle back. The answer is one word, so the
    // handle comes back through a buffer this program owns - the same shape
    // every syscall that returns more than a word uses.
    let mut carried = [0u64; 1];
    // SAFETY: the buffer is this program's own stack and the kernel checks it.
    let answered = unsafe {
        syscall(
            sys::IPC_CALL_HANDLE,
            endpoint,
            1,
            carried.as_mut_ptr() as u64,
        )
    };
    let file = carried[0];
    report(b"peer: the call answered", answered);
    report(b"peer: the buffer the answer wrote, negative is the reason", carried[0] as i64);
    if answered < 0 || file == 0 {
        write(b"peer: DEFECT, the answer carried no handle\n");
        exit();
    }
    report(b"peer: the handle the answer carried is", file as i64);

    // The fixture is a hundred bytes; a buffer that size reads all of it in one
    // call, so the count and the sum are the file's and not a prefix of it.
    let mut contents = [0u8; 100];
    let got = read(file, &mut contents);
    report(b"peer: bytes read through the handle", got);
    report(b"peer: the sum of those bytes", sum(&contents));

    let refused = write_one(file);
    report(b"peer: write through the handle, -13 is EACCES", refused);

    // The process that answered has exited by now. The handle is this
    // program's, and it outlives the one that gave it: the same bytes come back.
    report(b"peer: seek back to the start", rewind(file));
    let mut again = [0u8; 100];
    let after = read(file, &mut again);
    report(b"peer: bytes read again after the giver exited", after);
    report(b"peer: the sum of those bytes", sum(&again));

    let guessed = read(file.wrapping_add(1 << 4), &mut contents);
    report(b"peer: a handle it was never given, -9 is EBADF", guessed);

    write(b"peer: done\n");
    exit();
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    main()
}

#[panic_handler]
fn panicked(_: &core::panic::PanicInfo) -> ! {
    write(b"peer: panicked\n");
    loop {
        // SAFETY: nothing left to run.
        unsafe { asm!("hlt", options(nomem, nostack)) }
    }
}
