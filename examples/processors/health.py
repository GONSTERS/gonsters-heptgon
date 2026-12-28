#!/usr/bin/python3
"""Example processor for Heptgon (experimental, docs/processors.md).

The first output is the mean of the numeric inputs; a second one, if configured, says whether that
mean is above the setting `threshold`. Needs `grpcio` and the two modules made from the protocol
file, next to this program.
"""

import os
import socket
import sys
import tempfile
import threading
from concurrent import futures

sys.path.insert(0, os.path.dirname(os.path.realpath(__file__)))

import grpc

import heptgon_plugin_v1_pb2 as pb
import heptgon_plugin_v1_pb2_grpc as rpc


def number(reading):
    kind = reading.value.WhichOneof("kind")
    if kind in ("boolean", "signed", "unsigned", "float"):
        return float(getattr(reading.value, kind))
    return None


class Health(rpc.PluginServicer):
    def __init__(self):
        self.outputs = 0
        self.threshold = 0.0

    def Hello(self, request, context):
        return pb.HelloReply(protocol=1, name="health", version="1", process=True)

    def Configure(self, request, context):
        self.outputs = len(request.points)
        self.threshold = float(request.settings.get("threshold", "0"))
        return pb.Empty()

    def Connect(self, request, context):
        return pb.Empty()

    def Disconnect(self, request, context):
        return pb.Empty()

    def Process(self, request, context):
        values = [x for x in map(number, request.inputs) if x is not None]
        if not values:
            bad = pb.Reading(quality=pb.QUALITY_BAD, reason=pb.REASON_TYPE_MISMATCH)
            return pb.ReadReply(readings=[bad] * self.outputs)
        mean = sum(values) / len(values)
        answers = [pb.Value(float=mean), pb.Value(boolean=mean > self.threshold)]
        readings = [pb.Reading(value=v, quality=pb.QUALITY_GOOD) for v in answers]
        return pb.ReadReply(readings=readings[: self.outputs])


def pump(source, target):
    """Copies bytes until one side closes."""
    try:
        while data := source.recv(65536):
            target.sendall(data)
    except OSError:
        pass
    finally:
        for end in (source, target):
            try:
                end.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass


def main():
    # The protocol has the program connect to the daemon and then serve on that connection. grpcio
    # can only listen, so it listens on a socket that only this user can reach, and the bytes of
    # the daemon's connection are carried over to it.
    directory = tempfile.mkdtemp(prefix="heptgon-health-")
    own = os.path.join(directory, "s")
    server = grpc.server(futures.ThreadPoolExecutor(max_workers=2))
    rpc.add_PluginServicer_to_server(Health(), server)
    server.add_insecure_port("unix:" + own)
    server.start()
    daemon = socket.socket(socket.AF_UNIX)
    daemon.connect(os.environ["HEPTGON_PLUGIN_SOCKET"])
    local = socket.socket(socket.AF_UNIX)
    local.connect(own)
    os.unlink(own)
    os.rmdir(directory)
    for ends in ((daemon, local), (local, daemon)):
        threading.Thread(target=pump, args=ends, daemon=True).start()
    # The daemon closes standard input when it goes away.
    sys.stdin.read()
    server.stop(0)


if __name__ == "__main__":
    main()
