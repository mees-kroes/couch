//! Trouble fingerprinting, deduplication keys, notification thresholds, trail types, and plain summary lines.
use serde::{Deserialize, Serialize};

use super::ingest::{AppInfo, clean_terminal_text, truncate_chars};

pub const LINE_CHARS_MAX: usize = 160;
const NOTIFY_MILESTONES: [u64; 5] = [10, 100, 1_000, 10_000, 100_000];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TroubleKind {
    Press,
    Error,
    Crash,
    PlayFailed,
    PlayStalls,
    Panic,
    Restart,
    Outage,
}

impl TroubleKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Press => "press",
            Self::Error => "error",
            Self::Crash => "crash",
            Self::PlayFailed => "play_failed",
            Self::PlayStalls => "play_stalls",
            Self::Panic => "panic",
            Self::Restart => "restart",
            Self::Outage => "outage",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "press" => Some(Self::Press),
            "error" => Some(Self::Error),
            "crash" => Some(Self::Crash),
            "play_failed" => Some(Self::PlayFailed),
            "play_stalls" => Some(Self::PlayStalls),
            "panic" => Some(Self::Panic),
            "restart" => Some(Self::Restart),
            "outage" => Some(Self::Outage),
            _ => None,
        }
    }
}

/// One device/person affected by a trouble.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TroubleDevice {
    pub household: String,
    pub device_id: String,
    pub device_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_name: Option<String>,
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
    pub build: Option<String>,
}

/// Snapshot of a play attached to a trouble so summaries and agent reports have full playback context.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlayRecord {
    pub play_id: String,
    pub household: String,
    pub profile_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_name: Option<String>,
    pub device_id: String,
    pub device_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub player: Option<String>,
    pub title_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_from: Option<String>,
    pub started_at: i64,
    pub updated_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_picture_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_codec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_codec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_hdr: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_instant: Option<bool>,
    pub files_tried: u32,
    pub file_failures: Vec<FileFailure>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_lang: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle_lang: Option<String>,
    pub stall_count: u32,
    pub stall_ms: u64,
    pub position_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    pub outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fail_reason: Option<String>,
}

/// One file attempt that failed or was rejected during a play. Never contains filenames or URLs.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FileFailure {
    pub at_ms: i64,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_codec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_codec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_hdr: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_instant: Option<bool>,
}

/// One service-side event observed for a device in the 5 minutes before a trouble.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceEvent {
    pub at_ms: i64,
    pub route: String,
    pub status: u16,
    pub ms: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// One stored app entry in a trouble's 100-entry trail.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrailEntry {
    pub received_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skew_ms: Option<i64>,
    pub kind: String,
    pub body: serde_json::Value,
}

/// The complete forensic trail saved with a trouble.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TroubleTrail {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<AppInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clock_skew_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<TrailEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_play: Option<PlayRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub service_events: Vec<ServiceEvent>,
}

/// Compact play summary saved alongside a trouble for fast plain-language formatting.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlaySummary {
    pub title_kind: Option<String>,
    pub files_tried: u32,
    pub stall_count: u32,
    pub stall_ms: u64,
    pub fail_reason: Option<String>,
    /// How long somebody waited for a picture that never came.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waited_ms: Option<u64>,
}

impl From<&PlayRecord> for PlaySummary {
    fn from(play: &PlayRecord) -> Self {
        Self {
            title_kind: play.title_kind.clone(),
            files_tried: play.files_tried,
            stall_count: play.stall_count,
            stall_ms: play.stall_ms,
            fail_reason: play.fail_reason.clone(),
            waited_ms: play
                .first_picture_ms
                .is_none()
                .then(|| u64::try_from(play.updated_at.saturating_sub(play.started_at)).ok())
                .flatten(),
        }
    }
}

/// Full trouble row read from `diary.db`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TroubleRecord {
    pub id: i64,
    pub kind: String,
    pub status: String,
    pub build: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stack: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screen: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub words: Option<String>,
    pub first_at: i64,
    pub last_at: i64,
    pub count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub told_at: Option<i64>,
    pub told_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done_note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub household: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    pub devices: Vec<TroubleDevice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub play_summary: Option<PlaySummary>,
    pub trail: TroubleTrail,
}

impl TroubleRecord {
    pub fn short_id(&self) -> String {
        format!("T-{}", self.id)
    }
}

