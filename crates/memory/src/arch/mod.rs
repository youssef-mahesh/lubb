//! Architecture boundary.
//!
//! Everything that knows a register name, a bit position or an instruction
//! lives under this module. The rest of the memory subsystem talks to it
//! through plain types: addresses, entries, flags, indices, and the one hook
//! that reaches the CPU itself.

pub mod x86_64;

pub use x86_64::{indices, is_canonical, is_user_canonical, Entry, Flags, KERNEL_BASE, USER_TOP};

/// What a page-table change has to tell the CPU.
///
/// Writing an entry does not change any translation the CPU has already
/// cached. Skip this and the new mapping is invisible until something else
/// happens to evict the stale entry: a page that unmapped but still translates
/// is a silent use-after-free, and a page that mapped but does not translate is
/// a fault in code that looks correct.
///
/// On x86_64 the real implementation is `invlpg` for one page and a CR3 reload
/// for all of them. That instruction cannot be written here without privileged
/// state, so the kernel supplies it; [`NoFlush`] is what the host tests and the
/// first boot use.
pub trait Tlb {
    /// Forget the translation for one page.
    fn flush_page(&mut self, virt: usize);

    /// Forget every translation. Needed after a CR3 switch or a bulk change.
    fn flush_all(&mut self);
}

/// A TLB that is not there: for host tests, where the tables under test are
/// not the ones any CPU is walking.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NoFlush;

impl Tlb for NoFlush {
    fn flush_page(&mut self, _virt: usize) {}

    fn flush_all(&mut self) {}
}
