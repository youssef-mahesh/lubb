# The flags a page carries, and why they matter for the framebuffer

Written 29 Dec 2026, after the paint measured 1490 ms in the kernel and 1619 ms in
the program over the same buffer. The question was whether the program's pages
inherit something slower than the kernel's.

## What the program's pages carry

`map_user_page` sets `PRESENT | USER`, adds `WRITABLE` when the image asks for
it, and adds `NX` when it does not ask for execution. It sets no cache bits at
all, so the surface a program paints on is **write-back**: ordinary cached
memory. That is the same kind of memory the kernel paints its own buffers into,
which is why the two times came out within 9% of each other.

## What the framebuffer carries

The framebuffer is mapped by `map_mmio`, and the boot log prints the flags it
gets:

    framebuffer -> 0X00000000C0000000 2M flags 0X000000000000108B

Read out: present, writable, **PWT** (bit 3, write-through), the huge-page bit
(bit 7, a 2 MiB page), and the physical address. PWT on device memory is what
makes it write-combining rather than cached, which is what a scan-out buffer
needs: writes go out in bursts and nothing reads them back.

## The rule that follows

A program given the framebuffer must get **PWT on its own pages too**. A
write-back mapping of a device buffer is the failure nobody can explain later:
correct pixels, wrong speed, and a cache that has to be flushed before the
display sees anything. `map_user_page` cannot express this today - it takes
`writable` and `executable` and nothing about cache behaviour - so the
framebuffer object needs its own mapping call that takes the flags rather than
borrowing the one written for ordinary memory.

The same rule in the other direction: a surface a program paints on and the
display does not scan out should stay write-back. Making everything
write-combining would slow the paint down for no reason, because a
write-combining buffer cannot be read back cheaply and the glass reads what it
has drawn.
