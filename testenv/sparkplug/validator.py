"""Sparkplug B v3.0 conformance subset, checked on decoded messages.

This is independent of the Rust encoder: it only reads the decoded payloads. It checks:
  * the first message of a node session is NBIRTH with seq 0 and a bdSeq metric;
  * seq of NBIRTH, DBIRTH, NDATA, DDATA, DDEATH continues by one, 255 wraps to 0;
  * NDEATH carries bdSeq equal to the bdSeq of the NBIRTH it ends and has no seq;
  * DBIRTH only after NBIRTH; DDATA only for a device that has a DBIRTH;
  * metric names are unique per birth; aliases are unique per device;
  * data metrics carry an alias known from the birth and no name;
  * every metric has a datatype.
"""

from __future__ import annotations

from dataclasses import dataclass, field

DATA = {"NDATA", "DDATA"}
SEQUENCED = {"NBIRTH", "DBIRTH", "NDATA", "DDATA", "DDEATH"}


@dataclass
class Device:
    aliases: dict[int, str] = field(default_factory=dict)
    alive: bool = True


@dataclass
class Node:
    bd_seq: int | None = None
    last_seq: int | None = None
    born: bool = False
    devices: dict[str, Device] = field(default_factory=dict)
    node_aliases: dict[int, str] = field(default_factory=dict)


def metric_value(m):
    kind = m.WhichOneof("value")
    return None if kind is None else getattr(m, kind)


class Validator:
    def __init__(self):
        self.nodes: dict[tuple[str, str], Node] = {}
        self.violations: list[str] = []
        self.counts: dict[str, int] = {}

    def bad(self, text: str):
        self.violations.append(text)

    def feed(self, topic: str, payload) -> None:
        parts = topic.split("/")
        if len(parts) < 4 or parts[0] != "spBv1.0":
            return
        group, mtype, node = parts[1], parts[2], parts[3]
        device = parts[4] if len(parts) > 4 else None
        self.counts[mtype] = self.counts.get(mtype, 0) + 1
        n = self.nodes.setdefault((group, node), Node())
        where = f"{group}/{node}" + (f"/{device}" if device else "")

        if mtype in SEQUENCED:
            if not payload.HasField("seq"):
                self.bad(f"{where} {mtype}: no seq")
            else:
                self._seq(n, mtype, payload.seq, where)
        elif mtype == "NDEATH" and payload.HasField("seq"):
            self.bad(f"{where} NDEATH: must not carry seq")

        if mtype == "NBIRTH":
            self._nbirth(n, payload, where)
        elif mtype == "NDEATH":
            self._ndeath(n, payload, where)
        elif mtype == "DBIRTH":
            self._dbirth(n, device, payload, where)
        elif mtype == "DDEATH":
            d = n.devices.get(device or "")
            if d is None:
                self.bad(f"{where} DDEATH: device was never born")
            else:
                d.alive = False
        elif mtype in DATA:
            self._data(n, mtype, device, payload, where)

    def _seq(self, n: Node, mtype: str, seq: int, where: str):
        if mtype == "NBIRTH":
            if seq != 0:
                self.bad(f"{where} NBIRTH: seq {seq}, expected 0")
        elif n.last_seq is None:
            self.bad(f"{where} {mtype}: before NBIRTH")
        elif seq != (n.last_seq + 1) % 256:
            self.bad(f"{where} {mtype}: seq {seq} after {n.last_seq}")
        n.last_seq = seq

    def _bd_seq(self, payload):
        for m in payload.metrics:
            if m.name == "bdSeq":
                return metric_value(m)
        return None

    def _nbirth(self, n: Node, payload, where: str):
        bd = self._bd_seq(payload)
        if bd is None:
            self.bad(f"{where} NBIRTH: no bdSeq metric")
        n.bd_seq, n.born, n.devices, n.node_aliases = bd, True, {}, {}
        if not any(m.name == "Node Control/Rebirth" for m in payload.metrics):
            self.bad(f"{where} NBIRTH: no Node Control/Rebirth metric")
        self._birth_metrics(payload, n.node_aliases, where, "NBIRTH")

    def _ndeath(self, n: Node, payload, where: str):
        bd = self._bd_seq(payload)
        if bd is None:
            self.bad(f"{where} NDEATH: no bdSeq metric")
        elif n.bd_seq is not None and bd != n.bd_seq:
            self.bad(f"{where} NDEATH: bdSeq {bd}, NBIRTH had {n.bd_seq}")
        n.born, n.last_seq = False, None

    def _dbirth(self, n: Node, device, payload, where: str):
        if not n.born:
            self.bad(f"{where} DBIRTH: before NBIRTH")
        d = Device()
        n.devices[device or ""] = d
        self._birth_metrics(payload, d.aliases, where, "DBIRTH")

    def _birth_metrics(self, payload, aliases: dict[int, str], where: str, mtype: str):
        names: set[str] = set()
        for m in payload.metrics:
            if not m.HasField("datatype"):
                self.bad(f"{where} {mtype}: metric {m.name!r} has no datatype")
            if m.name in names:
                self.bad(f"{where} {mtype}: duplicate metric {m.name!r}")
            names.add(m.name)
            if m.HasField("alias"):
                if m.alias in aliases:
                    self.bad(f"{where} {mtype}: duplicate alias {m.alias}")
                aliases[m.alias] = m.name

    def _data(self, n: Node, mtype: str, device, payload, where: str):
        if mtype == "DDATA":
            d = n.devices.get(device or "")
            if d is None or not d.alive:
                self.bad(f"{where} DDATA: device has no live DBIRTH")
                return
            aliases = d.aliases
        else:
            aliases = n.node_aliases
        for m in payload.metrics:
            if m.HasField("name"):
                self.bad(f"{where} {mtype}: metric carries name {m.name!r}")
            if not m.HasField("alias"):
                self.bad(f"{where} {mtype}: metric without alias")
            elif m.alias not in aliases:
                self.bad(f"{where} {mtype}: unknown alias {m.alias}")
            if not m.HasField("datatype"):
                self.bad(f"{where} {mtype}: metric without datatype")