/// Input needed to create or deduplicate one trouble inside the writer transaction.
#[derive(Debug, Clone)]
pub struct NewTrouble {
    pub preallocated_id: Option<i64>,
    pub kind: TroubleKind,
    pub build: String,
    pub message: String,
    pub stack: Option<String>,
    pub screen: Option<String>,
    pub words: Option<String>,
    pub at_ms: i64,
    pub device: Option<TroubleDevice>,
    pub play: Option<PlayRecord>,
    pub service_events: Vec<ServiceEvent>,
    pub attach_trail: bool,
}

/// True when an open trouble has never been told yet, or has crossed a 10 / 100 / ... milestone since.
pub fn should_notify(status: &str, told_at: Option<i64>, told_count: u64, count: u64) -> bool {
    if status != "open" {
        return false;
    }
    if told_at.is_none() {
        return true;
    }
    NOTIFY_MILESTONES
        .iter()
        .any(|&milestone| count >= milestone && told_count < milestone)
}

/// Strips numbers, UUIDs, hex ids, and Couch title/channel/trouble ids so repeated occurrences
/// of the same problem deduplicate cleanly.
pub fn normalize_message(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for word in raw.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        let lower = word.to_ascii_lowercase();
        let bare = lower
            .trim_matches(|chr: char| !chr.is_ascii_alphanumeric() && chr != '-' && chr != '_');
        if is_id_token(bare) {
            out.push_str("<id>");
        } else {
            out.push_str(&strip_digits(&lower));
        }
    }
    truncate_chars(&out, 240)
}

fn is_id_token(token: &str) -> bool {
    if token.starts_with("movie-")
        || token.starts_with("series-")
        || token.starts_with("aio-")
        || token.starts_with("ch-")
        || (token.starts_with("t-")
            && token.len() > 2
            && token
                .get(2..)
                .is_some_and(|rest| rest.bytes().all(|byte| byte.is_ascii_digit())))
    {
        return true;
    }
    if is_uuid(token) {
        return true;
    }
    // 8+ hex chars containing at least one digit (avoids matching plain English words like "deadbeef"?
    // Wait: hex ids in Couch are 8..32 hex chars; require >= 8 hex chars and either len >= 12 or has a digit).
    if token.len() >= 8
        && token.bytes().all(|byte| byte.is_ascii_hexdigit())
        && (token.len() >= 12 || token.bytes().any(|byte| byte.is_ascii_digit()))
    {
        return true;
    }
    false
}

fn is_uuid(token: &str) -> bool {
    let bytes = token.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(idx, &byte)| {
        if matches!(idx, 8 | 13 | 18 | 23) {
            byte == b'-'
        } else {
            byte.is_ascii_hexdigit()
        }
    })
}

fn strip_digits(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    let mut in_number = false;
    for chr in word.chars() {
        if chr.is_ascii_digit() {
            if !in_number {
                out.push_str("<n>");
                in_number = true;
            }
        } else {
            in_number = false;
            out.push(chr);
        }
    }
    out
}

/// Extracts the top meaningful stack frame line.
pub fn top_of_stack(stack: Option<&str>) -> String {
    let Some(stack) = stack else {
        return String::new();
    };
    let lines: Vec<&str> = stack
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    // Prefer the first frame line (`at ...` or `@...` or `file:line`), skipping an error-header first line.
    if let Some(frame) = lines.iter().skip(1).find(|line| is_frame_line(line)) {
        return truncate_chars(frame, 180);
    }
    truncate_chars(lines.first().copied().unwrap_or(""), 180)
}

fn is_frame_line(line: &str) -> bool {
    line.starts_with("at ") || line.contains('@') || line.contains(".js:") || line.contains(".rs:")
}

/// Removes trailing `:line:col` numbers from a stack frame so a closed trouble still matches
/// when it reappears in a newer build with slightly shifted line numbers.
pub fn top_of_stack_base(top: &str) -> String {
    strip_digits(top)
}

/// Exact deduplication key scoped by household (empty for service-level troubles) and build.
pub fn fingerprint(
    household: Option<&str>,
    kind: TroubleKind,
    message: &str,
    stack: Option<&str>,
    build: &str,
) -> String {
    let scope = household.unwrap_or("");
    let norm = normalize_message(message);
    let top = top_of_stack(stack);
    format!("{scope}|{}|{}|{}|{}", kind.as_str(), build, norm, top)
}

