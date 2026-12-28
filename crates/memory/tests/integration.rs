//! End-to-end test: the five pieces together build a user address space.
//!
//! Frames come from a bootloader-shaped memory map, tables are built over
//! them, regions describe what is where, the stack gets a guard page, and the
//! heap is carved out of mapped pages. Then a second address space is spawned
//! from the same allocator, sharing the read-only text and owning its own data
//! and stack, which is what spawn-only means with no copy-on-write anywhere.

use lubb_memory::arch::Flags;
use lubb_memory::frame::{Frame, FrameAllocator, MemoryRegion};
use lubb_memory::guard;
use lubb_memory::heap::{BumpHeap, Heap};
use lubb_memory::paging::PageTable;
use lubb_memory::region::{Region, RegionKind, RegionMap};
use lubb_memory::PAGE_SIZE;

const PHYS_BASE: usize = 0x1_0000_0000;

const CODE: usize = 0x40_0000;
const RODATA: usize = 0x40_1000;
const DATA: usize = 0x40_2000;
const HEAP_BASE: usize = 0x50_0000;
const HEAP_PAGES: usize = 8;
const STACK_TOP: usize = 0x60_0000;
const STACK_PAGES: usize = 4;

struct Arena {
    ptr: *mut u8,
    len: usize,
    frames: FrameAllocator,
}

impl Arena {
    fn new(frame_count: usize) -> Arena {
        let len = frame_count * PAGE_SIZE;
        let layout = std::alloc::Layout::from_size_align(len, PAGE_SIZE).unwrap();
        // SAFETY: non-zero layout.
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        assert!(!ptr.is_null());
        let offset = (ptr as usize).wrapping_sub(PHYS_BASE);
        let mut frames = FrameAllocator::empty();
        // A bootloader-shaped map: usable RAM, a reserved hole for the kernel
        // image inside it, and an MMIO window that is not RAM at all.
        let regions = [
            MemoryRegion::usable(PHYS_BASE, len),
            MemoryRegion::reserved(PHYS_BASE + 0x10_0000, 0x1000),
            MemoryRegion::reserved(0xFEE0_0000, 0x1000),
        ];
        // SAFETY: the arena is real writable memory at `offset`.
        unsafe { frames.init(&regions, offset) }.unwrap();
        Arena { ptr, len, frames }
    }

    fn offset(&self) -> usize {
        (self.ptr as usize).wrapping_sub(PHYS_BASE)
    }

    fn new_table(&mut self) -> PageTable {
        let root = self.frames.alloc().expect("root frame");
        // SAFETY: the arena is zeroed, so the root table starts empty.
        unsafe { PageTable::new(root, self.offset()) }
    }
}

impl Drop for Arena {
    fn drop(&mut self) {
        let layout = std::alloc::Layout::from_size_align(self.len, PAGE_SIZE).unwrap();
        // SAFETY: allocated with this exact layout.
        unsafe { std::alloc::dealloc(self.ptr, layout) };
    }
}

struct Space {
    table: PageTable,
    regions: RegionMap,
}

/// Kernel heap memory: frames taken from the allocator and reached through the
/// direct map, which is exactly how the kernel will use them. The frames come
/// out of the free list consecutively, so the range is one block; the assert
/// keeps the test honest about that.
fn kernel_heap(arena: &mut Arena, pages: usize) -> BumpHeap {
    let mut base = usize::MAX;
    let mut top = 0;
    for _ in 0..pages {
        let frame = arena.frames.alloc().expect("heap frame");
        base = base.min(frame.addr());
        top = top.max(frame.addr());
    }
    assert_eq!(
        top - base,
        (pages - 1) * PAGE_SIZE,
        "frames must be one contiguous block"
    );
    BumpHeap::new(base.wrapping_add(arena.offset()), pages * PAGE_SIZE)
}

