# SPDX-License-Identifier: GPL-2.0-only
"""QRTR over the IPCRTR GLINK channel (from the Wi-Fi bring-up)."""
import struct, time
CTRL = 0xFFFFFFFE
HELLO, BYE, NEW_SERVER, DEL_SERVER, DEL_CLIENT, RESUME_TX, EXIT, PING, NEW_LOOKUP, DEL_LOOKUP = 2, 3, 4, 5, 6, 7, 8, 9, 10, 11
DATA = 1
OUR_NODE = 1


class Qrtr:
    def __init__(s, g, ch):
        s.g, s.ch = g, ch
        s.servers, s.q, s.lookups = [], [], []
        s.node = None

    def send(s, typ, dst, data, sport=CTRL):
        s.g.send(s.ch, struct.pack("<8I", 1, typ, OUR_NODE, sport, 0, len(data), dst[0], dst[1]) + data + bytes(-len(data) % 4))

    def poll(s, log=True):
        s.g.poll()
        while s.ch.inbox:
            m = s.ch.inbox.pop(0)
            if m[0] == 1:
                v, t, sn, sp, conf, sz, dn, dp = struct.unpack_from("<8I", m)
                d = m[32:32 + sz]
            else:
                v, t, fl, ol, sz, sn, sp, dn, dp = struct.unpack_from("<BBBBIHHHH", m)
                d = m[16 + ol:16 + ol + sz]
                conf = fl & 1
                sp = CTRL if sp == 0xFFFE else sp
                dp = CTRL if dp == 0xFFFE else dp
            if t == HELLO:
                s.node = sn
                if log: print("  qrtr hello from node", sn)
                s.send(HELLO, (sn, CTRL), struct.pack("<5I", HELLO, 0, 0, 0, 0))
            elif t == NEW_SERVER:
                x = struct.unpack_from("<5I", d)[1:]
                s.servers.append(x)
                if log: print("  server service %d (%#x) instance %#x node %d port %d" % (x[0], x[0], *x[1:]))
            elif t == NEW_LOOKUP:
                x = struct.unpack_from("<5I", d)[1:]
                s.lookups.append((sn, sp, x))
                if log: print("  lookup from %d:%#x for service %d instance %#x" % (sn, sp, x[0], x[1]))
            elif t == DATA:
                s.q.append(((sn, sp), dp, d))
                if log: print("  data %d:%#x -> %#x" % (sn, sp, dp), d[:48].hex())
            else:
                if log: print("  qrtr type", t, d.hex())
            if conf:
                s.send(RESUME_TX, (sn, sp), struct.pack("<5I", RESUME_TX, OUR_NODE, dp, 0, 0), sport=dp)
