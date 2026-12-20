"""Scripted MQTT publisher for the MQTT ingest tests (test tooling only).

Publishes, every --interval seconds, a counter and a JSON object on fixed topics:
  plant/line1/counter      plain number
  plant/line1/temp         {"value": 21.5, "unit": "C", "nested": {"x": 1}}
  plant/line1/flag         true / false
  plant/line1/text         plain string
  plant/line1/bad          not json at all (the connector must report bad quality, not crash)
With --retain the last values stay on the broker so a late subscriber gets them at once.
"""
import argparse
import json
import time

import paho.mqtt.client as mqtt

ap = argparse.ArgumentParser()
ap.add_argument("--host", default="mosquitto")
ap.add_argument("--port", type=int, default=1883)
ap.add_argument("--interval", type=float, default=1.0)
ap.add_argument("--retain", action="store_true")
ap.add_argument("--count", type=int, default=0, help="stop after N rounds (0 = forever)")
a = ap.parse_args()

c = mqtt.Client(mqtt.CallbackAPIVersion.VERSION2, client_id="heptgon-test-publisher")
c.connect(a.host, a.port)
c.loop_start()
n = 0
while a.count == 0 or n < a.count:
    n += 1
    for topic, payload in [
        ("plant/line1/counter", str(n)),
        ("plant/line1/temp", json.dumps({"value": 20 + (n % 10) / 2, "unit": "C", "nested": {"x": n}})),
        ("plant/line1/flag", "true" if n % 2 else "false"),
        ("plant/line1/text", f"round-{n}"),
        ("plant/line1/bad", "{not json"),
    ]:
        c.publish(topic, payload, qos=1, retain=a.retain)
    time.sleep(a.interval)
c.loop_stop()
c.disconnect()
