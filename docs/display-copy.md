# Why a frame copies 540 KB, and what the others do about it

Written 29 Dec 2026, before building stage 2. The question was whether present
should go through a memory object by adding an offscreen canvas and a copy -
option 1 - and the honest answer turns out to be that the copy we already have
is the right one and the second copy must not be added.

## What the others do

**Linux, DRM/KMS.** The display controller scans out of a buffer, and a page
flip points it at a different buffer without moving a pixel. That is the
zero-copy path, and it is a driver feature: the kernel programs the scanout
address in an atomic commit. Where there is no such path - "dumb buffers" - the
kernel's own header states the rule:

> If set to 1, the driver prefers userspace to render to a shadow buffer instead
> of directly rendering to a dumb buffer. For best speed, userspace should do
> streaming ordered memory copies into the dumb buffer and never read from it.
> - `include/uapi/drm/drm.h`, `DRM_CAP_DUMB_PREFER_SHADOW`

So even Linux's fallback is: compose in RAM, copy into the scanout buffer, never
read back. Writing into a dumb buffer is fast; reading out of one is the slow
direction (`eighty-twenty.org/2025/03/06/kms-drm-dumb-buffers`, which measures
reads around a thousand times slower than RAM on an AMD GPU).

**Fuchsia, Scenic.** Clients do not hand over pixels per frame at all. They
submit content into a scene graph - images arrive through image pipes - and the
display coordinator composes that graph, in hardware where it can and in
software where it cannot. The copy, when there is one, happens once, in the
compositor, not once per client per frame.

**X11, MIT-SHM.** Without shared memory, every pixel a client draws travels
through the protocol connection into the server's buffer. The extension exists
to remove exactly that: the client draws into a shared segment the server reads
directly. Same lesson as the other two - the copy that matters is the one
between the producer's memory and the memory that is scanned out, and it is
removed by sharing the buffer, not by adding another.

## What we have

One address space, no GPU, no DMA, and a linear framebuffer the kernel can
already write to. No scanout address register we control, so no page flip: the
only way pixels reach the screen is a write into that framebuffer.

Today the compositor composes each layer into its own canvas and blits the
damaged regions into the framebuffer. That is one copy, in the direction the
DRM header calls fast, and it is the same path every software compositor takes.

Measured: the whole present is 6.7 ms of a 6.8 ms frame on this emulator, and
0.32 ns/px against 49.7 ns/px is the emulator factor - about 157x, so on real
hardware the same present is roughly 0.15 ms.

## The answer

**Option 1 is wrong and I am not building it.** It adds an offscreen canvas and
a copy that would not otherwise exist, to demonstrate a handoff. The handoff is
not what costs the frame; the copy into the framebuffer is, and that copy is
required by the hardware we have.

**The zero-copy path here is to stop copying the base layer.** The desktop
canvas is the size of the screen and is blitted to the screen every frame. If
the framebuffer itself is the desktop's canvas, that blit disappears: the
desktop draws where it is scanned out, which is what "direct render" means, and
it is legitimate precisely because nothing ever reads the framebuffer back. The
windows keep their canvases and keep their small blits.

That is also the honest way to make the desktop a client, and it fits stage 3:
the framebuffer becomes a memory object, granted to the compositor at startup;
present becomes a one-word call with no payload, so the display server knows a
frame is up without moving a pixel; and a process that was not granted the
object has no way to draw. The capability is the framebuffer, not a copy of it.

## What to measure when it is built

- the present line in the frame profile, before and after, over four boots at
  least: min, median, p90, max, count - the same shape as the baseline in
  `memory-objects.md`
- the frame total over the same boots
- whether the desktop still draws identically: the base layer moving from a
  canvas to the framebuffer must not change one pixel outside the panels, which
  is the same byte-identity check the glass work used

## What it costs, stated before it is built

- Tearing. Without a flip there is no way to show a whole frame at once; a
  region being repainted is visible while it is repainted. Every system without
  a flip has this, and the answer is a flip, not a second copy.
- The glass samples the backdrop out of the desktop canvas. If the desktop draws
  into the framebuffer, the glass samples the framebuffer instead. Same pixels,
  same result, but it has to be checked rather than assumed, and the check is a
  frame diff.

## Tearing, as a stated cost

