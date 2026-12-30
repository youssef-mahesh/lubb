#!/usr/bin/env python3
"""Write the raw sectors the block-device test reads.

    tools/make-raw-region.py --image build/lubb-usb.img --lba 130000 --sectors 8

They go outside the filesystem, so nothing in the FAT32 path can reach them: the
test that reads them is a test of the block device, not of the filesystem. Every
byte is a function of its sector and its offset in that sector, so a read one
sector out, one byte out, or one that returns the previous buffer hashes
differently. The image's last sector gets a pattern of its own, for the read at
the boundary.
"""

import argparse

SECTOR = 512


def pattern(lba: int, offset: int) -> int:
    return (lba * 31 + offset * 11 + 7) & 0xFF


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--image", required=True)
    parser.add_argument("--lba", type=int, default=130000)
    parser.add_argument("--sectors", type=int, default=8)
    args = parser.parse_args()

    with open(args.image, "r+b") as image:
        image.seek(0, 2)
        total = image.tell() // SECTOR
        for index in range(args.sectors):
            lba = args.lba + index
            if lba >= total:
                print("lba %d is past the end of %s" % (lba, args.image))
                return 1
            body = bytes(pattern(lba, offset) for offset in range(SECTOR))
            image.seek(lba * SECTOR)
            image.write(body)
        last = total - 1
        image.seek(last * SECTOR)
        image.write(bytes(pattern(last, offset) for offset in range(SECTOR)))
    print("wrote %d sectors at %d and the last sector %d" % (args.sectors, args.lba, total - 1))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
