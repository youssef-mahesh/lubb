#!/usr/bin/env bash
# Builds the kernel and packs it into a bootable ISO image.
#
#   ./build.sh
#
# Needs: rustup (nightly + the x86_64-unknown-none target, see README) and
# xorriso. Produces build/kernel.iso.
set -euo pipefail
cd "$(dirname "$0")"

KERNEL=target/x86_64-unknown-none/release/lubb
ISO_ROOT=build/iso_root
ISO=build/kernel.iso

echo "==> building the program the kernel loads"
(cd prog/hello && RUSTFLAGS="-C relocation-model=static -C link-arg=-T$PWD/hello.lds -C link-arg=-zmax-page-size=0x1000" \
  cargo build --release --target x86_64-unknown-none)

echo "==> building the desktop program"
RUSTFLAGS="-C relocation-model=static -C link-arg=-T$PWD/prog/desktop/desktop.lds \
  -C link-arg=-zmax-page-size=0x1000 -C strip=debuginfo \
  -C target-feature=-soft-float,+sse,+sse2" \
  cargo build --release --target x86_64-unknown-none -p lubb-prog-desktop

# The kernel embeds `build/program.elf`, one fixed path, not this crate's target
# directory: the program is a build output. Copying it here is what makes the
# two halves separable - a kernel built from this tree boots whatever ELF sits
# at that path, and a different program needs no edit in the kernel.
PROGRAM=target/x86_64-unknown-none/release/desktop-program
mkdir -p build
cp "$PROGRAM" build/program.elf
chmod 0644 build/program.elf

# What the kernel is about to embed, printed so a boot can be checked against
# it. The kernel prints the same FNV-1a of the same bytes at startup; if the two
# numbers differ, the frame under review is not the frame this build made.
python3 - build/program.elf <<'HASHING'
import sys
hash = 0xcbf29ce484222325
for byte in open(sys.argv[1], "rb").read():
    hash = ((hash ^ byte) * 0x100000001b3) & 0xFFFFFFFFFFFFFFFF
print("==> program image %d (fnv-1a 64), %d bytes" % (hash, len(open(sys.argv[1], "rb").read())))
HASHING
# cargo fingerprints the embedded image by its timestamp, and a program rebuilt
# inside the same second can look unchanged to it - which is how a frame came
# back looking like a failed fix when it was a stale image. Dropping the crate's
# fingerprints makes the kernel take the bytes on disk every time; a `touch` of
# the source does not (and on some volumes leaves the file momentarily zeroed).
cargo clean -p lubb-os

echo "==> building the kernel"
cargo build --release -p lubb-os --bin lubb

echo "==> assembling $ISO"
rm -rf "$ISO_ROOT"
mkdir -p "$ISO_ROOT/boot" "$ISO_ROOT/EFI/BOOT"

cp "$KERNEL" "$ISO_ROOT/kernel"
cp limine.conf "$ISO_ROOT/"
cp limine/limine-bios.sys limine/limine-bios-cd.bin limine/limine-uefi-cd.bin "$ISO_ROOT/boot/"
cp limine/BOOTX64.EFI "$ISO_ROOT/EFI/BOOT/"

xorriso -as mkisofs \
    -b boot/limine-bios-cd.bin -no-emul-boot -boot-load-size 4 -boot-info-table \
    --efi-boot boot/limine-uefi-cd.bin -efi-boot-part --efi-boot-image \
    --protective-msdos-label \
    "$ISO_ROOT" -o "$ISO"

# Makes the same ISO bootable on a legacy BIOS as well. UEFI does not need it.
./limine/limine bios-install "$ISO" > /dev/null

echo "==> done: $ISO"
