#!/usr/bin/env bash
# Fails if a built artifact does not carry the notices its licences require.
#
#   ./tools/check-notices.sh [build/kernel.iso] [build/lubb-usb.img]
#
# The repository carries the notices, but a repository is not what gets
# published: an ISO and a stick image are, and an obligation on a binary
# distribution is discharged inside the distribution. This check reads the two
# artifacts and says whether the three files are at the root of each.
#
#   LICENSE          this project's MIT notice
#   LIMINE-LICENSE   Limine's BSD-2-Clause notice, for its binaries in boot/
#   OFL.txt          the IBM Plex licence, for the faces the kernel embeds
#
# Needs xorriso (to read the ISO) and mtools (to read the FAT32 volume inside the
# stick image). Both are already needed by the build.
set -euo pipefail

# The arguments are relative to the caller's working directory, and the script
# changes directory, so they are made absolute first: the CI calls this from the
# other repository's root, with the artifacts named relative to that root.
ISO=${1:-build/kernel.iso}
IMAGE=${2:-build/lubb-usb.img}
case "$ISO" in /*) ;; *) ISO="$PWD/$ISO" ;; esac
case "$IMAGE" in /*) ;; *) IMAGE="$PWD/$IMAGE" ;; esac

cd "$(dirname "$0")/.."
PART_START=2048          # the ESP's first sector, as make-usb-image.sh lays it out
OFFSET=$((PART_START * 512))

NOTICES=(LICENSE LIMINE-LICENSE OFL.txt)

for tool in xorriso mdir; do
    if ! command -v "$tool" > /dev/null; then
        echo "check-notices: $tool is not installed; the artifacts cannot be read without it" >&2
        exit 1
    fi
done

status=0

if [ ! -f "$ISO" ]; then
    echo "check-notices: no $ISO (run ./build.sh)" >&2
    exit 1
fi
if [ ! -f "$IMAGE" ]; then
    echo "check-notices: no $IMAGE (run ./tools/make-usb-image.sh)" >&2
    exit 1
fi

# The ISO's root, one path a line. `-find /` walks the tree, so the listing is
# compared to "/<name>" and a notice buried in a subdirectory does not count.
# xorriso quotes each path; the quotes are stripped before comparing.
iso_list=$(xorriso -indev "$ISO" -find / -maxdepth 1 -type f 2>/dev/null | tr -d "'" | sort)

# The FAT32 volume inside the stick image, addressed by its byte offset so the
# image does not have to be mounted (mounting needs root; this does not).
# `-b` prints one `::/name` a line, which is the only form worth matching: the
# long listing splits an 8.3 name into its name and its extension with spaces.
esp_list=$(mdir -b -i "$IMAGE@@$OFFSET" ::/ 2>/dev/null)

for name in "${NOTICES[@]}"; do
    if ! grep -qx "/$name" <<< "$iso_list"; then
        echo "check-notices: $ISO is missing $name at its root" >&2
        status=1
    fi
    if ! grep -qix "::/$name" <<< "$esp_list"; then
        echo "check-notices: $IMAGE is missing $name at its root" >&2
        status=1
    fi
done

if [ "$status" -eq 0 ]; then
    echo "check-notices: both artifacts carry ${NOTICES[*]}"
fi
exit "$status"
