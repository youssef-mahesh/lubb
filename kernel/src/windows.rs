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
//! This is deliberately not a window system: one surface per program, a size
//! the screen decides rather than the client, no input, no stacking, no titles. A compositor needs two things from
//! below it and this is both of them - memory both sides can see, and a way to
//! say a frame is ready.

use crate::memory;
use core::sync::atomic::{AtomicUsize, Ordering};

/// How many windows can exist at once. A browser opens a tab per page and a
/// file picker on top of that, so four is the first number that is not one.
pub const MAX_WINDOWS: usize = 4;

/// The screen the platform layer found, in pixels: zero until boot has read the
/// framebuffer the firmware handed over.
///
/// A window is sized against the screen it will be shown on, so its size is a
/// fact about this machine and not a number chosen when this file was written.
/// The first version of this module had `WIDTH = 320` and `HEIGHT = 200` here,
/// and both sides of the surface - the program drawing into it and the
/// compositor reading it - had their own copy of those two numbers. On any
/// screen that is not the one they were chosen on, three numbers agree with
/// each other and none of them agrees with the machine.
static SCREEN_WIDTH: AtomicUsize = AtomicUsize::new(0);
static SCREEN_HEIGHT: AtomicUsize = AtomicUsize::new(0);

/// The smallest surface worth giving a program: the size every frame of this
/// project so far was drawn at, and below which a window has no room for a
/// line of text and a margin.
pub const MIN_WIDTH: usize = 320;
pub const MIN_HEIGHT: usize = 200;
/// The largest: a window is a window, not a screen. Above this the compositor
/// is being asked to move four megabytes of pixels per frame per window, and a
/// client that wants the whole screen wants the screen capability instead.
pub const MAX_WIDTH: usize = 1280;
pub const MAX_HEIGHT: usize = 800;

/// Where a surface is mapped into a program's space. The kernel chooses it and
/// returns it, so a program never names an address the kernel has to trust.
///
/// 0x68000000 is chosen against the loader's map: the arena ends at 0x62000000
/// and the machine page sits at 0x70000000, and the first version of this
/// constant was 0x70000000 - which mapped the client's pixels over the desktop's
/// own counters, so the desktop read 0x5a5a5a5a where its frame time should have
/// been. A window at an address something else already uses is not a window.
///
/// The largest surface this allows is 1280 x 800 x 4 = 4,096,000 bytes, which
/// ends at 0x683E8000: still 0x178000 short of the machine page.
pub const AT: usize = 0x0000_0000_6800_0000;

/// Tells this module how big the screen is, once, before any program asks for a
/// window. Called from the platform layer with the numbers the bootloader
/// reported, so nothing here guesses.
pub fn set_screen(width: usize, height: usize) {
    SCREEN_WIDTH.store(width, Ordering::Relaxed);
    SCREEN_HEIGHT.store(height, Ordering::Relaxed);
    let mut line = abi::fmt::Buf::new();
    line.push_str("windows: the screen is ")
        .push_u64(width as u64)
        .push_str("x")
        .push_u64(height as u64);
    match geometry() {
        Some((surface_width, surface_height)) => {
            line.push_str(", so a window surface is ")
                .push_u64(surface_width as u64)
                .push_str("x")
                .push_u64(surface_height as u64)
                .push_str(" (")
                .push_u64(pages(surface_width, surface_height) as u64)
                .push_str(" frames), ");
        }
        None => {
            line.push_str(", which is too small to hold a window, ");
        }
    }
    line.push_str("worked out from the screen rather than chosen
");
    crate::boot::debug_print(line.as_str());
}

/// How big a window is on this screen.
///
/// Half the screen each way - a quarter of the area, so a compositor can put
/// two side by side and two stacked - kept between the smallest useful surface
/// and the largest, rounded down to four pixels a row so a row is a whole
/// number of pixels, and never larger than the screen itself: on a screen
/// smaller than the smallest useful surface, the whole screen is the only
/// window that fits, and a window that does not fit is a write past the
/// framebuffer.
///
/// `None` when no screen has been found yet: a size picked without one is the
/// guess this function exists to remove.
pub fn geometry() -> Option<(usize, usize)> {
    let screen_width = SCREEN_WIDTH.load(Ordering::Relaxed);
    let screen_height = SCREEN_HEIGHT.load(Ordering::Relaxed);
    if screen_width < 4 || screen_height < 1 {
        return None;
    }
    let width = (screen_width / 2).clamp(MIN_WIDTH, MAX_WIDTH).min(screen_width) & !3;
    let height = (screen_height / 2).clamp(MIN_HEIGHT, MAX_HEIGHT).min(screen_height);
    if width < 4 || height < 1 {
        return None;
    }
    Some((width, height))
}

/// The frames a surface of this size needs, which is a function of the size and
/// no longer a constant: 320x200 is 63 pages, 1280x800 is 1000.
pub fn pages(width: usize, height: usize) -> usize {
    (width * height * 4 + 4095) / 4096
}

#[derive(Clone, Copy)]
struct Window {
    physical: usize,
    owner: u64,
    used: bool,
    /// How many frames the program has presented. A counter, not a flag: a
    /// compositor that only knows "ready" cannot tell one frame from the next.
    frames: u32,
    /// The size this window was given on this screen, in pixels, and the frames
    /// its surface occupies. Held per window rather than read from a constant:
    /// a window made on one screen and a window made on another have different
    /// sizes, and `info` has to answer with the size that is actually mapped.
    width: usize,
    height: usize,
    pages: usize,
}

const EMPTY: Window = Window {
    physical: 0,
    owner: 0,
    used: false,
    frames: 0,
    width: 0,
    height: 0,
    pages: 0,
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
    let (width, height) = match geometry() {
        Some(size) => size,
        None => {
            // No screen, so no size: refuse rather than hand out a surface
            // chosen for a different machine.
            crate::memory::print_line("windows: no screen found, so a window has no size ", 0, "");
            return crate::files::ENOSPC;
        }
    };
    let pages = pages(width, height);
    for (index, window) in table().iter_mut().enumerate() {
        if window.used {
            continue;
        }
        let physical = match memory::user_frames_contiguous(pages) {
            Ok(physical) => physical,
            Err(_) => return crate::files::ENOSPC,
        };
        *window = Window {
            physical,
            owner,
            used: true,
            frames: 0,
            width,
            height,
            pages,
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
    for page in 0..window.pages {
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
            Some((window.physical, window.width, window.height, window.frames))
        }
        _ => None,
    }
}
