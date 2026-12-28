//! Host tests for the four-level page tables.
//!
//! A page-aligned arena of host memory stands in for physical RAM: the frame
//! allocator hands out frames from it and the direct-map offset points at it.
//! The tables under test are therefore real page tables, walked by the crate's
//! own code and inspected by the tests byte for byte.

use lubb_memory::arch::{Flags, Tlb};
use lubb_memory::frame::{Frame, FrameAllocator, MemoryRegion};
use lubb_memory::paging::{MapError, PageTable};
use lubb_memory::PAGE_SIZE;

const PHYS_BASE: usize = 0x1_0000_0000;

/// Records what the mapping code asked the CPU to forget. On the host there is
/// no TLB to flush, so the recorder is how a test sees that the hook is wired.
#[derive(Default)]
struct Recorder {
    pages: Vec<usize>,
    all: usize,
}

impl Tlb for Recorder {
    fn flush_page(&mut self, virt: usize) {
        self.pages.push(virt);
    }

    fn flush_all(&mut self) {
        self.all += 1;
    }
}

struct Machine {
    ptr: *mut u8,
    len: usize,
    frames: FrameAllocator,
    table: PageTable<Recorder>,
    root: Frame,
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
        let region = MemoryRegion::usable(PHYS_BASE, len);
        // SAFETY: the arena is real writable memory at `offset`.
        unsafe { frames.init(&[region], offset) }.unwrap();
        let root = frames.alloc().expect("root frame");
        // SAFETY: the arena is zeroed, so the root table starts empty.
        let table = unsafe { PageTable::with_tlb(root, offset, Recorder::default()) };
        Machine {
            ptr,
            len,
            frames,
            table,
            root,
        }
    }

    fn offset(&self) -> usize {
        (self.ptr as usize).wrapping_sub(PHYS_BASE)
    }

    fn frame_at(&mut self) -> Frame {
        self.frames.alloc().expect("frame")
    }

    fn give_back(&mut self, frame: Frame) {
        // SAFETY: the frame came from this machine's allocator.
        unsafe { self.frames.free(frame) };
    }

    /// Read a raw entry out of a table, independently of the crate's walker.
    fn entry(&self, table: Frame, index: usize) -> u64 {
        let base = (table.addr().wrapping_add(self.offset())) as *const u64;
        // SAFETY: the table frame is inside the arena and index < 512.
        unsafe { base.add(index).read() }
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
fn map_then_translate_round_trips() {
    let mut m = Machine::new(64);
    let page = m.frame_at();
    m.table
        .map(
            0x40_0000,
            page,
            Flags::PRESENT | Flags::WRITABLE | Flags::USER,
            &mut m.frames,
        )
        .unwrap();

    let (frame, flags) = m.table.translate(0x40_0000).expect("mapped");
    assert_eq!(frame, page);
    assert!(flags.contains(Flags::USER));
    assert!(flags.contains(Flags::WRITABLE));
    // Offsets inside the page resolve to the same frame.
    assert_eq!(m.table.translate(0x40_0fff).unwrap().0, page);
    // The next page is untouched.
    assert!(m.table.translate(0x40_1000).is_none());
}

#[test]
fn two_pages_map_to_distinct_frames() {
    let mut m = Machine::new(64);
    let a = m.frame_at();
    let b = m.frame_at();
    assert_ne!(a, b);
    m.table
        .map(0x1000, a, Flags::PRESENT, &mut m.frames)
        .unwrap();
    m.table
        .map(0x2000, b, Flags::PRESENT, &mut m.frames)
        .unwrap();
    assert_eq!(m.table.translate(0x1000).unwrap().0, a);
    assert_eq!(m.table.translate(0x2000).unwrap().0, b);
}

#[test]
fn mapping_twice_is_refused() {
    let mut m = Machine::new(64);
    let a = m.frame_at();
    let b = m.frame_at();
    m.table
        .map(0x9000, a, Flags::PRESENT, &mut m.frames)
        .unwrap();
    let result = m.table.map(0x9000, b, Flags::PRESENT, &mut m.frames);
    assert_eq!(result, Err(MapError::AlreadyMapped));
    assert_eq!(
        m.table.translate(0x9000).unwrap().0,
        a,
        "the first mapping must survive"
    );
}

#[test]
fn unmap_returns_the_frame_and_clears_the_entry() {
    let mut m = Machine::new(64);
    let page = m.frame_at();
    m.table
        .map(0x8000, page, Flags::PRESENT | Flags::USER, &mut m.frames)
        .unwrap();
    let returned = m.table.unmap(0x8000, &mut m.frames).unwrap();
    assert_eq!(returned, page);
    assert!(m.table.translate(0x8000).is_none());
    assert_eq!(
        m.table.unmap(0x8000, &mut m.frames),
        Err(MapError::NotMapped)
    );
}

#[test]
fn set_flags_keeps_the_frame() {
    let mut m = Machine::new(64);
    let page = m.frame_at();
    m.table
        .map(
            0x2_0000,
            page,
            Flags::PRESENT | Flags::WRITABLE,
            &mut m.frames,
        )
        .unwrap();
    m.table
        .set_flags(0x2_0000, Flags::PRESENT | Flags::NO_EXECUTE)
        .unwrap();

    let (frame, flags) = m.table.translate(0x2_0000).unwrap();
    assert_eq!(frame, page);
    assert!(!flags.contains(Flags::WRITABLE));
    assert!(flags.contains(Flags::NO_EXECUTE));
    assert_eq!(
        m.table.set_flags(0x3_0000, Flags::PRESENT),
        Err(MapError::NotMapped)
    );
}

#[test]
fn intermediate_tables_are_allocated_once() {
    let mut m = Machine::new(256);
    let baseline = m.frames.stats().used;
    let a = m.frame_at();
    m.table
        .map(0x1000, a, Flags::PRESENT, &mut m.frames)
        .unwrap();
    // Three intermediate tables (PDPT, PD, PT) plus the data frame.
    let after_first = m.frames.stats().used;
    assert_eq!(after_first, baseline + 4);

    let b = m.frame_at();
    m.table
        .map(0x2000, b, Flags::PRESENT, &mut m.frames)
        .unwrap();
    assert_eq!(
        m.frames.stats().used,
        after_first + 1,
        "shared tables must not be reallocated"
    );

    // A different PML4 slot needs its own three tables: 0x80_0000_0000 is
    // 2^39, so its top index is 1.
    let c = m.frame_at();
    m.table
        .map(0x80_0000_0000, c, Flags::PRESENT, &mut m.frames)
        .unwrap();
    assert_eq!(m.frames.stats().used, after_first + 1 + 4);
}

#[test]
fn unmap_returns_empty_tables_to_the_allocator() {
    let mut m = Machine::new(64);
    let baseline = m.frames.stats().used;
    let page = m.frame_at();
    m.table
        .map(0x7fff_f000, page, Flags::PRESENT, &mut m.frames)
        .unwrap();
    assert_eq!(m.frames.stats().used, baseline + 4);
    let returned = m.table.unmap(0x7fff_f000, &mut m.frames).unwrap();
    // The data frame is still the caller's until it hands it back; the three
    // tables must already be gone.
    assert_eq!(
        m.frames.stats().used,
        baseline + 1,
        "a map/unmap cycle must not leak tables"
    );
    m.give_back(returned);
    assert_eq!(m.frames.stats().used, baseline);
}

#[test]
fn empty_tables_are_not_freed_while_siblings_live() {
    let mut m = Machine::new(64);
    let a = m.frame_at();
    let b = m.frame_at();
    m.table
        .map(0x1000, a, Flags::PRESENT, &mut m.frames)
        .unwrap();
    m.table
        .map(0x2000, b, Flags::PRESENT, &mut m.frames)
        .unwrap();
    let after_both = m.frames.stats().used;
    let returned = m.table.unmap(0x1000, &mut m.frames).unwrap();
    m.give_back(returned);
    assert_eq!(
        m.frames.stats().used,
        after_both - 1,
        "only the leaf goes back"
    );
    assert_eq!(returned, a);
    assert_eq!(m.table.translate(0x2000).unwrap().0, b);
}

#[test]
fn every_table_change_flushes_the_page_it_touched() {
    let mut m = Machine::new(64);
    let page = m.frame_at();
    m.table
        .map(0x7000, page, Flags::PRESENT, &mut m.frames)
        .unwrap();
    assert_eq!(
        m.table.tlb().pages,
        vec![0x7000],
        "a new mapping must be visible at once"
    );

    m.table
        .set_flags(0x7000, Flags::PRESENT | Flags::WRITABLE)
        .unwrap();
    assert_eq!(
        m.table.tlb().pages,
        vec![0x7000, 0x7000],
        "a flag change must not stay cached"
    );

    m.table.unmap(0x7000, &mut m.frames).unwrap();
    assert_eq!(
        m.table.tlb().pages,
        vec![0x7000, 0x7000, 0x7000],
        "an unmap must not stay cached"
    );
}

#[test]
fn refused_changes_do_not_flush() {
    let mut m = Machine::new(64);
    let page = m.frame_at();
    m.table
        .map(0x7000, page, Flags::PRESENT, &mut m.frames)
        .unwrap();
    let after_map = m.table.tlb().pages.len();

    assert_eq!(
        m.table.map(0x7000, page, Flags::PRESENT, &mut m.frames),
        Err(MapError::AlreadyMapped)
    );
    assert_eq!(
        m.table.set_flags(0x8000, Flags::PRESENT),
        Err(MapError::NotMapped)
    );
    assert_eq!(
        m.table.unmap(0x8000, &mut m.frames),
        Err(MapError::NotMapped)
    );
    assert_eq!(
        m.table.tlb().pages.len(),
        after_map,
        "a refused change touched nothing, so it flushes nothing"
    );
}

#[test]
fn non_canonical_addresses_are_refused() {
    let mut m = Machine::new(64);
    let page = m.frame_at();
    // The non-canonical hole: above the user half, below the kernel half.
    let high = 0x0000_8000_0000_0000;
    assert_eq!(
        m.table.map(high, page, Flags::PRESENT, &mut m.frames),
        Err(MapError::InvalidAddress)
    );
    assert!(m.table.translate(high).is_none());
}

#[test]
fn kernel_addresses_are_mappable() {
    let mut m = Machine::new(64);
    let page = m.frame_at();
    let kernel_addr = 0xffff_ffff_8000_1000;
    m.table
        .map(
            kernel_addr,
            page,
            Flags::PRESENT | Flags::WRITABLE,
            &mut m.frames,
        )
        .unwrap();
    let (frame, flags) = m.table.translate(kernel_addr).unwrap();
    assert_eq!(frame, page);
    assert!(
        !flags.contains(Flags::USER),
        "a kernel page must not be user-accessible"
    );
}

#[test]
fn unaligned_virtual_and_physical_addresses_are_refused() {
    let mut m = Machine::new(64);
    let page = m.frame_at();
    assert_eq!(
        m.table.map(0x1001, page, Flags::PRESENT, &mut m.frames),
        Err(MapError::InvalidAddress)
    );
    let odd = Frame::from_addr(PHYS_BASE + 0x800);
    assert_eq!(
        m.table.map(0x1000, odd, Flags::PRESENT, &mut m.frames),
        Err(MapError::UnalignedFrame)
    );
    assert!(m.table.translate(0x1000).is_none());
}

#[test]
fn out_of_memory_leaves_no_half_built_mapping() {
    // Root plus one frame: enough for the root, not enough for a full walk.
    let mut m = Machine::new(2);
    let page = m.frame_at();
    let result = m.table.map(0x1000, page, Flags::PRESENT, &mut m.frames);
    assert_eq!(result, Err(MapError::OutOfMemory));
    assert!(m.table.translate(0x1000).is_none());
}

#[test]
fn entries_in_memory_match_the_mapping() {
    let mut m = Machine::new(64);
    let page = m.frame_at();
    // 0x40_0000 is 4 MiB, so its indices are [0, 0, 2, 0].
    m.table
        .map(
            0x40_0000,
            page,
            Flags::PRESENT | Flags::WRITABLE,
            &mut m.frames,
        )
        .unwrap();

    let pml4_entry = m.entry(m.root, 0);
    assert_eq!(pml4_entry & 1, 1, "PML4 entry must be present");
    assert_eq!(pml4_entry & 4, 4, "intermediate entries carry USER");

    let pdpt = Frame::from_addr((pml4_entry & 0x000f_ffff_ffff_f000) as usize);
    let pdpt_entry = m.entry(pdpt, 0);
    assert_eq!(pdpt_entry & 1, 1, "PDPT entry must be present");
    let pd = Frame::from_addr((pdpt_entry & 0x000f_ffff_ffff_f000) as usize);
    let pd_entry = m.entry(pd, 2);
    assert_eq!(pd_entry & 1, 1, "PD entry must be present");
    let pt = Frame::from_addr((pd_entry & 0x000f_ffff_ffff_f000) as usize);
    let leaf = m.entry(pt, 0);

    assert_eq!((leaf & 0x000f_ffff_ffff_f000) as usize, page.addr());
    assert_eq!(leaf & 1, 1);
    assert_eq!(leaf & 2, 2, "WRITABLE reaches the leaf");
    assert_eq!(leaf & 4, 0, "a kernel leaf must not be user-accessible");
}
