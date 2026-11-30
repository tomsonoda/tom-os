#!/usr/bin/env python3
"""On-screen keyboard test: a phone-sized screen with osk=1 (as on a machine
with a touch screen and no keys). Taps on the keys, with QEMU's absolute
pointer, type into the shell: letters, a capital, a sign, Enter.

    make ARCH=aarch64 && TOMOS_ARCH=aarch64 python3 tests/osk_test.py
"""
import os
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "tools"))
sys.path.insert(0, os.path.join(ROOT, "tests"))
import mock_llm  # noqa: E402
import boot_test  # noqa: E402
from gui_test import Monitor, Pointer, Screen  # noqa: E402

PROMPT = boot_test.PROMPT
# phone-sized where the machine's display can be that narrow
W, H = (360, 800) if os.environ.get("TOMOS_ARCH") == "aarch64" else (800, 600)
BAR_H, ROW, ROWS = 28, 40, 5
TOP = H - BAR_H - (ROWS * ROW + 8) + 4   # of the first row of keys
WHITE, PANEL = 0xFFFFFF, 0xDDE8E6
LETTERS = ["1234567890", "qwertyuiop", "asdfghjkl-"]


def key(name):
    """The middle of a key, in screen pixels. A key is a tenth of the screen
    wide; positions are counted in halves of that."""
    def at(halves, row):
        return int(halves * W / 20), TOP + row * ROW + ROW // 2
    for r, row in enumerate(LETTERS):
        if name in row:
            return at(row.index(name) * 2 + 1, r)
    if name in "zxcvbnm":
        return at(3 + "zxcvbnm".index(name) * 2 + 1, 3)
    halves, row = {"shift": (1.5, 3), "back": (18.5, 3), "signs": (1.5, 4), "/": (4, 4),
                   "space": (9, 4), ".": (14, 4), "enter": (17.5, 4)}[name]
    return at(halves, row)


def main():
    _, port = mock_llm.start()
    tmpdir = tempfile.mkdtemp(prefix="tomos-osk-")
    mon_path, qmp_path = os.path.join(tmpdir, "mon"), os.path.join(tmpdir, "qmp")
    vm = boot_test.VM(port, gui=True, monitor=mon_path, qmp=qmp_path, args="osk=1 res=%dx%d scale=1" % (W, H))
    mon = Monitor(mon_path)
    scr = Screen(mon, tmpdir)
    ptr = Pointer(qmp_path, (W, H))
    steps = 0

    def step(name, fn):
        nonlocal steps
        fn()
        steps += 1
        print("ok %2d - %s" % (steps, name))

    def tap(*names):
        for n in names:
            ptr.click(*key(n))
            time.sleep(0.1)

    try:
        def boot():
            vm.expect("network up", 90)
            vm.expect(PROMPT)
            scr.wait_pixel(1, TOP - 2, PANEL, "the keyboard's panel above the home bar")
            scr.wait_pixel(W // 20 + W // 40, TOP + ROW + 8, WHITE, "a key")
        step("shows a keyboard on the screen", boot)

        def command():
            tap("/", "i", "n", "f", "o", "enter")
            vm.expect("graphical (full screen)")
            vm.expect(PROMPT)
        step("taps type a command and Enter runs it", command)

        def capital_and_sign():
            tap("shift", "h", "i")
            tap("signs")
            ptr.click(*key("q"))   # "!" is where "q" was
            tap("signs", "space", "x", "back", "enter")
            vm.expect("echo: Hi! ")
            vm.expect(PROMPT)
        step("shift gives one capital, the signs layer a sign, <- deletes", capital_and_sign)

        def halt():
            vm.send("/halt\n")
            vm.proc.wait(timeout=15)
        step("powers off", halt)
    except Exception as e:
        print("FAILED at step %d: %s" % (steps + 1, e))
        if os.environ.get("TOMOS_DEBUG"):
            print(vm.raw.decode("utf-8", "replace")[-3000:])
        try:
            scr.grab()
            print("last screenshot: " + scr.path)
        except Exception:
            pass
        vm.proc.kill()
        return 1
    print("all %d steps passed" % steps)
    return 0


if __name__ == "__main__":
    sys.exit(main())
