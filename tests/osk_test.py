#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""On-screen keyboard test: a phone-sized screen with osk=1 (as on a machine
with a touch screen and no keys). Taps on the keys, with QEMU's absolute
pointer, type into the shell: letters, a capital, a sign, Enter.

    make ARCH=aarch64 && TOMOS_ARCH=aarch64 python3 tests/osk_test.py
"""
import os
import re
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
BAR_H, ROW, ROWS = 28, 40, 6
STATUS_H = 24
TOP = H - BAR_H - (ROWS * ROW + 8) + 4   # of the first row of keys
WHITE, PANEL, MARK = 0xFFFFFF, 0xDDE8E6, 0x1E2B2E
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
    halves, row = {"shift": (1.5, 3), "back": (19, 2), "signs": (1.5, 4), "stop": (4.5, 4), "/": (7, 4),
                   "space": (10.5, 4), ".": (14, 4), "enter": (17.5, 4),
                   "esc": (2, 5), "left": (6, 5), "up": (10, 5), "down": (14, 5), "right": (18, 5)}[name]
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

        def stop():
            vm.send("/receive\n")
            vm.expect("looking for an app")
            time.sleep(1)
            tap("stop")
            vm.expect("interrupted")
            vm.expect(PROMPT)
        step("the stop key does what Ctrl-C does", stop)

        def capital_and_sign():
            tap("shift", "h", "i")
            tap("signs")
            ptr.click(*key("q"))   # "!" is where "q" was
            tap("signs", "space", "x", "back", "enter")
            vm.expect("echo: Hi! ")
            vm.expect(PROMPT)
        step("shift gives one capital, the signs layer a sign, del deletes", capital_and_sign)

        def arrows():
            tap("h", "i", "left", "x", "enter")
            vm.expect("echo: hxi")
            vm.expect(PROMPT)
            tap("up", "up", "down", "enter")
            vm.expect("echo: hxi")
            vm.expect(PROMPT)
            tap("up", "right", "left", "back", "enter")
            vm.expect("echo: hi")
            vm.expect(PROMPT)
        step("the arrows move in the line and go through the lines typed before", arrows)

        def game_keys():
            for name, quit in (("keyq", "q"), ("keyesc", "escape")):
                vm.command('/lua tomos.write_file("apps/%s/main.lua", "gfx.mode(\'%s\') '
                           'while not gfx.key(\'%s\') do '
                           'gfx.clear(gfx.key(\'left\') and 0x802020 or 0x202080) gfx.flip() end")'
                           % (name, name, quit), PROMPT)
                vm.command("/run " + name, "running", PROMPT)
                scr.wait_pixel(W // 2, 100, 0x202080, "the app")
                ptr.move(*key("left"))
                ptr.button(True)       # held: the app sees the key down
                scr.wait_pixel(W // 2, 100, 0x802020, "the app with the arrow held")
                time.sleep(0.3)
                scr.wait_pixel(W // 2, 100, 0x802020, "the arrow still held")
                ptr.button(False)
                scr.wait_pixel(W // 2, 100, 0x202080, "the arrow let go")
                tap("esc" if quit == "escape" else quit)   # a short tap is not missed
                scr.wait_pixel(2, 100, 0xF2F6F5, "home, after %s ended the app" % quit)
        step("apps see keys held for as long as they are, and short taps (q, esc)", game_keys)

        def home_bar():
            vm.command('/lua tomos.write_file("apps/green/main.lua", "gfx.mode(\'green\') '
                       'while true do gfx.clear(0x205020) gfx.flip() end")', PROMPT)
            vm.command("/run green", "running", PROMPT)
            scr.wait_pixel(W // 2, 100, 0x205020, "the app")
            ptr.drag(W // 2, H - 10, W // 2 + 8, H - 18, steps=2)   # an unsteady tap
            scr.wait_pixel(2, 100, 0xF2F6F5, "home")
            ptr.drag(W // 2, H - 10, W // 2 - 8, H - 16, steps=2)
            scr.wait_pixel(2, 100, PANEL, "the running apps")
            ptr.click(W // 2, H - 10)
            scr.wait_pixel(2, 100, 0xF2F6F5, "home again")
        step("taps on the home bar that move a little work", home_bar)

        def scroll():
            vm.command("/info", "graphical (full screen)", PROMPT)
            time.sleep(0.5)
            # a wide mark above the input box says that there is newer text
            def marked():
                scr.grab()
                return sum(scr.pixel(x, y) == MARK for x in range(W // 2 - 100, W // 2 + 100, 4)
                           for y in range(TOP - 120, TOP - 60, 4)) > 100
            assert not marked(), "at the newest text"
            ptr.drag(W // 2, 80, W // 2, 280)
            time.sleep(0.3)
            assert marked(), "dragged down: older text"
            ptr.drag(W // 2, 280, W // 2, 60)
            time.sleep(0.3)
            assert not marked(), "dragged up: the newest text again"
        step("dragging the chat scrolls it", scroll)

        def sideways():
            # an app for the phone held sideways (gfx.landscape): its top-left
            # corner is at the screen's top right, and taps are turned too
            app = ('local w, h = gfx.landscape("wide") tomos.write_file("size", w .. "x" .. h) '
                   'while true do local x, y, l = gfx.mouse() if l then tomos.write_file("at", x .. "," .. y) end '
                   'gfx.clear(0x000080) gfx.rect(0, 0, 40, 40, 0xFF0000) gfx.rect(w - 40, h - 40, 40, 40, 0x00FF00) '
                   'gfx.flip() end')
            vm.command('/lua tomos.write_file("apps/wide/main.lua", [[%s]])' % app, PROMPT)
            vm.command("/run wide", "running", PROMPT)
            scr.wait_pixel(W - 20, STATUS_H + 20, 0xFF0000, "the app's top-left corner, top right")
            scr.wait_pixel(20, H - BAR_H - 20, 0x00FF00, "its bottom-right corner, bottom left")
            vm.command("/cat data/wide/size", "%dx%d" % (H - STATUS_H - BAR_H, W), PROMPT)
            ptr.click(100, STATUS_H + 300)
            time.sleep(0.5)
            vm.command("/cat data/wide/at", PROMPT)
            out = vm.out.rsplit("/cat data/wide/at", 1)[1]
            x, y = [int(v) for v in re.search(r"(\d+),(\d+)", out).groups()]
            assert abs(x - 300) <= 2 and abs(y - (W - 1 - 100)) <= 2, "a tap turned into the app's own place: %d,%d" % (x, y)
            mon.keys("alt-q")
            scr.wait_pixel(2, 100, 0xF2F6F5, "home again")
        if W < H:
            step("an app made for the phone held sideways is shown turned, and taps on it too", sideways)

        def made_wide():
            # a game made on a computer's wide screen (its folder says so),
            # played with keys: shown sideways, with a keyboard of game keys
            # along the edge that is the bottom then (the left one), turned
            app = ('local w, h = gfx.mode("pcgame") tomos.write_file("size", w .. "x" .. h) '
                   'while true do gfx.clear(gfx.key("left") and 0x802020 or 0x202080) '
                   'gfx.rect(0, 0, 40, 40, 0xFF0000) gfx.flip() end')
            vm.command('/lua tomos.write_file("apps/pcgame/main.lua", [[%s]])' % app, PROMPT)
            vm.command('/lua tomos.write_file("apps/pcgame/screen", "landscape")', PROMPT)
            vm.command("/run pcgame", "running", PROMPT)
            side, length = 2 * ROW + 8, H - STATUS_H - BAR_H
            mid_y = STATUS_H + length // 2
            scr.wait_pixel(side + (W - side) // 2, mid_y, 0x202080, "the game, beside the keyboard")
            scr.wait_pixel(W - 6, mid_y - 200, 0x202080, "the game reaches the right edge")
            vm.command("/cat data/pcgame/size", "%dx%d" % (length, W), PROMPT)
            # the arrow left: first row, a quarter of the way along
            # (esc 2 halves, then 3 for each arrow), turned onto the screen
            lx, ly = int(3.5 * length / 20), 4 + ROW // 2
            ptr.move(side - 1 - ly, STATUS_H + lx)
            ptr.button(True)
            scr.wait_pixel(side + (W - side) // 2, mid_y, 0x802020, "the game with the arrow held")
            ptr.button(False)
            scr.wait_pixel(side + (W - side) // 2, mid_y, 0x202080, "the arrow let go")
            mon.keys("alt-q")
            scr.wait_pixel(2, 100, 0xF2F6F5, "home again")
        if W < H:
            step("a game made on a wide screen is played sideways, with game keys along the side", made_wide)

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
