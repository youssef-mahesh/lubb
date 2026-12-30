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
PROGRAM=build/program.elf

echo "==> building the program the loader is proved on"
(cd prog/hello && RUSTFLAGS="-C relocation-model=static -C link-arg=-T$PWD/hello.lds -C link-arg=-zmax-page-size=0x1000" \
  cargo build --release --target x86_64-unknown-none)

# The kernel embeds build/program.elf, one fixed path, and knows nothing about
# where it came from: the program is a build output. ghimd builds the
# desktop into exactly this file; with no such file here, the hello program
# stands in, which is enough to prove the loader and the frame the kernel
# reaches. Dropping a different ELF at this path boots it with no edit.
mkdir -p build
if [ ! -f "$PROGRAM" ]; then
    echo "==> no $PROGRAM: the hello program stands in for the desktop"
    cp prog/hello/target/x86_64-unknown-none/release/hello "$PROGRAM"
fi

# What the kernel is about to embed, printed so a boot can be checked against
# it. The kernel prints the same FNV-1a of the same bytes at startup; if the two
# numbers differ, the frame under review is not the frame this build made.
python3 - "$PROGRAM" <<'HASHING'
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

# The notices the licences require travel with the artifact, not only with the
# repository that produced it: this ISO is what gets published, and an obligation
# on a binary distribution is discharged inside the distribution. LICENSE is this
# project's MIT notice, LIMINE-LICENSE is the bootloader's BSD-2-Clause notice
# (its binaries are in boot/), and OFL.txt is the IBM Plex licence - the kernel
# embeds those faces for the fault screen.
cp LICENSE "$ISO_ROOT/LICENSE"
cp limine/LICENSE "$ISO_ROOT/LIMINE-LICENSE"
cp assets/fonts/OFL.txt "$ISO_ROOT/OFL.txt"
cp limine/BOOTX64.EFI "$ISO_ROOT/EFI/BOOT/"

xorriso -as mkisofs \
    -b boot/limine-bios-cd.bin -no-emul-boot -boot-load-size 4 -boot-info-table \
    --efi-boot boot/limine-uefi-cd.bin -efi-boot-part --efi-boot-image \
    --protective-msdos-label \
    "$ISO_ROOT" -o "$ISO"

# Makes the same ISO bootable on a legacy BIOS as well. UEFI does not need it.
./limine/limine bios-install "$ISO" > /dev/null

echo "==> done: $ISO"
