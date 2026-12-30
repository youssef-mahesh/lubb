# ADR 0001: MIT as the licence of Ghimd and Lubb

- **Status:** accepted
- **Date:** 30 December 2026
- **Decision owner:** Youssef Mahesh (copyright holder)
- **Applies to:** `youssef-mahesh/ghimd` and `youssef-mahesh/lubb`
- **Supersedes:** nothing. This is the first record of the decision; the choice
  had been discussed on 28 December but not written down.
- **Mirrored:** this file exists, identical, in both repositories
  (`ghimd/docs/adr/0001-licence-mit.md` and `lubb/docs/adr/0001-licence-mit.md`).
  The pair is not checked by anything; if it changes, it changes in both.

## Context

Ghimd and Lubb are a from-scratch operating system: a kernel in one repository
and the system above it in another, roughly 44,000 lines of Rust written by
Instinct at Youssef's direction, on his account, with him as the only copyright
holder. Both repositories are public. The intent recorded in the project notes is
to publish, to be read, to have the work attached to his name, and eventually to
attract people who add libraries and programs.

The licence question was left open on 28 December, when he asked whether he
could write his own licence. It is settled now: **MIT**, and it needs to be
recorded with its consequences, because three things in this project's direction
make the choice consequential:

1. The drivers were written by reading other systems. `hda.rs`, `net.rs`,
   `xhci.rs` and `ps2.rs` cite Linux by function name, and `platform.rs` cites
   Linux and SerenityOS. Linux is GPL-2.0-only. Nothing was copied, but the
   boundary between "read the specification" and "read the code" is exactly the
   boundary the licence lives on, and it will be tested again.
2. The system is one static artifact. The desktop program is embedded in the
   kernel image and entered in ring 3. There is no dynamic-linking seam behind
   which a differently licensed component could hide.
3. There will be dependencies. The tree already takes two build-time crates and
   will take more; a licence policy is cheaper before the first awkward one than
   after.

## Decision

Both repositories are licensed **MIT**, with the copyright line "Copyright (c)
2026 Youssef Mahesh", in a single `LICENSE` file at the root of each. The
`LICENSE` files are identical. Nothing else in either tree asserts a different
licence.

MIT was chosen because it is the shortest thing that grants everything the
project wants to grant: use, modification, redistribution, commercial use, and
combination with anything. It is compatible with every dependency the tree
carries and with every dependency it is likely to carry, it is understood by
everyone without a lawyer, and it puts no obstacle in front of a reader who wants
to try the code.

## Alternatives considered

| option | what it would have bought | why not |
| --- | --- | --- |
| **Apache-2.0** | an express patent grant, a patent-termination clause, and a `NOTICE` mechanism; the usual choice for infrastructure software | heavier for a project this size, adds a file every distributor must carry, and its patent clause is incompatible with GPL-2.0-only code, which would close a door this project may want to keep open. Reconsider if a patent-encumbered format enters the tree |
| **Dual MIT OR Apache-2.0** | the Rust ecosystem's default; the user picks | the same patent-clause problem, twice the text, and a decision deferred to every consumer instead of made once here |
| **MPL-2.0** | file-level copyleft: improvements to files come back, the rest of a product stays closed | a lasting obligation on every file, and it does not stop a fork that rewrites the files. Its benefit is real only if the project expects a commercial fork it wants to constrain |
| **GPL-3.0** | copyleft: forks stay open; the strongest fit for "an operating system people should be able to study" | it would make the system unusable inside any closed product, which is a bigger constraint than the project needs, and it forecloses the permissive future permanently for published versions. It remains available later (see below) |
| **GPL-2.0-only** | the Linux kernel's licence; would make driver code portable in | the most restrictive option, and the one that would matter only if Linux code were copied, which the policy forbids |
| **BSD-3-Clause** | MIT plus a no-endorsement clause | the no-endorsement clause is the only difference that matters, and MIT's silence on the name is covered by trademark law, which is the correct instrument for it |
| **A licence written for this project** | full control of every word | a licence nobody has read is a licence nobody trusts; it is not OSI-approved, it deters the readers and contributors the project wants, and it cannot be reviewed for compatibility with anything. This was the option he asked about on 28 December and it is the one to keep saying no to |
| **No licence / source-available** | nothing | the default is all rights reserved: nobody could legally use it, which contradicts the entire point |

## Consequences

