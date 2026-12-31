# Dependencies and their licences: lubb

Generated 30 December 2026 at `e8595ab`. Read from the sources themselves, not
from memory. Re-generate when anything is added, vendored, or when `crates/abi`
changes.

**Headline: this kernel has no third-party code in it at all.** `Cargo.lock`
lists six packages and every one of them is this project's: `lubb-abi`,
`lubb-elf`, `lubb-memory`, `lubb-ring`, `lubb-kernel`, `lubb-os`. There is no
registry crate in the dependency graph, normal, build or dev. The third-party
material in the tree is vendored files, and there are two of them.

---

## 1. Crates

| crate | source | licence |
| --- | --- | --- |
| `lubb-abi`, `lubb-elf`, `lubb-memory`, `lubb-ring`, `lubb-kernel`, `lubb-os` | this repository | MIT, this project |

`cargo tree` prints no package that is not `lubb-*`. That is a property worth
protecting: a kernel that pulls in nothing cannot inherit a licence problem, and
the first runtime dependency this tree takes should be a decision with an ADR,
not a `cargo add`.

## 2. Vendored material

| what | where | licence | obligation | state |
| --- | --- | --- | --- | --- |
| Limine: `BOOTX64.EFI`, `limine-uefi-cd.bin` (the ISO is UEFI-only; the BIOS files in `limine/` are not distributed) | `limine/` | BSD-2-Clause, "Copyright (C) 2019-2026 Mintsuki and contributors" | keep the copyright notice and disclaimer in source and binary redistribution | `limine/LICENSE` is present and untouched |
| IBM Plex Sans / Mono, 5 `.ttf` | `assets/fonts/` | SIL OFL 1.1, "Copyright © 2017 IBM Corp. with Reserved Font Name Plex" | ship `OFL.txt`; do not sell the fonts alone; no reserved name on a modified font | `assets/fonts/OFL.txt` present; used by the fault screen and copied into the USB image as `PLEX.TTF` for the desktop |
| Limine protocol structs, copied from `limine.h` v12 | `kernel/src/boot/mod.rs` (the comment at the top of the file says so) | BSD-2-Clause | the notice has to travel with the copied definitions, not only with the vendored binaries | `NOTICE` at the root quotes the copyright, the conditions and the disclaimer, and names the file |

**Limine's notice obligation follows the copied definitions, not the bootloader's delivery mechanism.** While `limine/` holds a vendored copy the obligation is obvious. It does not go away if that directory is later replaced by a git submodule, a distribution package, or a build step that downloads Limine: the definitions in `kernel/src/boot/mod.rs` are still in this tree, and `NOTICE` is still the file that carries their notice. It is discharged only by rewriting those definitions from the protocol specification instead of copying them.

## 3. The provenance review: code written by reading other kernels

The drivers here were written from hardware specifications, with other
implementations read as models. The comments name them. That is the honest
position and it is allowed; the review below is what says no code came with it.

| cited source | licence of that source | where | what was taken, as far as the tree says |
| --- | --- | --- | --- |
| Linux (`snd_hda_intel`, `azx_init_cmd_io`) | GPL-2.0-only | `drivers/hda.rs` | register names, offsets, verbs, the order of controller setup |
| Linux (`e1000e`) | GPL-2.0-only | `drivers/net.rs` | RCTL/TCTL, ring register names, descriptor layout |
| Linux (`xhci-ring`, `xhci_update_erst_dequeue`) | GPL-2.0-only | `drivers/xhci.rs` | event-ring rules, register bits, the ERST dequeue sequence |
| Linux (`i8042`), OSDev controller notes | GPL-2.0-only / community notes | `drivers/ps2.rs` | the resend sequence, status-port handling |
| Linux (`pci_read_bases`), SerenityOS PCI code | GPL-2.0-only / BSD-2-Clause | `platform.rs` | BAR sizing procedure, capability walking |
| Linux register and errno conventions | GPL-2.0-only | `syscall.rs`, `files.rs` | the register order (rdi, rsi, rdx, r10, r8, r9) and the errno values, which are published interfaces |
| Limine `limine.h` v12 | BSD-2-Clause | `kernel/src/boot/mod.rs` | **the struct layouts and magic numbers, copied** |
| Apple's glass material | none (a screen capture, measured) | `docs/measurements/`, ghimd's `glass` crate | measurements of pixels, not code. See ghimd's `DEPENDENCIES.md` |