/// Build a program's address space. `text` is a frame the caller owns, so two
/// spawned programs can share it: read-only, never written, no copy needed.
fn build(arena: &mut Arena, text: Frame) -> Result<Space, &'static str> {
    let mut table = arena.new_table();
    let mut regions = RegionMap::new();

    for (virt, kind) in [(CODE, RegionKind::Code), (RODATA, RegionKind::ReadOnly)] {
        regions
            .insert(Region::new(virt, PAGE_SIZE, kind, kind_flags(kind)))
            .map_err(|_| "region")?;
    }
    // The program's text is shared; its rodata is private to this program.
    table
        .map(CODE, text, kind_flags(RegionKind::Code), &mut arena.frames)
        .map_err(|_| "text")?;
    table
        .map_fresh(RODATA, kind_flags(RegionKind::ReadOnly), &mut arena.frames)
        .map_err(|_| "rodata")?;

    let data = Region::data(DATA, PAGE_SIZE, RegionKind::Data);
    regions.insert(data).map_err(|_| "region")?;
    table
        .map_fresh(DATA, data.flags, &mut arena.frames)
        .map_err(|_| "data")?;

    let heap_region = Region::data(HEAP_BASE, HEAP_PAGES * PAGE_SIZE, RegionKind::Heap);
    regions.insert(heap_region).map_err(|_| "region")?;
    for page in heap_region.pages() {
        table
            .map_fresh(page, heap_region.flags, &mut arena.frames)
            .map_err(|_| "heap")?;
    }

    guard::map_stack(
        &mut table,
        &mut regions,
        STACK_TOP,
        STACK_PAGES * PAGE_SIZE,
        &mut arena.frames,
    )
    .map_err(|_| "stack")?;

    Ok(Space { table, regions })
}

fn kind_flags(kind: RegionKind) -> Flags {
    match kind {
        RegionKind::Code => Flags::PRESENT | Flags::USER,
        _ => Flags::PRESENT | Flags::USER | Flags::NO_EXECUTE,
    }
}

#[test]
fn one_program_gets_a_complete_address_space() {
    let mut arena = Arena::new(512);
    let text = arena.frames.alloc().unwrap();
    let space = build(&mut arena, text).expect("address space");
    let mut heap = kernel_heap(&mut arena, HEAP_PAGES);

    // Every page of every region resolves, and the guard page does not.
    for region in space.regions.iter() {
        for page in region.pages() {
            if region.kind == RegionKind::Guard {
                assert!(
                    space.table.translate(page).is_none(),
                    "guard page {page:#x} must stay unmapped"
                );
            } else {
                assert!(
                    space.table.translate(page).is_some(),
                    "region page {page:#x} must be mapped"
                );
            }
        }
    }

    // The kernel heap hands out real, writable memory from those same frames.
    let a = heap
        .alloc(core::alloc::Layout::from_size_align(32, 8).unwrap())
        .unwrap();
    let b = heap
        .alloc(core::alloc::Layout::from_size_align(64, 64).unwrap())
        .unwrap();
    assert_ne!(a, b);
    // SAFETY: both blocks are inside the heap's own frames.
    unsafe {
        std::ptr::write_bytes(a.as_ptr(), 0x11, 32);
        std::ptr::write_bytes(b.as_ptr(), 0x22, 64);
    }
    // 32 bytes, then 64 bytes at 64-byte alignment after a 32-byte block.
    assert_eq!(heap.used(), 128);
    assert!(heap.remaining() < HEAP_PAGES * PAGE_SIZE);

    // Frame accounting still covers everything.
    let stats = arena.frames.stats();
    assert_eq!(stats.total, stats.free + stats.used + stats.reserved);
    assert_eq!(
        stats.reserved, 1,
        "the reserved frame inside usable RAM is withheld"
    );
}

