#!/usr/bin/env python3
"""Write the files the USB read tests use, with contents that make mistakes visible.

    tools/make-fixtures.py --directory build/fixtures

Every byte is a function of its own offset - (offset * 7 + 13) & 0xff - so a read
that lands one byte out, or one sector out, or that repeats a buffer it did not
fill, hashes differently. A file of zeros would pass a test that returns the wrong
sector, which is the defect the test exists to catch.

The sizes are chosen for the boundaries a FAT32 read has to cross: an empty file,
one byte, one short of a sector, exactly a sector, a sector and a byte, one
cluster, and a file long enough to cross many clusters and the last one partially.
"""

import argparse
import os


def content(size: int) -> bytes:
    return bytes(((offset * 7 + 13) & 0xFF) for offset in range(size))


FIXTURES = {
    "FIXEMPTY.BIN": 0,
    "FIX1.BIN": 1,
    "FIX100.BIN": 100,
    "FIX511.BIN": 511,
    "FIX512.BIN": 512,
    "FIX513.BIN": 513,
    "FIX4096.BIN": 4096,
    "FIX9000.BIN": 9000,
}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--directory", default="build/fixtures")
    args = parser.parse_args()
    os.makedirs(args.directory, exist_ok=True)
    for name, size in FIXTURES.items():
        path = os.path.join(args.directory, name)
        with open(path, "wb") as handle:
            handle.write(content(size))
        print("%s %d" % (name, size))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