Method: every mention of another project in `kernel/`, `os/` and `crates/` was
collected (`grep -rniE 'linux|serenity|sel4|fuchsia|zircon|redox|xv6|osdev'`) and
each hit read in context, together with a search for provenance phrases ("copied
from", "taken from", "adapted from", "port of", "based on", "derived from"). The
only copy the tree admits to is the Limine one, and it is correctly labelled in
the file.

What this review can and cannot say: it can say the tree names its sources and
that none of the named code is present as a function body, table or comment
block. It cannot prove a negative about code nobody cited. The defence against
that is the policy in `LICENSE-POLICY.md` §3 and the checklist in §5, applied at
the moment code arrives.

## 4. Compatibility verdict

Everything in this tree is permissive and compatible with distributing it under
MIT. Four obligations, and all four are met:

1. **Limine's binaries carry their notice.** `limine/LICENSE` is in the tree, and
   `LIMINE-LICENSE` at the root of the ISO and of the stick image is a byte copy
   of it.
2. **The copied Limine definitions carry their notice.** `NOTICE` at the root.
3. **The font licence travels with the font.** `assets/fonts/OFL.txt` is in the
   tree, and `OFL.txt` at the root of both artifacts is a byte copy of it, so the
   image that carries `PLEX.TTF` carries the licence for it.
4. **The project's own MIT notice travels with the project's binaries.**
   `LICENSE` at the root of both artifacts, a byte copy of `LICENSE`. A stick
   image is a distribution of the software, and the MIT notice is owed with it.

The mechanism is in the build rather than in a habit: `build.sh` copies the three
files into the ISO root, `tools/make-usb-image.sh` copies them onto the volume,
and `tools/check-notices.sh` reads both built artifacts and fails if any of the
three is missing from either root. The ghimd CI runs that check on every push,
before it boots anything, so an artifact cannot lose its notices silently. Closed
in `350878b`, the commit that added the notices to the artifacts and the check
that keeps them there.

## 5. Open items

1. **Limine structs: closed.** `kernel/src/boot/mod.rs` says the layouts and
   magic numbers are copied from `limine-protocol/include/limine.h` version 12,
   and BSD-2-Clause requires the copyright notice, conditions and disclaimer to
   accompany a source redistribution that includes them. `NOTICE` at the root now
   carries them and names that file. Closed in `e6dece4`, the commit that added
   `NOTICE` alongside this policy.
2. **`crates/abi` is duplicated, and the copies differ.** This repository's copy
   lacks the `service/network.rs` module, the `NetworkService` trait and the
   `detail` field on the display info that ghimd's copy has. Same copyright
   holder, same licence, so there is no licensing problem; there is a provenance
   problem, because a review of one copy is not a review of the other, and the
   READMEs claim they are byte for byte identical.
3. **No runtime dependency has ever been added.** When the first one arrives
   (a font parser, a compression library, a cryptographic primitive), it needs
   the patent question answered and an ADR, because the kernel is the artifact
   that ships to a machine.

## 6. How this file was produced

```bash
python3 - <<'PY'   # every [[package]] in Cargo.lock and its dependencies
PY
# the os's normal graph, at e8595ab: six lines, all lubb-*, and ring
cargo tree -p lubb-os --edges normal --prefix none
# lubb-abi, lubb-elf, lubb-kernel, lubb-memory, lubb-os, ring
# the whole workspace, normal and build: no registry crate either
cargo tree --workspace --edges normal,build --prefix none | grep -vE '^(lubb|ring)'
# (no output)
ls limine/ assets/fonts/                                   # what is vendored, and its licence file
grep -rniE 'copied from|taken from|adapted from|port of|based on|derived from' kernel os crates
grep -rniE '\blinux\b|\bserenity\b|\bseL4\b|\bfuchsia\b|\bzircon\b|\bredox\b|\bxv6\b|osdev' kernel os crates
```

---

## Vendored source: the browser (31 December 2026, ADR 0005)

The browser lives in `ghimd`, but the rule it was chosen under covers both
repositories: nothing GPL enters either tree. `litehtml` (BSD-3-Clause, v0.10)
and `Lexbor` (Apache-2.0, v3.0.1) are the engine; NetSurf's engine, which is
GPL-2.0 with an OpenSSL exception, is what ADR 0005 rules out. The kernel links
none of it, and `tools/check-licences.sh` here is the copy that CI runs against
this tree, because the kernel is where a copied driver header would arrive.
