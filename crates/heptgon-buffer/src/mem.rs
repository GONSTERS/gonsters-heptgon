use std::collections::VecDeque;

use crate::{
    AppendOutcome, DropReason, Overflow, Queue, QueueConfig, QueueError, Record, Stats, record_cost,
};

/// In-memory queue. It is the reference model for the durable engine and is used in tests.
/// Nothing survives a restart.
#[derive(Debug)]
pub struct MemQueue {
    config: QueueConfig,
    records: VecDeque<Record>,
    bytes: u64,
    next_id: u64,
    dropped: [u64; 5],
}

impl MemQueue {
    /// An empty queue. Ids start at 1.
    #[must_use]
    pub fn new(config: QueueConfig) -> Self {
        Self {
            config,
            records: VecDeque::new(),
            bytes: 0,
            next_id: 1,
            dropped: [0; 5],
        }
    }

    fn pop_front(&mut self, reason: Option<DropReason>) {
        if let Some(r) = self.records.pop_front() {
            self.bytes -= record_cost(r.data.len());
            if let Some(reason) = reason {
                self.dropped[reason.index()] += 1;
            }
        }
    }
}

impl Queue for MemQueue {
    fn append(&mut self, ts_ms: i64, data: &[u8]) -> Result<AppendOutcome, QueueError> {
        let cost = record_cost(data.len());
        if cost > self.config.max_bytes {
            self.dropped[DropReason::Full.index()] += 1;
            return Ok(AppendOutcome::Rejected(DropReason::Full));
        }
        if self.bytes + cost > self.config.max_bytes {
            match self.config.overflow {
                Overflow::DropNewest => {
                    self.dropped[DropReason::Full.index()] += 1;
                    return Ok(AppendOutcome::Rejected(DropReason::Full));
                }
                Overflow::DropOldest => {
                    while self.bytes + cost > self.config.max_bytes && !self.records.is_empty() {
                        self.pop_front(Some(DropReason::Size));
                    }
                }
            }
        }
        let id = self.next_id;
        self.next_id += 1;
        self.bytes += cost;
        self.records.push_back(Record {
            id,
            ts_ms,
            data: data.to_vec(),
        });
        Ok(AppendOutcome::Stored(id))
    }

    fn read(&mut self, from: u64, max: usize) -> Result<Vec<Record>, QueueError> {
        let Some(head) = self.records.front().map(|r| r.id) else {
            return Ok(Vec::new());
        };
        let skip = usize::try_from(from.saturating_sub(head)).unwrap_or(usize::MAX);
        Ok(self.records.iter().skip(skip).take(max).cloned().collect())
    }

    fn ack(&mut self, upto: u64) -> Result<(), QueueError> {
        if upto >= self.next_id {
            return Err(QueueError::AckBeyondTail {
                upto,
                next: self.next_id,
            });
        }
        while self.records.front().is_some_and(|r| r.id <= upto) {
            self.pop_front(None);
        }
        Ok(())
    }

    fn expire(&mut self, now_ms: i64) -> Result<(), QueueError> {
        let max_age = i64::try_from(self.config.max_age.as_millis()).unwrap_or(i64::MAX);
        while self
            .records
            .front()
            .is_some_and(|r| now_ms.saturating_sub(r.ts_ms) > max_age)
        {
            self.pop_front(Some(DropReason::Age));
        }
        Ok(())
    }

    fn sync(&mut self) -> Result<(), QueueError> {
        Ok(())
    }

    fn stats(&self) -> Stats {
        Stats {
            depth: self.records.len() as u64,
            bytes: self.bytes,
            head_id: self.records.front().map_or(self.next_id, |r| r.id),
            next_id: self.next_id,
            oldest_ts_ms: self.records.front().map(|r| r.ts_ms),
            dropped: self.dropped,
            corrupt_records: 0,
            degraded: false,
        }
    }
}
