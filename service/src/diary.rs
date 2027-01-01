//! Service diary: non-blocking telemetry, playback records, panic capture, outage detection, and trouble tracking.
pub mod day;
pub mod ingest;
pub mod read;
pub mod store;
pub mod trouble;

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs::{self, OpenOptions, Permissions},
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, Once, Weak,
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::{
    error::SourceError, fetch::locked, keep::Device, live::short_hex, log::note,
    playback::ReportEvent, store::now_ms,
};

use self::{
    ingest::{
        CleanEntry, CleanSubmission, DIARY_BODY_MAX, DiaryGate, EntryBody, PlayEventKind,
        SecretScrubber, parse_submission,
    },
    store::{
        BucketRow, DAY_MS, DEFAULT_MAX_BYTES, FileIdentity, LOST_PLAY_MS, PlayDiaryEventInput,
        PlayStartInput, SlowRequestRow, TroubleQuota, add_dropped, expire_lost_plays,
        forget_device, forget_household, forget_other_households, has_panic_marker,
        insert_app_entry, insert_look_ahead, insert_slow_request, known_play, load_device_info,
        mark_panic_ingested, max_trouble_id, open_diary_db, play_cancelled, play_diary_event,
        play_file_rejected, play_file_selected, play_report, play_search_failed, play_start,
        play_subtitle_fetched, prune, record_lifecycle, record_start, record_stop, record_trouble,
        set_sidecar_modes, upsert_device_info, upsert_outward_bucket, upsert_request_bucket,
    },
    trouble::{NewTrouble, ServiceEvent, TroubleDevice, TroubleKind},
};

pub use self::ingest::clean_terminal_text;
pub use self::store::{DIARY_FILE, KnownPlay};

pub const PANIC_FILE: &str = "diary.panic";
pub const BUCKET_MS: i64 = 10 * 60_000;
/// How long after its beginning a film can go on after a restart, such as one that was on pause for a day.
const KNOWN_PLAY_MS: i64 = 2 * DAY_MS;
const QUEUE_CAPACITY: usize = 4096;
const BATCH_MAX: usize = 256;
const WRITER_BUSY_MS: u32 = 200;
const REOPEN_RETRY: Duration = Duration::from_secs(30);
const PERIODIC_FLUSH: Duration = Duration::from_secs(30);
const PRUNE_EVERY: Duration = Duration::from_secs(300);
const PRUNE_EVERY_EVENTS: u64 = 2000;
const PRUNE_EVERY_BYTES: u64 = 2 * 1024 * 1024;
const TRAILS_PER_POST_MAX: usize = 3;
const DEFAULT_OUTAGE_THRESHOLD: Duration = Duration::from_secs(180);
const SERVICE_TRAIL_WINDOW_MS: i64 = 5 * 60_000;
const SERVICE_TRAIL_EVENTS_MAX: usize = 100;
const SERVICE_TRAIL_DEVICES_MAX: usize = 200;
const PANIC_FILE_MAX_BYTES: u64 = 64 * 1024;
/// What an entry about playing belongs to, as far as the device that sent it may say something about it.
pub enum OwnPlay {
    Title,
    /// A Live TV channel, by its name.
    Channel(String),
}

/// By the id the app uses.
type OwnedPlays = HashMap<String, OwnPlay>;

/// A channel has the same id for everybody. What one device watches of it on one day counts as one play.
fn live_play_id(household: &str, device_id: &str, channel_id: &str, at_ms: i64) -> String {
    let day = at_ms.div_euclid(DAY_MS);
    let input = format!("live-play|{household}|{device_id}|{channel_id}|{day}");
    format!("ch-{}", short_hex(&input, 8))
}

/// Somebody looks at the button meanwhile. Without an answer the app says that it will be sent later.
const TROUBLE_ACK_WAIT: Duration = Duration::from_secs(2);
const HIST_BINS: usize = 128;

/// Categories of outward HTTP calls tracked by the diary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutwardKind {
    Aiostreams,
    Tmdb,
    Pictures,
    Logos,
    Guide,
    Subtitles,
    Ratings,
    Intros,
}

impl OutwardKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Aiostreams => "aiostreams",
            Self::Tmdb => "tmdb",
            Self::Pictures => "pictures",
            Self::Logos => "logos",
            Self::Guide => "guide",
            Self::Subtitles => "subtitles",
            Self::Ratings => "ratings",
            Self::Intros => "intros",
        }
    }

    fn display_name(self) -> &'static str {
        match self {
            Self::Aiostreams => "AIOStreams",
            Self::Tmdb => "TMDB",
            Self::Pictures => "pictures",
            Self::Logos => "logos",
            Self::Guide => "guide",
            Self::Subtitles => "subtitles",
            Self::Ratings => "ratings",
            Self::Intros => "intros",
        }
    }
}

/// Safe metadata of a playback file (never includes stream URLs or file names).
#[derive(Debug, Clone, Default)]
pub struct PlayFileMeta {
    pub quality: Option<String>,
    pub container: Option<String>,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub is_hdr: Option<bool>,
    pub size_bytes: Option<u64>,
    pub release: Option<String>,
    pub is_instant: Option<bool>,
    pub duration_ms: Option<u64>,
}

/// Fixed-size piecewise histogram for O(1), zero-allocation latency percentiles.
#[derive(Clone)]
struct DurationHist {
    bins: [u32; HIST_BINS],
    total: u64,
    max_ms: u64,
}

impl Default for DurationHist {
    fn default() -> Self {
        Self {
            bins: [0; HIST_BINS],
            total: 0,
            max_ms: 0,
        }
    }
}

impl DurationHist {
    fn record(&mut self, ms: u64) {
        let idx = bin_of(ms);
        if let Some(slot) = self.bins.get_mut(idx) {
            *slot = slot.saturating_add(1);
        }
        self.total = self.total.saturating_add(1);
        if ms > self.max_ms {
            self.max_ms = ms;
        }
    }

    fn percentile(&self, numerator: u64, denominator: u64) -> u64 {
        if self.total == 0 {
            return 0;
        }
        let target = self
            .total
            .saturating_mul(numerator)
            .div_ceil(denominator)
            .max(1);
        let mut seen = 0_u64;
        for (idx, &count) in self.bins.iter().enumerate() {
            seen = seen.saturating_add(u64::from(count));
            if seen >= target {
                return bin_upper_ms(idx).min(self.max_ms);
            }
        }
        self.max_ms
    }
}

fn bin_of(ms: u64) -> usize {
    let idx = if ms < 50 {
        ms
    } else if ms < 200 {
        50 + (ms - 50) / 5
    } else if ms < 1000 {
        80 + (ms - 200) / 40
    } else if ms < 5000 {
        100 + (ms - 1000) / 200
    } else if ms < 40_000 {
        120 + (ms - 5000) / 5000
    } else {
        127
    };
    usize::try_from(idx)
        .unwrap_or(HIST_BINS - 1)
        .min(HIST_BINS - 1)
}

fn bin_upper_ms(idx: usize) -> u64 {
    let bin = idx as u64;
    if bin < 50 {
        bin
    } else if bin < 80 {
        50 + (bin - 50) * 5 + 4
    } else if bin < 100 {
        200 + (bin - 80) * 40 + 39
    } else if bin < 120 {
        1000 + (bin - 100) * 200 + 199
    } else if bin < 127 {
        5000 + (bin - 120) * 5000 + 4999
    } else {
        u64::MAX
    }
}

#[derive(Default, Clone)]
struct BucketStats {
    hist: DurationHist,
    fail_by_key: BTreeMap<String, u64>,
}

impl BucketStats {
    fn to_row(&self, bucket_ms: i64, key: String) -> BucketRow {
        BucketRow {
            bucket_ms,
            key,
            count: self.hist.total,
            fail_by_key: self.fail_by_key.clone(),
            p50_ms: self.hist.percentile(50, 100),
            p95_ms: self.hist.percentile(95, 100),
            max_ms: self.hist.max_ms,
        }
    }
}

struct MetricsWindow {
    bucket_ms: i64,
    requests: HashMap<&'static str, BucketStats>,
    outward: HashMap<OutwardKind, BucketStats>,
}

impl MetricsWindow {
    fn new(now: i64) -> Self {
        Self {
            bucket_ms: bucket_start(now),
            requests: HashMap::new(),
            outward: HashMap::new(),
        }
    }

    fn snapshot(&self) -> (Vec<BucketRow>, Vec<BucketRow>) {
        let reqs = self
            .requests
            .iter()
            .map(|(route, stats)| stats.to_row(self.bucket_ms, (*route).to_owned()))
            .collect();
        let outs = self
            .outward
            .iter()
            .map(|(kind, stats)| stats.to_row(self.bucket_ms, kind.as_str().to_owned()))
            .collect();
        (reqs, outs)
    }
}

fn bucket_start(at_ms: i64) -> i64 {
    at_ms.div_euclid(BUCKET_MS) * BUCKET_MS
}

