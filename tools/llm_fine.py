#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Makes the file of finer experts that tom-os reads on the phone
(rust/src/arch/aarch64/llm.rs, `finer`): the most used routed experts of
the model once more, in more bits, taken from another GGUF of the same
model (for example ggml-org's Q4_K, whose experts are all Q4_K).

  llm_fine.py LIST OUT PART.gguf [PART.gguf ...]

LIST: lines of "layer expert [anything]", most used first (what
`LLM_USES=file llm_run ... chat` writes). All experts must be of one type.
OUT gets "TOMFINE1", then the experts in LIST's order.

tools/llm_fine_2000.txt is the list the phone uses: the 2000 most used
experts while four different apps were written (a breakout, a calculator
and two others)."""
import struct
import sys

SIZES = {0: 1, 1: 1, 2: 2, 3: 2, 4: 4, 5: 4, 6: 4, 7: 1, 10: 8, 11: 8, 12: 8}
BLOCK = 4096


def tensors(path):
    """name -> (type, dims, offset in the file) of a GGUF's tensors."""
    f = open(path, "rb")
    d = f.read(64 << 20)
    at = [4]

    def take(fmt, n):
        v = struct.unpack_from(fmt, d, at[0])[0]
        at[0] += n
        return v

    def text():
        n = take("<Q", 8)
        v = d[at[0]:at[0] + n]
        at[0] += n
        return v

    def value(t):
        if t == 8:
            return text()
        if t == 9:
            et, n = take("<I", 4), take("<Q", 8)
            if et == 8:
                for _ in range(n):
                    text()
            else:
                at[0] += SIZES[et] * n
            return None
        v = d[at[0]:at[0] + SIZES[t]]
        at[0] += SIZES[t]
        return v

    take("<I", 4)
    count, keys = take("<Q", 8), take("<Q", 8)
    align = 32
    for _ in range(keys):
        k = text()
        v = value(take("<I", 4))
        if k == b"general.alignment":
            align = struct.unpack("<I", v)[0]
    found = {}
    for _ in range(count):
        name = text().decode()
        dims = [take("<Q", 8) for _ in range(take("<I", 4))]
        kind, off = take("<I", 4), take("<Q", 8)
        found[name] = (kind, dims, off)
    start = (at[0] + align - 1) // align * align
    return {n: (k, dm, start + off, path) for n, (k, dm, off) in found.items()}


def main():
    wanted = [tuple(int(v) for v in line.split()[:2]) for line in open(sys.argv[1]) if line.strip()]
    out = sys.argv[2]
    all_t = {}
    for part in sys.argv[3:]:
        all_t.update(tensors(part))
    files = {}
    kind, sizes, rows = None, None, []
    for layer, expert in wanted:
        three = []
        for name in ("gate", "up", "down"):
            k, dims, off, path = all_t[f"blk.{layer}.ffn_{name}_exps.weight"]
            # bytes of the tensor: to the next one in its file
            later = [o for (_, _, o, p) in all_t.values() if p == path and o > off]
            end = min(later) if later else None
            three.append((k, dims[2], off, end, path))
        rows.append((layer, expert, three))
    with open(out, "wb") as o:
        o.write(b"\0" * BLOCK)
        names = b"".join(struct.pack("<HH", l, e) for l, e, _ in rows)
        o.write(names + b"\0" * (-len(names) % BLOCK))
        for layer, expert, three in rows:
            piece = b""
            got = []
            for k, n, off, end, path in three:
                f = files.setdefault(path, open(path, "rb"))
                if end is None:
                    f.seek(0, 2)
                    end = f.tell()
                # (the last tensor of a file may have padding after it: none of the experts is)
                each = (end - off) // n
                f.seek(off + expert * each)
                piece += f.read(each)
                got.append(each)
                assert kind in (None, k), "the experts are of several types"
                kind = k
            assert sizes in (None, got), "the experts are of several sizes"
            sizes = got
            o.write(piece + b"\0" * (-len(piece) % BLOCK))
        o.seek(0)
        o.write(b"TOMFINE1" + struct.pack("<5I", kind, len(rows), *sizes))
    print(f"{len(rows)} experts of type {kind}, {sizes} bytes each part, written to {out}")


if __name__ == "__main__":
    main()