/// Build-independent key scoped by household used to reopen a closed trouble in a newer build.
pub fn base_key(
    household: Option<&str>,
    kind: TroubleKind,
    message: &str,
    stack: Option<&str>,
) -> String {
    let scope = household.unwrap_or("");
    let norm = normalize_message(message);
    let top = top_of_stack_base(&top_of_stack(stack));
    format!("{scope}|{}|{}|{}", kind.as_str(), norm, top)
}

/// Parses `"T-12"`, `"t-12"`, or `"12"` into `12`.
pub fn parse_trouble_id(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    let digits = trimmed
        .strip_prefix("T-")
        .or_else(|| trimmed.strip_prefix("t-"))
        .unwrap_or(trimmed);
    let id: i64 = digits.parse().ok()?;
    (id > 0).then_some(id)
}

/// Formats a single plain-language line of at most 160 characters for notifications and listings:
/// who, on what device, what happened, and how often.
pub fn format_plain_line(trouble: &TroubleRecord) -> String {
    let who = clean_terminal_text(&format_who(trouble), false);
    let what = clean_terminal_text(&format_what(trouble), false);
    let freq = if trouble.count > 1 {
        format!(" ({}x)", trouble.count)
    } else {
        String::new()
    };

    let prefix = if who.is_empty() {
        String::new()
    } else {
        format!("{who}: ")
    };
    let budget = LINE_CHARS_MAX
        .saturating_sub(prefix.chars().count())
        .saturating_sub(freq.chars().count());
    let body = fit_chars(&what, budget);
    let full = format!("{prefix}{body}{freq}");
    fit_chars(&clean_terminal_text(&full, false), LINE_CHARS_MAX)
}

fn format_who(trouble: &TroubleRecord) -> String {
    let Some(first) = trouble.devices.first() else {
        return match trouble.kind.as_str() {
            "panic" | "restart" | "outage" => "Service".to_owned(),
            _ => String::new(),
        };
    };
    let mut person = String::new();
    if let Some(name) = first
        .profile_name
        .as_deref()
        .filter(|text| !text.is_empty() && *text != first.household)
    {
        person = format!("{} ({name})", first.household);
    } else if !first.household.is_empty() {
        person.clone_from(&first.household);
    }
    let device = if first.device_name.is_empty() {
        first.device_id.as_str()
    } else {
        first.device_name.as_str()
    };
    let extra = trouble.devices.len().saturating_sub(1);
    let more = if extra > 0 {
        format!(" +{extra}")
    } else {
        String::new()
    };
    if person.is_empty() {
        format!("{device}{more}")
    } else if device.is_empty() {
        format!("{person}{more}")
    } else {
        format!("{person} on {device}{more}")
    }
}

fn format_what(trouble: &TroubleRecord) -> String {
    match trouble.kind.as_str() {
        "press" => {
            let where_at = trouble
                .screen
                .as_deref()
                .map(|scr| format!(" on {scr}"))
                .unwrap_or_default();
            match trouble.words.as_deref().filter(|text| !text.is_empty()) {
                Some(words) => format!("something is wrong{where_at} — \"{words}\""),
                None => format!("something is wrong{where_at}"),
            }
        }
        "play_failed" => play_failed_words(trouble.play_summary.as_ref()),
        "play_stalls" => {
            if let Some(summary) = &trouble.play_summary {
                let secs = summary.stall_ms / 1000;
                format!("playback stalled {} times ({secs}s)", summary.stall_count)
            } else {
                trouble.message.clone()
            }
        }
        "crash" => format!("app crashed: {}", trouble.message),
        "error" => match trouble.screen.as_deref().filter(|text| !text.is_empty()) {
            Some(scr) => format!("app error on {scr}: {}", trouble.message),
            None => format!("app error: {}", trouble.message),
        },
        "panic" => format!("panic: {}", trouble.message),
        "restart" => "unexpected restart after unclean stop".to_owned(),
        _ => trouble.message.clone(),
    }
}

/// Plain words: the owner reads this on a phone, between other things.
fn play_failed_words(summary: Option<&PlaySummary>) -> String {
    let Some(summary) = summary else {
        return "a film did not start".to_owned();
    };
    let what = match summary.title_kind.as_deref() {
        Some("series") => "an episode",
        Some("live") => "a channel",
        _ => "a film",
    };
    let after = summary
        .waited_ms
        .map(|ms| ms / 1000)
        .filter(|secs| *secs > 0)
        .map(|secs| format!(" after {secs}s"))
        .unwrap_or_default();
    let tried = match summary.files_tried {
        0 | 1 => String::new(),
        files => format!(", {files} files tried"),
    };
    match summary.fail_reason.as_deref() {
        Some("fetching_back") => format!("{what} was still being fetched, they gave up{after}"),
        Some("no_streams") => format!("no version of {what} was found"),
        Some("not_playable") => format!("{what} has no version that plays on this device"),
        Some("not_ready") => format!("{what} could not be fetched"),
        Some("back") => format!("{what} did not start, they gave up{after}{tried}"),
        Some("error" | "no_picture" | "no_playable_file") | None => {
            format!("{what} did not start{tried}")
        }
        Some(reason) => format!("{what} did not start ({reason}){tried}"),
    }
}

