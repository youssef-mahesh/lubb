# The desktop's last step: what is left and in what order

Written 29 Dec 2026, after the program built the desktop's own buffers from
its own memory. Everything below is the difference between "a program that
paints the backdrop" and "a program that is the desktop".

## What is done

- The desktop crate depends on the ABI and nothing else, and it is compiled as
  an image the loader maps and enters (`prog/desktop`).
- `scene::buffers` builds the backplate, the canvas, a canvas and a frame per
  window and four panel surfaces, from an `Arena` - the kernel's heap on one
  side, a granted region on the other.
- `scene::make_glass`, `scene::build_window` and `scene::window_frame` are the
  same code on both sides.
- The loader maps the screen into the program as device memory (PWT), so a
  write from ring 3 is a write to the display.
- The program builds its buffers from a 32 MiB granted region and paints the
  backdrop into the screen: 1,024,000 pixels, checksum equal to the offscreen
  paint.

## What is left

1. **Construct the desktop in the program.** `Desktop::new(layout, glass, 0)`
   with the four panel glasses made by `scene::make_glass` from the buffers it
   already has, and `Layout::for_screen(1280, 800)`.
2. **Build the two windows** with `scene::build_window`, which needs the frame
   each window samples: at boot that is the backplate, afterwards the desktop's
   own canvas.
3. **Composite and present.** The kernel's frame loop calls
   `compositor.present(...)` with the desktop's layers; the program needs the
   same call over the same buffers, drawing the base layer where it is scanned
   out. Until this happens the windows are not on the screen, so painting only
   the panels would change what he sees - which is why this is one step and not
   two.
4. **Stop the kernel painting.** The kernel's desktop block, its compositor and
   its frame loop go; the loader enters the program and the program never
   returns, because it is the thing that owns the screen from then on. The
   kernel keeps: the timer, input, the clock endpoint, the display endpoint,
   the handle table and the loader.
5. **Input and the clock.** The program polls the input service and asks the
   clock endpoint, both through the same IPC the demo threads already prove,
   rather than reading kernel structures.
6. **The program's own TSC.** Its reading came out negative and three of its
   prints went missing; the kernel stamps every line it writes now, which
   measures the program from outside, but a program that cannot measure itself
   is a program that will be hard to debug. This is the bug to find before the
   port is called finished.

## Where the construction stands

The construction is written and it faults, so it is not in the tree. What is in
the tree is the instrument that says where.

A program that crashes cannot say where it was, and its own prints can be lost:
three of them went missing during this work and one measurement came out
negative. So the program writes a step number into the first word of its arena
before each stage, and the fault handler prints that word next to the address
and the rip. It is read by physical address through the direct map, which is why
it lives in the first page: the arena's pages are separate frames, and the
kernel can only find the first one.

With that, the crash is placed exactly: the first three panels rebuild, and the
fourth - the bar - faults inside `Glass::rebuild` at address 0. Panels 0, 1 and 2
are through, so the surfaces, the format and the compositor are all sound.

The bar is the thinnest of the four and the only one whose backdrop reaches the
bottom edge of the screen. The two things to look at next, in this order: what
`Shadow::new` does with the bar's shadow buffer if its computed size is zero or
one pixel, and what `rebuild` does when the intersected area it copies is empty.

## The order matters

3 before 4. The kernel must keep painting until the program paints everything
the kernel paints, or the screen loses its windows for however many commits
that takes. Nothing in this list changes the look; a commit that does is a
mistake.
