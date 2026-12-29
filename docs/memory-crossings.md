# Memory that two agents touch

Twice in one day a defect in this tree turned out to be the same thing: a
reference held over memory that something else writes. Once in the program's
panel buffers, once over the machine page. Both looked like a wrong value or a
panic in a place that moved when unrelated code moved, and both were the
compiler being entitled to assume something that was not true.

The rule this tree follows now:

> A `&[T]` or a `&mut T` is a promise about memory. Never make that promise
> over memory another agent writes. Read it a word at a time with
> `read_volatile`, or do not hold it across a call that could write it.

Two ways to break it, both seen here:

1. **A shared reference over a page the machine rewrites.** `&[u64]` over the
   machine page while the kernel wrote it from the timer interrupt. The
   optimizer may read a slot once and keep it in a register; the panic that
   moved between builds was that assumption being exercised.
2. **A `&mut` borrow of a whole region that outlives the slices it hands out.**
   An arena taking `&mut self` and returning `&'static mut` slices is a
   `noalias` claim over the whole run, and the slices break it. Both arenas now
   keep their cursor in a `Cell` and hand out from `&self`.

## Every crossing in the tree, and how it is handled

| Memory | Who writes | Who reads | How |
| --- | --- | --- | --- |
| Machine page, 0x70000000 | kernel, from the timer interrupt, through the direct map | the program, read-only mapping | `Page::read`, one `read_volatile` a slot. Named slots in `abi::machine`. |
| Program's arena, 0x60000000 | the program only | the program | `Bump` with a `Cell` cursor, `&self` handout. |
| Kernel heap | the kernel only | the kernel | `Heap` with a `Cell` cursor, `&self` handout. |
| Framebuffer, mapped for the program at 0x54000000 | the program (through its `Surface`) | the program's own frame summary | volatile reads in the summary loop. The kernel does not paint it any more. |
| The comparison surface, 0x58000000 | the program now; the kernel used to | whoever measures | **open**: both sides can still write this frame, which is the shape above. It exists for the same-buffer timing comparison and should be retired or made single-writer. |
| A program's buffer, read by `DEBUG_WRITE` | the program | the kernel | **open**: `syscall.rs` builds a `&[u8]` over the caller's pointer and prints it. The program is not running while the kernel prints, so it is safe today by scheduling rather than by construction - a `read_volatile` loop would make it safe by construction. |

## What is not a crossing

- `kernel::memory::direct(physical)` and the boot structures: the kernel's own,
  written once before anything else runs.
- The ELF image bytes: read-only, mapped from the ISO.
- Anything inside one agent: a single writer cannot race itself on one core.

## The rule for the next page

When a new page or buffer is shared, say in one line who writes it and who
reads it, and make the reader's access volatile if the writer can run at any
time. If both sides can write, it is not a channel; it is a race with no owner.
