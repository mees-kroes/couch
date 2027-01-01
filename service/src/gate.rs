//! How often someone may ask, and how often someone may be wrong about a household code.
//! Wrong codes make the next try wait longer. Nobody is ever locked out for good.
use std::{
    collections::HashMap,
    hash::Hash,
    net::{IpAddr, Ipv6Addr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use crate::fetch::locked;

/// More than this at once is no household. Then the ones that waited longest are forgotten.
const HELD_MAX: usize = 10_000;

/// So many tries without waiting, for typing mistakes with a remote.
const FREE_TRIES: u32 = 5;
/// An address with up to this many wrong tries still counts as clean (a typing mistake never drops
/// a family behind a crowd).
const CLEAN_WRONG_MAX: u32 = 2;
const WAIT_FIRST: Duration = Duration::from_secs(2);
const WAIT_LONGEST: Duration = Duration::from_secs(300);
const FORGET_AFTER: Duration = Duration::from_secs(3600);
/// Global code-guess budgets sum to a store of 60 and 5 tries/second (18,000/hour across 31^8
/// codes). Clean addresses (wrong <= 2) draw from `shared` first and fall back to `clean`, while
/// repeat guessers (wrong >= 3) can only touch `shared`.
const CLEAN_BURST: f64 = 20.0;
const CLEAN_PER_SECOND: f64 = 1.5;
const SHARED_BURST: f64 = 40.0;
const SHARED_PER_SECOND: f64 = 3.5;

/// Someone at home has one IPv4 address, or a `/48` allocation of IPv6 addresses.
pub fn block_of(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(address) => {
            let [first, second, third, ..] = address.segments();
            IpAddr::V6(Ipv6Addr::new(first, second, third, 0, 0, 0, 0, 0))
        }
        address @ IpAddr::V4(_) => address,
    }
}

/// How many answers an address may have open at the same moment. Whoever reads slowly on purpose holds a connection
/// for as long as he likes: this keeps that to a small part of what we have.
pub struct OpenCount {
    max: usize,
    held: Mutex<HashMap<IpAddr, usize>>,
}

/// One open answer. It counts until it is dropped.
pub struct OpenAnswer {
    count: Arc<OpenCount>,
    address: IpAddr,
}

impl OpenCount {
    pub fn new(max: usize) -> Arc<Self> {
        Arc::new(Self {
            max,
            held: Mutex::new(HashMap::new()),
        })
    }

    pub fn open(self: &Arc<Self>, address: IpAddr) -> Option<OpenAnswer> {
        let mut held = locked(&self.held);
        let open = held.entry(address).or_insert(0);
        if *open >= self.max {
            return None;
        }
        *open += 1;
        Some(OpenAnswer {
            count: Arc::clone(self),
            address,
        })
    }
}

impl Drop for OpenAnswer {
    fn drop(&mut self) {
        let mut held = locked(&self.count.held);
        if let Some(open) = held.get_mut(&self.address) {
            *open -= 1;
            if *open == 0 {
                held.remove(&self.address);
            }
        }
    }
}

/// What someone has left, and since when.
type Left = (f64, Instant);

/// Allows `per_minute` requests, and as many at once.
pub struct Limiter<Key> {
    per_minute: f64,
    held: Mutex<HashMap<Key, Left>>,
}

impl<Key: Eq + Hash + Clone> Limiter<Key> {
    pub fn new(per_minute: u32) -> Self {
        Self {
            per_minute: f64::from(per_minute),
            held: Mutex::new(HashMap::new()),
        }
    }

    pub fn allows(&self, key: Key, now: Instant) -> bool {
        let mut held = locked(&self.held);
        let effective = |left: f64, at: Instant| {
            let grown = now.saturating_duration_since(at).as_secs_f64() * self.per_minute / 60.0;
            (left + grown).min(self.per_minute)
        };
        if held.len() >= HELD_MAX && !held.contains_key(&key) {
            // Throw out entries that are full again first.
            held.retain(|_, (left, at)| effective(*left, *at) < self.per_minute);
            if held.len() >= HELD_MAX {
                // Never evict an entry that is still waiting (depleted below 1 token).
                let victim = held
                    .iter()
                    .filter(|(_, (left, at))| effective(*left, *at) >= 1.0)
                    .max_by(|(_, (left_a, at_a)), (_, (left_b, at_b))| {
                        effective(*left_a, *at_a)
                            .total_cmp(&effective(*left_b, *at_b))
                            .then_with(|| at_b.cmp(at_a))
                    })
                    .map(|(entry, _)| entry.clone());
                let Some(victim) = victim else {
                    return false;
                };
                held.remove(&victim);
            }
        }
        let (left, at) = held.entry(key).or_insert((self.per_minute, now));
        *left = effective(*left, *at);
        *at = now;
        if *left < 1.0 {
            return false;
        }
        *left -= 1.0;
        true
    }
}

struct Bucket {
    burst: f64,
    per_second: f64,
    left: f64,
    at: Option<Instant>,
}

impl Bucket {
    fn new(burst: f64, per_second: f64) -> Self {
        Self {
            burst,
            per_second,
            left: burst,
            at: None,
        }
    }

    fn refill(&mut self, now: Instant) {
        if let Some(prev) = self.at {
            let grown = now.saturating_duration_since(prev).as_secs_f64() * self.per_second;
            self.left = (self.left + grown).min(self.burst);
        }
        self.at = Some(now);
    }

    fn wait_for_one(&self) -> Duration {
        if self.left >= 1.0 {
            Duration::ZERO
        } else {
            Duration::from_secs_f64(((1.0 - self.left) / self.per_second).max(0.0))
        }
    }

    fn take(&mut self) {
        self.left = (self.left - 1.0).max(0.0);
    }

    fn refund(&mut self) {
        self.left = (self.left + 1.0).min(self.burst);
    }
}

type AddressTry = (u32, Instant, bool);

struct Tries {
    by_address: HashMap<IpAddr, AddressTry>,
    clean: Bucket,
    shared: Bucket,
}

impl Default for Tries {
    fn default() -> Self {
        Self {
            by_address: HashMap::new(),
            clean: Bucket::new(CLEAN_BURST, CLEAN_PER_SECOND),
            shared: Bucket::new(SHARED_BURST, SHARED_PER_SECOND),
        }
    }
}

#[derive(Default)]
pub struct CodeGate {
    tries: Mutex<Tries>,
}

fn wait_after(wrong: u32) -> Duration {
    match wrong.checked_sub(FREE_TRIES) {
        None => Duration::ZERO,
        Some(more) => WAIT_FIRST
            .saturating_mul(1 << more.min(10))
            .min(WAIT_LONGEST),
    }
}

impl CodeGate {
    /// Call before looking at a code. It counts as wrong until `was_right`, so trying many at once is no way around.
    /// The error is how long to wait.
    pub fn enter(&self, address: IpAddr, now: Instant) -> Result<(), Duration> {
        let mut tries = locked(&self.tries);
        tries.clean.refill(now);
        tries.shared.refill(now);
        let address = block_of(address);
        if tries.by_address.len() >= HELD_MAX && !tries.by_address.contains_key(&address) {
            // Throw out entries that are full again (past FORGET_AFTER) first.
            tries
                .by_address
                .retain(|_, (_, at, _)| now.saturating_duration_since(*at) < FORGET_AFTER);
            if tries.by_address.len() >= HELD_MAX {
                // Never evict an entry that is still waiting in backoff.
                let is_waiting = |wrong: u32, at: Instant| {
                    let since = now.saturating_duration_since(at);
                    since < FORGET_AFTER && !wait_after(wrong).saturating_sub(since).is_zero()
                };
                let victim = tries
                    .by_address
                    .iter()
                    .filter(|(_, (wrong, at, _))| !is_waiting(*wrong, *at))
                    .min_by_key(|(_, (wrong, at, _))| (*wrong, *at))
                    .map(|(entry, _)| *entry);
                let Some(victim) = victim else {
                    return Err(WAIT_FIRST);
                };
                tries.by_address.remove(&victim);
            }
        }
        let mut per_ip_wait = Duration::ZERO;
        let mut wrong = 0;
        if let Some((held, at, _)) = tries.by_address.get(&address) {
            let since = now.saturating_duration_since(*at);
            if since < FORGET_AFTER {
                wrong = *held;
                per_ip_wait = wait_after(wrong).saturating_sub(since);
            }
        }
        if !per_ip_wait.is_zero() {
            return Err(per_ip_wait);
        }
        // An address with up to two wrong tries counts as clean: draw from `shared` first and
        // fall back to `clean`, keeping `clean` untouched by repeat guessers (`wrong > 2`).
        let used_clean = if wrong <= CLEAN_WRONG_MAX {
            if tries.shared.left >= 1.0 {
                tries.shared.take();
                false
            } else if tries.clean.left >= 1.0 {
                tries.clean.take();
                true
            } else {
                let wait = tries.clean.wait_for_one().min(tries.shared.wait_for_one());
                return Err(wait.max(Duration::from_millis(1)));
            }
        } else if tries.shared.left >= 1.0 {
            tries.shared.take();
            false
        } else {
            return Err(tries.shared.wait_for_one().max(Duration::from_millis(1)));
        };
        tries
            .by_address
            .insert(address, (wrong + 1, now, used_clean));
        Ok(())
    }

    pub fn was_right(&self, address: IpAddr) {
        let mut tries = locked(&self.tries);
        if let Some((_, _, used_clean)) = tries.by_address.remove(&block_of(address)) {
            if used_clean {
                tries.clean.refund();
            } else {
                tries.shared.refund();
            }
        }
    }

    /// Stamps the end of a failed check so any backoff runs in full after PBKDF2 finishes.
    pub fn finish_failed(&self, address: IpAddr) {
        let mut tries = locked(&self.tries);
        if let Some((_, at, _)) = tries.by_address.get_mut(&block_of(address)) {
            *at = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(last: u8) -> IpAddr {
        IpAddr::from([192, 0, 2, last])
    }

    #[test]
    fn a_limiter_counts_per_person_and_fills_up_again() {
        let limiter = Limiter::new(3);
        let start = Instant::now();
        assert_eq!(
            [0; 4].map(|_| limiter.allows("a", start)),
            [true, true, true, false]
        );
        assert!(limiter.allows("b", start));
        assert!(!limiter.allows("a", start + Duration::from_secs(10)));
        assert!(limiter.allows("a", start + Duration::from_secs(31)));
    }

    #[test]
    fn wrong_codes_slow_one_address_down() {
        let gate = CodeGate::default();
        let start = Instant::now();
        for _ in 0..FREE_TRIES {
            assert!(gate.enter(address(1), start).is_ok());
        }
        assert_eq!(gate.enter(address(1), start), Err(WAIT_FIRST));
        assert!(gate.enter(address(2), start).is_ok());
        assert!(gate.enter(address(1), start + WAIT_FIRST).is_ok());
        assert_eq!(
            gate.enter(address(1), start + WAIT_FIRST),
            Err(WAIT_FIRST * 2)
        );
        // Never longer than five minutes, however often.
        assert_eq!(wait_after(u32::MAX), WAIT_LONGEST);
        gate.was_right(address(1));
        assert!(gate.enter(address(1), start + WAIT_FIRST).is_ok());
    }

    #[test]
    fn full_limiter_forgets_full_first_and_never_evicts_waiting() {
        let limiter = Limiter::new(10);
        let start = Instant::now();
        // Exhaust key 0 so it is actively waiting (0 tokens left).
        for _ in 0..10 {
            assert!(limiter.allows(0, start));
        }
        assert!(!limiter.allows(0, start));
        // Fill the remaining slots with light callers (9 tokens left).
        for idx in 1..HELD_MAX {
            let at = start + Duration::from_micros(idx as u64);
            assert!(limiter.allows(idx, at));
        }
        // A brand-new caller evicts a non-waiting light caller, NEVER waiting key 0.
        let after = start + Duration::from_millis(20);
        assert!(limiter.allows(HELD_MAX + 1, after));
        assert!(!limiter.allows(0, after));
        {
            let held = locked(&limiter.held);
            assert_eq!(held.len(), HELD_MAX);
            assert!(held.contains_key(&0));
        }
        // After 7s the light callers (1 token spent at 10/min -> full after 6s) are full again
        // and get thrown out first while key 0 (still below full) stays tracked.
        let later = start + Duration::from_secs(7);
        assert!(limiter.allows(HELD_MAX + 2, later));
        assert!(locked(&limiter.held).len() < HELD_MAX);

        // When every single slot is actively waiting, a new stranger is refused instead of evicting one.
        let saturated = Limiter::new(1);
        for idx in 0..HELD_MAX {
            assert!(saturated.allows(idx, start));
        }
        assert!(!saturated.allows(HELD_MAX + 1, start));
        assert!(locked(&saturated.held).contains_key(&0));
    }

    #[test]
    fn many_addresses_together_slow_everyone_a_little() {
        let gate = CodeGate::default();
        let start = Instant::now();
        // 60 initial tries (40 shared + 20 clean) succeed, then the 61st must wait.
        for last in 0..60 {
            assert!(gate.enter(address(last), start).is_ok());
        }
        assert!(gate.enter(address(200), start).is_err());
        // Refills at 5/sec overall (3.5/s shared + 1.5/s clean), so a try passes within 0.3s.
        assert!(
            gate.enter(address(200), start + Duration::from_millis(300))
                .is_ok()
        );
        assert!(gate.enter(address(201), start + FORGET_AFTER).is_ok());
    }

    #[test]
    fn clean_addresses_cannot_be_starved_by_repeat_guessers() {
        let gate = CodeGate::default();
        let start = Instant::now();
        // Family makes two typos (wrong == 2 still counts as clean!).
        let family = address(250);
        assert!(gate.enter(family, start).is_ok());
        assert!(gate.enter(family, start).is_ok());
        // 10 attacker addresses guess 4 times each (40 tries): drains `shared`, leaves `clean` open.
        for attacker in 1..=10 {
            for _ in 0..4 {
                let _outcome = gate.enter(address(attacker), start);
            }
        }
        // Family (at wrong == 2, still clean) gets through immediately via the clean reserve.
        assert!(gate.enter(family, start).is_ok());

        // Separately, 40 other networks guess once each: clean family address still gets through.
        let gate2 = CodeGate::default();
        for net in 0..40 {
            assert!(gate2.enter(address(net), start).is_ok());
        }
        assert!(gate2.enter(family, start).is_ok());

        // Repeat guessers (wrong >= 3) draining shared every 300ms cannot starve clean addresses.
        let gate3 = CodeGate::default();
        for idx in 0..60 {
            assert!(gate3.enter(address(idx), start).is_ok());
        }
        for idx in 0..10 {
            for _ in 0..2 {
                let _outcome = gate3.enter(address(idx), start + Duration::from_secs(2));
            }
        }
        // Now attackers 0..10 have wrong >= 3; keep draining shared for 1s, clean refills 1.5 tokens.
        for step in 1..=5 {
            let now = start + Duration::from_secs(2) + Duration::from_millis(step * 200);
            let _outcome = gate3.enter(address(u8::try_from(step % 10).unwrap()), now);
        }
        assert!(gate3.enter(family, start + Duration::from_secs(3)).is_ok());
    }

    #[test]
    fn a_block_of_ipv6_is_one_person() {
        let block = |text: &str| block_of(text.parse().unwrap());
        // Every per-address limit groups IPv6 by /48.
        assert_eq!(block("2001:db8:1:2:3::4"), block("2001:db8:1:ffff::1"));
        assert_eq!(block("2001:db8:1:2::1"), block("2001:db8:1:3::1"));
        assert_ne!(block("2001:db8:1:2::1"), block("2001:db8:2:2::1"));
        assert_eq!(block("::ffff:192.0.2.1"), address(1));
    }
}
