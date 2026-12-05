#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Passing apps on: two machines running tom-os on one network, which is this
program: a hub that can also lose frames, change them, send its own, and
stand in between."""
import os
import random
import re
import socket
import struct
import sys
import threading
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "tests"))
import boot_test  # noqa: E402
import pass_crypto as pc  # noqa: E402

PROMPT = boot_test.PROMPT
PORT = 7843
A, B, EVIL = "10.7.0.1", "10.7.0.2", "10.7.0.66"
EVIL_MAC = bytes.fromhex("020000000066")
EVIL_SECRET, _ = pc.keypair()
ASK = pc.ask(bytes(8), pc.Asking().key)
CODE = r"code: ([a-z0-9]{4}-[a-z0-9]{4}-[a-z0-9]{4})"


def checksum(data):
    data += b"\0" * (len(data) % 2)
    n = sum(struct.unpack("!%dH" % (len(data) // 2), data))
    while n >> 16:
        n = (n & 0xFFFF) + (n >> 16)
    return ~n & 0xFFFF


def udp(src, dst, data, dst_mac=b"\xff" * 6, good=True):
    s, d = socket.inet_aton(src), socket.inet_aton(dst)
    length = 8 + len(data)
    head = struct.pack("!HHHH", PORT, PORT, length, 0)
    check = checksum(s + d + struct.pack("!BBH", 0, 17, length) + head + data) or 0xFFFF
    head = struct.pack("!HHHH", PORT, PORT, length, check if good else check ^ 0x5555)
    ip = struct.pack("!BBHHHBBH4s4s", 0x45, 0, 20 + length, 1, 0x4000, 64, 17, 0, s, d)
    ip = ip[:10] + struct.pack("!H", checksum(ip)) + ip[12:]
    return dst_mac + EVIL_MAC + b"\x08\x00" + ip + head + data


def payload(frame):
    """The datagram in a frame to or from the port, or None."""
    if frame[12:14] != b"\x08\x00" or frame[23] != 17 or PORT not in struct.unpack("!HH", frame[34:38]):
        return None
    return frame[42:]


def from_a(frame, kind):
    p = payload(frame)
    return p if p and p[8:9] == kind and frame[26:30] == socket.inet_aton(A) else None


class Hub:
    """QEMU's "socket" network: frames over TCP, each after its length."""

    def __init__(self):
        self.listener = socket.create_server(("127.0.0.1", 0))
        self.port = self.listener.getsockname()[1]
        self.machines = []
        self.filter = None  # what becomes of a frame (a list), if not itself
        self.seen = []
        self.lock = threading.Lock()
        threading.Thread(target=self.accept, daemon=True).start()

    def accept(self):
        while True:
            sock, _ = self.listener.accept()
            self.machines.append(sock)
            threading.Thread(target=self.serve, args=(sock,), daemon=True).start()

    def serve(self, sock):
        f = sock.makefile("rb")
        while True:
            head = f.read(4)
            if len(head) < 4:
                return
            frame = f.read(struct.unpack("!I", head)[0])
            self.seen.append(frame)
            # the evil one answers ARP, so that it can be sent to
            if frame[12:14] == b"\x08\x06" and frame[20:22] == b"\0\1" and frame[38:42] == socket.inet_aton(EVIL):
                reply = b"\0\1\x08\0\6\4\0\2" + EVIL_MAC + socket.inet_aton(EVIL) + frame[22:32]
                self.send([sock], frame[6:12] + EVIL_MAC + b"\x08\x06" + reply)
            for out in (self.filter(frame) if self.filter else [frame]):
                self.send([m for m in self.machines if m is not sock], out)

    def send(self, to, frame):
        with self.lock:
            for m in to:
                try:
                    m.sendall(struct.pack("!I", len(frame)) + frame)
                except OSError:
                    pass

    def inject(self, frame):
        self.send(list(self.machines), frame)