Drawing into the scanout buffer means a region is visible while it is being
repainted. The window is the whole present: about 5.4 ms of a 16 ms frame, so
roughly a third of a frame, and during a drag it is the window's old position,
its new position and the shadow between them. A screenshot cannot show it
because a screenshot is taken between frames.

Fixing it needs a scanout address we control - a mode-setting driver, which is
the DRM/KMS role and not a small piece of work - or the second buffer and copy
that this change removed. It is a trade, made deliberately, not a defect that
was missed.

## The 1-2 level shift between the two builds: what it is not

Hypothesis: the base is blended onto a framebuffer that still holds the
previous frame, so every alpha composite pulls a level or two of the old frame
in. **Killed.** Two frames from the same boot, six seconds apart: 1,566 of
1,024,000 pixels differ, all of them inside the readouts (bounding box
190,82-1232,341 - uptime, frame time, ticks, clock), and the backdrop corner is
byte identical. A blend with the previous frame would accumulate; nothing
accumulates.

Where the shift between builds actually is, sampled every third pixel:

    region              nonzero samples   max   mean
    window (Ghimd)                    0     0   0.00
    main panel face                3650    219   1.38
    between panels                  743     11   2.84
    top backdrop                   4070      4   2.64
    left backdrop                  2500      9   4.35
    dock strip                     5856     32   4.60
    bottom bar                     8532    145   4.77

The window is byte identical because a window's pixels come from its own
canvas. Everything that differs is exactly what the base layer writes into the
target: the backplate copy and the glass over it. So the mechanism is in the
base pass's write, not in a blend with the previous frame.

The likely cause, to be confirmed: the old path converted twice (backplate ->
heap canvas of `u32` words -> framebuffer of the firmware's format) and the new
path converts once. A conversion done through an intermediate is not the same
arithmetic as a conversion done directly, and a level or two is exactly what
that difference looks like. It is testable: compare the backplate's format with
the framebuffer's, and check whether `copy_rect` takes its same-format fast path
in both cases or only one.

## Stage 2, built: the framebuffer is a capability

The framebuffer is a memory object now, created before the desktop draws and
mapped into the process that composes. The compositor's canvas is the address
the map returned, and a present is one word to a display thread - no pixels in
it, because the pixels are already in the object both sides hold.

The refusal, which is the point of the capability:

    display: framebuffer granted, handle 0X0000000000000003
    stranger: no handle maps, its table is empty

A thread in a second process tries every handle number the table could hold and
not one of them maps. The screen is not something that process can name, so it
cannot draw on it.

**What the handoff costs.** Three boots before it and three after, frame
profile line, p50 of each:

    before   present 5365, 5494, 5454     frame 5384, 5507, 5468
    after    present 5587, 5418, 5539     frame 5607, 5436, 5554

About 80 us at p50, roughly 1.5% of the frame, which is the same order as the
clock's 0.12 ms rendezvous and inside the run-to-run spread at this sample
size. QEMU TCG, no KVM.

**Pixel identity, done properly this time.** The earlier 1.66-level figure was
measured across two builds captured at different times; two boots of the *same*
build already differ by exactly 1 level everywhere on the backdrop, which is a
per-boot dither. Rebuilt the previous commit and captured it with the same
script and the same capture time:

    region              nonzero samples   max   mean
    window (Ghimd)                    0     0   0.00
    main panel face                 354  4700   0.59
    top backdrop                   3470  4270   1.62
    left backdrop                  2500  2500   2.75
    dock strip                     5856  5856   2.78
    bottom bar                     8526  9696   3.05

The window is byte identical and most of the backdrop sits at the 1-2 level
dither floor. The larger maxima are in the dock strip and the bottom bar, which
carry the pointer's hover highlight and the clock - both of which differ between
two boots of any build. So the change is pixel-neutral to within the noise this
machine produces between boots, and the earlier 1.66 was measurement confound,
not a rendering change.

**What is still on the target.** A window's backdrop is captured from
`desktop_canvas()`, which is the framebuffer now, so a window dragged over
another can capture that window's pixels. The panel glass does not have this
problem: `compositor.backdrop()` returns the backplate, a separate buffer. The
window capture is the remaining piece of work and it is why this is not yet
called finished.
