//! Parsing, validation, rate/byte limiting, route normalization, and secret scrubbing for `POST /api/diary`.
use std::{
    collections::{HashMap, VecDeque},
    net::{Ipv4Addr, Ipv6Addr},
    sync::{Mutex, RwLock},
    time::Instant,
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{fetch::locked, gate::Limiter};

/// Maximum payload accepted by `POST /api/diary` (60 KB). Larger payloads are dropped and counted.
pub const DIARY_BODY_MAX: usize = 60 * 1024;
/// Maximum entries kept from a single `POST /api/diary` call. Excess entries are dropped and counted.
pub const ENTRIES_MAX: usize = 100;
/// Maximum `POST /api/diary` calls per minute per device.
pub const CALLS_PER_MINUTE: u32 = 30;
/// Maximum `POST /api/diary` bytes accepted per day per device (5 MB).
pub const BYTES_PER_DAY_MAX: u64 = 5 * 1024 * 1024;
/// Maximum tracked devices in the daily byte counter.
const DAILY_DEVICES_MAX: usize = 10_000;
const DAY_MS: i64 = 86_400_000;

pub const TEXT_CHARS_MAX: usize = 500;
pub const STACK_CHARS_MAX: usize = 3000;
pub const WORDS_CHARS_MAX: usize = 300;
const APP_FIELD_MAX: usize = 120;
const ROUTE_MAX: usize = 200;

/// Maximum runtime secrets retained in [`SecretScrubber`]; oldest secrets are evicted first.
const SECRETS_MAX: usize = 256;

/// Household code alphabet (matches `keep::CODE_LETTERS`: 31 chars, excluding 0/O/1/I/L).
const CODE_LETTERS: &str = "23456789ABCDEFGHJKMNPQRSTUVWXYZ";

const MEDIA_EXTENSIONS: &[&str] = &[
    ".mpeg", ".m2ts", ".m3u8", ".webm", ".mkv", ".mp4", ".m4v", ".avi", ".mov", ".flv", ".wmv",
    ".mpg", ".mpd", ".srt", ".vtt", ".ass", ".ssa", ".sub", ".idx", ".nfo", ".ts",
];

const FILENAME_LEAD_STOP_WORDS: &[&str] = &[
    "a",
    "an",
    "and",
    "at",
    "by",
    "cannot",
    "corrupt",
    "could",
    "decode",
    "decoding",
    "error",
    "failed",
    "failing",
    "file",
    "for",
    "found",
    "from",
    "in",
    "invalid",
    "is",
    "load",
    "loaded",
    "loading",
    "missing",
    "not",
    "of",
    "on",
    "open",
    "opened",
    "opening",
    "or",
    "play",
    "played",
    "playing",
    "read",
    "reading",
    "stream",
    "streaming",
    "the",
    "to",
    "unable",
    "with",
];

const COMMON_UPPER_FOUR_WORDS: &[&str] = &[
    "AUTH", "BACK", "BEST", "BITS", "BODY", "BYTE", "CALL", "CARD", "CERT", "CHAR", "CUES", "DASH",
    "DATA", "DATE", "DAYS", "DUMP", "EBML", "FAST", "FREE", "FULL", "GOOD", "HALF", "HASH", "HDLR",
    "HEAD", "HTML", "HTTP", "KEYS", "LAST", "LOCK", "MDHD", "MENU", "MPEG", "NAME", "NEWS", "NEXT",
    "NULL", "PAGE", "PART", "PASS", "PLAY", "RATE", "READ", "SALT", "SAVE", "SEEK", "SEND", "SWAP",
    "SYNC", "TEST", "TEXT", "TRAK", "TRAP", "TRUE", "TX3G", "TYPE", "USED", "USER", "WARN", "WEEK",
    "WVTT", "YEAR",
];

/// Ordinary 8-character technical and player words that fit the household code alphabet.
const COMMON_TECH_EIGHT_WORDS: &[&str] = &[
    "ATTACHED", "BUFFERED", "CANCELED", "DETACHED", "DURATION", "EXCEEDED", "EXPECTED", "FALLBACK",
    "FRAGMENT", "HARDWARE", "KEYFRAME", "METADATA", "MPEG4AAC", "PREPARED", "RECEIVED", "REJECTED",
    "RENDERER", "RETURNED", "RGBA8888", "STANDARD",
];

/// Angle-bracket tokens from browser, player and JVM diagnostics that carry no markup or URL.
const SAFE_ANGLE_TOKENS: &[&str] = &[
    "anonymous",
    "audio",
    "clinit",
    "eof",
    "id",
    "init",
    "source",
    "video",
];

/// Runtime secrets kept in memory only, so free-form text from apps or panics can be scrubbed.
#[derive(Default)]
pub struct SecretScrubber {
    secrets: RwLock<VecDeque<String>>,
}

impl SecretScrubber {
    pub fn add(&self, secret: &str) {
        let trimmed = secret.trim();
        if trimmed.len() < 6 {
            return;
        }
        let lower = trimmed.to_ascii_lowercase();
        let mut list = self
            .secrets
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for candidate in [lower, crate::fetch::encoded(trimmed).to_ascii_lowercase()] {
            if candidate.len() < 6 {
                continue;
            }
            if let Some(existing_idx) = list.iter().position(|held| held == &candidate) {
                list.remove(existing_idx);
            } else if list.len() >= SECRETS_MAX {
                list.pop_front();
            }
            list.push_back(candidate);
        }
    }

    pub fn snapshot(&self) -> Vec<String> {
        self.secrets
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }

    pub fn scrub(&self, raw: &str, max_chars: usize, keep_newlines: bool) -> String {
        let known = self.snapshot();
        scrub_text(raw, &known, max_chars, keep_newlines)
    }
}

type DailyBytesMap = HashMap<String, (i64, u64)>;
type RawEntry = (Option<i64>, EntryBody);

/// Per-device call rate (30/min) and daily byte cap (5 MB/day) for `POST /api/diary`.
pub struct DiaryGate {
    calls: Limiter<String>,
    daily_bytes: Mutex<DailyBytesMap>,
}

impl Default for DiaryGate {
    fn default() -> Self {
        Self {
            calls: Limiter::new(CALLS_PER_MINUTE),
            daily_bytes: Mutex::new(HashMap::new()),
        }
    }
}

impl DiaryGate {
    /// Pre-body check: consumes one per-minute call slot and rejects devices whose daily byte
    /// budget is already full, before the HTTP body is read or a blocking worker is spawned.
    pub fn enter_call(&self, device_id: &str, now: Instant, now_ms: i64) -> bool {
        if !self.calls.allows(device_id.to_owned(), now) {
            return false;
        }
        let day = now_ms.div_euclid(DAY_MS);
        let mut held = locked(&self.daily_bytes);
        if held.len() >= DAILY_DEVICES_MAX && !held.contains_key(device_id) {
            held.retain(|_, (entry_day, _)| *entry_day == day);
            if held.len() >= DAILY_DEVICES_MAX {
                return false;
            }
        }
        if let Some(&(entry_day, used)) = held.get(device_id)
            && entry_day == day
            && used >= BYTES_PER_DAY_MAX
        {
            return false;
        }
        true
    }

    /// Charges the received payload size against the device's 60 KB / 5 MB-per-day budget.
    pub fn record_bytes(&self, device_id: &str, bytes: usize, now_ms: i64) -> bool {
        if bytes > DIARY_BODY_MAX {
            return false;
        }
        let day = now_ms.div_euclid(DAY_MS);
        let added = u64::try_from(bytes).unwrap_or(u64::MAX);
        let mut held = locked(&self.daily_bytes);
        if held.len() >= DAILY_DEVICES_MAX && !held.contains_key(device_id) {
            held.retain(|_, (entry_day, _)| *entry_day == day);
            if held.len() >= DAILY_DEVICES_MAX {
                return false;
            }
        }
        let entry = held.entry(device_id.to_owned()).or_insert((day, 0));
        if entry.0 != day {
            *entry = (day, 0);
        }
        if entry.1.saturating_add(added) > BYTES_PER_DAY_MAX {
            return false;
        }
        entry.1 = entry.1.saturating_add(added);
        true
    }

    pub fn allows(&self, device_id: &str, bytes: usize, now: Instant, now_ms: i64) -> bool {
        bytes <= DIARY_BODY_MAX
            && self.enter_call(device_id, now, now_ms)
            && self.record_bytes(device_id, bytes, now_ms)
    }

    pub fn forget_device(&self, device_id: &str) {
        locked(&self.daily_bytes).remove(device_id);
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub player: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browser: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screen: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub motion: Option<String>,
}

impl AppInfo {
    pub fn is_empty(&self) -> bool {
        self.build.is_none()
            && self.view.is_none()
            && self.player.is_none()
            && self.system.is_none()
            && self.model.is_none()
            && self.browser.is_none()
            && self.screen.is_none()
            && self.motion.is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayEventKind {
    FirstPicture,
    Stall,
    Resumed,
    FileFailed,
    Ended,
}

impl PlayEventKind {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "first_picture" => Some(Self::FirstPicture),
            "stall" => Some(Self::Stall),
            "resumed" => Some(Self::Resumed),
            "file_failed" => Some(Self::FileFailed),
            "ended" => Some(Self::Ended),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlowKind {
    Start,
    Screen,
    Key,
}

impl SlowKind {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "start" => Some(Self::Start),
            "screen" => Some(Self::Screen),
            "key" => Some(Self::Key),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EntryBody {
    Step {
        #[serde(skip_serializing_if = "Option::is_none")]
        what: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        screen: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    Error {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        stack: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        screen: Option<String>,
    },
    Call {
        route: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        status: Option<u16>,
        #[serde(skip_serializing_if = "Option::is_none")]
        ms: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Play {
        play: String,
        event: PlayEventKind,
        #[serde(skip_serializing_if = "Option::is_none")]
        ms: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        file: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        from: Option<String>,
    },
    Slow {
        what: SlowKind,
        ms: u64,
    },
    Crash {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        stack: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        screen: Option<String>,
    },
}

impl EntryBody {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Step { .. } => "step",
            Self::Error { .. } => "error",
            Self::Call { .. } => "call",
            Self::Play { .. } => "play",
            Self::Slow { .. } => "slow",
            Self::Crash { .. } => "crash",
        }
    }
}

#[derive(Debug, Clone)]
pub struct CleanEntry {
    pub client_at: Option<i64>,
    pub skew_ms: Option<i64>,
    pub body: EntryBody,
}

#[derive(Debug, Clone)]
pub struct CleanTrouble {
    pub screen: Option<String>,
    pub words: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CleanSubmission {
    pub app: Option<AppInfo>,
    pub entries: Vec<CleanEntry>,
    pub trouble: Option<CleanTrouble>,
    pub batch_skew_ms: Option<i64>,
    pub dropped_entries: u64,
}

/// Parses and sanitizes a raw `POST /api/diary` JSON body.
/// Unknown kinds and fields are silently dropped; texts are scrubbed and truncated.
pub fn parse_submission(
    bytes: &[u8],
    received_ms: i64,
    scrubber: &SecretScrubber,
) -> Option<CleanSubmission> {
    let Value::Object(root) = serde_json::from_slice::<Value>(bytes).ok()? else {
        return None;
    };
    let known = scrubber.snapshot();
    let app = root
        .get("app")
        .and_then(Value::as_object)
        .map(|obj| parse_app(obj, &known))
        .filter(|info| !info.is_empty());

    let mut dropped_entries = 0_u64;
    let mut raw_entries: Vec<RawEntry> = Vec::new();
    if let Some(list) = root.get("entries").and_then(Value::as_array) {
        if list.len() > ENTRIES_MAX {
            dropped_entries = u64::try_from(list.len() - ENTRIES_MAX).unwrap_or(u64::MAX);
        }
        for item in list.iter().take(ENTRIES_MAX) {
            let Some(obj) = item.as_object() else {
                continue;
            };
            if let Some(parsed) = parse_entry(obj, &known) {
                raw_entries.push(parsed);
            }
        }
    }

    // Estimate the device clock offset from the newest client timestamp in this batch.
    let newest_client = raw_entries.iter().filter_map(|(at, _)| *at).max();
    let batch_skew_ms = newest_client.map(|client| client.saturating_sub(received_ms));
    let entries = raw_entries
        .into_iter()
        .map(|(client_at, body)| CleanEntry {
            client_at,
            skew_ms: client_at.map(|client| client.saturating_sub(received_ms)),
            body,
        })
        .collect();

    let trouble = root
        .get("trouble")
        .and_then(Value::as_object)
        .map(|obj| CleanTrouble {
            screen: opt_text(obj, "screen", &known, TEXT_CHARS_MAX, false),
            words: opt_text(obj, "words", &known, WORDS_CHARS_MAX, false),
        });

    Some(CleanSubmission {
        app,
        entries,
        trouble,
        batch_skew_ms,
        dropped_entries,
    })
}

fn parse_app(obj: &Map<String, Value>, known: &[String]) -> AppInfo {
    AppInfo {
        build: opt_text(obj, "build", known, APP_FIELD_MAX, false),
        view: opt_text(obj, "view", known, APP_FIELD_MAX, false),
        player: opt_text(obj, "player", known, APP_FIELD_MAX, false),
        system: opt_text(obj, "system", known, APP_FIELD_MAX, false),
        model: opt_text(obj, "model", known, APP_FIELD_MAX, false),
        browser: opt_text(obj, "browser", known, APP_FIELD_MAX, false),
        screen: opt_text(obj, "screen", known, APP_FIELD_MAX, false),
        motion: opt_text(obj, "motion", known, APP_FIELD_MAX, false),
    }
}

fn parse_entry(obj: &Map<String, Value>, known: &[String]) -> Option<RawEntry> {
    let kind = obj.get("kind")?.as_str()?;
    let client_at = obj.get("at").and_then(Value::as_i64);
    let body = match kind {
        "step" => EntryBody::Step {
            what: opt_text(obj, "what", known, TEXT_CHARS_MAX, false),
            screen: opt_text(obj, "screen", known, TEXT_CHARS_MAX, false),
            id: opt_text(obj, "id", known, TEXT_CHARS_MAX, false),
        },
        "error" => {
            let message = opt_text(obj, "message", known, TEXT_CHARS_MAX, false)
                .unwrap_or_else(|| "unknown error".to_owned());
            EntryBody::Error {
                message,
                stack: opt_text(obj, "stack", known, STACK_CHARS_MAX, true),
                screen: opt_text(obj, "screen", known, TEXT_CHARS_MAX, false),
            }
        }
        "call" => {
            let raw_route = obj.get("route").and_then(Value::as_str).unwrap_or("");
            let route = sanitize_client_route(raw_route, known);
            EntryBody::Call {
                route,
                status: obj
                    .get("status")
                    .and_then(Value::as_u64)
                    .and_then(|val| u16::try_from(val).ok()),
                ms: obj.get("ms").and_then(Value::as_u64),
                error: opt_text(obj, "error", known, TEXT_CHARS_MAX, false),
            }
        }
        "play" => {
            let event = PlayEventKind::parse(obj.get("event")?.as_str()?)?;
            let raw_play = obj.get("play")?.as_str()?.trim();
            if !is_valid_play_id(raw_play) {
                return None;
            }
            let file = obj
                .get("file")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| crate::title::is_item_id(id))
                .map(str::to_owned);
            EntryBody::Play {
                play: raw_play.to_owned(),
                event,
                ms: obj.get("ms").and_then(Value::as_u64),
                code: opt_text(obj, "code", known, TEXT_CHARS_MAX, false),
                file,
                from: opt_text(obj, "from", known, APP_FIELD_MAX, false),
            }
        }
        "slow" => {
            let what = SlowKind::parse(obj.get("what")?.as_str()?)?;
            let ms = obj.get("ms").and_then(Value::as_u64)?;
            EntryBody::Slow { what, ms }
        }
        "crash" => {
            let message = opt_text(obj, "message", known, TEXT_CHARS_MAX, false)
                .unwrap_or_else(|| "crash".to_owned());
            EntryBody::Crash {
                message,
                stack: opt_text(obj, "stack", known, STACK_CHARS_MAX, true),
                screen: opt_text(obj, "screen", known, TEXT_CHARS_MAX, false),
            }
        }
        _ => return None,
    };
    Some((client_at, body))
}

fn opt_text(
    obj: &Map<String, Value>,
    key: &str,
    known: &[String],
    max_chars: usize,
    keep_newlines: bool,
) -> Option<String> {
    let raw = obj.get(key)?.as_str()?;
    let cleaned = scrub_text(raw, known, max_chars, keep_newlines);
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Maps an HTTP method and raw path to a static route pattern with zero query strings,
/// zero ids, zero keys, and zero filenames.
pub fn route_pattern(method: &str, path: &str) -> &'static str {
    if path.starts_with("/img/") {
        return "GET /img/{key}/{size}/{file}";
    }
    if !path.starts_with("/api/") {
        return "GET /site";
    }
    let clean = path.split(['?', '#']).next().unwrap_or(path);
    let mut parts = clean.strip_prefix("/api/").unwrap_or("").split('/');
    let first = parts.next().unwrap_or("");
    let second = parts.next();
    let third = parts.next();
    let fourth = parts.next();
    if fourth.is_some() {
        return "API /api/*";
    }
    match (method, first, second, third) {
        ("POST", "connect", None, None) => "POST /api/connect",
        ("POST", "disconnect", None, None) => "POST /api/disconnect",
        ("GET", "profiles", None, None) => "GET /api/profiles",
        ("GET", "health", None, None) => "GET /api/health",
        ("GET", "languages", None, None) => "GET /api/languages",
        ("GET", "home", None, None) => "GET /api/home",
        ("GET", "title", Some(_), None) => "GET /api/title/{id}",
        ("GET", "next", Some(_), None) => "GET /api/next/{id}",
        ("GET", "search", None, None) => "GET /api/search",
        ("GET", "saved", None, None) => "GET /api/saved",
        ("PUT", "saved", Some(_), None) => "PUT /api/saved/{id}",
        ("DELETE", "saved", Some(_), None) => "DELETE /api/saved/{id}",
        ("DELETE", "continue", Some(_), None) => "DELETE /api/continue/{id}",
        ("GET", "pick", None, None) => "GET /api/pick",
        ("GET", "settings", None, None) => "GET /api/settings",
        ("PUT", "settings", None, None) => "PUT /api/settings",
        ("GET", "choice", Some(_), None) => "GET /api/choice/{id}",
        ("PUT", "choice", Some(_), None) => "PUT /api/choice/{id}",
        ("POST", "play", Some(_), None) => "POST /api/play/{id}",
        ("GET", "play", Some(_), None) => "GET /api/play/{id}",
        ("DELETE", "play", Some(_), None) => "DELETE /api/play/{id}",
        ("POST", "play", Some(_), Some("choose")) => "POST /api/play/{id}/choose",
        ("POST", "play", Some(_), Some("reject")) => "POST /api/play/{id}/reject",
        ("POST", "play", Some(_), Some("report")) => "POST /api/play/{id}/report",
        ("GET", "subtitles", Some(_), None) => "GET /api/subtitles/{id}",
        ("GET", "live", None, None) => "GET /api/live",
        ("PUT", "live", Some(_), Some("saved")) => "PUT /api/live/{id}/saved",
        ("DELETE", "live", Some(_), Some("saved")) => "DELETE /api/live/{id}/saved",
        ("PUT", "live", Some(_), Some("watched")) => "PUT /api/live/{id}/watched",
        ("POST", "live", Some(_), Some("play")) => "POST /api/live/{id}/play",
        ("POST", "diary", None, None) => "POST /api/diary",
        ("OPTIONS", ..) => "OPTIONS /api/*",
        _ => "API /api/*",
    }
}

/// Normalizes a client-reported `call.route` so queries, tokens, image keys, and hosts are stripped.
pub fn sanitize_client_route(raw: &str, known: &[String]) -> String {
    let trimmed = raw.trim();
    let without_scheme = if let Some(pos) = trimmed.find("://") {
        let rest = trimmed.get(pos + 3..).unwrap_or("");
        rest.find('/')
            .and_then(|slash| rest.get(slash..))
            .unwrap_or("/")
    } else {
        trimmed
    };
    let path_only = without_scheme.split(['?', '#']).next().unwrap_or("");
    if path_only.starts_with("/img/") {
        return "/img/{key}/{size}/{file}".to_owned();
    }
    if let Some(rest) = path_only.strip_prefix("/api/") {
        let mut parts = rest.split('/');
        let first = parts.next().unwrap_or("");
        let second = parts.next();
        let third = parts.next();
        let fourth = parts.next();
        if fourth.is_none() {
            let normalized = match (first, second, third) {
                ("connect", None, None) => Some("/api/connect"),
                ("disconnect", None, None) => Some("/api/disconnect"),
                ("profiles", None, None) => Some("/api/profiles"),
                ("health", None, None) => Some("/api/health"),
                ("languages", None, None) => Some("/api/languages"),
                ("home", None, None) => Some("/api/home"),
                ("title", Some(_), None) => Some("/api/title/{id}"),
                ("next", Some(_), None) => Some("/api/next/{id}"),
                ("search", None, None) => Some("/api/search"),
                ("saved", None, None) => Some("/api/saved"),
                ("saved", Some(_), None) => Some("/api/saved/{id}"),
                ("continue", Some(_), None) => Some("/api/continue/{id}"),
                ("pick", None, None) => Some("/api/pick"),
                ("settings", None, None) => Some("/api/settings"),
                ("choice", Some(_), None) => Some("/api/choice/{id}"),
                ("play", Some(_), None) => Some("/api/play/{id}"),
                ("play", Some(_), Some("choose")) => Some("/api/play/{id}/choose"),
                ("play", Some(_), Some("reject")) => Some("/api/play/{id}/reject"),
                ("play", Some(_), Some("report")) => Some("/api/play/{id}/report"),
                ("subtitles", Some(_), None) => Some("/api/subtitles/{id}"),
                ("live", None, None) => Some("/api/live"),
                ("live", Some(_), Some("saved")) => Some("/api/live/{id}/saved"),
                ("live", Some(_), Some("watched")) => Some("/api/live/{id}/watched"),
                ("live", Some(_), Some("play")) => Some("/api/live/{id}/play"),
                ("diary", None, None) => Some("/api/diary"),
                _ => None,
            };
            if let Some(norm) = normalized {
                return norm.to_owned();
            }
        }
        return "/api/*".to_owned();
    }
    scrub_text(path_only, known, ROUTE_MAX, false)
}

/// Validates and trims the row a play was started from (e.g. `"continue"`, `"for_you"`, `"because-movie-1"`).
pub fn clean_started_from(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 40 {
        return None;
    }
    let ok = trimmed
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    ok.then(|| trimmed.to_ascii_lowercase())
}

/// True when `raw` has the shape of a Couch play id (32-hex session id or `ch-<16-hex>` channel id).
pub fn is_valid_play_id(raw: &str) -> bool {
    crate::title::is_item_id(raw) || crate::live::is_channel_id(raw)
}

/// True when `chr` is a terminal control character, Unicode line/paragraph separator,
/// bidirectional mark/override/isolate, or zero-width invisible character.
pub(super) fn is_unsafe_terminal_char(chr: char) -> bool {
    chr.is_control()
        || matches!(
            chr,
            '\u{00AD}'
                | '\u{034F}'
                | '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

/// True when `chr` is unsafe in a name stored for the screen: strips controls and bidirectional
/// overrides/isolates while keeping ZWJ/ZWNJ (`U+200C`, `U+200D`) and directional marks
/// (`U+200E`, `U+200F`, `U+061C`) so joined emoji and mixed RTL titles render properly.
fn is_unsafe_display_char(chr: char) -> bool {
    chr.is_control()
        || matches!(
            chr,
            '\u{00AD}'
                | '\u{034F}'
                | '\u{200B}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

/// Cleans a name stored for display on screen: removes control characters, line separators,
/// soft hyphens, zero-width spaces and bidirectional overrides/isolates while keeping joined emoji
/// and non-override RTL marks intact.
pub fn clean_display_text(raw: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    for chr in raw.chars() {
        if matches!(chr, '\n' | '\t' | '\u{2028}' | '\u{2029}') {
            cleaned.push(' ');
        } else if !is_unsafe_display_char(chr) {
            cleaned.push(chr);
        }
    }
    cleaned
}

/// Makes any string from outside safe for a terminal and a phone message by removing
/// control characters (C0, DEL, C1), `U+2028`/`U+2029`, bidirectional marks/overrides/isolates,
/// and zero-width characters.
pub fn clean_terminal_text(raw: &str, keep_newlines: bool) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    for chr in raw.chars() {
        if chr == '\n' || chr == '\t' {
            if keep_newlines {
                cleaned.push(chr);
            } else {
                cleaned.push(' ');
            }
        } else if chr == '\u{2028}' || chr == '\u{2029}' {
            if keep_newlines {
                cleaned.push('\n');
            } else {
                cleaned.push(' ');
            }
        } else if !is_unsafe_terminal_char(chr) {
            cleaned.push(chr);
        }
    }
    cleaned
}

/// Scrubs URLs, markup links, IP addresses, media filenames, tokens, passwords, codes, query
/// strings, unsafe terminal/BiDi/zero-width characters, and any registered runtime secrets from
/// free-form text, then truncates to `max_chars`.
pub fn scrub_text(raw: &str, known: &[String], max_chars: usize, keep_newlines: bool) -> String {
    let cleaned = clean_terminal_text(raw, keep_newlines);
    let step1 = redact_known_secrets(&cleaned, known);
    let step2 = redact_lines(&step1, keep_newlines);
    truncate_chars(step2.trim(), max_chars)
}

pub fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn redact_known_secrets(text: &str, known: &[String]) -> String {
    if known.is_empty() {
        return text.to_owned();
    }
    let mut current = text.to_owned();
    for secret in known {
        if secret.len() < 6 {
            continue;
        }
        current = replace_case_insensitive(&current, secret, "[redacted]");
    }
    current
}

fn replace_case_insensitive(haystack: &str, needle_lower: &str, replacement: &str) -> String {
    if needle_lower.is_empty() || !haystack.is_ascii() {
        // Handle non-ASCII safely by character scanning if needed.
        let hay_chars: Vec<char> = haystack.chars().collect();
        let needle_chars: Vec<char> = needle_lower.chars().collect();
        if needle_chars.is_empty() || hay_chars.len() < needle_chars.len() {
            return haystack.to_owned();
        }
        let mut out = String::with_capacity(haystack.len());
        let mut idx = 0;
        while idx < hay_chars.len() {
            if idx + needle_chars.len() <= hay_chars.len() {
                let matched = hay_chars
                    .get(idx..idx + needle_chars.len())
                    .is_some_and(|slice| {
                        slice
                            .iter()
                            .zip(&needle_chars)
                            .all(|(hay, ned)| hay.to_lowercase().eq(ned.to_lowercase()))
                    });
                if matched {
                    out.push_str(replacement);
                    idx += needle_chars.len();
                    continue;
                }
            }
            if let Some(chr) = hay_chars.get(idx) {
                out.push(*chr);
            }
            idx += 1;
        }
        return out;
    }
    let lower = haystack.to_ascii_lowercase();
    if !lower.contains(needle_lower) {
        return haystack.to_owned();
    }
    let mut out = String::with_capacity(haystack.len());
    let mut cursor = 0;
    while let Some(rel) = lower.get(cursor..).and_then(|rest| rest.find(needle_lower)) {
        if let Some(prefix) = haystack.get(cursor..cursor + rel) {
            out.push_str(prefix);
        }
        out.push_str(replacement);
        cursor += rel + needle_lower.len();
    }
    if let Some(tail) = haystack.get(cursor..) {
        out.push_str(tail);
    }
    out
}

fn redact_lines(text: &str, keep_newlines: bool) -> String {
    if !keep_newlines {
        return scrub_line(text);
    }
    let mut out = String::with_capacity(text.len());
    for (idx, line) in text.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&scrub_line(line));
    }
    out
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn is_url_stop(byte: u8) -> bool {
    byte.is_ascii_whitespace()
        || matches!(
            byte,
            b')' | b']' | b'}' | b'"' | b'\'' | b'<' | b'>' | b',' | b';'
        )
}

fn is_value_stop(byte: u8) -> bool {
    is_url_stop(byte) || byte == b'&'
}

fn is_code_byte(byte: u8) -> bool {
    let upper = byte.to_ascii_uppercase();
    CODE_LETTERS.as_bytes().contains(&upper)
}

/// Scrubs one line in a single left-to-right pass while preserving normal error sentences verbatim.
fn scrub_line(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut pos = 0_usize;

    while pos < bytes.len() {
        let Some(&byte) = bytes.get(pos) else {
            break;
        };
        let Some(rest) = line.get(pos..) else {
            break;
        };
        let prev = pos.checked_sub(1).and_then(|idx| bytes.get(idx)).copied();

        if !byte.is_ascii() {
            let Some(chr) = rest.chars().next() else {
                break;
            };
            out.push(chr);
            pos += chr.len_utf8();
            continue;
        }

        // 1. Markdown links `[label](target)`.
        if byte == b'['
            && let Some(consumed) = try_markdown_link(rest)
        {
            out.push_str("[url]");
            pos += consumed;
            continue;
        }

        // 2. HTML tags and angle-bracket autolinks `<...>`.
        if byte == b'<'
            && prev.is_none_or(|chr| !is_ident_byte(chr))
            && let Some((consumed, replacement)) = try_angle_markup(rest)
        {
            out.push_str(replacement);
            pos += consumed;
            continue;
        }

        // 3. URLs (`http://`, `https://`, `ws://`, `wss://`, `rtsp://`, `file://`, `//host...`).
        if let Some((consumed, replacement)) = try_url(rest, prev) {
            out.push_str(&replacement);
            pos += consumed;
            continue;
        }

        // 4. Image key paths `/img/...`.
        if byte == b'/'
            && prev.is_none_or(|chr| !chr.is_ascii_alphanumeric())
            && let Some(consumed) = try_img_path(rest)
        {
            out.push_str("/img/[key]");
            pos += consumed;
            continue;
        }

        // 5. API paths with query strings `/api/...?...`.
        if byte == b'/'
            && prev.is_none_or(|chr| !chr.is_ascii_alphanumeric())
            && let Some((consumed, path_part)) = try_api_query_path(rest)
        {
            out.push_str(path_part);
            out.push_str("?[redacted]");
            pos += consumed;
            continue;
        }

        // 6. `Bearer <token>`.
        if (byte == b'b' || byte == b'B')
            && prev.is_none_or(|chr| !is_ident_byte(chr))
            && let Some(consumed) = try_bearer(rest)
        {
            out.push_str("Bearer [redacted]");
            pos += consumed;
            continue;
        }

        // 7. Sensitive key-value pairs (`apikey`, `api_key`, `token`, `password`, `passwd`,
        //    `pw`, `secret`, `auth`, `authorization`, `code`, `q=`).
        if byte.is_ascii_alphabetic()
            && prev.is_none_or(|chr| !is_ident_byte(chr))
            && let Some((consumed, replacement)) = try_sensitive_kv(rest, prev)
        {
            out.push_str(&replacement);
            pos += consumed;
            continue;
        }

        // 8. Standalone 8-character household codes (`K7RM4WQ9`, `k7rm4wq9`, `KWRMNPQT`, `K7RM 4WQ9`, `k7rm-4wq9`).
        if byte.is_ascii_alphanumeric()
            && prev.is_none_or(|chr| !is_ident_byte(chr))
            && let Some(consumed) = try_household_code(rest)
        {
            out.push_str("[code]");
            pos += consumed;
            continue;
        }

        // 9. Standalone secret tokens (JWT, >=32-char hex, >=32-char high-entropy base64url/alnum).
        if byte.is_ascii_alphanumeric()
            && prev.is_none_or(|chr| !is_ident_byte(chr))
            && let Some(consumed) = try_secret_token(rest)
        {
            out.push_str("[token]");
            pos += consumed;
            continue;
        }

        // 10. IPv4 and IPv6 addresses (including bracketed `[::1]:8080`, `1.2.3.4:8080`, `ip=2001:db8::1`, `err@1.2.3.4`).
        let before = line.get(..pos).unwrap_or("");
        if let Some(consumed) = try_ip_address(rest, prev, before) {
            out.push_str("[ip]");
            pos += consumed;
            continue;
        }

        // 11. Media / subtitle filenames (including spaces, parentheses, quotes, and trailing sentence periods).
        if byte == b'.'
            && let Some(ext_len) = match_media_extension(rest)
            && let Some(start_idx) =
                media_filename_start(&out, rest.as_bytes().get(ext_len).copied())
        {
            out.truncate(start_idx);
            out.push_str("[file]");
            pos += ext_len;
            continue;
        }

        out.push(char::from(byte));
        pos += 1;
    }

    out
}

fn try_markdown_link(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    if bytes.first() != Some(&b'[') {
        return None;
    }
    let mut close_bracket = None;
    let label_limit = bytes.len().min(200);
    for (idx, &chr) in bytes.iter().enumerate().take(label_limit).skip(1) {
        if chr == b'[' || chr == b'\n' {
            return None;
        }
        if chr == b']' {
            close_bracket = Some(idx);
            break;
        }
    }
    let close_bracket = close_bracket?;
    if bytes.get(close_bracket + 1) != Some(&b'(') {
        return None;
    }
    let target_start = close_bracket + 2;
    let target_limit = bytes.len().min(target_start + 2000);
    let mut close_paren = None;
    for (idx, &chr) in bytes
        .iter()
        .enumerate()
        .take(target_limit)
        .skip(target_start)
    {
        if chr == b'\n' || chr == b'(' {
            return None;
        }
        if chr == b')' {
            close_paren = Some(idx);
            break;
        }
    }
    let close_paren = close_paren?;
    let target = rest.get(target_start..close_paren)?.trim();
    if target.is_empty() {
        return None;
    }
    let looks_link = starts_with_scheme(target)
        || target.starts_with("//")
        || target.starts_with('/')
        || starts_with_ignore_ascii_case(target, "mailto:")
        || starts_with_ignore_ascii_case(target, "javascript:")
        || starts_with_ignore_ascii_case(target, "data:")
        || target.contains("://")
        || (target.contains('.') && target.contains('/'));
    looks_link.then_some(close_paren + 1)
}

fn try_angle_markup(rest: &str) -> Option<(usize, &'static str)> {
    let bytes = rest.as_bytes();
    let &second = bytes.get(1)?;
    if !(second.is_ascii_alphabetic() || matches!(second, b'/' | b'!' | b'?')) {
        return None;
    }
    let limit = bytes.len().min(1000);
    let mut close = None;
    for (idx, &chr) in bytes.iter().enumerate().take(limit).skip(1) {
        if chr == b'<' || chr == b'\n' {
            return None;
        }
        if chr == b'>' {
            close = Some(idx);
            break;
        }
    }
    let close = close?;
    let raw_inner = rest.get(1..close)?;
    let inner = raw_inner.trim();
    if inner.is_empty()
        || SAFE_ANGLE_TOKENS
            .iter()
            .any(|tok| raw_inner.eq_ignore_ascii_case(tok))
    {
        return None;
    }
    if starts_with_scheme(inner) || starts_with_ignore_ascii_case(inner, "mailto:") {
        Some((close + 1, "[url]"))
    } else {
        Some((close + 1, "[markup]"))
    }
}

fn starts_with_ignore_ascii_case(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn starts_with_scheme(text: &str) -> bool {
    [
        "https://", "http://", "wss://", "ws://", "rtsp://", "file://",
    ]
    .iter()
    .any(|scheme| starts_with_ignore_ascii_case(text, scheme))
}

fn try_url(rest: &str, prev: Option<u8>) -> Option<(usize, String)> {
    if starts_with_scheme(rest) && prev.is_none_or(|chr| !chr.is_ascii_alphanumeric()) {
        let mut end = rest
            .as_bytes()
            .iter()
            .position(|&chr| is_url_stop(chr))
            .unwrap_or(rest.len());
        while end > 0 && rest.as_bytes().get(end - 1) == Some(&b'.') {
            end -= 1;
        }
        let url = rest.get(..end)?;
        if let Some(js_loc) = extract_js_frame(url) {
            return Some((end, js_loc));
        }
        return Some((end, "[url]".to_owned()));
    }

    if rest.starts_with("//") && prev.is_none_or(|chr| !chr.is_ascii_alphanumeric() && chr != b':')
    {
        let &first_host = rest.as_bytes().get(2)?;
        if !first_host.is_ascii_alphanumeric() {
            return None;
        }
        let mut end = rest
            .as_bytes()
            .iter()
            .position(|&chr| is_url_stop(chr))
            .unwrap_or(rest.len());
        while end > 2 && rest.as_bytes().get(end - 1) == Some(&b'.') {
            end -= 1;
        }
        let after = rest.get(2..end)?;
        let authority = after.split('/').next().unwrap_or("");
        let has_dot = authority.contains('.');
        let valid_auth = !authority.is_empty()
            && authority
                .bytes()
                .all(|chr| chr.is_ascii_alphanumeric() || matches!(chr, b'.' | b'-' | b':'));
        if has_dot && valid_auth {
            return Some((end, "[url]".to_owned()));
        }
    }
    None
}

fn placeholder_len(rest: &str) -> Option<usize> {
    [
        "[redacted]",
        "[url]",
        "[token]",
        "[code]",
        "[ip]",
        "[file]",
        "[key]",
        "[markup]",
    ]
    .iter()
    .find(|&&tag| rest.starts_with(tag))
    .map(|tag| tag.len())
}

fn try_img_path(rest: &str) -> Option<usize> {
    if !starts_with_ignore_ascii_case(rest, "/img/") {
        return None;
    }
    // Keep already-scrubbed `/img/[key]` intact when re-scrubbing browser output.
    if let Some(tail) = rest.get(5..)
        && tail.starts_with("[key]")
        && rest
            .as_bytes()
            .get(10)
            .is_none_or(|&chr| is_url_stop(chr) || chr == b'.')
    {
        return Some(10);
    }
    let mut end = rest
        .as_bytes()
        .iter()
        .position(|&chr| is_url_stop(chr))
        .unwrap_or(rest.len());
    while end > 5 && rest.as_bytes().get(end - 1) == Some(&b'.') {
        end -= 1;
    }
    (end > 5).then_some(end)
}

fn try_api_query_path(rest: &str) -> Option<(usize, &str)> {
    if !starts_with_ignore_ascii_case(rest, "/api/") {
        return None;
    }
    let mut end = rest
        .as_bytes()
        .iter()
        .position(|&chr| is_url_stop(chr))
        .unwrap_or(rest.len());
    if let Some(span) = rest.get(..end)
        && let Some((path_part, query_part)) = span.split_once('?')
        && query_part == "[redacted"
        && rest.as_bytes().get(end) == Some(&b']')
    {
        return Some((end + 1, path_part));
    }
    while end > 5 && rest.as_bytes().get(end - 1) == Some(&b'.') {
        end -= 1;
    }
    let span = rest.get(..end)?;
    let (path_part, _) = span.split_once('?')?;
    Some((end, path_part))
}

fn try_bearer(rest: &str) -> Option<usize> {
    if !starts_with_ignore_ascii_case(rest, "bearer") {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut idx = 6;
    let space_start = idx;
    while matches!(bytes.get(idx), Some(b' ' | b'\t')) {
        idx += 1;
    }
    if idx == space_start {
        return None;
    }
    let val_start = idx;
    if let Some(tag_len) = rest.get(val_start..).and_then(placeholder_len) {
        return Some(val_start + tag_len);
    }
    while let Some(&chr) = bytes.get(idx) {
        if is_url_stop(chr) {
            break;
        }
        idx += 1;
    }
    (idx > val_start).then_some(idx)
}

fn try_sensitive_kv(rest: &str, prev: Option<u8>) -> Option<(usize, String)> {
    const KEYS: &[(&str, bool)] = &[
        ("authorization", false),
        ("password", false),
        ("api_key", false),
        ("apikey", false),
        ("passwd", false),
        ("secret", false),
        ("token", false),
        ("auth", false),
        ("code", true),
        ("pw", false),
        ("q", true),
    ];

    let (matched_key, is_conditional) = KEYS.iter().copied().find(|&(key, _)| {
        starts_with_ignore_ascii_case(rest, key)
            && rest
                .as_bytes()
                .get(key.len())
                .is_none_or(|&next| !is_ident_byte(next))
    })?;

    let bytes = rest.as_bytes();
    let mut idx = matched_key.len();

    let key_quoted = matches!(prev, Some(b'"' | b'\'')) && bytes.get(idx).copied() == prev;
    if key_quoted {
        idx += 1;
    }
    while matches!(bytes.get(idx), Some(b' ' | b'\t')) {
        idx += 1;
    }
    let &sep = bytes.get(idx)?;
    if matched_key == "q" && sep != b'=' {
        return None;
    }
    if sep != b'=' && sep != b':' {
        return None;
    }
    idx += 1;
    while matches!(bytes.get(idx), Some(b' ' | b'\t')) {
        idx += 1;
    }
    let prefix = rest.get(..idx)?;

    let val_quote = match bytes.get(idx) {
        Some(&quote @ (b'"' | b'\'')) => {
            idx += 1;
            Some(quote)
        }
        _ => None,
    };

    let val_start = idx;
    if let Some(quote) = val_quote {
        while let Some(&chr) = bytes.get(idx) {
            if chr == quote || chr == b'\n' {
                break;
            }
            idx += 1;
        }
        if bytes.get(idx) != Some(&quote) {
            return None;
        }
        let val = rest.get(val_start..idx)?;
        if val.is_empty() {
            return None;
        }
        if is_conditional && matched_key == "code" && is_harmless_code_value(val) {
            return None;
        }
        let close_quote = char::from(quote);
        return Some((
            idx + 1,
            format!("{prefix}{close_quote}[redacted]{close_quote}"),
        ));
    }

    // Keep already-scrubbed placeholders atomic so re-scrubbing never leaves a dangling `]`.
    if let Some(tag_len) = rest.get(val_start..).and_then(placeholder_len)
        && bytes
            .get(val_start + tag_len)
            .is_none_or(|&chr| is_value_stop(chr) || chr == b'.')
    {
        return Some((val_start + tag_len, format!("{prefix}[redacted]")));
    }

    while let Some(&chr) = bytes.get(idx) {
        if is_value_stop(chr) {
            break;
        }
        idx += 1;
    }
    let mut val_end = idx;
    while val_end > val_start && bytes.get(val_end - 1) == Some(&b'.') {
        val_end -= 1;
    }
    let val = rest.get(val_start..val_end)?;
    if val.is_empty() {
        return None;
    }

    // Let `Authorization: Bearer <tok>` fall through to `try_bearer`, and consume `Basic <tok>` whole.
    if matches!(matched_key, "authorization" | "auth")
        && matches!(bytes.get(val_end), Some(b' ' | b'\t'))
    {
        if val.eq_ignore_ascii_case("bearer") {
            return None;
        }
        if val.eq_ignore_ascii_case("basic") {
            let mut next_idx = val_end;
            while matches!(bytes.get(next_idx), Some(b' ' | b'\t')) {
                next_idx += 1;
            }
            let cred_start = next_idx;
            while let Some(&chr) = bytes.get(next_idx) {
                if is_url_stop(chr) {
                    break;
                }
                next_idx += 1;
            }
            if next_idx > cred_start {
                return Some((next_idx, format!("{prefix}[redacted]")));
            }
        }
    }

    // Household codes after `code=` or `code:` may be typed as two 4-char groups (`K7RM 4WQ9`).
    if matched_key == "code"
        && val.len() == 4
        && val.bytes().all(is_code_byte)
        && bytes.get(val_end) == Some(&b' ')
        && let Some(second) = rest.get(val_end + 1..val_end + 5)
        && second.bytes().all(is_code_byte)
        && bytes
            .get(val_end + 5)
            .is_none_or(|&next| !is_ident_byte(next))
    {
        return Some((val_end + 5, format!("{prefix}[redacted]")));
    }

    if is_conditional && matched_key == "code" && is_harmless_code_value(val) {
        return None;
    }

    Some((val_end, format!("{prefix}[redacted]")))
}

/// Keeps negative, hexadecimal and up to 6-digit status codes (`-337`, `10004`, `0x806e0006`)
/// and error constant names (`MEDIA_ERR_DECODE`, `manifestLoadError`) readable after `code=`.
fn is_harmless_code_value(val: &str) -> bool {
    let digits = val.strip_prefix('-').unwrap_or(val);
    if !digits.is_empty() && digits.len() <= 6 && digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return true;
    }
    if let Some(hex) = val.strip_prefix("0x").or_else(|| val.strip_prefix("0X"))
        && !hex.is_empty()
        && hex.len() <= 16
        && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return true;
    }
    if val.contains('_')
        && val
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && val
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return true;
    }
    if val.len() > 8
        && val.bytes().all(|byte| byte.is_ascii_alphabetic())
        && val.bytes().any(|byte| byte.is_ascii_lowercase())
    {
        return true;
    }
    false
}

fn try_household_code(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();

    // 4+4 split form (`K7RM 4WQ9`, `k7rm-4wq9`, `KWRM-NPQT`, `KWRM NPQT`).
    if bytes.len() >= 9 {
        let sep = bytes.get(4).copied()?;
        if (sep == b'-' || sep == b' ')
            && bytes
                .get(0..4)
                .is_some_and(|half| half.iter().all(|&chr| is_code_byte(chr)))
            && bytes
                .get(5..9)
                .is_some_and(|half| half.iter().all(|&chr| is_code_byte(chr)))
            && bytes
                .get(9)
                .is_none_or(|&next| !(is_ident_byte(next) || sep == b'-' && next == b'-'))
        {
            let first = rest.get(0..4)?;
            let second = rest.get(5..9)?;
            let first_has_digit = first.bytes().any(|chr| chr.is_ascii_digit());
            let first_has_lower = first.bytes().any(|chr| chr.is_ascii_lowercase());
            let first_has_upper = first.bytes().any(|chr| chr.is_ascii_uppercase());
            let second_has_upper = second.bytes().any(|chr| chr.is_ascii_uppercase());
            let second_has_letter = second.bytes().any(|chr| chr.is_ascii_alphabetic());
            let has_digit = first_has_digit || second.bytes().any(|chr| chr.is_ascii_digit());
            let all_upper = first
                .bytes()
                .chain(second.bytes())
                .all(|chr| !chr.is_ascii_lowercase());
            if sep == b' ' {
                // Skip `<word> <half1> <half2>` (e.g. `user K7RM 4WQ9` or `test k7rm 4wq9`) so the real code matches next.
                let followed_by_code_half = bytes.get(9) == Some(&b' ')
                    && bytes
                        .get(10..14)
                        .is_some_and(|third| third.iter().all(|&chr| is_code_byte(chr)))
                    && bytes.get(14).is_none_or(|&next| !is_ident_byte(next));
                if (first_has_lower && !first_has_upper && second_has_upper)
                    || (!first_has_digit && followed_by_code_half)
                    || (!first_has_digit
                        && !second_has_letter
                        && (first_has_lower || COMMON_UPPER_FOUR_WORDS.contains(&first)))
                {
                    return None;
                }
            }
            if has_digit {
                return Some(9);
            }
            if all_upper
                && !(COMMON_UPPER_FOUR_WORDS.contains(&first)
                    && COMMON_UPPER_FOUR_WORDS.contains(&second))
            {
                return Some(9);
            }
        }
    }

    // 8-char compact form (`K7RM4WQ9`, `k7rm4wq9`, `KWRMNPQT`).
    if bytes.len() >= 8
        && bytes
            .get(0..8)
            .is_some_and(|slice| slice.iter().all(|&chr| is_code_byte(chr)))
        && bytes.get(8).is_none_or(|&next| !is_ident_byte(next))
    {
        let token = rest.get(0..8)?;
        if COMMON_TECH_EIGHT_WORDS
            .iter()
            .any(|word| token.eq_ignore_ascii_case(word))
        {
            return None;
        }
        let has_digit = token.bytes().any(|chr| chr.is_ascii_digit());
        let has_letter = token.bytes().any(|chr| chr.is_ascii_alphabetic());
        let all_upper = token.bytes().all(|chr| !chr.is_ascii_lowercase());
        if (has_digit && has_letter) || all_upper {
            return Some(8);
        }
    }

    None
}

fn try_secret_token(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();

    // JWT (`eyJ...` with 3 dot-separated base64url segments).
    if rest.starts_with("eyJ") {
        let mut len = bytes
            .iter()
            .take_while(|&&chr| chr.is_ascii_alphanumeric() || matches!(chr, b'_' | b'-' | b'.'))
            .count();
        while len > 0 && bytes.get(len - 1) == Some(&b'.') {
            len -= 1;
        }
        if len >= 24
            && let Some(candidate) = rest.get(..len)
        {
            let mut parts = candidate.split('.');
            if let (Some(head), Some(body), Some(sig), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
                && head.len() >= 8
                && body.len() >= 8
                && !sig.is_empty()
            {
                return Some(len);
            }
        }
    }

    // >= 32 hex chars (e.g. 32-hex, 40-hex, 64-hex device token, 72-hex image key).
    let hex_len = bytes
        .iter()
        .take_while(|&&chr| chr.is_ascii_hexdigit())
        .count();
    if hex_len >= 32 && bytes.get(hex_len).is_none_or(|&next| !is_ident_byte(next)) {
        return Some(hex_len);
    }

    // >= 32 base64url / opaque secret chars.
    let mut tok_len = bytes
        .iter()
        .take_while(|&&chr| chr.is_ascii_alphanumeric() || matches!(chr, b'_' | b'-' | b'+'))
        .count();
    let pad_start = tok_len;
    while tok_len < pad_start + 2 && bytes.get(tok_len) == Some(&b'=') {
        tok_len += 1;
    }
    if tok_len >= 32
        && bytes.get(tok_len).is_none_or(|&next| !is_ident_byte(next))
        && let Some(candidate) = rest.get(..tok_len)
    {
        let digit_count = candidate.bytes().filter(u8::is_ascii_digit).count();
        let has_upper = candidate.bytes().any(|chr| chr.is_ascii_uppercase());
        let has_lower = candidate.bytes().any(|chr| chr.is_ascii_lowercase());
        let has_underscore = candidate.contains('_');
        let has_pad = tok_len > pad_start;
        let is_high_entropy = if !has_underscore || has_pad {
            true
        } else if has_upper && has_lower {
            // Keep identifiers like `WEBGL_compressed_texture_s3tc_srgb` (single-case segments, 1 digit).
            let has_mixed_segment = candidate.split('_').any(|seg| {
                seg.bytes().any(|chr| chr.is_ascii_uppercase())
                    && seg.bytes().any(|chr| chr.is_ascii_lowercase())
            });
            has_mixed_segment || digit_count >= 4
        } else {
            false
        };
        if digit_count > 0 && (has_upper || has_lower) && is_high_entropy {
            return Some(tok_len);
        }
    }

    None
}

/// True when `before` ends with `<product>/` (e.g. `Chrome/`, `Media3/`, `Tizen/`),
/// not a path segment (`/mnt/`) or domain (`example.com/`).
fn is_product_version_prefix(before: &str) -> bool {
    let Some(stem) = before.strip_suffix('/') else {
        return false;
    };
    let bytes = stem.as_bytes();
    let mut start = bytes.len();
    while start > 0
        && bytes.len() - start < 32
        && bytes
            .get(start - 1)
            .is_some_and(|&chr| chr.is_ascii_alphanumeric() || matches!(chr, b'_' | b'-'))
    {
        start -= 1;
    }
    let Some(word) = stem.get(start..) else {
        return false;
    };
    if word.is_empty() || !word.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
        return false;
    }
    start
        .checked_sub(1)
        .and_then(|idx| bytes.get(idx))
        .is_none_or(|&chr| {
            !chr.is_ascii_alphanumeric() && !matches!(chr, b'.' | b'_' | b':' | b'/' | b'-')
        })
}

fn try_ip_address(rest: &str, prev: Option<u8>, before: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    let first = *bytes.first()?;

    // Bracketed IPv6: `[::1]` or `[2001:db8::1]:8080`.
    if first == b'[' {
        let limit = bytes.len().min(64);
        let close = bytes.iter().take(limit).position(|&chr| chr == b']')?;
        let inside = rest.get(1..close)?;
        let addr_part = inside.split('%').next().unwrap_or(inside);
        if addr_part.parse::<Ipv6Addr>().is_ok() {
            let mut end = close + 1;
            if let Some(port_len) = match_port(rest.get(end..).unwrap_or("")) {
                end += port_len;
            }
            return Some(end);
        }
        return None;
    }

    // IPv4: `198.51.100.7` or `198.51.100.7:8080` (not preceded by letter/digit/`.`, skips `Product/x.y.z.w`).
    if first.is_ascii_digit() && prev.is_none_or(|chr| !chr.is_ascii_alphanumeric() && chr != b'.')
    {
        let mut len = 0_usize;
        let mut dots = 0_usize;
        while let Some(&chr) = bytes.get(len) {
            if chr.is_ascii_digit() {
                len += 1;
            } else if chr == b'.' {
                if dots == 3 {
                    break;
                }
                dots += 1;
                len += 1;
            } else {
                break;
            }
        }
        if dots == 3
            && bytes
                .get(len)
                .is_none_or(|&next| !next.is_ascii_alphanumeric())
            && let Some(candidate) = rest.get(..len)
            && candidate.parse::<Ipv4Addr>().is_ok()
        {
            let port_len = match_port(rest.get(len..).unwrap_or(""));
            if port_len.is_none() && prev == Some(b'/') && is_product_version_prefix(before) {
                return None;
            }
            let end = len + port_len.unwrap_or(0);
            return Some(end);
        }
    }

    // Bare IPv6: `2001:db8::1`, `::1`, `fe80::1%eth0`, `::ffff:192.0.2.1` (needs a real end boundary).
    if (first.is_ascii_hexdigit() || first == b':')
        && prev.is_none_or(|chr| !chr.is_ascii_alphanumeric() && !matches!(chr, b'.' | b':' | b'_'))
    {
        let mut len = 0_usize;
        let mut colons = 0_usize;
        while let Some(&chr) = bytes.get(len) {
            if chr.is_ascii_hexdigit() {
                len += 1;
            } else if chr == b':' {
                colons += 1;
                len += 1;
            } else if chr == b'.' && colons >= 2 {
                len += 1;
            } else {
                break;
            }
        }
        if colons >= 2 {
            let mut addr_end = len;
            while addr_end > 0 && matches!(bytes.get(addr_end - 1), Some(b'.')) {
                addr_end -= 1;
            }
            let mut total_end = addr_end;
            if bytes.get(addr_end) == Some(&b'%') {
                let mut zone_end = addr_end + 1;
                while let Some(&chr) = bytes.get(zone_end) {
                    if chr.is_ascii_alphanumeric() || matches!(chr, b'_' | b'-' | b'.') {
                        zone_end += 1;
                    } else {
                        break;
                    }
                }
                while zone_end > addr_end + 1 && bytes.get(zone_end - 1) == Some(&b'.') {
                    zone_end -= 1;
                }
                if zone_end > addr_end + 1 {
                    total_end = zone_end;
                }
            }
            let end_boundary = bytes
                .get(total_end)
                .is_none_or(|&next| !next.is_ascii_alphanumeric() && !matches!(next, b':' | b'_'));
            if end_boundary
                && let Some(candidate) = rest.get(..addr_end)
                && candidate != "::"
                && candidate.parse::<Ipv6Addr>().is_ok()
            {
                return Some(total_end);
            }
        }
    }

    None
}

fn match_port(rest: &str) -> Option<usize> {
    let digits = rest.strip_prefix(':')?;
    let count = digits
        .as_bytes()
        .iter()
        .take_while(|&&chr| chr.is_ascii_digit())
        .count();
    if count == 0 || count > 5 {
        return None;
    }
    if digits
        .as_bytes()
        .get(count)
        .is_some_and(|&next| next.is_ascii_alphanumeric() || next == b':')
    {
        return None;
    }
    digits.get(..count)?.parse::<u16>().ok()?;
    Some(1 + count)
}

fn match_media_extension(rest: &str) -> Option<usize> {
    for &ext in MEDIA_EXTENSIONS {
        if starts_with_ignore_ascii_case(rest, ext) {
            let next = rest.as_bytes().get(ext.len()).copied();
            if next.is_none_or(|chr| !is_ident_byte(chr)) {
                // `.ts:<line>` is a TypeScript source location, not an MPEG-TS media file.
                if ext == ".ts"
                    && next == Some(b':')
                    && rest
                        .as_bytes()
                        .get(ext.len() + 1)
                        .is_some_and(u8::is_ascii_digit)
                {
                    return None;
                }
                return Some(ext.len());
            }
        }
    }
    None
}

fn is_filename_hard_delim(chr: char) -> bool {
    matches!(
        chr,
        '\n' | '\r'
            | '\t'
            | '"'
            | '\''
            | '`'
            | '='
            | ':'
            | ';'
            | ','
            | '['
            | ']'
            | '{'
            | '}'
            | '<'
            | '>'
    )
}

/// Walks backwards from a matched `.ext` in `out` to locate the start of the media filename,
/// covering quoted names, multi-word titles like `My Film (2024).mkv` and paths like `/mnt/a/Film.mkv`
/// without eating preceding English error prose.
fn media_filename_start(out: &str, after_ext: Option<u8>) -> Option<usize> {
    let last_char = out.chars().next_back()?;
    if last_char.is_whitespace() || is_filename_hard_delim(last_char) {
        return None;
    }
    // Quoted filename (`"The Lantern Maker (2021).mkv"`, `'The. Lantern Maker (2021).m2ts'`): redact the whole quoted span.
    if let Some(quote_byte @ (b'"' | b'\'')) = after_ext {
        let quote_chr = char::from(quote_byte);
        let quote_min = out.len().saturating_sub(200);
        for (idx, chr) in out.char_indices().rev() {
            if idx < quote_min || matches!(chr, '\n' | '\r') {
                break;
            }
            if chr == quote_chr {
                let inside = out.get(idx + 1..)?;
                if !inside.is_empty() && !inside.starts_with(char::is_whitespace) {
                    return Some(idx + 1);
                }
                break;
            }
        }
    }
    let min_start = out.len().saturating_sub(140);
    // Find the start of the immediate token right before `.ext`.
    let mut start = out.len();
    for (idx, chr) in out.char_indices().rev() {
        if idx < min_start || chr.is_whitespace() || is_filename_hard_delim(chr) {
            break;
        }
        start = idx;
    }
    if start == out.len() {
        return None;
    }

    // If the token contains spaces before it (e.g. `My Film (2024).mkv`), keep walking back
    // across words until a hard delimiter, sentence break (`. `), redacted tag, or English lead-in word.
    let mut cursor = start;
    while cursor > min_start {
        let Some(before) = out.get(..cursor) else {
            break;
        };
        let Some(stripped) = before.strip_suffix(' ') else {
            break;
        };
        if stripped.is_empty()
            || stripped.ends_with('.')
            || stripped.ends_with('!')
            || stripped.ends_with('?')
            || stripped.ends_with(' ')
            || stripped
                .chars()
                .next_back()
                .is_some_and(is_filename_hard_delim)
        {
            break;
        }
        let mut word_start = stripped.len();
        for (idx, chr) in stripped.char_indices().rev() {
            if idx < min_start || chr.is_whitespace() || is_filename_hard_delim(chr) {
                break;
            }
            word_start = idx;
        }
        let Some(word) = stripped.get(word_start..) else {
            break;
        };
        if word.is_empty()
            || word.contains(is_filename_hard_delim)
            || FILENAME_LEAD_STOP_WORDS.contains(&word.to_ascii_lowercase().as_str())
        {
            break;
        }
        cursor = word_start;
    }

    Some(cursor)
}

/// Preserves only `script.js:line:col` from a JS stack URL, dropping scheme, host, directory, and query.
fn extract_js_frame(url: &str) -> Option<String> {
    let no_query = url.split(['?', '#']).next()?;
    let after_scheme = no_query.split_once("://")?.1;
    let path = after_scheme.split_once('/')?.1;
    let last = path.rsplit('/').next()?;
    let (file, rest) = if let Some((file, loc)) = last.split_once(':') {
        (file, Some(loc))
    } else {
        (last, None)
    };
    let is_js = std::path::Path::new(file)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("js") || ext.eq_ignore_ascii_case("mjs"));
    if !is_js || file.len() > 64 {
        return None;
    }
    let safe_name = file
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    if !safe_name {
        return None;
    }
    match rest {
        Some(loc)
            if loc
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte == b':') =>
        {
            Some(format!("{file}:{loc}"))
        }
        None => Some(file.to_owned()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_patterns_never_keep_ids_keys_or_queries() {
        assert_eq!(
            route_pattern("GET", "/api/home?profile=home"),
            "GET /api/home"
        );
        assert_eq!(
            route_pattern("GET", "/api/search?profile=home&q=secret+film"),
            "GET /api/search"
        );
        assert_eq!(
            route_pattern("GET", "/api/title/movie-603?profile=home"),
            "GET /api/title/{id}"
        );
        assert_eq!(
            route_pattern("POST", "/api/play/abc123/choose?profile=home"),
            "POST /api/play/{id}/choose"
        );
        assert_eq!(
            route_pattern("GET", "/img/1a2b3c4ddeadbeef/card/poster.jpg"),
            "GET /img/{key}/{size}/{file}"
        );
        assert_eq!(route_pattern("GET", "/t56/app.js"), "GET /site");
        assert_eq!(route_pattern("POST", "/api/diary"), "POST /api/diary");
    }

    #[test]
    fn scrub_removes_urls_ips_tokens_filenames_and_known_secrets() {
        let scrubber = SecretScrubber::default();
        scrubber.add("super-secret-tmdb-token");
        scrubber.add("my-household-pw-99");
        let hex_tok = "a".repeat(64);
        let raw = format!(
            "err Bearer {hex_tok} at https://cdn.example/secret/Movie.2024.mkv?apikey=xyz from 198.51.100.7 and 2001:db8::1 file Some.Film.2024.mkv pw my-household-pw-99 tok super-secret-tmdb-token code: K7RM 4WQ9"
        );
        let clean = scrubber.scrub(&raw, 500, false);
        for secret in [
            hex_tok.as_str(),
            "cdn.example",
            "Movie.2024.mkv",
            "198.51.100.7",
            "2001:db8::1",
            "Some.Film.2024.mkv",
            "my-household-pw-99",
            "super-secret-tmdb-token",
            "K7RM",
            "4WQ9",
        ] {
            assert!(!clean.contains(secret), "leaked {secret} in {clean}");
        }
    }

    #[test]
    fn stack_js_frame_keeps_file_and_line_without_host() {
        let clean = scrub_text(
            "TypeError: x\n  at play (https://couch.example.org/t56/app.js:42:10)\n  at https://cdn.example/stream.mkv",
            &[],
            3000,
            true,
        );
        assert!(clean.contains("app.js:42:10"), "{clean}");
        assert!(!clean.contains("couch.example.org"), "{clean}");
        assert!(!clean.contains("cdn.example"), "{clean}");
        assert!(!clean.contains("stream.mkv"), "{clean}");
    }

    #[test]
    fn unknown_kinds_and_fields_are_left_out_and_texts_cut() {
        let scrubber = SecretScrubber::default();
        let long_msg = "m".repeat(700);
        let long_stack = "s".repeat(3500);
        let long_words = "w".repeat(450);
        let body = serde_json::json!({
            "app": {"build": "ab12cd", "view": "tv", "extra_field": "ignored"},
            "unknown_top": 123,
            "entries": [
                {"at": 1_700_000_005_000_i64, "kind": "unknown_kind", "foo": "bar"},
                {"at": 1_700_000_005_000_i64, "kind": "error", "message": long_msg, "stack": long_stack, "extra": 1},
                {"at": 1_700_000_005_000_i64, "kind": "call", "route": "/api/search?q=mysecret", "status": 503, "ms": 812},
                {"at": 1_700_000_005_000_i64, "kind": "play", "play": "p1", "event": "bogus_event"},
                {"at": 1_700_000_005_000_i64, "kind": "slow", "what": "bogus_what", "ms": 100}
            ],
            "trouble": {"screen": "player", "words": long_words, "secret_extra": "drop"}
        });
        let parsed =
            parse_submission(body.to_string().as_bytes(), 1_700_000_000_000, &scrubber).unwrap();
        assert_eq!(parsed.entries.len(), 2);
        assert_eq!(parsed.batch_skew_ms, Some(5000));
        match &parsed.entries[0].body {
            EntryBody::Error { message, stack, .. } => {
                assert_eq!(message.chars().count(), TEXT_CHARS_MAX);
                assert_eq!(stack.as_ref().unwrap().chars().count(), STACK_CHARS_MAX);
            }
            other => panic!("unexpected {other:?}"),
        }
        match &parsed.entries[1].body {
            EntryBody::Call { route, .. } => {
                assert_eq!(route, "/api/search");
                assert!(!route.contains("mysecret"));
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(
            parsed.trouble.unwrap().words.unwrap().chars().count(),
            WORDS_CHARS_MAX
        );
    }

    #[test]
    fn daily_byte_and_rate_limits_enforced() {
        let gate = DiaryGate::default();
        let start = Instant::now();
        let day_ms = 1_700_000_000_000_i64;
        // 30 calls/min allowed, 31st dropped.
        for _ in 0..CALLS_PER_MINUTE {
            assert!(gate.allows("dev1", 100, start, day_ms));
        }
        assert!(!gate.allows("dev1", 100, start, day_ms));
        // Over 60 KB always dropped.
        assert!(!gate.allows("dev2", DIARY_BODY_MAX + 1, start, day_ms));
        // Daily 5 MB cap across minutes.
        let mut at = start;
        let mut accepted_bytes = 0_u64;
        for _ in 0..100 {
            at += std::time::Duration::from_secs(3);
            if gate.allows("dev3", 60_000, at, day_ms) {
                accepted_bytes += 60_000;
            }
        }
        assert!(accepted_bytes <= BYTES_PER_DAY_MAX);
        assert!(accepted_bytes + 60_000 > BYTES_PER_DAY_MAX);
        // Next day resets budget.
        assert!(gate.allows(
            "dev3",
            60_000,
            at + std::time::Duration::from_secs(60),
            day_ms + DAY_MS
        ));
    }

    #[test]
    fn scrub_strips_controls_separators_bidi_and_zero_width() {
        let raw = "Show \x1b[31m\x1b]2;spoof\x07\u{009b}31m\u{2028}line\u{2029}\u{202e}rtl\u{2066}iso\u{2069}\u{200e}\u{200f}\u{061c}\u{200b}\u{200d}\u{2060}\u{feff}ok";
        let clean = scrub_text(raw, &[], 500, false);
        for bad in [
            '\x1b', '\x07', '\u{009b}', '\u{2028}', '\u{2029}', '\u{202e}', '\u{2066}', '\u{2069}',
            '\u{200e}', '\u{200f}', '\u{061c}', '\u{200b}', '\u{200d}', '\u{2060}', '\u{feff}',
        ] {
            assert!(
                !clean.contains(bad),
                "unsafe char U+{:04X} survived in {clean:?}",
                u32::from(bad)
            );
        }
        assert!(clean.contains("Show"), "{clean:?}");
        assert!(clean.contains("ok"), "{clean:?}");
    }

    #[test]
    fn scrub_catches_all_bypass_shapes() {
        let img_hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef01234567";
        let auth_hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
        let b64_tok = "AbCdEfGh12345678IjKlMnOpQrStUvWxYz";

        let replay = format!(
            "K7RM4WQ9 [x](https://evil.example/sig) stream=https://cdn.example/sig src=/img/{img_hex}/card/a.jpg ip=2001:db8::1 Film.2024.mkv. My Film (2024).mkv"
        );
        let clean_replay = scrub_text(&replay, &[], 500, false);
        for leaked in [
            "K7RM4WQ9",
            "evil.example",
            "cdn.example",
            img_hex,
            "2001:db8::1",
            "Film.2024.mkv",
            "My Film (2024).mkv",
            "My Film",
        ] {
            assert!(
                !clean_replay.contains(leaked),
                "leaked {leaked:?} in {clean_replay:?}"
            );
        }

        let extra = format!(
            r#"{{"code":"K7RM4WQ9"}} code=K7RM 4WQ9 k7rm4wq9 KWRMNPQT k7rm-4wq9 <a href="https://evil.example/sig">click</a> <script>x</script> <https://evil.example/a> auth={auth_hex} {jwt} {b64_tok} 0123456789abcdef0123456789abcdef src=//cdn.example/stream.m3u8 err@198.51.100.7 from 2001:db8::1."#
        );
        let clean_extra = scrub_text(&extra, &[], 1000, false);
        for leaked in [
            "K7RM4WQ9",
            "K7RM",
            "4WQ9",
            "k7rm4wq9",
            "KWRMNPQT",
            "k7rm-4wq9",
            "<a ",
            "<script>",
            "evil.example",
            auth_hex,
            "eyJhbGci",
            b64_tok,
            "0123456789abcdef0123456789abcdef",
            "cdn.example",
            "198.51.100.7",
            "2001:db8::1",
        ] {
            assert!(
                !clean_extra.contains(leaked),
                "leaked {leaked:?} in {clean_extra:?}"
            );
        }
    }

    #[test]
    fn twenty_real_error_sentences_pass_unchanged() {
        let sentences = [
            "TypeError: Cannot read properties of null (reading 'play')",
            "MediaError code: 4 (MEDIA_ERR_SRC_NOT_SUPPORTED)",
            "HLS fatal networkError: manifestLoadTimeOut after 8000ms",
            "AVPlayError: PLAYER_ERROR_NOT_SUPPORTED_FORMAT while preparing stream",
            "Failed to fetch /api/home: HTTP 503 Service Unavailable",
            "Playback stalled for 6200ms at position 00:42:15",
            "Subtitle track 2 rejected: wrong language (expected nl)",
            "AbortError: The play() request was interrupted by a call to pause()",
            "DOMException: The element has no supported sources.",
            "RangeError: Maximum call stack size exceeded in renderer",
            "WebSocket closed unexpectedly with status 1006",
            "Buffered ranges empty after seek to 1234.5s (duration 7200s)",
            "Decode error on audio track 1 (eac3, 6 channels): bufferAppendError",
            "Timed out waiting for first picture after 12s (profile home)",
            "SyntaxError: Unexpected token '<' in response body",
            "Network offline: navigator.onLine is false during progress report",
            "Live TV channel ch-0123456789abcdef failed to start (code=502)",
            "Chunk 42 retry 3/3 failed: HTTP error code=504 (gateway timeout)",
            "Player state mismatch: expected playing, got paused (a < b && c > d)",
            "Subtitle alignment skipped: container index missing (status no_index)",
        ];
        assert_eq!(sentences.len(), 20);
        for sentence in sentences {
            let out = scrub_text(sentence, &[], 500, false);
            assert_eq!(
                out, sentence,
                "normal error sentence was altered:\n  in:  {sentence}\n  out: {out}"
            );
        }
    }

    #[test]
    fn secret_scrubber_evicts_oldest_not_newest() {
        let scrubber = SecretScrubber::default();
        for idx in 0..300_u32 {
            scrubber.add(&format!("secret-token-{idx:04}"));
        }
        let newest = scrubber.scrub("leaked secret-token-0299 here", 200, false);
        assert!(
            !newest.contains("secret-token-0299"),
            "newest secret was not scrubbed: {newest}"
        );
        let recent = scrubber.scrub("leaked secret-token-0260 here", 200, false);
        assert!(
            !recent.contains("secret-token-0260"),
            "recent secret was not scrubbed: {recent}"
        );
        assert!(scrubber.snapshot().len() <= 256);
    }

    #[test]
    fn shared_scrub_examples_match_and_are_idempotent() {
        #[derive(Deserialize)]
        struct Example {
            #[serde(rename = "in")]
            input: String,
            #[serde(rename = "out")]
            output: String,
            is_stack: bool,
        }
        let examples: Vec<Example> =
            serde_json::from_str(include_str!("../../tests/scrub-examples.json")).unwrap();
        assert!(
            examples.len() >= 50,
            "expected full shared fixture, got {}",
            examples.len()
        );
        for (idx, row) in examples.iter().enumerate() {
            let got = scrub_text(&row.input, &[], 3000, row.is_stack);
            assert_eq!(
                got, row.output,
                "example #{idx} mismatch:\n  in:  {:?}\n  exp: {:?}\n  got: {:?}",
                row.input, row.output, got
            );
            let again = scrub_text(&got, &[], 3000, row.is_stack);
            assert_eq!(
                again, got,
                "example #{idx} not idempotent:\n  once:  {got:?}\n  twice: {again:?}"
            );
        }
    }

    #[test]
    fn clean_display_text_keeps_emoji_and_rtl_marks_while_terminal_strips_all() {
        for intact in [
            "Eva 👩‍💻",
            "Gezin 👨‍👩‍👧‍👦",
            "🏳️‍🌈",
            "فارسی\u{200C}متن \u{200F}123\u{200E}\u{061C}",
        ] {
            assert_eq!(clean_display_text(intact), intact);
        }
        let mixed = "Eva 👩‍💻 \x1b[31m\u{009b}31m\u{202A}\u{202E}rtl\u{2066}\u{2069}\u{200B}\u{FEFF}\u{200F}ok";
        let display = clean_display_text(mixed);
        assert!(display.contains("👩‍💻"), "{display:?}");
        assert!(display.contains('\u{200F}'), "{display:?}");
        for gone in [
            '\x1b', '\u{009b}', '\u{202A}', '\u{202E}', '\u{2066}', '\u{2069}', '\u{200B}',
            '\u{FEFF}',
        ] {
            assert!(
                !display.contains(gone),
                "display kept U+{:04X}",
                u32::from(gone)
            );
        }

        let term = clean_terminal_text(mixed, false);
        for gone in [
            '\x1b', '\u{009b}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{061C}',
            '\u{202A}', '\u{202E}', '\u{2066}', '\u{2069}', '\u{200B}', '\u{FEFF}',
        ] {
            assert!(
                !term.contains(gone),
                "terminal kept U+{:04X}",
                u32::from(gone)
            );
        }
    }
}
