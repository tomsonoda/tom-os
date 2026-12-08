# SPDX-License-Identifier: GPL-2.0-only
import socket, sys
code = sys.stdin.read() if len(sys.argv) < 2 else sys.argv[1]
s = socket.create_connection(("127.0.0.1", 7861)); s.settimeout(600)
s.sendall(code.encode() + b"\0")
out = b""
while not out.endswith(b"\0"):
    p = s.recv(65536)
    if not p: break
    out += p
print(out.rstrip(b"\0").decode(), end="")
