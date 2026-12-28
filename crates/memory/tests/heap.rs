//! Host tests for the kernel heap.

use core::alloc::Layout;
use lubb_memory::heap::{BumpHeap, Heap};
use lubb_memory::PAGE_SIZE;

/// Page-aligned host memory standing in for mapped heap pages.
struct Backing {
    ptr: *mut u8,
    len: usize,
}

impl Backing {
    fn new(len: usize) -> Backing {
        let layout = std::alloc::Layout::from_size_align(len, PAGE_SIZE).unwrap();
        // SAFETY: non-zero layout.
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        assert!(!ptr.is_null());
        Backing { ptr, len }
    }

    fn heap(&mut self) -> BumpHeap {
        BumpHeap::new(self.ptr as usize, self.len)
    }
}

impl Drop for Backing {
    fn drop(&mut self) {
        let layout = std::alloc::Layout::from_size_align(self.len, PAGE_SIZE).unwrap();
        // SAFETY: allocated with this exact layout.
        unsafe { std::alloc::dealloc(self.ptr, layout) };
    }
}

fn layout(size: usize, align: usize) -> Layout {
    Layout::from_size_align(size, align).unwrap()
}

#[test]
fn allocations_are_distinct_aligned_and_writable() {
    let mut backing = Backing::new(4 * PAGE_SIZE);
    let mut heap = backing.heap();

    let mut blocks = Vec::new();
    for (size, align) in [(1, 1), (7, 8), (64, 16), (1000, 4), (4096, 4096)] {
        let ptr = heap.alloc(layout(size, align)).expect("heap has room");
        assert_eq!(ptr.as_ptr() as usize % align, 0, "alignment {align}");
        assert!(ptr.as_ptr() as usize >= heap.start());
        assert!(ptr.as_ptr() as usize + size <= heap.end());
        // SAFETY: the block is inside the backing buffer and exclusively ours.
        unsafe { std::ptr::write_bytes(ptr.as_ptr(), 0xAB, size) };
        blocks.push((ptr.as_ptr() as usize, size));
    }

    // No two blocks overlap.
    let mut sorted = blocks.clone();
    sorted.sort();
    for pair in sorted.windows(2) {
        assert!(
            pair[0].0 + pair[0].1 <= pair[1].0,
            "blocks overlap: {pair:?}"
        );
    }
    // And the writes did not land on each other.
    for (addr, size) in blocks {
        // SAFETY: same range we just wrote.
        let bytes = unsafe { std::slice::from_raw_parts(addr as *const u8, size) };
        assert!(
            bytes.iter().all(|b| *b == 0xAB),
            "block at {addr:#x} was overwritten"
        );
    }
}

#[test]
fn exhaustion_returns_none_instead_of_wrapping() {
    let mut backing = Backing::new(PAGE_SIZE);
    let mut heap = backing.heap();
    let mut count = 0;
    while heap.alloc(layout(64, 8)).is_some() {
        count += 1;
        assert!(count < 1000, "the heap must stop handing out memory");
    }
    assert_eq!(count, PAGE_SIZE / 64);
    assert_eq!(heap.remaining(), 0);
    assert_eq!(heap.used(), PAGE_SIZE);
    assert!(heap.alloc(layout(1, 1)).is_none());
}

#[test]
fn a_large_alignment_consumes_padding() {
    let mut backing = Backing::new(PAGE_SIZE);
    let mut heap = backing.heap();
    heap.alloc(layout(1, 1)).unwrap();
    let aligned = heap.alloc(layout(16, 256)).unwrap();
    assert_eq!(aligned.as_ptr() as usize % 256, 0);
    assert_eq!(heap.used(), 1 + 255 + 16);
}

#[test]
fn dealloc_is_accepted_and_does_not_reuse_the_block() {
    let mut backing = Backing::new(256);
    let mut heap = backing.heap();
    let first = heap.alloc(layout(32, 8)).unwrap();
    let used_before = heap.used();
    heap.dealloc(first, layout(32, 8));
    assert_eq!(
        heap.used(),
        used_before,
        "a bump heap has nothing to reclaim"
    );
    let second = heap.alloc(layout(32, 8)).unwrap();
    assert_ne!(second, first, "the same block must not come back");
}

#[test]
fn callers_only_need_the_trait() {
    fn take_a_block(heap: &mut dyn Heap) -> usize {
        heap.alloc(layout(48, 8))
            .map_or(0, |ptr| ptr.as_ptr() as usize)
    }

    let mut backing = Backing::new(PAGE_SIZE);
    let mut bump = backing.heap();
    let addr = take_a_block(&mut bump);
    assert!(addr >= bump.start() && addr < bump.end());
    assert_eq!(bump.capacity(), PAGE_SIZE);
}

#[test]
fn capacity_is_the_range_it_was_given() {
    let mut backing = Backing::new(2 * PAGE_SIZE);
    let heap = backing.heap();
    assert_eq!(heap.capacity(), 2 * PAGE_SIZE);
    assert_eq!(heap.used(), 0);
    assert_eq!(heap.remaining(), 2 * PAGE_SIZE);
    assert_eq!(heap.end() - heap.start(), heap.capacity());
}
