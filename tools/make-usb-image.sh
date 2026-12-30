#!/usr/bin/env bash
# Builds one raw disk image that a USB stick can be written with.
#
#   ./tools/make-usb-image.sh
#
# Needs: rustup (nightly, x86_64-unknown-none), mtools (mcopy), dosfstools
# (mkfs.vfat), util-linux (sfdisk), and ./build.sh to have run - it takes the
# kernel binary that build.sh produced.
#
# Produces build/lubb-usb.img: a GPT disk with one EFI System Partition,
# FAT32, holding the bootloader, its configuration and the kernel. UEFI only:
# there is no legacy-BIOS path, because that one faults in the kernel's
# page-table self-check.
set -euo pipefail
cd "$(dirname "$0")/.."

KERNEL=target/x86_64-unknown-none/release/lubb
IMAGE=build/lubb-usb.img
ESP=build/esp.fat

# 64 MiB: the kernel is half a megabyte and the bootloader four hundred
# kilobytes, so this is room to spare. A small image is a fast download and a
# quick write, and the leftover space is not doing anything.
SIZE_SECTORS=131072          # 64 MiB at 512 bytes a sector
PART_START=2048              # 1 MiB in, where a first GPT partition belongs
PART_SECTORS=$((SIZE_SECTORS - PART_START - 2048))   # keep the backup GPT room

if [ ! -f "$KERNEL" ]; then
    echo "there is no $KERNEL yet: run ./build.sh first" >&2
    exit 1
fi

for tool in mcopy mkfs.vfat sfdisk dd; do
    if ! command -v "$tool" > /dev/null; then
        echo "$tool is not installed; the image cannot be built without it" >&2
        exit 1
    fi
done

echo "==> the disk"
rm -f "$IMAGE"
dd if=/dev/zero of="$IMAGE" bs=512 count="$SIZE_SECTORS" status=none

# One partition, of the type a UEFI firmware looks for. The GPT is written
# before anything is copied, so a machine that reads it sees the partition
# table and the filesystem the firmware will actually open.
sfdisk --quiet "$IMAGE" <<PARTITION
label: gpt
start=$PART_START, size=$PART_SECTORS, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, name="EFI System"
PARTITION

echo "==> the filesystem"
# The filesystem is made in its own file and then dropped into place: mkfs
# and mtools both want to own the whole file, and a partition is an offset
# into one.
rm -f "$ESP"
dd if=/dev/zero of="$ESP" bs=512 count="$PART_SECTORS" status=none
mkfs.vfat -F 32 -n LUBB "$ESP" > /dev/null

echo "==> the files"
mmd -i "$ESP" ::/EFI ::/EFI/BOOT
mcopy -i "$ESP" limine/BOOTX64.EFI ::/EFI/BOOT/BOOTX64.EFI
mcopy -i "$ESP" limine.conf ::/limine.conf
mcopy -i "$ESP" "$KERNEL" ::/kernel
# A font, when the build put one here: a system that reads its type from the
# filesystem needs a font on the filesystem, and this is the smallest honest way
# to get one there. A real machine's volume holds many; this image holds the one
# the desktop asks for by name.
if [ -f build/PLEX.TTF ]; then
    mcopy -i "$ESP" build/PLEX.TTF ::/PLEX.TTF
fi

# The notices, in the image itself. A stick written from this file distributes
# Limine's binaries and the Plex faces, and both licences ask for their notice to
# travel with what they cover - so it goes on the volume, not only in the
# repository. The names are the same three the ISO carries, so one check can
# read both artifacts.
mcopy -i "$ESP" LICENSE ::/LICENSE
mcopy -i "$ESP" limine/LICENSE ::/LIMINE-LICENSE
mcopy -i "$ESP" assets/fonts/OFL.txt ::/OFL.txt

# The fixture files the read tests use: deterministic contents, sizes chosen for
# the boundaries a read has to cross. Generated here rather than committed, so
# what the tests compare against and what is on the image cannot drift apart.
python3 tools/make-fixtures.py --directory build/fixtures > /dev/null
for fixture in build/fixtures/*.BIN; do
    mcopy -i "$ESP" "$fixture" "::/$(basename "$fixture")"
done

# A startup script, so the stick boots on a firmware that finds no boot entry.
# A machine with an NVRAM entry never reads this file; a machine that has never
# seen the stick, or a virtual one whose variables were reset, drops to the UEFI
# shell instead, and a shell with this file in front of it runs the loader and
# gets on with it. That is the difference between a stick that boots and one that
# looks broken on the one machine that has not been told about it.
printf 'fs0:\\EFI\\BOOT\\BOOTX64.EFI\r\n' > build/startup.nsh
mcopy -i "$ESP" build/startup.nsh ::/startup.nsh

# Raw sectors outside the filesystem, for the block-device test: they are what a
# read of the device itself is compared against, and no FAT32 code can reach them.
# The script refuses the sectors the GPT owns, so the backup table this image
# ships with is the one the disk keeps: a firmware that finds no valid backup
# header rewrites it on boot, and then the file under test is not the file in the
# directory.
python3 tools/make-raw-region.py --image "$IMAGE" --lba 130000 --sectors 8 \
    --partition-start "$PART_START" --partition-sectors "$PART_SECTORS"

# The partition table has to read back clean, and it has to read back clean
# silently: sfdisk says so on stderr when the backup GPT does not match the
# primary, which is exactly the damage a write to a reserved sector does.
if ! sfdisk -d "$IMAGE" > /dev/null 2> build/sfdisk-readback.txt; then
    echo "the partition table does not read back:" >&2
    cat build/sfdisk-readback.txt >&2
    exit 1
fi
if [ -s build/sfdisk-readback.txt ]; then
    echo "the partition table is damaged after the raw sector step:" >&2
    cat build/sfdisk-readback.txt >&2
    exit 1
fi

# The files that must be there, listed from the image itself rather than from
# what the script believes it did.
echo "==> in the image"
mdir -i "$ESP" ::/ ::/EFI/BOOT

dd if="$ESP" of="$IMAGE" bs=512 seek="$PART_START" conv=notrunc status=none
rm -f "$ESP"

echo "==> done: $IMAGE ($(du -h "$IMAGE" | cut -f1))"
echo "    write it to a USB stick with Rufus (Windows, 'DD image' mode) or"
echo "    Etcher, then boot the machine with UEFI and no legacy/CSM."
