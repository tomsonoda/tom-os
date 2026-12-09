#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Packs the firmware of the Nothing Phone (3a) that tom-os needs for Wi-Fi
and for the speakers, for `make phone FIRMWARE=<pack>`. The firmware is the
phone maker's: take it from the firmware of your own phone, and do not pass
the pack (or an image that contains it) on.

    python3 tools/phone_firmware.py <directory>... build/firmware.pack

Wi-Fi: the files of image/qca6750/ in the phone's modem partition (modem.img
of its firmware; a FAT file system): wpss.mdt, wpss.b00 to wpss.b12,
bdwlan.elf and regdb.bin.

Speakers: adsp.mdt and adsp_dtb.mdt with their pieces (adsp.b00..,
adsp_dtb.b00..) from image/ of the same partition, and tfa98xx.cnt (the
amplifiers' settings) from /vendor/firmware of the vendor partition.

What is found in the directories is packed; a kind that is not there is
left out, and tom-os goes without it.
"""
import os
import re
import struct
import sys

WANTED = re.compile(r"^(wpss\.(mdt|b\d\d)|bdwlan\.elf|regdb\.bin|adsp(_dtb)?\.(mdt|b\d\d)|tfa98xx\.cnt)$")


def main():
    *directories, out = sys.argv[1:]
    files = {}
    for directory in directories:
        for name in sorted(os.listdir(directory)):
            if WANTED.match(name):
                files.setdefault(name, os.path.join(directory, name))
    names = sorted(files)
    at = 16 + 40 * len(names)
    head, body = b"TOMFW1\0\0" + struct.pack("<Q", len(names)), b""
    for name in names:
        with open(files[name], "rb") as f:
            data = f.read()
        head += name.encode().ljust(24, b"\0") + struct.pack("<QQ", at + len(body), len(data))
        body += data + b"\0" * (-len(data) % 16)
    with open(out, "wb") as f:
        f.write(head + body)
    kinds = [k for k, n in (("Wi-Fi", "wpss.mdt"), ("speakers", "adsp.mdt")) if n in files]
    print("%s: %d files, %d bytes (%s)" % (out, len(names), len(head + body), ", ".join(kinds) or "nothing known"))


if __name__ == "__main__":
    main()
