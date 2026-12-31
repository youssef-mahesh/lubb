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

**In progress, and the codec answers.** With `-device ich9-intel-hda -device
hda-duplex` the driver finds the controller, reads its capabilities (4 output
streams, 4 input), resets it, brings both rings up, and sends commands. Three
defects found, in the order they blocked each other:

1. `RIRBCTL` bit zero is the response ring's DMA enable, the same as `CORBCTL` bit
   zero is the command ring's. The driver wrote bit one, which is the interrupt
   control, so the controller took every command and wrote no response anywhere.
2. The command ring's write pointer names the **last entry written**, and the
   controller reads the entry after it - QEMU's `intel_hda_corb_run` reads at
   `corb_rp + 1` and then sets `corb_rp` to that. The driver wrote at the pointer
   and moved it afterwards, so the command sat at an entry nothing would read.
3. The immediate command interface needs two writes: the verb into ICW, then the
   busy bit into ICS, and the second one is what sends it. Writing ICW alone leaves
   the word in a register nobody reads.

With the third fixed, the codec answers:

    hda: the immediate command interface says vendor 0x1af40022

0x1af4 is QEMU's own vendor id and 0x0022 its duplex codec, so the codec is alive
and the immediate interface reaches it. The command ring still does not answer:

    hda: after: corbrp 0x0 rirbwp 0x0 corbsts 0x0 rirbsts 0x0
    hda: rirb wp stayed at 0x0, ring holds 0x0 0x0 0x0 0x0 0x0 0x0 0x0 0x0
    hda: codec 0 vendor 0xffffffff subsystem 0xffffffff, root nodes 0xffffffff
    hda: DEFECT, the command ring never answered

With the immediate interface answering, every verb now goes through it and the codec
walk works:

    hda: codec 0 vendor 0x1af40022 subsystem 0x1af40022, root nodes 0x10001
    hda: node 1 type 0 caps 0x0, which is an output converter
    hda: node 5 type 4 caps 0x400001, which is a pin complex
    hda: the path from the pin 5
    hda: stream running, 48000 bytes, status 0x20
    hda: played to position 0 of 48000, status 0x20

Two more defects found and fixed in the stream: SET_CONVERTER_STREAM_CHANNEL was
given 0x10, which is tag zero going *in* on an output converter, and the buffer
descriptor's length and flags were written at bytes 16 and 24 - the *second*
descriptor's address and length - so the first descriptor's length stayed zero.

Two more found: the pin was never told which of its connections to drive
(SET_CONVERTER_SELECT), and the format was "checked" with GET_PARAMETER 0x0a, which
returns the formats the widget *supports*, so every format looked wrong. With both
fixed the converter reads back the format it was given:

    hda: converter 1 says its format is 0x11, which is the one asked for

The stream still does not consume. Its registers, read back after starting it:

    hda: descriptor says 0x1e0a8000 0x0 0xbb80 0x1
    hda: sd ctl 0x20000002   sd sts 0x20   sd lpib 0x0
    hda: sd cbl 0xbb80       sd lvi 0x0    sd fmt 0x11
    hda: sd bdpl 0x1e0a7000  sd bdpu 0x0

The descriptor is a valid one - the samples' frame, zero, 48000 bytes, interrupt on
completion - the stream is running with tag zero, the codec was given tag zero, and
the status says the buffer completed while the position never moved. The wav backend
writes only its 44-byte header. Next: QEMU's intel_hda_xfer() and hda_audio_output_cb()
decide when the codec pulls, and the next thing to read is what they require of a
stream descriptor before they do - the controller side and the codec side agree on
everything this driver can see, so the difference is in what QEMU checks that this
driver does not set.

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
