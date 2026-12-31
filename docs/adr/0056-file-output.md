# ADR-0056: File output: CSV and Parquet, folder and S3

- **Status:** Accepted
- **Date:** 2026-12-31
- **Deciders:** maintainer (phase 11 plan)
- **Requirements:** FR-S06, NFR-06

## Problem

Users want samples as files for data lakes and tools that read CSV or Parquet, in a folder or in
S3. A file is written over minutes, but the queue hands out at most `inflight` records until they
are acknowledged.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| Acknowledge when the file is stored | no second copy | files of at most `inflight` rows, or a new queue rule |
| Acknowledge when synced to a local spool | large files, queue unchanged | the sample is on disk twice for a while |
| S3 with the AWS SDK | full API | large dependency tree for one `PUT` |

## Decision

A new sink type `file`. Samples are appended to a spool file, synced, and then acknowledged. A
finished spool file is made into CSV or Parquet (`parquet` without Arrow, Snappy) and stored. While
storing fails the output is disconnected, so the queue and its overflow policy hold the samples.
S3 is one signed `PUT` of our own (signature version 4 with `ring`), over `hyper`.

## Trade-offs and consequences

Delivery is at least once. No multipart upload: a file holds at most about 32 MiB of samples. No
temporary credentials (session token), no server-side encryption headers.

## Compatibility and licensing impact

`parquet` is Apache-2.0. New sink type and keys `format`, `rotate_s`, `region`, `s3_endpoint`.

## Evidence

The signature matches the example of the S3 documentation. `crates/heptgon-sink-file/tests` passed
for a folder and against `versitygw`. `heptgond` with simulated points wrote CSV files to a folder.
