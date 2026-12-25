"""Minimal HTTP test server that serves one JSON document and logs every request.

Every request is logged as JSON on stdout. Any request that is not GET is logged with
"WRITE": true, so the Heptgon read-only proof can fail on it, and is answered with 405.
"""
import argparse
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

DOCUMENT = json.dumps(
    {
        "press": {
            "temp": 12.5,
            "count": -1234,
            "total": 4000000000,
            "running": True,
            "state": "auto",
            "none": None,
        },
        "list": [7],
    }
).encode()


class Handler(BaseHTTPRequestHandler):
    def handle_one_request(self):
        self.raw_requestline = self.rfile.readline(4096)
        if not self.raw_requestline or not self.parse_request():
            self.close_connection = True
            return
        record = {"method": self.command, "path": self.path}
        status, body = 200, DOCUMENT
        if self.command != "GET":
            record["WRITE"] = True
            status, body = 405, b""
        print(json.dumps(record), flush=True)
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
        self.close_connection = True

    def log_message(self, *args):
        pass


ap = argparse.ArgumentParser()
ap.add_argument("--port", type=int, default=8080)
a = ap.parse_args()
with ThreadingHTTPServer(("0.0.0.0", a.port), Handler) as srv:
    print(json.dumps({"event": "start", "port": a.port}), flush=True)
    srv.serve_forever()