#[derive(Default)]
struct DeviceTrails {
    by_device: HashMap<String, VecDeque<ServiceEvent>>,
}

impl DeviceTrails {
    fn push(&mut self, device_id: &str, event: ServiceEvent) {
        if self.by_device.len() >= SERVICE_TRAIL_DEVICES_MAX
            && !self.by_device.contains_key(device_id)
        {
            let oldest = self
                .by_device
                .iter()
                .min_by_key(|(_, queue)| queue.back().map_or(0, |evt| evt.at_ms))
                .map(|(key, _)| key.clone());
            if let Some(victim) = oldest {
                self.by_device.remove(&victim);
            }
        }
        let cutoff = event.at_ms.saturating_sub(SERVICE_TRAIL_WINDOW_MS);
        let queue = self
            .by_device
            .entry(device_id.to_owned())
            .or_insert_with(|| VecDeque::with_capacity(16));
        while queue.front().is_some_and(|front| front.at_ms < cutoff) {
            queue.pop_front();
        }
        if queue.len() >= SERVICE_TRAIL_EVENTS_MAX {
            queue.pop_front();
        }
        queue.push_back(event);
    }

    fn snapshot(&mut self, device_id: &str, now: i64) -> Vec<ServiceEvent> {
        let cutoff = now.saturating_sub(SERVICE_TRAIL_WINDOW_MS);
        let Some(queue) = self.by_device.get_mut(device_id) else {
            return Vec::new();
        };
        while queue.front().is_some_and(|front| front.at_ms < cutoff) {
            queue.pop_front();
        }
        queue.iter().cloned().collect()
    }

    fn forget_device(&mut self, device_id: &str) {
        self.by_device.remove(device_id);
    }
}

#[derive(Default)]
struct SourceOutageState {
    down_since: Option<Instant>,
    down_since_ms: Option<i64>,
    last_error: Option<&'static str>,
    trouble_opened: bool,
}

struct OutageTracker {
    threshold: Duration,
    aiostreams: SourceOutageState,
    tmdb: SourceOutageState,
}

impl OutageTracker {
    fn new(threshold: Duration) -> Self {
        Self {
            threshold,
            aiostreams: SourceOutageState::default(),
            tmdb: SourceOutageState::default(),
        }
    }

    fn state_mut(&mut self, kind: OutwardKind) -> Option<&mut SourceOutageState> {
        match kind {
            OutwardKind::Aiostreams => Some(&mut self.aiostreams),
            OutwardKind::Tmdb => Some(&mut self.tmdb),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PanicRecord {
    pub at_ms: i64,
    pub version: String,
    pub thread: String,
    pub place: String,
    pub message: String,
}

struct SyncAckState {
    done: bool,
    trouble_id: Option<i64>,
}

struct SyncAck {
    state: Mutex<SyncAckState>,
    changed: Condvar,
}

type PendingAck = (Arc<SyncAck>, Option<i64>);

struct SubmissionOutcome {
    press_tid: Option<i64>,
    written_bytes: u64,
    dropped: u64,
}

impl SyncAck {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(SyncAckState {
                done: false,
                trouble_id: None,
            }),
            changed: Condvar::new(),
        })
    }

    fn signal(&self) {
        self.signal_trouble(None);
    }

    fn signal_trouble(&self, trouble_id: Option<i64>) {
        let mut state = locked(&self.state);
        state.done = true;
        state.trouble_id = trouble_id;
        drop(state);
        self.changed.notify_all();
    }

    fn wait_timeout(&self, timeout: Duration) {
        let _ = self.wait_trouble(timeout);
    }

