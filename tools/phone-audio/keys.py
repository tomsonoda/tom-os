# SPDX-License-Identifier: GPL-2.0-only
"""The phone's volume buttons, read over SPMI's observer channels.
Volume down: PMK8550 (sid 0) PON RESIN, 0x1310 bit 6 (gen3, pm8941-pwrkey.c PON_GEN3_RESIN_N_SET). Volume up: PMXR2230
(sid 1) GPIO6, block 0x8D, active low (DT gpio_key / key_vol_up_default)."""
import time
import adsp

CORE, OBS = 0xC40_0000, 0xC44_0000


def apid(sid, block):
    p = adsp.phone()
    n = p.read32(CORE + 4) & 0x7FF
    for i in range(n):
        e = p.read32(CORE + 0x2000 + 4 * i)
        if e and e >> 8 & 0xFFF == (sid << 8 | block):
            return i
    return None


def read(sid, reg, _cache={}):
    p = adsp.phone()
    k = (sid, reg >> 8)
    if k not in _cache:
        _cache[k] = apid(*k)
    c = OBS + 0x20 * _cache[k]
    p.write32(c, 1 << 27 | (reg & 0xFF) << 4)       # EXT_READL, one byte
    for _ in range(100):
        s = p.read32(c + 8)
        if s:
            break
    return p.read32(c + 0x18) & 0xFF if s == 1 else None


def buttons():
    down = read(0, 0x1310)
    up = read(1, 0x8D08)
    return {"down": None if down is None else bool(down & 0x40), "up": None if up is None else not (up & 1),
            "raw": (down, up)}


if __name__ == "__main__":
    import sys
    t = float(sys.argv[1]) if len(sys.argv) > 1 else 0
    last = None
    end = time.time() + t
    while True:
        b = buttons()
        if b != last:
            print(time.strftime("%H:%M:%S"), b, flush=True)
            last = b
        if time.time() > end:
            break
        time.sleep(0.05)