def main():
    hub = Hub()

    def start(ip, n):
        return boot_test.VM(1, netdev="socket,id=n0,connect=127.0.0.1:%d" % hub.port,
                            mac="52:54:00:00:00:0%d" % n, args="ip=%s gw=10.7.0.254" % ip)
    a, b = start(A, 1), start(B, 2)
    steps = 0
    offered = {}

    def step(name, fn):
        nonlocal steps
        fn()
        steps += 1
        print("ok %2d - %s" % (steps, name), flush=True)

    def text(vm):
        return vm.raw.decode("utf-8", "replace")

    def code(vm, what):
        """The first code shown after `what`."""
        vm.expect(what, 40)
        deadline = time.time() + 40
        while time.time() < deadline:
            m = re.compile(CODE).search(text(vm), vm.pos)
            if m:
                vm.pos = m.end()
                return m.group(1)
            time.sleep(0.05)
        raise AssertionError("no code after %r" % what)

    def offer():
        a.send("/send gift Ada\n")
        a.expect("gift is offered", 40)
        a.expect("before adding it.")

    def asked_code(vm, who):
        """The code the sender shows for the next question from `who`."""
        return code(vm, who + " asks for it")

    def stop(vm):
        vm.send("\x03")
        vm.expect("no longer offered")
        vm.expect(PROMPT)

    def answer_q(vm, question, what, *then):
        vm.expect(question, 60)
        time.sleep(0.3)
        vm.command(what, *then)

    def answer(vm, what, *then):
        answer_q(vm, "add it? (y/n)", what, *then)

    def apps(vm):
        before = len(vm.raw)
        vm.command("/apps", PROMPT)
        return vm.raw[before:].decode("utf-8", "replace")

    try:
        def boot():
            for vm in (a, b):
                vm.expect("network up", 90)
                vm.expect(PROMPT)
            a.command('/lua tomos.write_file("apps/gift/main.lua", "print(\'a gift \' .. 6 * 7) --" .. ("x"):rep(60000)) '
                      'tomos.write_file("data/gift/mine", "pri" .. "vate")', PROMPT)
        step("two machines on one network", boot)

        def closed():
            before = len(hub.seen)
            for to in (A, B, "255.255.255.255", "10.7.0.255"):
                hub.inject(udp(EVIL, to, ASK))
            time.sleep(1)
            assert not any(payload(f) for f in hub.seen[before:]), "the port answers although nothing runs"
        step("nothing answers while neither /send nor /receive runs", closed)

        def passing():
            a.command("/key", "this device's key: ", PROMPT)
            key = re.search(r"this device's key: ([a-z0-9-]{24})", text(a)).group(1)
            mark = len(a.raw)
            offer()
            assert ("signed with this device's key: " + key) in a.raw[mark:].decode(), "not signed with the device's key"
            b.send("/receive\n")
            theirs = asked_code(a, B)
            listed, shown = code(b, "looking for"), code(b, "\n")
            assert listed == shown == theirs, (theirs, listed, shown)
            offered["code"] = theirs
            b.expect("author, as the sender wrote it (not checked): Ada")
            b.expect("signed with key %s (no app here has this key yet)" % key)
            answer(b, "y", "added; start it with /run gift", PROMPT)
            a.expect("10.7.0.2 has fetched it")
            b.command("/run gift", "a gift 42", PROMPT)
            b.command('/lua print("data:" .. tostring(tomos.read_file("data/gift/mine")))', "data:nil", PROMPT)
            assert "received version 1, key " in apps(b)
            assert not any(b"private" in f for f in hub.seen), "what the app has kept was sent"
            assert not any(w in (payload(f) or b"") for f in hub.seen for w in (b"gift", b"Ada")), "something was sent unencrypted"
        step("an app is offered, found, compared, agreed to and runs, without its data", passing)

        def no():
            b.send("/receive\n")
            answer(b, "n", "not added", PROMPT)
            assert "gift-2" not in apps(b)
            b.send("/receive %s\n" % A)
            answer(b, "y", "added; start it with /run gift-2", PROMPT)
        step("no means no; the sender's address can be given", no)

        def two_ways():
            # as with a phone on both a cable and Wi-Fi: each ask and each
            # offer also arrives from a second address
            def twice(frame):
                m = pc.parse(payload(frame))
                if m and m[0] == b"A" and frame[26:30] == socket.inet_aton(B):
                    return [frame, udp(EVIL, A, payload(frame))]
                if m and m[0] == b"O" and frame[26:30] == socket.inet_aton(A) and frame[30:34] == socket.inet_aton(B):
                    return [frame, udp(EVIL, B, payload(frame), frame[:6])]
                return [frame]
            hub.filter = twice
            mark_a, mark_b = len(a.raw), len(b.raw)
            a.pos = mark_a
            try:
                b.send("/receive\n")
                theirs = asked_code(a, B)
                listed = code(b, "looking for")
                answer(b, "n", "not added", PROMPT)
            finally:
                hub.filter = None
            assert listed == theirs, (theirs, listed)
            assert a.raw[mark_a:].decode().count("asks for it") == 1, "one asker was shown twice"
            shown = b.raw[mark_b:].decode()
            assert "which one?" not in shown and "\n  2  " not in shown,"one offer was listed twice"
        step("an offer that arrives over two networks is listed once, with one code", two_ways)

        def lossy():
            count = [0]

            def lose(frame):
                count[0] += 1
                if payload(frame) and count[0] % 3 == 0:
                    return []
                return [frame, frame] if count[0] % 5 == 0 else [frame]
            hub.filter = lose
            b.send("/receive\n")
            answer(b, "y", "added; start it with /run gift-3", PROMPT)
            hub.filter = None
            b.command("/run gift-3", "a gift 42", PROMPT)
        step("a third of the datagrams lost and others doubled does not matter", lossy)

        def update():
            b.command('/lua tomos.write_file("data/gift/score", "7")', PROMPT)
            stop(a)
            a.command('/lua tomos.write_file("apps/gift/main.lua", "print(\'a gift \' .. 6 * 7 + 1) --" .. ("y"):rep(60000))', PROMPT)
            offer()
            b.send("/receive\n")
            b.expect("version 2")
            b.expect("the key of: gift, gift-2, gift-3")
            b.expect("It is a newer version of gift (you have version 1), from the same key")
            b.expect("update it? (y/n)", 60)
            time.sleep(0.3)
            b.command("y", "updated; start it with /run gift", PROMPT)
            b.command("/run gift", "a gift 43", PROMPT)
            b.command('/lua print("score:" .. tostring(tomos.read_file("data/gift/score")))', "score:7", PROMPT)
            b.send("/receive\n")
            b.expect("You have it already: gift.")
            answer(b, "n", "not added", PROMPT)
        step("a newer version from the same key updates the app and keeps what it has kept", update)

        def changed():
            def change(frame):
                p = from_a(frame, b"P")
                return [udp(A, B, p[:21] + bytes([p[21] ^ 1]) + p[22:], frame[:6])] if p else [frame]
            hub.filter = change
            b.send("/receive\n")
            b.expect("the sender does not answer any more", 60)
            b.expect(PROMPT)
            hub.filter = None
            assert "gift-4" not in apps(b)
        step("pieces changed on the way are not taken", changed)

        def offer_changed():
            def change(frame):
                p = from_a(frame, b"O")
                return [udp(A, B, p[:-1] + bytes([p[-1] ^ 1]), frame[:6])] if p else [frame]
            hub.filter = change
            b.send("/receive\n")
            b.expect("nothing was found", 60)
            b.expect(PROMPT)
            hub.filter = None
        step("an offer changed on the way is not taken", offer_changed)

        def between():
            # somebody in between makes keys with each side and passes
            # everything on, re-encrypted
            near = pc.Asking()  # towards the sender
            far_secret, _ = pc.keypair()  # towards the receiver
            state = {}

            def stand_between(frame):
                m = pc.parse(payload(frame))
                if not m:
                    return [frame]
                if m[0] == b"A" and frame[26:30] == socket.inet_aton(B):
                    state["ask"] = m[2]
                    return [udp(B, A, pc.ask(m[1], near.key), frame[:6])]
                if m[0] == b"O" and frame[26:30] == socket.inet_aton(A) and "ask" in state:
                    _, n, session, key, sealed = m
                    state["near"] = near.agree(n, session, key)
                    # (the same answer to each repeated question, as a sender gives)
                    if state.get("far_for") != (n, session):
                        state["far_key"], state["far"] = pc.answer(state["ask"], n, session, far_secret)
                        state["far_for"] = (n, session)
                    far_key = state["far_key"]
                    o = state["near"].open_offer(sealed)
                    state["digest"] = o[1]
                    return [udp(A, B, pc.offer(n, session, far_key, state["far"].seal_offer(*o)), frame[:6])]
                if m[0] == b"P" and frame[26:30] == socket.inet_aton(A) and "far" in state:
                    _, session, at, sealed = m
                    plain = state["near"].open_piece(at, sealed)
                    return [udp(A, B, pc.piece(session, at, state["far"].seal_piece(at, plain)), frame[:6])]
                return [frame]
            hub.filter = stand_between
            b.send("/receive\n")
            theirs = asked_code(a, B)
            listed = code(b, "looking for")
            answer(b, "n", "not added", PROMPT)
            hub.filter = None
            assert "far" in state, "nobody stood in between"
            assert listed == state["far"].code(state["digest"]), "the one in between could not read it"
            assert listed != theirs, "with somebody in between, the codes are the same: " + listed
        step("somebody in between can read it, but the two codes differ", between)

        def vanish():
            count = [0]

            def cut(frame):
                if from_a(frame, b"P"):
                    count[0] += 1
                    if count[0] > 10:
                        return []
                return [frame]
            hub.filter = cut
            b.send("/receive\n")
            b.expect("the sender does not answer any more", 60)
            b.expect(PROMPT)
            hub.filter = None
            assert "gift-4" not in apps(b)
        step("a sender that goes away in the middle ends it, and nothing is added", vanish)

        def garbage():
            rng = random.Random(7)
            for i in range(3000):
                body = pc.MAGIC + bytes([rng.choice(b"AOGPX")]) + rng.randbytes(rng.choice((0, 3, 12, 311, 1036, 1400)))
                f = udp(EVIL, rng.choice((A, B, "255.255.255.255", "10.7.0.255")), body, good=i % 10 > 0)
                if i % 7 == 0:
                    f = f[:rng.randrange(14, len(f))]
                if i % 11 == 0:
                    f = f[:14] + bytes([rng.choice((0x45, 0x4F, 0x40, 0x65))]) + f[15:]
                if i % 13 == 0 and len(f) > 40:
                    f = f[:38] + rng.randbytes(2) + f[40:]  # the datagram's length
                hub.inject(f)
            time.sleep(1)
            b.command("/lua print(6 * 7)", "42", PROMPT)
            b.send("/receive\n")
            answer(b, "n", "not added", PROMPT)
        step("garbage sent to both stops neither", garbage)

        def false_offers():
            done = threading.Event()

            def offer_falsely():
                while not done.is_set():
                    for f in list(hub.seen[-20:]):
                        m = pc.parse(payload(f))
                        if m and m[0] == b"A":
                            name = b"\x1b[31mevil\x1b]0;x\x07\xe2\x80\xae"
                            evil_key, agreed = pc.answer(m[2], m[1], b"SESSION1", EVIL_SECRET)
                            sealed = agreed.seal_offer(100, bytes(32), name, b"x")
                            hub.inject(udp(EVIL, B, pc.offer(m[1], b"SESSION1", evil_key, sealed)))
                    time.sleep(0.1)
            thread = threading.Thread(target=offer_falsely)
            thread.start()
            mark = len(b.raw)
            try:
                b.send("/receive\n")
                b.expect("which one? ", 60)
                time.sleep(0.3)
                b.command("9", "none was chosen", PROMPT)
            finally:
                done.set()
                thread.join()
            shown = bytes(b.raw[mark:])
            assert b"evil" in shown, "the false offer was not listed"
            for bad in (b"\x1b[31m", b"\x1b]0", b"\x07", b"\xe2\x80\xae"):
                assert bad not in shown, "control characters were shown"
        step("with a second offer the user chooses; its name cannot change the screen", false_offers)

        def asked(frame):
            """Is the question answered? (Twice: the first answer may only ask for the address.)"""
            before = len(hub.seen)
            for _ in range(2):
                hub.inject(frame)
                time.sleep(0.7)
            return any(from_a(f, b"O") for f in hub.seen[before:])

        def strict():
            assert asked(udp(EVIL, A, ASK)), "a proper question is not answered"
            assert not asked(udp(EVIL, A, ASK, good=False)), "answered a damaged question"
            assert not asked(udp("10.9.0.1", A, ASK)), "answered another network"
            assert not asked(udp(EVIL, A, ASK[:-1])), "answered a short question"
        step("only proper questions from the same network are answered", strict)

        def ends():
            stop(a)
            b.send("/receive\n")
            b.expect("nothing was found", 60)
            b.expect(PROMPT)
            b.send("/receive\n")
            time.sleep(1)
            b.send("\x03")
            b.expect("interrupted")
            b.expect(PROMPT)
            a.command("/send nothere", "no such app", PROMPT)
            b.command("/receive x.y", "usage: /receive", PROMPT)
        step("Ctrl-C ends both; without an offer nothing is found", ends)

        def on():
            b.send("/send gift Eve\n")
            b.expect("gift is offered", 40)
            a.send("/receive\n")
            theirs = asked_code(b, A)
            assert code(a, "looking for") == theirs
            a.expect("author, as the sender wrote it (not checked): Ada", 60)
            answer(a, "y", "added; start it with /run gift-2", PROMPT)
            stop(b)
        step("passed on unchanged, it keeps its author", on)

        def tidy():
            def files(vm):
                before = len(vm.raw)
                vm.command("/files", PROMPT)
                return vm.raw[before:].decode("utf-8", "replace")
            listed = apps(b)
            assert "gift-3" in listed and "keeps 1 bytes" in listed, listed
            b.send("/delete gift\n")
            b.expect("what it has kept: 1 files, 1 bytes")
            b.expect("the program: 1 files")
            answer_q(b, "delete it? (y/n)", "n", "nothing was deleted", PROMPT)
            assert "data/gift/score" in files(b)
            b.send("/delete gift\n")
            answer_q(b, "delete it? (y/n)", "y", "deleted", PROMPT)
            left = files(b)
            assert "apps/gift/" not in left and "data/gift/" not in left and "old/" not in left, left
            # a program removed file by file: what it kept is put aside, and can go too
            b.command('/lua tomos.write_file("data/gift-2/x", "1")', PROMPT)
            b.command("/rm apps/gift-2/main.lua", "deleted", PROMPT)
            listed = apps(b)
            assert "old/gift-2-1: what a removed app had kept" in listed, listed
            b.send("/delete old/gift-2-1\n")
            answer_q(b, "delete it? (y/n)", "y", "deleted", PROMPT)
            assert "old/" not in files(b)
            b.command("/delete nothere", "there is no app of that name", PROMPT)
            b.command("/delete ../apps", "usage: /delete", PROMPT)
            a.command("/files", "share/gift.tomapp", PROMPT)
            a.send("/delete share\n")
            answer_q(a, "delete it? (y/n)", "y", "deleted", PROMPT)
            assert "share/" not in files(a)
            assert "gift " in apps(a), "the app went with its file"
        step("/apps lists apps; /delete removes one with what it kept, or what was put aside", tidy)

        def no_randomness():
            c = boot_test.VM(1, rng=False)
            try:
                c.expect(PROMPT, 90)
                c.command("/info", "random : none", PROMPT)
                c.command("/receive", "no source of random numbers for keys", PROMPT)
            finally:
                c.proc.kill()
            a.command("/info", "random : from the virtual machine's entropy device", PROMPT)
        step("without a source of random numbers, nothing is passed on this way", no_randomness)

        print("all %d steps passed" % steps)
    except AssertionError as e:
        print("FAILED at step %d: %s" % (steps + 1, e))
        sys.exit(1)
    finally:
        a.proc.kill()
        b.proc.kill()


if __name__ == "__main__":
    main()
