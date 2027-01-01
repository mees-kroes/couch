//! On-demand in-memory cache and singleflight fetcher for live TV channel screenshots
//! (`GET /img/{key}/live/{channel id}-s.jpg` and `-l.jpg`).
//!
//! Never writes to disk, never prefetches, never logs errors, never follows redirects,
//! and enforces HTTPS (in production), explicit `hosts`, public IPs, 1 MB cap, and JPEG magic bytes.
use std::{
    collections::HashMap,
    sync::{Arc, Condvar, Mutex, PoisonError},
    time::{Duration, Instant},
};

use axum::body::Bytes;

use crate::{
    error::{SourceError, SourceResult},
    fetch::{ConditionalReply, PublicClient, TestMediaRoutes, is_allowed_host_url, locked},
    tv_guides::{LivePictureTarget, OfficialLogo},
};

const LIVE_PICTURE_BYTES_MAX: u64 = 1024 * 1024;
const CACHE_ENTRIES_MAX: usize = 96;
const NOT_FOUND_ENTRIES_MAX: usize = 256;
const OUTWARD_CONCURRENT_MAX: usize = 8;
const DEFAULT_FRESH: Duration = Duration::from_secs(10);
const DEFAULT_STALE: Duration = Duration::from_secs(60);
const DEFAULT_NOT_FOUND: Duration = Duration::from_secs(60);
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(3);

/// Requested size of a live TV screenshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LivePictureSize {
    Small,
    Large,
}

impl LivePictureSize {
    /// Parses `{channel_id}-s.jpg` or `{channel_id}-l.jpg`.
    pub fn parse_file(file: &str) -> Option<(&str, Self)> {
        if let Some(id) = file.strip_suffix("-s.jpg") {
            Some((id, Self::Small))
        } else if let Some(id) = file.strip_suffix("-l.jpg") {
            Some((id, Self::Large))
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Timings {
    fresh: Duration,
    stale: Duration,
    not_found: Duration,
    timeout: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            fresh: DEFAULT_FRESH,
            stale: DEFAULT_STALE,
            not_found: DEFAULT_NOT_FOUND,
            timeout: DEFAULT_TIMEOUT,
        }
    }
}

struct CachedPicture {
    bytes: Bytes,
    fetched_at: Instant,
    use_seq: u64,
}

enum FlightState {
    Pending,
    Done(Option<Bytes>),
}

enum FlightOutcome {
    Done(Option<Bytes>),
    TimedOut,
}

struct PictureFlight {
    state: Mutex<FlightState>,
    ready: Condvar,
    deadline: Instant,
}

impl PictureFlight {
    const fn new(deadline: Instant) -> Self {
        Self {
            state: Mutex::new(FlightState::Pending),
            ready: Condvar::new(),
            deadline,
        }
    }

    fn finish(&self, outcome: Option<Bytes>) {
        let mut guard = locked(&self.state);
        if matches!(*guard, FlightState::Pending) {
            *guard = FlightState::Done(outcome);
            drop(guard);
            self.ready.notify_all();
        }
    }

