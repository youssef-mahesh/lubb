# The seven stages, and what each one's state actually is

Written 31 December 2026, after the capability model landed. Every line here is
read off a serial log or a file count, not assumed. Where something has not been
tried, it says so.

## 1. USB storage: a stick mounts and its filesystem is read

**Works, in the emulator.** A stick boot (QEMU 6.2, `qemu-xhci` with the image as
`usb-storage`, OVMF) prints:

    usb: mass storage initialised: interface class 8 subclass 6 protocol 0x50, so this is a bulk-only disk
    usb: port 1 is a disk, bulk in 0x81 1024 bytes, bulk out 0x2 1024 bytes
    usb: bot tag 2, cbw 31 bytes out, data 8 bytes in, csw signature 0x53425355, status 0
    usb: the disk is 131072 blocks of 512 bytes

and then reads the FAT32 volume on it: the 43 fixture lines and the sector tests
in the same log are reads through that disk. The second-transfer stall the driver
once had is the `transfer_index` in `Rings`: the controller keeps its own dequeue
pointer, so the CPU writes the next TRB at the next index rather than starting
again at the front, and the comment there records why.

**Not proven:** a real stick on real hardware. The emulator's usb-storage is a
well-behaved device; a stick that reports a different interface subclass, needs a
Reset Recovery, or answers a command with a stalled endpoint has not been tried.

## 2. USB HID keyboard and mouse

**Works, in the emulator, on a machine with no PS/2 controller.** The CI job
that boots with `i8042=off` and a USB keyboard, presses keys through the monitor
and reads the guest's own log, passes all thirteen of its assertions:

    machine: input usb only, no HID driver yet
    usb: port 6 is a candidate at speed 3
    usb: configuration 34 bytes, interface 0 class 3, interrupt in 0x81 8 bytes every 7
    usb: SET_PROTOCOL boot
    usb: SET_IDLE 0
    usb: armed trb 0x1de32000 status 0x8 control 0x30461
    usb: event kind 32, code 13
    usb: report modifiers 0x0, key 0

and the job was exempt from failing the build for a few hours on 1 January 2027
and then stopped being exempt in the commit that made it pass, which is what the
exemption said would happen.

Two defects were the last of it, and both are worth keeping in mind because they
were not in the keyboard:

1. `first_hid_port` required `speed == 3`, high speed only, on the reasoning that
   the keyboard was the high-speed device. A keyboard is full-speed on almost
   every machine ever built, so the driver sat behind a filter that could only
   ever find a device it had already found.
2. The event ring has one position and several consumers. The keyboard's poll
   reads it and puts back what it does not own in a `PENDING` queue;
   `Rings::pop_event` drains that queue first, and the bulk transfer wait was the
   one consumer that read the ring directly and never looked at it. With a stick
   and a keyboard on one controller, the poll could take the stick's completion
   and the transfer would wait out its 500 ms for an event that had already
   arrived. The line it printed said "0 ms, 501 events seen" because its two
   numbers were swapped; the truth was 501 ms and no events, and the fix was to
   drain the queue first (lubb 67fa2e3).

**Not proven:** a keyboard on real hardware, and a mouse. The mouse path shares
the report decoding but no mouse has been through it.

## 3. Network

**Works against QEMU's user-mode network, end to end.** The card is the Intel
82574L (`8086:10d3`), which is what QEMU's `e1000e` emulates; the boot finds it,
reads its MAC, brings both rings up, and then, in one boot:

    net: address 52:54:00:12:34:56
    net: rings up, 8 descriptors of 16 bytes, buffers of 2048
    net: arp reply from 10.0.2.2, which answers the request
    net: dhcp offer 10.0.2.15 mask 255.255.255.0 router 10.0.2.2 dns 10.0.2.3
    net: dhcp acknowledged 10.0.2.15, our address is ours
    net: icmp reply type 0, sequence 1, checksum verifies, payload comes back unchanged
    net: tcp syn/ack flags 0x12, ... which completes the handshake
    dns: answer type 1, class 1, ttl 239, address 172.66.147.243
    http: GET / to 172.66.147.243:80, 37 bytes of request
    http: status "HTTP/1.1 200 OK"
    http: closed, flags 0x11, acknowledgement 2038

