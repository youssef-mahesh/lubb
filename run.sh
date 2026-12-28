#!/usr/bin/env bash
# Boots build/kernel.iso in QEMU.
#
#   ./run.sh
#
# Uses the UEFI firmware from the `ovmf` package when it is installed, and
# falls back to the legacy BIOS otherwise.
set -euo pipefail
cd "$(dirname "$0")"

ISO=build/kernel.iso
if [ ! -f "$ISO" ]; then
    echo "there is no $ISO yet: run ./build.sh first" >&2
    exit 1
fi

# Where different distributions put the UEFI firmware. Set OVMF_DIR yourself
# to point at a copy somewhere else.
for directory in /usr/share/OVMF /usr/share/ovmf /usr/share/edk2/x64 /usr/share/edk2-ovmf/x64 /usr/share/qemu; do
    if [ -n "${OVMF_DIR:-}" ]; then break; fi
    if [ -f "$directory/OVMF_CODE_4M.fd" ] || [ -f "$directory/OVMF_CODE.fd" ] || [ -f "$directory/OVMF.fd" ]; then
        OVMF_DIR="$directory"
        break
    fi
done

if [ -z "$OVMF_DIR" ]; then
    echo "UEFI firmware (OVMF) not found, booting with the legacy BIOS instead."
    echo "For a real UEFI boot, install it first:  sudo apt install ovmf"
    exec qemu-system-x86_64 -machine pc -m 512M -nic none -cdrom "$ISO"
fi

# The firmware is split in two: a read-only code half and a variable store that
# QEMU needs a writable copy of.
if [ -f "$OVMF_DIR/OVMF_CODE_4M.fd" ]; then
    CODE="$OVMF_DIR/OVMF_CODE_4M.fd"
    VARS_SOURCE="$OVMF_DIR/OVMF_VARS_4M.fd"
elif [ -f "$OVMF_DIR/OVMF_CODE.fd" ]; then
    CODE="$OVMF_DIR/OVMF_CODE.fd"
    VARS_SOURCE="$OVMF_DIR/OVMF_VARS.fd"
else
    exec qemu-system-x86_64 -machine q35 -m 512M -nic none -bios "$OVMF_DIR/OVMF.fd" -cdrom "$ISO"
fi

VARS=build/OVMF_VARS.fd
[ -f "$VARS" ] || cp "$VARS_SOURCE" "$VARS"

exec qemu-system-x86_64 \
    -machine q35 -m 512M -nic none \
    -drive if=pflash,format=raw,unit=0,readonly=on,file="$CODE" \
    -drive if=pflash,format=raw,unit=1,file="$VARS" \
    -cdrom "$ISO"
