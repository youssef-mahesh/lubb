//! Threads: the run queue, and what the kernel promises a thread.
//!
//! The queue is policy only. It holds no stacks and touches no registers, which
//! is what lets it be tested on the host while the switch itself cannot be.

/// The most threads this kernel will run at once, including the one the kernel
/// boots on.
pub const MAX_THREADS: usize = 16;

/// Round robin over a fixed set of slots.
#[derive(Clone, Copy)]
pub struct RunQueue {
    ready: [bool; MAX_THREADS],
    current: usize,
}

impl Default for RunQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl RunQueue {
    pub const fn new() -> RunQueue {
        RunQueue {
            ready: [false; MAX_THREADS],
            current: 0,
        }
    }

    /// The slot the kernel boots on is runnable before anything is created.
    pub const fn with_boot_thread() -> RunQueue {
        let mut queue = RunQueue::new();
        queue.ready[0] = true;
        queue
    }

    pub fn add(&mut self, slot: usize) {
        if slot < MAX_THREADS {
            self.ready[slot] = true;
        }
    }

    pub fn remove(&mut self, slot: usize) {
        if slot < MAX_THREADS {
            self.ready[slot] = false;
        }
    }

    pub fn is_ready(&self, slot: usize) -> bool {
        slot < MAX_THREADS && self.ready[slot]
    }

    pub fn current(&self) -> usize {
        self.current
    }

    pub fn set_current(&mut self, slot: usize) {
        self.current = slot;
    }

    /// The next runnable slot after the current one, wrapping. The current slot
    /// counts, so a single runnable thread is handed back to itself.
    pub fn next(&self) -> Option<usize> {
        for step in 1..=MAX_THREADS {
            let slot = (self.current + step) % MAX_THREADS;
            if self.ready[slot] {
                return Some(slot);
            }
        }
        None
    }

    pub fn ready_count(&self) -> usize {
        self.ready.iter().filter(|ready| **ready).count()
    }
}

/// What a thread is asked to do when it is first run.
pub type Entry = extern "C" fn(arg: usize) -> !;

/// The kernel's side of the ABI for threads. The syscall layer calls this; the
/// scheduler implements it.
pub trait Threads {
    /// Starts a thread on its own stack. The entry runs in ring 0.
    fn spawn(&mut self, entry: Entry, arg: usize) -> Result<usize, ThreadError>;
    /// Gives up the rest of this thread's turn.
    fn yield_now(&mut self);
    /// Stops the calling thread for good.
    fn finish(&mut self) -> !;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThreadError {
    NoFreeSlot,
    NoStack,
}
