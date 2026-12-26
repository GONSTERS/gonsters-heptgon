# Sparkplug B ingest connector

Reads the metrics of one Sparkplug B edge node from an MQTT broker and turns them into points. It
never publishes (FR-M07): no `NCMD`, no `DCMD`. Push connector (ADR-0015).
Requirements: FR-C08, FR-C04, FR-C05. Design: [ADR-0040](../adr/0040-sparkplug-ingest.md).

## Options

See [config.md](../config.md#connection-options) (`sparkplug:` block): `url`, `mqtt_version`,
`client_id`, `username`, `password` (a reference), `ca_file`, `group_id`, `edge_node_id`. One
connection reads one edge node.

## Addresses

`metric` for a metric of the node, `device|metric` for a metric of a device. A metric name may
contain `/`.

## Values and quality

- The type comes from the birth certificate, then the value is converted to the declared type of
  the point. A value that does not fit, a byte array or a data set is `bad`, `type_mismatch`.
- The `Quality` property is honoured (192 good, 0 bad, anything else uncertain). `is_null` is `bad`.
- Metrics marked historical are ignored, so a replay never overwrites a newer value.
- The source timestamp is the one of the metric, or of the payload.
- `NDEATH` turns every point `bad`, `comm_failure`; `DDEATH` those of the device. A lost broker
  does the same.
- A gap in the sequence numbers turns the good values `uncertain`, `stale`, until heard again.

## Limits

- **No rebirth request.** That would be a command, and Heptgon sends none. After a start or a
  reconnect, points have no value until the edge node sends its births again. Birth certificates
  are not retained on the broker: restart the edge node, or ask for a rebirth from its primary
  host, if values are needed at once.
- Data for a metric that no birth declared is ignored.
- Messages over 1 MiB are ignored.
- The group id and edge node id of Heptgon's own Sparkplug sink are refused (loop).

Tested against Mosquitto with messages built by this project. No third party edge node was tested.
