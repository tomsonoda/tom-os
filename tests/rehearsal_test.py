#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""An app's program is tried out of sight when the LLM writes it, and what
is wrong with it goes back to the LLM: a program that ends by itself, and
shapes that stay over an edge of the canvas. (tests/rehearsal/*.lua)

    make && python3 tests/rehearsal_test.py
"""
import os
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "tools"))
sys.path.insert(0, os.path.join(ROOT, "tests"))
import mock_llm  # noqa: E402
import boot_test  # noqa: E402

PROMPT = boot_test.PROMPT
FINE = "found no error"


def main():
    _, port = mock_llm.start()
    vm = boot_test.VM(port, gui=True)
    steps = 0

    def step(name, fn):
        nonlocal steps
        fn()
        steps += 1
        print("ok %2d - %s" % (steps, name))

    def tried(which, *needles):
        vm.send("rehearse %s\n" % which)
        vm.expect("result: wrote", 60)
        for n in needles:
            vm.expect(n, 30)
        vm.expect(PROMPT)

    try:
        vm.expect("network up", 90)
        vm.expect(PROMPT)
        step("a program that keeps drawing passes", lambda: tried("good", FINE))
        step("one that ends by itself is sent back", lambda: tried("ends", "does not work yet", "ended by itself"))
        step("one whose frames are slow is not taken to end by itself", lambda: tried("slow", FINE))
        step("a value of the wrong kind: the lines that give it are shown", lambda: tried(
            "wrongkind", "attempt to concatenate a table value", "The lines that give moves a value",
            "line 5: chosen, matched, moves, win = {}, {}, {}, 0, false"))
        step("a block closed with } instead of end: its lines are shown, the error marked", lambda: tried(
            "unclosed", "'end' expected", "The lines it is about",
            "line 4: local function make(level)", "line 8: }  <-- the error is here"))
        step("bricks over the right edge are sent back",
             lambda: tried("wide", "does not work yet", "a rectangle drawn at x =", "the canvas goes only from 0 to"))
        step("a level wider than the screen, drawn at x - cam, passes",
             lambda: tried("world", FINE))
        step("a row above the top is sent back",
             lambda: tried("high", "does not work yet", "a rectangle drawn at y = -", "y grows downwards"))
        def meant():
            # (a world that scrolls: things pass the edges by design)
            # (the note comes before the tool's answer)
            vm.send("rehearse high\n")
            vm.expect("taken as meant", 60)
            vm.expect(FINE, 30)
            vm.expect(PROMPT)
            tried("high", FINE)
            # (after a program that stays inside, it is told anew)
            tried("good", FINE)
            tried("high", "does not work yet", "this is said once")
        step("over the same edge again is taken as meant, until a program stays inside", meant)
        step("a quit button that a tap finds is no fault", lambda: tried("quit", FINE))
        step("a ball that falls out and comes back is no fault", lambda: tried("falls", FINE))
        step("a game made of the ready-made parts (ui, game) passes", lambda: tried("kit", FINE))
        step("a function used above the line that makes it is found by reading",
             lambda: tried("later", "does not work yet", "line 6 uses calculate", "only made on line 9"))
        step("a part of gfx that does not exist is found by reading",
             lambda: tried("nopart", "does not work yet", "line 8 uses gfx.wait, which does not exist", "gfx has: box, circle"))
        step("a function nothing calls is found by reading",
             lambda: tried("unused", "does not work yet", "line 4 makes the function launch_ball, but nothing ever calls it"))
        def silent():
            tried("loud", FINE)
            vm.command("/lua print(sound.playing())", "false", PROMPT)
        step("sounds of a program that is tried are not played", silent)
        print("all %d steps passed" % steps)
    finally:
        vm.proc.kill()


if __name__ == "__main__":
    main()