    fn wait_trouble(&self, timeout: Duration) -> Option<i64> {
        let deadline = Instant::now() + timeout;
        let mut state = locked(&self.state);
        while !state.done {
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            state = self
                .changed
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        state.trouble_id
    }
}

enum DiaryEvent {
    FlushMetrics {
        requests: Vec<BucketRow>,
        outward: Vec<BucketRow>,
    },
    SlowRequest(SlowRequestRow),
    PlayStart(PlayStartInput),
    PlayFileSelected {
        play_id: String,
        meta: PlayFileMeta,
        audio_lang: Option<String>,
        subtitle_lang: Option<String>,
        is_switch: bool,
        at_ms: i64,
    },
    PlayFileRejected {
        play_id: String,
        rejected_meta: Option<PlayFileMeta>,
        next_meta: Option<PlayFileMeta>,
        audio_lang: Option<String>,
        subtitle_lang: Option<String>,
        at_ms: i64,
    },
    PlaySubtitle {
        play_id: String,
        lang: String,
        at_ms: i64,
    },
    PlaySearchFailed {
        play_id: String,
        reason: &'static str,
        service_events: Vec<ServiceEvent>,
        at_ms: i64,
    },
    PlayReport {
        play_id: String,
        event: ReportEvent,
        position_ms: u64,
        duration_ms: Option<u64>,
        service_events: Vec<ServiceEvent>,
        at_ms: i64,
    },
    PlayCancelled {
        play_id: String,
        service_events: Vec<ServiceEvent>,
        at_ms: i64,
    },
    LookAhead {
        at_ms: i64,
        household: String,
        title_id: String,
        season: Option<u32>,
        episode: Option<u32>,
        outcome: &'static str,
        ms: u64,
        versions: u32,
    },
    AppSubmission {
        household: String,
        device_id: String,
        device_name: String,
        received_ms: i64,
        submission: CleanSubmission,
        file_metas: HashMap<String, PlayFileMeta>,
        owned_plays: OwnedPlays,
        service_events: Vec<ServiceEvent>,
        ack: Option<Arc<SyncAck>>,
    },
    SourceOutage {
        kind: OutwardKind,
        started_ms: i64,
        detected_ms: i64,
        last_error: &'static str,
    },
    SourceRecovered {
        kind: OutwardKind,
        at_ms: i64,
        down_ms: u64,
    },
    Panic(PanicRecord),
    ForgetDevice {
        household: String,
        device_id: String,
        ack: Option<Arc<SyncAck>>,
    },
    ForgetHousehold {
        household: String,
        ack: Option<Arc<SyncAck>>,
    },
    ForgetOtherHouseholds {
        keep: Vec<String>,
        ack: Option<Arc<SyncAck>>,
    },
    Prune {
        now: i64,
        ack: Arc<SyncAck>,
    },
    ExpireLost {
        cutoff_ms: i64,
        at_ms: i64,
        ack: Arc<SyncAck>,
    },
    Flush {
        requests: Vec<BucketRow>,
        outward: Vec<BucketRow>,
        ack: Arc<SyncAck>,
    },
    Stop {
        requests: Vec<BucketRow>,
        outward: Vec<BucketRow>,
        clean: bool,
    },
}

struct SharedWriter {
    state_dir: PathBuf,
    version: String,
    run_id: String,
    max_bytes: AtomicU64,
    dropped: AtomicU64,
    healthy: AtomicBool,
    next_trouble_id: AtomicI64,
    stopping: AtomicBool,
    clean_stop: AtomicBool,
}

/// Non-blocking service diary handle shared by HTTP handlers, fetchers, playback, and lifecycle hooks.
pub struct Diary {
    enabled: bool,
    shared: Arc<SharedWriter>,
    metrics: Mutex<MetricsWindow>,
    trails: Mutex<DeviceTrails>,
    outages: Mutex<OutageTracker>,
    gate: DiaryGate,
    scrubber: Arc<SecretScrubber>,
    sender: Option<std::sync::mpsc::SyncSender<DiaryEvent>>,
    worker: Mutex<Option<JoinHandle<()>>>,
    stopped: AtomicBool,
    skip_clean_stop: AtomicBool,
}

impl Diary {
    /// Creates a disabled no-op diary (`COUCH_DIARY=off`). Never touches disk or spawns threads.
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            shared: Arc::new(SharedWriter {
                state_dir: PathBuf::new(),
                version: env!("CARGO_PKG_VERSION").to_owned(),
                run_id: String::new(),
                max_bytes: AtomicU64::new(DEFAULT_MAX_BYTES),
                dropped: AtomicU64::new(0),
                healthy: AtomicBool::new(false),
                next_trouble_id: AtomicI64::new(0),
                stopping: AtomicBool::new(true),
                clean_stop: AtomicBool::new(false),
            }),
            metrics: Mutex::new(MetricsWindow::new(0)),
            trails: Mutex::new(DeviceTrails::default()),
            outages: Mutex::new(OutageTracker::new(DEFAULT_OUTAGE_THRESHOLD)),
            gate: DiaryGate::default(),
            scrubber: Arc::new(SecretScrubber::default()),
            sender: None,
            worker: Mutex::new(None),
            stopped: AtomicBool::new(true),
            skip_clean_stop: AtomicBool::new(false),
        }
    }

    /// Starts the diary on `state_dir/diary.db`. Never fails startup even if `diary.db` is broken or locked.
    pub fn open(state_dir: &Path, enabled: bool) -> Self {
        Self::open_with_options(
            state_dir,
            enabled,
            env!("CARGO_PKG_VERSION"),
            DEFAULT_MAX_BYTES,
            DEFAULT_OUTAGE_THRESHOLD,
        )
    }

    #[doc(hidden)]
    pub fn open_with_options(
        state_dir: &Path,
        enabled: bool,
        version: &str,
        max_bytes: u64,
        outage_threshold: Duration,
    ) -> Self {
        if !enabled {
            return Self::disabled();
        }
        let now = now_ms();
        let run_id = format!("{now}-{}", std::process::id());
        let shared = Arc::new(SharedWriter {
            state_dir: state_dir.to_path_buf(),
            version: version.to_owned(),
            run_id,
            max_bytes: AtomicU64::new(max_bytes),
            dropped: AtomicU64::new(0),
            healthy: AtomicBool::new(true),
            next_trouble_id: AtomicI64::new(0),
            stopping: AtomicBool::new(false),
            clean_stop: AtomicBool::new(true),
        });
        let (sender, receiver) = std::sync::mpsc::sync_channel::<DiaryEvent>(QUEUE_CAPACITY);
        let worker_shared = Arc::clone(&shared);
        let ready_ack = SyncAck::new();
        let worker_ready = Arc::clone(&ready_ack);
        let handle = thread::Builder::new()
            .name("couch-diary".to_owned())
            .spawn(move || writer_loop(worker_shared, receiver, worker_ready))
            .ok();
        if handle.is_some() {
            // Brief bounded wait so startup initialization finishes before serving the first press,
            // while never stalling startup if `diary.db` is locked or slow.
            ready_ack.wait_timeout(Duration::from_millis(250));
        } else {
            shared.healthy.store(false, Ordering::Relaxed);
        }
        Self {
            enabled: true,
            shared,
            metrics: Mutex::new(MetricsWindow::new(now)),
            trails: Mutex::new(DeviceTrails::default()),
            outages: Mutex::new(OutageTracker::new(outage_threshold)),
            gate: DiaryGate::default(),
            scrubber: Arc::new(SecretScrubber::default()),
            sender: handle.is_some().then_some(sender),
            worker: Mutex::new(handle),
            stopped: AtomicBool::new(false),
            skip_clean_stop: AtomicBool::new(false),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn panic_path(&self) -> PathBuf {
        self.shared.state_dir.join(PANIC_FILE)
    }

    pub fn db_path(&self) -> PathBuf {
        self.shared.state_dir.join(DIARY_FILE)
    }

    pub fn dropped_count(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }

    /// Registers a runtime secret (token, UUID, password) in memory so free-form text is scrubbed.
    pub fn register_secret(&self, secret: &str) {
        if self.enabled {
            self.scrubber.add(secret);
        }
    }

    fn send(&self, event: DiaryEvent) -> bool {
        if !self.enabled {
            return false;
        }
        let Some(sender) = &self.sender else {
            self.record_dropped(1);
            return false;
        };
        if sender.try_send(event).is_ok() {
            true
        } else {
            self.record_dropped(1);
            false
        }
    }

    pub fn record_dropped(&self, count: u64) {
        if self.enabled && count > 0 {
            self.shared.dropped.fetch_add(count, Ordering::Relaxed);
        }
    }

    /// Hot-path request telemetry: updates in-memory 10-min histogram and per-device 5-min trail.
    /// Requests slower than 1s or ending in 5xx also emit an individual `slow_request` row.
    pub fn record_request(
        &self,
        route: &'static str,
        status: u16,
        elapsed: Duration,
        household: Option<&str>,
        device_id: Option<&str>,
        error_key: Option<&'static str>,
    ) {
        if !self.enabled {
            return;
        }
        let ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
        let now = now_ms();
        let current_bucket = bucket_start(now);

        let rolled = {
            let mut win = locked(&self.metrics);
            let finished = if win.bucket_ms != current_bucket {
                let snap = win.snapshot();
                *win = MetricsWindow::new(now);
                Some(snap)
            } else {
                None
            };
            let entry = win.requests.entry(route).or_default();
            entry.hist.record(ms);
            if status >= 400 {
                *entry.fail_by_key.entry(status.to_string()).or_insert(0) += 1;
            }
            finished
        };
        if let Some((requests, outward)) = rolled
            && (!requests.is_empty() || !outward.is_empty())
        {
            self.send(DiaryEvent::FlushMetrics { requests, outward });
        }

        if let Some(dev_id) = device_id {
            let evt = ServiceEvent {
                at_ms: now,
                route: route.to_owned(),
                status,
                ms: u32::try_from(ms).unwrap_or(u32::MAX),
                error: error_key.map(str::to_owned),
                detail: None,
            };
            locked(&self.trails).push(dev_id, evt);
        }

        if ms > 1000 || status >= 500 {
            self.send(DiaryEvent::SlowRequest(SlowRequestRow {
                at_ms: now,
                route: route.to_owned(),
                household: household.map(str::to_owned),
                device_id: device_id.map(str::to_owned),
                status,
                ms,
                error_key: error_key.map(str::to_owned),
            }));
        }
    }

    /// Records a search length and result count (NEVER the search words) in the device's 5-min trail.
    pub fn record_search_meta(
        &self,
        device_id: &str,
        route: &'static str,
        chars: usize,
        results: usize,
    ) {
        if !self.enabled {
            return;
        }
        let evt = ServiceEvent {
            at_ms: now_ms(),
            route: route.to_owned(),
            status: 200,
            ms: 0,
            error: None,
            detail: Some(format!("q_chars={chars} results={results}")),
        };
        locked(&self.trails).push(device_id, evt);
    }

    /// Records one outward call (AIOStreams, TMDB, pictures, logos, guide, subtitles, ratings)
    /// and tracks >3 minute continuous outages for AIOStreams and TMDB.
    pub fn record_outward(
        &self,
        kind: OutwardKind,
        elapsed: Duration,
        error: Option<&SourceError>,
    ) {
        if !self.enabled {
            return;
        }
        let ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
        let now = now_ms();
        let current_bucket = bucket_start(now);

        let rolled = {
            let mut win = locked(&self.metrics);
            let finished = if win.bucket_ms != current_bucket {
                let snap = win.snapshot();
                *win = MetricsWindow::new(now);
                Some(snap)
            } else {
                None
            };
            let entry = win.outward.entry(kind).or_default();
            entry.hist.record(ms);
            if let Some(err) = error {
                *entry.fail_by_key.entry(source_error_key(err)).or_insert(0) += 1;
            }
            finished
        };
        if let Some((requests, outward)) = rolled
            && (!requests.is_empty() || !outward.is_empty())
        {
            self.send(DiaryEvent::FlushMetrics { requests, outward });
        }

        self.update_outage(kind, error, now);
    }

    fn update_outage(&self, kind: OutwardKind, error: Option<&SourceError>, now: i64) {
        let is_down_error = error.is_some_and(is_outage_error);
        let is_healthy_answer = error.is_none()
            || matches!(
                error,
                Some(SourceError::NotFound | SourceError::SignInRefused)
            );
        if !is_down_error && !is_healthy_answer {
            return;
        }
        let mono_now = Instant::now();
        let event = {
            let mut tracker = locked(&self.outages);
            let threshold = tracker.threshold;
            let Some(state) = tracker.state_mut(kind) else {
                return;
            };
            if is_down_error {
                let err_label = error.map_or("failed", source_error_static);
                state.last_error = Some(err_label);
                if let Some(since) = state.down_since {
                    if !state.trouble_opened
                        && mono_now.saturating_duration_since(since) >= threshold
                    {
                        state.trouble_opened = true;
                        Some(DiaryEvent::SourceOutage {
                            kind,
                            started_ms: state.down_since_ms.unwrap_or(now),
                            detected_ms: now,
                            last_error: err_label,
                        })
                    } else {
                        None
                    }
                } else {
                    state.down_since = Some(mono_now);
                    state.down_since_ms = Some(now);
                    state.trouble_opened = false;
                    None
                }
            } else {
                let recovered = if state.trouble_opened {
                    let down_ms = state.down_since.map_or(0, |since| {
                        u64::try_from(mono_now.saturating_duration_since(since).as_millis())
                            .unwrap_or(u64::MAX)
                    });
                    Some(DiaryEvent::SourceRecovered {
                        kind,
                        at_ms: now,
                        down_ms,
                    })
                } else {
                    None
                };
                *state = SourceOutageState::default();
                recovered
            }
        };
        if let Some(evt) = event {
            self.send(evt);
        }
    }

    // Play lifecycle hooks ---------------------------------------------------

    pub fn record_play_start(&self, input: PlayStartInput) {
        if self.enabled {
            self.send(DiaryEvent::PlayStart(input));
        }
    }

    pub fn record_play_file(
        &self,
        play_id: String,
        meta: PlayFileMeta,
        audio_lang: Option<String>,
        subtitle_lang: Option<String>,
        is_switch: bool,
    ) {
        if self.enabled {
            self.send(DiaryEvent::PlayFileSelected {
                play_id,
                meta,
                audio_lang,
                subtitle_lang,
                is_switch,
                at_ms: now_ms(),
            });
        }
    }

    pub fn record_play_rejected(
        &self,
        play_id: String,
        rejected_meta: Option<PlayFileMeta>,
        next_meta: Option<PlayFileMeta>,
        audio_lang: Option<String>,
        subtitle_lang: Option<String>,
    ) {
        if self.enabled {
            self.send(DiaryEvent::PlayFileRejected {
                play_id,
                rejected_meta,
                next_meta,
                audio_lang,
                subtitle_lang,
                at_ms: now_ms(),
            });
        }
    }

    pub fn record_play_subtitle(&self, play_id: String, lang: String) {
        if self.enabled {
            self.send(DiaryEvent::PlaySubtitle {
                play_id,
                lang,
                at_ms: now_ms(),
            });
        }
    }

    pub fn record_play_search_failed(
        &self,
        play_id: String,
        device_id: &str,
        reason: &'static str,
    ) {
        if !self.enabled {
            return;
        }
        let now = now_ms();
        let service_events = locked(&self.trails).snapshot(device_id, now);
        self.send(DiaryEvent::PlaySearchFailed {
            play_id,
            reason,
            service_events,
            at_ms: now,
        });
    }

    pub fn record_play_report(
        &self,
        play_id: String,
        device_id: &str,
        event: ReportEvent,
        position_ms: u64,
        duration_ms: Option<u64>,
    ) {
        if !self.enabled {
            return;
        }
        let now = now_ms();
        let service_events = if matches!(event, ReportEvent::Stop | ReportEvent::Failed) {
            locked(&self.trails).snapshot(device_id, now)
        } else {
            Vec::new()
        };
        self.send(DiaryEvent::PlayReport {
            play_id,
            event,
            position_ms,
            duration_ms,
            service_events,
            at_ms: now,
        });
    }

    /// Which film a play was that this process does not know, because it began before a restart or stood still for
    /// hours. Nothing without the logbook.
    pub fn known_play(&self, play_id: &str) -> Option<KnownPlay> {
        if !self.enabled {
            return None;
        }
        let since_ms = now_ms().saturating_sub(KNOWN_PLAY_MS);
        known_play(&self.db_path(), play_id, since_ms)
            .ok()
            .flatten()
    }

    pub fn record_play_cancelled(&self, play_id: String, device_id: &str) {
        if !self.enabled {
            return;
        }
        let now = now_ms();
        let service_events = locked(&self.trails).snapshot(device_id, now);
        self.send(DiaryEvent::PlayCancelled {
            play_id,
            service_events,
            at_ms: now,
        });
    }

    /// Records a finished background look-ahead search (never linked to a person or play).
    pub fn record_look_ahead(
        &self,
        household: &str,
        title_id: &str,
        season: Option<u32>,
        episode: Option<u32>,
        outcome: &'static str,
        ms: u64,
        versions: u32,
        at_ms: i64,
    ) {
        if !self.enabled {
            return;
        }
        self.send(DiaryEvent::LookAhead {
            at_ms,
            household: household.to_owned(),
            title_id: title_id.to_owned(),
            season,
            episode,
            outcome,
            ms,
            versions,
        });
    }

    // `POST /api/diary` ingestion --------------------------------------------

    /// Pre-body gate for `POST /api/diary`: checks the device's call rate (30/min) and daily byte
    /// budget BEFORE reading the request body or spawning a blocking worker.
    pub fn begin_app_post(&self, device_id: &str) -> bool {
        if !self.enabled {
            return false;
        }
        if !self.gate.enter_call(device_id, Instant::now(), now_ms()) {
            self.record_dropped(1);
            return false;
        }
        true
    }

    /// Accepts a raw `POST /api/diary` payload from an authenticated device (running the pre-body
    /// call gate first). Returns `Some("T-12")` when `trouble` was pressed and stored.
    pub fn ingest_app_post<F>(
        &self,
        device: &Device,
        bytes: &[u8],
        resolve_file: F,
    ) -> Option<String>
    where
        F: Fn(&str, Option<&str>) -> Option<PlayFileMeta>,
    {
        if !self.begin_app_post(&device.id) {
            return None;
        }
        self.ingest_app_post_checked(device, bytes, resolve_file, |_| None)
    }

    /// Accepts a raw `POST /api/diary` payload whose per-minute call gate was already passed by
    /// [`Self::begin_app_post`]. Enforces the 60 KB / 5 MB-per-day / 100-entry limits, scrubs
    /// secrets, validates household play ownership, and returns `Some("T-12")` when `trouble` was
    /// pressed and stored.
    pub fn ingest_app_post_checked<F, O>(
        &self,
        device: &Device,
        bytes: &[u8],
        resolve_file: F,
        owns_play: O,
    ) -> Option<String>
    where
        F: Fn(&str, Option<&str>) -> Option<PlayFileMeta>,
        O: Fn(&str) -> Option<OwnPlay>,
    {
        if !self.enabled {
            return None;
        }
        let received_ms = now_ms();
        if bytes.len() > DIARY_BODY_MAX
            || !self.gate.record_bytes(&device.id, bytes.len(), received_ms)
        {
            self.record_dropped(1);
            return None;
        }
        let Some(submission) = parse_submission(bytes, received_ms, &self.scrubber) else {
            self.record_dropped(1);
            return None;
        };
        if submission.dropped_entries > 0 {
            self.record_dropped(submission.dropped_entries);
        }

        let needs_trail = submission.trouble.is_some()
            || submission.entries.iter().any(|entry| {
                matches!(
                    entry.body,
                    EntryBody::Error { .. }
                        | EntryBody::Crash { .. }
                        | EntryBody::Play {
                            event: PlayEventKind::Stall
                                | PlayEventKind::Resumed
                                | PlayEventKind::Ended,
                            ..
                        }
                )
            });
        let service_events = if needs_trail {
            locked(&self.trails).snapshot(&device.id, received_ms)
        } else {
            Vec::new()
        };

        let mut file_metas = HashMap::new();
        let mut owned_plays = OwnedPlays::new();
        for entry in &submission.entries {
            if let EntryBody::Play {
                play, event, file, ..
            } = &entry.body
            {
                if !owned_plays.contains_key(play)
                    && let Some(own) = owns_play(play)
                {
                    owned_plays.insert(play.clone(), own);
                }
                if *event == PlayEventKind::FileFailed
                    && let Some(meta) = resolve_file(play, file.as_deref())
                {
                    let key = format!("{play}:{}", file.as_deref().unwrap_or(""));
                    file_metas.insert(key, meta);
                }
            }
        }

        let has_press = submission.trouble.is_some();
        let ack = if has_press {
            if !self.shared.healthy.load(Ordering::Relaxed) {
                self.record_dropped(1);
                return None;
            }
            Some(SyncAck::new())
        } else {
            None
        };

        let wait_ack = ack.as_ref().map(Arc::clone);
        let sent = self.send(DiaryEvent::AppSubmission {
            household: device.household.clone(),
            device_id: device.id.clone(),
            device_name: device.name.clone(),
            received_ms,
            submission,
            file_metas,
            owned_plays,
            service_events,
            ack,
        });
        if !sent {
            return None;
        }
        if let Some(ack_ref) = wait_ack {
            return ack_ref
                .wait_trouble(TROUBLE_ACK_WAIT)
                .map(|tid| format!("T-{tid}"));
        }
        None
    }

    // Household & device removal ---------------------------------------------

    /// Somebody logged out. What is written down stays until it is too old: logging out and in again is
    /// what people do when something is wrong, and that is when it is needed most.
    pub fn device_left(&self, device_id: &str) {
        locked(&self.trails).forget_device(device_id);
        self.gate.forget_device(device_id);
    }

    pub fn forget_device(&self, household: &str, device_id: &str) {
        if !self.enabled {
            return;
        }
        locked(&self.trails).forget_device(device_id);
        self.gate.forget_device(device_id);
        let ack = SyncAck::new();
        let wait = Arc::clone(&ack);
        if self.send(DiaryEvent::ForgetDevice {
            household: household.to_owned(),
            device_id: device_id.to_owned(),
            ack: Some(ack),
        }) {
            wait.wait_timeout(Duration::from_millis(500));
        }
    }

    pub fn forget_household(&self, household: &str) {
        if !self.enabled {
            return;
        }
        let ack = SyncAck::new();
        let wait = Arc::clone(&ack);
        if self.send(DiaryEvent::ForgetHousehold {
            household: household.to_owned(),
            ack: Some(ack),
        }) {
            wait.wait_timeout(Duration::from_millis(500));
        }
    }

    pub fn forget_other_households(&self, keep: &[&str]) {
        if !self.enabled {
            return;
        }
        let ack = SyncAck::new();
        let wait = Arc::clone(&ack);
        if self.send(DiaryEvent::ForgetOtherHouseholds {
            keep: keep.iter().map(|label| (*label).to_owned()).collect(),
            ack: Some(ack),
        }) {
            wait.wait_timeout(Duration::from_millis(500));
        }
    }

    // Lifecycle & test helpers -----------------------------------------------

    /// Flushes in-memory metrics and pending queued writes to `diary.db` (bounded wait).
    pub fn flush(&self) {
        if !self.enabled || self.stopped.load(Ordering::Relaxed) {
            return;
        }
        let (requests, outward) = locked(&self.metrics).snapshot();
        let ack = SyncAck::new();
        let wait = Arc::clone(&ack);
        if self.send(DiaryEvent::Flush {
            requests,
            outward,
            ack,
        }) {
            wait.wait_timeout(Duration::from_secs(2));
        }
    }

    /// Cleanly flushes pending events, records a tidy stop, and joins the writer thread.
    pub fn stop(&self) {
        if !self.enabled || self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        let clean = !self.skip_clean_stop.load(Ordering::SeqCst);
        let (requests, outward) = locked(&self.metrics).snapshot();
        self.shared.clean_stop.store(clean, Ordering::SeqCst);
        self.shared.stopping.store(true, Ordering::SeqCst);
        if let Some(sender) = &self.sender {
            drop(sender.try_send(DiaryEvent::Stop {
                requests,
                outward,
                clean,
            }));
        }
        if let Some(handle) = locked(&self.worker).take() {
            drop(handle.join());
        }
    }

    #[doc(hidden)]
    pub fn set_outage_threshold(&self, threshold: Duration) {
        locked(&self.outages).threshold = threshold;
    }

    #[doc(hidden)]
    pub fn set_max_bytes(&self, max_bytes: u64) {
        self.shared.max_bytes.store(max_bytes, Ordering::Relaxed);
    }

    #[doc(hidden)]
    pub fn set_skip_clean_stop(&self) {
        self.skip_clean_stop.store(true, Ordering::SeqCst);
    }

    #[doc(hidden)]
    pub fn prune_at(&self, now: i64) {
        if !self.enabled {
            return;
        }
        let ack = SyncAck::new();
        let wait = Arc::clone(&ack);
        if self.send(DiaryEvent::Prune { now, ack }) {
            wait.wait_timeout(Duration::from_secs(5));
        }
    }

    #[doc(hidden)]
    pub fn expire_lost_at(&self, cutoff_ms: i64, at_ms: i64) {
        if !self.enabled {
            return;
        }
        let ack = SyncAck::new();
        let wait = Arc::clone(&ack);
        if self.send(DiaryEvent::ExpireLost {
            cutoff_ms,
            at_ms,
            ack,
        }) {
            wait.wait_timeout(Duration::from_secs(2));
        }
    }

    #[doc(hidden)]
    pub fn send_panic_record(&self, record: PanicRecord) {
        if self.enabled {
            self.send(DiaryEvent::Panic(record));
        }
    }
}

impl Drop for Diary {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Removes one device's data directly from `state_dir/diary.db` (used by `couch admin remove-device`).
/// False when the logbook does not know the device.
pub fn forget_device_in_state_dir(state_dir: &Path, household: &str, device_id: &str) -> bool {
    let path = state_dir.join(DIARY_FILE);
    path.exists()
        && open_diary_db(&path, 2000)
            .and_then(|(mut conn, _)| forget_device(&mut conn, household, device_id))
            .unwrap_or(false)
}

// Panic hook & sidecar file --------------------------------------------------

struct PanicTarget {
    panic_path: PathBuf,
    version: String,
    diary: Weak<Diary>,
    scrubber: Arc<SecretScrubber>,
}

static PANIC_HOOK_ONCE: Once = Once::new();
static PANIC_TARGET: Mutex<Option<PanicTarget>> = Mutex::new(None);

/// Installs the panic hook (chaining the previous hook) and points it at `diary`.
pub fn install_panic_hook(diary: &Arc<Diary>) {
    if !diary.enabled {
        return;
    }
    {
        let mut target = locked(&PANIC_TARGET);
        *target = Some(PanicTarget {
            panic_path: diary.panic_path(),
            version: diary.shared.version.clone(),
            diary: Arc::downgrade(diary),
            scrubber: Arc::clone(&diary.scrubber),
        });
    }
    PANIC_HOOK_ONCE.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            handle_panic_hook(info);
            prev(info);
        }));
    });
}

