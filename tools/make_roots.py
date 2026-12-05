#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Writes rust/src/roots.rs, the root certificates tom-os trusts for TLS,
from PEM files:

    python3 tools/make_roots.py <root.pem>... > rust/src/roots.rs

Only RSA roots are accepted (see rust/src/x509.rs). On a Mac the roots can
be taken from the system's own list, for example:

    security find-certificate -c "GTS Root R1" -p \\
        /System/Library/Keychains/SystemRootCertificates.keychain > r1.pem

Compare the SHA-256 fingerprints this prints with the CA's published ones.
"""
import base64
import hashlib
import sys


def read(p):
    """(tag, body, whole, rest) of the DER element at the start of p."""
    tag, first = p[0], p[1]
    if first < 0x80:
        n, head = first, 2
    else:
        count = first & 0x7F
        n, head = int.from_bytes(p[2:2 + count], "big"), 2 + count
    return tag, p[head:head + n], p[:head + n], p[head + n:]


def root(pem):
    b64 = "".join(l for l in pem.splitlines() if l and not l.startswith("-----"))
    der = base64.b64decode(b64)
    _, cert, _, _ = read(der)
    _, tbs, _, _ = read(cert)
    p = tbs
    if p[0] == 0xA0:
        p = read(p)[3]
    p = read(p)[3]  # serial
    p = read(p)[3]  # signature algorithm
    p = read(p)[3]  # issuer
    p = read(p)[3]  # validity
    _, _, subject, p = read(p)
    _, spki, _, _ = read(p)
    _, alg, _, rest = read(spki)
    if read(alg)[1] != bytes.fromhex("2a864886f70d010101"):
        sys.exit("not an RSA key")
    _, bits, _, _ = read(rest)
    _, key, _, _ = read(bits[1:])
    _, n, _, rest = read(key)
    _, e, _, _ = read(rest)
    return der, subject, n.lstrip(b"\0"), int.from_bytes(e, "big")


def rust_bytes(b, indent):
    lines = []
    for i in range(0, len(b), 16):
        lines.append(indent + " ".join("0x%02x," % c for c in b[i:i + 16]))
    return "\n".join(lines)


def main():
    out = ["// SPDX-License-Identifier: GPL-2.0-only",
           "//! The root certificates trusted for TLS (written by tools/make_roots.py).",
           "",
           "use crate::x509::Anchor;",
           "",
           "pub const ANCHORS: &[Anchor] = &["]
    for path in sys.argv[1:]:
        der, subject, n, e = root(open(path).read())
        fingerprint = hashlib.sha256(der).hexdigest()
        print("%s: %d bits, SHA-256 %s" % (path, len(n) * 8, fingerprint), file=sys.stderr)
        out.append("    // SHA-256 of the certificate: %s" % fingerprint)
        out.append("    Anchor {")
        out.append("        subject: &[")
        out.append(rust_bytes(subject, "            "))
        out.append("        ],")
        out.append("        n: &[")
        out.append(rust_bytes(n, "            "))
        out.append("        ],")
        out.append("        e: %d," % e)
        out.append("    },")
    out.append("];")
    print("\n".join(out))


if __name__ == "__main__":
    main()
