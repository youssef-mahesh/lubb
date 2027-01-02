# Booting Lubb from a USB stick

This is the shortest path from this repository to the desktop appearing on a
real machine. It is one file, one program to write it, and one setting in the
firmware.

## Testing a disk image under QEMU

`-drive file=image,format=raw,media=disk,index=0` does **not** put a disk on an
AHCI port on this QEMU: port 0 reports "no device" and the only device on the
controller is the DVD-ROM, so a driver bug that mixes the two up stays hidden.
Attach it explicitly:

    -drive if=none,id=d0,format=raw,file=image.img \
    -device ide-hd,drive=d0,bus=ide.0

Measured on 2 January 2027: with `media=disk,index=0` the kernel saw one device
on port 2 with signature 0xeb140101 (the optical drive) and no volume mounted;
with the two lines above it saw the drive on port 0, read the model
`QEMU HARDDISK`, and mounted 124990 clusters of 512 bytes.

**Read the last section before you boot it.** The desktop appears and its clock
ticks. A keyboard on a USB port is driven by the xHCI controller's HID path,
which so far has been exercised only against the emulator's own devices; the
mouse is read at the legacy PS/2 ports and a USB mouse is not read at all. So
expect a desktop that draws, and expect input to be the part that may not
arrive.

## Injecting a key under QEMU

`-display none` gives the monitor's `sendkey` no target: the command is accepted
and nothing arrives at either keyboard, which looks exactly like a driver that
never reads a key. Measured on 2 January 2027: with `-display none` a key held
three seconds produced no scancode at all; with `-display vnc=:0` the same boot
produced the make and break codes for `a` on the 8042:

    DEBUG: scancode 0x1e
    DEBUG: scancode 0x9e

So a boot that tests input needs a display, even one nobody is watching:

    python3 /workspace/boot2.py ... --cmd "12:sendkey a 3000" ...
    # with -display vnc=:0 in the QEMU arguments instead of -display none

## Booting with the stick as the only disk

Measured on 2 January 2027, on a machine with no SATA disk at all - which is the
shape of a desktop whose only disk is NVMe, and the reason this is the test that
matters before a real boot:

    -device qemu-xhci,id=xhci \
    -drive if=none,id=u0,format=raw,file=usb-fresh.img \
    -device usb-storage,drive=u0,bus=xhci.0

The kernel mounted the volume from the USB disk and read its files through it:
the three names 56, 155 and 56 bytes, and the file an earlier boot had written
present with its 33 bytes back. The same numbers at 512 MiB of RAM and at 1 GiB.

Then two boots on the same stick, with the test file deleted from the image
before the first: the first boot wrote it (`fs: wrote a file for the next boot
and read it back, 1`), the second read it (`fs: the file an earlier boot wrote
is there, 1`). That is the write path through USB and the persistence across
boots, not only the mount.

What has not been measured here: anything above 4 GiB of memory. The machine
this is developed on has 2 GiB, so the largest boot in this repository's logs is
1 GiB, and no boot here has carried a memory-map entry above the 4 GiB boundary.
A 16 GiB machine has usable memory up there. That is the part of the path to a
real boot that no emulator run has touched, and it should be read as unproved
rather than as working.

## What you need

- A USB stick with nothing on it that you want to keep. Writing the image
  erases the whole stick, not just the space the image uses.
- The image: `build/lubb-usb.img`, 64 MiB.
- A machine that boots in UEFI mode. Legacy BIOS is not supported: this image
  and the ISO carry no BIOS boot entry, and the legacy path faults in the
  kernel's page-table self-check, so it was removed rather than left to fail.
  `docs/adr/0002-uefi-only.md` is the record.

## Building the image

From this repository, with the toolchain the README describes:

    ./build.sh                 # the kernel
    ./tools/make-usb-image.sh  # build/lubb-usb.img

`make-usb-image.sh` needs `mtools` (`mcopy`), `dosfstools` (`mkfs.vfat`) and
`sfdisk` as well as the Rust toolchain. On Debian or Ubuntu:

    sudo apt install mtools dosfstools fdisk

The image is a 64 MiB disk with a GPT and one EFI System Partition, FAT32,
holding three files:

    /EFI/BOOT/BOOTX64.EFI   the bootloader (Limine)
    /limine.conf            what it boots and at what resolution
    /kernel                 the kernel

It is a raw image of a whole disk, which is why it is written to the stick
byte for byte rather than copied onto it.

## Writing it on Linux, with dd

`lsblk` first, and read it twice: the stick is the whole device (`/dev/sdb`),
not a partition on it (`/dev/sdb1`). `dd` to a partition writes a disk image
into a filesystem and produces a stick that does not boot; `dd` to the wrong
device erases that device.

    lsblk -o NAME,SIZE,MODEL,TRAN
    sudo dd if=build/lubb-usb.img of=/dev/sdX bs=4M conv=fsync status=progress
    sync

