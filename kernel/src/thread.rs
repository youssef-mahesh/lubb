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

const MSR_GS_BASE: u32 = 0xC000_0101;
const MSR_KERNEL_GS_BASE: u32 = 0xC000_0102;

fn read_msr(register: u32) -> u64 {
    let (low, high): (u32, u32);
    // SAFETY: reading a model-specific register the kernel owns.
    unsafe { asm!("rdmsr", in("ecx") register, out("eax") low, out("edx") high) };
    ((high as u64) << 32) | low as u64
}

fn write_msr(register: u32, value: u64) {
    // SAFETY: writing a model-specific register the kernel owns.
    unsafe {
        asm!("wrmsr", in("ecx") register, in("eax") value as u32, in("edx") (value >> 32) as u32)
    };
}

/// The kernel stack the boot thread runs on, and the root the kernel itself
/// lives in: both recorded once, at the point the kernel knows them.
static mut BOOT_STACK_TOP: u64 = 0;
static mut KERNEL_ROOT: usize = 0;

pub fn set_boot_context(root: usize, stack_top: u64) {
    // SAFETY: written once, before any thread exists but this one.
    unsafe {
        KERNEL_ROOT = root;
        BOOT_STACK_TOP = stack_top;
        KERNEL_STACKS[0] = stack_top;
    }
}

pub fn kernel_root() -> usize {
    // SAFETY: as above; read only.
    unsafe { KERNEL_ROOT }
}

/// The window of the running thread, and a way to set it: the boot thread's is
/// set by the loader when it enters a program inline, a process's when it is
/// created.
static mut CURRENT_WINDOW: (usize, usize) = (0, 0);

/// The kernel stack top of every thread, by slot. The syscall entry reads this
/// array through the kernel's own mapping, indexed by the slot the scheduler
/// has already chosen - a value the entry needs before it can trust any segment
/// register must not live behind a segment register.
#[no_mangle]
pub static mut KERNEL_STACKS: [u64; MAX_THREADS] = [0; MAX_THREADS];

/// The window of every thread, by slot: the addresses its program may name.
/// Written by the loader when it enters a program (slot 0) and by the process
/// spawner, read by the scheduler on every switch.
static mut WINDOWS: [(usize, usize); MAX_THREADS] = [(0, 0); MAX_THREADS];

/// Records the running thread's window. The loader calls this when it enters a
/// program, so the boot thread's window survives a switch to another thread and
/// back.
pub fn record_window(window: (usize, usize)) {
    let slot = current_slot();
    // SAFETY: one thread runs at a time.
    unsafe { WINDOWS[slot] = window }
}

/// The slot that is running. The scheduler writes it on every switch, and the
/// process trampoline reads it to put its own stack under its own syscalls.
#[no_mangle]
pub static mut CURRENT_SLOT: usize = 0;

pub fn current_slot() -> usize {
    // SAFETY: as above.
    unsafe { CURRENT_SLOT }
}

pub fn set_window(window: (usize, usize)) {
    // SAFETY: one thread runs at a time; the scheduler writes the incoming
    // thread's window before it switches.
    unsafe { CURRENT_WINDOW = window }
}

pub fn window() -> (usize, usize) {
    // SAFETY: as above.
    unsafe { CURRENT_WINDOW }
}

