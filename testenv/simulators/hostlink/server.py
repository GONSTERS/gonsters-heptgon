"""Minimal Keyence KV Host Link test server with scripted memory and a request log.

Every command is logged as JSON on stdout. Any command that is not a read is logged with
"WRITE": true, so the Heptgon read-only proof can fail on it, and is answered with E1.
Fidelity: written for this project from the protocol as open implementations describe it, by the
same author as the connector. It says nothing about the behaviour of a real Keyence device.
"""
import argparse
import json
import re
import socketserver
import struct

SIZE = 1024
words = {name: [0] * SIZE for name in ("DM", "EM", "W")}
bits = {name: [0] * SIZE for name in ("R", "MR", "B")}
# DM0 float, DM2 int16, DM3 uint16, DM4 int32, DM6 uint32 (low word first), DM11 bit 2
words["DM"][:8] = struct.unpack("<8H", struct.pack("<fhHiI", 12.5, -1234, 65000, -100000, 4000000000))
words["DM"][11] = 4
words["W"][0x1F] = 31
bits["MR"][16] = bits["MR"][18] = 1  # MR100 and MR102

HEX = {"W", "B"}
CHANNEL = {"R", "MR"}
READ = re.compile(r"(RD|RDS) (DM|EM|W|MR|R|B)([0-9A-F]+)(\.U)?(?: (\d{1,4}))?")


def answer(line):
    m = READ.fullmatch(line)
    rec = {"command": line}
    reply = "E1"
    if m:
        command, device, number, suffix, count = m.groups()
        count = int(count or 1)
        if device in HEX:
            first = int(number, 16)
        elif device in CHANNEL:
            first = int(number) // 100 * 16 + int(number) % 100
        else:
            first = int(number)
        memory = words.get(device) if device in words else bits[device]
        if not 1 <= count <= 1000 or (command == "RD" and count != 1):
            reply = "E1"
        elif first + count > SIZE:
            reply = "E0"
        else:
            values = memory[first : first + count]
            form = "{:05d}" if suffix or device in words else "{}"
            reply = " ".join(form.format(v) for v in values)
    if not line.startswith(("RD", "?")):
        rec["WRITE"] = True
    print(json.dumps(rec), flush=True)
    return reply.encode() + b"\r\n"


class Handler(socketserver.BaseRequestHandler):
    def handle(self):
        buffer = b""
        while data := self.request.recv(4096):
            buffer += data
            if len(buffer) > 4096:
                return
            while b"\r" in buffer:
                line, buffer = buffer.split(b"\r", 1)
                self.request.sendall(answer(line.strip(b"\n").decode("ascii", "replace")))


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


ap = argparse.ArgumentParser()
ap.add_argument("--port", type=int, default=8501)
a = ap.parse_args()
with Server(("0.0.0.0", a.port), Handler) as srv:
    print(json.dumps({"event": "start", "port": a.port}), flush=True)
    srv.serve_forever()
