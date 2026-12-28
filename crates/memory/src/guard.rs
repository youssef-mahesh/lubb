//! Guard pages.
//!
//! Every stack gets one unmapped page immediately below its lowest page. A
//! stack overflow then walks into a page with no mapping and faults at the
//! instruction that did it, instead of quietly writing over whatever the
//! region below happens to be.

use crate::arch::{Flags, Tlb};
use crate::frame::FrameAllocator;
use crate::paging::{MapError, PageTable};
use crate::region::{Region, RegionError, RegionKind, RegionMap, MAX_REGIONS};
use crate::PAGE_SIZE;

/// A stack and the guard page under it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct StackLayout {
    pub guard: Region,
    pub stack: Region,
}

/// Work out where a stack of `size` bytes ending at `top` goes.
///
/// Returns `None` if `top` is not page-aligned, `size` is not a whole number
/// of pages, or there is no room below `top` for the guard page.
pub fn stack_layout(top: usize, size: usize) -> Option<StackLayout> {
    if size == 0 || size % PAGE_SIZE != 0 || top % PAGE_SIZE != 0 {
        return None;
    }
    let stack_start = top.checked_sub(size)?;
    let guard_start = stack_start.checked_sub(PAGE_SIZE)?;
    Some(StackLayout {
        guard: Region::guard(guard_start),
        stack: Region::data(stack_start, size, RegionKind::Stack),
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StackError {
    /// The stack does not fit where it was asked to go.
    Layout,
    Region(RegionError),
    Map(MapError),
}

/// Reserve the stack's region and its guard region, then map a fresh zeroed
/// frame for every stack page. The guard page is deliberately left unmapped.
///
/// On failure nothing is left behind: pages already mapped are unmapped, their
/// frames go back to the allocator, and both region entries are removed.
pub fn map_stack<T: Tlb>(
    table: &mut PageTable<T>,
    regions: &mut RegionMap,
    top: usize,
    size: usize,
    frames: &mut FrameAllocator,
) -> Result<StackLayout, StackError> {
    let layout = stack_layout(top, size).ok_or(StackError::Layout)?;

    // Check everything that can be checked before touching state.
    if regions.overlaps(&layout.guard) || regions.overlaps(&layout.stack) {
        return Err(StackError::Region(RegionError::Overlap));
    }
    if regions.len() + 2 > MAX_REGIONS {
        return Err(StackError::Region(RegionError::Full));
    }
    regions.insert(layout.guard).map_err(StackError::Region)?;
    regions.insert(layout.stack).map_err(StackError::Region)?;

    let mut mapped = 0usize;
    for page in layout.stack.pages() {
        match table.map_fresh(page, layout.stack.flags, frames) {
            Ok(_) => mapped += 1,
            Err(error) => {
                rollback(table, &layout, mapped, frames);
                regions.remove(layout.guard.start);
                regions.remove(layout.stack.start);
                return Err(StackError::Map(error));
            }
        }
    }
    Ok(layout)
}

/// Unmap the first `count` stack pages and return their frames.
fn rollback<T: Tlb>(
    table: &mut PageTable<T>,
    layout: &StackLayout,
    count: usize,
    frames: &mut FrameAllocator,
) {
    for index in 0..count {
        let addr = layout.stack.start + index * PAGE_SIZE;
        if let Ok(frame) = table.unmap(addr, frames) {
            // SAFETY: the frame came from this allocator and was just unmapped.
            unsafe { frames.free(frame) };
        }
    }
}

/// Is this address the guard page of `layout`?
pub fn is_guard(layout: &StackLayout, addr: usize) -> bool {
    layout.guard.contains(addr)
}

/// The flags a guard page carries: none, so nothing is ever mapped through it.
pub const GUARD_FLAGS: Flags = Flags::empty();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_sits_directly_below_the_stack() {
        let layout = stack_layout(0x100_0000, 4 * PAGE_SIZE).unwrap();
        assert_eq!(layout.stack.start, 0x100_0000 - 4 * PAGE_SIZE);
        assert_eq!(layout.stack.end, 0x100_0000);
        assert_eq!(layout.guard.end, layout.stack.start);
        assert_eq!(layout.guard.len(), PAGE_SIZE);
        assert_eq!(layout.guard.kind, RegionKind::Guard);
        assert_eq!(layout.guard.flags, GUARD_FLAGS);
    }

    #[test]
    fn bad_layouts_are_refused() {
        assert!(stack_layout(0x1000, 0).is_none());
        assert!(stack_layout(0x1800, 0x1000).is_none(), "unaligned top");
        assert!(stack_layout(0x2000, 0x900).is_none(), "partial page size");
        assert!(
            stack_layout(0x1000, 0x1000).is_none(),
            "no room for the guard"
        );
    }
}
