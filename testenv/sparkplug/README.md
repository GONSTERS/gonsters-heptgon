# Independent Sparkplug B decoder and host simulator

Test tooling for Phase 2.5. It checks the Rust Sparkplug sink from the outside: it decodes
with the **official Eclipse Tahu protobuf definition**, not with the code under test, and
validates the Sparkplug B v3.0 rules a host depends on (`validator.py`).

- `sparkplug_b.proto`: copy of the Eclipse Tahu `sparkplug_b.proto`, **EPL-2.0** (header kept). It is used
  only here, to build this test image. It is not part of the product and no product crate includes it
  (ADR-0013). The EPL notice applies to this file only.
- `sp_tool.py decode`: subscribes to `spBv1.0/#`, prints one JSON line per decoded message, then a summary.
- `sp_tool.py host`: the same, and acts as primary host: publishes retained `STATE` online
  (with an offline will), and can send an NCMD Rebirth, an unsupported NCMD or a DCMD to test that the
  node ignores them.
- `sp_tool.py replay --file F`: checks a capture (`topic|hex payload` per line, as written by
  `mosquitto_sub -F '%t|%x'`) with the same validator, without a broker. `run-e2e.sh` runs the
  Sparkplug end-to-end tests (`crates/heptgond/tests/sparkplug.rs`) against the test broker and
  replays what they captured through this decoder.
- `validator.py`: seq continuity (255 wraps to 0), NBIRTH seq 0, bdSeq of NDEATH equals NBIRTH, births before
  data, alias and name rules, unique names.

Exit status is 1 when a rule is broken; the last output line lists the violations.

```
docker compose -f testenv/compose/docker-compose.yml --profile tools build sparkplug-tools
docker compose -f testenv/compose/docker-compose.yml --profile tools run --rm sparkplug-tools \
    decode --host mosquitto --seconds 15
docker compose -f testenv/compose/docker-compose.yml --profile tools run --rm --entrypoint python \
    sparkplug-tools -m unittest -v          # unit tests, no broker
```

Limits: this is a conformance **subset**. It does not model a vendor SCADA host, does not check the
Sparkplug TCK, and proves nothing about real PLCs.
