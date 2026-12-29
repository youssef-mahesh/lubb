//! Address spaces: what a process can name, and the refusals that keep it to
//! what it was granted.
//!
//! This is the mechanism without the hardware. A space is a table of mappings -
//! a range of pages, the memory object behind it, and the right the process has
//! to it - and every operation on it can be decided and tested before a single
//! page table exists. The page tables are the machine's copy of this; the
//! refusals here are the same refusals, which is why they are worth writing
//! first.

use crate::memory::Access;

/// An address a process can name.
pub type Address = u64;

/// The granularity everything in a space is measured in.
pub const PAGE: u64 = 4096;

/// The most separate ranges one space can hold. A display buffer is one; a
/// program's code, data, stack and heap are four.
pub const MAX_MAPPINGS: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SpaceError {
    /// The base is not page aligned, or the length is not a whole number of
    /// pages.
    NotAligned,
    /// The range runs into one that is already mapped. Two objects cannot own
    /// the same address.
    Overlap,
    /// There is nothing at that range to unmap.
    Unmapped,
    /// The table has no room for another range.
    NoRoom,
}

/// One range: where it starts, how many pages, which object backs it, and what
/// the space may do with it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Mapping {
    pub base: Address,
    pub pages: usize,
    pub object: usize,
    pub access: Access,
}

impl Mapping {
    pub fn end(&self) -> Address {
        self.base + self.pages as u64 * PAGE
    }

    pub fn contains(&self, address: Address) -> bool {
        address >= self.base && address < self.end()
    }

    pub fn overlaps(&self, base: Address, pages: usize) -> bool {
        let end = base + pages as u64 * PAGE;
        base < self.end() && self.base < end
    }
}

/// What one process can name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct AddressSpace {
    owner: usize,
    mappings: [Option<Mapping>; MAX_MAPPINGS],
}

impl AddressSpace {
    pub const fn new(owner: usize) -> AddressSpace {
        AddressSpace {
            owner,
            mappings: [None; MAX_MAPPINGS],
        }
    }

    /// Which process this space belongs to. A mapping into a space that is not
    /// the caller's is refused by the kernel before it ever reaches here.
    pub fn owner(&self) -> usize {
        self.owner
    }

    /// Puts `pages` pages of `object` at `base`, with `access`. The access is
    /// what the grant allowed; a space cannot widen it, because the caller has
    /// nothing wider to give.
    pub fn map(
        &mut self,
        base: Address,
        pages: usize,
        object: usize,
        access: Access,
    ) -> Result<(), SpaceError> {
        if base % PAGE != 0 || pages == 0 {
            return Err(SpaceError::NotAligned);
        }
        if self.mappings.iter().flatten().any(|m| m.overlaps(base, pages)) {
            return Err(SpaceError::Overlap);
        }
        let slot = self
            .mappings
            .iter()
            .position(|slot| slot.is_none())
            .ok_or(SpaceError::NoRoom)?;
        self.mappings[slot] = Some(Mapping {
            base,
            pages,
            object,
            access,
        });
        Ok(())
    }

    /// Gives a range back. The range has to be exactly one mapping: unmapping
    /// half of one is how a program ends up with a mapping it cannot name.
    pub fn unmap(&mut self, base: Address, pages: usize) -> Result<(), SpaceError> {
        if base % PAGE != 0 || pages == 0 {
            return Err(SpaceError::NotAligned);
        }
        let slot = self
            .mappings
            .iter()
            .position(|slot| matches!(slot, Some(m) if m.base == base && m.pages == pages))
            .ok_or(SpaceError::Unmapped)?;
        self.mappings[slot] = None;
        Ok(())
    }

    /// What this address names, if anything: the object behind it and the right
    /// the space has to it. An address outside every mapping names nothing,
    /// which is the refusal that matters most.
    pub fn lookup(&self, address: Address) -> Option<(usize, Access)> {
        self.mappings
            .iter()
            .flatten()
            .find(|m| m.contains(address))
            .map(|m| (m.object, m.access))
    }

    /// Whether a write through this address is allowed. A read-only mapping
    /// says no, and so does an address that names nothing.
    pub fn may_write(&self, address: Address) -> bool {
        matches!(self.lookup(address), Some((_, access)) if access.may_write())
    }

    pub fn count(&self) -> usize {
        self.mappings.iter().flatten().count()
    }

    pub fn is_empty(&self) -> bool {
        self.count() == 0
    }

    pub fn mappings(&self) -> impl Iterator<Item = Mapping> + '_ {
        self.mappings.iter().flatten().copied()
    }
}
