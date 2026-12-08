# SPDX-License-Identifier: GPL-2.0-only
"""Reads and writes the memory of a phone that runs tom-os, over its USB
cable, and calls its firmware: for writing drivers (see
rust/src/arch/aarch64/debug.rs; the kernel must have been started with
debug=1, as in the image `make phone-debug` makes).

    import phone_debug
    p = phone_debug.Phone()
    p.read32(0xA60C120)
"""
import itertools
import os
import socket
import struct


class Failed(Exception):
    pass


class Phone:
    MAX = 1400

    def __init__(self, address=("10.0.2.15", 5577)):
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sock.connect(address)
        # a start no earlier session is likely to have used
        self.numbers = itertools.count(struct.unpack("<I", os.urandom(4))[0] & 0x7FFFFFFF)

    def _message(self, what, address, length, width, data):
        number = next(self.numbers) & 0xFFFFFFFF
        return number, b"TDBG" + struct.pack("<IIQII", number, what, address, length, width) + data

    def _receive(self, timeout):
        self.sock.settimeout(timeout)
        try:
            answer = self.sock.recv(2048)
        except (socket.timeout, ConnectionRefusedError):
            return None
        if answer[:4] != b"TDBG":
            return None
        number, error = struct.unpack_from("<II", answer, 4)
        return number, error, answer[12:]

    def many(self, requests, window=12, tries=10, timeout=0.5):
        """Sends requests (what, address, length, width, data), several at a
        time; returns the answers in order."""
        messages = [self._message(*r) for r in requests]
        answers, waiting, at, missed = {}, {}, 0, 0
        while len(answers) < len(messages):
            while at < len(messages) and len(waiting) < window:
                number, message = messages[at]
                waiting[number] = message
                self.sock.send(message)
                at += 1
            got = self._receive(timeout)
            if got is None:
                missed += 1
                if missed >= tries:
                    raise Failed("the phone does not answer")
                for message in waiting.values():
                    self.sock.send(message)
                continue
            number, error, data = got
            if number in waiting:
                missed = 0
                del waiting[number]
                if error:
                    raise Failed("refused")
                answers[number] = data
        return [answers[n] for n, _ in messages]

    def one(self, what, address=0, length=0, width=0, data=b"", **kw):
        return self.many([(what, address, length, width, data)], **kw)[0]

    # ------------------------------------------------------------------

    def read(self, address, length, width=4):
        parts = [(1, address + i, min(self.MAX, length - i), width, b"") for i in range(0, length, self.MAX)]
        return b"".join(self.many(parts))

    def write(self, address, data, width=4):
        data += b"\0" * (-len(data) % width)
        self.many([(2, address + i, 0, width, data[i:i + self.MAX]) for i in range(0, len(data), self.MAX)])

    def read32(self, address):
        return struct.unpack("<I", self.read(address, 4))[0]

    def write32(self, address, value):
        self.write(address, struct.pack("<I", value))

    def read64(self, address):
        return struct.unpack("<Q", self.read(address, 8, 8))[0]

    def words(self, address, count):
        return list(struct.unpack("<%dI" % count, self.read(address, 4 * count)))

    def zero(self, address, length):
        step = 1 << 20
        for i in range(0, length, step):
            self.one(5, address + i, min(step, length - i), timeout=3)

    def flush(self, address, length):
        self.one(4, address, length, timeout=5)

    def call(self, *args):
        """Calls the firmware: x0 to x7; returns x0 to x3. (Never made twice.)"""
        args = list(args) + [0] * (8 - len(args))
        data = struct.pack("<8Q", *[a & (1 << 64) - 1 for a in args])
        return struct.unpack("<4Q", self.one(3, data=data, timeout=10, tries=3))

    def ask(self, request, timeout=1800):
        """Asks the language model on the phone (request: bytes of JSON of
        any length); returns the status and the answer."""
        for i in range(0, len(request), 1024):
            n = struct.unpack("<I", self.one(24, i, data=request[i:i + 1024], timeout=3))[0]
            if n != min(i + 1024, len(request)):
                raise Failed("the request did not arrive whole")
        status, length = struct.unpack("<II", self.one(25, timeout=timeout, tries=1))
        body = b"".join(self.one(26, i, 1024, timeout=3) for i in range(0, length, 1024))
        return status, body

    def supply(self, name):
        return struct.unpack("<I", self.one(6, data=name.encode()))[0]

    def power(self, address, value):
        return self.one(7, address, value)[0] == 1

    def scratch(self):
        """1 MiB of memory devices can reach (0 if there is none)."""
        return struct.unpack("<Q", self.one(8))[0]