The run needs a card on the command line, because the CI boot passes `-nic none`:

    -device e1000e,romfile=,netdev=n0 -netdev user,id=n0

`romfile=` is there because this QEMU's option ROMs are not installed; without it
the emulator refuses to start with "failed to find romfile efi-e1000e.rom".

Limits, stated rather than implied: one card and one driver, the 82574L; the receive
path is polled, not interrupt-driven; the TCP side is one handshake, one request and
one 512-byte response, with no retransmission or segmentation beyond that; and the
half-close the emulator's own service leaves open is legal and is reported as such.

**The stack above is gone, and the numbers above are the record of what it did.**
The hand-written ARP, DHCP, DNS, TCP and HTTP were deleted in f9946cd; smoltcp
(MIT) is the card's only owner now, and a program reaches it through three
syscalls. What the same stage prints today, from one boot:

    net: the address is 10.0.2.15 after 40 ms
    net: the name resolves to 104.20.23.154 after 72 ms
    net: connected to 104.20.23.154:443 after 1021 ms
    net: the program's connection is handle 7
    tls: handshake complete over the socket: TLSv1.3, TLS1-3-AES-256-GCM-SHA384, 1 attempts, checked against example.com

Timing, measured the same way each time (power-on to the fetched page painted,
QEMU 512M, e1000e through `-netdev`/`-device`, this host): **18 seconds** with
`no-selftests` on the kernel command line, 59 seconds with the kernel's own
disk self-tests in the same boot. Both are emulation on a developer host, not
the machine: a headline boot number for the real hardware is not available
until the real hardware boots it.

## 4. The filesystem on a real disk, end to end

**Done on the USB stick, which is the disk a real machine boots from.** The bulk-only
path had no write at all: `Volume::store` returned false for a USB disk, with a
comment saying so. It has WRITE(10) now, the mirror of the read - the sector copied
into the page the bulk transfers use, the command block sent, the data stage out.

Proven twice over, in the two directions that matter. In the guest, one boot writes a
file and reads it back through a second open, and the boot after that finds it:

    fs: wrote a file for the next boot and read it back, 1
    fs: the bytes that came back 33
    fs: the file an earlier boot wrote is there, 1
    fs: its bytes, as read back 33

And on the host, which is the check that does not come from the code that wrote it:

    $ mdir -i build/lubb-usb.img@@1048576 ::
    WRITTEST TXT        33 1980-00-00   0:00
    $ mtype -i build/lubb-usb.img@@1048576 ::/WRITTEST.TXT
    lubb wrote this sector by sector

`@@1048576` is the EFI system partition's start, 2048 sectors of 512 bytes, read from
`sfdisk -d` rather than assumed.

**Not proven:** a write that has to grow the file, cross a cluster boundary, or
allocate; a directory with no free entry; and the AHCI write path beyond the single
byte the refused-write test checks.

## 5. Sound: the HDA driver

**Works: the controller plays a tone, the command ring answers every verb, and the
emulator records it.** The defects, in the order they blocked each other:

1. `RIRBCTL` bit one is the response ring's DMA enable and bit zero is its interrupt
   enable. The driver wrote `0x01` and called it the DMA enable, so every response the
   codec gave was dropped at QEMU's `intel_hda_response` ("rirb dma disabled, drop
   codec response").
2. `CORBCTL` has the same two bits in the same order: bit one runs the command ring,
   bit zero is the memory error interrupt. The driver wrote `0x01` here too, so the
   ring took every write to its write pointer and read none of them. QEMU's
   `hw/audio/intel-hda-defs.h` says it in two lines - `ICH6_CORBCTL_RUN (1 << 1)`,
   `ICH6_RBCTL_DMA_EN (1 << 1)` - and its debug output said it in one: `0x01` gives
   `intel_hda_corb_run: !run`, `0x02` gives `corb ring empty`.
3. The response ring's registers were mapped two early: the write pointer at `0x5c`
   and the control byte at `0x5a`, which is `RINTCNT`. So the register read back as the
   write pointer was really the control byte, and the one that looked like a dead codec
   was the one nobody had written to.
