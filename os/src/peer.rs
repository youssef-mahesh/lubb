//! The capability demonstration, from a program rather than from the boot.
//!
//! Everything the capability model does has been proven by the boot's own
//! tables. A table can receive a handle; only a program can show that a program
//! can. This starts the second program this system runs, with its own page
//! tables, its own stack and its own entry point, hands it one endpoint in its
//! bootstrap page, and lets it do the four things that make a capability a
//! capability: read through what it is given, be refused a write, keep the
//! handle after the process that gave it has gone, and be refused a handle it
//! was never given.
//!
//! The order here is the whole of the safety argument. The server's thread slot
//! is reserved and not queued; the peer's thread slot is reserved and not
//! queued; the peer's process is made and the endpoint is transferred into it;
//! only then is the peer put on the run queue. A cooperative scheduler plus "the
//! boot will not yield in between" would be a race. This has no window at all.

use abi::ipc::{Endpoints, Rights};
use abi::thread::Threads as _;

use crate::boot;

/// The second program this system runs, embedded the way the first one is.
static PEER_IMAGE: &[u8] = include_bytes!("../../prog/peer/target/x86_64-unknown-none/release/peer");

/// What the peer is told about itself. It outlives the process and nothing else
/// writes it.
static mut PEER_IDENTITY: kernel::process::Identity = kernel::process::Identity {
    pid: 2,
    uid: 0,
    root: 0,
    entry: 0,
    stack_top: 0,
};

/// The server the peer calls: one call, one answer carrying a handle to the
/// fixture narrowed to reading, and then it leaves. It leaving is the point -
/// the peer's second read is proof that a handle outlives the process that gave
/// it.
pub extern "C" fn peer_server(_argument: usize) -> ! {
    kernel::memory::print_line("peer: the server is up on thread ", kernel::thread::current_slot(), "");
    let file = match kernel::files::open(b"FIX100.BIN") {
        Ok(file) => file,
        Err(error) => {
            kernel::memory::print_line("peer: DEFECT, the server could not open the fixture ", error as usize, "");
            kernel::syscall::finish_thread()
        }
    };
    let answered = kernel::syscall::serve_one_with_file(file);
    kernel::memory::print_line("peer: the server answered, 0 is answered ", answered as usize, "");
    kernel::syscall::finish_thread()
}

/// Starts the peer as a process of its own, with `endpoint` in its table before
/// it can run, and returns the thread it runs on.
fn spawn_program(system: &mut kernel::ipc::System, bytes: &[u8], endpoint: u32) -> Option<usize> {
    let image = elf::read(bytes).ok()?;
    let space = kernel::memory::build_kernel_space().ok()?;
    kernel::memory::switch_to_root(space);
    for segment in image.segments() {
        let pages = ((segment.memsz + elf::PAGE - 1) / elf::PAGE) as usize;
        for page in 0..pages {
            let frame = kernel::memory::user_frame().ok()?;
            let start = page * elf::PAGE as usize;
            let within = segment.filesz.saturating_sub(start as u64).min(elf::PAGE) as usize;
            if within > 0 {
                let from = segment.offset as usize + start;
                kernel::memory::fill_frame(frame, &bytes[from..from + within]);
            }
            if kernel::memory::map_user_page(
                segment.vaddr as usize + start,
                frame,
                segment.writable,
                segment.executable,
            )
            .is_err()
            {
                return None;
            }
        }
    }
    const STACK_PAGES: u64 = elf::STACK_SIZE / elf::PAGE;
    for page in 0..STACK_PAGES {
        let frame = kernel::memory::user_frame().ok()?;
        let virt = (image.stack_top - (page + 1) * elf::PAGE) as usize;
        if kernel::memory::map_user_page(virt, frame, true, false).is_err() {
            return None;
        }
    }
    // The bootstrap page: one frame, mapped read-only to the program. It is
    // filled after the transfer, because the handle the program is given is the
    // one the transfer installs in its table and not the one the sender held -
    // those are different numbers, and a program given the sender's number has
    // a handle that names nothing in its own table.
    let boot_frame = kernel::memory::user_frame().ok()?;
    kernel::memory::fill_frame(boot_frame, &[0u8; abi::bootstrap::SLOTS * 8]);
    if kernel::memory::map_user_page(abi::bootstrap::PAGE, boot_frame, false, false).is_err() {
        return None;
    }
    if kernel::syscall::init((image.base as usize, image.stack_top as usize)).is_err() {
        return None;
    }
    kernel::memory::restore_root();

    // Reserved, not queued: nothing runs in this slot until `start_reserved`.
    let thread = system.sched.reserve().ok()?;
    if system.ipc.new_process(thread, 0).is_err() {
        return None;
    }
    let carried = system
        .ipc
        .transfer(
            0,
            endpoint,
            thread,
            Rights::READ.union(Rights::WRITE).union(Rights::TRANSFER),
        )
        .ok()?;
    let mut words = [0u64; abi::bootstrap::SLOTS];
    words[abi::bootstrap::HANDLE] = carried as u64;
    let mut raw = [0u8; abi::bootstrap::SLOTS * 8];
    for (index, word) in words.iter().enumerate() {
        raw[index * 8..index * 8 + 8].copy_from_slice(&word.to_le_bytes());
    }
    // The frame is the kernel's until the program runs, and the direct map is
    // how the kernel writes it from whatever root is current.
    kernel::memory::fill_frame(boot_frame, &raw);
    // SAFETY: the identity outlives the process and nothing else writes it.
    let identity = unsafe {
        let slot = &mut *core::ptr::addr_of_mut!(PEER_IDENTITY);
        *slot = kernel::process::Identity {
            pid: 2,
            uid: 0,
            root: space,
            entry: image.entry as usize,
            stack_top: kernel::syscall::user_stack_pointer(image.stack_top as usize),
        };
        slot as *const kernel::process::Identity as usize
    };
    system
        .sched
        .start_reserved(
            thread,
            kernel::process::start as abi::thread::Entry,
            identity,
            space,
            (image.base as usize, image.stack_top as usize),
        )
        .ok()?;
    Some(thread)
}

/// Creates the endpoint, starts the server, starts the peer, and gives them the
/// CPU. Called once the volume is up, because the server opens a file.
pub fn start(system: &mut kernel::ipc::System) {
    let server_thread = match system.sched.reserve() {
        Ok(slot) => slot,
        Err(_) => {
            boot::debug_print("peer: DEFECT, no thread slot for the server\n");
            return;
        }
    };
    // The server gets a process of its own before it is runnable, so that its
    // exit releases its own handles and nobody else's.
    if system.ipc.new_process(server_thread, 0).is_err() {
        boot::debug_print("peer: DEFECT, no process for the server\n");
        return;
    }
    let endpoint = match system.create(server_thread) {
        Ok(handle) => handle,
        Err(_) => {
            boot::debug_print("peer: DEFECT, no endpoint\n");
            return;
        }
    };
    let _ = system.sched.start_reserved(
        server_thread,
        peer_server as abi::thread::Entry,
        0,
        0,
        (0, 0),
    );
    match spawn_program(system, PEER_IMAGE, endpoint) {
        Some(thread) => kernel::memory::print_line("peer: started as thread ", thread, ""),
        None => {
            boot::debug_print("peer: DEFECT, the program did not start\n");
            return;
        }
    }
    // The boot is the only thing that yields here, so the order of the
    // demonstration is the boot's: the server waits, the peer calls, the server
    // answers and leaves, the peer does the rest.
    for _ in 0..8 {
        system.sched.yield_now();
    }
}
