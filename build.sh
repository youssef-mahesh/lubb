#!/usr/bin/env bash
# Builds the kernel and packs it into a bootable ISO image.
#
#   ./build.sh
#
# Needs: rustup (nightly + the x86_64-unknown-none target, see README) and
# xorriso. Produces build/kernel.iso.
set -euo pipefail
START_STAMP=$(mktemp)
touch "$START_STAMP"
cd "$(dirname "$0")"

KERNEL=target/x86_64-unknown-none/release/lubb
ISO_ROOT=build/iso_root
ISO=build/kernel.iso
PROGRAM=build/program.elf

echo "==> building the program the loader is proved on"
(cd prog/hello && RUSTFLAGS="-C relocation-model=static -C link-arg=-T$PWD/hello.lds -C link-arg=-zmax-page-size=0x1000" \
  cargo build --release --target x86_64-unknown-none)

# The second program: the one the kernel starts with a handle in its bootstrap
# page, so the capability model is proven by a program rather than by the boot.
echo "==> building the second program, the one that is handed a handle"
(cd prog/peer && RUSTFLAGS="-C relocation-model=static -C link-arg=-T$PWD/peer.lds -C link-arg=-zmax-page-size=0x1000" \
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

# cargo decides what to rebuild by mtime, and `cargo clean -p lubb-os` cannot be
# relied on here: it reports "Removed 0 files" (there is no .fingerprint or deps
# directory under target/x86_64-unknown-none/release) while cargo still counts
# the old object as current. The kernel then comes out of the previous build and
# a boot tests code that is not in the tree - which is how a fix looked like a
# failed fix, twice.
#
# A `touch` of the sources is worse, and this is measured rather than feared: on
# this volume touching crates/abi/src/lib.rs left it full of null bytes and the
# next build failed on it. So the whole target is cleaned instead. It costs a
# rebuild of the kernel and its crates, which is seconds, and it cannot damage a
# source file.
cargo clean

echo "==> building the kernel"
# LUBB_FEATURES carries an extra feature for the kernel, for a check that is not
# the boot path: `LUBB_FEATURES=lubb-kernel/smoltcp-net ./build.sh` builds the
# smoltcp fit check into the same image the boot path is proved on.
cargo build --release -p lubb-os --bin lubb ${LUBB_FEATURES:+--features "$LUBB_FEATURES"}

echo "==> assembling $ISO"
rm -rf "$ISO_ROOT"
mkdir -p "$ISO_ROOT/boot" "$ISO_ROOT/EFI/BOOT"

cp "$KERNEL" "$ISO_ROOT/kernel"
# The command line the bootloader hands the kernel. Empty by default; a job that
# wants a boot with the self-tests skipped sets LUBB_CMDLINE=no-selftests, and
# the boot prints which kind it is either way.
sed "s/LUBB_CMDLINE_PLACEHOLDER/${LUBB_CMDLINE:-}/" limine.conf > "$ISO_ROOT/limine.conf"
cp limine/limine-uefi-cd.bin "$ISO_ROOT/boot/"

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

# One boot entry, and it is the EFI one. This ISO used to carry a BIOS entry as
# well, and it was a claim the kernel could not keep: under a legacy BIOS the
# kernel faults in its own page-table self-check, because it takes over the
# tables the firmware left it and the ones a BIOS leaves do not have the shape
# that check requires (see run.sh). Making that path work means building page
# tables from scratch or relaxing the check - an architectural change, not a
# flag. Until that is decided the ISO is UEFI-only, and it says so by not
# advertising an entry it cannot honour.
xorriso -as mkisofs \
    --efi-boot boot/limine-uefi-cd.bin -efi-boot-part --efi-boot-image \
    --protective-msdos-label \
    "$ISO_ROOT" -o "$ISO"

# The done line is not decoration: a boot harness that is handed an ISO which
# was never written boots firmware and produces an empty serial log, which looks
# exactly like a program that crashed before it printed. Measured on 1 Jan 2027,
# twice. So the ISO is checked here, and a missing or stale one fails the build
# rather than reaching a harness.
if [ ! -s "$ISO" ]; then
    echo "build: FAILED, $ISO was not written" >&2
    exit 1
fi
if [ "$ISO" -ot "$START_STAMP" ]; then
    echo "build: FAILED, $ISO was not written by this run" >&2
    exit 1
fi
echo "==> done: $ISO"
