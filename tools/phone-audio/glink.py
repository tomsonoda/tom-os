# SPDX-License-Identifier: GPL-2.0-only
"""GLINK over SMEM to the ADSP, several named channels (Linux
qcom_glink_native.c / qcom_glink_smem.c). Uses adsp.py for the phone."""
import struct
import time

import adsp

VERSION, VERSION_ACK, OPEN, CLOSE, OPEN_ACK, INTENT, RX_DONE, INTENT_REQ, \
    INTENT_REQ_ACK, TX_DATA, _ZERO, CLOSE_ACK, TX_DATA_CONT, READ_NOTIF, \
    RX_DONE_REUSE, SIGNALS = range(16)


class Channel:
    def __init__(self, name, lcid):
        self.name, self.lcid = name, lcid
        self.rcid = None
        self.acked = False      # our open acknowledged
        self.remote_open = False
        self.intents = []       # [size, iid] the remote gave us to send into
        self.lent = {}
        self.part = b""
        self.inbox = []
        self.next_iid = 1


class Glink:
    def __init__(self, log=False):
        i = adsp.items()
        self.desc = i[adsp.GLINK_DESC][0]
        self.tx, tx_len = i[adsp.GLINK_TX]
        self.rx, rx_len = i[adsp.GLINK_RX]
        self.tx_len, self.rx_len = tx_len, rx_len
        self.p = adsp.phone()
        self.channels = {}      # name -> Channel
        self.by_lcid, self.by_rcid = {}, {}
        self.log = log
        self.up = False
        self.remote_names = []

    STATE = __import__("os").path.join(__import__("os").path.dirname(__file__), "../../build/audio-bringup/glink_state.pkl")

    def save(self):
        import pickle
        p, self.p = self.p, None
        pickle.dump(self, open(self.STATE, "wb"))
        self.p = p

    @classmethod
    def load(cls):
        import pickle
        g = pickle.load(open(cls.STATE, "rb"))
        g.p = adsp.phone()
        return g

    def kick(self):
        adsp.kick(adsp.CLIENT, 0)

    # -------------------------------------------------------- fifo
    def write(self, data):
        data += bytes(-len(data) % 8)
        n = self.tx_len
        for _ in range(200):
            tail, head = self.p.words(self.desc, 2)
            if (tail - head - 1) % n >= len(data) + 8:
                break
            time.sleep(0.005)
        tail, head = self.p.words(self.desc, 2)
        first = min(len(data), n - head)
        self.p.write(self.tx + head, data[:first])
        if first < len(data):
            self.p.write(self.tx, data[first:])
        self.p.write32(self.desc + 4, (head + len(data)) % n)
        self.kick()

    def cmd(self, c, a=0, b=0, extra=b""):
        if self.log:
            print("  glink tx", c, a, b, extra[:24].hex())
        self.write(struct.pack("<HHI", c, a, b) + extra)

    def start(self):
        """Resets our read and write positions and says hello."""
        self.cmd(VERSION, 1, 1)
        end = time.time() + 3
        while not self.up and time.time() < end:
            self.poll()
            time.sleep(0.01)
        return self.up

    # ---------------------------------------------------- channels
    def open(self, name, intents=((0x200, 20),)):
        ch = self.channels.get(name) or Channel(name, None)
        ch.lcid = len(self.by_lcid) + 1
        self.channels[name] = ch
        self.by_lcid[ch.lcid] = ch
        nm = name.encode() + b"\0"
        self.cmd(OPEN, ch.lcid, len(nm), nm)
        end = time.time() + 3
        while not (ch.acked and ch.remote_open) and time.time() < end:
            self.poll()
            time.sleep(0.01)
        if getattr(ch, "wanted", None):
            intents = tuple(intents) + ((ch.wanted, 1),)
        for size, count in intents:
            for _ in range(count):
                self.cmd(INTENT, ch.lcid, 1, struct.pack("<II", size, ch.next_iid))
                ch.next_iid += 1
        return ch if ch.acked and ch.remote_open else None

    def send(self, ch, data):
        fits = lambda: sorted(x for x in ch.intents if x[0] >= len(data))  # noqa: E731
        c = fits()
        if not c:
            self.cmd(INTENT_REQ, ch.lcid, len(data))
            end = time.time() + 2
            while not c and time.time() < end:
                self.poll()
                c = fits()
                time.sleep(0.005)
        if not c:
            raise RuntimeError("no intent from the remote on " + ch.name)
        it = c[0]
        ch.intents.remove(it)
        ch.lent[it[1]] = it
        self.write(struct.pack("<HHIII", TX_DATA, ch.lcid, it[1], len(data), 0) + data)

    def receive(self, ch, timeout=1.0):
        end = time.time() + timeout
        while not ch.inbox and time.time() < end:
            self.poll()
            time.sleep(0.003)
        return ch.inbox.pop(0) if ch.inbox else None

    # -------------------------------------------------------- poll
    def poll(self):
        n = self.rx_len
        while True:
            tail, head = self.p.words(self.desc + 8, 2)
            av = (head - tail) % n
            if av < 8:
                return
            first = min(av, n - tail)
            d = self.p.read(self.rx + tail, first)
            if av > first:
                d += self.p.read(self.rx, av - first)
            at = 0
            while len(d) - at >= 8:
                c, a, b = struct.unpack_from("<HHI", d, at)
                m = {OPEN: 8 + b, INTENT: 8 + 8 * b}.get(c, 8)
                if c in (TX_DATA, TX_DATA_CONT):
                    m = 16 + struct.unpack_from("<I", d, at + 8)[0] if len(d) - at >= 16 else 1 << 30
                if at + m > len(d):
                    break       # not all there yet
                if self.log:
                    print("  glink rx", c, a, b)
                if c == VERSION:
                    self.cmd(VERSION_ACK, 1, b & 1)
                    self.up = True
                elif c == VERSION_ACK:
                    self.up = True
                elif c == OPEN:
                    nm = d[at + 8:at + 8 + b].split(b"\0")[0].decode()
                    self.remote_names.append(nm)
                    ch = self.channels.get(nm)
                    if ch is None:
                        ch = Channel(nm, None)
                        self.channels[nm] = ch
                    ch.rcid, ch.remote_open = a, True
                    self.by_rcid[a] = ch
                    self.cmd(OPEN_ACK, a)
                elif c == OPEN_ACK:
                    ch = self.by_lcid.get(a)
                    if ch:
                        ch.acked = True
                elif c == CLOSE:
                    self.cmd(CLOSE_ACK, a)
                elif c == INTENT:
                    ch = self.by_rcid.get(a)
                    for j in range(b):
                        size, iid = struct.unpack_from("<II", d, at + 8 + 8 * j)
                        if ch:
                            ch.intents.append([size, iid])
                elif c in (RX_DONE, RX_DONE_REUSE):
                    ch = self.by_rcid.get(a)
                    if ch and b in ch.lent:
                        it = ch.lent.pop(b)
                        if c == RX_DONE_REUSE:
                            ch.intents.append(it)
                elif c == INTENT_REQ:
                    ch = self.by_rcid.get(a)
                    if ch and ch.lcid:
                        # (Linux: advertise, then acknowledge with our id)
                        self.cmd(INTENT, ch.lcid, 1, struct.pack("<II", b, ch.next_iid))
                        ch.next_iid += 1
                        self.cmd(INTENT_REQ_ACK, ch.lcid, 1)
                    elif ch:
                        ch.wanted = b   # answered once we open it
                elif c in (TX_DATA, TX_DATA_CONT):
                    size, left = struct.unpack_from("<II", d, at + 8)
                    ch = self.by_rcid.get(a)
                    if ch:
                        ch.part += d[at + 16:at + 16 + size]
                        if not left:
                            ch.inbox.append(ch.part)
                            ch.part = b""
                            if ch.lcid:
                                self.cmd(RX_DONE_REUSE, ch.lcid, b)
                elif c in (READ_NOTIF, INTENT_REQ_ACK, CLOSE_ACK, SIGNALS):
                    pass
                else:
                    print("  ?? glink", c, a, b)
                at += (m + 7) // 8 * 8
            self.p.write32(self.desc + 8, (tail + at) % n)
            self.kick()
