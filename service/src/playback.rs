//! Playing titles: asking AIOStreams for versions only when asked, ranking them for a profile,
//! serving external subtitles without exposing upstream tokens, and reporting playback back so
//! AIOStreams keeps owning the watch history.
//!
//! Stream address choice:
//! - Video plays directly from AIOStreams' `MediaSource.Path` whenever it is a safe public HTTP(S)
//!   address without embedded credentials, required headers, or our upstream token. AIOStreams'
//!   own proxy and playback links carry encrypted blobs rather than a login, and letting the
//!   player stream directly keeps 4K video bandwidth and HTTP Range seeking out of Couch.
//! - External subtitles always go through Couch (`/api/subtitles/{id}`), because AIOStreams'
//!   `DeliveryUrl` is relative to `COUCH_AIO_URL` (unreachable from apps) and carries `ApiKey`.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::{
        Arc, Condvar, Mutex, OnceLock, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::json;
use subtitle_timing::{AlignConfig, AlignError, AlignStatus, Ruler, apply_fit};

use crate::{
    aio::{Profile, StreamProbe, is_notice_length},
    alike::{Release, SAME_NAME},
    config::Config,
    diary::{Diary, KnownPlay, OutwardKind, PlayFileMeta},
    direct_words::WordsOf,
    error::{PageError, PageResult, SourceError, StoreResult},
    fetch::{
        Fetcher, Limits, RANGE_BYTES_MAX, RANGE_TIMEOUT, RangeReader, TestMediaRoutes, encoded,
        is_home_url, is_safe_stream_url, locked, url_host,
    },
    gate::Limiter,
    keep::{Keep, random_id},
    library::DAY_MS,
    live::is_channel_id,
    live_lines::{self, LiveLine, LiveLines},
    log::note,
    refresh::Refresher,
    scenes::{SceneFile, Scenes, may_have_index},
    settings::{ORIGINAL, Settings, TitleChoice},
    store::{FitOutcome, LookAheadOutcome, Store, now_ms},
    subcheck::{check_vtt, extract_vtt_cues, is_message_only, number_in_message, rewrite_vtt_cues},
    taste::{Seen, Started, Watch},
    title::{Kind, Show, Title, TitleId, imdb_item_id, is_item_id, is_language},
    tmdb::{ENGLISH, Language},
    turns::{Pace, Turns},
};

const JSON_BYTES_MAX: u64 = 16 * 1024 * 1024;
const SUBTITLE_BYTES_MAX: u64 = 4 * 1024 * 1024;
const SUBTITLE_CACHE_BYTES_MAX: usize = 512 * 1024;
const SUBTITLE_SLOWDOWN_DEFAULT: Duration = Duration::from_secs(30);
const SUBTITLE_RETRY_FALLBACK: Duration = Duration::from_secs(5);
const RULER_WAIT: Duration = Duration::from_secs(8);
const RULER_READS_AT_ONCE: usize = 4;
const FITS_AT_ONCE: usize = 2;
const RULER_MEMORY_CAP: usize = 2 * 1024 * 1024;
const RULER_ENTRIES_MAX: usize = 24;
const RULER_FAIL_TTL: Duration = Duration::from_mins(30);
const MIN_CUES_TO_ALIGN: usize = 20;
const MAX_AUTO_SUB_TRIES: usize = 4;
/// Through a stream proxy the first answer usually takes one or two seconds, sometimes six.
const STREAM_PROBE_TIMEOUT: Duration = Duration::from_secs(8);
const STREAM_REPROBE_EVERY: Duration = Duration::from_secs(60);
/// How long somebody waits for the first list of a title. `turns` says why that takes more than one question.
const SEARCH_PATIENCE: Duration = Duration::from_secs(135);
/// An empty list that took this long ran out of time. A faster one really is empty, unless it fills on a second look.
const SEARCH_RAN_OUT_AFTER: Duration = Duration::from_secs(5);
const BROKEN_FILES_TRY_MAX: usize = 4;
const INSTANT_DOWNLOADING_TRY_MAX: usize = 3;
/// Minimum wait between `/next` calls for the same play.
const NEXT_COOLDOWN_MS: i64 = 2_000;
/// How long a `Film` verdict from `/next` stays valid for `/choose` and `/reject`.
const NEXT_FRESH_MS: i64 = 10 * 60_000;
/// Maximum ready candidates `/next` checks in one call when earlier ones are downloading or broken.
const NEXT_TRY_MAX: usize = 3;
/// Total time budget for one `/next` call.
const NEXT_DEADLINE: Duration = Duration::from_secs(20);
/// How long `POST /api/play/{id}` waits before handing back `searching` for polling.
const PLAY_WAIT: Duration = Duration::from_millis(800);
/// How long a finished search can be reused for the same title and household.
const CACHE_TTL: Duration = Duration::from_secs(180);
const CACHE_TTL_MS: i64 = 180_000;
/// 1.5 Mbit/s average = 1,500 bits/ms (`bytes * 8 >= 1_500 * duration_ms`).
const KEEP_MIN_BITS_PER_MS: u128 = 1_500;
/// Maximum offline watch places accepted in one `POST /api/places` call.
pub const PLACES_MAX: usize = 50;
/// Offline watch places older than 60 days are ignored.
const PLACES_MAX_AGE_MS: i64 = 60 * DAY_MS;
/// Wall-clock limit for one `POST /api/places` call so it finishes cleanly below `ANSWER_TIME`.
const PLACES_DEADLINE: Duration = Duration::from_secs(30);
/// How long an active play session stays addressable for choose/reject/report/subtitles.
const SESSION_TTL: Duration = Duration::from_hours(6);
/// More films than this are never on at the same time.
const ADOPTED_MAX: usize = 100;
/// Somebody still watches a session that reported this recently: it goes last when there is no room.
const SESSION_ACTIVE_WINDOW: Duration = Duration::from_mins(10);
/// Stuck in-flight searches older than this are pruned so a household cannot stay wedged.
const SEARCH_STALE: Duration = Duration::from_secs(200);
const SESSIONS_PER_HOUSEHOLD_MAX: usize = 32;
/// Live background search threads allowed at once per household (cancelled threads count until done).
const SEARCHES_PER_HOUSEHOLD_MAX: usize = 5;
const REFRESH_PER_MINUTE: u32 = 6;
/// Every start, other file and look at a download costs one. Four people who each try a few films in the same minute
/// need some 30, and waiting for a download takes 6.
const CHOOSE_PER_MINUTE: u32 = 60;
const SOURCES_MAX: usize = 80;
/// Subtitles inside one file. Real ones carry up to fifty.
const INSIDE_SUBTITLES_MAX: usize = 120;
/// Subtitles from outside, of which a well-known film has over three hundred. Every language keeps the ones that look most
/// like the file, and has its best ones in before any other language gets more: whatever people read is always among them.
const OUTSIDE_PER_LANGUAGE_MAX: usize = 8;
const OUTSIDE_SUBTITLES_MAX: usize = 200;
const PARTS_MAX: usize = 20;
const ADDON_CHARS_MAX: usize = 40;
const CAN_PLAY_LIST_MAX: usize = 24;
const CAN_PLAY_NAME_MAX: usize = 20;
const CAN_PLAY_HEIGHT_MAX: u32 = 8640;
const CAN_PLAY_TRACKS_MAX: usize = 1000;
const SEASON_EPISODE_MAX: u32 = 9999;
const WATCHED_EPISODES_MAX: usize = 3000;
const WATCHED_AIO_CALLS_MAX: usize = 100;
const WATCHED_AT_MAX: f64 = 0.95;
/// 100-nanosecond ticks per millisecond, as Jellyfin and AIOStreams use.
const TICKS_PER_MS: u64 = 10_000;
/// 240 hours in milliseconds: safely inside i64 once multiplied by `TICKS_PER_MS`.
const POSITION_MS_MAX: u64 = 240 * 3_600_000;
/// Rate limit for `COUCH_STREAM_HOSTS` refusal summaries: at most one log line per household per hour.
const STREAM_HOST_LOG_EVERY_MS: i64 = 3_600_000;
/// More lines than any channel has.
const LIVE_TRIED_MAX: usize = 100;

/// What this device can play directly. Omitted fields (or absent `can_play`) mean no limit.
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanPlay {
    pub containers: Option<Vec<String>>,
    pub video: Option<Vec<String>>,
    pub audio: Option<Vec<String>>,
    pub inside_subtitles: Option<Vec<String>>,
    pub hdr: Option<bool>,
    pub height: Option<u32>,
    /// The most tracks a file may have: picture, sound and subtitles together. Samsung TVs before 2022 stop at 32.
    pub tracks: Option<usize>,
}

impl CanPlay {
    pub fn is_valid(&self) -> bool {
        let valid_list = |list: &Option<Vec<String>>| {
            list.as_ref().is_none_or(|items| {
                items.len() <= CAN_PLAY_LIST_MAX && items.iter().all(|name| is_format_name(name))
            })
        };
        let height_ok = self
            .height
            .is_none_or(|pixels| (1..=CAN_PLAY_HEIGHT_MAX).contains(&pixels));
        let tracks_ok = self
            .tracks
            .is_none_or(|most| (1..=CAN_PLAY_TRACKS_MAX).contains(&most));
        valid_list(&self.containers)
            && valid_list(&self.video)
            && valid_list(&self.audio)
            && valid_list(&self.inside_subtitles)
            && height_ok
            && tracks_ok
    }

    fn normalized(self) -> Self {
        Self {
            containers: self.containers.map(|list| {
                list.into_iter()
                    .filter_map(|name| normalize_container(&name))
                    .collect()
            }),
            video: self.video.map(|list| {
                list.into_iter()
                    .filter_map(|name| normalize_video_codec(&name))
                    .collect()
            }),
            audio: self.audio.map(|list| {
                list.into_iter()
                    .filter_map(|name| normalize_audio_codec(&name))
                    .collect()
            }),
            inside_subtitles: self.inside_subtitles.map(|list| {
                list.into_iter()
                    .filter_map(|name| normalize_inside_sub_codec(&name).map(str::to_owned))
                    .collect()
            }),
            hdr: self.hdr,
            height: self.height,
            tracks: self.tracks,
        }
    }
}

fn is_format_name(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.is_empty() || bytes.len() > CAN_PLAY_NAME_MAX {
        return false;
    }
    let first_ok = bytes.first().is_some_and(u8::is_ascii_lowercase);
    let last_ok = bytes
        .last()
        .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
    let chars_ok = bytes.iter().all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(*byte, b'-' | b'_')
    });
    first_ok && last_ok && chars_ok && !text.contains("--") && !text.contains("__")
}

/// Where on the home or list screen the viewer started playback from.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlayFrom {
    pub row: String,
    pub at: u32,
}

/// Body of `POST /api/play/{id}`. Every field is optional for movies; series need `season` and `episode`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlayRequest {
    pub season: Option<u32>,
    pub episode: Option<u32>,
    #[serde(default)]
    pub early: bool,
    #[serde(default)]
    pub refresh: bool,
    pub can_play: Option<CanPlay>,
    pub from: Option<PlayFrom>,
    #[serde(default)]
    pub keep: bool,
    pub file: Option<String>,
    #[serde(default)]
    pub kept: bool,
}

/// Body of `POST /api/places`: offline watch places checked one by one.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlacesRequest {
    pub places: Vec<serde_json::Value>,
}

