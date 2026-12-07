# SPDX-License-Identifier: GPL-2.0-only
"""One GLINK + GPR session with the ADSP, state kept between scripts."""
import time
import gpr
from glink import Glink

g = Glink.load()
ch = g.channels["adsp_apps"]


def send(cmd, ports, token=0, wait=True, timeout=2.0, want=None):
    pkt = gpr.packet(cmd, ports, token)
    g.send(ch, pkt)
    if not wait:
        return None
    opcode = cmd[0]
    end = time.time() + timeout
    while time.time() < end:
        m = g.receive(ch, 0.2)
        if m is None:
            continue
        r = gpr.parse(m)
        if want and r.get("opcode") == want:
            return r
        res = r.get("result")
        if r.get("opcode") == gpr.GPR_BASIC_RSP_RESULT and res and res.get("opcode") == opcode:
            return r
        print("  (other)", {k: v for k, v in r.items() if k != "payload"})
    return None


def done():
    g.save()
