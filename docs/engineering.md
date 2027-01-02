# Engineering rules

These are the rules the two repositories are built by. They live here, once, in the kernel
repository, because a rule kept in two places drifts and this project has already paid for
that once: the two copies of `crates/abi` were described as identical in both READMEs after they
had stopped being identical. ghimd points at this file instead of copying it.

Nothing here is aspirational. Every rule below exists because something went wrong without
it, and most of them name the thing that went wrong.

## 1. The contract

`crates/abi` and `crates/elf` exist in both repositories because the boundary lives there:
the ABI is the contract the two halves share, and `elf` is the image format the loader
reads. They are maintained by hand and they have already diverged:

| what | lubb | ghimd |
| --- | --- | --- |
| the package name in `crates/abi/Cargo.toml` | `lubb-abi` | `ghimd-abi` |
| `DisplayInfo` in `crates/abi/src/service/display.rs` | no `detail` field | carries `detail` |
| `NetworkService` | absent | present, with `service/network.rs` and a mock implementation |
| the package name in `crates/elf/Cargo.toml` | `lubb-elf` | `ghimd-elf` |

**The rule: a contract with two copies will diverge.** Either there is one source and the
other copy is generated from it or checked against it, or a check fails the build when the
two differ. There is no third option, and "we will keep them in step by reading them" is the
option that produced the table above.

The check is wired in: ghimd's boot job runs it on every push, before it builds anything,
with the expected list below. It is the one place the two trees are compared, and there is
one tool that does the comparing.

`tools/compare-contract.sh` is the check, and it does not decide the outcome:

    ./tools/compare-contract.sh              # from either repository
    ./tools/compare-contract.sh --other ../ghimd --expected docs/contract-expected.txt

It compares both trees, prints every differing file with a short diff, and exits non-zero
when anything differs. `docs/contract-expected.txt` lists the differences that are accepted
today, so a new divergence fails immediately while the existing ones are recorded rather
than hidden. Converging the two trees empties that file and turns the check into "identical
or the build fails"; that decision belongs to whoever does the capability work, not to this
document.

**How it is wired in.** One step, in whichever repository owns
the decision, after the other tree is checked out beside it (ghimd's CI already checks out
lubb):

    ./lubb/tools/compare-contract.sh --other ./lubb --expected lubb/docs/contract-expected.txt

## 2. Every stage answers six questions, in this order

1. **What changed.**
2. **Why this design.**
3. **What alternatives were tried**, and why they lost.
4. **What passed and what failed**, with the command that showed it.
5. **The effect on performance, memory and security.**
6. **What becomes possible afterwards.**

No stage closes on a report. A stage closes on code, tests and evidence someone else can
reproduce from the repository. The six questions are the shape of the closeout, not a
substitute for it.

## 3. Verification is the product

A test that has never failed has not been shown to test anything. It may be testing the
thing, or it may be asserting something that is true no matter what the code does. The only
way to know is to break the code on purpose and watch it go red.

So: **once per stage, break the thing deliberately, record that the check went red, and put
it back.** The record is the stage's evidence, and it goes in the closeout.

Three times in this project a green check was not evidence, and each one is a different
failure mode:

- **The gallery did not compile while CI was green.** The job that was supposed to build it
  did not build it, so nothing failed.
- **A boot check could not read its own log**, because the kernel was writing past the end
  of a buffer. The check ran, found nothing, and reported the nothing as a result.
- **A job reported success for work it never ran**, because the container could not see
  `/dev/kvm` and the harness treated "could not start" as "nothing to do".

None of the three was a broken test. Each was a check whose failure path looked like
success. That is what the deliberate break is for.

## 4. Measurements

- **No number from a single sample.** Report the median and the spread. A single frame time
  is an anecdote; the distribution is the measurement.
- **State the environment with every number**: the QEMU version, the host, the build, the
  input. A number without its environment is not comparable to anything, including itself
  tomorrow.
- **The emulator is never presented as the machine.** Every timing this project has was
  taken in QEMU under software emulation. That describes the emulator. It says nothing about
  any physical computer, and it must not be written as though it does.
