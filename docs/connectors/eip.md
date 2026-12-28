# EtherNet/IP connector (CIP tag reads)

Reads named tags from controllers that offer CIP "Read Tag": Rockwell ControlLogix and
CompactLogix, Omron NJ and NX. Own client ([ADR-0021](../adr/0021-ethernet-ip-client.md)): it
can read a tag and nothing else. No write, no mode change. Requirements: FR-C09, FR-C05, FR-M07.

## Options

```yaml
connector: eip
eip: { host: 192.168.1.20, slot: 0 }
```

`slot` is for a ControlLogix chassis. Leave it out for CompactLogix and Omron.

## Addresses

The tag name as in the engineering tool.

| Address | Meaning |
|---|---|
| `Speed`, `Motor.Speed` | controller tag, structure member |
| `Line[3].Count`, `Grid[1,2]` | array element |
| `Program:Main.Count` | program tag |
| `Status.5` | bit 5 of an integer (point type `bool`) |

The point type must be the controller's type: `SINT` `int8`, `INT` `int16`, `DINT` `int32`, `LINT`
`int64`, `USINT`/`UINT`/`UDINT`/`ULINT` the unsigned ones, `REAL` `float32`, `LREAL` `float64`,
`BOOL` `bool`, `STRING` `string`. A different type gives `bad`, reason `type_mismatch`.

## How it reads

Several tags go into one Multiple Service Packet, sized to stay under about 460 bytes. A tag the
controller refuses is `bad`, reason `source_reported`; the others are unaffected. Tag access rights
on the controller ("External Access") must allow reading.

## Browse

Lists the tags of a Logix controller, controller and program scope (symbol object, class 0x6B,
Get Instance Attribute List, a read). Atomic tags and `STRING` are listed, an array as its first
element; other structures, system tags and names with `:` are left out. At most 2,000 tags. Not all
EtherNet/IP devices offer this list: then the browse fails and the addresses are typed.

## Known limits and simulator gaps

No whole arrays or structures (name the elements), no connected messaging, no CIP
Security, custom string types are not decoded. Module-defined tags with `:` (for example
`Local:1:I.Data`) are not supported. Tested only against test servers written for this project,
cross-checked once with an independent client. **No claim of compatibility with any product is
made.** Keep the network isolated: reads are not authenticated.
