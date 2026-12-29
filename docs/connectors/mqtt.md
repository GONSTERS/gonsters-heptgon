# MQTT ingest connector

Subscribes to another MQTT broker (the source) and turns messages into points. It never
publishes: the crate has no publish call and a test greps for one (FR-M07). Push connector
(ADR-0015): a point gets a sample when a message arrives, not on a timer.
Requirements: FR-C06, FR-C04, FR-C05.

## Options

See [config.md](../config.md#connection-options) (`mqtt:` block): `url` (`mqtt://` or `mqtts://`),
`mqtt_version`, `qos` (0 or 1), `client_id`, `username`, `password` (a reference), `ca_file`,
`allow_own_namespace`.

## Addresses

`topic` or `topic|/json/pointer`.

- The topic may use `+` and `#`. One message gives one reading for every point whose topic filter
  matches.
- With a pointer (RFC 6901) the payload must be JSON; the value is what the pointer selects:
  `plant/line1/temp|/value`.
- Without a pointer: a `string` point takes the payload as text, a `bytes` point the raw bytes, a
  `json` point the parsed JSON, any other type a JSON scalar or plain text (`21.5`, `true`).
- A value that does not fit the declared type is `bad`, reason `type_mismatch`. A pointer that
  selects nothing is `bad`, reason `source_reported`. Payloads over 1 MiB are ignored and counted.
  A value of more than 256 KiB is `bad`, reason `type_mismatch`, as with every connector.

## Loop prevention

Heptgon's own sinks publish under `<enterprise>/...` and `spBv1.0/...`. A point whose topic filter
could match those (including `#` or `+` at the first level) is refused when the config loads, and
a message on those namespaces is dropped and counted at run time, unless
`allow_own_namespace: true`. Without this, reading from the broker that Heptgon publishes to
would feed the data back in.

## Quality and reconnect

When the source broker is lost, every point turns `bad`, reason `comm_failure`; when the
connection is back the connector subscribes again and values arrive with the next message. Retained
messages on the source arrive at once. If many messages for one point arrive faster than they are
processed, the newest wins and the replaced ones are counted (`replaced`, ADR-0015).

## Simulator gaps

Tested against Mosquitto with a scripted publisher (`testenv/simulators/mqtt-publisher`). Not
shown: broker-specific features (shared subscriptions, bridged topics), MQTT 5 user properties,
very large fan-out, and brokers that need client certificates. The sample's timestamp is the time
Heptgon received the message; there is no option to take it from a field of the payload.
