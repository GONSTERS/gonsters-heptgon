"""OPC UA test server with a scripted address space.

Endpoints:
  opc.tcp://0.0.0.0:4840/heptgon        anonymous, SecurityPolicy None
  opc.tcp://0.0.0.0:4841/heptgon        Basic256Sha256 Sign and SignAndEncrypt, username login,
                                        client certificates must be in --trusted-dir

Address space (namespace "urn:heptgon:test"): Folder Plant -> Temp (Double, ramps every second),
Counter (Int32), Flag (Boolean), Name (String), Array (Int16[3]), Fixed (Float 3.5). Every second the
server object reports an alarm (severity 600, source Plant, condition TempHigh). A point the
server refuses is a node id that does not exist (BadNodeIdUnknown). Writes and method calls from clients are logged as
{"WRITE": true}; Heptgon must never produce one (read-only proof).
Keys and certificates come from testenv/simulators/gen-opcua-certs.sh and are never committed.
"""
import argparse
import asyncio
import json
import logging
from pathlib import Path

from asyncua import Server, ua
from asyncua.crypto.permission_rules import SimpleRoleRuleset
from asyncua.crypto.validator import CertificateValidator, CertificateValidatorOptions
from asyncua.crypto.truststore import TrustStore
from asyncua.server.uaprocessor import UaProcessor
from asyncua.server.user_managers import CertificateUserManager


def log(**kw):
    print(json.dumps(kw), flush=True)


# Every Write and Call request that reaches the server from a client is logged with WRITE: true, so
# the Heptgon read-only proof can fail on it. The server's own value updates do not pass here.
_WATCHED = {
    ua.ObjectIds.WriteRequest_Encoding_DefaultBinary: "write",
    ua.ObjectIds.CallRequest_Encoding_DefaultBinary: "call",
}
_original = UaProcessor._process_message


async def _logged(self, typeid, requesthdr, seqhdr, body):
    for oid, kind in _WATCHED.items():
        if typeid == ua.NodeId(oid):
            log(WRITE=True, kind=kind)
    return await _original(self, typeid, requesthdr, seqhdr, body)


UaProcessor._process_message = _logged


async def populate(server):
    idx = await server.register_namespace("urn:heptgon:test")
    plant = await server.nodes.objects.add_folder(ua.NodeId("Plant", idx), ua.QualifiedName("Plant", idx))
    temp = await plant.add_variable(ua.NodeId("Temp", idx), "Temp", 20.0)
    counter = await plant.add_variable(ua.NodeId("Counter", idx), "Counter", ua.Variant(0, ua.VariantType.Int32))
    await plant.add_variable(ua.NodeId("Flag", idx), "Flag", True)
    await plant.add_variable(ua.NodeId("Name", idx), "Name", "heptgon")
    await plant.add_variable(ua.NodeId("Array", idx), "Array", ua.Variant([1, 2, 3], ua.VariantType.Int16))
    await plant.add_variable(ua.NodeId("Fixed", idx), "Fixed", ua.Variant(3.5, ua.VariantType.Float))
    return temp, counter


async def serve(port, secure, certs):
    server = Server()
    await server.init()
    server.set_endpoint(f"opc.tcp://0.0.0.0:{port}/heptgon")
    server.set_server_name("Heptgon test server")
    await server.set_application_uri("urn:heptgon:test-server")
    if secure:
        d = Path(certs)
        await server.load_certificate(str(d / "server.der"))
        await server.load_private_key(str(d / "server.key.pem"))
        server.set_security_policy(
            [ua.SecurityPolicyType.Basic256Sha256_Sign, ua.SecurityPolicyType.Basic256Sha256_SignAndEncrypt]
        )
        trust = TrustStore([d / "trusted"], [])
        await trust.load()
        server.set_certificate_validator(
            CertificateValidator(CertificateValidatorOptions.TRUSTED_VALIDATION | CertificateValidatorOptions.PEER_CLIENT, trust)
        )
    else:
        server.set_security_policy([ua.SecurityPolicyType.NoSecurity])
    temp, counter = await populate(server)
    alarm = await server.get_event_generator(ua.ObjectIds.AlarmConditionType)
    alarm.event.ConditionName = "TempHigh"
    alarm.event.SourceName = "Plant"
    alarm.event.Severity = 600
    async with server:
        log(event="start", port=port, secure=secure)
        n = 0
        while True:
            n += 1
            await temp.write_value(20.0 + (n % 10) / 2)
            await counter.write_value(ua.Variant(n, ua.VariantType.Int32))
            # An alarm that comes and goes, for the event subscription (FR-C10).
            setattr(alarm.event, "ActiveState/Id", ua.Variant(n % 2 == 1, ua.VariantType.Boolean))
            await alarm.trigger(message="Temperature high")
            await asyncio.sleep(1)


async def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--certs", default="/certs")
    ap.add_argument("--no-secure", action="store_true")
    a = ap.parse_args()
    logging.getLogger("asyncua").setLevel(logging.WARNING)
    jobs = [serve(4840, False, a.certs)]
    if not a.no_secure:
        jobs.append(serve(4841, True, a.certs))
    await asyncio.gather(*jobs)


asyncio.run(main())
