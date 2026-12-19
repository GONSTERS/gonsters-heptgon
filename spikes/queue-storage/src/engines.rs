use std::path::Path;

pub trait Q {
    fn push(&mut self, payload: &[u8]);
    /// Write buffered records. `durable` forces them to stable storage.
    fn commit(&mut self, durable: bool);
    /// Remove and return up to `max` oldest records (read + ack in one step).
    fn pop_batch(&mut self, max: usize, durable: bool) -> Vec<(u64, Vec<u8>)>;
}

pub fn open(engine: &str, dir: &Path) -> Box<dyn Q> {
    match engine {
        "log" => Box::new(log::Log::open(dir)),
        "redb" => Box::new(redb_q::R::open(dir)),
        "fjall" => Box::new(fjall_q::F::open(dir)),
        "sqlite" => Box::new(sqlite_q::S::open(dir)),
        _ => panic!("engine"),
    }
}

/// Own segmented append-only log. Record: len u32 | crc32 u32 | seq u64 | payload.
/// Cursor file holds the first unacked seq. Whole segments below the cursor are deleted.
mod log {
    use super::Q;
    use std::fs::{File, OpenOptions};
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::path::{Path, PathBuf};

    const SEG_BYTES: u64 = 16 * 1024 * 1024;

    pub struct Log {
        dir: PathBuf,
        segs: Vec<(u64, PathBuf)>, // first seq, path
        cur: Option<File>,
        cur_len: u64,
        next: u64,
        cursor: u64,
        buf: Vec<u8>,
        rd_seg: usize,
        rd_off: u64,
    }

    fn rec(buf: &mut Vec<u8>, seq: u64, p: &[u8]) {
        let mut body = Vec::with_capacity(8 + p.len());
        body.extend_from_slice(&seq.to_be_bytes());
        body.extend_from_slice(p);
        buf.extend_from_slice(&(body.len() as u32).to_be_bytes());
        buf.extend_from_slice(&crc32fast::hash(&body).to_be_bytes());
        buf.extend_from_slice(&body);
    }

    /// Scan a segment: returns records and the byte length of the valid prefix.
    fn scan(path: &Path, from: u64) -> (Vec<(u64, Vec<u8>)>, u64) {
        let mut data = Vec::new();
        File::open(path).unwrap().read_to_end(&mut data).unwrap();
        let mut off = 0usize;
        let mut out = Vec::new();
        let mut valid = 0u64;
        while off + 8 <= data.len() {
            let len = u32::from_be_bytes(data[off..off + 4].try_into().unwrap()) as usize;
            let crc = u32::from_be_bytes(data[off + 4..off + 8].try_into().unwrap());
            if len < 8 || off + 8 + len > data.len() {
                break;
            }
            let body = &data[off + 8..off + 8 + len];
            if crc32fast::hash(body) != crc {
                break;
            }
            let seq = u64::from_be_bytes(body[..8].try_into().unwrap());
            if seq >= from {
                out.push((seq, body[8..].to_vec()));
            }
            off += 8 + len;
            valid = off as u64;
        }
        (out, valid)
    }

    impl Log {
        pub fn open(dir: &Path) -> Self {
            let mut segs: Vec<(u64, PathBuf)> = std::fs::read_dir(dir)
                .unwrap()
                .flatten()
                .filter_map(|e| {
                    let n = e.file_name().into_string().ok()?;
                    let s = n.strip_prefix("seg-")?.strip_suffix(".log")?.parse().ok()?;
                    Some((s, e.path()))
                })
                .collect();
            segs.sort();
            let cursor = std::fs::read(dir.join("cursor"))
                .ok()
                .and_then(|b| b.try_into().ok())
                .map(u64::from_be_bytes)
                .unwrap_or(1);
            let mut next = cursor;
            let mut cur = None;
            let mut cur_len = 0;
            if let Some((first, path)) = segs.last().cloned() {
                let (recs, valid) = scan(&path, 0);
                let f = OpenOptions::new().write(true).open(&path).unwrap();
                f.set_len(valid).unwrap(); // drop a torn tail
                let mut f = f;
                f.seek(SeekFrom::Start(valid)).unwrap();
                next = recs.last().map(|r| r.0 + 1).unwrap_or(first).max(cursor);
                cur = Some(f);
                cur_len = valid;
            }
            Log { dir: dir.into(), segs, cur, cur_len, next, cursor, buf: Vec::new(), rd_seg: 0, rd_off: 0 }
        }
    }

