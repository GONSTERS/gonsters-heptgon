# FINS connector (Omron CS, CJ, CP)

Reads PLC memory areas with the FINS command Memory Area Read, over FINS/TCP or FINS/UDP. Own
client ([ADR-0020](../adr/0020-fins-client.md)): it can build that command and nothing else. No
write, no run or stop. Requirements: FR-C09, FR-C05, FR-M07.

## Options

```yaml
connector: fins
fins: { host: 192.168.250.1, port: 9600, transport: tcp }
```

See [config.md](../config.md#connection-options). Node numbers come from the FINS/TCP handshake, or
for UDP from the last byte of each IP address; set `dest_node` and `source_node` when the PLC uses
another mapping.

## Addresses

| Address | Area | Type |
|---|---|---|
| `D100` or `DM100` | data memory | `int16`, `uint16`; `int32`, `uint32`, `float32` use two words, low word first |
| `CIO10`, `W10`, `H10`, `A448` | CIO, work, holding, auxiliary | as above |
| `E100`, `E0_100` | extended memory, current bank or bank 0 to C | as above |
| `T5`, `C5` | present value of a timer or counter | `int16`, `uint16` |
| `D200/16` | 16 bytes of text, first character in the high byte | `string` |
| `D100.05` | bit 0 to 15 of a word | `bool` |

Numbers are decimal. BCD values are not converted: read them as `uint16` and see the hexadecimal digits.

## How it reads

Words of one area within 8 words of each other are read together, at most 990 words. An error end
code makes the points `bad`, reason `source_reported`; a joined read is then retried point by point.
The end code flags for a CPU or relay condition that accompanies a normal answer are ignored.

## Known limits and simulator gaps

CV-mode areas, parameter areas, NJ/NX controllers (use EtherNet/IP) are not supported. Tested only
against test servers written for this project, cross-checked once with an independent client.
**No claim of compatibility with any Omron product is made.** FINS has no authentication or
encryption: keep it on an isolated network.
