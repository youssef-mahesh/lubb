# What the capability checks cost, on the emulator

Measured 31 December 2026, on `master` after the capability model landed.

## What was measured, and how

`capability_cost_check` in `os/src/main.rs` runs at boot, after the other
capability checks and after the volume is up. For each figure it calls one
operation 256 times, taking a `rdtsc` delta around each call, then prints the
median, the 95th percentile and the smallest of those 256 samples to the serial
port as `cost:` lines. Sixteen calls run before the first sample is recorded, so
the first call through a path, which pays for caches and branch prediction, is not
in the numbers.

Every figure is printed next to a baseline taken the same way with an empty loop
body, because the loop and the two `rdtsc` reads are part of every sample.

Three separate boots were run. The table gives each boot's median of its own 256
samples, and the median across the three boots.

| operation | boot 1 median | boot 2 | boot 3 | median of boots | p95 per boot |
| --- | --- | --- | --- | --- | --- |
| the loop with nothing in it | 80 | 64 | 64 | 64 | 94, 68, 68 |
| a permitted window map check | 194 | 150 | 148 | 150 | 214, 164, 154 |
| a refused window map check | 190 | 146 | 148 | 148 | 198, 168, 152 |
| a permitted file read check | 242 | 184 | 182 | 184 | 288, 188, 186 |
| a handle across processes | 872 | 590 | 616 | 616 | 1070, 994, 698 |

Ticks of the time stamp counter, as the emulator counts them.

## The environment, stated

- QEMU 6.2, `-accel tcg`, OVMF firmware, no KVM, no `perf` in this environment.
- The kernel is the one `build.sh` produces for the stick image: release,
  `opt-level = 2`, `debug = true`, the boot's own linker script.
- The time stamp counter is emulated with the rest of the machine, so these are
  not hardware cycles and are not a cycle count for any real processor. What
  survives the emulator is the shape: which operations cost more than which, and
  how a check compares with the loop that carries it.

## What the numbers say, and what they do not

A permitted check and a refused check cost the same: 150 ticks against 148, and
their p95s are within noise of each other. That is the property worth having - a
refusal is not a shortcut and permission is not a slow path - and it is the one
the numbers here support.

The file read check costs more than the window map check, 184 against 150,
because the file path resolves the object and then matches it to a file before
handing it out, where the window path matches it to a surface. Both are the same
`resolve` and the same rights comparison underneath.

The transfer figure, 616, is not the cost of the transfer alone. The loop empties
the receiver's handle table before each sample with `close_all`, because the table
holds eight handles and the ninth transfer in a row would measure a refusal. That
emptying is inside the measured window, so the figure is "a transfer into a table
that was just emptied", and it is the upper bound rather than the cost of the
eight steps by themselves.

One figure is deliberately missing: a refused *file* write. Its refusal path
prints which check refused and the numbers it compared, six lines to the serial
port, and a loop that includes the serial port measures the serial port - it came
out at 767,000 ticks against 262 for the permitted path, which is the print, not
the check. The refused window map stands for it: same `resolve`, same rights
comparison, nothing printed.

## What this is not

It is not a headline boot number, and nothing here should be quoted as one. The
kernel boots in QEMU in tens of seconds of emulated time, which says nothing about
a machine; the number that matters for the boot is measured on real hardware, with
`rdtsc` and a serial timestamp, and it is not in this document because that
hardware has not run this kernel yet.

It is also not a claim that the model is free. It is a claim that a capability
check costs about twice an empty loop on this emulator, that refusing costs the
same as permitting, and that the figures can be taken again from any boot's serial
log by anyone who wants to disagree.
