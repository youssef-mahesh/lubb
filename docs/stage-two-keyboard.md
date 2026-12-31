# Stage two, proved: a USB keyboard on a machine with no PS/2 controller

The kernel's HID driver was written and could not be proved here. The QEMU on
this machine is 6.2, it has no `i8042` machine property, so it cannot be asked
for a machine without a PS/2 controller, and without that the USB path is never
the only input path. The driver got as far as configuring the endpoint and arming
the transfer, and no report ever arrived.

The runner has a newer QEMU, the property, and a keyboard that sends real
reports. The job `a keyboard on a machine with no PS/2 controller` boots the
image with `-machine q35,i8042=off`, attaches a USB keyboard, presses keys
through the monitor, and then asserts one thing per step so that a failure names
itself instead of saying "the keyboard does not work".

## The run that proved it

Run 53043635306 of the `boot` workflow, commit fd5e314 of the system and 211cc47
of the kernel. Every step of the job, in order:

    boot it with no PS/2 controller and a USB keyboard, and press keys  success
    the machine has no PS/2 controller and says so                     success
    the keyboard was discovered on a port                              success
    the interrupt endpoint was armed                                   success
    the event ring is being polled                                     success
    a key report reached the kernel                                    success
    the keyboard path reported no defect                               success

The guest's own serial log, from the artifact the job hands back:

    machine: input usb only, no HID driver yet
    usb: port 6 is a candidate at speed 3
    usb: port 6 slot 1 vendor 0x627 product 0x1 usb 2.0, class 0
    usb: configuration 34 bytes, interface 0 class 3, interrupt in 0x81 8 bytes every 7
    usb: set configuration, code 1
    usb: configure endpoint, code 1
    usb: SET_PROTOCOL boot
    usb: armed trb ...
    usb: poll running, events 16, reports 16
    usb: report modifiers 0x0, key 4     (sixteen of these, one per key pressed)

`key reports decoded: 16`, where the run before the fix said `0`.

## What the first run of the job found

The job ran for the first time on run 53042611813, and it failed at
`a key report reached the kernel` with `key reports decoded: 0`. The serial log
carried sixteen lines of `usb: event kind 32, code 13` and no report line.

Code 13 is Short Packet. On an interrupt IN endpoint that is the *normal*
completion: the keyboard sends its eight bytes and the transfer ends as soon as
they are in, so the transfer is shorter than the buffer and the controller says
so. `poll()` in `kernel/src/drivers/xhci.rs` treated only code 1 (Success) as a
report, so every report was discarded after a transfer that had in fact
succeeded. The bulk path in the same file had accepted 1 or 13 for months, with a
comment saying why, which is why the disk worked and the keyboard did not.

The fix is one condition. It is worth noting what found it: not a debugger, not a
guess, but a step name in public that said which of six assertions was false,
followed by a log that named the completion code.

## Why this is the shape for the rest

A driver that cannot be run where it is written is not proved by the machine it
was written on. The step-per-assertion split is what made the runner's answer
readable without rights to its log, and the artifact hand-back is what made the
evidence quotable afterwards. Both are cheap; both were the difference between
"unproven" and a defect with a line number.
