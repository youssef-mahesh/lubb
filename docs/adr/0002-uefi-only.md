# ADR 0002: UEFI only in this release

- **Status:** accepted
- **Date:** 30 December 2026
- **Decision owner:** Youssef Mahesh
- **Applies to:** `youssef-mahesh/lubb`, and the images it builds: `build/kernel.iso`
  and `build/lubb-usb.img`
- **Supersedes:** nothing written down. It removes a claim that was advertised and
  never tested: the ISO carried a BIOS boot entry it could not honour.
- **Not mirrored.** ADR 0001 is the pair that exists, identical, in both
  repositories. This one is about the kernel's boot hand-over, and ghimd builds
  no image, so it lives in `lubb` only. `docs/adr/README.md` says so.

## Context

Until this round the ISO carried two El Torito boot entries: a BIOS one
(`-b boot/limine-bios-cd.bin`, with `limine bios-install` run over the finished
image) and a UEFI one (`--efi-boot boot/limine-uefi-cd.bin`). The USB image was
always UEFI only, because a stick is booted by a firmware that looks for
`/EFI/BOOT/BOOTX64.EFI`.

The UEFI path was tested and works. The BIOS path was not tested in this
release, and when it was finally booted under QEMU with SeaBIOS it failed:

    direct map -> UNMAPPED
    tables: an address the kernel uses is NOT mapped
    memory: the walker disagrees with the hardware
    fault: UD at 0xFFFFFFFF80006DCE

The same kernel, in the same ISO, boots and paints the desktop under OVMF.

## Why it fails: the page tables are the firmware's

The kernel does not start from an empty address space. Limine builds the tables
the machine is already running on, and hands over the framebuffer, the memory
map and the address it put the direct map at. The kernel's first act is to
check that hand-over rather than trust it (`kernel/src/memory.rs`):

1. `handover.direct_map_base` must equal `memory::layout::DIRECT_MAP_BASE`, or
   the boot stops with "the bootloader's direct map is not where the kernel
   expects it". Every physical address the allocator writes a link into is
   reached through that base, so a different base is not a detail.
2. `walk_check` walks the live root - the table the CPU is executing on - with
   the memory crate's own walker, and reports what three addresses the kernel
   uses translate to. If any of them is unmapped, it prints "tables: an address
   the kernel uses is NOT mapped" and the takeover does not proceed.
3. Only then does the kernel copy the live root into a frame of its own, load
   CR3 and continue on tables it controls.

Under a legacy BIOS those three addresses are not mapped the way the check
requires: the tables a BIOS hands over do not have the shape the kernel's own
walker and the hardware agree on. The kernel is not crashing on a BIOS quirk in
a driver; it is refusing a hand-over it cannot verify, which is the behaviour it
was written to have. The fault screen says exactly that, and `run.sh` has said
it for as long as the fallback has been gone: there is no legacy-BIOS path,
because that one faults in the page-table self-check.

## Why relaxing the self-check is not the fix

The tempting change is to make the check accept what a BIOS leaves: skip the
direct-map assertion, or downgrade a failed walk to a warning. That is rejected,
and not out of caution:

- The check is the only thing standing between the kernel and a page table it
  does not understand. If the direct map is somewhere else, or an address the
  kernel writes to is unmapped, the failure moves from a legible fault screen at
  boot to a corrupted write later, in a place with no output.
- Accepting two different table shapes means every later step - the copy of the
  root, the allocator's assumptions, the user-space mappings - has to be
  correct for both. That is a second code path through the most load-bearing
  part of the kernel, and it would be written without a machine to test it on.
- A check weakened to pass a boot is a check that no longer reports anything.
  This project has already paid for that lesson once: a test that passes on a
  broken artifact is worse than no test.

So the choice was between an architectural change to the page-table hand-over,
made without hardware and without a study, and removing the claim. The claim was
removed.

## What changed

- `build.sh` builds one boot entry, the EFI one. The BIOS entry, the
  `limine bios-install` step, and the two Limine BIOS files in the ISO are gone.
- `DEPENDENCIES.md` names the Limine files that are actually distributed.
- The ISO is smaller by 385,024 bytes, which is the two BIOS files no longer
  travelling in it.

## Alternatives, if BIOS support comes back

In the order I would try them, each with what it costs:

1. **Take over nothing.** Build the kernel's own top-level tables from the
   hand-over (framebuffer, memory map, direct-map base) instead of validating
   and copying the firmware's, and load CR3 onto them as the first act. This is
   the honest architectural fix: it removes the dependency on what any firmware
   leaves behind, for BIOS and UEFI alike. It costs a rewrite of the earliest
   boot path, it needs the kernel to survive from the hand-over's stack until
   its own tables are live, and it touches the fault screen, because the fault
   screen runs before any of this.
2. **A second, BIOS-shaped acceptance.** Teach `walk_check` the shape a BIOS
   leaves, and keep both paths correct. Cheaper to write, more expensive to own:
   two table shapes forever, and the second one untestable on the machines that
   would use it unless one is on the desk.
3. **Let the bootloader do it.** Use Limine's own BIOS entry point and its
   documented hand-over guarantees as the contract, and pin the Limine version
   so the shape cannot drift. This is the smallest change and the one with the
   least to learn, but it makes the kernel's start-up depend on a bootloader
   detail that no test here can see.

## What it would take to support BIOS again

Not a flag. Before the BIOS entry goes back into the ISO:

- One of the alternatives above, written down as an ADR of its own, with the
  page-table change described before it is made.
- A machine that actually boots legacy BIOS, or a firmware in QEMU that is
  agreed to stand for one. Today the only BIOS here is SeaBIOS under TCG, which
  is evidence about the emulator and not about hardware.
- A serial log from a BIOS boot showing the same three addresses mapped, the
  desktop's indicators, and the fault screen never appearing.
- The ISO carrying both entries, with both booted in the same round and the
  artifact hashes recorded together, so "it boots on both" is one artifact and
  not two builds.
- The El Torito catalogue checked to show both entries, and the boot tests run
  against the shipped file rather than a rebuild.

## Consequences

- A machine that boots only in legacy/CSM mode cannot boot this release. That is
  the whole cost, and it is stated in the README, `docs/boot-usb.md` and
  `run.sh` rather than left to be discovered.
- No document claims BIOS support, and the ISO no longer advertises an entry it
  cannot honour. A distribution that lies about where it boots is worse than one
  that boots in fewer places.
- This is a decision about **this release**. It is not a finding that BIOS
  support is impossible, and it is not a statement about the architecture beyond
  the boot hand-over described above. The alternatives in this record are the
  path back.
