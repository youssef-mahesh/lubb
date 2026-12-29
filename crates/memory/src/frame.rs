//! Physical frame allocator: one free list, links stored inside the free
//! frames themselves, no side allocation.
//!
//! Every physical frame the bootloader reports as usable is either on the
//! free list, handed out, or counted as reserved. `total == free + used +
//! reserved` holds at all times, so a leak or a lost frame shows up as a
//! broken invariant instead of as memory that quietly disappears.
//!
//! Frames are reached through a direct physical map: `virt = phys + offset`.
//! On the host that offset points at a real arena, which is what lets the
//! tests run without a kernel.

use crate::PAGE_SHIFT;
use crate::PAGE_SIZE;

/// A 4 KiB physical page, identified by its physical start address.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Frame(usize);

impl Frame {
    pub const fn from_addr(addr: usize) -> Frame {
        Frame(addr)
    }

    pub const fn addr(self) -> usize {
        self.0
    }

    pub const fn number(self) -> usize {
        self.0 >> PAGE_SHIFT
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RegionKind {
    /// RAM the allocator may hand out.
    Usable,
    /// RAM that must never be handed out (kernel image, bootloader tables),
    /// or address space that holds no RAM at all (MMIO holes).
    Reserved,
}

#[derive(Clone, Copy, Debug)]
pub struct MemoryRegion {
    pub base: usize,
    pub len: usize,
    pub kind: RegionKind,
}

impl MemoryRegion {
    pub const fn usable(base: usize, len: usize) -> MemoryRegion {
        MemoryRegion {
            base,
            len,
            kind: RegionKind::Usable,
        }
    }

    pub const fn reserved(base: usize, len: usize) -> MemoryRegion {
        MemoryRegion {
            base,
            len,
            kind: RegionKind::Reserved,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FrameError {
    /// Two usable regions claim the same page. A bootloader map that does
    /// this is malformed, and honouring it would hand out a frame twice.
    OverlappingUsable,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct FrameStats {
    /// Pages fully inside usable regions.
    pub total: usize,
    /// Pages on the free list.
    pub free: usize,
    /// Pages handed out and not yet returned.
    pub used: usize,
    /// Usable pages withheld because a reserved region covers them.
    pub reserved: usize,
}

pub struct FrameAllocator {
    free_head: Option<Frame>,
    offset: usize,
    total: usize,
    free: usize,
    used: usize,
    reserved: usize,
    /// The addresses of the frames handed back most recently, newest last.
    /// The release build's double-free guard reads this: a frame still in the
    /// ring was freed and not allocated since.
    recent: [usize; RECENT_FREES],
    recent_next: usize,
}

/// How many of the last frees the shipped guard remembers.
///
/// A free list has no room to mark a frame as freed, and writing a mark into
/// the frame itself is not available either: the frame is the caller's memory
/// from the moment it is handed out, and a caller that writes to its first
/// bytes would wipe any mark the allocator left there. So the check remembers
/// the last frees in the allocator instead, at a fixed sixteen entries. It
/// catches a frame freed twice with fewer than sixteen frees in between and no
/// allocation of that frame, which is the shape a double free takes in
/// practice: the same pointer released by two paths, or a loop that frees
/// something it already freed. A double free further apart than that is not
/// caught by this, and the debug build's walk of the whole list still is.
const RECENT_FREES: usize = 16;

/// The page-aligned half-open range `[start, end)` of a region, shrinking to
/// whole pages that lie entirely inside it.
fn page_range(base: usize, len: usize) -> (usize, usize) {
    let start = match base.checked_add(PAGE_SIZE - 1) {
        Some(v) => v & !(PAGE_SIZE - 1),
        None => return (usize::MAX, usize::MAX),
    };
    let end = base.saturating_add(len) & !(PAGE_SIZE - 1);
    if end <= start {
        (start, start)
    } else {
        (start, end)
    }
}

impl FrameAllocator {
    pub const fn empty() -> FrameAllocator {
        FrameAllocator {
            free_head: None,
            offset: 0,
            total: 0,
            free: 0,
            used: 0,
            reserved: 0,
            recent: [0; RECENT_FREES],
            recent_next: 0,
        }
    }

    /// Build the free list from a bootloader memory map.
    ///
    /// `offset` is the direct-map offset: `virt = phys + offset`.
    ///
    /// # Safety
    /// Every usable region must name real, writable RAM, and `offset` must map
    /// all of it into the address space. The allocator writes links into the
    /// free frames as it builds the list.
    pub unsafe fn init(
        &mut self,
        regions: &[MemoryRegion],
        offset: usize,
    ) -> Result<(), FrameError> {
        *self = FrameAllocator::empty();
        self.offset = offset;

        // Pass 1: count usable pages, and reject maps that would duplicate one.
        for (i, region) in regions.iter().enumerate() {
            if region.kind != RegionKind::Usable {
                continue;
            }
            let (start, end) = page_range(region.base, region.len);
            self.total += (end - start) >> PAGE_SHIFT;
            for other in &regions[i + 1..] {
                if other.kind != RegionKind::Usable {
                    continue;
                }
                let (other_start, other_end) = page_range(other.base, other.len);
                if start < other_end && other_start < end {
                    // Leave nothing half-built behind: a rejected map must not
                    // look initialised to the caller.
                    *self = FrameAllocator::empty();
                    return Err(FrameError::OverlappingUsable);
                }
            }
        }

        // Pass 2: link every usable page that no reserved region covers.
        for region in regions {
            if region.kind != RegionKind::Usable {
                continue;
            }
            let (start, end) = page_range(region.base, region.len);
            let mut addr = start;
            while addr < end {
                if is_reserved(regions, addr) {
                    self.reserved += 1;
                } else {
                    // SAFETY: caller guarantees the region is real RAM and
                    // reachable through the direct map.
                    unsafe { self.push(Frame::from_addr(addr)) };
                    self.free += 1;
                }
                addr += PAGE_SIZE;
            }
        }
        Ok(())
    }

    pub fn alloc(&mut self) -> Option<Frame> {
        let frame = self.free_head?;
        // The frame is leaving the free list, so it must leave the guard's
        // memory too: otherwise a later, legitimate free of it would look like
        // the second half of a double free.
        let leaving = frame.addr();
        for held in self.recent.iter_mut() {
            if *held == leaving {
                *held = 0;
            }
        }
        // SAFETY: a frame is on the list only while it is free and reachable
        // through the direct map.
        let next = unsafe { self.read_link(frame) };
        self.free_head = next;
        self.free -= 1;
        self.used += 1;
        Some(frame)
    }

    /// Allocates `count` frames that are physically consecutive, or nothing.
    ///
    /// The free list is a chain through the frames themselves, so a run can
    /// only be found by taking frames and checking: the list is ordered by
    /// address only because boot pushes it in order. Frames taken on the way
    /// to a failure are not returned; a boot-time caller asks once, and a
    /// silent partial run would be worse than a few leaked frames.
    pub fn alloc_run(&mut self, count: usize) -> Option<Frame> {
        if count == 0 {
            return None;
        }
        let first = self.alloc()?;
        let mut previous = first.addr();
        let mut step: isize = 0;
        for _ in 1..count {
            let next = match self.alloc() {
                Some(frame) => frame,
                None => return None,
            };
            let delta = next.addr() as isize - previous as isize;
            if delta != crate::PAGE_SIZE as isize && delta != -(crate::PAGE_SIZE as isize) {
                return None;
            }
            if step == 0 {
                step = delta;
            }
            if delta != step {
                return None;
            }
            previous = next.addr();
        }
        // The list hands frames out in one direction, and which direction is
        // not a promise: a run that descends is a run, and its base is the
        // last frame it took.
        let base = if step < 0 { previous } else { first.addr() };
        Some(Frame::from_addr(base))
    }

    /// Return a frame to the free list.
    ///
    /// # Safety
    /// `frame` must have come from this allocator, be page-aligned, and not
    /// already be free.
    pub unsafe fn free(&mut self, frame: Frame) {
        let addr = frame.addr();
        // Both of these are real checks, in the release build too: a page put
        // on the free list twice is handed to two owners, and every write
        // after that is corruption with no obvious cause.
        assert_eq!(addr % PAGE_SIZE, 0, "unaligned frame freed");
        if addr != 0 && self.recent.iter().any(|&held| held == addr) {
            panic!("double free of {:?}", frame);
        }
        #[cfg(debug_assertions)]
        debug_assert!(
            unsafe { !self.is_on_free_list(frame) },
            "double free of {:?}",
            frame
        );
        self.recent[self.recent_next] = addr;
        self.recent_next = (self.recent_next + 1) % RECENT_FREES;
        // SAFETY: caller guarantees the frame is allocator-owned and mapped.
        unsafe { self.push(frame) };
        self.free += 1;
        self.used -= 1;
    }

    pub fn stats(&self) -> FrameStats {
        FrameStats {
            total: self.total,
            free: self.free,
            used: self.used,
            reserved: self.reserved,
        }
    }

    /// Walk the free list and return how many frames it holds. Exists so tests
    /// can prove the links really live in the frames; the count must equal
    /// `stats().free`.
    ///
    /// # Safety
    /// The direct map must still cover the free frames.
    pub unsafe fn free_list_len(&self) -> usize {
        let mut count = 0;
        let mut cursor = self.free_head;
        while let Some(frame) = cursor {
            count += 1;
            // SAFETY: frames on the list are free and mapped.
            cursor = unsafe { self.read_link(frame) };
        }
        count
    }

    /// Is `frame` currently on the free list?
    ///
    /// # Safety
    /// The direct map must still cover the free frames.
    pub unsafe fn is_on_free_list(&self, frame: Frame) -> bool {
        let mut cursor = self.free_head;
        while let Some(current) = cursor {
            if current == frame {
                return true;
            }
            // SAFETY: frames on the list are free and mapped.
            cursor = unsafe { self.read_link(current) };
        }
        false
    }

    /// # Safety
    /// `frame` must be free and mapped.
    unsafe fn read_link(&self, frame: Frame) -> Option<Frame> {
        let ptr = frame.addr().wrapping_add(self.offset) as *const usize;
        // SAFETY: caller guarantees the frame is mapped; links are written by
        // this allocator only.
        let next = unsafe { core::ptr::read_volatile(ptr) };
        if next == 0 {
            None
        } else {
            Some(Frame::from_addr(next))
        }
    }

    /// # Safety
    /// `frame` must be mapped and must not be on the free list.
    unsafe fn push(&mut self, frame: Frame) {
        let ptr = frame.addr().wrapping_add(self.offset) as *mut usize;
        let next = self.free_head.map_or(0, |f| f.addr());
        // SAFETY: caller guarantees the frame is mapped and free.
        unsafe { core::ptr::write_volatile(ptr, next) };
        self.free_head = Some(frame);
    }
}

fn is_reserved(regions: &[MemoryRegion], addr: usize) -> bool {
    regions
        .iter()
        .filter(|r| r.kind == RegionKind::Reserved)
        .any(|r| addr >= r.base && addr.wrapping_sub(r.base) < r.len)
}
