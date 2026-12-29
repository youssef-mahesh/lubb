# hello: a program image

The smallest thing the loader can be proved on. Its own workspace, its own
linker script, its own address (0x400000), nothing linked in from the kernel.

Build it from the repository root:

    cd prog/hello
    RUSTFLAGS="-C relocation-model=static \
      -C link-arg=-T$PWD/hello.lds -C link-arg=-zmax-page-size=0x1000" \
      cargo build --release --target x86_64-unknown-none

It produces `target/x86_64-unknown-none/release/hello`: an ELF executable with
a read-execute text segment at 0x400000 and a read-only segment after it. The
`elf` crate has a test that reads this file when it exists, so the reader is
checked against a real compiler's output and not only against headers made by
hand.

The linker script path must be absolute: rust-lld runs with the workspace root
as its working directory, not the package's, and a relative path fails to open.