/// Answer of `POST /api/places`.
#[derive(Debug, Serialize)]
pub struct PlacesAnswer {
    pub taken: usize,
    pub older: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaceEntry {
    id: String,
    season: Option<u32>,
    episode: Option<u32>,
    position_ms: u64,
    duration_ms: u64,
    at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EpisodeRef {
    pub season: u32,
    pub episode: u32,
}

/// Body of `PUT /api/watched/{id}` and the `before` undo body in its answer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchedRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watched: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub up_to: Option<EpisodeRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episodes: Option<Vec<[u32; 2]>>,
}

#[derive(Debug, Serialize)]
pub struct WatchedAnswer {
    pub id: TitleId,
    pub is_watched: bool,
    pub before: WatchedRequest,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChooseRequest {
    pub file: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RejectRequest {
    pub file: Option<String>,
    /// Leaves the file out of this play only: a slow start or a broken connection says nothing about it.
    #[serde(default)]
    pub once: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NextRequest {
    pub file: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LivePlayRequest {
    #[serde(default)]
    pub source: usize,
    /// The lines that gave nothing since the channel was opened, oldest first.
    #[serde(default)]
    pub tried: Vec<LiveLine>,
    /// The last of `tried` had no picture at all.
    #[serde(default)]
    pub is_empty: bool,
}

#[derive(Debug, Serialize)]
pub struct LivePlayAnswer {
    pub id: String,
    pub name: String,
    pub stream: String,
    pub source: usize,
    pub sources: usize,
    /// Which of the ways to this source.
    pub way: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReportEvent {
    Start,
    Progress,
    Pause,
    Stop,
    Failed,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlayReport {
    pub event: ReportEvent,
    #[serde(default)]
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    pub is_paused: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Quality {
    #[serde(rename = "4k")]
    Uhd4k,
    #[serde(rename = "full_hd")]
    FullHd,
    #[serde(rename = "hd")]
    Hd720,
    #[serde(rename = "sd")]
    SdLow,
}

impl Quality {
    const ALL: [Self; 4] = [Self::Uhd4k, Self::FullHd, Self::Hd720, Self::SdLow];

    fn as_str(self) -> &'static str {
        match self {
            Self::Uhd4k => "4k",
            Self::FullHd => "full_hd",
            Self::Hd720 => "hd",
            Self::SdLow => "sd",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PartKind {
    Intro,
    Recap,
    Credits,
    Preview,
    Ads,
}

impl PartKind {
    const ALL: [Self; 5] = [
        Self::Intro,
        Self::Recap,
        Self::Credits,
        Self::Preview,
        Self::Ads,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Intro => "intro",
            Self::Recap => "recap",
            Self::Credits => "credits",
            Self::Preview => "preview",
            Self::Ads => "ads",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VideoPart {
    pub kind: PartKind,
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SubtitleOrigin {
    /// Inside the video file itself.
    Embedded,
    /// External subtitle attached to this exact release.
    Matched,
    /// External subtitle from a subtitle add-on; may need lining up.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AudioTrack {
    /// Stream index across all streams in the file.
    pub index: u32,
    /// 0-based position among audio tracks inside the file.
    pub track: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    pub is_default: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channels: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SubtitleTrack {
    pub id: String,
    pub origin: SubtitleOrigin,
    /// Stream index across all streams in the file (embedded only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
    /// 0-based position among subtitle tracks inside the file (embedded only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub is_forced: bool,
    pub is_sdh: bool,
    /// True for embedded tracks and for outside tracks known to fit or moved in time.
    pub is_synced: bool,
}

/// An outside subtitle as the app gets it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleWords {
    pub vtt: Vec<u8>,
    /// Held against the file itself and found right, or moved until it was. What could not be held
    /// against anything may run ahead or behind.
    pub is_in_time: bool,
}

impl SubtitleWords {
    const fn in_time(vtt: Vec<u8>) -> Self {
        Self {
            vtt,
            is_in_time: true,
        }
    }

    const fn unchecked(vtt: Vec<u8>) -> Self {
        Self {
            vtt,
            is_in_time: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SubtitleGroup {
    pub language: String,
    pub tracks: Vec<SubtitleTrack>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileCard {
    pub id: String,
    pub is_hdr: bool,
    pub is_instant: bool,
    pub audio: Vec<String>,
    /// Only subtitles inside this file. Absent when the file's inside has never been read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitles: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release: Option<&'static str>,
    /// Refused in this play. One that was refused in an earlier play only stands further back.
    pub is_rejected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QualityGroup {
    pub quality: Quality,
    pub files: Vec<FileCard>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailReason {
    NoStreams,
    NotPlayable,
    NotReady,
}

#[derive(Debug, Serialize)]
pub struct ReadyAnswer {
    pub id: String,
    pub title: TitleId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<u32>,
    pub watched_before: bool,
    /// Where this person was in exactly this film or episode, as a part of its real length. Absent: at the beginning.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place_at: Option<f64>,
    /// How long the title should be, so the app knows a notice video when it gets one.
    pub expected_ms: Option<u64>,
    pub parts: Vec<VideoPart>,
    pub chosen: Option<String>,
    /// How big the chosen file is, so an app knows how much of it fits in its memory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chosen_bytes: Option<u64>,
    pub stream: Option<String>,
    /// Where the small pictures for skipping are (`/img/{key}/scene/{play}/{file}/`), when there can be any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scenes: Option<String>,
    pub audio: Vec<AudioTrack>,
    pub default_audio: Option<u32>,
    pub subtitles: Vec<SubtitleGroup>,
    /// The subtitles inside the chosen file that this device cannot show, by their 0-based position among them.
    /// A player finds them by itself and would offer them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hidden_inside: Vec<u32>,
    pub default_subtitle: Option<String>,
    pub groups: Vec<QualityGroup>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PlayAnswer {
    Searching {
        id: String,
    },
    Fetching {
        id: String,
        since: i64,
        /// A version that is ready after all, for who does not want to wait. It never starts by itself: somebody refused it
        /// or the player gave up on it in this play.
        #[serde(skip_serializing_if = "Option::is_none")]
        instead: Option<String>,
    },
    Cancelled {
        id: String,
    },
    Failed {
        id: String,
        reason: FailReason,
    },
    Ready(Box<ReadyAnswer>),
}

/// Answer of `POST /api/play/{id}/next`: a ready answer shaped for the prepared file, or `none`.
#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum NextAnswer {
    Ready(Box<ReadyAnswer>),
    None { id: String },
}

/// What the app receives from `start_play`: `is_searching` selects HTTP 202 vs 200.
pub struct StartedPlay {
    pub is_searching: bool,
    pub answer: PlayAnswer,
}

/// Result of one background look-ahead attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AheadOutcome {
    Finished(LookAheadOutcome),
    Busy,
    Cancelled,
    Shared,
    Refused,
    Skipped,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SearchFail {
    NoStreams,
    NotInTime,
    Refused,
    Cancelled,
}

// Subtitle timing ruler coordination & CPU fit gate ---------------------------

enum RulerEntry {
    Loading {
        started: Instant,
    },
    Ready {
        ruler: Arc<Ruler>,
        status: &'static str,
        bytes_read: u64,
        read_ms: u64,
        reported: bool,
        at: Instant,
    },
    Unavailable {
        status: &'static str,
        bytes_read: u64,
        read_ms: u64,
        reported: bool,
        at: Instant,
    },
}

struct RulerLoaded {
    ruler: Option<Arc<Ruler>>,
    status: &'static str,
    bytes_read: u64,
    read_ms: u64,
}

struct RulerState {
    entries: HashMap<String, RulerEntry>,
    loading: usize,
    fitting: usize,
    wait_limit: Duration,
    read_timeout: Duration,
    test_routes: Option<TestMediaRoutes>,
}

impl Default for RulerState {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            loading: 0,
            fitting: 0,
            wait_limit: RULER_WAIT,
            read_timeout: RANGE_TIMEOUT,
            test_routes: None,
        }
    }
}

struct RulerCoordinator {
    state: Mutex<RulerState>,
    changed: Condvar,
}

impl Default for RulerCoordinator {
    fn default() -> Self {
        Self {
            state: Mutex::new(RulerState::default()),
            changed: Condvar::new(),
        }
    }
}

struct RulerLoadGuard {
    coordinator: Arc<RulerCoordinator>,
    file_key: String,
    settled: bool,
}

impl Drop for RulerLoadGuard {
    fn drop(&mut self) {
        let mut state = locked(&self.coordinator.state);
        state.loading = state.loading.saturating_sub(1);
        if !self.settled {
            state.entries.remove(&self.file_key);
        }
        drop(state);
        self.coordinator.changed.notify_all();
    }
}

struct FitSlot<'coord> {
    coordinator: &'coord RulerCoordinator,
}

impl Drop for FitSlot<'_> {
    fn drop(&mut self) {
        let mut state = locked(&self.coordinator.state);
        state.fitting = state.fitting.saturating_sub(1);
        drop(state);
        self.coordinator.changed.notify_all();
    }
}

impl RulerCoordinator {
    fn start_if_needed(
        self: &Arc<Self>,
        refresher: &Arc<Refresher>,
        file_key: &str,
        stream_url: &str,
        forbidden: Vec<String>,
        stream_hosts: &[String],
    ) {
        let now = Instant::now();
        {
            let mut state = locked(&self.state);
            prune_ruler_entries(&mut state, now);
            match state.entries.get(file_key) {
                Some(RulerEntry::Loading { .. } | RulerEntry::Ready { .. }) => return,
                Some(RulerEntry::Unavailable { at, .. })
                    if now.saturating_duration_since(*at) < RULER_FAIL_TTL =>
                {
                    return;
                }
                _ => {}
            }
        }
        if let Ok(Some(cached)) = refresher.library.store.subtitle_ruler(file_key, now_ms()) {
            let mut state = locked(&self.state);
            let inserted_at = Instant::now();
            prune_ruler_entries(&mut state, inserted_at);
            state.entries.insert(
                file_key.to_owned(),
                RulerEntry::Ready {
                    ruler: Arc::new(cached),
                    status: "cached",
                    bytes_read: 0,
                    read_ms: 0,
                    reported: false,
                    at: inserted_at,
                },
            );
            drop(state);
            self.changed.notify_all();
            return;
        }
        let (test_routes, read_timeout) = {
            let mut state = locked(&self.state);
            match state.entries.get(file_key) {
                Some(RulerEntry::Loading { .. } | RulerEntry::Ready { .. }) => return,
                Some(RulerEntry::Unavailable { at, .. })
                    if Instant::now().saturating_duration_since(*at) < RULER_FAIL_TTL =>
                {
                    return;
                }
                _ => {}
            }
            if state.loading >= RULER_READS_AT_ONCE {
                return;
            }
            let started_at = Instant::now();
            prune_ruler_entries(&mut state, started_at);
            state.loading += 1;
            state.entries.insert(
                file_key.to_owned(),
                RulerEntry::Loading {
                    started: started_at,
                },
            );
            (state.test_routes.clone(), state.read_timeout)
        };

        let coordinator = Arc::clone(self);
        let refresher = Arc::clone(refresher);
        let owned_key = file_key.to_owned();
        let owned_url = stream_url.to_owned();
        let owned_hosts = stream_hosts.to_vec();
        let spawned = std::thread::Builder::new()
            .name("couch-ruler".to_owned())
            .spawn(move || {
                let mut guard = RulerLoadGuard {
                    coordinator: Arc::clone(&coordinator),
                    file_key: owned_key.clone(),
                    settled: false,
                };
                let reader = RangeReader::with_test_routes(
                    owned_url,
                    forbidden,
                    &owned_hosts,
                    RANGE_BYTES_MAX,
                    read_timeout,
                    test_routes,
                );
                let config = AlignConfig {
                    max_bytes: RANGE_BYTES_MAX,
                    timeout: read_timeout,
                    max_concurrency: 1,
                    max_ruler_bytes: RULER_MEMORY_CAP,
                    index_only: true,
                    ..AlignConfig::default()
                };
                let started = Instant::now();
                let outcome = Ruler::read(&reader, &config);
                let read_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                let bytes_read = reader.bytes_read();

                let entry = match outcome {
                    Ok(ruler) => {
                        drop(
                            refresher
                                .library
                                .store
                                .save_subtitle_ruler(&owned_key, &ruler),
                        );
                        RulerEntry::Ready {
                            ruler: Arc::new(ruler),
                            status: "read",
                            bytes_read,
                            read_ms,
                            reported: false,
                            at: Instant::now(),
                        }
                    }
                    Err(error) => {
                        let status = match error {
                            AlignError::NoIndex(_)
                            | AlignError::NoUsableSubtitleTrack(_)
                            | AlignError::UnsupportedContainer(_) => "no_index",
                            AlignError::Timeout => "timeout",
                            _ => "failed",
                        };
                        RulerEntry::Unavailable {
                            status,
                            bytes_read,
                            read_ms,
                            reported: false,
                            at: Instant::now(),
                        }
                    }
                };
                let mut state = locked(&coordinator.state);
                prune_ruler_entries(&mut state, Instant::now());
                state.entries.insert(owned_key, entry);
                guard.settled = true;
            });
        if spawned.is_err() {
            let mut state = locked(&self.state);
            state.loading = state.loading.saturating_sub(1);
            state.entries.remove(file_key);
            drop(state);
            self.changed.notify_all();
        }
    }

    fn wait_for_ruler(&self, file_key: &str, store: &Store) -> RulerLoaded {
        let wait_limit = locked(&self.state).wait_limit;
        let started = Instant::now();
        let deadline = started + wait_limit;
        let mut state = locked(&self.state);
        loop {
            match state.entries.get_mut(file_key) {
                Some(RulerEntry::Ready {
                    ruler,
                    status,
                    bytes_read,
                    read_ms,
                    reported,
                    ..
                }) => {
                    let (report_status, report_bytes, report_ms) = if *reported {
                        ("cached", 0, 0)
                    } else {
                        *reported = true;
                        (*status, *bytes_read, *read_ms)
                    };
                    return RulerLoaded {
                        ruler: Some(Arc::clone(ruler)),
                        status: report_status,
                        bytes_read: report_bytes,
                        read_ms: report_ms,
                    };
                }
                Some(RulerEntry::Unavailable {
                    status,
                    bytes_read,
                    read_ms,
                    reported,
                    ..
                }) => {
                    let (report_bytes, report_ms) = if *reported {
                        (0, 0)
                    } else {
                        *reported = true;
                        (*bytes_read, *read_ms)
                    };
                    return RulerLoaded {
                        ruler: None,
                        status,
                        bytes_read: report_bytes,
                        read_ms: report_ms,
                    };
                }
                Some(RulerEntry::Loading { .. }) => {
                    let now = Instant::now();
                    if now >= deadline {
                        let waited =
                            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                        return RulerLoaded {
                            ruler: None,
                            status: "timeout",
                            bytes_read: 0,
                            read_ms: waited,
                        };
                    }
                    state = self
                        .changed
                        .wait_timeout(state, deadline - now)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
                None => break,
            }
        }
        drop(state);
        if let Ok(Some(cached)) = store.subtitle_ruler(file_key, now_ms()) {
            let ruler = Arc::new(cached);
            let mut state = locked(&self.state);
            let inserted_at = Instant::now();
            prune_ruler_entries(&mut state, inserted_at);
            state.entries.insert(
                file_key.to_owned(),
                RulerEntry::Ready {
                    ruler: Arc::clone(&ruler),
                    status: "cached",
                    bytes_read: 0,
                    read_ms: 0,
                    reported: true,
                    at: inserted_at,
                },
            );
            drop(state);
            return RulerLoaded {
                ruler: Some(ruler),
                status: "cached",
                bytes_read: 0,
                read_ms: 0,
            };
        }
        RulerLoaded {
            ruler: None,
            status: "none",
            bytes_read: 0,
            read_ms: 0,
        }
    }

    fn acquire_fit_slot(&self, until: Instant) -> Option<FitSlot<'_>> {
        let mut state = locked(&self.state);
        loop {
            if state.fitting < FITS_AT_ONCE {
                state.fitting += 1;
                return Some(FitSlot { coordinator: self });
            }
            let now = Instant::now();
            if now >= until {
                return None;
            }
            state = self
                .changed
                .wait_timeout(state, until - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

fn prune_ruler_entries(state: &mut RulerState, now: Instant) {
    state.entries.retain(|_, entry| match entry {
        RulerEntry::Loading { started } => {
            now.saturating_duration_since(*started) < Duration::from_secs(60)
        }
        RulerEntry::Ready { at, .. } => now.saturating_duration_since(*at) < SESSION_TTL,
        RulerEntry::Unavailable { at, .. } => now.saturating_duration_since(*at) < RULER_FAIL_TTL,
    });
    while state.entries.len() >= RULER_ENTRIES_MAX {
        let oldest = state
            .entries
            .iter()
            .filter_map(|(key, entry)| match entry {
                RulerEntry::Ready { at, .. } | RulerEntry::Unavailable { at, .. } => {
                    Some((key.clone(), *at))
                }
                RulerEntry::Loading { .. } => None,
            })
            .min_by_key(|(_, at)| *at)
            .map(|(key, _)| key);
        let Some(oldest) = oldest else {
            break;
        };
        state.entries.remove(&oldest);
    }
}

// Internal session state ------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct PlayTarget {
    title_id: TitleId,
    season: Option<u32>,
    episode: Option<u32>,
}

#[derive(Debug, Clone)]
struct InternalAudio {
    index: u32,
    track: u32,
    language: Option<String>,
    codec: Option<String>,
    is_default: bool,
    channels: Option<u32>,
}

impl InternalAudio {
    fn to_public(&self) -> AudioTrack {
        AudioTrack {
            index: self.index,
            track: self.track,
            language: self.language.clone(),
            is_default: self.is_default,
            channels: self.channels,
        }
    }
}

#[derive(Debug, Clone)]
struct InternalSub {
    id: String,
    /// Stable per-file key used to remember bad outside subtitles across sessions.
    bad_sub_key: Option<String>,
    language: Option<String>,
    origin: SubtitleOrigin,
    /// Embedded stream index in the video file.
    embedded_index: Option<u32>,
    /// 0-based position among subtitle tracks inside the file.
    embedded_track: Option<u32>,
    /// Normalized embedded subtitle kind (`srt`, `ass`, `pgs`, `vobsub`, `dvbsub`, `vtt`), if known.
    inside_kind: Option<&'static str>,
    /// True when the embedded subtitle is text-based (or unknown placeholder).
    is_text: bool,
    /// Upstream URL index for `/Videos/{itemId}/{msid}/Subtitles/{url_index}/0/Stream.vtt`.
    url_index: Option<u32>,
    is_forced: bool,
    is_sdh: bool,
}

#[derive(Debug, Clone)]
struct InternalSource {
    opaque_id: String,
    /// Its release and its name: within one title that tells it from every other file, whoever asks for it.
    file_mark: String,
    reject_key: String,
    raw_msid: String,
    stream_url: String,
    container: Option<String>,
    video_codec: Option<String>,
    height: Option<u32>,
    duration_ms: Option<u64>,
    quality: Quality,
    is_hdr: bool,
    is_ten_bit: bool,
    is_instant: bool,
    /// True when the file's inside was read (probed/indexed or carries embedded subtitle tracks).
    inside_read: bool,
    /// How many tracks are in the file, as far as anybody looked.
    tracks_inside: usize,
    /// Languages guessed from the release name when audio tracks carry no language metadata.
    audio_hint_langs: Vec<String>,
    addon: Option<String>,
    release: Option<&'static str>,
    picture_tier: u8,
    bitrate: u64,
    size_bytes: Option<u64>,
    order: usize,
    audio_tracks: Vec<InternalAudio>,
    sub_tracks: Vec<InternalSub>,
    enriched: bool,
    /// `PlaySessionId` returned by AIOStreams when this source was enriched, if any.
    play_session_id: Option<String>,
}

#[derive(Debug, Clone)]
struct FetchingState {
    file_id: String,
    since_ms: i64,
    /// Downloads begun during this press, the one waited on among them.
    begun: Vec<String>,
    last_probe: Instant,
    /// True while a probe is in flight so concurrent polls never duplicate probes.
    probing: bool,
}

impl FetchingState {
    fn new(file_id: String, begun: Vec<String>, now: Instant) -> Self {
        Self {
            file_id,
            since_ms: now_ms(),
            begun,
            last_probe: now,
            probing: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
enum ProbeState {
    #[default]
    Unchecked,
    Ready,
    Fetching(Box<FetchingState>),
    AllBroken,
    Failed(FailReason),
}

/// Enriched copy of a file confirmed ready (`Film`) by `/next`, waiting to take over without
/// changing the live `sources` or `play_session_id` of the version currently playing.
#[derive(Debug, Clone)]
struct PreparedFile {
    source: InternalSource,
}

struct NextPrepared {
    file_id: String,
    source: InternalSource,
    checked_at_ms: i64,
    already_cached: bool,
}

#[derive(Debug, Clone)]
struct ReadyData {
    play_session_id: String,
    original_language: Option<String>,
    expected_duration_ms: Option<u64>,
    parts: Vec<VideoPart>,
    sources: Vec<InternalSource>,
    chosen_override: Option<String>,
    /// Files that answered a non-downloading `/static/` video during this play only (never saved as rejected).
    broken_for_play: HashSet<String>,
    /// Files that `/next` found still downloading or could not look into while it looks for another one.
    stalled_for_play: HashSet<String>,
    /// Files the player gave up on during this play without anything being wrong with them, in that order.
    given_up_on: Vec<String>,
    /// What somebody refused during this play (`reject_key`). It is kept in keep.db too.
    refused_here: HashSet<String>,
    /// The file that was refused or given up on last.
    let_go: Option<String>,
    probe_state: ProbeState,
    probed_at: Option<Instant>,
    finished_at: Instant,
    /// `store.clock_ms()` when this search finished, so tests can age the cache cleanly.
    finished_clock_ms: i64,
    /// Files confirmed ready (`Film`) by `/next`, keyed by `opaque_id`.
    prepared: HashMap<String, PreparedFile>,
    /// Clock timestamp (`store.clock_ms()`) when `/next` confirmed a file probed as `Film`.
    /// Cleared when `/check` or another probe finds something else.
    next_checked_ms: HashMap<String, i64>,
    /// Incremented whenever the active file or probe state changes so an in-flight `/next`
    /// never writes stale data over a newer play state.
    switch_gen: u64,
}

impl ReadyData {
    fn skipped_for_play(&self) -> HashSet<String> {
        let mut skipped = self.broken_for_play.clone();
        skipped.extend(self.stalled_for_play.iter().cloned());
        skipped.extend(self.given_up_on.iter().cloned());
        skipped
    }

    /// Picks the next ready (`is_instant`) file in the same preference order as `probe_ready_data`.
    fn next_ready_candidate(
        &self,
        ranked: &[EvaluatedSource<'_>],
        refused: &Refused,
    ) -> Option<String> {
        let skip = self.skipped_for_play();
        pick_next_candidate(ranked, refused, &skip, true)
            .or_else(|| self.second_try(ranked, refused))
    }

    fn is_next_fresh(&self, file_id: &str, clock_now: i64) -> bool {
        self.next_checked_ms.get(file_id).is_some_and(|checked_at| {
            let age = clock_now.saturating_sub(*checked_at);
            (0..NEXT_FRESH_MS).contains(&age)
        })
    }

    fn clear_next_mark(&mut self, file_id: &str) {
        self.prepared.remove(file_id);
        self.next_checked_ms.remove(file_id);
    }

    fn sync_active_play_session_id(&mut self, file_id: &str) {
        if let Some(session_id) = self
            .sources
            .iter()
            .find(|source| source.opaque_id == file_id)
            .and_then(|source| source.play_session_id.as_ref())
            .filter(|session_id| !session_id.is_empty())
        {
            self.play_session_id.clone_from(session_id);
        }
    }

    /// A version that is ready and that the player gave up on once in this play: its line broke or it stood still. That
    /// was about that moment, so it gets a second try before anything is downloaded. The one that just failed waits for
    /// another turn.
    fn second_try(&self, ranked: &[EvaluatedSource<'_>], refused: &Refused) -> Option<String> {
        self.given_up_on
            .iter()
            .filter(|file_id| {
                self.let_go.as_ref() != Some(*file_id)
                    && !self.broken_for_play.contains(*file_id)
                    && !self.stalled_for_play.contains(*file_id)
                    && self
                        .given_up_on
                        .iter()
                        .filter(|other| other == file_id)
                        .count()
                        == 1
            })
            .find(|file_id| {
                ranked.iter().any(|item| {
                    item.source.opaque_id == **file_id
                        && item.source.is_instant
                        && !refused.is_here(&item.source.reject_key)
                })
            })
            .cloned()
    }
}

/// The versions somebody said no to. In this play they stay away. From an earlier play they only stand at the back: after
/// every ready version that nobody refused, the one refused longest ago first, and always before a download.
#[derive(Debug, Clone, Default)]
struct Refused {
    here: HashSet<String>,
    kept: HashMap<String, i64>,
}

impl Refused {
    fn is_here(&self, reject_key: &str) -> bool {
        self.here.contains(reject_key)
    }

    /// When it was refused in an earlier play. 0 for a version nobody refused, so that those come first.
    fn at(&self, reject_key: &str) -> i64 {
        self.kept.get(reject_key).map_or(0, |at| (*at).max(1))
    }
}

/// Local-file playback opened with `"kept": true`: no upstream search or stream version.
#[derive(Debug, Clone)]
struct KeptData {
    expected_duration_ms: Option<u64>,
    parts: Vec<VideoPart>,
}

#[derive(Debug, Clone)]
enum PlayStage {
    Searching,
    Cancelled,
    Failed(FailReason),
    Ready(Box<ReadyData>),
    Kept(KeptData),
}

/// A film that goes on although this process never started it.
#[derive(Clone)]
struct AdoptedPlay {
    household: String,
    profile_id: String,
    title_id: TitleId,
    aio_item_id: String,
    expected_duration_ms: Option<u64>,
    last_active_at: Instant,
    last_reported_ms: Option<i64>,
}

/// What it takes to tell AIOStreams how far somebody is.
struct Reported {
    title_id: TitleId,
    aio_item_id: String,
    raw_msid: Option<String>,
    play_session_id: Option<String>,
    is_notice: bool,
    expected_duration_ms: Option<u64>,
}

struct PlaySession {
    play_id: String,
    household: String,
    profile_id: String,
    target: PlayTarget,
    /// The number under which versions, subtitles and parts are asked for.
    aio_item_id: String,
    /// The number under which AIOStreams keeps the place. It stays the one it has always been, whatever is asked by.
    place_item_id: String,
    can_play: Option<CanPlay>,
    is_early: bool,
    is_ahead: bool,
    is_keep: bool,
    keep_file: Option<String>,
    created_at: Instant,
    last_active_at: Instant,
    last_reported_at: Option<Instant>,
    last_reported_ms: Option<i64>,
    cancel: Arc<AtomicBool>,
    stage: PlayStage,
    /// True while a `/next` preparation call is in flight for this play.
    next_in_flight: bool,
    /// `store.clock_ms()` when `/next` was last admitted for this play.
    last_next_ms: Option<i64>,
}

#[derive(Clone)]
struct StoredSubtitle {
    play_id: String,
    household: String,
    profile: Profile,
    aio_item_id: String,
    raw_msid: String,
    file_key: String,
    stream_url: String,
    has_embedded_subs: bool,
    sub_key: String,
    language: Option<String>,
    is_forced: bool,
    duration_ms: Option<u64>,
    url_index: u32,
    play_session_id: String,
}

type AutoSubTryKey = (String, String, String);

#[derive(Default)]
struct PlayState {
    sessions: HashMap<String, PlaySession>,
    /// Films that were on already when this process began. Their place is kept, and nothing else is known of them.
    adopted: HashMap<String, AdoptedPlay>,
    subtitles: HashMap<String, StoredSubtitle>,
    /// Distinct outside subtitles tried per `(play_id, file_key, language)` so at most 4 are tried automatically.
    auto_sub_tries: HashMap<AutoSubTryKey, HashSet<String>>,
    /// Live background search threads per household; decremented only when a thread exits.
    running_by_household: HashMap<String, usize>,
    /// Last clock timestamp (ms) when a person started or finished a search in each household.
    last_person_search_ms: HashMap<String, i64>,
    /// Final outcome of an in-flight background look-ahead, collected by `run_ahead_lookup`.
    ahead_outcome: HashMap<String, AheadOutcome>,
}

struct ProbingResetGuard<'play> {
    playback: &'play Playback,
    play_id: String,
    active: bool,
}

impl Drop for ProbingResetGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            let mut state = locked(&self.playback.state);
            if let Some(session) = state.sessions.get_mut(&self.play_id)
                && let PlayStage::Ready(ready) = &mut session.stage
                && let ProbeState::Fetching(fetching) = &mut ready.probe_state
            {
                fetching.probing = false;
            }
        }
    }
}

struct NextInFlightGuard<'play> {
    playback: &'play Playback,
    play_id: String,
    active: bool,
}

impl Drop for NextInFlightGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            let mut state = locked(&self.playback.state);
            if let Some(session) = state.sessions.get_mut(&self.play_id) {
                session.next_in_flight = false;
            }
        }
    }
}

struct ThreadSlot {
    playback: Arc<Playback>,
    household: String,
    counted: bool,
}

impl Drop for ThreadSlot {
    fn drop(&mut self) {
        if !self.counted {
            return;
        }
        let mut state = locked(&self.playback.state);
        if let Some(count) = state.running_by_household.get_mut(&self.household) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                state.running_by_household.remove(&self.household);
            }
        }
    }
}

type FetcherMap = HashMap<String, Arc<Fetcher>>;

type HouseholdDiary = OnceLock<(Arc<Diary>, OutwardKind)>;
pub type SubtitleDiaryInfo = (String, Option<String>);

/// Separate upstream fetchers per household so one household's slow searches or pauses never stall another.
struct HouseholdFetchers {
    limits: Limits,
    by_household: Mutex<FetcherMap>,
    diary: HouseholdDiary,
}

impl HouseholdFetchers {
    fn new(limits: Limits) -> Self {
        Self {
            limits,
            by_household: Mutex::new(HashMap::new()),
            diary: OnceLock::new(),
        }
    }

    fn attach_diary(&self, diary: Arc<Diary>, kind: OutwardKind) {
        drop(self.diary.set((Arc::clone(&diary), kind)));
        for fetcher in locked(&self.by_household).values() {
            fetcher.attach_diary(Arc::clone(&diary), kind);
        }
    }

    fn for_household(&self, household: &str) -> Arc<Fetcher> {
        let mut map = locked(&self.by_household);
        if let Some(fetcher) = map.get(household) {
            return Arc::clone(fetcher);
        }
        let fetcher = Arc::new(Fetcher::new(self.limits));
        if let Some((diary, kind)) = self.diary.get() {
            fetcher.attach_diary(Arc::clone(diary), *kind);
        }
        map.insert(household.to_owned(), Arc::clone(&fetcher));
        fetcher
    }
}

#[derive(Clone, Copy)]
struct ProbeTiming {
    timeout: Duration,
    reprobe_every: Duration,
    search_patience: Duration,
    search_ran_out_after: Duration,
    places_deadline: Duration,
}

impl Default for ProbeTiming {
    fn default() -> Self {
        Self {
            timeout: STREAM_PROBE_TIMEOUT,
            reprobe_every: STREAM_REPROBE_EVERY,
            search_patience: SEARCH_PATIENCE,
            search_ran_out_after: SEARCH_RAN_OUT_AFTER,
            places_deadline: PLACES_DEADLINE,
        }
    }
}

pub struct Playback {
    refresher: Arc<Refresher>,
    /// Per-household fetchers for stream searches: longer timeout and never auto-retried.
    search_fetchers: HouseholdFetchers,
    /// Per-household fetchers for background look-ahead so it never contends with a person's search.
    ahead_fetchers: HouseholdFetchers,
    /// Per-household fetchers for quick operations: segments, playstate reports, favourites, resume clears.
    quick_fetchers: HouseholdFetchers,
    /// Per-household fetchers for Live TV probing, isolated from quick ops and circuit-breaker pauses.
    live_fetchers: HouseholdFetchers,
    /// Per-household fetchers for external subtitles so one household's rate limit never stalls another.
    subtitle_fetchers: HouseholdFetchers,
    diary: OnceLock<Arc<Diary>>,
    look_ahead_due_ms: i64,
    refresh_by_household: Limiter<String>,
    choose_by_household: Limiter<String>,
    rulers: Arc<RulerCoordinator>,
    probe_timing: Mutex<ProbeTiming>,
    /// For all households together, because they share one cloud.
    turns: Turns,
    state: Mutex<PlayState>,
    changed: Condvar,
    /// Short leaf lock per profile for local SQLite `WATCH` read-modify-write updates.
    watched_locks: Mutex<ProfileLocks>,
    /// Per-(profile, title) lock serializing AIOStreams watch writes for the same film.
    watched_title_locks: Mutex<TitleLocks>,
    /// Public host names allowed for handed-out film and channel stream addresses (`COUCH_STREAM_HOSTS`; empty = off).
    stream_hosts: Vec<String>,
    /// Per-household hourly counter for streams refused by `COUCH_STREAM_HOSTS`.
    blocked_streams: Mutex<HashMap<String, BlockedStreamHour>>,
    live_lines: LiveLines,
    /// Small pictures for skipping. `None` without `COUCH_SCENES_SOCKET`.
    scenes: Option<Arc<Scenes>>,
}

#[derive(Default)]
struct BlockedStreamHour {
    last_logged_ms: Option<i64>,
    suppressed: u64,
    logged_lines: u64,
    total_refused: u64,
}

type ProfileLocks = HashMap<String, Arc<Mutex<()>>>;
type TitleLocks = HashMap<(String, TitleId), Weak<Mutex<()>>>;

impl Playback {
    pub fn new(refresher: Arc<Refresher>, config: &Config) -> Self {
        Self {
            refresher,
            search_fetchers: HouseholdFetchers::new(Limits {
                at_once: 5,
                spacing: Duration::from_millis(20),
                timeout: Duration::from_secs(35),
                tries: 1,
                retry_wait: Duration::from_secs(1),
            }),
            ahead_fetchers: HouseholdFetchers::new(Limits {
                at_once: 1,
                spacing: Duration::from_millis(20),
                timeout: Duration::from_secs(35),
                tries: 1,
                retry_wait: Duration::from_secs(1),
            }),
            quick_fetchers: HouseholdFetchers::new(Limits {
                at_once: 8,
                spacing: Duration::from_millis(10),
                timeout: Duration::from_secs(12),
                tries: 1,
                retry_wait: Duration::from_secs(1),
            }),
            live_fetchers: HouseholdFetchers::new(Limits {
                at_once: 4,
                spacing: Duration::from_millis(10),
                timeout: Duration::from_secs(10),
                tries: 1,
                retry_wait: Duration::from_secs(1),
            }),
            subtitle_fetchers: HouseholdFetchers::new(Limits {
                at_once: 2,
                spacing: Duration::from_millis(100),
                timeout: Duration::from_secs(15),
                tries: 1,
                retry_wait: Duration::from_secs(1),
            }),
            diary: OnceLock::new(),
            look_ahead_due_ms: i64::from(config.look_ahead_hours).saturating_mul(3_600_000),
            refresh_by_household: Limiter::new(REFRESH_PER_MINUTE),
            choose_by_household: Limiter::new(CHOOSE_PER_MINUTE),
            rulers: Arc::new(RulerCoordinator::default()),
            probe_timing: Mutex::new(ProbeTiming::default()),
            turns: Turns::default(),
            state: Mutex::new(PlayState::default()),
            changed: Condvar::new(),
            watched_locks: Mutex::new(HashMap::new()),
            watched_title_locks: Mutex::new(HashMap::new()),
            stream_hosts: config
                .stream_hosts
                .iter()
                .map(|host| host.trim().trim_end_matches('.').to_ascii_lowercase())
                .filter(|host| !host.is_empty())
                .collect(),
            blocked_streams: Mutex::new(HashMap::new()),
            live_lines: LiveLines::default(),
            scenes: config
                .scenes_socket
                .clone()
                .map(|socket| Arc::new(Scenes::open(&config.state_dir, socket))),
        }
    }

    pub fn scenes(&self) -> Option<&Arc<Scenes>> {
        self.scenes.as_ref()
    }

    /// Records `count` stream URLs refused by `COUCH_STREAM_HOSTS` for `household`, emitting at most
    /// one log line per household per hour with only the count (never an address).
    fn record_blocked_streams(&self, household: &str, count: u64) {
        if count == 0 {
            return;
        }
        let now = self.refresher.library.store.clock_ms();
        let to_log = {
            let mut map = locked(&self.blocked_streams);
            let entry = map.entry(household.to_owned()).or_default();
            entry.total_refused = entry.total_refused.saturating_add(count);
            let due = entry.last_logged_ms.is_none_or(|last| {
                !(0..STREAM_HOST_LOG_EVERY_MS).contains(&now.saturating_sub(last))
            });
            if due {
                let total = entry.suppressed.saturating_add(count);
                entry.suppressed = 0;
                entry.last_logged_ms = Some(now);
                entry.logged_lines = entry.logged_lines.saturating_add(1);
                Some(total)
            } else {
                entry.suppressed = entry.suppressed.saturating_add(count);
                None
            }
        };
        if let Some(total) = to_log {
            note(&format!(
                "{household}: refused {total} stream(s) on a host that COUCH_STREAM_HOSTS does not name"
            ));
        }
    }

    #[doc(hidden)]
    pub fn blocked_stream_stats(&self, household: &str) -> (u64, u64) {
        locked(&self.blocked_streams)
            .get(household)
            .map_or((0, 0), |entry| (entry.logged_lines, entry.total_refused))
    }

    #[doc(hidden)]
    pub fn set_test_media_routes(&self, routes: TestMediaRoutes) {
        if let Some(scenes) = &self.scenes {
            scenes.set_test_routes(routes.clone());
        }
        locked(&self.rulers.state).test_routes = Some(routes);
    }

    #[doc(hidden)]
    pub fn set_test_ruler_timeouts(&self, wait_limit: Duration, read_timeout: Duration) {
        let mut state = locked(&self.rulers.state);
        state.wait_limit = wait_limit;
        state.read_timeout = read_timeout;
    }

    #[doc(hidden)]
    pub fn set_test_probe_intervals(&self, timeout: Duration, reprobe_every: Duration) {
        let mut timing = locked(&self.probe_timing);
        timing.timeout = timeout;
        timing.reprobe_every = reprobe_every;
    }

    #[doc(hidden)]
    pub fn set_test_search_intervals(
        &self,
        patience: Duration,
        ran_out_after: Duration,
        again_after: Duration,
    ) {
        self.set_test_search_pace(
            patience,
            ran_out_after,
            Pace {
                pauses: vec![again_after],
                after_empty: again_after,
                lasts: again_after,
                ..Pace::default()
            },
        );
    }

    #[doc(hidden)]
    pub fn set_test_search_pace(&self, patience: Duration, ran_out_after: Duration, pace: Pace) {
        let mut timing = locked(&self.probe_timing);
        timing.search_patience = patience;
        timing.search_ran_out_after = ran_out_after;
        drop(timing);
        self.turns.set_test_pace(pace);
    }

    #[doc(hidden)]
    pub fn set_test_places_deadline(&self, deadline: Duration) {
        locked(&self.probe_timing).places_deadline = deadline;
    }

    /// Starts or reuses a search for playable files of a movie or episode.
    pub fn start_play(
        self: &Arc<Self>,
        profile: &Profile,
        title_id: &TitleId,
        asked: PlayRequest,
    ) -> PageResult<StartedPlay> {
        if asked.keep && (asked.early || asked.refresh || asked.kept) {
            return Err(PageError::BadRequest);
        }
        if asked.kept && (asked.early || asked.refresh) {
            return Err(PageError::BadRequest);
        }
        if let Some(ref wanted) = asked.file
            && (!asked.keep || !is_item_id(wanted))
        {
            return Err(PageError::BadRequest);
        }
        if let Some(ref from) = asked.from {
            let valid_row = !from.row.is_empty()
                && from.row.len() <= 64
                && from
                    .row
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
            if !valid_row {
                return Err(PageError::BadRequest);
            }
        }
        let play_from = asked.from;
        let keep_file = asked.file;
        let can_play = match asked.can_play {
            Some(cap) => {
                if !cap.is_valid() {
                    return Err(PageError::BadRequest);
                }
                Some(cap.normalized())
            }
            None => None,
        };
        let title = self.ensure_title(&profile.household, title_id)?;
        let (season, episode) = match title.kind {
            Kind::Movie => {
                if asked.season.is_some() || asked.episode.is_some() {
                    return Err(PageError::BadRequest);
                }
                (None, None)
            }
            Kind::Series => {
                let (Some(season), Some(episode)) = (asked.season, asked.episode) else {
                    return Err(PageError::BadRequest);
                };
                if season == 0
                    || episode == 0
                    || season > SEASON_EPISODE_MAX
                    || episode > SEASON_EPISODE_MAX
                {
                    return Err(PageError::BadRequest);
                }
                (Some(season), Some(episode))
            }
        };
        let expected_duration_ms =
            self.expected_duration_ms(&profile.household, &title, season, episode)?;
        let place_item_id = self.resolve_aio_item_id(profile, title_id, season, episode)?;
        let aio_item_id =
            asking_item_id(&title, season, episode).unwrap_or_else(|| place_item_id.clone());
        let target = PlayTarget {
            title_id: title_id.clone(),
            season,
            episode,
        };

        if asked.kept {
            let parts = self
                .known_parts(&profile.household, &target)
                .unwrap_or_else(|error| {
                    note(&format!("play: the intros cannot be read: {error}"));
                    Vec::new()
                });
            let play_id = random_id()?;
            let now = Instant::now();
            {
                let mut state = locked(&self.state);
                if !prune_state(&mut state, profile, now) {
                    return Err(PageError::TooManyRequests(Duration::from_secs(10)));
                }
                state.sessions.insert(
                    play_id.clone(),
                    PlaySession {
                        play_id: play_id.clone(),
                        household: profile.household.clone(),
                        profile_id: profile.id.clone(),
                        target,
                        aio_item_id,
                        place_item_id,
                        can_play: None,
                        is_early: false,
                        is_ahead: false,
                        is_keep: false,
                        keep_file: None,
                        created_at: now,
                        last_active_at: now,
                        last_reported_at: None,
                        last_reported_ms: None,
                        cancel: Arc::new(AtomicBool::new(false)),
                        stage: PlayStage::Kept(KeptData {
                            expected_duration_ms,
                            parts,
                        }),
                        next_in_flight: false,
                        last_next_ms: None,
                    },
                );
            }
            self.refresher.library.keep.record_play_start(
                &play_id,
                &profile.id,
                title_id.as_str(),
                play_from.as_ref().map(|from| from.row.as_str()),
                play_from.as_ref().map(|from| from.at),
                now_ms(),
            )?;
            let answer = self.play_state(profile, &play_id)?;
            return Ok(StartedPlay {
                is_searching: false,
                answer,
            });
        }

        let is_refresh = asked.refresh || keep_file.is_some();
        let mut join_play_id: Option<String> = None;
        let mut reuse_ready: Option<(ReadyData, bool, bool)> = None;
        let new_play_id = random_id()?;
        let cancel = Arc::new(AtomicBool::new(false));
        let mut cancelled_any = false;
        let clock_now = self.refresher.library.store.clock_ms();
        let should_spawn = {
            let mut state = locked(&self.state);
            let now = Instant::now();
            state
                .last_person_search_ms
                .insert(profile.household.clone(), clock_now);
            let has_room = prune_state(&mut state, profile, now);
            // Reuse a matching running search for this profile, or enforce concurrency limits.
            // A keep download without `file` joins an in-flight early search for the same title and
            // device wishes (or quiet look-ahead) instead of asking AIOStreams twice; a `file`
            // address refresh never reuses an early or cached search.
            let matching_id = state
                .sessions
                .values()
                .find(|session| {
                    session.household == profile.household
                        && session.profile_id == profile.id
                        && session.target == target
                        && matches!(session.stage, PlayStage::Searching)
                        && if asked.keep {
                            (session.is_keep
                                && session.keep_file == keep_file
                                && session.can_play == can_play)
                                || (keep_file.is_none()
                                    && session.is_early
                                    && (session.is_ahead || session.can_play == can_play))
                        } else {
                            !session.is_keep && (session.is_early || session.can_play == can_play)
                        }
                })
                .map(|session| session.play_id.clone());
            if let Some(existing_id) = matching_id {
                if let Some(existing) = state.sessions.get_mut(&existing_id) {
                    if !asked.early {
                        existing.is_early = false;
                        existing.can_play.clone_from(&can_play);
                        if asked.keep {
                            existing.is_keep = true;
                            existing.keep_file.clone_from(&keep_file);
                        }
                    }
                    if existing.is_ahead {
                        existing.is_ahead = false;
                    }
                    existing.last_active_at = now;
                }
                join_play_id = Some(existing_id);
                false
            } else {
                let matching_ready = (!is_refresh).then(|| {
                    state
                        .sessions
                        .values()
                        .filter(|session| {
                            session.household == profile.household && session.target == target
                        })
                        .filter_map(|session| match &session.stage {
                            PlayStage::Ready(ready)
                                if ready.finished_at.elapsed() < CACHE_TTL
                                    && clock_now.saturating_sub(ready.finished_clock_ms)
                                        < CACHE_TTL_MS =>
                            {
                                let same_context = session.profile_id == profile.id
                                    && session.can_play == can_play
                                    && session.is_keep == asked.keep
                                    && session.keep_file == keep_file;
                                Some((same_context, session.is_keep, (**ready).clone()))
                            }
                            _ => None,
                        })
                        .max_by_key(|(same_context, _, ready)| {
                            (*same_context, ready.probed_at, ready.finished_at)
                        })
                });
                if let Some(Some((same_context, from_keep, ready))) = matching_ready {
                    if !has_room {
                        return Err(PageError::TooManyRequests(Duration::from_secs(10)));
                    }
                    reuse_ready = Some((ready, same_context, from_keep));
                    false
                } else {
                    if is_refresh
                        && !self
                            .refresh_by_household
                            .allows(profile.household.clone(), now)
                    {
                        return Err(PageError::TooManyRequests(Duration::from_secs(10)));
                    }
                    let running = state
                        .running_by_household
                        .get(&profile.household)
                        .copied()
                        .unwrap_or(0);
                    if asked.early {
                        if !has_room {
                            return Err(PageError::TooManyRequests(Duration::from_secs(10)));
                        }
                        // Check household concurrency limits before cancelling any live search.
                        let has_other_early = state.sessions.values().any(|session| {
                            session.household == profile.household
                                && session.profile_id != profile.id
                                && session.is_early
                                && !session.is_ahead
                                && matches!(session.stage, PlayStage::Searching)
                        });
                        if has_other_early || running >= SEARCHES_PER_HOUSEHOLD_MAX {
                            return Err(PageError::SearchBusy);
                        }
                        // Somebody who opened another page wants that one looked up, not the one they left.
                        // Any background look-ahead for this household yields immediately too.
                        let mut cancelled_ahead = Vec::new();
                        for session in state.sessions.values_mut() {
                            if session.household == profile.household
                                && (session.profile_id == profile.id || session.is_ahead)
                                && session.is_early
                                && matches!(session.stage, PlayStage::Searching)
                            {
                                session.cancel.store(true, Ordering::SeqCst);
                                session.stage = PlayStage::Cancelled;
                                session.last_reported_at = None;
                                session.last_reported_ms = None;
                                cancelled_any = true;
                                if session.is_ahead {
                                    cancelled_ahead.push(session.play_id.clone());
                                }
                            }
                        }
                        for ahead_id in cancelled_ahead {
                            state
                                .ahead_outcome
                                .insert(ahead_id, AheadOutcome::Cancelled);
                        }
                        *state
                            .running_by_household
                            .entry(profile.household.clone())
                            .or_insert(0) += 1;
                        state.sessions.insert(
                            new_play_id.clone(),
                            PlaySession {
                                play_id: new_play_id.clone(),
                                household: profile.household.clone(),
                                profile_id: profile.id.clone(),
                                target: target.clone(),
                                aio_item_id: aio_item_id.clone(),
                                place_item_id: place_item_id.clone(),
                                can_play: can_play.clone(),
                                is_early: true,
                                is_ahead: false,
                                is_keep: false,
                                keep_file: None,
                                created_at: now,
                                last_active_at: now,
                                last_reported_at: None,
                                last_reported_ms: None,
                                cancel: Arc::clone(&cancel),
                                stage: PlayStage::Searching,
                                next_in_flight: false,
                                last_next_ms: None,
                            },
                        );
                        true
                    } else {
                        // Cancelled search threads keep counting toward this household's limit until done,
                        // so check the household limit before cancelling anything.
                        if running >= SEARCHES_PER_HOUSEHOLD_MAX {
                            return Err(PageError::SearchBusy);
                        }
                        // A real Play press cancels any other early search running for this household;
                        // a download (`keep`) never cancels a person's early search, only quiet look-ahead.
                        let mut cancelled_ahead = Vec::new();
                        for session in state.sessions.values_mut() {
                            if session.household == profile.household
                                && session.is_early
                                && (!asked.keep || session.is_ahead)
                                && matches!(session.stage, PlayStage::Searching)
                            {
                                session.cancel.store(true, Ordering::SeqCst);
                                session.stage = PlayStage::Cancelled;
                                session.last_reported_at = None;
                                session.last_reported_ms = None;
                                cancelled_any = true;
                                if session.is_ahead {
                                    cancelled_ahead.push(session.play_id.clone());
                                }
                            }
                        }
                        for ahead_id in cancelled_ahead {
                            state
                                .ahead_outcome
                                .insert(ahead_id, AheadOutcome::Cancelled);
                        }
                        if !has_room && !prune_state(&mut state, profile, now) {
                            if cancelled_any {
                                drop(state);
                                self.changed.notify_all();
                            }
                            return Err(PageError::TooManyRequests(Duration::from_secs(10)));
                        }
                        *state
                            .running_by_household
                            .entry(profile.household.clone())
                            .or_insert(0) += 1;
                        state.sessions.insert(
                            new_play_id.clone(),
                            PlaySession {
                                play_id: new_play_id.clone(),
                                household: profile.household.clone(),
                                profile_id: profile.id.clone(),
                                target: target.clone(),
                                aio_item_id: aio_item_id.clone(),
                                place_item_id: place_item_id.clone(),
                                can_play: can_play.clone(),
                                is_early: false,
                                is_ahead: false,
                                is_keep: asked.keep,
                                keep_file: keep_file.clone(),
                                created_at: now,
                                last_active_at: now,
                                last_reported_at: None,
                                last_reported_ms: None,
                                cancel: Arc::clone(&cancel),
                                stage: PlayStage::Searching,
                                next_in_flight: false,
                                last_next_ms: None,
                            },
                        );
                        true
                    }
                }
            }
        };
        if cancelled_any {
            self.changed.notify_all();
        }

        if let Some((mut ready, same_context, from_keep)) = reuse_ready {
            let reprobe_every = locked(&self.probe_timing).reprobe_every;
            let probe_fresh = ready
                .probed_at
                .is_some_and(|at| at.elapsed() < reprobe_every);
            let can_keep_probe = if same_context && probe_fresh {
                match &mut ready.probe_state {
                    ProbeState::Ready => match ready.chosen_override.as_deref() {
                        Some(wanted) => ready.sources.iter().any(|source| {
                            source.opaque_id == wanted
                                && evaluate_source(source, can_play.as_ref()).is_some()
                                && !ready.refused_here.contains(&source.reject_key)
                        }),
                        None => true,
                    },
                    ProbeState::Fetching(fetching) => {
                        fetching.probing = false;
                        fetching.last_probe.elapsed() < reprobe_every
                            && ready.sources.iter().any(|source| {
                                source.opaque_id == fetching.file_id
                                    && evaluate_source(source, can_play.as_ref()).is_some()
                                    && !ready.refused_here.contains(&source.reject_key)
                            })
                    }
                    ProbeState::AllBroken => true,
                    ProbeState::Unchecked | ProbeState::Failed(_) => false,
                }
            } else {
                false
            };
            if !can_keep_probe {
                ready.chosen_override = None;
                ready.probe_state = ProbeState::Unchecked;
                ready.probed_at = None;
            }
            if asked.keep || from_keep {
                ready.broken_for_play.clear();
                ready.stalled_for_play.clear();
                ready.given_up_on.clear();
                ready.refused_here.clear();
                ready.let_go = None;
            }
            if ready.expected_duration_ms.is_none() {
                ready.expected_duration_ms = expected_duration_ms;
            }
            ready.prepared.clear();
            ready.next_checked_ms.clear();
            ready.switch_gen = 0;
            let play_id = random_id()?;
            rekey_subtitles(
                &self.refresher.library.keep,
                &profile.household,
                &play_id,
                &mut ready,
            );
            {
                let mut guard = locked(&self.state);
                let state = &mut *guard;
                let now = Instant::now();
                if !prune_state(state, profile, now) {
                    return Err(PageError::TooManyRequests(Duration::from_secs(10)));
                }
                register_subtitles(
                    &mut state.subtitles,
                    &play_id,
                    profile,
                    &aio_item_id,
                    &ready,
                );
                state.sessions.insert(
                    play_id.clone(),
                    PlaySession {
                        play_id: play_id.clone(),
                        household: profile.household.clone(),
                        profile_id: profile.id.clone(),
                        target,
                        aio_item_id,
                        place_item_id,
                        can_play,
                        is_early: asked.early,
                        is_ahead: false,
                        is_keep: asked.keep,
                        keep_file,
                        created_at: now,
                        last_active_at: now,
                        last_reported_at: None,
                        last_reported_ms: None,
                        cancel: Arc::new(AtomicBool::new(false)),
                        stage: PlayStage::Ready(Box::new(ready)),
                        next_in_flight: false,
                        last_next_ms: None,
                    },
                );
            }
            if !asked.early {
                if let Err(err) = self.probe_current_play(profile, &play_id, true) {
                    let mut state = locked(&self.state);
                    state.sessions.remove(&play_id);
                    state.subtitles.retain(|_, entry| entry.play_id != play_id);
                    state
                        .auto_sub_tries
                        .retain(|(entry_play, _, _), _| entry_play != &play_id);
                    return Err(err);
                }
                if !asked.keep {
                    self.refresher.library.keep.record_play_start(
                        &play_id,
                        &profile.id,
                        title_id.as_str(),
                        play_from.as_ref().map(|from| from.row.as_str()),
                        play_from.as_ref().map(|from| from.at),
                        now_ms(),
                    )?;
                }
            }
            let answer = self.play_state(profile, &play_id)?;
            return Ok(StartedPlay {
                is_searching: false,
                answer,
            });
        }

        let play_id = join_play_id.unwrap_or(new_play_id);
        if !asked.early && !asked.keep {
            self.refresher.library.keep.record_play_start(
                &play_id,
                &profile.id,
                title_id.as_str(),
                play_from.as_ref().map(|from| from.row.as_str()),
                play_from.as_ref().map(|from| from.at),
                now_ms(),
            )?;
        }
        if should_spawn {
            let this = Arc::clone(self);
            let run_profile = profile.clone();
            let run_play_id = play_id.clone();
            let run_item_id = aio_item_id;
            let run_title_id = title_id.clone();
            let run_can_play = can_play;
            let original_language = title.language;
            let refresh = is_refresh;
            let enrich = !asked.early;
            let started = std::thread::Builder::new()
                .name("couch-play".to_owned())
                .spawn(move || {
                    let _slot = ThreadSlot {
                        playback: Arc::clone(&this),
                        household: run_profile.household.clone(),
                        counted: true,
                    };
                    this.run_search(
                        &run_profile,
                        &run_play_id,
                        &run_item_id,
                        &run_title_id,
                        original_language,
                        expected_duration_ms,
                        run_can_play.as_ref(),
                        refresh,
                        enrich,
                        false,
                        &cancel,
                    );
                });
            if started.is_err() {
                let mut state = locked(&self.state);
                if let Some(count) = state.running_by_household.get_mut(&profile.household) {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        state.running_by_household.remove(&profile.household);
                    }
                }
                if let Some(session) = state.sessions.get_mut(&play_id) {
                    session.stage = PlayStage::Failed(FailReason::NotReady);
                }
                self.changed.notify_all();
                return Err(PageError::NotReady);
            }
        }

        if asked.early {
            let answer = self.play_state(profile, &play_id)?;
            return Ok(StartedPlay {
                is_searching: matches!(answer, PlayAnswer::Searching { .. }),
                answer,
            });
        }

        // Wait briefly so fast or cached answers finish in one round-trip.
        let deadline = Instant::now() + PLAY_WAIT;
        let mut state = locked(&self.state);
        loop {
            let still_searching = state
                .sessions
                .get(&play_id)
                .is_some_and(|session| matches!(session.stage, PlayStage::Searching));
            if !still_searching {
                break;
            }
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            state = self
                .changed
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        drop(state);

        self.probe_current_play(profile, &play_id, true)?;
        let answer = self.play_state(profile, &play_id)?;
        Ok(StartedPlay {
            is_searching: matches!(answer, PlayAnswer::Searching { .. }),
            answer,
        })
    }

    pub fn play_state(&self, profile: &Profile, play_id: &str) -> PageResult<PlayAnswer> {
        let mut answer = self.play_state_inner(profile, play_id, true, true)?;
        if let PlayAnswer::Fetching { instead, .. } = &mut answer {
            *instead = self.ready_one_instead(profile, play_id)?;
        }
        Ok(answer)
    }

    fn ready_one_instead(&self, profile: &Profile, play_id: &str) -> PageResult<Option<String>> {
        let settings = self.refresher.settings(&profile.id)?;
        let state = locked(&self.state);
        let Some(session) = state.sessions.get(play_id) else {
            return Ok(None);
        };
        let PlayStage::Ready(ready) = &session.stage else {
            return Ok(None);
        };
        let ProbeState::Fetching(fetching) = &ready.probe_state else {
            return Ok(None);
        };
        let title_id = &session.target.title_id;
        let choice =
            TitleChoice::of(&self.refresher.library.keep, &profile.id, title_id)?.into_option();
        let refused = self.refused(profile, title_id, ready)?;
        let ranked = rank_sources(
            &ready.sources,
            session.can_play.as_ref(),
            &settings,
            choice.as_ref(),
            ready.original_language.as_deref(),
            &refused,
        );
        let there: Vec<&String> = ranked
            .iter()
            .filter(|item| item.source.is_instant)
            .map(|item| &item.source.opaque_id)
            .filter(|id| !ready.broken_for_play.contains(*id) && !fetching.begun.contains(*id))
            .collect();
        // Rather not the one they just came from.
        Ok(there
            .iter()
            .find(|id| ready.let_go.as_ref() != Some(**id))
            .or_else(|| there.first())
            .map(|id| (*id).clone()))
    }

    fn play_state_inner(
        &self,
        profile: &Profile,
        play_id: &str,
        allow_ruler: bool,
        allow_probe: bool,
    ) -> PageResult<PlayAnswer> {
        let (target, can_play, is_early, is_keep, stage) = {
            let mut state = locked(&self.state);
            let session = state
                .sessions
                .get_mut(play_id)
                .filter(|session| {
                    session.household == profile.household && session.profile_id == profile.id
                })
                .ok_or(PageError::UnknownPlay)?;
            session.last_active_at = Instant::now();
            (
                session.target.clone(),
                session.can_play.clone(),
                session.is_early,
                session.is_keep,
                session.stage.clone(),
            )
        };
        match stage {
            PlayStage::Searching => Ok(PlayAnswer::Searching {
                id: play_id.to_owned(),
            }),
            PlayStage::Cancelled => Ok(PlayAnswer::Cancelled {
                id: play_id.to_owned(),
            }),
            PlayStage::Failed(reason) => Ok(PlayAnswer::Failed {
                id: play_id.to_owned(),
                reason,
            }),
            PlayStage::Kept(kept) => self.render_kept(profile, play_id, &target, &kept),
            PlayStage::Ready(ready) => {
                if !is_early {
                    match &ready.probe_state {
                        ProbeState::Unchecked if allow_probe => {
                            self.probe_current_play(profile, play_id, true)?;
                            return self.play_state_inner(profile, play_id, allow_ruler, false);
                        }
                        ProbeState::Fetching(_) if allow_probe => {
                            return self.poll_fetching(profile, play_id, allow_ruler);
                        }
                        ProbeState::Fetching(fetching) => {
                            return Ok(PlayAnswer::Fetching {
                                id: play_id.to_owned(),
                                since: fetching.since_ms,
                                instead: None,
                            });
                        }
                        ProbeState::AllBroken => {
                            return Ok(PlayAnswer::Failed {
                                id: play_id.to_owned(),
                                reason: FailReason::NoStreams,
                            });
                        }
                        ProbeState::Failed(reason) => {
                            return Ok(PlayAnswer::Failed {
                                id: play_id.to_owned(),
                                reason: *reason,
                            });
                        }
                        ProbeState::Unchecked | ProbeState::Ready => {}
                    }
                }
                self.render_ready(
                    profile,
                    play_id,
                    &target,
                    can_play.as_ref(),
                    &ready,
                    allow_ruler && !is_early,
                    is_keep,
                )
            }
        }
    }

    pub fn cancel_play(&self, profile: &Profile, play_id: &str) -> PageResult<PlayAnswer> {
        {
            let mut guard = locked(&self.state);
            let state = &mut *guard;
            let session = state
                .sessions
                .get_mut(play_id)
                .filter(|session| {
                    session.household == profile.household && session.profile_id == profile.id
                })
                .ok_or(PageError::UnknownPlay)?;
            session.cancel.store(true, Ordering::SeqCst);
            session.stage = PlayStage::Cancelled;
            session.last_active_at = Instant::now();
            session.last_reported_at = None;
            session.last_reported_ms = None;
            state.subtitles.retain(|_, entry| entry.play_id != play_id);
            state
                .auto_sub_tries
                .retain(|(entry_play, _, _), _| entry_play != play_id);
        }
        self.changed.notify_all();
        Ok(PlayAnswer::Cancelled {
            id: play_id.to_owned(),
        })
    }

    fn refused(
        &self,
        profile: &Profile,
        title_id: &TitleId,
        ready: &ReadyData,
    ) -> StoreResult<Refused> {
        Ok(Refused {
            here: ready.refused_here.clone(),
            kept: self
                .refresher
                .library
                .keep
                .rejected_files(&profile.id, title_id.as_str())?,
        })
    }

    pub fn choose_file(
        &self,
        profile: &Profile,
        play_id: &str,
        file_id: &str,
    ) -> PageResult<PlayAnswer> {
        if !is_item_id(file_id) {
            return Err(PageError::BadRequest);
        }
        let (title_id, reject_key) = {
            let mut state = locked(&self.state);
            let session = state
                .sessions
                .get_mut(play_id)
                .filter(|session| {
                    session.household == profile.household && session.profile_id == profile.id
                })
                .ok_or(PageError::UnknownPlay)?;
            if session.is_keep {
                return Err(PageError::BadRequest);
            }
            let can_play = session.can_play.clone();
            let PlayStage::Ready(ready) = &mut session.stage else {
                return Err(PageError::BadRequest);
            };
            let reject_key = ready
                .sources
                .iter()
                .find(|source| {
                    source.opaque_id == file_id
                        && evaluate_source(source, can_play.as_ref()).is_some()
                })
                .map(|source| source.reject_key.clone())
                .ok_or(PageError::BadRequest)?;
            let now = Instant::now();
            if !self
                .choose_by_household
                .allows(profile.household.clone(), now)
            {
                return Err(PageError::TooManyRequests(Duration::from_secs(3)));
            }
            session.last_active_at = now;
            ready.chosen_override = Some(file_id.to_owned());
            ready.broken_for_play.remove(file_id);
            ready.stalled_for_play.remove(file_id);
            ready.given_up_on.retain(|given_up| given_up != file_id);
            ready.refused_here.remove(&reject_key);
            ready.switch_gen = ready.switch_gen.wrapping_add(1);
            ready.probe_state = ProbeState::Unchecked;
            ready.probed_at = None;
            (session.target.title_id.clone(), reject_key)
        };
        // Who asks for it by hand takes the refusal back.
        self.refresher.library.keep.take_back_refusal(
            &profile.id,
            title_id.as_str(),
            &reject_key,
        )?;
        self.probe_current_play(profile, play_id, false)?;
        self.play_state(profile, play_id)
    }

    pub fn reject_file(
        &self,
        profile: &Profile,
        play_id: &str,
        file_id: Option<&str>,
        once: bool,
    ) -> PageResult<PlayAnswer> {
        if let Some(wanted) = file_id
            && !is_item_id(wanted)
        {
            return Err(PageError::BadRequest);
        }
        let (title_id, reject_key) = {
            let target_file = if let Some(wanted) = file_id {
                wanted.to_owned()
            } else {
                let fetching_id = {
                    let state = locked(&self.state);
                    let session = state
                        .sessions
                        .get(play_id)
                        .filter(|session| {
                            session.household == profile.household
                                && session.profile_id == profile.id
                        })
                        .ok_or(PageError::UnknownPlay)?;
                    if session.is_keep {
                        return Err(PageError::BadRequest);
                    }
                    match &session.stage {
                        PlayStage::Ready(ready) => match &ready.probe_state {
                            ProbeState::Fetching(fetching) => Some(fetching.file_id.clone()),
                            _ => None,
                        },
                        _ => return Err(PageError::BadRequest),
                    }
                };
                if let Some(id) = fetching_id {
                    id
                } else {
                    let current = self.play_state_inner(profile, play_id, false, false)?;
                    let PlayAnswer::Ready(ready) = current else {
                        return Err(PageError::BadRequest);
                    };
                    ready.chosen.ok_or(PageError::BadRequest)?
                }
            };
            let mut state = locked(&self.state);
            let session = state
                .sessions
                .get_mut(play_id)
                .filter(|session| {
                    session.household == profile.household && session.profile_id == profile.id
                })
                .ok_or(PageError::UnknownPlay)?;
            if session.is_keep {
                return Err(PageError::BadRequest);
            }
            let can_play = session.can_play.clone();
            let PlayStage::Ready(ready) = &mut session.stage else {
                return Err(PageError::BadRequest);
            };
            let source = ready
                .sources
                .iter()
                .find(|source| {
                    source.opaque_id == target_file
                        && evaluate_source(source, can_play.as_ref()).is_some()
                })
                .ok_or(PageError::BadRequest)?;
            let now = Instant::now();
            if !self
                .choose_by_household
                .allows(profile.household.clone(), now)
            {
                return Err(PageError::TooManyRequests(Duration::from_secs(3)));
            }
            session.last_active_at = now;
            if ready.chosen_override.as_deref() == Some(target_file.as_str()) {
                ready.chosen_override = None;
            }
            ready.switch_gen = ready.switch_gen.wrapping_add(1);
            ready.probe_state = ProbeState::Unchecked;
            ready.probed_at = None;
            let reject_key = source.reject_key.clone();
            ready.let_go = Some(target_file.clone());
            if once {
                ready.given_up_on.push(target_file);
            } else {
                ready.refused_here.insert(reject_key.clone());
            }
            (session.target.title_id.clone(), reject_key)
        };
        if !once {
            self.refresher
                .library
                .keep
                .reject_file(&profile.id, title_id.as_str(), &reject_key)?;
        }
        self.probe_current_play(profile, play_id, false)?;
        self.play_state(profile, play_id)
    }

    /// Re-checks the currently chosen play address on demand (for when the player received a short
    /// notice video instead of the film). Shares the `/choose` rate limit per household.
    pub fn check_play(&self, profile: &Profile, play_id: &str) -> PageResult<PlayAnswer> {
        let library = &self.refresher.library;
        let settings = self.refresher.settings(&profile.id)?;
        let (aio_item_id, can_play, target_file, stream_url) = {
            let mut state = locked(&self.state);
            let session = state
                .sessions
                .get_mut(play_id)
                .filter(|session| {
                    session.household == profile.household && session.profile_id == profile.id
                })
                .ok_or(PageError::UnknownPlay)?;
            if session.is_keep {
                return Err(PageError::BadRequest);
            }
            let now = Instant::now();
            session.last_active_at = now;
            let PlayStage::Ready(ready) = &session.stage else {
                return Err(PageError::BadRequest);
            };
            if !self
                .choose_by_household
                .allows(profile.household.clone(), now)
            {
                return Err(PageError::TooManyRequests(Duration::from_secs(3)));
            }
            let current_id = {
                let choice = TitleChoice::of(&library.keep, &profile.id, &session.target.title_id)?
                    .into_option();
                let refused = self.refused(profile, &session.target.title_id, ready)?;
                current_play_file(
                    ready,
                    session.can_play.as_ref(),
                    &settings,
                    choice.as_ref(),
                    &refused,
                )
            };
            let Some(file_id) = current_id else {
                return self.play_state(profile, play_id);
            };
            let Some(source) = ready
                .sources
                .iter()
                .find(|source| source.opaque_id == file_id)
            else {
                return self.play_state(profile, play_id);
            };
            (
                session.aio_item_id.clone(),
                session.can_play.clone(),
                file_id,
                source.stream_url.clone(),
            )
        };

        let probe_timeout = locked(&self.probe_timing).timeout;
        let known_languages = library.languages().unwrap_or_else(|_| Vec::new());
        let verdict = library.aio.probe_stream_url(&stream_url, probe_timeout);
        match verdict {
            StreamProbe::Film => {
                if self.finish_probed_film(
                    profile,
                    play_id,
                    &aio_item_id,
                    &known_languages,
                    can_play.as_ref(),
                    &target_file,
                ) {
                    return self.play_state(profile, play_id);
                }
                {
                    let mut state = locked(&self.state);
                    if let Some(session) = state.sessions.get_mut(play_id)
                        && let PlayStage::Ready(ready) = &mut session.stage
                    {
                        ready.clear_next_mark(&target_file);
                        ready.switch_gen = ready.switch_gen.wrapping_add(1);
                        ready.chosen_override = None;
                        ready.probe_state = ProbeState::Unchecked;
                        ready.probed_at = None;
                    }
                }
                self.probe_current_play(profile, play_id, false)?;
                self.play_state(profile, play_id)
            }
            StreamProbe::Downloading => {
                {
                    let mut state = locked(&self.state);
                    if let Some(session) = state.sessions.get_mut(play_id)
                        && let PlayStage::Ready(ready) = &mut session.stage
                    {
                        ready.clear_next_mark(&target_file);
                        ready.switch_gen = ready.switch_gen.wrapping_add(1);
                    }
                }
                if self.leave_unready(profile, play_id, &target_file)? {
                    self.probe_current_play(profile, play_id, false)?;
                    return self.play_state(profile, play_id);
                }
                {
                    let mut state = locked(&self.state);
                    if let Some(session) = state.sessions.get_mut(play_id)
                        && let PlayStage::Ready(ready) = &mut session.stage
                    {
                        let now = Instant::now();
                        ready.clear_next_mark(&target_file);
                        ready.switch_gen = ready.switch_gen.wrapping_add(1);
                        ready.chosen_override = Some(target_file.clone());
                        ready.probed_at = Some(now);
                        let keep_existing = matches!(
                            &ready.probe_state,
                            ProbeState::Fetching(existing) if existing.file_id == target_file
                        );
                        if keep_existing {
                            if let ProbeState::Fetching(existing) = &mut ready.probe_state {
                                existing.last_probe = now;
                                existing.probing = false;
                            }
                        } else {
                            ready.probe_state = ProbeState::Fetching(Box::new(FetchingState::new(
                                target_file.clone(),
                                vec![target_file],
                                now,
                            )));
                        }
                    }
                }
                self.play_state(profile, play_id)
            }
            StreamProbe::Broken => {
                {
                    let mut state = locked(&self.state);
                    if let Some(session) = state.sessions.get_mut(play_id)
                        && let PlayStage::Ready(ready) = &mut session.stage
                    {
                        ready.clear_next_mark(&target_file);
                        ready.switch_gen = ready.switch_gen.wrapping_add(1);
                        ready.broken_for_play.insert(target_file);
                        ready.chosen_override = None;
                        ready.probe_state = ProbeState::Unchecked;
                        ready.probed_at = None;
                    }
                }
                self.probe_current_play(profile, play_id, false)?;
                self.play_state(profile, play_id)
            }
        }
    }

    /// Prepares one other ready version of an active play without changing what is currently on.
    /// Uses its own per-play rate limit (at most once every 2 seconds, never two at once) so
    /// preparation never consumes `choose_by_household`.
    pub fn next_file(
        &self,
        profile: &Profile,
        play_id: &str,
        file_id: Option<&str>,
    ) -> PageResult<NextAnswer> {
        if let Some(wanted) = file_id
            && !is_item_id(wanted)
        {
            return Err(PageError::BadRequest);
        }
        let library = &self.refresher.library;
        let clock_start = library.store.clock_ms();
        let timing = *locked(&self.probe_timing);
        let deadline = Instant::now() + NEXT_DEADLINE;

        let (aio_item_id, target, can_play, snapshot_gen, ready_snapshot, cancel_flag) = {
            let mut state = locked(&self.state);
            let session = state
                .sessions
                .get_mut(play_id)
                .filter(|session| {
                    session.household == profile.household && session.profile_id == profile.id
                })
                .ok_or(PageError::UnknownPlay)?;
            if session.is_early || session.is_keep {
                return Err(PageError::BadRequest);
            }
            let PlayStage::Ready(ready) = &session.stage else {
                return Err(PageError::BadRequest);
            };
            if !matches!(
                ready.probe_state,
                ProbeState::Ready | ProbeState::Fetching(_)
            ) {
                return Err(PageError::BadRequest);
            }
            if let Some(wanted) = file_id {
                let belongs = ready.sources.iter().any(|source| {
                    source.opaque_id == wanted
                        && evaluate_source(source, session.can_play.as_ref()).is_some()
                });
                if !belongs {
                    return Err(PageError::BadRequest);
                }
            }
            if session.next_in_flight {
                return Err(PageError::TooManyRequests(Duration::from_secs(2)));
            }
            if let Some(last_ms) = session.last_next_ms {
                let elapsed_ms = clock_start.saturating_sub(last_ms);
                if (0..NEXT_COOLDOWN_MS).contains(&elapsed_ms) {
                    let wait_ms = u64::try_from(NEXT_COOLDOWN_MS - elapsed_ms).unwrap_or(2_000);
                    return Err(PageError::TooManyRequests(Duration::from_millis(wait_ms)));
                }
            }
            session.next_in_flight = true;
            session.last_next_ms = Some(clock_start);
            session.last_active_at = Instant::now();
            (
                session.aio_item_id.clone(),
                session.target.clone(),
                session.can_play.clone(),
                ready.switch_gen,
                (**ready).clone(),
                Arc::clone(&session.cancel),
            )
        };

        let mut in_flight_guard = NextInFlightGuard {
            playback: self,
            play_id: play_id.to_owned(),
            active: true,
        };

        let settings = self.refresher.settings(&profile.id)?;
        let known_languages = library.languages().unwrap_or_else(|_| Vec::new());
        let choice = TitleChoice::of(&library.keep, &profile.id, &target.title_id)?.into_option();
        let mut refused = self.refused(profile, &target.title_id, &ready_snapshot)?;
        let mut hypothetical = ready_snapshot.clone();
        let current_id = current_play_file(
            &ready_snapshot,
            can_play.as_ref(),
            &settings,
            choice.as_ref(),
            &refused,
        );

        if file_id.is_none() {
            let Some(ref active_id) = current_id else {
                return Ok(NextAnswer::None {
                    id: play_id.to_owned(),
                });
            };
            let Some(active_source) = hypothetical
                .sources
                .iter()
                .find(|source| source.opaque_id == *active_id)
            else {
                return Ok(NextAnswer::None {
                    id: play_id.to_owned(),
                });
            };
            let active_reject_key = active_source.reject_key.clone();
            if hypothetical.chosen_override.as_deref() == Some(active_id.as_str()) {
                hypothetical.chosen_override = None;
            }
            hypothetical.let_go = Some(active_id.clone());
            hypothetical.refused_here.insert(active_reject_key.clone());
            refused.here.insert(active_reject_key);
        }

        let mut local_broken: Vec<String> = Vec::new();
        let mut local_invalidated: Vec<String> = Vec::new();
        let mut prepared_result: Option<NextPrepared> = None;
        let mut explicit_pending = file_id.map(str::to_owned);
        let mut attempts: usize = 0;

        while attempts < NEXT_TRY_MAX {
            if cancel_flag.load(Ordering::SeqCst) {
                break;
            }
            let cand_id = if file_id.is_some() {
                let Some(wanted) = explicit_pending.take() else {
                    break;
                };
                let is_instant = hypothetical
                    .sources
                    .iter()
                    .find(|source| source.opaque_id == wanted)
                    .is_some_and(|source| source.is_instant);
                if !is_instant {
                    break;
                }
                wanted
            } else {
                let ranked = rank_sources(
                    &hypothetical.sources,
                    can_play.as_ref(),
                    &settings,
                    choice.as_ref(),
                    hypothetical.original_language.as_deref(),
                    &refused,
                );
                let Some(picked) = hypothetical.next_ready_candidate(&ranked, &refused) else {
                    break;
                };
                picked
            };

            let clock_now = library.store.clock_ms();
            if ready_snapshot.is_next_fresh(&cand_id, clock_now) {
                let cached_source = ready_snapshot
                    .prepared
                    .get(&cand_id)
                    .map(|prep| prep.source.clone())
                    .or_else(|| {
                        ready_snapshot
                            .sources
                            .iter()
                            .find(|source| source.opaque_id == cand_id && source.enriched)
                            .cloned()
                    });
                if let Some(source) = cached_source
                    && evaluate_source(&source, can_play.as_ref()).is_some()
                {
                    let checked_at = ready_snapshot
                        .next_checked_ms
                        .get(&cand_id)
                        .copied()
                        .unwrap_or(clock_now);
                    prepared_result = Some(NextPrepared {
                        file_id: cand_id,
                        source,
                        checked_at_ms: checked_at,
                        already_cached: true,
                    });
                    break;
                }
            }

            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            if remaining.is_zero() {
                break;
            }
            let Some(mut candidate_source) = hypothetical
                .sources
                .iter()
                .find(|source| source.opaque_id == cand_id)
                .cloned()
            else {
                break;
            };

            attempts += 1;
            let probe_timeout = timing.timeout.min(remaining);
            let verdict = library
                .aio
                .probe_stream_url(&candidate_source.stream_url, probe_timeout);
            if cancel_flag.load(Ordering::SeqCst) || Instant::now() >= deadline {
                break;
            }

            match verdict {
                StreamProbe::Film => {
                    let enriched_ok = if candidate_source.enriched {
                        true
                    } else {
                        self.enrich_source(
                            profile,
                            play_id,
                            &aio_item_id,
                            &known_languages,
                            &mut candidate_source,
                        )
                    };
                    if cancel_flag.load(Ordering::SeqCst) || Instant::now() >= deadline {
                        break;
                    }
                    if !enriched_ok {
                        hypothetical.stalled_for_play.insert(cand_id.clone());
                        local_invalidated.push(cand_id);
                        continue;
                    }
                    if evaluate_source(&candidate_source, can_play.as_ref()).is_none() {
                        if let Some(slot) = hypothetical
                            .sources
                            .iter_mut()
                            .find(|source| source.opaque_id == cand_id)
                        {
                            *slot = candidate_source;
                        }
                        local_invalidated.push(cand_id);
                        continue;
                    }
                    let checked_at = library.store.clock_ms();
                    prepared_result = Some(NextPrepared {
                        file_id: cand_id,
                        source: candidate_source,
                        checked_at_ms: checked_at,
                        already_cached: false,
                    });
                    break;
                }
                StreamProbe::Broken => {
                    hypothetical.broken_for_play.insert(cand_id.clone());
                    if current_id.as_deref() != Some(cand_id.as_str()) {
                        local_broken.push(cand_id.clone());
                    }
                    local_invalidated.push(cand_id);
                }
                StreamProbe::Downloading => {
                    hypothetical.stalled_for_play.insert(cand_id.clone());
                    local_invalidated.push(cand_id);
                }
            }
        }

        let render_view = {
            let mut guard = locked(&self.state);
            let state = &mut *guard;
            let Some(session) = state.sessions.get_mut(play_id).filter(|session| {
                session.household == profile.household && session.profile_id == profile.id
            }) else {
                in_flight_guard.active = false;
                return Err(PageError::UnknownPlay);
            };
            session.next_in_flight = false;
            in_flight_guard.active = false;
            if session.is_early || session.cancel.load(Ordering::SeqCst) {
                return Err(PageError::BadRequest);
            }
            let PlayStage::Ready(ready) = &mut session.stage else {
                return Err(PageError::BadRequest);
            };
            if ready.switch_gen != snapshot_gen {
                return Ok(NextAnswer::None {
                    id: play_id.to_owned(),
                });
            }
            if !matches!(
                ready.probe_state,
                ProbeState::Ready | ProbeState::Fetching(_)
            ) {
                return Err(PageError::BadRequest);
            }
            for broken_id in local_broken {
                ready.broken_for_play.insert(broken_id);
            }
            for bad_id in local_invalidated {
                ready.clear_next_mark(&bad_id);
            }
            match prepared_result {
                Some(NextPrepared {
                    file_id: chosen_id,
                    source,
                    checked_at_ms,
                    already_cached,
                }) => {
                    if !already_cached {
                        ready
                            .next_checked_ms
                            .insert(chosen_id.clone(), checked_at_ms);
                        ready.prepared.insert(
                            chosen_id.clone(),
                            PreparedFile {
                                source: source.clone(),
                            },
                        );
                        state.subtitles.retain(|_, entry| {
                            !(entry.play_id == play_id && entry.raw_msid == source.raw_msid)
                        });
                        register_source_subtitles(
                            &mut state.subtitles,
                            play_id,
                            profile,
                            &aio_item_id,
                            ready,
                            &source,
                        );
                    }
                    let mut view = (**ready).clone();
                    if let Some(slot) = view
                        .sources
                        .iter_mut()
                        .find(|existing| existing.opaque_id == chosen_id)
                    {
                        *slot = source;
                    }
                    view.chosen_override = Some(chosen_id);
                    Some(view)
                }
                None => None,
            }
        };

        let Some(view) = render_view else {
            return Ok(NextAnswer::None {
                id: play_id.to_owned(),
            });
        };
        match self.render_ready(
            profile,
            play_id,
            &target,
            can_play.as_ref(),
            &view,
            false,
            false,
        )? {
            PlayAnswer::Ready(ready_answer) => Ok(NextAnswer::Ready(ready_answer)),
            _ => Ok(NextAnswer::None {
                id: play_id.to_owned(),
            }),
        }
    }

    /// A version that was called ready turned out to be on its way still. From now on it stands with the downloads, and
    /// when another one is ready that one is taken. False when there is none, or when it was waited for already.
    fn leave_unready(&self, profile: &Profile, play_id: &str, file_id: &str) -> PageResult<bool> {
        let settings = self.refresher.settings(&profile.id)?;
        let mut state = locked(&self.state);
        let Some(session) = state.sessions.get_mut(play_id) else {
            return Ok(false);
        };
        let can_play = session.can_play.clone();
        let title_id = session.target.title_id.clone();
        let PlayStage::Ready(ready) = &mut session.stage else {
            return Ok(false);
        };
        if matches!(ready.probe_state, ProbeState::Fetching(_)) {
            return Ok(false);
        }
        let Some(source) = ready
            .sources
            .iter_mut()
            .find(|source| source.opaque_id == file_id && source.is_instant)
        else {
            return Ok(false);
        };
        source.is_instant = false;
        let choice =
            TitleChoice::of(&self.refresher.library.keep, &profile.id, &title_id)?.into_option();
        let refused = self.refused(profile, &title_id, ready)?;
        let ranked = rank_sources(
            &ready.sources,
            can_play.as_ref(),
            &settings,
            choice.as_ref(),
            ready.original_language.as_deref(),
            &refused,
        );
        let has_another =
            pick_next_candidate(&ranked, &refused, &ready.skipped_for_play(), true).is_some();
        drop(ranked);
        if has_another {
            ready.chosen_override = None;
            ready.probe_state = ProbeState::Unchecked;
            ready.probed_at = None;
        }
        Ok(has_another)
    }

    /// Goes on with a film that was on before this process began, so nobody loses their place in it.
    pub fn adopt(&self, profile: &Profile, play_id: &str, known: &KnownPlay) -> PageResult<()> {
        if known.household != profile.household || known.profile_id != profile.id {
            return Err(PageError::UnknownPlay);
        }
        let title_id = TitleId::parse(&known.title_id).ok_or(PageError::UnknownPlay)?;
        let title = self.ensure_title(&profile.household, &title_id)?;
        let expected_duration_ms = self
            .expected_duration_ms(&profile.household, &title, known.season, known.episode)?
            .or(known.duration_ms);
        let aio_item_id =
            self.resolve_aio_item_id(profile, &title_id, known.season, known.episode)?;
        let now = Instant::now();
        let mut state = locked(&self.state);
        state
            .adopted
            .retain(|_, held| now.saturating_duration_since(held.last_active_at) < SESSION_TTL);
        if state.adopted.len() >= ADOPTED_MAX {
            return Err(PageError::UnknownPlay);
        }
        state.adopted.insert(
            play_id.to_owned(),
            AdoptedPlay {
                household: profile.household.clone(),
                profile_id: profile.id.clone(),
                title_id,
                aio_item_id,
                expected_duration_ms,
                last_active_at: now,
                last_reported_ms: None,
            },
        );
        Ok(())
    }

    fn adopted(&self, profile: &Profile, play_id: &str) -> Option<AdoptedPlay> {
        let mut state = locked(&self.state);
        let held = state
            .adopted
            .get_mut(play_id)
            .filter(|held| held.household == profile.household && held.profile_id == profile.id)?;
        held.last_active_at = Instant::now();
        Some(held.clone())
    }

    /// Whether somebody is still watching a film of before this process began.
    fn note_adopted_report(&self, play_id: &str, is_watching: bool) {
        let clock_ms = self.refresher.library.store.clock_ms();
        if let Some(held) = locked(&self.state).adopted.get_mut(play_id) {
            held.last_reported_ms = is_watching.then_some(clock_ms);
        }
    }

    /// Reports start, progress, pause, stop or player failure (`failed`).
    pub fn report(&self, profile: &Profile, play_id: &str, report: PlayReport) -> PageResult<()> {
        if report.position_ms > POSITION_MS_MAX
            || report
                .duration_ms
                .is_some_and(|duration| duration > POSITION_MS_MAX)
        {
            return Err(PageError::BadRequest);
        }
        let adopted = self.adopted(profile, play_id);
        if adopted.is_some() {
            let is_watching = !matches!(report.event, ReportEvent::Stop | ReportEvent::Failed);
            self.note_adopted_report(play_id, is_watching);
        }
        if report.event == ReportEvent::Failed {
            let title_id = if let Some(adopted) = adopted {
                adopted.title_id
            } else {
                let mut state = locked(&self.state);
                let session = state
                    .sessions
                    .get_mut(play_id)
                    .filter(|session| {
                        session.household == profile.household && session.profile_id == profile.id
                    })
                    .ok_or(PageError::UnknownPlay)?;
                if session.is_keep {
                    return Err(PageError::BadRequest);
                }
                match &session.stage {
                    PlayStage::Kept(_) => {
                        session.last_active_at = Instant::now();
                        session.last_reported_at = None;
                        session.last_reported_ms = None;
                        return Ok(());
                    }
                    PlayStage::Ready(ready)
                        if matches!(
                            ready.probe_state,
                            ProbeState::Failed(FailReason::NotReady)
                        ) =>
                    {
                        return Err(PageError::BadRequest);
                    }
                    PlayStage::Ready(_)
                    | PlayStage::Failed(FailReason::NoStreams | FailReason::NotPlayable) => {
                        session.last_active_at = Instant::now();
                        session.last_reported_at = None;
                        session.last_reported_ms = None;
                        session.target.title_id.clone()
                    }
                    PlayStage::Searching
                    | PlayStage::Cancelled
                    | PlayStage::Failed(FailReason::NotReady) => {
                        return Err(PageError::BadRequest);
                    }
                }
            };
            let library = &self.refresher.library;
            library
                .keep
                .record_failed_play(&profile.id, title_id.as_str(), now_ms())?;
            library.rebuild_rows_local(profile)?;
            self.refresher.rebuild_rows_immediately(profile);
            return Ok(());
        }
        let session_kind = if adopted.is_none() {
            let state = locked(&self.state);
            state
                .sessions
                .get(play_id)
                .filter(|session| {
                    session.household == profile.household && session.profile_id == profile.id
                })
                .map(|session| (session.is_keep, matches!(session.stage, PlayStage::Kept(_))))
        } else {
            None
        };
        if matches!(session_kind, Some((true, _))) {
            return Err(PageError::BadRequest);
        }
        let Reported {
            title_id,
            aio_item_id,
            raw_msid,
            play_session_id,
            is_notice,
            expected_duration_ms,
        } = if let Some(adopted) = adopted {
            Reported {
                title_id: adopted.title_id,
                aio_item_id: adopted.aio_item_id,
                raw_msid: None,
                play_session_id: None,
                is_notice: is_notice_length(report.duration_ms, adopted.expected_duration_ms),
                expected_duration_ms: adopted.expected_duration_ms,
            }
        } else if matches!(session_kind, Some((false, true))) {
            let mut state = locked(&self.state);
            let session = state
                .sessions
                .get_mut(play_id)
                .filter(|session| {
                    session.household == profile.household && session.profile_id == profile.id
                })
                .ok_or(PageError::UnknownPlay)?;
            let now = Instant::now();
            session.last_active_at = now;
            let PlayStage::Kept(kept) = &session.stage else {
                return Err(PageError::BadRequest);
            };
            let expected_duration_ms = kept.expected_duration_ms;
            let is_notice = is_notice_length(report.duration_ms, expected_duration_ms);
            if !is_notice {
                let report_clock_ms = self.refresher.library.store.clock_ms();
                match report.event {
                    ReportEvent::Start | ReportEvent::Progress | ReportEvent::Pause => {
                        session.last_reported_at = Some(now);
                        session.last_reported_ms = Some(report_clock_ms);
                    }
                    ReportEvent::Stop | ReportEvent::Failed => {
                        session.last_reported_at = None;
                        session.last_reported_ms = None;
                    }
                }
            }
            Reported {
                title_id: session.target.title_id.clone(),
                aio_item_id: session.place_item_id.clone(),
                raw_msid: None,
                play_session_id: None,
                is_notice,
                expected_duration_ms,
            }
        } else {
            let answer = self.play_state_inner(profile, play_id, false, false)?;
            let PlayAnswer::Ready(ready_answer) = answer else {
                return Err(PageError::BadRequest);
            };
            let mut state = locked(&self.state);
            let session = state
                .sessions
                .get_mut(play_id)
                .filter(|session| {
                    session.household == profile.household && session.profile_id == profile.id
                })
                .ok_or(PageError::UnknownPlay)?;
            if session.is_keep {
                return Err(PageError::BadRequest);
            }
            let now = Instant::now();
            session.last_active_at = now;
            let (msid, play_session_id, is_notice, expected_duration_ms) = {
                let PlayStage::Ready(ready) = &session.stage else {
                    return Err(PageError::BadRequest);
                };
                let msid = ready_answer
                    .chosen
                    .as_deref()
                    .and_then(|chosen_id| {
                        ready
                            .sources
                            .iter()
                            .find(|source| source.opaque_id == chosen_id)
                    })
                    .map(|source| source.raw_msid.clone());
                (
                    msid,
                    ready.play_session_id.clone(),
                    is_notice_length(report.duration_ms, ready.expected_duration_ms),
                    ready.expected_duration_ms,
                )
            };
            if !is_notice {
                let report_clock_ms = self.refresher.library.store.clock_ms();
                match report.event {
                    ReportEvent::Start | ReportEvent::Progress | ReportEvent::Pause => {
                        session.last_reported_at = Some(now);
                        session.last_reported_ms = Some(report_clock_ms);
                    }
                    ReportEvent::Stop | ReportEvent::Failed => {
                        session.last_reported_at = None;
                        session.last_reported_ms = None;
                    }
                }
            }
            Reported {
                title_id: session.target.title_id.clone(),
                aio_item_id: session.place_item_id.clone(),
                raw_msid: msid,
                play_session_id: Some(play_session_id),
                is_notice,
                expected_duration_ms,
            }
        };
        // Two minutes of "still downloading" are no place in a film.
        if is_notice {
            return Ok(());
        }
        let path = match report.event {
            ReportEvent::Start => "/Sessions/Playing",
            ReportEvent::Progress | ReportEvent::Pause => "/Sessions/Playing/Progress",
            ReportEvent::Stop => "/Sessions/Playing/Stopped",
            ReportEvent::Failed => return Ok(()),
        };
        let is_paused = match report.event {
            ReportEvent::Pause => true,
            ReportEvent::Progress => report.is_paused.unwrap_or(false),
            ReportEvent::Start | ReportEvent::Stop | ReportEvent::Failed => false,
        };
        let mut payload = serde_json::Map::new();
        payload.insert("ItemId".to_owned(), json!(aio_item_id));
        if let Some(play_session_id) = play_session_id {
            payload.insert("PlaySessionId".to_owned(), json!(play_session_id));
        }
        payload.insert(
            "PositionTicks".to_owned(),
            json!(report.position_ms.saturating_mul(TICKS_PER_MS)),
        );
        payload.insert("IsPaused".to_owned(), json!(is_paused));
        if let Some(msid) = raw_msid {
            payload.insert("MediaSourceId".to_owned(), json!(msid));
        }
        if let Some(duration_ms) = report.duration_ms {
            payload.insert(
                "RunTimeTicks".to_owned(),
                json!(duration_ms.saturating_mul(TICKS_PER_MS)),
            );
        }
        let body = serde_json::to_vec(&payload).map_err(|_| PageError::BadRequest)?;
        let quick_fetcher = self.quick_fetchers.for_household(&profile.household);
        self.refresher
            .library
            .aio
            .send_with(
                &quick_fetcher,
                profile,
                "POST",
                path,
                "",
                Some(&body),
                JSON_BYTES_MAX,
            )
            .map_err(|_| PageError::NotReady)?;
        if report.event == ReportEvent::Start {
            self.refresher
                .library
                .keep
                .undismiss_continue(&profile.id, title_id.as_str())?;
        }
        if matches!(report.event, ReportEvent::Progress | ReportEvent::Stop)
            && report.position_ms > 0
        {
            self.refresher
                .library
                .keep
                .clear_failed_play(&profile.id, title_id.as_str())?;
        }
        if matches!(
            report.event,
            ReportEvent::Progress | ReportEvent::Pause | ReportEvent::Stop
        ) && self.refresher.library.clear_dislike_if_real_start(
            profile,
            &title_id,
            report.position_ms,
            report.duration_ms.or(expected_duration_ms),
        )? {
            self.refresher.rebuild_rows_immediately(profile);
        }
        if report.event == ReportEvent::Stop {
            self.refresher.refresh_watch_soon(profile);
        }
        let report_clock_ms = self.refresher.library.store.clock_ms();
        drop(
            self.refresher
                .library
                .store
                .note_profile_used(&profile.id, report_clock_ms),
        );
        Ok(())
    }

    /// Saves or unsaves a title for a profile at AIOStreams, and updates our copy right away.
    pub fn set_saved(
        &self,
        profile: &Profile,
        title_id: &TitleId,
        saved: bool,
    ) -> PageResult<bool> {
        let _title = self.ensure_title(&profile.household, title_id)?;
        let aio_item_id = self.resolve_aio_item_id(profile, title_id, None, None)?;
        if !is_item_id(&aio_item_id) {
            return Err(PageError::UnknownTitle);
        }
        let library = &self.refresher.library;
        let quick_fetcher = self.quick_fetchers.for_household(&profile.household);
        let path = format!("/UserFavoriteItems/{aio_item_id}");
        let method = if saved { "POST" } else { "DELETE" };
        library
            .aio
            .send_with(
                &quick_fetcher,
                profile,
                method,
                &path,
                "",
                None,
                JSON_BYTES_MAX,
            )
            .map_err(|error| match error {
                SourceError::NotFound => PageError::UnknownTitle,
                _ => PageError::NotReady,
            })?;
        let profile_lock = self.watched_profile_lock(&profile.id);
        let watch_guard = locked(&profile_lock);
        if let Some(held) = library.watch(&profile.id)? {
            let mut watch = held.body;
            watch.saved.retain(|held_id| held_id != title_id);
            if saved {
                watch.saved.insert(0, title_id.clone());
            }
            let saved_strings: Vec<String> = watch
                .saved
                .iter()
                .map(|id| id.as_str().to_owned())
                .collect();
            library
                .keep
                .sync_saved_since(&profile.id, &saved_strings, now_ms())?;
            library
                .store
                .save_part(&profile.id, crate::library::WATCH, &watch)?;
            drop(watch_guard);
            library.rebuild_rows_local(profile)?;
            self.refresher.rebuild_rows_immediately(profile);
        }
        Ok(saved)
    }

    /// Removes a movie or series from Continue watching at AIOStreams, and from our copy right away.
    pub fn remove_continue(&self, profile: &Profile, title_id: &TitleId) -> PageResult<()> {
        let title = self.ensure_title(&profile.household, title_id)?;
        let library = &self.refresher.library;
        let quick_fetcher = self.quick_fetchers.for_household(&profile.household);
        let held_watch = library.watch(&profile.id)?;
        let clear_body = br#"{"PlaybackPositionTicks":0}"#;
        match title.kind {
            Kind::Movie => {
                let aio_item_id = self.resolve_aio_item_id(profile, title_id, None, None)?;
                if !is_item_id(&aio_item_id) {
                    return Err(PageError::UnknownTitle);
                }
                let path = format!("/UserItems/{aio_item_id}/UserData");
                library
                    .aio
                    .send_with(
                        &quick_fetcher,
                        profile,
                        "POST",
                        &path,
                        "",
                        Some(clear_body),
                        JSON_BYTES_MAX,
                    )
                    .map_err(|error| match error {
                        SourceError::NotFound => PageError::UnknownTitle,
                        _ => PageError::NotReady,
                    })?;
            }
            Kind::Series => {
                if let Some(started) = held_watch
                    .as_ref()
                    .and_then(|held| held.body.place_in(title_id))
                    .filter(|started| started.episode > 0 && started.at > 0.0)
                {
                    let ep_item_id = self.resolve_aio_item_id(
                        profile,
                        title_id,
                        Some(started.season),
                        Some(started.episode),
                    )?;
                    if is_item_id(&ep_item_id) {
                        let path = format!("/UserItems/{ep_item_id}/UserData");
                        library
                            .aio
                            .send_with(
                                &quick_fetcher,
                                profile,
                                "POST",
                                &path,
                                "",
                                Some(clear_body),
                                JSON_BYTES_MAX,
                            )
                            .map_err(|_| PageError::NotReady)?;
                    }
                }
                let series_item_id = self.resolve_aio_item_id(profile, title_id, None, None)?;
                if !is_item_id(&series_item_id) {
                    return Err(PageError::UnknownTitle);
                }
                let path = format!("/UserItems/{series_item_id}/Rating");
                library
                    .aio
                    .send_with(
                        &quick_fetcher,
                        profile,
                        "POST",
                        &path,
                        "Likes=false",
                        None,
                        JSON_BYTES_MAX,
                    )
                    .map_err(|error| match error {
                        SourceError::NotFound => PageError::UnknownTitle,
                        _ => PageError::NotReady,
                    })?;
                let last_seen_ms = held_watch
                    .as_ref()
                    .and_then(|held| {
                        held.body
                            .seen
                            .iter()
                            .filter(|seen| seen.title == *title_id)
                            .map(|seen| seen.last_ms)
                            .max()
                    })
                    .unwrap_or(0);
                library.keep.dismiss_continue(
                    &profile.id,
                    title_id.as_str(),
                    crate::store::now_ms().max(last_seen_ms),
                )?;
            }
        }
        // The copy as it is now: AIOStreams took its time, and somebody may have marked something else meanwhile.
        let profile_lock = self.watched_profile_lock(&profile.id);
        let watch_guard = locked(&profile_lock);
        if let Some(held) = library.watch(&profile.id)? {
            let mut watch = held.body;
            if title.kind == Kind::Movie {
                for seen in &mut watch.seen {
                    if seen.title == *title_id && !seen.is_finished {
                        seen.position_ms = 0;
                        seen.at = 0.0;
                    }
                }
            }
            watch.started.retain(|started| started.title != *title_id);
            library
                .store
                .save_part(&profile.id, crate::library::WATCH, &watch)?;
            drop(watch_guard);
            library.rebuild_rows_local(profile)?;
            self.refresher.rebuild_rows_immediately(profile);
        }
        Ok(())
    }

    fn watched_profile_lock(&self, profile_id: &str) -> Arc<Mutex<()>> {
        let mut map = locked(&self.watched_locks);
        if let Some(lock) = map.get(profile_id) {
            return Arc::clone(lock);
        }
        let lock = Arc::new(Mutex::new(()));
        map.insert(profile_id.to_owned(), Arc::clone(&lock));
        lock
    }

    fn watched_title_lock(&self, profile_id: &str, title_id: &TitleId) -> Arc<Mutex<()>> {
        let mut map = locked(&self.watched_title_locks);
        let key = (profile_id.to_owned(), title_id.clone());
        if let Some(existing) = map.get(&key).and_then(Weak::upgrade) {
            return existing;
        }
        if map.len() >= 256 {
            map.retain(|_, weak| weak.strong_count() > 0);
        }
        let lock = Arc::new(Mutex::new(()));
        map.insert(key, Arc::downgrade(&lock));
        lock
    }

    /// Marks or unmarks a movie, whole series, single episode, up-to-episode, or exact episode set
    /// at AIOStreams with minimal API calls, updates the local watch copy immediately, and returns
    /// an exact `before` body for undo.
    pub fn set_watched(
        &self,
        profile: &Profile,
        title_id: &TitleId,
        request: WatchedRequest,
    ) -> PageResult<WatchedAnswer> {
        // Fetch metadata outside any lock so concurrent watched changes on other titles never wait.
        let title = self.ensure_title(&profile.household, title_id)?;
        let action = validate_watched_request(title.kind, &request)?;

        let library = &self.refresher.library;
        let language = self.refresher.settings(&profile.id)?.language;
        let show = if title.kind == Kind::Series {
            if let Err(crate::library::LibraryError::Store(err)) =
                library.load_show(profile, title_id, ENGLISH)
            {
                return Err(err.into());
            }
            library
                .show(&profile.household, title_id, ENGLISH)?
                .unwrap_or_default()
        } else {
            Show::default()
        };

        // Resolve AIOStreams item ids on demand (packed ids for TMDB, episode list for aio-...).
        let aio_episodes_map: HashMap<(u32, u32), String> =
            if title.kind == Kind::Series && title_id.tmdb_ref().is_none() {
                let series_item = library
                    .store
                    .item_of_title(&profile.household, title_id)?
                    .or_else(|| title_id.packed_item_id())
                    .ok_or(PageError::UnknownTitle)?;
                library
                    .aio
                    .episodes(profile, &series_item)
                    .map_err(|err| match err {
                        SourceError::NotFound => PageError::UnknownTitle,
                        _ => PageError::NotReady,
                    })?
                    .into_iter()
                    .filter_map(|item| {
                        let key = (item.parent_index_number?, item.index_number?);
                        is_item_id(&item.id).then_some((key, item.id))
                    })
                    .collect()
            } else {
                HashMap::new()
            };

        let title_lock = self.watched_title_lock(&profile.id, title_id);
        let title_guard = locked(&title_lock);

        let watch = if let Some(held) = library.watch(&profile.id)? {
            held.body
        } else {
            if library.refresh_watch(profile, &language).is_err() {
                return Err(PageError::NotReady);
            }
            library
                .watch(&profile.id)?
                .map(|held| held.body)
                .ok_or(PageError::NotReady)?
        };

        let cfg = &library.recommender;
        let ep_done_frac = cfg.completion.episode_completed_fraction;
        let aired_regular: Vec<(u32, u32)> = show
            .seasons
            .iter()
            .filter(|sec| sec.number > 0)
            .flat_map(|sec| {
                sec.episodes
                    .iter()
                    .map(move |episode| (sec.number, episode.number))
            })
            .collect();
        let aired_set: BTreeSet<(u32, u32)> = aired_regular.iter().copied().collect();

        // Snapshot current state for `before` (exact undo) and minimal-diff planning.
        let current_watched_eps: BTreeSet<(u32, u32)> = watch
            .seen
            .iter()
            .filter(|seen| {
                seen.title == *title_id && (seen.is_finished || seen.at + 1e-9 >= ep_done_frac)
            })
            .filter_map(|seen| seen.season.zip(seen.episode))
            .collect();

        let before = build_before_body(&title, &watch, &action, &current_watched_eps, cfg);

        let resolve_ep_id = |season: u32, episode: u32| -> PageResult<String> {
            if let Some(packed) = title_id.packed_episode_id(season, episode) {
                return Ok(packed);
            }
            aio_episodes_map
                .get(&(season, episode))
                .cloned()
                .ok_or(PageError::UnknownTitle)
        };

        let plan = plan_watched_calls(
            &title,
            &show,
            &watch,
            &action,
            &aired_regular,
            &aired_set,
            &current_watched_eps,
            resolve_ep_id,
            || self.resolve_aio_item_id(profile, title_id, None, None),
        )?;
        if plan.len() > WATCHED_AIO_CALLS_MAX {
            return Err(PageError::BadRequest);
        }

        // Execute AIOStreams calls; on halfway failure, re-read profile watch state and answer 503.
        let quick_fetcher = self.quick_fetchers.for_household(&profile.household);
        for (executed, call) in plan.iter().enumerate() {
            let (method, path, body_bytes) = match call {
                AioWatchedCall::MarkPlayed(item_id) => {
                    ("POST", format!("/UserPlayedItems/{item_id}"), None)
                }
                AioWatchedCall::UnmarkPlayed(item_id) => {
                    ("DELETE", format!("/UserPlayedItems/{item_id}"), None)
                }
                AioWatchedCall::PlayedUpTo(ep_item_id) => {
                    ("POST", format!("/AIOStreams/PlayedUpTo/{ep_item_id}"), None)
                }
                AioWatchedCall::SetPosition(item_id, ticks) => (
                    "POST",
                    format!("/UserItems/{item_id}/UserData"),
                    Some(
                        serde_json::to_vec(&json!({ "PlaybackPositionTicks": ticks }))
                            .map_err(|_| PageError::BadRequest)?,
                    ),
                ),
            };
            let outcome = library.aio.send_with(
                &quick_fetcher,
                profile,
                method,
                &path,
                "",
                body_bytes.as_deref(),
                JSON_BYTES_MAX,
            );
            if let Err(err) = outcome {
                if executed == 0 && matches!(err, SourceError::NotFound) {
                    return Err(PageError::UnknownTitle);
                }
                drop(library.refresh_watch(profile, &language));
                drop(library.rebuild_rows_local(profile));
                return Err(PageError::NotReady);
            }
        }

        // Merge into the latest local watch copy under the short SQLite-only profile lock.
        let now = now_ms();
        let profile_lock = self.watched_profile_lock(&profile.id);
        let is_watched = {
            let _watch_guard = locked(&profile_lock);
            let mut latest_watch = library
                .watch(&profile.id)?
                .map(|held| held.body)
                .unwrap_or(watch);
            let is_watched = apply_watched_locally(
                &mut latest_watch,
                &title,
                &show,
                &action,
                &aired_regular,
                &aired_set,
                now,
            );
            library
                .keep
                .undismiss_continue(&profile.id, title_id.as_str())?;
            library
                .store
                .save_part(&profile.id, crate::library::WATCH, &latest_watch)?;
            is_watched
        };
        drop(title_guard);
        library.rebuild_rows_local(profile)?;
        self.refresher.rebuild_rows_immediately(profile);

        Ok(WatchedAnswer {
            id: title_id.clone(),
            is_watched,
            before,
        })
    }

    /// Syncs up to 50 offline watch places to AIOStreams, skipping entries older than AIOStreams'
    /// last known look for that film or episode and marking places at 90% or more as watched.
    /// Each entry is validated independently so one malformed entry never stops the rest.
    pub fn sync_places(
        &self,
        profile: &Profile,
        raw_places: Vec<serde_json::Value>,
    ) -> PageResult<PlacesAnswer> {
        type EpisodeIdMap = HashMap<(u32, u32), String>;
        if raw_places.len() > PLACES_MAX {
            return Err(PageError::BadRequest);
        }
        let started = Instant::now();
        let deadline = started + locked(&self.probe_timing).places_deadline;
        let library = &self.refresher.library;
        let clock_now = library.store.clock_ms();
        let valid_entries: Vec<ValidPlace> = raw_places
            .into_iter()
            .filter_map(|raw| parse_valid_place(raw, clock_now))
            .collect();
        if valid_entries.is_empty() {
            return Ok(PlacesAnswer { taken: 0, older: 0 });
        }

        let language = self.refresher.settings(&profile.id)?.language;
        // Refresh watch state without holding any lock so watched actions on the TV never wait.
        let watch_changed = match library.refresh_watch(profile, &language) {
            Ok(changed) => changed,
            Err(crate::library::LibraryError::Store(err)) => return Err(err.into()),
            Err(crate::library::LibraryError::Source(_)) => return Err(PageError::NotReady),
        };
        let mut watch = library
            .watch(&profile.id)?
            .map(|held| held.body)
            .unwrap_or_default();

        let quick_fetcher = self.quick_fetchers.for_household(&profile.household);
        let mut taken: usize = 0;
        let mut older: usize = 0;
        let mut shows_cache: HashMap<TitleId, Show> = HashMap::new();
        let mut aio_episodes_cache: HashMap<TitleId, EpisodeIdMap> = HashMap::new();

        let finish_rows = |taken_count: usize, changed: bool| -> PageResult<()> {
            if taken_count > 0 {
                library.rebuild_rows_local(profile)?;
                self.refresher.rebuild_rows_immediately(profile);
                drop(library.store.note_profile_used(&profile.id, clock_now));
            } else if changed {
                library.rebuild_rows_local(profile)?;
                self.refresher.rebuild_rows_immediately(profile);
            }
            Ok(())
        };

        for entry in valid_entries {
            if Instant::now() >= deadline {
                drop(finish_rows(taken, watch_changed));
                return Err(PageError::NotReady);
            }

            // Check what AIOStreams already knows before fetching uncached titles or episode lists.
            if let Some(known_ms) =
                known_last_look_ms(&watch, &entry.title_id, entry.season, entry.episode)
                && entry.at_ms <= known_ms
            {
                older += 1;
                continue;
            }

            let title = match self.ensure_title(&profile.household, &entry.title_id) {
                Ok(title) => title,
                Err(PageError::UnknownTitle) => continue,
                Err(err) => {
                    drop(finish_rows(taken, watch_changed));
                    return Err(err);
                }
            };
            match title.kind {
                Kind::Movie if entry.season.is_some() || entry.episode.is_some() => continue,
                Kind::Series if entry.season.is_none() || entry.episode.is_none() => continue,
                Kind::Movie | Kind::Series => {}
            }

            if title.kind == Kind::Series && !shows_cache.contains_key(&entry.title_id) {
                let cached_show = library.show(&profile.household, &entry.title_id, &language)?;
                let loaded_show = if let Some(held) = cached_show {
                    held
                } else {
                    if Instant::now() >= deadline {
                        drop(finish_rows(taken, watch_changed));
                        return Err(PageError::NotReady);
                    }
                    if let Err(crate::library::LibraryError::Store(err)) =
                        library.load_show(profile, &entry.title_id, &language)
                    {
                        drop(finish_rows(taken, watch_changed));
                        return Err(err.into());
                    }
                    library
                        .show(&profile.household, &entry.title_id, &language)?
                        .unwrap_or_default()
                };
                shows_cache.insert(entry.title_id.clone(), loaded_show);
            }

            // Skip corrupt/truncated durations that cannot belong to this film or episode.
            let expected_ms =
                self.expected_duration_ms(&profile.household, &title, entry.season, entry.episode)?;
            if is_notice_length(Some(entry.duration_ms), expected_ms) {
                continue;
            }

            let item_id = if let (Some(season), Some(episode)) = (entry.season, entry.episode) {
                if let Some(packed) = entry.title_id.packed_episode_id(season, episode) {
                    packed
                } else {
                    let episodes_map = if let Some(cached) = aio_episodes_cache.get(&entry.title_id)
                    {
                        cached
                    } else {
                        let Some(series_item) = library
                            .store
                            .item_of_title(&profile.household, &entry.title_id)?
                            .or_else(|| entry.title_id.packed_item_id())
                        else {
                            continue;
                        };
                        if Instant::now() >= deadline {
                            drop(finish_rows(taken, watch_changed));
                            return Err(PageError::NotReady);
                        }
                        let loaded = match library.aio.episodes(profile, &series_item) {
                            Ok(items) => items,
                            Err(SourceError::NotFound) => continue,
                            Err(_) => {
                                drop(finish_rows(taken, watch_changed));
                                return Err(PageError::NotReady);
                            }
                        };
                        let mapped: EpisodeIdMap = loaded
                            .into_iter()
                            .filter_map(|item| {
                                let key = (item.parent_index_number?, item.index_number?);
                                is_item_id(&item.id).then_some((key, item.id))
                            })
                            .collect();
                        aio_episodes_cache
                            .entry(entry.title_id.clone())
                            .or_insert(mapped)
                    };
                    let Some(found) = episodes_map.get(&(season, episode)) else {
                        continue;
                    };
                    found.clone()
                }
            } else {
                match self.resolve_aio_item_id(profile, &entry.title_id, None, None) {
                    Ok(id) if is_item_id(&id) => id,
                    _ => continue,
                }
            };

            let Ok(played_stamp) = jiff::Timestamp::from_millisecond(entry.at_ms) else {
                continue;
            };
            let played_iso = played_stamp.to_string();

            // Hold only the per-film lock while re-checking against concurrent watched presses,
            // writing to AIOStreams, and persisting this film's update locally.
            let title_lock = self.watched_title_lock(&profile.id, &entry.title_id);
            let title_guard = locked(&title_lock);

            if Instant::now() >= deadline {
                drop(title_guard);
                drop(finish_rows(taken, watch_changed));
                return Err(PageError::NotReady);
            }

            let current_watch = library
                .watch(&profile.id)?
                .map(|held| held.body)
                .unwrap_or_default();
            if let Some(known_ms) =
                known_last_look_ms(&current_watch, &entry.title_id, entry.season, entry.episode)
                && entry.at_ms <= known_ms
            {
                watch = current_watch;
                older += 1;
                continue;
            }

            let is_finished = u128::from(entry.position_ms).saturating_mul(10)
                >= u128::from(entry.duration_ms).saturating_mul(9);
            let (path, query, body_bytes) = if is_finished {
                (
                    format!("/UserPlayedItems/{item_id}"),
                    format!("DatePlayed={}", encoded(&played_iso)),
                    None,
                )
            } else {
                let ticks = entry.position_ms.saturating_mul(TICKS_PER_MS);
                let encoded_body = serde_json::to_vec(&json!({
                    "PlaybackPositionTicks": ticks,
                    "LastPlayedDate": played_iso,
                }))
                .map_err(|_| PageError::BadRequest)?;
                (
                    format!("/UserItems/{item_id}/UserData"),
                    String::new(),
                    Some(encoded_body),
                )
            };
            let outcome = library.aio.send_with(
                &quick_fetcher,
                profile,
                "POST",
                &path,
                &query,
                body_bytes.as_deref(),
                JSON_BYTES_MAX,
            );
            if let Err(err) = outcome {
                if matches!(err, SourceError::NotFound) {
                    continue;
                }
                drop(title_guard);
                drop(finish_rows(taken, watch_changed));
                return Err(PageError::NotReady);
            }

            library
                .keep
                .undismiss_continue(&profile.id, entry.title_id.as_str())?;
            library
                .keep
                .clear_failed_play(&profile.id, entry.title_id.as_str())?;
            let _cleared_dislike = library.clear_dislike_if_real_start(
                profile,
                &entry.title_id,
                entry.position_ms,
                Some(entry.duration_ms),
            )?;

            let show = shows_cache.get(&entry.title_id);
            let profile_lock = self.watched_profile_lock(&profile.id);
            {
                let _watch_guard = locked(&profile_lock);
                let mut latest_watch = library
                    .watch(&profile.id)?
                    .map(|held| held.body)
                    .unwrap_or_default();
                apply_place_locally(&mut latest_watch, &title, show, &entry, is_finished);
                latest_watch
                    .started
                    .sort_by_key(|item| std::cmp::Reverse(item.last_ms));
                library
                    .store
                    .save_part(&profile.id, crate::library::WATCH, &latest_watch)?;
                watch = latest_watch;
            }
            drop(title_guard);
            taken += 1;
        }

        finish_rows(taken, watch_changed)?;
        Ok(PlacesAnswer { taken, older })
    }

    /// Resolves a playable live stream for a channel from the in-memory index: the first line from `asked.source`
    /// on that was not tried yet. A line that had no picture a while ago only comes when nothing else is left.
    pub fn play_live(
        &self,
        profile: &Profile,
        channel_id: &str,
        asked: &LivePlayRequest,
    ) -> PageResult<LivePlayAnswer> {
        if !is_channel_id(channel_id) {
            return Err(PageError::UnknownChannel);
        }
        let library = &self.refresher.library;
        let index = library
            .live_index(&profile.household)
            .ok_or(PageError::UnknownChannel)?;
        let channel = index.channel(channel_id).ok_or(PageError::UnknownChannel)?;
        if asked.source >= channel.sources.len() || asked.tried.len() > LIVE_TRIED_MAX {
            return Err(PageError::BadRequest);
        }
        let channel_name = channel.name.clone();
        let sources = channel.sources.clone();
        drop(index);

        let now = library.store.clock_ms();
        if asked.is_empty
            && let Some(last) = asked.tried.last()
            && let Some(item_id) = sources.get(last.source)
        {
            self.live_lines.note_empty(item_id, last.way, now);
        }
        let mut blocked_by_host: u64 = 0;
        let mut chosen: Option<(LiveLine, String)> = None;
        let mut last_resort: Option<(LiveLine, String)> = None;
        'sources: for (source, item_id) in sources.iter().enumerate().skip(asked.source) {
            if self.live_lines.is_used_up(item_id, source, &asked.tried) {
                continue;
            }
            let ways = self.live_ways(profile, item_id, &mut blocked_by_host);
            for (way, stream) in ways.into_iter().enumerate() {
                let line = LiveLine { source, way };
                if asked.tried.contains(&line) {
                    continue;
                }
                if !self.live_lines.is_empty(item_id, way, now) {
                    chosen = Some((line, stream));
                    break 'sources;
                }
                last_resort.get_or_insert((line, stream));
            }
        }
        if blocked_by_host > 0 {
            self.record_blocked_streams(&profile.household, blocked_by_host);
        }
        let (line, stream) = chosen.or(last_resort).ok_or(PageError::NotReady)?;
        Ok(LivePlayAnswer {
            id: channel_id.to_owned(),
            name: channel_name,
            stream,
            source: line.source,
            sources: sources.len(),
            way: line.way,
        })
    }

    /// The addresses AIOStreams names for one source of a channel, only those that may be handed out.
    fn live_ways(
        &self,
        profile: &Profile,
        item_id: &str,
        blocked_by_host: &mut u64,
    ) -> Vec<String> {
        if !is_item_id(item_id) {
            return Vec::new();
        }
        let library = &self.refresher.library;
        let body = json!({
            "UserId": profile.source_user,
            "SkipSubtitles": true,
        })
        .to_string();
        let Ok(reply) = library.aio.send_probe(
            &self.live_fetchers.for_household(&profile.household),
            profile,
            "POST",
            &format!("/Items/{item_id}/PlaybackInfo"),
            "",
            Some(body.as_bytes()),
            JSON_BYTES_MAX,
        ) else {
            return Vec::new();
        };
        let Ok(parsed) = serde_json::from_slice::<RawPlaybackInfo>(&reply.body) else {
            return Vec::new();
        };
        let forbidden_owned = library.aio.forbidden_url_parts(profile);
        let forbidden: Vec<&str> = forbidden_owned.iter().map(String::as_str).collect();
        let addresses = parsed
            .media_sources
            .into_iter()
            .filter_map(|raw| {
                let is_notice = raw.source_type.eq_ignore_ascii_case("Placeholder")
                    || raw
                        .aiostreams
                        .as_ref()
                        .and_then(|ext| ext.stream_type.as_deref())
                        .is_some_and(|kind| matches!(kind, "error" | "statistic"));
                if is_notice || !raw.required_http_headers.is_empty() {
                    return None;
                }
                let url = raw.path?;
                if !may_play_from(&url, &forbidden, &self.stream_hosts, blocked_by_host) {
                    return None;
                }
                Some(url)
            })
            .collect();
        let ways = live_lines::ways_of(addresses);
        self.live_lines.note_ways(item_id, ways.len());
        ways
    }

    /// Fetches an outside `WebVTT` subtitle from AIOStreams for this device's household, checks
    /// that its language and length fit the title, and aligns its timing against the file's
    /// embedded subtitle index when available.
    pub fn subtitle(&self, household: &str, sub_id: &str) -> PageResult<SubtitleWords> {
        let entry = {
            let mut state = locked(&self.state);
            let entry = state
                .subtitles
                .get(sub_id)
                .filter(|entry| entry.household == household)
                .cloned()
                .ok_or(PageError::UnknownPlay)?;
            if let Some(session) = state.sessions.get_mut(&entry.play_id) {
                session.last_active_at = Instant::now();
            }
            entry
        };
        if !is_item_id(&entry.aio_item_id) || !is_item_id(&entry.raw_msid) {
            return Err(PageError::UnknownPlay);
        }
        let library = &self.refresher.library;
        if library
            .store
            .is_bad_subtitle(household, &entry.file_key, &entry.sub_key)?
        {
            return Err(PageError::WrongSubtitle);
        }
        let now = now_ms();
        let aligned_key = format!("aligned:{}", entry.sub_key);
        let existing_fit =
            library
                .store
                .subtitle_fit(household, &entry.file_key, &entry.sub_key, now)?;

        if existing_fit == Some(FitOutcome::Moved)
            && let Some(cached) = library.store.cached_subtitle(
                household,
                &entry.file_key,
                &aligned_key,
                now - DAY_MS,
            )?
        {
            return Ok(SubtitleWords::in_time(cached));
        }
        if existing_fit == Some(FitOutcome::Right)
            && let Some(cached) = library.store.cached_subtitle(
                household,
                &entry.file_key,
                &entry.sub_key,
                now - DAY_MS,
            )?
        {
            return Ok(SubtitleWords::in_time(cached));
        }

        let raw_text = if let Some(cached) = library.store.cached_subtitle(
            household,
            &entry.file_key,
            &entry.sub_key,
            now - DAY_MS,
        )? && let Ok(text) = String::from_utf8(cached)
            && !is_message_only(&text)
        {
            text
        } else {
            let path = format!(
                "/Videos/{}/{}/Subtitles/{}/0/Stream.vtt",
                entry.aio_item_id, entry.raw_msid, entry.url_index
            );
            let query = if entry.play_session_id.is_empty() {
                String::new()
            } else {
                format!("PlaySessionId={}", encoded(&entry.play_session_id))
            };
            let subtitle_fetcher = self.subtitle_fetchers.for_household(household);
            let reply = library
                .aio
                .send_with(
                    &subtitle_fetcher,
                    &entry.profile,
                    "GET",
                    &path,
                    &query,
                    None,
                    SUBTITLE_BYTES_MAX,
                )
                .map_err(|error| match error {
                    SourceError::NotFound => PageError::UnknownPlay,
                    SourceError::SlowDown(asked) => {
                        let wait = asked
                            .unwrap_or(SUBTITLE_SLOWDOWN_DEFAULT)
                            .clamp(Duration::from_secs(1), Duration::from_secs(300));
                        subtitle_fetcher.pause_for(wait);
                        PageError::TooManyRequests(wait)
                    }
                    SourceError::Paused => match subtitle_fetcher.pause_remaining() {
                        Some((wait, true)) => PageError::TooManyRequests(wait),
                        Some((wait, false)) => PageError::NotReadyAfter(wait),
                        None => PageError::NotReadyAfter(SUBTITLE_RETRY_FALLBACK),
                    },
                    _ => {
                        let wait = subtitle_fetcher
                            .pause_remaining()
                            .map_or(SUBTITLE_RETRY_FALLBACK, |(wait, _)| wait);
                        PageError::NotReadyAfter(wait)
                    }
                })?;
            let text = String::from_utf8(reply.body)
                .map_err(|_| PageError::NotReadyAfter(SUBTITLE_RETRY_FALLBACK))?;
            let text = if is_message_only(&text) {
                let direct = number_in_message(&text)
                    .and_then(|number| self.direct_words(&entry, &number))
                    .filter(|words| !is_message_only(words));
                note(if direct.is_some() {
                    "subtitles: a message in place of the words, got them directly"
                } else {
                    "subtitles: a message in place of the words"
                });
                // Not remembered as a bad one: the next time the box may have it again.
                direct.ok_or(PageError::WrongSubtitle)?
            } else {
                text
            };
            if !check_vtt(
                &text,
                entry.language.as_deref(),
                entry.duration_ms,
                entry.is_forced,
            ) {
                library
                    .store
                    .mark_bad_subtitle(household, &entry.file_key, &entry.sub_key)?;
                return Err(PageError::WrongSubtitle);
            }
            if text.len() <= SUBTITLE_CACHE_BYTES_MAX {
                library.store.save_subtitle_cache(
                    household,
                    &entry.file_key,
                    &entry.sub_key,
                    text.as_bytes(),
                )?;
            }
            text
        };

        // Forced subtitles and short subtitles (< 20 cues) are never moved.
        if entry.is_forced || !entry.has_embedded_subs {
            return Ok(SubtitleWords::unchecked(raw_text.into_bytes()));
        }
        let cues = extract_vtt_cues(&raw_text);
        if cues.len() < MIN_CUES_TO_ALIGN {
            return Ok(SubtitleWords::unchecked(raw_text.into_bytes()));
        }

        // If this subtitle was already judged not to fit on a complete ruler, decide whether the
        // app should try another candidate or show this one as-is.
        if existing_fit == Some(FitOutcome::Refused) {
            if self.should_refuse_misaligned(&entry, now)? {
                return Err(PageError::WrongSubtitle);
            }
            return Ok(SubtitleWords::unchecked(raw_text.into_bytes()));
        }

        let forbidden = library.aio.forbidden_url_parts(&entry.profile);
        self.rulers.start_if_needed(
            &self.refresher,
            &entry.file_key,
            &entry.stream_url,
            forbidden,
            &self.stream_hosts,
        );
        let loaded = self.rulers.wait_for_ruler(&entry.file_key, &library.store);
        let kilobytes = bytes_to_kb(loaded.bytes_read);
        let Some(ruler) = loaded.ruler else {
            note(&format!(
                "subtitles: ruler={} {}KB {}ms untouched",
                loaded.status, kilobytes, loaded.read_ms
            ));
            return Ok(SubtitleWords::unchecked(raw_text.into_bytes()));
        };

        let fit_deadline = Instant::now() + RULER_WAIT;
        let Some(fit_slot) = self.rulers.acquire_fit_slot(fit_deadline) else {
            note(&format!(
                "subtitles: ruler={} {}KB {}ms untouched",
                loaded.status, kilobytes, loaded.read_ms
            ));
            return Ok(SubtitleWords::unchecked(raw_text.into_bytes()));
        };
        let fit_started = Instant::now();
        let fit = ruler.fit(&cues);
        let moved_cues = fit.is_applied().then(|| apply_fit(&cues, &fit));
        let fit_ms = u64::try_from(fit_started.elapsed().as_millis()).unwrap_or(u64::MAX);
        drop(fit_slot);
        let total_ms = loaded.read_ms.saturating_add(fit_ms);

        match &fit.how.status {
            AlignStatus::Applied => {
                let moved = moved_cues.unwrap_or_else(|| apply_fit(&cues, &fit));
                let rewritten = rewrite_vtt_cues(&raw_text, &moved).into_bytes();
                library.store.save_subtitle_fit(
                    household,
                    &entry.file_key,
                    &entry.sub_key,
                    FitOutcome::Moved,
                )?;
                if rewritten.len() <= SUBTITLE_CACHE_BYTES_MAX {
                    library.store.save_subtitle_cache(
                        household,
                        &entry.file_key,
                        &aligned_key,
                        &rewritten,
                    )?;
                }
                note(&format!(
                    "subtitles: ruler={} {}KB {}ms moved",
                    loaded.status, kilobytes, total_ms
                ));
                Ok(SubtitleWords::in_time(rewritten))
            }
            AlignStatus::AlreadyAligned { .. } => {
                library.store.save_subtitle_fit(
                    household,
                    &entry.file_key,
                    &entry.sub_key,
                    FitOutcome::Right,
                )?;
                note(&format!(
                    "subtitles: ruler={} {}KB {}ms right",
                    loaded.status, kilobytes, total_ms
                ));
                Ok(SubtitleWords::in_time(raw_text.into_bytes()))
            }
            AlignStatus::Refused { .. } => {
                // "Does not fit" may only be concluded from a complete ruler.
                if !ruler.is_complete() {
                    note(&format!(
                        "subtitles: ruler={} {}KB {}ms untouched",
                        loaded.status, kilobytes, total_ms
                    ));
                    return Ok(SubtitleWords::unchecked(raw_text.into_bytes()));
                }
                library.store.save_subtitle_fit(
                    household,
                    &entry.file_key,
                    &entry.sub_key,
                    FitOutcome::Refused,
                )?;
                note(&format!(
                    "subtitles: ruler={} {}KB {}ms refused",
                    loaded.status, kilobytes, total_ms
                ));
                if self.should_refuse_misaligned(&entry, now)? {
                    Err(PageError::WrongSubtitle)
                } else {
                    Ok(SubtitleWords::unchecked(raw_text.into_bytes()))
                }
            }
        }
    }

    /// Returns `true` if `422 wrong_subtitle` should be answered so the app moves on to the next
    /// candidate in the same language; returns `false` when this is the last candidate left or
    /// when 4 candidates of this language have already been tried automatically.
    fn should_refuse_misaligned(&self, entry: &StoredSubtitle, now: i64) -> PageResult<bool> {
        let Some(language) = entry.language.as_ref() else {
            return Ok(false);
        };
        let store = &self.refresher.library.store;
        let bad_subs = store.bad_subtitles(&entry.household, &entry.file_key)?;
        let fits = store.subtitle_fits(&entry.household, &entry.file_key, now)?;

        let mut state = locked(&self.state);
        let try_key = (
            entry.play_id.clone(),
            entry.file_key.clone(),
            language.clone(),
        );
        let tried = state.auto_sub_tries.entry(try_key).or_default();
        tried.insert(entry.sub_key.clone());
        let tries_so_far = tried.len();
        let tried_snapshot: HashSet<String> = tried.clone();
        let has_untried_other = state.subtitles.values().any(|other| {
            other.play_id == entry.play_id
                && other.household == entry.household
                && other.file_key == entry.file_key
                && !other.is_forced
                && other.language.as_deref() == Some(language.as_str())
                && other.sub_key != entry.sub_key
                && !bad_subs.contains(&other.sub_key)
                && !tried_snapshot.contains(&other.sub_key)
                && !fits.contains_key(&other.sub_key)
        });
        Ok(has_untried_other && tries_so_far < MAX_AUTO_SUB_TRIES)
    }

    // Internal helpers --------------------------------------------------------

    fn expected_duration_ms(
        &self,
        household: &str,
        title: &crate::title::Title,
        season: Option<u32>,
        episode: Option<u32>,
    ) -> PageResult<Option<u64>> {
        let minutes = match (season, episode) {
            (Some(season), Some(episode)) => self
                .refresher
                .library
                .store
                .show_for(household, &title.id)?
                .and_then(|show| {
                    show.body
                        .episode(season, episode)
                        .and_then(|entry| entry.minutes)
                }),
            _ => title.minutes,
        };
        Ok(minutes
            .filter(|mins| *mins > 0)
            .map(|mins| u64::from(mins) * 60_000))
    }

    fn ensure_title(&self, household: &str, title_id: &TitleId) -> PageResult<crate::title::Title> {
        let library = &self.refresher.library;
        match library.store.title_for(household, title_id, ENGLISH)? {
            Some(title) => Ok(title),
            None => match library.load_title(title_id) {
                Ok(()) => library
                    .store
                    .title_for(household, title_id, ENGLISH)?
                    .ok_or(PageError::UnknownTitle),
                Err(crate::library::LibraryError::Source(SourceError::NotFound)) => {
                    Err(PageError::UnknownTitle)
                }
                Err(crate::library::LibraryError::Source(_)) => {
                    Err(PageError::NotReadyAfter(Duration::from_secs(2)))
                }
                Err(crate::library::LibraryError::Store(error)) => Err(error.into()),
            },
        }
    }

    fn resolve_aio_item_id(
        &self,
        profile: &Profile,
        title_id: &TitleId,
        season: Option<u32>,
        episode: Option<u32>,
    ) -> PageResult<String> {
        let library = &self.refresher.library;
        if let (Some(season), Some(episode)) = (season, episode) {
            if let Some(packed) = title_id.packed_episode_id(season, episode) {
                return Ok(packed);
            }
            let series_item = library
                .store
                .item_of_title(&profile.household, title_id)?
                .or_else(|| title_id.packed_item_id())
                .ok_or(PageError::UnknownTitle)?;
            let episodes = library
                .aio
                .episodes(profile, &series_item)
                .map_err(|_| PageError::NotReady)?;
            return episodes
                .into_iter()
                .find(|item| {
                    item.parent_index_number == Some(season)
                        && item.index_number == Some(episode)
                        && is_item_id(&item.id)
                })
                .map(|item| item.id)
                .ok_or(PageError::UnknownTitle);
        }
        library
            .store
            .item_of_title(&profile.household, title_id)?
            .or_else(|| title_id.packed_item_id())
            .ok_or(PageError::UnknownTitle)
    }

    fn run_search(
        &self,
        profile: &Profile,
        play_id: &str,
        aio_item_id: &str,
        title_id: &TitleId,
        original_language: Option<String>,
        expected_duration_ms: Option<u64>,
        can_play: Option<&CanPlay>,
        refresh: bool,
        _enrich: bool,
        use_ahead_fetcher: bool,
        cancel: &AtomicBool,
    ) {
        let search_started = Instant::now();
        let mut outcome = self.search_until_answered(
            profile,
            play_id,
            aio_item_id,
            original_language,
            expected_duration_ms,
            refresh,
            use_ahead_fetcher,
            cancel,
        );
        let search_ms = u64::try_from(search_started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let finished_ms = self.refresher.library.store.clock_ms();
        let mut target_for_mark = PlayTarget {
            title_id: title_id.clone(),
            season: None,
            episode: None,
        };
        if let Ok(ready) = &mut outcome {
            let (is_early, is_keep, keep_file, effective_can_play, target) = {
                let state = locked(&self.state);
                match state.sessions.get(play_id) {
                    Some(session) => (
                        session.is_early,
                        session.is_keep,
                        session.keep_file.clone(),
                        session.can_play.clone(),
                        session.target.clone(),
                    ),
                    None => (
                        true,
                        false,
                        None,
                        can_play.cloned(),
                        target_for_mark.clone(),
                    ),
                }
            };
            target_for_mark = target.clone();
            if !is_early && !cancel.load(Ordering::SeqCst) {
                self.probe_ready_data(
                    profile,
                    play_id,
                    aio_item_id,
                    &target,
                    effective_can_play.as_ref(),
                    is_keep,
                    keep_file.as_deref(),
                    ready,
                    Some(cancel),
                );
            }
        }
        let mut ready_for_ruler = false;
        let mut record_no_streams = false;
        let mut mark_lookup: Option<(LookAheadOutcome, u32, bool)> = None;
        let mut guard = locked(&self.state);
        let state = &mut *guard;
        let mut remove_ahead_session = false;
        let mut ahead_result: Option<AheadOutcome> = None;
        let mut person_finished = false;
        if let Some(session) = state.sessions.get_mut(play_id) {
            target_for_mark = session.target.clone();
            let is_ahead = session.is_ahead;
            let is_cancelled = cancel.load(Ordering::SeqCst)
                || matches!(session.stage, PlayStage::Cancelled)
                || matches!(outcome, Err(SearchFail::Cancelled));
            if is_cancelled {
                session.stage = PlayStage::Cancelled;
                if is_ahead {
                    remove_ahead_session = true;
                    ahead_result = Some(AheadOutcome::Cancelled);
                } else {
                    person_finished = true;
                }
            } else {
                if !is_ahead {
                    person_finished = true;
                }
                match outcome {
                    Ok(ready) => {
                        let versions = u32::try_from(ready.sources.len()).unwrap_or(u32::MAX);
                        mark_lookup = Some((LookAheadOutcome::Ready, versions, is_ahead));
                        if !is_ahead {
                            register_subtitles(
                                &mut state.subtitles,
                                play_id,
                                profile,
                                aio_item_id,
                                &ready,
                            );
                        }
                        ready_for_ruler =
                            !session.is_early && matches!(ready.probe_state, ProbeState::Ready);
                        session.stage = PlayStage::Ready(Box::new(ready));
                        if is_ahead {
                            ahead_result = Some(AheadOutcome::Finished(LookAheadOutcome::Ready));
                        }
                    }
                    Err(fail) => {
                        let (reason, recorded) = match fail {
                            SearchFail::NoStreams => {
                                (FailReason::NoStreams, Some(LookAheadOutcome::Nothing))
                            }
                            SearchFail::NotInTime => {
                                (FailReason::NotReady, Some(LookAheadOutcome::NotInTime))
                            }
                            SearchFail::Refused | SearchFail::Cancelled => {
                                (FailReason::NotReady, None)
                            }
                        };
                        if !session.is_keep
                            && let Some(la_outcome) = recorded
                        {
                            mark_lookup = Some((la_outcome, 0, is_ahead));
                        }
                        if is_ahead {
                            remove_ahead_session = true;
                            ahead_result = Some(match recorded {
                                Some(la_outcome) => AheadOutcome::Finished(la_outcome),
                                None => AheadOutcome::Refused,
                            });
                        } else {
                            if !session.is_early
                                && !session.is_keep
                                && reason == FailReason::NoStreams
                            {
                                record_no_streams = true;
                            }
                            session.stage = PlayStage::Failed(reason);
                        }
                    }
                }
            }
        }
        if person_finished {
            state
                .last_person_search_ms
                .insert(profile.household.clone(), finished_ms);
        }
        if remove_ahead_session {
            state.sessions.remove(play_id);
            state.subtitles.retain(|_, entry| entry.play_id != play_id);
            state
                .auto_sub_tries
                .retain(|(entry_play, _, _), _| entry_play != play_id);
        }
        drop(guard);
        self.changed.notify_all();
        if let Some((la_outcome, versions, by_ahead)) = mark_lookup {
            drop(self.refresher.library.store.record_look_ahead(
                &profile.household,
                &target_for_mark.title_id,
                target_for_mark.season,
                target_for_mark.episode,
                finished_ms,
                la_outcome,
                search_ms,
                versions,
                by_ahead,
                self.look_ahead_due_ms,
            ));
            if by_ahead && let Some(diary) = self.diary.get() {
                diary.record_look_ahead(
                    &profile.household,
                    target_for_mark.title_id.as_str(),
                    target_for_mark.season,
                    target_for_mark.episode,
                    la_outcome.as_str(),
                    search_ms,
                    versions,
                    finished_ms,
                );
            }
        }
        if use_ahead_fetcher {
            {
                let mut state = locked(&self.state);
                state
                    .ahead_outcome
                    .entry(play_id.to_owned())
                    .or_insert_with(|| ahead_result.unwrap_or(AheadOutcome::Shared));
            }
            self.changed.notify_all();
        }
        if record_no_streams {
            let library = &self.refresher.library;
            drop(
                library
                    .keep
                    .record_failed_play(&profile.id, title_id.as_str(), now_ms()),
            );
            drop(library.rebuild_rows_local(profile));
            self.refresher.rebuild_rows_immediately(profile);
        }
        if ready_for_ruler {
            drop(self.play_state_inner(profile, play_id, true, false));
        }
    }

    /// Asks again while the list comes back empty, whenever it is this title's turn. `NoStreams` means that there is
    /// nothing, and `NotInTime` that no answer came in time.
    fn search_until_answered(
        &self,
        profile: &Profile,
        play_id: &str,
        aio_item_id: &str,
        original_language: Option<String>,
        expected_duration_ms: Option<u64>,
        refresh: bool,
        use_ahead_fetcher: bool,
        cancel: &AtomicBool,
    ) -> Result<ReadyData, SearchFail> {
        let timing = *locked(&self.probe_timing);
        let started = Instant::now();
        let is_pressed = || {
            let state = locked(&self.state);
            let session = state.sessions.get(play_id);
            session.is_some_and(|session| !session.is_early)
        };
        let mut asked = 0_u32;
        let mut quick_empties = 0_u32;
        let mut has_run_out = false;
        while let Some(turn) = self.turns.next(
            aio_item_id,
            started + timing.search_patience,
            cancel,
            is_pressed,
        ) {
            let asked_at = Instant::now();
            let outcome = self.search_upstream(
                profile,
                play_id,
                aio_item_id,
                original_language.clone(),
                expected_duration_ms,
                refresh || asked > 0,
                use_ahead_fetcher,
                cancel,
            );
            asked += 1;
            let is_late = asked_at.elapsed() >= timing.search_ran_out_after;
            match outcome {
                Ok(_) => {
                    turn.answered();
                    if has_run_out {
                        let took = started.elapsed().as_secs();
                        note(&format!(
                            "play: the list came after {asked} looks, {took} s"
                        ));
                    }
                    return outcome.and_then(|ready| {
                        if cancel.load(Ordering::SeqCst) {
                            return Err(SearchFail::Cancelled);
                        }
                        Ok(ready)
                    });
                }
                // The cloud goes on with a list that nobody waits for, also when somebody left meanwhile.
                Err(reason) if is_late => {
                    turn.ran_out();
                    has_run_out = true;
                    if reason != SearchFail::NoStreams {
                        return outcome;
                    }
                }
                Err(SearchFail::NoStreams) => {
                    turn.was_empty();
                    quick_empties += 1;
                    // A cloud that is busy with too much refuses just as quickly as it says that there is nothing.
                    let believed_after = if has_run_out { 3 } else { 2 };
                    if quick_empties >= believed_after {
                        return outcome;
                    }
                }
                Err(_) => return outcome,
            }
        }
        if cancel.load(Ordering::SeqCst) {
            return Err(SearchFail::Cancelled);
        }
        if asked > 0 {
            note(&format!("play: no list of versions after {asked} looks"));
        }
        Err(SearchFail::NotInTime)
    }

    fn search_upstream(
        &self,
        profile: &Profile,
        play_id: &str,
        aio_item_id: &str,
        original_language: Option<String>,
        expected_duration_ms: Option<u64>,
        refresh: bool,
        use_ahead_fetcher: bool,
        cancel: &AtomicBool,
    ) -> Result<ReadyData, SearchFail> {
        let library = &self.refresher.library;
        let known_languages = library.languages().unwrap_or_else(|_| Vec::new());
        let body = serde_json::to_vec(&json!({
            "UserId": profile.source_user,
            "Fresh": !refresh,
            "Refresh": refresh,
            "SkipSubtitles": true,
            "AllVersions": true,
            "DeviceProfile": {
                "SubtitleProfiles": [{ "Format": "vtt", "Method": "External" }]
            }
        }))
        .map_err(|_| SearchFail::NotInTime)?;
        let path = format!("/Items/{aio_item_id}/PlaybackInfo");
        let reply = if use_ahead_fetcher {
            let ahead_fetcher = self.ahead_fetchers.for_household(&profile.household);
            library.aio.send_probe(
                &ahead_fetcher,
                profile,
                "POST",
                &path,
                "",
                Some(&body),
                JSON_BYTES_MAX,
            )
        } else {
            let search_fetcher = self.search_fetchers.for_household(&profile.household);
            library.aio.send_with(
                &search_fetcher,
                profile,
                "POST",
                &path,
                "",
                Some(&body),
                JSON_BYTES_MAX,
            )
        }
        .map_err(|error| {
            note(&format!("play: {error}"));
            if cancel.load(Ordering::SeqCst) {
                SearchFail::Cancelled
            } else if is_upstream_refusal(&error) {
                SearchFail::Refused
            } else {
                SearchFail::NotInTime
            }
        })?;
        let parsed: RawPlaybackInfo =
            serde_json::from_slice(&reply.body).map_err(|_| SearchFail::NotInTime)?;
        let forbidden_owned = library.aio.forbidden_url_parts(profile);
        let forbidden: Vec<&str> = forbidden_owned.iter().map(String::as_str).collect();
        let mut sources = Vec::new();
        let mut blocked_by_host: u64 = 0;
        for (order, raw) in parsed
            .media_sources
            .into_iter()
            .take(SOURCES_MAX)
            .enumerate()
        {
            if let Some(source) = parse_source(
                &library.keep,
                &profile.household,
                play_id,
                order,
                raw,
                &known_languages,
                &forbidden,
                &self.stream_hosts,
                &mut blocked_by_host,
            ) {
                sources.push(source);
            }
        }
        if blocked_by_host > 0 {
            self.record_blocked_streams(&profile.household, blocked_by_host);
        }
        if sources.is_empty() {
            return Err(SearchFail::NoStreams);
        }
        // Nobody waits any more, but that the list is there still says that the cloud is done with it.
        let parts = if cancel.load(Ordering::SeqCst) {
            Vec::new()
        } else {
            self.parts_of(profile, play_id, aio_item_id)
        };
        Ok(ReadyData {
            play_session_id: parsed.play_session_id,
            original_language,
            expected_duration_ms,
            parts,
            sources,
            chosen_override: None,
            broken_for_play: HashSet::new(),
            stalled_for_play: HashSet::new(),
            given_up_on: Vec::new(),
            refused_here: HashSet::new(),
            let_go: None,
            probe_state: ProbeState::Unchecked,
            probed_at: None,
            finished_at: Instant::now(),
            finished_clock_ms: library.store.clock_ms(),
            prepared: HashMap::new(),
            next_checked_ms: HashMap::new(),
            switch_gen: 0,
        })
    }

    /// Probes the chosen file (and automatic fallbacks on `/static/` errors or downloading instant
    /// files) for an active non-early play session whose `probe_state` is `Unchecked`.
    fn probe_current_play(
        &self,
        profile: &Profile,
        play_id: &str,
        charge_budget: bool,
    ) -> PageResult<()> {
        let (aio_item_id, target, can_play, is_keep, keep_file, mut ready) = {
            let state = locked(&self.state);
            let session = state
                .sessions
                .get(play_id)
                .filter(|session| {
                    session.household == profile.household && session.profile_id == profile.id
                })
                .ok_or(PageError::UnknownPlay)?;
            if session.is_early {
                return Ok(());
            }
            let PlayStage::Ready(ready) = &session.stage else {
                return Ok(());
            };
            if !matches!(ready.probe_state, ProbeState::Unchecked) {
                return Ok(());
            }
            if charge_budget
                && !self
                    .choose_by_household
                    .allows(profile.household.clone(), Instant::now())
            {
                return Err(PageError::TooManyRequests(Duration::from_secs(3)));
            }
            (
                session.aio_item_id.clone(),
                session.target.clone(),
                session.can_play.clone(),
                session.is_keep,
                session.keep_file.clone(),
                (**ready).clone(),
            )
        };
        self.probe_ready_data(
            profile,
            play_id,
            &aio_item_id,
            &target,
            can_play.as_ref(),
            is_keep,
            keep_file.as_deref(),
            &mut ready,
            None,
        );
        let mut guard = locked(&self.state);
        let state = &mut *guard;
        if let Some(session) = state.sessions.get_mut(play_id)
            && matches!(session.stage, PlayStage::Ready(_))
        {
            register_subtitles(&mut state.subtitles, play_id, profile, &aio_item_id, &ready);
            session.stage = PlayStage::Ready(Box::new(ready));
        }
        Ok(())
    }

    /// Probes ready candidates for a `"keep": true` download: only `is_instant` versions playable
    /// on this device, ordered for keeping (or strictly the requested `keep_file` by `reject_key`).
    /// Never probes uncached versions and never enters `Fetching`.
    fn probe_keep_ready_data(
        &self,
        profile: &Profile,
        play_id: &str,
        aio_item_id: &str,
        target: &PlayTarget,
        can_play: Option<&CanPlay>,
        keep_file: Option<&str>,
        ready: &mut ReadyData,
        cancel: Option<&AtomicBool>,
    ) {
        let library = &self.refresher.library;
        let settings = self
            .refresher
            .settings(&profile.id)
            .unwrap_or_else(|_| Settings::at_first(ENGLISH));
        let known_languages = library.languages().unwrap_or_else(|_| Vec::new());
        let choice = TitleChoice::of(&library.keep, &profile.id, &target.title_id)
            .ok()
            .filter(|choice| !choice.is_empty());
        let timing = *locked(&self.probe_timing);

        let mut skipped: HashSet<String> = HashSet::new();
        let mut failed_probes: usize = 0;

        loop {
            if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
                return;
            }
            let ranked = rank_keep_sources(
                &ready.sources,
                can_play,
                &settings,
                choice.as_ref(),
                ready.original_language.as_deref(),
                ready.expected_duration_ms,
            );
            let candidate_id = ranked
                .iter()
                .find(|item| {
                    !skipped.contains(&item.source.opaque_id)
                        && keep_file.is_none_or(|wanted| item.source.reject_key == wanted)
                })
                .map(|item| item.source.opaque_id.clone());

            let Some(chosen_id) = candidate_id else {
                let any_playable = keep_file.is_none()
                    && failed_probes == 0
                    && ready
                        .sources
                        .iter()
                        .any(|source| evaluate_source(source, can_play).is_some());
                let reason = if keep_file.is_none() && failed_probes == 0 && !any_playable {
                    FailReason::NotPlayable
                } else {
                    FailReason::NoStreams
                };
                ready.chosen_override = None;
                ready.probe_state = ProbeState::Failed(reason);
                ready.probed_at = Some(Instant::now());
                return;
            };
            if failed_probes >= BROKEN_FILES_TRY_MAX {
                ready.chosen_override = None;
                ready.probe_state = ProbeState::Failed(FailReason::NoStreams);
                ready.probed_at = Some(Instant::now());
                return;
            }
            let Some((stream_url, enriched)) = ready
                .sources
                .iter()
                .find(|source| source.opaque_id == chosen_id)
                .map(|source| (source.stream_url.clone(), source.enriched))
            else {
                ready.chosen_override = None;
                ready.probe_state = ProbeState::Failed(FailReason::NoStreams);
                ready.probed_at = Some(Instant::now());
                return;
            };

            match library.aio.probe_stream_url(&stream_url, timing.timeout) {
                StreamProbe::Film => {
                    if !enriched
                        && !cancel.is_some_and(|flag| flag.load(Ordering::SeqCst))
                        && let Some(slot) = ready
                            .sources
                            .iter_mut()
                            .find(|source| source.opaque_id == chosen_id)
                    {
                        let _enriched = self.enrich_source(
                            profile,
                            play_id,
                            aio_item_id,
                            &known_languages,
                            slot,
                        );
                    }
                    let still_playable = ready
                        .sources
                        .iter()
                        .find(|source| source.opaque_id == chosen_id)
                        .is_some_and(|source| evaluate_source(source, can_play).is_some());
                    if !still_playable {
                        skipped.insert(chosen_id);
                        failed_probes += 1;
                        ready.chosen_override = None;
                        continue;
                    }
                    ready.sync_active_play_session_id(&chosen_id);
                    ready.chosen_override = Some(chosen_id);
                    ready.probe_state = ProbeState::Ready;
                    ready.probed_at = Some(Instant::now());
                    return;
                }
                StreamProbe::Broken | StreamProbe::Downloading => {
                    skipped.insert(chosen_id);
                    failed_probes += 1;
                    ready.chosen_override = None;
                }
            }
        }
    }

    /// Probes AIOStreams' own `/api/v1/...` play addresses before handing back `ready`:
    /// - `/static/<other>.mp4`: skip for this play only (not remembered as rejected), up to 4 files.
    /// - `/static/downloading.mp4` for an instant file: try the next instant file first, up to 3.
    /// - For a non-instant file, start only one download.
    fn probe_ready_data(
        &self,
        profile: &Profile,
        play_id: &str,
        aio_item_id: &str,
        target: &PlayTarget,
        can_play: Option<&CanPlay>,
        is_keep: bool,
        keep_file: Option<&str>,
        ready: &mut ReadyData,
        cancel: Option<&AtomicBool>,
    ) {
        if is_keep {
            self.probe_keep_ready_data(
                profile,
                play_id,
                aio_item_id,
                target,
                can_play,
                keep_file,
                ready,
                cancel,
            );
            return;
        }
        let library = &self.refresher.library;
        let settings = self
            .refresher
            .settings(&profile.id)
            .unwrap_or_else(|_| Settings::at_first(ENGLISH));
        let known_languages = library.languages().unwrap_or_else(|_| Vec::new());
        let choice = TitleChoice::of(&library.keep, &profile.id, &target.title_id)
            .ok()
            .filter(|choice| !choice.is_empty());
        // When keep.db cannot be read, what was refused in this play still counts.
        let refused = self
            .refused(profile, &target.title_id, ready)
            .unwrap_or_else(|_| Refused {
                here: ready.refused_here.clone(),
                kept: HashMap::new(),
            });
        let timing = *locked(&self.probe_timing);

        let mut broken_tried: usize = 0;
        let mut instant_downloading: Vec<String> = Vec::new();
        let mut explicit_id = ready.chosen_override.clone();

        loop {
            if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
                return;
            }
            let ranked = rank_sources(
                &ready.sources,
                can_play,
                &settings,
                choice.as_ref(),
                ready.original_language.as_deref(),
                &refused,
            );
            if ranked.is_empty() {
                ready.probe_state = ProbeState::Ready;
                ready.probed_at = Some(Instant::now());
                return;
            }

            let skip = ready.skipped_for_play();
            let ready_one = ready.next_ready_candidate(&ranked, &refused);
            let candidate_id = if let Some(wanted) = explicit_id.take()
                && ranked.iter().any(|item| item.source.opaque_id == wanted)
            {
                Some(wanted)
            } else if !instant_downloading.is_empty() {
                if instant_downloading.len() >= INSTANT_DOWNLOADING_TRY_MAX
                    || broken_tried >= BROKEN_FILES_TRY_MAX
                {
                    None
                } else {
                    let mut instant_skip = skip;
                    instant_skip.extend(instant_downloading.iter().cloned());
                    pick_next_candidate(&ranked, &refused, &instant_skip, true)
                }
            } else if broken_tried >= BROKEN_FILES_TRY_MAX {
                ready.probe_state = ProbeState::AllBroken;
                ready.probed_at = Some(Instant::now());
                return;
            } else if ready_one.is_some() {
                ready_one
            } else {
                pick_next_candidate(&ranked, &refused, &skip, false)
            };

            let Some(chosen_id) = candidate_id else {
                let now = Instant::now();
                if let Some(first_dl) = instant_downloading.first().cloned() {
                    ready.chosen_override = Some(first_dl.clone());
                    ready.probe_state = ProbeState::Fetching(Box::new(FetchingState::new(
                        first_dl,
                        instant_downloading,
                        now,
                    )));
                } else if !ready.broken_for_play.is_empty() {
                    ready.probe_state = ProbeState::AllBroken;
                } else {
                    ready.probe_state = ProbeState::Ready;
                }
                ready.probed_at = Some(now);
                return;
            };

            let Some((stream_url, is_instant, enriched)) = ready
                .sources
                .iter()
                .find(|source| source.opaque_id == chosen_id)
                .map(|source| {
                    (
                        source.stream_url.clone(),
                        source.is_instant,
                        source.enriched,
                    )
                })
            else {
                ready.probe_state = ProbeState::Ready;
                ready.probed_at = Some(Instant::now());
                return;
            };

            let clock_now = library.store.clock_ms();
            if ready.is_next_fresh(&chosen_id, clock_now) {
                if let Some(prepared) = ready.prepared.remove(&chosen_id)
                    && let Some(slot) = ready
                        .sources
                        .iter_mut()
                        .find(|source| source.opaque_id == chosen_id)
                {
                    *slot = prepared.source;
                }
                let needs_enrich = ready
                    .sources
                    .iter()
                    .find(|source| source.opaque_id == chosen_id)
                    .is_some_and(|source| !source.enriched);
                if needs_enrich
                    && !cancel.is_some_and(|flag| flag.load(Ordering::SeqCst))
                    && let Some(slot) = ready
                        .sources
                        .iter_mut()
                        .find(|source| source.opaque_id == chosen_id)
                {
                    let _enriched =
                        self.enrich_source(profile, play_id, aio_item_id, &known_languages, slot);
                }
                let still_playable = ready
                    .sources
                    .iter()
                    .find(|source| source.opaque_id == chosen_id)
                    .is_some_and(|source| evaluate_source(source, can_play).is_some());
                if !still_playable {
                    ready.clear_next_mark(&chosen_id);
                    ready.chosen_override = None;
                    continue;
                }
                ready.sync_active_play_session_id(&chosen_id);
                ready.chosen_override = Some(chosen_id);
                ready.probe_state = ProbeState::Ready;
                ready.probed_at = Some(Instant::now());
                return;
            }
            ready.clear_next_mark(&chosen_id);

            // The source only starts fetching such a file when it is asked for, and that takes longer.
            let patience = if is_instant {
                timing.timeout
            } else {
                timing.timeout * 2
            };
            match library.aio.probe_stream_url(&stream_url, patience) {
                StreamProbe::Film => {
                    if !enriched
                        && !cancel.is_some_and(|flag| flag.load(Ordering::SeqCst))
                        && let Some(slot) = ready
                            .sources
                            .iter_mut()
                            .find(|source| source.opaque_id == chosen_id)
                    {
                        let _enriched = self.enrich_source(
                            profile,
                            play_id,
                            aio_item_id,
                            &known_languages,
                            slot,
                        );
                    }
                    // Looking inside the file can reveal a codec this device cannot play: try the
                    // next version in the same loop instead of handing out an unprobed source.
                    let still_playable = ready
                        .sources
                        .iter()
                        .find(|source| source.opaque_id == chosen_id)
                        .is_some_and(|source| evaluate_source(source, can_play).is_some());
                    if !still_playable {
                        ready.chosen_override = None;
                        continue;
                    }
                    ready.sync_active_play_session_id(&chosen_id);
                    ready.chosen_override = Some(chosen_id);
                    ready.probe_state = ProbeState::Ready;
                    ready.probed_at = Some(Instant::now());
                    return;
                }
                StreamProbe::Broken => {
                    ready.clear_next_mark(&chosen_id);
                    ready.broken_for_play.insert(chosen_id);
                    ready.chosen_override = None;
                    broken_tried += 1;
                }
                StreamProbe::Downloading => {
                    ready.clear_next_mark(&chosen_id);
                    if is_instant {
                        instant_downloading.push(chosen_id);
                    } else {
                        let now = Instant::now();
                        ready.chosen_override = Some(chosen_id.clone());
                        ready.probe_state = ProbeState::Fetching(Box::new(FetchingState::new(
                            chosen_id.clone(),
                            vec![chosen_id],
                            now,
                        )));
                        ready.probed_at = Some(now);
                        return;
                    }
                }
            }
        }
    }

    /// Handles `GET /api/play/{id}` while a file is still being fetched: asks AIOStreams once a minute
    /// whether it is there by now.
    fn poll_fetching(
        &self,
        profile: &Profile,
        play_id: &str,
        allow_ruler: bool,
    ) -> PageResult<PlayAnswer> {
        let library = &self.refresher.library;
        let timing = *locked(&self.probe_timing);
        let known_languages = library.languages().unwrap_or_else(|_| Vec::new());

        let (aio_item_id, can_play, file_id, stream_url, still_fetching) = {
            let mut state = locked(&self.state);
            let session = state
                .sessions
                .get_mut(play_id)
                .filter(|session| {
                    session.household == profile.household && session.profile_id == profile.id
                })
                .ok_or(PageError::UnknownPlay)?;
            let now = Instant::now();
            session.last_active_at = now;
            let PlayStage::Ready(ready) = &mut session.stage else {
                return Err(PageError::UnknownPlay);
            };
            let ProbeState::Fetching(fetching) = &mut ready.probe_state else {
                drop(state);
                return self.play_state_inner(profile, play_id, allow_ruler, false);
            };
            let still_fetching = PlayAnswer::Fetching {
                id: play_id.to_owned(),
                since: fetching.since_ms,
                instead: None,
            };
            let is_due = now.saturating_duration_since(fetching.last_probe) >= timing.reprobe_every;
            if fetching.probing || !is_due {
                return Ok(still_fetching);
            }
            let stream_url = ready
                .sources
                .iter()
                .find(|source| source.opaque_id == fetching.file_id)
                .map(|source| source.stream_url.clone())
                .unwrap_or_default();
            if stream_url.is_empty() {
                return Ok(still_fetching);
            }
            if !self
                .choose_by_household
                .allows(profile.household.clone(), now)
            {
                return Err(PageError::TooManyRequests(Duration::from_secs(3)));
            }
            fetching.probing = true;
            fetching.last_probe = now;
            (
                session.aio_item_id.clone(),
                session.can_play.clone(),
                fetching.file_id.clone(),
                stream_url,
                still_fetching,
            )
        };

        let mut probing_guard = ProbingResetGuard {
            playback: self,
            play_id: play_id.to_owned(),
            active: true,
        };

        match library.aio.probe_stream_url(&stream_url, timing.timeout) {
            StreamProbe::Film => {
                if self.finish_probed_film(
                    profile,
                    play_id,
                    &aio_item_id,
                    &known_languages,
                    can_play.as_ref(),
                    &file_id,
                ) {
                    probing_guard.active = false;
                    return self.play_state_inner(profile, play_id, allow_ruler, false);
                }
                {
                    let mut state = locked(&self.state);
                    if let Some(session) = state.sessions.get_mut(play_id)
                        && let PlayStage::Ready(ready) = &mut session.stage
                    {
                        ready.clear_next_mark(&file_id);
                        ready.switch_gen = ready.switch_gen.wrapping_add(1);
                        ready.chosen_override = None;
                        ready.probe_state = ProbeState::Unchecked;
                        ready.probed_at = None;
                    }
                }
                probing_guard.active = false;
                self.probe_current_play(profile, play_id, false)?;
                self.play_state_inner(profile, play_id, allow_ruler, false)
            }
            StreamProbe::Broken => {
                {
                    let mut state = locked(&self.state);
                    if let Some(session) = state.sessions.get_mut(play_id)
                        && let PlayStage::Ready(ready) = &mut session.stage
                    {
                        ready.clear_next_mark(&file_id);
                        ready.switch_gen = ready.switch_gen.wrapping_add(1);
                        ready.broken_for_play.insert(file_id);
                        ready.chosen_override = None;
                        ready.probe_state = ProbeState::Unchecked;
                        ready.probed_at = None;
                    }
                }
                probing_guard.active = false;
                self.probe_current_play(profile, play_id, false)?;
                self.play_state_inner(profile, play_id, allow_ruler, false)
            }
            StreamProbe::Downloading => {
                {
                    let mut state = locked(&self.state);
                    if let Some(session) = state.sessions.get_mut(play_id)
                        && let PlayStage::Ready(ready) = &mut session.stage
                    {
                        ready.clear_next_mark(&file_id);
                        if let ProbeState::Fetching(fetching) = &mut ready.probe_state {
                            fetching.probing = false;
                            ready.probed_at = Some(Instant::now());
                        }
                    }
                }
                probing_guard.active = false;
                Ok(still_fetching)
            }
        }
    }

    /// What is known about this episode here, and what only AIOStreams knows. It mostly knows anime, and asks others
    /// about it first, so nobody waits for that when the intro is already known.
    fn parts_of(&self, profile: &Profile, play_id: &str, aio_item_id: &str) -> Vec<VideoPart> {
        let target = locked(&self.state)
            .sessions
            .get(play_id)
            .map(|session| session.target.clone());
        let mut parts = target.map_or_else(Vec::new, |target| {
            self.known_parts(&profile.household, &target)
                .unwrap_or_else(|error| {
                    note(&format!("play: the intros cannot be read: {error}"));
                    Vec::new()
                })
        });
        if parts.iter().any(|part| part.kind == PartKind::Intro) {
            return parts;
        }
        let known: Vec<PartKind> = parts.iter().map(|part| part.kind).collect();
        parts.extend(
            self.fetch_segments(profile, aio_item_id)
                .into_iter()
                .filter(|part| !known.contains(&part.kind)),
        );
        parts.sort_by_key(|part| part.start_ms);
        parts
    }

    /// The words an add-on of the box could not get, from where it wanted to get them.
    fn direct_words(&self, entry: &StoredSubtitle, number: &str) -> Option<String> {
        let target = locked(&self.state)
            .sessions
            .get(&entry.play_id)?
            .target
            .clone();
        let library = &self.refresher.library;
        let title = library
            .store
            .title_for(&entry.household, &target.title_id, ENGLISH)
            .ok()??;
        let of = WordsOf {
            imdb_id: title.imdb_id.as_deref()?,
            episode: target.season.zip(target.episode),
        };
        library.direct_words.read(&of, number)
    }

    fn known_parts(&self, household: &str, target: &PlayTarget) -> StoreResult<Vec<VideoPart>> {
        let store = &self.refresher.library.store;
        let title = store.title_for(household, &target.title_id, ENGLISH)?;
        match title.and_then(|title| title.imdb_id) {
            Some(imdb_id) => store.known_parts(
                &imdb_id,
                target.season.unwrap_or(0),
                target.episode.unwrap_or(0),
            ),
            None => Ok(Vec::new()),
        }
    }

    fn fetch_segments(&self, profile: &Profile, aio_item_id: &str) -> Vec<VideoPart> {
        let path = format!("/MediaSegments/{aio_item_id}");
        let quick_fetcher = self.quick_fetchers.for_household(&profile.household);
        let Ok(reply) = self.refresher.library.aio.send_with(
            &quick_fetcher,
            profile,
            "GET",
            &path,
            "",
            None,
            JSON_BYTES_MAX,
        ) else {
            return Vec::new();
        };
        let Ok(raw) = serde_json::from_slice::<RawSegments>(&reply.body) else {
            return Vec::new();
        };
        let mut parts: Vec<VideoPart> = raw
            .items
            .into_iter()
            .filter_map(|item| {
                let kind = match item.segment_type.as_str() {
                    "Intro" => PartKind::Intro,
                    "Recap" => PartKind::Recap,
                    "Outro" => PartKind::Credits,
                    "Preview" => PartKind::Preview,
                    "Commercial" => PartKind::Ads,
                    _ => return None,
                };
                let start_ms = u64::try_from(item.start_ticks).ok()? / TICKS_PER_MS;
                let end_ms = u64::try_from(item.end_ticks).ok()? / TICKS_PER_MS;
                (end_ms > start_ms).then_some(VideoPart {
                    kind,
                    start_ms,
                    end_ms,
                })
            })
            .take(PARTS_MAX)
            .collect();
        parts.sort_by_key(|part| part.start_ms);
        parts
    }

    /// Asks AIOStreams for probed tracks and add-on subtitles for one file, storing its own
    /// `PlaySessionId` on the source without touching the session id of whatever else is playing.
    /// Returns `true` when already enriched or when AIOStreams answered with the matching source.
    fn enrich_source(
        &self,
        profile: &Profile,
        play_id: &str,
        aio_item_id: &str,
        known_languages: &[Language],
        source: &mut InternalSource,
    ) -> bool {
        if source.enriched {
            return true;
        }
        source.enriched = true;
        let Ok(body) = serde_json::to_vec(&json!({
            "UserId": profile.source_user,
            "MediaSourceId": source.raw_msid,
            "IsPlayback": true,
            "DeviceProfile": {
                "SubtitleProfiles": [{ "Format": "vtt", "Method": "External" }]
            }
        })) else {
            return false;
        };
        let path = format!("/Items/{aio_item_id}/PlaybackInfo");
        let quick_fetcher = self.quick_fetchers.for_household(&profile.household);
        let Ok(reply) = self.refresher.library.aio.send_with(
            &quick_fetcher,
            profile,
            "POST",
            &path,
            "",
            Some(&body),
            JSON_BYTES_MAX,
        ) else {
            return false;
        };
        let Ok(parsed) = serde_json::from_slice::<RawPlaybackInfo>(&reply.body) else {
            return false;
        };
        let Some(matched) = parsed.media_sources.into_iter().find(|raw| {
            raw.aiostreams
                .as_ref()
                .and_then(|ext| ext.id.as_deref())
                .unwrap_or(&raw.id)
                == source.raw_msid
                || raw.id == source.raw_msid
        }) else {
            return false;
        };
        if !parsed.play_session_id.is_empty() {
            source.play_session_id = Some(parsed.play_session_id);
        }
        if let Some(duration_ms) = runtime_ticks_to_ms(matched.run_time_ticks) {
            source.duration_ms = Some(duration_ms);
        }
        if let Some(size) = matched
            .size
            .or_else(|| matched.aiostreams.as_ref().and_then(|ext| ext.size))
            .filter(|bytes| *bytes > 0)
        {
            source.size_bytes = Some(size);
        }
        if let Some(container) = matched.container.as_deref().and_then(normalize_container) {
            source.container = Some(container);
        }
        let video = matched
            .media_streams
            .iter()
            .find(|stream| stream.stream_type == "Video");
        if let Some(codec) = video
            .and_then(|stream| stream.codec.as_deref())
            .or_else(|| {
                matched
                    .aiostreams
                    .as_ref()
                    .and_then(|ext| ext.encode.as_deref())
            })
            .and_then(normalize_video_codec)
        {
            source.video_codec = Some(codec);
        }
        if let Some(height) = video.and_then(|stream| stream.height) {
            source.height = Some(height);
        }
        if matched
            .aiostreams
            .as_ref()
            .and_then(|ext| ext.media_info_quality.as_deref())
            .is_some_and(|quality| !quality.is_empty())
            || matched
                .media_streams
                .iter()
                .any(|stream| stream.stream_type == "Subtitle" && !stream.is_external)
        {
            source.inside_read = true;
        }
        source.tracks_inside = tracks_inside(&matched.media_streams);
        let matched_indexes: HashSet<u32> = source
            .sub_tracks
            .iter()
            .filter(|track| track.origin == SubtitleOrigin::Matched)
            .filter_map(|track| track.url_index)
            .collect();
        let (audio_tracks, sub_tracks) = extract_tracks(
            &self.refresher.library.keep,
            &profile.household,
            play_id,
            &source.raw_msid,
            &source.reject_key,
            &matched.media_streams,
            known_languages,
            &release_of(matched.aiostreams.as_ref()),
            Some(&matched_indexes),
        );
        if !audio_tracks.is_empty() {
            source.audio_tracks = audio_tracks;
        }
        if !sub_tracks.is_empty() {
            source.sub_tracks = sub_tracks;
        }
        true
    }

    /// Enriches a file that just probed as `Film` without holding `self.state`, then commits
    /// `ProbeState::Ready` only if the device can still play it after looking inside.
    fn finish_probed_film(
        &self,
        profile: &Profile,
        play_id: &str,
        aio_item_id: &str,
        known_languages: &[Language],
        can_play: Option<&CanPlay>,
        file_id: &str,
    ) -> bool {
        let mut updated_source = {
            let state = locked(&self.state);
            let Some(session) = state.sessions.get(play_id) else {
                return false;
            };
            let PlayStage::Ready(ready) = &session.stage else {
                return false;
            };
            ready
                .sources
                .iter()
                .find(|source| source.opaque_id == file_id)
                .cloned()
        };
        if let Some(ref mut source) = updated_source
            && !source.enriched
        {
            let _enriched =
                self.enrich_source(profile, play_id, aio_item_id, known_languages, source);
        }
        let still_playable = updated_source
            .as_ref()
            .is_some_and(|source| evaluate_source(source, can_play).is_some());

        let mut guard = locked(&self.state);
        let state = &mut *guard;
        let Some(session) = state.sessions.get_mut(play_id) else {
            return false;
        };
        let PlayStage::Ready(ready) = &mut session.stage else {
            return false;
        };
        if let Some(updated) = updated_source
            && let Some(target_source) = ready
                .sources
                .iter_mut()
                .find(|source| source.opaque_id == file_id)
        {
            *target_source = updated;
        }
        if still_playable {
            ready.sync_active_play_session_id(file_id);
            ready.prepared.remove(file_id);
            ready.stalled_for_play.remove(file_id);
            ready.chosen_override = Some(file_id.to_owned());
            ready.probe_state = ProbeState::Ready;
            ready.probed_at = Some(Instant::now());
            ready.switch_gen = ready.switch_gen.wrapping_add(1);
            register_subtitles(&mut state.subtitles, play_id, profile, aio_item_id, ready);
            true
        } else {
            ready.clear_next_mark(file_id);
            if let ProbeState::Fetching(fetching) = &mut ready.probe_state {
                fetching.probing = false;
            }
            false
        }
    }

    fn render_kept(
        &self,
        profile: &Profile,
        play_id: &str,
        target: &PlayTarget,
        kept: &KeptData,
    ) -> PageResult<PlayAnswer> {
        let library = &self.refresher.library;
        let watch = library
            .watch(&profile.id)?
            .map(|held| held.body)
            .unwrap_or_default();
        let watched_before = has_watched_show_before(&watch, target);
        let place_at = watch
            .left_at(
                &target.title_id,
                target.season,
                target.episode,
                library.recommender.completion.episode_completed_fraction,
            )
            .map(|at| (at * 100_000.0).round() / 100_000.0);
        Ok(PlayAnswer::Ready(Box::new(ReadyAnswer {
            id: play_id.to_owned(),
            title: target.title_id.clone(),
            season: target.season,
            episode: target.episode,
            watched_before,
            place_at,
            expected_ms: kept.expected_duration_ms,
            parts: kept.parts.clone(),
            chosen: None,
            chosen_bytes: None,
            stream: None,
            scenes: None,
            audio: Vec::new(),
            default_audio: None,
            subtitles: Vec::new(),
            hidden_inside: Vec::new(),
            default_subtitle: None,
            groups: Vec::new(),
        })))
    }

    fn render_ready(
        &self,
        profile: &Profile,
        play_id: &str,
        target: &PlayTarget,
        can_play: Option<&CanPlay>,
        ready: &ReadyData,
        allow_ruler: bool,
        is_keep: bool,
    ) -> PageResult<PlayAnswer> {
        let library = &self.refresher.library;
        let settings = self.refresher.settings(&profile.id)?;
        let choice = TitleChoice::of(&library.keep, &profile.id, &target.title_id)?.into_option();
        let refused = if is_keep {
            Refused::default()
        } else {
            self.refused(profile, &target.title_id, ready)?
        };
        let ranked = if is_keep {
            rank_keep_sources(
                &ready.sources,
                can_play,
                &settings,
                choice.as_ref(),
                ready.original_language.as_deref(),
                ready.expected_duration_ms,
            )
        } else {
            rank_sources(
                &ready.sources,
                can_play,
                &settings,
                choice.as_ref(),
                ready.original_language.as_deref(),
                &refused,
            )
        };
        if ranked.is_empty() {
            return Ok(PlayAnswer::Failed {
                id: play_id.to_owned(),
                reason: if is_keep {
                    FailReason::NoStreams
                } else {
                    FailReason::NotPlayable
                },
            });
        }
        let skipped = ready.skipped_for_play();
        let chosen_id = ready
            .chosen_override
            .clone()
            .filter(|wanted| ranked.iter().any(|item| item.source.opaque_id == *wanted))
            .or_else(|| {
                if is_keep {
                    ranked.first().map(|item| item.source.opaque_id.clone())
                } else {
                    pick_best_excluding(&ranked, &refused, &skipped)
                }
            });
        let chosen_eval = chosen_id
            .as_deref()
            .and_then(|wanted| ranked.iter().find(|item| item.source.opaque_id == wanted));
        let groups: Vec<QualityGroup> = Quality::ALL
            .into_iter()
            .filter_map(|quality| {
                let files: Vec<FileCard> = ranked
                    .iter()
                    .filter(|item| item.source.quality == quality)
                    .map(|item| FileCard {
                        id: if is_keep {
                            item.source.reject_key.clone()
                        } else {
                            item.source.opaque_id.clone()
                        },
                        is_hdr: item.source.is_hdr,
                        is_instant: item.source.is_instant,
                        audio: item.audio_langs.clone(),
                        subtitles: item.inside_sub_langs.clone(),
                        addon: item.source.addon.clone(),
                        release: item.source.release,
                        is_rejected: !is_keep && refused.is_here(&item.source.reject_key),
                    })
                    .collect();
                (!files.is_empty()).then_some(QualityGroup { quality, files })
            })
            .collect();

        let effective_audio = resolve_audio_langs(
            &settings.effective_audio(choice.as_ref()),
            ready.original_language.as_deref(),
        );
        let (subtitles_on, effective_subs) = settings.effective_subtitles(choice.as_ref());

        let (stream, audio, default_audio, subtitles, default_subtitle) = match chosen_eval {
            Some(chosen) => {
                let bad_subs = library
                    .store
                    .bad_subtitles(&profile.household, &chosen.source.reject_key)?;
                let fits = library.store.subtitle_fits(
                    &profile.household,
                    &chosen.source.reject_key,
                    now_ms(),
                )?;
                let visible_subs: Vec<&InternalSub> = chosen
                    .source
                    .sub_tracks
                    .iter()
                    .filter(|track| {
                        inside_sub_allowed(track, can_play)
                            && track
                                .bad_sub_key
                                .as_ref()
                                .is_none_or(|key| !bad_subs.contains(key))
                    })
                    .collect();
                let default_audio = pick_audio_track(&chosen.playable_audio, &effective_audio);
                let subtitles = group_subtitles(&visible_subs, &effective_subs, &fits);
                let default_subtitle = if subtitles_on {
                    pick_subtitle_track(&subtitles, &effective_subs)
                } else {
                    None
                };
                if allow_ruler
                    && should_read_ruler_for_ready(
                        chosen.source,
                        &subtitles,
                        &effective_subs,
                        subtitles_on,
                    )
                {
                    let forbidden = library.aio.forbidden_url_parts(profile);
                    self.rulers.start_if_needed(
                        &self.refresher,
                        &chosen.source.reject_key,
                        &chosen.source.stream_url,
                        forbidden,
                        &self.stream_hosts,
                    );
                }
                let public_audio = chosen
                    .playable_audio
                    .iter()
                    .map(|(track, _)| track.to_public())
                    .collect();
                let allowed_stream =
                    if is_allowed_stream_host(&chosen.source.stream_url, &self.stream_hosts) {
                        Some(chosen.source.stream_url.clone())
                    } else {
                        self.record_blocked_streams(&profile.household, 1);
                        None
                    };
                (
                    allowed_stream,
                    public_audio,
                    default_audio,
                    subtitles,
                    default_subtitle,
                )
            }
            None => (None, Vec::new(), None, Vec::new(), None),
        };
        let watch = library
            .watch(&profile.id)?
            .map(|held| held.body)
            .unwrap_or_default();
        let watched_before = has_watched_show_before(&watch, target);
        let place_at = watch
            .left_at(
                &target.title_id,
                target.season,
                target.episode,
                library.recommender.completion.episode_completed_fraction,
            )
            .map(|at| (at * 100_000.0).round() / 100_000.0);
        let scenes = chosen_eval
            .map(|chosen| &chosen.source)
            .filter(|source| {
                self.scenes.is_some()
                    && !is_keep
                    && stream.is_some()
                    && may_have_index(source.container.as_deref())
            })
            .map(|source| format!("scene/{play_id}/{}/", source.opaque_id));
        Ok(PlayAnswer::Ready(Box::new(ReadyAnswer {
            id: play_id.to_owned(),
            title: target.title_id.clone(),
            season: target.season,
            episode: target.episode,
            watched_before,
            place_at,
            expected_ms: ready.expected_duration_ms,
            parts: ready.parts.clone(),
            chosen_bytes: chosen_eval.and_then(|item| item.source.size_bytes),
            chosen: if is_keep {
                chosen_eval.map(|item| item.source.reject_key.clone())
            } else {
                chosen_id
            },
            stream,
            scenes,
            audio,
            default_audio,
            subtitles,
            hidden_inside: chosen_eval
                .map(|chosen| hidden_inside(chosen.source, can_play))
                .unwrap_or_default(),
            default_subtitle,
            groups,
        })))
    }

    /// Attaches the diary to all playback upstream fetchers (AIOStreams and subtitles).
    pub fn attach_diary(&self, diary: Arc<Diary>) {
        drop(self.diary.set(Arc::clone(&diary)));
        self.search_fetchers
            .attach_diary(Arc::clone(&diary), OutwardKind::Aiostreams);
        self.ahead_fetchers
            .attach_diary(Arc::clone(&diary), OutwardKind::Aiostreams);
        self.quick_fetchers
            .attach_diary(Arc::clone(&diary), OutwardKind::Aiostreams);
        self.live_fetchers
            .attach_diary(Arc::clone(&diary), OutwardKind::Aiostreams);
        self.subtitle_fetchers
            .attach_diary(diary, OutwardKind::Subtitles);
    }

    /// True when any person in `household` is searching, searched within `search_quiet_ms`, or
    /// reported watching within `watch_quiet_ms`.
    pub fn is_household_busy_for_ahead(
        &self,
        household: &str,
        search_quiet_ms: i64,
        watch_quiet_ms: i64,
    ) -> bool {
        let now_clock = self.refresher.library.store.clock_ms();
        let state = locked(&self.state);
        is_household_busy_locked(
            &state,
            household,
            now_clock,
            search_quiet_ms,
            watch_quiet_ms,
        )
    }

    /// Runs a single background look-ahead search as an early search of `profile`, never counting
    /// against any user limits, never probing files, and waiting until the search finishes or yields.
    pub fn run_ahead_lookup(
        self: &Arc<Self>,
        profile: &Profile,
        title_id: &TitleId,
        season: Option<u32>,
        episode: Option<u32>,
        search_quiet_ms: i64,
        watch_quiet_ms: i64,
        is_stopping: &AtomicBool,
    ) -> AheadOutcome {
        if self.is_household_busy_for_ahead(&profile.household, search_quiet_ms, watch_quiet_ms) {
            return AheadOutcome::Busy;
        }
        let library = &self.refresher.library;
        let Ok(Some(title)) = library
            .store
            .title_for(&profile.household, title_id, ENGLISH)
        else {
            return AheadOutcome::Skipped;
        };
        let (season, episode) = match title.kind {
            Kind::Movie => (None, None),
            Kind::Series => {
                let (Some(season), Some(episode)) = (season, episode) else {
                    return AheadOutcome::Skipped;
                };
                if season == 0
                    || episode == 0
                    || season > SEASON_EPISODE_MAX
                    || episode > SEASON_EPISODE_MAX
                {
                    return AheadOutcome::Skipped;
                }
                (Some(season), Some(episode))
            }
        };
        let expected_duration_ms = self
            .expected_duration_ms(&profile.household, &title, season, episode)
            .ok()
            .flatten();
        let Ok(place_item_id) = self.resolve_aio_item_id(profile, title_id, season, episode) else {
            return AheadOutcome::Skipped;
        };
        let aio_item_id =
            asking_item_id(&title, season, episode).unwrap_or_else(|| place_item_id.clone());
        let Ok(play_id) = random_id() else {
            return AheadOutcome::Skipped;
        };
        let target = PlayTarget {
            title_id: title_id.clone(),
            season,
            episode,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let now_clock = library.store.clock_ms();
            let mut state = locked(&self.state);
            if is_household_busy_locked(
                &state,
                &profile.household,
                now_clock,
                search_quiet_ms,
                watch_quiet_ms,
            ) {
                return AheadOutcome::Busy;
            }
            let now = Instant::now();
            state.sessions.insert(
                play_id.clone(),
                PlaySession {
                    play_id: play_id.clone(),
                    household: profile.household.clone(),
                    profile_id: profile.id.clone(),
                    target,
                    aio_item_id: aio_item_id.clone(),
                    place_item_id,
                    can_play: None,
                    is_early: true,
                    is_ahead: true,
                    is_keep: false,
                    keep_file: None,
                    created_at: now,
                    last_active_at: now,
                    last_reported_at: None,
                    last_reported_ms: None,
                    cancel: Arc::clone(&cancel),
                    stage: PlayStage::Searching,
                    next_in_flight: false,
                    last_next_ms: None,
                },
            );
        }

        let this = Arc::clone(self);
        let run_profile = profile.clone();
        let run_play_id = play_id.clone();
        let run_title_id = title_id.clone();
        let run_cancel = Arc::clone(&cancel);
        let original_language = title.language;
        let spawned = std::thread::Builder::new()
            .name("couch-ahead-search".to_owned())
            .spawn(move || {
                let _slot = ThreadSlot {
                    playback: Arc::clone(&this),
                    household: run_profile.household.clone(),
                    counted: false,
                };
                this.run_search(
                    &run_profile,
                    &run_play_id,
                    &aio_item_id,
                    &run_title_id,
                    original_language,
                    expected_duration_ms,
                    None,
                    false,
                    false,
                    true,
                    &run_cancel,
                );
            });
        if spawned.is_err() {
            let mut state = locked(&self.state);
            state.sessions.remove(&play_id);
            state.ahead_outcome.remove(&play_id);
            return AheadOutcome::Skipped;
        }

        let mut state = locked(&self.state);
        loop {
            if let Some(done) = state.ahead_outcome.remove(&play_id) {
                return done;
            }
            if is_stopping.load(Ordering::Relaxed) {
                cancel.store(true, Ordering::SeqCst);
                if let Some(session) = state.sessions.get_mut(&play_id)
                    && session.is_ahead
                {
                    session.stage = PlayStage::Cancelled;
                }
                state.ahead_outcome.remove(&play_id);
                drop(state);
                self.changed.notify_all();
                return AheadOutcome::Cancelled;
            }
            state = self
                .changed
                .wait_timeout(state, Duration::from_millis(200))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// What it takes to read the file that `file_id` stands for in a play of `household`. A film that was on before
    /// this process began has no address any more, and so no pictures until it is opened again.
    pub fn scene_file(&self, household: &str, play_id: &str, file_id: &str) -> Option<SceneFile> {
        let (profile_id, target, source, found_at) = {
            let state = locked(&self.state);
            let session = state
                .sessions
                .get(play_id)
                .filter(|session| session.household == household && !session.is_keep)?;
            let PlayStage::Ready(ready) = &session.stage else {
                return None;
            };
            let source = ready
                .prepared
                .get(file_id)
                .map(|prepared| &prepared.source)
                .or_else(|| ready.sources.iter().find(|src| src.opaque_id == file_id))?;
            (
                session.profile_id.clone(),
                session.target.clone(),
                source.clone(),
                // Not when the play began: it can have taken over what an older one had found.
                ready.finished_at,
            )
        };
        if !may_have_index(source.container.as_deref())
            || !is_allowed_stream_host(&source.stream_url, &self.stream_hosts)
        {
            return None;
        }
        let library = &self.refresher.library;
        let profile = library
            .profiles_of(household)
            .ok()?
            .into_iter()
            .find(|profile| profile.id == profile_id)?;
        Some(SceneFile {
            key: scene_key(&library.keep, household, &target, &source).ok()?,
            url: source.stream_url,
            forbidden: library.aio.forbidden_url_parts(&profile),
            stream_hosts: self.stream_hosts.clone(),
            found_at,
        })
    }

    /// True when `play_id` belongs to a `"keep": true` download session (never logged in the diary).
    pub fn is_keep_play(&self, play_id: &str) -> bool {
        locked(&self.state)
            .sessions
            .get(play_id)
            .is_some_and(|session| session.is_keep)
    }

    /// True when `play_id` is an active play session belonging to `household`.
    pub fn owns_play(&self, household: &str, play_id: &str) -> bool {
        let state = locked(&self.state);
        state
            .sessions
            .get(play_id)
            .is_some_and(|session| session.household == household)
            || state
                .adopted
                .get(play_id)
                .is_some_and(|held| held.household == household)
    }

    /// Safe metadata for one file in an active play session belonging to `household`
    /// (never exposes stream URLs or file names).
    pub fn diary_file_info(
        &self,
        household: &str,
        play_id: &str,
        file_id: Option<&str>,
    ) -> Option<PlayFileMeta> {
        let state = locked(&self.state);
        let session = state.sessions.get(play_id)?;
        if session.household != household {
            return None;
        }
        let PlayStage::Ready(ready) = &session.stage else {
            return None;
        };
        let target_id = file_id.or(ready.chosen_override.as_deref());
        let source = match target_id {
            Some(wanted) => ready
                .sources
                .iter()
                .find(|src| src.opaque_id == wanted)
                .or_else(|| ready.sources.first()),
            None => ready.sources.first(),
        }?;
        let audio_codec = source
            .audio_tracks
            .iter()
            .find(|track| track.is_default && track.codec.is_some())
            .or_else(|| {
                source
                    .audio_tracks
                    .iter()
                    .find(|track| track.codec.is_some())
            })
            .and_then(|track| track.codec.clone());
        Some(PlayFileMeta {
            quality: Some(source.quality.as_str().to_owned()),
            container: source.container.clone(),
            video_codec: source.video_codec.clone(),
            audio_codec,
            is_hdr: Some(source.is_hdr),
            size_bytes: source.size_bytes,
            release: source.release.map(str::to_owned),
            is_instant: Some(source.is_instant),
            duration_ms: source.duration_ms.or(ready.expected_duration_ms),
        })
    }

    /// Play id and language for an active external subtitle id.
    pub fn diary_subtitle_info(&self, sub_id: &str) -> Option<SubtitleDiaryInfo> {
        let state = locked(&self.state);
        let entry = state.subtitles.get(sub_id)?;
        Some((entry.play_id.clone(), entry.language.clone()))
    }
}

trait ChoiceOption {
    fn into_option(self) -> Option<TitleChoice>;
}

impl ChoiceOption for TitleChoice {
    fn into_option(self) -> Option<TitleChoice> {
        (!self.is_empty()).then_some(self)
    }
}

fn has_watched_show_before(watch: &Watch, target: &PlayTarget) -> bool {
    if target.episode.is_none() {
        return false;
    }
    watch
        .seen
        .iter()
        .any(|seen| seen.title == target.title_id && seen.episode.is_some() && seen.counts())
}

fn is_upstream_refusal(error: &SourceError) -> bool {
    match error {
        SourceError::Unreachable
        | SourceError::TimedOut
        | SourceError::SignInRefused
        | SourceError::NoPassword
        | SourceError::NoKey
        | SourceError::SlowDown(_)
        | SourceError::Paused => true,
        SourceError::Refused(status) => *status >= 500 || *status == 429,
        SourceError::Nonsense | SourceError::NotFound => false,
    }
}

fn is_household_busy_locked(
    state: &PlayState,
    household: &str,
    now_clock: i64,
    search_quiet_ms: i64,
    watch_quiet_ms: i64,
) -> bool {
    let any_searching = state.sessions.values().any(|session| {
        session.household == household && matches!(session.stage, PlayStage::Searching)
    });
    if any_searching {
        return true;
    }
    if state
        .last_person_search_ms
        .get(household)
        .is_some_and(|&at_ms| now_clock.saturating_sub(at_ms) < search_quiet_ms)
    {
        return true;
    }
    let sessions = state
        .sessions
        .values()
        .map(|session| (&session.household, session.last_reported_ms));
    let adopted = state
        .adopted
        .values()
        .map(|held| (&held.household, held.last_reported_ms));
    sessions.chain(adopted).any(|(watched_in, reported_ms)| {
        watched_in == household
            && reported_ms.is_some_and(|at_ms| now_clock.saturating_sub(at_ms) < watch_quiet_ms)
    })
}

/// Which session goes first when there is no room: one nobody watches any more, then one of the person who asks,
/// then one of somebody else. Of the same kind the one that was quiet longest, so never the film that plays.
fn keeps_its_place(session: &PlaySession, profile: &Profile, now: Instant) -> u8 {
    if session.is_ahead {
        return 0;
    }
    let is_watched = session
        .last_reported_at
        .is_some_and(|at| now.saturating_duration_since(at) < SESSION_ACTIVE_WINDOW);
    match (is_watched, session.profile_id == profile.id) {
        (false, _) => 0,
        (true, true) => 1,
        (true, false) => 2,
    }
}

/// Drops expired sessions and makes room for one more in the household of `profile`. Whoever presses Play is never
/// sent away because of films that were left without a goodbye. False only when all of them are still searching.
fn prune_state(state: &mut PlayState, profile: &Profile, now: Instant) -> bool {
    let household = profile.household.as_str();
    let mut dropped = HashSet::new();
    state.sessions.retain(|play_id, session| {
        let keep = if matches!(session.stage, PlayStage::Searching) {
            now.saturating_duration_since(session.created_at) < SEARCH_STALE
        } else if session.is_ahead {
            now.saturating_duration_since(session.last_active_at) < CACHE_TTL
        } else {
            now.saturating_duration_since(session.last_active_at) < SESSION_TTL
        };
        if !keep {
            session.cancel.store(true, Ordering::SeqCst);
            dropped.insert(play_id.clone());
        }
        keep
    });
    let mut has_room = false;
    loop {
        let count = state
            .sessions
            .values()
            .filter(|session| session.household == household && !session.is_ahead)
            .count();
        if count < SESSIONS_PER_HOUSEHOLD_MAX {
            has_room = true;
            break;
        }
        let oldest = state
            .sessions
            .values()
            .filter(|session| {
                session.household == household && !matches!(session.stage, PlayStage::Searching)
            })
            .min_by_key(|session| {
                (
                    keeps_its_place(session, profile, now),
                    session.last_active_at,
                    session.created_at,
                )
            })
            .map(|session| session.play_id.clone());
        let Some(oldest) = oldest else {
            break;
        };
        state.sessions.remove(&oldest);
        dropped.insert(oldest);
    }
    if !dropped.is_empty() {
        state
            .subtitles
            .retain(|_, subtitle| !dropped.contains(&subtitle.play_id));
        state
            .auto_sub_tries
            .retain(|(entry_play, _, _), _| !dropped.contains(entry_play));
    }
    has_room
}

/// The number to ask with, when IMDb has one for this title.
fn asking_item_id(title: &Title, season: Option<u32>, episode: Option<u32>) -> Option<String> {
    let imdb_id = title.imdb_id.as_deref()?;
    match title.kind {
        Kind::Movie => imdb_item_id(imdb_id, None),
        Kind::Series => imdb_item_id(imdb_id, Some((season?, episode?))),
    }
}

fn rekey_subtitles(keep: &Keep, household: &str, play_id: &str, ready: &mut ReadyData) {
    for source in &mut ready.sources {
        for track in &mut source.sub_tracks {
            let key_part = track
                .url_index
                .map(|idx| format!("ext-{idx}"))
                .or_else(|| track.embedded_index.map(|idx| format!("emb-{idx}")))
                .unwrap_or_else(|| "sub".to_owned());
            if let Ok(id) = keep.mac(
                "sub",
                &format!("{household}|{play_id}|{}|{key_part}", source.raw_msid),
            ) {
                track.id = id;
            }
        }
    }
}

fn current_play_file(
    ready: &ReadyData,
    can_play: Option<&CanPlay>,
    settings: &Settings,
    choice: Option<&TitleChoice>,
    refused: &Refused,
) -> Option<String> {
    if let ProbeState::Fetching(fetching) = &ready.probe_state {
        return Some(fetching.file_id.clone());
    }
    let ranked = rank_sources(
        &ready.sources,
        can_play,
        settings,
        choice,
        ready.original_language.as_deref(),
        refused,
    );
    let skipped = ready.skipped_for_play();
    ready
        .chosen_override
        .clone()
        .filter(|wanted| ranked.iter().any(|item| item.source.opaque_id == *wanted))
        .or_else(|| pick_best_excluding(&ranked, refused, &skipped))
}

fn register_source_subtitles(
    subtitles: &mut HashMap<String, StoredSubtitle>,
    play_id: &str,
    profile: &Profile,
    aio_item_id: &str,
    ready: &ReadyData,
    source: &InternalSource,
) {
    let duration_ms = source.duration_ms.or(ready.expected_duration_ms);
    let has_embedded_subs = source
        .sub_tracks
        .iter()
        .any(|track| track.origin == SubtitleOrigin::Embedded);
    let play_session_id = source
        .play_session_id
        .as_deref()
        .filter(|psid| !psid.is_empty())
        .unwrap_or(&ready.play_session_id);
    for track in &source.sub_tracks {
        if let (Some(url_index), Some(sub_key)) = (track.url_index, &track.bad_sub_key) {
            subtitles.insert(
                track.id.clone(),
                StoredSubtitle {
                    play_id: play_id.to_owned(),
                    household: profile.household.clone(),
                    profile: profile.clone(),
                    aio_item_id: aio_item_id.to_owned(),
                    raw_msid: source.raw_msid.clone(),
                    file_key: source.reject_key.clone(),
                    stream_url: source.stream_url.clone(),
                    has_embedded_subs,
                    sub_key: sub_key.clone(),
                    language: track.language.clone(),
                    is_forced: track.is_forced,
                    duration_ms,
                    url_index,
                    play_session_id: play_session_id.to_owned(),
                },
            );
        }
    }
}

fn register_subtitles(
    subtitles: &mut HashMap<String, StoredSubtitle>,
    play_id: &str,
    profile: &Profile,
    aio_item_id: &str,
    ready: &ReadyData,
) {
    subtitles.retain(|_, entry| entry.play_id != play_id);
    for source in &ready.sources {
        let active = ready
            .prepared
            .get(&source.opaque_id)
            .map_or(source, |prepared| &prepared.source);
        register_source_subtitles(subtitles, play_id, profile, aio_item_id, ready, active);
    }
}

// Raw AIOStreams JSON shapes (named fields only) ------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawPlaybackInfo {
    #[serde(default)]
    media_sources: Vec<RawMediaSource>,
    #[serde(default)]
    play_session_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawMediaSource {
    id: String,
    #[serde(rename = "Type", default)]
    source_type: String,
    container: Option<String>,
    path: Option<String>,
    size: Option<u64>,
    bitrate: Option<u64>,
    run_time_ticks: Option<i64>,
    #[serde(default)]
    media_streams: Vec<RawMediaStream>,
    #[serde(default)]
    required_http_headers: HashMap<String, String>,
    #[serde(rename = "aiostreams")]
    aiostreams: Option<RawSourceExt>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawMediaStream {
    index: u32,
    #[serde(rename = "Type")]
    stream_type: String,
    codec: Option<String>,
    language: Option<String>,
    title: Option<String>,
    height: Option<u32>,
    video_range: Option<String>,
    video_range_type: Option<String>,
    channels: Option<u32>,
    #[serde(default)]
    is_default: bool,
    #[serde(default)]
    is_forced: bool,
    #[serde(default)]
    is_hearing_impaired: bool,
    #[serde(default)]
    is_external: bool,
    is_text_subtitle_stream: Option<bool>,
    delivery_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSourceExt {
    id: Option<String>,
    release: Option<String>,
    addon: Option<String>,
    cached: Option<bool>,
    size: Option<u64>,
    resolution: Option<String>,
    quality: Option<String>,
    encode: Option<String>,
    media_info_quality: Option<String>,
    #[serde(default)]
    visual_tags: Vec<String>,
    #[serde(default)]
    languages: Vec<String>,
    #[serde(rename = "type")]
    stream_type: Option<String>,
    /// Read only to identify streaming services (Netflix, Apple TV+, etc.); never stored or exposed.
    filename: Option<String>,
    folder_name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawSegments {
    #[serde(default)]
    items: Vec<RawSegment>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawSegment {
    #[serde(rename = "Type")]
    segment_type: String,
    start_ticks: i64,
    end_ticks: i64,
}

// Parsing, normalization, and ranking -----------------------------------------

fn runtime_ticks_to_ms(ticks: Option<i64>) -> Option<u64> {
    let ticks = u64::try_from(ticks?).ok()?;
    let ms = ticks / TICKS_PER_MS;
    (ms > 0).then_some(ms)
}

fn height_from_resolution(resolution: Option<&str>) -> Option<u32> {
    match resolution?.trim().to_ascii_lowercase().as_str() {
        "2160p" | "4k" => Some(2160),
        "1440p" => Some(1440),
        "1080p" => Some(1080),
        "720p" => Some(720),
        "576p" => Some(576),
        "480p" => Some(480),
        "360p" => Some(360),
        "240p" => Some(240),
        "144p" => Some(144),
        _ => None,
    }
}

fn is_safe_media_name(lower: &str) -> bool {
    lower.len() <= 24
        && lower.bytes().all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || matches!(byte, b'.' | b'_' | b'+' | b'-')
        })
}

fn normalize_container(raw: &str) -> Option<String> {
    let lower = raw.trim().trim_start_matches('.').to_ascii_lowercase();
    if lower.is_empty() || lower == "unknown" {
        return None;
    }
    if !is_safe_media_name(&lower) {
        return Some("unknown".to_owned());
    }
    Some(match lower.as_str() {
        "matroska" => "mkv".to_owned(),
        "mpegts" => "ts".to_owned(),
        _ => lower,
    })
}

fn normalize_video_codec(raw: &str) -> Option<String> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() || lower == "unknown" {
        return None;
    }
    if !is_safe_media_name(&lower) {
        return Some("unknown".to_owned());
    }
    Some(match lower.as_str() {
        "avc" | "avc1" | "h.264" | "h264" | "x264" => "h264".to_owned(),
        "hevc" | "h.265" | "h265" | "x265" | "hev1" | "hvc1" => "hevc".to_owned(),
        "av1" | "av01" => "av1".to_owned(),
        "vp9" | "vp09" => "vp9".to_owned(),
        "vp8" => "vp8".to_owned(),
        "vc-1" | "vc1" => "vc1".to_owned(),
        "mpeg-4" | "mpeg4" | "xvid" | "divx" => "mpeg4".to_owned(),
        "mpeg2video" | "mpeg2" => "mpeg2".to_owned(),
        _ => lower,
    })
}

fn normalize_audio_codec(raw: &str) -> Option<String> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() || lower == "unknown" {
        return None;
    }
    if !is_safe_media_name(&lower) {
        return Some("unknown".to_owned());
    }
    if lower.starts_with("pcm_") || lower == "pcm" || lower == "lpcm" {
        return Some("pcm".to_owned());
    }
    if lower.starts_with("aac") || lower.starts_with("mp4a") {
        return Some("aac".to_owned());
    }
    if lower.starts_with("dts") || lower == "dca" {
        return Some("dts".to_owned());
    }
    Some(match lower.as_str() {
        "eac3" | "ec-3" | "ec3" | "dd+" | "ddp" => "eac3".to_owned(),
        "ac3" | "ac-3" | "a52" | "dd" => "ac3".to_owned(),
        "truehd" | "mlp" | "atmos" => "truehd".to_owned(),
        "mp3" | "mpeg3" => "mp3".to_owned(),
        "opus" => "opus".to_owned(),
        "flac" => "flac".to_owned(),
        "vorbis" => "vorbis".to_owned(),
        "alac" => "alac".to_owned(),
        _ => lower,
    })
}

fn normalize_inside_sub_codec(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() || lower == "unknown" {
        return None;
    }
    if lower.contains("pgs") || lower.contains("hdmv") {
        return Some("pgs");
    }
    if lower.contains("vobsub")
        || lower.contains("dvd_sub")
        || lower.contains("dvdsub")
        || lower.contains("xsub")
    {
        return Some("vobsub");
    }
    if lower.contains("dvb_sub") || lower.contains("dvbsub") {
        return Some("dvbsub");
    }
    if lower == "ass" || lower == "ssa" || lower.ends_with("/ass") || lower.ends_with("/ssa") {
        return Some("ass");
    }
    if lower == "vtt" || lower == "webvtt" {
        return Some("vtt");
    }
    if lower == "srt"
        || lower == "subrip"
        || lower == "utf8"
        || lower == "text"
        || lower == "mov_text"
        || lower == "tx3g"
        || lower.ends_with("/utf8")
    {
        return Some("srt");
    }
    None
}

fn is_allowed_stream_host(url: &str, allowed_hosts: &[String]) -> bool {
    if allowed_hosts.is_empty() {
        return true;
    }
    url_host(url).is_some_and(|host| {
        allowed_hosts
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(&host))
    })
}

/// Whether a device may get this address. Counts what `COUCH_STREAM_HOSTS` would have let through, so
/// that the logbook can say why nothing plays.
fn may_play_from(
    url: &str,
    forbidden: &[&str],
    stream_hosts: &[String],
    blocked_by_host: &mut u64,
) -> bool {
    let is_safe = is_safe_stream_url(url, forbidden, stream_hosts);
    let may_play = is_safe && is_allowed_stream_host(url, stream_hosts);
    if !may_play && (is_safe || is_home_url(url)) {
        *blocked_by_host = blocked_by_host.saturating_add(1);
    }
    may_play
}

/// The name under which the small pictures of a file are kept. Every household has its own: a picture that is there
/// at once would tell one household what another one watched. The episode is in it, because all files of a season in
/// one package have the same release, and their sizes can be rounded ones.
fn scene_key(
    keep: &Keep,
    household: &str,
    target: &PlayTarget,
    source: &InternalSource,
) -> StoreResult<String> {
    keep.mac(
        "scene",
        &format!(
            "{household}|{}|{:?}|{:?}|{}|{}",
            target.title_id.as_str(),
            target.season,
            target.episode,
            source.file_mark,
            source.size_bytes.unwrap_or(0)
        ),
    )
}

fn parse_source(
    keep: &Keep,
    household: &str,
    play_id: &str,
    order: usize,
    raw: RawMediaSource,
    known_languages: &[Language],
    forbidden: &[&str],
    stream_hosts: &[String],
    blocked_by_host: &mut u64,
) -> Option<InternalSource> {
    if raw.source_type == "Placeholder" || !raw.required_http_headers.is_empty() {
        return None;
    }
    let ext = raw.aiostreams.as_ref();
    if ext
        .and_then(|ext| ext.stream_type.as_deref())
        .is_some_and(|kind| matches!(kind, "error" | "statistic" | "info" | "external"))
    {
        return None;
    }
    let stream_url = raw.path?;
    if !may_play_from(&stream_url, forbidden, stream_hosts, blocked_by_host) {
        return None;
    }
    let raw_msid = ext
        .and_then(|ext| ext.id.clone())
        .filter(|id| !id.is_empty())
        .unwrap_or(raw.id);
    if !is_item_id(&raw_msid) {
        return None;
    }
    let stable_key = ext
        .and_then(|ext| ext.release.as_deref())
        .filter(|key| !key.is_empty())
        .unwrap_or(&raw_msid);
    let file_name = ext.and_then(|ext| ext.filename.as_deref()).unwrap_or("");
    let file_mark = format!("{stable_key}|{file_name}");
    let opaque_id = keep.mac("file", &format!("{household}|{raw_msid}")).ok()?;
    let reject_key = keep
        .mac("reject", &format!("{household}|{stable_key}"))
        .ok()?;

    let video = raw
        .media_streams
        .iter()
        .find(|stream| stream.stream_type == "Video");
    let container = raw.container.as_deref().and_then(normalize_container);
    let video_codec = video
        .and_then(|stream| stream.codec.as_deref())
        .or_else(|| ext.and_then(|ext| ext.encode.as_deref()))
        .and_then(normalize_video_codec);
    let height = video
        .and_then(|stream| stream.height.filter(|pixels| *pixels > 0))
        .or_else(|| height_from_resolution(ext.and_then(|ext| ext.resolution.as_deref())));
    let duration_ms = runtime_ticks_to_ms(raw.run_time_ticks);
    let quality = quality_of(
        ext.and_then(|ext| ext.resolution.as_deref()),
        video.and_then(|stream| stream.height),
    );
    let is_hdr = is_hdr_source(ext, video);
    let is_ten_bit = ext.is_some_and(|ext| {
        ext.visual_tags
            .iter()
            .any(|tag| tag.eq_ignore_ascii_case("10bit"))
    });
    let is_instant = ext.and_then(|ext| ext.cached) != Some(false);
    let inside_read = ext
        .and_then(|ext| ext.media_info_quality.as_deref())
        .is_some_and(|quality| !quality.is_empty())
        || raw
            .media_streams
            .iter()
            .any(|stream| stream.stream_type == "Subtitle" && !stream.is_external);
    let (audio_tracks, sub_tracks) = extract_tracks(
        keep,
        household,
        play_id,
        &raw_msid,
        &reject_key,
        &raw.media_streams,
        known_languages,
        &release_of(ext),
        None,
    );
    let mut audio_hint_langs = Vec::new();
    if let Some(ext) = ext {
        for raw_lang in &ext.languages {
            if let Some(code) = normalize_language(raw_lang, known_languages)
                && !audio_hint_langs.contains(&code)
            {
                audio_hint_langs.push(code);
            }
        }
    }
    let addon = ext
        .and_then(|ext| ext.addon.as_deref())
        .and_then(tidy_addon);
    let raw_quality = ext.and_then(|ext| ext.quality.as_deref());
    let release = release_kind(raw_quality);
    let picture_tier = picture_tier_of(raw_quality);

    Some(InternalSource {
        opaque_id,
        file_mark,
        reject_key,
        raw_msid,
        stream_url,
        container,
        video_codec,
        height,
        duration_ms,
        quality,
        is_hdr,
        is_ten_bit,
        is_instant,
        inside_read,
        tracks_inside: tracks_inside(&raw.media_streams),
        audio_hint_langs,
        addon,
        release,
        picture_tier,
        bitrate: raw.bitrate.unwrap_or(0),
        size_bytes: raw
            .size
            .or_else(|| ext.and_then(|ext| ext.size))
            .filter(|bytes| *bytes > 0),
        order,
        audio_tracks,
        sub_tracks,
        enriched: false,
        play_session_id: None,
    })
}

fn tracks_inside(streams: &[RawMediaStream]) -> usize {
    streams.iter().filter(|stream| !stream.is_external).count()
}

/// What the names of a file and its folder tell. They are only compared with those of subtitles, and not kept.
fn release_of(ext: Option<&RawSourceExt>) -> Release {
    let names = ext.map(|ext| [ext.filename.as_deref(), ext.folder_name.as_deref()]);
    Release::of_file(names.into_iter().flatten().flatten())
}

/// Leaves each language its closest subtitles from outside, closest first.
fn keep_closest(mut outside: Vec<(i8, InternalSub)>) -> Vec<InternalSub> {
    outside.sort_by_key(|(closeness, track)| (track.is_forced, std::cmp::Reverse(*closeness)));
    let mut held: HashMap<Option<String>, usize> = HashMap::new();
    let mut kept: Vec<(usize, InternalSub)> = Vec::new();
    for (_, track) in outside {
        let place = held.entry(track.language.clone()).or_default();
        if *place < OUTSIDE_PER_LANGUAGE_MAX {
            kept.push((*place, track));
        }
        *place += 1;
    }
    kept.sort_by_key(|(place, _)| *place);
    kept.truncate(OUTSIDE_SUBTITLES_MAX);
    kept.into_iter().map(|(_, track)| track).collect()
}

fn extract_tracks(
    keep: &Keep,
    household: &str,
    play_id: &str,
    raw_msid: &str,
    file_key: &str,
    streams: &[RawMediaStream],
    known_languages: &[Language],
    file: &Release,
    matched_url_indexes: Option<&HashSet<u32>>,
) -> (Vec<InternalAudio>, Vec<InternalSub>) {
    let mut audio = Vec::new();
    let mut subs = Vec::new();
    let mut outside = Vec::new();
    let mut audio_track_num = 0_u32;
    let mut sub_track_num = 0_u32;
    for stream in streams {
        let language = stream
            .language
            .as_deref()
            .and_then(|lang| normalize_language(lang, known_languages));
        match stream.stream_type.as_str() {
            "Audio" => {
                audio.push(InternalAudio {
                    index: stream.index,
                    track: audio_track_num,
                    language,
                    codec: stream.codec.as_deref().and_then(normalize_audio_codec),
                    is_default: stream.is_default,
                    channels: stream.channels.filter(|count| *count > 0),
                });
                audio_track_num += 1;
            }
            "Subtitle" if stream.is_external || subs.len() < INSIDE_SUBTITLES_MAX => {
                let title = stream.title.as_deref().unwrap_or("");
                let title_lower = title.to_ascii_lowercase();
                let closeness = if stream.is_external {
                    file.closeness(&Release::of(title))
                } else {
                    0
                };
                let is_forced = stream.is_forced || title_lower.contains("forced");
                let is_sdh = stream.is_hearing_impaired
                    || title_lower.contains("sdh")
                    || title_lower.contains("hearing impaired");
                let (
                    origin,
                    embedded_index,
                    embedded_track,
                    inside_kind,
                    is_text,
                    url_index,
                    bad_sub_key,
                ) = if stream.is_external {
                    let parsed_index = stream
                        .delivery_url
                        .as_deref()
                        .and_then(subtitle_url_index)
                        .unwrap_or(stream.index);
                    let origin = match matched_url_indexes {
                        None => SubtitleOrigin::Matched,
                        Some(known) if known.contains(&parsed_index) => SubtitleOrigin::Matched,
                        Some(_) if closeness == SAME_NAME => SubtitleOrigin::Matched,
                        Some(_) => SubtitleOrigin::Other,
                    };
                    let bad_key = keep
                        .mac(
                            "badsub",
                            &format!(
                                "{household}|{file_key}|{}|{parsed_index}|{is_forced}|{is_sdh}",
                                language.as_deref().unwrap_or("")
                            ),
                        )
                        .ok();
                    (origin, None, None, None, true, Some(parsed_index), bad_key)
                } else {
                    let track_no = sub_track_num;
                    sub_track_num += 1;
                    let inside_kind = stream.codec.as_deref().and_then(normalize_inside_sub_codec);
                    let is_text = match inside_kind {
                        Some("pgs" | "vobsub" | "dvbsub") => false,
                        Some(_) => true,
                        None => stream.is_text_subtitle_stream.unwrap_or(true),
                    };
                    (
                        SubtitleOrigin::Embedded,
                        Some(stream.index),
                        Some(track_no),
                        inside_kind,
                        is_text,
                        None,
                        None,
                    )
                };
                let key_part = url_index
                    .map(|idx| format!("ext-{idx}"))
                    .unwrap_or_else(|| format!("emb-{}", stream.index));
                let Ok(id) = keep.mac(
                    "sub",
                    &format!("{household}|{play_id}|{raw_msid}|{key_part}"),
                ) else {
                    continue;
                };
                let track = InternalSub {
                    id,
                    bad_sub_key,
                    language,
                    origin,
                    embedded_index,
                    embedded_track,
                    inside_kind,
                    is_text,
                    url_index,
                    is_forced,
                    is_sdh,
                };
                if stream.is_external {
                    outside.push((closeness, track));
                } else {
                    subs.push(track);
                }
            }
            _ => {}
        }
    }
    subs.extend(keep_closest(outside));
    (audio, subs)
}

/// Reads the numeric index from `/Videos/{item}/{msid}/Subtitles/{index}/...`.
fn subtitle_url_index(delivery_url: &str) -> Option<u32> {
    let path = delivery_url.split('?').next()?;
    let mut parts = path.split('/');
    while let Some(part) = parts.next() {
        if part.eq_ignore_ascii_case("subtitles") {
            return parts.next()?.parse().ok();
        }
    }
    None
}

fn quality_of(resolution: Option<&str>, height: Option<u32>) -> Quality {
    match resolution.map(str::to_ascii_lowercase).as_deref() {
        Some("2160p" | "4k") => return Quality::Uhd4k,
        Some("1440p" | "1080p") => return Quality::FullHd,
        Some("720p") => return Quality::Hd720,
        Some("576p" | "480p" | "360p" | "240p" | "144p") => return Quality::SdLow,
        _ => {}
    }
    match height.unwrap_or(0) {
        1800.. => Quality::Uhd4k,
        900..=1799 => Quality::FullHd,
        600..=899 => Quality::Hd720,
        _ => Quality::SdLow,
    }
}

fn is_hdr_source(ext: Option<&RawSourceExt>, video: Option<&RawMediaStream>) -> bool {
    if video
        .and_then(|stream| stream.video_range.as_deref())
        .is_some_and(|range| range.eq_ignore_ascii_case("hdr"))
    {
        return true;
    }
    if video
        .and_then(|stream| stream.video_range_type.as_deref())
        .is_some_and(|kind| !kind.is_empty() && !kind.eq_ignore_ascii_case("sdr"))
    {
        return true;
    }
    ext.is_some_and(|ext| {
        ext.visual_tags.iter().any(|tag| {
            let upper = tag.to_ascii_uppercase();
            upper.contains("HDR") || upper.contains("DV") || upper.contains("HLG")
        })
    })
}

fn tidy_addon(raw: &str) -> Option<String> {
    let clean: String = raw
        .chars()
        .filter(|letter| !letter.is_control())
        .take(ADDON_CHARS_MAX)
        .collect();
    let trimmed = clean.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Blu-ray, DVD, TV or the web, from what AIOStreams says about its quality.
fn release_kind(quality: Option<&str>) -> Option<&'static str> {
    let lower = quality.unwrap_or("").to_ascii_lowercase();
    if lower.contains("bluray") || lower.contains("blu-ray") {
        return Some("bluray");
    }
    if lower.contains("dvd") {
        return Some("dvd");
    }
    if lower == "hdtv" {
        return Some("tv");
    }
    (lower.contains("web") || lower.contains("hdrip")).then_some("web")
}

fn picture_tier_of(quality: Option<&str>) -> u8 {
    match quality.unwrap_or("").to_ascii_lowercase().as_str() {
        "bluray remux" => 9,
        "bluray" => 8,
        "web-dl" => 7,
        "webrip" => 6,
        "hdrip" | "hc hd-rip" | "hdtv" => 5,
        "dvd remux" => 4,
        "dvdrip" => 3,
        _ => 2,
    }
}

fn merge_langs<'name>(target: &mut Vec<String>, incoming: impl Iterator<Item = &'name str>) {
    for code in incoming {
        if !target.iter().any(|held| held == code) {
            target.push(code.to_owned());
        }
    }
}

fn resolve_audio_langs(preferred: &[String], original: Option<&str>) -> Vec<String> {
    let mut resolved = Vec::with_capacity(preferred.len());
    for entry in preferred {
        let code = if entry == ORIGINAL {
            match original {
                Some(orig) => orig,
                None => continue,
            }
        } else {
            entry.as_str()
        };
        if !resolved.iter().any(|held| held == code) {
            resolved.push(code.to_owned());
        }
    }
    resolved
}

/// Higher is better: 0 for no match, up to `preferred.len()` for the first preferred language.
fn language_match_score(available: &[String], preferred: &[String]) -> usize {
    preferred
        .iter()
        .enumerate()
        .find_map(|(pos, wanted)| {
            available
                .iter()
                .any(|have| have == wanted)
                .then_some(preferred.len() - pos)
        })
        .unwrap_or(0)
}

struct EvaluatedSource<'src> {
    source: &'src InternalSource,
    /// True when every constrained container/video/height/audio dimension is known to play here.
    surely_plays: bool,
    /// Playable (and unknown-codec) audio tracks, paired with whether the track surely plays.
    playable_audio: Vec<(&'src InternalAudio, bool)>,
    audio_langs: Vec<String>,
    /// Inside subtitles only (`None` when the file's inside has never been read).
    inside_sub_langs: Option<Vec<String>>,
}

fn inside_sub_allowed(track: &InternalSub, can_play: Option<&CanPlay>) -> bool {
    if track.origin != SubtitleOrigin::Embedded {
        return true;
    }
    let Some(allowed) = can_play.and_then(|cap| cap.inside_subtitles.as_ref()) else {
        return true;
    };
    if allowed.is_empty() {
        return false;
    }
    match track.inside_kind {
        Some(kind) => allowed.iter().any(|item| item == kind),
        None if track.is_text => allowed
            .iter()
            .any(|item| matches!(item.as_str(), "srt" | "ass" | "vtt")),
        None => allowed
            .iter()
            .any(|item| matches!(item.as_str(), "pgs" | "vobsub" | "dvbsub")),
    }
}

fn hidden_inside(source: &InternalSource, can_play: Option<&CanPlay>) -> Vec<u32> {
    source
        .sub_tracks
        .iter()
        .filter(|track| !inside_sub_allowed(track, can_play))
        .filter_map(|track| track.embedded_track)
        .collect()
}

fn evaluate_source<'src>(
    source: &'src InternalSource,
    can_play: Option<&CanPlay>,
) -> Option<EvaluatedSource<'src>> {
    let mut surely_plays = true;

    if let Some(cap) = can_play {
        if let Some(allowed) = &cap.containers {
            match source.container.as_deref() {
                Some(container) if !allowed.iter().any(|ok| ok == container) => return None,
                Some(_) => {}
                None => surely_plays = false,
            }
        }
        if let Some(max_height) = cap.height {
            match source.height {
                Some(height) if height > max_height => return None,
                Some(_) => {}
                None => surely_plays = false,
            }
        }
        if cap.hdr == Some(false) && source.is_hdr {
            return None;
        }
        if cap.tracks.is_some_and(|most| source.tracks_inside > most) {
            return None;
        }
        if let Some(allowed) = &cap.video {
            match source.video_codec.as_deref() {
                Some(codec) if !allowed.iter().any(|ok| ok == codec) => return None,
                // Hardly any chip decodes H.264 in 10 bits, and no device says so.
                Some("h264") if source.is_ten_bit => surely_plays = false,
                Some(_) => {}
                None => surely_plays = false,
            }
        }
    }

    let playable_audio: Vec<(&InternalAudio, bool)> =
        if let Some(allowed) = can_play.and_then(|cap| cap.audio.as_ref()) {
            let mut kept = Vec::new();
            for track in &source.audio_tracks {
                match track.codec.as_deref() {
                    Some(codec) if allowed.iter().any(|ok| ok == codec) => kept.push((track, true)),
                    Some(_) => {}
                    None => kept.push((track, false)),
                }
            }
            if !source.audio_tracks.is_empty() && kept.is_empty() {
                return None;
            }
            if !kept.iter().any(|(_, sure)| *sure) {
                surely_plays = false;
            }
            kept
        } else {
            source
                .audio_tracks
                .iter()
                .map(|track| (track, true))
                .collect()
        };

    let mut audio_langs = Vec::new();
    merge_langs(
        &mut audio_langs,
        playable_audio
            .iter()
            .filter_map(|(track, _)| track.language.as_deref()),
    );
    let any_track_named = source
        .audio_tracks
        .iter()
        .any(|track| track.language.is_some());
    if audio_langs.is_empty() && !any_track_named {
        merge_langs(
            &mut audio_langs,
            source.audio_hint_langs.iter().map(String::as_str),
        );
    }

    let inside_sub_langs = if source.inside_read {
        let mut langs = Vec::new();
        merge_langs(
            &mut langs,
            source
                .sub_tracks
                .iter()
                .filter(|track| {
                    track.origin == SubtitleOrigin::Embedded
                        && !track.is_forced
                        && inside_sub_allowed(track, can_play)
                })
                .filter_map(|track| track.language.as_deref()),
        );
        Some(langs)
    } else {
        None
    };

    Some(EvaluatedSource {
        source,
        surely_plays,
        playable_audio,
        audio_langs,
        inside_sub_langs,
    })
}

/// Filters by device capabilities and orders playable files best first:
/// not refused in this play, starts at once before must be fetched, never refused before refused earlier (longest ago
/// first), surely plays before unknown codec, audio & inside subtitles, picture.
fn rank_sources<'src>(
    sources: &'src [InternalSource],
    can_play: Option<&CanPlay>,
    settings: &Settings,
    choice: Option<&TitleChoice>,
    original_language: Option<&str>,
    refused: &Refused,
) -> Vec<EvaluatedSource<'src>> {
    let audio_pref = resolve_audio_langs(&settings.effective_audio(choice), original_language);
    let (subtitles_on, sub_pref) = settings.effective_subtitles(choice);
    let mut ranked: Vec<EvaluatedSource<'src>> = sources
        .iter()
        .filter_map(|source| evaluate_source(source, can_play))
        .collect();
    ranked.sort_by_key(|item| {
        let source = item.source;
        let audio_score = language_match_score(&item.audio_langs, &audio_pref);
        let sub_score = if subtitles_on {
            item.inside_sub_langs
                .as_deref()
                .map_or(0, |langs| language_match_score(langs, &sub_pref))
        } else {
            0
        };
        (
            refused.is_here(&source.reject_key),
            !source.is_instant,
            refused.at(&source.reject_key),
            !item.surely_plays,
            std::cmp::Reverse(audio_score),
            std::cmp::Reverse(sub_score),
            !source.is_hdr,
            std::cmp::Reverse(source.picture_tier),
            std::cmp::Reverse(source.bitrate),
            source.order,
        )
    });
    ranked
}

/// Sizes a candidate for keeping on the phone:
/// - Tier 0: known size with quality 720p or higher and at least 1.5 Mbit/s average (`bytes` over expected length), smallest first.
/// - Tier 1: known size below that floor (including SD and unknown quality), smallest first.
/// - Tier 2: unknown size, last.
fn keep_size_key(source: &InternalSource, expected_duration_ms: Option<u64>) -> (u8, u64) {
    let Some(bytes) = source.size_bytes.filter(|&size| size > 0) else {
        return (2, u64::MAX);
    };
    let quality_ok = matches!(
        source.quality,
        Quality::Uhd4k | Quality::FullHd | Quality::Hd720
    );
    let duration_ms = expected_duration_ms
        .filter(|&ms| ms > 0)
        .or_else(|| source.duration_ms.filter(|&ms| ms > 0));
    let bitrate_ok = duration_ms.is_some_and(|ms| {
        u128::from(bytes).saturating_mul(8) >= KEEP_MIN_BITS_PER_MS.saturating_mul(u128::from(ms))
    });
    if quality_ok && bitrate_ok {
        (0, bytes)
    } else {
        (1, bytes)
    }
}

/// Filters to ready (`is_instant`) versions playable on this device and orders them for keeping:
/// best audio & inside-subtitle fit first, surely playable before unknown codecs, then smallest
/// file meeting >= 720p quality and >= 1.5 Mbit/s average, else smallest of all, unknown size last.
fn rank_keep_sources<'src>(
    sources: &'src [InternalSource],
    can_play: Option<&CanPlay>,
    settings: &Settings,
    choice: Option<&TitleChoice>,
    original_language: Option<&str>,
    expected_duration_ms: Option<u64>,
) -> Vec<EvaluatedSource<'src>> {
    let audio_pref = resolve_audio_langs(&settings.effective_audio(choice), original_language);
    let (subtitles_on, sub_pref) = settings.effective_subtitles(choice);
    let mut ranked: Vec<EvaluatedSource<'src>> = sources
        .iter()
        .filter(|source| source.is_instant)
        .filter_map(|source| evaluate_source(source, can_play))
        .collect();
    ranked.sort_by_key(|item| {
        let source = item.source;
        let audio_score = language_match_score(&item.audio_langs, &audio_pref);
        let sub_score = if subtitles_on {
            item.inside_sub_langs
                .as_deref()
                .map_or(0, |langs| language_match_score(langs, &sub_pref))
        } else {
            0
        };
        let (size_tier, size_sort) = keep_size_key(source, expected_duration_ms);
        (
            std::cmp::Reverse(audio_score),
            std::cmp::Reverse(sub_score),
            !item.surely_plays,
            size_tier,
            size_sort,
            std::cmp::Reverse(source.height.unwrap_or(0)),
            std::cmp::Reverse(source.picture_tier),
            source.order,
        )
    });
    ranked
}

/// Auto-picks the best playable file: starts at once first, never refused first, surely plays first, then highest quality.
#[cfg(test)]
fn pick_best(ranked: &[EvaluatedSource<'_>], refused: &Refused) -> Option<String> {
    pick_best_excluding(ranked, refused, &HashSet::new())
}

fn pick_best_excluding(
    ranked: &[EvaluatedSource<'_>],
    refused: &Refused,
    skipped_ids: &HashSet<String>,
) -> Option<String> {
    pick_next_candidate(ranked, refused, skipped_ids, false)
}

/// Returns the candidates that were not refused in this play and are not skipped, in preference order:
/// `(sure, instant)`, `(not sure, instant)`, `(refused in an earlier play, instant)`, and then the same three for what has
/// to be fetched. Highest quality first within each tier, and of the refused ones the one refused longest ago.
fn ordered_candidates<'src>(
    ranked: &'src [EvaluatedSource<'src>],
    refused: &Refused,
    skipped_ids: &HashSet<String>,
    instant_only_required: bool,
) -> Vec<&'src EvaluatedSource<'src>> {
    let instant_passes: &[bool] = if instant_only_required {
        &[true]
    } else {
        &[true, false]
    };
    let mut out = Vec::new();
    for &want_instant in instant_passes {
        let open: Vec<&EvaluatedSource<'_>> = ranked
            .iter()
            .filter(|item| {
                item.source.is_instant == want_instant
                    && !refused.is_here(&item.source.reject_key)
                    && !skipped_ids.contains(&item.source.opaque_id)
            })
            .collect();
        for want_surely in [true, false] {
            for quality in Quality::ALL {
                out.extend(open.iter().copied().filter(|item| {
                    refused.at(&item.source.reject_key) == 0
                        && item.source.quality == quality
                        && item.surely_plays == want_surely
                }));
            }
        }
        let mut at_the_back: Vec<&EvaluatedSource<'_>> = open
            .into_iter()
            .filter(|item| refused.at(&item.source.reject_key) > 0)
            .collect();
        at_the_back.sort_by_key(|item| refused.at(&item.source.reject_key));
        out.extend(at_the_back);
    }
    out
}

fn pick_next_candidate(
    ranked: &[EvaluatedSource<'_>],
    refused: &Refused,
    skipped_ids: &HashSet<String>,
    instant_only_required: bool,
) -> Option<String> {
    ordered_candidates(ranked, refused, skipped_ids, instant_only_required)
        .first()
        .map(|found| found.source.opaque_id.clone())
}

fn pick_audio_track(tracks: &[(&InternalAudio, bool)], preferred: &[String]) -> Option<u32> {
    for surely_only in [true, false] {
        for wanted in preferred {
            if let Some((track, _)) = tracks.iter().find(|(track, sure)| {
                (!surely_only || *sure) && track.language.as_deref() == Some(wanted.as_str())
            }) {
                return Some(track.index);
            }
        }
        if let Some((track, _)) = tracks
            .iter()
            .find(|(track, sure)| (!surely_only || *sure) && track.is_default)
            .or_else(|| tracks.iter().find(|(_, sure)| !surely_only || *sure))
        {
            return Some(track.index);
        }
    }
    None
}

fn bytes_to_kb(bytes: u64) -> u64 {
    if bytes == 0 {
        0
    } else {
        bytes.saturating_add(1023) / 1024
    }
}

/// True when the chosen file has embedded subtitles inside and the first subtitle language this
/// viewer gets has only outside subtitles (no full embedded subtitle in that language).
fn should_read_ruler_for_ready(
    source: &InternalSource,
    subtitles: &[SubtitleGroup],
    preferred: &[String],
    subtitles_on: bool,
) -> bool {
    if !subtitles_on {
        return false;
    }
    let has_embedded_inside = source
        .sub_tracks
        .iter()
        .any(|track| track.origin == SubtitleOrigin::Embedded);
    if !has_embedded_inside {
        return false;
    }
    let Some(first_group) = preferred
        .iter()
        .find_map(|wanted| subtitles.iter().find(|group| &group.language == wanted))
    else {
        return false;
    };
    let has_full_embedded = first_group
        .tracks
        .iter()
        .any(|track| track.origin == SubtitleOrigin::Embedded && !track.is_forced);
    let has_outside = first_group
        .tracks
        .iter()
        .any(|track| track.origin != SubtitleOrigin::Embedded);
    !has_full_embedded && has_outside
}

fn subtitle_rank(track: &InternalSub, fit: Option<FitOutcome>) -> u8 {
    if track.origin == SubtitleOrigin::Embedded {
        return 0;
    }
    match fit {
        Some(FitOutcome::Moved | FitOutcome::Right) => 1,
        None => match track.origin {
            SubtitleOrigin::Embedded => 0,
            SubtitleOrigin::Matched => 2,
            SubtitleOrigin::Other => 3,
        },
        Some(FitOutcome::Refused) => 4,
    }
}

/// One entry per language, with candidates ordered:
/// embedded, known to fit/moved, made for this file (matched), others, known not to fit.
fn group_subtitles(
    tracks: &[&InternalSub],
    preferred: &[String],
    fits: &HashMap<String, FitOutcome>,
) -> Vec<SubtitleGroup> {
    let mut by_language: BTreeMap<String, Vec<&InternalSub>> = BTreeMap::new();
    for &track in tracks {
        let Some(language) = track.language.as_ref() else {
            continue;
        };
        by_language.entry(language.clone()).or_default().push(track);
    }
    let mut groups: Vec<SubtitleGroup> = by_language
        .into_iter()
        .map(|(language, mut list)| {
            list.sort_by_key(|track| {
                let fit = track
                    .bad_sub_key
                    .as_ref()
                    .and_then(|key| fits.get(key).copied());
                (subtitle_rank(track, fit), track.is_forced, track.is_sdh)
            });
            let built = list
                .into_iter()
                .map(|track| {
                    let fit = track
                        .bad_sub_key
                        .as_ref()
                        .and_then(|key| fits.get(key).copied());
                    let is_synced = track.origin == SubtitleOrigin::Embedded
                        || matches!(fit, Some(FitOutcome::Moved | FitOutcome::Right));
                    SubtitleTrack {
                        id: track.id.clone(),
                        origin: track.origin,
                        index: track.embedded_index,
                        track: track.embedded_track,
                        url: track
                            .url_index
                            .map(|_| format!("/api/subtitles/{}", track.id)),
                        is_forced: track.is_forced,
                        is_sdh: track.is_sdh,
                        is_synced,
                    }
                })
                .collect();
            SubtitleGroup {
                language,
                tracks: built,
            }
        })
        .collect();
    groups.sort_by_key(|group| {
        let place = preferred
            .iter()
            .position(|wanted| wanted == &group.language)
            .unwrap_or(usize::MAX);
        (place, group.language.clone())
    });
    groups
}

fn pick_subtitle_track(groups: &[SubtitleGroup], preferred: &[String]) -> Option<String> {
    for wanted in preferred {
        if let Some(group) = groups.iter().find(|group| &group.language == wanted) {
            let best = group
                .tracks
                .iter()
                .find(|track| !track.is_forced)
                .or_else(|| group.tracks.first());
            if let Some(track) = best {
                return Some(track.id.clone());
            }
        }
    }
    None
}

/// Maps ISO 639-1, ISO 639-2 (T and B), BCP-47 tags, and English names to two-letter codes.
pub fn normalize_language(raw: &str, known: &[Language]) -> Option<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty()
        || matches!(
            trimmed.as_str(),
            "und" | "mul" | "zxx" | "unknown" | "multi" | "dual audio" | "dubbed" | "original"
        )
    {
        return None;
    }
    let head = trimmed.split(['-', '_', ' ']).next().unwrap_or(&trimmed);
    if is_language(head) {
        return Some(head.to_owned());
    }
    if let Some(code) = iso639_2_to_1(head) {
        return Some(code.to_owned());
    }
    if let Some(code) = english_name_to_1(&trimmed) {
        return Some(code.to_owned());
    }
    known.iter().find_map(|language| {
        let english = language
            .english_name
            .split([';', '('])
            .next()
            .unwrap_or("")
            .trim();
        (english.eq_ignore_ascii_case(&trimmed) || language.name.eq_ignore_ascii_case(&trimmed))
            .then(|| language.code.clone())
    })
}

fn iso639_2_to_1(code: &str) -> Option<&'static str> {
    Some(match code {
        "afr" => "af",
        "alb" | "sqi" => "sq",
        "ara" => "ar",
        "arm" | "hye" => "hy",
        "baq" | "eus" => "eu",
        "ben" => "bn",
        "bos" => "bs",
        "bul" => "bg",
        "cat" => "ca",
        "chi" | "zho" | "zht" | "zhe" => "zh",
        "cze" | "ces" => "cs",
        "dan" => "da",
        "dut" | "nld" => "nl",
        "eng" => "en",
        "est" => "et",
        "fin" => "fi",
        "fre" | "fra" => "fr",
        "geo" | "kat" => "ka",
        "ger" | "deu" => "de",
        "glg" => "gl",
        "gre" | "ell" => "el",
        "heb" => "he",
        "hin" => "hi",
        "hrv" => "hr",
        "hun" => "hu",
        "ice" | "isl" => "is",
        "ind" => "id",
        "gle" => "ga",
        "ita" => "it",
        "jpn" => "ja",
        "kor" => "ko",
        "lat" => "la",
        "lav" => "lv",
        "lit" => "lt",
        "mac" | "mkd" => "mk",
        "may" | "msa" => "ms",
        "nor" | "nob" | "nno" => "no",
        "per" | "fas" => "fa",
        "pol" => "pl",
        "por" | "pob" => "pt",
        "rum" | "ron" => "ro",
        "rus" => "ru",
        "slo" | "slk" => "sk",
        "slv" => "sl",
        "spa" | "spn" => "es",
        "srp" => "sr",
        "swa" => "sw",
        "swe" => "sv",
        "tam" => "ta",
        "tel" => "te",
        "tgl" | "fil" => "tl",
        "tha" => "th",
        "tur" => "tr",
        "ukr" => "uk",
        "urd" => "ur",
        "vie" => "vi",
        "wel" | "cym" => "cy",
        _ => return None,
    })
}

fn english_name_to_1(name: &str) -> Option<&'static str> {
    Some(match name {
        "english" => "en",
        "dutch" | "flemish" | "nederlands" => "nl",
        "french" | "français" => "fr",
        "german" | "deutsch" => "de",
        "spanish" | "español" | "latino" => "es",
        "italian" | "italiano" => "it",
        "portuguese" | "português" | "brazilian" => "pt",
        "japanese" => "ja",
        "korean" => "ko",
        "chinese" | "mandarin" | "cantonese" => "zh",
        "russian" => "ru",
        "arabic" => "ar",
        "hindi" => "hi",
        "turkish" => "tr",
        "polish" => "pl",
        "swedish" => "sv",
        "norwegian" => "no",
        "danish" => "da",
        "finnish" => "fi",
        "czech" => "cs",
        "hungarian" => "hu",
        "romanian" => "ro",
        "greek" => "el",
        "hebrew" => "he",
        "thai" => "th",
        "vietnamese" => "vi",
        "indonesian" => "id",
        "ukrainian" => "uk",
        _ => return None,
    })
}

enum WatchedAction {
    Movie {
        watched: bool,
        at: Option<f64>,
    },
    WholeSeries {
        watched: bool,
    },
    SingleEpisode {
        season: u32,
        episode: u32,
        watched: bool,
        at: Option<f64>,
    },
    UpTo {
        season: u32,
        episode: u32,
    },
    ExactEpisodes(BTreeSet<(u32, u32)>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AioWatchedCall {
    MarkPlayed(String),
    UnmarkPlayed(String),
    PlayedUpTo(String),
    SetPosition(String, u64),
}

fn valid_resume_at(at: f64) -> bool {
    at.is_finite() && at > 0.0 && at < WATCHED_AT_MAX
}

fn validate_watched_request(kind: Kind, req: &WatchedRequest) -> PageResult<WatchedAction> {
    let primary = usize::from(req.watched.is_some())
        + usize::from(req.up_to.is_some())
        + usize::from(req.episodes.is_some());
    if primary != 1 {
        return Err(PageError::BadRequest);
    }
    if let Some(flag) = req.watched {
        match (req.season, req.episode) {
            (None, None) => {
                if kind == Kind::Movie {
                    if let Some(at) = req.at
                        && (flag || !valid_resume_at(at))
                    {
                        return Err(PageError::BadRequest);
                    }
                    Ok(WatchedAction::Movie {
                        watched: flag,
                        at: req.at,
                    })
                } else {
                    if req.at.is_some() {
                        return Err(PageError::BadRequest);
                    }
                    Ok(WatchedAction::WholeSeries { watched: flag })
                }
            }
            (Some(season), Some(episode)) => {
                if kind != Kind::Series
                    || episode == 0
                    || season > SEASON_EPISODE_MAX
                    || episode > SEASON_EPISODE_MAX
                {
                    return Err(PageError::BadRequest);
                }
                if let Some(at) = req.at
                    && (flag || !valid_resume_at(at))
                {
                    return Err(PageError::BadRequest);
                }
                Ok(WatchedAction::SingleEpisode {
                    season,
                    episode,
                    watched: flag,
                    at: req.at,
                })
            }
            _ => Err(PageError::BadRequest),
        }
    } else if let Some(ref ep_ref) = req.up_to {
        if kind != Kind::Series
            || req.season.is_some()
            || req.episode.is_some()
            || req.at.is_some()
            || ep_ref.season == 0
            || ep_ref.episode == 0
            || ep_ref.season > SEASON_EPISODE_MAX
            || ep_ref.episode > SEASON_EPISODE_MAX
        {
            return Err(PageError::BadRequest);
        }
        Ok(WatchedAction::UpTo {
            season: ep_ref.season,
            episode: ep_ref.episode,
        })
    } else if let Some(ref list) = req.episodes {
        if kind != Kind::Series
            || req.season.is_some()
            || req.episode.is_some()
            || req.at.is_some()
            || list.len() > WATCHED_EPISODES_MAX
        {
            return Err(PageError::BadRequest);
        }
        let mut set = BTreeSet::new();
        for &[season, episode] in list {
            if episode == 0 || season > SEASON_EPISODE_MAX || episode > SEASON_EPISODE_MAX {
                return Err(PageError::BadRequest);
            }
            set.insert((season, episode));
        }
        Ok(WatchedAction::ExactEpisodes(set))
    } else {
        Err(PageError::BadRequest)
    }
}

fn round_at(at: f64) -> f64 {
    (at.clamp(0.0, 1.0) * 1000.0).round() / 1000.0
}

fn position_ms_from_at(at: f64, duration_ms: u64) -> u64 {
    let scaled = (at.clamp(0.0, 1.0) * 10_000.0).round();
    let basis = u64::from(
        (0..=10_000_u32)
            .min_by(|lhs, rhs| {
                (f64::from(*lhs) - scaled)
                    .abs()
                    .total_cmp(&(f64::from(*rhs) - scaled).abs())
            })
            .unwrap_or(0),
    );
    (duration_ms.saturating_mul(basis) + 5_000) / 10_000
}

fn movie_duration_ms(title: &crate::title::Title, watch: &Watch) -> u64 {
    if let Some(mins) = title.minutes.filter(|&mins| mins > 0) {
        return u64::from(mins) * 60_000;
    }
    if let Some(dur) = watch
        .seen
        .iter()
        .filter(|seen| seen.title == title.id && seen.season.is_none() && seen.duration_ms > 0)
        .map(|seen| seen.duration_ms)
        .max()
    {
        return dur;
    }
    if let Some(dur) = watch
        .started
        .iter()
        .find(|started| {
            started.title == title.id && started.episode == 0 && started.duration_ms > 0
        })
        .map(|started| started.duration_ms)
    {
        return dur;
    }
    90 * 60_000
}

fn episode_duration_ms(
    title: &crate::title::Title,
    show: &Show,
    watch: &Watch,
    season: u32,
    episode: u32,
) -> u64 {
    if let Some(mins) = show
        .episode(season, episode)
        .and_then(|item| item.minutes)
        .or(title.minutes)
        .filter(|&mins| mins > 0)
    {
        return u64::from(mins) * 60_000;
    }
    if let Some(dur) = watch
        .seen
        .iter()
        .find(|seen| {
            seen.title == title.id
                && seen.season == Some(season)
                && seen.episode == Some(episode)
                && seen.duration_ms > 0
        })
        .map(|seen| seen.duration_ms)
    {
        return dur;
    }
    45 * 60_000
}

fn build_before_body(
    title: &crate::title::Title,
    watch: &Watch,
    action: &WatchedAction,
    current_watched_eps: &BTreeSet<(u32, u32)>,
    cfg: &recommender::RecommenderConfig,
) -> WatchedRequest {
    match action {
        WatchedAction::Movie { .. } => {
            let is_watched = watch.seen.iter().any(|seen| {
                seen.title == title.id
                    && seen.season.is_none()
                    && recommender::is_movie_finished(
                        &recommender::WatchMovie {
                            title: crate::library::rec_id(&title.id),
                            is_finished: seen.is_finished,
                            play_count: seen.play_count,
                            position_ms: seen.position_ms,
                            duration_ms: seen.duration_ms,
                            at: seen.at,
                            last_ms: seen.last_ms,
                        },
                        title.minutes,
                        cfg,
                    )
            });
            if is_watched {
                WatchedRequest {
                    watched: Some(true),
                    ..WatchedRequest::default()
                }
            } else {
                let prev_at = watch
                    .place_in(&title.id)
                    .filter(|started| started.episode == 0)
                    .map(|started| started.at)
                    .or_else(|| {
                        watch
                            .seen
                            .iter()
                            .filter(|seen| {
                                seen.title == title.id
                                    && seen.season.is_none()
                                    && !seen.is_finished
                                    && seen.at > 0.0
                            })
                            .max_by_key(|seen| seen.last_ms)
                            .map(|seen| seen.at)
                    })
                    .map(round_at)
                    .filter(|&val| valid_resume_at(val));
                WatchedRequest {
                    watched: Some(false),
                    at: prev_at,
                    ..WatchedRequest::default()
                }
            }
        }
        WatchedAction::SingleEpisode {
            season, episode, ..
        } => {
            if current_watched_eps.contains(&(*season, *episode)) {
                WatchedRequest {
                    watched: Some(true),
                    season: Some(*season),
                    episode: Some(*episode),
                    ..WatchedRequest::default()
                }
            } else {
                let prev_at = watch
                    .place_in(&title.id)
                    .filter(|started| started.season == *season && started.episode == *episode)
                    .map(|started| started.at)
                    .or_else(|| {
                        watch
                            .seen
                            .iter()
                            .filter(|seen| {
                                seen.title == title.id
                                    && seen.season == Some(*season)
                                    && seen.episode == Some(*episode)
                                    && !seen.is_finished
                                    && seen.at > 0.0
                            })
                            .max_by_key(|seen| seen.last_ms)
                            .map(|seen| seen.at)
                    })
                    .map(round_at)
                    .filter(|&val| valid_resume_at(val));
                WatchedRequest {
                    watched: Some(false),
                    season: Some(*season),
                    episode: Some(*episode),
                    at: prev_at,
                    ..WatchedRequest::default()
                }
            }
        }
        WatchedAction::WholeSeries { .. }
        | WatchedAction::UpTo { .. }
        | WatchedAction::ExactEpisodes(_) => WatchedRequest {
            episodes: Some(
                current_watched_eps
                    .iter()
                    .take(WATCHED_EPISODES_MAX)
                    .map(|&(season, episode)| [season, episode])
                    .collect(),
            ),
            ..WatchedRequest::default()
        },
    }
}

fn plan_unmark_set(
    title_id: &TitleId,
    to_unmark: &BTreeSet<(u32, u32)>,
    keep_set: &BTreeSet<(u32, u32)>,
    resolve_ep: &impl Fn(u32, u32) -> PageResult<String>,
) -> PageResult<Vec<AioWatchedCall>> {
    let mut by_season: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for &(season, episode) in to_unmark {
        by_season.entry(season).or_default().push(episode);
    }
    let mut calls = Vec::new();
    for (season, episodes) in by_season {
        let keeps_any = keep_set.iter().any(|&(keep_s, _)| keep_s == season);
        if !keeps_any
            && episodes.len() > 1
            && let Some(season_id) = title_id.packed_season_id(season)
        {
            calls.push(AioWatchedCall::UnmarkPlayed(season_id));
            continue;
        }
        for episode in episodes {
            calls.push(AioWatchedCall::UnmarkPlayed(resolve_ep(season, episode)?));
        }
    }
    Ok(calls)
}

fn plan_watched_calls(
    title: &crate::title::Title,
    show: &Show,
    watch: &Watch,
    action: &WatchedAction,
    aired_regular: &[(u32, u32)],
    aired_set: &BTreeSet<(u32, u32)>,
    current_watched: &BTreeSet<(u32, u32)>,
    resolve_ep: impl Fn(u32, u32) -> PageResult<String>,
    resolve_root: impl Fn() -> PageResult<String>,
) -> PageResult<Vec<AioWatchedCall>> {
    let mut calls = Vec::new();
    match action {
        WatchedAction::Movie { watched, at } => {
            let item_id = resolve_root()?;
            if *watched {
                calls.push(AioWatchedCall::MarkPlayed(item_id));
            } else {
                calls.push(AioWatchedCall::UnmarkPlayed(item_id.clone()));
                if let Some(frac) = at {
                    let dur_ms = movie_duration_ms(title, watch);
                    let pos_ms = position_ms_from_at(*frac, dur_ms);
                    calls.push(AioWatchedCall::SetPosition(
                        item_id,
                        pos_ms.saturating_mul(TICKS_PER_MS),
                    ));
                }
            }
        }
        WatchedAction::SingleEpisode {
            season,
            episode,
            watched,
            at,
        } => {
            let ep_id = resolve_ep(*season, *episode)?;
            if *watched {
                calls.push(AioWatchedCall::MarkPlayed(ep_id));
            } else {
                calls.push(AioWatchedCall::UnmarkPlayed(ep_id.clone()));
                if let Some(frac) = at {
                    let dur_ms = episode_duration_ms(title, show, watch, *season, *episode);
                    let pos_ms = position_ms_from_at(*frac, dur_ms);
                    calls.push(AioWatchedCall::SetPosition(
                        ep_id,
                        pos_ms.saturating_mul(TICKS_PER_MS),
                    ));
                }
            }
        }
        WatchedAction::WholeSeries { watched } => {
            if *watched {
                if let Some(&(last_s, last_e)) = aired_regular.iter().max() {
                    calls.push(AioWatchedCall::PlayedUpTo(resolve_ep(last_s, last_e)?));
                }
            } else {
                calls.push(AioWatchedCall::UnmarkPlayed(resolve_root()?));
            }
        }
        WatchedAction::UpTo { season, episode } => {
            if !aired_set.contains(&(*season, *episode)) {
                return Err(PageError::BadRequest);
            }
            calls.push(AioWatchedCall::PlayedUpTo(resolve_ep(*season, *episode)?));
            // Unmark ONLY what is currently marked after `(season, episode)`, leaving specials untouched.
            let later_seasons: BTreeSet<u32> = current_watched
                .iter()
                .filter(|&&(cur_s, _)| cur_s > *season)
                .map(|&(cur_s, _)| cur_s)
                .collect();
            for later_s in later_seasons {
                if let Some(season_id) = title.id.packed_season_id(later_s) {
                    calls.push(AioWatchedCall::UnmarkPlayed(season_id));
                } else {
                    for &(_, later_e) in current_watched
                        .iter()
                        .filter(|&&(cur_s, _)| cur_s == later_s)
                    {
                        calls.push(AioWatchedCall::UnmarkPlayed(resolve_ep(later_s, later_e)?));
                    }
                }
            }
            for &(_, later_e) in current_watched
                .iter()
                .filter(|&&(cur_s, cur_e)| cur_s == *season && cur_e > *episode)
            {
                calls.push(AioWatchedCall::UnmarkPlayed(resolve_ep(*season, later_e)?));
            }
        }
        WatchedAction::ExactEpisodes(wanted) => {
            if wanted.is_empty() {
                if !current_watched.is_empty() {
                    calls.push(AioWatchedCall::UnmarkPlayed(resolve_root()?));
                }
                return Ok(calls);
            }
            // Strategy 1: direct diff from current_watched.
            let mut direct = Vec::new();
            let to_unmark: BTreeSet<(u32, u32)> =
                current_watched.difference(wanted).copied().collect();
            direct.extend(plan_unmark_set(&title.id, &to_unmark, wanted, &resolve_ep)?);
            for &(season, episode) in wanted.difference(current_watched) {
                direct.push(AioWatchedCall::MarkPlayed(resolve_ep(season, episode)?));
            }

            // Strategy 2: PlayedUpTo(last wanted aired regular ep) + Mark missing + Delete unwanted.
            let last_regular =
                wanted.iter().rev().copied().find(|&(season, episode)| {
                    season > 0 && aired_set.contains(&(season, episode))
                });
            let via_upto = if let Some((last_s, last_e)) = last_regular {
                let mut seq = vec![AioWatchedCall::PlayedUpTo(resolve_ep(last_s, last_e)?)];
                let mut after_upto = current_watched.clone();
                for &(air_s, air_e) in aired_regular {
                    if (air_s, air_e) <= (last_s, last_e) {
                        after_upto.insert((air_s, air_e));
                    }
                }
                for &(season, episode) in wanted.difference(&after_upto) {
                    seq.push(AioWatchedCall::MarkPlayed(resolve_ep(season, episode)?));
                }
                let unwanted: BTreeSet<(u32, u32)> =
                    after_upto.difference(wanted).copied().collect();
                seq.extend(plan_unmark_set(&title.id, &unwanted, wanted, &resolve_ep)?);
                Some(seq)
            } else {
                None
            };

            calls = match via_upto {
                Some(seq) if seq.len() < direct.len() => seq,
                _ => direct,
            };
        }
    }
    Ok(calls)
}

fn apply_watched_locally(
    watch: &mut Watch,
    title: &crate::title::Title,
    show: &Show,
    action: &WatchedAction,
    aired_regular: &[(u32, u32)],
    aired_set: &BTreeSet<(u32, u32)>,
    now: i64,
) -> bool {
    let title_id = &title.id;
    match action {
        WatchedAction::Movie { watched, at } => {
            let prev_play_count = watch
                .seen
                .iter()
                .filter(|seen| seen.title == *title_id && seen.season.is_none())
                .map(|seen| seen.play_count)
                .max()
                .unwrap_or(0);
            let dur_ms = movie_duration_ms(title, watch);
            watch.seen.retain(|seen| seen.title != *title_id);
            watch.started.retain(|started| started.title != *title_id);
            if *watched {
                watch.seen.push(Seen {
                    title: title_id.clone(),
                    season: None,
                    episode: None,
                    is_finished: true,
                    at: 0.0,
                    last_ms: now,
                    play_count: prev_play_count.saturating_add(1),
                    position_ms: 0,
                    duration_ms: dur_ms,
                });
                true
            } else {
                if let Some(frac) = at {
                    let pos_ms = position_ms_from_at(*frac, dur_ms);
                    watch.started.insert(
                        0,
                        Started {
                            title: title_id.clone(),
                            season: 0,
                            episode: 0,
                            episode_name: String::new(),
                            at: round_at(*frac),
                            minutes: title.minutes,
                            last_ms: now,
                            position_ms: pos_ms,
                            duration_ms: dur_ms,
                            is_played: false,
                            play_count: 0,
                            is_new: false,
                        },
                    );
                    watch.seen.push(Seen {
                        title: title_id.clone(),
                        season: None,
                        episode: None,
                        is_finished: false,
                        at: round_at(*frac),
                        last_ms: now,
                        play_count: 0,
                        position_ms: pos_ms,
                        duration_ms: dur_ms,
                    });
                }
                false
            }
        }
        WatchedAction::WholeSeries { watched } => {
            let prev_ms = prev_episode_timestamps(watch, title_id);
            watch.started.retain(|started| started.title != *title_id);
            if *watched {
                // Keep specials (season 0); mark all regular aired episodes.
                watch
                    .seen
                    .retain(|seen| seen.title != *title_id || seen.season == Some(0));
                for &(season, episode) in aired_regular {
                    let dur_ms = episode_duration_ms(title, show, watch, season, episode);
                    watch.seen.push(Seen {
                        title: title_id.clone(),
                        season: Some(season),
                        episode: Some(episode),
                        is_finished: true,
                        at: 0.0,
                        last_ms: prev_ms.get(&(season, episode)).copied().unwrap_or(now),
                        play_count: 1,
                        position_ms: 0,
                        duration_ms: dur_ms,
                    });
                }
                !aired_regular.is_empty()
            } else {
                // Unmarks everything, specials too.
                watch.seen.retain(|seen| seen.title != *title_id);
                false
            }
        }
        WatchedAction::SingleEpisode {
            season,
            episode,
            watched,
            at,
        } => {
            let dur_ms = episode_duration_ms(title, show, watch, *season, *episode);
            watch.seen.retain(|seen| {
                !(seen.title == *title_id
                    && seen.season == Some(*season)
                    && seen.episode == Some(*episode))
            });
            watch.started.retain(|started| started.title != *title_id);
            if *watched {
                watch.seen.push(Seen {
                    title: title_id.clone(),
                    season: Some(*season),
                    episode: Some(*episode),
                    is_finished: true,
                    at: 0.0,
                    last_ms: now,
                    play_count: 1,
                    position_ms: 0,
                    duration_ms: dur_ms,
                });
            } else if let Some(frac) = at {
                let pos_ms = position_ms_from_at(*frac, dur_ms);
                let ep_info = show.episode(*season, *episode);
                watch.started.insert(
                    0,
                    Started {
                        title: title_id.clone(),
                        season: *season,
                        episode: *episode,
                        episode_name: ep_info.map(|info| info.name.clone()).unwrap_or_default(),
                        at: round_at(*frac),
                        minutes: ep_info.and_then(|info| info.minutes).or(title.minutes),
                        last_ms: now,
                        position_ms: pos_ms,
                        duration_ms: dur_ms,
                        is_played: false,
                        play_count: 0,
                        is_new: false,
                    },
                );
                watch.seen.push(Seen {
                    title: title_id.clone(),
                    season: Some(*season),
                    episode: Some(*episode),
                    is_finished: false,
                    at: round_at(*frac),
                    last_ms: now,
                    play_count: 0,
                    position_ms: pos_ms,
                    duration_ms: dur_ms,
                });
            }
            if watch.place_in(title_id).is_none() {
                insert_next_started(watch, title_id, show);
            }
            series_all_aired_watched(watch, title_id, aired_set)
        }
        WatchedAction::UpTo { season, episode } => {
            let prev_ms = prev_episode_timestamps(watch, title_id);
            watch.started.retain(|started| started.title != *title_id);
            // Specials (season 0) stay as they are; replace regular episodes.
            watch
                .seen
                .retain(|seen| seen.title != *title_id || seen.season == Some(0));
            for &(air_s, air_e) in aired_regular {
                if (air_s, air_e) <= (*season, *episode) {
                    let dur_ms = episode_duration_ms(title, show, watch, air_s, air_e);
                    watch.seen.push(Seen {
                        title: title_id.clone(),
                        season: Some(air_s),
                        episode: Some(air_e),
                        is_finished: true,
                        at: 0.0,
                        last_ms: prev_ms.get(&(air_s, air_e)).copied().unwrap_or(now),
                        play_count: 1,
                        position_ms: 0,
                        duration_ms: dur_ms,
                    });
                }
            }
            insert_next_started(watch, title_id, show);
            series_all_aired_watched(watch, title_id, aired_set)
        }
        WatchedAction::ExactEpisodes(wanted) => {
            let prev_ms = prev_episode_timestamps(watch, title_id);
            watch.started.retain(|started| started.title != *title_id);
            watch.seen.retain(|seen| seen.title != *title_id);
            for &(season, episode) in wanted {
                let dur_ms = episode_duration_ms(title, show, watch, season, episode);
                watch.seen.push(Seen {
                    title: title_id.clone(),
                    season: Some(season),
                    episode: Some(episode),
                    is_finished: true,
                    at: 0.0,
                    last_ms: prev_ms.get(&(season, episode)).copied().unwrap_or(now),
                    play_count: 1,
                    position_ms: 0,
                    duration_ms: dur_ms,
                });
            }
            insert_next_started(watch, title_id, show);
            series_all_aired_watched(watch, title_id, aired_set)
        }
    }
}

fn prev_episode_timestamps(watch: &Watch, title_id: &TitleId) -> HashMap<(u32, u32), i64> {
    let mut map = HashMap::new();
    for seen in &watch.seen {
        if seen.title == *title_id
            && seen.is_finished
            && let (Some(season), Some(episode)) = (seen.season, seen.episode)
        {
            let entry = map.entry((season, episode)).or_insert(0_i64);
            *entry = (*entry).max(seen.last_ms);
        }
    }
    map
}

fn insert_next_started(watch: &mut Watch, title_id: &TitleId, show: &Show) {
    let latest = watch
        .seen
        .iter()
        .filter(|seen| {
            seen.title == *title_id
                && seen.is_finished
                && seen.season.is_some_and(|season| season > 0)
                && seen.episode.is_some()
        })
        .max_by_key(|seen| (seen.season, seen.episode));
    if let Some(seen) = latest
        && let (Some(season), Some(episode)) = (seen.season, seen.episode)
        && let Some((next_s, next_ep)) = show.after(season, episode)
    {
        watch.started.insert(
            0,
            Started {
                title: title_id.clone(),
                season: next_s,
                episode: next_ep.number,
                episode_name: next_ep.name.clone(),
                at: 0.0,
                minutes: next_ep.minutes,
                last_ms: seen.last_ms,
                position_ms: 0,
                duration_ms: 0,
                is_played: false,
                play_count: 0,
                is_new: false,
            },
        );
    }
}

fn series_all_aired_watched(
    watch: &Watch,
    title_id: &TitleId,
    aired_set: &BTreeSet<(u32, u32)>,
) -> bool {
    if aired_set.is_empty() {
        return false;
    }
    let watched: BTreeSet<(u32, u32)> = watch
        .seen
        .iter()
        .filter(|seen| seen.title == *title_id && seen.is_finished)
        .filter_map(|seen| seen.season.zip(seen.episode))
        .collect();
    aired_set.iter().all(|ep_key| watched.contains(ep_key))
}

struct ValidPlace {
    title_id: TitleId,
    season: Option<u32>,
    episode: Option<u32>,
    position_ms: u64,
    duration_ms: u64,
    at_ms: i64,
}

fn parse_valid_place(raw: serde_json::Value, now_clock_ms: i64) -> Option<ValidPlace> {
    let entry: PlaceEntry = serde_json::from_value(raw).ok()?;
    let title_id = TitleId::parse(&entry.id)?;
    if entry.duration_ms == 0
        || entry.duration_ms > POSITION_MS_MAX
        || entry.position_ms == 0
        || entry.position_ms > entry.duration_ms
    {
        return None;
    }
    if entry.at_ms <= 0
        || entry.at_ms > now_clock_ms
        || now_clock_ms.saturating_sub(entry.at_ms) > PLACES_MAX_AGE_MS
    {
        return None;
    }
    match (entry.season, entry.episode) {
        (None, None) => {
            if matches!(title_id.tmdb_ref(), Some((Kind::Series, _))) {
                return None;
            }
        }
        (Some(season), Some(episode)) => {
            if season == 0
                || episode == 0
                || season > SEASON_EPISODE_MAX
                || episode > SEASON_EPISODE_MAX
                || matches!(title_id.tmdb_ref(), Some((Kind::Movie, _)))
            {
                return None;
            }
        }
        _ => return None,
    }
    Some(ValidPlace {
        title_id,
        season: entry.season,
        episode: entry.episode,
        position_ms: entry.position_ms,
        duration_ms: entry.duration_ms,
        at_ms: entry.at_ms,
    })
}

/// Latest timestamp AIOStreams knows for an actual look at this movie or episode
/// (ignoring synthetic unstarted `NextUp` rows).
fn known_last_look_ms(
    watch: &Watch,
    title_id: &TitleId,
    season: Option<u32>,
    episode: Option<u32>,
) -> Option<i64> {
    let seen_ms = watch
        .seen
        .iter()
        .filter(|seen| seen.title == *title_id && seen.season == season && seen.episode == episode)
        .map(|seen| seen.last_ms);
    let started_ms = watch
        .started
        .iter()
        .filter(|started| {
            started.title == *title_id
                && started.season == season.unwrap_or(0)
                && started.episode == episode.unwrap_or(0)
                && (started.position_ms > 0 || started.at > 0.0 || started.is_played)
        })
        .map(|started| started.last_ms);
    seen_ms.chain(started_ms).max()
}

fn apply_place_locally(
    watch: &mut Watch,
    title: &crate::title::Title,
    show: Option<&Show>,
    entry: &ValidPlace,
    is_finished: bool,
) {
    let title_id = &entry.title_id;
    let prev_seen = watch.seen.iter().filter(|seen| {
        seen.title == *title_id && seen.season == entry.season && seen.episode == entry.episode
    });
    let was_finished = prev_seen.clone().any(|seen| seen.is_finished);
    let prev_play_count = prev_seen.map(|seen| seen.play_count).max().unwrap_or(0);
    let frac = round_at(entry.position_ms as f64 / entry.duration_ms as f64);

    watch.seen.retain(|seen| {
        !(seen.title == *title_id && seen.season == entry.season && seen.episode == entry.episode)
    });

    match (entry.season, entry.episode) {
        (None, None) => {
            watch.started.retain(|started| started.title != *title_id);
            if is_finished {
                watch.seen.push(Seen {
                    title: title_id.clone(),
                    season: None,
                    episode: None,
                    is_finished: true,
                    at: 0.0,
                    last_ms: entry.at_ms,
                    play_count: prev_play_count.saturating_add(1),
                    position_ms: 0,
                    duration_ms: entry.duration_ms,
                });
            } else {
                watch.seen.push(Seen {
                    title: title_id.clone(),
                    season: None,
                    episode: None,
                    is_finished: was_finished,
                    at: frac,
                    last_ms: entry.at_ms,
                    play_count: prev_play_count,
                    position_ms: entry.position_ms,
                    duration_ms: entry.duration_ms,
                });
                watch.started.insert(
                    0,
                    Started {
                        title: title_id.clone(),
                        season: 0,
                        episode: 0,
                        episode_name: String::new(),
                        at: frac,
                        minutes: title.minutes,
                        last_ms: entry.at_ms,
                        position_ms: entry.position_ms,
                        duration_ms: entry.duration_ms,
                        is_played: was_finished,
                        play_count: prev_play_count,
                        is_new: false,
                    },
                );
            }
        }
        (Some(season), Some(episode)) => {
            let replace_started = watch
                .started
                .iter()
                .find(|item| item.title == *title_id)
                .is_none_or(|existing| {
                    entry.at_ms >= existing.last_ms
                        || (existing.season == season && existing.episode == episode)
                });
            if is_finished {
                watch.seen.push(Seen {
                    title: title_id.clone(),
                    season: Some(season),
                    episode: Some(episode),
                    is_finished: true,
                    at: 0.0,
                    last_ms: entry.at_ms,
                    play_count: prev_play_count.saturating_add(1),
                    position_ms: 0,
                    duration_ms: entry.duration_ms,
                });
                if replace_started {
                    watch.started.retain(|started| started.title != *title_id);
                    if let Some(show) = show {
                        insert_next_started(watch, title_id, show);
                    }
                }
            } else {
                watch.seen.push(Seen {
                    title: title_id.clone(),
                    season: Some(season),
                    episode: Some(episode),
                    is_finished: was_finished,
                    at: frac,
                    last_ms: entry.at_ms,
                    play_count: prev_play_count,
                    position_ms: entry.position_ms,
                    duration_ms: entry.duration_ms,
                });
                if replace_started {
                    watch.started.retain(|started| started.title != *title_id);
                    let ep_info = show.and_then(|held| held.episode(season, episode));
                    watch.started.insert(
                        0,
                        Started {
                            title: title_id.clone(),
                            season,
                            episode,
                            episode_name: ep_info.map(|info| info.name.clone()).unwrap_or_default(),
                            at: frac,
                            minutes: ep_info.and_then(|info| info.minutes).or(title.minutes),
                            last_ms: entry.at_ms,
                            position_ms: entry.position_ms,
                            duration_ms: entry.duration_ms,
                            is_played: was_finished,
                            play_count: prev_play_count,
                            is_new: false,
                        },
                    );
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(
        id: &str,
        quality: Quality,
        is_instant: bool,
        is_hdr: bool,
        audio: &[&str],
        subs: &[&str],
        tier: u8,
    ) -> InternalSource {
        let audio_tracks = audio
            .iter()
            .enumerate()
            .map(|(pos, lang)| InternalAudio {
                index: u32::try_from(pos + 1).unwrap(),
                track: u32::try_from(pos).unwrap(),
                language: Some((*lang).to_owned()),
                codec: Some("aac".to_owned()),
                is_default: pos == 0,
                channels: Some(2),
            })
            .collect();
        let sub_tracks = subs
            .iter()
            .enumerate()
            .map(|(pos, lang)| InternalSub {
                id: format!("emb-{id}-{pos}"),
                bad_sub_key: None,
                language: Some((*lang).to_owned()),
                origin: SubtitleOrigin::Embedded,
                embedded_index: Some(u32::try_from(pos + 10).unwrap()),
                embedded_track: Some(u32::try_from(pos).unwrap()),
                inside_kind: Some("srt"),
                is_text: true,
                url_index: None,
                is_forced: false,
                is_sdh: false,
            })
            .collect();
        let height = match quality {
            Quality::Uhd4k => 2160,
            Quality::FullHd => 1080,
            Quality::Hd720 => 720,
            Quality::SdLow => 480,
        };
        InternalSource {
            opaque_id: id.into(),
            file_mark: format!("release-{id}|{id}.mkv"),
            reject_key: format!("rk-{id}"),
            raw_msid: "a".repeat(32),
            stream_url: "https://cdn.example/video.mkv".into(),
            container: Some("mkv".into()),
            video_codec: Some("h264".into()),
            height: Some(height),
            duration_ms: Some(6_000_000),
            quality,
            is_hdr,
            is_ten_bit: false,
            is_instant,
            inside_read: true,
            tracks_inside: 1 + audio.len() + subs.len(),
            audio_hint_langs: Vec::new(),
            addon: Some("Addon".into()),
            release: Some("bluray"),
            picture_tier: tier,
            bitrate: 10_000_000,
            size_bytes: None,
            order: 0,
            audio_tracks,
            sub_tracks,
            enriched: false,
            play_session_id: None,
        }
    }

    #[test]
    fn ranking_puts_instant_then_languages_then_picture_and_rejected_last() {
        let settings = Settings::at_first("nl");
        let sources = vec![
            source("slow-4k", Quality::Uhd4k, false, true, &["en"], &["nl"], 9),
            source("sdr-no-sub", Quality::Uhd4k, true, false, &["en"], &[], 8),
            source("hdr-sub", Quality::Uhd4k, true, true, &["en"], &["nl"], 8),
            source("sdr-sub", Quality::Uhd4k, true, false, &["en"], &["nl"], 8),
        ];
        let ranked = rank_sources(
            &sources,
            None,
            &settings,
            None,
            Some("en"),
            &Refused::default(),
        );
        let ids: Vec<&str> = ranked
            .iter()
            .map(|item| item.source.opaque_id.as_str())
            .collect();
        assert_eq!(ids, ["hdr-sub", "sdr-sub", "sdr-no-sub", "slow-4k"]);
        assert_eq!(
            pick_best(&ranked, &Refused::default()).as_deref(),
            Some("hdr-sub")
        );

        let refused = Refused {
            here: HashSet::from(["rk-hdr-sub".to_owned()]),
            kept: HashMap::from([("rk-hdr-sub".to_owned(), 5)]),
        };
        let ranked_after = rank_sources(&sources, None, &settings, None, Some("en"), &refused);
        let ids_after: Vec<&str> = ranked_after
            .iter()
            .map(|item| item.source.opaque_id.as_str())
            .collect();
        assert_eq!(ids_after, ["sdr-sub", "sdr-no-sub", "slow-4k", "hdr-sub"]);
        assert_eq!(
            pick_best(&ranked_after, &refused).as_deref(),
            Some("sdr-sub")
        );
    }

    #[test]
    fn what_was_refused_another_day_stands_behind_the_ready_ones_and_before_a_download() {
        let settings = Settings::at_first("nl");
        let sources = vec![
            source("far-4k", Quality::Uhd4k, false, true, &["en"], &["nl"], 9),
            source("late-4k", Quality::Uhd4k, true, true, &["en"], &["nl"], 9),
            source("early-hd", Quality::Hd720, true, false, &["en"], &[], 3),
            source("plain-sd", Quality::SdLow, true, false, &["en"], &[], 1),
            source("far-hd", Quality::Hd720, false, false, &["en"], &["nl"], 5),
        ];
        let refused = Refused {
            here: HashSet::new(),
            kept: HashMap::from([
                ("rk-late-4k".to_owned(), 900),
                ("rk-early-hd".to_owned(), 100),
                ("rk-far-4k".to_owned(), 50),
            ]),
        };
        let ranked = rank_sources(&sources, None, &settings, None, Some("en"), &refused);
        let in_the_list: Vec<&str> = ranked
            .iter()
            .map(|item| item.source.opaque_id.as_str())
            .collect();
        let wanted = ["plain-sd", "early-hd", "late-4k", "far-hd", "far-4k"];
        assert_eq!(in_the_list, wanted);

        let mut skip = HashSet::new();
        for expected in wanted {
            let next = pick_next_candidate(&ranked, &refused, &skip, false);
            assert_eq!(next.as_deref(), Some(expected));
            skip.insert(expected.to_owned());
        }
        assert_eq!(pick_next_candidate(&ranked, &refused, &skip, false), None);
        assert_eq!(
            pick_next_candidate(
                &ranked,
                &refused,
                &HashSet::from(["plain-sd", "early-hd", "late-4k"].map(str::to_owned)),
                true
            ),
            None,
            "a download is not a ready version"
        );
    }

    #[test]
    fn instant_lower_quality_beats_uncached_4k_when_picking() {
        let settings = Settings::at_first("en");
        let sources = vec![
            source(
                "uncached-4k",
                Quality::Uhd4k,
                false,
                true,
                &["en"],
                &["en"],
                9,
            ),
            source(
                "instant-hd",
                Quality::FullHd,
                true,
                false,
                &["en"],
                &["en"],
                7,
            ),
        ];
        let ranked = rank_sources(
            &sources,
            None,
            &settings,
            None,
            Some("en"),
            &Refused::default(),
        );
        assert_eq!(
            pick_best(&ranked, &Refused::default()).as_deref(),
            Some("instant-hd")
        );
    }

    #[test]
    fn device_capabilities_filter_rank_unknowns_after_knowns_and_pick_playable_audio() {
        let browser = CanPlay {
            containers: Some(vec!["mkv".into(), "mp4".into()]),
            video: Some(vec!["h264".into(), "hevc".into()]),
            audio: Some(vec![
                "aac".into(),
                "mp3".into(),
                "opus".into(),
                "flac".into(),
            ]),
            inside_subtitles: Some(Vec::new()),
            hdr: Some(false),
            height: Some(1080),
            tracks: None,
        }
        .normalized();
        assert!(browser.is_valid());

        // 4K HDR -> dropped by height & hdr.
        let hdr_4k = source("4k-hdr", Quality::Uhd4k, true, true, &["en"], &["nl"], 9);
        // 1080p SDR with only DTS -> dropped by audio.
        let mut dts_only = source("dts-only", Quality::FullHd, true, false, &["en"], &[], 9);
        dts_only.audio_tracks[0].codec = Some("dts".into());
        // 1080p SDR with unknown audio codec (`Codec: null`) -> kept, but after surely playable.
        let mut unknown_audio = source(
            "unknown-codec",
            Quality::FullHd,
            true,
            false,
            &["en"],
            &[],
            9,
        );
        unknown_audio.audio_tracks[0].codec = None;
        // 1080p SDR with Track 0 = DTS (en), Track 1 = AAC (nl) -> kept, surely plays, picks Track 1!
        let mut mixed_audio = source(
            "mixed-audio",
            Quality::FullHd,
            true,
            false,
            &["en", "nl"],
            &["nl"],
            7,
        );
        mixed_audio.audio_tracks[0].codec = Some("dts".into());
        mixed_audio.audio_tracks[1].codec = Some("aac".into());

        let sources = vec![hdr_4k, dts_only, unknown_audio, mixed_audio];
        let settings = Settings::at_first("nl");
        let ranked = rank_sources(
            &sources,
            Some(&browser),
            &settings,
            None,
            Some("en"),
            &Refused::default(),
        );
        let ids: Vec<&str> = ranked
            .iter()
            .map(|item| item.source.opaque_id.as_str())
            .collect();
        // Surely-playable mixed-audio comes BEFORE unknown-codec; 4K HDR and DTS-only are gone.
        assert_eq!(ids, ["mixed-audio", "unknown-codec"]);
        assert_eq!(
            pick_best(&ranked, &Refused::default()).as_deref(),
            Some("mixed-audio")
        );
        // Mixed-audio keeps only its playable AAC track (track #1 in the file) and browser gets no inside subs.
        assert_eq!(ranked[0].playable_audio.len(), 1);
        assert_eq!(ranked[0].playable_audio[0].0.track, 1);
        assert_eq!(ranked[0].audio_langs, ["nl"]);
        assert_eq!(ranked[0].inside_sub_langs, Some(Vec::new()));
    }

    /// An old Samsung does not open a file with more than 32 tracks, and web releases with every language in them have more.
    #[test]
    fn a_file_with_more_tracks_than_the_tv_takes_is_left_out() {
        let many: Vec<&str> = std::iter::repeat_n("nl", 31).collect();
        let sources = vec![
            source("33", Quality::FullHd, true, false, &["en"], &many, 9),
            source("32", Quality::FullHd, true, false, &["en"], &many[1..], 5),
            source("3", Quality::FullHd, true, false, &["en"], &["nl"], 1),
        ];
        let settings = Settings::at_first("nl");
        let order = |tracks| {
            let device = CanPlay {
                tracks,
                ..CanPlay::default()
            };
            let ranked = rank_sources(
                &sources,
                Some(&device),
                &settings,
                None,
                Some("en"),
                &Refused::default(),
            );
            ranked
                .iter()
                .map(|item| item.source.opaque_id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(order(Some(32)), ["32", "3"]);
        assert_eq!(order(None), ["33", "32", "3"], "nobody else minds");
    }

    #[test]
    fn h264_in_ten_bits_comes_after_what_surely_plays() {
        let mut ten_bits = source("ten", Quality::FullHd, true, false, &["en"], &["nl"], 9);
        ten_bits.is_ten_bit = true;
        let mut hevc = source("hevc", Quality::FullHd, true, false, &["en"], &["nl"], 5);
        hevc.is_ten_bit = true;
        hevc.video_codec = Some("hevc".into());
        let plain = source("plain", Quality::Hd720, true, false, &["en"], &[], 1);
        let sources = vec![ten_bits, hevc, plain];
        let device = CanPlay {
            video: Some(vec!["h264".into(), "hevc".into()]),
            ..CanPlay::default()
        };
        let ranked = rank_sources(
            &sources,
            Some(&device),
            &Settings::at_first("nl"),
            None,
            Some("en"),
            &Refused::default(),
        );
        let order: Vec<&str> = ranked
            .iter()
            .map(|item| item.source.opaque_id.as_str())
            .collect();
        assert_eq!(order, ["hevc", "plain", "ten"]);
    }

    #[test]
    fn the_pictures_of_a_dvd_and_of_a_broadcast_are_two_kinds() {
        for (codec, kind) in [
            ("dvd_subtitle", "vobsub"),
            ("S_VOBSUB", "vobsub"),
            ("dvb_subtitle", "dvbsub"),
            ("S_DVBSUB", "dvbsub"),
        ] {
            assert_eq!(normalize_inside_sub_codec(codec), Some(kind), "{codec}");
        }
        // This device draws those of a broadcast and not those of a DVD.
        let can_play = CanPlay {
            inside_subtitles: Some(vec!["srt".into(), "dvbsub".into()]),
            ..CanPlay::default()
        }
        .normalized();
        let shows = |kind| {
            let [track] =
                &mut source("any", Quality::FullHd, true, false, &[], &["nl"], 8).sub_tracks[..]
            else {
                panic!("one track");
            };
            track.inside_kind = kind;
            track.is_text = false;
            inside_sub_allowed(track, Some(&can_play))
        };
        assert!(shows(Some("dvbsub")));
        assert!(!shows(Some("vobsub")));
        // Pictures of a kind that nobody named: a device that draws any gets the chance.
        assert!(shows(None));
    }

    #[test]
    fn can_play_checks_pattern_and_limits() {
        assert!(
            CanPlay {
                containers: Some(vec!["mkv".into(), "mp4".into()]),
                video: Some(vec!["h264".into(), "hevc".into()]),
                audio: Some(vec!["aac".into(), "pcm_s16le".into()]),
                inside_subtitles: Some(vec!["srt".into(), "ass".into()]),
                hdr: Some(false),
                height: Some(1080),
                tracks: Some(32),
            }
            .is_valid()
        );
        for bad in [
            CanPlay {
                video: Some(vec!["H264".into()]),
                ..CanPlay::default()
            },
            CanPlay {
                audio: Some(vec!["aac/mp3".into()]),
                ..CanPlay::default()
            },
            CanPlay {
                containers: Some(vec!["a".repeat(25)]),
                ..CanPlay::default()
            },
            CanPlay {
                containers: Some((0..25).map(|idx| format!("c{idx}")).collect()),
                ..CanPlay::default()
            },
            CanPlay {
                height: Some(0),
                ..CanPlay::default()
            },
            CanPlay {
                tracks: Some(0),
                ..CanPlay::default()
            },
            CanPlay {
                height: Some(99999),
                ..CanPlay::default()
            },
        ] {
            assert!(!bad.is_valid(), "{bad:?}");
        }
    }

    #[test]
    fn subtitles_group_by_language_with_embedded_then_matched_then_other() {
        let tracks = [
            InternalSub {
                id: "refused-nl".into(),
                bad_sub_key: Some("k-refused".into()),
                language: Some("nl".into()),
                origin: SubtitleOrigin::Matched,
                embedded_index: None,
                embedded_track: None,
                inside_kind: None,
                is_text: true,
                url_index: Some(1003),
                is_forced: false,
                is_sdh: false,
            },
            InternalSub {
                id: "other-nl".into(),
                bad_sub_key: Some("k1".into()),
                language: Some("nl".into()),
                origin: SubtitleOrigin::Other,
                embedded_index: None,
                embedded_track: None,
                inside_kind: None,
                is_text: true,
                url_index: Some(1001),
                is_forced: false,
                is_sdh: false,
            },
            InternalSub {
                id: "fitted-nl".into(),
                bad_sub_key: Some("k-fit".into()),
                language: Some("nl".into()),
                origin: SubtitleOrigin::Other,
                embedded_index: None,
                embedded_track: None,
                inside_kind: None,
                is_text: true,
                url_index: Some(1002),
                is_forced: false,
                is_sdh: false,
            },
            InternalSub {
                id: "matched-nl".into(),
                bad_sub_key: Some("k2".into()),
                language: Some("nl".into()),
                origin: SubtitleOrigin::Matched,
                embedded_index: None,
                embedded_track: None,
                inside_kind: None,
                is_text: true,
                url_index: Some(1000),
                is_forced: false,
                is_sdh: false,
            },
            InternalSub {
                id: "emb-nl".into(),
                bad_sub_key: None,
                language: Some("nl".into()),
                origin: SubtitleOrigin::Embedded,
                embedded_index: Some(2),
                embedded_track: Some(0),
                inside_kind: Some("srt"),
                is_text: true,
                url_index: None,
                is_forced: false,
                is_sdh: false,
            },
            InternalSub {
                id: "emb-en".into(),
                bad_sub_key: None,
                language: Some("en".into()),
                origin: SubtitleOrigin::Embedded,
                embedded_index: Some(3),
                embedded_track: Some(1),
                inside_kind: Some("pgs"),
                is_text: false,
                url_index: None,
                is_forced: false,
                is_sdh: false,
            },
        ];
        let fits = HashMap::from([
            ("k-fit".to_owned(), FitOutcome::Moved),
            ("k-refused".to_owned(), FitOutcome::Refused),
        ]);
        let refs: Vec<&InternalSub> = tracks.iter().collect();
        let groups = group_subtitles(&refs, &["nl".into(), "en".into()], &fits);
        assert_eq!(groups[0].language, "nl");
        assert_eq!(groups[1].language, "en");
        assert_eq!(
            groups[0]
                .tracks
                .iter()
                .map(|track| (
                    track.id.as_str(),
                    track.origin,
                    track.track,
                    track.is_synced
                ))
                .collect::<Vec<_>>(),
            [
                ("emb-nl", SubtitleOrigin::Embedded, Some(0), true),
                ("fitted-nl", SubtitleOrigin::Other, None, true),
                ("matched-nl", SubtitleOrigin::Matched, None, false),
                ("other-nl", SubtitleOrigin::Other, None, false),
                ("refused-nl", SubtitleOrigin::Matched, None, false),
            ]
        );
        assert_eq!(groups[1].tracks[0].track, Some(1));
        assert_eq!(
            pick_subtitle_track(&groups, &["nl".into(), "en".into()]).as_deref(),
            Some("emb-nl")
        );
    }

    #[test]
    fn release_kind_tells_disc_web_and_tv_apart() {
        assert_eq!(release_kind(Some("BluRay REMUX")), Some("bluray"));
        assert_eq!(release_kind(Some("DVDRip")), Some("dvd"));
        assert_eq!(release_kind(Some("HDTV")), Some("tv"));
        assert_eq!(release_kind(Some("WEB-DL")), Some("web"));
        assert_eq!(release_kind(Some("Unknown")), None);
        assert_eq!(release_kind(None), None);
    }

    #[test]
    fn rank_and_pick_put_instant_before_surely_plays() {
        let browser = CanPlay {
            audio: Some(vec!["aac".into()]),
            ..CanPlay::default()
        }
        .normalized();
        let settings = Settings::at_first("en");
        let sure_instant = source(
            "sure-instant",
            Quality::FullHd,
            true,
            false,
            &["en"],
            &[],
            5,
        );
        let mut unsure_instant = source(
            "unsure-instant",
            Quality::FullHd,
            true,
            false,
            &["en"],
            &[],
            6,
        );
        unsure_instant.audio_tracks[0].codec = None;
        let sure_fetch = source("sure-fetch", Quality::FullHd, false, false, &["en"], &[], 9);
        let mut unsure_fetch = source(
            "unsure-fetch",
            Quality::FullHd,
            false,
            false,
            &["en"],
            &[],
            9,
        );
        unsure_fetch.audio_tracks[0].codec = None;

        let sources = vec![unsure_fetch, sure_fetch, unsure_instant, sure_instant];
        let ranked = rank_sources(
            &sources,
            Some(&browser),
            &settings,
            None,
            Some("en"),
            &Refused::default(),
        );
        let ids: Vec<&str> = ranked
            .iter()
            .map(|item| item.source.opaque_id.as_str())
            .collect();
        assert_eq!(
            ids,
            [
                "sure-instant",
                "unsure-instant",
                "sure-fetch",
                "unsure-fetch"
            ]
        );
        let mut skip = HashSet::new();
        assert_eq!(
            pick_next_candidate(&ranked, &Refused::default(), &skip, false).as_deref(),
            Some("sure-instant")
        );
        skip.insert("sure-instant".to_owned());
        assert_eq!(
            pick_next_candidate(&ranked, &Refused::default(), &skip, false).as_deref(),
            Some("unsure-instant")
        );
        skip.insert("unsure-instant".to_owned());
        assert_eq!(
            pick_next_candidate(&ranked, &Refused::default(), &skip, false).as_deref(),
            Some("sure-fetch")
        );
        skip.insert("sure-fetch".to_owned());
        assert_eq!(
            pick_next_candidate(&ranked, &Refused::default(), &skip, false).as_deref(),
            Some("unsure-fetch")
        );
    }

    #[test]
    fn languages_normalize_from_codes_and_names() {
        let known = vec![Language {
            code: "nl".into(),
            english_name: "Dutch; Flemish".into(),
            name: "Nederlands".into(),
        }];
        for (raw, expected) in [
            ("eng", Some("en")),
            ("dut", Some("nl")),
            ("nld", Some("nl")),
            ("Dutch", Some("nl")),
            ("en-US", Some("en")),
            ("pt-BR", Some("pt")),
            ("und", None),
            ("Dual Audio", None),
        ] {
            assert_eq!(
                normalize_language(raw, &known).as_deref(),
                expected,
                "{raw}"
            );
        }
    }

    #[test]
    fn ruler_cache_caps_at_24_entries() {
        assert_eq!(RULER_ENTRIES_MAX, 24);
        let now = Instant::now();
        let mut state = RulerState::default();
        for idx in 0..30_usize {
            prune_ruler_entries(&mut state, now);
            state.entries.insert(
                format!("key-{idx}"),
                RulerEntry::Unavailable {
                    status: "failed",
                    bytes_read: 0,
                    read_ms: 0,
                    reported: false,
                    at: now,
                },
            );
        }
        assert!(
            state.entries.len() <= 24,
            "expected <= 24 entries, got {}",
            state.entries.len()
        );
    }
}
