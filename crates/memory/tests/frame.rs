//! Host tests for the physical frame allocator.
//!
//! The allocator reaches frames through `virt = phys + offset`, so an arena of
//! real, page-aligned host memory stands in for physical RAM. Nothing here
//! needs a kernel.

use lubb_memory::frame::{FrameAllocator, FrameError, MemoryRegion, RegionKind};
use lubb_memory::PAGE_SIZE;

/// Page-aligned host memory that plays the part of physical RAM.
struct Arena {
    ptr: *mut u8,
    len: usize,
}

impl Arena {
    fn new(frames: usize) -> Arena {
        let len = frames * PAGE_SIZE;
        let layout = std::alloc::Layout::from_size_align(len, PAGE_SIZE).unwrap();
        // SAFETY: non-zero layout.
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        assert!(!ptr.is_null(), "arena allocation failed");
        Arena { ptr, len }
    }

    /// Pretend the arena starts at 4 GiB of physical memory: exercises 64-bit
    /// addresses and an offset that is not a plain positive addend.
    fn phys_base(&self) -> usize {
        0x1_0000_0000
    }

    fn offset(&self) -> usize {
        (self.ptr as usize).wrapping_sub(self.phys_base())
    }

    fn usable(&self) -> MemoryRegion {
        MemoryRegion::usable(self.phys_base(), self.len)
    }
}

impl Drop for Arena {
    fn drop(&mut self) {
        let layout = std::alloc::Layout::from_size_align(self.len, PAGE_SIZE).unwrap();
        // SAFETY: allocated with this exact layout.
        unsafe { std::alloc::dealloc(self.ptr, layout) };
    }
}

fn setup(arena: &Arena, regions: &[MemoryRegion]) -> FrameAllocator {
    let mut allocator = FrameAllocator::empty();
    // SAFETY: the arena is real writable memory mapped at `offset`.
    unsafe { allocator.init(regions, arena.offset()) }.expect("init failed");
    allocator
}

#[test]
fn hands_out_every_frame_exactly_once() {
    let arena = Arena::new(64);
    let mut allocator = setup(&arena, &[arena.usable()]);
    assert_eq!(allocator.stats().free, 64);

    let mut seen = Vec::new();
    while let Some(frame) = allocator.alloc() {
        seen.push(frame);
    }
    assert_eq!(seen.len(), 64, "every usable frame must be handed out");
    let unique: std::collections::BTreeSet<_> = seen.iter().map(|f| f.number()).collect();
    assert_eq!(unique.len(), 64, "no frame may be handed out twice");
    assert!(allocator.alloc().is_none());
    assert_eq!(allocator.stats().used, 64);
    assert_eq!(allocator.stats().free, 0);
}

#[test]
fn freed_frame_comes_back() {
    let arena = Arena::new(4);
    let mut allocator = setup(&arena, &[arena.usable()]);
    let frame = allocator.alloc().unwrap();
    // SAFETY: frame came from this allocator.
    unsafe { allocator.free(frame) };
    assert_eq!(allocator.stats().free, 4);
    assert_eq!(allocator.stats().used, 0);
    let again = allocator.alloc().unwrap();
    assert_eq!(again, frame);
}

#[test]
fn links_are_stored_in_the_free_frames() {
    let arena = Arena::new(32);
    let mut allocator = setup(&arena, &[arena.usable()]);
    // SAFETY: free frames are mapped through the direct map.
    unsafe { assert_eq!(allocator.free_list_len(), 32) };
    for _ in 0..7 {
        allocator.alloc();
    }
    // SAFETY: free frames are mapped through the direct map.
    unsafe { assert_eq!(allocator.free_list_len(), 25) };
    assert_eq!(allocator.stats().free, 25);
}

#[test]
fn reserved_region_is_carved_out_of_usable_ram() {
    let arena = Arena::new(16);
    let base = arena.phys_base();
    let regions = [
        arena.usable(),
        MemoryRegion::reserved(base + 4 * PAGE_SIZE, 4 * PAGE_SIZE),
    ];
    let mut allocator = setup(&arena, &regions);
    let stats = allocator.stats();
    assert_eq!(stats.total, 16);
    assert_eq!(stats.reserved, 4);
    assert_eq!(stats.free, 12);

    let mut seen = Vec::new();
    while let Some(frame) = allocator.alloc() {
        seen.push(frame.number());
    }
    for withheld in 4..8 {
        assert!(
            !seen.contains(&withheld),
            "reserved frame {withheld} was handed out"
        );
    }
    assert_eq!(seen.len(), 12);
}

#[test]
fn accounting_covers_every_usable_page() {
    let arena = Arena::new(40);
    let base = arena.phys_base();
    let regions = [
        arena.usable(),
        MemoryRegion::reserved(base, PAGE_SIZE),
        MemoryRegion::reserved(base + 10 * PAGE_SIZE, 3 * PAGE_SIZE),
        // An MMIO hole outside usable RAM: it is not the allocator's memory,
        // so it must not appear in `total`.
        MemoryRegion::reserved(0xFEE0_0000, 0x1000),
    ];
    let mut allocator = setup(&arena, &regions);
    let mut stats = allocator.stats();
    assert_eq!(
        (stats.total, stats.free, stats.used, stats.reserved),
        (40, 36, 0, 4)
    );

    for _ in 0..5 {
        allocator.alloc();
    }
    stats = allocator.stats();
    assert_eq!((stats.free, stats.used), (31, 5));
    assert_eq!(stats.total, stats.free + stats.used + stats.reserved);
}

