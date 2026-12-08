# SPDX-License-Identifier: GPL-2.0-only
"""ADSP (audio DSP) of the Nothing Phone (3a), from the Mac over the cable,
with a phone booted from `make phone-debug`.

    python3 adsp.py info      what is there (SMEM partition, SMP2P, GLINK)
    python3 adsp.py start     loads adsp_dtb + adsp and starts them
    python3 adsp.py stop

Values from the phone's DT (vendor_boot dt #12, volcano) and Linux
qcom_q6v5_pas.c (milos-adsp-pas = sm8550_adsp_resource)."""
import os
import struct
import sys
import time

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))
import phone_debug  # noqa: E402

# Firmware and state stay out of git, in build/audio-bringup/.
WORK = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../build/audio-bringup")
FW = os.path.join(WORK, "firmware") + "/"

PAS, DTB_PAS = 1, 0x24
MEM, MEM_SIZE = 0x9930_0000, 0x280_0000
DTB_MEM, DTB_SIZE = 0x9928_0000, 0x8_0000
HOST = 2          # SMEM host / GLINK remote pid
CLIENT = 3        # IPCC client (LPASS)
SMP2P_IN, SMP2P_OUT = 443, 429
GLINK_DESC, GLINK_TX, GLINK_RX = 478, 479, 480
CRASH = 423

SM, SM_SIZE = 0x81D0_0000, 0x20_0000
LOCK = 0x1F4_3000
IPCC = 0x40_5000
QMP = 0xC30_0000
CMD_DB = 0x81C6_0000

p = None


def phone():
    global p
    if p is None:
        p = phone_debug.Phone()
    return p


def scm(svc, cmd, arginfo, *a):
    r = phone().call(0x4200_0000 | svc << 8 | cmd, arginfo, *a)
    return tuple(v - (1 << 64) if v >> 63 else v for v in r)


def kick(client, signal):
    phone().write32(IPCC + 0xC, client << 16 | signal)


def until(f, ms=1000):
    end = time.time() + ms / 1000
    while time.time() < end:
        if f():
            return True
        time.sleep(0.005)
    return False

# ------------------------------------------------------------------ SMEM


def partitions():
    t = phone().read(SM + SM_SIZE - 4096, 16)
    assert t[:4] == b"$TOC", t[:4]
    n = struct.unpack_from("<I", t, 8)[0]
    b = phone().read(SM + SM_SIZE - 4096 + 32, 48 * n)
    out = []
    for i in range(n):
        off, size, fl, h0, h1, cl = struct.unpack_from("<IIIHHI", b, 48 * i)
        out.append((h0, h1, off, size, cl))
    return out


def part(h):
    for h0, h1, off, size, cl in partitions():
        if {h0, h1} == {0, h} or (h is None and h0 == h1 == 0xFFFE):
            return SM + off, size, cl
    return None


def items(h=HOST):
    x = part(h)
    if x is None:
        return {}
    base, size, cl = x
    magic, h0, h1, sz, fu, fc = struct.unpack("<4sHHIII", phone().read(base, 20))
    assert magic == b"$PRT", magic
    out = {}
    a = base + 32
    while a < base + fu:
        can, item, s, pd, ph, _ = struct.unpack("<HHIHHI", phone().read(a, 16))
        if can != 0xA5A5:
            break
        out[item] = (a + 16 + ph, s - pd)
        a += 16 + ph + s
    al = lambda x: (x + cl - 1) // cl * cl if cl else x  # noqa: E731
    a = base + sz - al(16)
    n = 0
    while cl and a >= base + fc and n < 400:
        can, item, s, pd, ph, _ = struct.unpack("<HHIHHI", phone().read(a, 16))
        if can != 0xA5A5:
            break
        out[item] = (a - s, s - pd)
        a -= s + al(16)
        n += 1
    return out


def lock():
    for _ in range(100):
        phone().write32(LOCK, 1)
        if phone().read32(LOCK) == 1:
            return
        time.sleep(0.01)
    raise RuntimeError("smem lock")


