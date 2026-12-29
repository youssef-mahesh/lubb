# Memory objects: stage 1, the design before the code

Written 29 Dec 2026, after the handle table and the clock endpoint landed and
before any of this is implemented. Stage 2 (present through a memory object)
and stage 3 (the desktop in its own address space) depend on it, so the shape
and the cost decision are written down first.

## What a memory object is

A run of physical frames with a name. It is the only way one address space can
read memory it did not allocate, and it is created by whoever owns the frames -
the kernel, for now, because nothing in ring 3 can make frames exist yet.

The object is named by a handle in the creating process's table, which is the
table that landed in `737e810`. The frames do not move when the object is
granted: the grant copies the right, not the memory.

## Three operations, and what each one checks

- **create(frames) -> handle.** Kernel only for now. The frames come from the
  frame allocator and are owned by the object until the last handle is dropped.
- **grant(handle, process) -> handle.** The granter must hold the object, the
  receiver must exist, and the right lands in the receiver's table. This is the
  first grant that legitimately crosses a process boundary, which is why the
  handle table came first and why `CrossProcess` exists to be deleted here.
- **map(handle, address, permissions).** The frames appear at that address in
  the caller's address space, read-only unless the object was created writable.
  A handle that is not in the caller's table maps nothing.

## The refusal to prove

The same shape as the handle refusal: something tries and is told no, in the
boot log, rather than something that was never attempted.

1. A thread in a second process calls map on a number it guessed. Refused: the
   number names nothing in its table.
2. A thread that holds a read-only grant writes through the mapping. This one
   cannot be a boot line, because it is a page fault; it is asserted on the host
   as a permission decision, and the fault path is what stage 3 needs anyway.
3. The frames return to the allocator when the last handle is dropped, which is
   testable on the host without any of the above.

## Copy or map: the decision, and the number

**Small messages are copied. Buffers are mapped. The crossover is a page.**

- Measured, from the clock move: the rendezvous itself, one word each way, costs
  about **0.12 ms per frame** in the desktop - 6.68 ms to 6.80 ms with 62.50 fps
  unchanged, 771 frames. That is the primitive's cost with no payload at all,
  and it is the number any message design has to fit inside.
- Copying a small message is negligible against that. A 64-byte message is 16
  cache lines; at the emulator's memory factor in `NOTES.md` (traffic about 260x
  the host) that is microseconds against a 6.8 ms frame. This is reasoning from
  a known factor, not a measurement of its own.
- Copying a frame is not negligible and never will be: 1280x800 at four bytes is
  4 MB, and a copy of it per present would cost more than the entire frame
  budget. A buffer is therefore mapped, not copied.
- The crossover is a page because that is the granularity the frame allocator
  already hands out. Mapping costs an edit to the receiver's page tables: 1024
  entries for 4 MB at 4 KiB, or 2 at 2 MiB. That is why the display buffer will
  be allocated in 2 MiB runs when stage 2 gets there - the mapping cost is set
  by the granularity, not by the size.

## What the host tests will assert

The parts that need no hardware, in `crates/memory/tests/` or a new
`crates/abi/tests/` file, whichever owns the object once it exists:

- an object made of N frames maps N frames and not one more;
- mapping without the handle fails, and a guessed handle fails;
- the same handle number in another process's table does not name the object;
- a read-only grant refuses a write, as a permission decision;
- frames go back to the allocator when the last handle is dropped, and not
  before.

## What this does not decide

- Who may create a memory object from ring 3: nobody, for now.
- Whether map is its own syscall or an invocation on the handle. The
  recommendation in `syscalls.md` says capability invocation; this note does not
  settle it, and stage 2 will have to.
- How a fault on an unmapped or read-only page reaches the process that caused
  it. There is no process to report to until stage 3.

## Status, 29 Dec

Built and pushed:

- The object and the right, in the ABI, with six host tests (`d94ab58`). The
  one that matters: a read-only grant asked to narrow to read-write gets
  nothing back, so a holder cannot widen what it was given.
- The registry, in the kernel. One table per process names every kind of
  object, so a handle is either an endpoint or a memory object and dispatch is
  a match: a memory object handed to `call` is `WrongType`, not read as an
  endpoint index.
- The boot line, which is the part that makes this the machine's rule and not
  a library's:

      memory: two frames behind handle 0X0000000000000002
      memory: the holder counts frames 0X0000000000000002
      stranger: object refused 0X0000000000000001

  The boot thread creates an object over two frames the kernel owns and counts
  them; a thread in a second process guesses the same number and is refused
  with `BadHandle`, because the number is right in the other table and names
  nothing in its own.

Not built, and not pretended: the map, and with it the read-only write refusal
as a fault. A map needs an address space to map into, which is stage 3 by the
agreed order, so the refusal is a decision on the host rather than a fault on
the machine.
