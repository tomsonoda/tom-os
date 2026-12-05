# SPDX-License-Identifier: GPL-2.0-only
"""The other side of rust/src/pass.rs, in plain Python (slow, but enough for
tests): ML-KEM-768, X25519, ChaCha20, HMAC-SHA256, and the messages.

    python3 tests/pass_crypto.py   checks ML-KEM against OpenSSL's vectors"""
import hashlib
import hmac
import os
import struct

PORT, PIECE, TAG = 7843, 1024, 16
MAGIC = b"TOMPASS3"
ASK_LEN = 1400
KEM_PUBLIC, KEM_CIPHERTEXT = 1184, 1088
ASK_KEY, OFFER_KEY = KEM_PUBLIC + 32, KEM_CIPHERTEXT + 32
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


# ------------------------------------------------- ML-KEM-768 (FIPS 203)

Q, KK = 3329, 3
ZETAS = [pow(17, int(f"{i:07b}"[::-1], 2), Q) for i in range(128)]


def _ntt(f):
    f, i, n = list(f), 1, 128
    while n >= 2:
        for start in range(0, 256, 2 * n):
            z, i = ZETAS[i], i + 1
            for j in range(start, start + n):
                t = z * f[j + n] % Q
                f[j + n], f[j] = (f[j] - t) % Q, (f[j] + t) % Q
        n //= 2
    return f


def _ntt_inverse(f):
    f, i, n = list(f), 127, 2
    while n <= 128:
        for start in range(0, 256, 2 * n):
            z, i = ZETAS[i], i - 1
            for j in range(start, start + n):
                t = f[j]
                f[j], f[j + n] = (t + f[j + n]) % Q, z * (f[j + n] - t) % Q
        n *= 2
    return [x * 3303 % Q for x in f]


def _mul(a, b):
    out = []
    for i in range(64):
        for k, z in ((4 * i, ZETAS[64 + i]), (4 * i + 2, Q - ZETAS[64 + i])):
            a0, a1, b0, b1 = a[k], a[k + 1], b[k], b[k + 1]
            out += [(a0 * b0 + a1 * b1 * z) % Q, (a0 * b1 + a1 * b0) % Q]
    return out


def _add(a, b):
    return [(x + y) % Q for x, y in zip(a, b)]


def _encode(f, d):
    n = sum(x << (d * i) for i, x in enumerate(f))
    return n.to_bytes(32 * d, "little")


def _decode(b, d):
    n = int.from_bytes(b, "little")
    return [(n >> (d * i)) & ((1 << d) - 1) for i in range(256)]


