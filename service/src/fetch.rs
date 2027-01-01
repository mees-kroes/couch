//! The only way out to other servers. Holds the limits on how many requests run at once, how fast they
//! start, how long they take and how large an answer may be, and leaves a server alone after errors.
use std::{
    io::Read,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use subtitle_timing::{Bytes, Part, ReadError};
use ureq::unversioned::{
    resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver},
    transport::{DefaultConnector, NextTimeout},
};

use crate::{
    diary::{Diary, OutwardKind},
    error::{SourceError, SourceResult},
};

pub const RANGE_BYTES_MAX: u64 = 8 * 1024 * 1024;
pub const RANGE_TIMEOUT: Duration = Duration::from_secs(10);
const RANGE_REDIRECTS_MAX: usize = 5;
const RANGE_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

const QUEUE_WAIT: Duration = Duration::from_secs(60);
const PAUSE_FIRST: Duration = Duration::from_secs(5);
const PAUSE_LONGEST: Duration = Duration::from_secs(300);
const SLOW_DOWN_WAITED: Duration = Duration::from_secs(10);
const SLOW_DOWN_MAX: Duration = Duration::from_hours(1);
/// So many failures in a row before a server is left alone.
const FAILURES_ALLOWED: u32 = 3;

pub fn locked<Held>(mutex: &Mutex<Held>) -> MutexGuard<'_, Held> {
    // A panic elsewhere never leaves these values half changed, so they stay usable.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub at_once: usize,
    /// Time between the starts of two requests.
    pub spacing: Duration,
    pub timeout: Duration,
    pub tries: u32,
    /// Before the second try. Doubles after that.
    pub retry_wait: Duration,
}

#[derive(Debug, Default)]
struct GateState {
    running: usize,
    next_start: Option<Instant>,
    failures: u32,
    paused_until: Option<Instant>,
    /// Upstream said how long. A good answer to an earlier request does not end this.
    asked_to_wait_until: Option<Instant>,
    last_error: Option<SourceError>,
}

impl GateState {
    fn is_paused(&self, now: Instant) -> bool {
        [self.paused_until, self.asked_to_wait_until]
            .into_iter()
            .flatten()
            .any(|until| until > now)
    }
}

type FetcherDiary = OnceLock<(Arc<Diary>, OutwardKind)>;

pub struct Fetcher {
    agent: ureq::Agent,
    limits: Limits,
    public_only: bool,
    state: Mutex<GateState>,
    freed: Condvar,
    diary: FetcherDiary,
}

pub struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Answer when redirects are inspected rather than treated as an error.
pub enum RedirectReply {
    Body(Reply),
    Redirect(String),
}

/// What `/api/health` may say about a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Condition {
    Fine,
    Failing,
    Paused,
}

pub enum Request<'req> {
    Get {
        url: &'req str,
        header: (&'static str, &'req str),
        /// Instead of our own name.
        user_agent: Option<&'req str>,
    },
    Post {
        url: &'req str,
        header: (&'static str, &'req str),
        user_agent: Option<&'req str>,
        json: &'req [u8],
    },
    Delete {
        url: &'req str,
        header: (&'static str, &'req str),
        user_agent: Option<&'req str>,
    },
}

const USER_AGENT: &str = "couch/0.1";

/// Refuses to connect to any address inside the network, including after DNS resolution. Only the
/// hosts that the settings name (`home`, lower case) may have a home address.
#[derive(Debug, Default)]
struct PublicResolver {
    home: Vec<String>,
}

impl PublicResolver {
    /// `host` in lower case, without a closing dot.
    fn may_use(&self, host: &str, address: IpAddr) -> bool {
        is_public_ip(address)
            || (is_home_ip(address) && self.home.iter().any(|named| named == host))
    }
}

impl Resolver for PublicResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let resolved = DefaultResolver::default().resolve(uri, config, timeout)?;
        let host = uri.host().unwrap_or("").trim_end_matches('.');
        let host = host.to_ascii_lowercase();
        if resolved.is_empty() || !resolved.iter().all(|addr| self.may_use(&host, addr.ip())) {
            return Err(ureq::Error::HostNotFound);
        }
        Ok(resolved)
    }
}

/// True only for globally routable unicast addresses. Refuses loopback, private, link-local,
/// shared carrier-grade NAT, multicast, documentation, reserved and IPv4-mapped internal addresses.
pub fn is_public_ip(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(addr) => is_public_ipv4(addr),
        IpAddr::V6(addr) => is_public_ipv6(addr),
    }
}

/// `100.64.0.0/10`: what providers share out among their customers, and what Tailscale hands out.
fn is_carrier_shared(addr: Ipv4Addr) -> bool {
    let [first, second, ..] = addr.octets();
    first == 100 && (64..=127).contains(&second)
}

/// A machine at home. Never this machine itself, and never a link-local address, where the
/// machines of a cloud provider can ask for their keys.
fn is_home_ip(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(addr) => addr.is_private() || is_carrier_shared(addr),
        IpAddr::V6(addr) => addr.is_unique_local(),
    }
}

/// True for the lower-case name or IPv4 address of a machine at home: a name without a dot, or one
/// under an ending that only home networks use.
pub fn is_home_host(host: &str) -> bool {
    if let Ok(addr) = host.parse::<Ipv4Addr>() {
        return is_home_ip(IpAddr::V4(addr));
    }
    if host == "localhost" || is_number_like(host) {
        return false;
    }
    let last_label = host.rsplit('.').next().unwrap_or("");
    !host.contains('.')
        || matches!(last_label, "local" | "internal" | "lan")
        || host.ends_with(".home.arpa")
}

/// Forms that some programs read as an address, such as `0x7f000001`, `2130706433` and `127.1`.
fn is_number_like(lower: &str) -> bool {
    let last_label = lower.rsplit('.').next().unwrap_or("");
    lower
        .bytes()
        .all(|byte| byte.is_ascii_hexdigit() || byte == b'x')
        || (!last_label.is_empty()
            && (last_label.bytes().all(|byte| byte.is_ascii_digit())
                || last_label.strip_prefix("0x").is_some_and(|hex| {
                    !hex.is_empty() && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
                })))
}

fn is_public_ipv4(addr: Ipv4Addr) -> bool {
    let [first, second, third, _] = addr.octets();
    let is_cgnat = is_carrier_shared(addr);
    let is_ietf_protocol = first == 192 && second == 0 && third == 0;
    let is_benchmark = first == 198 && (second == 18 || second == 19);
    let is_reserved = first >= 240;
    !(first == 0
        || addr.is_private()
        || addr.is_loopback()
        || addr.is_link_local()
        || addr.is_broadcast()
        || addr.is_documentation()
        || addr.is_multicast()
        || is_cgnat
        || is_ietf_protocol
        || is_benchmark
        || is_reserved)
}

fn is_public_ipv6(addr: Ipv6Addr) -> bool {
    let segments = addr.segments();
    let is_global_unicast = (segments[0] & 0xe000) == 0x2000;
    let is_documentation = segments[0] == 0x2001 && segments[1] == 0x0db8;
    let is_teredo = segments[0] == 0x2001 && segments[1] == 0x0000;
    let is_6to4 = segments[0] == 0x2002;
    let is_benchmark = segments[0] == 0x2001 && segments[1] == 0x0002 && segments[2] == 0x0000;
    let is_orchid = segments[0] == 0x2001 && (segments[1] & 0xfff0) == 0x0020;
    is_global_unicast && !is_documentation && !is_teredo && !is_6to4 && !is_benchmark && !is_orchid
}

enum AuthorityHost<'url> {
    Ipv6(Ipv6Addr, &'url str),
    Name { raw: &'url str, trimmed: &'url str },
}

fn is_plain_port(port: &str) -> bool {
    !port.is_empty()
        && port.bytes().all(|byte| byte.is_ascii_digit())
        && port.parse::<u16>().is_ok()
}

