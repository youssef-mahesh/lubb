//! The kernel's heap.
//!
//! One contiguous run of frames, claimed once at startup, handed out by bumping
//! a cursor. There is no free: every buffer the desktop draws into is allocated
//! once and lives until the machine stops, so a free list would be machinery
//! nothing calls.
//!
//! The run is zeroed when it is claimed. A buffer that reads before it writes
//! then sees the same zeros a static array would have given it, which keeps a
//! latent bug from turning into different pixels.

use crate::boot::Handover;
use memory::PAGE_SIZE;

/// A run of frames the kernel owns, handed out in order.
pub struct Heap {
    base: usize,
    len: usize,
    /// The cursor is a `Cell` so the heap can hand out a slice without a
    /// `&mut` borrow of the whole run: a `&mut` that outlives the call is a
    /// promise that nothing else reaches the run, and the slices do.
    used: core::cell::Cell<usize>,
}

impl Heap {
    /// Claims enough contiguous frames for `bytes` and zeroes them.
    pub fn claim(handover: &Handover, bytes: usize) -> Result<Heap, &'static str> {
        let offset = handover.direct_map_base as usize;
        let frames = (bytes + PAGE_SIZE - 1) / PAGE_SIZE;
        let mut lowest = crate::memory::alloc_frame()?;
        let mut highest = lowest;
        let mut count = 1;
        while count < frames {
            let frame = crate::memory::alloc_frame()?;
            if frame + PAGE_SIZE == lowest {
                lowest = frame;
            } else if frame == highest + PAGE_SIZE {
                highest = frame;
            } else {
                return Err("heap: the frame allocator handed out a gap");
            }
            count += 1;
        }
        let len = frames * PAGE_SIZE;
        let base = offset + lowest;
        // SAFETY: the frames came from the allocator, the direct map reaches
        // them, and nothing else refers to them.
        unsafe { ::core::ptr::write_bytes(base as *mut u8, 0, len) };
        Ok(Heap {
            base,
            len,
            used: core::cell::Cell::new(0),
        })
    }

    /// Takes `len` bytes, aligned to `align`.
    pub fn bytes(&self, len: usize, align: usize) -> Option<&'static mut [u8]> {
        let used = self.used.get();
        let start = (used + align - 1) & !(align - 1);
        let end = start.checked_add(len)?;
        if end > self.len {
            return None;
        }
        self.used.set(end);
        // SAFETY: the range lies inside the claimed run, which belongs to the
        // kernel for the rest of the boot and is never handed out twice.
        Some(unsafe { ::core::slice::from_raw_parts_mut((self.base + start) as *mut u8, len) })
    }

    /// Takes `len` words, four-byte aligned.
    pub fn words(&self, len: usize) -> Option<&'static mut [u32]> {
        let bytes = self.bytes(len.checked_mul(4)?, 4)?;
        // SAFETY: `bytes` is four-byte aligned and a multiple of four long.
        Some(unsafe { ::core::slice::from_raw_parts_mut(bytes.as_mut_ptr() as *mut u32, len) })
    }

    pub fn used_bytes(&self) -> usize {
        self.used.get()
    }

    pub fn len_bytes(&self) -> usize {
        self.len
    }
}

/// The heap is an arena like any other: the two methods the buffer code asks
/// for, which the heap already had under the same names.
impl abi::arena::Arena for Heap {
    fn words(&self, len: usize) -> Option<&'static mut [u32]> {
        Heap::words(self, len)
    }

    fn bytes(&self, len: usize, align: usize) -> Option<&'static mut [u8]> {
        Heap::bytes(self, len, align)
    }
}