    /// Waits until the coalesced fetch finishes or its deadline passes.
    fn wait(&self) -> FlightOutcome {
        let mut guard = locked(&self.state);
        loop {
            if let FlightState::Done(outcome) = &*guard {
                return FlightOutcome::Done(outcome.clone());
            }
            let now = Instant::now();
            if now >= self.deadline {
                return FlightOutcome::TimedOut;
            }
            guard = self
                .ready
                .wait_timeout(guard, self.deadline.saturating_duration_since(now))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

#[derive(Default)]
struct CacheState {
    entries: HashMap<String, CachedPicture>,
    not_found: HashMap<String, Instant>,
    in_flight: HashMap<String, Arc<PictureFlight>>,
    use_seq: u64,
}

impl CacheState {
    fn next_seq(&mut self) -> u64 {
        self.use_seq = self.use_seq.saturating_add(1);
        self.use_seq
    }

    fn store_picture(&mut self, url: String, bytes: Bytes, now: Instant, stale_ttl: Duration) {
        self.not_found.remove(&url);
        let seq = self.next_seq();
        if let Some(existing) = self.entries.get_mut(&url) {
            existing.bytes = bytes;
            existing.fetched_at = now;
            existing.use_seq = seq;
            return;
        }
        if self.entries.len() >= CACHE_ENTRIES_MAX {
            // First drop anything older than the stale window, then evict the least-recently-used entry.
            self.entries
                .retain(|_, entry| now.saturating_duration_since(entry.fetched_at) <= stale_ttl);
            if self.entries.len() >= CACHE_ENTRIES_MAX
                && let Some(oldest_key) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, entry)| entry.use_seq)
                    .map(|(key, _)| key.clone())
            {
                self.entries.remove(&oldest_key);
            }
        }
        self.entries.insert(
            url,
            CachedPicture {
                bytes,
                fetched_at: now,
                use_seq: seq,
            },
        );
    }

    fn store_not_found(&mut self, url: String, until: Instant, now: Instant) {
        self.entries.remove(&url);
        if self.not_found.len() >= NOT_FOUND_ENTRIES_MAX {
            self.not_found.retain(|_, expires| *expires > now);
            if self.not_found.len() >= NOT_FOUND_ENTRIES_MAX
                && let Some(earliest_key) = self
                    .not_found
                    .iter()
                    .min_by_key(|(_, expires)| **expires)
                    .map(|(key, _)| key.clone())
            {
                self.not_found.remove(&earliest_key);
            }
        }
        self.not_found.insert(url, until);
    }

    fn stale_fallback(&mut self, url: &str, now: Instant, stale_ttl: Duration) -> Option<Bytes> {
        let is_usable = self
            .entries
            .get(url)
            .is_some_and(|entry| now.saturating_duration_since(entry.fetched_at) <= stale_ttl);
        if !is_usable {
            return None;
        }
        let seq = self.next_seq();
        let entry = self.entries.get_mut(url)?;
        entry.use_seq = seq;
        Some(entry.bytes.clone())
    }
}

struct OutwardSlots {
    active: Mutex<usize>,
    freed: Condvar,
}

impl OutwardSlots {
    const fn new() -> Self {
        Self {
            active: Mutex::new(0),
            freed: Condvar::new(),
        }
    }

    fn try_acquire(&self, deadline: Instant) -> Option<OutwardSlotGuard<'_>> {
        let mut active = locked(&self.active);
        loop {
            if *active < OUTWARD_CONCURRENT_MAX {
                *active += 1;
                return Some(OutwardSlotGuard { slots: self });
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            active = self
                .freed
                .wait_timeout(active, deadline.saturating_duration_since(now))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

struct OutwardSlotGuard<'slots> {
    slots: &'slots OutwardSlots,
}

impl Drop for OutwardSlotGuard<'_> {
    fn drop(&mut self) {
        let mut active = locked(&self.slots.active);
        *active = active.saturating_sub(1);
        drop(active);
        self.slots.freed.notify_all();
    }
}

struct FlightCleanup<'cache> {
    cache: &'cache LivePictures,
    url: String,
    flight: Arc<PictureFlight>,
    finished: bool,
}

impl FlightCleanup<'_> {
    fn complete(&mut self, outcome: Option<Bytes>) {
        self.finished = true;
        locked(&self.cache.state).in_flight.remove(&self.url);
        self.flight.finish(outcome);
    }
}

impl Drop for FlightCleanup<'_> {
    fn drop(&mut self) {
        if !self.finished {
            locked(&self.cache.state).in_flight.remove(&self.url);
            self.flight.finish(None);
        }
    }
}

/// In-memory cache and coalesced public fetcher for live channel screenshots.
pub struct LivePictures {
    state: Mutex<CacheState>,
    slots: OutwardSlots,
    timings: Mutex<Timings>,
    client: Mutex<Arc<PublicClient>>,
}

impl Default for LivePictures {
    fn default() -> Self {
        Self::new()
    }
}

/// Result of a fast in-memory lookup before entering the async picture gate.
pub enum CachedLivePicture {
    Hit(Bytes),
    NotFound,
    Miss,
}

fn target_url(target: &LivePictureTarget, size: LivePictureSize) -> String {
    let suffix = match size {
        LivePictureSize::Small => target.small_suffix.as_str(),
        LivePictureSize::Large => target.large_suffix.as_str(),
    };
    format!("{}{suffix}", target.base_url)
}

