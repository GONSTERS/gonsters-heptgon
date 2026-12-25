"""Minimal Panasonic MEWTOCOL-COM test server with scripted memory and a request log.

Every command is logged as JSON on stdout. Any command that is not a read is logged with
"WRITE": true, so the Heptgon read-only proof can fail on it, and is answered with !42.
Fidelity: written for this project from Panasonic's MEWTOCOL manual, by the same author as the
connector. It says nothing about the behaviour of a real Panasonic device.
"""
import argparse
import json
import re
import socketserver
import struct

SIZE = 1024
words = {("RD", code): [0] * SIZE for code in "DLF"}
words.update({("RCC", code): [0] * SIZE for code in "XYRL"})
# DT0 float, DT2 int16, DT3 uint16, DT4 int32, DT6 uint32 (low word first), DT11 bit 2
words["RD", "D"][:8] = struct.unpack("<8H", struct.pack("<fhHiI", 12.5, -1234, 65000, -100000, 4000000000))
words["RD", "D"][11] = 4
words["RD", "L"][5] = 31
words["RCC", "R"][10] = 0b101  # R100 and R102

READ = re.compile(r"%01#(?:(RD)([DLF])(\d{5})(\d{5})|(RCC)([XYRL])(\d{4})(\d{4}))")


def check(body):
    value = 0
    for byte in body.encode("ascii", "replace"):
        value ^= byte
    return f"{body}{value:02X}"


def answer(line):
    rec = {"command": line}
    body, bcc = line[:-2], line[-2:]
    m = READ.fullmatch(body)
    if not body[3:].startswith("#R"):
        rec["WRITE"] = True
    print(json.dumps(rec), flush=True)
    if bcc != "**" and check(body) != line:
        reply = "%01!40"
    elif not m:
        reply = "%01!42"
    else:
        command, code, first, last = [g for g in m.groups() if g is not None]
        first, last = int(first), int(last)
        if not first <= last < min(SIZE, first + 27):
            reply = "%01!61"
        else:
            data = "".join(f"{v & 0xFF:02X}{v >> 8:02X}" for v in words[command, code][first : last + 1])
            reply = f"%01${command[:2]}{data}"
    return check(reply).encode() + b"\r"


class Handler(socketserver.BaseRequestHandler):
    def handle(self):
        buffer = b""
        while data := self.request.recv(4096):
            buffer += data
            if len(buffer) > 4096:
                return
            while b"\r" in buffer:
                line, buffer = buffer.split(b"\r", 1)
                self.request.sendall(answer(line.decode("ascii", "replace")))


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


ap = argparse.ArgumentParser()
ap.add_argument("--port", type=int, default=9094)
a = ap.parse_args()
with Server(("0.0.0.0", a.port), Handler) as srv:
    print(json.dumps({"event": "start", "port": a.port}), flush=True)
    srv.serve_forever()
