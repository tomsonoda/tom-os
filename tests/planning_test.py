#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""A new app is made in five steps: it is designed (2D or 3D), a plan is
made from the design, the program is written, it is read once more by the
model in a conversation of its own (what that finds goes back to the one
that writes), and it is finished (tools/mock_llm.py answers as a model
would)."""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from boot_test import PROMPT, VM, mock_llm  # noqa: E402


def main():
    _, port = mock_llm.start()
    vm = VM(port, gui=True)  # (gui: an app to start from is given only where apps draw)
    steps = 0

    def step(name, fn):
        nonlocal steps
        fn()
        steps += 1
        print("ok %2d - %s" % (steps, name))

    try:
        vm.expect("network up", 90)
        vm.expect(PROMPT)
        step("a new app is designed first (2D or 3D), then planned from the design", lambda: (
            vm.send("plan a ball\n"),
            vm.expect("[1/5 design]", 60),
            vm.expect("Kind: 2D"),
            vm.expect("[2/5 plan]", 60),
            vm.expect("one ball in the middle"),
            vm.expect("[3/5 writing]", 60),
            vm.expect("[write_file] apps/plan/main.lua", 60),
            vm.expect("planned: True, 3d: False", 60)))
        step("the program is read once more, and what was found goes back", lambda: (
            vm.expect("[4/5 check]", 60),
            vm.expect("[review] found:", 60),
            vm.expect("draw it at W / 2"),
            vm.expect("reviewed: True", 60)))
        step("then it is finished, and inspected by tom-os itself", lambda: (
            vm.expect("[5/5 finish]", 60),
            vm.expect("finished: True", 60),
            vm.expect("[inspection] passed: tried for 300 frames", 60),
            vm.expect("read once more against its design: 1 round(s) of corrections"),
            vm.expect(PROMPT, 60)))
        step("a request that is not for a new app is not designed or planned", lambda: (
            vm.command("/clear", PROMPT),
            vm.command("hello", "echo: hello", PROMPT, timeout=60)))
        def endless():
            vm.command("/clear", PROMPT)
            start = vm.pos
            vm.send("endless\n")
            vm.expect("told: few steps left", 300)
            # (told once, when 4 of its 40 rounds are left)
            before = vm.out[start:vm.out.find("told: few steps left", start)]
            assert before.count("[run_lua]") == 36, before.count("[run_lua]")
            vm.expect("[stopped after 40 steps]", 120)
            vm.expect(PROMPT, 30)
            assert vm.out[start:].count("told: few steps left") == 1
        step("a model other than Claude has 40 rounds, and is told when 4 are left", endless)
        assert vm.out.count("[1/5 design]") == 1 and vm.out.count("[5/5 finish]") == 1 and vm.out.count("[review]") == 1, vm.out[-2000:]
        step("a design that says 3D brings the 3D app to start from", lambda: (
            vm.command("/clear", PROMPT),
            vm.send("plan a flight\n"),
            vm.expect("Kind: 3D", 60),
            vm.expect("planned: True, 3d: True", 120),
            vm.expect("[5/5 finish]", 120),
            vm.expect(PROMPT, 60)))
        step("an app that fails its inspection is sent back, and passes once corrected", lambda: (
            vm.command("/clear", PROMPT),
            vm.send("plan broken\n"),
            vm.expect("[5/5 finish]", 120),
            vm.expect("[inspection] NOT passed: the program ended by itself", 60),
            vm.expect("fixed after the inspection", 60),
            vm.expect("[inspection] passed", 60),
            vm.expect(PROMPT, 60)))
        step("a 3D game of a hero seen only through the eyes is sent back, to be seen from behind", lambda: (
            vm.command("/clear", PROMPT),
            vm.send("plan eyes 3d\n"),
            vm.expect("[inspection] NOT passed: the world is seen only through the eyes", 240),
            vm.expect("fixed after the inspection", 60),
            vm.expect("[inspection] passed", 60),
            vm.expect(PROMPT, 60)))
        step("a game that makes no sound is sent back, and passes with music", lambda: (
            vm.command("/clear", PROMPT),
            vm.send("plan silent\n"),
            vm.expect("[5/5 finish]", 120),
            vm.expect("[inspection] NOT passed: in 300 frames, with taps on its buttons, the game made no sound", 60),
            vm.expect("fixed after the inspection", 60),
            vm.expect("[inspection] passed", 60),
            vm.expect(" sounds", 5),
            vm.expect(PROMPT, 60)))
        step("a game the request names is told of by its kind (to make an original one of that kind)", lambda: (
            vm.command("/clear", PROMPT),
            vm.send("plan a game like クロノトリガー\n"),
            vm.expect("[reference: the kind of game named]", 60),
            vm.expect("RPG on a 2D map", 10),
            vm.expect("told of the named game by its kind: True", 60),
            vm.expect(PROMPT, 180)))
        def resumed():
            vm.command("/clear", PROMPT)
            vm.command("/work", "no work is kept", PROMPT)
            vm.send("plan flaky\n")
            vm.expect("[1/5 design]", 60)
            vm.expect("the plan was not", 60)
            vm.expect('type "continue" to go on from here', 10)
            vm.expect(PROMPT, 10)
            vm.command("/work", 'kept: "plan flaky", the design made, before the plan', PROMPT)
            start = vm.pos
            vm.send("continue\n")
            vm.expect("[taking up the work where it stopped]", 10)
            vm.expect("[2/5 plan]", 60)
            vm.expect("[write_file] apps/plan/main.lua", 60)
            vm.expect("flaky writing", 60)
            vm.expect('type "continue" to go on from here', 10)
            vm.expect(PROMPT, 10)
            vm.command("/work", 'kept: "plan flaky", while writing, 3 messages', PROMPT)
            vm.send("続けて\n")
            vm.expect("planned: True", 60)
            vm.expect("[4/5 check]", 60)
            vm.expect("[5/5 finish]", 120)
            vm.expect("[inspection] passed", 60)
            vm.expect(PROMPT, 60)
            assert "[1/5 design]" not in vm.out[start:], "the design is not made again"
            assert vm.out[start:].count("[2/5 plan]") == 1 and vm.out[start:].count("[write_file]") == 1
            vm.command("/work", "no work is kept", PROMPT)
            # (another request leaves work that stopped; /clear forgets it)
            vm.command("/clear", PROMPT)
        step("work that stops is kept, and \"continue\" goes on with it from where it stopped", resumed)
    finally:
        vm.proc.kill()
    # a model on the machine itself (llm_slow stands in for it) is asked
    # for the review at the end of the work: going back from there is
    # quick, reading all of the work again would not be
    vm = VM(port, gui=True, args="llm_slow=1")
    try:
        vm.expect("network up", 90)
        vm.expect(PROMPT)

        def within():
            vm.send("plan a ball\n")
            vm.expect("[review] found:", 240)
            vm.expect("(asked after ", 30)
            n = int(vm.out[vm.pos:vm.out.find(" ", vm.pos)])
            assert n >= 4, n
            vm.expect("reviewed: True", 60)
            vm.expect(PROMPT, 120)
        step("a model on the machine itself reviews at the end of the work, not in a conversation of its own", within)
        print("all %d steps passed" % steps)
    finally:
        vm.proc.kill()


if __name__ == "__main__":
    main()