impl LivePictures {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(CacheState::default()),
            slots: OutwardSlots::new(),
            timings: Mutex::new(Timings::default()),
            client: Mutex::new(Arc::new(PublicClient::new(DEFAULT_TIMEOUT, None))),
        }
    }

    #[doc(hidden)]
    pub fn set_test_routes(&self, routes: TestMediaRoutes) {
        let timeout = locked(&self.timings).timeout;
        *locked(&self.client) = Arc::new(PublicClient::new(timeout, Some(routes)));
    }

    #[doc(hidden)]
    pub fn set_test_timings(
        &self,
        fresh: Duration,
        stale: Duration,
        not_found: Duration,
        timeout: Duration,
    ) {
        *locked(&self.timings) = Timings {
            fresh,
            stale,
            not_found,
            timeout,
        };
    }

    /// Checks only the in-memory fresh and negative caches so cached live pictures never wait at the gate.
    pub fn cached(&self, target: &LivePictureTarget, size: LivePictureSize) -> CachedLivePicture {
        let url = target_url(target, size);
        let requires_https = locked(&self.client).requires_https();
        if !is_allowed_host_url(&url, &target.hosts, requires_https) {
            return CachedLivePicture::NotFound;
        }
        let fresh_ttl = locked(&self.timings).fresh;
        let now = Instant::now();
        let mut state = locked(&self.state);
        if let Some(&until) = state.not_found.get(&url) {
            if now < until {
                return CachedLivePicture::NotFound;
            }
            state.not_found.remove(&url);
        }
        let is_fresh = state
            .entries
            .get(&url)
            .is_some_and(|entry| now.saturating_duration_since(entry.fetched_at) <= fresh_ttl);
        if is_fresh {
            let seq = state.next_seq();
            if let Some(entry) = state.entries.get_mut(&url) {
                entry.use_seq = seq;
                return CachedLivePicture::Hit(entry.bytes.clone());
            }
        }
        CachedLivePicture::Miss
    }

    /// Returns JPEG bytes for `target` at `size`, or `None` on any error.
    pub fn get(&self, target: &LivePictureTarget, size: LivePictureSize) -> Option<Bytes> {
        let url = target_url(target, size);
        let client = Arc::clone(&locked(&self.client));
        if !is_allowed_host_url(&url, &target.hosts, client.requires_https()) {
            return None;
        }
        let timings = *locked(&self.timings);
        let now = Instant::now();
        let fetch_deadline = now + timings.timeout;

        let action = {
            let mut state = locked(&self.state);
            if let Some(&until) = state.not_found.get(&url) {
                if now < until {
                    CacheDecision::NegativeHit
                } else {
                    state.not_found.remove(&url);
                    Self::decide_cache_or_flight(
                        &mut state,
                        &url,
                        now,
                        timings.fresh,
                        fetch_deadline,
                    )
                }
            } else {
                Self::decide_cache_or_flight(&mut state, &url, now, timings.fresh, fetch_deadline)
            }
        };

        let flight = match action {
            CacheDecision::Hit(bytes) => return Some(bytes),
            CacheDecision::NegativeHit => return None,
            CacheDecision::Wait(existing) => {
                return match existing.wait() {
                    FlightOutcome::Done(outcome) => outcome,
                    FlightOutcome::TimedOut => {
                        locked(&self.state).stale_fallback(&url, Instant::now(), timings.stale)
                    }
                };
            }
            CacheDecision::Fetch(created) => created,
        };

        let deadline = flight.deadline;
        let mut cleanup = FlightCleanup {
            cache: self,
            url: url.clone(),
            flight,
            finished: false,
        };

        let fetched = if let Some(_slot) = self.slots.try_acquire(deadline) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                Err(SourceError::TimedOut)
            } else {
                client.get_conditional(
                    &url,
                    None,
                    "image/jpeg",
                    LIVE_PICTURE_BYTES_MAX,
                    remaining,
                    &target.hosts,
                )
            }
        } else {
            Err(SourceError::TimedOut)
        };

        let done_at = Instant::now();
        let outcome = match fetched {
            Ok(ConditionalReply::Body { body, .. }) if is_jpeg_bytes(&body) => {
                let bytes = Bytes::from(body);
                locked(&self.state).store_picture(url, bytes.clone(), done_at, timings.stale);
                Some(bytes)
            }
            Err(SourceError::NotFound) => {
                locked(&self.state).store_not_found(url, done_at + timings.not_found, done_at);
                None
            }
            _ => locked(&self.state).stale_fallback(&url, done_at, timings.stale),
        };

        cleanup.complete(outcome.clone());
        outcome
    }

    /// Fetches an official channel logo. The caller keeps it, so nothing is remembered here.
    pub fn fetch_logo(
        &self,
        logo: &OfficialLogo,
        bytes_max: u64,
        timeout: Duration,
    ) -> SourceResult<Vec<u8>> {
        let client = Arc::clone(&locked(&self.client));
        let accept = "image/png,image/jpeg;q=0.9";
        match client.get_conditional(&logo.url, None, accept, bytes_max, timeout, &logo.hosts)? {
            ConditionalReply::Body { body, .. } => Ok(body),
            ConditionalReply::NotModified => Err(SourceError::Refused(304)),
        }
    }

    fn decide_cache_or_flight(
        state: &mut CacheState,
        url: &str,
        now: Instant,
        fresh_ttl: Duration,
        deadline: Instant,
    ) -> CacheDecision {
        let is_fresh = state
            .entries
            .get(url)
            .is_some_and(|entry| now.saturating_duration_since(entry.fetched_at) <= fresh_ttl);
        if is_fresh {
            let seq = state.next_seq();
            if let Some(entry) = state.entries.get_mut(url) {
                entry.use_seq = seq;
                return CacheDecision::Hit(entry.bytes.clone());
            }
        }
        if let Some(existing) = state.in_flight.get(url) {
            return CacheDecision::Wait(Arc::clone(existing));
        }
        let created = Arc::new(PictureFlight::new(deadline));
        state.in_flight.insert(url.to_owned(), Arc::clone(&created));
        CacheDecision::Fetch(created)
    }
}

