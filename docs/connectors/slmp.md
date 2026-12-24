# SLMP connector (Mitsubishi MELSEC, MC protocol)

Reads device memory over SLMP, 3E frame, binary code, TCP. Own small client
([ADR-0019](../adr/0019-slmp-client.md)): it can build "batch read" and nothing else. No write,
no remote run or stop. Requirements: FR-C09, FR-C05, FR-M07.

## Device settings

In the engineering tool, open an SLMP (MC protocol) TCP port in the CPU's or Ethernet module's
connection settings with **binary** communication data code, and put that number in `port`.
The device may allow only one client per opened port.

## Options

```yaml
connector: slmp
slmp: { host: 192.168.3.39, port: 5007 }
```

See [config.md](../config.md#connection-options) for `network`, `station`, `module_io` and
`xy_radix`. The defaults address the directly connected CPU.

## Addresses

Case does not matter.

| Address | Meaning | Type |
|---|---|---|
| `D100`, `W1F`, `R10`, `ZR100000`, `SD203` | word device | `int16`, `uint16`; `int32`, `uint32`, `float32` use two words, low word first |
| `D200/16` | 16 bytes of text in words, first character in the low byte, ends at a zero byte | `string` |
| `D100.A` | bit 10 of a word (0 to F) | `bool` |
| `M20`, `X1F`, `Y10`, `B0A`, `L5` | bit device | `bool` |
| `TN0`, `CN0` | current value of a timer or counter | `int16`, `uint16` |

`X`, `Y`, `B` and `W` numbers are **hexadecimal**. On iQ-F (FX5), `X` and `Y` are octal: set
`xy_radix: octal`. Text is read as UTF-8 (ASCII); Shift-JIS text gives `type_mismatch`.

**Keyence KV** series with MC protocol compatible communication: use the Mitsubishi device names
of the mapping in the Keyence manual, not the KV names.

## How it reads

- Points of one device close to each other (8 words or 32 bits) are read in one request, at most
  960 words or 3584 bits.
- A non-zero end code on a request makes its points `bad`, reason `source_reported`. When the
  request joined several points, each is read again on its own.
- The monitoring timer sent to the device follows the connection's read timeout.
- Timeouts, closed sockets and responses that do not parse drop the link; the supervisor
  reconnects. A 3E response has no request number, so a late answer is never accepted.

## Known limits

No 4E or 1E frame, ASCII code, UDP, labels, buffer memory or module access. Devices not listed
above (for example `S`, `SM`, `SB`, `SW`, long timers) are not supported.

## Simulator gaps

Tested against an in-process server and a Python test server, both written for this project; the
latter was cross-checked once with the independent `pymcprotocol` client. They do not show how a
real CPU behaves: access settings, device ranges, end codes, connection limits, timing. **No claim
of compatibility with any Mitsubishi or Keyence product is made.**
