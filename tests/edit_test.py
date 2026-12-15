#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""edit_file changes one place of a file, so that the LLM need not write a
whole program again for a correction; and a file that is too long for one
answer is saved as far as it got and continued with append_file.

    make && python3 tests/edit_test.py
"""
import os
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "tools"))
sys.path.insert(0, os.path.join(ROOT, "tests"))
import mock_llm  # noqa: E402
import boot_test  # noqa: E402

PROMPT = boot_test.PROMPT
FILE = "local a = 1\\n  local b = 2\\nprint(a + b)\\nprint(a + b)\\n-- end\\n"


def main():
    _, port = mock_llm.start()
    vm = boot_test.VM(port)
    steps = 0

    def step(name, fn):
        nonlocal steps
        fn()
        steps += 1
        print("ok %2d - %s" % (steps, name))

    def shows(*lines):
        vm.command('/lua io.write((tomos.read_file("apps/ed/main.lua"):gsub("\\n", "$")), "\\n")', "$".join(lines) + "$", PROMPT)

    try:
        vm.expect("network up", 90)
        vm.expect(PROMPT)
        vm.command('/lua tomos.write_file("apps/ed/main.lua", "%s")' % FILE, PROMPT)
        shows("local a = 1", "  local b = 2", "print(a + b)", "print(a + b)", "-- end")

        def once():
            vm.command("edit apps/ed/main.lua|local a = 1|local a = 40", "result: changed apps/ed/main.lua; it is", PROMPT)
            shows("local a = 40", "  local b = 2", "print(a + b)", "print(a + b)", "-- end")
        step("the one place is changed, the rest stays", once)

        def not_there():
            vm.command("edit apps/ed/main.lua|local c = 3|local c = 4", "nothing was changed: the text of 'old' is not in the file", PROMPT)
        step("a text that is not there changes nothing", not_there)

        def twice():
            vm.command("edit apps/ed/main.lua|print(a + b)|print(a * b)", "nothing was changed: the text of 'old' is 2 times in the file", PROMPT)
            vm.command(r"edit apps/ed/main.lua|print(a + b)\n-- end|print(a * b)\n-- end", "result: changed", PROMPT)
            shows("local a = 40", "  local b = 2", "print(a + b)", "print(a * b)", "-- end")
        step("a text that is there twice needs more around it", twice)

        def spaces():
            # (no spaces before "local b", and some after: whole lines still count)
            vm.command(r"edit apps/ed/main.lua|local a = 40\nlocal b = 2  |local a = 4\n  local b = 20", "result: changed", PROMPT)
            shows("local a = 4", "  local b = 20", "print(a + b)", "print(a * b)", "-- end")
        step("whole lines are found whatever the spaces around them", spaces)

        def elsewhere():
            vm.command("edit notes.txt|a|b", "not a path in an app's folder", PROMPT)
            vm.command("edit apps/ed/none.lua|a|b", "no such file", PROMPT)
        step("only files of apps, and only ones that are there", elsewhere)

        step("the changed program runs", lambda: vm.command("/run ed", "24", "80", PROMPT))
        def cut():
            vm.send("cut\n")
            vm.expect("the answer was cut off", 60)
            vm.expect("result: added", 60)
            vm.expect(PROMPT)
            vm.command('/lua io.write((tomos.read_file("apps/cut/main.lua"):gsub("\\n", "$")), "\\n")',
                       "local total = 0$for i = 1, 10 do$  total = total + i$end$print('sum', total)$", PROMPT)
            vm.command("/run cut", "sum\t55", PROMPT)
        step("a file that is too long for one answer is saved as far as it got, and continued", cut)

        def cut_other():
            vm.command("cut other", "result: error: the answer was cut off", PROMPT)
            with vm.lock:
                assert "not done" not in vm.raw.decode("utf-8", "replace").split("cut other")[-1]
        step("another call that was cut off does nothing", cut_other)

        def not_shown(text, since):
            shown = vm.raw.decode("utf-8", "replace").split(since)[-1]
            assert text not in shown, "%r was shown" % text
        step("a call written into the text, in tags, is made (and the tags are not shown)", lambda: (
            vm.command("/clear", PROMPT),
            vm.command("tags", "Let me check first", "result: 42", PROMPT, timeout=60),
            not_shown("<tool_call>", "tags")))
        step("a call written into the text as JSON in tags is made too", lambda: (
            vm.command("/clear", PROMPT),
            vm.command("tags json", "result: 42", PROMPT, timeout=60),
            not_shown("<tool_call>", "tags json")))
        step("an answer cut off before it called anything is asked for again, in parts", lambda: (
            vm.command("/clear", PROMPT),
            vm.command("too long", "the answer was cut off", "in parts now", PROMPT, timeout=60),
            # (what was cut off, a program written out as text, is not shown)
            not_shown("thinking about the whole game", "too long")))

        def append():
            vm.command("edit apps/ed/none.lua|a|b", "no such file", PROMPT)
        step("the earlier steps still hold", append)
        def lines():
            vm.command('/lua local t = {} for i = 1, 400 do t[i] = "-- line " .. i end tomos.write_file("apps/ed/long.lua", table.concat(t, "\\n") .. "\\n")', PROMPT)
            vm.command("lines apps/ed/long.lua", "result: (lines 1 to 150 of 400; give", "$-- line 150$", PROMPT)
            with vm.lock:
                assert "-- line 151$" not in vm.raw.decode("utf-8", "replace")
            vm.command("lines apps/ed/long.lua 390 500", "result: (lines 390 to 400 of 400;", "$-- line 390$", "-- line 400$", PROMPT)
            vm.command("lines apps/ed/main.lua", "result: local a = 4$", PROMPT)
        step("of a long file read_file gives some lines at a time, of a short one all", lines)

        def hint():
            vm.command(r"edit apps/ed/long.lua|-- line 77\n-- no such line|x", "nothing was changed", "The first line of 'old' is line 77 of the file", "-- line 78", PROMPT)
        step("a text that is not found is shown where it may be meant", hint)

        print("all %d steps passed" % steps)
    finally:
        vm.proc.kill()


if __name__ == "__main__":
    main()
