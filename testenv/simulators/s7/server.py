"""Snap7 server with scripted DB1, merker, input and output areas, and an event log.

Every client request the library reports is logged as JSON on stdout. A write or control request
is logged with "WRITE": true so the Heptgon read-only proof can fail on it.
Fidelity: Snap7 emulates S7comm on a server. It says nothing about S7-1200/1500 PUT/GET access
settings, optimised blocks, or firmware behaviour.
"""
import argparse
import ctypes
import json
import struct
import time

import snap7
from snap7.server import Server

ap = argparse.ArgumentParser()
ap.add_argument("--port", type=int, default=1102)
a = ap.parse_args()

db1 = (ctypes.c_ubyte * 256)()
struct.pack_into(">f", db1, 0, 12.5)       # DB1.DBD0  real
struct.pack_into(">h", db1, 4, -1234)      # DB1.DBW4  int
struct.pack_into(">H", db1, 6, 65000)      # DB1.DBW6  word
struct.pack_into(">i", db1, 8, -100000)    # DB1.DBD8  dint
struct.pack_into(">I", db1, 12, 4000000000)  # DB1.DBD12 dword
db1[16] = 0b00000101                       # DB1.DBX16.0 and .2 set
mk = (ctypes.c_ubyte * 64)()
struct.pack_into(">h", mk, 0, 77)          # MW0
pe = (ctypes.c_ubyte * 8)()
pe[0] = 0b00000011                         # I0.0 I0.1
pa = (ctypes.c_ubyte * 8)()
pa[0] = 0b00000001                         # Q0.0

srv = Server(log=False)
srv.register_area(snap7.SrvArea.DB, 1, db1)
srv.register_area(snap7.SrvArea.MK, 0, mk)
srv.register_area(snap7.SrvArea.PE, 0, pe)
srv.register_area(snap7.SrvArea.PA, 0, pa)
srv.start(tcp_port=a.port)
print(json.dumps({"event": "start", "port": a.port}), flush=True)
WRITE_MARKERS = ("write", "wrt", "set", "download", "plc stop", "plc start", "cold", "copy ram")
try:
    while True:
        while (ev := srv.pick_event()) is not None:
            text = srv.event_text(ev)
            rec = {"event": text}
            if any(m in text.lower() for m in WRITE_MARKERS):
                rec["WRITE"] = True
            print(json.dumps(rec), flush=True)
        time.sleep(0.05)
except KeyboardInterrupt:
    srv.stop()
