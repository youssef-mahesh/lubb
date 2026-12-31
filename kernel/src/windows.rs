//! Windows: a surface a program draws into, and the desktop puts on the screen.
//!
//! The screen is one capability with one owner - the desktop - and a second
//! program that wants to draw cannot have it. What it gets instead is a
//! surface: frames of its own, mapped into its own space at an address the
//! kernel picks, and the same frames the desktop can map read-only and put
//! wherever it likes on screen. Nothing about the pixels crosses a syscall;
//! only the fact that they changed, which is the difference between a window
//! and a copy of one.
//!
//! This is deliberately not a window system: one surface per program, a fixed
//! size, no input, no stacking, no titles. A compositor needs two things from
//! below it and this is both of them - memory both sides can see, and a way to
//! say a frame is ready.

use crate::memory;

/// How many windows can exist at once. A browser opens a tab per page and a
/// file picker on top of that, so four is the first number that is not one.
pub const MAX_WINDOWS: usize = 4;
pub const WIDTH: usize = 320;
pub const HEIGHT: usize = 200;
pub const BYTES: usize = WIDTH * HEIGHT * 4;
/// 320 x 200 at four bytes a pixel is 256,000 bytes: 62 and a half pages, so
/// the surface is a run of 64 frames and the last page and a half is slack.
pub const PAGES: usize = (BYTES + 4095) / 4096;
const SURFACE_PAGES: usize = 64;
/// Where a surface is mapped into a program's space. The kernel chooses it and
/// returns it, so a program never names an address the kernel has to trust.
///
/// 0x68000000 is chosen against the loader's map: the arena ends at 0x62000000
/// and the machine page sits at 0x70000000, and the first version of this
/// constant was 0x70000000 - which mapped the client's pixels over the desktop's
/// own counters, so the desktop read 0x5a5a5a5a where its frame time should have
/// been. A window at an address something else already uses is not a window.
pub const AT: usize = 0x0000_0000_6800_0000;

#[derive(Clone, Copy)]
struct Window {
    physical: usize,
    owner: u64,
    used: bool,
    /// How many frames the program has presented. A counter, not a flag: a
    /// compositor that only knows "ready" cannot tell one frame from the next.
    frames: u32,
}

const EMPTY: Window = Window {
    physical: 0,
    owner: 0,
    used: false,
    frames: 0,
};

static mut WINDOWS: [Window; MAX_WINDOWS] = [EMPTY; MAX_WINDOWS];

fn table() -> &'static mut [Window; MAX_WINDOWS] {
    // SAFETY: one core, and this module is the only writer of the table.
    unsafe { &mut *core::ptr::addr_of_mut!(WINDOWS) }
}

/// Creates a window for the caller and returns its handle. The surface starts
/// black: a program that maps it and draws nothing shows a window rather than
/// whatever those frames held before.
pub fn create(owner: u64) -> i64 {
    for (index, window) in table().iter_mut().enumerate() {
        if window.used {
            continue;
        }
        let physical = match memory::user_frames_contiguous(SURFACE_PAGES) {
            Ok(physical) => physical,
            Err(_) => return crate::files::ENOSPC,
        };
        *window = Window {
            physical,
            owner,
            used: true,
            frames: 0,
        };
        return index as i64;
    }
    crate::files::ENOSPC
}

/// Maps a window's surface into the space the machine is on and returns where.
/// The program that owns it maps it writable; the desktop composites it
/// read-only, which is the whole of the boundary between them: one can change
/// the pixels, the other can only look.
pub fn attach(index: usize, writable: bool) -> i64 {
    let window = match table().get(index) {
        Some(window) if window.used => *window,
        _ => return crate::files::EBADF,
    };
    for page in 0..SURFACE_PAGES {
        if memory::map_user_page_quiet(
            AT + page * 4096,
            window.physical + page * 4096,
            writable,
            false,
        )
        .is_err()
        {
            return crate::files::EINVAL;
        }
    }
    memory::flush_translations();
    AT as i64
}

/// Says a frame is ready. A compositor that drew every window every frame would
/// not need this; one that redraws what changed does.
pub fn present(index: usize) -> i64 {
    match table().get_mut(index) {
        Some(window) if window.used => {
            window.frames = window.frames.wrapping_add(1);
            0
        }
        _ => crate::files::EBADF,
    }
}

/// Gives a window back: its slot, and the surface goes with it.
///
/// The frames are not handed back to the allocator yet - there is no way to take
/// back a contiguous run - so this frees the slot and not the memory. It is
/// still the difference between a boot that can make four surfaces and a boot
/// that can make four per check.
pub fn release(index: usize) -> i64 {
    match table().get_mut(index) {
        Some(window) if window.used => {
            *window = EMPTY;
            0
        }
        _ => crate::files::EBADF,
    }
}

/// Who made a window.
///
/// Provenance: the check that a surface's owner is the process that asked for it
/// and never a number passed in needs to read it back, and nothing else does.
pub fn owner(index: usize) -> u64 {
    match table().get(index) {
        Some(window) if window.used => window.owner,
        _ => u64::MAX,
    }
}

/// How many windows exist, which is what a compositor loops over.
pub fn count() -> usize {
    table().iter().filter(|window| window.used).count()
}

/// The facts a compositor needs about one window: where its pixels are, how
/// big they are, and whether anything has been drawn yet.
pub fn info(index: usize) -> Option<(usize, usize, usize, u32)> {
    match table().get(index) {
        Some(window) if window.used => {
            Some((window.physical, WIDTH, HEIGHT, window.frames))
        }
        _ => None,
    }
}