/// Parses an `http://` or `https://` authority strictly so players and this service always agree on
/// the host: only ASCII letters, digits, `-`, `.`, `_`, a bare bracketed IPv6 literal without a
/// zone, and an optional digits-only port.
fn plain_authority_host(url: &str) -> Option<AuthorityHost<'_>> {
    if url.bytes().any(|byte| byte <= b' ' || byte == 0x7f) {
        return None;
    }
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() || !authority.is_ascii() {
        return None;
    }
    if let Some(bracketed) = authority.strip_prefix('[') {
        let (inside, after) = bracketed.split_once(']')?;
        if !after.is_empty() {
            let port = after.strip_prefix(':')?;
            if !is_plain_port(port) {
                return None;
            }
        }
        if inside.is_empty()
            || !inside
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b':' || byte == b'.')
        {
            return None;
        }
        let addr: Ipv6Addr = inside.parse().ok()?;
        return Some(AuthorityHost::Ipv6(addr, inside));
    }
    let host = if let Some((name, port)) = authority.split_once(':') {
        if !is_plain_port(port) {
            return None;
        }
        name
    } else {
        authority
    };
    if host.is_empty()
        || !host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_'))
    {
        return None;
    }
    let trimmed = host.strip_suffix('.').unwrap_or(host);
    if trimmed.is_empty() || trimmed.split('.').any(str::is_empty) {
        return None;
    }
    Some(AuthorityHost::Name { raw: host, trimmed })
}

/// Checks an external HTTP(S) address before handing it to an app or fetching it:
/// plain authority without credentials or ambiguous characters, public IP or public domain name,
/// and none of `forbidden`.
pub fn is_safe_public_url(url: &str, forbidden: &[&str]) -> bool {
    let Some(parsed) = plain_authority_host(url) else {
        return false;
    };
    if holds_any(url, forbidden) {
        return false;
    }
    let (raw_host, trimmed) = match parsed {
        AuthorityHost::Ipv6(addr, _) => return is_public_ip(IpAddr::V6(addr)),
        AuthorityHost::Name { raw, trimmed } => (raw, trimmed),
    };
    if let Ok(addr) = raw_host.parse::<Ipv4Addr>() {
        return is_public_ip(IpAddr::V4(addr));
    }
    let lower = trimmed.to_ascii_lowercase();
    let is_this_machine = lower == "localhost" || lower.ends_with(".localhost");
    !is_number_like(&lower) && !is_this_machine && !is_home_host(&lower)
}

/// Where a film may come from: any public address, or a machine at home that is in `named`
/// (lower case, from the settings).
pub fn is_safe_stream_url(url: &str, forbidden: &[&str], named: &[String]) -> bool {
    is_safe_public_url(url, forbidden)
        || (is_home_url(url)
            && !holds_any(url, forbidden)
            && url_host(url).is_some_and(|host| named.contains(&host)))
}

/// True when the address points at a machine at home.
pub fn is_home_url(url: &str) -> bool {
    url_host(url).is_some_and(|host| is_home_host(&host))
}

fn holds_any(url: &str, forbidden: &[&str]) -> bool {
    let lower = url.to_ascii_lowercase();
    forbidden
        .iter()
        .any(|secret| !secret.is_empty() && lower.contains(&secret.to_ascii_lowercase()))
}

/// True for loopback and private addresses (`127.0.0.0/8`, RFC 1918, `::1`, IPv6 ULA).
/// Excludes link-local addresses such as cloud metadata endpoints.
fn is_private_or_loopback_ip(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(addr) => addr.is_loopback() || addr.is_private(),
        IpAddr::V6(addr) => addr.is_loopback() || addr.is_unique_local(),
    }
}

/// True only when the host written in a configured HTTP(S) address is itself a private or
/// loopback IP literal or `localhost`, so an administrator can point a setting at a server
/// at home without opening DNS-based redirects to the local network.
pub fn is_local_setting_url(url: &str) -> bool {
    let Some(parsed) = plain_authority_host(url) else {
        return false;
    };
    match parsed {
        AuthorityHost::Ipv6(addr, _) => is_private_or_loopback_ip(IpAddr::V6(addr)),
        AuthorityHost::Name { raw, trimmed } => {
            if let Ok(addr) = raw.parse::<Ipv4Addr>() {
                return is_private_or_loopback_ip(IpAddr::V4(addr));
            }
            trimmed.eq_ignore_ascii_case("localhost")
        }
    }
}

/// The lowercase host name of an `http://` or `https://` address with a plain authority, without
/// brackets or port.
pub fn url_host(url: &str) -> Option<String> {
    match plain_authority_host(url)? {
        AuthorityHost::Ipv6(_, inside) => Some(inside.to_ascii_lowercase()),
        AuthorityHost::Name { trimmed, .. } => Some(trimmed.to_ascii_lowercase()),
    }
}

impl Fetcher {
    pub fn new(limits: Limits) -> Self {
        Self::build(limits, false)
    }

    /// Only connects to public IP addresses after DNS resolution.
    pub fn new_public(limits: Limits) -> Self {
        Self::build(limits, true)
    }

    /// Guards every outside address by default; leaves the public-IP guard out only when the
    /// configured host is itself a private or loopback IP literal or `localhost`.
    pub fn for_url(url: &str, limits: Limits) -> Self {
        Self::build(limits, !is_local_setting_url(url))
    }