fn fit_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    if max_chars <= 3 {
        return text.chars().take(max_chars).collect();
    }
    let mut out: String = text.chars().take(max_chars - 3).collect();
    out.push_str("...");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_normalization_strips_numbers_and_ids() {
        let first = normalize_message(
            "Failed play a1b2c3d4e5f60718 for movie-603 after 4210ms (status 503)",
        );
        let second = normalize_message(
            "Failed play 9988776655443322 for movie-999 after 120ms (status 502)",
        );
        assert_eq!(first, second);
        assert!(!first.contains("603"));
        assert!(!first.contains("4210"));
    }

    #[test]
    fn notify_thresholds_trigger_on_new_ten_and_hundred() {
        assert!(should_notify("open", None, 0, 1));
        assert!(!should_notify("done", None, 0, 1));
        assert!(!should_notify("open", Some(100), 1, 1));
        assert!(!should_notify("open", Some(100), 1, 9));
        assert!(should_notify("open", Some(100), 1, 10));
        assert!(!should_notify("open", Some(200), 10, 99));
        assert!(should_notify("open", Some(200), 10, 100));
    }

    #[test]
    fn plain_line_never_exceeds_160_chars() {
        let trouble = TroubleRecord {
            id: 12,
            kind: "error".to_owned(),
            status: "open".to_owned(),
            build: "ab12cd".to_owned(),
            message: "very long error message ".repeat(20),
            stack: None,
            screen: Some("player".to_owned()),
            words: None,
            first_at: 1,
            last_at: 2,
            count: 42,
            told_at: None,
            told_count: 0,
            done_at: None,
            done_note: None,
            household: Some("home".to_owned()),
            device_id: Some("1a2b3c4d".to_owned()),
            devices: vec![TroubleDevice {
                household: "home".to_owned(),
                device_id: "1a2b3c4d".to_owned(),
                device_name: "TV in the living room".to_owned(),
                profile_id: Some("home".to_owned()),
                profile_name: Some("Viewer".to_owned()),
                ..TroubleDevice::default()
            }],
            play_summary: None,
            trail: TroubleTrail::default(),
        };
        let line = format_plain_line(&trouble);
        assert!(line.chars().count() <= LINE_CHARS_MAX, "{line}");
        assert!(line.contains("TV in the living room"));
        assert!(line.ends_with("(42x)"));
    }

    #[test]
    fn plain_line_strips_terminal_controls_bidi_and_zero_width() {
        let trouble = TroubleRecord {
            id: 1,
            kind: "press".to_owned(),
            status: "open".to_owned(),
            build: "b1".to_owned(),
            message: "press".to_owned(),
            stack: None,
            screen: Some("home\x1b[31m\u{202e}".to_owned()),
            words: Some("bad\x1b]2;spoof\x07\u{2028}\u{200b}".to_owned()),
            first_at: 1,
            last_at: 2,
            count: 1,
            told_at: None,
            told_count: 0,
            done_at: None,
            done_note: None,
            household: Some("home".to_owned()),
            device_id: Some("d1".to_owned()),
            devices: vec![TroubleDevice {
                household: "home".to_owned(),
                device_id: "d1".to_owned(),
                device_name: "TV\u{009b}31m".to_owned(),
                profile_id: Some("home".to_owned()),
                profile_name: Some("Alice\x1b[31m\u{202e}\u{200d}".to_owned()),
                ..TroubleDevice::default()
            }],
            play_summary: None,
            trail: TroubleTrail::default(),
        };
        let line = format_plain_line(&trouble);
        for bad in [
            '\x1b', '\x07', '\u{009b}', '\u{2028}', '\u{202e}', '\u{200b}', '\u{200d}',
        ] {
            assert!(
                !line.contains(bad),
                "leaked U+{:04X} in {line:?}",
                u32::from(bad)
            );
        }
    }
}
