#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Fails if an image to be published contains firmware that is not tom-os's
to give away, or is set up to write to the phone's storage or to be
controlled over the cable.

    python3 tools/check_public_image.py <image>...
"""
import sys

BAD = {
    b"TOMFW1\0\0": "a firmware pack (tools/phone_firmware.py)",
    b"\x7fELF": "an ELF file (firmware is kept as such)",
    b"WLAN.MSL": "the Wi-Fi firmware",
    b"storage=1": "the argument that lets it write to the phone's storage",
    b" debug=1": "the argument that opens the debug window",
}


def main():
    failed = False
    for path in sys.argv[1:]:
        data = open(path, "rb").read()
        for what, meaning in BAD.items():
            if what in data:
                print("%s contains %s" % (path, meaning))
                failed = True
    if failed or len(sys.argv) < 2:
        sys.exit(1)
    print("nothing that must not be published in %s" % ", ".join(sys.argv[1:]))


if __name__ == "__main__":
    main()