    fn build(limits: Limits, public_only: bool) -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(limits.timeout))
            .timeout_connect(Some(limits.timeout.min(Duration::from_secs(5))))
            .http_status_as_error(false)
            // A redirect could carry our credentials to another server.
            .max_redirects(0)
            .max_redirects_will_error(false)
            .proxy(None)
            .user_agent(USER_AGENT)
            .build();
        let agent = if public_only {
            ureq::Agent::with_parts(
                config,
                DefaultConnector::default(),
                PublicResolver::default(),
            )
        } else {
            config.into()
        };
        Self {
            agent,
            limits,
            public_only,
            state: Mutex::new(GateState::default()),
            freed: Condvar::new(),
            diary: OnceLock::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn set_test_routes(&mut self, routes: TestMediaRoutes) {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(self.limits.timeout))
            .timeout_connect(Some(self.limits.timeout.min(Duration::from_secs(5))))
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .proxy(None)
            .user_agent(USER_AGENT)
            .build();
        self.agent = ureq::Agent::with_parts(
            config,
            DefaultConnector::default(),
            TestResolver {
                public_only: self.public_only,
                routes,
            },
        );
    }

    /// Attaches the service diary so every outward call through this fetcher is measured.
    pub fn attach_diary(&self, diary: Arc<Diary>, kind: OutwardKind) {
        drop(self.diary.set((diary, kind)));
    }

    fn record_outward(
        &self,
        override_kind: Option<OutwardKind>,
        started: Instant,
        error: Option<&SourceError>,
    ) {
        if let Some((diary, default_kind)) = self.diary.get() {
            diary.record_outward(
                override_kind.unwrap_or(*default_kind),
                started.elapsed(),
                error,
            );
        }
    }

    pub fn condition(&self) -> Condition {
        let state = locked(&self.state);
        if state.is_paused(Instant::now()) {
            Condition::Paused
        } else if state.failures > 0 {
            Condition::Failing
        } else {
            Condition::Fine
        }
    }

    pub fn last_error(&self) -> Option<SourceError> {
        locked(&self.state).last_error.clone()
    }

    /// Records an upstream rate-limit pause so no more requests are sent until it expires.
    pub fn pause_for(&self, wait: Duration) {
        let until = Instant::now() + wait.min(SLOW_DOWN_MAX);
        let mut state = locked(&self.state);
        if state.asked_to_wait_until.is_none_or(|held| until > held) {
            state.asked_to_wait_until = Some(until);
        }
    }

    /// Remaining pause duration and whether the pause came from an explicit upstream 429 rate limit.
    pub fn pause_remaining(&self) -> Option<(Duration, bool)> {
        let now = Instant::now();
        let state = locked(&self.state);
        let asked = state
            .asked_to_wait_until
            .and_then(|until| until.checked_duration_since(now))
            .filter(|wait| !wait.is_zero());
        let failed = state
            .paused_until
            .and_then(|until| until.checked_duration_since(now))
            .filter(|wait| !wait.is_zero());
        match (asked, failed) {
            (Some(one), Some(other)) if one >= other => Some((one, true)),
            (Some(one), None) => Some((one, true)),
            (_, Some(other)) => Some((other, false)),
            (None, None) => None,
        }
    }

    /// Sends one request, again if that may help. A status of 400 and up is an error, except 401,
    /// which the caller may solve by signing in.
    pub fn send(&self, request: &Request<'_>, bytes_max: u64) -> SourceResult<Reply> {
        self.send_up_to_as(request, bytes_max, self.limits.tries, None)
    }

    pub fn send_as(
        &self,
        request: &Request<'_>,
        bytes_max: u64,
        kind: OutwardKind,
    ) -> SourceResult<Reply> {
        self.send_up_to_as(request, bytes_max, self.limits.tries, Some(kind))
    }

    pub fn send_up_to(
        &self,
        request: &Request<'_>,
        bytes_max: u64,
        tries: u32,
    ) -> SourceResult<Reply> {
        self.send_up_to_as(request, bytes_max, tries, None)
    }

    fn send_up_to_as(
        &self,
        request: &Request<'_>,
        bytes_max: u64,
        tries: u32,
        kind: Option<OutwardKind>,
    ) -> SourceResult<Reply> {
        let mut wait = self.limits.retry_wait;
        let mut attempt = 1;
        loop {
            let outcome = self.send_once(request, bytes_max, kind);
            let error = match outcome {
                Ok(reply) => return Ok(reply),
                Err(error) => error,
            };
            if !error.is_passing() || attempt >= tries {
                return Err(error);
            }
            let pause = match error {
                // Longer than a page can wait. Then nobody asks until that time.
                SourceError::SlowDown(Some(asked)) if asked > SLOW_DOWN_WAITED => {
                    locked(&self.state).asked_to_wait_until =
                        Some(Instant::now() + asked.min(SLOW_DOWN_MAX));
                    return Err(error);
                }
                SourceError::SlowDown(Some(asked)) => asked.max(wait),
                _ => wait,
            };
            std::thread::sleep(pause);
            wait = wait.saturating_mul(2);
            attempt += 1;
        }
    }

    /// Sends one request once, returning either a body or a redirect target without following it.
    /// Does not trip the failure pause so a single dead channel logo never pauses other reads.
    pub fn send_or_redirect(
        &self,
        request: &Request<'_>,
        bytes_max: u64,
    ) -> SourceResult<RedirectReply> {
        self.send_or_redirect_as(request, bytes_max, None)
    }

    pub fn send_or_redirect_as(
        &self,
        request: &Request<'_>,
        bytes_max: u64,
        kind: Option<OutwardKind>,
    ) -> SourceResult<RedirectReply> {
        let started = Instant::now();
        if let Err(error) = self.enter() {
            self.record_outward(kind, started, Some(&error));
            return Err(error);
        }
        let outcome = self.transfer_raw(request, bytes_max, true);
        self.leave_slot(outcome.as_ref().err(), false);
        self.record_outward(kind, started, outcome.as_ref().err());
        outcome
    }

    /// Sends one request without tripping the failure pause on 5xx/timeouts (for probing fallbacks).
    pub fn send_no_pause(&self, request: &Request<'_>, bytes_max: u64) -> SourceResult<Reply> {
        let started = Instant::now();
        if let Err(error) = self.enter() {
            self.record_outward(None, started, Some(&error));
            return Err(error);
        }
        let outcome = match self.transfer_raw(request, bytes_max, false) {
            Ok(RedirectReply::Body(reply)) => Ok(reply),
            Ok(RedirectReply::Redirect(_)) => Err(SourceError::Refused(302)),
            Err(error) => Err(error),
        };
        self.leave_slot(outcome.as_ref().err(), false);
        self.record_outward(None, started, outcome.as_ref().err());
        outcome
    }

    fn send_once(
        &self,
        request: &Request<'_>,
        bytes_max: u64,
        kind: Option<OutwardKind>,
    ) -> SourceResult<Reply> {
        let started = Instant::now();
        if let Err(error) = self.enter() {
            self.record_outward(kind, started, Some(&error));
            return Err(error);
        }
        let outcome = match self.transfer_raw(request, bytes_max, false) {
            Ok(RedirectReply::Body(reply)) => Ok(reply),
            Ok(RedirectReply::Redirect(_)) => Err(SourceError::Refused(302)),
            Err(error) => Err(error),
        };
        self.leave_slot(outcome.as_ref().err(), true);
        self.record_outward(kind, started, outcome.as_ref().err());
        outcome
    }

    /// Streams a `200 OK` GET body through `read` without buffering the whole response in memory.
    /// When the public-IP guard is active, follows up to `max_redirects` redirects after checking
    /// each target; when the guard is off for a local setting, never follows redirects.
    pub fn get_stream<Out>(
        &self,
        url: &str,
        header: (&'static str, &str),
        max_redirects: usize,
        bytes_max: u64,
        read: impl FnOnce(&mut dyn Read) -> Out,
    ) -> SourceResult<Out> {
        let started = Instant::now();
        if let Err(error) = self.enter() {
            self.record_outward(None, started, Some(&error));
            return Err(error);
        }
        let outcome = self.stream_once(url, header, max_redirects, bytes_max, read);
        self.leave_slot(outcome.as_ref().err(), false);
        self.record_outward(None, started, outcome.as_ref().err());
        outcome
    }

    fn stream_once<Out>(
        &self,
        url: &str,
        header: (&'static str, &str),
        max_redirects: usize,
        bytes_max: u64,
        read: impl FnOnce(&mut dyn Read) -> Out,
    ) -> SourceResult<Out> {
        let effective_redirects = if self.public_only { max_redirects } else { 0 };
        let initial_https = url.starts_with("https://");
        let mut current_url = url.to_owned();

        for hop in 0..=effective_redirects {
            if self.public_only && !is_safe_public_url(&current_url, &[]) {
                return Err(SourceError::Unreachable);
            }
            let response = self
                .agent
                .get(&current_url)
                .header(header.0, header.1)
                .header("user-agent", USER_AGENT)
                .call()
                .map_err(|error| plain(&error))?;
            let status = response.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                if hop == effective_redirects {
                    return Err(SourceError::Refused(status));
                }
                let location = response
                    .headers()
                    .get("location")
                    .and_then(|value| value.to_str().ok())
                    .filter(|value| !value.is_empty())
                    .ok_or(SourceError::Nonsense)?;
                let next_url = resolve_redirect_url(&current_url, location)
                    .ok_or(SourceError::Refused(status))?;
                if initial_https && !next_url.starts_with("https://") {
                    return Err(SourceError::Refused(status));
                }
                if self.public_only && !is_safe_public_url(&next_url, &[]) {
                    return Err(SourceError::Refused(status));
                }
                current_url = next_url;
                continue;
            }
            if status == 429 {
                let asked = response
                    .headers()
                    .get("retry-after")
                    .and_then(|value| value.to_str().ok())
                    .and_then(|text| text.parse().ok())
                    .map(Duration::from_secs);
                return Err(SourceError::SlowDown(asked));
            }
            if status == 404 {
                return Err(SourceError::NotFound);
            }
            if status != 200 {
                return Err(SourceError::Refused(status));
            }
            let mut limited = response
                .into_body()
                .into_reader()
                .take(bytes_max.saturating_add(1));
            return Ok(read(&mut limited));
        }
        Err(SourceError::Refused(302))
    }

    fn transfer_raw(
        &self,
        request: &Request<'_>,
        bytes_max: u64,
        allow_redirect: bool,
    ) -> SourceResult<RedirectReply> {
        let target_url = match request {
            Request::Get { url, .. } | Request::Post { url, .. } | Request::Delete { url, .. } => {
                *url
            }
        };
        if self.public_only && !is_safe_public_url(target_url, &[]) {
            return Err(SourceError::Unreachable);
        }
        let sent = match request {
            Request::Get {
                url,
                header,
                user_agent,
            } => self
                .agent
                .get(*url)
                .header(header.0, header.1)
                .header("user-agent", user_agent.unwrap_or(USER_AGENT))
                .call(),
            Request::Post {
                url,
                header,
                user_agent,
                json,
            } => self
                .agent
                .post(*url)
                .header(header.0, header.1)
                .header("user-agent", user_agent.unwrap_or(USER_AGENT))
                .header("content-type", "application/json")
                .send(*json),
            Request::Delete {
                url,
                header,
                user_agent,
            } => self
                .agent
                .delete(*url)
                .header(header.0, header.1)
                .header("user-agent", user_agent.unwrap_or(USER_AGENT))
                .call(),
        };
        let mut response = sent.map_err(|error| plain(&error))?;
        let status = response.status().as_u16();
        if allow_redirect && matches!(status, 301 | 302 | 303 | 307 | 308) {
            let location = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .filter(|value| !value.is_empty())
                .ok_or(SourceError::Nonsense)?;
            return Ok(RedirectReply::Redirect(location.to_owned()));
        }
        if status == 429 {
            let asked = response
                .headers()
                .get("retry-after")
                .and_then(|value| value.to_str().ok())
                .and_then(|text| text.parse().ok())
                .map(Duration::from_secs);
            return Err(SourceError::SlowDown(asked));
        }
        if status == 404 {
            return Err(SourceError::NotFound);
        }
        if status != 401 && !(200..300).contains(&status) {
            return Err(SourceError::Refused(status));
        }
        let body = response
            .body_mut()
            .with_config()
            .limit(bytes_max)
            .read_to_vec()
            .map_err(|error| plain(&error))?;
        Ok(RedirectReply::Body(Reply { status, body }))
    }

    fn enter(&self) -> SourceResult<()> {
        let deadline = Instant::now() + QUEUE_WAIT;
        let mut state = locked(&self.state);
        loop {
            let now = Instant::now();
            if state.is_paused(now) {
                return Err(SourceError::Paused);
            }
            if now >= deadline {
                return Err(SourceError::TimedOut);
            }
            let start = state.next_start.unwrap_or(now);
            let wait = if state.running >= self.limits.at_once {
                deadline - now
            } else if start > now {
                start - now
            } else {
                state.running += 1;
                state.next_start = Some(now + self.limits.spacing);
                return Ok(());
            };
            state = self
                .freed
                .wait_timeout(state, wait)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn leave_slot(&self, error: Option<&SourceError>, count_failures: bool) {
        let mut state = locked(&self.state);
        state.running -= 1;
        match error {
            // An unknown title says nothing bad about the server.
            None | Some(SourceError::NotFound) => {
                if count_failures {
                    state.failures = 0;
                    state.paused_until = None;
                }
            }
            // A busy server is a working one. Who asked waits before asking again.
            Some(error @ SourceError::SlowDown(_)) => state.last_error = Some(error.clone()),
            Some(error) => {
                if count_failures {
                    state.failures = state.failures.saturating_add(1);
                    state.last_error = Some(error.clone());
                    if state.failures >= FAILURES_ALLOWED {
                        let doublings = (state.failures - FAILURES_ALLOWED).min(10);
                        let pause = PAUSE_FIRST
                            .saturating_mul(1 << doublings)
                            .min(PAUSE_LONGEST);
                        state.paused_until = Some(Instant::now() + pause);
                    }
                }
            }
        }
        drop(state);
        self.freed.notify_all();
    }

    /// For an answer that arrived but was no use. Counts like any other failure.
    pub fn report_nonsense(&self) -> SourceError {
        let mut state = locked(&self.state);
        state.failures = state.failures.saturating_add(1);
        state.last_error = Some(SourceError::Nonsense);
        drop(state);
        self.record_outward(None, Instant::now(), Some(&SourceError::Nonsense));
        SourceError::Nonsense
    }
}

/// The library's own error text can hold an address, so only its kind goes on.
fn plain(error: &ureq::Error) -> SourceError {
    match error {
        ureq::Error::Timeout(_) => SourceError::TimedOut,
        ureq::Error::BodyExceedsLimit(_) | ureq::Error::Protocol(_) => SourceError::Nonsense,
        _ => SourceError::Unreachable,
    }
}

/// For one value in a query string.
pub fn encoded(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push('%');
            let halves = [byte >> 4, byte & 15]
                .into_iter()
                .filter_map(|half| char::from_digit(u32::from(half), 16));
            out.extend(halves.map(|letter| letter.to_ascii_uppercase()));
        }
    }
    out
}

