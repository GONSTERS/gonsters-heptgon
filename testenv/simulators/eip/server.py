"""Minimal EtherNet/IP (CIP) test server with scripted tags and a request log.

Speaks RegisterSession and SendRRData: Read Tag, Multiple Service Packet, Unconnected Send and
the symbol list (Get Instance Attribute List of class 0x6B).
Every CIP service is logged as JSON on stdout; any other service is logged with "WRITE": true, so
the Heptgon read-only proof can fail on it. Fidelity: written for this project from the protocol
description, by the same author as the connector. It says nothing about a real controller.
"""
import argparse
import json
import socketserver
import struct


def logix_string(text):
    return struct.pack("<HHI", 0x02A0, 0x0FCE, len(text)) + text.ljust(82, b"\0") + b"\0\0"


def typed(code, fmt, value):
    return struct.pack("<H" + fmt, code, value)


# Tag path as a string of names and [indexes] to type and data.
TAGS = {
    "Real": typed(0xCA, "f", 12.5),
    "Int": typed(0xC3, "h", -1234),
    "Dint": typed(0xC4, "i", -100000),
    "Lint": typed(0xC5, "q", -5000000000),
    "Lreal": typed(0xCB, "d", 2.25),
    "Flag": typed(0xC1, "B", 1),
    "Word": typed(0xC4, "i", 0x200),
    "Name": logix_string(b"hello"),
    "Line[3].Count": typed(0xC4, "i", 77),
    "Program:Main.Speed": typed(0xC3, "h", 1500),
}


def log(rec):
    print(json.dumps(rec), flush=True)


def tag_of(path):
    name, i = "", 0
    while i < len(path):
        kind = path[i]
        if kind == 0x91:
            n = path[i + 1]
            name += ("." if name else "") + path[i + 2:i + 2 + n].decode("ascii")
            i += 2 + n + n % 2
        elif kind == 0x28:
            name += f"[{path[i + 1]}]"
            i += 2
        elif kind == 0x29:
            name += f"[{struct.unpack_from('<H', path, i + 2)[0]}]"
            i += 4
        else:
            raise ValueError("segment")
    return name


# Symbol lists by scope: instance, name, type. A struct, a system tag and a program are included.
SYMBOLS = {
    "": [(1, "Real", 0x00CA), (2, "Int", 0x00C3), (3, "Name", 0x8FCE), (5, "Line", 0xA123),
         (8, "Counts", 0x20C4), (9, "__internal", 0x00C4), (12, "Hidden", 0x10C4),
         (20, "Program:Main", 0x1068), (21, "Flag", 0x00C1)],
    "Program:Main": [(1, "Speed", 0x00C3)],
}
PAGE = 3


def cip(msg, depth=0):
    service, words = msg[0], msg[1]
    path, data = msg[2:2 + words * 2], msg[2 + words * 2:]
    reply = bytes([service | 0x80, 0])
    if service == 0x52 and path == b"\x20\x06\x24\x01" and depth == 0:
        size = struct.unpack_from("<H", data, 2)[0]
        log({"service": service})
        return cip(data[4:4 + size], 1)
    if service == 0x0A and path == b"\x20\x02\x24\x01" and depth < 2:
        count = struct.unpack_from("<H", data)[0]
        offsets = list(struct.unpack_from(f"<{count}H", data, 2)) + [len(data)]
        log({"service": service, "count": count})
        replies = [cip(data[offsets[i]:offsets[i + 1]], 2) for i in range(count)]
        out, at = struct.pack("<H", count), 2 + 2 * count
        for r in replies:
            out += struct.pack("<H", at)
            at += len(r)
        status = 0x1E if any(r[2] for r in replies) else 0
        return reply + bytes([status, 0]) + out + b"".join(replies)
    if service == 0x55:
        scope = tag_of(path[:-6]) if len(path) > 6 else ""
        start = struct.unpack_from("<H", path, len(path) - 2)[0]
        log({"service": service, "scope": scope, "start": start})
        entries = [e for e in SYMBOLS.get(scope, []) if e[0] >= start]
        out = b"".join(struct.pack("<IH", i, len(n)) + n.encode() + struct.pack("<H", t)
                       for i, n, t in entries[:PAGE])
        return reply + bytes([6 if len(entries) > PAGE else 0, 0]) + out
    if service == 0x4C:
        name = tag_of(path)
        log({"service": service, "tag": name})
        if name not in TAGS:
            return reply + b"\x04\x00"
        return reply + b"\x00\x00" + TAGS[name]
    log({"service": service, "WRITE": True})
    return reply + b"\x08\x00"


class Handler(socketserver.StreamRequestHandler):
    def handle(self):
        while len(head := self.rfile.read(24)) == 24:
            command, length, session = struct.unpack_from("<HHI", head)
            body = self.rfile.read(length)
            if command == 0x65:
                session, out = 0x1234, body
            elif command == 0x6F:
                size = struct.unpack_from("<H", body, 14)[0]
                answer = cip(body[16:16 + size])
                out = struct.pack("<IHHHHHH", 0, 0, 2, 0, 0, 0xB2, len(answer)) + answer
            else:
                return
            self.wfile.write(struct.pack("<HHII", command, len(out), session, 0) + head[12:20] + bytes(4) + out)


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


ap = argparse.ArgumentParser()
ap.add_argument("--port", type=int, default=44818)
a = ap.parse_args()
with Server(("0.0.0.0", a.port), Handler) as srv:
    log({"event": "start", "port": a.port})
    srv.serve_forever()
