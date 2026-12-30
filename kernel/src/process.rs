//! Processes: a space of its own, a thread of its own, and a way in.
//!
//! A thread carries two things a kernel thread does not: a root, so its pages
//! are the ones it was built with, and a kernel stack, so its syscalls land on
//! memory no other process is using. Both are set by the scheduler when it
//! switches to it. This module is the part that starts one: a small kernel-side
//! trampoline that says who the process is and then leaves for ring 3.
//!
//! The trampoline never returns. A process that exits or faults finishes its
//! thread from the kernel side, so the code that started it is not waiting
//! anywhere to be returned to - which is what makes a process a process and not
//! a function call.

use crate::memory;
use crate::syscall;

/// What a process is told about itself before it runs, in the kernel's own
/// memory, so the trampoline can read it without trusting anything of the
/// process's.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Identity {
    pub pid: u64,
    pub uid: u64,
    pub root: usize,
    pub entry: usize,
    pub stack_top: usize,
}

/// The first code a process runs. It is in ring 0, on the process's kernel
/// stack, with the process's root already loaded: the scheduler did that when
/// it switched here. What it prints is the proof that the space changed rather
/// than an implication that it did - the root it was given against the root the
/// CPU says it is on.
pub extern "C" fn start(argument: usize) -> ! {
    // SAFETY: the caller passes a pointer to a static Identity that outlives
    // the process.
    let identity = unsafe { &*(argument as *const Identity) };
    let root = memory::current_root_address();
    memory::print_line("process: pid ", identity.pid as usize, "");
    memory::print_line("process: uid ", identity.uid as usize, "");
    memory::print_line("process: given root ", identity.root, "");
    memory::print_line("process: cr3 says ", root, "");
    if root == identity.root {
        memory::print_line("process: its own space, pid ", identity.pid as usize, "");
    } else {
        memory::print_line(
            "process: DEFECT, pid started on the wrong root ",
            identity.pid as usize,
            "",
        );
    }
    // Its own kernel stack under its own syscalls, said here as well as in the
    // switch: the trampoline is the one place that knows this thread's stack is
    // the one it is standing on.
    let top = crate::thread::kernel_stack_top(crate::thread::current_slot());
    syscall::set_kernel_stack(top);
    memory::print_line("process: its kernel stack top ", top as usize, "");
    syscall::set_process_mode(true);
    // SAFETY: the process's code, data and stack are mapped for ring 3 in its
    // own space, and its kernel stack is this thread's.
    unsafe { syscall::enter_user(identity.entry, identity.stack_top) };
    // A process leaves ring 3 through `finish_thread`, not through a return:
    // getting here means the exit path is wrong, and saying so is better than
    // switching away quietly.
    memory::print_line("process: DEFECT, pid came back to its trampoline ", identity.pid as usize, "");
    syscall::finish_thread()
}