    impl Q for Log {
        fn push(&mut self, p: &[u8]) {
            rec(&mut self.buf, self.next, p);
            self.next += 1;
        }
        fn commit(&mut self, durable: bool) {
            if self.buf.is_empty() {
                return;
            }
            if self.cur.is_none() || self.cur_len >= SEG_BYTES {
                let first = self.next - (self.buf.len() / (8 + 8 + super::super::REC)) as u64;
                let path = self.dir.join(format!("seg-{first:020}.log"));
                self.cur = Some(OpenOptions::new().create(true).append(true).open(&path).unwrap());
                self.segs.push((first, path));
                self.cur_len = 0;
            }
            let f = self.cur.as_mut().unwrap();
            f.write_all(&self.buf).unwrap();
            self.cur_len += self.buf.len() as u64;
            self.buf.clear();
            if durable {
                f.sync_data().unwrap();
            }
        }
        fn pop_batch(&mut self, max: usize, durable: bool) -> Vec<(u64, Vec<u8>)> {
            let mut out = Vec::new();
            let mut i = self.rd_seg;
            while out.len() < max && i < self.segs.len() {
                let (recs, _) = scan(&self.segs[i].1, self.cursor);
                // Simple (slow) reader: re-scan the segment; fine for the spike as segments are 16 MiB.
                for r in recs.into_iter().take(max - out.len()) {
                    out.push(r);
                }
                if out.len() < max {
                    i += 1;
                } else {
                    break;
                }
            }
            let _ = (self.rd_off, durable);
            if let Some(last) = out.last() {
                self.cursor = last.0 + 1;
                std::fs::write(self.dir.join("cursor"), self.cursor.to_be_bytes()).unwrap();
                // delete whole segments that end before the cursor
                while self.segs.len() > 1 && self.segs[1].0 <= self.cursor {
                    let (_, p) = self.segs.remove(0);
                    let _ = std::fs::remove_file(p);
                }
            }
            out
        }
    }
}

mod redb_q {
    use super::Q;
    use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
    use std::path::Path;

    const T: TableDefinition<u64, &[u8]> = TableDefinition::new("q");

    pub struct R {
        db: Database,
        next: u64,
        pend: Vec<(u64, Vec<u8>)>,
    }

    impl R {
        pub fn open(dir: &Path) -> Self {
            let db = Database::create(dir.join("q.redb")).unwrap();
            let tx = db.begin_write().unwrap();
            tx.open_table(T).unwrap();
            tx.commit().unwrap();
            let rt = db.begin_read().unwrap();
            let t = rt.open_table(T).unwrap();
            let next = t.last().unwrap().map(|(k, _)| k.value() + 1).unwrap_or(1);
            drop(t);
            drop(rt);
            R { db, next, pend: Vec::new() }
        }
    }

    impl Q for R {
        fn push(&mut self, p: &[u8]) {
            self.pend.push((self.next, p.to_vec()));
            self.next += 1;
        }
        fn commit(&mut self, durable: bool) {
            let mut tx = self.db.begin_write().unwrap();
            if !durable {
                tx.set_durability(redb::Durability::None).unwrap();
            }
            {
                let mut t = tx.open_table(T).unwrap();
                for (k, v) in self.pend.drain(..) {
                    t.insert(k, v.as_slice()).unwrap();
                }
            }
            tx.commit().unwrap();
        }
        fn pop_batch(&mut self, max: usize, durable: bool) -> Vec<(u64, Vec<u8>)> {
            let mut tx = self.db.begin_write().unwrap();
            if !durable {
                tx.set_durability(redb::Durability::None).unwrap();
            }
            let mut out = Vec::new();
            {
                let mut t = tx.open_table(T).unwrap();
                while out.len() < max {
                    match t.pop_first().unwrap() {
                        Some((k, v)) => out.push((k.value(), v.value().to_vec())),
                        None => break,
                    }
                }
            }
            tx.commit().unwrap();
            out
        }
    }
}

