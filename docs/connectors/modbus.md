# Modbus connector (TCP and RTU)

Reads coils, discrete inputs, input registers and holding registers. Only function codes 1, 2, 3
and 4 exist in the code (`Func` has four variants); there is no write function.
Requirements: FR-C06, FR-C05, FR-M07.

## Options

See [config.md](../config.md#connection-options) (`modbus:` block). Three are required without a
default, because a wrong guess gives wrong numbers that look right:

- `byte_order` and `word_order` (`big` or `little`): the order of the two bytes of a register, and
  of the registers of a 32 or 64 bit value.
- `address_base` (`0` or `1`): whether the device manual counts addresses from 0 or from 1.

With the packaged service, RTU needs access to the serial port first:
[operations.md](../operations.md#serial-ports-modbus-rtu).

## Addresses

`<area>:<n>[.<bit>][/<registers>]`, with `n` as the manual writes it (the connector subtracts
`address_base`).

| Area | Function code | Types |
|---|---|---|
| `co:` coil | 1 | `bool` |
| `di:` discrete input | 2 | `bool` |
| `hr:` holding register | 3 | `int16 uint16 int32 uint32 int64 uint64 float32 float64 string`; `bool` with `.bit` |
| `ir:` input register | 4 | the same |

`hr:100.3` is bit 3 (0 is the least significant) of register 100. `hr:300/8` is a string of 8
registers (16 bytes). A 32 bit type uses two registers, a 64 bit type four.

## How it reads

- Points of one area that are close (`max_gap` unused registers at most) are read as one block,
  split by `max_registers_per_read` (125) and `max_coils_per_read` (2000).
- If a block is refused with a Modbus exception, its points are read one by one, so one bad
  address does not make its neighbours bad. A point the device refuses is `bad`, reason
  `source_reported`.
- A timeout, a closed socket or a broken frame drops the link. The supervisor reconnects with
  backoff; while it is down every point is `bad`, reason `comm_failure` or `timeout`.
- TCP checks the transaction id and the unit id of every answer. RTU checks the CRC and the
  silent interval between frames.

## Simulator gaps

Tested against `pymodbus` (BSD, in a container), an in-process server with scripted faults
(truncated, oversized, random and late frames), and for RTU a pseudo-terminal pair.

- Real devices differ in exception codes, response time, the largest block they accept, how they
  treat the unit id and the word order of 32 and 64 bit values. Only your device manual and a
  test read tell you the right `word_order`.
- RTU over a pseudo-terminal exercises framing and CRC. It does **not** exercise RS-485 timing,
  turn-around delay, noise or a real UART. RTU was tested against our own in-process server
  only, not against `pymodbus` over a serial line.
- Gateways that translate TCP to RTU may need `max_registers_per_read` below 125.
