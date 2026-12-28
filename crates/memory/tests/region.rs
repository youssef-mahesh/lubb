//! Host tests for address-space regions and guard pages.

use lubb_memory::arch::Flags;
use lubb_memory::frame::{Frame, FrameAllocator, MemoryRegion};
use lubb_memory::guard::{self, StackError};
use lubb_memory::paging::PageTable;
use lubb_memory::region::{Region, RegionError, RegionKind, RegionMap, MAX_REGIONS};
use lubb_memory::PAGE_SIZE;

const PHYS_BASE: usize = 0x1_0000_0000;

struct Machine {
    ptr: *mut u8,
    len: usize,
    frames: FrameAllocator,
    table: PageTable,
    regions: RegionMap,
}

impl Machine {
    fn new(frame_count: usize) -> Machine {
        let len = frame_count * PAGE_SIZE;
        let layout = std::alloc::Layout::from_size_align(len, PAGE_SIZE).unwrap();
        // SAFETY: non-zero layout.
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        assert!(!ptr.is_null());
        let offset = (ptr as usize).wrapping_sub(PHYS_BASE);
        let mut frames = FrameAllocator::empty();
        // SAFETY: the arena is real writable memory at `offset`.
        unsafe { frames.init(&[MemoryRegion::usable(PHYS_BASE, len)], offset) }.unwrap();
        let root = frames.alloc().expect("root frame");
        // SAFETY: the arena is zeroed, so the root table starts empty.
        let table = unsafe { PageTable::new(root, offset) };
        Machine {
            ptr,
            len,
            frames,
            table,
            regions: RegionMap::new(),
        }
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        let layout = std::alloc::Layout::from_size_align(self.len, PAGE_SIZE).unwrap();
        // SAFETY: allocated with this exact layout.
        unsafe { std::alloc::dealloc(self.ptr, layout) };
    }
}

#[test]
fn find_returns_the_region_holding_an_address() {
    let mut map = RegionMap::new();
    map.insert(Region::code(0x40_0000, 0x2000)).unwrap();
    map.insert(Region::data(0x60_0000, 0x3000, RegionKind::Heap))
        .unwrap();

    assert_eq!(map.find(0x40_0000).unwrap().kind, RegionKind::Code);
    assert_eq!(map.find(0x40_1fff).unwrap().kind, RegionKind::Code);
    assert!(map.find(0x40_2000).is_none(), "end is exclusive");
    assert!(map.find(0x50_0000).is_none(), "hole between regions");
    assert_eq!(map.find(0x60_0000).unwrap().kind, RegionKind::Heap);
    assert!(map.find(0).is_none());
    assert!(map.find(usize::MAX).is_none());
}

#[test]
fn overlaps_are_refused_in_every_direction() {
    let mut map = RegionMap::new();
    map.insert(Region::code(0x10_0000, 0x4000)).unwrap();

    let overlaps = [
        Region::data(0x0f_f000, 0x2000, RegionKind::Data), // straddles the start
        Region::data(0x10_1000, 0x1000, RegionKind::Data), // inside
        Region::data(0x10_0000, 0x1000, RegionKind::Data), // same start
        Region::data(0x0f_f000, 0x10_000, RegionKind::Data), // swallows it
    ];
    for region in overlaps {
        assert_eq!(map.insert(region), Err(RegionError::Overlap), "{region:?}");
    }
    assert_eq!(map.len(), 1, "a refused insert must change nothing");
}

#[test]
fn adjacent_regions_are_allowed() {
    let mut map = RegionMap::new();
    map.insert(Region::code(0x10_0000, 0x2000)).unwrap();
    map.insert(Region::data(0x10_2000, 0x2000, RegionKind::Data))
        .unwrap();
    assert_eq!(map.len(), 2);
    assert_eq!(map.find(0x10_1fff).unwrap().kind, RegionKind::Code);
    assert_eq!(map.find(0x10_2000).unwrap().kind, RegionKind::Data);
}

#[test]
fn malformed_regions_are_refused() {
    let mut map = RegionMap::new();
    assert_eq!(
        map.insert(Region::new(0x1000, 0, RegionKind::Data, Flags::empty())),
        Err(RegionError::Empty)
    );
    assert_eq!(
        map.insert(Region::data(0x1800, 0x1000, RegionKind::Data)),
        Err(RegionError::Unaligned)
    );
    assert_eq!(
        map.insert(Region::data(0x2000, 0x900, RegionKind::Data)),
        Err(RegionError::Unaligned)
    );
    assert_eq!(map.len(), 0);
}

#[test]
fn the_array_runs_out_instead_of_growing() {
    let mut map = RegionMap::new();
    for i in 0..MAX_REGIONS {
        map.insert(Region::data(
            0x10_0000 + i * 0x2000,
            0x1000,
            RegionKind::Data,
        ))
        .unwrap();
    }
    let extra = Region::data(0x10_0000 + MAX_REGIONS * 0x2000, 0x1000, RegionKind::Data);
    assert_eq!(map.insert(extra), Err(RegionError::Full));
    assert_eq!(map.len(), MAX_REGIONS);
}

