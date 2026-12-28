# Lubb (لُبّ)

**Lubb is a kernel written from scratch in Rust, from the bootloader up, with a
desktop that runs on it as an ordinary program. It is not an operating system,
and it is not a Linux distribution.**

"Lubb" means the core of a thing, and Ghimd (غِمد) means the sheath that holds
the blade. Lubb is the kernel of Ghimd: the blade is the kernel, the system is
what you hold. Nothing in this repository is Ghimd yet, and nothing here is
named for it except this sentence.

![The desktop, running on the kernel's own page tables](docs/screenshots/lubb-desktop.png)

The desktop above is the boot that crossed the syscall boundary: a program ran
in ring 3, called the kernel, was refused twice, exited, and then this was
drawn. The ticks and irqs rows are from that same boot.

## Why

Everything here is built around one rule: nothing exists without a need. A
module, a token, a border, a frame of animation is in the tree because something
calls it today, and it leaves the day nothing does. That is a harder rule than
it sounds, and it is why this kernel is small enough to read in an evening and
why the desktop has no decoration it cannot justify.

## What works today

Measured on QEMU 6.2 with TCG, no KVM, 512 MB of RAM, a 1280x800 framebuffer and
OVMF firmware. The emulator dominates the boot number: firmware alone is about
4.0 of the 5.4 seconds.

| | |
| --- | --- |
| Power-on to first frame | 5468 to 5693 ms across runs (firmware about 4.0 s of it) |
| Kernel entry to first frame | 1403 ms, of which about 210 ms is the ring 3 probe below |
| Frame time, steady state | 9.7 to 12.8 ms |
| Frame rate | 62.5 fps, from a 16 ms frame target |
| Damaged area, typical frame | about 135,000 px in 4 regions |
| Timer | 1000 Hz, calibrated against the TSC at 62,620,740 counts a second |
| Input cost per frame | 0 us typical, 11 us worst, measured inside the input service |
| Host tests | 14 in the tree, plus 65 in the memory crate |

- **Boot.** Limine hands over the framebuffer and the memory map. x86_64, UEFI
  only, no BIOS path.
- **A desktop.** Four zones on one grid: a narrow rail, a main panel, a right
  panel reporting what the machine is doing, and a command bar. Dark grey and
  black throughout; every colour is within two steps across R, G and B.
- **Glass.** Each panel is a sheet over the scene behind it: blurred, tinted and
  refracted at the bevel, with a shadow under it. The scene is ridges in mist
  with one soft light.
- **Interrupts.** The legacy 8259 pair is masked and the local APIC runs the
  machine: one IOAPIC found through the firmware's own MADT, the keyboard on
  IRQ1 and the mouse on IRQ12, both routed to their own vectors. The APIC timer
  is calibrated against the TSC at 1000 Hz and drives a tick counter the frame
  loop reads. There is no polling path left: the controller raises a line and
  the handler drains it, so the input the frame loop takes costs 0 us in the
  common case and 11 us at worst.
- **Input.** PS/2 keyboard and mouse on interrupts: modifiers, arrows, enter,
  escape, and enough layout to type a command. A compositor-drawn pointer that
  moves without a frame of lag.
- **Interaction.** Rail items highlight on hover and switch the main panel.
  ctrl-k focuses the command bar. Typing appears. `grid` draws the layout grid;
  `overview`, `system`, `input` and `power` switch the panel. Everything that
  moves goes through one spring.
- **Type.** IBM Plex Sans and IBM Plex Mono, rasterised at build time into an
  antialiased coverage atlas: 6 styles, 105 glyphs, real advances and real
  kerning taken from the font's own tables.
- **A fault screen.** When the kernel faults it draws what happened instead of
  going black: the exception and its vector, the faulting address, the
  instruction pointer, the stack pointer, all fifteen registers, and the last
  stage the kernel said it was in. It carries its own 5x7 bitmap font, because
  a fault path must not depend on the render stack that may have caused it.
- **The frame loop.** Damage rectangles, not full repaints. Each frame reports
  its own cost and its damaged-region count on screen, where it can be checked
  against the table above.
- **No before-and-after for the input cost.** The polling path was deleted
  rather than disabled, so there is no version of this kernel that takes input
  the old way and no honest pair of numbers to compare. What is measured is the
  queue drain itself, and the fact that the frame loop no longer calls into the
  controller at all.

## What does not work yet

Phase 3 of 9. This is a preview, not a system to use.

- **No user mode, no syscalls, no program loader.** Nothing runs on Lubb except
  the desktop compiled into the image.
- **No filesystem and no storage driver.** The storage service reports nothing
  because there is nothing to report.
- **No network.**
- **One core, no scheduler, no locks.** The kernel assumes a single CPU.
- **Memory management is wired in for what the kernel needs.** A physical frame
  allocator and 4-level paging are in the tree with 65 tests. The kernel builds
  its own tables at boot, walks them with its own code before loading CR3, and
  allocates the desktop's buffers from a bump heap over the frame allocator.
  There is no free, no guard page and no address-space isolation yet.
- **Not hardened, not audited, not secure.** There is no address-space
  isolation to break yet, and no security review of any kind.
- **Latin script only.** Arabic is not shaped or rendered. IBM Plex Sans Arabic
  exists in the same family and is the route when the interface needs it.
- **The desktop is an example consumer in this repository.** It is not part of
  the kernel and will move to its own repository.

## Where it stands tonight

The desktop boots to a still frame at 1280x800 in about 6.9 seconds under TCG,
and holds 62.5 fps with the frame at 8.68 ms across four damaged regions. Four
glass panels carry a generated dusk scene through a blurred tint. A window sits
above one of them: it samples the composited frame rather than the wallpaper, so
the panel shows through it, its ridge softened over thirty-six pixels the way the
panel's own is over thirty; it stands 1.19 times its own face above that panel
and mixes eighteen percent toward white, so the warm scene behind it comes
through as a lit warm surface; it casts a shadow forty levels deep; and its edge
is a ramp in the distance field multiplied by the shape's own coverage, which is
the same expression the panels' edges use, so a corner cannot break and an arc
cannot staircase.

What it is not: usable. Nothing can be dragged, focused or typed into; the panels
are a blurred tint with a rim and no refraction; the video in `docs/video` is from
before tonight; and none of it has been measured with anything moving, because
nothing moves. It is a still image of a desktop that runs.

## What it looks like

![The performance panel](docs/screenshots/lubb-panel.png)

The right panel, at full size: frame time, the interval it targets, the damaged
region count and area, frames drawn, timer ticks, interrupts taken, and the
frame allocator's counters. Ticks and interrupts are separate numbers on
purpose - equal means no device has interrupted, a ticks count that stops
moving means the timer has died. This is the same boot as the desktop above.

![A window above the stack](docs/screenshots/lubb-window-above.png)

A window, at 1.5x. It is not a fill inside the panel it sits on: it has its own
canvas, and that canvas is opaque. Its face is the same band as the panels (sRGB
29 in this boot) lifted one step above them (34), and the shadow and the hairline
do the separation. A translucent fill is what made it a hole in the panel it is
meant to be in front of.

![The fault screen](docs/screenshots/lubb-fault-tables.png)

The fault screen, after a deliberate read of an address nothing maps. Exception,
vector, error code, faulting address, instruction pointer, stack pointer, all
fifteen registers, and the last stage the kernel said it was in. It carries its
own 5x7 bitmap font, because a fault path must not depend on the render stack
that may have caused it.

[The desktop running, 4.0 seconds](docs/video/lubb-desktop.mp4) - recorded from
QEMU at 1280x800, 44 fps, from the same build: the boundary is crossed, the
desktop draws, and a command typed into the bar redraws three regions.

The component gallery is in [gallery/](gallery/): every widget, every state,
rendered on the host by `cargo run --release --target x86_64-unknown-linux-gnu
--bin gallery`.

## Build and run

Needs a nightly Rust toolchain, `xorriso`, `qemu-system-x86_64` and the OVMF
firmware.

```sh
./build.sh    # the bootable ISO
./run.sh      # boot it in QEMU
```

The bootloader binaries are vendored in `limine/` (3.9 MB, most of this
repository's bytes) so the build needs no network: clone it, run `./build.sh`.

The gallery renders the kit on the host, with no boot at all:

```sh
cargo run --release --target x86_64-unknown-linux-gnu --bin gallery
```

## Architecture

One dependency direction, bottom to top. A crate may use the ones below it and
never the ones above it, and `tools/check-deps.sh` fails the build when one
does.

| crate | holds | depends on |
| --- | --- | --- |
| `crates/abi` | surface, event queue, millisecond clock, present | nothing |
| `crates/tokens` | colours, spacing, radii, blur, durations, curves, theme, scene | abi |
| `crates/gfx` | the rasteriser: pixels, blending, the shape field, strokes | abi, tokens |
| `crates/motion` | springs, curves, animated values | tokens |
| `crates/glass` | refraction, blur, bevel, shadow | tokens, gfx |
| `crates/type` | the atlas baked at build time, and text layout | tokens, gfx |
| `crates/widgets` | the nine components and the ten icons | tokens, gfx, motion, glass, type |
| `desktop` | the four zones: one example consumer | the above |
| `kernel` | boot, arch, drivers, the fault screen | abi |
| `os` | the frame loop, the buffers, the composition | kernel, desktop |

**The kernel does not depend on the desktop, and that is checked rather than
claimed.** Remove the desktop and the composition root from the workspace and
the kernel library still builds:

```
$ cargo build --release -p lubb-kernel --target x86_64-unknown-none
   Compiling lubb-kernel v0.1.0
    Finished `release` profile [optimized + full debuginfo] target(s) in 1.04s
```

Every layer has a host test that runs with no kernel, no emulator and no
framebuffer: the theme parses a file, the rasteriser fills the pixels it should,
a panel changes what is behind it, a spring settles, an advance grows with the
text, a component draws in all five states.

**What a program needs to run on Lubb**, once there is a loader: a surface, a
queue of events, a clock in milliseconds, and a way to present. That is the
whole ABI, and it is `crates/abi`.

**What a desktop must implement to replace this one:** draw into a surface it
is given, read the event queue, and present damaged rectangles. The four zones
here are one implementation of that, not a requirement.

Every visual value is data: colours, spacing, radii, blur, shadows, durations
and curves come from `theme/dark.theme` at runtime, with the compiled table as
the default. The scene behind the glass is in the same file.

## The frame

The frame loop paints damage, not the screen. Two kinds of rectangle go in, and
the difference is not a flag:

- **Content damage** means the pixels underneath changed, so the region is
  repainted from the backplate and the cached glass and the desktop's content
  is asked to draw again.
- **Overlay damage** means only the layer above moved. The compositor copies
  the region out of the canvas, which holds the frame without that layer, and
  then draws the layer on top. The content is never asked to draw.

The canvas is the frame without the cursor and without the sheen. That is what
makes an overlay repaint possible at all: a region restored from the canvas
comes back without the old highlight, so drawing the new one over it is the
whole operation.

Content does not cancel overlay, even though a content repaint draws the
overlay too. The overlay rectangle is also how the previous overlay gets
erased, and dropping it leaves the old highlight standing everywhere the
content rectangle did not reach.

**An animation damages on a value, not on a flag.** The first version damaged
while `is_animating()` was true, which stops being true at the instant the fade
reaches its target, so the last frame of every fade was never painted. A row
the pointer had left kept a half-lit highlight until something else repainted
the panel, and nothing in the main panel repaints on its own. Every animated
thing now compares its current value with what was last painted and damages
whenever those differ. Four things animate: the rail items, the service rows,
the command field's focus, and the content arriving after a view change.

Measured on QEMU with TCG, no KVM, at 1280x800:

| frame | what it repaints | emulated |
| --- | --- | --- |
| steady | four regions, 134,887 px | 4.5 to 4.6 ms, 34 ns per pixel |
| caret blink | the caret alone, 80 px overlay | 10 us |
| sheen, settling | crescents, about 1,300 px overlay | about 100 us |
| sheen, fast pointer | the whole 102,400 px disc overlay | 9.8 to 78 ms |
| hover | a row plus the sheen disc | 15 to 80 ms |

The last two rows are the same code with the same pixel counts and they differ
by a factor of eight between runs, with the host at load 0.75 on two cores. A
hover frame repaints a row's squircle and the sheen's disc, and on this
emulator that ranges from 15 ms to 80 ms depending on what else the host is
doing. **The variance is the emulator's, not the desktop's.** It is written
down as variance rather than as a range so the next person who sees it knows
where to look.

The shape rasteriser is integer: 16.16 fixed point, `isqrt`, no floating point
in the distance field or the coverage. A shape's interior arrives at the
surface as one run per row rather than as pixels, and only the edge is walked
pixel by pixel. Hover repaints a row because a row is a squircle and that is
the shape path; on the real machine that is around a millisecond.

## Philosophy

- **Nothing exists without a need.** Every module, trait and file is here
  because something calls it today.
- **Rule zero.** One edge per surface. A panel does not get a second border, a
  component does not get a decoration, and a token nothing reads is deleted.
- **Everything must be justified.** If a value cannot be named as a token, the
  component is missing a token, not a constant.
- **Dead code fails the build.** Unused code is a claim nobody checked.
- **The kernel does not know the desktop exists.** Lubb has no idea Ghimd
  is above it, which is what lets the desktop be replaced without touching it.

## Roadmap

1. **The kernel and the desktop** - boot, framebuffer, the kit, four zones. This
   repository today. *Done.*
2. **Failure and memory** - the fault screen, the physical frame allocator,
   4-level paging, the heap, guard pages. *Done, except guard pages: the kernel
   builds and walks its own tables at boot and the buffers come from a heap.*
3. **CPU and time** - GDT and IDT, APICs, syscall entry, TSC and HPET, the timer
   queue, preemption. *Done, except syscall entry, the timer queue and
   preemption: the IDT is split between exceptions and interrupts, the APIC
   pair runs the machine, and the timer ticks at 1000 Hz.*
4. **Processes** - threads, a scheduler, context switch, ring 3, a program
   loader.
5. **Communication** - message passing, shared memory, pipes, capability
   handles, a per-process namespace.
6. **Drivers and files** - PCI, disks, a virtual filesystem, one real on-disk
   filesystem.
7. **Networking** - a NIC driver, ARP, IP, ICMP, UDP, TCP, DNS, sockets.
8. **Security and power** - W^X, SMEP and SMAP, stack canaries, ACPI, real
   shutdown and reboot.
9. **The system above** - the shell, applications, and this desktop moved to its
   own repository.

The phases are ordered by what unblocks what. None of them is a date.

## Licence

MIT. Copyright (c) 2026 Youssef Mahesh. See `LICENSE`.

## Fonts

IBM Plex Sans and IBM Plex Mono are copyright IBM Corp., licensed under the SIL
Open Font License 1.1. The full text is in `assets/fonts/OFL.txt`; the files in
`assets/fonts/` are the OFL release.

Limine, the bootloader, is BSD-2-Clause (`limine/LICENSE`).
