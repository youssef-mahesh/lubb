# Lubb (لُبّ): the kernel

Lubb is a kernel written from scratch in Rust, on x86_64, from the bootloader up. It owns the machine: the boot handover, the page tables, the framebuffer, interrupts, the clock, the storage devices, the filesystem, and the IPC the programs talk through. It paints nothing of the desktop; the only things it draws itself are the boot's own output and a fault screen.

**Status: experimental, not production ready.** It is a from-scratch kernel written to be read. Nothing in it has had a security review, it has never been used by anyone but its author, and it is not a base for anything you depend on. Both this repository and ghimd are public.

The desktop is a separate program. The kernel loads it as an ELF image into an address space of its own, enters ring 3, and gets out of the way; the program owns the frame loop. That program is built in **[ghimd](https://github.com/youssef-mahesh/ghimd)**, the other half of this project.

## What it does today

- **Boot.** Limine hands over the framebuffer and the memory map; the kernel builds its own page tables, walks them with its own code before loading CR3, and turns on a direct map. It boots under UEFI firmware, and only under UEFI: there is no legacy-BIOS path in this release (`docs/adr/0002-uefi-only.md`).
- **Interrupts.** The legacy 8259 pair is masked and the local APIC runs the machine: one IOAPIC found through the firmware's own MADT, the keyboard on IRQ1 and the mouse on IRQ12, the APIC timer at 1000 Hz calibrated against the TSC.
- **Processes.** A program is an ELF image mapped into a fresh address space, text read-execute and data read-write, with a stack, a counters page and the screen as a granted memory object. A second program cannot map the screen.
- **IPC.** One syscall entry, objects named by handle, and a per-process handle table. The clock and the display are endpoints with a server thread behind each. The syscall table itself is still numbered: nineteen calls, and only three of them take a handle (IPC_CALL, IPC_RECV, IPC_REPLY). Files and windows are numbered calls that take a bare index. Input, storage and power are not endpoints: they are trait objects inside the kernel.
- **Storage and files.** AHCI and xHCI block devices under a FAT32 filesystem, built over a `Blocks` trait so the same code runs against a real disk and against an image file in a test. One volume at a time, chosen at boot: a GPT's first partition is found and an MBR is not. One directory deep, which is the root, with 8.3 short names; long-name entries are skipped rather than read. Write works on ATA and not on USB, because the bulk-only path reads sectors today and a write that is not implemented says so rather than appearing to work. A program can open, read, seek and close a file by name. A volume that does not mount is reported at boot, and a file call against it answers `ENOENT` rather than faulting.
- **A fault screen.** A fault draws the exception, the address, the instruction pointer, all fifteen registers and the last stage the kernel reached, in its own 5x7 bitmap font, instead of going black.
- **No desktop.** The kernel draws no windows and no panels. The surface calls exist so a program can draw its own, and the compositing happens in the program, not here.

## What does not work yet

- **No legacy BIOS.** This release boots from UEFI firmware only. A machine that boots only in legacy/CSM mode has no path here: under a BIOS the kernel stops in its page-table self-check, because it validates the tables the firmware hands over before taking them on, and a BIOS does not leave the shape that check requires. The ISO carries no BIOS boot entry. `docs/adr/0002-uefi-only.md` records why, what relaxing the check would cost, and what it would take to support BIOS again.
- **No TCP/IP.** The kernel has an ethernet driver that brings the card up, answers ARP, takes a DHCP lease and sends one ICMP echo when no lease arrives, and it starts when a NIC is present. `run.sh` passes `-nic none`, so a default boot has no network at all. There is no TCP, no UDP and no socket.
- **One core, no scheduler preemption.** Threads exist; the frame loop is the only thing that runs them.
- **No free.** The frame allocator hands out frames and does not take them back. Guard pages exist in `crates/memory` and are tested there; no stack the kernel creates uses one yet.
- **Not hardened, not audited, not secure.** There is no security review of any kind.
- **No hardware figures.** Every timing this project has was taken in QEMU under software emulation. That describes the emulator, not a machine.

## What it depends on

- `rustup` with the nightly toolchain and the `x86_64-unknown-none` target, pinned by `rust-toolchain.toml`; `rustup` installs the target for you.
- `xorriso`, to pack the ISO.
- Limine, the bootloader. It is vendored in `limine/`, so nothing is fetched at build time.
- To run it: `qemu-system-x86_64` and OVMF (`ovmf` on Debian and Ubuntu) for a UEFI boot - the only kind of boot this release has. `run.sh` finds the firmware where the common distributions put it; set `OVMF_DIR` to point somewhere else.
- To write the image on a stick: `mtools`, `dosfstools` and `util-linux` for `sfdisk`, which `tools/make-usb-image.sh` needs.

Nothing outside the standard toolchain is downloaded: the tree has four libraries in it (`crates/abi`, `crates/elf`, `crates/memory`, `crates/ring`) and no crates.io dependencies.

To boot it on a real machine from a USB stick, see **[docs/boot-usb.md](docs/boot-usb.md)**: the image, how to write it on Windows, the one firmware setting that matters, and what does and does not respond once it is up.

## How to build it

    ./build.sh                 # builds the loader's test program, the kernel, build/kernel.iso
    ./run.sh                   # boots build/kernel.iso in QEMU
    ./tools/make-usb-image.sh  # builds build/lubb-usb.img, for a USB stick

    ./tools/build-artifacts.sh ../ghimd build/artifacts
                               # both artifacts from one build, with the proof
                               # that they carry the same kernel and the same
                               # build/program.elf

`build.sh` needs `build/program.elf`, the program the kernel embeds and runs. The kernel embeds that one fixed path and does not know where it came from: **the program is a build output, not a source dependency.** With no such file in the tree, `build.sh` copies `prog/hello` there, which proves the loader and the boot path. To boot the real desktop, build it in ghimd and copy the result over:

    # in ghimd
    ./build.sh                        # writes build/program.elf
    # back here
    cp ../ghimd/build/program.elf build/program.elf
    ./build.sh && ./run.sh

### The hash pair

`build.sh` prints the FNV-1a 64 of `build/program.elf`, and the kernel prints the FNV-1a 64 of the bytes it embedded, on the serial line at boot:

    desktop image: <hash> (fnv-1a 64), <bytes> bytes

Those two numbers are the proof that a frame belongs to a build. A frame that does not carry the change being tested has already cost two wrong conclusions in this tree, so compare the pair before believing anything on the screen.

The number is not the same between two builds of the same source: rustc mangles a handful of internal symbol names with a per-build number, so the ELF differs in those bytes. The pair is compared within one build, what `build.sh` hashed against what the kernel embedded, never against a number written down here.

## Where the other half lives

| | |
| --- | --- |
| kernel (this repository) | `crates/abi`, `crates/elf`, `crates/memory`, `crates/ring`, `kernel`, `os`, `prog/hello` |
| system ([ghimd](https://github.com/youssef-mahesh/ghimd)) | `crates/{abi,elf,font,tokens,gfx,motion,glass,type,widgets,std,scene}`, `kit`, `desktop`, `prog/desktop` |

`crates/abi` and `crates/elf` exist in both repositories because the boundary lives there: the ABI is the contract the two halves share, and `elf` is the image format the loader reads. They are maintained by hand and they have diverged. In ghimd the package is named `ghimd-abi` rather than `lubb-abi`, its `DisplayInfo` carries a `detail` field this copy does not have, and it has a `NetworkService` trait this copy does not have. Nothing checks the two copies against each other yet, so the boundary is a thing both sides keep in step by reading it.

The dependency rule is one direction, bottom to top. `tools/check-deps.sh` checks it and fails when it is broken; nothing runs it automatically, so today it is a command a reviewer runs rather than a gate in the build.

## Where the measurements are

`docs/measurement.md` records the rule a claim is held to in this tree, `docs/measurements/` holds the measurement notes, and `docs/build-notes.md` the traps that cost time.

The rules the work is done by are in `docs/engineering.md`: the contract and how it is checked, the six questions, verification, measurement, licences and decisions.

## The tree

    crates/abi        the contract: surface, events, clock, present, ipc, space
    crates/elf        reading an ELF image: the bytes a program arrives as
    crates/memory     frame allocator, 4-level paging, regions, bump heap
    crates/ring       where a reader is in an xHCI event ring, and when a TRB is an event
    kernel            boot, arch, drivers, core, ipc, syscall, thread, fault, files, fs
    os                the composition root: the loader, the frame loop, the services
    prog/hello        the smallest program the loader is proved on
    assets/fonts      IBM Plex, OFL, used by the fault screen
    docs              design notes, measurements and the port of the desktop
    limine            the bootloader, vendored

## Branches

`master` is the kernel's history, filtered from the one combined repository this project grew in, one commit at a time, nothing squashed. The combined tree that history came from, which held the desktop and the kernel together, is not published as a branch. `prototype/device-trait` is published: it is where the device-trait prototype is built.

## Licence

MIT. See `LICENSE`. The third-party obligations are in `NOTICE`, `DEPENDENCIES.md` and `LICENSE-POLICY.md`, and the built images carry them: `tools/check-notices.sh` checks that they do.
