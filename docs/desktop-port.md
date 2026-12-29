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

## The construction runs, and what it cost

The program now builds the whole desktop from its own memory: the backdrop
scene, four panels of glass, the shadows under them, and a blit of every
panel's finished layer to the screen. The kernel still paints its own desktop
afterwards, so nothing the eye sees has changed yet.

Getting there needed the fault named. The program's construction faulted at
address 0 in `Wide::write`, inside `Glass::rebuild`, on the fourth panel - the
bar. Two measurements found it:

- Breadcrumbs written into the arena's first word, read by the fault handler
  through the direct map, placed it at panel 3 immediately after
  `compositor.backdrop()`.
- A print of every buffer pointer the program holds, beside the same fields
  from a fresh allocation, showed `scene::buffers` handing back a `panels`
  array whose fourth element arrives with its first three words wrong:
  `blur` = (50, 0) and `wide_a` = (0, 34400). The arena's memory for that
  panel is exactly where it should be (its `wide_b`, `backdrop` and `layer`
  are all sound and contiguous), and `scene::panel(&mut arena, BAR_RECT)`
  called on its own returns a sound `GlassBuffers` for the same rect.

So the defect is in carrying the array, not in the allocator, and it is not
yet explained. The program now asks for each panel's buffers itself, one
`scene::panel` call per panel, and that is sound at every panel. The array's
copy is allocated and unused, which costs about 12 MB, so the loader's arena
is 64 MiB and the program uses 36.5 MB of it.

## The format the machine really has

Printed beside the program's hand-built `PixelFormat`:

| field | machine (Limine) | the program |
| --- | --- | --- |
| red shift / max | 16 / 255 | 0 / 255 |
| green shift / max | 8 / 255 | 8 / 255 |
| blue shift / max | 0 / 255 | 16 / 255 |
| bytes per pixel | 4 | 4 |
| width x height | 1280 x 800 | 1280 x 800 |
| stride | 5120 | 5120 |

The channels are reversed. `PixelFormat::is_rgb888` is true for the program's
format and false for the machine's, so the two take different paths through
every pixel, and a desktop the program paints with its hand-built format has
red and blue exchanged against the one the kernel paints now. Before the
kernel stops painting, the program has to be given the machine's format
rather than guessing it.

## Open defect: the panels array loses its last element's first words

Not explained, and not to be forgotten before the port is called finished.

What is certain:

- `scene::buffers` returns a `panels: [GlassBuffers; 4]` whose fourth element
  arrives with `blur` = (pointer 50, length 0) and `wide_a` = (pointer 0,
  length 34400). Its `wide_b`, `backdrop` and `layer` are sound, and their
  addresses step by exactly the sizes in between, so the arena's memory for
  that panel is exactly where the allocator put it.
- `scene::panel(&mut arena, BAR_RECT)` called on its own, in the same boot,
  right after `buffers` returns, gives a sound `GlassBuffers` for the same
  rect: (0x60000008, 17200) and (0x60015008, 34400).
- The windows come out of an array too and are sound, both elements, every
  slice: window 0 canvas (1620538880, 117600), window 1 canvas (1621853816,
  91200).
- Building the panels one at a time in a loop instead of as a four-element
  literal changes nothing: the fourth element is wrong the same way. That was
  tried and reverted.
- The kernel builds the same array from its own arena and is fine.

So the corruption is not the literal, not the allocator and not the panel
geometry. What is left is the move: `buffers` returns `Buffers` - about a
kilobyte and a half - by value, and `panels` is its last field. The next
experiment is to have the caller hand `buffers` a `&mut Buffers` to fill
instead of returning one, and see whether the fourth element survives. If it
does, the defect is in returning that struct by value and the fix is the
out-parameter; if it does not, the next suspect is the program's own build of
the scene crate, which is compiled with different flags than the kernel's copy
(`-C relocation-model=static`, `strip=debuginfo`, `target-feature`), and the
way to test that is to build the program with the kernel's flags and see
whether the corruption follows the flags.

Three more experiments, each of which narrowed it:

- `panels` moved to the front of `Buffers` instead of the back: the fourth
  element is wrong the same way, so the corruption is not the tail of the
  returned struct.
- A `[u64; 6]` copy of the fourth element's slice words taken *inside*
  `buffers`, the moment the array is built and before anything is returned,
  is already wrong: the blur pointer reads 0 while its length reads 17200.
  That rules out the return as well - the words are wrong before the function
  hands anything back, and they are wrong in a way that changes when unrelated
  code changes: with the probe in place the blur pointer was null and its
  length right, without it the pair is (50, 0).
- `#[inline(never)]` on `panel` changes nothing, so it is not the four calls
  being merged into one another.

