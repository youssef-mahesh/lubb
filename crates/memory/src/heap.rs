//! The kernel heap.
//!
//! A bump allocator to start: it hands out the next free byte, keeps no
//! metadata and cannot fragment, which is the right shape while the system is
//! small. It is behind the [`Heap`] trait so a size-class slab allocator can
//! take its place without a single caller changing: everything above this
//! module asks the trait for memory and gives memory back through it.
//!
//! The heap never frees. `dealloc` exists so callers are written against the
//! interface they will keep; a bump allocator cannot honour it, and pretending
//! otherwise would be worse than saying so.

use core::alloc::Layout;
use core::ptr::NonNull;

/// What a caller sees. A slab allocator implements this and nothing above it
/// notices the swap.
pub trait Heap {
    fn alloc(&mut self, layout: Layout) -> Option<NonNull<u8>>;

    /// Give memory back. The bump heap ignores this; a slab allocator reuses
    /// the block.
    fn dealloc(&mut self, ptr: NonNull<u8>, layout: Layout);

    fn used(&self) -> usize;

    fn capacity(&self) -> usize;
}

pub struct BumpHeap {
    start: usize,
    next: usize,
    end: usize,
}

impl BumpHeap {
    /// A heap over `[start, start + size)`. The caller must have mapped that
    /// range already: the heap does not allocate the memory it manages.
    pub fn new(start: usize, size: usize) -> BumpHeap {
        let end = start.saturating_add(size);
        BumpHeap {
            start,
            next: start,
            end,
        }
    }

    /// A heap over memory the caller already owns, such as a static array.
    ///
    /// # Safety
    /// `start` must point at `size` writable bytes with no other owner, and it
    /// must stay valid for as long as the heap is used.
    pub unsafe fn from_slice(start: *mut u8, size: usize) -> BumpHeap {
        BumpHeap::new(start as usize, size)
    }

    pub fn remaining(&self) -> usize {
        self.end.saturating_sub(self.next)
    }

    pub fn start(&self) -> usize {
        self.start
    }

    pub fn end(&self) -> usize {
        self.end
    }
}

impl Heap for BumpHeap {
    fn alloc(&mut self, layout: Layout) -> Option<NonNull<u8>> {
        let align = layout.align();
        // Round up to the requested alignment without wrapping.
        let aligned = self.next.checked_add(align - 1)? & !(align - 1);
        let end = aligned.checked_add(layout.size())?;
        if end > self.end {
            return None;
        }
        self.next = end;
        // SAFETY: the range is mapped and owned by this heap, and `aligned` is
        // non-zero because it is the start of a mapped range.
        Some(unsafe { NonNull::new_unchecked(aligned as *mut u8) })
    }

    fn dealloc(&mut self, _ptr: NonNull<u8>, _layout: Layout) {
        // A bump allocator cannot reuse a block. Nothing to do, and nothing
        // silently wrong either.
    }

    fn used(&self) -> usize {
        self.next - self.start
    }

    fn capacity(&self) -> usize {
        self.end - self.start
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alignment_rounds_up_inside_the_heap() {
        let mut buffer = [0u8; 64];
        // SAFETY: the buffer is exclusively ours for the test.
        let mut heap = unsafe { BumpHeap::from_slice(buffer.as_mut_ptr(), buffer.len()) };
        let first = heap.alloc(Layout::from_size_align(1, 1).unwrap()).unwrap();
        let second = heap.alloc(Layout::from_size_align(8, 8).unwrap()).unwrap();
        assert_eq!(second.as_ptr() as usize % 8, 0);
        assert!(second.as_ptr() as usize > first.as_ptr() as usize);
        assert!(heap.used() <= heap.capacity());
    }
}
