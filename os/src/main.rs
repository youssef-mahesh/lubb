//! The operating system: the composition root.
//!
//! The kernel does the machine; the desktop does the picture. This crate owns
//! the frame loop that joins them: it takes the Limine handover and the
//! services from the kernel, builds the desktop and its glass panels, polls
//! input, steps the animations, repaints exactly the damaged regions at a fixed
//! 60 frames a second, and writes what it measured back onto the screen.
//!
//! The interesting number is the last one: milliseconds from the machine
//! powering on to the first frame, and milliseconds of work per frame after it.

#![no_std]
#![no_main]

// Everything below the desktop comes from the kernel library. This crate is the
// composition root: it is the only place that knows both that a kernel exists
// and that a desktop exists, which is what lets the kernel itself be built and
// tested without either.
use kernel::arch::{clock, power};
use kernel::boot;
use kernel::fault;
use kernel::core::services;
use kernel::drivers::{framebuffer, keyboard, ps2};

use gfx::blend::Color;
use desktop::compositor::{Compositor, Cursor, Damage};
use desktop::{Desktop, Layout};
use glass::glass as glass_kit;
use glass::glass::{Glass, GlassBuffers};
use glass::refraction::Bevel;
use abi::service::InputService;
use abi::surface::{Rect, Surface};
use tokens::tokens::color;

/// The four zones at the design size. The buffers are sized from these, so
/// they are constants rather than something computed at boot; the layout the
/// desktop actually uses is checked against them before anything is drawn.
const RAIL_RECT: Rect = desktop::DESIGN_RAIL;
const MAIN_RECT: Rect = desktop::DESIGN_MAIN;
const RIGHT_RECT: Rect = desktop::DESIGN_RIGHT;
const BAR_RECT: Rect = desktop::DESIGN_BAR;

const SCREEN_WIDTH: usize = Layout::DESIGN_WIDTH as usize;
const SCREEN_HEIGHT: usize = Layout::DESIGN_HEIGHT as usize;

// ---------------------------------------------------------------------------
// The buffers. Everything the renderer needs is static: there is no allocator.
// ---------------------------------------------------------------------------

const fn backdrop_pixels(rect: Rect) -> usize {
    let (width, height) = glass_kit::backdrop_size(rect.w, rect.h);
    width * height
}

const fn blur_pixels(rect: Rect) -> usize {
    let (width, height) = glass_kit::blur_size(rect.w, rect.h);
    width * height
}

const fn layer_pixels(rect: Rect) -> usize {
    let (width, height) = glass_kit::layer_size(rect.w, rect.h);
    width * height
}

const fn shadow_pixels(rect: Rect) -> usize {
    let (width, height) = glass_kit::shadow_size(rect.w, rect.h);
    width * height
}

/// Everything the renderer draws into, claimed from the kernel's heap once at
/// startup and owned from then on. The only global mutable pointer left in the
/// system is the fault screen's framebuffer, which the handler needs before it
/// has any context; the README says why that one stays.
struct Buffers {
    backplate: &'static mut [u32],
    canvas: Canvas,
    windows: [WindowBuffers; WINDOW_COUNT],
    panels: [GlassBuffers; 4],
}

/// One window's memory: the canvas it draws itself into, the frame under it at
/// a quarter scale, the sharp frame around its edge for the bevel, and the
/// shadow it casts. The shadow leaves this struct the first time the window is
/// placed - the compositor owns it from then on - so it is an `Option` here and
/// `None` after the window is on screen.
struct WindowBuffers {
    canvas: Canvas,
    shadow: Option<&'static mut [u8]>,
    /// The shadow's mask at full resolution, a byte a pixel: the bilinear
    /// sample paid once when the window is placed instead of once per damaged
    /// region per frame.
    shadow_alpha: Option<&'static mut [u8]>,
    /// The frame under the window, downsampled by four and blurred. A window
    /// samples what is behind it, and what is behind it is the composited
    /// frame, so this is a copy of that frame taken before the window is
    /// painted - the window is not in its own backdrop.
    backdrop: &'static mut [u32],
    /// The window's bevel band samples the sharp frame outside its own edge, so
    /// it needs the frame at full resolution with the same margin a panel's
    /// backdrop has.
    band: &'static mut [u32],
}

/// A window's canvas: the pixels it draws itself into, and the size it was made
/// at.
///
/// Handed out as a value rather than a bare pointer on purpose. One function
/// knows how a canvas is made, so the day a window's canvas has to be memory
/// another process can map, this is the only place that changes - and not three
/// places that each spelled out an allocation.
struct Canvas {
    words: &'static mut [u32],
    width: usize,
    height: usize,
}

fn make_canvas(
    heap: &mut kernel::heap::Heap,
    width: usize,
    height: usize,
) -> Result<Canvas, &'static str> {
    let words = heap
        .words(width * height)
        .ok_or("buffers: the heap ran out")?;
    Ok(Canvas {
        words,
        width,
        height,
    })
}

/// The windows that sit over the desktop. Where they start is the desktop's
/// decision, not this file's: the rectangles come from one place so a buffer
/// and the window it holds cannot disagree about how big it is.
const WINDOW_COUNT: usize = desktop::WINDOW_COUNT;
const WINDOW_W: [usize; WINDOW_COUNT] = [
    desktop::WINDOW_START[0].w as usize,
    desktop::WINDOW_START[1].w as usize,
];
const WINDOW_H: [usize; WINDOW_COUNT] = [
    desktop::WINDOW_START[0].h as usize,
    desktop::WINDOW_START[1].h as usize,
];
const WINDOW_RECTS: [Rect; WINDOW_COUNT] = desktop::WINDOW_START;
const WINDOW_RADIUS: i32 = 26;

const fn panel_words(rect: Rect) -> usize {
    // The blurred result at a byte a channel, and the two linear-light working
    // surfaces at two bytes a channel, which is four words a pixel each.
    blur_pixels(rect) * 5 + backdrop_pixels(rect) + layer_pixels(rect)
}

const fn panel_shadow(rect: Rect) -> usize {
    shadow_pixels(rect)
}

/// Exactly what `buffers` asks for, so a short heap is caught at claim time
/// rather than half-way through the first frame.
/// How much smaller than the window the backdrop is kept: four to one, the same
/// downsample the panels use, so a blur radius means the same thing on both.
const WINDOW_DOWN: usize = 4;
const WINDOW_SMALL_W: [usize; WINDOW_COUNT] = [
    WINDOW_W[0] / WINDOW_DOWN,
    WINDOW_W[1] / WINDOW_DOWN,
];
const WINDOW_SMALL_H: [usize; WINDOW_COUNT] = [
    WINDOW_H[0] / WINDOW_DOWN,
    WINDOW_H[1] / WINDOW_DOWN,
];

/// The window's bevel band: the window plus the backdrop margin on every side,
/// at full resolution.
const WINDOW_MARGIN: usize = 22;
const WINDOW_BAND_W: [usize; WINDOW_COUNT] = [
    WINDOW_W[0] + 2 * WINDOW_MARGIN,
    WINDOW_W[1] + 2 * WINDOW_MARGIN,
];
const WINDOW_BAND_H: [usize; WINDOW_COUNT] = [
    WINDOW_H[0] + 2 * WINDOW_MARGIN,
    WINDOW_H[1] + 2 * WINDOW_MARGIN,
];

const fn heap_bytes() -> usize {
    let mut window_words = 0;
    let mut index = 0;
    while index < WINDOW_COUNT {
        window_words += WINDOW_W[index] * WINDOW_H[index]
            + WINDOW_SMALL_W[index] * WINDOW_SMALL_H[index]
            + WINDOW_BAND_W[index] * WINDOW_BAND_H[index];
        index += 1;
    }
    let words = SCREEN_WIDTH * SCREEN_HEIGHT * 2
        + window_words
        + panel_words(RAIL_RECT)
        + panel_words(MAIN_RECT)
        + panel_words(RIGHT_RECT)
        + panel_words(BAR_RECT);
    let shadow = panel_shadow(RAIL_RECT)
        + panel_shadow(MAIN_RECT)
        + panel_shadow(RIGHT_RECT)
        + panel_shadow(BAR_RECT)
        + shadow_pixels(WINDOW_RECTS[0]) * 17
        + shadow_pixels(WINDOW_RECTS[1]) * 17;
    // Words are handed out eight-byte aligned, so an odd count costs one more
    // word than it says. The claim has to round the same way or the check below
    // fires on a rect whose word count happens to be odd.
    let words = (words + 1) / 2 * 2;
    // And the byte slices are handed out eight-byte aligned as well, so the
    // whole claim rounds up once more.
    let bytes = words * 4 + shadow;
    // Every slice is handed out eight-byte aligned, so the running total can
    // sit up to seven bytes above the sum of the sizes, once per slice. A few
    // slices of slack keeps the claim above the buffers without the check
    // becoming a tautology.
    (bytes + 7) / 8 * 8 + 32
}

fn panel(heap: &mut kernel::heap::Heap, rect: Rect) -> Result<GlassBuffers, &'static str> {
    let short = "buffers: the heap ran out";
    Ok(GlassBuffers {
        blur: heap.words(blur_pixels(rect)).ok_or(short)?,
        wide_a: heap.words(blur_pixels(rect) * 2).ok_or(short)?,
        wide_b: heap.words(blur_pixels(rect) * 2).ok_or(short)?,
        backdrop: heap.words(backdrop_pixels(rect)).ok_or(short)?,
        layer: heap.words(layer_pixels(rect)).ok_or(short)?,
        shadow: heap.bytes(panel_shadow(rect), 1).ok_or(short)?,
    })
}

fn buffers(heap: &mut kernel::heap::Heap) -> Result<Buffers, &'static str> {
    let short = "buffers: the heap ran out";
    let backplate = heap.words(SCREEN_WIDTH * SCREEN_HEIGHT).ok_or(short)?;
    let canvas = make_canvas(heap, SCREEN_WIDTH, SCREEN_HEIGHT)?;
    let mut windows = [
        WindowBuffers {
            canvas: make_canvas(heap, 1, 1)?,
            shadow: None,
            shadow_alpha: None,
            backdrop: &mut [],
            band: &mut [],
        },
        WindowBuffers {
            canvas: make_canvas(heap, 1, 1)?,
            shadow: None,
            shadow_alpha: None,
            backdrop: &mut [],
            band: &mut [],
        },
    ];
    let mut index = 0;
    while index < WINDOW_COUNT {
        windows[index] = WindowBuffers {
            canvas: make_canvas(heap, WINDOW_W[index], WINDOW_H[index])?,
            shadow: Some(
                heap.bytes(shadow_pixels(WINDOW_RECTS[index]), 1)
                    .ok_or(short)?,
            ),
            shadow_alpha: Some(
                heap.bytes(shadow_pixels(WINDOW_RECTS[index]) * 16, 1)
                    .ok_or(short)?,
            ),
            backdrop: heap
                .words(WINDOW_SMALL_W[index] * WINDOW_SMALL_H[index])
                .ok_or(short)?,
            band: heap
                .words(WINDOW_BAND_W[index] * WINDOW_BAND_H[index])
                .ok_or(short)?,
        };
        index += 1;
    }
    let panels = [
        panel(heap, RAIL_RECT)?,
        panel(heap, MAIN_RECT)?,
        panel(heap, RIGHT_RECT)?,
        panel(heap, BAR_RECT)?,
    ];
    Ok(Buffers {
        backplate,
        canvas,
        windows,
        panels,
    })
}

