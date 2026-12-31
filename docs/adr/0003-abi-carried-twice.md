# ADR 0003: the security-relevant ABI is carried twice, and checked

- **Status:** accepted
- **Date:** 30 December 2026
- **Decision owner:** Youssef Mahesh
- **Applies to:** `youssef-mahesh/lubb` and `youssef-mahesh/ghimd`, at
  `crates/abi/src/ipc.rs` and `crates/abi/src/memory.rs`
- **Supersedes:** nothing. It records what the two trees already do, and adds the
  check that makes the duplication survivable.
- **Not mirrored.** It is about how the pair is kept, so it lives where the
  kernel's copy of the ABI lives. `docs/adr/README.md` records that.

## Context

`crates/abi` exists in both repositories. Both copies are maintained by hand.
Today:

| file | state |
| --- | --- |
| `src/ipc.rs` | identical in both |
| `src/memory.rs` | identical in both |
| `src/display.rs`, `src/mock.rs`, `src/mod.rs` | **diverged** |

The divergences are real and not accidental: in ghimd the package is named
`ghimd-abi` rather than `lubb-abi`, `DisplayInfo` carries a `detail` field the
kernel's copy does not have, and ghimd's copy has a `NetworkService` trait the
kernel's copy does not have. Nothing checks either copy against the other.

The capability work changes `ipc.rs`: rights, generations, and later a message
that carries a handle. A contract with two copies and no check is how a program
is built against one definition of a handle and run against another.

## Decision

1. **Carry the two security-relevant files twice, identical.** `ipc.rs` and
   `memory.rs` are the same bytes in both repositories. A change to either is
   two commits, one in each tree, in the same round.
2. **Check it rather than trust it.** `tools/compare-contract.sh` compares the
   whole contract, `crates/abi` and `crates/elf`, against the other tree and
   fails on any difference that `docs/contract-expected.txt` does not record.
   ghimd's boot job runs it on every push, with `lubb` checked out beside the
   system. It is one tool for the whole contract, not one per file: a second
   comparison would be a second thing to keep true.
3. **Do not converge yet.** Convergence needs one of: a third repository that
   both trees depend on, a git submodule, or a path dependency across two
   checkouts that CI would have to arrange. Each changes how the trees build for
   everyone, and the capability work is the wrong round to change the build in.
   The question is left open, not answered by default.

## What would force convergence

This is a deferral with a trigger, not an answer that stands forever. The trees
converge when any one of these becomes true:

1. **A third file diverges for a reason that is not the package name.** Today the
   only differences are `ghimd-abi` versus `lubb-abi`, `DisplayInfo::detail` and
   `NetworkService`. If a security-relevant file needs a difference, the pair is
   no longer one contract and the check cannot save it.
2. **A change to `ipc.rs` or `memory.rs` is ever committed to one tree and not
   the other.** That is the failure the check exists to catch; catching it is
   the signal to remove the possibility rather than to keep watching for it.
3. **A second consumer appears** - a driver crate, a test harness or a program
   that links the ABI from outside these two trees. Three copies of a contract
   is not a maintenance cost, it is a different design.
4. **The build already has to reach across the two checkouts** for another
   reason, at which point the path dependency is free and the argument for
   carrying the file twice has gone.

## Consequences

- An ABI change lands as two commits with the same content. The parity check is
  what makes the second one impossible to forget.
- The check covers `ipc.rs` and `memory.rs`, the two files where a difference is
  a security difference. It does not cover `display.rs`, `mock.rs` or `mod.rs`,
  which have diverged on purpose and are described in both READMEs.
- A failure of the check is a failure of the build, not a warning. It names each
  differing file and prints the diff, so the fix is mechanical.
- A difference that is deliberate goes into `docs/contract-expected.txt` with
  the file named, not into a second tool and not into a silenced check. The file
  records a divergence; it does not bless it.
- If the trees converge later, this ADR is what the next one supersedes.