mod fjall_q {
    use super::Q;
    use fjall::{Database, Keyspace, KeyspaceCreateOptions, PersistMode};
    use std::path::Path;

    pub struct F {
        db: Database,
        ks: Keyspace,
        next: u64,
        pend: Vec<(u64, Vec<u8>)>,
    }

    impl F {
        pub fn open(dir: &Path) -> Self {
            let db = Database::builder(dir).open().unwrap();
            let ks = db.keyspace("q", KeyspaceCreateOptions::default).unwrap();
            let next = ks
                .last_key_value()
                .map(|kv| u64::from_be_bytes(kv.key().unwrap().as_ref().try_into().unwrap()) + 1)
                .unwrap_or(1);
            F { db, ks, next, pend: Vec::new() }
        }
    }

    impl Q for F {
        fn push(&mut self, p: &[u8]) {
            self.pend.push((self.next, p.to_vec()));
            self.next += 1;
        }
        fn commit(&mut self, durable: bool) {
            let mut b = self.db.batch();
            for (k, v) in self.pend.drain(..) {
                b.insert(&self.ks, k.to_be_bytes(), v);
            }
            b.commit().unwrap();
            if durable {
                self.db.persist(PersistMode::SyncData).unwrap();
            }
        }
        fn pop_batch(&mut self, max: usize, durable: bool) -> Vec<(u64, Vec<u8>)> {
            let mut out = Vec::new();
            for kv in self.ks.iter().take(max) {
                let (k, v) = kv.into_inner().unwrap();
                out.push((u64::from_be_bytes(k.as_ref().try_into().unwrap()), v.to_vec()));
            }
            let mut b = self.db.batch();
            for (k, _) in &out {
                b.remove(&self.ks, k.to_be_bytes());
            }
            b.commit().unwrap();
            if durable {
                self.db.persist(PersistMode::SyncData).unwrap();
            }
            out
        }
    }
}

mod sqlite_q {
    use super::Q;
    use rusqlite::Connection;
    use std::path::Path;

    pub struct S {
        c: Connection,
        pend: Vec<Vec<u8>>,
    }

    impl S {
        pub fn open(dir: &Path) -> Self {
            let c = Connection::open(dir.join("q.sqlite")).unwrap();
            c.pragma_update(None, "journal_mode", "WAL").unwrap();
            c.execute("CREATE TABLE IF NOT EXISTS q (seq INTEGER PRIMARY KEY AUTOINCREMENT, data BLOB NOT NULL)", []).unwrap();
            S { c, pend: Vec::new() }
        }
    }

    impl Q for S {
        fn push(&mut self, p: &[u8]) {
            self.pend.push(p.to_vec());
        }
        fn commit(&mut self, durable: bool) {
            self.c.pragma_update(None, "synchronous", if durable { "FULL" } else { "OFF" }).unwrap();
            let tx = self.c.transaction().unwrap();
            {
                let mut st = tx.prepare_cached("INSERT INTO q (data) VALUES (?1)").unwrap();
                for p in self.pend.drain(..) {
                    st.execute([p]).unwrap();
                }
            }
            tx.commit().unwrap();
        }
        fn pop_batch(&mut self, max: usize, durable: bool) -> Vec<(u64, Vec<u8>)> {
            self.c.pragma_update(None, "synchronous", if durable { "FULL" } else { "OFF" }).unwrap();
            let tx = self.c.transaction().unwrap();
            let out: Vec<(u64, Vec<u8>)> = {
                let mut st = tx.prepare_cached("SELECT seq, data FROM q ORDER BY seq LIMIT ?1").unwrap();
                st.query_map([max as i64], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, Vec<u8>>(1)?)))
                    .unwrap()
                    .map(|r| r.unwrap())
                    .collect()
            };
            if let Some(last) = out.last() {
                tx.execute("DELETE FROM q WHERE seq <= ?1", [last.0 as i64]).unwrap();
            }
            tx.commit().unwrap();
            out
        }
    }
}