- **The build identity is the FNV pair, not a file hash.** `build.sh` prints the FNV-1a 64 of
  `build/program.elf`; the kernel prints the FNV-1a 64 of the bytes it embedded. Those two
  numbers, compared within one build, are what says a frame belongs to a build. They are not
  a content hash of the source and cannot be: rustc mangles a handful of internal symbol
  names with a per-build number, so the same source does not produce the same bytes twice.
  The READMEs say why, and the same paragraph appears in both because it is the same rule.
- `docs/measurement.md` holds the longer form: print the raw thing, compare it to a source
  that did not come from this code, and when it cannot be checked here, say which machine
  would check it and do not claim it.

## 5. Licences

**Permissive only.** MIT, BSD-2, BSD-3, Apache-2.0, ISC, Zlib, OFL. No GPL or AGPL code is
linked into either tree; GPL projects are read as references and reimplemented, never copied.

**The notice travels with the artifact, not only with the repository.** A repository is not
what gets published. The images are, so the obligations are discharged inside the images.

Three obligations, and where each is discharged:

| obligation | where it comes from | where it is discharged |
| --- | --- | --- |
| MIT | this project | `LICENSE`, in both repositories, and copied to the root of `build/kernel.iso` and of the FAT32 volume in `build/lubb-usb.img` |
| BSD-2-Clause | the Limine bootloader in `limine/`, and the protocol definitions copied into `kernel/src/boot/mod.rs` | `limine/LICENSE` is copied into the image as `LIMINE-LICENSE`; the copied definitions are recorded in `NOTICE` |
| SIL OFL 1.1 | the IBM Plex faces in `assets/fonts/` | `assets/fonts/OFL.txt` is copied into the image; the faces are embedded in the program the kernel loads |

`tools/check-notices.sh` reads both artifacts and fails when any of the three is missing from
either. That check is the rule: a licence obligation is met when the artifact carries the
notice, not when the repository does.

A new dependency is a licence decision before it is a code decision. `DEPENDENCIES.md` in
each repository records what is there, direct and transitive, with the licence read from the
crate itself.

## 6. Decisions

Every architectural choice that is not obvious goes in an ADR under `docs/adr/`, numbered in
the order taken, indexed in `docs/adr/README.md`.

The shape is set by the two that exist:

- [0001](adr/0001-licence-mit.md): MIT as the licence. It is **mirrored**, identical in both
  repositories, because it governs both.
- [0002](adr/0002-uefi-only.md): UEFI only in this release. It is **lubb only**, and its
  header says so, because ghimd builds no image.

An ADR records: status, date, owner, what it applies to, what it supersedes, the context, the
decision, the alternatives that lost, the consequences, and **the conditions under which it
should be revisited**. That last field is the one that keeps an ADR from becoming a monument:
0002 is revisited when someone decides to build page tables from scratch or to relax the
boot check, and the ADR says which.

A decision that changes a previous one is a new ADR that supersedes it. It is not an edit to
the old one.

## 7. The runner is part of the proof

Two failures tonight, both of them the same mistake in different clothes.

**A skipped job is not a passing job.** The keyboard job - the one thing stage two
was waiting for - never ran, because the job above it failed at `./build.sh`. Its
status was "skipped", which reads like "not needed" and means "not attempted". A
red step at the top of a workflow hides every step below it, so the question is
never "is the failing step the interesting one" but "what has not run yet".

**"It builds here" is not "it builds".** The build failed on the runner all
evening behind a single `#error`: libstdc++ 13 refuses its own headers in
freestanding mode, and the C++ translation units were compiled with
`-ffreestanding`. This machine's libstdc++ is older and tolerated it, so every
local build was green while every pushed one was red. A build that is only true
on the machine it was written on is not a build.

The rule: **a stage is not done until the runner says so.** Locally green is
evidence about this machine. The step names and their conclusions are readable
without any rights, so a job is split one assertion per step and the assertions
are written to name themselves; the log needs rights, so the evidence a person
will need later goes back into the repository as an artifact.

## 8. The machine you build on is part of the build

