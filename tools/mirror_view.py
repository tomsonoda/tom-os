#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Shows the screen of a phone running tom-os, with its taps, on this
computer, for a demonstration. On the phone: /mirror <this computer's IP>.
Here:

    python3 tools/mirror_view.py [--phone <the phone's IP>]

then open http://localhost:8090 (it opens by itself); F or a double click
makes it fill the screen. The sound of the phone's apps plays here too,
once the page has been clicked (browsers ask for that). Over the USB cable this computer is 10.0.2.2 and
the phone 10.0.2.15: /mirror 10.0.2.2 there, --phone 10.0.2.15 here.

The phone sends datagrams to UDP port 7850 (see "mirroring" in
rust/src/wm.rs): rows of its screen in RGB565 runs, and where the finger
is; and the sound of its apps (rust/src/mirror.rs), 24 kHz mono. This only watches: nothing is sent to the phone. With --phone,
datagrams from other addresses are ignored. The page is served to this
computer only (127.0.0.1) unless --bind says otherwise.
"""
import argparse
import collections
import http.server
import socket
import struct
import sys
import threading
import webbrowser

PORT = 7850

# RGB565 -> RGBA bytes
RGBA = [bytes(((c >> 11) * 255 // 31, (c >> 5 & 63) * 255 // 63, (c & 31) * 255 // 31, 255)) for c in range(65536)]


class Screen:
    def __init__(self):
        self.lock = threading.Lock()
        self.size = (0, 0)
        self.rows = []
        self.row_version = []
        self.version = 0
        self.finger = (0, 0, 0)
        self.packets = 0
        self.source = None
        # sound: (number of the packet, number of its first sample, rate, samples)
        self.sound = collections.deque(maxlen=200)
        self.sound_count = 0

    def resize(self, w, h):
        self.size = (w, h)
        self.rows = [bytearray(w * 4) for _ in range(h)]
        self.row_version = [0] * h
        self.version += 1

    def take(self, data):
        if len(data) < 12 or data[:2] != b"TM":
            return
        kind = data[2]
        if kind == 3:
            at, rate = struct.unpack_from("<IH", data, 4)
            if 8000 <= rate <= 48000 and len(data) % 2 == 0 and len(data) <= 10 + 2 * 4096:
                with self.lock:
                    self.packets += 1
                    self.sound_count += 1
                    self.sound.append((self.sound_count, at, rate, data[10:]))
            return
        w, h = struct.unpack_from("<HH", data, 4)
        if not (0 < w <= 4096 and 0 < h <= 4096):
            return
        with self.lock:
            self.packets += 1
            if (w, h) != self.size:
                self.resize(w, h)
            self.version += 1
            if kind == 2 and len(data) >= 13:
                x, y = struct.unpack_from("<HH", data, 8)
                self.finger = (x, y, data[12])
            elif kind == 1 and len(data) >= 14:
                y, x, n = struct.unpack_from("<HHH", data, 8)
                if y >= h or x + n > w:
                    return
                parts = []
                got = 0
                for i in range(14, len(data) - 2, 3):
                    count = data[i]
                    parts.append(RGBA[data[i + 1] | data[i + 2] << 8] * count)
                    got += count
                if got != n:
                    return
                self.rows[y][x * 4:(x + n) * 4] = b"".join(parts)
                self.row_version[y] = self.version

    def since(self, version, w, h):
        """The rows changed after `version` (all of them if the size is not
        (w, h)), and the finger."""
        with self.lock:
            sw, sh = self.size
            fresh = (w, h) != (sw, sh)
            rows = [y for y in range(sh) if fresh or self.row_version[y] > version]
            out = [struct.pack("<IHHHHBBH", self.version, sw, sh, self.finger[0], self.finger[1], self.finger[2], 0, len(rows))]
            for y in rows:
                out.append(struct.pack("<H", y))
                out.append(bytes(self.rows[y]))
            return b"".join(out)

    def sound_since(self, count):
        """The sound packets after number `count`: the last number, then for
        each its first sample, rate, length and samples."""
        with self.lock:
            fresh = [p for p in self.sound if p[0] > count]
            out = [struct.pack("<I", self.sound_count)]
            for _, at, rate, samples in fresh:
                out.append(struct.pack("<IHH", at, rate, len(samples) // 2))
                out.append(samples)
            return b"".join(out)


PAGE = """<!DOCTYPE html>
<html><head><meta charset="utf-8"><title>tom-os</title>
<style>
html,body{margin:0;height:100%;background:#111;overflow:hidden;font:14px system-ui,sans-serif;color:#888}
#phone{position:absolute;left:50%;top:50%;transform:translate(-50%,-50%);background:#000;border-radius:44px;
  padding:14px;box-shadow:0 0 0 2px #333,0 20px 60px #000}
#wrap{position:relative;border-radius:30px;overflow:hidden;background:#000}
canvas{display:block;width:100%;height:100%}
#touch{position:absolute;left:0;top:0}
#wait{position:absolute;left:0;right:0;top:45%;text-align:center}
#hear{position:fixed;left:16px;bottom:12px;color:#aaa;cursor:pointer}
</style></head><body>
<div id="phone"><div id="wrap"><canvas id="screen"></canvas><canvas id="touch"></canvas>
<div id="wait">waiting for the phone: /mirror &lt;this computer's IP&gt;</div></div></div>
<div id="hear">&#128263; click to hear the sound</div>
<script>
const scr = document.getElementById('screen'), touch = document.getElementById('touch');
const wrap = document.getElementById('wrap'), phone = document.getElementById('phone');
const ctx = scr.getContext('2d'), tctx = touch.getContext('2d');
let W = 0, H = 0, version = 0, img = null, finger = {x: 0, y: 0, down: false}, ripples = [];
function layout() {
  if (!W) return;
  const k = Math.min((innerHeight - 60) / H, (innerWidth - 60) / W);
  wrap.style.width = W * k + 'px'; wrap.style.height = H * k + 'px';
  touch.width = W * k * devicePixelRatio; touch.height = H * k * devicePixelRatio;
  touch.style.width = W * k + 'px'; touch.style.height = H * k + 'px';
}
addEventListener('resize', layout);
function full() { document.fullscreenElement ? document.exitFullscreen() : document.documentElement.requestFullscreen(); }
addEventListener('keydown', e => { if (e.key === 'f' || e.key === 'F') full(); });
addEventListener('dblclick', full);
async function poll() {
  try {
    const r = await fetch('/rows?since=' + version + '&w=' + W + '&h=' + H);
    const b = await r.arrayBuffer(), v = new DataView(b);
    const ver = v.getUint32(0, true), w = v.getUint16(4, true), h = v.getUint16(6, true);
    if (w && (w !== W || h !== H)) {
      W = w; H = h; scr.width = W; scr.height = H; img = ctx.createImageData(W, H);
      document.getElementById('wait').style.display = 'none'; layout();
    }
    const down = v.getUint8(12) !== 0;
    const fx = v.getUint16(8, true), fy = v.getUint16(10, true);
    if (down && !finger.down) ripples.push({x: fx, y: fy, t: performance.now()});
    finger = {x: fx, y: fy, down};
    const n = v.getUint16(14, true);
    let at = 16;
    for (let i = 0; i < n; i++) {
      const y = v.getUint16(at, true); at += 2;
      img.data.set(new Uint8Array(b, at, W * 4), y * W * 4); at += W * 4;
    }
    if (n) ctx.putImageData(img, 0, 0);
    version = ver;
  } catch (e) {}
  setTimeout(poll, 15);
}
function draw() {
  tctx.clearRect(0, 0, touch.width, touch.height);
  if (W) {
    const k = touch.width / W, now = performance.now();
    ripples = ripples.filter(r => now - r.t < 500);
    for (const r of ripples) {
      const a = (now - r.t) / 500;
      tctx.beginPath(); tctx.arc(r.x * k, r.y * k, (14 + a * 40) * k, 0, 7);
      tctx.strokeStyle = 'rgba(255,255,255,' + (0.8 * (1 - a)) + ')'; tctx.lineWidth = 4 * k; tctx.stroke();
    }
    if (finger.down) {
      tctx.beginPath(); tctx.arc(finger.x * k, finger.y * k, 22 * k, 0, 7);
      tctx.fillStyle = 'rgba(255,255,255,0.45)'; tctx.fill();
      tctx.strokeStyle = 'rgba(40,40,40,0.6)'; tctx.lineWidth = 2 * k; tctx.stroke();
    }
  }
  requestAnimationFrame(draw);
}
// sound: each block is played at its place in time, a little later than
// it arrives; when blocks come late or far too early, the place is found again
let actx = null, base = null, heard = 0, caught_up = false;
function hear() {
  if (!actx) actx = new (window.AudioContext || window.webkitAudioContext)();
  actx.resume();
  document.getElementById('hear').style.display = 'none';
}
addEventListener('click', hear);
addEventListener('keydown', hear);
function play(at, rate, samples) {
  if (!actx || actx.state !== 'running') return;
  const now = actx.currentTime;
  let t = base ? base.t + (at - base.at) / rate : 0;
  if (!base || base.rate !== rate || t < now + 0.01 || t > now + 0.6) {
    base = {at, rate, t: now + 0.12};
    t = base.t;
  }
  const buf = actx.createBuffer(1, samples.length, rate), ch = buf.getChannelData(0);
  for (let i = 0; i < samples.length; i++) ch[i] = samples[i] / 32768;
  const src = actx.createBufferSource();
  src.buffer = buf; src.connect(actx.destination); src.start(t);
}
async function listen() {
  try {
    const r = await fetch('/sound?since=' + heard);
    const b = await r.arrayBuffer(), v = new DataView(b);
    const last = v.getUint32(0, true);
    let at = 4;
    while (at + 8 <= b.byteLength) {
      const first = v.getUint32(at, true), rate = v.getUint16(at + 4, true), n = v.getUint16(at + 6, true);
      at += 8;
      if (caught_up) play(first, rate, new Int16Array(b.slice(at, at + 2 * n)));
      at += 2 * n;
    }
    heard = last; caught_up = true;  // (what came before the page is not played)
  } catch (e) {}
  setTimeout(listen, 20);
}
poll(); draw(); listen();
</script></body></html>
"""


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--phone", help="take datagrams from this address only")
    ap.add_argument("--bind", default="127.0.0.1", help="address of the page (default: this computer only)")
    ap.add_argument("--http", type=int, default=8090, help="port of the page")
    ap.add_argument("--udp", type=int, default=PORT, help="UDP port for the phone's datagrams (default %d; "
                    "another one is given on the phone as /mirror <ip>:<port>)" % PORT)
    ap.add_argument("--no-browser", action="store_true", help="do not open the page")
    args = ap.parse_args()

    screen = Screen()
    udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    udp.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4 << 20)
    try:
        udp.bind(("0.0.0.0", args.udp))
    except OSError as e:
        sys.exit("UDP port %d is in use (%s): is a viewer running already? Stop it with Ctrl+C there, "
                 "or use another port with --udp and /mirror <ip>:<port> on the phone" % (args.udp, e.strerror))

    def receive():
        while True:
            data, (ip, _) = udp.recvfrom(2048)
            if args.phone and ip != args.phone:
                continue
            if screen.source != ip:
                screen.source = ip
                print("screen from", ip, flush=True)
            screen.take(data)

    threading.Thread(target=receive, daemon=True).start()

    class Page(http.server.BaseHTTPRequestHandler):
        def log_message(self, *a):
            pass

        def do_GET(self):
            if self.path.startswith("/rows"):
                q = dict(p.split("=", 1) for p in self.path.partition("?")[2].split("&") if "=" in p)
                try:
                    body = screen.since(int(q.get("since", 0)), int(q.get("w", 0)), int(q.get("h", 0)))
                except ValueError:
                    body = screen.since(0, 0, 0)
                kind = "application/octet-stream"
            elif self.path.startswith("/sound"):
                q = dict(p.split("=", 1) for p in self.path.partition("?")[2].split("&") if "=" in p)
                try:
                    body = screen.sound_since(int(q.get("since", 0)))
                except ValueError:
                    body = screen.sound_since(0)
                kind = "application/octet-stream"
            elif self.path == "/":
                body, kind = PAGE.encode(), "text/html; charset=utf-8"
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(body)

    server = http.server.ThreadingHTTPServer((args.bind, args.http), Page)
    url = "http://%s:%d" % ("localhost" if args.bind == "127.0.0.1" else args.bind, args.http)
    print("waiting for the phone on UDP port %d; the screen is at %s" % (args.udp, url), flush=True)
    if not args.no_browser:
        threading.Timer(0.5, webbrowser.open, (url,)).start()
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        return 0


if __name__ == "__main__":
    sys.exit(main())