/// Detaches the global panic target (used on clean shutdown or test cleanup).
pub fn clear_panic_hook() {
    *locked(&PANIC_TARGET) = None;
}

fn handle_panic_hook(info: &std::panic::PanicHookInfo<'_>) {
    let snapshot = {
        let guard = locked(&PANIC_TARGET);
        guard.as_ref().map(|target| {
            (
                target.panic_path.clone(),
                target.version.clone(),
                Weak::clone(&target.diary),
                Arc::clone(&target.scrubber),
            )
        })
    };
    let Some((panic_path, version, weak_diary, scrubber)) = snapshot else {
        return;
    };
    let raw_msg = info
        .payload()
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| info.payload().downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panic".to_owned());
    let place = info.location().map_or_else(
        || "unknown".to_owned(),
        |loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()),
    );
    let thread_name = thread::current().name().unwrap_or("unnamed").to_owned();
    let message = scrubber.scrub(&raw_msg, 500, false);
    let record = PanicRecord {
        at_ms: now_ms(),
        version,
        thread: thread_name,
        place,
        message,
    };
    append_panic_file(&panic_path, &record);
    if let Some(diary) = weak_diary.upgrade() {
        diary.send_panic_record(record);
    }
}

/// Appends one panic JSON line directly to `diary.panic` (mode 600, capped at 64 KB).
pub fn append_panic_file(path: &Path, record: &PanicRecord) {
    if let Ok(meta) = fs::metadata(path)
        && meta.len() >= PANIC_FILE_MAX_BYTES
    {
        return;
    }
    let Ok(line) = serde_json::to_string(record) else {
        return;
    };
    let opened = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path);
    if let Ok(mut file) = opened {
        drop(fs::set_permissions(path, Permissions::from_mode(0o600)));
        drop(writeln!(file, "{line}"));
        drop(file.flush());
    }
}

