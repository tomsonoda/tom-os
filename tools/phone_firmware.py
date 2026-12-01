#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Packs the Wi-Fi firmware of the Nothing Phone (3a) for `make phone
FIRMWARE=<pack>`. The firmware is the phone maker's: take it from the
firmware of your own phone, and do not pass the pack (or an image that
contains it) on.

    python3 tools/phone_firmware.py <directory> build/firmware.pack

The directory holds the files of image/qca6750/ in the phone's modem
partition (modem.img of its firmware; a FAT file system): wpss.mdt, wpss.b00
to wpss.b12, bdwlan.elf and regdb.bin.
"""
import os
import struct
import sys


def main():
    directory, out = sys.argv[1:3]
    names = ["wpss.mdt", "bdwlan.elf", "regdb.bin"]
    names += ["wpss.b%02d" % i for i in range(13) if os.path.exists(os.path.join(directory, "wpss.b%02d" % i))]
    at = 16 + 40 * len(names)
    head, body = b"TOMFW1\0\0" + struct.pack("<Q", len(names)), b""
    for name in names:
        with open(os.path.join(directory, name), "rb") as f:
            data = f.read()
        head += name.encode().ljust(24, b"\0") + struct.pack("<QQ", at + len(body), len(data))
        body += data + b"\0" * (-len(data) % 16)
    with open(out, "wb") as f:
        f.write(head + body)
    print("%s: %d files, %d bytes" % (out, len(names), len(head + body)))


if __name__ == "__main__":
    main()