/// Routes used only by integration tests to reach the local fake media server under a public
/// host name while keeping real `is_public_ip` enforcement on simulated DNS answers.
#[derive(Debug, Clone, Default)]
pub struct TestMediaRoutes {
    pub mock_cdn: Option<(String, SocketAddr)>,
    pub mock_hosts: Vec<(String, SocketAddr)>,
    pub simulated_dns: Vec<(String, SocketAddr)>,
}

#[cfg(test)]
#[derive(Debug)]
pub(crate) struct TestResolver {
    pub(crate) public_only: bool,
    pub(crate) routes: TestMediaRoutes,
}

#[cfg(test)]
impl Resolver for TestResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        if let Some(host) = uri.host() {
            let lower = host.trim_end_matches('.').to_ascii_lowercase();
            if let Some((cdn_host, addr)) = &self.routes.mock_cdn
                && lower == *cdn_host
            {
                let mut resolved = ResolvedSocketAddrs::from_fn(|_| *addr);
                resolved.push(*addr);
                return Ok(resolved);
            }
            if let Some((_, addr)) = self
                .routes
                .mock_hosts
                .iter()
                .find(|(name, _)| *name == lower)
            {
                let mut resolved = ResolvedSocketAddrs::from_fn(|_| *addr);
                resolved.push(*addr);
                return Ok(resolved);
            }
            if let Some((_, addr)) = self
                .routes
                .simulated_dns
                .iter()
                .find(|(name, _)| *name == lower)
            {
                if self.public_only && !is_public_ip(addr.ip()) {
                    return Err(ureq::Error::HostNotFound);
                }
                let mut resolved = ResolvedSocketAddrs::from_fn(|_| *addr);
                resolved.push(*addr);
                return Ok(resolved);
            }
        }
        if self.public_only {
            PublicResolver::default().resolve(uri, config, timeout)
        } else {
            DefaultResolver::default().resolve(uri, config, timeout)
        }
    }
}

#[derive(Debug, Default)]
struct RangeResolver {
    test_routes: Option<TestMediaRoutes>,
    public: PublicResolver,
}

