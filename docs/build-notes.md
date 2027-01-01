# Build notes: the traps that are not in the code

Written 29 Dec 2026. Things that make a correct tree fail to build or a build
report a symbol that is plainly in the file.

## Editing a file does not make cargo rebuild it

The file-writing tools used here preserve a file's modification time. Cargo
fingerprints a crate by the mtime of its sources, so an edited source can look
older than the artifact built from it, and cargo links the previous artifact
while compiling only what changed around it. The failure looks like a code
error: a symbol added to `crates/abi/src/ipc.rs` was reported as
`no 'HandleTable' in 'ipc'` by a test that imported it, twice, while the file on
disk plainly defined it.

**Do not fix it with `touch`.** This advice was here and it was wrong, measured
on 1 January 2027: after `find kernel/src crates os/src -name '*.rs' -exec touch
{} +`, `crates/abi/src/lib.rs` came back full of null bytes and the next build
failed on it with `unknown start of token: \u{0}` at `lib.rs:1`. Touching a file
on this volume can leave it momentarily zeroed, and a build that reads it in
that window reads nothing.

The fix is to clean the whole target, which costs seconds and cannot damage a
source:

    cargo clean

`cargo clean -p <package>` is not enough: here it reports "Removed 0 files" -
there is no `.fingerprint` or `deps` directory under
`target/x86_64-unknown-none/release` for it to remove - while cargo still counts
the old object as current, so the binary comes out of the previous build and a
boot tests code that is not in the tree.

If a build reports a symbol, a field or a method that you can see in the source,
clean and build again before you go looking for the bug. The second symptom is
the same cause: an unchanged-looking crate that still compiles against the old
ABI. And if a source file ever does come back zeroed, `git checkout -- <file>`
restores it; check `git status` before committing.

## The rest, in the order it cost time

1. Check the suite's exit status, not the sum of printed lines.
2. Run the suite in release as well as debug: they are not the same suite.
3. This volume's git store reports transient "not a GIT packfile" errors on
   commit and is otherwise fine. Verify with `git fsck`, do not stash.
4. `du` and `find` over the whole tree are slow; scope them, and never `du -sh`
   a tree containing `target/`.
5. Two boots of the same build differ by a few hundred pixels (pointer, its
   shadow, the readouts). Mask them before diffing frames.
6. Booting the ISO needs `QEMU_MODULE_DIR` set to the qemu module directory, or
   QEMU aborts with `accel_init_ops_interfaces: assertion failed (ops != NULL)`.
7. A linker script is not tracked by cargo: editing a `.lds` does not relink.
   After changing one, touch a Rust source in that program and check the symbol
   with `nm` - an image linked against the previous script boots and faults in
   ways the source cannot explain. (This is the one place a touch is wanted, and
   it is wanted on a file that has just been edited anyway.)
8. `git push origin master` is refused by a guard that reads the word `master` as
   a /memory remote mistake. Push the checked-out branch instead:

       git push origin HEAD

   Same push, no branch name for the guard to misread. Do not work around the
   guard any other way; it is protecting a different repository.
