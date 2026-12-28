//! Four-level page tables and the mapping API.
//!
//! Every table is reached through the direct physical map, `virt = phys +
//! offset`, so the same code runs against real tables in a kernel and against
//! a synthetic table in host memory.
//!
//! Changing a table does not change what the CPU has cached, so every mutation
//! flushes the page it touched through the [`Tlb`] hook. The kernel supplies a
//! real one; [`NoFlush`] is the stand-in for host tests and the first boot.
//!
//! All `unsafe` in this file sits in [`raw`], the few dozen lines that touch
//! memory by address. Above it the walk is ordinary safe code.

use crate::arch::{self, Entry, Flags, NoFlush, Tlb};
use crate::frame::{Frame, FrameAllocator};
use crate::PAGE_SIZE;

/// Entries on the path to a leaf: present, writable, user. A leaf without
/// `USER` stays supervisor-only, because the CPU ands the bit down the walk.
const INTERMEDIATE: Flags = Flags::PRESENT.union(Flags::WRITABLE).union(Flags::USER);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MapError {
    /// Not a canonical address; the hardware would fault on the walk.
    InvalidAddress,
    /// Something is already mapped there. Overwriting would lose a frame.
    AlreadyMapped,
    /// Nothing is mapped there.
    NotMapped,
    /// A 2 MiB page is in the way. Lubb maps 4 KiB pages only.
    HugePage,
    /// The frame allocator is empty.
    OutOfMemory,
    /// The physical frame is not page-aligned.
    UnalignedFrame,
}

/// Where a walk ended: the table holding the leaf entry, its index, and the
/// entry itself.
#[derive(Clone, Copy)]
struct Slot {
    table: Frame,
    index: usize,
    entry: Entry,
}

pub struct PageTable<T: Tlb = NoFlush> {
    root: Frame,
    offset: usize,
    tlb: T,
}

impl PageTable<NoFlush> {
    /// Wrap an existing root table, with no TLB to flush.
    ///
    /// # Safety
    /// `root` must be a page-aligned frame that is zeroed (or already a valid
    /// PML4) and reachable at `root.addr() + offset`.
    pub unsafe fn new(root: Frame, offset: usize) -> PageTable<NoFlush> {
        PageTable {
            root,
            offset,
            tlb: NoFlush,
        }
    }
}

/// How big the page backing an address is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PageSize {
    /// 4 KiB, the only size this crate maps.
    P4K,
    /// 2 MiB, a huge page in the page directory.
    P2M,
    /// 1 GiB, a huge page in the page directory pointer table.
    P1G,
}

impl<T: Tlb> PageTable<T> {
    /// What backs `virt`: the physical address, the page size and the flags.
    ///
    /// Unlike [`translate`](Self::translate), this describes a table that uses
    /// huge pages, which is what a bootloader builds.
    pub fn describe(&self, virt: usize) -> Option<(usize, PageSize, Flags)> {
        if !arch::is_canonical(virt) {
            return None;
        }
        let index = arch::indices(virt);
        let mut table = self.root;
        for level in 0..3 {
            let entry = raw::read(table, self.offset, index[level]);
            if !entry.is_present() {
                return None;
            }
            if entry.is_huge() {
                // Level 1 is the page directory pointer table, whose huge
                // entries cover 1 GiB; level 2 is the page directory, whose
                // huge entries cover 2 MiB.
                let (size, mask) = if level == 1 {
                    (PageSize::P1G, (1usize << 30) - 1)
                } else {
                    (PageSize::P2M, (1usize << 21) - 1)
                };
                return Some((entry.phys() & !mask, size, entry.flags()));
            }
            table = Frame::from_addr(entry.phys());
        }
        let entry = raw::read(table, self.offset, index[3]);
        if !entry.is_present() {
            return None;
        }
        Some((entry.phys(), PageSize::P4K, entry.flags()))
    }

    /// Wrap an existing root table with the TLB hook that belongs to it.
    ///
    /// # Safety
    /// Same as [`PageTable::new`].
    pub unsafe fn with_tlb(root: Frame, offset: usize, tlb: T) -> PageTable<T> {
        PageTable { root, offset, tlb }
    }

    pub fn root(&self) -> Frame {
        self.root
    }

    pub fn tlb(&self) -> &T {
        &self.tlb
    }

