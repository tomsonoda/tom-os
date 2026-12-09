#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""A key for an LLM service is given by a computer (tools/give_key.py) to
tom-os (/apikey new), is not shown, and can be forgotten.

    make && python3 tests/apikey_test.py
"""
import os
import re
import socket
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "tools"))
sys.path.insert(0, os.path.join(ROOT, "tests"))
import mock_llm  # noqa: E402
import boot_test  # noqa: E402
import give_key  # noqa: E402

PROMPT = boot_test.PROMPT
KEY = "sk-test-" + "Ab3_" * 24 + "wxYZ"


def free_port():
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


def give(port, key, *more):
    return subprocess.run([sys.executable, os.path.join(ROOT, "tools", "give_key.py"), "127.0.0.1", "--port", str(port),
                           "--stdin", "--yes", *more], input=key + "\n", capture_output=True, text=True, timeout=60)


def main():
    _, llm = mock_llm.start()
    port = free_port()
    vm = boot_test.VM(llm, netdev="user,id=n0,hostfwd=udp:127.0.0.1:%d-:%d" % (port, give_key.PORT))
    steps = 0

    def step(name, fn):
        nonlocal steps
        fn()
        steps += 1
        print("ok %2d - %s" % (steps, name))

    try:
        vm.expect(PROMPT, 60)

        def none():
            vm.command("/apikey", "no key is kept", PROMPT)
            vm.command("/apikey forget", "no key is kept", PROMPT)
            vm.command("/apikey what", "usage:", PROMPT)
        step("at first no key is kept", none)

        def given():
            vm.send("/apikey new\n")
            vm.expect("tools/give_key.py 10.0.2.15")
            r = give(port, KEY)
            assert r.returncode == 0, r.stdout + r.stderr
            there = re.search(r"code: (\S+)", r.stdout)[1]
            vm.expect("wants to give a key; code: " + there)
            vm.expect("the key is kept; it ends in ...wxYZ")
            vm.expect(PROMPT)
            assert "ends in ...wxYZ" in r.stdout and KEY not in r.stdout + r.stderr, r.stdout
        step("a computer gives a key; both sides show the same code", given)

        def hidden():
            vm.command("/apikey", "a key is kept; it ends in ...wxYZ", PROMPT)
            # (settings are not files: nothing an app or the LLM can read)
            vm.command("/ls", PROMPT)
            vm.command("/info", PROMPT)
            with vm.lock:
                out = vm.raw.decode("utf-8", "replace")
            assert KEY not in out and KEY[:24] not in out, "the key was shown"
        step("the key is never shown, only its last four characters", hidden)

        def refused():
            vm.send("/apikey new\n")
            vm.expect("tools/give_key.py")
            # (the tool itself refuses such a key: sent here as it is)
            s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            s.settimeout(0.5)
            secret = os.urandom(32)
            ours = give_key.x25519(secret, (9).to_bytes(32, "little"))
            kind, theirs = give_key.ask(s, ("127.0.0.1", port), give_key.MAGIC + b"\x01" + ours, (2,))
            assert kind == 2 and len(theirs) == 32
            keys, _ = give_key.agree(give_key.x25519(secret, theirs), ours, theirs)
            # sealed with other keys: ignored
            wrong, _ = give_key.agree(os.urandom(32), ours, theirs)
            kind, _ = give_key.ask(s, ("127.0.0.1", port), give_key.MAGIC + b"\x03" + give_key.seal(wrong, KEY.encode()), (4, 5), tries=3)
            assert kind is None, "a key sealed with other keys was answered"
            kind, _ = give_key.ask(s, ("127.0.0.1", port), give_key.MAGIC + b"\x03" + give_key.seal(keys, b"two lines\nof text, not a key"), (4, 5))
            assert kind == 5
            vm.expect("what arrived is not a key")
            vm.expect(PROMPT)
            vm.command("/apikey", "a key is kept; it ends in ...wxYZ", PROMPT)
        step("what is not a key, or is sealed with other keys, changes nothing", refused)

        def closed():
            r = give(port, KEY)
            assert r.returncode != 0 and "no answer" in r.stderr, r.stdout + r.stderr
        step("the port is closed when /apikey new does not wait", closed)

        def stopped():
            vm.send("/apikey new\n")
            vm.expect("tools/give_key.py")
            vm.send("\x03")
            vm.expect("stopped; no key was taken")
            vm.expect(PROMPT)
        step("Ctrl-C ends the waiting", stopped)

        def forgotten():
            vm.command("/apikey forget", "the key is forgotten", PROMPT)
            vm.command("/apikey", "no key is kept", PROMPT)
        step("the key can be forgotten", forgotten)

        print("all %d steps passed" % steps)
    finally:
        vm.proc.kill()


if __name__ == "__main__":
    main()
