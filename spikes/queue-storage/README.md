# Queue storage spike (ADR-0009)

Throwaway benchmark and crash test for the candidate queue engines. Not part of the workspace
build and not shipped. Engines: `log` (own segmented log), `redb`, `fjall`, `sqlite`.

Run inside the dev container:

```
cd spikes/queue-storage && cargo build --release
B=target/release/queue-storage-spike
for e in log redb fjall sqlite; do $B bench $e; done        # 500k x 200 B, group commit of 1000
for e in log redb fjall sqlite; do $B small $e; done        # durable commit every 1, 10, 100 records
for e in log redb fjall sqlite; do $B crash $e; done        # 20 x kill -9, durable commits
for e in log redb fjall sqlite; do DURABLE=0 $B crash $e; done   # 10 x kill -9, non-durable commits
```

Known limits of the spike: the `log` reader re-scans a segment on every call (so its read+ack
figure is far below what a real reader with a cursor would reach), the disk is the Docker
Desktop overlay (about 360 us per synced 4 KiB write), and `kill -9` is not a power cut.
