#!/usr/bin/env python3
"""Write the raw sectors the block-device test reads.

    tools/make-raw-region.py --image build/lubb-usb.img --lba 130000 --sectors 8

They go outside the filesystem, so nothing in the FAT32 path can reach them: the
test that reads them is a test of the block device, not of the filesystem. Every
byte is a function of its sector and its offset in that sector, so a read one
sector out, one byte out, or one that returns the previous buffer hashes
differently.

What this will not do is write where the disk structure lives. The first 34
sectors and the last 34 hold the primary and the backup GPT - header, entry
array, and the sector the entries are counted from - and the partition holds the
filesystem. An earlier version of this script painted the image's last sector
"for the read at the boundary". On a GPT disk that sector is the backup GPT
header, so the shipped image had no valid backup table at all, and a UEFI
firmware repaired it on every boot: the artifact the boundary test measured was
not the artifact in the file. The boundary read now reads the real backup
header, and the host compares it against the image.
"""

import argparse

SECTOR = 512
GPT_HEADER_SECTORS = 34


def pattern(lba: int, offset: int) -> int:
    return (lba * 31 + offset * 11 + 7) & 0xFF


def reserved(lba: int, total: int) -> str:
    """The name of the structure that owns this sector, or the empty string."""
    if lba < GPT_HEADER_SECTORS:
        return "the primary GPT"
    if lba >= total - GPT_HEADER_SECTORS:
        return "the backup GPT"
    return ""


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--image", required=True)
    parser.add_argument("--lba", type=int, default=130000)
    parser.add_argument("--sectors", type=int, default=8)
    parser.add_argument("--partition-start", type=int, default=-1,
                        help="first sector of the partition, so it is left alone too")
    parser.add_argument("--partition-sectors", type=int, default=-1)
    args = parser.parse_args()

    with open(args.image, "r+b") as image:
        image.seek(0, 2)
        total = image.tell() // SECTOR
        plan = [args.lba + index for index in range(args.sectors)]
        for lba in plan:
            if lba >= total:
                print("lba %d is past the end of %s" % (lba, args.image))
                return 1
            owner = reserved(lba, total)
            if owner:
                print("lba %d belongs to %s; the pattern does not go there" % (lba, owner))
                return 1
            if args.partition_start >= 0 and args.partition_sectors > 0:
                first = args.partition_start
                last = first + args.partition_sectors - 1
                if first <= lba <= last:
                    print("lba %d is inside the filesystem partition; the pattern does not go there" % lba)
                    return 1
        for lba in plan:
            body = bytes(pattern(lba, offset) for offset in range(SECTOR))
            image.seek(lba * SECTOR)
            image.write(body)
    print("wrote %d sectors at %d, outside the filesystem and outside both GPTs"
          % (args.sectors, args.lba))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
