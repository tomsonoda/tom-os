#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Choosing the model: with none given at boot, tom-os asks which one writes
the apps before the first prompt; /llm asks again."""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from boot_test import PROMPT, VM, mock_llm  # noqa: E402

CLEAR = "\x15"  # Ctrl-U: the line offered is replaced


def main():
    _, port = mock_llm.start()
    vm = VM(port, llm=False)
    steps = 0

    def step(name, fn):
        nonlocal steps
        fn()
        steps += 1
        print("ok %2d - %s" % (steps, name))

    try:
        def asked():
            vm.expect("Which model should write the apps?", 60)
            vm.expect("3  An LLM server in the same network")
            vm.expect("Number")
        step("the first start asks which model writes the apps", asked)

        step("the phone's own model cannot be chosen where there is none", lambda: (
            vm.command("1", "There is no model on this machine", "Number"),
            vm.command("7", "1, 2 or 3", "Number")))

        def server():
            vm.command("3", "Usual ports", "address and port: ")
            vm.command(CLEAR + "not an address", "not acceptable", "address and port: ")
            vm.command(CLEAR + "10.0.2.2:%d" % port, "Model name")
            vm.command(CLEAR + "mock", "llm = 10.0.2.2:%d, model = mock" % port, PROMPT)
        step("a server in the network: its address and model", server)

        step("the agent then uses that server", lambda: vm.command("hello there", "echo: hello there", PROMPT))

        def again():
            vm.command("/llm", "Which model should write the apps?", "Number (empty: no change)")
            vm.command("", PROMPT)
            vm.command("/info", "http://10.0.2.2:%d/v1/chat/completions  model=mock" % port, PROMPT)
        step("/llm asks again; empty changes nothing", again)

        def direct():
            vm.command("/llm", "Number (empty: no change)")
            vm.command("2", "No Anthropic API key is kept", "API key (sk-ant-...): ")
            vm.command("sk-ant-not-a-real-key-0000wxyz", "llm = anthropic, model = default", PROMPT)
            vm.command("/info", "https://api.anthropic.com/v1/messages  model=claude-opus-5-5  key=...wxyz", PROMPT)
            vm.command("/apikey", "it ends in ...wxyz", PROMPT)
            # with a key kept, it is not asked for again; the gateway is a server in the network
            vm.command("/llm", "Number (empty: no change)")
            vm.command("3", "tools/claude_gateway.py --bind 0.0.0.0", "address and port: ")
            vm.command(CLEAR + "10.0.2.2:%d" % port, "Model name")
            vm.command(CLEAR + "mock", "llm = 10.0.2.2:%d, model = mock" % port, PROMPT)
            vm.command("/llm", "Number (empty: no change)")
            vm.command("2", "llm = anthropic, model = default", PROMPT)
        step("Claude directly: the API key is typed or kept by /apikey; the gateway is option 3", direct)
    finally:
        vm.proc.kill()
    print("all %d steps passed" % steps)


if __name__ == "__main__":
    main()
