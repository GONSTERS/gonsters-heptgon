"""Minimal MTConnect agent for tests (stdlib only): a fixed `current` document.

Logs one JSON line per request; "WRITE": true for anything but GET."""
import http.server
import json

DOCUMENT = b"""<?xml version="1.0" encoding="UTF-8"?>
<MTConnectStreams xmlns="urn:mtconnect.org:MTConnectStreams:2.0">
<Header instanceId="1" version="2.0" sender="test"/>
<Streams><DeviceStream name="mill" uuid="m1"><ComponentStream component="Controller">
<Samples><Position dataItemId="xpos" timestamp="2026-01-02T03:04:05.5Z">-12.25</Position></Samples>
<Events>
<PartCount dataItemId="parts" timestamp="2026-01-02T03:04:05Z">42</PartCount>
<Execution dataItemId="exec" timestamp="2026-01-02T03:04:05Z">ACTIVE</Execution>
<PowerState dataItemId="power" timestamp="2026-01-02T03:04:05Z">ON</PowerState>
<Program dataItemId="program" timestamp="2026-01-02T03:04:05Z">UNAVAILABLE</Program>
</Events>
<Condition><Fault dataItemId="system" timestamp="2026-01-02T03:04:05Z" type="SYSTEM">alarm</Fault></Condition>
</ComponentStream></DeviceStream></Streams></MTConnectStreams>
"""


class Handler(http.server.BaseHTTPRequestHandler):
    def log(self, write):
        print(json.dumps({"method": self.command, "path": self.path, "WRITE": write}), flush=True)

    def do_GET(self):
        self.log(False)
        if self.path not in ("/current", "/mill/current"):
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/xml")
        self.send_header("Content-Length", str(len(DOCUMENT)))
        self.end_headers()
        self.wfile.write(DOCUMENT)

    def do_POST(self):
        self.log(True)
        self.send_error(405)

    do_PUT = do_DELETE = do_PATCH = do_POST

    def log_message(self, *args):
        pass


if __name__ == "__main__":
    http.server.ThreadingHTTPServer(("0.0.0.0", 5000), Handler).serve_forever()
