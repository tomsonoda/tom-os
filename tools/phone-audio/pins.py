# SPDX-License-Identifier: GPL-2.0-only
"""Pins of the phone's TLMM (pinctrl-milos.c), and I2C done by hand on two
of them, for trying the speaker amplifiers from the Mac.

    python3 pins.py show 15 16 17 18 59 60 141 142
    python3 pins.py amps          resets nothing; reads both amps' registers 0..8
"""
import sys

import adsp

TLMM = 0xF10_0000
SDA, SCL = 59, 60           # serial engine 13 (qup1 se6) as plain pins
RESET = {0x34: 141, 0x35: 142}
I2S = {15: 2, 16: 2, 17: 2, 18: 2}   # sck, data0, data1, ws: function i2s0_*

PULL = {0: "none", 1: "down", 2: "keeper", 3: "up"}


def ctl(n):
    return TLMM + 0x1000 * n


def show(n):
    v = adsp.phone().read32(ctl(n))
    io = adsp.phone().read32(ctl(n) + 4)
    print("gpio%-3d ctl %#06x func %d pull %s drive %dmA oe %d egpio %d/%d  in %d out %d" % (
        n, v, v >> 2 & 15, PULL[v & 3], 2 * ((v >> 6 & 7) + 1), v >> 9 & 1, v >> 12 & 1, v >> 11 & 1,
        io & 1, io >> 1 & 1))


def setup(n, func=0, pull=3, drive_ma=2, oe=0):
    v = adsp.phone().read32(ctl(n))
    v &= ~(3 | 15 << 2 | 7 << 6 | 1 << 9)
    v |= pull | func << 2 | (drive_ma // 2 - 1) << 6 | oe << 9
    if v >> 11 & 1:
        v |= 1 << 12            # the pin is ours, not the eGPIO island's
    adsp.phone().write32(ctl(n), v)


def output(n, high):
    adsp.phone().write32(ctl(n) + 4, 2 if high else 0)


class I2C:
    """Open drain by hand: low = drive 0; high = input with the pull-up."""

    def __init__(self, sda=SDA, scl=SCL):
        self.sda, self.scl = sda, scl
        self.p = adsp.phone()
        self.saved = [self.p.read32(ctl(n)) for n in (sda, scl)]
        for n in (sda, scl):
            self.p.write32(ctl(n) + 4, 0)
            setup(n, 0, 3, 2, 0)

    def restore(self):
        for n, v in zip((self.sda, self.scl), self.saved):
            self.p.write32(ctl(n), v)

    def _line(self, n, high):
        v = self.p.read32(ctl(n))
        v = v & ~(1 << 9) if high else v | 1 << 9
        self.p.write32(ctl(n), v)

    def _sda_in(self):
        return self.p.read32(ctl(self.sda) + 4) & 1

    def start(self):
        self._line(self.sda, 1); self._line(self.scl, 1)
        self._line(self.sda, 0); self._line(self.scl, 0)

    def stop(self):
        self._line(self.sda, 0); self._line(self.scl, 1); self._line(self.sda, 1)

    def byte(self, b):
        for i in range(8):
            self._line(self.sda, b >> (7 - i) & 1)
            self._line(self.scl, 1); self._line(self.scl, 0)
        self._line(self.sda, 1)
        self._line(self.scl, 1)
        ack = self._sda_in() == 0
        self._line(self.scl, 0)
        return ack

    def read_byte(self, last):
        self._line(self.sda, 1)
        v = 0
        for _ in range(8):
            self._line(self.scl, 1)
            v = v << 1 | self._sda_in()
            self._line(self.scl, 0)
        self._line(self.sda, 1 if last else 0)
        self._line(self.scl, 1); self._line(self.scl, 0)
        self._line(self.sda, 1)
        return v

    def read16(self, addr, reg):
        self.start()
        ok = self.byte(addr << 1) and self.byte(reg)
        if not ok:
            self.stop()
            return None
        self.start()
        if not self.byte(addr << 1 | 1):
            self.stop()
            return None
        hi = self.read_byte(False)
        lo = self.read_byte(True)
        self.stop()
        return hi << 8 | lo

    def write16(self, addr, reg, value):
        self.start()
        ok = self.byte(addr << 1) and self.byte(reg) and self.byte(value >> 8) and self.byte(value & 255)
        self.stop()
        return ok


if __name__ == "__main__":
    what = sys.argv[1] if len(sys.argv) > 1 else "show"
    if what == "show":
        for n in map(int, sys.argv[2:] or [15, 16, 17, 18, 59, 60, 141, 142]):
            show(n)
    elif what == "amps":
        for n in (SDA, SCL, *RESET.values()):
            show(n)
        bus = I2C()
        try:
            for a in (0x34, 0x35):
                print(hex(a), [None if v is None else hex(v) for v in (bus.read16(a, r) for r in range(9))])
        finally:
            bus.restore()
