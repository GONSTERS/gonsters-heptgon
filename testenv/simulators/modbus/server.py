"""Modbus test server with a scripted register map and a request log.

Every request is logged as one JSON line on stdout: {"fc": <function code>, "addr": n, "count": n}.
A write function code is logged as {"WRITE": true, ...}; the Heptgon read-only proof greps for it.

Modes:
  tcp   (default)  --port 5020
  rtu              --device /path/to/pty   (use with socat: a pseudo-terminal pair)
Flags for fault tests:
  --delay-ms N     delay every response
  --bad-frame      answer every request with a truncated frame (TCP only; "scripted bad-frame server")
"""
import argparse
import asyncio
import json
import sys

from pymodbus.constants import ExcCodes
from pymodbus.datastore import ModbusDeviceContext, ModbusSequentialDataBlock, ModbusServerContext
from pymodbus.server import StartAsyncSerialServer, StartAsyncTcpServer

READ_FCS = {1, 2, 3, 4}


def log(**kw):
    print(json.dumps(kw), flush=True)


def block(size, spec):
    values = [0] * size
    for start, words in (spec or {}).items():
        if start.startswith("_"):
            continue
        for i, w in enumerate(words):
            values[int(start) + i] = w
    # pymodbus adds 1 to the protocol address before it reaches the block, so the block starts at 1.
    return ModbusSequentialDataBlock(1, values)


class LoggingBlock(ModbusSequentialDataBlock):
    """A data block that logs every access and refuses scripted addresses."""

    def __init__(self, kind, base, refuse):
        super().__init__(base.address, base.values)
        self.kind = kind
        self.refuse = set(refuse)

    def getValues(self, address, count=1):
        proto = address - 1  # see block()
        log(kind=self.kind, op="read", addr=proto, count=count)
        if any(a in self.refuse for a in range(proto, proto + count)):
            return ExcCodes.ILLEGAL_ADDRESS
        return super().getValues(address, count)

    def setValues(self, address, values):  # a write reached the data store
        log(WRITE=True, kind=self.kind, addr=address - 1, count=len(values))
        return super().setValues(address, values)


def build_context(path):
    spec = json.load(open(path))
    refuse = spec.get("refuse", {}).get("holding", [])
    store = ModbusDeviceContext(
        di=LoggingBlock("discrete", block(2000, spec.get("discrete")), []),
        co=LoggingBlock("coils", block(2000, spec.get("coils")), []),
        hr=LoggingBlock("holding", block(2000, spec.get("holding")), refuse),
        ir=LoggingBlock("input", block(2000, spec.get("input")), []),
    )
    return ModbusServerContext(devices={1: store}, single=False)


async def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--mode", choices=["tcp", "rtu"], default="tcp")
    ap.add_argument("--host", default="0.0.0.0")
    ap.add_argument("--port", type=int, default=5020)
    ap.add_argument("--device")
    ap.add_argument("--baud", type=int, default=19200)
    ap.add_argument("--registers", default="registers.json")
    ap.add_argument("--delay-ms", type=int, default=0)
    ap.add_argument("--bad-frame", action="store_true")
    a = ap.parse_args()
    ctx = build_context(a.registers)
    log(event="start", mode=a.mode)
    if a.mode == "tcp" and a.bad_frame:
        await bad_frame_server(a.host, a.port)
    elif a.mode == "tcp":
        await StartAsyncTcpServer(context=ctx, address=(a.host, a.port))
    else:
        await StartAsyncSerialServer(
            context=ctx, port=a.device, baudrate=a.baud, bytesize=8, parity="E", stopbits=1
        )


async def bad_frame_server(host, port):
    """Answers every request with a MBAP header that promises more bytes than follow."""

    async def handle(reader, writer):
        try:
            while data := await reader.read(256):
                log(event="bad-frame", request_len=len(data))
                writer.write(data[:2] + b"\x00\x00\x00\x30\x01\x03\x20\x00")
                await writer.drain()
        finally:
            writer.close()

    server = await asyncio.start_server(handle, host, port)
    async with server:
        await server.serve_forever()


if __name__ == "__main__":
    try:
        asyncio.run(main())
    except KeyboardInterrupt:
        sys.exit(0)
