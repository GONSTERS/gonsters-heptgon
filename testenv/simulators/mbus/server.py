"""Two M-Bus meters behind a transparent TCP gateway (stdlib only), for tests.

Meter 1: heat meter. Meter 2: electricity meter with a temporary error flag.
Logs one JSON line per request; "WRITE": true for anything but SND_NKE and REQ_UD2."""
import json
import socketserver
import struct

RECORDS = {
    1: (0x00, bytes([0x04, 0x03]) + struct.pack("<i", 12345)  # energy, Wh
        + bytes([0x02, 0x5A]) + struct.pack("<h", 215)  # flow temperature, 0.1 C
        + bytes([0x0C, 0x14, 0x34, 0x12, 0x00, 0x00])),  # volume, BCD, 0.01 m3
    2: (0x10, bytes([0x02, 0xFD, 0x48]) + struct.pack("<h", 2294)  # 0.1 V
        + bytes([0x04, 0x2B]) + struct.pack("<i", -1500)),  # power, W
}


def response(address):
    status, records = RECORDS[address]
    header = bytes([0x78, 0x56, 0x34, 0x12, 0x24, 0x40, 0x01, 0x04, 0x55, status, 0, 0])
    body = bytes([0x08, address, 0x72]) + header + records
    return bytes([0x68, len(body), len(body), 0x68]) + body + bytes([sum(body) & 0xFF, 0x16])


class Handler(socketserver.BaseRequestHandler):
    def handle(self):
        data = b""
        while True:
            try:
                part = self.request.recv(256)
            except ConnectionError:
                return
            if not part:
                return
            data += part
            while len(data) >= 5:
                frame, data = data[:5], data[5:]
                control, address = frame[1], frame[2]
                known = frame[0] == 0x10 and control in (0x40, 0x5B, 0x7B)
                print(json.dumps({"control": control, "address": address, "WRITE": not known}), flush=True)
                if not known or address not in RECORDS:
                    continue
                self.request.sendall(b"\xe5" if control == 0x40 else response(address))


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


if __name__ == "__main__":
    Server(("0.0.0.0", 10001), Handler).serve_forever()