That is the shape of a codegen or aliasing defect rather than a logic error:
the same call in isolation is sound, the words are already wrong at the point
of construction, and the values move when the code around them moves.

Ruled out since, one experiment each, every one of them still showing the
fourth panel wrong:

- `#[repr(C)]` on `GlassBuffers`, so it is not a field-layout disagreement.
- `&self` and a `Cell` cursor on both arenas instead of `&mut self`, which is
  the aliasing fix and is worth keeping on its own terms: a `&mut` borrow of a
  whole arena that outlives the slices it hands out is a promise the slices
  break. It did not change the symptom.
- The arena's address published by the loader in the counters page and read at
  runtime, instead of a constant spelled in the program's source: not a folded
  constant either.
- `opt-level = 1` for the program crate alone: not the optimizer's level.

And the host build is clean. `crates/scene/tests/buffers.rs` builds the same
`Bump`, calls the same `buffers`, and asserts every panel's slices are inside
the run and none overlap - and the same two tests pass under Miri:

```
MIRIFLAGS="-Zmiri-ignore-leaks" cargo miri test --target x86_64-unknown-linux-gnu -p lubb-scene --test buffers
```

Miri warns that the arena's integer-to-pointer cast could hide a pointer bug,
which is the one hole left in that check. What that leaves is a defect that
exists only in the freestanding build of the program: the same source, the same
allocator, sound on the host and under Miri, wrong on the machine.

**Found, and it was the destructuring.** With the panels in an array, a raw
copy of the fourth element read *by address* was sound while the same element
read through the destructured binding was not - `buffers.panels[3].blur` gave
(1631563976, 17200) and `bar.blur` after
`panels: [rail, main_panel, right_panel, bar]` gave (50, 0). The array in the
returned struct is fine; moving its last element out through a destructuring
pattern is what loses it, in the program's build and not in the kernel's.

The panels are now four named fields - `rail`, `main_panel`, `right_panel`,
`bar` - and the fourth reads soundly: `blur` 1631563976, `wide_a` 1631632776,
`wide_b` 1631770376, each where the sizes say the next one starts. The
workaround is gone with it: the program uses the buffers `buffers` built, the
loader's arena is back to 32 MiB, and the program uses 22.7 MB of it instead of
the 36.5 MB the double allocation cost.

The lesson worth keeping: an array of these in a returned struct is a shape
this program's build cannot carry. If it comes back, name the fields.

Until it is understood, the program asks for each panel's buffers itself
(`scene::panel` per panel) and leaves the array's copy unused, which is why
the loader's arena is 64 MiB.

## The program draws the whole desktop

The program now builds the desktop's buffers, the backdrop scene, four panels
of glass, the shadows under them, both windows, and one frame composed where it
is scanned out - the same `Compositor::present` call the kernel makes every
frame. Its own frame, captured by holding the kernel after the program returned
so that nothing painted over it: `docs/measurements/program-frame.md` and the
frame itself in the repository's gallery.

What the two frames differ in is data, not drawing: the program's says
"Hello, Youssef" where the kernel's says "Good afternoon, Youssef", and its
frame, memory, boot and uptime figures are zero or unknown, because the clock,
the counters and the input are not wired into the program yet. Every pixel of
the drawing - the dunes, the four panels, their rims and shadows, the two
windows and their text, the bar - matches the kernel's.

## The frame loop is the program's

The kernel paints nothing now. The program builds the desktop, composes one
frame onto the screen and then owns the loop: it does not exit, so `run_image`
never returns and the kernel's own desktop - its compositor, its frame loop,
its per-frame present - never runs. What is on the screen is the program's
frame and nothing paints over it.

How the program gives the CPU back: every turn it makes the numbered YIELD
call (number 1, the one call a thread with no handles can make), which hands
the rest of its turn to the scheduler. It does not spin on the machine with
interrupts off and it does not block. The proof that the machine is alive while
it does this is a heartbeat printed from the timer interrupt in the kernel:

```
tick: interrupts so far 0X0000000000001F40     <- after the program's frame
tick: interrupts so far 0X0000000000002710
tick: interrupts so far 0X0000000000002EE0
...
tick: interrupts so far 0X00000000000055F0
```

and the program's own turn counter reaching 2,000,000 in the same run. The
timer keeps firing, the kernel's threads keep being scheduled, and the desktop
keeps the screen.

The frame itself is in `gallery/program-loop-frame.png`. Against the frame the
kernel paints, the drawing is the same and the figures are not: the program
says "Hello, Youssef" rather than "Good afternoon, Youssef", and its frame,
memory, boot and uptime figures are zero or unknown, because the clock, the
counters and the input are not wired into it yet. The counters page it reads is
a snapshot the loader wrote at load time, not a live view - that is one of the
things the next step fixes.

## The machine page: what the machine tells a program, and how

