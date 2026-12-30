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
2. **Check it rather than trust it.** `ghimd/tools/check-abi-parity.sh` compares
   the two files against the lubb checkout and fails on any difference. ghimd's
   CI checks out `youssef-mahesh/lubb` beside the system, so the check runs on
   every push there.
3. **Do not converge yet.** Convergence needs one of: a third repository that
   both trees depend on, a git submodule, or a path dependency across two
   checkouts that CI would have to arrange. Each changes how the trees build for
   everyone, and the capability work is the wrong round to change the build in.
   The question is left open, not answered by default.

## Consequences

- An ABI change lands as two commits with the same content. The parity check is
  what makes the second one impossible to forget.
- The check covers `ipc.rs` and `memory.rs`, the two files where a difference is
  a security difference. It does not cover `display.rs`, `mock.rs` or `mod.rs`,
  which have diverged on purpose and are described in both READMEs.
- A failure of the check is a failure of the build, not a warning. A comment in
  the script says which file diverged and prints the diff, so the fix is
  mechanical.
- If the trees converge later, this ADR is what the next one supersedes.
