//! Threads: a stack each, and a real switch between them.
//!
//! The switch is the foundation everything above it stands on, so it is kept
//! small enough to read in one sitting: save the callee-saved registers, store
//! the stack pointer, load the next one, restore, return. A thread that has
//! never run has a stack shaped exactly as if it had been switched away from
//! just before returning into its entry, which is why the first switch into it
//! needs no special case.

use ::core::arch::asm;
use abi::thread::{Entry, RunQueue, ThreadError, Threads, MAX_THREADS};

/// One thread's own stack. Storage, not state: nothing is kept here between
/// switches except the stack itself.
///
/// These come from a static pool, not the frame allocator, because nothing
/// outside the kernel can create a thread yet: the number of threads is fixed
/// at boot and known. The day a program can call thread_create, that stops
/// being true, the pool becomes something a program can exhaust, and these
/// stacks move to the frame allocator behind a kernel mapping. That is the
/// trigger, and it is why this is static today.
static mut STACKS: [[u8; STACK_BYTES]; MAX_THREADS] = [[0; STACK_BYTES]; MAX_THREADS];

const STACK_BYTES: usize = 16 * 1024;

pub struct Scheduler {
    /// Where each thread's stack pointer was when it last gave up the CPU.
    rsp: [u64; MAX_THREADS],
    queue: RunQueue,
    /// Which slots have been handed out, so a finished thread's stack is not
    /// handed out twice.
    used: [bool; MAX_THREADS],
}

impl Default for Scheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl Scheduler {
    pub const fn new() -> Scheduler {
        Scheduler {
            rsp: [0; MAX_THREADS],
            queue: RunQueue::with_boot_thread(),
            used: [false; MAX_THREADS],
        }
    }

    /// Switches to the next runnable thread, if there is one. The boot thread
    /// is slot 0 and is runnable from the start.
    pub fn switch_next(&mut self) {
        let Some(next) = self.queue.next() else { return };
        let current = self.queue.current();
        if next == current {
            return;
        }
        self.queue.set_current(next);
        // SAFETY: both stack pointers belong to threads that are either running
        // or were switched out by this same function, and only one runs at a
        // time.
        unsafe {
            switch(
                ::core::ptr::addr_of_mut!(self.rsp[current]),
                self.rsp[next],
            )
        }
    }

    /// The slot that is running now.
    pub fn current(&self) -> usize {
        self.queue.current()
    }

    /// Takes the calling thread off the run queue and gives the CPU to the next
    /// runnable one. It comes back when something wakes it.
    pub fn block_current(&mut self) {
        let current = self.queue.current();
        self.queue.remove(current);
        if let Some(next) = self.queue.next() {
            self.queue.set_current(next);
            // SAFETY: as in `switch_next`; the slot is not runnable until it is
            // woken, so nothing else can load this stack pointer meanwhile.
            unsafe { switch(::core::ptr::addr_of_mut!(self.rsp[current]), self.rsp[next]) }
        }
    }

    /// Puts a blocked thread back on the run queue. It runs when it is next.
    pub fn wake(&mut self, slot: usize) {
        self.queue.add(slot);
    }

    /// Runs until only the boot thread is left runnable.
    pub fn run_until_alone(&mut self) {
        while self.queue.ready_count() > 1 {
            self.switch_next();
        }
    }

    /// The stack the boot thread is on, for the first switch away from it.
    pub fn boot_stack(&self) -> u64 {
        self.rsp[0]
    }
}

impl Threads for Scheduler {
    fn spawn(&mut self, entry: Entry, arg: usize) -> Result<usize, ThreadError> {
        let slot = (1..MAX_THREADS)
            .find(|slot| !self.used[*slot])
            .ok_or(ThreadError::NoFreeSlot)?;
        let (bottom, top) = stack_range(slot)?;
        self.rsp[slot] = build_initial_frame(bottom, top, entry, arg);
        self.used[slot] = true;
        self.queue.add(slot);
        Ok(slot)
    }

    fn yield_now(&mut self) {
        self.switch_next();
    }

    fn finish(&mut self) -> ! {
        let current = self.queue.current();
        self.queue.remove(current);
        match self.queue.next() {
            Some(next) => {
                self.queue.set_current(next);
                // SAFETY: as in `yield_now`; this thread never comes back.
                unsafe { switch(::core::ptr::addr_of_mut!(self.rsp[current]), self.rsp[next]) }
                unreachable!("a finished thread was switched back to")
            }
            None => loop {
                // SAFETY: nothing left to run.
                unsafe { asm!("cli", "hlt", options(nomem, nostack)) }
            },
        }
    }
}

/// The thread's own stack, as (bottom, top).
fn stack_range(slot: usize) -> Result<(usize, usize), ThreadError> {
    if slot >= MAX_THREADS {
        return Err(ThreadError::NoFreeSlot);
    }
    // SAFETY: the slot was checked, and each slot is handed out once.
    let bottom = unsafe { (::core::ptr::addr_of_mut!(STACKS) as *mut [u8; STACK_BYTES]).add(slot) }
        as usize;
    Ok((bottom, bottom + STACK_BYTES))
}

/// A stack that looks exactly like a thread that was switched out just before
/// returning into `trampoline`, with the entry in r12 and the argument in r13.
fn build_initial_frame(bottom: usize, top: usize, entry: Entry, arg: usize) -> u64 {
    let top = top & !15;
    // Low to high: r15, r14, r13, r12, rbx, rbp, then the return address. The
    // switch pops the six registers in that order and returns into the seventh.
    let words = [0, 0, arg as u64, entry as u64, 0, 0, trampoline as u64];
    let at = top - 32 - words.len() * 8;
    // SAFETY: the range lies inside this slot's stack, which nothing else uses.
    unsafe {
        let base = at as *mut u64;
        for (index, word) in words.iter().enumerate() {
            ::core::ptr::write_volatile(base.add(index), *word);
        }
    }
    let _ = bottom;
    at as u64
}

/// Where a new thread starts: it turns the two registers the frame carries into
/// a call, so the entry is entered exactly as a function is.
#[unsafe(naked)]
unsafe extern "C" fn trampoline() -> ! {
    ::core::arch::naked_asm!(
        // At entry rsp is 16-byte aligned, so the call below leaves the entry
        // with the alignment a function expects.
        "mov rdi, r13",
        "call r12",
        "ud2",
    )
}

/// Saves this thread and resumes the next one.
///
/// # Safety
/// `save` must point at writable memory that outlives the switch, and `next`
/// must be a stack pointer built by `build_initial_frame` or saved by an
/// earlier call to this function.
#[unsafe(naked)]
unsafe extern "C" fn switch(save: *mut u64, next: u64) {
    ::core::arch::naked_asm!(
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov qword ptr [rdi], rsp",
        "mov rsp, rsi",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
    )
}
