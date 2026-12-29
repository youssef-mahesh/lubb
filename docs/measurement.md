# How a claim gets made

Every wrong statement in this kernel so far had the same shape: something the
code produced was believed without being compared to anything outside the code
that produced it.

- The firmware had "left the AHCI controller unassigned" - until the whole 64
  bytes of its configuration space were printed and BAR5 turned out to hold the
  address all along.
- The interrupt endpoint "received nothing" - until QEMU's own trace showed the
  controller kicking it, and a second boot without a USB keyboard showed the
  key had gone somewhere else entirely.
- Sector zero "read as zeros" - until the tail was printed and 0x55aa was
  there, because a GPT protective MBR really is zeros for its first sixty-four
  bytes.
- READ DMA EXT "completed with no data" - until the buffer was filled with 0xcc
  first, which is what separated "nothing arrived" from "zeros arrived".

So, the rule:

1. Print the raw thing. Not a summary of it, not a parsed field: the
   configuration space, the task file, the sector's tail, the checksum, the
   register. Numbers first, interpretation second.
2. Compare it to a source that did not come from this code. The image file on
   the host. QEMU's `-trace`. Python's `zlib`. The specification's own example.
   The monitor's device list.
3. If the two disagree, the code is wrong until proven otherwise - and the
   place they disagree is the bug.
4. When it cannot be checked here, say which machine or which tool would check
   it, and do not claim it.

A measurement with no second source is an opinion with a number attached.