#[test]
fn find_range_needs_one_region_to_cover_it_all() {
    let mut map = RegionMap::new();
    map.insert(Region::code(0x10_0000, 0x2000)).unwrap();
    map.insert(Region::data(0x10_2000, 0x2000, RegionKind::Data))
        .unwrap();

    assert!(map.find_range(0x10_0000, 0x10_2000).is_some());
    assert!(
        map.find_range(0x10_1000, 0x10_3000).is_none(),
        "straddles two regions"
    );
    assert!(
        map.find_range(0x10_0000, 0x10_4000).is_none(),
        "spans past both"
    );
}

#[test]
fn remove_keeps_the_array_sorted() {
    let mut map = RegionMap::new();
    map.insert(Region::code(0x10_0000, 0x1000)).unwrap();
    map.insert(Region::code(0x20_0000, 0x1000)).unwrap();
    map.insert(Region::code(0x30_0000, 0x1000)).unwrap();

    assert!(map.remove(0x20_0000).is_some());
    assert!(map.remove(0x20_0000).is_none());
    assert_eq!(map.len(), 2);
    let starts: Vec<usize> = map.iter().map(|r| r.start).collect();
    assert_eq!(starts, vec![0x10_0000, 0x30_0000]);
}

#[test]
fn stack_maps_its_pages_and_leaves_the_guard_empty() {
    let mut m = Machine::new(64);
    let top = 0x40_0000;
    let layout = guard::map_stack(
        &mut m.table,
        &mut m.regions,
        top,
        4 * PAGE_SIZE,
        &mut m.frames,
    )
    .unwrap();

    for page in layout.stack.pages() {
        assert!(
            m.table.translate(page).is_some(),
            "stack page {page:#x} must be mapped"
        );
    }
    assert!(
        m.table.translate(layout.guard.start).is_none(),
        "guard page must not be mapped"
    );
    assert!(m
        .table
        .translate(layout.guard.start + PAGE_SIZE - 1)
        .is_none());
    assert!(
        m.table.translate(top).is_none(),
        "the page above the stack is not part of it"
    );
    assert_eq!(
        m.regions.find(layout.guard.start).unwrap().kind,
        RegionKind::Guard
    );
    assert!(m.regions.is_guard(layout.guard.start));
    assert!(!m.regions.is_guard(layout.stack.start));
}

#[test]
fn an_overflowing_stack_write_lands_on_the_guard() {
    let mut m = Machine::new(64);
    let layout = guard::map_stack(
        &mut m.table,
        &mut m.regions,
        0x80_0000,
        2 * PAGE_SIZE,
        &mut m.frames,
    )
    .unwrap();

    // The last byte below the stack is the guard: a fault, not another region.
    let overflow = layout.stack.start - 1;
    assert!(guard::is_guard(&layout, overflow));
    assert!(m.table.translate(overflow & !(PAGE_SIZE - 1)).is_none());
    // And the page below the guard is not mapped either, so the fault is the
    // first thing an overflow meets.
    assert!(m.table.translate(layout.guard.start - PAGE_SIZE).is_none());
}

#[test]
fn a_stack_that_would_overlap_is_refused_whole() {
    let mut m = Machine::new(64);
    m.regions
        .insert(Region::data(0x40_0000, 0x4000, RegionKind::Data))
        .unwrap();
    let before = m.frames.stats().used;

    let result = guard::map_stack(
        &mut m.table,
        &mut m.regions,
        0x40_4000,
        0x2000,
        &mut m.frames,
    );
    assert_eq!(result, Err(StackError::Region(RegionError::Overlap)));
    assert_eq!(
        m.regions.len(),
        1,
        "the refused stack left no regions behind"
    );
    assert_eq!(m.frames.stats().used, before, "and no frames either");
    assert!(m.table.translate(0x40_2000).is_none());
}

#[test]
fn a_stack_that_runs_out_of_frames_is_rolled_back() {
    // Root plus four frames: enough for three tables and one stack page, not
    // for a four-page stack.
    let mut m = Machine::new(5);
    let before = m.frames.stats().used;
    let result = guard::map_stack(
        &mut m.table,
        &mut m.regions,
        0x40_0000,
        4 * PAGE_SIZE,
        &mut m.frames,
    );

    assert!(matches!(result, Err(StackError::Map(_))), "got {result:?}");
    assert_eq!(m.regions.len(), 0, "both region entries must be gone");
    assert_eq!(m.frames.stats().used, before, "every frame must be back");
    assert!(m.table.translate(0x40_0000).is_none());
    assert!(m.table.translate(0x3f_f000).is_none());
}

#[test]
fn two_stacks_do_not_collide() {
    let mut m = Machine::new(128);
    let low = guard::map_stack(
        &mut m.table,
        &mut m.regions,
        0x40_0000,
        2 * PAGE_SIZE,
        &mut m.frames,
    )
    .unwrap();
    let high = guard::map_stack(
        &mut m.table,
        &mut m.regions,
        0x60_0000,
        2 * PAGE_SIZE,
        &mut m.frames,
    )
    .unwrap();
    assert!(low.stack.end <= high.guard.start);
    assert!(
        m.table.translate(low.stack.start).unwrap().0
            != m.table.translate(high.stack.start).unwrap().0
    );
    assert_eq!(m.regions.len(), 4);
}

#[test]
fn frame_helper_still_compiles_against_the_public_api() {
    // Guards the re-exports the kernel will use.
    let _: fn(usize, usize) -> Option<lubb_memory::guard::StackLayout> = guard::stack_layout;
    let _ = Frame::from_addr(0);
}
