"""Independent Sparkplug B decoder and primary host simulator.

  sp_tool.py decode --host H --port P [--seconds S] [--count N]
  sp_tool.py host   --host H --port P --host-id ID [--seconds S] [--rebirth-after S]
                    [--send-dcmd] [--send-bad-ncmd] [--offline-after S]

Both subscribe to spBv1.0/#, decode every payload with the official Eclipse protobuf
definition, print one JSON line per message and, last, one summary line
{"summary": {...}, "violations": [...]}. Exit status 1 if the stream breaks a rule of validator.py.
Test tooling only. It never writes to anything but the broker it is pointed at.
"""

from __future__ import annotations

import argparse
import json
import sys
import threading
import time

import paho.mqtt.client as mqtt

import sparkplug_b_pb2 as pb
from validator import Validator, metric_value


def metric_json(m):
    out = {}
    for f in ("name", "alias", "timestamp", "datatype", "is_historical", "is_null"):
        if m.HasField(f):
            out[f] = getattr(m, f)
    v = metric_value(m)
    if v is not None:
        out["value"] = v.hex() if isinstance(v, bytes) else v
    if m.HasField("properties"):
        p = m.properties
        out["properties"] = {k: metric_value_prop(x) for k, x in zip(p.keys, p.values)}
    return out


def metric_value_prop(pv):
    kind = pv.WhichOneof("value")
    return None if kind is None else getattr(pv, kind)


def decode(payload: bytes):
    p = pb.Payload()
    p.ParseFromString(payload)
    return p


def payload_json(p):
    out = {"metrics": [metric_json(m) for m in p.metrics]}
    for f in ("timestamp", "seq", "uuid"):
        if p.HasField(f):
            out[f] = getattr(p, f)
    return out


class Run:
    def __init__(self, args):
        self.args = args
        self.v = Validator()
        self.lock = threading.Lock()
        self.count = 0
        self.done = threading.Event()
        self.undecodable = 0
        self.client = mqtt.Client(
            mqtt.CallbackAPIVersion.VERSION2,
            client_id=f"sp-tool-{int(time.time() * 1000) % 10**9}",
        )
        self.client.on_connect = self.on_connect
        self.client.on_message = self.on_message

    def state(self, online: bool):
        body = json.dumps({"online": online, "timestamp": int(time.time() * 1000)})
        self.client.publish(f"spBv1.0/STATE/{self.args.host_id}", body, qos=1, retain=True)

    def on_connect(self, client, userdata, flags, rc, props=None):
        client.subscribe("spBv1.0/#", qos=1)
        if self.args.cmd == "host":
            self.state(True)

    def on_message(self, client, userdata, msg):
        parts = msg.topic.split("/")
        if len(parts) > 1 and parts[1] == "STATE":
            print(json.dumps({"topic": msg.topic, "state": msg.payload.decode(errors="replace")}), flush=True)
            return
        try:
            p = decode(msg.payload)
        except Exception as e:  # noqa: BLE001 - report any decode failure
            with self.lock:
                self.undecodable += 1
                self.v.bad(f"{msg.topic}: payload does not decode: {e}")
            return
        with self.lock:
            self.v.feed(msg.topic, p)
            self.count += 1
            print(json.dumps({"topic": msg.topic, "retain": bool(msg.retain), **payload_json(p)}), flush=True)
            if self.args.count and self.count >= self.args.count:
                self.done.set()

    def command(self, mtype: str, node_topic: str, name: str, device: str | None = None):
        p = pb.Payload()
        p.timestamp = int(time.time() * 1000)
        m = p.metrics.add()
        m.name, m.datatype, m.boolean_value = name, pb.Boolean, True
        topic = f"spBv1.0/{node_topic}/{mtype}" + (f"/{device}" if device else "")
        self.client.publish(topic, p.SerializeToString(), qos=1)

    def first_node(self):
        with self.lock:
            for (g, n) in self.v.nodes:
                return f"{g}/{n}", n
        return None, None

    def run(self) -> int:
        a = self.args
        if a.cmd == "host":
            self.client.will_set(
                f"spBv1.0/STATE/{a.host_id}",
                json.dumps({"online": False, "timestamp": int(time.time() * 1000)}),
                qos=1,
                retain=True,
            )
        self.client.connect(a.host, a.port, keepalive=30)
        self.client.loop_start()
        start = time.time()
        sent_rebirth = sent_bad = False
        offline_done = False
        while not self.done.is_set() and time.time() - start < a.seconds:
            time.sleep(0.1)
            if a.cmd != "host":
                continue
            path, node = self.first_node()
            elapsed = time.time() - start
            if path and a.rebirth_after is not None and not sent_rebirth and elapsed >= a.rebirth_after:
                self.command("NCMD", path.split("/")[0] + "/" + node, "Node Control/Rebirth")
                sent_rebirth = True
            if path and (a.send_dcmd or a.send_bad_ncmd) and not sent_bad and elapsed >= 1:
                group = path.split("/")[0]
                if a.send_bad_ncmd:
                    self.command("NCMD", f"{group}/{node}", "Node Control/Next Server")
                if a.send_dcmd:
                    self.command("DCMD", f"{group}/{node}", "setpoint", device="any")
                sent_bad = True
            if a.offline_after is not None and not offline_done and elapsed >= a.offline_after:
                self.state(False)
                offline_done = True
        if a.cmd == "host":
            self.state(False)
            time.sleep(0.2)
        self.client.loop_stop()
        self.client.disconnect()
        with self.lock:
            print(
                json.dumps({"summary": {"messages": self.count, "types": self.v.counts}, "violations": self.v.violations}),
                flush=True,
            )
            return 1 if self.v.violations else 0


def replay(path: str, show: bool = False) -> int:
    """Checks a capture file with the same validator, without a broker."""
    v = Validator()
    count = 0
    with open(path, encoding="utf-8") as f:
        for line in f:
            topic, _, hexa = line.rstrip("\n").partition("|")
            if not topic.startswith("spBv1.0/") or topic.split("/")[1] == "STATE":
                continue
            try:
                p = decode(bytes.fromhex(hexa))
            except Exception as e:  # noqa: BLE001 - report any decode failure
                v.bad(f"{topic}: payload does not decode: {e}")
                continue
            v.feed(topic, p)
            count += 1
            if show:
                print(json.dumps({"topic": topic, **payload_json(p)}), flush=True)
    print(json.dumps({"summary": {"messages": count, "types": v.counts}, "violations": v.violations}), flush=True)
    return 1 if v.violations else 0


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("cmd", choices=["decode", "host", "replay"])
    ap.add_argument("--host", default="127.0.0.1")
    ap.add_argument("--port", type=int, default=1883)
    ap.add_argument("--seconds", type=float, default=10)
    ap.add_argument("--count", type=int, default=0, help="stop after N decoded messages")
    ap.add_argument("--host-id", default="heptgon-test-host")
    ap.add_argument("--rebirth-after", type=float, default=None)
    ap.add_argument("--send-dcmd", action="store_true")
    ap.add_argument("--send-bad-ncmd", action="store_true")
    ap.add_argument("--offline-after", type=float, default=None)
    ap.add_argument("--print", action="store_true", help="replay: print every decoded message as a JSON line")
    ap.add_argument("--file", help="replay: lines of 'topic|hex payload' (mosquitto_sub -F '%%t|%%x')")
    args = ap.parse_args(argv)
    if args.cmd == "replay":
        return replay(args.file, args.print)
    return Run(args).run()


if __name__ == "__main__":
    sys.exit(main())
