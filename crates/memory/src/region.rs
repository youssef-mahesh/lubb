//! Address-space regions: a fixed-size, sorted array of regions.
//!
//! A tree would need nodes, nodes need allocation, and the address space has
//! a handful of regions at most (code, rodata, data, heap, stack, guard, a few
//! MMIO windows). A sorted array answers "which region holds this address" by
//! binary search, needs no allocator, and cannot grow without bound.

use crate::arch::Flags;
use crate::PAGE_SIZE;

/// Enough for a program's segments, several stacks and some MMIO windows.
pub const MAX_REGIONS: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RegionKind {
    Code,
    ReadOnly,
    Data,
    Stack,
    Heap,
    /// Never mapped. An access here faults instead of reaching anything.
    Guard,
}

/// A half-open page-aligned range `[start, end)`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Region {
    pub start: usize,
    pub end: usize,
    pub kind: RegionKind,
    pub flags: Flags,
}

impl Region {
    pub const EMPTY: Region = Region {
        start: 0,
        end: 0,
        kind: RegionKind::Guard,
        flags: Flags::empty(),
    };

    pub fn new(start: usize, size: usize, kind: RegionKind, flags: Flags) -> Region {
        Region {
            start,
            end: start.saturating_add(size),
            kind,
            flags,
        }
    }

    /// User program text: readable, executable, not writable.
    pub fn code(start: usize, size: usize) -> Region {
        Region::new(
            start,
            size,
            RegionKind::Code,
            Flags::PRESENT.union(Flags::USER),
        )
    }

    /// User read-only data.
    pub fn rodata(start: usize, size: usize) -> Region {
        Region::new(
            start,
            size,
            RegionKind::ReadOnly,
            Flags::PRESENT.union(Flags::USER),
        )
    }

    /// User writable data, heap or stack: writable, never executable.
    pub fn data(start: usize, size: usize, kind: RegionKind) -> Region {
        Region::new(
            start,
            size,
            kind,
            Flags::PRESENT
                .union(Flags::WRITABLE)
                .union(Flags::USER)
                .union(Flags::NO_EXECUTE),
        )
    }

    /// One unmapped page: no flags, so nothing can be reached through it.
    pub fn guard(start: usize) -> Region {
        Region::new(start, PAGE_SIZE, RegionKind::Guard, Flags::empty())
    }

    pub fn len(&self) -> usize {
        self.end.saturating_sub(self.start)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn contains(&self, addr: usize) -> bool {
        addr >= self.start && addr < self.end
    }

    /// Does this region cover `[start, end)` completely?
    pub fn contains_range(&self, start: usize, end: usize) -> bool {
        start >= self.start && end <= self.end && start <= end
    }

    /// Page-aligned starts of the pages in this region.
    pub fn pages(&self) -> impl Iterator<Item = usize> {
        let (start, end) = (self.start, self.end);
        core::iter::successors(Some(start), move |addr| {
            let next = addr + PAGE_SIZE;
            if next < end {
                Some(next)
            } else {
                None
            }
        })
        .filter(move |addr| *addr < end)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RegionError {
    /// The region array is full.
    Full,
    /// It overlaps a region that is already there.
    Overlap,
    /// Zero length, or an end that wrapped.
    Empty,
    /// Not page-aligned.
    Unaligned,
    /// No region starts here.
    NotFound,
}

pub struct RegionMap {
    regions: [Region; MAX_REGIONS],
    count: usize,
}

impl RegionMap {
    pub const fn new() -> RegionMap {
        RegionMap {
            regions: [Region::EMPTY; MAX_REGIONS],
            count: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = &Region> {
        self.regions[..self.count].iter()
    }

    /// Index of the first region starting after `addr`.
    fn upper(&self, addr: usize) -> usize {
        self.regions[..self.count].partition_point(|r| r.start <= addr)
    }

    /// Insert, keeping the array sorted. Overlaps are refused rather than
    /// merged: two regions claiming one page is a bug in the caller, and
    /// silently merging it would hide the second one's flags.
    pub fn insert(&mut self, region: Region) -> Result<usize, RegionError> {
        if region.start >= region.end {
            return Err(RegionError::Empty);
        }
        if region.start % PAGE_SIZE != 0 || region.end % PAGE_SIZE != 0 {
            return Err(RegionError::Unaligned);
        }
        if self.overlaps(&region) {
            return Err(RegionError::Overlap);
        }
        if self.count == MAX_REGIONS {
            return Err(RegionError::Full);
        }
        let index = self.regions[..self.count].partition_point(|r| r.start < region.start);
        let mut i = self.count;
        while i > index {
            self.regions[i] = self.regions[i - 1];
            i -= 1;
        }
        self.regions[index] = region;
        self.count += 1;
        Ok(index)
    }

    /// Does `region` overlap anything already recorded?
    pub fn overlaps(&self, region: &Region) -> bool {
        self.iter()
            .any(|r| r.start < region.end && region.start < r.end)
    }

    /// The region containing `addr`.
    pub fn find(&self, addr: usize) -> Option<&Region> {
        let index = self.upper(addr);
        if index == 0 {
            return None;
        }
        let candidate = &self.regions[index - 1];
        if candidate.contains(addr) {
            Some(candidate)
        } else {
            None
        }
    }

    /// The single region that covers `[start, end)`.
    pub fn find_range(&self, start: usize, end: usize) -> Option<&Region> {
        self.iter().find(|r| r.contains_range(start, end))
    }

    /// Is `addr` inside a guard region?
    pub fn is_guard(&self, addr: usize) -> bool {
        matches!(self.find(addr), Some(region) if region.kind == RegionKind::Guard)
    }

    /// Remove the region that starts exactly at `start`.
    pub fn remove(&mut self, start: usize) -> Option<Region> {
        let index = self.regions[..self.count]
            .iter()
            .position(|r| r.start == start)?;
        let removed = self.regions[index];
        for i in index..self.count - 1 {
            self.regions[i] = self.regions[i + 1];
        }
        self.count -= 1;
        Some(removed)
    }
}

impl Default for RegionMap {
    fn default() -> RegionMap {
        RegionMap::new()
    }
}
