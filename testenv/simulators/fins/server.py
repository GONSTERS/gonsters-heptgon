"""Minimal FINS test server over TCP and UDP with scripted memory and a request log.

Every command is logged as JSON on stdout. Any command other than Memory Area Read (0101) is logged
with "WRITE": true, so the Heptgon read-only proof can fail on it, and is answered with an end code.
Fidelity: written for this project from the protocol description, by the same author as the
connector. It says nothing about the behaviour of a real Omron device.
"""
import argparse
import json
import socketserver
import struct
import threading

SIZE = 1024
# Word area code to words. A bit area code is the word code minus 0x80.
mem = {code: [0] * SIZE for code in (0x82, 0xB0, 0xB1, 0xB2)}
words = struct.unpack("<8H", struct.pack("<fhHiI", 12.5, -1234, 65000, -100000, 4000000000))
mem[0x82][:8] = words                        # D0 float, D2 int16, D3 uint16, D4 int32, D6 uint32
mem[0x82][8:11] = struct.unpack(">3H", b"hello\0")   # D8 text, first character in the high byte
mem[0x82][11] = 4                            # D11.02
mem[0xB0][0] = 0b101                         # CIO0.00 and CIO0.02


def answer(f):
    if len(f) < 12 or f[0] & 0x40:
        return None
    command = f[10:12]
    rec = {"command": command.hex()}
    end, data = 0, b""
    if command != b"\x01\x01" or len(f) != 18:
        end = 0x0401
    else:
        area, word, bit, count = struct.unpack_from(">BHBH", f, 12)
        rec.update(area=area, word=word, bit=bit, count=count)
        bits = area < 0x80
        code = (0x82 if area == 0x02 else area + 0x80) if bits else area
        first = word * 16 + bit if bits else word
        limit = SIZE * 16 if bits else SIZE
        if code not in mem:
            end = 0x1101
        elif first + count > limit:
            end = 0x1104
        elif bits:
            data = bytes(mem[code][n // 16] >> (n % 16) & 1 for n in range(first, first + count))
        else:
            data = struct.pack(f">{count}H", *mem[code][first:first + count])
    if command != b"\x01\x01":
        rec["WRITE"] = True
    print(json.dumps(rec), flush=True)
    header = bytes([0xC0, 0, 2]) + f[6:9] + f[3:6] + f[9:10]
    return header + command + struct.pack(">H", end) + data


class Tcp(socketserver.StreamRequestHandler):
    def handle(self):
        while len(head := self.rfile.read(16)) == 16 and head[:4] == b"FINS":
            length, command = struct.unpack_from(">II", head, 4)
            if not 8 <= length <= 2048:
                return
            body = self.rfile.read(length - 8)
            if command == 0:
                kind, reply = 1, struct.pack(">II", 9, 1)
            else:
                kind, reply = 2, answer(body)
            if reply is None:
                return
            self.wfile.write(b"FINS" + struct.pack(">III", len(reply) + 8, kind, 0) + reply)


class Udp(socketserver.BaseRequestHandler):
    def handle(self):
        data, sock = self.request
        if (reply := answer(data)) is not None:
            sock.sendto(reply, self.client_address)


class TcpServer(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


ap = argparse.ArgumentParser()
ap.add_argument("--port", type=int, default=9600)
a = ap.parse_args()
udp = socketserver.ThreadingUDPServer(("0.0.0.0", a.port), Udp)
threading.Thread(target=udp.serve_forever, daemon=True).start()
with TcpServer(("0.0.0.0", a.port), Tcp) as srv:
    print(json.dumps({"event": "start", "port": a.port}), flush=True)
    srv.serve_forever()
