# The desktop in its own space: what it actually takes

Written 29 Dec 2026, after the machine ran on a second root and a ring 3
program ran in a space of its own. This is the honest decomposition of the next
step, because "move the desktop into its own address space" is not one commit
and pretending otherwise would produce a commit that looks like the thing
without being it.

## What is true today

- The machine can run on a root that carries the kernel's entries plus one page
  of its own, and come back: `space: running on the second root, its page at
  0X0000008000000000`, a write read back through it, then the kernel's root
  again with the address absent.
- A ring 3 program runs in a space of its own: a fresh root, its three pages
  mapped into that root after the switch, `user: hello from ring 3`, and a
  return to the kernel on the kernel's root.
- The desktop is **kernel code**: the `desktop` crate is linked into the kernel
  binary and runs on the boot thread, in the kernel's space, in ring 0. It
  draws into a framebuffer it holds as a granted memory object and asks the
  clock and display through endpoints, but it is not a process.

So the isolation the whole line of work is for does not exist yet for the
desktop. What exists is the machinery that will carry it.

## The three pieces, in the order they have to happen

**1. The desktop as a program.** The crate has to build for the user target,
with its own entry point and linker script, and stop depending on anything that
is only available inside the kernel. Today it reaches `kernel::memory`,
`kernel::arch::clock`, the heap and the boot handover through the crate graph.
Each of those has to become either a service call through a handle or a mapped
object.

**2. A loader.** The kernel maps a program image into a fresh space - text
read-execute, data read-write, a stack - and enters ring 3 at its entry. The
pieces exist (`build_kernel_space`, `map_user_page`, `fill_frame`,
`enter_user`) and the demo assembles a program by hand; a loader takes bytes and
does the same. Small, and testable with a program that prints and exits.

**3. The services the desktop needs, from the other side.** Clock and display
are already endpoints, so they need a client implementation on the program side
rather than a trait implemented in the kernel. Input, storage and power are
called directly today and would each need the same treatment. This is the piece
that decides how big the move really is: it is not the address space, it is the
surface the desktop touches.

## What must stay true while it happens

- The desktop boots into what he sees now, after every commit. Each of the three
  pieces can be landed with the desktop still in the kernel; the move happens
  only when all three are in.
- The framebuffer stays the capability that matters: a process without the grant
  cannot draw, which is already proven by a thread that maps nothing.
- No fake: a root that carries the kernel's mappings and runs kernel code is not
  a process, and the doc should not call it one.

## The honest estimate

Piece 2 is a run. Piece 1 is one or two, depending on how much of the desktop's
dependency on the kernel is real work versus plumbing. Piece 3 is the one that
can surprise: it is the list of everything the desktop touches, and nobody has
written that list down yet.