/// The top of a thread's kernel stack. Slot 0 is the boot thread, which runs on
/// the stack the loader gave the kernel, not on a slot from this pool.
pub fn kernel_stack_top(slot: usize) -> u64 {
    if slot == 0 {
        // SAFETY: as above.
        return unsafe { BOOT_STACK_TOP };
    }
    match stack_range(slot) {
        // Sixteen-byte aligned: the stack a syscall lands on is also the stack
        // the dispatcher is called on, and one stray eight puts every later
        // alignment out by eight.
        Ok((_, top)) => (top & !15) as u64,
        Err(_) => 0,
    }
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
    /// The range of addresses a thread's program may name. Per thread, because
    /// a process's window is its own memory and another process's addresses are
    /// not its business.
    window: [(usize, usize); MAX_THREADS],
    /// The two general-purpose segment bases. They are machine state that
    /// belongs to a thread, like the stack: a switch that happens inside a
    /// syscall leaves gs pointing at the kernel's per-CPU block, and a thread
    /// resumed from another one's syscall would swap that into the wrong place
    /// and fault writing gs:8.
    gs_base: [u64; MAX_THREADS],
    gs_kernel: [u64; MAX_THREADS],
    /// The root each thread runs in. The kernel's own root for a kernel thread,
    /// a space's root for a process: a thread carries its space with it, which
    /// is the whole of what an address-space switch is.
    root: [usize; MAX_THREADS],
    /// Whether each thread is running a program as a process, which is what
    /// decides whether its exit ends the thread or returns to the frame the
    /// loader entered it from. Per thread, because it is a fact about the
    /// thread: as one global it was set by a process and left on, and the next
    /// program the loader entered inline read it as its own, took the process
    /// exit path, and finished the thread that had entered it.
    process: [bool; MAX_THREADS],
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
            root: [0; MAX_THREADS],
            gs_base: [0; MAX_THREADS],
            gs_kernel: [0; MAX_THREADS],
            window: [(0, 0); MAX_THREADS],
            process: [false; MAX_THREADS],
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
        // Two things travel with a thread and not with the CPU: the stack a
        // syscall will land on, and the space its pages are in. Both are set
        // here, before the stack is swapped, because the kernel's own mapping
        // is in every space - so the few instructions between this and the new
        // stack run on memory that is mapped either way.
        crate::syscall::set_kernel_stack(kernel_stack_top(next));
        // And the stack the CPU itself switches to on an interrupt from ring 3:
        // the TSS's rsp0. Without this the timer's own frame lands on the boot
        // thread's stack while a process is running, on top of whatever the
        // boot thread had parked there.
        crate::arch::gdt::set_kernel_stack(kernel_stack_top(next) as usize);
        // The segment bases travel with the thread, the way the stack and the
        // root do.
        self.gs_base[current] = read_msr(MSR_GS_BASE);
        self.gs_kernel[current] = read_msr(MSR_KERNEL_GS_BASE);
        write_msr(MSR_GS_BASE, self.gs_base[next]);
        write_msr(MSR_KERNEL_GS_BASE, self.gs_kernel[next]);
        // A slot with no window recorded keeps the one the running thread has:
        // the boot thread's window is set by the loader when it enters a
        // program, not by the scheduler, and clearing it on every switch left
        // the desktop's own writes refused.
        // SAFETY: one thread runs at a time.
        let window = unsafe { WINDOWS[next] };
        if window.0 != 0 || window.1 != 0 {
            set_window(window);
        }
        // The flag that says a process is running travels with the thread, the
        // way the root and the segment bases do.
        self.process[current] = crate::syscall::process_mode();
        crate::syscall::set_process_mode(self.process[next]);
        // SAFETY: one thread runs at a time.
        unsafe { CURRENT_SLOT = next };
        // A slot with no root recorded is a kernel thread, and the kernel's
        // root is the one it must be on. Leaving the client's root loaded when
        // switching back to the boot thread is what made the desktop resume on
        // a space that does not contain its own image.
        let root = if self.root[next] == 0 { kernel_root() } else { self.root[next] };
        if root != 0 && root != crate::memory::current_root_address() {
            crate::memory::load_root(root);
        }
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

    /// A thread that runs in `root` - a space of its own, or 0 for the kernel's.
    /// Takes a slot without starting anything in it. The slot is marked used
    /// and is not on the run queue, so nothing runs in it until `start_reserved`
    /// is called. A process that is handed a handle at start is built this way:
    /// the handle is installed in its table while the slot cannot run, so there
    /// is no window in which the process exists and its capabilities do not.
    pub fn reserve(&mut self) -> Result<usize, ThreadError> {
        match (1..MAX_THREADS).find(|slot| !self.used[*slot]) {
            Some(slot) => {
                self.used[slot] = true;
                Ok(slot)
            }
            None => {
                crate::memory::print_line(
                    "thread: every slot is in use, MAX_THREADS ",
                    MAX_THREADS,
                    "",
                );
                Err(ThreadError::NoFreeSlot)
            }
        }
    }

    /// Fills a reserved slot and puts it on the run queue. Nothing runs in it
    /// before this returns.
    pub fn start_reserved(
        &mut self,
        slot: usize,
        entry: Entry,
        arg: usize,
        root: usize,
        window: (usize, usize),
    ) -> Result<(), ThreadError> {
        if slot == 0 || slot >= MAX_THREADS || !self.used[slot] {
            return Err(ThreadError::NoFreeSlot);
        }
        let (bottom, top) = stack_range(slot)?;
        self.rsp[slot] = build_initial_frame(bottom, top, entry, arg);
        // SAFETY: the area is this slot's, 512 bytes, aligned to 16 by the type.
        unsafe { save_fpu(self.fpu[slot].bytes.as_mut_ptr()) };
        self.root[slot] = if root == 0 { kernel_root() } else { root };
        // SAFETY: the slot is not running yet.
        unsafe { WINDOWS[slot] = window };
        // SAFETY: one thread runs at a time, and this slot is not running yet.
        unsafe { KERNEL_STACKS[slot] = kernel_stack_top(slot) };
        self.gs_base[slot] = 0;
        self.gs_kernel[slot] = crate::syscall::kernel_gs_value();
        self.queue.add(slot);
        Ok(())
    }

    pub fn spawn_in(
        &mut self,
        entry: Entry,
        arg: usize,
        root: usize,
        window: (usize, usize),
    ) -> Result<usize, ThreadError> {
        let slot = self.reserve()?;
        self.start_reserved(slot, entry, arg, root, window)?;
        Ok(slot)
    }
}