impl Resolver for RangeResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        if let Some(routes) = &self.test_routes
            && let Some(host) = uri.host()
        {
            let lower = host.trim_end_matches('.').to_ascii_lowercase();
            if let Some((cdn_host, addr)) = &routes.mock_cdn
                && lower == *cdn_host
            {
                let mut resolved = ResolvedSocketAddrs::from_fn(|_| *addr);
                resolved.push(*addr);
                return Ok(resolved);
            }
            if let Some((_, addr)) = routes.mock_hosts.iter().find(|(name, _)| *name == lower) {
                let mut resolved = ResolvedSocketAddrs::from_fn(|_| *addr);
                resolved.push(*addr);
                return Ok(resolved);
            }
            if let Some((_, addr)) = routes.simulated_dns.iter().find(|(name, _)| *name == lower) {
                if !self.public.may_use(&lower, addr.ip()) {
                    return Err(ureq::Error::HostNotFound);
                }
                let mut resolved = ResolvedSocketAddrs::from_fn(|_| *addr);
                resolved.push(*addr);
                return Ok(resolved);
            }
        }
        self.public.resolve(uri, config, timeout)
    }
}

/// Answer from a conditional public GET with no redirects.
pub enum ConditionalReply {
    NotModified,
    Body { etag: Option<String>, body: Vec<u8> },
}

/// True when `url` is a safe public URL (`https://` when `require_https` is true) whose host is
/// explicitly listed in `allowed_hosts`.
pub fn is_allowed_host_url(url: &str, allowed_hosts: &[String], require_https: bool) -> bool {
    if require_https && !url.starts_with("https://") {
        return false;
    }
    if !is_safe_public_url(url, &[]) {
        return false;
    }
    url_host(url).is_some_and(|host| {
        allowed_hosts
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(&host))
    })
}

/// Reusable public-IP-only HTTP client that never follows redirects and enforces an explicit host
/// allowlist plus HTTPS in production.
pub struct PublicClient {
    agent: ureq::Agent,
    require_https: bool,
}

impl PublicClient {
    pub fn new(timeout: Duration, test_routes: Option<TestMediaRoutes>) -> Self {
        let require_https = test_routes.is_none();
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .timeout_connect(Some(timeout.min(RANGE_CONNECT_TIMEOUT)))
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .proxy(None)
            .user_agent(USER_AGENT)
            .build();
        let agent = ureq::Agent::with_parts(
            config,
            DefaultConnector::default(),
            RangeResolver {
                test_routes,
                public: PublicResolver::default(),
            },
        );
        Self {
            agent,
            require_https,
        }
    }

    pub const fn requires_https(&self) -> bool {
        self.require_https
    }

    pub fn get_conditional(
        &self,
        url: &str,
        if_none_match: Option<&str>,
        accept: &str,
        bytes_max: u64,
        timeout: Duration,
        allowed_hosts: &[String],
    ) -> SourceResult<ConditionalReply> {
        if !is_allowed_host_url(url, allowed_hosts, self.require_https) {
            return Err(SourceError::Refused(403));
        }
        let mut request = self.agent.get(url).header("Accept", accept);
        if let Some(tag) = if_none_match {
            request = request.header("If-None-Match", tag);
        }
        let mut response = request
            .config()
            .timeout_global(Some(timeout))
            .timeout_connect(Some(timeout.min(RANGE_CONNECT_TIMEOUT)))
            .build()
            .call()
            .map_err(|error| plain(&error))?;
        let status = response.status().as_u16();
        if status == 304 {
            return Ok(ConditionalReply::NotModified);
        }
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            return Err(SourceError::Refused(status));
        }
        if status == 404 {
            return Err(SourceError::NotFound);
        }
        if status == 429 {
            let asked = response
                .headers()
                .get("retry-after")
                .and_then(|value| value.to_str().ok())
                .and_then(|text| text.parse().ok())
                .map(Duration::from_secs);
            return Err(SourceError::SlowDown(asked));
        }
        if status != 200 {
            return Err(SourceError::Refused(status));
        }
        let etag = response
            .headers()
            .get("etag")
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| {
                !value.is_empty()
                    && value.len() <= 256
                    && !value.bytes().any(|byte| byte < b' ' || byte == 0x7f)
            })
            .map(ToOwned::to_owned);
        let body = response
            .body_mut()
            .with_config()
            .limit(bytes_max)
            .read_to_vec()
            .map_err(|error| plain(&error))?;
        Ok(ConditionalReply::Body { etag, body })
    }
}

/// Result of a header-only GET probe (never follows redirects, never reads the response body).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeaderProbe {
    Status(u16),
    Redirect(u16, String),
    TimedOutOrUnreachable,
}

/// Sends a GET request without following redirects, inspects only the status and `Location`
/// header, and closes the connection immediately without reading any body bytes.
pub fn probe_headers_only(url: &str, timeout: Duration) -> HeaderProbe {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .timeout_connect(Some(timeout))
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .proxy(None)
        .user_agent(USER_AGENT)
        .build()
        .into();
    let Ok(response) = agent.get(url).header("Connection", "close").call() else {
        return HeaderProbe::TimedOutOrUnreachable;
    };
    let status = response.status().as_u16();
    let outcome = if matches!(status, 301 | 302 | 303 | 307 | 308) {
        let location = response
            .headers()
            .get("location")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .trim()
            .to_owned();
        HeaderProbe::Redirect(status, location)
    } else {
        HeaderProbe::Status(status)
    };
    drop(response);
    outcome
}

/// Blocking byte-range reader for reading a video file's subtitle index.
///
/// Enforces public-URL validation on the initial URL and every redirect, public-IP validation on
/// the actual resolved connection (both except for the hosts in `home`), at most 8 MiB total, at
/// most 10 seconds total, and strictly sequential requests. Never puts URLs or upstream error
/// messages into errors or logs.
pub struct RangeReader {
    url: String,
    forbidden: Vec<String>,
    /// Hosts that the settings name and that may stand at home, see `is_safe_stream_url`.
    home: Vec<String>,
    agent: ureq::Agent,
    deadline: Instant,
    max_bytes: u64,
    bytes_read: AtomicU64,
    serial: Mutex<()>,
}

impl RangeReader {
    pub fn new(url: String, forbidden: Vec<String>) -> Self {
        Self::build(
            url,
            forbidden,
            Vec::new(),
            RANGE_BYTES_MAX,
            RANGE_TIMEOUT,
            None,
        )
    }

    /// For the file of a film, which may stand on a machine at home that is in `named`.
    #[doc(hidden)]
    pub fn with_test_routes(
        url: String,
        forbidden: Vec<String>,
        named: &[String],
        max_bytes: u64,
        timeout: Duration,
        test_routes: Option<TestMediaRoutes>,
    ) -> Self {
        Self::build(
            url,
            forbidden,
            named.to_vec(),
            max_bytes,
            timeout,
            test_routes,
        )
    }

    fn build(
        url: String,
        forbidden: Vec<String>,
        home: Vec<String>,
        max_bytes: u64,
        timeout: Duration,
        test_routes: Option<TestMediaRoutes>,
    ) -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .timeout_connect(Some(timeout.min(RANGE_CONNECT_TIMEOUT)))
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .proxy(None)
            .user_agent(USER_AGENT)
            .build();
        let agent = ureq::Agent::with_parts(
            config,
            DefaultConnector::default(),
            RangeResolver {
                test_routes,
                public: PublicResolver { home: home.clone() },
            },
        );
        Self {
            url,
            forbidden,
            home,
            agent,
            deadline: Instant::now() + timeout,
            max_bytes,
            bytes_read: AtomicU64::new(0),
            serial: Mutex::new(()),
        }
    }

    pub fn bytes_read(&self) -> u64 {
        self.bytes_read.load(Ordering::Relaxed)
    }
}

