# Licence policy: lubb

The rule for this repository, and the process for anything that arrives in it.
Read this before adding a dependency, copying code from another kernel, or
vendoring a binary.

**Status of this repository: MIT.** The text is in `LICENSE` at the root: "MIT
License, Copyright (c) 2026 Youssef Mahesh". It is not to be changed without an
ADR (see `docs/adr/0001-licence-mit.md`).

This is a kernel, so the policy has one section ghimd's does not: §3, on code
that was written by reading another kernel. That is where the real risk in this
tree sits.

---

## 1. What MIT means here

MIT is permissive. Anyone may use, copy, modify, merge, publish, distribute,
sublicense and sell this code, including in closed products, as long as they keep
the copyright notice and the permission notice with it.

| | |
| --- | --- |
| Permitted | commercial use, modification, redistribution, sublicensing, private use, static or dynamic linking into anything |
| Required | the copyright line and the MIT permission text travel with every copy or substantial portion, in source and in binary distributions |
| Forbidden | using the author's name to endorse a derived product; anything the licence does not grant |
| Not granted | **no patent licence**, **no trademark rights**, **no warranty**, no liability accepted |

Two consequences that matter for a kernel:

- **No patent grant.** Bus protocols, file systems and codecs are where patents
  live. MIT grants none and defends against none. `DEPENDENCIES.md` records the
  patent question for every component for this reason.
- **No rights in the name.** "Lubb" and "Ghimd" are not protected by the licence.
  A trademark is a separate act.

---

## 2. What may come in

Verdicts are about **combining the code into this tree and distributing the
result under MIT**. Not legal advice; a case that is not on this list needs a
decision before the code lands.

### Allowed, with the obligation named

| licence | obligation | notes |
| --- | --- | --- |
| MIT, ISC, 0BSD, Zlib | keep the copyright and permission notice | |
| BSD-2-Clause | keep the copyright notice and the disclaimer | **Limine is BSD-2-Clause and is vendored here** |
| BSD-3-Clause | as BSD-2, plus no endorsement by the author's name | |
| Apache-2.0 | keep `LICENSE`, ship `NOTICE` if there is one, state changes, honour the patent-termination clause | compatible with an MIT whole; not with GPL-2.0-only code in the same work |
| Unicode-3.0 | keep the Unicode notice | only if a Unicode table is ever vendored |
| SIL OFL 1.1 (fonts) | ship `OFL.txt`, do not sell the font alone, no Reserved Font Name on a modified version | already the case in `assets/fonts/` |
| public domain / CC0 | record the provenance anyway | |
| MPL-2.0 | the MPL'd files stay MPL | needs an ADR |

### Not allowed in this tree

| licence | why |
| --- | --- |
| **GPL-2.0, GPL-3.0, AGPL** | copyleft: the distributed work would have to be GPL. **The Linux kernel is GPL-2.0-only, and it is the reference for most of the drivers here.** Copying its code forces the change; see §3 |
| LGPL (statically linked) | a kernel and its programs are one static artifact; there is no dynamic boundary to rely on |
| CDDL, SSPL, BUSL, Commons Clause | copyleft with practical problems, or restrictions MIT cannot carry forward |
| CC-BY-NC, CC-BY-SA, CC-BY | not software licences; NC and SA contradict what MIT grants |
| "no licence", unmarked public repositories | no grant. Public is not permission |

### Vendored binaries

Limine is vendored in `limine/` as a prebuilt bootloader plus its licence. That
is allowed and the licence file must stay exactly where it is. A vendored binary
is not a dependency that `cargo` tracks, so it appears in `DEPENDENCIES.md` by
hand and nobody removes its licence file when "tidying" the directory.

---

## 3. Code written by reading another kernel

This is the section that matters most here. The drivers in this tree were written
from hardware specifications, and their comments say which implementations were
used as a model: `hda.rs` cites Linux's `snd_hda_intel` and `azx_init_cmd_io`,
`net.rs` cites `e1000e`, `xhci.rs` cites `xhci-ring`, `ps2.rs` cites `i8042` and
the OSDev controller notes, `platform.rs` cites Linux's `pci_read_bases` and
SerenityOS's PCI code. Linux is GPL-2.0-only. SerenityOS is BSD-2-Clause.

**The rule, in three lines.**

- **Allowed.** Register names and offsets, bit definitions, protocol structures
  and magic numbers from a published specification; the sequence of steps a
  specification or a hardware manual describes; errno values and their meanings;
  the *name* of a function in another kernel cited as a design reference.
- **Allowed with care.** Naming the other implementation in a comment. It is
  honest and it is what this tree does. But the code under that name must be this
  project's own, and where a specification exists the citation should point at
  the specification, because a citation is evidence of reading and a reader will
  ask what was read.
- **Not allowed.** Copying a function body, a table, a comment block or a
  constant table out of a GPL project and rewording the identifiers. Renaming,
  restructuring and translating do not change the licence of the expression that
  was copied. This includes copying from a GPL driver "just the setup sequence",
  which is the most common way this goes wrong.

If a device cannot be driven without copying a GPL driver line by line, the
options are: write it from the specification, find a permissively licensed
implementation, or change the project's licence. `docs/adr/0001-licence-mit.md`
records what the last of those would take.

