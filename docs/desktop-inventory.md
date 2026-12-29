# What the desktop touches: the inventory

Written 29 Dec 2026, counted from the tree rather than estimated. The question
was how much of the kernel the desktop program reaches, because that number is
what says whether moving it out is a week or a month.

## The headline: the desktop crate touches nothing

`desktop/Cargo.toml` depends on `abi`, `tokens`, `gfx`, `glass`, `motion`, `ty`,
`widgets` and `kit`. It does not depend on the kernel, and `grep -rho
'kernel::[a-zA-Z_:]*' desktop/src` returns nothing at all. The desktop is
already a program that knows only the ABI.

What is not a program yet is the thing that drives it: `os/src/main.rs`, 1,920
lines that do the boot and then run the frame loop. That file is the program
that has to leave, and the count below is its count.

## The count, from the file

Frame loop and everything after it (line 1370 on): **31 call sites across 9
distinct kernel paths**. Of those 9, five are in thread-entry code that is part
of the kernel's own demo rather than the desktop program. The desktop program
proper - the frame loop and the two service clients - touches **6 distinct
kernel APIs**:

| # | API | Sites | Where | Becomes |
|---|-----|-------|-------|---------|
| 1 | `memory::print_line` | 11 | frame profile line, boot lines | a `DEBUG_WRITE` call (number 60) |
| 2 | `ipc::System` | 10 | `ClockClient`, `DisplayClient`, the demo threads | already the primitive: handles plus the three IPC numbers |
| 3 | `core::interrupts::{total, line, poll_ticks, poll_worst}` and the three vector constants | 8 | the stats panel and the timer-stall check | one stats endpoint |
| 4 | `memory::stats` | 1 | the MEMORY panel | the same stats endpoint |
| 5 | `heap::Heap` | 3 | claiming the buffers at boot | mapped memory objects, plus an allocator on the program side |
| 6 | `arch::clock::wall_now` | 1 | inside the clock server | nothing: it is kernel-side and stays there |

So: **4 things to build** - a debug write, a stats endpoint, mapped buffers
with an allocator, and the two service clients that already exist in shape -
and 1 that is already done.

## The heap, separated, because it is a different kind of work

The desktop allocates nothing per frame. What it needs memory for is claimed
once, at boot, in `buffers()`: the backplate, the desktop canvas, two window
canvases, the shadow buffers, and four panel surfaces. In a program those become
memory objects the kernel grants, mapped into the program's space, and the
program needs an allocator over them - a bump allocator over one granted region
is enough for buffers this size, and it is not the same work as turning a call
into a message.

Counted separately: **1 heap claim and 6 buffer sets**, none of them per frame.

## The services, from the other side

`Services` holds five: input, clock, storage, display, power. Clock and display
are endpoints today, so the program needs a client implementation of two traits
it already implements against a struct. Input, storage and power are still
kernel structs behind the `abi::service` traits, and each would need the same
treatment - three more endpoints, or three more endpoints' worth of work.

That is the honest size of it: **6 kernel APIs and 3 services**, on top of the
desktop crate that already needs nothing.

## What this does not include

Not counted, because it is not called today: a filesystem (the storage panel is
a mock), sound, and anything the desktop would need if it grew. A list padded
with maybes is a list nobody can act on.
