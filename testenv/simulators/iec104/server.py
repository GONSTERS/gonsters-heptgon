"""Minimal IEC 60870-5-104 controlled station with scripted objects and a request log.

Answers STARTDT, TESTFR and general interrogation. Every data frame received is logged as JSON on
stdout; any other message type (a command, clock sync, reset) is logged with "WRITE": true, so the
Heptgon read-only proof can fail on it. Fidelity: written for this project from the protocol
description, by the same author as the connector. It says nothing about a real station.
"""
import argparse
import json
import socketserver
import struct

# type id -> [(object address, element bytes)]
OBJECTS = {
    1: [(100, b"\x01"), (101, b"\x00")],                  # single points
    3: [(200, b"\x02")],                                  # double point: on
    11: [(300, struct.pack("<hB", -1234, 0))],            # scaled
    13: [(400, struct.pack("<fB", 12.5, 0)), (401, struct.pack("<fB", 1.0, 0x80))],
    15: [(500, struct.pack("<iB", 4711, 0))],             # counter
}


def log(rec):
    print(json.dumps(rec), flush=True)


class Handler(socketserver.StreamRequestHandler):
    def send_asdu(self, type_id, cause, ca, payload, count=1):
        asdu = struct.pack("<BBBBH", type_id, count, cause, 0, ca) + payload
        control = struct.pack("<HH", self.sent << 1, self.received << 1)
        self.sent += 1
        self.wfile.write(bytes([0x68, 4 + len(asdu)]) + control + asdu)

    def handle(self):
        self.sent = self.received = 0
        while len(head := self.rfile.read(2)) == 2 and head[0] == 0x68:
            body = self.rfile.read(head[1])
            if body[0] == 0x07:
                self.wfile.write(b"\x68\x04\x0b\x00\x00\x00")
            elif body[0] == 0x43:
                self.wfile.write(b"\x68\x04\x83\x00\x00\x00")
            elif body[0] & 1 == 0:
                self.received += 1
                type_id, _, cause, _, ca = struct.unpack_from("<BBBBH", body, 4)
                if type_id != 100 or cause != 6:
                    log({"type": type_id, "cause": cause, "WRITE": True})
                    continue
                log({"type": type_id, "ca": ca})
                self.send_asdu(100, 7, ca, b"\0\0\0\x14")
                for kind, items in OBJECTS.items():
                    payload = b"".join(a.to_bytes(3, "little") + e for a, e in items)
                    self.send_asdu(kind, 20, ca, payload, len(items))
                self.send_asdu(100, 10, ca, b"\0\0\0\x14")


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


ap = argparse.ArgumentParser()
ap.add_argument("--port", type=int, default=2404)
a = ap.parse_args()
with Server(("0.0.0.0", a.port), Handler) as srv:
    log({"event": "start", "port": a.port})
    srv.serve_forever()