**Good.** Anyone can read, run, change and ship it. Every dependency in the tree
is compatible with it. A reader can take one crate and use it in their own
project without a conversation. The project can still adopt GPL code later, in
the sense that MIT code may be included in a GPL work.

**Costly, and worth stating plainly.**

1. **No patent grant.** MIT says nothing about patents. If a file system, a
   codec or a protocol in the tree turns out to be patented, the licence offers
   no defence. This is the single largest legal exposure in an OS project, and it
   is the reason `DEPENDENCIES.md` records a patent question for every dependency
   rather than only a copyright one.
2. **No trademark.** The name "Ghimd" and "Lubb" get no protection from the
   licence. If the name matters (the project notes say it does), that is a
   separate act with a separate cost, and it should not be confused with the
   licence.
3. **No copyleft.** A company may take the tree, improve it, and ship a closed
   product without giving anything back. If that becomes unacceptable, the
   licence is the wrong instrument to fix it with after the fact, because
   published versions stay MIT for everyone who has them.
4. **The permissive direction is the irreversible one.** Relicensing is always
   possible for the copyright holder for future versions, in either direction.
   What is not possible is taking back permissions already granted. MIT today
   means MIT for these versions, permanently.
5. **Contributions freeze the decision.** MIT carries no contributor licence
   agreement. The first outside contribution means a later relicence needs that
   contributor's consent. If a copyleft future is plausible, the CLA or DCO
   decision belongs before the first merged contribution, not after.

## What adopting GPL later would actually require

Recorded now so the option is understood rather than assumed.

- **Who may do it.** Youssef, alone, while he is the only copyright holder. With
  outside contributions, every contributor must agree, unless a CLA was signed.
- **What changes.** The `LICENSE` file in both repositories, a statement in each
  README, and a note in the header of files that were previously MIT. Source
  distribution for every binary release follows from the licence itself, and the
  "preferred form for modification" is the source tree as built, which this
  project already ships in public.
- **What it does to the kernel and the system.** They are one work: the desktop
  program is linked into the kernel image. There is no boundary to argue about.
  A GPL Lubb means a GPL Ghimd.
- **What it does to the dependencies.** Everything in the tree today is
  GPL-compatible (MIT, Apache-2.0, Zlib, ISC, Unicode-3.0, OFL for the fonts as
  an aggregate). Nothing has to be removed.
- **Which GPL.** GPL-2.0-only and GPL-3.0 are not interchangeable with respect to
  code that comes from Linux: Linux is GPL-2.0-only, so a GPL-3.0 Lubb could not
  take Linux code even after the change. A GPL-2.0-only Lubb could. That is the
  one case where the version number decides something concrete.
- **What it does not do.** It does not retroactively bind anyone who already has
  an MIT copy.

## Revisit conditions

The decision is revisited, with a new ADR that supersedes this one, when any of
these becomes true:

1. **A device can only be supported by copying a Linux driver's code.** Then the
   choice is GPL for the whole work, or no driver. This is the most likely
   trigger, because the driver work is already the hardest part of the project
   and the reference implementations are all GPL.
2. **A required component is GPL-only** (a file system, a codec, a firmware
   loader). Same choice, and it should be made before the component is written,
   not after it has been integrated.
3. **A patent demand arrives, or a patent-encumbered format becomes necessary.**
   This pushes toward Apache-2.0 or a dual licence for the patent grant, not
   toward GPL.
4. **The first outside contribution is about to be merged.** Before that merge:
   decide CLA, DCO, or "no contributions", because it is the last moment the
   relicensing decision is free.
5. **A distributor wants to ship the system in a product under terms MIT does not
   satisfy.** Rare, and it is a negotiation, not necessarily a licence change.
6. **A commercial fork appears and he objects to it.** The remedy is copyleft for
   future versions, which does not affect the fork already taken. Worth knowing
   before it happens.
7. **The first public release.** Everything above is cheapest before it.

## References

- `LICENSE-POLICY.md` in each repository: what MIT permits, what may come in, and
  the review checklist.
- `DEPENDENCIES.md` in each repository: every dependency and its licence.
- Linux kernel licence: `COPYING`, GPL-2.0-only, with the syscall-table note in
  `Documentation/process/stable-api-nonsense.rst` on why the boundary is where it
  is.
- `docs/syscalls.md` in lubb, for the interface design this project chose instead
  of Linux's.
