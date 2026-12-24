"""Minimal DNP3 outstation over TCP for tests (stdlib only). Fixed values, class 0 read.

Logs one JSON line per request; "WRITE": true for any function other than read or confirm.
Not a conformance implementation."""
import json
import socketserver
import struct

OUTSTATION = 10


def crc(data):
    c = 0
    for b in data:
        c ^= b
        for _ in range(8):
            c = (c >> 1) ^ 0xA6BC if c & 1 else c >> 1
    return struct.pack("<H", ~c & 0xFFFF)


def frame(control, destination, source, user):
    head = b"\x05\x64" + struct.pack("<BBHH", 5 + len(user), control, destination, source)
    blocks = b"".join(user[i : i + 16] + crc(user[i : i + 16]) for i in range(0, len(user), 16))
    return head + crc(head) + blocks


def objects():
    """g1v2 flags, g30v1 int32, g30v5 float, g20v1 counter, g40v1 output status."""
    on = 0x01
    out = bytes([1, 2, 0x00, 0, 1, on | 0x80, on])
    out += bytes([30, 1, 0x00, 0, 0]) + struct.pack("<Bi", on, -1234)
    out += bytes([30, 5, 0x00, 1, 1]) + struct.pack("<Bf", on, 21.5)
    out += bytes([30, 1, 0x00, 2, 2]) + struct.pack("<Bi", 0, 0)  # offline
    out += bytes([20, 1, 0x00, 0, 0]) + struct.pack("<BI", on, 4000000000)
    out += bytes([40, 1, 0x00, 0, 0]) + struct.pack("<Bi", on, 7)
    return out


class Handler(socketserver.BaseRequestHandler):
    def read(self, n):
        data = b""
        while len(data) < n:
            part = self.request.recv(n - len(data))
            if not part:
                raise EOFError
            data += part
        return data

    def handle(self):
        transport = 0
        try:
            while True:
                head = self.read(10)
                if head[:2] != b"\x05\x64" or crc(head[:8]) != head[8:]:
                    return
                length, control, destination, source = struct.unpack("<BBHH", head[2:8])
                n = length - 5
                body = self.read(n + 2 * ((n + 15) // 16))
                user = b"".join(body[i : i + 18][:-2] for i in range(0, len(body), 18))
                if destination != OUTSTATION or control & 0x0F != 4 or len(user) < 3:
                    continue
                sequence, function = user[1] & 0x0F, user[2]
                print(json.dumps({"function": function, "WRITE": function not in (0, 1)}), flush=True)
                if function != 1:
                    continue
                app = bytes([0xC0 | sequence, 0x81, 0, 0]) + objects()
                segment = bytes([0xC0 | transport]) + app
                transport = (transport + 1) & 0x3F
                self.request.sendall(frame(0x44, source, OUTSTATION, segment))
        except (EOFError, ConnectionError):
            pass


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


if __name__ == "__main__":
    Server(("0.0.0.0", 20000), Handler).serve_forever()
