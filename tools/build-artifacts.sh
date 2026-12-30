#!/usr/bin/env bash
# One build, both artifacts.
#
#   tools/build-artifacts.sh ~/src/ghimd ~/artifacts
#
# The ISO and the USB image used to be built by two separate runs, which left no
# way to say they were one artifact set: a kernel built a second later has
# different symbol names, so the two files could differ without anything being
# wrong and no hash could prove they matched. This runs the whole chain once -
# the program, then the kernel, then both artifacts from that one kernel - and
# then proves it: it pulls the kernel back out of each artifact, compares them
# byte for byte, and looks for the program's exact bytes inside both.
#
# Produces in the output directory: kernel.iso, lubb-usb.img, SHA256SUMS, and
# BUILD.txt with the fnv of the program both artifacts embed.
set -euo pipefail
cd "$(dirname "$0")/.."

if [ $# -lt 1 ]; then
    echo "usage: tools/build-artifacts.sh <ghimd checkout> [output directory]" >&2
    exit 1
fi

GHIMD=$(cd "$1" && pwd)
OUT=${2:-build/artifacts}
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

echo "==> the program, from $GHIMD"
(cd "$GHIMD" && ./build.sh)
PROGRAM="$GHIMD/build/program.elf"
[ -f "$PROGRAM" ] || { echo "no $PROGRAM: the ghimd build did not produce it" >&2; exit 1; }
mkdir -p build
cp "$PROGRAM" build/program.elf
if [ -f "$GHIMD/assets/fonts/IBMPlexSans-Regular.ttf" ]; then
    cp "$GHIMD/assets/fonts/IBMPlexSans-Regular.ttf" build/PLEX.TTF
fi

echo "==> the kernel and the ISO"
./build.sh

echo "==> the USB image"
./tools/make-usb-image.sh

ISO=build/kernel.iso
IMG=build/lubb-usb.img
cp "$ISO" "$OUT/kernel.iso"
cp "$IMG" "$OUT/lubb-usb.img"

echo "==> proving both artifacts carry this one build"
xorriso -osirrox on -indev "$ISO" -extract /kernel "$WORK/kernel.iso" 2> /dev/null
START=$(sfdisk -d "$IMG" | sed -n 's/.*start= *\([0-9]*\),.*/\1/p' | head -1)
mcopy -i "$IMG@@$((START * 512))" ::/kernel "$WORK/kernel.usb"

python3 - "$PROGRAM" "$WORK/kernel.iso" "$WORK/kernel.usb" "$OUT" <<'PROOF'
import hashlib
import sys

program = open(sys.argv[1], "rb").read()
kernels = {"iso": open(sys.argv[2], "rb").read(), "usb": open(sys.argv[3], "rb").read()}


def fnv1a(data):
    value = 0xCBF29CE484222325
    for byte in data:
        value = ((value ^ byte) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return value


lines = []
failures = []
if kernels["iso"] != kernels["usb"]:
    failures.append("the kernel in the ISO and the kernel in the USB image are not the same file")
for name, body in kernels.items():
    count = body.count(program)
    if count != 1:
        failures.append("the program appears %d times in the %s kernel, expected exactly 1" % (count, name))
    lines.append("kernel in the %s: %d bytes, fnv-1a 64 0x%016x" % (name, len(body), fnv1a(body)))
lines.append("program.elf: %d bytes, fnv-1a 64 %d" % (len(program), fnv1a(program)))
lines.append("program.elf sha256: %s" % hashlib.sha256(program).hexdigest())

if failures:
    for failure in failures:
        print("NOT ONE BUILD: " + failure, file=sys.stderr)
    sys.exit(1)

open(sys.argv[4] + "/BUILD.txt", "w").write("\n".join(lines) + "\n")
for line in lines:
    print("    " + line)
PROOF

echo "==> the hashes"
(cd "$OUT" && sha256sum kernel.iso lubb-usb.img > SHA256SUMS && cat SHA256SUMS)
ls -l "$OUT/kernel.iso" "$OUT/lubb-usb.img" | awk '{print "    " $5 " bytes  " $9}'
echo "==> done: $OUT"