    pub fn tlb_mut(&mut self) -> &mut T {
        &mut self.tlb
    }

    /// Walk to the leaf slot for `virt`. When `frames` is supplied, missing
    /// intermediate tables are allocated and linked in.
    fn walk(&self, virt: usize, mut frames: Option<&mut FrameAllocator>) -> Result<Slot, MapError> {
        if !arch::is_canonical(virt) {
            return Err(MapError::InvalidAddress);
        }
        let index = arch::indices(virt);
        let mut table = self.root;
        for level in 0..3 {
            let entry = raw::read(table, self.offset, index[level]);
            if !entry.is_present() {
                match frames.as_deref_mut() {
                    None => {
                        return Ok(Slot {
                            table,
                            index: index[level],
                            entry,
                        })
                    }
                    Some(allocator) => {
                        let fresh = allocator.alloc().ok_or(MapError::OutOfMemory)?;
                        raw::zero(fresh, self.offset);
                        raw::write(
                            table,
                            self.offset,
                            index[level],
                            Entry::new(fresh.addr(), INTERMEDIATE),
                        );
                        table = fresh;
                    }
                }
            } else if entry.is_huge() {
                return Err(MapError::HugePage);
            } else {
                table = Frame::from_addr(entry.phys());
            }
        }
        Ok(Slot {
            table,
            index: index[3],
            entry: raw::read(table, self.offset, index[3]),
        })
    }

    /// Map one 4 KiB page. Allocates whatever intermediate tables are missing.
    pub fn map(
        &mut self,
        virt: usize,
        frame: Frame,
        flags: Flags,
        frames: &mut FrameAllocator,
    ) -> Result<(), MapError> {
        if virt % PAGE_SIZE != 0 {
            return Err(MapError::InvalidAddress);
        }
        if frame.addr() % PAGE_SIZE != 0 {
            return Err(MapError::UnalignedFrame);
        }
        let slot = self.walk(virt, Some(frames))?;
        if slot.entry.is_present() {
            return Err(MapError::AlreadyMapped);
        }
        raw::write(
            slot.table,
            self.offset,
            slot.index,
            Entry::new(frame.addr(), flags.union(Flags::PRESENT)),
        );
        self.tlb.flush_page(virt);
        Ok(())
    }

    /// Map a fresh frame, zeroed first, and return it.
    ///
    /// Zeroing is not an optimisation: a stack or a heap page that still holds
    /// the previous owner's bytes is a confidentiality break. If the mapping
    /// fails the frame goes straight back to the allocator.
    pub fn map_fresh(
        &mut self,
        virt: usize,
        flags: Flags,
        frames: &mut FrameAllocator,
    ) -> Result<Frame, MapError> {
        let frame = frames.alloc().ok_or(MapError::OutOfMemory)?;
        raw::zero(frame, self.offset);
        match self.map(virt, frame, flags, frames) {
            Ok(()) => Ok(frame),
            Err(error) => {
                raw::free_frame(frames, frame);
                Err(error)
            }
        }
    }

    /// Remove a mapping, returning the frame it pointed at. Intermediate
    /// tables left empty are returned to the allocator, so a map/unmap loop
    /// does not leak a table per 2 MiB of address space.
    pub fn unmap(&mut self, virt: usize, frames: &mut FrameAllocator) -> Result<Frame, MapError> {
        let slot = self.walk(virt, None)?;
        if !slot.entry.is_present() {
            return Err(MapError::NotMapped);
        }
        let frame = Frame::from_addr(slot.entry.phys());
        raw::write(slot.table, self.offset, slot.index, Entry::empty());
        self.tlb.flush_page(virt);

        let index = arch::indices(virt);
        let mut tables = [self.root; 4];
        for level in 0..3 {
            let entry = raw::read(tables[level], self.offset, index[level]);
            tables[level + 1] = Frame::from_addr(entry.phys());
        }
        for level in (0..3).rev() {
            if raw::is_empty(tables[level + 1], self.offset) {
                raw::write(tables[level], self.offset, index[level], Entry::empty());
                raw::free_frame(frames, tables[level + 1]);
            } else {
                break;
            }
        }
        Ok(frame)
    }

