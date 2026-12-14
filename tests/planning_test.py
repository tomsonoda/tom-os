#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""A model other than Claude first plans a new app in words, and the program
it wrote is read once more by the model, in a conversation of its own; what
that finds goes back to the one that writes (tools/mock_llm.py answers as
such a model would)."""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from boot_test import PROMPT, VM, mock_llm  # noqa: E402


def main():
    _, port = mock_llm.start()
    vm = VM(port)
    steps = 0

    def step(name, fn):
        nonlocal steps
        fn()
        steps += 1
        print("ok %2d - %s" % (steps, name))

    try:
        vm.expect("network up", 90)
        vm.expect(PROMPT)
        step("a new app is planned first, and the plan goes with the request", lambda: (
            vm.send("plan a ball\n"),
            vm.expect("[plan]", 60),
            vm.expect("one ball in the middle"),
            vm.expect("[write_file] apps/plan/main.lua", 60),
            vm.expect("planned: True", 60)))
        step("the program is read once more, and what was found goes back", lambda: (
            vm.expect("[review] found:", 60),
            vm.expect("draw it at W / 2"),
            vm.expect("reviewed: True", 60),
            vm.expect(PROMPT, 60)))
        step("a request that is not for a new app is not planned", lambda: (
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
        assert vm.out.count("[plan]") == 1 and vm.out.count("[review]") == 1, vm.out[-2000:]
        print("all %d steps passed" % steps)
    finally:
        vm.proc.kill()


if __name__ == "__main__":
    main()