impl Bytes for RangeReader {
    fn read(&self, from: u64, to: u64, until: Instant) -> Result<Part, ReadError> {
        let _guard = locked(&self.serial);
        if to <= from {
            return Ok(Part {
                bytes: Vec::new(),
                total_size: None,
            });
        }
        let effective_until = until.min(self.deadline);
        let forbidden: Vec<&str> = self.forbidden.iter().map(String::as_str).collect();
        let mut current_url = self.url.clone();
        let end_inclusive = to - 1;
        let requested_len = to - from;

        for hop in 0..=RANGE_REDIRECTS_MAX {
            if !is_safe_stream_url(&current_url, &forbidden, &self.home) {
                return Err(ReadError::Other("refused".to_owned()));
            }
            let remaining_time = effective_until
                .checked_duration_since(Instant::now())
                .filter(|dur| !dur.is_zero())
                .ok_or(ReadError::Timeout)?;
            let already = self.bytes_read.load(Ordering::Relaxed);
            let remaining_bytes = self.max_bytes.saturating_sub(already);
            if remaining_bytes == 0 {
                return Err(ReadError::Other("byte limit reached".to_owned()));
            }

            let range_header = format!("bytes={from}-{end_inclusive}");
            let reply = self
                .agent
                .get(&current_url)
                .header("Range", &range_header)
                .header("Accept-Encoding", "identity")
                .config()
                .timeout_global(Some(remaining_time))
                .timeout_connect(Some(remaining_time.min(RANGE_CONNECT_TIMEOUT)))
                .build()
                .call()
                .map_err(|error| match error {
                    ureq::Error::Timeout(_) => ReadError::Timeout,
                    _ if Instant::now() >= effective_until => ReadError::Timeout,
                    _ => ReadError::Other("unreachable".to_owned()),
                })?;

            let status = reply.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                if hop == RANGE_REDIRECTS_MAX {
                    return Err(ReadError::Other("too many redirects".to_owned()));
                }
                let Some(location) = reply
                    .headers()
                    .get("location")
                    .and_then(|value| value.to_str().ok())
                else {
                    return Err(ReadError::Other("refused".to_owned()));
                };
                let Some(next_url) = resolve_redirect_url(&current_url, location) else {
                    return Err(ReadError::Other("refused".to_owned()));
                };
                current_url = next_url;
                continue;
            }

            if status == 200 {
                return Err(ReadError::RangeUnsupported("range unsupported".to_owned()));
            }
            if status == 416 {
                return Err(ReadError::Truncated("range out of bounds".to_owned()));
            }
            if status != 206 {
                return Err(ReadError::HttpStatus(status));
            }

            let content_range = reply
                .headers()
                .get("content-range")
                .and_then(|value| value.to_str().ok())
                .ok_or_else(|| ReadError::RangeUnsupported("missing content-range".to_owned()))?;
            let (range_start, range_end, total_size) = parse_content_range(content_range)
                .ok_or_else(|| ReadError::RangeUnsupported("bad content-range".to_owned()))?;
            if range_start != from || range_end < range_start {
                return Err(ReadError::RangeUnsupported("range mismatch".to_owned()));
            }
            let expected_u64 = range_end
                .checked_sub(range_start)
                .and_then(|diff| diff.checked_add(1))
                .ok_or_else(|| ReadError::RangeUnsupported("range too large".to_owned()))?;
            if expected_u64 > requested_len || expected_u64 > remaining_bytes {
                return Err(ReadError::RangeUnsupported("range too large".to_owned()));
            }
            let expected = usize::try_from(expected_u64)
                .map_err(|_| ReadError::RangeUnsupported("range too large".to_owned()))?;

            let mut reader = reply.into_body().into_reader().take(expected_u64);
            let mut buf = Vec::with_capacity(expected.min(1024 * 1024));
            let mut chunk = vec![0_u8; 32 * 1024];
            while buf.len() < expected {
                if Instant::now() >= effective_until {
                    return Err(ReadError::Timeout);
                }
                let want = (expected - buf.len()).min(chunk.len());
                let Some(slice) = chunk.get_mut(..want) else {
                    break;
                };
                match reader.read(slice) {
                    Ok(0) => {
                        return Err(ReadError::Truncated("truncated".to_owned()));
                    }
                    Ok(got) => {
                        self.bytes_read.fetch_add(got as u64, Ordering::Relaxed);
                        if let Some(filled) = chunk.get(..got) {
                            buf.extend_from_slice(filled);
                        }
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                        ) || Instant::now() >= effective_until =>
                    {
                        return Err(ReadError::Timeout);
                    }
                    Err(_) => {
                        return Err(ReadError::Truncated("truncated".to_owned()));
                    }
                }
            }
            return Ok(Part {
                bytes: buf,
                total_size,
            });
        }
        Err(ReadError::Other("too many redirects".to_owned()))
    }
}

fn resolve_redirect_url(base: &str, location: &str) -> Option<String> {
    let loc = location.trim();
    if loc.is_empty() || loc.bytes().any(|byte| byte <= b' ' || byte == 0x7f) {
        return None;
    }
    if loc.starts_with("https://") || loc.starts_with("http://") {
        return Some(loc.to_owned());
    }
    let (scheme, after_scheme) = base.split_once("://")?;
    if let Some(rest) = loc.strip_prefix("//") {
        return Some(format!("{scheme}://{rest}"));
    }
    let authority = after_scheme.split(['/', '?', '#']).next()?;
    if authority.is_empty() {
        return None;
    }
    if loc.starts_with('/') {
        return Some(format!("{scheme}://{authority}{loc}"));
    }
    if loc
        .split(['/', '?', '#'])
        .next()
        .is_some_and(|first| first.contains(':'))
    {
        return None;
    }
    let path_and_more = after_scheme
        .get(authority.len()..)
        .unwrap_or("/")
        .split(['?', '#'])
        .next()
        .unwrap_or("/");
    let dir = match path_and_more.rfind('/') {
        Some(pos) => path_and_more.get(..=pos).unwrap_or("/"),
        None => "/",
    };
    Some(format!("{scheme}://{authority}{dir}{loc}"))
}

type ParsedContentRange = (u64, u64, Option<u64>);

fn parse_content_range(header: &str) -> Option<ParsedContentRange> {
    let trimmed = header.trim();
    let prefix = trimmed.get(..6)?;
    if !prefix.eq_ignore_ascii_case("bytes ") {
        return None;
    }
    let rest = trimmed.get(6..)?.trim();
    let (range_part, total_part) = rest.split_once('/')?;
    let (start_str, end_str) = range_part.split_once('-')?;
    let start: u64 = start_str.trim().parse().ok()?;
    let end: u64 = end_str.trim().parse().ok()?;
    let total = if total_part.trim() == "*" {
        None
    } else {
        // Smaller than what came: then it is no size.
        Some(total_part.trim().parse().ok()?).filter(|&total| total > end)
    };
    Some((start, end, total))
}

