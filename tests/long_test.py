#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""A conversation that gets too long for a model with little memory is made
shorter by itself: earlier versions of rewritten files, old answers of
tools, then the oldest requests and steps. (llm_room=<tokens> stands in for
such a model: four bytes of a request count as a token.)

    make && python3 tests/long_test.py
"""
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "tools"))
sys.path.insert(0, os.path.join(ROOT, "tests"))
import mock_llm  # noqa: E402
import boot_test  # noqa: E402

PROMPT = boot_test.PROMPT
ROOM = 9500


def main():
    _, port = mock_llm.start()
    vm = boot_test.VM(port, args="llm_room=%d" % ROOM)
    steps = 0

    def step(name, fn):
        nonlocal steps
        fn()
        steps += 1
        print("ok %2d - %s" % (steps, name))

    try:
        vm.expect("network up", 90)
        vm.expect(PROMPT)

        def short():
            vm.command("hello", "echo: hello", PROMPT)
            with vm.lock:
                assert "getting long" not in vm.raw.decode("utf-8", "replace")
        step("a short conversation is left as it is", short)

        step("a long answer is taken", lambda: vm.command("big", "END-OF-BIG", PROMPT, timeout=120))

        def long():
            vm.send("long\n")
            vm.expect("the conversation was getting long", 60)
            vm.expect("long: ", 120)
            vm.expect(PROMPT)
            with vm.lock:
                out = vm.raw.decode("utf-8", "replace")
            said = re.search(r"long: (\d+) bytes, (\d+) messages, (\d+) requests, (\d+) whole versions, replaced (\w+), seen then (\w+), cut (\w+), removed (\w+)", out)
            assert said, out[-1500:]
            size, messages, requests, whole = (int(said[i]) for i in range(1, 5))
            # (the earlier requests alone were more than 100000 bytes)
            assert requests == 1, "the earlier requests are still there: %s" % said[0]
            assert whole <= 2, "old versions of the file are still there: %s" % said[0]
            assert size < 45000, said[0]
            assert said[8] == "True", "the model was not told that steps were removed: %s" % said[0]
            assert messages >= 4, "too much was removed: %s" % said[0]
        step("earlier requests, old versions of a file and old steps are taken out", long)

        def still_works():
            vm.command("/cat apps/long/main.lua", "version 9 line 129", PROMPT)
            vm.command("hello again", "echo: hello again", PROMPT)
        step("the file is as it was written last, and the conversation goes on", still_works)

        print("all %d steps passed" % steps)
    finally:
        vm.proc.kill()


if __name__ == "__main__":
    main()