4. `RINTCNT` is not an interrupt tuning knob on this controller: `intel_hda_corb_run`
   returns before it reads the first entry while `rirb_count == rirb_cnt`, and both are
   zero at reset. Linux writes one here in `azx_init_cmd_io`; without it the command
   ring consumes nothing however correct everything else is.
5. With one response per interrupt, the ring stops dead after exactly one verb unless
   software clears the response ring's status. The driver polls, so it clears `RIRBSTS`
   after each response - what an interrupt handler would do - and the count resets.
6. The pin reports an empty connection list (`hda: node 5 says its connection list is
   0x0`), so the walk from the pin had nowhere to go and stopped at the pin: the
   converter's amplifier was never unmuted and the pin was never told which converter it
   drives. The tone played anyway, because this codec's reset values happen to be
   permissive. The path now ends at the converter the widget walk found, and the log
   says `hda: the path from the pin 5 <- 1`.

Earlier defects, still in the driver and still explained there: the immediate command
interface needs the verb in `ICW` and then the busy bit in `ICS`, and the second write
is what sends it; `GET_PARAMETER 0x0a` returns the formats a widget *supports*, so the
format readback is `GET_STREAM_FORMAT` `0x0A00`; output streams are descriptors four to
seven, because QEMU's `intel_hda_xfer` looks for an output stream among `d->st + 4`; and
the amplifier was told to mute itself (`SET_AMP_GAIN_MUTE` with bit 15 set).

The proof is outside the driver, and it is two numbers rather than one. Which road the
verbs took:

    hda: verbs through the ring 20, through the immediate interface 0

and what the codec was given, from the emulator's own recording:

    $ qemu-system-x86_64 ... -device ich9-intel-hda \
        -device hda-duplex,audiodev=snd -audiodev wav,id=snd,path=/tmp/out.wav
    hda: played to position 46008 of 48000, status 0x24
    /tmp/out.wav: 20092 frames at 44100 Hz, 20816 of 40184 samples non-zero, peak 8000

8000 is the amplitude the kernel's triangle is computed at, so the number that proves
the sound is the sound's own number and not the driver's. The job that runs this is
`sound` in the system repository's `boot.yml`, one step per assertion.

**Not done:** one stream, one format, one tone; no mixer, no volume control, no
recording, no interrupt delivery (the driver polls the write pointer), and the
immediate command interface is still tried second, as a fallback, rather than removed.

## 6. Scaling: any screen size, and the system works it out itself

**Half done: the kernel half is measured, the desktop half is wired and not yet
measured on a frame.**

The window surface used to be two constants - `WIDTH = 320`, `HEIGHT = 200` - and
both sides of it had their own copy: the kernel mapped that many bytes and the
desktop read the surface at the same two numbers. Nothing consulted the screen, so
on any screen that was not the one the numbers were chosen on, three numbers
agreed with each other and none of them agreed with the machine. The compositor
also placed that window at (760, 120), which is inside a 1280x800 screen and hangs
off the right of a 1024x768 one.

`kernel/src/windows.rs` now takes the screen from the platform layer
(`set_screen`, called from `kernel_main` with the numbers the bootloader reported)
and works the surface out: half the screen each way - a quarter of the area, so a
compositor can put two side by side and two stacked - kept between 320x200 and
1280x800, rounded down to four pixels a row, and never larger than the screen
itself. The size is held per window, so `info` answers with the size that is
actually mapped, and a window asked for before any screen is known is refused
rather than given a size chosen for another machine.

