# Lubb (لُبّ) — the kernel

Lubb is a kernel written from scratch in Rust, from the bootloader up, on
x86_64. It owns the machine: the boot handover, the page tables, the
framebuffer, interrupts, the clock, the IPC the programs talk through. It paints
nothing.

The desktop is a separate program. The kernel loads it as an ELF image into an
address space of its own, enters ring 3, and gets out of the way; the program
owns the frame loop. That program is built in
**[lubb-system](https://github.com/youssef-mahesh/lubb-system)**, the other half
of this project.

This repository is the kernel half. It is private while it is being built.

## What it depends on

- `rustup` with the nightly toolchain and the `x86_64-unknown-none` target
  (both pinned by `rust-toolchain.toml`; `rustup` installs the target for you).
- `xorriso`, to pack the ISO.
- Limine, the bootloader. It is vendored in `limine/`, so nothing is fetched at
  build time.
- To run it: `qemu-system-x86_64` and OVMF (`ovmf` on Debian and Ubuntu) for a
  UEFI boot. `run.sh` finds the firmware where the common distributions put it;
  set `OVMF_DIR` to point somewhere else.

Nothing outside the standard toolchain is downloaded: the tree has three
libraries in it (`crates/abi`, `crates/elf`, `crates/memory`) and no crates.io
dependencies.

To boot it on a real machine from a USB stick, see
**[docs/boot-usb.md](docs/boot-usb.md)**: the image, how to write it on
Windows, the one firmware setting that matters, and what does and does not
respond once it is up.

## How to build it

    ./build.sh                 # builds the loader's test program, the kernel, build/kernel.iso
    ./run.sh                   # boots build/kernel.iso in QEMU
    ./tools/make-usb-image.sh  # builds build/lubb-usb.img, for a USB stick

`build.sh` needs `build/program.elf`, the program the kernel embeds and runs.
The kernel embeds that one fixed path and does not know where it came from:
**the program is a build output, not a source dependency.** With no such file in
the tree, `build.sh` copies `prog/hello` there, which proves the loader and the
boot path. To boot the real desktop, build it in lubb-system and copy the result
over:

    # in lubb-system
    ./build.sh                        # writes build/program.elf
    # back here
    cp ../lubb-system/build/program.elf build/program.elf
    ./build.sh && ./run.sh

### The hash pair

`build.sh` prints the FNV-1a 64 of `build/program.elf`, and the kernel prints
the FNV-1a 64 of the bytes it embedded, on the serial line, at boot:

    desktop image: 17952890755606115588 (fnv-1a 64), 482800 bytes

Those two numbers are the proof that a frame belongs to a build. A frame that
does not carry the change being tested has already cost two wrong conclusions in
this tree, so compare the pair before believing anything on the screen.

The number is not the same between two builds of the same source: rustc mangles
a handful of internal symbol names with a per-build number, so the ELF differs in
those bytes. The pair is compared within one build - what `build.sh` hashed
against what the kernel embedded - never against a number written down here.

## Where the other half lives

| | |
| --- | --- |
| kernel (this repository) | `crates/abi`, `crates/elf`, `crates/memory`, `kernel`, `os`, `prog/hello` |
| system ([lubb-system](https://github.com/youssef-mahesh/lubb-system)) | `crates/{abi,elf,tokens,gfx,motion,glass,type,widgets,scene}`, `kit`, `desktop`, `prog/desktop` |

`crates/abi` and `crates/elf` are in both repositories, byte for byte: the ABI
is the contract the two halves share, and `elf` is the image format the loader
reads. Everything above the ABI is the system's; everything below it is the
kernel's.

The dependency rule is one direction, bottom to top, and `tools/check-deps.sh`
fails the build if it is broken.

## What works today

Measured on QEMU 6.2 with TCG, no KVM, 512 MB of RAM, a 1280x800 framebuffer and
OVMF firmware, booting the desktop built from lubb-system:

| | |
| --- | --- |
| Power-on to the program's first frame | 6090 ms (3201 ms of it is firmware, bootloader and kernel) |
| Frame time, steady state | 16.00 ms, a 62.5 fps target |
| On screen when the frame is up | 1,023,662 px in 2 windows |
| Program image embedded | 482800 bytes; the fnv-1a 64 of the boot below was 17952890755606115588 |
| Host tests | in `crates/abi`, `crates/elf`, `crates/memory`: `cargo test --target x86_64-unknown-linux-gnu` |

- **Boot.** Limine hands over the framebuffer and the memory map; the kernel
  builds its own page tables, walks them with its own code before loading CR3,
  and turns on a direct map.
- **Interrupts.** The legacy 8259 pair is masked and the local APIC runs the
  machine: one IOAPIC found through the firmware's own MADT, the keyboard on
  IRQ1 and the mouse on IRQ12, the APIC timer at 1000 Hz calibrated against the
  TSC.
- **Processes.** A program is an ELF image mapped into a fresh address space,
  text read-execute and data read-write, with a stack, a counters page and the
  screen as a granted memory object. A second program cannot map the screen.
- **IPC.** One syscall entry, objects named by handle, a per-process handle
  table, EXIT and YIELD the only numbered calls, and the display, clock, input,
  storage and power endpoints on top of it.
- **A fault screen.** A fault draws the exception, the address, the instruction
  pointer, all fifteen registers and the last stage the kernel reached, in its
  own 5x7 bitmap font, instead of going black.
- **The desktop is not here.** Nothing in this tree draws a panel, a window or a
  glyph.

## What does not work yet

- **No filesystem and no storage driver.** The storage service reports nothing
  because there is nothing to report.
- **No network.**
- **One core, no scheduler preemption.** Threads exist; the frame loop is the
  only thing that runs them.
- **No free, no guard pages.** The frame allocator hands out frames and does not
  take them back.
- **Not hardened, not audited, not secure.** There is no security review of any
  kind.

## The tree

    crates/abi        the contract: surface, events, clock, present, ipc, space
    crates/elf        reading an ELF image: the bytes a program arrives as
    crates/memory     frame allocator, 4-level paging, regions, bump heap
    kernel            boot, arch, drivers, core, ipc, syscall, thread, fault
    os                the composition root: the loader, the frame loop, the services
    prog/hello        the smallest program the loader is proved on
    assets/fonts      IBM Plex, OFL, used by the fault screen
    docs              design notes, measurements and the port of the desktop
    limine            the bootloader, vendored

`docs/pushing.md` records how this repository is pushed from the sandbox it was
written in, and `docs/build-notes.md` the traps that cost time.

## Branches

`master` is the kernel's history, filtered from the one combined repository this
project grew in, one commit at a time, nothing squashed. `archive/combined` is
the combined tree that history came from, kept as it was: it holds the desktop
and the kernel in one tree, and it is the backup, not the kernel's history.
