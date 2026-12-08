# SPDX-License-Identifier: GPL-2.0-only
"""qcom.rs let_through, from the Mac: a stream reaches memory untranslated."""
import time
import adsp

GATE = 0x1500_0000


def entry(stream):
    p = adsp.phone()
    n = p.read32(GATE + 0x20) & 0xFF
    sm = p.words(GATE + 0x800, n)
    for i, e in enumerate(sm):
        if e >> 31 and (e ^ stream) & ~(e >> 16) & 0x7FFF == 0:
            return i, p.read32(GATE + 0xC00 + 4 * i)
    return None


def let_through(stream, mask=0):
    p = adsp.phone()
    if entry(stream):
        return "already", entry(stream)
    id0, id1 = p.read32(GATE + 0x20), p.read32(GATE + 0x24)
    groups, banks = id0 & 0xFF, min(id1 & 0xFF, 128)
    shift = 16 if id1 >> 31 else 12
    pages = 1 << ((id1 >> 28 & 7) + 1)
    sm = p.words(GATE + 0x800, groups)
    s2cr = p.words(GATE + 0xC00, groups)
    free, used = None, 0
    for i in range(groups):
        if sm[i] >> 31 == 0:
            free = i if free is None else free
        elif s2cr[i] >> 16 & 3 == 0:
            used |= 1 << (s2cr[i] & 0x7F)
    bank = next(b for b in list(range(7, banks)) + list(range(min(7, banks))) if not used >> b & 1)
    t = GATE + ((pages + bank) << shift)
    p.write32(t, 0)
    p.write32(GATE + (1 << shift) + 0x800 + 4 * bank, 1)
    p.write32(GATE + (1 << shift) + 4 * bank, 0x1F000)
    for r in (0x30, 0x10, 0x20, 0x24, 0x28, 0x2C, 0x38, 0x3C):
        p.write32(t + r, 0)
    p.write32(t + 0x618, 0)
    p.write32(t + 0x7F0, 0)
    time.sleep(0.01)
    p.write32(t + 0x58, 0xFFFFFFFF)
    p.write32(t, 0xE0)
    p.write32(GATE + 0xC00 + 4 * free, bank)
    p.write32(GATE + 0x800 + 4 * free, 1 << 31 | mask << 16 | stream)
    return "set", free, bank