A toolchain or a tool that lives somewhere a rebuild clears is a session lost, and
this cost two of them. The rules that came out of it:

- **The toolchain goes somewhere durable.** A rustup install under `$HOME/.cargo`
  does not survive a rebuilt sandbox; one under `/workspace` (`RUSTUP_HOME`,
  `CARGO_HOME`) does. A clone lives in `/workspace` for the same reason, and a
  commit worth keeping is pushed as soon as it exists, because a clone and a
  credential in a scratch path are one rebuild away from gone.
- **A tool from a sysroot needs its libraries named.** `xorriso` from a prefix
  under `/workspace` fails with `libisoburn.so.1: cannot open shared object file`
  until `LD_LIBRARY_PATH` points at that prefix's `lib/x86_64-linux-gnu`. The same
  goes for QEMU's module directory. The build is not broken when this happens; the
  shell is missing two variables.
- **A partial install can roll back and look like a hang.** The first rustup
  install here died on a component conflict and rolled back after twenty minutes.
  Installing without `--component rust-src` took forty seconds; nothing this
  repository builds needs it.

## Before a commit

- The six questions are answered for the stage this commit belongs to.
- Something was broken on purpose this stage and went red.
- If `crates/abi` or `crates/elf` changed: `./tools/compare-contract.sh` was run and its
  result is in the closeout.
- If a number is in the message: the median, the spread and the environment are there too.
- If a dependency was added: it is permissive, `DEPENDENCIES.md` was regenerated, and the
  artifact check still passes.
- If a non-obvious choice was made: there is an ADR for it, with its revisit conditions.

## Where the pure logic is tested, and what still is not

`kernel` has no `tests/` directory and no dev-dependencies. Everything in it is
proved by a boot, which is the right proof for a driver talking to real hardware
but a poor one for logic that does not touch a device - a name parser, a
signature rule, a FAT arithmetic.

It was paid for once already. On 2 January 2027 a 16-bit mask on the AHCI port
signature turned an optical drive into a disk, and the only way to see it was to
boot: the fix now carries a check that prints on every boot
(`ahci: the signature rule holds: a drive is a disk, an ATAPI device is not`),
which is a boot-time test standing in for a unit test.

The answer is not to test the kernel crate on the host - it is `no_std`, it is
built for `x86_64-unknown-none`, and it writes port registers - but to move the
logic that has no device in it into a crate that can be. `crates/usb`
(`lubb-usb`) is the first: descriptor walks, event decoding, context size,
scratchpad counts and the port state decision, with no port I/O and no unsafe,
tested on the host.

    cargo test -p lubb-usb --target x86_64-unknown-linux-gnu

That harness paid for itself on the first boot after it was written, and the
logs are the receipt: `logs/usb3.log` has
`xhci: contexts 32 bytes each, scratchpad buffers 15`, and `logs/usb4.log` has
`scratchpad buffers 0` for the same controller. The count had read bits 4:0 of
HCSPARAMS2, which are the isochronous scheduling threshold, and the new refusal
would have turned USB off on every machine, including the one where it works.
The low field is bits 31:27, and the test now carries QEMU's own value so it
cannot come back.

What is still boot-proved only: the long-name and path code in `src/fs.rs`, and
everything in `drivers/` that touches a controller. The next candidate for the
same treatment is `src/fs.rs`'s name assembly, which takes bytes and returns
names and needs nothing else.

## The wheel cannot be proved on this emulator

A PS/2 mouse with a wheel is asked for its fourth packet byte the way
Microsoft's driver did: three sample-rate changes (200, 100, 80) and then a
device id read, which answers 3 on a mouse with a wheel. On QEMU's emulated
mouse the first three are acknowledged and the id command is not answered at
all - measured on 2 January 2027, `ps2: wheel handshake steps 3 of 4`, with the
status byte 0x1c at the failure (no output buffer full, no aux data), so it is
not the driver reading the answer wrongly: there is no answer.

So the wheel stays unproved here, and scroll is driven by keys instead - arrows,
Home and End - which moves the same page offset a wheel would. The `Scroll`
event stays in the ABI for the machine that has one.