#[test]
fn unaligned_regions_shrink_to_whole_pages() {
    let arena = Arena::new(8);
    // Start mid-page and end mid-page: only the pages fully inside count.
    let base = arena.phys_base() + 0x800;
    let len = 6 * PAGE_SIZE + 0x400;
    let regions = [MemoryRegion::usable(base, len)];
    let mut allocator = setup(&arena, &regions);
    // The 0x800 at the start and the 0x400 at the end each lose one page.
    assert_eq!(allocator.stats().total, 5);

    // Frames come off the front of the list, so the last page pushed is the
    // first one handed out. Order is not part of the contract, only alignment
    // and range.
    let first = allocator.alloc().unwrap();
    assert_eq!(first.addr(), arena.phys_base() + 5 * PAGE_SIZE);
    assert_eq!(first.addr() % PAGE_SIZE, 0);
}

#[test]
fn region_order_does_not_matter() {
    let arena = Arena::new(16);
    let base = arena.phys_base();
    let half = 8 * PAGE_SIZE;
    let regions = [
        MemoryRegion::usable(base + half, half),
        MemoryRegion::usable(base, half),
    ];
    let mut allocator = setup(&arena, &regions);
    assert_eq!(allocator.stats().free, 16);
    let mut seen = Vec::new();
    while let Some(frame) = allocator.alloc() {
        seen.push(frame.number());
    }
    seen.sort_unstable();
    let expected: Vec<usize> = (0..16).map(|i| (base >> 12) + i).collect();
    assert_eq!(seen, expected);
}

#[test]
fn overlapping_usable_regions_are_rejected() {
    let arena = Arena::new(16);
    let base = arena.phys_base();
    let regions = [
        MemoryRegion::usable(base, 8 * PAGE_SIZE),
        MemoryRegion::usable(base + 4 * PAGE_SIZE, 8 * PAGE_SIZE),
    ];
    let mut allocator = FrameAllocator::empty();
    // SAFETY: regions name the arena.
    let result = unsafe { allocator.init(&regions, arena.offset()) };
    assert_eq!(result, Err(FrameError::OverlappingUsable));
    assert_eq!(
        allocator.stats().total,
        0,
        "a rejected map must leave nothing behind"
    );
}

#[test]
fn adjacent_regions_are_not_overlapping() {
    let arena = Arena::new(16);
    let base = arena.phys_base();
    let regions = [
        MemoryRegion::usable(base, 8 * PAGE_SIZE),
        MemoryRegion::usable(base + 8 * PAGE_SIZE, 8 * PAGE_SIZE),
    ];
    let allocator = setup(&arena, &regions);
    assert_eq!(allocator.stats().free, 16);
}

#[test]
#[should_panic(expected = "double free")]
fn double_free_is_caught() {
    let arena = Arena::new(4);
    let mut allocator = setup(&arena, &[arena.usable()]);
    let frame = allocator.alloc().unwrap();
    // SAFETY: frame came from this allocator; the second free is the bug
    // under test.
    unsafe {
        allocator.free(frame);
        allocator.free(frame);
    }
}

#[test]
fn usable_only_region_kind_is_recorded() {
    let arena = Arena::new(2);
    let region = arena.usable();
    assert_eq!(region.kind, RegionKind::Usable);
    assert_eq!(MemoryRegion::reserved(0, 0).kind, RegionKind::Reserved);
}

/// The numbers the panel shows have to add up at every point, not only when
/// nothing has happened yet. This is the test the stale-panel defect would
/// have failed: a snapshot taken at boot and drawn a second later.
#[test]
fn counters_add_up_through_allocations_and_frees() {
    let arena = Arena::new(8);
    let mut allocator = setup(&arena, &[arena.usable()]);
    let mut held = Vec::new();

    for count in 1..=5 {
        held.push(allocator.alloc().expect("a frame"));
        let stats = allocator.stats();
        assert_eq!(
            stats.free + stats.used + stats.reserved,
            stats.total,
            "total drifted after {count} allocations"
        );
        assert_eq!(stats.used, count, "used must count what was handed out");
        assert_eq!(stats.free, stats.total - count - stats.reserved);
    }

    while let Some(frame) = held.pop() {
        // SAFETY: this allocator handed the frame out and nothing else uses it.
        unsafe { allocator.free(frame) };
        let stats = allocator.stats();
        assert_eq!(
            stats.free + stats.used + stats.reserved,
            stats.total,
            "total drifted after returning a frame"
        );
        assert_eq!(stats.used, held.len(), "used must fall as frames come back");
    }
}

/// `stats` reads the allocator's own counters rather than returning something
/// remembered from the last time it was called.
#[test]
fn stats_is_read_live() {
    let arena = Arena::new(4);
    let mut allocator = setup(&arena, &[arena.usable()]);
    let before = allocator.stats();
    let first = allocator.alloc().expect("a frame");
    let second = allocator.alloc().expect("a frame");
    let after = allocator.stats();
    assert_eq!(after.free + 2, before.free, "two frames left the free list");
    assert_eq!(after.used, before.used + 2, "two frames are in use");
    // SAFETY: both frames came from this allocator and nothing else uses them.
    unsafe {
        allocator.free(second);
        allocator.free(first);
    }
    let back = allocator.stats();
    assert_eq!(back.free, before.free, "returning the frames restores the count");
    assert_eq!(back.used, before.used);
}