A program in its own space has no clock it trusts, no counter it can read and
no way to see the mouse. The machine page at 0x70000000 is how the kernel
answers, and the direction of the sharing is the point: the kernel writes it
through its own map, the program maps it read-only. A page both sides can write
is not a channel between them, it is a race with no owner, and the day it goes
wrong neither side can say who wrote the number.

The slots are named once, in `abi::machine`, so the two sides cannot disagree
about what is in slot 7. Two kinds of fact live there and they are not the same
kind:

- **Load-time facts**, written once before the program runs: the screen's
  width, height, stride and channel order, and where the program's arena is.
  They cannot change while the program runs, so a snapshot is the truth.
- **Live facts**, rewritten from the timer interrupt: the interrupt counters,
  the memory figures, the uptime, the time of day and the pointer's position
  and buttons.

The interrupt rewrites them rather than a thread, because while a program owns
the frame loop no kernel thread runs between its turns: the interrupt is the
only thing that is always true. The last slot is a heartbeat, so a program can
tell a page that is being kept current from one the loader filled and left.

Measured: the program's own log shows the count moving while it loops -
`frame loop alive, turns 12600000, interrupts 16928` and then
`turns 12800000, interrupts 17088`. Before the page was live, the same line
read 3882 for every turn, which is what a snapshot looks like.

## The desktop tells the truth

The program now runs the desktop's own update loop, and every figure on the
screen comes from the machine:

- the clock and the time of day from the machine page's uptime and the CMOS,
- the interrupt counters and the memory figures from the same page,
- the pointer from the page, drawn as a cursor that follows the mouse,
- the frame cost from the program's own time stamp counter reads.

The frame is in `gallery/program-live-frame.png`: `Good evening, Youssef`,
uptime 0:00:07, clock 18:35 UTC, ticks 6773, irqs 6776, boot 4089 ms, memory
94435 free and 25180 used, and the cursor on screen.

Two things this cost, both worth keeping in the notes:

- **The page is read with a volatile load per slot, never through a slice.** A
  `&[u64]` over memory the kernel rewrites from the timer interrupt is a
  promise nobody else writes it, and the optimizer is entitled to keep a slot
  in a register for the length of a loop. What that looked like was a panic in
  `desktop.update` whose location moved when unrelated code moved - the same
  signature as the panels array earlier the same day. Both were a wrong load
  out of something the compiler had been told could not change.
- **The counters are written by slot name, not by position.** They were a
  positional array in the loader, and adding two slots shifted every one after
  them: the pointer's x became a tick count. `abi::machine` names the slots and
  the loader fills them by name.

Still wrong on the frame, and next: `frames drawn` reads 0 and `rate` reads
`-- fps`. The program sets `desktop.stats.frames` before the update and the
line still shows zero, so either that line is painted from somewhere else or
the damage that would repaint it is not being raised; the interval is a real
0.00 ms because an idle frame with no damage is a few microseconds of work.

## The mouse acts

A click reaches the desktop now. QEMU's monitor moves the pointer and presses
the left button, and the desktop does what it does with a click: the sidebar
row under the pointer takes the selection (`Display` in
`gallery/program-click-frame.png`), the row is highlighted and the main panel
switches to it. The pointer's position and buttons come from the machine page,
and the desktop's own hit testing and selection do the rest - there is nothing
in the program that knows what a sidebar is.

Two defects this exposed, both in the program's repaint path and neither fixed:

- After a click, a translucent band is painted across the whole desktop at the
  selected row's height, and the top row of the main panel is drawn twice at
  two offsets. The damage for a selection is the row's rect plus the main
  panel, and the panel is being painted into a region whose origin is not the
  one its text was measured against. It does not appear until something is
  clicked, which is why the static frames never showed it.
- `FRAMES drawn` keeps the value from the first paint (1) while `UPTIME` in the
  same row keeps up. The right panel's figures - ticks, irqs, boot, memory -
  are all live, so the field is being read; the cell is cached somewhere in the
  left panel's paint path.

Both are in the program's frame loop rather than in the desktop crate: the
kernel's own loop painted the same panels through the same call without either
symptom, which is where the next hour goes.

## The rule that came out of two wrong conclusions

**Touch a file after you edit it, and make every build prove which bytes it
used.** Cargo fingerprints on modification time. Two separate failures came
from that in one day: the program image inside the ISO was a build behind the
source (the fix: `build.sh` prints the image's FNV-1a and the kernel prints the
same hash of the bytes it embedded, so a frame can be tied to a build), and a
source edit that kept its old mtime was never compiled at all (the fix: touch
after editing). Both looked like a failed change. Neither was.

A frame is evidence only when the hash printed at build and the hash printed at
boot agree. Check that before believing anything a screenshot shows.
