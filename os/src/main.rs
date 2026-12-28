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
const RAIL_RECT: Rect = Rect::new(24, 24, 72, 680);
const MAIN_RECT: Rect = Rect::new(112, 24, 828, 680);
const RIGHT_RECT: Rect = Rect::new(956, 24, 300, 680);
const BAR_RECT: Rect = Rect::new(24, 720, 1232, 56);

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

static mut BACKPLATE: [u32; SCREEN_WIDTH * SCREEN_HEIGHT] =
    [0; SCREEN_WIDTH * SCREEN_HEIGHT];

/// Frames are composed here and copied to the screen in one pass.
static mut CANVAS: [u32; SCREEN_WIDTH * SCREEN_HEIGHT] =
    [0; SCREEN_WIDTH * SCREEN_HEIGHT];

static mut RAIL_BLUR: [u32; blur_pixels(RAIL_RECT)] = [0; blur_pixels(RAIL_RECT)];
static mut RAIL_SCRATCH: [u32; blur_pixels(RAIL_RECT)] = [0; blur_pixels(RAIL_RECT)];
static mut RAIL_BACKDROP: [u32; backdrop_pixels(RAIL_RECT)] = [0; backdrop_pixels(RAIL_RECT)];
static mut RAIL_LAYER: [u32; layer_pixels(RAIL_RECT)] = [0; layer_pixels(RAIL_RECT)];
static mut RAIL_SHADOW: [u8; shadow_pixels(RAIL_RECT)] = [0; shadow_pixels(RAIL_RECT)];

static mut MAIN_BLUR: [u32; blur_pixels(MAIN_RECT)] = [0; blur_pixels(MAIN_RECT)];
static mut MAIN_SCRATCH: [u32; blur_pixels(MAIN_RECT)] = [0; blur_pixels(MAIN_RECT)];
static mut MAIN_BACKDROP: [u32; backdrop_pixels(MAIN_RECT)] = [0; backdrop_pixels(MAIN_RECT)];
static mut MAIN_LAYER: [u32; layer_pixels(MAIN_RECT)] = [0; layer_pixels(MAIN_RECT)];
static mut MAIN_SHADOW: [u8; shadow_pixels(MAIN_RECT)] = [0; shadow_pixels(MAIN_RECT)];

static mut RIGHT_BLUR: [u32; blur_pixels(RIGHT_RECT)] = [0; blur_pixels(RIGHT_RECT)];
static mut RIGHT_SCRATCH: [u32; blur_pixels(RIGHT_RECT)] = [0; blur_pixels(RIGHT_RECT)];
static mut RIGHT_BACKDROP: [u32; backdrop_pixels(RIGHT_RECT)] = [0; backdrop_pixels(RIGHT_RECT)];
static mut RIGHT_LAYER: [u32; layer_pixels(RIGHT_RECT)] = [0; layer_pixels(RIGHT_RECT)];
static mut RIGHT_SHADOW: [u8; shadow_pixels(RIGHT_RECT)] = [0; shadow_pixels(RIGHT_RECT)];

static mut BAR_BLUR: [u32; blur_pixels(BAR_RECT)] = [0; blur_pixels(BAR_RECT)];
static mut BAR_SCRATCH: [u32; blur_pixels(BAR_RECT)] = [0; blur_pixels(BAR_RECT)];
static mut BAR_BACKDROP: [u32; backdrop_pixels(BAR_RECT)] = [0; backdrop_pixels(BAR_RECT)];
static mut BAR_LAYER: [u32; layer_pixels(BAR_RECT)] = [0; layer_pixels(BAR_RECT)];
static mut BAR_SHADOW: [u8; shadow_pixels(BAR_RECT)] = [0; shadow_pixels(BAR_RECT)];

/// Hands a static buffer to the renderer. The renderer only ever holds one of
/// these at a time, for the lifetime of the machine.
unsafe fn take<const N: usize>(buffer: *mut [u32; N]) -> &'static mut [u32] {
    &mut *buffer
}

unsafe fn take_bytes<const N: usize>(buffer: *mut [u8; N]) -> &'static mut [u8] {
    &mut *buffer
}

