"""Unit tests of the validator and decoder, no broker needed: python -m unittest -v"""

import unittest

import sparkplug_b_pb2 as pb
from validator import Validator


def payload(seq=None, metrics=()):
    p = pb.Payload()
    if seq is not None:
        p.seq = seq
    for name, alias, dt, bd in metrics:
        m = p.metrics.add()
        if name is not None:
            m.name = name
        if alias is not None:
            m.alias = alias
        m.datatype = dt
        if bd is not None:
            m.long_value = bd
    return p


T = "spBv1.0/g/{}/n"


def nbirth(seq=0, bd=5):
    return payload(seq, [("bdSeq", None, pb.UInt64, bd), ("Node Control/Rebirth", None, pb.Boolean, None)])


def dbirth(seq):
    return payload(seq, [("speed", 1, pb.Double, None), ("temp", 2, pb.Double, None)])


def ddata(seq, alias=1):
    return payload(seq, [(None, alias, pb.Double, None)])


class V(unittest.TestCase):
    def feed(self, steps):
        v = Validator()
        for t, d, p in steps:
            v.feed(T.format(t) + (f"/{d}" if d else ""), p)
        return v.violations

    def test_clean_session(self):
        steps = [("NBIRTH", None, nbirth()), ("DBIRTH", "d", dbirth(1)), ("DDATA", "d", ddata(2)),
                 ("NDEATH", None, payload(None, [("bdSeq", None, pb.UInt64, 5)]))]
        self.assertEqual(self.feed(steps), [])

    def test_seq_wraps(self):
        steps = [("NBIRTH", None, nbirth()), ("DBIRTH", "d", dbirth(1))]
        steps += [("DDATA", "d", ddata(s % 256)) for s in range(2, 300)]
        self.assertEqual(self.feed(steps), [])

    def test_seq_gap_is_caught(self):
        steps = [("NBIRTH", None, nbirth()), ("DBIRTH", "d", dbirth(1)), ("DDATA", "d", ddata(3))]
        self.assertTrue(any("seq 3 after 1" in x for x in self.feed(steps)))

    def test_nbirth_seq_must_be_zero(self):
        self.assertTrue(any("expected 0" in x for x in self.feed([("NBIRTH", None, nbirth(seq=4))])))

    def test_ndeath_bdseq_must_match(self):
        steps = [("NBIRTH", None, nbirth(bd=5)), ("NDEATH", None, payload(None, [("bdSeq", None, pb.UInt64, 6)]))]
        self.assertTrue(any("bdSeq 6" in x for x in self.feed(steps)))

    def test_data_before_birth(self):
        steps = [("NBIRTH", None, nbirth()), ("DDATA", "d", ddata(1))]
        self.assertTrue(any("no live DBIRTH" in x for x in self.feed(steps)))

    def test_unknown_alias_and_name_in_data(self):
        steps = [("NBIRTH", None, nbirth()), ("DBIRTH", "d", dbirth(1)), ("DDATA", "d", ddata(2, alias=9)),
                 ("DDATA", "d", payload(3, [("speed", 1, pb.Double, None)]))]
        found = self.feed(steps)
        self.assertTrue(any("unknown alias 9" in x for x in found))
        self.assertTrue(any("carries name" in x for x in found))

    def test_ddata_after_ddeath(self):
        steps = [("NBIRTH", None, nbirth()), ("DBIRTH", "d", dbirth(1)), ("DDEATH", "d", payload(2)),
                 ("DDATA", "d", ddata(3))]
        self.assertTrue(any("no live DBIRTH" in x for x in self.feed(steps)))

    def test_rebirth_resets_state(self):
        steps = [("NBIRTH", None, nbirth()), ("DBIRTH", "d", dbirth(1)), ("DDATA", "d", ddata(2)),
                 ("NBIRTH", None, nbirth()), ("DBIRTH", "d", dbirth(1)), ("DDATA", "d", ddata(2))]
        self.assertEqual(self.feed(steps), [])

    def test_duplicate_metric_and_alias(self):
        p = payload(1, [("a", 1, pb.Double, None), ("a", 2, pb.Double, None), ("b", 1, pb.Double, None)])
        found = self.feed([("NBIRTH", None, nbirth()), ("DBIRTH", "d", p)])
        self.assertTrue(any("duplicate metric" in x for x in found))
        self.assertTrue(any("duplicate alias" in x for x in found))

    def test_wire_round_trip_with_official_proto(self):
        p = payload(0, [("bdSeq", None, pb.UInt64, 7)])
        q = pb.Payload()
        q.ParseFromString(p.SerializeToString())
        self.assertEqual(q.metrics[0].long_value, 7)


if __name__ == "__main__":
    unittest.main()
