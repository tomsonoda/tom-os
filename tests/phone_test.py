#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Full-screen ("phone") layout test: the shell is the home screen, apps open
on top of it, the bottom bar goes home or switches apps, and the card view
shows the running apps. Drives
QEMU with key presses (monitor) and an absolute pointer (QMP) and checks
pixels in screenshots."""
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
W, H = 1024, 768
STATUS_H, BAR_H = 24, 28
BAR, OVERVIEW, BLACK = 0xF2F6F5, 0xDDE8E6, 0x000000
HOME = 0xF2F6F5      # the home screen background
USER_BUBBLE, ACCENT = 0xD6EFEA, 0x0E9F8E
APP_BG = 0x205020  # the test app's background

# A full-screen canvas app: green background, records every click (in its own
# coordinates) to a file, and turns a box red while the left button is down.
CLICK_APP = ('local w, h = gfx.mode("clicker") local was = false '
             'tomos.write_file("size", w .. "x" .. h) '
             'while not gfx.key("escape") do local x, y, l = gfx.mouse() '
             'if l and not was then tomos.write_file("click", x .. "," .. y) end was = l '
             'gfx.clear(0x205020) gfx.rect(0, 0, 40, 40, l and 0xFF0000 or 0xFFFFFF) gfx.flip() end')
# Counts its frames, and writes the count and its clock every 10 frames.
PAUSE_APP = ('gfx.mode("pauser") local n = 0 '
             'while true do n = n + 1 '
             'if n % 10 == 0 then tomos.write_file("n", n .. "," .. tomos.time_ms()) end '
             'gfx.clear(0x302060) gfx.flip() end')
# A small canvas, shown enlarged.
SMALL_APP = ('gfx.mode(320, 200, "small") while true do local x, y, l = gfx.mouse() '
             'if l then tomos.write_file("small", x .. "," .. y) end '
             'gfx.clear(0x000080) gfx.rect(0, 0, 10, 10, 0xFFFF00) gfx.flip() end')

# A field to write in, and a panel with a button (the ready-made parts).
TYPE_APP = ('local W, H = gfx.mode("typer") local name, again = "", 0 '
            'while true do gfx.clear(0x205020) '
            'local n, changed = ui.input(20, 100, W - 40, 40, name, "name") '
            'if changed then name = n tomos.write_file("typed", name) end '
            'if ui.message("OVER", "AGAIN") then again = again + 1 tomos.write_file("again", again) end '
            'local t = gfx.touches() if #t > 0 then tomos.write_file("touch", #t .. ":" .. t[1].x .. "," .. t[1].y) end '
            'gfx.flip() end')

# Two keys of a piano: a white one, and a black one over its right half
# (called after it). Writes which are held when that changes.
KEYS_APP = ('local W, H = gfx.mode("keys") local was = "" '
            'while true do gfx.clear(0x205020) '
            'local white = ui.held(20, 100, 200, 300, "W") '
            'local black = ui.held(120, 100, 100, 150, "B") '
            'local now = (white and "white" or "") .. (black and "black" or "") '
            'if now ~= was then tomos.write_file("held", now == "" and "none" or now) was = now end '
            'gfx.flip() end')

# A map whose game pad is read with gfx.touches (no buttons that ask for
# presses); a finger on it goes into a shop, whose button lies where the
# pad was. The press that went in is not a press on that button.
SCENE_APP = ('local W, H = gfx.mode("scene") local scene, n = "map", 0 '
             'tomos.write_file("bought", "0") '
             'while true do gfx.clear(0x205020) '
             'if scene == "map" then '
             'if #gfx.touches() > 0 then scene = "shop" tomos.write_file("scene", "shop") end '
             'elseif ui.button(20, 100, 200, 150, "BUY") then n = n + 1 tomos.write_file("bought", tostring(n)) end '
             'gfx.flip() end')

# A box seen from in front, in a sky over a ground (g3d), and a triangle.
G3D_APP = ('local W, H = gfx.mode("cube") '
           'while true do g3d.camera(0, 1, -5, 0, 0) g3d.sky(0x0000FF, 0x00FF00) '
           'g3d.box(0, 0, 0, 2, 2, 2, 0xFF0000) g3d.draw() '
           'gfx.tri(10, H - 10, 110, H - 10, 10, H - 110, 0xFFFF00) '
           'art.sprite(W - 60, H - 60, art.samples.heart, 6) gfx.flip() end')

# A long wall that begins beside the camera, a green box behind it and a
# yellow one before it: the nearer thing must be seen at every point.
DEPTH_APP = ('local W, H = gfx.mode("depth") '
             'while true do g3d.camera(0, 1, -5, 0, 0) g3d.sky(0x000000, 0x000000) '
             'g3d.box(0, 0, 8, 1, 1, 1, 0xFFFF00) g3d.box(8, -1, 12, 3, 4, 3, 0x00FF00) '
             'g3d.box(2, -2, 18, 0.5, 6, 44, 0x0000FF) g3d.draw() gfx.flip() end')


def main():
    _, port = mock_llm.start()
    tmpdir = tempfile.mkdtemp(prefix="tomos-phone-")
    mon_path, qmp_path = os.path.join(tmpdir, "mon"), os.path.join(tmpdir, "qmp")
    vm = boot_test.VM(port, gui=True, monitor=mon_path, qmp=qmp_path)
    mon = Monitor(mon_path)
    scr = Screen(mon, tmpdir)
    ptr = Pointer(qmp_path, (W, H))
    steps = 0

    def step(name, fn):
        nonlocal steps
        fn()
        steps += 1
        print("ok %2d - %s" % (steps, name))

    def cat(path):
        vm.command("/cat " + path, PROMPT)
        out = re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", vm.out.rsplit("/cat " + path, 1)[1])
        return out.split()[0]

    def wait_file(path, expected, timeout=5):
        deadline = time.time() + timeout
        while True:
            got = cat(path)
            if got == expected:
                return
            assert time.time() < deadline, "%s is %r, expected %r" % (path, got, expected)
            time.sleep(0.3)

    def nonblack_in(x0, y0, x1, y1):
        scr.grab()
        return any(scr.pixel(x, y) not in (BLACK, -1) for x in range(x0, x1) for y in range(y0, y1))

    try:
        def boot():
            vm.expect("network up", 90)
            vm.expect(PROMPT)
            if vm.iso:
                vm.command("/set llm 10.0.2.2:%d" % port, PROMPT)
            scr.wait_pixel(300, 10, BAR, "status bar")
            scr.wait_pixel(300, H - 5, BAR, "home bar")
            scr.wait_pixel(5, 400, HOME, "the home screen fills the screen")
        step("boots to the home screen (the prompt) with a status bar and a home bar", boot)

        def chat():
            vm.send("電卓を作って\n")
            # (a calculator is a kind of app there is a recipe for)
            vm.expect("echo: 電卓を作って (with a recipe of 6")
            vm.expect(PROMPT)
            # (and the newer kinds: music that plays itself, a breathing timer, a metronome)
            time.sleep(0.5)
            for ask in ("ヒーリング音楽を作って", "瞑想タイマーを作って", "メトロノームを作って"):
                vm.command("/clear", PROMPT)   # (a recipe comes with the first request)
                vm.send(ask + "\n")
                vm.expect("echo: %s (with a recipe of" % ask)
                vm.expect(PROMPT)
            time.sleep(0.5)
            scr.grab()
            colours = {scr.pixel(x, y) for x in range(0, W, 4) for y in range(STATUS_H, 300, 4)}
            assert USER_BUBBLE in colours, "the request in a bubble"
            assert ACCENT in colours, "the reply next to the tom-os mark"
            vm.command("/info", "graphical (full screen)", "absolute pointer", PROMPT)
        step("the home screen is a chat: bubbles and replies", chat)

        def throw():
            for i in range(12):
                vm.send("line %d\n" % i)
                vm.expect("echo: line %d" % i)
                vm.expect(PROMPT)
            time.sleep(0.5)

            def text():
                scr.grab()
                # (left of where the pointer is)
                return b"".join(scr.data[(y * W + 60) * 3:(y * W + 440) * 3] for y in range(60, 500))

            def settled(timeout=6):
                deadline, last = time.time() + timeout, text()
                while True:
                    time.sleep(0.3)
                    now = text()
                    if now == last:
                        return now
                    assert time.time() < deadline, "the text keeps moving"
                    last = now
            rest = settled()
            # pulled past the newest text: it follows the finger, and goes
            # back when the finger lets go
            ptr.move(500, 400)
            ptr.button(True)
            for y in range(380, 240, -20):
                ptr.move(500, y)
            time.sleep(0.3)
            assert text() != rest, "the text follows a pull past its end"
            ptr.button(False)
            assert settled() == rest, "the text goes back to its end"
            # thrown: it goes on after the finger has left, then stops
            ptr.move(500, 200)
            ptr.button(True)
            for y in range(260, 520, 60):
                ptr.move(500, y)
            ptr.button(False)
            first = text()
            time.sleep(0.3)
            assert text() != first, "thrown text goes on moving"
            assert settled() != rest, "and stops further back"
            # a finger that stops first throws nothing
            ptr.move(500, 300)
            ptr.button(True)
            ptr.move(500, 280)
            time.sleep(0.3)
            held = text()
            ptr.button(False)
            time.sleep(0.3)
            assert text() == held, "the text stays where a resting finger left it"
            vm.send("back\n")
            vm.expect("echo: back")
            vm.expect(PROMPT)
        step("the chat can be thrown, slows down, and springs back from its ends", throw)

        def run_app():
            vm.command('/lua tomos.write_file("apps/clicker/main.lua", [[%s]])' % CLICK_APP, PROMPT)
            vm.command("/run clicker", "running", PROMPT)
            scr.wait_pixel(500, 400, APP_BG, "the app opens over the home screen")
            scr.wait_pixel(5, STATUS_H + 5, 0xFFFFFF, "canvas starts right below the status bar")
            assert cat("data/clicker/size") == "%dx%d" % (W, H - STATUS_H - BAR_H)
        step("an app opens full screen on top of the home screen", run_app)

        def click():
            ptr.click(300, 200)
            wait_file("data/clicker/click", "300,%d" % (200 - STATUS_H))
            ptr.move(20, STATUS_H + 20)
            ptr.button(True)
            scr.wait_pixel(10, STATUS_H + 10, 0xFF0000, "button held down")
            ptr.button(False)
            scr.wait_pixel(10, STATUS_H + 10, 0xFFFFFF, "button released")
        step("mouse clicks reach the app at the right place, short clicks too", click)

        def home_and_back():
            ptr.click(500, H - 12)               # click the home bar: home
            scr.wait_pixel(5, 400, HOME, "home screen")
            vm.command("/ps", "clicker", PROMPT)   # still running
            ptr.click(500, H - 12)               # at home: the running apps
            scr.wait_pixel(100, 150, OVERVIEW, "running apps")
            ptr.click(500, 400)                  # the only card
            scr.wait_pixel(600, 400, APP_BG, "back in the app")
            ptr.drag(500, H - 12, 500, H - 200)  # drag the bar up: home
            scr.wait_pixel(5, 400, HOME, "home after dragging up")
            mon.keys("alt-tab")                  # from home: the first app
            scr.wait_pixel(600, 400, APP_BG, "app after Alt+Tab")
            mon.keys("alt-h")
            scr.wait_pixel(5, 400, HOME, "home after Alt+H")
        step("the home bar goes home; apps keep running and can be reopened", home_and_back)

        def paused():
            # an app that is not in front stands still: its frames stop, and
            # its clock leaves out the time it was away
            vm.command('/lua tomos.write_file("apps/pauser/main.lua", [[%s]])' % PAUSE_APP, PROMPT)
            vm.command("/run pauser", "running", PROMPT)
            scr.wait_pixel(600, 400, 0x302060, "the pausing app")
            time.sleep(1)
            ptr.click(500, H - 12)               # home
            scr.wait_pixel(5, 400, HOME, "home screen")
            time.sleep(0.5)
            n1, t1 = map(int, cat("data/pauser/n").split(","))
            time.sleep(2)
            n2, t2 = map(int, cat("data/pauser/n").split(","))
            assert n1 == n2, "the app went on in the background: frame %d, then %d" % (n1, n2)
            ptr.click(500, H - 12)               # at home: the running apps
            scr.wait_pixel(100, 150, OVERVIEW, "running apps")
            time.sleep(0.5)
            assert int(cat("data/pauser/n").split(",")[0]) == n1, "the app went on among the cards"
            ptr.click(500, 400)                  # its card, in the middle: back to it
            scr.wait_pixel(600, 400, 0x302060, "the pausing app again")
            deadline = time.time() + 5
            while True:
                n3, t3 = map(int, cat("data/pauser/n").split(","))
                if n3 > n1 or time.time() > deadline:
                    break
                time.sleep(0.3)
            assert n1 < n3 < n1 + 400, "the app did not go on from where it was: frame %d, then %d" % (n1, n3)
            # (some 3 s away; its clock moved by about the frames it showed)
            assert t3 - t1 < 1500, "the app's clock counted the time away: %d ms" % (t3 - t1)
            # (closed again: the steps after it count on the apps before it)
            mon.keys("alt-h")
            scr.wait_pixel(5, 400, HOME, "home to close it")
            vm.command("/ps", "pauser", PROMPT)
            line = [l for l in re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", vm.out.rsplit("/ps", 1)[1]).splitlines() if "pauser" in l][0]
            vm.command("/kill %s" % re.search(r"\d+", line).group(0), PROMPT)
            time.sleep(0.5)
            vm.command("/ps", PROMPT)
            assert "pauser" not in vm.out.rsplit("/ps", 1)[1], "the pausing app was not closed"
        step("an app that is not in front stands still, and goes on where it was", paused)

        def asleep():
            # while the screen sleeps (the power button; /screen here) the
            # app in front stands still too, and goes on when it wakes
            vm.command("/run pauser", "running", PROMPT)
            scr.wait_pixel(600, 400, 0x302060, "the pausing app")
            time.sleep(1)
            vm.command("/screen", PROMPT)
            scr.wait_pixel(600, 400, BLACK, "the screen asleep")
            time.sleep(0.5)
            n1 = int(cat("data/pauser/n").split(",")[0])
            time.sleep(2)
            n2 = int(cat("data/pauser/n").split(",")[0])
            assert n1 == n2, "the app went on while the screen slept: frame %d, then %d" % (n1, n2)
            vm.command("/screen", PROMPT)
            scr.wait_pixel(600, 400, 0x302060, "the app again, the screen awake")
            deadline = time.time() + 5
            while int(cat("data/pauser/n").split(",")[0]) <= n1 and time.time() < deadline:
                time.sleep(0.3)
            assert int(cat("data/pauser/n").split(",")[0]) > n1, "the app did not go on when the screen woke"
            mon.keys("alt-h")
            scr.wait_pixel(5, 400, HOME, "home to close it")
            vm.command("/ps", "pauser", PROMPT)
            line = [l for l in re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", vm.out.rsplit("/ps", 1)[1]).splitlines() if "pauser" in l][0]
            vm.command("/kill %s" % re.search(r"\d+", line).group(0), PROMPT)
            time.sleep(0.5)
        step("while the screen sleeps the app in front stands still, and goes on when it wakes", asleep)

        def small():
            vm.command('/lua tomos.write_file("apps/small/main.lua", [[%s]])' % SMALL_APP, PROMPT)
            vm.command("/run small", "running", PROMPT)
            # 320x200 is enlarged 3x to 960x600, centred in the 1024x716 area
            ox, oy = (W - 960) // 2, STATUS_H + (H - STATUS_H - BAR_H - 600) // 2
            scr.wait_pixel(ox + 15, oy + 15, 0xFFFF00, "enlarged small canvas")
            scr.wait_pixel(ox + 500, oy + 300, 0x000080, "small canvas background")
            ptr.click(ox + 3 * 100 + 1, oy + 3 * 50 + 1)
            wait_file("data/small/small", "100,50")
        step("a small canvas is shown enlarged and clicks are scaled back", small)

        def swipe():
            ptr.drag(200, H - 12, 800, H - 12)   # drag right: the app to the left (clicker)
            scr.wait_pixel(600, 400, APP_BG, "clicker after swiping right")
            ptr.drag(800, H - 12, 200, H - 12)   # drag left: small again
            scr.wait_pixel(600, 400, 0x000080, "small after swiping left")
            ptr.drag(500, H - 12, 560, H - 12)   # too short: stays
            time.sleep(0.6)
            scr.wait_pixel(600, 400, 0x000080, "a short drag springs back")
            mon.keys("alt-left")
            scr.wait_pixel(600, 400, APP_BG, "clicker after Alt+Left")
            ptr.click(W - 20, 10)                # ">" in the status bar
            scr.wait_pixel(600, 400, 0x000080, "small after clicking >")
        step("dragging the bottom bar sideways, Alt+arrows and < > switch apps", swipe)

        def overview():
            mon.keys("alt-up")
            scr.wait_pixel(100, 150, OVERVIEW, "running apps with Alt+Up")
            mon.keys("esc")
            scr.wait_pixel(5, 400, BLACK, "Esc goes back to the app (its left margin)")
            scr.wait_pixel(600, 400, 0x000080, "the app again")
            ptr.click(W // 2, 10)                # the title in the status bar
            scr.wait_pixel(100, 150, OVERVIEW, "running apps from the status bar")
            ptr.drag(100, 400, 1000, 400, steps=10)   # one card to the right: clicker in the middle
            time.sleep(0.3)
            ptr.click(500, 400)
            scr.wait_pixel(600, 400, APP_BG, "clicker opened from its card")
        step("the card view shows the running apps and opens one", overview)

        def close():
            mon.keys("alt-q")                    # close the current app: back home
            scr.wait_pixel(5, 400, HOME, "home after closing the app")
            vm.command("/ps", "small", PROMPT)
            assert "clicker" not in vm.out.rsplit("/ps", 1)[1], "clicker should be closed"
            ptr.click(500, H - 12)
            scr.wait_pixel(100, 150, OVERVIEW, "running apps")
            ptr.drag(500, 400, 500, 120, steps=10)   # flick the only card up
            time.sleep(0.8)
            vm.command("/ps", "(no apps are running)", PROMPT)
            scr.wait_pixel(5, 400, HOME, "home once no app is left")
            mon.keys("alt-q")                    # home cannot be closed
            time.sleep(0.3)
            vm.command("/ps", "(no apps are running)", PROMPT)
        step("closing an app returns home; flicking a card up closes it", close)

        def write():
            vm.command('/lua tomos.write_file("apps/typer/main.lua", [[%s]])' % TYPE_APP, PROMPT)
            vm.command("/run typer", "running", PROMPT)
            scr.wait_pixel(5, 400, APP_BG, "the app is shown")
            box = H - BAR_H - 30   # where the line is written, when no keyboard is shown under it
            scr.grab()
            assert scr.pixel(5, box) == APP_BG, "no box before the field is touched"
            ptr.click(100, STATUS_H + 120)
            scr.wait_pixel(5, box, HOME, "a box for the line, over the app")
            mon.keys("h", "i", "ret")
            wait_file("data/typer/typed", "hi")
            scr.wait_pixel(5, box, APP_BG, "the box goes when the line is written")
            # the line begins with what the field holds
            ptr.click(100, STATUS_H + 120)
            scr.wait_pixel(5, box, HOME, "the box again")
            mon.keys("backspace", "o", "ret")
            wait_file("data/typer/typed", "ho")
            # the panel's button: once for a new touch
            ptr.click(W // 2, STATUS_H + 393)
            wait_file("data/typer/again", "1")
            # every finger on the app (here: the pointer while its button is down)
            ptr.move(W // 2, STATUS_H + 300)
            ptr.button(True)
            wait_file("data/typer/touch", "1:%d,300" % (W // 2))
            ptr.button(False)
            # two fingers (as a touch screen reports them): both are seen,
            # and the second one coming down is a press where it is
            vm.command("/touch %d,%d" % (W // 2, STATUS_H + 250), PROMPT)
            wait_file("data/typer/touch", "1:%d,250" % (W // 2))
            vm.command("/touch %d,%d 100,%d" % (W // 2, STATUS_H + 250, STATUS_H + 120), PROMPT)
            scr.wait_pixel(5, box, HOME, "the second finger pressed the field")
            vm.command("/touch", PROMPT)
            mon.keys("x", "ret")
            wait_file("data/typer/typed", "hox")
            mon.keys("alt-q")
            scr.wait_pixel(5, 400, HOME, "home after closing the app")
        step("an app that draws gets a line written by the user (ui.input), and ui.message's button", write)

        def keys():
            vm.command('/lua tomos.write_file("apps/keys/main.lua", [[%s]])' % KEYS_APP, PROMPT)
            vm.command("/run keys", "running", PROMPT)
            scr.wait_pixel(5, 450, APP_BG, "the app is shown")
            # on the black key, which lies over the white one: it alone
            vm.command("/touch 170,%d" % (STATUS_H + 150), PROMPT)
            wait_file("data/keys/held", "black")
            vm.command("/touch", PROMPT)
            wait_file("data/keys/held", "none")
            # on the white key below the black one
            vm.command("/touch 170,%d" % (STATUS_H + 350), PROMPT)
            wait_file("data/keys/held", "white")
            # one finger on each: both
            vm.command("/touch 170,%d 50,%d" % (STATUS_H + 150, STATUS_H + 350), PROMPT)
            wait_file("data/keys/held", "whiteblack")
            vm.command("/touch", PROMPT)
            wait_file("data/keys/held", "none")
            mon.keys("alt-q")
            scr.wait_pixel(5, 400, HOME, "home after closing the app")
        step("a finger on a key that lies over another (a piano's black key) holds it alone (ui.held)", keys)

        def scene():
            vm.command('/lua tomos.write_file("apps/scene/main.lua", [[%s]])' % SCENE_APP, PROMPT)
            vm.command("/run scene", "running", PROMPT)
            scr.wait_pixel(5, 450, APP_BG, "the app is shown")
            # the finger on the map's pad takes it into the shop
            # (/touch: the first finger follows the pointer and makes no
            # press; it is put on the status bar, the second one presses)
            vm.command("/touch 5,0 120,%d" % (STATUS_H + 175), PROMPT)
            wait_file("data/scene/scene", "shop")
            vm.command("/touch", PROMPT)
            time.sleep(1.5)
            assert cat("data/scene/bought") == "0", "the press on the map bought something in the shop"
            # a new press on the button does
            vm.command("/touch 5,0 120,%d" % (STATUS_H + 175), PROMPT)
            vm.command("/touch", PROMPT)
            wait_file("data/scene/bought", "1")
            mon.keys("alt-q")
            scr.wait_pixel(5, 400, HOME, "home after closing the app")
        step("a press made before a scene with buttons is shown is not a press on them", scene)

        def cube():
            vm.command('/lua tomos.write_file("apps/cube/main.lua", [[%s]])' % G3D_APP, PROMPT)
            vm.command("/run cube", "running", PROMPT)
            # the box's face towards the camera, lit from the front left
            # (0.55 + 0.45 * 0.36 of its red); the sky above it; the
            # ground below; the triangle in the corner
            mid = STATUS_H + (H - STATUS_H - BAR_H) // 2
            scr.wait_pixel(W // 2, mid, 0xB50000, "the box")
            scr.wait_pixel(W // 2, STATUS_H + 10, 0x0000FF, "the sky")
            scr.wait_pixel(W // 2 + 300, mid + 150, 0x00FF00, "the ground")
            scr.wait_pixel(20, H - BAR_H - 20, 0xFFFF00, "the triangle")
            # the heart of art.samples (its second row, all red), 6 dots a letter
            scr.wait_pixel(W - 60 + 3 * 6 + 2, H - BAR_H - 60 + 6 + 2, 0xD83A3A, "a picture drawn by art.sprite")
            mon.keys("alt-q")
            scr.wait_pixel(5, 400, HOME, "home after closing the app")
        step("a 3D world (g3d) is drawn: a box, the sky and the ground; a triangle (gfx.tri) and pixel art (art.sprite)", cube)

        def depth():
            vm.command('/lua tomos.write_file("apps/depth/main.lua", [[%s]])' % DEPTH_APP, PROMPT)
            vm.command("/run depth", "running", PROMPT)
            mid = STATUS_H + (H - STATUS_H - BAR_H) // 2
            scr.wait_pixel(W // 2, mid + 29, 0xB5B500, "the box before the wall")
            scr.wait_pixel(W // 2 + 377, mid, 0x0000B5, "the wall, and not the box behind it")
            mon.keys("alt-q")
            scr.wait_pixel(5, 400, HOME, "home after closing the app")
        step("a long wall hides what is behind it, however the two are drawn", depth)

        def layout():
            vm.command("/layout windows", PROMPT)
            scr.wait_pixel(1000, 600, 0x1F4E5F, "windows desktop")
            vm.command("/layout full", PROMPT)
            scr.wait_pixel(300, H - 5, BAR, "home bar again")
            scr.wait_pixel(5, 400, HOME, "home fills the screen again")
            vm.command("/layout", "layout: full", PROMPT)
        step("/layout switches between full screen and windows", layout)

        def screen():
            # what the power button does: black, deaf to touch, and back
            vm.command("/screen", PROMPT)
            scr.wait_pixel(5, 400, 0x000000, "the screen is black")
            scr.wait_pixel(300, H - 5, 0x000000, "the home bar too")
            vm.command("/touch 180,300", PROMPT)
            vm.command("/touch", PROMPT)
            time.sleep(0.5)
            scr.wait_pixel(5, 400, 0x000000, "still black after a touch")
            vm.command("/screen", PROMPT)
            scr.wait_pixel(300, H - 5, BAR, "home bar back")
            scr.wait_pixel(5, 400, HOME, "the home screen back")
        step("the power button puts the screen to sleep and wakes it (/screen)", screen)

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