/// Does `work` on everything in `list` with a few threads, and keeps the order.
pub fn in_parallel<Input: Sync, Output: Send>(
    list: &[Input],
    threads: usize,
    work: impl Fn(&Input) -> Output + Sync,
) -> Vec<Output> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let done = Mutex::new(Vec::with_capacity(list.len()));
    std::thread::scope(|scope| {
        for _ in 0..threads.min(list.len()) {
            scope.spawn(|| {
                loop {
                    let place = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(input) = list.get(place) else {
                        return;
                    };
                    let output = work(input);
                    locked(&done).push((place, output));
                }
            });
        }
    });
    let mut done = done.into_inner().unwrap_or_else(PoisonError::into_inner);
    done.sort_by_key(|(place, _)| *place);
    done.into_iter().map(|(_, output)| output).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fetcher() -> Fetcher {
        Fetcher::new(Limits {
            at_once: 2,
            spacing: Duration::ZERO,
            timeout: Duration::from_millis(500),
            tries: 1,
            retry_wait: Duration::from_millis(1),
        })
    }

    #[test]
    fn a_dead_server_is_left_alone_after_a_few_failures() {
        let fetcher = fetcher();
        let request = Request::Get {
            url: "http://127.0.0.1:9/x",
            header: ("x-a", "b"),
            user_agent: None,
        };
        for _ in 0..FAILURES_ALLOWED {
            assert_eq!(
                fetcher.send(&request, 10).err(),
                Some(SourceError::Unreachable)
            );
        }
        assert_eq!(fetcher.send(&request, 10).err(), Some(SourceError::Paused));
        assert_eq!(fetcher.condition(), Condition::Paused);
    }

    #[test]
    fn values_cannot_add_to_a_query() {
        assert_eq!(encoded("a&b=c d/é"), "a%26b%3Dc%20d%2F%C3%A9");
    }

    #[test]
    fn parallel_work_keeps_the_order() {
        let list: Vec<u32> = (0..50).collect();
        assert_eq!(
            in_parallel(&list, 8, |number| number * 2),
            (0..50).map(|number| number * 2).collect::<Vec<_>>()
        );
        assert_eq!(
            in_parallel(&Vec::<u32>::new(), 8, |number| *number),
            Vec::<u32>::new()
        );
    }

    #[test]
    fn internal_addresses_are_never_public() {
        for private in [
            "0.0.0.0",
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "192.168.1.1",
            "192.0.2.1",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "fc00::1",
            "fd12::1",
            "fe80::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:169.254.169.254",
            "2001:db8::1",
        ] {
            let addr: IpAddr = private.parse().unwrap();
            assert!(!is_public_ip(addr), "{private}");
        }
        for public in [
            "93.184.216.34",
            "1.1.1.1",
            "2606:2800:220:1:248:1893:25c8:1946",
        ] {
            let addr: IpAddr = public.parse().unwrap();
            assert!(is_public_ip(addr), "{public}");
        }
    }

    #[test]
    fn unsafe_urls_are_refused() {
        for bad in [
            "ftp://cdn.example/video.mkv",
            "/Videos/1/stream",
            "http://127.0.0.1:3000/stream",
            "http://[::1]:3000/stream",
            "http://[::ffff:127.0.0.1]/stream",
            "http://169.254.169.254/latest/meta-data",
            "http://192.168.1.10/stream",
            "http://localhost:3000/stream",
            "http://aiostreams:3000/stream",
            "http://service.local/stream",
            "http://2130706433/stream",
            "http://0177.0.0.1/stream",
            "http://127.1/stream",
            "http://0x7f.0.0.1/stream",
            "https://user:pass@cdn.example/video.mkv",
            "https://cdn.example/video.mkv?ApiKey=secret-tok",
            "https://cdn.example/video.mkv?apikey=other",
            "https://cdn.example/video.mkv?t=SECRET-TOK",
            "https://cdn.example/UUID-HOME/video.mkv",
            "https://cdn.example/video.mkv?t=tok%2ben%2f1",
        ] {
            assert!(
                !is_safe_public_url(bad, &["apikey=", "secret-tok", "uuid-home", "tok%2Ben%2F1"]),
                "{bad}"
            );
        }
        for good in [
            "https://cdn.example/video.mkv",
            "https://[2606:2800:220:1:248:1893:25c8:1946]/video.mkv",
            "http://93.184.216.34:8080/live.ts",
        ] {
            assert!(is_safe_public_url(good, &["secret-tok"]), "{good}");
        }
    }

    #[test]
    fn local_setting_url_allows_only_private_loopback_ip_or_localhost() {
        for local in [
            "http://127.0.0.1:4999/top10.tsv",
            "https://127.0.0.1/top10.tsv",
            "http://127.0.0.2:8080/x",
            "http://[::1]:4999/top10.tsv",
            "http://10.0.0.5:8080/x",
            "http://172.16.0.5:8080/x",
            "http://192.168.1.50:8080/x",
            "http://[fd12:3456::1]:8080/x",
            "http://localhost:4999/x",
            "http://LOCALHOST./x",
            "http://[::ffff:127.0.0.1]:4999/x",
            "http://[::ffff:192.168.1.1]:8080/x",
        ] {
            assert!(is_local_setting_url(local), "{local}");
        }
        for guarded in [
            "https://www.netflix.com/tudum/top10/data/all-weeks-countries.tsv",
            "https://opensubtitles-v3.strem.io/subtitles",
            "https://custom-subs.example/subtitles",
            "http://localhost.evil.example/x",
            "http://127.0.0.1.nip.io/x",
            "http://169.254.169.254/latest/meta-data",
            "http://[fe80::1]/x",
            "http://[::ffff:169.254.169.254]/latest",
            "http://0.0.0.0:8080/x",
            "http://[::]:8080/x",
            "http://100.64.0.1/x",
            "http://93.184.216.34/x",
            "http://box.local/x",
            "http://intranet/x",
            "http://0x7f000001/x",
            "http://2130706433/x",
            "http://127.1/x",
            "http://user:pass@127.0.0.1/x",
            "ftp://127.0.0.1/x",
            "",
        ] {
            assert!(!is_local_setting_url(guarded), "{guarded}");
        }
    }

    #[test]
    fn public_fetcher_never_connects_to_loopback() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let public = Fetcher::new_public(Limits {
            at_once: 2,
            spacing: Duration::ZERO,
            timeout: Duration::from_secs(2),
            tries: 1,
            retry_wait: Duration::ZERO,
        });
        for url in [
            format!("http://127.0.0.1:{}/logo.png", addr.port()),
            format!("http://localhost:{}/logo.png", addr.port()),
        ] {
            let request = Request::Get {
                url: &url,
                header: ("accept", "image/png"),
                user_agent: None,
            };
            assert!(public.send(&request, 1024).is_err(), "{url}");
        }
        assert!(listener.accept().is_err());
    }

    #[test]
    fn range_reader_refuses_loopback_and_redirects_to_internal_targets() {
        use std::io::Write;
        use std::sync::{Arc, atomic::AtomicUsize};

        let secret_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let secret_addr = secret_listener.local_addr().unwrap();
        secret_listener.set_nonblocking(true).unwrap();

        // 1. Production RangeReader refuses direct loopback & localhost before connecting.
        for bad_url in [
            format!("http://127.0.0.1:{}/video.mkv", secret_addr.port()),
            format!("http://localhost:{}/video.mkv", secret_addr.port()),
            format!("http://[::ffff:127.0.0.1]:{}/video.mkv", secret_addr.port()),
            "https://cdn.example/SECRET-TOK/video.mkv".to_owned(),
        ] {
            let reader = RangeReader::new(bad_url, vec!["secret-tok".to_owned()]);
            let err = reader
                .read(0, 16, Instant::now() + Duration::from_secs(2))
                .unwrap_err();
            assert!(!err.to_string().contains("127.0.0.1"));
            assert!(!err.to_string().contains("secret-tok"));
        }
        assert!(secret_listener.accept().is_err());

        // 2. Mock CDN that redirects to (a) 127.0.0.1, (b) a hostname resolving to 127.0.0.1,
        //    (c) a safe path on the same CDN.
        let cdn_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let cdn_addr = cdn_listener.local_addr().unwrap();
        let secret_hits = Arc::new(AtomicUsize::new(0));
        let secret_port = secret_addr.port();
        let hits_clone = Arc::clone(&secret_hits);
        let server = std::thread::spawn(move || {
            for incoming in cdn_listener.incoming().take(4) {
                let Ok(mut stream) = incoming else {
                    break;
                };
                let mut req_buf = [0_u8; 2048];
                let got = stream.read(&mut req_buf).unwrap_or(0);
                let req = String::from_utf8_lossy(req_buf.get(..got).unwrap_or(&[]));
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let resp = if path == "/to-ip" {
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{secret_port}/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                } else if path == "/to-dns" {
                    "HTTP/1.1 302 Found\r\nLocation: http://sneaky.example/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
                } else if path == "/to-ok" {
                    "HTTP/1.1 302 Found\r\nLocation: /ok\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
                } else if path == "/ok" {
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-5/6\r\nContent-Length: 6\r\nConnection: close\r\n\r\nABCDEF".to_owned()
                } else {
                    hits_clone.fetch_add(1, Ordering::SeqCst);
                    "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
                };
                drop(stream.write_all(resp.as_bytes()));
            }
        });

        let routes = TestMediaRoutes {
            mock_cdn: Some(("media.example".to_owned(), cdn_addr)),
            mock_hosts: Vec::new(),
            simulated_dns: vec![("sneaky.example".to_owned(), secret_addr)],
        };

        // Redirect to 127.0.0.1 -> refused!
        let r_ip = RangeReader::with_test_routes(
            "http://media.example/to-ip".to_owned(),
            Vec::new(),
            &[],
            RANGE_BYTES_MAX,
            Duration::from_secs(2),
            Some(routes.clone()),
        );
        assert!(
            r_ip.read(0, 6, Instant::now() + Duration::from_secs(2))
                .is_err()
        );

        // Redirect to sneaky.example (resolves to 127.0.0.1) -> refused by is_public_ip!
        let r_dns = RangeReader::with_test_routes(
            "http://media.example/to-dns".to_owned(),
            Vec::new(),
            &[],
            RANGE_BYTES_MAX,
            Duration::from_secs(2),
            Some(routes.clone()),
        );
        assert!(
            r_dns
                .read(0, 6, Instant::now() + Duration::from_secs(2))
                .is_err()
        );

        // Redirect to safe path -> succeeds with 206!
        let r_ok = RangeReader::with_test_routes(
            "http://media.example/to-ok".to_owned(),
            Vec::new(),
            &[],
            RANGE_BYTES_MAX,
            Duration::from_secs(2),
            Some(routes),
        );
        let part = r_ok
            .read(0, 6, Instant::now() + Duration::from_secs(2))
            .unwrap();
        assert_eq!(part.bytes, b"ABCDEF");
        assert_eq!(part.total_size, Some(6));
        assert_eq!(r_ok.bytes_read(), 6);

        assert!(secret_listener.accept().is_err());
        assert_eq!(secret_hits.load(Ordering::SeqCst), 0);
        drop(server.join());
    }

    #[test]
    fn a_film_may_come_from_a_machine_at_home_only_when_the_settings_name_it() {
        let named = [
            "nas".to_owned(),
            "192.168.1.50".to_owned(),
            // A setting that slipped through must not open these either.
            "localhost".to_owned(),
            "127.0.0.1".to_owned(),
            "169.254.169.254".to_owned(),
        ];
        for (url, may) in [
            ("https://films.example/one.mkv", true),
            ("http://nas:8888/one.mkv", true),
            ("http://NAS./one.mkv", true),
            ("http://192.168.1.50/one.mkv", true),
            ("http://192.168.1.51/one.mkv", false),
            ("http://nas.lan/one.mkv", false),
            ("http://localhost/one.mkv", false),
            ("http://127.0.0.1/one.mkv", false),
            ("http://169.254.169.254/one.mkv", false),
            ("http://user@nas/one.mkv", false),
            ("http://nas/SECRET-TOK/one.mkv", false),
            ("ftp://nas/one.mkv", false),
        ] {
            assert_eq!(
                is_safe_stream_url(url, &["secret-tok"], &named),
                may,
                "{url}"
            );
            let without = is_safe_stream_url(url, &["secret-tok"], &[]);
            assert_eq!(without, may && url.contains("films.example"), "{url}");
        }
    }

    #[test]
    fn only_a_host_from_the_settings_may_have_a_home_address() {
        let resolver = PublicResolver {
            home: vec!["films.example.org".to_owned(), "nas".to_owned()],
        };
        for (host, address, may) in [
            ("films.example.org", "1.1.1.1", true),
            // A public name that points into the house, with a certificate from outside.
            ("films.example.org", "192.168.1.50", true),
            ("films.example.org", "100.100.1.2", true),
            ("films.example.org", "fd00::5", true),
            ("nas", "10.0.0.5", true),
            ("films.example.org", "127.0.0.1", false),
            ("films.example.org", "169.254.169.254", false),
            ("films.example.org", "fe80::1", false),
            ("other.example.org", "192.168.1.50", false),
            ("other.example.org", "1.1.1.1", true),
        ] {
            let address = address.parse().unwrap();
            assert_eq!(resolver.may_use(host, address), may, "{host} {address}");
        }
    }

    #[test]
    fn the_reader_of_a_film_at_home_never_follows_to_another_machine_at_home() {
        use std::io::Write as _;
        let nas = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        other.set_nonblocking(true).unwrap();
        let routes = TestMediaRoutes {
            mock_cdn: None,
            mock_hosts: vec![
                ("nas".to_owned(), nas.local_addr().unwrap()),
                ("router".to_owned(), other.local_addr().unwrap()),
            ],
            simulated_dns: Vec::new(),
        };
        let server = std::thread::spawn(move || {
            for incoming in nas.incoming().take(2) {
                let mut stream = incoming.unwrap();
                let mut asked = [0_u8; 2048];
                let got = stream.read(&mut asked).unwrap_or(0);
                let is_away = asked
                    .get(..got)
                    .is_some_and(|text| text.starts_with(b"GET /away"));
                let answer = if is_away {
                    "HTTP/1.1 302 Found\r\nLocation: http://router/keys\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-5/6\r\nContent-Length: 6\r\nConnection: close\r\n\r\nABCDEF"
                };
                drop(stream.write_all(answer.as_bytes()));
            }
        });
        let read = |url: &str, named: &[String]| {
            RangeReader::with_test_routes(
                url.to_owned(),
                Vec::new(),
                named,
                RANGE_BYTES_MAX,
                Duration::from_secs(2),
                Some(routes.clone()),
            )
            .read(0, 6, Instant::now() + Duration::from_secs(2))
        };
        let named = ["nas".to_owned()];
        assert!(read("http://nas/film.mkv", &[]).is_err());
        assert_eq!(
            read("http://nas/film.mkv", &named).unwrap().bytes,
            b"ABCDEF"
        );
        assert!(read("http://nas/away", &named).is_err());
        assert!(other.accept().is_err(), "the other machine was asked");
        drop(server.join());
    }

    #[test]
    fn a_size_that_is_smaller_than_what_came_is_no_size() {
        for (header, total) in [
            ("bytes 0-99/100", Some(100)),
            ("bytes 0-99/250", Some(250)),
            ("bytes 0-99/*", None),
            ("bytes 0-99/99", None),
            ("bytes 0-99/0", None),
        ] {
            assert_eq!(
                parse_content_range(header),
                Some((0, 99, total)),
                "{header}"
            );
        }
    }

    #[test]
    fn range_reader_rejects_u64_max_content_range_without_panic() {
        use std::io::Write as _;
        let cdn_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let cdn_addr = cdn_listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = cdn_listener.accept() {
                let mut req = [0_u8; 1024];
                drop(stream.read(&mut req));
                let resp = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-{}/*\r\nContent-Length: 4\r\nConnection: close\r\n\r\nABCD",
                    u64::MAX
                );
                drop(stream.write_all(resp.as_bytes()));
            }
        });
        let routes = TestMediaRoutes {
            mock_cdn: Some(("media.example".to_owned(), cdn_addr)),
            mock_hosts: Vec::new(),
            simulated_dns: Vec::new(),
        };
        let reader = RangeReader::with_test_routes(
            "http://media.example/overflow".to_owned(),
            Vec::new(),
            &[],
            RANGE_BYTES_MAX,
            Duration::from_secs(2),
            Some(routes),
        );
        let err = reader
            .read(0, 64, Instant::now() + Duration::from_secs(2))
            .expect_err("u64::MAX Content-Range must be rejected");
        assert!(matches!(err, ReadError::RangeUnsupported(_)), "got {err:?}");
        drop(server.join());
    }
}