/// Appends bytes to the little program the kernel builds in memory.
fn emit(prefix: &[u8], bytes: &[u8], code: &mut [u8; 4096], at: &mut usize) {
    code[*at..*at + prefix.len()].copy_from_slice(prefix);
    *at += prefix.len();
    code[*at..*at + bytes.len()].copy_from_slice(bytes);
    *at += bytes.len();
}

/// One syscall in the stub: number, pointer and length, the call, then the
/// result left where the kernel can read it.
fn syscall_call(number: u32, pointer: u64, len: u64, slot: u64, code: &mut [u8; 4096], at: &mut usize) {
    emit(&[0x48, 0xC7, 0xC0], &number.to_le_bytes(), code, at);
    emit(&[0x48, 0xBF], &pointer.to_le_bytes(), code, at);
    emit(&[0x48, 0xC7, 0xC6], &(len as u32).to_le_bytes(), code, at);
    emit(&[0x0F, 0x05], &[], code, at);
    emit(&[0x48, 0xA3], &slot.to_le_bytes(), code, at);
}

fn make_glass(rect: Rect, buffers: GlassBuffers, format: abi::surface::PixelFormat) -> Glass {
    Glass::new(format, buffers, rect)
}


/// Builds one window's frame: the frame under it, the glass, the shadow, and
/// the place it takes in the stack.
///
/// `behind` is the frame the window's glass samples. At boot that is the screen,
/// because the desktop has just been blitted to it; afterwards it is the
/// desktop's own canvas, because the screen at a window's rectangle is the
/// window, and a window that samples the screen samples itself.
fn build_window(
    index: usize,
    buffers: &mut WindowBuffers,
    desktop: &Desktop,
    behind: &Surface,
    format: abi::surface::PixelFormat,
    compositor: &mut Compositor,
    slot: usize,
    add: bool,
) -> Option<usize> {
    let rect = desktop.window_rect(index);
    let width = WINDOW_W[index];
    let height = WINDOW_H[index];
    // The shadow leaves this struct the first time the window is placed; the
    // compositor owns it from then on and rebuilds it whenever the window
    // moves. Taking it before the canvas is borrowed keeps the two borrows
    // apart.
    let shadow_buffer = if add { buffers.shadow.take() } else { None };
    let alpha_buffer = if add { buffers.shadow_alpha.take() } else { None };
    let surface = unsafe {
        Surface::from_buffer(
            buffers.canvas.words.as_mut_ptr(),
            width,
            height,
            format,
        )
    };
    // A window over a panel is glass on glass, which G6 forbids, so the
    // resolver answers with a raised fill and says why.
    let surroundings = kit::material::Surroundings {
        reduce_transparency: false,
        panels: &[MAIN_RECT],
        glass_count: 4,
        repetitive_in_column: 0,
        has_backdrop: true,
    };
    let budget = kit::material::Budget { last_two_ms: [0, 0] };
    let (realisation, reason) = kit::material::resolve(
        kit::material::Request::Glass,
        kit::material::Role::Window,
        rect,
        kit::material::State::Resting,
        budget,
        &surroundings,
    );
    let (elevation, whiten) = match realisation {
        kit::material::Realisation::SurfaceAbove { lift, whiten } => {
            (lift as f32 / 100.0, whiten as f32 / 100.0)
        }
        _ => (1.0, 0.0),
    };
    {
        let mut line = gfx::fmt::Buf::new();
        line.push_str("window ")
            .push_u64(index as u64)
            .push_str(": ")
            .push_str(match reason {
                kit::material::Reason::GlassOnGlass => "GlassOnGlass",
                kit::material::Reason::AsRequested => "AsRequested",
                kit::material::Reason::NoBackdrop => "NoBackdrop",
                kit::material::Reason::ReduceTransparency => "ReduceTransparency",
                kit::material::Reason::TooSmall => "TooSmall",
                kit::material::Reason::OverCount => "OverCount",
                kit::material::Reason::FrameBudget => "FrameBudget",
                kit::material::Reason::RepetitiveContent => "RepetitiveContent",
                kit::material::Reason::NotASurface => "NotASurface",
            })
            .push_str(", a surface above the stack\n");
        boot::debug_print(line.as_str());
    }
    // The backdrop the face derives from: the frame under this rect,
    // downsampled and blurred.
    let backdrop = unsafe {
        Surface::from_buffer(
            buffers.backdrop.as_mut_ptr(),
            WINDOW_SMALL_W[index],
            WINDOW_SMALL_H[index],
            format,
        )
    };
    compositor.window_backdrop(slot, behind, rect, &backdrop);
    // The band's backdrop: the sharp frame under the window, with the margin
    // the refraction reaches into. Its origin is the window's, so a sample at
    // the window's own coordinates lands where it should.
    let raw = unsafe {
        Surface::from_buffer(
            buffers.band.as_mut_ptr(),
            WINDOW_BAND_W[index],
            WINDOW_BAND_H[index],
            format,
        )
    };
    raw.copy_rect(
        Rect::new(
            0,
            0,
            WINDOW_BAND_W[index] as i32,
            WINDOW_BAND_H[index] as i32,
        ),
        behind,
        Rect::new(
            rect.x - WINDOW_MARGIN as i32,
            rect.y - WINDOW_MARGIN as i32,
            WINDOW_BAND_W[index] as i32,
            WINDOW_BAND_H[index] as i32,
        ),
    );
    // The band is the sharp frame, so the windows under this one have to be in
    // it as well: the bevel bends what is actually behind the edge.
    compositor.stamp_below(
        slot,
        &raw,
        (rect.x - WINDOW_MARGIN as i32, rect.y - WINDOW_MARGIN as i32),
    );
    let band = raw.with_origin(-(WINDOW_MARGIN as i32), -(WINDOW_MARGIN as i32));

    // What this window says about itself. The two differ only here.
    let mut size_text = gfx::fmt::Buf::new();
    size_text
        .push_u64(width as u64)
        .push_str(" x ")
        .push_u64(height as u64);
    let mut origin_text = gfx::fmt::Buf::new();
    origin_text
        .push_u64(rect.x as u64)
        .push_str(", ")
        .push_u64(rect.y as u64);
    let mut order_text = gfx::fmt::Buf::new();
    let position = desktop
        .window_order()
        .iter()
        .position(|&w| w == index)
        .unwrap_or(0);
    order_text
        .push_u64((position + 1) as u64)
        .push_str(" of ")
        .push_u64(WINDOW_COUNT as u64);
    let label = if index == 0 {
        desktop::WindowLabel {
            title: "Ghimd",
            subtitle: "a window, drawn into its own canvas",
            rows: [
                ("size", size_text.as_str()),
                ("origin", origin_text.as_str()),
                ("z-order", order_text.as_str()),
                ("canvas", "its own"),
            ],
        }
    } else {
        desktop::WindowLabel {
            title: "Lubb",
            subtitle: "the kernel under this desktop",
            rows: [
                ("version", "0.1.0-preview"),
                ("arch", "x86-64"),
                ("mode", "TCG, no KVM"),
                ("canvas", "its own"),
            ],
        }
    };

    desktop::paint_window(
        &surface,
        Rect::new(0, 0, width as i32, height as i32),
        WINDOW_RADIUS,
        &backdrop,
        (0, 0),
        elevation,
        whiten,
        desktop.window_lift(index),
        desktop.scene_light(),
        Some((&band, desktop.panel_tint(1))),
        &label,
    );

    if add {
        let (shadow_width, shadow_height) =
            glass_kit::shadow_size(width as i32, height as i32);
        let mut shadow = glass_kit::Shadow::new(
            shadow_buffer?,
            shadow_width,
            shadow_height,
            rect,
        )
        .with_alpha(alpha_buffer?);
        shadow.build(&gfx::shape::Shape::RoundedRect {
            rect,
            radius: WINDOW_RADIUS,
        });
        compositor.add_window(rect, surface, (rect.x, rect.y), WINDOW_RADIUS, shadow)
    } else {
        compositor.place_window(slot, rect, (rect.x, rect.y));
        Some(slot)
    }
}

/// One frame of window work: the stack follows the focus, and a window whose
/// glass is stale is built again.
fn window_frame(
    windows: &mut [WindowBuffers; WINDOW_COUNT],
    desktop: &mut Desktop,
    compositor: &mut Compositor,
    slots: &mut [usize; WINDOW_COUNT],
    last_rects: &mut [Rect; WINDOW_COUNT],
    damage: &mut Damage,
    format: abi::surface::PixelFormat,
) {
    // The stack follows the focus: the focused window is the top one, and
    // everything that was above it comes down a place.
    for index in 0..WINDOW_COUNT {
        if desktop.window_focused(index) && slots[index] != WINDOW_COUNT {
            let old = slots[index];
            let now = compositor.raise(old);
            desktop::follow_raise(slots, index, old, now);
            // What is above what changed, so every window is painted again.
            for other in 0..WINDOW_COUNT {
                damage.add(
                    desktop
                        .window_rect(other)
                        .inset(-desktop::WINDOW_SHADOW_REACH),
                );
            }
        }
    }

    for index in 0..WINDOW_COUNT {
        let rect = desktop.window_rect(index);
        if desktop.window_repaint_due(index) {
            let behind = compositor.desktop_canvas();
            build_window(
                index,
                &mut windows[index],
                desktop,
                &behind,
                format,
                compositor,
                slots[index],
                false,
            );
            desktop.window_repainted(index);
            damage.add(rect.inset(-desktop::WINDOW_SHADOW_REACH));
            last_rects[index] = rect;
        } else if rect != last_rects[index] {
            // A window that is being dragged moves without its glass being
            // rebuilt: the refraction settles when the pointer lets go.
            compositor.place_window(slots[index], rect, (rect.x, rect.y));
            last_rects[index] = rect;
        }
    }
}