**What was reviewed, and the result.** Every citation of another kernel in this
tree was collected and read for this policy (22 mentions of Linux, 2 of the
OSDev notes, 1 of SerenityOS; no mention of seL4, Fuchsia, Zircon or Redox).
They are design references and register-level facts: function names, orderings,
register bits, errno values. No function body, table or comment block was found
copied. That is a citation review, not a plagiarism audit: it can show where the
tree says it read something, and it cannot prove a negative about code nobody
cited. One case is a genuine copy and it is handled: the Limine protocol struct
layouts in `kernel/src/boot/mod.rs`, taken from `limine.h` version 12, which is
BSD-2-Clause and needs its notice to travel. That is open item 1 in
`DEPENDENCIES.md`.

---

## 4. How attribution and notices are maintained

| what | where it lives | who keeps it |
| --- | --- | --- |
| the project licence | `LICENSE` at the root of each repository | nobody edits it without an ADR |
| the inventory of everything brought in | `DEPENDENCIES.md`, regenerated at each change | whoever adds the thing, in the same commit |
| a vendored binary or font | its own directory with its own licence file untouched (`limine/LICENSE`, `assets/fonts/OFL.txt`) | whoever vendors it |
| a copied header or protocol definition | a line at the top of the file naming the source, its version, its licence, and where the notice lives | whoever copies it |
| adapted code | the same line, plus what changed | whoever adapts it |
| the ABI shared with ghimd | `crates/abi` in both trees | whoever changes the contract, **in both trees** |

**An obligation on a binary artifact is discharged inside the artifact, not in the
repository that produced it.** A licence that asks for a notice to accompany a
distribution is asking about the ISO, the stick image and the program the kernel
embeds, not about the tree they were built from. Keeping the notice in `assets/`
or in a vendored directory does not discharge it; copying it into the artifact
does. lubb's build does that for the ISO and the USB image, and
`tools/check-notices.sh` fails the build when either loses one.

The test: **someone who receives the binary can find, without asking, every
notice the licences in it require.** Today the kernel image carries this
project's code, Limine's bootloader (BSD-2, notice in `limine/LICENSE`), IBM Plex
(OFL, notice in `assets/fonts/OFL.txt`) and the desktop program built from ghimd.
That is the whole list, and it is short enough to keep short.

---

## 5. The checklist for bringing in outside code

Copy this into the commit message or pull request and fill it in. Ten questions;
if any answer is "no" or "unknown", the code does not land.

1. **What is it, exactly?** Name, version, upstream URL, and the commit or
   release the code was taken from.
2. **What is its licence, from the source, not from memory?** The `LICENSE` file
   in the project itself, or the specification's own terms.
3. **Is it on the allowed list in §2?** If it is in the grey zone, say which
   category and why.
4. **Is it compatible with MIT distribution of the whole?** Check the copyleft
   column, not the "is it open source" question.
5. **Does it have a patent posture?** Apache-2.0 grants one; MIT does not. A bus
   protocol or a codec with a licensing programme is a decision, not a detail.
6. **Is it runtime or build-time?** This tree has no runtime dependencies at all
   today. The first one is a change of posture and needs an ADR.
7. **What notices does it require, and where will they live?** `LICENSE`,
   `NOTICE`, an in-file header, or `DEPENDENCIES.md`. Name the file.
8. **Was any of it copied rather than depended on?** For a driver read from
   another kernel, this is the whole question. Say which specification and which
   implementation, and what was taken from each.
9. **What does it add to the tree?** Lines, licence surface, and what happens if
   it is removed again.
10. **Does it change the licence posture?** Copyleft code, or a notice the
    project does not yet carry, needs an ADR before merge, not after.

Then: add the entry to `DEPENDENCIES.md` in the same commit.

---

## 6. Changing the project's own licence

MIT is the approved state. A change needs all of:

1. An ADR in `docs/adr/` naming the trigger, the new licence, and what it does to
   existing users, existing releases, and every component in `DEPENDENCIES.md`.
2. Youssef's explicit decision. He is the copyright holder today. The first
   outside contribution ends that being his alone.
3. A compatibility check of every component against the new licence. Everything
   in this tree is GPL-compatible today; nothing would have to be removed by a
   move to GPL.

**The asymmetry.** While he is the only copyright holder he can relicense freely
in either direction for future versions. A version already published under MIT
stays MIT for everyone who received it. Publishing is the irreversible step, not
relicensing.

**Contributions.** MIT carries no contributor licence agreement. The first
outside contribution means a later relicence needs that contributor's consent.
That is a decision for Youssef, before the first merge, not a default.

---

## 7. Keeping this honest

- `DEPENDENCIES.md` states the commit it was generated at. Re-generate it when
  anything is vendored or added, and when `crates/abi` changes.
- A new file whose provenance nobody can name is a bug of the same severity as a
  failing test: it is unreviewable by construction.
- The two `crates/abi` copies are the one place where a licence review of this
  tree is not automatically a review of the other tree. They are already not
  identical (ghimd's copy has a network service this one does not). When the
  contract changes, both copies change and both `DEPENDENCIES.md` files say so.