    /// The frame and flags mapped at `virt`, if any.
    pub fn translate(&self, virt: usize) -> Option<(Frame, Flags)> {
        let slot = self.walk(virt, None).ok()?;
        if !slot.entry.is_present() {
            return None;
        }
        Some((Frame::from_addr(slot.entry.phys()), slot.entry.flags()))
    }

    /// Replace the flags of an existing mapping, keeping its frame.
    pub fn set_flags(&mut self, virt: usize, flags: Flags) -> Result<(), MapError> {
        let slot = self.walk(virt, None)?;
        if !slot.entry.is_present() {
            return Err(MapError::NotMapped);
        }
        let updated = slot.entry.with_flags(flags.union(Flags::PRESENT));
        raw::write(slot.table, self.offset, slot.index, updated);
        self.tlb.flush_page(virt);
        Ok(())
    }

    pub fn is_mapped(&self, virt: usize) -> bool {
        self.translate(virt).is_some()
    }

    /// Destroy this address space: free every frame it maps, then every table
    /// it is made of, including the root. Returns how many frames went back.
    ///
    /// A frame mapped into more than one address space is freed here. Sharing
    /// is the caller's to unwind: unmap a shared frame from this space before
    /// tearing it down, and let the last owner free it.
    pub fn teardown(mut self, frames: &mut FrameAllocator) -> usize {
        let mut freed = 0;
        for index in 0..512 {
            let entry = raw::read(self.root, self.offset, index);
            if !entry.is_present() || entry.is_huge() {
                continue;
            }
            freed += raw::free_subtree(Frame::from_addr(entry.phys()), 1, self.offset, frames);
        }
        raw::free_frame(frames, self.root);
        self.tlb.flush_all();
        freed + 1
    }
}

/// The only code in this file that touches memory by address.
///
/// Safety argument: a [`PageTable`] is constructed over a root frame reachable
/// at `addr + offset`, and every table it links in comes from the frame
/// allocator, which hands out frames reachable the same way. Every function
/// below is therefore sound for any `Frame` that belongs to the table or to
/// the allocator behind it.
mod raw {
    use super::*;

    fn entry_ptr(table: Frame, offset: usize, index: usize) -> *mut Entry {
        let base = table.addr().wrapping_add(offset) as *mut Entry;
        // SAFETY: the frame is at least one page, and 512 entries of 8 bytes
        // fill exactly one page, so `index < 512` stays inside it.
        unsafe { base.add(index) }
    }

    pub fn read(table: Frame, offset: usize, index: usize) -> Entry {
        // SAFETY: pointer derived from a mapped table frame; Entry is Copy.
        unsafe { core::ptr::read_volatile(entry_ptr(table, offset, index)) }
    }

    pub fn write(table: Frame, offset: usize, index: usize, entry: Entry) {
        // SAFETY: same as `read`; the frame is writable.
        unsafe { core::ptr::write_volatile(entry_ptr(table, offset, index), entry) }
    }

    pub fn zero(frame: Frame, offset: usize) {
        let base = frame.addr().wrapping_add(offset) as *mut u8;
        // SAFETY: a frame is one page of writable memory; `PAGE_SIZE` bytes
        // from its start stay inside it.
        unsafe { core::ptr::write_bytes(base, 0, PAGE_SIZE) }
    }

    pub fn is_empty(table: Frame, offset: usize) -> bool {
        (0..512).all(|index| read(table, offset, index).is_zero())
    }

    pub fn free_frame(frames: &mut FrameAllocator, frame: Frame) {
        // SAFETY: the frame came from this allocator and is no longer linked
        // from any table.
        unsafe { frames.free(frame) };
    }

    /// Free everything under `table`, then `table` itself. `level` is the
    /// level of `table`: 0 PML4, 1 PDPT, 2 PD, 3 PT.
    pub fn free_subtree(
        table: Frame,
        level: usize,
        offset: usize,
        frames: &mut FrameAllocator,
    ) -> usize {
        let mut freed = 0;
        for index in 0..512 {
            let entry = read(table, offset, index);
            // A 2 MiB page was not ours to map, so it is not ours to free.
            if !entry.is_present() || entry.is_huge() {
                continue;
            }
            let child = Frame::from_addr(entry.phys());
            if level == 3 {
                free_frame(frames, child);
                freed += 1;
            } else {
                freed += free_subtree(child, level + 1, offset, frames);
            }
        }
        free_frame(frames, table);
        freed + 1
    }
}
