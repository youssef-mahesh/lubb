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