/// Loads one image and runs it: a fresh root, the segments where the file says
/// and with the flags the file asks for, a stack at the image's stack top, the
/// counters page, and the entry point in ring 3. The same function for every
/// program, because a loader that has one path per program is not a loader.
fn run_image(bytes: &[u8]) {
    // The second half: map the image into a space of its own and enter it.
    // Nothing here is assembled by hand - the segments, their flags and the
    // entry all come from the file.
    let image = match elf::read(bytes) {
        Ok(image) => image,
        Err(fault) => {
        kernel::memory::print_line("loader: DEFECT, the good image did not read, ", fault.code() as usize, "");
        unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    };
    let space = kernel::memory::build_kernel_space().expect("a space for the program");
    kernel::memory::switch_to_root(space);
    let mut mapped = 0usize;
    for segment in image.segments() {
        let pages = ((segment.memsz + elf::PAGE - 1) / elf::PAGE) as usize;
        for page in 0..pages {
        let frame = kernel::memory::user_frame().expect("a frame for the program");
        let start = page * elf::PAGE as usize;
        let within = segment.filesz.saturating_sub(start as u64).min(elf::PAGE) as usize;
        if within > 0 {
            let from = segment.offset as usize + start;
            kernel::memory::fill_frame(frame, &bytes[from..from + within]);
        }
        let virt = segment.vaddr as usize + start;
        if let Err(error) =
            kernel::memory::map_user_page(virt, frame, segment.writable, segment.executable)
        {
            boot::debug_print(error);
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
        mapped += 1;
        }
    }
    // The counters the desktop's panel shows, as a page the program maps
    // read-only instead of a call it makes. A call would be a scheduler
    // round trip per number per frame; a page is a load.
    let stats_frame = kernel::memory::user_frame().expect("a frame for the counters");
    let memory = kernel::memory::stats();
    let counters: [u64; 8] = [
        kernel::core::interrupts::total(),
        kernel::core::interrupts::line(kernel::core::interrupts::TIMER_VECTOR) as u64,
        kernel::core::interrupts::poll_ticks() as u64,
        kernel::core::interrupts::poll_worst() as u64,
        memory.free as u64,
        memory.used as u64,
        memory.reserved as u64,
        0,
    ];
    {
        let mut bytes = [0u8; 64];
        for (index, value) in counters.iter().enumerate() {
        bytes[index * 8..index * 8 + 8].copy_from_slice(&value.to_le_bytes());
        }
        kernel::memory::fill_frame(stats_frame, &bytes);
    }
    if let Err(error) = kernel::memory::map_user_page(0x0000_0000_7000_0000, stats_frame, false, false) {
        boot::debug_print(error);
        unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
    }
    // The program's memory: a region of its own, writable and not executable.
    // A program that needs buffers - the desktop needs six sets of them -
    // allocates them from here, which is the difference between a program that
    // was handed memory and one that asks the machine for it.
    const ARENA_BASE: usize = 0x0000_0000_6000_0000;
    const ARENA_PAGES: usize = 64;
    for page in 0..ARENA_PAGES {
        let frame = kernel::memory::user_frame().expect("a frame for the arena");
        if let Err(error) =
            kernel::memory::map_user_page_quiet(ARENA_BASE + page * elf::PAGE as usize, frame, true, false)
        {
            boot::debug_print(error);
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    }
    kernel::memory::print_line("loader: arena pages ", ARENA_PAGES, "");
    // A surface the size of the screen, and not the screen: a program that
    // paints here changes nothing anyone can see, which is what a first frame
    // from ring 3 should be.
    const SURFACE_BASE: usize = 0x0000_0000_5800_0000;
    // SAFETY: written once at boot, before any program runs.
    let run = unsafe { SURFACE_RUN };
    for page in 0..SURFACE_PAGES {
        let physical = if run != 0 {
            run + page * elf::PAGE as usize
        } else {
            kernel::memory::user_frame().expect("a frame for the surface")
        };
        if let Err(error) =
            kernel::memory::map_user_page_quiet(SURFACE_BASE + page * elf::PAGE as usize, physical, true, false)
        {
            boot::debug_print(error);
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    }
    kernel::memory::print_line("loader: surface pages ", SURFACE_PAGES, "");
    // The stack, as many pages as the image's format says it gets. One page
    // was enough for a program that prints a line and not for one that paints:
    // it overflowed into the page below and the fault said so.
    const STACK_PAGES: u64 = elf::STACK_SIZE / elf::PAGE;
    for page in 0..STACK_PAGES {
        let frame = kernel::memory::user_frame().expect("a frame for the stack");
        let virt = (image.stack_top - (page + 1) * elf::PAGE) as usize;
        if let Err(error) = kernel::memory::map_user_page_quiet(virt, frame, true, false) {
            boot::debug_print(error);
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    }
    // One flush for every page mapped above, not one per page.
    kernel::memory::flush_translations();
    kernel::memory::print_line("loader: stack pages ", STACK_PAGES as usize, "");
    // The screen itself, as device memory: the same flags the kernel's own
    // mapping carries, so a program's writes reach the display the way the
    // kernel's do. This is the object the desktop will present through.
    const SCREEN_AT: usize = 0x0000_0000_5400_0000;
    // SAFETY: the address was written once, before any program runs.
    let screen_base = unsafe { SCREEN_BASE };
    let (present, _, physical) = kernel::memory::probe(screen_base);
    if present {
        for page in 0..SURFACE_PAGES {
            if let Err(error) = kernel::memory::map_user_device_page(
                SCREEN_AT + page * elf::PAGE as usize,
                physical + page * elf::PAGE as usize,
            ) {
                boot::debug_print(error);
                unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
            }
        }
        kernel::memory::print_line("loader: the screen is mapped for the program at ", SCREEN_AT, "");
    } else {
        boot::debug_print("loader: the screen is not mapped, so a program cannot reach it\n");
    }
    // The syscall entry checks that a pointer from ring 3 names something
    // in the program's own space. That space is the image and its stack,
    // so the range registered is the whole of it, not just the image: a
    // program that could only pass pointers into its text could not write
    // a buffer it built.
    if let Err(error) = kernel::syscall::init((image.base as usize, image.stack_top as usize)) {
        boot::debug_print(error);
        unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
    }
    kernel::memory::print_line("loader: mapped pages ", mapped, "");
    kernel::memory::print_line("loader: its space is root ", space, "");
    boot::debug_print("loader: about to enter the image, in ring 3\n");
    // SAFETY: the image's text and its stack are mapped for ring 3 in this
    // root, and the GDT and TSS are the ones the demo above already loaded.
    unsafe { kernel::syscall::enter_user(image.entry as usize, (image.stack_top - 16) as usize) };
    kernel::memory::restore_root();
    boot::debug_print("loader: the image returned, back on the kernel's root\n");
}

/// The program the loader is being built for, built by cargo as its own ELF.
/// It is embedded here so the machine reads the same bytes a file would give.
static IMAGE: &[u8] = include_bytes!("../../prog/hello/target/x86_64-unknown-none/release/hello");

/// How many pages the surface a program paints on takes: 1280 x 800 x 4.
const SURFACE_PAGES: usize = 1000;

/// The reserved run, written once at boot before the loader uses it.
static mut SURFACE_RUN: usize = 0;

/// The desktop's own image: the kit and the desktop, compiled as a program.
static DESKTOP_IMAGE: &[u8] =
    include_bytes!("../../target/x86_64-unknown-none/release/desktop-program");

/// Room to break a copy of the image's header in, to prove a bad one is
/// refused. A loader that only ever sees good input is a loader untested.
static mut BROKEN_IMAGE: [u8; 64] = [0; 64];

/// Room to break a segment in: the header and its program headers, with a
/// segment that claims more bytes than the file holds.
static mut TORN_IMAGE: [u8; 176] = [0; 176];

#[no_mangle]
pub extern "C" fn _start() -> ! {
    // The floating point unit the compiler assumes: SSE2 is baseline x86-64, so
    // any function here may contain a `movaps` or an `addss`, and without these
    // two CR4 bits the first one is an invalid opcode. This runs before
    // anything else, including the fault handler, because the fault handler is
    // Rust too and can contain one as well.
    match kernel::arch::enable_simd() {
        Ok(()) => boot::debug_print("simd: fxsr, sse and sse2 present, cr4 set\n"),
        Err(error) => {
            boot::debug_print(error);
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    }
    // The first instruction that matters: read the time stamp counter. Every
    // number printed below is measured against this one value.
    fault::install();
    fault::stage(0);
    let entry_ticks = boot::rdtsc();
    kernel_main(boot::hand_over(entry_ticks), entry_ticks)
}

fn kernel_main(handover: boot::Handover, entry_ticks: u64) -> ! {
    let screen = &handover.framebuffer;
    fault::set_screen(screen);
    let layout = Layout::for_screen(screen.width as i32, screen.height as i32);

    // The buffers above are sized for the design layout. If the firmware hands
    // over a different size, the layout would no longer match them, so say so
    // rather than drawing outside a buffer.
    let panels = layout.panels();
    if panels[0] != RAIL_RECT || panels[1] != MAIN_RECT || panels[2] != RIGHT_RECT || panels[3] != BAR_RECT {
        boot::debug_print("desktop: the screen is not the design size; drawing the design centred\n");
    }

    // The frame allocator, from the map the bootloader handed over. A map
    // that cannot be used is a fault, not a warning: a kernel that does not
    // know what memory it owns will corrupt something later and report it
    // somewhere unrelated.
    let frames = match kernel::memory::init(&handover) {
        Ok(stats) => stats,
        Err(message) => {
            boot::debug_print(message);
            boot::debug_print("\n");
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    };
    {
        let mut line = gfx::fmt::Buf::new();
        line.push_str("frames: ")
            .push_u64(frames.total as u64)
            .push_str(" total, ")
            .push_u64(frames.free as u64)
            .push_str(" free, ")
            .push_u64(frames.used as u64)
            .push_str(" used, ")
            .push_u64(frames.reserved as u64)
            .push_str(" reserved\n");
        boot::debug_print(line.as_str());
    }

    // Walk the tables the CPU is running on, before taking them over.
    let walk_ok = kernel::memory::walk_check(&handover);
    if !walk_ok {
        boot::debug_print("memory: the walker disagrees with the hardware\n");
        unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
    }

    // What the firmware says about interrupts, read now because the ACPI
    // tables may sit above the top of RAM and only the bootloader's direct map
    // reaches them.
    // Step 1 of the takeover: run on an identical copy of the live root. No
    // translation changes, so this proves the switch mechanism itself.
    match kernel::memory::switch_to_copy(&handover) {
        Ok(_old) => {
            boot::debug_print("switch: loaded, the machine is still running\n");
            if !kernel::memory::walk_check(&handover) {
                boot::debug_print("switch: the copy does not describe the same addresses\n");
                unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
            }
            boot::debug_print("switch: the copy describes the same three addresses\n");
        }
        Err(error) => {
            boot::debug_print(error);
            boot::debug_print("\n");
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    }

    // Step 2: our own tables for the image, the direct map and the framebuffer.
    match kernel::memory::take_over(&handover) {
        Ok(()) => {
            if !kernel::memory::walk_check(&handover) {
                boot::debug_print("takeover: the walker disagrees after the switch\n");
                unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
            }
            boot::debug_print("takeover: the machine runs on our tables\n");
        }
        Err(error) => {
            boot::debug_print(error);
            boot::debug_print("\n");
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    }

    // What the allocator thinks, now that the tables are ours.
    {
        let mut line = gfx::fmt::Buf::new();
        let stats = kernel::memory::stats();
        line.push_str("memory after takeover: ")
            .push_u64(stats.total as u64)
            .push_str(" total, ")
            .push_u64(stats.free as u64)
            .push_str(" free, ")
            .push_u64(stats.used as u64)
            .push_str(" used, ")
            .push_u64(stats.reserved as u64)
            .push_str(" reserved\n");
        boot::debug_print(line.as_str());
    }

    // What the firmware says about interrupts. The BIOS area and the ACPI
    // tables are not RAM and are not in the direct map, so each range is
    // reached through a device window of our own address space.
    let reach = |physical: usize, len: usize| {
        let pages = (len + 0xFFF) / 4096 + 1;
        kernel::memory::map_mmio(physical & !0xFFF, pages)
            .ok()
            .map(|base| base + (physical & 0xFFF))
    };
    let machine = match kernel::arch::acpi::discover(reach, handover.rsdp as usize) {
        Some(machine) => {
            kernel::memory::print_line("acpi: MADT at ", machine.madt as usize, "");
            match machine.ioapic {
                Some((address, base)) => {
                    kernel::memory::print_line("acpi: IOAPIC at ", address as usize, "");
                    let mut line = gfx::fmt::Buf::new();
                    line.push_str("acpi: gsi base ")
                        .push_u64(base as u64)
                        .push_str("\n");
                    boot::debug_print(line.as_str());
                }
                None => boot::debug_print("acpi: no IOAPIC in the table\n"),
            }
            machine
        }
        None => {
            boot::debug_print("acpi: no MADT, so no interrupt routing\n");
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    };

    // The legacy interrupt controllers are masked and the APIC pair is up. No
    // line is routed yet: this step only proves the hardware answers.
    let apic = match kernel::arch::apic::init(&machine) {
        Ok(apic) => {
            let mut line = gfx::fmt::Buf::new();
            line.push_str("apic: id ")
                .push_u64(apic.id as u64)
                .push_str(", version ")
                .push_u64(apic.version as u64);
            match &apic.ioapic {
                Some(ioapic) => {
                    line.push_str(", ioapic version ")
                        .push_u64(ioapic.version() as u64)
                        .push_str(", ")
                        .push_u64(ioapic.entries() as u64)
                        .push_str(" lines");
                }
                None => {
                    line.push_str(", no ioapic");
                }
            }
            line.push_str("; 8259 masked, every line masked\n");
            boot::debug_print(line.as_str());
            let mut line = gfx::fmt::Buf::new();
            line.push_str("irq1 -> gsi ")
                .push_u64(machine.gsi[1] as u64)
                .push_str(", irq12 -> gsi ")
                .push_u64(machine.gsi[12] as u64)
                .push_str("\n");
            boot::debug_print(line.as_str());
            apic
        }
        Err(error) => {
            boot::debug_print(error);
            boot::debug_print("\n");
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    };
    // Route the two device lines: IRQ1 (keyboard) and IRQ12 (mouse), edge
    // triggered, active high, fixed delivery, to this CPU's local APIC.
    kernel::core::interrupts::set_screen(screen.width as i32, screen.height as i32);
    if let Some(ioapic) = &apic.ioapic {
        ioapic.route(
            machine.gsi[1],
            kernel::core::interrupts::KEYBOARD_VECTOR,
            apic.id,
            false,
        );
        ioapic.route(
            machine.gsi[12],
            kernel::core::interrupts::MOUSE_VECTOR,
            apic.id,
            false,
        );
        let mut line = gfx::fmt::Buf::new();
        line.push_str("ioapic: gsi ")
            .push_u64(machine.gsi[1] as u64)
            .push_str(" -> vector ")
            .push_u64(kernel::core::interrupts::KEYBOARD_VECTOR as u64)
            .push_str(", gsi ")
            .push_u64(machine.gsi[12] as u64)
            .push_str(" -> vector ")
            .push_u64(kernel::core::interrupts::MOUSE_VECTOR as u64)
            .push_str(", edge, active high, fixed, cpu ")
            .push_u64(apic.id as u64)
            .push_str("\n");
        boot::debug_print(line.as_str());
    } else {
        boot::debug_print("ioapic: nothing to route with\n");
        unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
    }

    // The timer, calibrated against the same clock the frame readout uses.
    match apic.start_timer(
        1000,
        kernel::core::interrupts::TIMER_VECTOR,
        handover.timing.ticks_per_millisecond().unwrap_or(1_000_000),
    ) {
        Ok(frequency) => {
            let mut line = gfx::fmt::Buf::new();
            line.push_str("timer: ")
                .push_u64(frequency as u64)
                .push_str(" counts a second at divide 16, vector 32, 1000 hz\n");
            boot::debug_print(line.as_str());
        }
        Err(error) => {
            boot::debug_print(error);
            boot::debug_print("\n");
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    }

    // The timer is running and the handler is in place: let interrupts in. The
    // 8259 is masked, so nothing arrives except what the APIC is told to send.
    unsafe { ::core::arch::asm!("sti", options(nomem, nostack)) };
    boot::debug_print("interrupts: enabled\n");

    let mut system = kernel::ipc::System::new();
    // The syscall layer serves the IPC calls out of this one system, so it has
    // to exist before ring 3 can call it.
    kernel::syscall::register_ipc(&mut system as *mut kernel::ipc::System as usize);
    // Ring 3. One page of code, one page of stack, and a stub that exercises
    // the boundary: a real write, two refused pointers, an unknown number, a
    // spin long enough for the timer to fire in user mode, then exit.
    let (_stack_bottom, stack_top) = kernel::syscall::kernel_stack_range();
    // Nothing may arrive between the new GDT going in and the gates being
    // re-pointed at it, so interrupts stay closed across both.
    unsafe { ::core::arch::asm!("cli", options(nomem, nostack)) };
    kernel::arch::gdt::init(stack_top);
    // High enough that the top-level entry is one the kernel leaves empty, so
    // the tables these pages go in belong to this space and not to the kernel.
    let user_code = 0x0000_0080_0000_0000usize;
    let user_stack = 0x0000_0080_0010_0000usize;
    let data_page = 0x0000_0080_0000_2000u64;
    if let Err(error) = kernel::syscall::init((user_code, user_code + 0x2000)) {
        boot::debug_print(error);
        boot::debug_print("\n");
        unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
    }
    let mut code = [0u8; 4096];
    let mut at = 0usize;
    let message = b"hello from ring 3\n";
    syscall_call(60, (user_code + 0x800) as u64, message.len() as u64, data_page, &mut code, &mut at);
    syscall_call(60, 0x90_0000, 16, data_page + 8, &mut code, &mut at);
    syscall_call(60, 0xFFFF_8000_0000_0000, 16, data_page + 16, &mut code, &mut at);
    syscall_call(999, 0, 0, data_page + 24, &mut code, &mut at);
    // The IPC primitive from ring 3, with a handle this thread does not hold:
    // it must come back as EBADF rather than ENOSYS, which is the proof that
    // the call reached the kernel's endpoint table and was refused there.
    syscall_call(21, 1, 0x1234, data_page + 32, &mut code, &mut at);
    emit(&[0x48, 0xC7, 0xC1], &(3_000_000u32).to_le_bytes(), &mut code, &mut at);
    emit(&[0x48, 0xFF, 0xC9, 0x75, 0xFB], &[], &mut code, &mut at);
    syscall_call(0, 0, 0, data_page + 40, &mut code, &mut at);
    emit(&[0x0F, 0x0B], &[], &mut code, &mut at);
    code[0x800..0x800 + message.len()].copy_from_slice(message);

    let code_frame = kernel::memory::user_frame().expect("a frame for the code");
    let data_frame = kernel::memory::user_frame().expect("a frame for the data");
    let stack_frame = kernel::memory::user_frame().expect("a frame for the stack");
    kernel::memory::fill_frame(code_frame, &code);
    // The program gets a space of its own: a root carrying the kernel's entries
    // and nothing else, and its three pages mapped into that root rather than
    // into the kernel's. The switch happens before the mapping, so the tables
    // these pages go in are the space's, not the kernel's.
    let space = kernel::memory::build_kernel_space().expect("a space for the program");
    kernel::memory::switch_to_root(space);
    kernel::memory::print_line("user: its own space is root ", space, "");
    if let Err(error) = kernel::memory::map_user_page(user_code, code_frame, false, true) {
        boot::debug_print(error);
        unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
    }
    if let Err(error) = kernel::memory::map_user_page(data_page as usize, data_frame, true, false) {
        boot::debug_print(error);
        unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
    }
    if let Err(error) = kernel::memory::map_user_page(user_stack, stack_frame, true, false) {
        boot::debug_print(error);
        unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
    }
    boot::debug_print("user: about to enter ring 3, in its own space\n");
    // SAFETY: both pages are mapped for ring 3 and the GDT and TSS are loaded.
    unsafe { kernel::syscall::enter_user(user_code, user_stack + 4096 - 16) };
    kernel::memory::restore_root();
    boot::debug_print("user: returned to the kernel, back on its root\n");
    let results = kernel::memory::read_frame(data_frame, 0, 48);
    for (slot, chunk) in results.chunks(8).enumerate() {
        let mut value = 0u64;
        for (index, byte) in chunk.iter().enumerate() {
            value |= (*byte as u64) << (index * 8);
        }
        let label = ["user: result 0 ", "user: result 1 ", "user: result 2 ",
                     "user: result 3 ", "user: result 4 ", "user: ipc call  "][slot];
        kernel::memory::print_line(label, value as usize, "");
    }
    let taken = kernel::fault::USER_INTERRUPTS.load(::core::sync::atomic::Ordering::Relaxed);
    kernel::memory::print_line("user: interrupts taken in ring 3 ", taken as usize, "");
    // The boundary probe masked interrupts to swap the GDT. The desktop below
    // needs them back: without this the frame loop runs and the clock stands
    // still.
    unsafe { ::core::arch::asm!("sti", options(nomem, nostack)) };

    // Stage B, first half: two threads on their own stacks, alternating, with
    // nothing else running. IPC is not here on purpose - the switch is proven
    // alone first, because every later bug would be blamed on it otherwise.
    use abi::thread::Threads;
    let address = &mut system as *mut kernel::ipc::System as usize;
    system.sched.spawn(worker_a, address).expect("a slot for thread A");
    system.sched.spawn(worker_b, address).expect("a slot for thread B");
    system.sched.run_until_alone();
    boot::debug_print("threads: both finished, back on the boot thread\n");

    // The floating point state is per thread. Two threads set different
    // rounding modes in MXCSR, yield to each other, and read their own back:
    // without the save and restore on the switch they would both read whatever
    // the last thread to run left behind.
    system.sched.spawn(float_a, address).expect("a slot for float A");
    system.sched.spawn(float_b, address).expect("a slot for float B");
    system.sched.run_until_alone();
    boot::debug_print("float: both finished, rounding modes kept apart\n");

    // An interrupt is not a thread switch, so the switch's save and restore
    // does not cover it. While this runs the timer handler copies 128 bytes
    // through xmm - what the kernel's first real memcpy will do - and the
    // thread below adds an exact half two hundred thousand times, so its total
    // is either 100000 or it is whatever the handler left in the register.
    kernel::fpu::arm_copy(true);
    let before = kernel::fpu::copy_ticks();
    let mut total = 0.0f64;
    for _ in 0..1_000_000 {
        total = ::core::hint::black_box(total + 0.5);
    }
    kernel::fpu::arm_copy(false);
    kernel::memory::print_line(
        "float: interrupts that used the vectors ",
        (kernel::fpu::copy_ticks() - before) as usize,
        "",
    );
    if total == 500_000.0 {
        boot::debug_print("float: the total is exact, the handler left it alone\n");
    } else {
        kernel::memory::print_line("float: THE TOTAL IS WRONG ", total as usize, "");
    }

    // The primitive on top of the switch: a call that blocks until it is
    // answered, a token only the server of that endpoint may use, and a handle
    // that stops working once it is closed.
    {
        use abi::ipc::Endpoints;
        let server = system.sched.spawn(ipc_server, address).expect("a slot for the server");
        let endpoint = system.create(server).expect("an endpoint");
        let client = system.sched.spawn(ipc_client, address).expect("a slot for the client");
        // The client is in the same process, so the table is shared and this is
        // the no-op the ABI says it is: it succeeds because the client already
        // holds the number, and the client below learns it by asking the table.
        system.grant(endpoint, client).expect("the client's handle");
        system.sched.spawn(ipc_impostor, address).expect("a slot for the impostor");

        // The same right, offered to a thread in another process, is refused by
        // name: a handle that crossed without a message would have to be found
        // in the receiver's table by guessing, and there is no message yet.
        let stranger = system.sched.spawn(ipc_stranger, address).expect("a slot for the stranger");
        system.ipc.new_process(stranger).expect("a second process");
        match system.grant(endpoint, stranger) {
            Ok(_) => boot::debug_print("ipc: DEFECT, a handle crossed into another process\n"),
            Err(error) => kernel::memory::print_line(
                "ipc: across processes, refused ",
                error_code(error),
                "",
            ),
        }

        // A memory object is named in the same table. The frames are two the
        // kernel already owns - its syscall stack - because this object is here
        // to prove the naming and the refusal, not to hand memory out yet.
        use abi::memory::Memory;
        let (stack_bottom, _) = kernel::syscall::kernel_stack_range();
        let frames = [stack_bottom as u64, (stack_bottom + 4096) as u64];
        let object = system
            .create_object(&frames, abi::memory::Access::ReadWrite)
            .expect("a memory object");
        kernel::memory::print_line("memory: two frames behind handle ", object as usize, "");
        // The map, with the space it is mapped into named explicitly. One space
        // today, so the answer is the frame the object names.
        match system.map_object(object, 0) {
            Ok(address) if address == stack_bottom => boot::debug_print(
                "memory: mapped into space 0 at the frame itself, one space\n",
            ),
            Ok(address) => kernel::memory::print_line(
                "memory: DEFECT, mapped somewhere else: ",
                address,
                "",
            ),
            Err(error) => kernel::memory::print_line(
                "memory: DEFECT, the map was refused ",
                error_code(error),
                "",
            ),
        }
        match system.object_frames(object) {
            Ok(count) => kernel::memory::print_line("memory: the holder counts frames ", count, ""),
            Err(error) => kernel::memory::print_line(
                "memory: DEFECT, the holder was refused ",
                error_code(error),
                "",
            ),
        }

        // The framebuffer as a capability. The object names the frames the
        // screen lives in and the map is the address the compositor draws
        // through; the display server below is what a present goes to. A
        // process that was not granted it has no way to name these pixels.
        let base = screen.base() as u64;
        // SAFETY: written once here, read once by the stranger thread below.
        unsafe { SCREEN_BASE = base as usize };
        let framebuffer = system
            .create_object(&[base], abi::memory::Access::ReadWrite)
            .expect("the framebuffer object");
        let mapped = system
            .map_object(framebuffer, 0)
            .expect("the framebuffer mapping");
        if mapped != base as usize {
            boot::debug_print("display: DEFECT, the map is not the framebuffer\n");
        }
        kernel::memory::print_line(
            "display: framebuffer granted, handle ",
            framebuffer as usize,
            "",
        );
        // And the address space knows it: the map put a range in this process's
        // table, so the address names the framebuffer object afterwards.
        // The machine's copy: a second root, built the way a real space will be
        // built, mapping the framebuffer and nothing else. Walked rather than
        // switched to, so a mistake here prints a line instead of stopping the
        // machine.
        let second = kernel::memory::build_second_space(mapped).expect("a second space");
        kernel::memory::print_line("space: second root ", second, "");
        match kernel::memory::leaf_phys(second, mapped) {
            Some(phys) => kernel::memory::print_line("space: the screen is there, at ", phys, ""),
            None => boot::debug_print("space: DEFECT, the screen is not in its own space\n"),
        }
        match kernel::memory::leaf_phys(second, kernel::syscall::kernel_stack_range().0) {
            Some(_) => boot::debug_print("space: DEFECT, the kernel stack is in it too\n"),
            None => boot::debug_print("space: the kernel stack is not in it, as it should not be\n"),
        }

        // The switch. A root that carries the kernel's own entries plus one
        // page of its own: the machine runs on it, writes through the page only
        // that space has, and comes back to the kernel's root, where the same
        // address is not mapped at all.
        let (second_root, second_page) =
            kernel::memory::build_second_space_with_page().expect("a second space to run on");
        kernel::memory::switch_to_root(second_root);
        kernel::memory::print_line("space: running on the second root, its page at ", second_page, "");
        // SAFETY: the page is mapped writable in the root the machine is on.
        unsafe { *(second_page as *mut u64) = 0xA5A5_1234_5678_9ABC };
        // SAFETY: as above, reading back what was just written.
        let readback = unsafe { *(second_page as *const u64) };
        if readback == 0xA5A5_1234_5678_9ABC {
            boot::debug_print("space: read back through the second root, the write landed\n");
        } else {
            kernel::memory::print_line("space: DEFECT, read back ", readback as usize, "");
        }
        kernel::memory::restore_root();
        let (present, _, _) = kernel::memory::probe(second_page);
        if present {
            boot::debug_print("space: DEFECT, that address is mapped in the kernel too\n");
        } else {
            boot::debug_print("space: back on the kernel's root, and that page is not here\n");
        }
        match system.space_lookup(mapped) {
            Some((object, access)) => {
                kernel::memory::print_line("display: the space names object ", object, "");
                if !access.may_write() {
                    boot::debug_print("display: DEFECT, the framebuffer is read-only\n");
                }
            }
            None => boot::debug_print("display: DEFECT, the mapped address names nothing\n"),
        }
    }
    system.sched.run_until_alone();
    boot::debug_print("ipc: done, back on the boot thread\n");

    // The buffers are claimed once, here, and owned by this function from now
    // on. Nothing below reaches for a static to draw into.
    // The surface a program paints on, reserved as one consecutive run before
    // the heap and the desktop's buffers cut the free list up. A surface that
    // arrives as a thousand scattered frames is a surface painted 4.3x slower,
    // so the run is taken first and held for the loader.
    let surface_run = match kernel::memory::user_frames_contiguous(SURFACE_PAGES) {
        Ok(run) => run,
        Err(error) => {
            boot::debug_print(error);
            boot::debug_print("\n");
            0
        }
    };
    kernel::memory::print_line("loader: surface reserved at ", surface_run, "");
    // The same function over the same buffer, called by the kernel instead of
    // by the program. One boot, one buffer, one clock: whatever differs after
    // this is the code, and not the memory it writes into.
    if surface_run != 0 {
        let format = abi::surface::PixelFormat {
            red: abi::surface::Channel::new(0, 8),
            green: abi::surface::Channel::new(8, 8),
            blue: abi::surface::Channel::new(16, 8),
            bytes_per_pixel: 4,
        };
        // SAFETY: the run is the kernel's own memory, reached through the
        // direct map, and nothing else is using it yet.
        let surface = unsafe {
            abi::Surface::new(kernel::memory::direct(surface_run), 1280, 800, 1280 * 4, format)
        };
        let started = boot::rdtsc();
        glass::backdrop::paint_scene(&surface, Rect::new(0, 0, 1280, 800));
        let ticks = boot::rdtsc() - started;
        let per_ms = handover.timing.ticks_per_millisecond().unwrap_or(1_000_000);
        {
            let mut line = gfx::fmt::Buf::new();
            line.push_str("backdrop: the kernel painted the same buffer in ")
                .push_u64(ticks / per_ms)
                .push_str(" ms (")
                .push_u64(ticks)
                .push_str(" ticks)\n");
            boot::debug_print(line.as_str());
        }
    }
    unsafe { SURFACE_RUN = surface_run };

    let mut heap = match kernel::heap::Heap::claim(&handover, heap_bytes()) {
        Ok(heap) => heap,
        Err(error) => {
            boot::debug_print(error);
            boot::debug_print("\n");
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    };
    let claimed = heap.len_bytes();
    let Buffers {
        backplate,
        canvas,
        mut windows,
        panels: [rail, main_panel, right_panel, bar],
    } = match buffers(&mut heap) {
        Ok(buffers) => buffers,
        Err(error) => {
            boot::debug_print(error);
            boot::debug_print("\n");
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    };
    // The claim and the buffers have to agree to the byte: a heap sized by a
    // constant that drifted from the code would hand out overlapping slices.
    // The claim must cover the buffers, to the byte in the dangerous
    // direction: a heap sized by a constant that drifted short would hand out
    // overlapping slices. A few bytes of alignment slack at the end is the
    // allocator rounding each slice up to eight, not a disagreement.
    if heap.used_bytes() > heap_bytes() {
        {
            let mut line = gfx::fmt::Buf::new();
            line.push_str("heap: used ")
                .push_u64(heap.used_bytes() as u64)
                .push_str(" claimed ")
                .push_u64(heap_bytes() as u64)
                .push_str("\n");
            boot::debug_print(line.as_str());
        }
        boot::debug_print("heap: the claim and the buffers disagree\n");
        unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
    }
    {
        let mut line = gfx::fmt::Buf::new();
        line.push_str("heap: ")
            .push_u64(claimed as u64)
            .push_str(" bytes claimed, ")
            .push_u64(heap.used_bytes() as u64)
            .push_str(" used for buffers\n");
        boot::debug_print(line.as_str());
    }

    let format = screen.format;
    let glass = [
        {
            let mut glass = make_glass(panels[0], rail, format);
            glass.set_face(glass::glass::Face::FRAME);
            glass
        },
        make_glass(panels[1], main_panel, format),
        make_glass(panels[2], right_panel, format),
        make_glass(panels[3], bar, format),
    ];

    let mut desktop = Desktop::new(layout, glass, 0);
    let backplate = unsafe {
        Surface::from_buffer(backplate.as_mut_ptr(), SCREEN_WIDTH, SCREEN_HEIGHT, format)
    };
    let canvas = unsafe {
        Surface::from_buffer(canvas.words.as_mut_ptr(), canvas.width, canvas.height, format)
    };
    // The desktop's canvas is the framebuffer itself: the base layer is
    // composed where it is scanned out, so a frame costs no copy for it. The
    // separate canvas is still allocated and unused until the tearing question
    // is answered - see docs/display-copy.md.
    let mut compositor = Compositor::new(backplate, screen.view());

    fault::stage(4);
    // 1. The background and the lights in it.
    let t0 = boot::rdtsc();
    compositor.build_background(screen, &desktop.scene());
    let t1 = boot::rdtsc();
    fault::stage(5);
    // 2. The glass, from that background.
    for index in 0..desktop::PANEL_COUNT {
        let backdrop = compositor.backdrop();
        desktop.glass[index].rebuild(
            backdrop,
            &desktop.panel_shape(index),
            desktop.panel_tint(index),
            &Bevel::current(),
            desktop.light_direction(index),
        );
    }
    let t2 = boot::rdtsc();
    // 3. The shadows, under the panels.
    {
        let layers = desktop.layers();
        compositor.paint_shadows(&layers);
    }

    // The window samples the frame, so the frame has to exist first. This
    // composites the desktop - the scene, the panels, their shadows and their
    // rims - to the screen once, before the window is added. The window is
    // painted after this and is therefore not in its own backdrop, and the
    // window's shadow goes in with the window, not before this, so that the
    // blur sees the frame without either of them.
    {
        // The panels go straight to the screen rather than through a
        // composite, because the composite would write them into the
        // backplate: with no window attached the desktop's canvas *is* the
        // backplate, and painting the panels into it destroys the scene
        // underneath them. Measured, that took the backdrop's detail from 2.07
        // to 0.87. A blit to the screen puts the same pixels where the blur
        // needs them and leaves the scene intact.
        let bounds = screen.bounds();
        for layer in desktop.layers() {
            layer.blit(screen, bounds);
        }
    }

    // Which stack slot each window occupies, and where it was when its glass
    // was last built. A window moves without its glass being rebuilt, so the
    // two are not the same question.
    let mut slots: [usize; WINDOW_COUNT] = [0; WINDOW_COUNT];
    let mut last_rects: [Rect; WINDOW_COUNT] = WINDOW_RECTS;

    // The windows, bottom of the stack first. Each is built once here, from
    // the frame the desktop has just been composited into: the window is not
    // in its own backdrop, which is the whole of what a window's glass needs.
    {
        let order = desktop.window_order();
        for position in 0..WINDOW_COUNT {
            let index = order[position];
            match build_window(
                index,
                &mut windows[index],
                &desktop,
                screen,
                format,
                &mut compositor,
                0,
                true,
            ) {
                Some(_) => {}
                None => {
                    boot::debug_print("compositor: no room for the window\n");
                    unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
                }
            }
            slots[index] = position + 1;
            last_rects[index] = desktop.window_rect(index);
        }
    }

    let t3 = boot::rdtsc();
    let mut services = services::Services::new(screen, &handover, entry_ticks);

    // The clock becomes a service with a server behind it: a thread answers the
    // endpoint and the desktop is handed a handle instead of a struct it can
    // call directly. The kernel's own timing keeps reading the TSC - a frame
    // that measured itself through a rendezvous would be measuring the
    // rendezvous and not the frame.
    let clock_client = {
        use abi::ipc::Endpoints;
        use abi::service::ClockService as _;
        // The server cannot reach `services`, so the two numbers it needs are
        // written down once, before it can run.
        unsafe {
            CLOCK_TICKS_PER_MILLISECOND = handover
                .timing
                .ticks_per_millisecond()
                .unwrap_or(1_000_000);
            CLOCK_ENTRY_TICKS = entry_ticks;
        }
        let server = system
            .sched
            .spawn(clock_server, address)
            .expect("a slot for the clock");
        let handle = system.create(server).expect("the clock's endpoint");
        system.grant(handle, 0).expect("the boot thread's handle");
        ClockClient {
            system: address as *mut kernel::ipc::System,
            handle,
            source: services.clock.source(),
        }
    };

    // The display becomes a service too: a thread answers the endpoint, and a
    // present is one word saying a frame is up. No pixels move - they are
    // already in the framebuffer the compositor was granted - which is the
    // point of the capability: what crosses the boundary is the fact that a
    // frame happened, not a copy of it.
    let display_client = {
        use abi::ipc::Endpoints;
        let server = system
            .sched
            .spawn(display_server, address)
            .expect("a slot for the display");
        let handle = system.create(server).expect("the display's endpoint");
        system.grant(handle, 0).expect("the boot thread's handle");
        DisplayClient {
            system: address as *mut kernel::ipc::System,
            handle,
        }
    };
    // The glass rebuild's cost, measured around the loop that does it. It is on
    // the panel as well as in the boot line, because the boot line is a
    // snapshot and this is the number that will move.
    desktop.stats.glass_ms = services.clock.micros_since(t2 - t1) as f32 / 1000.0;
    let mut damage = Damage::new();
    // The desktop comes up out of black. The fade starts before the first
    // frame reaches the screen, so the first thing anyone sees is black and
    // the desktop rises out of it.
    // The loader's first half, on the machine. The image is a real ELF that
    // cargo built as its own program, not something assembled here; it is read
    // and checked, and then the same bytes with one field broken are handed to
    // the same reader, so the refusal is proved rather than asserted.
    {
        match elf::read(IMAGE) {
            Ok(image) => {
                kernel::memory::print_line("loader: entry ", image.entry as usize, "");
                kernel::memory::print_line("loader: segments ", image.count, "");
                kernel::memory::print_line("loader: pages ", image.pages() as usize, "");
                kernel::memory::print_line("loader: stack top ", image.stack_top as usize, "");
            }
            Err(fault) => {
                kernel::memory::print_line("loader: DEFECT, refused the good image ", fault.code() as usize, "")
            }
        }
        let broken = unsafe {
            let bytes = &mut *core::ptr::addr_of_mut!(BROKEN_IMAGE);
            bytes.copy_from_slice(&IMAGE[..64]);
            bytes[0] = b'X';
            &bytes[..]
        };
        match elf::read(broken) {
            Ok(_) => kernel::memory::print_line("loader: DEFECT, accepted a broken image ", 0, ""),
            Err(fault) => {
                kernel::memory::print_line("loader: a broken image was refused, reason ", fault.code() as usize, "")
            }
        }
        // A header that is fine and a segment that is not: the sizes say the
        // text runs past the end of the file. This is the refusal that matters
        // most, because the alternative is a loader that maps what it was told
        // and faults in the program instead of at the door.
        let torn = unsafe {
            let bytes = &mut *core::ptr::addr_of_mut!(TORN_IMAGE);
            bytes.copy_from_slice(&IMAGE[..176]);
            // Program header 0: filesz at 64 + 32, memsz at 64 + 40. Both say
            // a megabyte, which the file does not have.
            bytes[96..104].copy_from_slice(&0x10_0000u64.to_le_bytes());
            bytes[104..112].copy_from_slice(&0x10_0000u64.to_le_bytes());
            &bytes[..]
        };
        match elf::read(torn) {
            Ok(_) => kernel::memory::print_line("loader: DEFECT, accepted a torn segment ", 0, ""),
            Err(fault) => {
                kernel::memory::print_line("loader: a torn segment was refused, reason ", fault.code() as usize, "")
            }
        }

        // Two images, loaded the same way: the small one that proves the
        // loader, and the desktop's own.
        run_image(IMAGE);
        // The program's whole run, measured where the machine can measure it:
        // load, map, enter, paint and exit. The paint dominates, so this is the
        // first honest number for what the desktop costs as a program.
        let program_started = boot::rdtsc();
        run_image(DESKTOP_IMAGE);
        let program_ticks = boot::rdtsc() - program_started;
        let per_ms = handover.timing.ticks_per_millisecond().unwrap_or(1_000_000);
        {
            let mut line = gfx::fmt::Buf::new();
            line.push_str("loader: the desktop program ran ")
                .push_u64(program_ticks / per_ms)
                .push_str(" ms (")
                .push_u64(program_ticks)
                .push_str(" ticks)\n");
            boot::debug_print(line.as_str());
        }
    }

    let entry_start = boot::rdtsc();
    let entry_ms = desktop.theme.timing.entry_ms.max(1);
    compositor.set_entry(0);

    damage.add_all();
    {
        let layers = desktop.layers();
        compositor.present(
            screen,
            &mut damage,
            &layers,
            &mut |surface, region| desktop.paint(surface, region),
            &mut |surface, region| desktop.paint_overlay(surface, region),
        );
    }

    let t4 = boot::rdtsc();
    {
        let mut line = gfx::fmt::Buf::new();
        line.push_str("boot: scene ")
            .push_u64(services.clock.micros_since(t1 - t0) / 1000)
            .push_str(" ms, glass ")
            .push_u64(services.clock.micros_since(t2 - t1) / 1000)
            .push_str(" ms, shadows ")
            .push_u64(services.clock.micros_since(t3 - t2) / 1000)
            .push_str(" ms, backdrop detail ")
            .push_fixed2(compositor.backdrop_detail())
            .push_str(", first frame ")
            .push_u64(services.clock.micros_since(t4 - t3) / 1000)
            .push_str(" ms\n");
        boot::debug_print(line.as_str());
    }
    fault::stage(6);
    // The first frame is on the screen: this is the number that matters.
    let first_frame_ticks = boot::rdtsc();
    let report = handover.timing.report(first_frame_ticks);
    desktop.stats.boot_ms = report.total_ms;
    // The panel reads the allocator now, not the snapshot taken at boot: the
    // takeover allocated frames, and a panel that reports the numbers from
    // before it is a panel that lies. A displayed value comes from the live
    // source, and the loop below fails loudly if it ever stops doing that.
    let live = kernel::memory::stats();
    desktop.stats.memory_free = live.free as u64;
    desktop.stats.memory_used = live.used as u64;
    desktop.stats.memory_reserved = live.reserved as u64;
    desktop.stats.firmware_ms = report.firmware_ms;
    desktop.stats.bootloader_ms = report.bootloader_ms;
    desktop.stats.kernel_ms = report.kernel_ms;
    {
        let mut line = gfx::fmt::Buf::new();
        line.push_str("first frame ")
            .push_millis(report.total_ms)
            .push_str(" after power-on (firmware ")
            .push_millis(report.firmware_ms)
            .push_str(", bootloader ")
            .push_millis(report.bootloader_ms)
            .push_str(", kernel ")
            .push_millis(report.kernel_ms)
            .push_str(")\n");
        boot::debug_print(line.as_str());
    }

    // The first frame did not have the boot numbers on it; paint them. Only
    // the readout carries them, so only the readout is repainted.
    damage.add(desktop.readout_rect());

    let ticks_per_millisecond = handover.timing.ticks_per_millisecond().unwrap_or(1_000_000);
    let frame_ticks = ticks_per_millisecond * FRAME_MILLISECONDS;
    let mut deadline = boot::rdtsc() + frame_ticks;
    let mut previous = boot::rdtsc();
    let mut last_readout = boot::rdtsc();
    let mut last_profile = boot::rdtsc();
    let mut frames: u64 = 0;
    let mut memory_checked = false;

    loop {
        fault::stage(7);
        let frame_start = boot::rdtsc();

        // The entry fade: a multiply over the frame already in the canvas, on
        // the way out, driven from the clock. Progress is clamped, and past
        // twice the duration it snaps to done, so a clock that stalls turns
        // the fade into a cut rather than a dim screen.
        if compositor.entry_level() < 255 {
            let since = boot::rdtsc().wrapping_sub(entry_start);
            let millis = services.clock.micros_since(since) / 1000;
            let progress = if millis >= entry_ms * 2 {
                1.0
            } else {
                desktop.theme.timing.curve_enter.at(millis as f32 / entry_ms as f32)
            };
            compositor.set_entry(((progress * 255.0) as u8).min(255));
            compositor.fade_to(screen);
            if frames < 6 {
                let mut line = gfx::fmt::Buf::new();
                line.push_str("fade: tsc ")
                    .push_u64(since)
                    .push_str(" ms ")
                    .push_u64(millis)
                    .push_str(" level ")
                    .push_u64(compositor.entry_level() as u64)
                    .push_str("\n");
                boot::debug_print(line.as_str());
            }
        }


        let interval = services.clock.micros_since(frame_start.saturating_sub(previous));
        previous = frame_start;
        desktop.stats.interval_ms = interval as f32 / 1000.0;

        let update_start = boot::rdtsc();
        desktop.update(
            &mut services.input,
            &clock_client,
            &services.storage,
            &services.display,
            &mut services.power,
            &mut damage,
        );

        // The windows: the stack follows the focus, the glass is rebuilt when
        // the desktop says it is stale, and a window that has moved is put
        // where it now is.
        window_frame(
            &mut windows,
            &mut desktop,
            &mut compositor,
            &mut slots,
            &mut last_rects,
            &mut damage,
            format,
        );

        // The cursor: it moves, so where it was and where it is are both
        // damaged.
        let pointer = services.input.pointer();
        let previous_cursor = compositor.cursor();
        let cursor = Cursor {
            x: pointer.x,
            y: pointer.y,
            visible: true,
        };
        if previous_cursor.x != cursor.x || previous_cursor.y != cursor.y {
            // Erasing is content work, drawing is overlay work: the old
            // position has to be repainted, the new one only drawn over.
            damage.add(previous_cursor.bounds().inset(-2));
            damage.add_overlay(cursor.bounds().inset(-2));
        }
        compositor.set_cursor(cursor);

        let update_end = boot::rdtsc();
        let regions = damage.count();
        let area = damage.area();
        let overlay_regions = damage.overlay_count();
        let overlay_area = damage.overlay_area();
        let mut content_ticks = 0u64;
        {
            let layers = desktop.layers();
            compositor.present(screen, &mut damage, &layers, &mut |surface, region| {
                let content_start = boot::rdtsc();
                desktop.paint(surface, region);
                content_ticks += boot::rdtsc().saturating_sub(content_start);
            }, &mut |surface, region| {
                desktop.paint_overlay(surface, region);
            });
            // The frame is up. One word to the display server, no pixels in it.
            display_client.present(frames);
        }

        let frame_end = boot::rdtsc();
        let frame_micros = services.clock.micros_since(frame_end.saturating_sub(frame_start));
        // Once a second, say where the frame went - and say it immediately for
        // a frame that cost more than a few, because a slow frame that falls
        // between two samples is a slow frame nobody sees.
        if frame_end.saturating_sub(last_profile) >= ticks_per_millisecond * 1000
            || frame_micros > 4_000
        {
            last_profile = frame_end;
            let mut line = gfx::fmt::Buf::new();
            line.push_str("frame ")
                .push_u64(frame_micros)
                .push_str(" us: update ")
                .push_u64(services.clock.micros_since(update_end.saturating_sub(update_start)))
                .push_str(" us, present ")
                .push_u64(services.clock.micros_since(frame_end.saturating_sub(update_end)))
                .push_str(" us (content ")
                .push_u64(services.clock.micros_since(content_ticks))
                .push_str(" us)")
                .push_str(" us, ")
                .push_u64(regions as u64)
                .push_str(" regions, ")
                .push_u64(area.max(0) as u64)
                .push_str(" px, ")
                .push_u64(overlay_regions as u64)
                .push_str(" overlay, ")
                .push_u64(overlay_area.max(0) as u64)
                .push_str(" px, c ")
                .push_u64(compositor.composed_area() as u64);
            boot::debug_print(line.as_str());
        }
        // A frame that had nothing to draw costs nothing, and reporting that
        // as "the frame time" would be true and useless. The readout shows the
        // last frame that actually painted something; the interval beside it
        // is the real rate.
        if regions > 0 {
            desktop.stats.frame_ms = frame_micros as f32 / 1000.0;
            desktop.stats.damaged = regions;
            desktop.stats.damage_area = area;
            // The first painted frame carries the boot work, not a frame's
            // worth of it, so it is shown as the frame time but kept out of
            // the history: one cold sample would flatten the whole chart.
            if frames > 1 {
                desktop.stats.push(desktop.stats.frame_ms);
            }
        }
        desktop.stats.frames = frames;
        // Two numbers, not one: the timer line alone, and everything. If they
        // match, no device has interrupted; if the timer one stops moving, the
        // timer has stalled.
        desktop.stats.ticks =
            kernel::core::interrupts::line(kernel::core::interrupts::TIMER_VECTOR) as u64;
        desktop.stats.interrupts = kernel::core::interrupts::total();

        // The panel must show what the allocator holds at this moment. If a
        // frame is handed out and the screen still shows the old count, say so
        // once instead of showing a number nobody can trust.
        // Once, early: proof that the timer interrupt is delivered rather than
        // merely programmed.
        if frames == 2 {
            let mut line = gfx::fmt::Buf::new();
            let per_ms = handover.timing.ticks_per_millisecond().unwrap_or(1_000_000);
            let micros = kernel::core::interrupts::poll_ticks() * 1000 / per_ms;
            let worst = kernel::core::interrupts::poll_worst() * 1000 / per_ms;
            line.push_str("interrupts: ")
                .push_u64(kernel::core::interrupts::total())
                .push_str(" taken, timer line ")
                .push_u64(
                    kernel::core::interrupts::line(kernel::core::interrupts::TIMER_VECTOR) as u64,
                )
                .push_str(", input poll ")
                .push_u64(micros)
                .push_str(" us (worst ")
                .push_u64(worst)
                .push_str(" us)\n");
            boot::debug_print(line.as_str());
        }
        if !memory_checked {
            let now = kernel::memory::stats();
            if desktop.stats.memory_used != now.used as u64
                || desktop.stats.memory_free != now.free as u64
            {
                boot::debug_print("memory: the panel disagrees with the allocator\n");
                memory_checked = true;
            }
        }
        frames += 1;

        // The readout is redrawn ten times a second rather than sixty: the
        // numbers are just as true, and repainting them sixty times a second
        // would spend a sixth of the frame budget on text nobody can read that
        // fast.
        if frame_end.saturating_sub(last_readout) >= ticks_per_millisecond * READOUT_MILLISECONDS {
            last_readout = frame_end;
            damage.add(desktop.readout_rect());
            damage.add(desktop.live_cards_rect());
            damage.add(desktop.chart_rect());
            damage.add(desktop.bar_clock_rect());
        }

        if services.power.shut_down {
            boot::halt();
        }

        // Wait for the next frame. If the work overran the deadline, start
        // again from now rather than trying to catch up: a late frame is late,
        // and a burst of frames afterwards would only look worse.
        let now = boot::rdtsc();
        if now > deadline + frame_ticks {
            deadline = now;
        }
        while boot::rdtsc() < deadline {
            ::core::hint::spin_loop();
        }
        deadline += frame_ticks;
    }
}

/// The frame rate the loop aims at.
const FRAME_MILLISECONDS: u64 = 16;
/// How often the numbers on the right are redrawn.
const READOUT_MILLISECONDS: u64 = 250;

/// Reached when the kernel panics: there is nothing to recover into, so say
/// what happened on the debug port and stop.
#[panic_handler]
fn panic(info: &::core::panic::PanicInfo) -> ! {
    use ::core::fmt::Write;
    boot::debug_print("\nPANIC: ");
    match info.message().as_str() {
        Some(text) => boot::debug_print(text),
        // A panic! with arguments, or an expect() on an error, carries a
        // formatted payload and no &str behind it. Printing nothing there is
        // what turns a five-minute fix into an afternoon of reading serial
        // logs, so the payload is written out through the port instead.
        None => {
            let _ = write!(DebugPort, "{}", info.message());
        }
    }
    if let Some(location) = info.location() {
        boot::debug_print(" at ");
        boot::debug_print(location.file());
        boot::debug_print(":");
        let _ = write!(DebugPort, "{}", location.line());
    }
    boot::debug_print("\n");
    boot::halt()
}

/// The debug port as a `fmt::Write`, so a formatted panic payload can be
/// printed without a buffer to format into.
struct DebugPort;

impl ::core::fmt::Write for DebugPort {
    fn write_str(&mut self, text: &str) -> ::core::fmt::Result {
        boot::debug_print(text);
        Ok(())
    }
}

/// Two threads that take turns. Each says which step it is on, gives the CPU up,
/// and stops when it has nothing left to say.
extern "C" fn worker_a(arg: usize) -> ! {
    worker(arg, "thread A step ")
}

extern "C" fn worker_b(arg: usize) -> ! {
    worker(arg, "thread B step ")
}

fn worker(arg: usize, label: &str) -> ! {
    use abi::thread::Threads;
    // SAFETY: the scheduler outlives both threads and only one thread runs at a
    // time, so this is the only live reference to it at this moment.
    let sched = unsafe { &mut (*(arg as *mut kernel::ipc::System)).sched };
    for step in 0..3 {
        kernel::memory::print_line(label, step, "");
        sched.switch_next();
    }
    sched.finish()
}

extern "C" fn float_a(arg: usize) -> ! {
    float_worker(arg, "float A rounding ", 1)
}

extern "C" fn float_b(arg: usize) -> ! {
    float_worker(arg, "float B rounding ", 2)
}

/// Sets this thread's rounding mode, gives the CPU up three times, and reads
/// the mode back. The value has to come from this thread's own saved state:
/// nothing else in the kernel writes MXCSR, so a mode that survives belongs to
/// the thread and a mode that changes was never saved.
fn float_worker(arg: usize, label: &str, mode: u32) -> ! {
    use abi::thread::Threads;
    // SAFETY: as in `worker`; only one thread runs at a time.
    let sched = unsafe { &mut (*(arg as *mut kernel::ipc::System)).sched };
    let mut control: u32 = 0;
    // SAFETY: MXCSR is this thread's own register and the pointer is a local.
    unsafe {
        ::core::arch::asm!("stmxcsr [{}]", in(reg) &mut control, options(nostack));
        control = (control & !0x6000) | (mode << 13);
        ::core::arch::asm!("ldmxcsr [{}]", in(reg) &control, options(nostack));
    }
    for _ in 0..3 {
        sched.switch_next();
    }
    let mut after: u32 = 0;
    // SAFETY: as above.
    unsafe { ::core::arch::asm!("stmxcsr [{}]", in(reg) &mut after, options(nostack)); }
    kernel::memory::print_line(label, ((after >> 13) & 3) as usize, "");
    sched.finish()
}

/// The server: waits for a call, answers it, then stops.
extern "C" fn ipc_server(arg: usize) -> ! {
    use abi::ipc::Endpoints;
    use abi::thread::Threads;
    let system = unsafe { &mut *(arg as *mut kernel::ipc::System) };
    boot::debug_print("server: waiting for a call\n");
    let (request, token) = system.recv().expect("a call to serve");
    kernel::memory::print_line("server: got ", request as usize, "");
    system.reply(token, request + 1).expect("a reply");
    boot::debug_print("server: replied\n");
    system.sched.finish()
}

/// The client: calls, and the print before the call and the print after it are
/// on either side of a block.
extern "C" fn ipc_client(arg: usize) -> ! {
    use abi::ipc::Endpoints;
    use abi::thread::Threads;
    let system = unsafe { &mut *(arg as *mut kernel::ipc::System) };
    let me = system.sched.current();
    let handle = system.ipc.first_handle(me).expect("a handle");
    boot::debug_print("client: calling, and this thread is about to block\n");
    match system.call(handle, 41) {
        Ok(reply) => kernel::memory::print_line("client: reply ", reply as usize, ""),
        Err(error) => kernel::memory::print_line("client: refused ", error_code(error), ""),
    }
    system.close(handle).expect("closing a handle it holds");
    match system.call(handle, 41) {
        Ok(_) => boot::debug_print("client: DEFECT, a closed handle was accepted\n"),
        Err(error) => kernel::memory::print_line("client: after close, refused ", error_code(error), ""),
    }
    system.sched.finish()
}

/// A thread that holds nothing and tries to answer a call anyway.
extern "C" fn ipc_impostor(arg: usize) -> ! {
    use abi::ipc::Endpoints;
    use abi::thread::Threads;
    let system = unsafe { &mut *(arg as *mut kernel::ipc::System) };
    match system.reply(1, 0xDEAD) {
        Ok(()) => boot::debug_print("impostor: DEFECT, it answered a call it never received\n"),
        Err(error) => kernel::memory::print_line("impostor: refused ", error_code(error), ""),
    }
    system.sched.finish()
}

/// A thread in a process of its own. It holds nothing, and the number its
/// neighbour in the other process holds must not resolve here: that is what
/// makes the table per process rather than one table for the machine.
extern "C" fn ipc_stranger(arg: usize) -> ! {
    use abi::ipc::Endpoints;
    use abi::thread::Threads;
    let system = unsafe { &mut *(arg as *mut kernel::ipc::System) };
    let me = system.sched.current();
    match system.ipc.first_handle(me) {
        None => boot::debug_print("stranger: its own table is empty, as it should be\n"),
        Some(handle) => kernel::memory::print_line(
            "stranger: DEFECT, it holds a handle it was never given: ",
            handle as usize,
            "",
        ),
    }
    match system.call(1, 41) {
        Ok(_) => boot::debug_print("stranger: DEFECT, it called another process's handle\n"),
        Err(error) => kernel::memory::print_line("stranger: refused ", error_code(error), ""),
    }
    // The same guess against a memory object: the number is right in the other
    // process and names nothing here.
    use abi::memory::Memory;
    match system.object_frames(2) {
        Ok(count) => kernel::memory::print_line(
            "stranger: DEFECT, it counted frames it does not hold: ",
            count,
            "",
        ),
        Err(error) => kernel::memory::print_line("stranger: object refused ", error_code(error), ""),
    }
    // And the framebuffer, which is the one that matters: it tries every
    // number the table could hold and not one of them maps. The screen is not
    // something this process can name, so it cannot draw on it.
    let mut mapped_any = false;
    for handle in 1..=8u32 {
        if system.map_object(handle, 0).is_ok() {
            mapped_any = true;
        }
    }
    if mapped_any {
        boot::debug_print("stranger: DEFECT, it mapped a frame it does not hold\n");
    } else {
        boot::debug_print("stranger: no handle maps, its table is empty\n");
    }
    // Its own address space is empty too, so the screen's address names nothing
    // in it even when the address is the right one.
    // SAFETY: written before this thread could run.
    let screen_address = unsafe { SCREEN_BASE };
    match system.space_lookup(screen_address) {
        Some(_) => boot::debug_print("stranger: DEFECT, the screen's address names something\n"),
        None => boot::debug_print("stranger: the screen's address names nothing in its space\n"),
    }
    system.sched.finish()
}

/// The framebuffer's address, written once before the threads that ask about
/// it can run.
static mut SCREEN_BASE: usize = 0;

/// The two questions the clock endpoint answers.
const CLOCK_MILLIS: u64 = 0;
const CLOCK_WALL: u64 = 1;

/// The clock server's copy of the calibration, written once before the thread
/// that reads it can run.
static mut CLOCK_TICKS_PER_MILLISECOND: u64 = 1_000_000;
static mut CLOCK_ENTRY_TICKS: u64 = 0;

/// The desktop's clock, as a client of the clock endpoint. It holds a handle,
/// not a struct: the answer comes from another thread, which is the whole point
/// of the move.
struct ClockClient {
    system: *mut kernel::ipc::System,
    handle: abi::ipc::Handle,
    source: &'static str,
}

impl ClockClient {
    fn invoke(&self, request: u64) -> u64 {
        use abi::ipc::Endpoints;
        // SAFETY: the system outlives every thread in the kernel, there is one
        // core, and the only borrow that exists while this runs is this one.
        unsafe { (*self.system).call(self.handle, request).unwrap_or(0) }
    }
}

impl abi::service::ClockService for ClockClient {
    fn millis(&self) -> u64 {
        self.invoke(CLOCK_MILLIS)
    }

    /// The time of day is three bytes and the message is one word, so the three
    /// bytes are packed into it. A wider message would carry them properly; a
    /// word is what the primitive has.
    fn wall(&self) -> Option<abi::service::WallClock> {
        let packed = self.invoke(CLOCK_WALL);
        if packed == 0 {
            return None;
        }
        Some(abi::service::WallClock {
            hours: ((packed >> 16) & 0xff) as u8,
            minutes: ((packed >> 8) & 0xff) as u8,
            seconds: (packed & 0xff) as u8,
            label: "UTC",
        })
    }

    fn source(&self) -> &'static str {
        self.source
    }
}

/// The clock's server. It answers until the machine stops; nothing can ask it
/// to stop, and a server that is not there is a caller that blocks forever.
extern "C" fn clock_server(arg: usize) -> ! {
    use abi::ipc::Endpoints;
    use abi::thread::Threads;
    let system = unsafe { &mut *(arg as *mut kernel::ipc::System) };
    loop {
        let (request, token) = match system.recv() {
            Ok(pair) => pair,
            Err(_) => system.sched.finish(),
        };
        let answer = match request {
            CLOCK_MILLIS => {
                // SAFETY: both are written once, before this thread can run.
                let ticks_per_millisecond = unsafe { CLOCK_TICKS_PER_MILLISECOND };
                let entry_ticks = unsafe { CLOCK_ENTRY_TICKS };
                if ticks_per_millisecond == 0 {
                    0
                } else {
                    boot::rdtsc().saturating_sub(entry_ticks) / ticks_per_millisecond
                }
            }
            CLOCK_WALL => match kernel::arch::clock::wall_now() {
                Some(wall) => {
                    (wall.hours as u64) << 16 | (wall.minutes as u64) << 8 | wall.seconds as u64
                }
                None => 0,
            },
            _ => u64::MAX,
        };
        if system.reply(token, answer).is_err() {
            system.sched.finish()
        }
    }
}

/// The display, as a client of the display endpoint.
struct DisplayClient {
    system: *mut kernel::ipc::System,
    handle: abi::ipc::Handle,
}

impl DisplayClient {
    /// Says a frame is up. The reply echoes the frame number back, which
    /// nothing reads yet: what matters is that the call crossed the boundary.
    fn present(&self, frame: u64) {
        use abi::ipc::Endpoints;
        // SAFETY: the system outlives every thread in the kernel, there is one
        // core, and the only borrow that exists while this runs is this one.
        let _ = unsafe { (*self.system).call(self.handle, frame) };
    }
}

/// The display's server. The pixels are already in the framebuffer it was
/// granted; this answers the handoff and nothing else until there is a reason
/// for it to do more.
extern "C" fn display_server(arg: usize) -> ! {
    use abi::ipc::Endpoints;
    use abi::thread::Threads;
    let system = unsafe { &mut *(arg as *mut kernel::ipc::System) };
    loop {
        let (frame, token) = match system.recv() {
            Ok(pair) => pair,
            Err(_) => system.sched.finish(),
        };
        if system.reply(token, frame).is_err() {
            system.sched.finish()
        }
    }
}

fn error_code(error: abi::ipc::IpcError) -> usize {
    match error {
        abi::ipc::IpcError::BadHandle => 1,
        abi::ipc::IpcError::NotServer => 2,
        abi::ipc::IpcError::NoCall => 3,
        abi::ipc::IpcError::AlreadyAnswered => 4,
        abi::ipc::IpcError::NoRoom => 5,
        abi::ipc::IpcError::CrossProcess => 6,
        abi::ipc::IpcError::WrongType => 7,
    }
}
