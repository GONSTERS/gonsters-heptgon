//! Slows down guessing of passwords, per account and address and per address (ADR-0032).

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use sha2::{Digest as _, Sha256};
use tokio::time::Instant;

const FREE_PER_ACCOUNT: u32 = 5;
const FREE_PER_ADDRESS: u32 = 20;
/// Failures of one directory account from all addresses together: every one of them is a failed
/// bind, which the directory counts towards locking the account for all its services.
const FREE_PER_DIRECTORY_ACCOUNT: u32 = 10;
/// The address of a count over all addresses. No client has it.
const EVERY_ADDRESS: IpAddr = IpAddr::V6(Ipv6Addr::UNSPECIFIED);
const FIRST_BLOCK: Duration = Duration::from_secs(60);
const LONGEST_BLOCK: Duration = Duration::from_secs(15 * 60);
const FORGET_AFTER: Duration = Duration::from_secs(15 * 60);
const MAX_ENTRIES: usize = 9_999;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    address: IpAddr,
    /// SHA-256, so that a long name costs no memory. `None`: all accounts together.
    account: Option<[u8; 32]>,
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    failures: u32,
    last: Instant,
}

impl Key {
    fn blocked_until(self, entry: Entry) -> Instant {
        let free = if self.address == EVERY_ADDRESS {
            FREE_PER_DIRECTORY_ACCOUNT
        } else if self.account.is_some() {
            FREE_PER_ACCOUNT
        } else {
            FREE_PER_ADDRESS
        };
        let block = match entry.failures.checked_sub(free) {
            Some(further) => (FIRST_BLOCK * (1 << further.min(4))).min(LONGEST_BLOCK),
            None => Duration::ZERO,
        };
        entry.last + block
    }

    fn ended(self, entry: Entry, now: Instant) -> bool {
        now >= self.blocked_until(entry) + FORGET_AFTER
    }
}

/// An attempt that counts as failed until it is taken back.
#[derive(Debug)]
pub(crate) struct Attempt {
    at: Instant,
    /// The keys, with the time of the failure before. The first is the account at its address.
    counted: Vec<(Key, Option<Instant>)>,
}

/// What counts as one client. An IPv6 client usually has a whole /64.
pub(crate) fn client(peer: IpAddr) -> IpAddr {
    match peer.to_canonical() {
        IpAddr::V4(ip) => IpAddr::V4(ip),
        IpAddr::V6(ip) => Ipv6Addr::from_bits(ip.to_bits() & !u128::from(u64::MAX)).into(),
    }
}

/// The failed attempts of the last minutes.
#[derive(Debug, Default)]
pub(crate) struct Limiter {
    entries: HashMap<Key, Entry>,
}

impl Limiter {
    /// Counts an attempt as failed, before its password is checked: parallel attempts cannot pass
    /// the limit that way. `Err` is the time to wait; then nothing is counted.
    pub(crate) fn begin(
        &mut self,
        user: &str,
        peer: IpAddr,
        now: Instant,
    ) -> Result<Attempt, Duration> {
        self.counted(user, peer, now, false)
    }

    /// As [`Self::begin`], for an account whose password the directory checks.
    pub(crate) fn begin_directory(
        &mut self,
        user: &str,
        peer: IpAddr,
        now: Instant,
    ) -> Result<Attempt, Duration> {
        self.counted(user, peer, now, true)
    }

    fn counted(
        &mut self,
        user: &str,
        peer: IpAddr,
        now: Instant,
        directory: bool,
    ) -> Result<Attempt, Duration> {
        let address = client(peer);
        let account = Some(Sha256::digest(user).into());
        let mut keys: Vec<Key> = [account, None]
            .map(|account| Key { address, account })
            .into();
        if directory {
            keys.push(Key {
                address: EVERY_ADDRESS,
                account,
            });
        }
        let wait = keys
            .iter()
            .filter_map(|key| Some(key.blocked_until(*self.entries.get(key)?)))
            .max()
            .map_or(Duration::ZERO, |until| until.duration_since(now));
        if !wait.is_zero() {
            return Err(wait);
        }
        Ok(Attempt {
            at: now,
            counted: keys
                .into_iter()
                .map(|key| (key, self.count(key, now)))
                .collect(),
        })
    }

