#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Mirroring test: /mirror sends the screen, the finger and the sound to a viewer
(tools/mirror_view.py's Screen, fed here directly) on the host, which QEMU's
user networking reaches as 10.0.2.2. A screen 720 or more wide is sent at half size.

    make ARCH=aarch64 && TOMOS_ARCH=aarch64 python3 tests/mirror_test.py
"""
import array
import os
import socket
import sys
import tempfile
import threading
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "tools"))
sys.path.insert(0, os.path.join(ROOT, "tests"))
import mock_llm  # noqa: E402
import boot_test  # noqa: E402
import mirror_view  # noqa: E402
from gui_test import Monitor, Pointer, Screen  # noqa: E402

PROMPT = boot_test.PROMPT
# wide enough to be sent at half size, where the machine's display can be that size
W, H = (720, 1280) if os.environ.get("TOMOS_ARCH") == "aarch64" else (800, 600)
GREEN = 0x205020


def close(a, b, tolerance=24):
    return all(abs((a >> s & 255) - (b >> s & 255)) <= tolerance for s in (16, 8, 0))


def main():
    _, port = mock_llm.start()
    view = mirror_view.Screen()
    udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    udp.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4 << 20)
    # QEMU's user networking delivers datagrams for 10.0.2.2 to this
    # computer's 127.0.0.1 (a port of our own: a viewer may be running)
    udp.bind(("127.0.0.1", 0))
    udp_port = udp.getsockname()[1]

    received = [0]

    def receive():
        while True:
            data = udp.recvfrom(2048)[0]
            received[0] += len(data)
            view.take(data)
    threading.Thread(target=receive, daemon=True).start()

    tmpdir = tempfile.mkdtemp(prefix="tomos-mirror-")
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

    def mirrored(x, y):
        """the viewer's color at screen pixel (x, y)"""
        row = view.rows[y // 2]
        r, g, b = row[(x // 2) * 4:(x // 2) * 4 + 3]
        return r << 16 | g << 8 | b

    def wait(cond, what, timeout=10):
        end = time.time() + timeout
        while not cond():
            if time.time() > end:
                raise AssertionError(what)
            time.sleep(0.1)

    try:
        def boot():
            vm.expect("network up", 90)
            vm.expect(PROMPT)
            if os.environ.get("TOMOS_ARCH") == "aarch64":
                # no sound driver: nothing to play on until mirroring
                vm.command("/lua print(sound.available())", "false", PROMPT)
        step("boots", boot)

        def start():
            vm.command("/mirror 10.0.2.2:%d" % udp_port, "showing this screen on 10.0.2.2", PROMPT)
        step("/mirror starts sending", start)

        def whole():
            wait(lambda: view.size == (W // 2, H // 2), "the viewer learns the size (got %s)" % (view.size,))
            wait(lambda: all(view.row_version), "every row arrives", 10)
            time.sleep(0.5)
            scr.grab()
            bad = [(x, y) for x in range(4, W, 70) for y in range(4, H, 90)
                   if not close(mirrored(x, y), scr.pixel(x, y))]
            # a pixel at an edge of something averages with its neighbours
            assert len(bad) < 6, "mirror differs from the screen at %s" % bad[:6]
        step("the viewer gets the whole screen, at half size", whole)

        def finger():
            ptr.move(200, 300)
            ptr.button(True)
            wait(lambda: abs(view.finger[0] - 100) <= 2 and abs(view.finger[1] - 150) <= 2 and view.finger[2] == 1,
                 "finger down at (100,150), got %s" % (view.finger,))
            ptr.button(False)
            wait(lambda: view.finger[2] == 0, "finger lifted")
        step("where the finger is, and whether it is down", finger)

        def changes():
            vm.command('/lua tomos.write_file("apps/green/main.lua", "gfx.mode(\'green\') '
                       'while true do gfx.clear(0x205020) gfx.flip() end")', PROMPT)
            vm.command("/run green", "running", PROMPT)
            scr.wait_pixel(W // 2, 200, GREEN, "the app")
            wait(lambda: close(mirrored(W // 2, 200), GREEN), "the app on the viewer", 5)
        step("changes reach the viewer", changes)

        def sound():
            vm.command("/lua print(sound.available())", "true", PROMPT)
            vm.command("/info", "sound  :", PROMPT)
            start = view.sound_count
            vm.command("/lua sound.tone(440, 400, 'sine') sound.wait() print('played')", "played", PROMPT)
            wait(lambda: view.sound_count > start + 10, "sound reaches the viewer", 5)
            time.sleep(0.5)
            got = [p for p in list(view.sound) if p[0] > start]
            rate = got[0][2]
            samples = array.array("h", b"".join(p[3] for p in got))
            seconds = len(samples) / rate
            assert 0.35 <= seconds <= 0.5, "%.3f s of sound for a tone of 0.4 s" % seconds
            # numbered by their place in time: one after the other, no gaps
            for a, b in zip(got, got[1:]):
                assert b[1] == a[1] + len(a[3]) // 2, "a gap in the sound at %d" % b[1]
            crossings = sum(1 for x, y in zip(samples, samples[1:]) if x < 0 <= y)
            assert abs(crossings / seconds - 440) < 15, "%.0f Hz, not 440" % (crossings / seconds)
            assert max(samples) > 3000, "too quiet: %d" % max(samples)
            # silence is not sent
            n = view.sound_count
            time.sleep(1)
            assert view.sound_count == n, "silence is sent"
        step("the sound of apps is played on the viewer, in time and at its pitch", sound)

        def unchanged():
            # the app draws all of its window every frame, the same
            time.sleep(4)
            before = received[0]
            time.sleep(2)
            rate = (received[0] - before) / 2
            # what goes is the slow round of all rows: a few KB a second
            assert rate < 30000, "%d bytes a second for a screen that does not change" % rate
        step("a screen drawn again unchanged sends little", unchanged)

        def off():
            vm.command("/mirror off", "mirroring stopped")
            time.sleep(0.5)
            n = view.packets
            time.sleep(1)
            assert view.packets == n, "still sending after /mirror off"
            if os.environ.get("TOMOS_ARCH") == "aarch64":
                vm.command("/lua print(sound.available())", "false", PROMPT)
        step("/mirror off stops it", off)

        def halt():
            vm.send("/halt\n")
            vm.proc.wait(timeout=15)
        step("powers off", halt)
    except Exception as e:
        print("FAILED at step %d: %s" % (steps + 1, e))
        if os.environ.get("TOMOS_DEBUG"):
            print(vm.raw.decode("utf-8", "replace")[-3000:])
        vm.proc.kill()
        return 1
    print("all %d steps passed" % steps)
    return 0


if __name__ == "__main__":
    sys.exit(main())