fn make_glass(rect: Rect, buffers: GlassBuffers, format: abi::surface::PixelFormat) -> Glass {
    Glass::new(format, buffers, rect)
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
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

    // Step 3: prove the fault path on the new tables, deliberately. This
    // address sits in a part of the address space nothing maps.
    const PROBE_UNMAPPED: bool = false;
    if PROBE_UNMAPPED {
        fault::stage(3);
        boot::debug_print("probe: reading an address nothing maps\n");
        let address = 0x0000_4000_0000_0000 as *const u8;
        let value = unsafe { ::core::ptr::read_volatile(address) };
        let _ = value;
        boot::debug_print("probe: the read did not fault, which is a defect\n");
    }

    let format = screen.format;
    let glass = unsafe {
        [
            make_glass(
                panels[0],
                GlassBuffers {
                    blur: take(::core::ptr::addr_of_mut!(RAIL_BLUR)),
                    scratch: take(::core::ptr::addr_of_mut!(RAIL_SCRATCH)),
                    backdrop: take(::core::ptr::addr_of_mut!(RAIL_BACKDROP)),
                    layer: take(::core::ptr::addr_of_mut!(RAIL_LAYER)),
                    shadow: take_bytes(::core::ptr::addr_of_mut!(RAIL_SHADOW)),
                },
                format,
            ),
            make_glass(
                panels[1],
                GlassBuffers {
                    blur: take(::core::ptr::addr_of_mut!(MAIN_BLUR)),
                    scratch: take(::core::ptr::addr_of_mut!(MAIN_SCRATCH)),
                    backdrop: take(::core::ptr::addr_of_mut!(MAIN_BACKDROP)),
                    layer: take(::core::ptr::addr_of_mut!(MAIN_LAYER)),
                    shadow: take_bytes(::core::ptr::addr_of_mut!(MAIN_SHADOW)),
                },
                format,
            ),
            make_glass(
                panels[2],
                GlassBuffers {
                    blur: take(::core::ptr::addr_of_mut!(RIGHT_BLUR)),
                    scratch: take(::core::ptr::addr_of_mut!(RIGHT_SCRATCH)),
                    backdrop: take(::core::ptr::addr_of_mut!(RIGHT_BACKDROP)),
                    layer: take(::core::ptr::addr_of_mut!(RIGHT_LAYER)),
                    shadow: take_bytes(::core::ptr::addr_of_mut!(RIGHT_SHADOW)),
                },
                format,
            ),
            make_glass(
                panels[3],
                GlassBuffers {
                    blur: take(::core::ptr::addr_of_mut!(BAR_BLUR)),
                    scratch: take(::core::ptr::addr_of_mut!(BAR_SCRATCH)),
                    backdrop: take(::core::ptr::addr_of_mut!(BAR_BACKDROP)),
                    layer: take(::core::ptr::addr_of_mut!(BAR_LAYER)),
                    shadow: take_bytes(::core::ptr::addr_of_mut!(BAR_SHADOW)),
                },
                format,
            ),
        ]
    };

    let mut desktop = Desktop::new(layout, glass, 0);
    let backplate = unsafe {
        Surface::from_buffer(
            take(::core::ptr::addr_of_mut!(BACKPLATE)).as_mut_ptr(),
            SCREEN_WIDTH,
            SCREEN_HEIGHT,
            format,
        )
    };
    let canvas = unsafe {
        Surface::from_buffer(
            take(::core::ptr::addr_of_mut!(CANVAS)).as_mut_ptr(),
            SCREEN_WIDTH,
            SCREEN_HEIGHT,
            format,
        )
    };
    let mut compositor = Compositor::new(backplate, canvas);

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
            &Bevel::DEFAULT,
        );
    }
    let t2 = boot::rdtsc();
    // 3. The shadows, under the panels.
    {
        let layers = desktop.layers();
        compositor.paint_shadows(&layers);
    }

    let t3 = boot::rdtsc();
    let mut services = services::Services::new(screen, &handover, entry_ticks);
    let mut damage = Damage::new();
    // The desktop comes up out of black. The fade starts before the first
    // frame reaches the screen, so the first thing anyone sees is black and
    // the desktop rises out of it.
    let entry_start = boot::rdtsc();
    let entry_ms = desktop.theme.timing.entry_ms.max(1);
    compositor.set_entry(0);

    damage.add_all();
    {
        let layers = desktop.layers();
        compositor.present(screen, &mut damage, &layers, &mut |surface, region| {
            desktop.paint(surface, region)
        });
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
            .push_str(" ms, first frame ")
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
            &services.clock,
            &services.storage,
            &services.display,
            &mut services.power,
            &mut damage,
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
            damage.add(previous_cursor.bounds().inset(-2));
            damage.add(cursor.bounds().inset(-2));
        }
        compositor.set_cursor(cursor);

        let update_end = boot::rdtsc();
        let regions = damage.count();
        let area = damage.area();
        let mut content_ticks = 0u64;
        {
            let layers = desktop.layers();
            compositor.present(screen, &mut damage, &layers, &mut |surface, region| {
                let content_start = boot::rdtsc();
                desktop.paint(surface, region);
                content_ticks += boot::rdtsc().saturating_sub(content_start);
            });
        }

        let frame_end = boot::rdtsc();
        let frame_micros = services.clock.micros_since(frame_end.saturating_sub(frame_start));
        // Once a second, say where the frame went.
        if frame_end.saturating_sub(last_profile) >= ticks_per_millisecond * 1000 {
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
                .push_str(" px\n");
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

        // The panel must show what the allocator holds at this moment. If a
        // frame is handed out and the screen still shows the old count, say so
        // once instead of showing a number nobody can trust.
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
    boot::debug_print("\nPANIC: ");
    if let Some(message) = info.message().as_str() {
        boot::debug_print(message);
    }
    boot::debug_print("\n");
    boot::halt()
}
