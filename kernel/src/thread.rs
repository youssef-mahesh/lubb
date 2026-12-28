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

/// One thread's floating point state, in the form FXSAVE writes it: 512 bytes,
/// 16-byte aligned. Storage, not state: nothing reads it except the switch, and
/// nothing above this file knows it exists.
#[repr(align(16))]
pub struct FpuArea {
    bytes: [u8; 512],
}

/// Writes this thread's floating point state into `area`.
///
/// # Safety
/// `area` must be 512 writable bytes aligned to 16.
#[unsafe(naked)]
unsafe extern "C" fn save_fpu(area: *mut u8) {
    ::core::arch::naked_asm!("fxsave64 [rdi]", "ret")
}

pub struct Scheduler {
    /// Where each thread's stack pointer was when it last gave up the CPU.
    rsp: [u64; MAX_THREADS],
    /// Each thread's floating point state. Saved on the way out and restored on
    /// the way in, so two threads that both use the registers cannot see each
    /// other's numbers.
    fpu: [FpuArea; MAX_THREADS],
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
            fpu: [const { FpuArea { bytes: [0; 512] } }; MAX_THREADS],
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
        unsafe { self.switch_between(current, next) }
    }

    /// Saves this thread's stack and floating point state and resumes the next
    /// one. One place, so a fourth caller cannot forget half of it.
    ///
    /// # Safety
    /// `current` and `next` must be slots that are not both running, and the
    /// next one's stack pointer must have been built by `build_initial_frame`
    /// or saved by an earlier switch.
    unsafe fn switch_between(&mut self, current: usize, next: usize) {
        let save_rsp = ::core::ptr::addr_of_mut!(self.rsp[current]);
        let next_rsp = self.rsp[next];
        let save_fpu = self.fpu[current].bytes.as_mut_ptr();
        let next_fpu = self.fpu[next].bytes.as_ptr();
        // SAFETY: the caller guarantees the slots; both pointers are into this
        // scheduler's own storage, which outlives the switch.
        unsafe { switch(save_rsp, next_rsp, save_fpu, next_fpu) }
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
            unsafe { self.switch_between(current, next) }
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
        let slot = match (1..MAX_THREADS).find(|slot| !self.used[*slot]) {
            Some(slot) => slot,
            None => {
                // Without this line a boot that runs out of slots dies at the
                // caller's `expect`, which says which call failed and nothing
                // about why. The number is the useful half.
                crate::memory::print_line(
                    "thread: every slot is in use, MAX_THREADS ",
                    MAX_THREADS,
                    "",
                );
                return Err(ThreadError::NoFreeSlot);
            }
        };
        let (bottom, top) = stack_range(slot)?;
        self.rsp[slot] = build_initial_frame(bottom, top, entry, arg);
        // The new thread starts with the floating point state of the thread
        // that made it. A zeroed area would restore a control word and a mask
        // register that mean nothing, and the first arithmetic it did would
        // raise exceptions that are masked nowhere.
        // SAFETY: the area is this slot's, 512 bytes, aligned to 16 by the type.
        unsafe { save_fpu(self.fpu[slot].bytes.as_mut_ptr()) };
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
                unsafe { self.switch_between(current, next) }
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

/// Saves this thread and resumes the next one, stack and floating point state
/// together.
///
/// Eager rather than lazy: FXSAVE writes 512 bytes on every switch, which is
/// cheap next to the switch itself, and it means no thread's registers can be
/// stale when it comes back. No interrupt handler may use floating point, so
/// there is nothing else to save.
///
/// # Safety
/// `save` must point at writable memory that outlives the switch, `next` must
/// be a stack pointer built by `build_initial_frame` or saved by an earlier
/// call, and the two floating point areas must be 512 bytes and 16-byte aligned.
#[unsafe(naked)]
unsafe extern "C" fn switch(save: *mut u64, next: u64, save_fpu: *mut u8, next_fpu: *const u8) {
    ::core::arch::naked_asm!(
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        // The third argument is where this thread's registers go, the fourth is
        // where the next thread's come from: rdx and rcx in the SysV order.
        "fxsave64 [rdx]",
        "mov qword ptr [rdi], rsp",
        "mov rsp, rsi",
        "fxrstor64 [rcx]",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
    )
}
