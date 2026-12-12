#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Tests the ARM kernel the way the Nothing Phone (3a) starts it, as far as
QEMU can imitate that: entered at EL2 (a hypervisor's level) with PSCI
through smc, a GICv3, no serial input, no network card, no input devices,
and the screen a framebuffer in ordinary memory whose place and size come
on the command line, as the phone's boot loader leaves its splash screen.
The framebuffer memory is read back through QEMU's monitor and checked.

    make ARCH=aarch64 && python3 tests/native_phone_test.py
"""
import os
import socket
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
FB, W, H = 0x60000000, 1080, 2392
HOME, BAR = 0xF2F6F5, 0xF2F6F5

count = failed = 0


def step(name, run):
    global count, failed
    count += 1
    try:
        run()
        print("ok %2d - %s" % (count, name))
    except Exception as e:  # report and go on
        failed += 1
        print("not ok %2d - %s\n    %s" % (count, name, str(e).replace("\n", "\n    ")))


def main():
    tmp = tempfile.mkdtemp()
    mon, log, raw = (os.path.join(tmp, n) for n in ("mon.sock", "serial.log", "fb.raw"))
    qemu = subprocess.Popen(
        ["qemu-system-aarch64", "-M", "virt,gic-version=3,virtualization=on", "-cpu", "cortex-a72",
         "-m", "2048", "-no-reboot", "-nic", "none", "-display", "none",
         "-serial", "file:" + log, "-monitor", "unix:%s,server,nowait" % mon,
         "-kernel", os.path.join(ROOT, "build", "aarch64", "Image"),
         "-append", "fb=0x%x res=%dx%d stride=%d" % (FB, W, H, W * 4)],
        stdout=subprocess.DEVNULL, stderr=subprocess.STDOUT)
    try:
        def wait_for(text, timeout=30):
            end = time.time() + timeout
            while time.time() < end:
                if os.path.exists(log) and text in open(log, errors="replace").read():
                    return
                time.sleep(0.2)
            raise AssertionError("did not see %r on the serial line" % text)

        def monitor(command):
            s = socket.socket(socket.AF_UNIX)
            s.connect(mon)
            time.sleep(0.2)
            s.recv(4096)
            s.send(command.encode() + b"\n")
            time.sleep(1.5)
            s.close()

        def pixels():
            if os.path.exists(raw):
                os.remove(raw)
            monitor('pmemsave 0x%x %d "%s"' % (FB, W * H * 4, raw))
            data = open(raw, "rb").read()
            return lambda x, y: int.from_bytes(data[(y * W + x) * 4:(y * W + x) * 4 + 4], "little")

        # (no model is given on a phone's command line: its first start asks for one)
        step("starts at EL2 with PSCI by smc and GICv3, and asks which model writes the apps",
             lambda: wait_for("Number (/llm asks again later)"))
        time.sleep(1)
        px = pixels()

        def screen():
            # (the tom-os mark in the middle shows only while nothing is written:
            # the question which model to use is)
            for (x, y, want, what) in [(20, 1200, HOME, "the home screen"), (20, 20, BAR, "the status bar")]:
                got = px(x, y) & 0xFFFFFF
                assert got == want, "%s at (%d,%d): %06x, not %06x" % (what, x, y, got, want)
        step("draws the home screen into the boot loader's framebuffer, phone-sized", screen)

        def opaque():
            assert all(px(x, y) >> 24 == 0xFF for x in (0, 539, 1079) for y in (0, 1196, H - 1)), \
                "pixels must be opaque: the phone's screen uses the top byte as alpha"
        step("every pixel is opaque", opaque)
    finally:
        qemu.kill()
    print("%d of %d steps failed" % (failed, count) if failed else "all %d steps passed" % count)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