`of=` takes the whole device. Nothing else on that device survives.

Check the write before trusting it: read the first 64 MiB back and compare with
the file.

    sudo dd if=/dev/sdX of=/tmp/readback.img bs=4M count=16 status=none
    sha256sum build/lubb-usb.img /tmp/readback.img

The two hashes are equal when the write is what the file was.

## Writing it on Windows, with Rufus

1. Download Rufus from <https://rufus.ie>. Take the portable version if you do
   not want to install anything; it is a single `.exe`.
2. Plug the stick in and start Rufus.
3. **Device**: pick the stick. Check the drive letter and the size against
   what Windows shows for it. This is the step that erases the wrong thing if
   it is rushed.
4. **Boot selection**: press `SELECT` and choose `lubb-usb.img`. Rufus may ask
   whether to open it in ISO mode or DD mode - if the question appears, choose
   **DD image**. (A raw disk image written in ISO mode produces a stick that
   does not boot. Newer Rufus detects this image as DD and does not ask.)
5. **Partition scheme**: GPT. **Target system**: UEFI (non-CSM). Both are what
   the image already is.
6. Press `START`, confirm the warning about erasing the device, and wait for
   `READY`.

### The same thing with balenaEtcher

1. Download Etcher from <https://etcher.balena.io>.
2. `Flash from file` -> `lubb-usb.img` -> `Select target` -> the stick ->
   `Flash!`. Etcher writes raw images correctly with no mode to choose.

## The firmware setting

The image is unsigned, so the firmware will refuse it while Secure Boot is on.
Two settings, both usually under `Security` or `Boot` in the firmware setup:

- **Secure Boot: Disabled.**
- **CSM / Legacy / "Other OS": Disabled**, so the machine boots in pure UEFI
  mode. This image has no BIOS path.

How to get into the firmware setup depends on the machine: `F2`, `Del` or `F10`
at power-on for the setup, and `F12`, `F11` or `F8` for a one-time boot menu.
The one-time boot menu is usually enough: it lets you pick the stick without
changing anything permanent, and you only need the setup to turn Secure Boot
off.

## What you should see

1. The firmware's own logo, then a second or two of black.
2. The desktop, with the four glass panels, the greeting, and the numbers in
   the right-hand panel.
3. The numbers in that panel move: frames counted, the frame interval, the
   uptime ticking. That is the whole test - if the frames are counting, the
   kernel is running and the frame loop is alive.

On this project's emulator the desktop is up about 6.6 seconds after power-on,
of which about 3.9 s is firmware and bootloader and 2.7 s is the program. A
real machine will be different, in both directions: its firmware is usually
faster than an emulator's, and its memory and caches are real.

## What will not respond, and why

- **The keyboard may do nothing.** After `ExitBootServices` there is no keyboard
  unless something drives the USB controller and speaks HID. This kernel does:
  the xHCI path addresses a HID device, configures its interrupt IN endpoint and
  polls it. What it has not met is a real keyboard - the emulator boots in these
  logs carry a mass storage device and no HID one - so a keyboard that does
  nothing is the first thing to suspect and the first thing to report.
- **The mouse does nothing, and the cursor does not move.** The pointer in the
  panel is the PS/2 mouse's, which the kernel reads at the legacy ports; a USB
  mouse is not there.
- **Nothing can be clicked or typed.** The command bar at the bottom of the
  screen is drawn, not connected.
- **A device behind a hub is not enumerated.** This driver addresses devices on
  the controller's root ports. A desktop's keyboard and stick are on root ports,
  so this costs nothing on such a machine; it is the limit that matters when a
  machine whose ports are behind a hub turns up, and it is parked for that
  reason rather than for lack of interest.
- **The clock is UTC**, because the CMOS real-time clock is read as UTC and
  nothing converts it.
- **The storage panel says mock volume.** There is no filesystem yet.

So: watch it come up, watch the numbers move, and then power it off. Nothing
you press will change anything, and that is the current state of the project
rather than a fault in your stick.

## If the desktop does not appear

- **The firmware boots straight into Windows instead.** Use the one-time boot
  menu and pick the stick by name. If it is not listed, Secure Boot is still
  on, or the stick was written in ISO mode rather than DD.
- **A black screen with a cursor, or the firmware's shell.** The bootloader was
  found and the kernel was not, or the firmware refused the loader. Check that
  the stick has `/EFI/BOOT/BOOTX64.EFI`, `/limine.conf` and `/kernel` at its
  root - any file manager can open the FAT32 partition and look.
- **The desktop appears in the corner of a bigger screen.** That is on purpose:
  the layout is 1280x800 and it is drawn at the top left of whatever the
  screen is, using the screen's real row pitch. A screen smaller than 1280x800
  stops the program with a line saying what it found, rather than drawing past
  the end of the framebuffer.