def _compress(f, d):
    return [((x << d) + Q // 2) // Q % (1 << d) for x in f]


def _decompress(f, d):
    return [(x * Q + (1 << (d - 1))) >> d for x in f]


def _sample_ntt(seed):
    x = hashlib.shake_128(seed).digest(840 * 3)
    out, i = [], 0
    while len(out) < 256:
        d1 = x[i] | (x[i + 1] & 15) << 8
        d2 = x[i + 1] >> 4 | x[i + 2] << 4
        i += 3
        out += [d for d in (d1, d2) if d < Q][:256 - len(out)]
    return out


def _cbd(b):
    bits = int.from_bytes(b, "little")
    return [(sum(bits >> (4 * i + j) & 1 for j in range(2)) - sum(bits >> (4 * i + 2 + j) & 1 for j in range(2))) % Q
            for i in range(256)]


def _prf(s, n):
    return _cbd(hashlib.shake_256(s + bytes([n])).digest(128))


def _matrix(rho):
    return [[_sample_ntt(rho + bytes([j, i])) for j in range(KK)] for i in range(KK)]


def _pke_keys(d):
    g = hashlib.sha3_512(d + bytes([KK])).digest()
    rho, sigma = g[:32], g[32:]
    a = _matrix(rho)
    s = [_ntt(_prf(sigma, i)) for i in range(KK)]
    e = [_ntt(_prf(sigma, KK + i)) for i in range(KK)]
    t = [e[i] for i in range(KK)]
    for i in range(KK):
        for j in range(KK):
            t[i] = _add(t[i], _mul(a[i][j], s[j]))
    return b"".join(_encode(x, 12) for x in t) + rho, b"".join(_encode(x, 12) for x in s)


def _pke_encrypt(ek, m, r):
    t = [_decode(ek[384 * i:384 * (i + 1)], 12) for i in range(KK)]
    a = _matrix(ek[-32:])
    y = [_ntt(_prf(r, i)) for i in range(KK)]
    e1 = [_prf(r, KK + i) for i in range(KK)]
    e2 = _prf(r, 2 * KK)
    u = []
    for i in range(KK):
        acc = [0] * 256
        for j in range(KK):
            acc = _add(acc, _mul(a[j][i], y[j]))
        u.append(_add(_ntt_inverse(acc), e1[i]))
    acc = [0] * 256
    for i in range(KK):
        acc = _add(acc, _mul(t[i], y[i]))
    v = _add(_add(_ntt_inverse(acc), e2), _decompress(_decode(m, 1), 1))
    return b"".join(_encode(_compress(x, 10), 10) for x in u) + _encode(_compress(v, 4), 4)


def _pke_decrypt(dk, c):
    u = [_decompress(_decode(c[320 * i:320 * (i + 1)], 10), 10) for i in range(KK)]
    v = _decompress(_decode(c[320 * KK:], 4), 4)
    s = [_decode(dk[384 * i:384 * (i + 1)], 12) for i in range(KK)]
    acc = [0] * 256
    for i in range(KK):
        acc = _add(acc, _mul(s[i], _ntt(u[i])))
    w = [(x - y) % Q for x, y in zip(v, _ntt_inverse(acc))]
    return _encode(_compress(w, 1), 1)


def kem_keys(seed):
    """(public, secret) from 64 bytes: d, then z."""
    ek, dk = _pke_keys(seed[:32])
    return ek, dk + ek + hashlib.sha3_256(ek).digest() + seed[32:]


def kem_encapsulate(ek, m):
    """(ciphertext, shared) with 32 random bytes m."""
    g = hashlib.sha3_512(m + hashlib.sha3_256(ek).digest()).digest()
    return _pke_encrypt(ek, m, g[32:]), g[:32]


def kem_decapsulate(dk, c):
    pke, ek, h, z = dk[:384 * KK], dk[384 * KK:768 * KK + 32], dk[768 * KK + 32:768 * KK + 64], dk[768 * KK + 64:]
    m = _pke_decrypt(pke, c)
    g = hashlib.sha3_512(m + h).digest()
    if _pke_encrypt(ek, m, g[32:]) == c:
        return g[:32]
    return hashlib.shake_256(z + c).digest(32)


# ------------------------------------------------------------------------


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


def _combine(kem, x):
    return hashlib.sha256(b"tom-os pass 3\0" + kem + x).digest()


class Asking:
    """The asker's side of one question."""

    def __init__(self):
        r = os.urandom(96)
        public, self.kem = kem_keys(r[:64])
        self.x = r[64:]
        self.key = public + globals()["public"](self.x)

    def agree(self, n, session, offer_key):
        shared = kem_decapsulate(self.kem, offer_key[:KEM_CIPHERTEXT])
        return Agreed(_combine(shared, x25519(self.x, offer_key[KEM_CIPHERTEXT:])), n, self.key, session, offer_key)


def answer(ask_key, n, session, x_secret):
    """The giver's side: (what to answer with, Agreed)."""
    ct, shared = kem_encapsulate(ask_key[:KEM_PUBLIC], os.urandom(32))
    offer_key = ct + public(x_secret)
    return offer_key, Agreed(_combine(shared, x25519(x_secret, ask_key[KEM_PUBLIC:])), n, ask_key, session, offer_key)


class Agreed:
    def __init__(self, shared, n, ask_key, session, offer_key):
        self.transcript = hashlib.sha256(b"tom-os pass 3\0" + n + ask_key + session + offer_key).digest()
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
        return b"A", n, p[17:17 + ASK_KEY]
    if kind == b"O" and len(p) > 25 + OFFER_KEY:
        return b"O", n, p[17:25], p[25:25 + OFFER_KEY], p[25 + OFFER_KEY:]
    if kind == b"G" and len(p) == 21:
        return b"G", n, struct.unpack("<I", p[17:21])[0]
    if kind == b"P" and len(p) > 21:
        return b"P", n, struct.unpack("<I", p[17:21])[0], p[21:]
    return None


if __name__ == "__main__":
    vectors = os.path.join(os.path.dirname(os.path.abspath(__file__)), "host", "mlkem_vectors.txt")
    for line in open(vectors):
        if line.startswith("#"):
            continue
        seed, ek, dk, c, k = (bytes.fromhex(f) for f in line.split())
        assert kem_keys(seed) == (ek, dk)
        assert kem_decapsulate(dk, c) == k
        assert kem_decapsulate(dk, c[:-1] + bytes([c[-1] ^ 1])) != k
        c2, k2 = kem_encapsulate(ek, os.urandom(32))
        assert kem_decapsulate(dk, c2) == k2
    asker = Asking()
    offer_key, g = answer(asker.key, bytes(8), bytes(8), os.urandom(32))
    assert asker.agree(bytes(8), bytes(8), offer_key).code(bytes(32)) == g.code(bytes(32))
    print("ML-KEM-768 agrees with OpenSSL; both sides agree")
