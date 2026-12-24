"""Minimal SLMP (MC protocol) 3E binary test server with scripted devices and a request log.

Every request is logged as JSON on stdout. Any command other than batch read is logged with
"WRITE": true, so the Heptgon read-only proof can fail on it, and is answered with an end code.
Fidelity: written for this project from the protocol description, by the same author as the
connector. It says nothing about the behaviour of a real Mitsubishi or Keyence device.
"""
import argparse
import json
import socketserver
import struct

BATCH_READ = 0x0401
# Device code to number of devices that exist.
SIZES = {0xA8: 1024, 0x90: 1024, 0x9C: 1024}

mem = {code: [0] * size for code, size in SIZES.items()}
words = struct.unpack("<13H", struct.pack("<fhHiI5sxxxH", 12.5, -1234, 65000, -100000, 4000000000, b"hello", 5))
mem[0xA8][:13] = words          # D0 float, D2 int16, D3 uint16, D4 int32, D6 uint32, D8 text, D12 bits
mem[0x90][0] = mem[0x90][2] = 1  # M0, M2
mem[0x9C][0x1F] = 1              # X1F


class Handler(socketserver.StreamRequestHandler):
    def handle(self):
        while len(head := self.rfile.read(9)) == 9 and head[:2] == b"\x50\x00":
            body = self.rfile.read(struct.unpack_from("<H", head, 7)[0])
            if len(body) < 6:
                return
            _, command, sub = struct.unpack_from("<HHH", body)
            rec = {"command": command, "subcommand": sub}
            end, data = self.answer(command, sub, body[6:], rec)
            if command != BATCH_READ:
                rec["WRITE"] = True
            print(json.dumps(rec), flush=True)
            reply = b"\xd0\x00" + head[2:7] + struct.pack("<HH", len(data) + 2, end) + data
            self.wfile.write(reply)

    def answer(self, command, sub, args, rec):
        if command != BATCH_READ or sub not in (0, 1) or len(args) != 6:
            return 0xC059, b""
        first = int.from_bytes(args[:3], "little")
        code, count = args[3], int.from_bytes(args[4:], "little")
        rec.update(device=code, head=first, points=count)
        if code not in mem or first + count > SIZES[code]:
            return 0xC056, b""
        values = mem[code][first:first + count]
        if sub == 0:
            return 0, struct.pack(f"<{count}H", *values)
        pairs = values + [0] * (count % 2)
        return 0, bytes(pairs[i] << 4 | pairs[i + 1] for i in range(0, count, 2))


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


ap = argparse.ArgumentParser()
ap.add_argument("--port", type=int, default=5007)
a = ap.parse_args()
with Server(("0.0.0.0", a.port), Handler) as srv:
    print(json.dumps({"event": "start", "port": a.port}), flush=True)
    srv.serve_forever()
