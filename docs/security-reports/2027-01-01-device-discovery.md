# Review: device discovery (2027-01-01)

Scope: `heptgonctl discover` (ADR-0060, branch `phase-11/discovery`), reviewed by its author. Not an
independent audit.

## Checked

- Reachable only from a shell: no daemon route, web route or MCP tool.
- Targets: one IPv4 address or network, at most /24, private, link-local or loopback; host names
  and public addresses are refused (test).
- One connection at a time, at least 100 ms pause (default 500 ms), timeouts 0.1 to 10 s.
- Sends only the identification reads of the connectors; no credentials are sent.
- Device text in the CSV: control characters removed, length capped, formula cells prefixed (test).

## Result

No findings.

## Not checked

- No run on a real or production network, no real devices. Effect of the probes on old PLCs unknown.
