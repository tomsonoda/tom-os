#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Gives a key for an LLM service to a tom-os machine this computer is
connected to (by a cable, or in the same network), so that nobody has to
type it on a screen. On tom-os:  /apikey new   Then here:

    python3 tools/give_key.py 10.0.2.15

The key is asked for without being shown (or taken from the variable named
with --env, or from standard input with --stdin). It is encrypted for that
machine. Both screens show a code: the key is sent only after you have said
that the two are the same. See rust/src/apikey.rs for the messages.

Nothing but Python is needed."""
import argparse
import getpass
import hashlib
import hmac
import os
import socket
import struct
import sys

PORT, TAG = 7844, 16
MAGIC = b"TOMKEY01"
P = 2**255 - 19
LETTERS = "abcdefghjkmnpqrstuvwxyz023456789"


def x25519(k, u):
    k = bytearray(k)
    k[0] &= 248
    k[31] &= 127
    k[31] |= 64
    k = int.from_bytes(k, "little")
    x1 = int.from_bytes(u, "little") & ((1 << 255) - 1)
    x2, z2, x3, z3, swap = 1, 0, x1, 1, 0
    for t in reversed(range(255)):
        bit = k >> t & 1
        swap ^= bit
        if swap:
            x2, x3, z2, z3 = x3, x2, z3, z2
        swap = bit
        a, b, c, d = (x2 + z2) % P, (x2 - z2) % P, (x3 + z3) % P, (x3 - z3) % P
        aa, bb = a * a % P, b * b % P
        e = (aa - bb) % P
        da, cb = d * a % P, c * b % P
        x3, z3 = (da + cb) ** 2 % P, x1 * (da - cb) ** 2 % P
        x2, z2 = aa * bb % P, e * (aa + 121665 * e) % P
    if swap:
        x2, z2 = x3, z3
    return (x2 * pow(z2, P - 2, P) % P).to_bytes(32, "little")


def _rotl(v, n):
    return (v << n | v >> (32 - n)) & 0xFFFFFFFF


def chacha20(key, counter, nonce, data):
    out = bytearray()
    for i in range(0, len(data), 64):
        s = [0x61707865, 0x3320646E, 0x79622D32, 0x6B206574, *struct.unpack("<8I", key),
             (counter + i // 64) & 0xFFFFFFFF, *struct.unpack("<3I", nonce)]
        w = list(s)
        for _ in range(10):
            for a, b, c, d in ((0, 4, 8, 12), (1, 5, 9, 13), (2, 6, 10, 14), (3, 7, 11, 15),
                               (0, 5, 10, 15), (1, 6, 11, 12), (2, 7, 8, 13), (3, 4, 9, 14)):
                w[a] = (w[a] + w[b]) & 0xFFFFFFFF
                w[d] = _rotl(w[d] ^ w[a], 16)
                w[c] = (w[c] + w[d]) & 0xFFFFFFFF
                w[b] = _rotl(w[b] ^ w[c], 12)
                w[a] = (w[a] + w[b]) & 0xFFFFFFFF
                w[d] = _rotl(w[d] ^ w[a], 8)
                w[c] = (w[c] + w[d]) & 0xFFFFFFFF
                w[b] = _rotl(w[b] ^ w[c], 7)
        block = struct.pack("<16I", *((x + y) & 0xFFFFFFFF for x, y in zip(w, s)))
        out += bytes(x ^ y for x, y in zip(data[i:i + 64], block))
    return bytes(out)


def _hmac(key, data):
    return hmac.new(key, data, hashlib.sha256).digest()


def _hkdf(salt, secret, info):
    return _hmac(_hmac(salt, secret), info + b"\x01")


def agree(shared, ours, theirs):
    """The sealing keys and the code, as apikey.rs makes them."""
    transcript = hashlib.sha256(b"tom-os api key\0" + ours + theirs).digest()
    bits = int.from_bytes(hashlib.sha256(b"tom-os api key code\0" + transcript).digest()[:8], "big")
    s = "".join(LETTERS[bits >> (59 - 5 * i) & 31] for i in range(12))
    keys = (_hkdf(transcript, shared, b"tom-os secret api key"), _hkdf(transcript, shared, b"tom-os check api key"))
    return keys, "-".join((s[:4], s[4:8], s[8:]))


def seal(keys, plain):
    nonce = bytes(12)
    out = chacha20(keys[0], 1, nonce, plain)
    return out + _hmac(keys[1], nonce + struct.pack("<I", 0) + out)[:TAG]


def ask(sock, to, message, want, tries=20):
    """Sends until an answer of one of the wanted kinds comes."""
    for _ in range(tries):
        sock.sendto(message, to)
        try:
            while True:
                data, _ = sock.recvfrom(2048)
                if data[:8] == MAGIC and len(data) > 8 and data[8] in want:
                    return data[8], data[9:]
        except socket.timeout:
            pass
    return None, b""


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("address", help="the address tom-os shows after /apikey new")
    ap.add_argument("--port", type=int, default=PORT, help=argparse.SUPPRESS)
    ap.add_argument("--env", metavar="NAME", help="take the key from this environment variable")
    ap.add_argument("--stdin", action="store_true", help="take the key from standard input")
    ap.add_argument("--yes", action="store_true", help=argparse.SUPPRESS)  # tests: the codes are compared there
    a = ap.parse_args()

    if a.env:
        key = os.environ.get(a.env, "")
        if not key:
            sys.exit("the variable %s is not set" % a.env)
    elif a.stdin:
        key = sys.stdin.readline()
    else:
        key = getpass.getpass("the key (it is not shown): ")
    key = key.strip().encode()
    if not (16 <= len(key) <= 512) or any(not 0x21 <= c < 0x7F for c in key):
        sys.exit("that is not a key: one line of letters, digits and signs, 16 to 512 long")

    secret = os.urandom(32)
    ours = x25519(secret, (9).to_bytes(32, "little"))
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.settimeout(0.5)
    to = (a.address, a.port)
    kind, theirs = ask(sock, to, MAGIC + b"\x01" + ours, (2,))
    if kind is None or len(theirs) != 32:
        sys.exit("no answer from %s: is /apikey new waiting there, and is this the address it shows?" % a.address)
    keys, code = agree(x25519(secret, theirs), ours, theirs)
    print("code: %s" % code)
    if not a.yes:
        if input("Does tom-os show the same code? Type yes to send the key: ").strip().lower() != "yes":
            sys.exit("the key was not sent")
    kind, _ = ask(sock, to, MAGIC + b"\x03" + seal(keys, key), (4, 5))
    if kind == 4:
        print("the key is kept there; it ends in ...%s" % key[-4:].decode())
    elif kind == 5:
        sys.exit("tom-os refused it: not a key")
    else:
        sys.exit("no answer: look at the tom-os screen to see whether the key was kept")


if __name__ == "__main__":
    main()
