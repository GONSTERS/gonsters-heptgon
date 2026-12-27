# Heptgon user manual

For people who use the web UI. Installing is in the [quick start](quickstart.md), details are in
[ui.md](ui.md) and [config.md](config.md).

## What Heptgon does

Heptgon reads machines and publishes the values to an MQTT broker. It only reads: nothing here
writes to a device.

## Sign in

Open the address your administrator gave you, for example `https://localhost:8443`. A Viewer sees
status and values. An Engineer can also change the configuration.

## First start

On a new install, open **Overview** and select **Set up this gateway**. Enter the gateway names,
the broker and a first connection. A simulator connection shows values before a machine is wired.

## Screens

- **Overview**: what needs attention first.
- **Connections**: each source, its state and its values. Old values are never shown as current.
- **Assets**: the points as a tree, with their topics.
- **Outputs**: the brokers, and the queue of each.
- **Activity**: recent events.
- **Config**: the whole configuration as text (Engineer).
- **Versions**: earlier configurations (Engineer).
- **Agents** and **Proposals**: access for AI agents, and what they propose (Engineer).

## Add a machine

1. On **Connections**, select **Add a connection**.
2. Choose the connector, then enter the address of the device and the points.
3. Select **Read values** to try it. Nothing is saved or published. For OPC UA, **Browse** lists
   the variables.
4. Select **Save to the draft**. **Config** opens.
5. Select **Check**, read the changed lines, then apply.

## Go back

On **Versions**, compare an earlier one, select **Use this version**, then check and apply it.

## When the broker is away

Values wait on disk and are sent when the broker is back, marked as replay. The queue has a limit
of size and age; look at it on **Outputs**. While a device or the gateway itself is off, nothing is
read, and those values are not recovered.

## When a connection has a problem

- **No link**: check the cable, the address, the port and any firewall.
- **A point is bad**: check its address and type against the manual of the device.
- **Nothing arrives at the broker**: look at **Outputs** for the connection and the queue.

On the gateway: `heptgonctl status`, `journalctl -u heptgond`.
