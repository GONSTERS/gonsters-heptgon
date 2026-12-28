# ADS connector (Beckhoff TwinCAT)

Reads PLC variables by symbol name over ADS (AMS/TCP). Own client
([ADR-0022](../adr/0022-ads-client.md)): it can look up a symbol and read. No write, no state
change. Requirements: FR-C09, FR-C05, FR-M07.

## Set up on the PLC

Add a static route on the TwinCAT system for the Heptgon host: its IP address and AMS net id (by
default the IPv4 address followed by `.1.1`). Without a route TwinCAT closes the connection.

## Options

```yaml
connector: ads
ads: { host: 192.168.1.30, target_net_id: "5.12.34.56.1.1", target_port: 851 }
```

## Addresses

The full symbol name: `MAIN.speed`, `GVL.motor.temperature`, `MAIN.values[3]`.

Point types must match the PLC type: `BOOL`, `SINT`..`ULINT`, `REAL` (`float32`), `LREAL`
(`float64`), `STRING` (at most 255 characters, UTF-8 or ASCII).

## How it reads

Each symbol is looked up once per connection; values are then read in sum reads of at most 200
variables. When the PLC reports a symbol as gone or changed (online change) it is looked up again.

## Browse

Reads the symbol upload of the PLC (ADS `Read` of index groups 0xF00C and 0xF00B) and lists the
symbols of elementary types, at most 2,000. Structures and arrays are left out. A list over 4 MiB
is refused.

## Known limits and simulator gaps

No arrays or structures as a whole, no notifications, no Secure ADS. Tested
against test servers only. **No claim of compatibility with any Beckhoff product is made.** ADS
has no authentication beyond the route: keep the network isolated.
