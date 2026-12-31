# Security records

Every security audit, review, scan or fuzzing run is written down here, also when nothing was found,
and so is every vulnerability once it is fixed. The policy is [SECURITY.md](../../SECURITY.md).

**The repository is public: a vulnerability that is not fixed yet does not belong here.** Keep it in
`docs/security-private/` (not tracked) and in a draft GitHub Security Advisory, and add it here when a
fixed release is out.

## One file per record

`YYYY-MM-DD-<short-name>.md` with:

- **What:** audit, scan, fuzzing run or vulnerability; who did it.
- **Version:** release or commit.
- **How:** the exact commands.
- **Result:** findings, or "none". For a vulnerability: impact, affected versions, fixed version,
  advisory or CVE, and the dates it was reported, acknowledged, fixed and published.
- **Not checked.**

## Records

| Date | Record | Result |
|---|---|---|
| 2027-01-01 | [Review of device discovery](2027-01-01-device-discovery.md) | no findings |
| 2027-01-01 | [Review of the KNX connector](2027-01-01-knx-connector.md) | no findings |
| 2027-01-01 | [Checks of the OPC UA server output](2027-01-01-opcua-server.md) | no findings; accepts any client certificate by design |
| 2027-01-01 | [E-mail notification against a mail server](2027-01-01-notify-smtp.md) | no findings |
| 2027-01-01 | [Review of the device inventory](2027-01-01-device-inventory.md) | no findings |
| 2026-12-31 | [Checks of the signal scripts](2026-12-31-signal-scripts.md) | one gap, fixed before release |
| 2026-12-31 | [Checks of the AMQP output](2026-12-31-amqp-output.md) | no findings |
| 2026-12-31 | [Checks of the file output](2026-12-31-file-output.md) | no findings |
| 2026-12-31 | [Checks of the SQL Server output](2026-12-31-sql-server-driver.md) | no findings |
| 2026-12-29 | [Security review and audit of 1.3.0](2026-12-29-review-1.3.0.md) | fixed in 1.3.1, [GHSA-q6g8-44g9-j477](https://github.com/GONSTERS/gonsters-heptgon/security/advisories/GHSA-q6g8-44g9-j477) |
| 2026-12-28 | [Checks of the phase 9 work](2026-12-28-phase-9-checks.md) | no vulnerabilities; one unmaintained-crate advisory, handled |
