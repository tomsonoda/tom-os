# SPDX-License-Identifier: GPL-2.0-only
"""Starts the ADSP's audio PD the way Linux fastrpc_init_create_static_process
does: a remote heap hyp-assigned to the DSP's VMIDs, then INIT_CREATE_STATIC
over the "fastrpcglink-apps-dsp" GLINK channel."""
import struct, sys, time
import adsp, smmu
from glink import Glink

HEAP, HEAP_SIZE = 0x8AC0_0000, 0xC0_0000      # in the (idle) modem region
VMIDS = (0x16, 0x25)                           # qcom,adsp-remoteheap-vmid
SID, STREAMS = 3, (0x1003, 0x1063)             # compute cb10
PAGE = 4096
PID = 1234


def assign(s):
    """qcom_scm_assign_mem: HLOS(3) -> VMIDS, RWX."""
    mem = struct.pack("<QQ", HEAP, HEAP_SIZE)
    src = struct.pack("<I", 3)
    dst = b"".join(struct.pack("<IIQII", v, 7, 0, 0, 0) for v in VMIDS)
    at_mem, at_src, at_dst, at_ext = s, s + 64, s + 128, s + 256
    p = adsp.phone()
    p.flush(s, 4096); p.zero(s, 4096)
    p.write(at_mem, mem); p.write(at_src, src); p.write(at_dst, dst)
    ext = struct.pack("<4Q", len(src), at_dst, len(dst), 0)   # args 3..6
    p.write(at_ext, ext)
    p.flush(s, 4096)
    arginfo = 7 | 1 << 4 | 1 << 8 | 1 << 12
    r = p.call(0x4200_0000 | 0xC << 8 | 0x16, arginfo, at_mem, len(mem), at_src, at_ext)
    return r


def create_static(g, ch, s, name=b"audiopd\0"):
    p = adsp.phone()
    buf = s + 0x2000
    n = 3
    meta = (16 + 8 + 16) * n + 8 * 16 + 4 * 64 + 4
    a0 = (meta + 127) // 128 * 128
    a1 = a0 + 128
    a2 = a1 + 128
    size = a2 + 16
    inbuf = struct.pack("<iII", PID, len(name), 1)
    pages = struct.pack("<QQ", HEAP, HEAP_SIZE)
    data = bytearray(size)
    offs = [(a0, inbuf), (a1, name), (a2, pages)]
    for i, (o, d) in enumerate(offs):
        struct.pack_into("<QQ", data, 16 * i, buf + o, len(d))            # remote arg
        struct.pack_into("<II", data, 16 * n + 8 * i, 1, i)               # invoke buf
        struct.pack_into("<QQ", data, 24 * n + 16 * i,
                         (SID << 32 | buf + o) & ~(PAGE - 1), PAGE)       # phy page
        data[o:o + len(d)] = d
    p.flush(buf, 0x1000); p.zero(buf, 0x1000)
    p.write(buf, bytes(data)); p.flush(buf, 0x1000)
    sc = 8 << 24 | 3 << 16
    ctx = 1 << 4 | 1
    msg = struct.pack("<iiQIIQQ", 0, PID, ctx, 1, sc, SID << 32 | buf, PAGE)
    g.send(ch, msg)
    return g.receive(ch, 5.0)


if __name__ == "__main__":
    for st in STREAMS:
        print("smmu", hex(st), smmu.let_through(st))
    s = adsp.phone().scratch()
    if "noassign" not in sys.argv:
        print("assign", [hex(x) for x in assign(s)])
    g = Glink.load()
    ch = g.channels.get("fastrpcglink-apps-dsp")
    if not ch or not ch.lcid:
        ch = g.open("fastrpcglink-apps-dsp")
    print("channel", ch and (ch.lcid, ch.rcid, len(ch.intents)))
    r = create_static(g, ch, s)
    print("answer", r and r.hex())
    if r and len(r) >= 12:
        print("ctx %#x retval %d" % struct.unpack_from("<Qi", r))
    print("crash:", adsp.crash())
    g.save()
