# SPDX-License-Identifier: GPL-2.0-only
"""The other side of rust/src/pass.rs, in plain Python (slow, but enough for
tests): X25519, ChaCha20, HMAC-SHA256, and the messages."""
import hashlib
import hmac
import os
import struct

PORT, PIECE, TAG = 7843, 1024, 16
MAGIC = b"TOMPASS2"
ASK_LEN = 320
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


def public(secret):
    return x25519(secret, (9).to_bytes(32, "little"))


def keypair():
    s = os.urandom(32)
    return s, public(s)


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


class Keys:
    def __init__(self, shared, salt, what):
        self.secret = _hkdf(salt, shared, b"tom-os secret " + what)
        self.check = _hkdf(salt, shared, b"tom-os check " + what)

    def seal(self, nonce, plain):
        out = chacha20(self.secret, 1, nonce, plain)
        return out + _hmac(self.check, nonce + struct.pack("<I", 0) + out)[:TAG]

    def open(self, nonce, sealed):
        body, tag = sealed[:-TAG], sealed[-TAG:]
        if len(sealed) < TAG or not hmac.compare_digest(_hmac(self.check, nonce + struct.pack("<I", 0) + body)[:TAG], tag):
            return None
        return chacha20(self.secret, 1, nonce, body)


def code(digest):
    bits = int.from_bytes(digest[:8], "big")
    s = "".join(LETTERS[bits >> (59 - 5 * i) & 31] for i in range(12))
    return "-".join((s[:4], s[4:8], s[8:]))


class Agreed:
    def __init__(self, shared, n, ask_key, session, offer_key):
        self.transcript = hashlib.sha256(b"tom-os pass\0" + n + ask_key + session + offer_key).digest()
        self.offer = Keys(shared, self.transcript, b"offer")
        self.pieces = Keys(shared, self.transcript, b"pieces")

    @staticmethod
    def nonce(at):
        return struct.pack("<I", at) + bytes(7) + b"P"

    def seal_offer(self, size, digest, name, author):
        return self.offer.seal(bytes(12), struct.pack("<I", size) + digest + bytes([len(name)]) + name + bytes([len(author)]) + author)

    def open_offer(self, sealed):
        """(size, digest, name, author), or None."""
        o = self.offer.open(bytes(12), sealed)
        if o is None:
            return None
        size, digest = struct.unpack("<I", o[:4])[0], o[4:36]
        name = o[37:37 + o[36]]
        author = o[38 + len(name):]
        return size, digest, name, author

    def seal_piece(self, at, piece):
        return self.pieces.seal(self.nonce(at), piece)

    def open_piece(self, at, sealed):
        return self.pieces.open(self.nonce(at), sealed)

    def code(self, digest):
        return code(hashlib.sha256(b"tom-os code\0" + digest + self.transcript).digest())


def ask(n, key):
    return (MAGIC + b"A" + n + key).ljust(ASK_LEN, b"\0")


def offer(n, session, key, sealed):
    return MAGIC + b"O" + n + session + key + sealed


def get(session, at):
    return MAGIC + b"G" + session + struct.pack("<I", at)


def piece(session, at, sealed):
    return MAGIC + b"P" + session + struct.pack("<I", at) + sealed


def parse(p):
    """(kind, fields...) of a message, roughly checked, or None."""
    if not p or p[:8] != MAGIC or len(p) < 17:
        return None
    kind, n = p[8:9], p[9:17]
    if kind == b"A" and len(p) == ASK_LEN:
        return b"A", n, p[17:49]
    if kind == b"O" and len(p) > 57:
        return b"O", n, p[17:25], p[25:57], p[57:]
    if kind == b"G" and len(p) == 21:
        return b"G", n, struct.unpack("<I", p[17:21])[0]
    if kind == b"P" and len(p) > 21:
        return b"P", n, struct.unpack("<I", p[17:21])[0], p[21:]
    return None