#[test]
fn a_spawned_program_shares_text_and_owns_its_data() {
    let mut arena = Arena::new(1024);
    let text = arena.frames.alloc().unwrap();
    let first = build(&mut arena, text).expect("first space");
    let second = build(&mut arena, text).expect("second space");

    // Same text frame, two address spaces, both read-only.
    let (first_text, first_flags) = first.table.translate(CODE).unwrap();
    let (second_text, second_flags) = second.table.translate(CODE).unwrap();
    assert_eq!(first_text, second_text, "spawn shares the text frame");
    assert!(!first_flags.contains(Flags::WRITABLE));
    assert!(!second_flags.contains(Flags::WRITABLE));

    // Private data and stack: different frames, no copy-on-write involved.
    assert_ne!(
        first.table.translate(DATA).unwrap().0,
        second.table.translate(DATA).unwrap().0
    );
    assert_ne!(
        first.table.translate(STACK_TOP - PAGE_SIZE).unwrap().0,
        second.table.translate(STACK_TOP - PAGE_SIZE).unwrap().0
    );

    // Writing in one program's data cannot be seen in the other's.
    let (data, _) = first.table.translate(DATA).unwrap();
    let ptr = data.addr().wrapping_add(arena.offset()) as *mut u8;
    // SAFETY: the frame belongs to the arena and to the first program.
    unsafe { ptr.write_volatile(0x5A) };
    let (other, _) = second.table.translate(DATA).unwrap();
    let other_ptr = other.addr().wrapping_add(arena.offset()) as *const u8;
    // SAFETY: same reasoning, second program's own frame.
    assert_eq!(unsafe { other_ptr.read_volatile() }, 0);
}

#[test]
fn the_frame_allocator_runs_out_cleanly() {
    let mut arena = Arena::new(12);
    let text = arena.frames.alloc().unwrap();
    // Twelve frames cannot hold a root, the intermediate tables and every
    // page, so building must fail and say which step ran out, not quietly hand
    // out a frame twice.
    let result = build(&mut arena, text);
    assert!(
        result.is_err(),
        "the build must report that it ran out of frames"
    );
    let stats = arena.frames.stats();
    assert_eq!(stats.total, 12);
    assert_eq!(stats.free + stats.used + stats.reserved, 12);
    assert_eq!(stats.free, 0, "it stopped when the frames ran out");
}

#[test]
fn tearing_down_a_program_returns_every_frame() {
    let mut arena = Arena::new(512);
    let free_before = arena.frames.stats().free;
    let text = arena.frames.alloc().unwrap();
    let free_after_text = arena.frames.stats().free;

    let space = build(&mut arena, text).expect("address space");
    let taken = free_after_text - arena.frames.stats().free;
    assert!(taken > 0, "building a space must consume frames");

    // The space owns every frame mapped in it, the text frame included, so
    // teardown gives back everything it took plus the text frame it was given.
    let freed = space.table.teardown(&mut arena.frames);
    assert_eq!(
        freed,
        taken + 1,
        "teardown must give back exactly what the space held"
    );
    assert_eq!(
        arena.frames.stats().free,
        free_before,
        "the free count returns exactly to where it was"
    );
    assert_eq!(
        arena.frames.stats().used,
        0,
        "nothing of the program is left out"
    );

    let stats = arena.frames.stats();
    assert_eq!(stats.total, stats.free + stats.used + stats.reserved);
}

#[test]
fn a_shared_text_frame_survives_the_first_teardown() {
    let mut arena = Arena::new(1024);
    let free_before = arena.frames.stats().free;
    let text = arena.frames.alloc().unwrap();

    let first = build(&mut arena, text).expect("first space");
    let second = build(&mut arena, text).expect("second space");

    // The first program lets go of the shared page; the second still maps it.
    let mut first_table = first.table;
    assert_eq!(first_table.unmap(CODE, &mut arena.frames).unwrap(), text);
    assert_eq!(second.table.translate(CODE).unwrap().0, text);

    let freed_first = first_table.teardown(&mut arena.frames);
    assert!(freed_first > 0);
    assert!(
        second.table.translate(CODE).is_some(),
        "the shared page must survive"
    );

    let freed_second = second.table.teardown(&mut arena.frames);
    assert!(freed_second > 0);

    // Both programs gone: every frame is back, and nothing was freed twice.
    assert_eq!(arena.frames.stats().used, 0);
    assert_eq!(arena.frames.stats().free, free_before);
    let stats = arena.frames.stats();
    assert_eq!(stats.total, stats.free + stats.used + stats.reserved);
}