    fn count(&mut self, key: Key, now: Instant) -> Option<Instant> {
        if let Some(entry) = self.entries.get_mut(&key)
            && !key.ended(*entry, now)
        {
            entry.failures = entry.failures.saturating_add(1);
            return Some(std::mem::replace(&mut entry.last, now));
        }
        if self.entries.len() >= MAX_ENTRIES {
            self.entries.retain(|key, entry| !key.ended(*entry, now));
        }
        if self.entries.len() >= MAX_ENTRIES
            && let Some(oldest) = self.entries.iter().min_by_key(|(_, e)| e.last)
        {
            let oldest = *oldest.0;
            self.entries.remove(&oldest);
        }
        let entry = Entry {
            failures: 1,
            last: now,
        };
        self.entries.insert(key, entry);
        None
    }

    /// The password was right: clears the account at this address. The address only gets this
    /// attempt back, so that one known password does not allow guessing others without limit.
    pub(crate) fn succeeded(&mut self, attempt: &Attempt) {
        self.take_back(attempt);
        self.entries.remove(&attempt.counted[0].0);
    }

    /// The password was not checked.
    pub(crate) fn take_back(&mut self, attempt: &Attempt) {
        for &(key, before) in &attempt.counted {
            let Some(entry) = self.entries.get_mut(&key) else {
                continue;
            };
            entry.failures -= 1;
            // Unless a later attempt has set it.
            if entry.last == attempt.at
                && let Some(before) = before
            {
                entry.last = before;
            }
            if entry.failures == 0 {
                self.entries.remove(&key);
            }
        }
    }
}

/// Lets a log or audit line through once a minute, so that who sends requests cannot flood them.
#[derive(Debug, Clone, Default)]
pub(crate) struct Throttle(Arc<Mutex<Option<std::time::Instant>>>);