// Single background writer thread --------------------------------------------

struct WriterDb {
    path: PathBuf,
    conn: Option<rusqlite::Connection>,
    identity: Option<FileIdentity>,
    last_open_try: Option<Instant>,
    logged_error: bool,
}

impl WriterDb {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            conn: None,
            identity: None,
            last_open_try: None,
            logged_error: false,
        }
    }

    fn ensure_open(&mut self, shared: &SharedWriter, on_startup: bool) -> bool {
        if self.conn.is_some() {
            let current_id = FileIdentity::of(&self.path);
            if current_id.is_some() && current_id == self.identity {
                return true;
            }
            // File was deleted or replaced on disk: drop old handle and reopen immediately.
            self.conn = None;
            self.identity = None;
            self.last_open_try = None;
        }
        if !on_startup && shared.stopping.load(Ordering::Relaxed) && !self.path.exists() {
            return false;
        }
        if !on_startup
            && self
                .last_open_try
                .is_some_and(|at| at.elapsed() < REOPEN_RETRY)
        {
            return false;
        }
        self.last_open_try = Some(Instant::now());
        match open_diary_db(&self.path, WRITER_BUSY_MS) {
            Ok((conn, ident)) => {
                if let Ok(max_id) = max_trouble_id(&conn) {
                    shared.next_trouble_id.fetch_max(max_id, Ordering::SeqCst);
                }
                self.conn = Some(conn);
                self.identity = ident;
                self.logged_error = false;
                shared.healthy.store(true, Ordering::Relaxed);
                true
            }
            Err(error) => {
                if !self.logged_error {
                    note(&format!("diary: unavailable: {error}"));
                    self.logged_error = true;
                }
                shared.healthy.store(false, Ordering::Relaxed);
                false
            }
        }
    }

    fn mark_broken(&mut self, shared: &SharedWriter, error: &crate::error::StoreError) {
        if !self.logged_error {
            note(&format!("diary: write failed: {error}"));
            self.logged_error = true;
        }
        self.conn = None;
        self.identity = None;
        self.last_open_try = Some(Instant::now());
        shared.healthy.store(false, Ordering::Relaxed);
    }
}