enum CacheDecision {
    Hit(Bytes),
    NegativeHit,
    Wait(Arc<PictureFlight>),
    Fetch(Arc<PictureFlight>),
}

/// Checks JPEG magic bytes (`FF D8 FF`).
pub fn is_jpeg_bytes(bytes: &[u8]) -> bool {
    bytes.len() >= 3 && bytes.starts_with(&[0xFF, 0xD8, 0xFF])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jpeg_magic_bytes_rejects_html_png_and_empty() {
        assert!(is_jpeg_bytes(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00]));
        assert!(!is_jpeg_bytes(b""));
        assert!(!is_jpeg_bytes(&[0xFF, 0xD8]));
        assert!(!is_jpeg_bytes(b"<!doctype html>"));
        assert!(!is_jpeg_bytes(b"\x89PNG\r\n\x1a\n"));
    }

    #[test]
    fn parses_live_picture_filenames() {
        assert_eq!(
            LivePictureSize::parse_file("ch-0123456789abcdef-s.jpg"),
            Some(("ch-0123456789abcdef", LivePictureSize::Small))
        );
        assert_eq!(
            LivePictureSize::parse_file("ch-0123456789abcdef-l.jpg"),
            Some(("ch-0123456789abcdef", LivePictureSize::Large))
        );
        assert!(LivePictureSize::parse_file("ch-0123456789abcdef.jpg").is_none());
        assert!(LivePictureSize::parse_file("ch-0123456789abcdef-m.jpg").is_none());
    }

    #[test]
    fn cache_evicts_lru_above_ninety_six_entries() {
        let mut state = CacheState::default();
        let now = Instant::now();
        for idx in 0..110_u32 {
            state.store_picture(
                format!("https://a.example/{idx}"),
                Bytes::from_static(&[0xFF, 0xD8, 0xFF]),
                now,
                DEFAULT_STALE,
            );
        }
        assert_eq!(state.entries.len(), CACHE_ENTRIES_MAX);
        assert!(!state.entries.contains_key("https://a.example/0"));
        assert!(state.entries.contains_key("https://a.example/109"));
    }

    #[test]
    fn picture_flight_wait_gives_up_at_deadline() {
        let started = Instant::now();
        let flight = PictureFlight::new(started + Duration::from_millis(40));
        assert!(matches!(flight.wait(), FlightOutcome::TimedOut));
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(30), "{elapsed:?}");
        assert!(elapsed < Duration::from_millis(500), "{elapsed:?}");
    }
}
