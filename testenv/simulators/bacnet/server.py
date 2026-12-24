"""Minimal BACnet/IP test device with scripted objects and a request log.

Answers ReadProperty of its device object and ReadPropertyMultiple of present value and status
flags. Every request is logged as JSON on stdout; any other service (a write, device control,
time synchronisation) is logged with "WRITE": true, so the Heptgon read-only proof can fail on it.
Fidelity: written for this project, by the same author as the connector. It says nothing about a
real BACnet device.
"""
import argparse
import json
import socketserver
import struct


def real(v):
    return b"\x44" + struct.pack(">f", v)


# (object type, instance): (application encoded present value, status flag bits)
OBJECTS = {
    (0, 1): (real(12.5), 0),
    (0, 2): (real(1.0), 0x40),       # fault
    (2, 1): (real(-5.0), 0),
    (3, 1): (b"\x91\x01", 0),        # binary input active
    (13, 1): (b"\x21\x03", 0),       # multi state input
}


def log(rec):
    print(json.dumps(rec), flush=True)


def answer(d):
    if len(d) < 10 or d[0] != 0x81 or d[6] >> 4 != 0:
        return None
    invoke, service, p = d[8], d[9], d[10:]
    kind = 0x30
    rec = {"service": service}
    if service == 12:
        body = p[:5] + b"\x19\x4b\x3e\xc4\x02\x00\x00\x01\x3f"
    elif service == 14 and len(p) >= 5:
        oid = struct.unpack_from(">I", p, 1)[0]
        key = (oid >> 22, oid & 0x3FFFFF)
        rec["object"] = key
        if key not in OBJECTS:
            kind, body = 0x50, b"\x91\x01\x91\x1f"
        else:
            value, flags = OBJECTS[key]
            body = p[:5] + b"\x1e\x29\x55\x4e" + value + b"\x4f\x29\x6f\x4e\x82\x04" + bytes([flags]) + b"\x4f\x1f"
    else:
        rec["WRITE"] = True
        kind, body = 0x60, b""
    log(rec)
    apdu = b"\x01\x00" + bytes([kind, invoke, service]) + body
    return b"\x81\x0a" + struct.pack(">H", len(apdu) + 4) + apdu


class Udp(socketserver.BaseRequestHandler):
    def handle(self):
        data, sock = self.request
        if (reply := answer(data)) is not None:
            sock.sendto(reply, self.client_address)


ap = argparse.ArgumentParser()
ap.add_argument("--port", type=int, default=47808)
a = ap.parse_args()
with socketserver.ThreadingUDPServer(("0.0.0.0", a.port), Udp) as srv:
    log({"event": "start", "port": a.port})
    srv.serve_forever()
