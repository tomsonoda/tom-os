#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Builds an Android boot image (header version 4) around a kernel, for
`fastboot boot` on phones whose boot loader takes Android boot images.

Only what tom-os needs: a kernel, no ramdisk, a command line. The format is
AOSP's (system/tools/mkbootimg): a 4096-byte header page, then the kernel
padded to 4096 bytes.

    python3 tools/mkbootimg.py --kernel build/aarch64/Image \\
        --cmdline "fb=0xe3940000 res=1080x2392 stride=4320" -o tomos.img
"""
import argparse
import struct

PAGE = 4096
HEADER_SIZE = 1584  # of a version 4 header


def os_version(version, patch_level):
    """The packed os_version field: a.b.c and YYYY-MM."""
    a, b, c = (list(map(int, version.split("."))) + [0, 0])[:3]
    year, month = map(int, patch_level.split("-")[:2])
    return (a << 25) | (b << 18) | (c << 11) | ((year - 2000) << 4) | month


def build(kernel, cmdline, version, patch_level):
    if len(cmdline) >= 1536:
        raise SystemExit("command line too long")
    header = b"ANDROID!"
    header += struct.pack("<IIII", len(kernel), 0, os_version(version, patch_level), HEADER_SIZE)
    header += b"\0" * 16  # reserved
    header += struct.pack("<I", 4)  # header version
    header += cmdline.encode().ljust(1536, b"\0")
    header += struct.pack("<I", 0)  # signature size
    assert len(header) == HEADER_SIZE, len(header)
    pad = lambda data: data + b"\0" * (-len(data) % PAGE)
    return pad(header) + pad(kernel)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--kernel", required=True)
    ap.add_argument("--cmdline", default="")
    # an older patch level than the phone's: booting a newer one could make
    # the phone's key store refuse Android's keys afterwards
    ap.add_argument("--os_version", default="16.0.0")
    ap.add_argument("--os_patch_level", default="2025-09")
    ap.add_argument("-o", "--output", required=True)
    a = ap.parse_args()
    image = build(open(a.kernel, "rb").read(), a.cmdline, a.os_version, a.os_patch_level)
    open(a.output, "wb").write(image)
    print("%s: %d bytes" % (a.output, len(image)))


if __name__ == "__main__":
    main()
