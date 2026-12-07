# SPDX-License-Identifier: GPL-2.0-only
"""Holds the ADSP session: GLINK, QRTR (answers as pd-mapper), GPR.
Commands: Python snippets over TCP 127.0.0.1:7861 (cmd.py sends them).

    python3 daemon.py [up]     (up: restart the ADSP first)"""
import contextlib, io, socket, struct, sys, time, traceback
import adsp, audiopd, gpr, qrtr
from glink import Glink

LOG = []


def log(*a):
    line = " ".join(str(x) for x in a)
    LOG.append(line)
    print(line, flush=True)


# ------------------------------------------------------------ pd-mapper
DOMAINS = {   # service -> [(domain, instance)]  (adsp*.jsn, qcom_pd_mapper.c)
    "avs/audio": [("msm/adsp/audio_pd", 74)],
    "tms/servreg": [("msm/adsp/audio_pd", 74), ("msm/adsp/root_pd", 74), ("msm/adsp/sensor_pd", 74)],
    "tms/pdr_enabled": [("msm/adsp/root_pd", 74)],
}
PDM_PORT = 0x4001


def tlvs(d):
    out, at = {}, 0
    while at + 3 <= len(d):
        t, l = d[at], struct.unpack_from("<H", d, at + 1)[0]
        out[t] = d[at + 3:at + 3 + l]
        at += 3 + l
    return out


def tlv(t, v):
    return struct.pack("<BH", t, len(v)) + v


def pdm_answer(src, data):
    kind, txn, mid, ln = struct.unpack_from("<BHHH", data)
    body = tlvs(data[7:7 + ln])
    if kind != 0:
        return
    if mid == 0x21:
        name = body.get(1, b"").split(b"\0")[0].decode()
        off = struct.unpack("<I", body[0x10])[0] if 0x10 in body else 0
        doms = DOMAINS.get(name, [])
        r = tlv(2, struct.pack("<HH", 0, 0)) + tlv(0x10, struct.pack("<H", len(doms))) + tlv(0x11, struct.pack("<H", 1))
        lst = doms[off:]
        if name in DOMAINS:
            e = bytes([len(lst)])
            for dn, inst in lst:
                e += bytes([len(dn)]) + dn.encode() + struct.pack("<IBI", inst, 0, 0)
            r += tlv(0x12, e)
        log("pd-mapper: %s -> %s" % (name, lst))
    elif mid == 0x24:
        r = tlv(2, struct.pack("<HH", 0, 0))
        log("pd-mapper: PFR", body)
    else:
        log("pd-mapper: unknown msg %#x" % mid)
        r = tlv(2, struct.pack("<HH", 1, 0x47))
    Q.send(qrtr.DATA, src, struct.pack("<BHHH", 2, txn, mid, len(r)) + r, sport=PDM_PORT)


def announce():
    Q.send(qrtr.NEW_SERVER, (Q.node or 5, qrtr.CTRL), struct.pack("<5I", qrtr.NEW_SERVER, 64, 0x101, qrtr.OUR_NODE, PDM_PORT))
    log("pd-mapper announced")


def pump(seconds=0.0):
    end = time.time() + seconds
    while True:
        Q.poll(log=True)
        while Q.q:
            src, dport, d = Q.q.pop(0)
            if dport == PDM_PORT:
                pdm_answer(src, d)
            else:
                log("qrtr data to %#x from %s: %s" % (dport, src, d[:40].hex()))
        if time.time() >= end:
            return
        time.sleep(0.01)


# ------------------------------------------------------------ GPR
def gsend(cmd, ports, token=0, want=None, timeout=2.0):
    G.send(APPS, gpr.packet(cmd, ports, token))
    end = time.time() + timeout
    while time.time() < end:
        pump()
        while APPS.inbox:
            r = gpr.parse(APPS.inbox.pop(0))
            if want and r.get("opcode") == want:
                return r
            res = r.get("result")
            if r.get("opcode") == gpr.GPR_BASIC_RSP_RESULT and res and res.get("opcode") == cmd[0]:
                return r
            EVENTS.append(r)
        time.sleep(0.005)
    return None


EVENTS = []

# ------------------------------------------------------------ start
if "up" in sys.argv:
    adsp.start()
G = Glink()
log("glink", G.start())
for _ in range(50):
    G.poll(); time.sleep(0.02)
APPS = G.open("adsp_apps")
RPC = G.open("fastrpcglink-apps-dsp")
IPC = G.open("IPCRTR", intents=((0x800, 5), (0x2000, 3), (0x4400, 2)))
Q = qrtr.Qrtr(G, IPC)
pump(1.5)
announce()
pump(2)
S = adsp.phone().scratch()
r = audiopd.create_static(G, RPC, S)
log("audiopd", r and "retval %d" % struct.unpack_from("<Qi", r)[1])
pump(3)
log("crash:", adsp.crash())

srv = socket.socket()
srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
srv.bind(("127.0.0.1", 7861)); srv.listen(1); srv.settimeout(0.02)
log("ready")
while True:
    pump()
    try:
        c, _ = srv.accept()
    except socket.timeout:
        continue
    code = b""
    c.settimeout(5)
    while not code.endswith(b"\0"):
        part = c.recv(65536)
        if not part:
            break
        code += part
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        try:
            exec(code.rstrip(b"\0").decode(), globals())
        except Exception:
            traceback.print_exc()
    c.sendall(out.getvalue().encode() + b"\0")
    c.close()