impl Throttle {
    pub(crate) fn ready(&self) -> bool {
        let mut last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let ready = last.is_none_or(|at| at.elapsed() >= Duration::from_secs(60));
        if ready {
            *last = Some(std::time::Instant::now());
        }
        ready
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn ip(n: u32) -> IpAddr {
        IpAddr::V4(n.into())
    }

    fn wait(limiter: &mut Limiter, user: &str, peer: IpAddr, now: Instant) -> u64 {
        limiter
            .begin(user, peer, now)
            .err()
            .unwrap_or_default()
            .as_secs()
    }

    #[test]
    fn a_directory_account_is_not_asked_without_end_from_many_addresses() {
        let mut l = Limiter::default();
        let now = Instant::now();
        for n in 1..=10 {
            assert!(l.begin_directory("ldap:ana", ip(n), now).is_ok(), "{n}");
        }
        assert!(l.begin_directory("ldap:ana", ip(11), now).is_err());
        // A refused attempt counts nothing, and other accounts are free.
        assert!(l.begin_directory("ldap:ben", ip(11), now).is_ok());
        assert_eq!(wait(&mut l, "ana", ip(11), now), 0);
    }

    #[test]
    fn the_wait_doubles_up_to_15_minutes() {
        let mut l = Limiter::default();
        let mut now = Instant::now();
        for _ in 0..5 {
            assert_eq!(wait(&mut l, "ana", ip(1), now), 0);
        }
        for seconds in [60, 120, 240, 480, 900, 900] {
            assert_eq!(wait(&mut l, "ana", ip(1), now), seconds);
            // Being refused does not make it longer.
            now += SECOND;
            assert_eq!(wait(&mut l, "ana", ip(1), now), seconds - 1);
            assert_eq!(wait(&mut l, "ana", ip(2), now), 0);
            l.entries.retain(|key, _| key.address != ip(2));
            now += Duration::from_secs(seconds - 1);
            assert_eq!(wait(&mut l, "ana", ip(1), now), 0);
        }
    }

    #[test]
    fn an_entry_ends_15_minutes_after_the_last_failure_or_block() {
        let mut l = Limiter::default();
        let mut now = Instant::now();
        for _ in 0..4 {
            assert_eq!(wait(&mut l, "ana", ip(1), now), 0);
        }
        now += 900 * SECOND;
        for _ in 0..5 {
            assert_eq!(wait(&mut l, "ana", ip(1), now), 0);
        }
        // Blocked for 60 s; one second before the end the count is still known.
        now += (60 + 899) * SECOND;
        assert_eq!(wait(&mut l, "ana", ip(1), now), 0);
        assert_eq!(wait(&mut l, "ana", ip(1), now), 120);
        now += (120 + 900) * SECOND;
        for _ in 0..5 {
            assert_eq!(wait(&mut l, "ana", ip(1), now), 0);
        }
    }

    #[test]
    fn a_success_clears_the_account_but_not_the_address() {
        let mut l = Limiter::default();
        let mut now = Instant::now();
        for n in 0..19 {
            assert_eq!(wait(&mut l, &format!("u{}", n / 4), ip(1), now), 0);
        }
        // Succeeding at the 20th attempt neither blocks nor forgets the 19 failures.
        let attempt = l.begin("u0", ip(1), now).ok().unwrap();
        l.succeeded(&attempt);
        assert_eq!(wait(&mut l, "u0", ip(1), now), 0);
        assert_eq!(wait(&mut l, "u0", ip(1), now), 60);
        // After the block a success does not start it again.
        now += 60 * SECOND;
        let attempt = l.begin("u0", ip(1), now).ok().unwrap();
        l.succeeded(&attempt);
        assert_eq!(wait(&mut l, "u0", ip(1), now), 0);
        assert_eq!(wait(&mut l, "u0", ip(1), now), 120);
    }

    #[test]
    fn an_attempt_that_was_not_checked_leaves_no_trace() {
        let mut l = Limiter::default();
        let now = Instant::now();
        for _ in 0..30 {
            let attempt = l.begin("ana", ip(1), now).ok().unwrap();
            l.take_back(&attempt);
        }
        assert_eq!(l.entries.len(), 0);
    }

    #[test]
    fn an_ipv6_address_counts_by_its_network_and_a_mapped_one_as_ipv4() {
        let mut l = Limiter::default();
        let now = Instant::now();
        for n in 0..5 {
            let peer = format!("2001:db8:0:1:{n}::{n}").parse().unwrap();
            assert_eq!(wait(&mut l, "ana", peer, now), 0);
        }
        let same = "2001:db8:0:1:ffff::1".parse().unwrap();
        assert_eq!(wait(&mut l, "ana", same, now), 60);
        let other = "2001:db8:0:2::1".parse().unwrap();
        assert_eq!(wait(&mut l, "ana", other, now), 0);

        for _ in 0..5 {
            let peer = "10.0.0.1".parse().unwrap();
            assert_eq!(wait(&mut l, "ana", peer, now), 0);
        }
        let mapped = "::ffff:10.0.0.1".parse().unwrap();
        assert_eq!(wait(&mut l, "ana", mapped, now), 60);
        let mapped = "::ffff:10.0.0.2".parse().unwrap();
        assert_eq!(wait(&mut l, "ana", mapped, now), 0);
    }

    #[test]
    fn the_table_stays_below_10_000_entries() {
        let mut l = Limiter::default();
        let mut now = Instant::now();
        assert_eq!(wait(&mut l, "ended", ip(0), now), 0);
        now += 900 * SECOND;
        for _ in 0..5 {
            assert_eq!(wait(&mut l, "old", ip(1), now), 0);
        }
        // Filled up to the limit, where only what has ended has to go.
        for n in 2..5000 {
            now += Duration::from_millis(1);
            assert_eq!(wait(&mut l, "ana", ip(n), now), 0);
            assert!(l.entries.len() < 10_000);
        }
        assert!(!l.entries.keys().any(|key| key.address == ip(0)));
        assert_ne!(wait(&mut l, "old", ip(1), now), 0);
        // Then the oldest.
        for n in 5000..5100 {
            now += Duration::from_millis(1);
            assert_eq!(wait(&mut l, "ana", ip(n), now), 0);
            assert!(l.entries.len() < 10_000);
        }
        assert!(!l.entries.keys().any(|key| key.address == ip(1)));
        assert_eq!(
            l.entries.keys().filter(|k| k.address == ip(5099)).count(),
            2
        );
    }
}
