# Sending to Azure

**Not tested against Azure.** Both ways use outputs that Heptgon already has; the settings follow
Microsoft's documentation. Try them with test data first.

| Azure service | Heptgon output |
|---|---|
| Event Grid MQTT broker | `mqtt-json` or `mqtt-sparkplug` |
| Event Hubs (Standard, Premium or Dedicated) | `kafka` |
| IoT Hub | none: it takes its own fixed topics, not the UNS or Sparkplug ones |

## Event Grid MQTT broker

In Azure, once: enable the MQTT broker on an Event Grid namespace, register the gateway as a client
with a certificate, and let its client group publish to a topic space that covers
`<enterprise>/<site>/#` (Sparkplug: `spBv1.0/#`). See Microsoft's
[client certificate authentication](https://learn.microsoft.com/en-us/azure/event-grid/mqtt-client-certificate-authentication).

```yaml
sinks:
  - id: azure
    type: mqtt-json
    url: mqtts://<namespace>.<region>-1.ts.eventgrid.azure.net:8883   # "MQTT hostname" of the namespace
    mqtt_version: '5'
    username: <client authentication name>
    client_cert_file: /etc/heptgon/azure/client.pem
    client_key_file: /etc/heptgon/azure/client.key
    queue: { overflow: drop_oldest }
```

Limits of the broker to check against your plant: a topic has at most 15 levels and 256 bytes, a
message at most 1 MB and a retained message at most 64 KB; QoS 0 and 1. Retained messages count
against a storage quota; `retain: false` keeps only `meta` and status retained.

## Event Hubs

Create the event hub first; Heptgon creates none. The password is the connection string of a shared
access policy with the right to send.

```yaml
sinks:
  - id: eventhubs
    type: kafka
    url: kafkas://<namespace>.servicebus.windows.net:9093
    topic: <event hub name>
    sasl: plain
    username: $ConnectionString     # these words, not a variable
    password: ${env:EVENTHUBS_CONNECTION_STRING}
    queue: { overflow: drop_oldest }
```

The Kafka client of Heptgon has been tested against Apache Kafka, not against Event Hubs.
