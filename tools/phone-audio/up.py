# SPDX-License-Identifier: GPL-2.0-only
"""ADSP up to audio PD: python3 up.py"""
import time, struct
import adsp, audiopd, qrtr
from glink import Glink

adsp.start()
g = Glink()
print("glink", g.start())
for _ in range(50):
    g.poll(); time.sleep(0.02)
apps = g.open("adsp_apps")
rpc = g.open("fastrpcglink-apps-dsp")
ipc = g.open("IPCRTR", intents=((0x800, 5), (0x2000, 3), (0x4400, 2)))
print("channels", [(c.name, c.lcid, c.rcid) for c in (apps, rpc, ipc) if c])
q = qrtr.Qrtr(g, ipc)
end = time.time() + 2
while time.time() < end:
    q.poll(); time.sleep(0.02)
s = adsp.phone().scratch()
r = audiopd.create_static(g, rpc, s)
print("audiopd", r and "retval %d" % struct.unpack_from("<Qi", r)[1])
end = time.time() + 5
while time.time() < end:
    q.poll(); time.sleep(0.02)
print("crash:", adsp.crash())
g.save()
