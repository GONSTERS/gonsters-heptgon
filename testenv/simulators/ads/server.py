"""Minimal ADS (AMS/TCP) test server with scripted variables and a request log.

Answers "symbol information by name", "sum read" and the two symbol uploads only. Every request is logged as JSON on
stdout; anything else (Write, Write Control, another index group) is logged with "WRITE": true, so
the Heptgon read-only proof can fail on it. Fidelity: written for this project from the protocol
description, by the same author as the connector. It says nothing about a real TwinCAT system.
"""
import argparse
import json
import socketserver
import struct

# name: (ADS type, bytes)
SYMBOLS = {
    "MAIN.Real": (4, struct.pack("<f", 12.5)),
    "MAIN.Int": (2, struct.pack("<h", -1234)),
    "MAIN.Dint": (3, struct.pack("<i", -100000)),
    "MAIN.Lreal": (5, struct.pack("<d", 2.25)),
    "MAIN.Name": (30, b"hello".ljust(81, b"\0")),
    "MAIN.Flag": (33, b"\x01"),
}
NAMES = list(SYMBOLS)
GROUP = 0x4020


def log(rec):
    print(json.dumps(rec), flush=True)


def symbol_list():
    out = b""
    for i, name in enumerate(NAMES + ["MAIN.Motor"]):
        # MAIN.Motor is a structure (type 65): a browse leaves it out.
        kind, value = SYMBOLS.get(name, (65, bytes(8)))
        text = name.encode() + b"\0"
        out += struct.pack("<IIIIIIHHH", 30 + len(text) + 2, GROUP, i, len(value), kind, 0,
                           len(text) - 1, 0, 0) + text + b"\0\0"
    return out


def answer(command, data):
    """Returns the ADS result code and payload of a Read or ReadWrite request."""
    if command == 2 and len(data) == 12:
        group = struct.unpack_from("<I", data)[0]
        if group == 0xF00C:
            log({"command": command, "group": group})
            return 0, struct.pack("<II", len(NAMES) + 1, len(symbol_list()))
        if group == 0xF00B:
            log({"command": command, "group": group})
            return 0, symbol_list()
    if command != 9 or len(data) < 16:
        log({"command": command, "WRITE": True})
        return 0x701, b""
    group, offset, _, size = struct.unpack_from("<IIII", data)
    write = data[16:16 + size]
    if group == 0xF009:
        name = write.rstrip(b"\0").decode("ascii", "replace")
        log({"command": command, "group": group, "name": name})
        if name not in SYMBOLS:
            return 0x710, b""
        kind, value = SYMBOLS[name]
        entry = struct.pack("<IIIIII HHH", 30 + 3, GROUP, NAMES.index(name), len(value), kind, 0, 0, 0, 0)
        return 0, entry + b"\0\0\0"
    if group == 0xF080:
        log({"command": command, "group": group, "count": offset})
        codes, values = b"", b""
        for i in range(offset):
            item_group, item, length = struct.unpack_from("<III", write, 12 * i)
            value = SYMBOLS[NAMES[item]][1] if item_group == GROUP and item < len(NAMES) else None
            codes += struct.pack("<I", 0 if value else 0x702)
            values += (value or bytes(length))[:length].ljust(length, b"\0")
        return 0, codes + values
    log({"command": command, "group": group, "WRITE": True})
    return 0x702, b""


class Handler(socketserver.StreamRequestHandler):
    def handle(self):
        while len(head := self.rfile.read(38)) == 38:
            length = struct.unpack_from("<I", head, 26)[0]
            if length > 65536:
                return
            data = self.rfile.read(length)
            command, invoke = struct.unpack_from("<H", head, 22)[0], head[34:38]
            code, payload = answer(command, data)
            body = struct.pack("<II", code, len(payload)) + payload
            header = head[14:22] + head[6:14] + struct.pack("<HHII", command, 5, len(body), 0) + invoke
            self.wfile.write(struct.pack("<HI", 0, len(header) + len(body)) + header + body)


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


ap = argparse.ArgumentParser()
ap.add_argument("--port", type=int, default=48898)
a = ap.parse_args()
with Server(("0.0.0.0", a.port), Handler) as srv:
    log({"event": "start", "port": a.port})
    srv.serve_forever()
