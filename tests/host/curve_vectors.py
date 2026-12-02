#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Writes curve_vectors.txt: Ed25519 signatures, X25519 results and ChaCha20
made by OpenSSL (3.0 or later), and HMAC-SHA256 and HKDF made by Python, for
the kernel's own code to be compared with.

    python3 tests/host/curve_vectors.py > tests/host/curve_vectors.txt
"""
import hashlib
import hmac
import os
import subprocess
import tempfile

ED_PRIVATE = bytes.fromhex("302e020100300506032b657004220420")
X_PRIVATE = bytes.fromhex("302e020100300506032b656e04220420")
X_PUBLIC = bytes.fromhex("302a300506032b656e032100")


def openssl(*args, data=None):
    return subprocess.run(["openssl", *args], input=data, capture_output=True, check=True).stdout


def public_of(der_private, folder, name="k.der"):
    key = os.path.join(folder, name)
    open(key, "wb").write(der_private)
    return key, openssl("pkey", "-inform", "DER", "-in", key, "-pubout", "-outform", "DER")[-32:]


def main():
    print("# made by tests/host/curve_vectors.py with " + openssl("version").decode().strip())
    L = 2**252 + 27742317777372353535851937790883648493
    print("max_mod_l " + ((2**512 - 1) % L).to_bytes(32, "little").hex())
    with tempfile.TemporaryDirectory() as folder:
        lengths = [0, 1, 2, 31, 32, 33, 63, 64, 65, 111, 112, 127, 128, 129, 200, 255, 256, 1000, 3000, 5, 17, 70]
        for n in lengths:
            seed, message = os.urandom(32), os.urandom(n)
            key, public = public_of(ED_PRIVATE + seed, folder)
            msg = os.path.join(folder, "m")
            open(msg, "wb").write(message)
            sig = openssl("pkeyutl", "-sign", "-inkey", key, "-keyform", "DER", "-rawin", "-in", msg)
            print("ed25519", seed.hex(), public.hex(), message.hex() or "", sig.hex())
        for _ in range(22):
            a, b = os.urandom(32), os.urandom(32)
            key, a_public = public_of(X_PRIVATE + a, folder)
            _, b_public = public_of(X_PRIVATE + b, folder, "b.der")
            peer = os.path.join(folder, "p.der")
            open(peer, "wb").write(X_PUBLIC + b_public)
            shared = openssl("pkeyutl", "-derive", "-inkey", key, "-keyform", "DER", "-peerkey", peer, "-peerform", "DER")
            print("x25519", a.hex(), a_public.hex(), b_public.hex(), shared.hex())
        for n, counter in [(0, 1), (1, 0), (63, 1), (64, 1), (65, 7), (200, 1), (1024, 2), (1500, 5)]:  # (not past 2^32 blocks: OpenSSL carries, RFC 8439 does not)
            key, nonce, plain = os.urandom(32), os.urandom(12), os.urandom(n)
            iv = counter.to_bytes(4, "little") + nonce
            out = openssl("enc", "-chacha20", "-K", key.hex(), "-iv", iv.hex(), data=plain) if n else b""
            print("chacha20", key.hex(), counter, nonce.hex(), plain.hex(), out.hex())
    for key_len, n in [(0, 0), (16, 3), (32, 64), (64, 100), (65, 5), (200, 1000)]:
        key, message = os.urandom(key_len), os.urandom(n)
        print("hmac", key.hex(), message.hex(), hmac.new(key, message, hashlib.sha256).hexdigest())
    for salt_len, n, info_len in [(0, 32, 0), (16, 32, 10), (32, 22, 40), (80, 5, 3)]:
        salt, secret, info = os.urandom(salt_len), os.urandom(n), os.urandom(info_len)
        prk = hmac.new(salt, secret, hashlib.sha256).digest()
        okm = hmac.new(prk, info + b"\x01", hashlib.sha256).hexdigest()
        print("hkdf", salt.hex(), secret.hex(), info.hex(), okm)


main()