Four boots, one resolution each, the same image, the same kernel (the line is the
kernel's own, printed once the framebuffer description has been read):

| screen the firmware gave | surface the kernel chose | frames |
| --- | --- | --- |
| 800x600 | 400x300 | 118 |
| 1024x768 | 512x384 | 192 |
| 1280x800 | 640x400 | 250 |
| 1920x1080 | 960x540 | 507 |

    windows: the screen is 800x600, so a window surface is 400x300 (118 frames), worked out from the screen rather than chosen
    windows: the screen is 1024x768, so a window surface is 512x384 (192 frames), worked out from the screen rather than chosen
    windows: the screen is 1280x800, so a window surface is 640x400 (250 frames), worked out from the screen rather than chosen
    windows: the screen is 1920x1080, so a window surface is 960x540 (507 frames), worked out from the screen rather than chosen

The frames are the arithmetic, not a second measurement: 400x300x4 is 480,000
bytes, 118 pages of 4096. The client program draws its two bands a quarter and
three quarters of the way down the surface it was given, so the same binary paints
a different picture on each of the four.

Two smaller things came out of the same reading:

- The mouse was clamped to 1280x800 by a static initialiser - a size nothing had
  measured. On a smaller screen the pointer could leave it; on a larger one it
  could not reach the edges. The default is now zero, which means "no screen yet",
  and the handler refuses to move a pointer it has no box for, says so once, and
  counts the packets it dropped.
- `abi::windows` facts were already three words - width, height, frames - and the
  desktop read only the third, then drew the surface at its own 320x200. It now
  takes the size from the kernel and places the window a margin in from the top
  right of the screen instead of at a fixed (760, 120).

**Fixed: the flag that decided how a program exits outlived its owner.** The
"process mode" flag said "a program is running as a process, so its exit ends the
thread" - and it was one global. A process set it, and when that process ended
the flag stayed on; the next program the loader entered *inline* (which has a
kernel frame to return to and must not end the thread) read it as its own, took
the process exit path, and finished the thread that had entered it. The run queue
was then empty and the machine halted. That is why the desktop never ran here
while it ran on a runner: it depends on whether a process happens to have exited
before the loader enters its own program.

The flag is now per thread: the scheduler saves it with the thread it belongs to
and restores it with the next one, the way it already carries the root and the
segment bases (`thread.rs`, `Scheduler::process`). With that, the loader's first
program returns to the kernel ("loader: the image returned, back on the kernel's
root") and the desktop runs.

**Frames, taken on this machine and looked at.** Both are attached to the report
that goes with this file; what they show:

- 1280x800: the desktop at one to one - the Overview panel with "Good afternoon,
  Youssef", uptime, frame time, the input, clock, storage, network and display
  rows, the two windows (Ghimd, 420x280, and lubb), the performance panel with
  its sparkline, the command bar and the clock. The display row reads
  "1280x800, 5120 bytes a row, 32 bits a pixel", and the kernel's own line before
  it says the surface is 640x400, 250 frames - both worked out from the screen.
- 1024x768: the same composition scaled to fit and centred, with black above and
  below, the display row reading "1024x768, 4096 bytes a row", and the kernel's
  line saying the surface is 512x384, 192 frames.

**A defect found on the way.** The first version of this note
said the kernel resumed the program's exit "with a return address of zero", and
that was wrong: the diagnostic read the wrong word of the saved frame. The switch
pushes six registers and returns into the seventh, so the return address is at
offset 48 and the line printed offset 40, which is the frame pointer. It printed
zero every time because the frame pointer is zero, not because the machine was
about to return to address zero. The offsets are fixed and the line now prints
both.

What the corrected line shows, and the real defect:

    thread: back to slot 0X0000000000000000
    thread: the return address on it 0XFFFFFFFF800061DD
    thread: back to slot 0X000000000000000D
    thread: the return address on it 0XFFFFFFFF8002753C
    thread: nothing else is ready, the finished slot was 0X000000000000000D

The boot thread (slot 0) is resumed correctly, and then a later thread, slot 13,
finishes with an empty run queue: the thread that was waiting for it is blocked
and nothing wakes it, so the machine halts. That is why a boot here never reaches
the desktop while a runner's does: the desktop's program loops and never exits,
but the small image the loader runs first does exit, and the boot stops on that
exit. A first attempt at the fix - waking the boot thread when the queue empties -
switched to a saved context that was not there and panicked in the scheduler, so
it was backed out rather than left in; the fix is to find out which thread was
waiting on slot 13 and why the exit does not wake it.

**The desktop's own frame, at four sizes, measured on the runner.** The system
repository's `boot` job boots at the shipped 1280x800, `scaling` rebuilds the image
with `limine.conf` asking for 1024x768, and `scaling-sizes` does the same for
800x600 and 1920x1080. Each job asserts, in separate steps, the kernel's surface
line for that screen, the desktop's canvas-versus-screen readback at zero, and the
border scan. One row a size:

| screen | kernel's surface | canvas vs screen | pixels on screen | bands top/bottom/left/right |
| --- | --- | --- | --- | --- |
| 800x600 | 400x300, 118 frames | 0 differ | 399,377 | 50 / 50 / 0 / 0 |
| 1024x768 | 512x384, 192 frames | 0 differ | 654,997 | 64 / 64 / 0 / 0 |
| 1280x800 | 640x400, 250 frames | 0 differ | 1,022,600 | 0 / 0 / 0 / 0 |
| 1920x1080 | 960x540, 507 frames | 0 differ | 1,022,600 | 0 / 0 / 0 / 0 (see below) |

**The composition stays a 1280x800 canvas, scaled to fit.** That is the decision,
taken after the alternative was put as a question rather than assumed: the canvas
is the compositor's own grant (`os/src/main.rs`, `SURFACE_PAGES = 1000`, "1280 x 800
x 4"), not a client window's, and the window grant that follows the screen
(`kernel/src/windows.rs`, capped at 1280x800) belongs to windows. A native layout at
each size would mean deciding what gives way at 960x540 - the right panel overhangs
by 296 px and the command bar sits 236 px below the screen - and that is a look
question for Youssef, not a threshold to bury in code. So the scale at each size is
written down here, and the type being soft at the small ones is on purpose:

| screen | scale | composition | bands |
| --- | --- | --- | --- |
| 800x600 | 0.625 | 800x500 | 50 top and bottom |
| 960x540 | 0.675 | 864x540 | 48 left and right (arithmetic, not a boot: the firmware has no 960x540 mode and fell back to 1280x800 when asked) |
| 1024x768 | 0.800 | 1024x640 | 64 top and bottom |
| 1280x800 | 1.000 | 1280x800 | none |
| 1920x1080 | 1.000 | 1280x800, centred at 320,140 | the margin is painted |

The size where the scaling actually bites is 800x600, at 0.625: that is the screen
the softness question has to answer for if it is ever asked, not 960x540, which is
neither a mode this firmware offers nor a common screen. 960x540 stays in the table
only as the arithmetic it is.

The readback is `report_frame` in `prog/desktop/src/main.rs`, and it is the same
claim at both paths now: at 1:1 a destination pixel maps back to the composition by
subtracting where it lands; scaled, it maps back through the same multiply-and-shift
`scale_rect` uses, so the comparison cannot disagree with the copy by rounding. The
desktop's line ends `drawn scaled` or `drawn one to one`, so a log says which path
produced the numbers. The bands are counted by `tools/check-borders.py` from the
dumped framebuffer: the rows and columns that hold nothing at all, which is the
question a person notices and a hash cannot answer.

**1920x1080 was three faults and one line.** The program's own log said the screen
was 1920x1080 with a 7680-byte row and that it was drawing 1280x800 at 320,140 -
and the frame still had its lit pixels in the top left corner, 0/280/0/640, with
389,110 pixels differing and the first at (1280,140). The surface it drew through
was the only thing that disagreed: at 1:1 the screen surface was declared 1280x800
whatever the screen was. At 1280x800 that is the same thing, which is why every
measurement before this one agreed with it. On a larger screen it was a surface
that lied about itself, and all three symptoms came out of that: the first-frame
fill covers `screen.width` by `screen.height`, so the margin was never painted;
`copy_rect` intersects the destination with the surface bounds, so the composition
at (320,140) was clipped and its last 320 columns dropped; and the readback walks
the destination rectangle with the real stride, so it read past those bounds. The
count never closed against a rectangle because it was not one - it was the tail of
a comparison between two different surfaces. The surface now takes
`screen_width`, `screen_height` and `screen_stride` on both paths.

The band scan cannot see the composition's edges at that size any more, because
the first-frame fill paints the whole margin in the corner colour and the scan
counts "lit" against black: 0/0/0/0 there says the screen is painted, not that the
composition is centred. What proves the placement at 1920x1080 is the log's own
`program: drawing 1280x800 at 320,140` together with a zero difference - the
comparison walks the rectangle the composition was placed in.

The deeper fault behind it is not in doubt: the kernel grants a window surface that
follows the screen (960x540 at 1920x1080), and the desktop composes a constant
1280x800. A composition that is a constant while the grant is not cannot be right at
any screen larger than the design, and making the desktop compose at the surface it
was granted is the next piece of work. It is not a reflow: the panels' proportions
follow the space they are given. If the design cannot survive 960x540 without
decisions about what collapses, that decision goes to Youssef rather than being made
quietly - the look is his.

**Not tried:** a screen smaller than 320x200, a screen whose stride is not four
times its width (the kernel reads the stride everywhere, but no boot here has had
one), and real hardware, where the firmware picks the mode.

**Not tried:** a screen smaller than 320x200, a screen whose stride is not four
times its width (the kernel reads the stride everywhere, but no boot here has had
one), and real hardware, where the firmware picks the mode.

### Why this machine could not take the picture

The frame has to come from a boot that reaches the desktop, and a boot here does
not, in the time I first gave it. The reason is speed, not a fault: mapping a
program's arena is one page-table walk per page, and under TCG that is about
twelve seconds per thousand pages (prints at every 1024 pages, from an
instrumented build: 0, 0x400, 0x800 ... 0x1c00 inside 95 seconds). A program is
given 8,192 arena pages, 1,000 surface pages and 1,024 stack pages, so one image
costs around two minutes of mapping before it runs a single instruction, and the
boot loads two images. Every "no frame" result earlier in this file came from
waiting 95 or 200 seconds, which is inside the mapping, not past it.

What this means for the check: the frame capture is not a thing this sandbox can
do in a bounded run. It runs in CI, where the same boot finishes in about two
minutes on a runner. The capture is a job on the ghimd branch, and the expected
frame is written from the boot that produced the PNGs, not from a boot here.

## 7. The browser: a browser, not a renderer for one page

**Target changed on 1 January 2027, in Youssef's words: "fix the browser so it works
as a browser, normally and completely - forget about my page."** His site stops being
the specification. It becomes one page in a test set. The feature list comes from what
an ordinary page uses, and every claim is paired with a frame or a sampled number, on
more than one page.

What the browser is made of: **Lexbor** for HTML (BSD-2-Clause), **litehtml** for CSS
layout (BSD-3-Clause), a 4,401-line port in `prog/browser/port` implementing
litehtml's `document_container`, and a Rust paint interface of `ghimd_paint_rect`,
`ghimd_paint_image`, `ghimd_paint_text` plus a webp decoder. No JavaScript engine.

### The instrument

A **probe page**: HTML with a known answer, built for one boot, sampled out of the
screendump in 255 levels, and committed next to the answer it gave. The two that
exist are the model: `prog/browser/page/gradient-probe.html` (five boxes, every
sampled value within 1-2 of the arithmetic, plus a solid control that excludes the
paint path) and `prog/browser/page/media-probe.html` (three media query forms, one
colour each). A probe is used by pointing `const PAGE` in `prog/browser/src/main.rs`
at it for one build and pointing it back afterwards.

### Order of work

1. **The CSS surface that needs no offscreen layer**: border-radius on fills and
   borders, box-shadow, position: fixed, clip-path, conic gradients, masks written in
   classes rather than style attributes.
   Done so far: box-shadow (patch 0003), position: fixed (already correct in the
   port; proved rather than changed, `fixed-probe.html`), clip-path (patch 0004,
   `clip-path-probe.html`: inset, rounded inset, polygon, circle, ellipse and a
   clipped parent's child all sampled where the header predicted them; text under a
   clip is cut to the shape's bounding box, measured on `text-clip-probe.html`: a
   rectangle cuts text exactly (0 dark pixels past its edge) and a rounded shape
   leaves 104 dark pixels outside itself but inside its box, which is the
   approximation the offscreen layer removes). Patch 0004 is inert on his page: the
   only clip-path in it is Tailwind's .sr-only, no element pushes one, and the
   frames with and without the patch are byte identical. Mask-image (patch 0005)
   now reaches the engine from class rules as well as from style attributes, proved
   on `mask-class-probe.html`: the class-sourced mask and the inline one are
   pixel-identical over 40000 pixels, and both differ from the unmasked control by
   9160 pixels. On his page it changes no visible pixel yet - nine more mask
   declarations are now seen and all nine are declined by the fold's own rule (one
   image and no text), which is the case the offscreen layer exists for. Each on a neutral probe page, not on his
   page. In litehtml's property table none of these exist except border-radius, so
   each is a patch to the vendored engine built up one property at a time, each
   proved before the next is added, so a regression bisects to a property. For every
   property the patch notes say whether it is a table entry or a real port change,
   and one sentence on what the browser still does not do with it: a property that is
   parsed and then ignored is worse than one that is missing, because the page looks
   nearly right.
2. **The offscreen layer, and the three things queued behind it.**
   Started: the layer itself is in (ghimd de3cb8b, patch 0006 for `opacity`, design
   in `docs/browser-offscreen-layer.md`). The blend's acceptance test passed before
   any customer was looked at - a group at full strength against the same content
   with no group, 40000 pixels identical, 0 different, with a real buffer allocated
   and composited. Opacity as group compositing is the first customer and it is
   proved: the overlap of two half-covered children is (127,127,255), which is the
   group composited once, not the (127,63,191) a per-primitive alpha would give.
   Known limitation, measured: an absolutely positioned descendant is drawn after
   its parent's group has closed, so it escapes the group. Blurred shadows, filters
   and text inside a mask are still to do. These are the
   properties that cannot be drawn correctly by painting each primitive directly onto
   the screen, and they are named together here so the layer is designed once against
   three known customers instead of being rediscovered by each in turn:
   - `opacity` - group compositing, not a per-primitive alpha: a parent at 0.5 with
     two overlapping opaque children shows the overlap through itself, and
     multiplying each primitive's alpha gives a different picture wherever children
     overlap, which on an ordinary page is most of the time.
   - `filter` - a blur is a convolution over a region, not spans.
   - text inside a masked subtree - a mask applies to the subtree's rendered result,
     and text is rendered by a different paint call than the images the fold covers.
   Everything that does not need the layer goes first, which is why item 1 exists.
3. **Input, before JavaScript.** The browser has no input path at all today:
   `on_mouse_event` is an empty stub and nothing reads a key. The platform has it -
   a program reads key events from the ring in the machine page exactly as the
   desktop does (`abi::machine::decode_key`) - so this is plumbing, not new
   capability. It comes before JavaScript because a script that cannot see a click or
   a keystroke is a script that runs once at load, which is not a browser.
4. **JavaScript**, as a comparison with numbers before any code: QuickJS (MIT)
   against Boa (MIT) and anything else permissively licensed and small enough -
   how it is called from Rust, what it needs from the platform (time, randomness,
   allocation), how much the image grows, how much of the language it passes, and
   whether a document and a DOM shim can be handed to it without a browser framework.
   A recommendation, not a choice made alone.
5. **What makes it a browser and appears on no feature list**: form controls that
   accept typing, scrolling, following a link, going back.

### What is done and measured

- Linear and radial gradients, drawn as runs of one colour per row, proved by
  `gradient-probe.html` (ghimd b6a8556).
- `mask-image` written in a style attribute folds into the alpha of every image in
  the masked subtree, which is exact: a mask is a function of position and each image
  is painted separately (ghimd 9ea1b6c). Five wrappers fold on his page; 9 of its 19
  declarations are in style attributes, 10 are in classes and are not read; a masked
  element holding text needs an offscreen layer.
- **The fade was measured twice, and the second measurement is the one that counts.**
  Against a frame with no mask code the right edge looked like it stopped at 0.30 of
  its unmasked brightness instead of reaching zero. The masks themselves multiply to
  **0.007** there - the fold prints each mask's factor at the image's centre, its
  right edge and near its bottom, and the product of the three - so the photograph is
  gone and what the 0.30 was showing is the space photograph underneath it: two
  different things compared, not a fade that failed. The same instrument says the band
  near the bottom brightens because the photo is 0.400 opaque there on the two
  background copies and 0.210 on the portrait, which is what the stylesheet's own
  stops ask for (ghimd 2d7635a).
- **A separate defect, not a mask one:** a horizontal seam across the photograph,
  visible in frames from before any mask code existed. Its own line, so it is not
  lost inside a mask report.
- `position: fixed` **already works and needed no code**: litehtml has it in its table
  and honours it. Proved by `fixed-probe.html`, which asks the question that is
  measurable without scrolling - a fixed element inside a positioned ancestor - and
  answers it in four samples: the fixed bar at (20,20) while its parent sits at
  (200,300), the absolute child beside it at (220,320), the container's own grey at
  (400,400), white outside both. What it does not say, because it cannot, is what
  fixed will mean once the document scrolls: there is no scrolling, so everything
  below the screen is not drawn (ghimd 880cc01).
- The stylesheet's media queries were measured because the layout numbers depend on
  them: litehtml understands the range syntax `@media (width>=80rem)` as well as
  `(min-width:1280px)`, so `xl:` rules are in force (`media-probe.html`).
- The browser builds on this machine in 16 s after a port edit and 50 s cold, because
  its build script now keeps its objects in `target/cobj` (ghimd c7d8926), so a gap
  costs a boot rather than a CI round trip.

### Where his page stands, as one page among several

It renders: type, colours, images, the hero photograph dissolving into the page on
three sides, the trust line from a real TLS 1.3 handshake. Its remaining gaps were
counted on 1 January and are now a subset of the general list above: 82 transforms,
20 filters, 10 box-shadows, 4 `position: fixed`, 1 `clip-path`, 10 class-sourced
masks, 3 script tags, 130 transitions and 11 animations (no frame clock), and 2
`backdrop-filter`. Flex and grid are litehtml's CSS subset, not this tree's work.


## The order, and the rule

The stages run in the order above. A stage is done when the emulator shows it and
the proof is a log line rather than a summary, and each one is merged to the
default branch on its own, green.

### What stage 2 has found so far, and what it is blocked on

The keyboard is discovered, addressed, its HID interface read (class 3, interrupt IN
0x81, eight bytes), its endpoint configured and running, and one transfer armed:

    usb: port 6 slot 1 vendor 0x627 product 0x1 usb 2.0, class 0
    usb: configuration 34 bytes, interface 0 class 3, interrupt in 0x81 8 bytes every 7
    usb: configure endpoint, code 1
    usb: SET_PROTOCOL boot
    usb: SET_IDLE 0
    usb: armed trb 0x1e0b4000 status 0x8 control 0x30461
    usb: endpoint one in state 1, trb status 0x8

Five defects were found and fixed on the way, each a real violation: the discovery
filter that only looked for high-speed devices, the device context array written at
entry one for every slot, the transfer index shared between devices, the missing
interrupt-on-completion bit, the missing endpoint id in the transfer TRB, the wrong
add flags that configured endpoint one *out*, and the input context offset that put
the endpoint's context in the wrong place.

**The block:** no report arrives, and the emulator cannot be made to send one. A key
injected through the monitor - `sendkey a`, or QMP `input-send-event` - never reaches
either keyboard: with the PS/2 drain instrumented, two drains happen at boot and none
after the injection, and the USB endpoint's TRB stays armed. QMP refuses the
device-directed form outright: "Device usb-kbd (head 0) is not bound to a QemuConsole".
This QEMU 6.2 build has no `i8042` machine property, so the PS/2 keyboard cannot be
turned off to make the USB one the active input handler.

So the driver's remaining question - does the controller execute the armed transfer
when the device has something to say - cannot be answered in this environment. It
needs one of: a machine with a USB keyboard and a person to press a key, a QEMU new
enough to have `-machine q35,i8042=off`, or a QEMU built with USB input binding to a
console that `input-send-event` can address.

**The third of those is now a job, and it is unverified.** The second answer above
is the one CI can give: the `usb-keyboard` job runs in a container with a newer
QEMU, asks for `-machine q35,i8042=off` with a `usb-kbd` on the xHCI controller,
sends three keys through the monitor, and checks the guest's own lines - the device
discovered, the interrupt transfer armed, the event ring polled, and a decoded
report. It has not run yet: it is queued behind the boot job, and this machine
cannot run it at all (its QEMU has no `i8042` property, which is the whole reason
the job exists). Until it has run and printed its evidence, stage 2 is still
**blocked**, not done - the difference is that the block is now a job that can
answer it rather than a sentence saying nobody can.

What *is* known here: with a `usb-kbd` on the controller alongside the stick, this
kernel finds it ("usb: port 6 is a candidate at speed 3"), configures it and arms
the transfer ("usb: armed trb 0x1e0b1000 ..."), and the input line still says ps2
because this machine has a PS/2 controller that answered. That is discovery and
configuration proved; the report is not.
