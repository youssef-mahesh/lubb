//! What a program is handed when it starts.
//!
//! A program learns two things from the kernel that it cannot compute: where
//! the machine page is, and which handle it was given to start with. The page
//! is the machine's counters, mapped read-only; this is the other one.
//!
//! It is a page and not a register because a register is a calling convention
//! every program has to agree with, and a page is a place. Linux hands a new
//! program its arguments and its environment the same way: a region at a fixed
//! address, laid out by the ABI and written by the loader before the program
//! runs. One frame, read-only to the program, written by the kernel before the
//! process is runnable, so there is no window in which a program could see it
//! half filled.

/// Where the bootstrap page is mapped in every program's space.
///
/// Chosen against the other fixed addresses: the arena ends at 0x62000000, the
/// windows sit at 0x68000000 and the machine page is at 0x70000000. This is
/// below all of them and above the image, which is loaded at 0x400000.
pub const PAGE: usize = 0x0000_0000_5000_0000;

/// The handle the program was started with: the endpoint it is allowed to call
/// first, or zero when it was given none.
pub const HANDLE: usize = 0;
/// How many handles the page can carry. One today; the room is here so a
/// program that is started with two does not need a different page.
pub const SLOTS: usize = 8;

/// Reads one slot of the page. The page is read-only to the program, so this
/// is a load and not a call.
///
/// # Safety
/// The loader maps the page before the program runs; a program that calls this
/// without that mapping in place faults, which is what it should do.
pub unsafe fn slot(index: usize) -> u64 {
    let base = PAGE as *const u64;
    core::ptr::read_volatile(base.add(index))
}

/// The handle this program was started with, or zero.
///
/// # Safety
/// As `slot`.
pub unsafe fn handle() -> u64 {
    slot(HANDLE)
}