def alloc(item, size, h=HOST):
    i = items(h)
    if item in i:
        return i[item][0]
    base, _, _ = part(h)
    lock()
    try:
        fu, fc = phone().words(base + 12, 2)
        s = (size + 7) // 8 * 8
        assert fu + 16 + s <= fc
        phone().write(base + fu, struct.pack("<HHIHHI", 0xA5A5, item, s, s - size, 0, 0))
        phone().write(base + fu + 16, bytes(s))
        phone().write32(base + 12, fu + 16 + s)
        return base + fu + 16
    finally:
        phone().write32(LOCK, 0)


def global_item(n, length=200):
    """An item in the partition for everybody (crash texts etc.)."""
    i = items(None)
    if n not in i:
        return None
    at, l = i[n]
    return phone().read(at, (min(l, length) + 3) // 4 * 4)[:min(l, length)]


def crash():
    t = global_item(CRASH)
    return t and t.split(b"\0")[0].decode(errors="replace")

# --------------------------------------------------------- power (cmd-db)


def cmd_db():
    """{name: (address, aux bytes)} of the power controller's list."""
    d = phone().read(CMD_DB, 0x4000)
    assert d[4:8] == bytes([0xDB, 0x30, 0x03, 0x0C])
    out = {}
    for g in range(8):
        h = 8 + 16 * g
        slv, hdr_off, data_off, cnt = struct.unpack_from("<HHHH", d, h)
        if slv == 0:
            break
        for i in range(cnt):
            e = 144 + hdr_off + 24 * i
            name = d[e:e + 8].split(b"\0")[0].decode(errors="replace")
            prio0, prio1, addr, aux_len, off = struct.unpack_from("<IIIHH", d, e + 8)
            aux_at = 144 + data_off + off
            out[name] = (addr, d[aux_at:aux_at + aux_len])
    return out


def max_level(aux):
    """The highest level index of an ARC resource (aux: u16 levels, 0 ends)."""
    lv = [struct.unpack_from("<H", aux, i)[0] for i in range(0, len(aux) - 1, 2)]
    while lv and lv[-1] == 0:
        lv.pop()
    return len(lv) - 1, lv


def qmp_send(text):
    P = phone()
    w = P.words(QMP, 16)
    assert w[0] == 0x4D41494C and w[1] == 1
    UP = 0xFFFF
    if not (w[12] == UP and w[11] == UP):
        P.write32(QMP + 0x10, w[3]); P.write32(QMP + 0x24, UP); kick(0, 0)
        assert until(lambda: P.read32(QMP + 0x28) == UP), "qmp link"
        P.write32(QMP + 0x2C, UP); kick(0, 0)
        assert until(lambda: P.read32(QMP + 0x14) == UP), "qmp channel"
        P.write32(QMP + 0x18, UP); kick(0, 0)
        assert until(lambda: P.read32(QMP + 0x30) == UP), "qmp ack"
    off = P.read32(QMP + 0x38)
    m = text.encode().ljust(64, b"\0")
    assert P.read32(QMP + off) == 0, "qmp busy"
    P.write(QMP + off + 4, m)
    P.write32(QMP + off, 64)
    kick(0, 0)
    return until(lambda: P.read32(QMP + off) == 0)

# ------------------------------------------------------------------ load


def load_mdt(name, pas, mem, size, scratch):
    P = phone()
    mdt = open(FW + name + ".mdt", "rb").read()
    assert len(mdt) <= 0x4000
    P.flush(scratch, 0x4000)
    P.zero(scratch, 0x4000)
    P.write(scratch, mdt)
    r = scm(2, 1, 0x82, pas, scratch)
    print(name, "init_image", r, flush=True)
    if r[0] or r[1]:
        raise RuntimeError("init_image refused")
    r = scm(2, 2, 3, pas, mem, size)
    print(name, "mem_setup", r, flush=True)
    if r[0] or r[1]:
        raise RuntimeError("mem_setup refused")
    phoff, = struct.unpack_from("<I", mdt, 28)
    phnum, = struct.unpack_from("<H", mdt, 44)
    P.flush(mem, size)
    # relocatable: the lowest loadable address goes to `mem`
    segs = [struct.unpack_from("<8I", mdt, phoff + 32 * i) for i in range(phnum)]
    load = [s for s in segs if s[0] == 1 and (s[6] >> 24 & 7) != 2 and s[5]]
    lowest = min(s[3] for s in load)
    t = time.time()
    for i, (ty, off, va, pa, fs, ms, fl, al) in enumerate(segs):
        if ty != 1 or (fl >> 24 & 7) == 2 or not ms:
            continue
        to = mem + pa - lowest
        assert to + ms <= mem + size, (name, i, hex(pa))
        d = b""
        if fs:
            d = open(FW + "%s.b%02d" % (name, i), "rb").read()
            assert len(d) == fs, (name, i, len(d), fs)
            P.write(to, d[: fs // 8 * 8], 8 if fs >= 8 else 4)
            if fs % 8:
                P.write(to + fs // 8 * 8, d[fs // 8 * 8:].ljust(8, b"\0"), 8)
        e = to + (fs + 7) // 8 * 8
        if to + ms > e:
            P.zero(e, (to + ms - e + 7) // 8 * 8)
        print("  segment %d -> %#x  %d/%d bytes" % (i, to, fs, ms), flush=True)
    print("  loaded in %.1f s" % (time.time() - t), flush=True)


def start():
    P = phone()
    db = cmd_db()
    for name in ("lcx.lvl", "lmx.lvl"):
        addr, aux = db[name]
        top, levels = max_level(aux)
        ok = P.power(addr, top)
        print("vote", name, hex(addr), "level", top, levels, ok)
    for name in ("cx.lvl", "mx.lvl"):
        addr, aux = db[name]
        top, _ = max_level(aux)
        print("vote", name, P.power(addr, top))
    if "xo.lvl" in db:
        print("vote xo.lvl", P.power(db["xo.lvl"][0], 3))
    if "CE0" in db:
        print("bus CE0", P.power(db["CE0"][0], 0x7FFF_FFFF))
    print("qmp load_state adsp on:", qmp_send("{class: image, res: load_state, name: adsp, val: on}"))
    i = items()
    if GLINK_DESC in i:
        # it has run before: stop it, and forget what was said
        print("stop", scm(2, 6, 1, PAS))
        time.sleep(0.3)
        P.write(i[GLINK_DESC][0], bytes(32))
    s = P.scratch()
    assert s, "no scratch memory"
    load_mdt("adsp_dtb", DTB_PAS, DTB_MEM, DTB_SIZE, s)
    load_mdt("adsp", PAS, MEM, MEM_SIZE, s)
    for pas in (DTB_PAS, PAS):
        r = scm(2, 5, 1, pas)
        print("auth_and_reset", hex(pas), r, flush=True)
    for k in range(40):
        time.sleep(0.25)
        i = items()
        if SMP2P_IN in i and GLINK_DESC in i:
            break
    i = items()
    print("items with host 2:", sorted(i))
    print("crash:", crash())


def info():
    for e in partitions():
        print("partition hosts", e[:2], hex(e[2]), hex(e[3]), e[4])
    i = items()
    print("host 2 items:", {k: (hex(v[0]), v[1]) for k, v in i.items()})
    if SMP2P_IN in i:
        d = phone().read(i[SMP2P_IN][0], 340)
        m, vf, l, r, tv, vv, fl = struct.unpack_from("<IIHHHHI", d)
        ent = {d[20 + 20 * k:36 + 20 * k].split(b"\0")[0].decode(): hex(struct.unpack_from("<I", d, 36 + 20 * k)[0]) for k in range(vv)}
        print("smp2p in:", hex(m), hex(vf), "flags", fl, ent)
    print("crash:", crash())


if __name__ == "__main__":
    what = sys.argv[1] if len(sys.argv) > 1 else "info"
    if what == "start":
        start()
    elif what == "stop":
        print(scm(2, 6, 1, PAS))
    elif what == "db":
        for n, (a, aux) in sorted(cmd_db().items()):
            print("%-10s %#x %s" % (n, a, aux.hex()))
    else:
        info()
