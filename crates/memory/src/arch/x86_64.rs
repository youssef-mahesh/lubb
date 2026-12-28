//! x86_64 page-table detail: the 64-bit entry layout, the four index fields of
//! a virtual address, and the flag bits a mapping can carry.
//!
//! This is the only place in the crate that knows these bits. A different
//! architecture replaces this file; nothing above it changes.

/// Bits 12..=51 of an entry hold the physical address.
const ADDRESS_MASK: u64 = 0x000F_FFFF_FFFF_F0_00;
/// Top of the user half of the canonical address space (4-level, 48-bit).
pub const USER_TOP: usize = 0x0000_8000_0000_0000;
/// Bottom of the kernel half. Anything between `USER_TOP` and this is the
/// non-canonical hole: the hardware refuses to walk an address there.
pub const KERNEL_BASE: usize = 0xFFFF_8000_0000_0000;

/// Permission and cache bits of a page-table entry.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Flags(u64);

impl Flags {
    pub const fn empty() -> Flags {
        Flags(0)
    }

    pub const PRESENT: Flags = Flags(1 << 0);
    pub const WRITABLE: Flags = Flags(1 << 1);
    pub const USER: Flags = Flags(1 << 2);
    pub const WRITE_THROUGH: Flags = Flags(1 << 3);
    pub const NO_CACHE: Flags = Flags(1 << 4);
    pub const ACCESSED: Flags = Flags(1 << 5);
    pub const DIRTY: Flags = Flags(1 << 6);
    pub const HUGE: Flags = Flags(1 << 7);
    pub const GLOBAL: Flags = Flags(1 << 8);
    pub const NO_EXECUTE: Flags = Flags(1 << 63);

    pub const fn bits(self) -> u64 {
        self.0
    }

    pub const fn from_bits(bits: u64) -> Flags {
        Flags(bits)
    }

    pub const fn contains(self, other: Flags) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn union(self, other: Flags) -> Flags {
        Flags(self.0 | other.0)
    }

    pub const fn without(self, other: Flags) -> Flags {
        Flags(self.0 & !other.0)
    }
}

impl core::ops::BitOr for Flags {
    type Output = Flags;
    fn bitor(self, rhs: Flags) -> Flags {
        Flags(self.0 | rhs.0)
    }
}

/// One 64-bit page-table entry.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Entry(u64);

impl Entry {
    pub const fn empty() -> Entry {
        Entry(0)
    }

    pub const fn raw(self) -> u64 {
        self.0
    }

    pub const fn from_raw(raw: u64) -> Entry {
        Entry(raw)
    }

    /// An entry pointing at `phys` with `flags`. Present is not implied: a
    /// table entry that is not present is simply ignored by the CPU.
    pub fn new(phys: usize, flags: Flags) -> Entry {
        Entry(((phys as u64) & ADDRESS_MASK) | (flags.bits() & !ADDRESS_MASK))
    }

    pub const fn is_present(self) -> bool {
        self.0 & Flags::PRESENT.0 != 0
    }

    pub const fn is_huge(self) -> bool {
        self.0 & Flags::HUGE.0 != 0
    }

    /// The physical address this entry points at.
    pub const fn phys(self) -> usize {
        (self.0 & ADDRESS_MASK) as usize
    }

    /// The permission bits only, with the address stripped out.
    pub const fn flags(self) -> Flags {
        Flags(self.0 & !ADDRESS_MASK)
    }

    /// Same physical address, different flags.
    pub const fn with_flags(self, flags: Flags) -> Entry {
        Entry((self.0 & ADDRESS_MASK) | (flags.bits() & !ADDRESS_MASK))
    }

    pub const fn is_zero(self) -> bool {
        self.0 == 0
    }
}

/// The four table indices of `virt`, from the top-level table down.
pub const fn indices(virt: usize) -> [usize; 4] {
    [
        (virt >> 39) & 0x1FF,
        (virt >> 30) & 0x1FF,
        (virt >> 21) & 0x1FF,
        (virt >> 12) & 0x1FF,
    ]
}

/// Is `virt` inside the canonical user half of the address space?
pub const fn is_user_canonical(virt: usize) -> bool {
    virt < USER_TOP
}

/// Can the hardware walk `virt` at all? Both halves are fine; the hole
/// between them is not.
pub const fn is_canonical(virt: usize) -> bool {
    virt < USER_TOP || virt >= KERNEL_BASE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_round_trips_address_and_flags() {
        let flags = Flags::PRESENT | Flags::WRITABLE | Flags::USER;
        let entry = Entry::new(0x1234_5000, flags);
        assert_eq!(entry.phys(), 0x1234_5000);
        assert!(entry.is_present());
        assert!(entry.flags().contains(Flags::WRITABLE));
        assert!(entry.flags().contains(Flags::USER));
        assert!(!entry.flags().contains(Flags::NO_EXECUTE));
        assert!(!entry.is_huge());
    }

    #[test]
    fn address_bits_do_not_leak_into_flags() {
        // Bit 52 and above are not address; a physical address wider than the
        // mask must not corrupt the flag bits.
        let entry = Entry::new(0xFFFF_FFFF_FFFF_F000, Flags::PRESENT);
        assert_eq!(entry.phys(), 0x000F_FFFF_FFFF_F000);
        assert_eq!(entry.flags(), Flags::PRESENT);
    }

    #[test]
    fn with_flags_keeps_the_address() {
        let entry = Entry::new(0x8000, Flags::PRESENT | Flags::WRITABLE);
        let readonly = entry.with_flags(Flags::PRESENT | Flags::USER);
        assert_eq!(readonly.phys(), 0x8000);
        assert!(readonly.flags().contains(Flags::USER));
        assert!(!readonly.flags().contains(Flags::WRITABLE));
    }

    #[test]
    fn indices_split_a_virtual_address() {
        assert_eq!(indices(0), [0, 0, 0, 0]);
        assert_eq!(indices(0x1_0000), [0, 0, 0, 16]);
        assert_eq!(indices(0x0000_7FFF_FFFF_F000), [255, 511, 511, 511]);
    }

    #[test]
    fn canonical_covers_both_halves_but_not_the_hole() {
        assert!(is_canonical(0));
        assert!(is_canonical(USER_TOP - 1));
        assert!(!is_canonical(USER_TOP));
        assert!(!is_canonical(KERNEL_BASE - 1));
        assert!(is_canonical(KERNEL_BASE));
        assert!(is_canonical(usize::MAX));
        assert!(!is_user_canonical(KERNEL_BASE));
    }

    #[test]
    fn user_canonical_boundary() {
        assert!(is_user_canonical(0));
        assert!(is_user_canonical(USER_TOP - 1));
        assert!(!is_user_canonical(USER_TOP));
        assert!(!is_user_canonical(usize::MAX));
    }
}