fn writer_loop(
    shared: Arc<SharedWriter>,
    receiver: std::sync::mpsc::Receiver<DiaryEvent>,
    ready_ack: Arc<SyncAck>,
) {
    let db_path = shared.state_dir.join(DIARY_FILE);
    let panic_path = shared.state_dir.join(PANIC_FILE);
    let mut writer = WriterDb::new(db_path);

    if writer.ensure_open(&shared, true) {
        startup_work(&mut writer, &shared, &panic_path);
    }
    ready_ack.signal();

    let mut batch: Vec<DiaryEvent> = Vec::with_capacity(BATCH_MAX);
    let mut quota = TroubleQuota::default();
    let mut last_periodic = Instant::now();
    let mut last_prune = Instant::now();
    let mut written_since_prune = 0_u64;
    let mut written_bytes_since_prune = 0_u64;

    loop {
        match receiver.recv_timeout(Duration::from_secs(1)) {
            Ok(first) => {
                batch.push(first);
                while batch.len() < BATCH_MAX {
                    match receiver.try_recv() {
                        Ok(next) => batch.push(next),
                        Err(_) => break,
                    }
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if shared.stopping.load(Ordering::Relaxed) {
                    if shared.clean_stop.load(Ordering::Relaxed)
                        && writer.ensure_open(&shared, false)
                    {
                        finish_clean_stop(&mut writer, &shared);
                    }
                    break;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                if shared.clean_stop.load(Ordering::Relaxed) && writer.ensure_open(&shared, false) {
                    finish_clean_stop(&mut writer, &shared);
                }
                break;
            }
        }

        let mut should_stop = false;
        let mut clean_stop = false;
        let mut pending_acks: Vec<PendingAck> = Vec::new();
        if !batch.is_empty() {
            let count = u64::try_from(batch.len()).unwrap_or(1);
            if writer.ensure_open(&shared, false) {
                let outcome = apply_batch(&mut writer, &shared, &mut batch, &mut quota);
                should_stop = outcome.should_stop;
                clean_stop = outcome.clean_stop;
                pending_acks = outcome.acks;
                written_since_prune = written_since_prune.saturating_add(count);
                written_bytes_since_prune =
                    written_bytes_since_prune.saturating_add(outcome.written_bytes);
            } else {
                shared.dropped.fetch_add(count, Ordering::Relaxed);
                for event in batch.drain(..) {
                    if let DiaryEvent::Stop { clean, .. } = event {
                        should_stop = true;
                        clean_stop = clean;
                    } else {
                        signal_event_ack(event);
                    }
                }
            }
        }

        let max_bytes = shared.max_bytes.load(Ordering::Relaxed);
        let byte_threshold = PRUNE_EVERY_BYTES.min((max_bytes / 2).max(16 * 1024));
        if written_since_prune >= PRUNE_EVERY_EVENTS
            || written_bytes_since_prune >= byte_threshold
            || last_prune.elapsed() >= PRUNE_EVERY
        {
            written_since_prune = 0;
            written_bytes_since_prune = 0;
            last_prune = Instant::now();
            if let Some(conn) = writer.conn.as_mut() {
                if let Err(error) = prune(conn, now_ms(), max_bytes) {
                    writer.mark_broken(&shared, &error);
                } else {
                    set_sidecar_modes(&writer.path);
                }
            }
        }

        for (ack, tid) in pending_acks {
            ack.signal_trouble(tid);
        }

        if should_stop {
            if clean_stop && writer.ensure_open(&shared, false) {
                finish_clean_stop(&mut writer, &shared);
            }
            break;
        }

        if last_periodic.elapsed() >= PERIODIC_FLUSH {
            last_periodic = Instant::now();
            if writer.ensure_open(&shared, false) {
                periodic_housekeeping(&mut writer, &shared);
            }
        }
    }
}

fn startup_work(writer: &mut WriterDb, shared: &SharedWriter, panic_path: &Path) {
    let Some(conn) = writer.conn.as_mut() else {
        return;
    };
    let result = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(crate::error::StoreError::from)
        .and_then(|txn| {
            record_start(
                &txn,
                &shared.run_id,
                &shared.version,
                now_ms(),
                &shared.next_trouble_id,
            )?;
            ingest_panic_file(&txn, panic_path, &shared.next_trouble_id)?;
            txn.commit()?;
            Ok(())
        });
    if let Err(error) = result {
        writer.mark_broken(shared, &error);
    } else if panic_path.exists() {
        drop(fs::remove_file(panic_path));
    }
}

fn ingest_panic_file(
    txn: &rusqlite::Transaction<'_>,
    panic_path: &Path,
    id_counter: &AtomicI64,
) -> crate::error::StoreResult<()> {
    let Ok(text) = fs::read_to_string(panic_path) else {
        return Ok(());
    };
    for line in text.lines() {
        if let Ok(record) = serde_json::from_str::<PanicRecord>(line) {
            apply_panic_record(txn, &record, id_counter)?;
        }
    }
    Ok(())
}

fn apply_panic_record(
    txn: &rusqlite::Transaction<'_>,
    record: &PanicRecord,
    id_counter: &AtomicI64,
) -> crate::error::StoreResult<()> {
    let marker = format!("{}|{}|{}", record.at_ms, record.thread, record.place);
    if has_panic_marker(txn, &marker)? {
        return Ok(());
    }
    mark_panic_ingested(txn, &marker, record.at_ms)?;
    let detail = format!(
        "thread={} place={}: {}",
        record.thread, record.place, record.message
    );
    record_lifecycle(txn, "panic", &record.version, Some(&detail), record.at_ms)?;
    let stack = format!("at {} (thread {})", record.place, record.thread);
    record_trouble(
        txn,
        &NewTrouble {
            preallocated_id: None,
            kind: TroubleKind::Panic,
            build: record.version.clone(),
            message: format!("{} ({})", record.message, record.place),
            stack: Some(stack),
            screen: None,
            words: None,
            at_ms: record.at_ms,
            device: None,
            play: None,
            service_events: Vec::new(),
            attach_trail: true,
        },
        id_counter,
        None,
    )?;
    Ok(())
}

struct BatchOutcome {
    should_stop: bool,
    clean_stop: bool,
    written_bytes: u64,
    acks: Vec<PendingAck>,
}

fn apply_batch(
    writer: &mut WriterDb,
    shared: &SharedWriter,
    batch: &mut Vec<DiaryEvent>,
    quota: &mut TroubleQuota,
) -> BatchOutcome {
    let mut should_stop = false;
    let mut clean_stop = false;
    let mut written_bytes = 0_u64;
    let mut acks: Vec<PendingAck> = Vec::new();
    let mut deferred_ops: Vec<DiaryEvent> = Vec::new();
    let dropped_delta = shared.dropped.swap(0, Ordering::Relaxed);

    let outcome = writer.conn.as_mut().map(|conn| {
        let txn = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        add_dropped(&txn, dropped_delta)?;
        let mut batch_dropped = 0_u64;
        for event in batch.drain(..) {
            match event {
                DiaryEvent::FlushMetrics { requests, outward } => {
                    for row in &requests {
                        upsert_request_bucket(&txn, row, &shared.run_id)?;
                        written_bytes = written_bytes.saturating_add(128);
                    }
                    for row in &outward {
                        upsert_outward_bucket(&txn, row, &shared.run_id)?;
                        written_bytes = written_bytes.saturating_add(128);
                    }
                }
                DiaryEvent::SlowRequest(row) => {
                    insert_slow_request(&txn, &row)?;
                    written_bytes = written_bytes.saturating_add(128);
                }
                DiaryEvent::PlayStart(input) => {
                    play_start(&txn, &input)?;
                    written_bytes = written_bytes.saturating_add(256);
                }
                DiaryEvent::PlayFileSelected {
                    play_id,
                    meta,
                    audio_lang,
                    subtitle_lang,
                    is_switch,
                    at_ms,
                } => {
                    play_file_selected(
                        &txn,
                        &play_id,
                        &meta,
                        audio_lang.as_deref(),
                        subtitle_lang.as_deref(),
                        is_switch,
                        at_ms,
                    )?;
                    written_bytes = written_bytes.saturating_add(128);
                }
                DiaryEvent::PlayFileRejected {
                    play_id,
                    rejected_meta,
                    next_meta,
                    audio_lang,
                    subtitle_lang,
                    at_ms,
                } => {
                    play_file_rejected(
                        &txn,
                        &play_id,
                        rejected_meta.as_ref(),
                        next_meta.as_ref(),
                        audio_lang.as_deref(),
                        subtitle_lang.as_deref(),
                        at_ms,
                    )?;
                    written_bytes = written_bytes.saturating_add(256);
                }
                DiaryEvent::PlaySubtitle {
                    play_id,
                    lang,
                    at_ms,
                } => {
                    play_subtitle_fetched(&txn, &play_id, &lang, at_ms)?;
                    written_bytes = written_bytes.saturating_add(64);
                }
                DiaryEvent::PlaySearchFailed {
                    play_id,
                    reason,
                    service_events,
                    at_ms,
                } => {
                    let res = play_search_failed(
                        &txn,
                        &play_id,
                        reason,
                        &service_events,
                        &shared.version,
                        at_ms,
                        &shared.next_trouble_id,
                    )?;
                    written_bytes = written_bytes.saturating_add(res.written_bytes);
                }
                DiaryEvent::PlayReport {
                    play_id,
                    event,
                    position_ms,
                    duration_ms,
                    service_events,
                    at_ms,
                } => {
                    let res = play_report(
                        &txn,
                        &play_id,
                        event,
                        position_ms,
                        duration_ms,
                        &service_events,
                        &shared.version,
                        at_ms,
                        &shared.next_trouble_id,
                    )?;
                    written_bytes = written_bytes.saturating_add(res.written_bytes);
                }
                DiaryEvent::PlayCancelled {
                    play_id,
                    service_events,
                    at_ms,
                } => {
                    let res = play_cancelled(
                        &txn,
                        &play_id,
                        &service_events,
                        &shared.version,
                        at_ms,
                        &shared.next_trouble_id,
                    )?;
                    written_bytes = written_bytes.saturating_add(res.written_bytes);
                }
                DiaryEvent::LookAhead {
                    at_ms,
                    household,
                    title_id,
                    season,
                    episode,
                    outcome,
                    ms,
                    versions,
                } => {
                    insert_look_ahead(
                        &txn, at_ms, &household, &title_id, season, episode, outcome, ms, versions,
                    )?;
                    written_bytes = written_bytes.saturating_add(128);
                }
                DiaryEvent::AppSubmission {
                    household,
                    device_id,
                    device_name,
                    received_ms,
                    submission,
                    file_metas,
                    owned_plays,
                    service_events,
                    ack,
                } => {
                    let outcome = apply_submission(
                        &txn,
                        shared,
                        &household,
                        &device_id,
                        &device_name,
                        received_ms,
                        &submission,
                        &file_metas,
                        &owned_plays,
                        &service_events,
                        quota,
                    )?;
                    written_bytes = written_bytes.saturating_add(outcome.written_bytes);
                    batch_dropped = batch_dropped.saturating_add(outcome.dropped);
                    if let Some(wait) = ack {
                        acks.push((wait, outcome.press_tid));
                    }
                }
                DiaryEvent::SourceOutage {
                    kind,
                    started_ms,
                    detected_ms,
                    last_error,
                } => {
                    let msg = format!(
                        "{} away for more than 3 minutes ({last_error})",
                        kind.display_name()
                    );
                    record_lifecycle(&txn, "outage", &shared.version, Some(&msg), detected_ms)?;
                    let res = record_trouble(
                        &txn,
                        &NewTrouble {
                            preallocated_id: None,
                            kind: TroubleKind::Outage,
                            build: shared.version.clone(),
                            message: format!(
                                "{} away for more than 3 minutes (since {}, {last_error})",
                                kind.display_name(),
                                started_ms
                            ),
                            stack: None,
                            screen: None,
                            words: None,
                            at_ms: detected_ms,
                            device: None,
                            play: None,
                            service_events: Vec::new(),
                            attach_trail: true,
                        },
                        &shared.next_trouble_id,
                        None,
                    )?;
                    written_bytes = written_bytes.saturating_add(res.written_bytes);
                }
                DiaryEvent::SourceRecovered {
                    kind,
                    at_ms,
                    down_ms,
                } => {
                    let secs = down_ms / 1000;
                    let detail = format!("{} back after {secs}s", kind.display_name());
                    record_lifecycle(&txn, "recovered", &shared.version, Some(&detail), at_ms)?;
                    written_bytes = written_bytes.saturating_add(128);
                }
                DiaryEvent::Panic(record) => {
                    apply_panic_record(&txn, &record, &shared.next_trouble_id)?;
                    written_bytes = written_bytes.saturating_add(512);
                }
                DiaryEvent::Flush {
                    requests,
                    outward,
                    ack,
                } => {
                    for row in &requests {
                        upsert_request_bucket(&txn, row, &shared.run_id)?;
                    }
                    for row in &outward {
                        upsert_outward_bucket(&txn, row, &shared.run_id)?;
                    }
                    acks.push((ack, None));
                }
                DiaryEvent::Stop {
                    requests,
                    outward,
                    clean,
                } => {
                    for row in &requests {
                        upsert_request_bucket(&txn, row, &shared.run_id)?;
                    }
                    for row in &outward {
                        upsert_outward_bucket(&txn, row, &shared.run_id)?;
                    }
                    should_stop = true;
                    clean_stop = clean;
                }
                DiaryEvent::ExpireLost {
                    cutoff_ms,
                    at_ms,
                    ack,
                } => {
                    expire_lost_plays(
                        &txn,
                        cutoff_ms,
                        at_ms,
                        &shared.version,
                        &shared.next_trouble_id,
                    )?;
                    acks.push((ack, None));
                }
                other @ (DiaryEvent::ForgetDevice { .. }
                | DiaryEvent::ForgetHousehold { .. }
                | DiaryEvent::ForgetOtherHouseholds { .. }
                | DiaryEvent::Prune { .. }) => {
                    deferred_ops.push(other);
                }
            }
        }
        if batch_dropped > 0 {
            add_dropped(&txn, batch_dropped)?;
        }
        txn.commit()?;
        Ok::<(), crate::error::StoreError>(())
    });

    if let Some(Err(error)) = outcome {
        shared
            .dropped
            .fetch_add(dropped_delta.saturating_add(1), Ordering::Relaxed);
        writer.mark_broken(shared, &error);
        for deferred in deferred_ops {
            signal_event_ack(deferred);
        }
        for (ack, _) in acks {
            ack.signal_trouble(None);
        }
        return BatchOutcome {
            should_stop,
            clean_stop,
            written_bytes: 0,
            acks: Vec::new(),
        };
    }

    // Run operations that need their own transaction + vacuum/checkpoint outside the batch tx.
    for deferred in deferred_ops {
        let Some(conn) = writer.conn.as_mut() else {
            signal_event_ack(deferred);
            continue;
        };
        let (res, ack) = match deferred {
            DiaryEvent::ForgetDevice {
                household,
                device_id,
                ack,
            } => {
                quota.forget_device(&device_id);
                (forget_device(conn, &household, &device_id).map(drop), ack)
            }
            DiaryEvent::ForgetHousehold { household, ack } => {
                quota.forget_household(&household);
                (forget_household(conn, &household), ack)
            }
            DiaryEvent::ForgetOtherHouseholds { keep, ack } => {
                let refs: Vec<&str> = keep.iter().map(String::as_str).collect();
                (forget_other_households(conn, &refs), ack)
            }
            DiaryEvent::Prune { now, ack } => {
                let max_bytes = shared.max_bytes.load(Ordering::Relaxed);
                (prune(conn, now, max_bytes), Some(ack))
            }
            _ => (Ok(()), None),
        };
        if let Err(error) = res {
            writer.mark_broken(shared, &error);
        } else {
            set_sidecar_modes(&writer.path);
        }
        if let Some(wait) = ack {
            wait.signal();
        }
    }

    BatchOutcome {
        should_stop,
        clean_stop,
        written_bytes,
        acks,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal writer helper applying one POST /api/diary submission"
)]
fn apply_submission(
    txn: &rusqlite::Transaction<'_>,
    shared: &SharedWriter,
    household: &str,
    device_id: &str,
    device_name: &str,
    received_ms: i64,
    submission: &CleanSubmission,
    file_metas: &HashMap<String, PlayFileMeta>,
    owned_plays: &OwnedPlays,
    service_events: &[ServiceEvent],
    quota: &mut TroubleQuota,
) -> crate::error::StoreResult<SubmissionOutcome> {
    let mut written_bytes = 128_u64;
    let mut dropped = 0_u64;
    upsert_device_info(
        txn,
        household,
        device_id,
        device_name,
        submission.app.as_ref(),
        submission.batch_skew_ms,
        received_ms,
    )?;

    let device_record = load_device_info(txn, household, device_id)?
        .map(|(info, _, _)| info)
        .unwrap_or_else(|| TroubleDevice {
            household: household.to_owned(),
            device_id: device_id.to_owned(),
            device_name: device_name.to_owned(),
            ..TroubleDevice::default()
        });
    let app_build = submission
        .app
        .as_ref()
        .and_then(|info| info.build.clone())
        .or_else(|| device_record.build.clone())
        .unwrap_or_default();
    let app_player = submission
        .app
        .as_ref()
        .and_then(|info| info.player.clone())
        .or_else(|| device_record.player.clone());

    // Reserve one trail slot when this POST carries an explicit "Something is wrong" press so
    // total trails assembled per POST never exceed TRAILS_PER_POST_MAX (3).
    let mut entry_trails_left = if submission.trouble.is_some() {
        TRAILS_PER_POST_MAX.saturating_sub(1)
    } else {
        TRAILS_PER_POST_MAX
    };

    for entry in &submission.entries {
        let Some(entry_bytes) = insert_app_entry(txn, household, device_id, received_ms, entry)?
        else {
            continue;
        };
        written_bytes = written_bytes.saturating_add(entry_bytes);
        match &entry.body {
            EntryBody::Error {
                message,
                stack,
                screen,
            } => {
                let res = record_trouble(
                    txn,
                    &NewTrouble {
                        preallocated_id: None,
                        kind: TroubleKind::Error,
                        build: app_build.clone(),
                        message: message.clone(),
                        stack: stack.clone(),
                        screen: screen.clone(),
                        words: None,
                        at_ms: received_ms,
                        device: Some(device_record.clone()),
                        play: None,
                        service_events: service_events.to_vec(),
                        attach_trail: entry_trails_left > 0,
                    },
                    &shared.next_trouble_id,
                    Some(quota),
                )?;
                if res.wrote_trail {
                    entry_trails_left = entry_trails_left.saturating_sub(1);
                }
                if res.dropped {
                    dropped = dropped.saturating_add(1);
                }
                written_bytes = written_bytes.saturating_add(res.written_bytes);
            }
            EntryBody::Crash {
                message,
                stack,
                screen,
            } => {
                let res = record_trouble(
                    txn,
                    &NewTrouble {
                        preallocated_id: None,
                        kind: TroubleKind::Crash,
                        build: app_build.clone(),
                        message: message.clone(),
                        stack: stack.clone(),
                        screen: screen.clone(),
                        words: None,
                        at_ms: received_ms,
                        device: Some(device_record.clone()),
                        play: None,
                        service_events: service_events.to_vec(),
                        attach_trail: entry_trails_left > 0,
                    },
                    &shared.next_trouble_id,
                    Some(quota),
                )?;
                if res.wrote_trail {
                    entry_trails_left = entry_trails_left.saturating_sub(1);
                }
                if res.dropped {
                    dropped = dropped.saturating_add(1);
                }
                written_bytes = written_bytes.saturating_add(res.written_bytes);
            }
            EntryBody::Play {
                play,
                event,
                ms,
                code,
                file,
                from,
            } => {
                let meta_key = format!("{play}:{}", file.as_deref().unwrap_or(""));
                let file_meta = file_metas.get(&meta_key);
                let own = owned_plays.get(play);
                let channel = match own {
                    Some(OwnPlay::Channel(name)) => Some((play.as_str(), name.as_str())),
                    _ => None,
                };
                let live_id =
                    channel.map(|(id, _)| live_play_id(household, device_id, id, received_ms));
                let res = play_diary_event(
                    txn,
                    &PlayDiaryEventInput {
                        household,
                        device_id,
                        device_name,
                        play_id: live_id.as_deref().unwrap_or(play),
                        play_owned_by_household: own.is_some(),
                        channel,
                        event: *event,
                        ms: *ms,
                        code: code.as_deref(),
                        file_meta,
                        from: from.as_deref(),
                        app_player: app_player.as_deref(),
                        service_events,
                        version: &shared.version,
                        at_ms: received_ms,
                        happened_ms: happened_at(entry, submission.batch_skew_ms, received_ms),
                        attach_trail: entry_trails_left > 0,
                    },
                    &shared.next_trouble_id,
                    Some(quota),
                )?;
                if res.wrote_trail {
                    entry_trails_left = entry_trails_left.saturating_sub(1);
                }
                if res.dropped {
                    dropped = dropped.saturating_add(1);
                }
                written_bytes = written_bytes.saturating_add(res.written_bytes);
            }
            EntryBody::Step { .. } | EntryBody::Call { .. } | EntryBody::Slow { .. } => {}
        }
    }

    let mut press_tid = None;
    if let Some(press) = &submission.trouble {
        let message = match (&press.screen, &press.words) {
            (Some(scr), Some(words)) => format!("reported on {scr}: {words}"),
            (Some(scr), None) => format!("reported on {scr}"),
            (None, Some(words)) => format!("reported: {words}"),
            (None, None) => "person pressed something is wrong".to_owned(),
        };
        let res = record_trouble(
            txn,
            &NewTrouble {
                preallocated_id: None,
                kind: TroubleKind::Press,
                build: app_build,
                message,
                stack: None,
                screen: press.screen.clone(),
                words: press.words.clone(),
                at_ms: received_ms,
                device: Some(device_record),
                play: None,
                service_events: service_events.to_vec(),
                attach_trail: true,
            },
            &shared.next_trouble_id,
            Some(quota),
        )?;
        press_tid = res.id;
        if res.dropped {
            dropped = dropped.saturating_add(1);
        }
        written_bytes = written_bytes.saturating_add(res.written_bytes);
    }
    Ok(SubmissionOutcome {
        press_tid,
        written_bytes,
        dropped,
    })
}

/// When an entry was made, by our own clock. The newest entry of a batch counts as made just now.
fn happened_at(entry: &CleanEntry, batch_skew_ms: Option<i64>, received_ms: i64) -> i64 {
    match (entry.client_at, batch_skew_ms) {
        (Some(client_at), Some(skew)) => client_at.saturating_sub(skew).min(received_ms),
        _ => received_ms,
    }
}

fn periodic_housekeeping(writer: &mut WriterDb, shared: &SharedWriter) {
    let Some(conn) = writer.conn.as_mut() else {
        return;
    };
    let now = now_ms();
    let cutoff = now.saturating_sub(LOST_PLAY_MS);
    let dropped = shared.dropped.swap(0, Ordering::Relaxed);
    let result = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(crate::error::StoreError::from)
        .and_then(|txn| {
            add_dropped(&txn, dropped)?;
            expire_lost_plays(&txn, cutoff, now, &shared.version, &shared.next_trouble_id)?;
            txn.commit()?;
            Ok(())
        });
    if let Err(error) = result {
        shared.dropped.fetch_add(dropped, Ordering::Relaxed);
        writer.mark_broken(shared, &error);
    }
}

fn finish_clean_stop(writer: &mut WriterDb, shared: &SharedWriter) {
    let Some(conn) = writer.conn.as_mut() else {
        return;
    };
    let dropped = shared.dropped.swap(0, Ordering::Relaxed);
    let result = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(crate::error::StoreError::from)
        .and_then(|txn| {
            add_dropped(&txn, dropped)?;
            record_stop(&txn, &shared.version, now_ms())?;
            txn.commit()?;
            Ok(())
        });
    if let Err(error) = result {
        writer.mark_broken(shared, &error);
    } else {
        drop(conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);"));
        set_sidecar_modes(&writer.path);
    }
}

fn signal_event_ack(event: DiaryEvent) {
    match event {
        DiaryEvent::AppSubmission {
            ack: Some(wait), ..
        }
        | DiaryEvent::ForgetDevice {
            ack: Some(wait), ..
        }
        | DiaryEvent::ForgetHousehold {
            ack: Some(wait), ..
        }
        | DiaryEvent::ForgetOtherHouseholds {
            ack: Some(wait), ..
        } => wait.signal(),
        DiaryEvent::Prune { ack, .. }
        | DiaryEvent::ExpireLost { ack, .. }
        | DiaryEvent::Flush { ack, .. } => ack.signal(),
        _ => {}
    }
}

fn is_outage_error(error: &SourceError) -> bool {
    match error {
        SourceError::Unreachable
        | SourceError::TimedOut
        | SourceError::Paused
        | SourceError::Nonsense => true,
        SourceError::Refused(status) => *status >= 500,
        SourceError::SlowDown(_)
        | SourceError::SignInRefused
        | SourceError::NoPassword
        | SourceError::NoKey
        | SourceError::NotFound => false,
    }
}

fn source_error_key(error: &SourceError) -> String {
    match error {
        SourceError::Unreachable => "unreachable".to_owned(),
        SourceError::TimedOut => "timed_out".to_owned(),
        SourceError::Nonsense => "nonsense".to_owned(),
        SourceError::Refused(status) => format!("http_{status}"),
        SourceError::SlowDown(_) => "slow_down".to_owned(),
        SourceError::SignInRefused => "sign_in_refused".to_owned(),
        SourceError::NoPassword => "no_password".to_owned(),
        SourceError::NoKey => "no_key".to_owned(),
        SourceError::Paused => "paused".to_owned(),
        SourceError::NotFound => "not_found".to_owned(),
    }
}

fn source_error_static(error: &SourceError) -> &'static str {
    match error {
        SourceError::Unreachable => "unreachable",
        SourceError::TimedOut => "timed_out",
        SourceError::Nonsense => "nonsense",
        SourceError::Refused(_) => "refused",
        SourceError::SlowDown(_) => "slow_down",
        SourceError::SignInRefused => "sign_in_refused",
        SourceError::NoPassword => "no_password",
        SourceError::NoKey => "no_key",
        SourceError::Paused => "paused",
        SourceError::NotFound => "not_found",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_tracks_percentiles_and_exact_max() {
        let mut hist = DurationHist::default();
        for val in 1..=100 {
            hist.record(val);
        }
        let p50 = hist.percentile(50, 100);
        let p95 = hist.percentile(95, 100);
        assert!((49..=55).contains(&p50), "p50={p50}");
        assert!((94..=100).contains(&p95), "p95={p95}");
        assert_eq!(hist.max_ms, 100);
    }

    #[test]
    fn disabled_diary_never_creates_files() {
        let dir = tempfile::tempdir().unwrap();
        let diary = Diary::open(dir.path(), false);
        assert!(!diary.is_enabled());
        diary.record_request(
            "GET /api/home",
            200,
            Duration::from_millis(5),
            Some("home"),
            Some("d1"),
            None,
        );
        diary.flush();
        diary.stop();
        assert!(!dir.path().join(DIARY_FILE).exists());
    }
}
