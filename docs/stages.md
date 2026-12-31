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

**Not working: no HID device is found at all.** A boot with `usb-kbd` and
`usb-mouse` attached to the same `qemu-xhci` controller alongside the stick prints
no USB input line, and the machine line still says:

    machine: input ps2 keyboard and mouse

`first_hid_port` in `kernel/src/drivers/xhci.rs` is where this starts. It requires
`speed == 3`, which is high speed only, and it returns the first match, so a
full-speed keyboard, a SuperSpeed mouse, or a second device on another port are
all invisible to it. The keyboard path behind it (`SET_PROTOCOL`, the idle rate,
the armed interrupt endpoint, the report buffer) exists and has never run against a
device, because no device was ever selected.

## 3. Network

**Unknown.** `kernel/src/drivers/net.rs` is 1786 lines and nothing in the stick
boot's log mentions a network device, because the boot passes `-nic none`. What it
drives, and whether it has ever carried a frame, is the next thing to establish.

## 4. The filesystem on a real disk, end to end

**Partly proven.** The FAT32 volume is read from an AHCI disk and from a USB
stick, and both are exercised by the fixture and sector tests. Writing has one
path proven (`files: the byte on the volume after the refused write is unchanged`)
and no test that writes, unmounts and reads back through the filesystem's own
structures after a fresh boot.

## 5. Sound: the HDA driver

**Unknown.** `kernel/src/drivers/hda.rs` is 625 lines. No boot in this repository
attaches an HDA device, so nothing in the driver has run against one.

## 6. Scaling: any screen size, worked out by the system

**Unknown.** Not looked at yet.

## 7. The browser, as a port of NetSurf

**Not started.**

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
