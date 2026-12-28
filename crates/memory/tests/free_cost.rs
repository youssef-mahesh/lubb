//! What the allocator's two hot paths cost on the host.
//!
//! Prints nanoseconds per call rather than asserting a time: this is an
//! instrument, and the number it prints is the point. Run it with
//! `--nocapture` to read the figures.

use lubb_memory::frame::{FrameAllocator, MemoryRegion};
use lubb_memory::PAGE_SIZE;
use std::hint::black_box;
use std::time::Instant;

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

const FRAMES: usize = 1_024;

#[test]
fn alloc_and_free_cost() {
    let arena = Arena::new(FRAMES + 8);
    let mut allocator = setup(&arena, &[arena.usable()]);

    // Small on purpose: the debug build's free walks the whole free list, so a
    // large pool turns this instrument into a quadratic test. The release
    // figure this prints is the guard's cost with the pages still warm, and
    // `guard_scan_cost` measures the scan on its own.
    let mut frames: Vec<lubb_memory::frame::Frame> =
        vec![lubb_memory::frame::Frame::from_addr(0); FRAMES];
    let start = Instant::now();
    for slot in frames.iter_mut() {
        *slot = black_box(allocator.alloc()).expect("frame");
    }
    let alloc_ns = start.elapsed().as_nanos() as f64 / FRAMES as f64;

    let start = Instant::now();
    for frame in frames {
        // SAFETY: each came from this allocator and is freed once.
        unsafe { allocator.free(black_box(frame)) };
    }
    let free_ns = start.elapsed().as_nanos() as f64 / FRAMES as f64;

    assert_eq!(allocator.stats().used, 0);
    println!("alloc {alloc_ns:.1} ns/frame, free {free_ns:.1} ns/frame over {FRAMES} frames");
}

/// What the release guard's own scan costs, on its own: sixteen compares over
/// the ring, once per call, with no page traffic in the way.
#[test]
fn guard_scan_cost() {
    const CALLS: usize = 100_000;
    let recent = [0x1000usize, 0x2000, 0x3000, 0x4000, 0x5000, 0x6000, 0x7000, 0x8000,
                  0x9000, 0xa000, 0xb000, 0xc000, 0xd000, 0xe000, 0xf000, 0x1_0000];
    let start = Instant::now();
    let mut hits = 0usize;
    for call in 0..CALLS {
        let addr = black_box(0x2_0000 + call);
        let mut index = 0;
        while index < 16 {
            if black_box(recent[index]) == addr {
                hits += 1;
            }
            index += 1;
        }
    }
    let ns = start.elapsed().as_nanos() as f64 / CALLS as f64;

    let start = Instant::now();
    let mut any_hits = 0usize;
    for call in 0..CALLS {
        let addr = black_box(0x2_0000 + call);
        if black_box(&recent[..]).iter().any(|&held| held != 0 && held == addr) {
            any_hits += 1;
        }
    }
    let any_ns = start.elapsed().as_nanos() as f64 / CALLS as f64;
    println!("guard scan {ns:.2} ns/free loop, {any_ns:.2} ns/free slice (hits {hits} {any_hits})");
}
