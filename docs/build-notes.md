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

The fix is one command after every edit:

    touch <the files you just wrote>

If a build reports a symbol, a field or a method that you can see in the source,
`touch` that source and build again before you go looking for the bug. The
second symptom is the same cause: an unchanged-looking crate that still compiles
against the old ABI.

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