impl Threads for Scheduler {
    fn spawn(&mut self, entry: Entry, arg: usize) -> Result<usize, ThreadError> {
        self.spawn_in(entry, arg, 0, (0, 0))
    }

    fn yield_now(&mut self) {
        self.switch_next();
    }

    fn finish(&mut self) -> ! {
        let current = self.queue.current();
        self.queue.remove(current);
        {
            let next = self.queue.next().unwrap_or(usize::MAX);
            crate::memory::print_line("thread: finish from slot ", current, "");
            if next < MAX_THREADS {
                crate::memory::print_line("thread: back to slot ", next, "");
                crate::memory::print_line("thread: its saved rsp ", self.rsp[next] as usize, "");
                // SAFETY: the saved stack of a thread that is not running.
                //
                // The switch pushes six registers and returns into the seventh
                // word, so the return address is at 48 and not at 40. This
                // printed 40 for a while and reported zero every time, which
                // reads as "the thread will return to address zero" - a
                // diagnosis of a fault that was never there. A diagnostic that
                // prints the wrong slot is worse than no diagnostic: it is a
                // wrong answer with a number attached.
                let word = unsafe { ::core::ptr::read_volatile((self.rsp[next] + 48) as *const u64) };
                crate::memory::print_line("thread: the return address on it ", word as usize, "");
                let saved = unsafe { ::core::ptr::read_volatile((self.rsp[next] + 40) as *const u64) };
                crate::memory::print_line("thread: the frame pointer under it ", saved as usize, "");
            }
        }
        match self.queue.next() {
            Some(next) => {
                self.queue.set_current(next);
                // SAFETY: as in `yield_now`; this thread never comes back.
                unsafe { self.switch_between(current, next) }
                unreachable!("a finished thread was switched back to")
            }
            None => {
                // The queue is empty because the thread that was waiting for
                // this one is blocked, and what it was blocked on has just
                // ended. It says so with the slot numbers rather than halting
                // silently: a machine that stops here has lost the thread that
                // entered the program, and that is the thing to look at.
                crate::memory::print_line(
                    "thread: nothing else is ready, the finished slot was ",
                    current,
                    "",
                );
                loop {
                    // SAFETY: nothing left to run, and the boot thread is the
                    // one that just finished, which cannot happen.
                    unsafe { asm!("cli", "hlt", options(nomem, nostack)) }
                }
            }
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
