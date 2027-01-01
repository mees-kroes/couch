//! Pretend versions of AIOStreams, TMDB and IMDb, and Couch in front of them. Everybody in here is invented.
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::{Cursor, Write},
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use axum::{
    Router,
    body::Bytes,
    extract::{Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use couch::{
    ahead::LookAhead,
    config::{Config, GuideClock, Household, Secret},
    diary::Diary,
    fetch::TestMediaRoutes,
    playback::Playback,
    refresh::Refresher,
    server::{Service, build},
    web,
};
use serde_json::{Value, json};
use subtitle_timing::Cue;

pub(crate) const PASSWORD: &str = "pretend-password-7";
pub(crate) const UPSTREAM_TOKEN: &str = "upstream-token";

pub(crate) const FINE: u8 = 0;
pub(crate) const DOWN: u8 = 1;
pub(crate) const SLOW: u8 = 2;
pub(crate) const NONSENSE: u8 = 3;
/// Every token is refused until someone signs in again.
pub(crate) const EXPIRED: u8 = 4;
/// No more sign-ins for now.
pub(crate) const LIMITED: u8 = 5;

pub(crate) type AioReport = (String, String, Value);
type UserLists = HashMap<String, Vec<String>>;
type UserItems = HashSet<(String, String)>;
type MediaFiles = HashMap<String, Vec<u8>>;
type ProbeLog = Vec<(String, String)>;
type MkvCueEntry = (u64, u64, u64, Option<u64>);
type UserValues = HashMap<String, Vec<Value>>;
type UserItemValues = HashMap<String, HashMap<String, Value>>;
type UserItemSets = HashMap<String, HashSet<String>>;
type CollectionValues = HashMap<u64, Vec<Value>>;
type WatchedCallLog = Vec<(String, String, String)>;
type EpisodePlaybackMap = HashMap<(u64, u32, u32), Value>;
type ExportMap = HashMap<String, Vec<u8>>;
type DiscoverByQuery = Vec<(String, Vec<Value>)>;
type PlaybackRequests = Vec<(String, Value)>;
type PathGates = HashMap<String, (Arc<AtomicBool>, Arc<tokio::sync::Notify>)>;

#[derive(Clone)]
pub(crate) enum ProbeMock {
    Redirect(String),
    Ok200,
    SlowMs(u64, String),
    Sequence(VecDeque<ProbeMock>),
}

/// A cloud that behaves as the real one was seen to do. The first list for a title takes long, and the back end stops
/// waiting sooner and answers with an empty one. Every question starts the whole list over. Too many lists at a time
/// are all refused, and then every one of them is lost.
pub(crate) struct SlowCloud {
    pub list_takes: Duration,
    pub gives_up_after: Duration,
    pub refuses_at: usize,
    pub lists: Vec<(String, Instant)>,
    pub asked: Vec<(String, Instant)>,
    pub most_at_once: usize,
    pub times_refused: usize,
}

impl SlowCloud {
    pub(crate) fn new(list_takes: Duration, gives_up_after: Duration, refuses_at: usize) -> Self {
        Self {
            list_takes,
            gives_up_after,
            refuses_at,
            lists: Vec::new(),
            asked: Vec::new(),
            most_at_once: 0,
            times_refused: 0,
        }
    }

    /// `None` when the list is known, and otherwise how many milliseconds an empty one takes.
    fn ask(&mut self, item: &str) -> Option<u64> {
        let now = Instant::now();
        self.asked.push((item.to_owned(), now));
        let is_done = |began: Instant| began + self.list_takes <= now;
        if self
            .lists
            .iter()
            .any(|(of, began)| of == item && is_done(*began))
        {
            return None;
        }
        let at_once = 1 + self
            .lists
            .iter()
            .filter(|(_, began)| !is_done(*began))
            .count();
        self.most_at_once = self.most_at_once.max(at_once);
        if at_once >= self.refuses_at {
            let takes = self.list_takes;
            self.lists.retain(|(_, began)| *began + takes <= now);
            self.times_refused += 1;
            return Some(1);
        }
        self.lists.push((item.to_owned(), now));
        u64::try_from(self.gives_up_after.as_millis()).ok()
    }
}

/// What the pretend servers were asked, as `GET /path?query`.
/// Which film or episode, which number, and its words.
type DirectWords = (String, String, String);

#[derive(Default)]
pub(crate) struct Upstream {
    pub aio_mode: AtomicU8,
    pub tmdb_mode: AtomicU8,
    pub subtitle_mode: AtomicU8,
    pub play_delay_ms: AtomicU64,
    /// The next searches come back empty, each after this many milliseconds, whatever title is asked for.
    pub empty_lists_first: Mutex<VecDeque<u64>>,
    pub slow_cloud: Mutex<Option<SlowCloud>>,
    pub similar_delay_ms: AtomicU64,
    pub aio_port: AtomicU64,
    pub ssrf_hits: AtomicU64,
    pub aio_asked: Mutex<Vec<String>>,
    /// `<path> <User-Agent>` of every question to AIOStreams.
    pub aio_user_agents: Mutex<Vec<String>>,
    /// Live TV only for a `User-Agent` with this in it, as a rule in someone's AIOStreams settings can say.
    pub live_tv_only_for: Mutex<Option<&'static str>>,
    pub aio_reports: Mutex<Vec<AioReport>>,
    pub tmdb_asked: Mutex<Vec<String>>,
    pub images_asked: Mutex<Vec<String>>,
    pub favorites: Mutex<UserLists>,
    pub cleared_resume: Mutex<UserItems>,
    pub dropped_series: Mutex<UserItems>,
    pub extra_popular_movies: Mutex<Vec<u64>>,
    pub extra_live_channels: Mutex<Vec<Value>>,
    pub override_live_channels: Mutex<Option<Vec<Value>>>,
    pub fail_live_channels_at_start: Mutex<Option<usize>>,
    pub live_tv_disabled_home: AtomicBool,
    pub live_tv_enabled_solo: AtomicBool,
    pub custom_live_playback: Mutex<HashMap<String, Value>>,
    pub live_programs_override: Mutex<Option<Vec<Value>>>,
    pub extra_home_history: Mutex<Vec<Value>>,
    pub extra_history: Mutex<UserValues>,
    /// What the intro list holds, not packed yet.
    pub intros: Mutex<String>,
    /// The public list of subtitles, by film or episode (`movie/tt1`).
    pub direct_words: Mutex<Vec<DirectWords>>,
    pub direct_words_asked: Mutex<Vec<String>>,
    pub override_history: Mutex<UserValues>,
    pub extra_resume: Mutex<UserValues>,
    pub dynamic_played: Mutex<UserItemValues>,
    pub dynamic_unplayed: Mutex<UserItemSets>,
    pub dynamic_resume: Mutex<UserItemValues>,
    pub watched_calls: Mutex<WatchedCallLog>,
    pub fail_watched_call_at: Mutex<Option<usize>>,
    pub custom_tmdb_movie: Mutex<HashMap<u64, Value>>,
    /// Titles have the seven digits of a real IMDb number (`tt9001000` for 1000), so they are asked for by it.
    pub has_real_imdb_ids: AtomicBool,
    pub custom_tmdb_tv: Mutex<HashMap<u64, Value>>,
    pub custom_tmdb_recs: Mutex<UserValues>,
    pub custom_tmdb_similar: Mutex<UserValues>,
    pub custom_tmdb_collections: Mutex<CollectionValues>,
    pub custom_tmdb_trending: Mutex<Option<Vec<Value>>>,
    pub custom_tmdb_search: Mutex<Option<Vec<Value>>>,
    pub hidden_profiles: Mutex<HashSet<String>>,
    pub custom_home_users: Mutex<Option<Vec<Value>>>,
    pub dead_live_items: Mutex<HashSet<String>>,
    pub token_suffix: Mutex<String>,
    pub media_files: Mutex<MediaFiles>,
    pub media_redirects: Mutex<HashMap<String, String>>,
    pub media_delay_ms: Mutex<HashMap<String, u64>>,
    pub media_range_requests: Mutex<Vec<String>>,
    pub media_bytes_sent: AtomicU64,
    pub custom_subtitles: Mutex<HashMap<String, String>>,
    pub custom_playback: Mutex<HashMap<u64, Value>>,
    /// Fake AIOStreams `/api/v1/debrid/playback/*` probe responses keyed by full path.
    pub stream_probe_replies: Mutex<HashMap<String, ProbeMock>>,
    /// Recorded requests to `/api/v1/debrid/playback/*`: `(method, path)`.
    pub stream_probes: Mutex<ProbeLog>,
    /// Number of calls to AIOStreams `GET /api/v1/user`.
    pub user_api_hits: AtomicU64,
    /// Upstream's names of the people that household `home` hid (empty: its own account).
    pub hidden_people: Mutex<HashSet<String>>,
    /// AIOStreams refuses `GET /api/v1/user`.
    pub is_user_api_down: AtomicBool,
    /// Custom playback sources for packed series episodes `(series_num, season, episode)`.
    pub custom_episode_playback: Mutex<EpisodePlaybackMap>,
    /// Enriched `MediaSource` overrides keyed by `msid` when `MediaSourceId` is requested.
    pub custom_enrich: Mutex<HashMap<String, Value>>,
    /// Fake weekly chart TSV served at `/chart`.
    pub chart_tsv: Mutex<Option<Vec<u8>>>,
    /// Number of GET requests received at `/chart`.
    pub chart_hits: AtomicU64,
    /// Number of HEAD requests received at `/chart` (must stay 0).
    pub chart_head_hits: AtomicU64,
    /// HTTP status returned by `/chart` (0 or 200 -> 200 OK).
    pub chart_status: AtomicU16,
    /// Custom `/3/search/movie` results keyed by lowercase query.
    pub custom_tmdb_search_movie: Mutex<UserValues>,
    /// Custom `/3/search/tv` results keyed by lowercase query.
    pub custom_tmdb_search_tv: Mutex<UserValues>,
    /// Optional override for `/3/discover/movie` results.
    pub custom_tmdb_discover_movie: Mutex<Option<Vec<Value>>>,
    /// Optional override for `/3/discover/tv` results.
    pub custom_tmdb_discover_tv: Mutex<Option<Vec<Value>>>,
    /// Optional gates popped by successive non-enrich `PlaybackInfo` calls (for deterministic cancellation/sharing tests).
    pub playback_gates: Mutex<VecDeque<Arc<tokio::sync::Notify>>>,
    /// Item IDs of non-enrich `PlaybackInfo` calls as soon as they arrive at the fake upstream.
    pub playback_started: Mutex<Vec<String>>,
    /// `(item_id, request_body)` of non-enrich `PlaybackInfo` calls.
    pub playback_requests: Mutex<PlaybackRequests>,
    /// Optional delay in ms on `POST /UserPlayedItems/` and `POST /UserItems/.../UserData`.
    pub watched_write_delay_ms: AtomicU64,
    /// Deterministic one-shot gates keyed by request path (AIOStreams or TMDB).
    pub path_gates: Mutex<PathGates>,
    /// Custom `/3/person/popular` results (paginated 20 per page).
    pub custom_tmdb_people_popular: Mutex<Option<Vec<Value>>>,
    /// Custom `/3/person/{id}` payloads.
    pub custom_tmdb_person: Mutex<HashMap<u64, Value>>,
    /// Custom `/3/person/{id}/combined_credits` payloads.
    pub custom_tmdb_person_credits: Mutex<HashMap<u64, Value>>,
    /// Custom `/3/collection/{id}` full payloads (with `name` and `parts`).
    pub custom_tmdb_collection_meta: Mutex<HashMap<u64, Value>>,
    /// Collection IDs that return 404 `NotFound` from `/3/collection/{id}`.
    pub missing_tmdb_collections: Mutex<HashSet<u64>>,
    /// Fake TMDB daily collection exports keyed by `MM_DD_YYYY` -> raw bytes served at `/exports/collection_ids_{tag}.json.gz`.
    pub collection_exports: Mutex<ExportMap>,
    /// Optional deterministic gate blocking `/3/search/multi` until notified.
    pub tmdb_search_gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
    /// Optional delay in ms on `/3/search/multi`.
    pub tmdb_search_delay_ms: AtomicU64,
    /// Signalled as soon as `/3/search/multi` arrives at the fake server.
    pub tmdb_search_arrived: Mutex<Option<Arc<tokio::sync::Notify>>>,
    /// Optional override for `/3/discover/movie` keyed by query substring (e.g. `sort_by=popularity.desc`).
    pub custom_tmdb_discover_movie_by_query: Mutex<DiscoverByQuery>,
    /// Optional override for `/3/discover/tv` keyed by query substring.
    pub custom_tmdb_discover_tv_by_query: Mutex<DiscoverByQuery>,
}

impl Upstream {
    /// Under which names the paths with this in them were asked for.
    pub(crate) fn names_that_asked(&self, path_part: &str) -> HashSet<String> {
        let asked = self.aio_user_agents.lock().unwrap();
        let named = asked.iter().filter_map(|line| line.split_once(' '));
        named
            .filter(|(path, _)| path.contains(path_part))
            .map(|(_, user_agent)| user_agent.to_owned())
            .collect()
    }

    fn imdb_id_of(&self, number: u64) -> String {
        if self.has_real_imdb_ids.load(Ordering::SeqCst) {
            format!("tt{}", REAL_IMDB_IDS_FROM + number)
        } else {
            format!("tt{number}")
        }
    }

    pub(crate) fn aio_asked(&self) -> Vec<String> {
        self.aio_asked.lock().unwrap().clone()
    }

    pub(crate) fn aio_reports(&self) -> Vec<AioReport> {
        self.aio_reports.lock().unwrap().clone()
    }

    pub(crate) fn sign_in_count(&self) -> usize {
        self.aio_asked()
            .iter()
            .filter(|asked| asked.contains("AuthenticateByName"))
            .count()
    }

    pub(crate) fn image_count(&self) -> usize {
        self.images_asked.lock().unwrap().len()
    }

    pub(crate) fn tmdb_asked(&self) -> Vec<String> {
        self.tmdb_asked.lock().unwrap().clone()
    }

    /// Reads of the film itself. The first eight bytes of every play (a film or a notice?) do not count.
    pub(crate) fn media_range_requests(&self) -> Vec<String> {
        let all = self.media_range_requests.lock().unwrap().clone();
        all.into_iter()
            .filter(|request| !request.ends_with(" bytes=0-7"))
            .collect()
    }

    pub(crate) fn watched_calls(&self) -> WatchedCallLog {
        self.watched_calls.lock().unwrap().clone()
    }
}

/// Deterministic dialogue cue generator for subtitle-timing integration tests.
pub(crate) fn synth_dialogue(seed: u64, duration_secs: f64) -> Vec<Cue> {
    fn next_u64(state: &mut u64) -> u64 {
        let mut val = *state;
        val ^= val >> 12;
        val ^= val << 25;
        val ^= val >> 27;
        *state = val;
        val.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn range_f64(state: &mut u64, low: f64, high: f64) -> f64 {
        let unit = (next_u64(state) >> 11) as f64 / ((1_u64 << 53) as f64);
        low + (high - low) * unit
    }
    let mut state = seed.max(1);
    let mut cues = Vec::new();
    let mut time = range_f64(&mut state, 12.0, 26.0);
    while time < duration_secs - 20.0 {
        let burst = 2 + usize::try_from(next_u64(&mut state) % 6).unwrap_or(0);
        for _ in 0..burst {
            let dur = range_f64(&mut state, 1.2, 4.0);
            if time + dur >= duration_secs - 10.0 {
                break;
            }
            cues.push(Cue::new(time, time + dur));
            time += dur + range_f64(&mut state, 0.15, 1.4);
        }
        time += range_f64(&mut state, 3.5, 15.0);
    }
    cues
}

/// Formats `cues` as a Dutch `WebVTT` subtitle (passes `subcheck` language and length checks).
pub(crate) fn cues_to_dutch_vtt(cues: &[Cue], shift: f64) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("WEBVTT\n\n");
    for (idx, cue) in cues.iter().enumerate() {
        let start = (cue.start + shift).max(0.0);
        let end = (cue.end + shift).max(start + 0.5);
        writeln!(
            out,
            "{}\n{} --> {}\nIk weet dat jij niet met haar naar het huis bent gegaan, maar wij hebben nog tijd voor een boek.\n",
            idx + 1,
            fmt_vtt_secs(start),
            fmt_vtt_secs(end),
        )
        .unwrap();
    }
    out
}

fn fmt_vtt_secs(secs: f64) -> String {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "test helper formats non-negative timestamps"
    )]
    let total_ms = (secs.max(0.0) * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let total_secs = total_ms / 1000;
    let sec = total_secs % 60;
    let total_mins = total_secs / 60;
    let min = total_mins % 60;
    let hours = total_mins / 60;
    format!("{hours:02}:{min:02}:{sec:02}.{ms:03}")
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "EBML VINT bytes are masked per length band"
)]
fn ebml_vint_size(val: u64) -> Vec<u8> {
    if val < 0x7F {
        vec![(val as u8) | 0x80]
    } else if val < 0x3FFF {
        vec![((val >> 8) as u8) | 0x40, (val & 0xFF) as u8]
    } else if val < 0x1F_FFFF {
        vec![
            ((val >> 16) as u8) | 0x20,
            ((val >> 8) & 0xFF) as u8,
            (val & 0xFF) as u8,
        ]
    } else {
        vec![
            ((val >> 24) as u8) | 0x10,
            ((val >> 16) & 0xFF) as u8,
            ((val >> 8) & 0xFF) as u8,
            (val & 0xFF) as u8,
        ]
    }
}

fn ebml_elem(id: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(id.len() + 4 + body.len());
    out.extend_from_slice(id);
    out.extend_from_slice(&ebml_vint_size(body.len() as u64));
    out.extend_from_slice(body);
    out
}

fn ebml_uint(id: &[u8], val: u64) -> Vec<u8> {
    let bytes = val.to_be_bytes();
    let start = bytes.iter().position(|&byte| byte != 0).unwrap_or(7);
    ebml_elem(id, bytes.get(start..).unwrap_or(&bytes))
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "synthetic test timestamp in ms"
)]
fn secs_ms(secs: f64) -> u64 {
    secs.max(0.0).round() as u64
}

/// Builds a small Matroska file with one video track and one English UTF-8 subtitle track.
/// When `index_subtitles` is true, subtitle cue timings are indexed directly in `Cues`.
pub(crate) fn build_test_mkv(duration_secs: f64, cues: &[Cue], index_subtitles: bool) -> Vec<u8> {
    let ebml_hdr = ebml_elem(
        &[0x1A, 0x45, 0xDF, 0xA3],
        &ebml_elem(&[0x42, 0x82], b"matroska"),
    );
    let mut info_body = Vec::new();
    info_body.extend(ebml_uint(&[0x2A, 0xD7, 0xB1], 1_000_000));
    info_body.extend(ebml_elem(
        &[0x44, 0x89],
        &(duration_secs * 1000.0).to_be_bytes(),
    ));
    let info_elem = ebml_elem(&[0x15, 0x49, 0xA9, 0x66], &info_body);

    let mut tracks_body = Vec::new();
    let mut vid = Vec::new();
    vid.extend(ebml_uint(&[0xD7], 1));
    vid.extend(ebml_uint(&[0x83], 1));
    vid.extend(ebml_elem(&[0x86], b"V_MPEG4/ISO/AVC"));
    tracks_body.extend(ebml_elem(&[0xAE], &vid));

    let mut sub = Vec::new();
    sub.extend(ebml_uint(&[0xD7], 2));
    sub.extend(ebml_uint(&[0x83], 0x11));
    sub.extend(ebml_elem(&[0x86], b"S_TEXT/UTF8"));
    sub.extend(ebml_elem(&[0x22, 0xB5, 0x9C], b"eng"));
    sub.extend(ebml_uint(&[0x55, 0xAA], 0));
    sub.extend(ebml_uint(&[0x88], 1));
    tracks_body.extend(ebml_elem(&[0xAE], &sub));
    let tracks_elem = ebml_elem(&[0x16, 0x54, 0xAE, 0x6B], &tracks_body);

    let make_seek_head = |info_pos: u64, tracks_pos: u64, cues_pos: u64| -> Vec<u8> {
        let mut seek_head = Vec::new();
        for (id_val, pos) in [
            (0x1549_A966_u64, info_pos),
            (0x1654_AE6B_u64, tracks_pos),
            (0x1C53_BB6B_u64, cues_pos),
        ] {
            let mut seek = Vec::new();
            seek.extend(ebml_uint(&[0x53, 0xAB], id_val));
            seek.extend(ebml_elem(&[0x53, 0xAC], &pos.to_be_bytes()));
            seek_head.extend(ebml_elem(&[0x4D, 0xBB], &seek));
        }
        ebml_elem(&[0x11, 0x4D, 0x9B, 0x74], &seek_head)
    };

    let dummy_sh = make_seek_head(0, 0, 0);
    let info_pos = dummy_sh.len() as u64;
    let tracks_pos = info_pos + info_elem.len() as u64;
    let clusters_start_rel = tracks_pos + tracks_elem.len() as u64;

    let mut cue_entries: Vec<MkvCueEntry> = Vec::new();
    let mut clusters_buf = Vec::new();
    let video_pad = vec![0xAA_u8; 512];
    let total_ms = secs_ms((duration_secs * 1000.0).ceil());
    let mut cue_idx = 0_usize;
    let mut cluster_ts = 0_u64;
    while cluster_ts < total_ms {
        let rel_pos = clusters_start_rel + clusters_buf.len() as u64;
        cue_entries.push((cluster_ts, 1, rel_pos, None));
        let mut cbody = ebml_uint(&[0xE7], cluster_ts);
        let mut vid_blk = vec![0x81, 0, 0, 0x80];
        vid_blk.extend_from_slice(&video_pad);
        cbody.extend(ebml_elem(&[0xA3], &vid_blk));

        let cluster_end = (cluster_ts + 10_000).min(total_ms);
        while let Some(cue) = cues.get(cue_idx) {
            let start_ms = secs_ms(cue.start * 1000.0);
            if start_ms >= cluster_end {
                break;
            }
            let dur_ms = secs_ms(((cue.end - cue.start) * 1000.0).max(100.0));
            if index_subtitles {
                cue_entries.push((start_ms, 2, rel_pos, Some(dur_ms)));
            }
            let rel_ts = i16::try_from(
                (i128::from(start_ms) - i128::from(cluster_ts)).clamp(-32_768, 32_767),
            )
            .unwrap_or(0);
            let mut blk = vec![0x82];
            blk.extend_from_slice(&rel_ts.to_be_bytes());
            blk.push(0);
            blk.extend_from_slice(b"Line");
            let mut group = ebml_elem(&[0xA1], &blk);
            group.extend(ebml_uint(&[0x9B], dur_ms));
            cbody.extend(ebml_elem(&[0xA0], &group));
            cue_idx += 1;
        }
        clusters_buf.extend(ebml_elem(&[0x1F, 0x43, 0xB6, 0x75], &cbody));
        cluster_ts += 10_000;
    }

    cue_entries.sort_by_key(|entry| (entry.0, entry.1));
    let cues_pos = clusters_start_rel + clusters_buf.len() as u64;
    let mut cues_body = Vec::new();
    for (ts_ms, track_num, rel_pos, dur_ms) in cue_entries {
        let mut ctp = ebml_uint(&[0xF7], track_num);
        ctp.extend(ebml_uint(&[0xF1], rel_pos));
        if let Some(dur) = dur_ms {
            ctp.extend(ebml_uint(&[0xB2], dur));
        }
        let mut cue_point = ebml_uint(&[0xB3], ts_ms);
        cue_point.extend(ebml_elem(&[0xB7], &ctp));
        cues_body.extend(ebml_elem(&[0xBB], &cue_point));
    }
    let cues_elem = ebml_elem(&[0x1C, 0x53, 0xBB, 0x6B], &cues_body);
    let real_sh = make_seek_head(info_pos, tracks_pos, cues_pos);
    assert_eq!(real_sh.len(), dummy_sh.len());

    let mut seg_body = Vec::new();
    seg_body.extend_from_slice(&real_sh);
    seg_body.extend_from_slice(&info_elem);
    seg_body.extend_from_slice(&tracks_elem);
    seg_body.extend_from_slice(&clusters_buf);
    seg_body.extend_from_slice(&cues_elem);
    let seg_elem = ebml_elem(&[0x18, 0x53, 0x80, 0x67], &seg_body);

    let mut file = Vec::with_capacity(ebml_hdr.len() + seg_elem.len());
    file.extend_from_slice(&ebml_hdr);
    file.extend_from_slice(&seg_elem);
    file
}

fn mp4_box(btype: [u8; 4], body: &[u8]) -> Vec<u8> {
    let total = u32::try_from(8 + body.len()).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(&btype);
    out.extend_from_slice(body);
    out
}

/// Builds a small MP4 file with a `tx3g` subtitle track in a `moov` box at the end of the file.
pub(crate) fn build_test_mp4(duration_secs: f64, cues: &[Cue]) -> Vec<u8> {
    let ftyp = mp4_box(*b"ftyp", b"isom\x00\x00\x02\x00isommp41");
    let timescale = 1000_u32;
    let dur_ms = u32::try_from(secs_ms(duration_secs * 1000.0)).unwrap_or(u32::MAX);

    let mut mvhd = vec![0_u8; 100];
    mvhd[12..16].copy_from_slice(&timescale.to_be_bytes());
    mvhd[16..20].copy_from_slice(&dur_ms.to_be_bytes());
    let mut moov_body = mp4_box(*b"mvhd", &mvhd);

    let mut tkhd = vec![0_u8; 84];
    tkhd[12..16].copy_from_slice(&2_u32.to_be_bytes());
    let mut mdhd = vec![0_u8; 24];
    mdhd[12..16].copy_from_slice(&timescale.to_be_bytes());
    mdhd[16..20].copy_from_slice(&dur_ms.to_be_bytes());
    let lbits: u16 =
        (u16::from(b'e' - 0x60) << 10) | (u16::from(b'n' - 0x60) << 5) | u16::from(b'g' - 0x60);
    mdhd[20..22].copy_from_slice(&lbits.to_be_bytes());
    let mut hdlr = vec![0_u8; 24];
    hdlr[8..12].copy_from_slice(b"sbtl");

    let entry = mp4_box(*b"tx3g", &[0_u8; 20]);
    let mut stsd = vec![0_u8; 4];
    stsd.extend_from_slice(&1_u32.to_be_bytes());
    stsd.extend_from_slice(&entry);

    let mut samples: Vec<(u32, u32)> = Vec::new();
    let mut cursor_ms = 0_u32;
    for cue in cues {
        let start = u32::try_from(secs_ms((cue.start * 1000.0).max(f64::from(cursor_ms))))
            .unwrap_or(cursor_ms);
        let end = u32::try_from(secs_ms((cue.end * 1000.0).max(f64::from(start + 100))))
            .unwrap_or(start + 100);
        if start > cursor_ms {
            samples.push((start - cursor_ms, 2));
        }
        samples.push((end - start, 36));
        cursor_ms = end;
    }
    if dur_ms > cursor_ms {
        samples.push((dur_ms - cursor_ms, 2));
    }

    let count = u32::try_from(samples.len()).unwrap_or(u32::MAX);
    let mut stts = vec![0_u8; 4];
    stts.extend_from_slice(&count.to_be_bytes());
    for &(delta, _) in &samples {
        stts.extend_from_slice(&1_u32.to_be_bytes());
        stts.extend_from_slice(&delta.to_be_bytes());
    }
    let mut stsz = vec![0_u8; 4];
    stsz.extend_from_slice(&0_u32.to_be_bytes());
    stsz.extend_from_slice(&count.to_be_bytes());
    for &(_, size) in &samples {
        stsz.extend_from_slice(&size.to_be_bytes());
    }
    let mut stbl = mp4_box(*b"stsd", &stsd);
    stbl.extend(mp4_box(*b"stts", &stts));
    stbl.extend(mp4_box(*b"stsz", &stsz));
    let mut mdia = mp4_box(*b"mdhd", &mdhd);
    mdia.extend(mp4_box(*b"hdlr", &hdlr));
    mdia.extend(mp4_box(*b"minf", &mp4_box(*b"stbl", &stbl)));
    let mut trak = mp4_box(*b"tkhd", &tkhd);
    trak.extend(mp4_box(*b"mdia", &mdia));
    moov_body.extend(mp4_box(*b"trak", &trak));

    let moov = mp4_box(*b"moov", &moov_body);
    // Larger than a megabyte: an MP4 below that is taken for a notice, not for a film.
    let mdat = mp4_box(*b"mdat", &vec![0_u8; 1200 * 1024]);
    let mut file = Vec::with_capacity(ftyp.len() + mdat.len() + moov.len());
    file.extend(ftyp);
    file.extend(mdat);
    file.extend(moov);
    file
}

pub(crate) fn movie_item(number: u64) -> Value {
    json!({ "Id": format!("a11201{number:012x}ffffffff000000"), "Name": format!("Movie {number}"), "Type": "Movie",
        "ProviderIds": { "Tmdb": number.to_string(), "Imdb": format!("tt{number}") }, "RunTimeTicks": 60_000_000_000_i64,
        "MediaSources": [{ "Path": format!("https://relay.example/{UPSTREAM_TOKEN}/stream") }] })
}

fn series_item(number: u64) -> Value {
    json!({ "Id": format!("a12202{number:012x}ffffffff000000"), "Name": format!("Series {number}"), "Type": "Series",
        "ProviderIds": { "Tmdb": number.to_string() } })
}

fn episode_item(number: u64, episode: u32) -> Value {
    episode_season_item(number, 1, episode)
}

pub(crate) fn episode_season_item(number: u64, season: u32, episode: u32) -> Value {
    let packed = couch::title::TitleId::tmdb(couch::title::Kind::Series, number)
        .packed_episode_id(season, episode)
        .unwrap_or_else(|| format!("b0000000000000000000{number:06x}{episode:06x}"));
    json!({
        "Id": packed,
        "Name": format!("Episode {episode}"),
        "Type": "Episode",
        "SeriesId": format!("a12202{number:012x}ffffffff000000"),
        "IndexNumber": episode,
        "ParentIndexNumber": season,
        "RunTimeTicks": 30_000_000_000_i64,
    })
}

fn watched(item: Value, days_ago: i64) -> Value {
    watched_hours(item, days_ago * 24)
}

fn watched_hours(item: Value, hours_ago: i64) -> Value {
    watched_at(item, now_ms() - hours_ago * 3_600_000)
}

fn watched_at(item: Value, last_played_ms: i64) -> Value {
    json!({
        "played": true,
        "playCount": 1,
        "positionMs": 0,
        "durationMs": 6_000_000,
        "lastPlayedAt": last_played_ms,
        "item": item,
    })
}

pub(crate) fn now_ms() -> i64 {
    couch::store::now_ms()
}

const REAL_IMDB_IDS_FROM: u64 = 9_000_000;

/// The same title by its TMDB number, when it was asked for by its IMDb number.
fn by_tmdb_number(item_id: &str) -> String {
    let marks = match item_id.get(0..6) {
        Some("a11101") => "a11201",
        Some("a14102") => "a14202",
        _ => return item_id.to_owned(),
    };
    let number = item_id
        .get(6..18)
        .and_then(|digits| u64::from_str_radix(digits, 16).ok())
        .and_then(|number| number.checked_sub(REAL_IMDB_IDS_FROM));
    match (number, item_id.get(18..)) {
        (Some(number), Some(rest)) => format!("{marks}{number:012x}{rest}"),
        _ => item_id.to_owned(),
    }
}

fn parse_packed_episode(item_id: &str) -> Option<(u64, u32, u32)> {
    let rest = item_id.strip_prefix("a14202")?;
    if rest.len() != 26 || !rest.ends_with("000000") {
        return None;
    }
    let number = u64::from_str_radix(rest.get(0..12)?, 16).ok()?;
    let season = u32::from_str_radix(rest.get(12..16)?, 16).ok()?;
    let episode = u32::from_str_radix(rest.get(16..20)?, 16).ok()?;
    Some((number, season, episode))
}

fn parse_packed_series(item_id: &str) -> Option<u64> {
    let rest = item_id.strip_prefix("a12202")?;
    if rest.len() != 26 || !rest.ends_with("ffffffff000000") {
        return None;
    }
    u64::from_str_radix(rest.get(0..12)?, 16).ok()
}

fn parse_packed_movie(item_id: &str) -> Option<u64> {
    let rest = item_id.strip_prefix("a11201")?;
    if rest.len() != 26 || !rest.ends_with("ffffffff000000") {
        return None;
    }
    u64::from_str_radix(rest.get(0..12)?, 16).ok()
}

fn history_row_matches_unplayed(row: &Value, unplayed: &HashSet<String>) -> bool {
    let item = &row["item"];
    let Some(item_id) = item["Id"].as_str() else {
        return false;
    };
    if unplayed.contains(item_id) {
        return true;
    }
    if item["Type"].as_str() == Some("Episode")
        && let Some(series_id) = item["SeriesId"].as_str()
    {
        if unplayed.contains(series_id) {
            return true;
        }
        if let Some(series_num) = parse_packed_series(series_id)
            && let Some(season) = item["ParentIndexNumber"]
                .as_u64()
                .and_then(|val| u32::try_from(val).ok())
        {
            if let Some(season_id) =
                couch::title::TitleId::tmdb(couch::title::Kind::Series, series_num)
                    .packed_season_id(season)
                && unplayed.contains(&season_id)
            {
                return true;
            }
            if let Some(ep_num) = item["IndexNumber"]
                .as_u64()
                .and_then(|val| u32::try_from(val).ok())
                && let Some(ep_id) =
                    couch::title::TitleId::tmdb(couch::title::Kind::Series, series_num)
                        .packed_episode_id(season, ep_num)
                && unplayed.contains(&ep_id)
            {
                return true;
            }
        }
    }
    false
}

/// The first watched three movies and four episodes, is halfway another movie, and saved one.
fn history(upstream: &Upstream, user: &str) -> Vec<Value> {
    let mut rows: Vec<Value> = if let Some(overridden) =
        upstream.override_history.lock().unwrap().get(user).cloned()
    {
        overridden
    } else {
        match user {
            "home-owner" => {
                let mut base: Vec<Value> = (1..=3)
                    .map(|number| watched(movie_item(number), 1))
                    .collect();
                base.extend((1..=4).map(|episode| watched_hours(episode_item(1000, episode), 36)));
                base.extend(
                    upstream
                        .extra_home_history
                        .lock()
                        .unwrap()
                        .iter()
                        .cloned()
                        .map(|item| watched(item, 1)),
                );
                base
            }
            "solo-owner" => (50..=52)
                .map(|number| watched(movie_item(number), 1))
                .collect(),
            _ => Vec::new(),
        }
    };
    if let Some(extra) = upstream.extra_history.lock().unwrap().get(user) {
        rows.extend(extra.iter().cloned());
    }
    let unplayed = upstream
        .dynamic_unplayed
        .lock()
        .unwrap()
        .get(user)
        .cloned()
        .unwrap_or_default();
    if !unplayed.is_empty() {
        rows.retain(|row| !history_row_matches_unplayed(row, &unplayed));
    }
    if let Some(played_map) = upstream.dynamic_played.lock().unwrap().get(user) {
        let mut by_id: HashMap<String, Value> = HashMap::new();
        for row in rows {
            if let Some(id) = row["item"]["Id"].as_str() {
                by_id.insert(id.to_owned(), row);
            }
        }
        for (id, row) in played_map {
            by_id.insert(id.clone(), row.clone());
        }
        rows = by_id.into_values().collect();
    }
    rows
}

fn item_from_packed(item_id: &str) -> Option<Value> {
    let title = couch::title::TitleId::from_packed(item_id)?;
    match title.tmdb_ref()? {
        (couch::title::Kind::Movie, number) => Some(movie_item(number)),
        (couch::title::Kind::Series, number) => Some(series_item(number)),
    }
}

fn default_favorites(user: &str) -> Vec<String> {
    if user == "home-owner" {
        vec![format!("a11201{:012x}ffffffff000000", 5_u64)]
    } else {
        Vec::new()
    }
}

fn iso_at(offset_minutes: i64) -> String {
    jiff::Timestamp::from_millisecond(now_ms() + offset_minutes * 60_000)
        .unwrap()
        .to_string()
}

fn live_channels_answer(upstream: &Upstream, user: &str, query: &HashMap<String, String>) -> Value {
    let is_enabled = (user.starts_with("home")
        && !upstream.live_tv_disabled_home.load(Ordering::SeqCst))
        || (user.starts_with("solo") && upstream.live_tv_enabled_solo.load(Ordering::SeqCst));
    if !is_enabled {
        return json!({ "Items": [], "TotalRecordCount": 0 });
    }
    let start: usize = query
        .get("StartIndex")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let limit: usize = query
        .get("Limit")
        .and_then(|value| value.parse().ok())
        .unwrap_or(usize::MAX);
    let all = if let Some(overridden) = upstream.override_live_channels.lock().unwrap().clone() {
        overridden
    } else {
        let mut base = vec![
            json!({
                "Id": "c1000000000000000000000000000001",
                "Name": "NL| Harbour Sport 1 SD Backup",
                "Type": "TvChannel",
                "Genres": ["NL| SPORT HD/4K"],
                "ChannelNumber": "1"
            }),
            json!({
                "Id": "c1000000000000000000000000000002",
                "Name": "NL| Harbour Sport 1 4K [50FPS]",
                "Type": "TvChannel",
                "Genres": ["NL| SPORT HD/4K"],
                "ChannelNumber": "2",
                "ImageTags": { "Primary": "logo-relay" }
            }),
            json!({
                "Id": "c1000000000000000000000000000003",
                "Name": "NL| Beacon 1 FHD",
                "Type": "TvChannel",
                "Genres": ["NL| ALGEMEEN"],
                "ChannelNumber": "3",
                "ImageTags": { "Primary": "logo-ssrf" }
            }),
            json!({
                "Id": "c1000000000000000000000000000004",
                "Name": "NL| Beacon 1 HD",
                "Type": "TvChannel",
                "Genres": ["NL| ALGEMEEN"],
                "ChannelNumber": "4"
            }),
            json!({
                "Id": "c1000000000000000000000000000005",
                "Name": "UK: Lantern News HD",
                "Type": "TvChannel",
                "Genres": ["UK| NEWS"],
                "ChannelNumber": "5",
                "ImageTags": { "Primary": "logo-unlisted" }
            }),
        ];
        base.extend(upstream.extra_live_channels.lock().unwrap().iter().cloned());
        base
    };
    let total = all.len();
    let page: Vec<Value> = all.into_iter().skip(start).take(limit).collect();
    json!({ "Items": page, "TotalRecordCount": total })
}

fn live_programs_answer(upstream: &Upstream, query: &HashMap<String, String>) -> Value {
    let wanted: HashSet<&str> = query
        .get("ChannelIds")
        .map(|list| list.split(',').collect())
        .unwrap_or_default();
    let custom = upstream.live_programs_override.lock().unwrap().clone();
    let min_end = query
        .get("MinEndDate")
        .and_then(|text| text.parse::<jiff::Timestamp>().ok())
        .map(jiff::Timestamp::as_millisecond);
    let max_start = query
        .get("MaxStartDate")
        .and_then(|text| text.parse::<jiff::Timestamp>().ok())
        .map(jiff::Timestamp::as_millisecond);
    let filter_window = custom.is_some();
    let all = custom.unwrap_or_else(|| {
        vec![
            json!({
                "Id": "p1",
                "ChannelId": "c1000000000000000000000000000001",
                "Name": "Harbour Match Live",
                "Overview": "Match of the evening.",
                "StartDate": iso_at(-20),
                "EndDate": iso_at(40)
            }),
            json!({
                "Id": "p2",
                "ChannelId": "c1000000000000000000000000000001",
                "Name": "Nabeschouwing",
                "StartDate": iso_at(40),
                "EndDate": iso_at(100)
            }),
            json!({
                "Id": "p3",
                "ChannelId": "c1000000000000000000000000000004",
                "Name": "Avond Journaal",
                "Overview": "Evening news bulletin.",
                "StartDate": iso_at(-15),
                "EndDate": iso_at(15)
            }),
            json!({
                "Id": "p4",
                "ChannelId": "c1000000000000000000000000000004",
                "Name": "Avondsport",
                "StartDate": iso_at(15),
                "EndDate": iso_at(75)
            }),
        ]
    });
    let items: Vec<Value> = all
        .into_iter()
        .filter(|item| {
            let channel_ok = wanted.is_empty()
                || item["ChannelId"]
                    .as_str()
                    .is_some_and(|id| wanted.contains(id));
            if !channel_ok || !filter_window {
                return channel_ok;
            }
            let start = item["StartDate"]
                .as_str()
                .and_then(|text| text.parse::<jiff::Timestamp>().ok())
                .map(jiff::Timestamp::as_millisecond);
            let end = item["EndDate"]
                .as_str()
                .and_then(|text| text.parse::<jiff::Timestamp>().ok())
                .map(jiff::Timestamp::as_millisecond);
            let end_ok = min_end.is_none_or(|min| end.is_some_and(|at| at >= min));
            let start_ok = max_start.is_none_or(|max| start.is_some_and(|at| at <= max));
            end_ok && start_ok
        })
        .collect();
    json!({ "Items": items })
}

fn live_playback_info(item_id: &str) -> Option<Value> {
    let url = match item_id {
        "c1000000000000000000000000000001" => "https://live.example/harbour1-sd.m3u8",
        "c1000000000000000000000000000002" => "https://live.example/harbour1-4k.m3u8",
        "c1000000000000000000000000000003" => "http://192.168.1.50/beacon1.m3u8",
        "c1000000000000000000000000000004" => "https://live.example/beacon1-hd.m3u8",
        "c1000000000000000000000000000005" => "https://live.example/lantern.m3u8",
        _ => return None,
    };
    Some(json!({
        "MediaSources": [{
            "Id": item_id,
            "Type": "Default",
            "Path": url,
            "IsInfiniteStream": true,
            "MediaStreams": []
        }],
        "PlaySessionId": "ps-live"
    }))
}

fn aio_answer(
    upstream: &Upstream,
    path: &str,
    query: &HashMap<String, String>,
    user: &str,
) -> Option<Value> {
    let list = |items: Vec<Value>| Some(json!({ "Items": items }));
    let movies = |from: u64, count: u64| (from..from + count).map(movie_item);
    let series = |from: u64, count: u64| (from..from + count).map(series_item);
    match path {
        "/Users" if user.starts_with("home") => {
            if let Some(custom) = upstream.custom_home_users.lock().unwrap().clone() {
                return Some(json!(custom));
            }
            let hidden = upstream.hidden_profiles.lock().unwrap();
            let mut list = vec![
                json!({ "Id": "home-owner", "Name": "Ann", "aiostreams": { "profile": "" } }),
                json!({ "Id": "home-kids", "Name": "Kids", "aiostreams": { "profile": "kids" } }),
                json!({ "Id": "home-locked", "Name": "Secret", "EnableAutoLogin": false, "aiostreams": { "profile": "locked" } }),
            ];
            list.retain(|entry| entry["Id"].as_str().is_none_or(|id| !hidden.contains(id)));
            Some(json!(list))
        }
        "/Users" => {
            Some(json!([{ "Id": "solo-owner", "Name": "Bob", "aiostreams": { "profile": "" } }]))
        }
        "/UserItems/Resume" => {
            let cleared = upstream.cleared_resume.lock().unwrap().clone();
            let unplayed = upstream
                .dynamic_unplayed
                .lock()
                .unwrap()
                .get(user)
                .cloned()
                .unwrap_or_default();
            let played_ids: HashSet<String> = upstream
                .dynamic_played
                .lock()
                .unwrap()
                .get(user)
                .map(|map| map.keys().cloned().collect())
                .unwrap_or_default();
            let mut items: Vec<Value> = Vec::new();
            if user == "home-owner" {
                let mut item = movie_item(4);
                let id = item["Id"].as_str().unwrap().to_owned();
                if !cleared.contains(&(user.to_owned(), id.clone()))
                    && !unplayed.contains(&id)
                    && !played_ids.contains(&id)
                {
                    item["UserData"] = json!({
                        "PlayedPercentage": 40.0,
                        "PlaybackPositionTicks": 24_000_000_000_i64,
                        "LastPlayedDate": iso_at(-4320),
                    });
                    items.push(item);
                }
            }
            if let Some(extra) = upstream.extra_resume.lock().unwrap().get(user) {
                for item in extra {
                    let id = item["Id"].as_str().unwrap_or("");
                    if !cleared.contains(&(user.to_owned(), id.to_owned()))
                        && !unplayed.contains(id)
                        && !played_ids.contains(id)
                    {
                        items.push(item.clone());
                    }
                }
            }
            if let Some(dyn_res) = upstream.dynamic_resume.lock().unwrap().get(user) {
                for (id, item) in dyn_res {
                    if !cleared.contains(&(user.to_owned(), id.clone())) && !played_ids.contains(id)
                    {
                        items.retain(|existing| existing["Id"].as_str() != Some(id.as_str()));
                        items.push(item.clone());
                    }
                }
            }
            list(items)
        }
        "/Shows/NextUp" => list(Vec::new()),
        // An owner may read everyone's, so the answer follows the question and not the session.
        "/AIOStreams/History" => {
            Some(json!({ "items": history(upstream, query.get("userId")?), "cursor": null }))
        }
        "/UserViews" => list(vec![
            json!({ "Id": "c".repeat(32), "Type": "CollectionFolder", "CollectionType": "movies", "Path": "/x/tmdb.top" }),
            json!({ "Id": "d".repeat(32), "Type": "CollectionFolder", "CollectionType": "tvshows", "Path": "/x/tmdb.trending" }),
            json!({ "Id": "e".repeat(32), "Type": "CollectionFolder", "CollectionType": "movies", "Path": "/x/aisearch.1" }),
        ]),
        "/Items" if query.contains_key("Filters") => {
            let ids = upstream
                .favorites
                .lock()
                .unwrap()
                .entry(user.to_owned())
                .or_insert_with(|| default_favorites(user))
                .clone();
            list(ids.iter().filter_map(|id| item_from_packed(id)).collect())
        }
        // The popular lists hold watched titles too, as they do in real life.
        "/Items" if query.get("ParentId").is_some_and(|id| id.starts_with('c')) => {
            let mut items: Vec<Value> = upstream
                .extra_popular_movies
                .lock()
                .unwrap()
                .iter()
                .map(|number| movie_item(*number))
                .collect();
            items.extend(movies(1, 40));
            list(items)
        }
        "/Items" if query.get("ParentId").is_some_and(|id| id.starts_with('d')) => {
            list(series(1000, 40).collect())
        }
        "/Items" if query.contains_key("Ids") => {
            if !user.starts_with("home") {
                return list(Vec::new());
            }
            let wanted: HashSet<&str> = query
                .get("Ids")
                .map(|ids| ids.split(',').collect())
                .unwrap_or_default();
            let items: Vec<Value> = upstream
                .extra_home_history
                .lock()
                .unwrap()
                .iter()
                .filter(|item| item["Id"].as_str().is_some_and(|id| wanted.contains(id)))
                .cloned()
                .collect();
            list(items)
        }
        "/LiveTv/Info" => {
            let is_enabled = (user.starts_with("home")
                && !upstream.live_tv_disabled_home.load(Ordering::SeqCst))
                || (user.starts_with("solo")
                    && upstream.live_tv_enabled_solo.load(Ordering::SeqCst));
            Some(json!({ "IsEnabled": is_enabled }))
        }
        "/LiveTv/Channels" => Some(live_channels_answer(upstream, user, query)),
        "/LiveTv/Programs" => Some(live_programs_answer(upstream, query)),
        _ if path.starts_with("/Items/") && path.ends_with("/Similar") => {
            let id = u64::from_str_radix(path.get(13..25)?, 16).ok()?;
            if id == 62 {
                let start = if user.starts_with("home") { 70 } else { 80 };
                return list(movies(start, 8).collect());
            }
            let start = id * 7 % 100;
            list(
                movies(start.max(1), 14)
                    .chain(series(1000 + start % 40, 6))
                    .collect(),
            )
        }
        _ => None,
    }
}

fn make_vtt_body(line: &str, count: usize, last_sec: u64) -> String {
    let mut out = String::from("WEBVTT\n\n");
    let step = (last_sec / count.max(1) as u64).max(1);
    for idx in 0..count {
        let start = if idx + 1 == count {
            last_sec.saturating_sub(2)
        } else {
            (idx as u64) * step
        };
        let end = if idx + 1 == count {
            last_sec
        } else {
            start + 2
        };
        let fmt = |sec: u64| {
            format!(
                "{:02}:{:02}:{:02}.000",
                sec / 3600,
                (sec % 3600) / 60,
                sec % 60
            )
        };
        std::fmt::Write::write_fmt(
            &mut out,
            format_args!("{} --> {}\n{line}\n\n", fmt(start), fmt(end)),
        )
        .unwrap();
    }
    out
}

fn playback_info_answer(item_id: &str, body: &Value, user: &str, token_suffix: &str) -> Value {
    let skip_subs = body.get("SkipSubtitles").and_then(Value::as_bool) == Some(true);
    let sub_url = |msid: &str, index: u32| {
        format!(
            "/Videos/{item_id}/{msid}/Subtitles/{index}/0/Stream.vtt?ApiKey={UPSTREAM_TOKEN}.{user}&PlaySessionId=ps-1"
        )
    };
    // movie-23: stream URL credential leak checks (case-insensitive apikey=, account name, encoded token).
    if item_id == format!("a11201{:012x}ffffffff000000", 23_u64) {
        let encoded_token =
            couch::fetch::encoded(&format!("{UPSTREAM_TOKEN}{token_suffix}.{user}"))
                .to_ascii_lowercase();
        let sources = vec![
            json!({
                "Id": "a6000000000000000000000000000231", "Type": "Default", "Container": "mkv",
                "Path": "https://cdn.example/bad-apikey.mkv?apikey=leaked",
                "MediaStreams": [],
                "aiostreams": { "id": "a6000000000000000000000000000231", "cached": true, "resolution": "2160p", "type": "debrid" }
            }),
            json!({
                "Id": "a6000000000000000000000000000232", "Type": "Default", "Container": "mkv",
                "Path": "https://cdn.example/UUID-HOME/bad-account.mkv",
                "MediaStreams": [],
                "aiostreams": { "id": "a6000000000000000000000000000232", "cached": true, "resolution": "2160p", "type": "debrid" }
            }),
            json!({
                "Id": "a6000000000000000000000000000233", "Type": "Default", "Container": "mkv",
                "Path": format!("https://cdn.example/{}/bad-user.mkv", user.to_ascii_uppercase()),
                "MediaStreams": [],
                "aiostreams": { "id": "a6000000000000000000000000000233", "cached": true, "resolution": "2160p", "type": "debrid" }
            }),
            json!({
                "Id": "a6000000000000000000000000000234", "Type": "Default", "Container": "mkv",
                "Path": format!("https://cdn.example/bad-token.mkv?t={encoded_token}"),
                "MediaStreams": [],
                "aiostreams": { "id": "a6000000000000000000000000000234", "cached": true, "resolution": "2160p", "type": "debrid" }
            }),
            json!({
                "Id": "a6000000000000000000000000000235", "Type": "Default", "Container": "mkv",
                "Path": "https://cdn.example/safe-23.mkv",
                "Bitrate": 10_000_000, "RunTimeTicks": 60_000_000_000_i64,
                "MediaStreams": [
                    { "Type": "Video", "Index": 0, "Codec": "h264", "Width": 1920, "Height": 1080 },
                    { "Type": "Audio", "Index": 1, "Codec": "aac", "Language": "eng", "IsDefault": true }
                ],
                "aiostreams": { "id": "a6000000000000000000000000000235", "cached": true, "resolution": "1080p", "type": "debrid" }
            }),
        ];
        return json!({ "MediaSources": sources, "PlaySessionId": "ps-23" });
    }
    // movie-22: nothing found upstream (`no_streams`).
    if item_id == format!("a11201{:012x}ffffffff000000", 22_u64) {
        return json!({ "MediaSources": [], "PlaySessionId": "ps-empty" });
    }
    // movie-21: only 4K HDR TrueHD (`not_playable` on a 1080p SDR AAC browser, playable on TV).
    if item_id == format!("a11201{:012x}ffffffff000000", 21_u64) {
        let msid = "a6000000000000000000000000000021";
        return json!({
            "MediaSources": [{
                "Id": item_id, "Type": "Default", "Container": "mkv",
                "Path": "https://cdn.example/only-4k-truehd.mkv",
                "Bitrate": 50_000_000, "RunTimeTicks": 60_000_000_000_i64,
                "MediaStreams": [
                    { "Type": "Video", "Index": 0, "Codec": "hevc", "Width": 3840, "Height": 2160, "VideoRange": "HDR", "VideoRangeType": "HDR10" },
                    { "Type": "Audio", "Index": 1, "Codec": "truehd", "Language": "eng", "Channels": 8, "IsDefault": true }
                ],
                "aiostreams": {
                    "id": msid, "release": "rel-only-4k", "addon": "Lantern",
                    "cached": true, "resolution": "2160p", "quality": "BluRay REMUX",
                    "encode": "HEVC", "mediaInfoQuality": "probe",
                    "visualTags": ["HDR10"], "languages": ["English"], "type": "debrid"
                }
            }],
            "PlaySessionId": "ps-21"
        });
    }
    // movie-20: mixed codecs + unknown codec (`Codec: null`) + mixed audio tracks + inside subtitle kinds.
    if item_id == format!("a11201{:012x}ffffffff000000", 20_u64) {
        let msid_4k = "a6000000000000000000000000000201";
        let msid_dts = "a6000000000000000000000000000202";
        let msid_unknown = "a6000000000000000000000000000203";
        let msid_mixed = "a6000000000000000000000000000204";
        let mut mixed_streams = vec![
            json!({ "Type": "Video", "Index": 0, "Codec": "h264", "Width": 1920, "Height": 1080, "VideoRange": "SDR", "VideoRangeType": "SDR" }),
            json!({ "Type": "Audio", "Index": 1, "Codec": "dts", "Language": "eng", "Channels": 6, "IsDefault": true }),
            json!({ "Type": "Audio", "Index": 2, "Codec": "aac", "Language": "dut", "Channels": 2, "IsDefault": false }),
            json!({ "Type": "Audio", "Index": 3, "Codec": "aac", "Language": "eng", "Channels": 2, "IsDefault": false }),
            json!({ "Type": "Subtitle", "Index": 4, "Codec": "subrip", "Language": "nld", "IsExternal": false, "IsTextSubtitleStream": true }),
            json!({ "Type": "Subtitle", "Index": 5, "Codec": "hdmv_pgs_subtitle", "Language": "eng", "IsExternal": false, "IsTextSubtitleStream": false }),
            json!({ "Type": "Subtitle", "Index": 6, "Codec": "ass", "Language": "eng", "IsExternal": false, "IsTextSubtitleStream": true }),
        ];
        if !skip_subs {
            mixed_streams.push(json!({ "Type": "Subtitle", "Index": 7, "Language": "fra", "IsExternal": true, "DeliveryUrl": sub_url(msid_mixed, 1005) }));
            mixed_streams.push(json!({ "Type": "Subtitle", "Index": 8, "Language": "eng", "IsExternal": true, "DeliveryUrl": sub_url(msid_mixed, 1002) }));
        }
        let sources = vec![
            json!({
                "Id": item_id, "Type": "Default", "Container": "mkv",
                "Path": "https://cdn.example/m20-4k.mkv",
                "Bitrate": 45_000_000, "RunTimeTicks": 60_000_000_000_i64,
                "MediaStreams": [
                    { "Type": "Video", "Index": 0, "Codec": "hevc", "Width": 3840, "Height": 2160, "VideoRange": "HDR", "VideoRangeType": "HDR10" },
                    { "Type": "Audio", "Index": 1, "Codec": "truehd", "Language": "eng", "Channels": 8, "IsDefault": true }
                ],
                "aiostreams": {
                    "id": msid_4k, "release": "rel-m20-4k", "addon": "Lantern",
                    "cached": true, "resolution": "2160p", "quality": "BluRay REMUX",
                    "encode": "HEVC", "mediaInfoQuality": "probe",
                    "visualTags": ["HDR10"], "languages": ["English"], "type": "debrid"
                }
            }),
            json!({
                "Id": msid_dts, "Type": "Default", "Container": "mkv",
                "Path": "https://cdn.example/m20-dts.mkv",
                "Bitrate": 25_000_000, "RunTimeTicks": 60_000_000_000_i64,
                "MediaStreams": [
                    { "Type": "Video", "Index": 0, "Codec": "h264", "Width": 1920, "Height": 1080, "VideoRange": "SDR", "VideoRangeType": "SDR" },
                    { "Type": "Audio", "Index": 1, "Codec": "dts", "Language": "eng", "Channels": 6, "IsDefault": true }
                ],
                "aiostreams": {
                    "id": msid_dts, "release": "rel-m20-dts", "addon": "Lantern",
                    "cached": true, "resolution": "1080p", "quality": "BluRay",
                    "encode": "AVC", "mediaInfoQuality": "probe",
                    "visualTags": ["SDR"], "languages": ["English"], "type": "debrid"
                }
            }),
            // Higher quality tier (BluRay REMUX) and bitrate, but Codec is null (unread file!).
            json!({
                "Id": msid_unknown, "Type": "Default", "Container": "mkv",
                "Path": "https://cdn.example/m20-unknown.mkv",
                "Bitrate": 32_000_000, "RunTimeTicks": 60_000_000_000_i64,
                "MediaStreams": [
                    { "Type": "Video", "Index": 0, "Codec": null, "Width": 1920, "Height": 1080, "VideoRange": "SDR", "VideoRangeType": "SDR" },
                    { "Type": "Audio", "Index": 1, "Codec": null, "Language": "eng", "IsDefault": true }
                ],
                "aiostreams": {
                    "id": msid_unknown, "release": "rel-m20-unknown", "addon": "Beacon",
                    "cached": true, "resolution": "1080p", "quality": "BluRay REMUX",
                    "visualTags": ["SDR"], "languages": ["English"], "type": "debrid"
                }
            }),
            json!({
                "Id": msid_mixed, "Type": "Default", "Container": "mkv",
                "Path": "https://cdn.example/m20-mixed.mkv",
                "Bitrate": 10_000_000, "RunTimeTicks": 60_000_000_000_i64,
                "MediaStreams": mixed_streams,
                "aiostreams": {
                    "id": msid_mixed, "release": "rel-m20-mixed", "addon": "Harbour",
                    "cached": true, "resolution": "1080p", "quality": "WEB-DL",
                    "encode": "AVC", "mediaInfoQuality": "probe",
                    "visualTags": ["SDR"], "languages": ["Dutch", "English"], "type": "debrid"
                }
            }),
        ];
        let requested_msid = body.get("MediaSourceId").and_then(Value::as_str);
        let filtered: Vec<Value> = match requested_msid {
            Some(wanted) => sources
                .into_iter()
                .filter(|src| src["aiostreams"]["id"] == wanted || src["Id"] == wanted)
                .collect(),
            None => sources,
        };
        return json!({ "MediaSources": filtered, "PlaySessionId": "ps-20" });
    }

    let msid1 = "a6000000000000000000000000000001";
    let msid2 = "a6000000000000000000000000000002";
    let msid3 = "a6000000000000000000000000000003";
    let msid_internal = "a6000000000000000000000000000004";
    let msid_leaked = "a6000000000000000000000000000005";
    let mut streams_1 = vec![
        json!({ "Type": "Video", "Index": 0, "Codec": "hevc", "Width": 3840, "Height": 2160, "VideoRange": "HDR", "VideoRangeType": "DOVIWithHDR10" }),
        json!({ "Type": "Audio", "Index": 1, "Codec": "truehd", "Language": "eng", "Channels": 6, "IsDefault": true }),
        json!({ "Type": "Subtitle", "Index": 2, "Codec": "subrip", "Language": "nld", "IsExternal": false, "IsForced": false, "IsHearingImpaired": false, "IsTextSubtitleStream": true }),
        json!({ "Type": "Subtitle", "Index": 3, "Language": "nld", "IsExternal": true, "DeliveryUrl": sub_url(msid1, 1000) }),
    ];
    if !skip_subs {
        streams_1.push(json!({ "Type": "Subtitle", "Index": 4, "Language": "nld", "IsExternal": true, "DeliveryUrl": sub_url(msid1, 1001) }));
        streams_1.push(json!({ "Type": "Subtitle", "Index": 5, "Language": "eng", "IsExternal": true, "IsHearingImpaired": true, "DeliveryUrl": sub_url(msid1, 1002) }));
        streams_1.push(json!({ "Type": "Subtitle", "Index": 6, "Language": "eng", "IsExternal": true, "DeliveryUrl": sub_url(msid1, 1003) }));
        streams_1.push(json!({ "Type": "Subtitle", "Index": 7, "Language": "eng", "IsExternal": true, "DeliveryUrl": sub_url(msid1, 1004) }));
        streams_1.push(json!({ "Type": "Subtitle", "Index": 8, "Language": "fra", "IsExternal": true, "DeliveryUrl": sub_url(msid1, 1005) }));
    }
    let streams_3 = vec![
        json!({ "Type": "Video", "Index": 0, "Codec": "h264", "Width": 1920, "Height": 1080, "VideoRange": "SDR", "VideoRangeType": "SDR" }),
        json!({ "Type": "Audio", "Index": 1, "Codec": "aac", "Language": "dut", "Channels": 6, "IsDefault": false }),
        json!({ "Type": "Audio", "Index": 2, "Codec": "aac", "Language": "eng", "Channels": 6, "IsDefault": true }),
        json!({ "Type": "Subtitle", "Index": 3, "Codec": "subrip", "Language": "dut", "IsExternal": false, "IsTextSubtitleStream": true }),
    ];
    let sources = vec![
        json!({
            "Id": item_id, "Type": "Default", "Container": "mkv", "Path": "https://cdn.example/4k-hdr.mkv",
            "Bitrate": 45_000_000, "RunTimeTicks": 60_000_000_000_i64, "HasSegments": true, "MediaStreams": streams_1,
            "aiostreams": {
                "id": msid1, "release": "rel-4k-hdr-secret-hash", "addon": "Lantern",
                "cached": true, "resolution": "2160p", "quality": "BluRay REMUX",
                "encode": "HEVC", "mediaInfoQuality": "probe",
                "visualTags": ["DV", "HDR10"], "languages": ["English"],
                "filename": "Example.2020.2160p.BluRay.REMUX.SECRETNAME.mkv", "type": "debrid"
            }
        }),
        json!({
            "Id": msid2, "Type": "Default", "Container": "mkv", "Path": "https://cdn.example/4k-uncached.mkv",
            "Bitrate": 30_000_000, "RunTimeTicks": 60_000_000_000_i64, "MediaStreams": [
                { "Type": "Video", "Index": 0, "Width": 3840, "Height": 2160, "VideoRange": "HDR" },
                { "Type": "Audio", "Index": 1, "Language": "eng", "Channels": 6, "IsDefault": true }
            ],
            "aiostreams": {
                "id": msid2, "release": "rel-4k-slow", "addon": "Beacon",
                "cached": false, "resolution": "2160p", "quality": "WEB-DL",
                "visualTags": ["HDR10"], "languages": ["English"],
                "filename": "Example.2020.2160p.NF.WEB-DL.mkv", "type": "debrid"
            }
        }),
        json!({
            "Id": msid3, "Type": "Default", "Container": "mkv", "Path": "https://cdn.example/fhd-netflix.mkv",
            "Bitrate": 12_000_000, "RunTimeTicks": 60_000_000_000_i64, "MediaStreams": streams_3,
            "aiostreams": {
                "id": msid3, "release": "rel-fhd-nf", "addon": "Harbour",
                "cached": true, "resolution": "1080p", "quality": "WEB-DL",
                "encode": "AVC", "mediaInfoQuality": "probe",
                "visualTags": ["SDR"], "languages": ["Dutch", "English"],
                "filename": "Example.2020.1080p.NF.WEB-DL.mkv", "type": "debrid"
            }
        }),
        json!({
            "Id": msid_internal, "Type": "Default", "Path": "http://127.0.0.1:9999/internal.mkv",
            "MediaStreams": [],
            "aiostreams": { "id": msid_internal, "cached": true, "resolution": "2160p", "type": "debrid" }
        }),
        json!({
            "Id": msid_leaked, "Type": "Default",
            "Path": format!("https://cdn.example/bad.mkv?ApiKey={UPSTREAM_TOKEN}.{user}"),
            "MediaStreams": [],
            "aiostreams": { "id": msid_leaked, "cached": true, "resolution": "2160p", "type": "debrid" }
        }),
        json!({
            "Id": "a6000000000000000000000000000009", "Type": "Placeholder",
            "Path": "https://cdn.example/notice.mp4", "MediaStreams": [],
            "aiostreams": { "id": "a6000000000000000000000000000009", "type": "statistic" }
        }),
    ];
    let requested_msid = body.get("MediaSourceId").and_then(Value::as_str);
    let filtered: Vec<Value> = match requested_msid {
        Some(wanted) => sources
            .into_iter()
            .filter(|src| src["aiostreams"]["id"] == wanted || src["Id"] == wanted)
            .collect(),
        None => sources,
    };
    json!({ "MediaSources": filtered, "PlaySessionId": "ps-1" })
}

/// Something that starts like an MP4 and has exactly this many bytes.
pub(crate) fn notice_video(size: usize) -> Vec<u8> {
    let mut bytes = b"\0\0\0\x20ftypisom".to_vec();
    bytes.resize(size, 0);
    bytes
}

pub(crate) const DOWNLOADING_NOTICE_BYTES: usize = 29_947;

async fn aio(State(upstream): State<Arc<Upstream>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    if parts.uri.path() == "/static/downloading.mp4" {
        return notice_video(DOWNLOADING_NOTICE_BYTES).into_response();
    }
    if parts.uri.path() == "/ssrf-trap" {
        upstream.ssrf_hits.fetch_add(1, Ordering::SeqCst);
        return StatusCode::OK.into_response();
    }
    if let Some(media_path) = parts.uri.path().strip_prefix("/media") {
        let range = parts
            .headers
            .get("range")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("whole");
        upstream
            .media_range_requests
            .lock()
            .unwrap()
            .push(format!("{media_path} {range}"));
        let delay = upstream
            .media_delay_ms
            .lock()
            .unwrap()
            .get(media_path)
            .copied()
            .unwrap_or(0);
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        if let Some(target) = upstream
            .media_redirects
            .lock()
            .unwrap()
            .get(media_path)
            .cloned()
        {
            return (StatusCode::FOUND, [(header::LOCATION, target)]).into_response();
        }
        let Some(file) = upstream
            .media_files
            .lock()
            .unwrap()
            .get(media_path)
            .cloned()
        else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let total = file.len() as u64;
        let range_hdr = parts
            .headers
            .get(header::RANGE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        let Some((start, end_req)) = range_hdr
            .strip_prefix("bytes=")
            .and_then(|rest| rest.split_once('-'))
            .and_then(|(low, high)| Some((low.parse::<u64>().ok()?, high.parse::<u64>().ok()?)))
        else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        if start >= total {
            return (
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, format!("bytes */{total}"))],
            )
                .into_response();
        }
        let end = end_req.min(total - 1);
        let start_idx = usize::try_from(start).unwrap();
        let end_idx = usize::try_from(end).unwrap();
        let slice = file[start_idx..=end_idx].to_vec();
        upstream
            .media_bytes_sent
            .fetch_add(slice.len() as u64, Ordering::Relaxed);
        return (
            StatusCode::PARTIAL_CONTENT,
            [(
                header::CONTENT_RANGE,
                format!("bytes {start}-{end}/{total}"),
            )],
            slice,
        )
            .into_response();
    }
    if parts.uri.path() == "/api/v1/status" {
        return axum::Json(json!({
            "success": true,
            "data": { "settings": { "baseUrl": "https://aio.example" } }
        }))
        .into_response();
    }
    if parts.uri.path() == "/api/v1/user" {
        upstream.user_api_hits.fetch_add(1, Ordering::SeqCst);
        let auth = parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        // Expects Basic auth with uuid-home:pretend-password-7 or uuid-solo:pretend-password-7.
        let valid_home = "Basic dXVpZC1ob21lOnByZXRlbmQtcGFzc3dvcmQtNw==";
        let valid_solo = "Basic dXVpZC1zb2xvOnByZXRlbmQtcGFzc3dvcmQtNw==";
        if auth != valid_home && auth != valid_solo {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        if upstream.is_user_api_down.load(Ordering::SeqCst) {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        // As AIOStreams does: the own account has an empty id, and `hidden` is only there when it is true.
        let people = if auth == valid_home {
            let hidden = upstream.hidden_people.lock().unwrap();
            [("", "Ann"), ("kids", "Kids"), ("locked", "Secret")]
                .map(|(id, name)| {
                    let mut person = json!({ "id": id, "name": name });
                    if hidden.contains(id) {
                        person["hidden"] = json!(true);
                    }
                    person
                })
                .to_vec()
        } else {
            vec![json!({ "id": "", "name": "Bob", "hidden": true })]
        };
        return axum::Json(json!({
            "success": true,
            "data": {
                "userData": {
                    "profiles": people
                }
            }
        }))
        .into_response();
    }
    if parts.uri.path().starts_with("/api/v1/") {
        let req_path = parts.uri.path().to_owned();
        upstream
            .stream_probes
            .lock()
            .unwrap()
            .push((parts.method.as_str().to_owned(), req_path.clone()));
        if parts.method == axum::http::Method::HEAD {
            return StatusCode::METHOD_NOT_ALLOWED.into_response();
        }
        let next_mock = {
            let mut map = upstream.stream_probe_replies.lock().unwrap();
            match map.get_mut(&req_path) {
                Some(ProbeMock::Sequence(queue)) => {
                    if queue.len() > 1 {
                        queue.pop_front()
                    } else {
                        queue.front().cloned()
                    }
                }
                other => other.cloned(),
            }
        };
        return match next_mock {
            Some(ProbeMock::Redirect(loc)) => {
                (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, loc)]).into_response()
            }
            Some(ProbeMock::Ok200) => (StatusCode::OK, "fake-video-stream").into_response(),
            Some(ProbeMock::SlowMs(delay_ms, loc)) => {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, loc)]).into_response()
            }
            Some(ProbeMock::Sequence(_)) | None => StatusCode::NOT_FOUND.into_response(),
        };
    }
    let body: Bytes = axum::body::to_bytes(body, 100_000).await.unwrap();
    let path = parts
        .uri
        .path()
        .strip_prefix("/jellyfin")
        .unwrap()
        .to_owned();
    upstream.aio_asked.lock().unwrap().push(format!(
        "{} {path}?{}",
        parts.method,
        parts.uri.query().unwrap_or("")
    ));
    let user_agent = parts
        .headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    upstream
        .aio_user_agents
        .lock()
        .unwrap()
        .push(format!("{path} {user_agent}"));
    match upstream.aio_mode.load(Ordering::SeqCst) {
        DOWN => return StatusCode::BAD_GATEWAY.into_response(),
        SLOW => tokio::time::sleep(Duration::from_secs(4)).await,
        NONSENSE => return "<html>oops".into_response(),
        _ => {}
    }
    let mode = upstream.aio_mode.load(Ordering::SeqCst);
    if path == "/Users/AuthenticateByName" {
        if mode == LIMITED {
            return (StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, "90")]).into_response();
        }
        if mode == EXPIRED {
            upstream.aio_mode.store(FINE, Ordering::SeqCst);
        }
        let asked: Value = serde_json::from_slice(&body).unwrap();
        if asked["Pw"] != PASSWORD {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let user = asked["Username"]
            .as_str()
            .unwrap()
            .replace("uuid-home/", "home-")
            .replace("uuid-home", "home-owner");
        let user = user.replace("uuid-solo", "solo-owner");
        let suffix = upstream.token_suffix.lock().unwrap().clone();
        return axum::Json(json!({ "AccessToken": format!("{UPSTREAM_TOKEN}{suffix}.{user}") }))
            .into_response();
    }
    if mode == EXPIRED {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let sent = parts
        .headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let suffix = upstream.token_suffix.lock().unwrap().clone();
    let expected_prefix = format!(
        "{}.",
        couch::fetch::encoded(&format!("{UPSTREAM_TOKEN}{suffix}"))
    );
    let Some((_, user)) = sent.trim_end_matches('"').split_once(&expected_prefix) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if parts.method == axum::http::Method::POST
        && let Some(item_id) = path
            .strip_prefix("/Items/")
            .and_then(|rest| rest.strip_suffix("/PlaybackInfo"))
    {
        if mode == LIMITED {
            return (StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, "90")]).into_response();
        }
        let item_id = by_tmdb_number(item_id);
        let item_id = item_id.as_str();
        if upstream.dead_live_items.lock().unwrap().contains(item_id) {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        if let Some(custom_live) = upstream
            .custom_live_playback
            .lock()
            .unwrap()
            .get(item_id)
            .cloned()
        {
            return axum::Json(custom_live).into_response();
        }
        if let Some(live) = live_playback_info(item_id) {
            return axum::Json(live).into_response();
        }
        let parsed: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
        if parsed.get("MediaSourceId").is_none() {
            upstream
                .playback_started
                .lock()
                .unwrap()
                .push(item_id.to_owned());
            upstream
                .playback_requests
                .lock()
                .unwrap()
                .push((item_id.to_owned(), parsed.clone()));
            let gate = upstream.playback_gates.lock().unwrap().pop_front();
            if let Some(notify) = gate {
                notify.notified().await;
            }
        }
        let delay = upstream.play_delay_ms.load(Ordering::SeqCst);
        if delay > 0 && parsed.get("MediaSourceId").is_none() {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        let still_busy = parsed.get("MediaSourceId").is_none().then(|| {
            let mut cloud = upstream.slow_cloud.lock().unwrap();
            cloud.as_mut().and_then(|cloud| cloud.ask(item_id))
        });
        let too_early = still_busy.flatten().or_else(|| {
            let mut empties = upstream.empty_lists_first.lock().unwrap();
            match empties.front().copied() {
                Some(took) if parsed.get("MediaSourceId").is_none() => {
                    empties.pop_front();
                    Some(took)
                }
                _ => None,
            }
        });
        if let Some(took) = too_early {
            tokio::time::sleep(Duration::from_millis(took)).await;
            return axum::Json(
                json!({ "MediaSources": [], "PlaySessionId": "", "ErrorCode": "NoCompatibleStream" }),
            )
            .into_response();
        }
        let custom_entry = if let Some(hex_num) = item_id
            .strip_prefix("a11201")
            .and_then(|rest| rest.strip_suffix("ffffffff000000"))
            && let Ok(movie_num) = u64::from_str_radix(hex_num, 16)
        {
            upstream
                .custom_playback
                .lock()
                .unwrap()
                .get(&movie_num)
                .cloned()
                .map(|val| (format!("ps-{movie_num}"), val))
        } else if let Some((series_num, season, episode)) = parse_packed_episode(item_id) {
            upstream
                .custom_episode_playback
                .lock()
                .unwrap()
                .get(&(series_num, season, episode))
                .cloned()
                .map(|val| (format!("ps-{series_num}-s{season}e{episode}"), val))
        } else {
            None
        };
        if let Some((play_session_id, custom)) = custom_entry {
            let requested_msid = parsed.get("MediaSourceId").and_then(Value::as_str);
            let skip_subs = parsed
                .get("SkipSubtitles")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let sources = custom.as_array().cloned().unwrap_or_default();
            let enrich_override = requested_msid
                .and_then(|wanted| upstream.custom_enrich.lock().unwrap().get(wanted).cloned());
            let filtered: Vec<Value> = if let Some(enriched) = enrich_override {
                vec![enriched]
            } else {
                sources
                    .into_iter()
                    .filter(|src| {
                        requested_msid.is_none_or(|wanted| {
                            src["aiostreams"]["id"] == wanted || src["Id"] == wanted
                        })
                    })
                    .map(|mut src| {
                        if skip_subs
                            && let Some(streams) =
                                src.get_mut("MediaStreams").and_then(Value::as_array_mut)
                        {
                            streams.retain(|stream| {
                                !(stream["IsExternal"] == true
                                    && stream
                                        .get("Title")
                                        .and_then(Value::as_str)
                                        .is_some_and(|title| title.contains("addon")))
                            });
                        }
                        src
                    })
                    .collect()
            };
            return axum::Json(json!({
                "MediaSources": filtered,
                "PlaySessionId": play_session_id
            }))
            .into_response();
        }
        return axum::Json(playback_info_answer(item_id, &parsed, user, &suffix)).into_response();
    }
    if parts.method == axum::http::Method::GET
        && path.starts_with("/Items/")
        && path.ends_with("/Images/Primary")
    {
        if parts.method == axum::http::Method::GET
            && path.starts_with("/Items/")
            && path.ends_with("/Similar")
        {
            let delay = upstream.similar_delay_ms.load(Ordering::SeqCst);
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
        }
        let query = axum::extract::Query::<HashMap<String, String>>::try_from_uri(&parts.uri)
            .unwrap()
            .0;
        match query.get("tag").map(String::as_str) {
            Some("logo-relay") => {
                let picture = image::RgbImage::from_pixel(400, 200, image::Rgb([40, 120, 200]));
                let mut png = Vec::new();
                picture
                    .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
                    .unwrap();
                return ([(header::CONTENT_TYPE, "image/png")], png).into_response();
            }
            Some("logo-huge") => {
                let picture = image::RgbImage::from_pixel(2100, 2100, image::Rgb([40, 120, 200]));
                let mut png = Vec::new();
                picture
                    .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
                    .unwrap();
                return ([(header::CONTENT_TYPE, "image/png")], png).into_response();
            }
            Some("logo-ssrf") => {
                let port = upstream.aio_port.load(Ordering::SeqCst);
                let target = format!("http://127.0.0.1:{port}/ssrf-trap");
                return (StatusCode::FOUND, [(header::LOCATION, target)]).into_response();
            }
            Some("logo-unlisted") => {
                return (
                    StatusCode::FOUND,
                    [(header::LOCATION, "https://evil.example/lantern.png")],
                )
                    .into_response();
            }
            _ => return StatusCode::NOT_FOUND.into_response(),
        }
    }
    if parts.method == axum::http::Method::GET && path.starts_with("/MediaSegments/") {
        return axum::Json(json!({
            "Items": [
                { "Type": "Recap", "StartTicks": 0, "EndTicks": 100_000_000 },
                { "Type": "Intro", "StartTicks": 100_000_000, "EndTicks": 950_000_000 },
                { "Type": "Commercial", "StartTicks": 12_000_000_000_i64, "EndTicks": 12_300_000_000_i64 },
                { "Type": "Outro", "StartTicks": 27_000_000_000_i64, "EndTicks": 28_800_000_000_i64 },
                { "Type": "Preview", "StartTicks": 28_800_000_000_i64, "EndTicks": 29_100_000_000_i64 },
            ]
        }))
        .into_response();
    }
    if parts.method == axum::http::Method::GET
        && path.starts_with("/Videos/")
        && path.ends_with("/Stream.vtt")
    {
        match upstream.subtitle_mode.load(Ordering::SeqCst) {
            LIMITED => {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    [(header::RETRY_AFTER, "7")],
                    axum::Json(json!({ "Message": "Too many requests" })),
                )
                    .into_response();
            }
            DOWN => return StatusCode::BAD_GATEWAY.into_response(),
            _ => {}
        }
        let index = path.split('/').nth(5).unwrap_or("0");
        if let Some(custom) = upstream
            .custom_subtitles
            .lock()
            .unwrap()
            .get(index)
            .cloned()
        {
            return ([(header::CONTENT_TYPE, "text/vtt; charset=utf-8")], custom).into_response();
        }
        let vtt = match index {
            "1000" | "1001" => make_vtt_body(
                "Ik weet dat jij niet met haar naar het huis bent gegaan, maar wij hebben nog tijd voor een boek.",
                25,
                5400,
            ),
            "1002" => make_vtt_body(
                "I know that you are not here with them, but what can we do for your friend right now?",
                25,
                5400,
            ),
            // Hebrew text mislabeled as English!
            "1003" => make_vtt_body(
                "שלום חברים מה שלומכם היום אנחנו הולכים לראות סרט נהדר בבית",
                25,
                5400,
            ),
            // English text, but ends at 30% of the 100-minute film!
            "1004" => make_vtt_body(
                "I know that you are not here with them, but what can we do for your friend right now?",
                25,
                1800,
            ),
            // Too short to judge -> let through.
            "1005" => make_vtt_body("Bonjour!", 3, 60),
            _ => format!("WEBVTT\n\n00:00:01.000 --> 00:00:03.000\nSubtitle {index}\n"),
        };
        return ([(header::CONTENT_TYPE, "text/vtt; charset=utf-8")], vtt).into_response();
    }
    if parts.method == axum::http::Method::POST
        && matches!(
            path.as_str(),
            "/Sessions/Playing" | "/Sessions/Playing/Progress" | "/Sessions/Playing/Stopped"
        )
    {
        let parsed: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
        upstream
            .aio_reports
            .lock()
            .unwrap()
            .push((user.to_owned(), path, parsed));
        return StatusCode::NO_CONTENT.into_response();
    }
    if let Some(item_id) = path.strip_prefix("/UserFavoriteItems/") {
        let mut favs = upstream.favorites.lock().unwrap();
        let list = favs
            .entry(user.to_owned())
            .or_insert_with(|| default_favorites(user));
        if parts.method == axum::http::Method::POST {
            list.retain(|held| held != item_id);
            list.insert(0, item_id.to_owned());
            return axum::Json(json!({ "IsFavorite": true })).into_response();
        }
        if parts.method == axum::http::Method::DELETE {
            list.retain(|held| held != item_id);
            return axum::Json(json!({ "IsFavorite": false })).into_response();
        }
    }
    if let Some(item_id) = path.strip_prefix("/UserPlayedItems/")
        && (parts.method == axum::http::Method::POST || parts.method == axum::http::Method::DELETE)
    {
        if parts.method == axum::http::Method::POST {
            let gate = upstream.path_gates.lock().unwrap().remove(&path);
            if let Some((arrived, release)) = gate {
                arrived.store(true, Ordering::SeqCst);
                release.notified().await;
            }
            let delay = upstream.watched_write_delay_ms.load(Ordering::SeqCst);
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
        }
        if record_watched_call(&upstream, user, parts.method.as_str(), &path) {
            return StatusCode::BAD_GATEWAY.into_response();
        }
        if parts.method == axum::http::Method::POST {
            let item_val = if let Some(movie_num) = parse_packed_movie(item_id) {
                Some(movie_item(movie_num))
            } else if let Some((series_num, season, episode)) = parse_packed_episode(item_id) {
                Some(episode_season_item(series_num, season, episode))
            } else {
                None
            };
            let Some(item_val) = item_val else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let query = axum::extract::Query::<HashMap<String, String>>::try_from_uri(&parts.uri)
                .map_or_else(|_| HashMap::new(), |found| found.0);
            let played_ms = query
                .get("DatePlayed")
                .and_then(|raw| raw.parse::<jiff::Timestamp>().ok())
                .map_or_else(now_ms, jiff::Timestamp::as_millisecond);
            if let Some(unplayed) = upstream.dynamic_unplayed.lock().unwrap().get_mut(user) {
                unplayed.remove(item_id);
            }
            if let Some(resume) = upstream.dynamic_resume.lock().unwrap().get_mut(user) {
                resume.remove(item_id);
            }
            upstream
                .dynamic_played
                .lock()
                .unwrap()
                .entry(user.to_owned())
                .or_default()
                .insert(item_id.to_owned(), watched_at(item_val, played_ms));
            return axum::Json(json!({ "Played": true })).into_response();
        }
        // DELETE /UserPlayedItems/{item_id}: movie, episode, season, or whole series.
        upstream
            .dynamic_unplayed
            .lock()
            .unwrap()
            .entry(user.to_owned())
            .or_default()
            .insert(item_id.to_owned());
        let matcher: HashSet<String> = [item_id.to_owned()].into_iter().collect();
        if let Some(played) = upstream.dynamic_played.lock().unwrap().get_mut(user) {
            played.retain(|_, row| !history_row_matches_unplayed(row, &matcher));
        }
        if let Some(resume) = upstream.dynamic_resume.lock().unwrap().get_mut(user) {
            resume.retain(|key, val| {
                let row = json!({ "item": val });
                key != item_id && !history_row_matches_unplayed(&row, &matcher)
            });
        }
        return axum::Json(json!({ "Played": false })).into_response();
    }
    if parts.method == axum::http::Method::POST
        && let Some(item_id) = path.strip_prefix("/AIOStreams/PlayedUpTo/")
    {
        if record_watched_call(&upstream, user, "POST", &path) {
            return StatusCode::BAD_GATEWAY.into_response();
        }
        let Some((series_num, target_season, target_ep)) = parse_packed_episode(item_id) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let aired_eps = fake_aired_regular_episodes(&upstream, series_num);
        let mut played_guard = upstream.dynamic_played.lock().unwrap();
        let played_map = played_guard.entry(user.to_owned()).or_default();
        let mut resume_guard = upstream.dynamic_resume.lock().unwrap();
        let resume_map = resume_guard.entry(user.to_owned()).or_default();
        let mut unplayed_guard = upstream.dynamic_unplayed.lock().unwrap();
        let unplayed_set = unplayed_guard.entry(user.to_owned()).or_default();
        for (season, episode) in aired_eps {
            if season > 0 && (season, episode) <= (target_season, target_ep) {
                let ep_val = episode_season_item(series_num, season, episode);
                let ep_id = ep_val["Id"].as_str().unwrap().to_owned();
                unplayed_set.remove(&ep_id);
                resume_map.remove(&ep_id);
                played_map.insert(ep_id, watched(ep_val, 0));
            }
        }
        return StatusCode::NO_CONTENT.into_response();
    }
    if parts.method == axum::http::Method::POST
        && let Some(item_id) = path
            .strip_prefix("/UserItems/")
            .and_then(|rest| rest.strip_suffix("/UserData"))
    {
        let gate = upstream.path_gates.lock().unwrap().remove(&path);
        if let Some((arrived, release)) = gate {
            arrived.store(true, Ordering::SeqCst);
            release.notified().await;
        }
        let delay = upstream.watched_write_delay_ms.load(Ordering::SeqCst);
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        if record_watched_call(&upstream, user, "POST", &path) {
            return StatusCode::BAD_GATEWAY.into_response();
        }
        let parsed: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
        if let Some(ticks) = parsed.get("PlaybackPositionTicks").and_then(Value::as_u64) {
            if ticks == 0 {
                upstream
                    .cleared_resume
                    .lock()
                    .unwrap()
                    .insert((user.to_owned(), item_id.to_owned()));
                if let Some(resume) = upstream.dynamic_resume.lock().unwrap().get_mut(user) {
                    resume.remove(item_id);
                }
            } else {
                upstream
                    .cleared_resume
                    .lock()
                    .unwrap()
                    .remove(&(user.to_owned(), item_id.to_owned()));
                if let Some(unplayed) = upstream.dynamic_unplayed.lock().unwrap().get_mut(user) {
                    unplayed.remove(item_id);
                }
                if let Some(mut item_val) =
                    parse_packed_movie(item_id).map(movie_item).or_else(|| {
                        parse_packed_episode(item_id).map(|(snum, season, episode)| {
                            episode_season_item(snum, season, episode)
                        })
                    })
                {
                    let runtime = item_val["RunTimeTicks"].as_u64().unwrap_or(60_000_000_000);
                    let pct = (ticks as f64 / runtime as f64) * 100.0;
                    let last_played = parsed
                        .get("LastPlayedDate")
                        .and_then(Value::as_str)
                        .and_then(|raw| raw.parse::<jiff::Timestamp>().ok())
                        .map_or_else(|| iso_at(0), |stamp| stamp.to_string());
                    item_val["UserData"] = json!({
                        "PlayedPercentage": pct,
                        "PlaybackPositionTicks": ticks,
                        "LastPlayedDate": last_played,
                    });
                    upstream
                        .dynamic_resume
                        .lock()
                        .unwrap()
                        .entry(user.to_owned())
                        .or_default()
                        .insert(item_id.to_owned(), item_val);
                }
            }
        }
        upstream
            .aio_reports
            .lock()
            .unwrap()
            .push((user.to_owned(), path, parsed));
        return axum::Json(json!({ "PlaybackPositionTicks": 0 })).into_response();
    }
    if parts.method == axum::http::Method::POST
        && let Some(item_id) = path
            .strip_prefix("/UserItems/")
            .and_then(|rest| rest.strip_suffix("/Rating"))
    {
        if parts.method == axum::http::Method::GET
            && path.starts_with("/Items/")
            && path.ends_with("/Similar")
        {
            let delay = upstream.similar_delay_ms.load(Ordering::SeqCst);
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
        }
        let query = axum::extract::Query::<HashMap<String, String>>::try_from_uri(&parts.uri)
            .unwrap()
            .0;
        if query.get("Likes").map(String::as_str) == Some("false") {
            upstream
                .dropped_series
                .lock()
                .unwrap()
                .insert((user.to_owned(), item_id.to_owned()));
        }
        upstream
            .aio_reports
            .lock()
            .unwrap()
            .push((user.to_owned(), path, json!(query)));
        return axum::Json(json!({})).into_response();
    }
    if parts.method == axum::http::Method::GET
        && path.starts_with("/Items/")
        && path.ends_with("/Similar")
    {
        let delay = upstream.similar_delay_ms.load(Ordering::SeqCst);
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
    }
    let query = axum::extract::Query::<HashMap<String, String>>::try_from_uri(&parts.uri)
        .unwrap()
        .0;
    let user_path_key = format!("{user}:{path}");
    let path_gate = {
        let mut gates = upstream.path_gates.lock().unwrap();
        gates.remove(&user_path_key).or_else(|| gates.remove(&path))
    };
    if let Some((arrived, release)) = path_gate {
        arrived.store(true, Ordering::SeqCst);
        release.notified().await;
    }
    if path == "/LiveTv/Channels"
        && let Some(fail_at) = *upstream.fail_live_channels_at_start.lock().unwrap()
        && query
            .get("StartIndex")
            .and_then(|value| value.parse::<usize>().ok())
            .is_some_and(|start| start >= fail_at)
    {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let live_tv_only_for = *upstream.live_tv_only_for.lock().unwrap();
    if path == "/LiveTv/Info" && live_tv_only_for.is_some_and(|only| !user_agent.contains(only)) {
        return axum::Json(json!({ "IsEnabled": false })).into_response();
    }
    match aio_answer(&upstream, &path, &query, user) {
        Some(answer) => axum::Json(answer).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn record_watched_call(upstream: &Upstream, user: &str, method: &str, path: &str) -> bool {
    let mut log = upstream.watched_calls.lock().unwrap();
    let idx = log.len();
    log.push((user.to_owned(), method.to_owned(), path.to_owned()));
    let fail_at = *upstream.fail_watched_call_at.lock().unwrap();
    fail_at == Some(idx)
}

fn fake_aired_regular_episodes(upstream: &Upstream, series_num: u64) -> Vec<(u32, u32)> {
    let today = recommender::Date::from_unix_ms(now_ms()).to_iso();
    if let Some(custom) = upstream.custom_tmdb_tv.lock().unwrap().get(&series_num) {
        let mut eps = Vec::new();
        if let Some(seasons) = custom.get("seasons").and_then(Value::as_array) {
            for sec in seasons {
                let snum = sec
                    .get("season_number")
                    .and_then(Value::as_u64)
                    .and_then(|val| u32::try_from(val).ok())
                    .unwrap_or(0);
                if snum == 0 {
                    continue;
                }
                let key = format!("season/{snum}");
                if let Some(list) = custom
                    .get(&key)
                    .and_then(|obj| obj.get("episodes"))
                    .and_then(Value::as_array)
                {
                    for entry in list {
                        let ep_num = entry
                            .get("episode_number")
                            .and_then(Value::as_u64)
                            .and_then(|val| u32::try_from(val).ok())
                            .unwrap_or(0);
                        let air = entry.get("air_date").and_then(Value::as_str).unwrap_or("");
                        if ep_num > 0 && !air.is_empty() && air <= today.as_str() {
                            eps.push((snum, ep_num));
                        }
                    }
                }
            }
        }
        return eps;
    }
    if series_num == 1701 {
        Vec::new()
    } else {
        (1..=8).map(|episode| (1, episode)).collect()
    }
}

pub(crate) fn tmdb_movie_hit(id: u64) -> Value {
    let genre = [80, 18, 35, 28][usize::try_from(id % 4).unwrap()];
    let release_date = match id {
        701 | 702 => "2026-11-20",
        703 => "2020-05-01",
        _ => "2026-01-01",
    };
    let (vote_avg, vote_cnt, pop) = match id {
        710..=715 => (8.2, 2500, 80.0),
        _ => (7.8, 1500, 45.0),
    };
    json!({
        "id": id,
        "media_type": "movie",
        "title": format!("Movie {id}"),
        "release_date": release_date,
        "genre_ids": [genre],
        "vote_average": vote_avg,
        "vote_count": vote_cnt,
        "popularity": pop,
        "adult": false,
        "poster_path": format!("/poster{id:06}.jpg"),
        "backdrop_path": format!("/clean{id:06}.jpg"),
    })
}

pub(crate) fn tmdb_tv_hit(id: u64) -> Value {
    let genre = [18, 10759, 10765, 35][usize::try_from(id % 4).unwrap()];
    let air_date = if id == 1701 {
        "2027-03-12"
    } else {
        "2026-01-01"
    };
    json!({
        "id": id,
        "media_type": "tv",
        "name": format!("Series {id}"),
        "first_air_date": air_date,
        "genre_ids": [genre],
        "vote_average": 7.9,
        "vote_count": 1200,
        "popularity": 42.0,
        "adult": false,
        "poster_path": format!("/poster{id:06}.jpg"),
        "backdrop_path": format!("/clean{id:06}.jpg"),
    })
}

fn rotated_movie_recs(seed_num: u64, page: usize) -> Vec<Value> {
    let pool: Vec<u64> = if seed_num < 50 {
        (30..75).collect()
    } else {
        (80..125).collect()
    };
    let len = pool.len();
    let offset = usize::try_from((seed_num * 13) % (len as u64)).unwrap_or(0);
    let start = if page <= 1 { 0 } else { 20 };
    (0..20)
        .filter_map(|idx| {
            let pos = (offset + start + idx) % len;
            let cand = *pool.get(pos)?;
            (cand != seed_num).then(|| tmdb_movie_hit(cand))
        })
        .collect()
}

fn rotated_tv_recs(seed_num: u64, page: usize) -> Vec<Value> {
    let pool: Vec<u64> = (1010..1055).collect();
    let len = pool.len();
    let offset = usize::try_from((seed_num * 13) % (len as u64)).unwrap_or(0);
    let start = if page <= 1 { 0 } else { 20 };
    (0..20)
        .filter_map(|idx| {
            let pos = (offset + start + idx) % len;
            let cand = *pool.get(pos)?;
            (cand != seed_num).then(|| tmdb_tv_hit(cand))
        })
        .collect()
}

/// Every fourth title lacks one more kind of picture.
fn pictures(number: u64) -> Value {
    let wide = |file: String, language: Option<&str>| json!({ "file_path": file, "iso_639_1": language, "width": 1920, "height": 1080 });
    let mut backdrops = Vec::new();
    let mut logos = Vec::new();
    if number.is_multiple_of(4) {
        backdrops.push(wide(format!("/titled{number:06}.jpg"), Some("en")));
        backdrops.push(wide(format!("/dutchwide{number:06}.jpg"), Some("nl")));
    }
    if number % 4 != 3 {
        backdrops.push(wide(format!("/clean{number:06}.jpg"), None));
    }
    if number % 4 < 2 {
        logos.push(json!({ "file_path": format!("/logo{number:06}.png"), "iso_639_1": "en", "width": 500, "height": 100 }));
    }
    json!({ "backdrops": backdrops, "logos": logos,
        "posters": [{ "file_path": format!("/poster{number:06}.jpg"), "iso_639_1": "en", "width": 500, "height": 750 }] })
}

fn tmdb_answer(upstream: &Upstream, path: &str, query: &HashMap<String, String>) -> Option<Value> {
    let genre = |number: u64| [80, 18, 35, 28][usize::try_from(number % 4).unwrap()];
    let part: Vec<&str> = path.trim_start_matches("/3/").split('/').collect();
    match part.as_slice() {
        ["configuration", "languages"] => Some(json!([
            { "iso_639_1": "en", "english_name": "English", "name": "English" },
            { "iso_639_1": "fr", "english_name": "French", "name": "Français" },
            { "iso_639_1": "ja", "english_name": "Japanese", "name": "日本語" },
            { "iso_639_1": "nl", "english_name": "Dutch", "name": "Nederlands" },
        ])),
        ["movie", number] => {
            let number: u64 = number.parse().ok().filter(|number| *number < 900)?;
            let want_recs = query
                .get("append_to_response")
                .is_some_and(|val| val.split(',').any(|part| part.trim() == "recommendations"));
            let mut movie = if let Some(custom) =
                upstream.custom_tmdb_movie.lock().unwrap().get(&number)
            {
                custom.clone()
            } else {
                let mut movie = json!({
                    "title": format!("Movie {number}"),
                    "original_title": format!("Movie {number}"),
                    "original_language": "en",
                    "overview": "In English.",
                    "release_date": "2026-01-01",
                    "runtime": 100,
                    "genres": [{ "id": genre(number) }],
                    "poster_path": format!("/poster{number:06}.jpg"),
                    "images": pictures(number),
                    "popularity": 45.0,
                    "vote_average": 7.8,
                    "vote_count": 1500,
                    "status": "Released",
                    "watch/providers": { "results": { "NL": { "flatrate": [{ "provider_id": 8 }] } } },
                    "external_ids": { "imdb_id": upstream.imdb_id_of(number) },
                    "release_dates": { "results": [{ "iso_3166_1": "US", "release_dates": [
                        { "type": 4, "release_date": "2026-01-01T00:00:00.000Z" }
                    ] }] },
                    "translations": { "translations": [
                        { "iso_639_1": "nl", "iso_3166_1": "NL", "data": { "title": format!("Film {number}"), "overview": "In het Nederlands." } }
                    ] }
                });
                match number {
                    // Cinema-only recent film: not out at home, no home release date known.
                    701 => {
                        movie["title"] = json!("Cinema Only 701");
                        movie["release_date"] = json!("2026-11-20");
                        movie["watch/providers"] = json!({ "results": {} });
                        movie["release_dates"] = json!({ "results": [{ "iso_3166_1": "US", "release_dates": [
                        { "type": 3, "release_date": "2026-11-20T00:00:00.000Z" }
                    ] }] });
                    }
                    // Future digital release known by TMDB.
                    702 => {
                        movie["title"] = json!("Coming Home 702");
                        movie["release_date"] = json!("2026-11-20");
                        movie["watch/providers"] = json!({ "results": {} });
                        movie["release_dates"] = json!({ "results": [{ "iso_3166_1": "US", "release_dates": [
                        { "type": 3, "release_date": "2026-11-20T00:00:00.000Z" },
                        { "type": 4, "release_date": "2027-03-12T00:00:00.000Z" }
                    ] }] });
                    }
                    // Older than a year with no home release_dates entry -> counts as out.
                    703 => {
                        movie["title"] = json!("Classic Film 703");
                        movie["release_date"] = json!("2020-05-01");
                        movie["release_dates"] = json!({ "results": [] });
                    }
                    // Six invented films in one TMDB collection for variety tests.
                    710..=715 => {
                        movie["title"] = json!(format!("Starbound Part {}", number - 709));
                        movie["vote_average"] = json!(8.2);
                        movie["vote_count"] = json!(2500);
                        movie["popularity"] = json!(80.0);
                        movie["belongs_to_collection"] =
                            json!({ "id": 9901, "name": "Starbound Saga" });
                    }
                    720 => {
                        movie["title"] = json!("Quiet Signal 720");
                        movie["original_language"] = json!("ja");
                        movie["release_date"] = json!("2026-02-01");
                        movie["genres"] = json!([{ "id": 80 }]);
                    }
                    721 => {
                        movie["title"] = json!("Bright Harbor 721");
                        movie["original_language"] = json!("en");
                        movie["release_date"] = json!("2026-02-01");
                        movie["genres"] = json!([{ "id": 80 }]);
                    }
                    722 => {
                        movie["title"] = json!("Dusty Cellar 722");
                        movie["original_language"] = json!("en");
                        movie["release_date"] = json!("1991-04-01");
                        movie["genres"] = json!([{ "id": 80 }]);
                    }
                    723 => {
                        movie["title"] = json!("Grand Avenue 723");
                        movie["original_language"] = json!("en");
                        movie["release_date"] = json!("2020-06-01");
                        movie["genres"] = json!([{ "id": 80 }]);
                    }
                    724 => {
                        movie["title"] = json!("Paper Lantern 724");
                        movie["original_language"] = json!("fr");
                        movie["release_date"] = json!("2026-02-01");
                        movie["genres"] = json!([{ "id": 80 }]);
                    }
                    _ => {}
                }
                movie
            };
            if want_recs && movie.get("recommendations").is_none() {
                let recs = upstream.custom_tmdb_recs.lock().unwrap();
                let key_page = format!("movie-{number}:p1");
                let key_base = format!("movie-{number}");
                let results = if let Some(custom) = recs.get(&key_page) {
                    custom.clone()
                } else if let Some(custom) = recs.get(&key_base) {
                    custom.clone()
                } else {
                    rotated_movie_recs(number, 1)
                };
                movie["recommendations"] = json!({ "results": results });
            }
            Some(movie)
        }
        ["movie", number, "recommendations"] => {
            let number: u64 = number.parse().ok()?;
            let page: usize = query
                .get("page")
                .and_then(|val| val.parse().ok())
                .unwrap_or(1);
            let recs = upstream.custom_tmdb_recs.lock().unwrap();
            let key_page = format!("movie-{number}:p{page}");
            let key_base = format!("movie-{number}");
            let results = if let Some(custom) = recs.get(&key_page) {
                custom.clone()
            } else if page == 1
                && let Some(custom) = recs.get(&key_base)
            {
                custom.clone()
            } else if recs.contains_key(&key_base) {
                Vec::new()
            } else {
                rotated_movie_recs(number, page)
            };
            Some(json!({ "results": results }))
        }
        ["movie", number, "similar"] => {
            let number: u64 = number.parse().ok()?;
            let sim = upstream.custom_tmdb_similar.lock().unwrap();
            let key = format!("movie-{number}");
            let results = sim
                .get(&key)
                .cloned()
                .unwrap_or_else(|| (200..212).map(tmdb_movie_hit).collect());
            Some(json!({ "results": results }))
        }
        ["tv", number] => {
            let number: u64 = number.parse().ok()?;
            let want_recs = query
                .get("append_to_response")
                .is_some_and(|val| val.split(',').any(|part| part.trim() == "recommendations"));
            let mut tv = if let Some(custom) = upstream.custom_tmdb_tv.lock().unwrap().get(&number)
            {
                custom.clone()
            } else {
                let word = if query
                    .get("language")
                    .is_some_and(|language| language == "nl")
                {
                    "Aflevering met naam"
                } else {
                    "Episode"
                };
                let air_date = if number == 1701 {
                    "2027-03-12"
                } else {
                    "2026-01-01"
                };
                let episodes: Vec<Value> = (1..=8)
                    .map(|episode| json!({ "episode_number": episode, "name": format!("{word} {episode}!"), "overview": "Text.",
                        "runtime": 50, "air_date": air_date, "still_path": format!("/still{number:04}{episode:02}.jpg") }))
                    .collect();
                let tv_genre = [18, 10759, 10765, 35][usize::try_from(number % 4).unwrap()];
                json!({
                    "name": format!("Series {number}"),
                    "external_ids": { "imdb_id": upstream.imdb_id_of(number) },
                    "original_name": format!("Series {number}"),
                    "original_language": "en",
                    "overview": "In English.",
                    "first_air_date": air_date,
                    "genres": [{ "id": tv_genre }],
                    "poster_path": format!("/poster{number:06}.jpg"),
                    "images": pictures(number),
                    "popularity": 42.0,
                    "vote_average": 7.9,
                    "vote_count": 1200,
                    "status": "Returning Series",
                    "watch/providers": { "results": { "NL": { "flatrate": [{ "provider_id": 8 }] } } },
                    "seasons": [{ "season_number": 1, "episode_count": 8, "air_date": air_date }],
                    "season/1": { "episodes": episodes }
                })
            };
            if want_recs && tv.get("recommendations").is_none() {
                let recs = upstream.custom_tmdb_recs.lock().unwrap();
                let key_page = format!("series-{number}:p1");
                let key_base = format!("series-{number}");
                let results = if let Some(custom) = recs.get(&key_page) {
                    custom.clone()
                } else if let Some(custom) = recs.get(&key_base) {
                    custom.clone()
                } else {
                    rotated_tv_recs(number, 1)
                };
                tv["recommendations"] = json!({ "results": results });
            }
            Some(tv)
        }
        ["tv", number, "recommendations"] => {
            let number: u64 = number.parse().ok()?;
            let page: usize = query
                .get("page")
                .and_then(|val| val.parse().ok())
                .unwrap_or(1);
            let recs = upstream.custom_tmdb_recs.lock().unwrap();
            let key_page = format!("series-{number}:p{page}");
            let key_base = format!("series-{number}");
            let results = if let Some(custom) = recs.get(&key_page) {
                custom.clone()
            } else if page == 1
                && let Some(custom) = recs.get(&key_base)
            {
                custom.clone()
            } else if recs.contains_key(&key_base) {
                Vec::new()
            } else {
                rotated_tv_recs(number, page)
            };
            Some(json!({ "results": results }))
        }
        ["tv", number, "similar"] => {
            let number: u64 = number.parse().ok()?;
            let sim = upstream.custom_tmdb_similar.lock().unwrap();
            let key = format!("series-{number}");
            let results = sim
                .get(&key)
                .cloned()
                .unwrap_or_else(|| (1200..1212).map(tmdb_tv_hit).collect());
            Some(json!({ "results": results }))
        }
        ["collection", id] => {
            let id: u64 = id.parse().ok()?;
            if upstream
                .missing_tmdb_collections
                .lock()
                .unwrap()
                .contains(&id)
            {
                return None;
            }
            if let Some(meta) = upstream
                .custom_tmdb_collection_meta
                .lock()
                .unwrap()
                .get(&id)
            {
                return Some(meta.clone());
            }
            if let Some(parts) = upstream.custom_tmdb_collections.lock().unwrap().get(&id) {
                return Some(
                    json!({ "id": id, "name": format!("Collection {id}"), "parts": parts }),
                );
            }
            if id == 9901 {
                let parts: Vec<Value> = (710..=715).map(tmdb_movie_hit).collect();
                return Some(
                    json!({ "id": id, "name": "Example Series Collection", "parts": parts }),
                );
            }
            Some(json!({ "id": id, "name": format!("Collection {id}"), "parts": [] }))
        }
        ["person", "popular"] => {
            let page: usize = query
                .get("page")
                .and_then(|val| val.parse().ok())
                .unwrap_or(1)
                .max(1);
            let list = upstream
                .custom_tmdb_people_popular
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_default();
            let start = (page - 1) * 20;
            let slice: Vec<Value> = list.into_iter().skip(start).take(20).collect();
            Some(json!({ "results": slice }))
        }
        ["person", id, "combined_credits"] => {
            let id: u64 = id.parse().ok()?;
            upstream
                .custom_tmdb_person_credits
                .lock()
                .unwrap()
                .get(&id)
                .cloned()
        }
        ["person", id] => {
            let id: u64 = id.parse().ok()?;
            upstream
                .custom_tmdb_person
                .lock()
                .unwrap()
                .get(&id)
                .cloned()
        }
        ["trending", "all", "week"] => {
            if let Some(custom) = upstream.custom_tmdb_trending.lock().unwrap().clone() {
                return Some(json!({ "results": custom }));
            }
            let mut results: Vec<Value> = upstream
                .extra_popular_movies
                .lock()
                .unwrap()
                .iter()
                .map(|id| tmdb_movie_hit(*id))
                .collect();
            for offset in 0..15_u64 {
                results.push(tmdb_movie_hit(150 + offset));
                results.push(tmdb_tv_hit(1060 + offset));
            }
            Some(json!({ "results": results }))
        }
        ["find", outside_id] => {
            let number: u64 = outside_id.strip_prefix("tt")?.parse().ok()?;
            Some(
                json!({ "movie_results": [{ "id": number, "genre_ids": [genre(number)] }], "tv_results": [] }),
            )
        }
        ["search", "multi"] => {
            if let Some(custom) = upstream.custom_tmdb_search.lock().unwrap().clone() {
                return Some(json!({ "results": custom }));
            }
            if query
                .get("query")
                .is_some_and(|text| text.to_lowercase().contains("unreleased"))
            {
                Some(json!({ "results": [
                    { "id": 701, "media_type": "movie" },
                    { "id": 702, "media_type": "movie" },
                    { "id": 1701, "media_type": "tv" }
                ] }))
            } else {
                Some(json!({ "results": [
                    { "id": 60, "media_type": "movie" }, { "id": 1, "media_type": "movie" }, { "id": 1001, "media_type": "tv" },
                    { "id": 61, "media_type": "movie", "adult": true }] }))
            }
        }
        ["search", "movie"] => {
            let key = query
                .get("query")
                .map(|text| text.to_lowercase())
                .unwrap_or_default();
            let results = upstream
                .custom_tmdb_search_movie
                .lock()
                .unwrap()
                .get(&key)
                .cloned()
                .unwrap_or_default();
            Some(json!({ "results": results }))
        }
        ["search", "tv"] => {
            let key = query
                .get("query")
                .map(|text| text.to_lowercase())
                .unwrap_or_default();
            let results = upstream
                .custom_tmdb_search_tv
                .lock()
                .unwrap()
                .get(&key)
                .cloned()
                .unwrap_or_default();
            Some(json!({ "results": results }))
        }
        ["discover", "movie"] => {
            let page: usize = query
                .get("page")
                .and_then(|val| val.parse().ok())
                .unwrap_or(1)
                .max(1);
            let query_joined = query
                .iter()
                .map(|(key, val)| format!("{key}={val}"))
                .collect::<Vec<_>>()
                .join("&");
            if let Some(matched) = upstream
                .custom_tmdb_discover_movie_by_query
                .lock()
                .unwrap()
                .iter()
                .find(|(needle, _)| query_joined.contains(needle.as_str()))
                .map(|(_, list)| list.clone())
            {
                let start = (page - 1) * 20;
                let slice: Vec<Value> = matched.into_iter().skip(start).take(20).collect();
                return Some(json!({ "results": slice }));
            }
            if let Some(custom) = upstream.custom_tmdb_discover_movie.lock().unwrap().clone() {
                let start = (page - 1) * 20;
                let slice: Vec<Value> = custom.into_iter().skip(start).take(20).collect();
                return Some(json!({ "results": slice }));
            }
            if page > 1 {
                return Some(json!({ "results": [] }));
            }
            let mut results: Vec<Value> = upstream
                .extra_popular_movies
                .lock()
                .unwrap()
                .iter()
                .map(|id| tmdb_movie_hit(*id))
                .collect();
            results.extend((100..130).map(tmdb_movie_hit));
            Some(json!({ "results": results }))
        }
        ["discover", "tv"] => {
            let page: usize = query
                .get("page")
                .and_then(|val| val.parse().ok())
                .unwrap_or(1)
                .max(1);
            let query_joined = query
                .iter()
                .map(|(key, val)| format!("{key}={val}"))
                .collect::<Vec<_>>()
                .join("&");
            if let Some(matched) = upstream
                .custom_tmdb_discover_tv_by_query
                .lock()
                .unwrap()
                .iter()
                .find(|(needle, _)| query_joined.contains(needle.as_str()))
                .map(|(_, list)| list.clone())
            {
                let start = (page - 1) * 20;
                let slice: Vec<Value> = matched.into_iter().skip(start).take(20).collect();
                return Some(json!({ "results": slice }));
            }
            if let Some(custom) = upstream.custom_tmdb_discover_tv.lock().unwrap().clone() {
                let start = (page - 1) * 20;
                let slice: Vec<Value> = custom.into_iter().skip(start).take(20).collect();
                return Some(json!({ "results": slice }));
            }
            if page > 1 {
                return Some(json!({ "results": [] }));
            }
            Some(json!({ "results": (1040..1070).map(tmdb_tv_hit).collect::<Vec<_>>() }))
        }
        _ => None,
    }
}

async fn tmdb(State(upstream): State<Arc<Upstream>>, request: Request) -> Response {
    let mode = upstream.tmdb_mode.load(Ordering::SeqCst);
    if mode == DOWN {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let path = request.uri().path().to_owned();
    if mode == EXPIRED && path.starts_with("/3/") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let full = match request.uri().query() {
        Some(query) => format!("{path}?{query}"),
        None => path.clone(),
    };
    if path.starts_with("/3/") {
        upstream.tmdb_asked.lock().unwrap().push(full);
    }
    if path == "/3/search/multi" {
        let arrived = upstream.tmdb_search_arrived.lock().unwrap().clone();
        if let Some(notify) = arrived {
            notify.notify_waiters();
        }
        let gate = upstream.tmdb_search_gate.lock().unwrap().clone();
        if let Some(notify) = gate {
            notify.notified().await;
        }
        let delay = upstream.tmdb_search_delay_ms.load(Ordering::SeqCst);
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
    }
    let path_gate = upstream.path_gates.lock().unwrap().remove(&path);
    if let Some((arrived, release)) = path_gate {
        arrived.store(true, Ordering::SeqCst);
        release.notified().await;
    }
    if let Some(file) = path.strip_prefix("/exports/") {
        if let Some(tag) = file
            .strip_prefix("collection_ids_")
            .and_then(|rest| rest.strip_suffix(".json.gz"))
            && let Some(bytes) = upstream
                .collection_exports
                .lock()
                .unwrap()
                .get(tag)
                .cloned()
        {
            return bytes.into_response();
        }
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Some(file) = path.strip_prefix("/images/") {
        upstream.images_asked.lock().unwrap().push(file.to_owned());
        let picture = image::RgbImage::from_pixel(640, 360, image::Rgb([180, 180, 180]));
        let mut bytes = Vec::new();
        let format = if file.contains(".png") {
            image::ImageFormat::Png
        } else {
            image::ImageFormat::Jpeg
        };
        picture
            .write_to(&mut Cursor::new(&mut bytes), format)
            .unwrap();
        return bytes.into_response();
    }
    if path == "/chart" {
        if request.method() == axum::http::Method::HEAD {
            upstream.chart_head_hits.fetch_add(1, Ordering::SeqCst);
            return StatusCode::METHOD_NOT_ALLOWED.into_response();
        }
        upstream.chart_hits.fetch_add(1, Ordering::SeqCst);
        let code = upstream.chart_status.load(Ordering::SeqCst);
        if code != 0 && code != 200 {
            let status = StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            return status.into_response();
        }
        let body = upstream.chart_tsv.lock().unwrap().clone();
        return match body {
            Some(bytes) => bytes.into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        };
    }
    if let Some(rest) = path.strip_prefix("/subtitles/") {
        upstream
            .direct_words_asked
            .lock()
            .unwrap()
            .push(path.clone());
        let host = request.headers()[header::HOST].to_str().unwrap().to_owned();
        let wanted = rest.trim_end_matches(".json").to_owned();
        let held = upstream.direct_words.lock().unwrap();
        if let Some(number) = wanted.strip_prefix("file/") {
            return match held.iter().find(|(_, id, _)| id == number) {
                Some((_, _, words)) => words.clone().into_response(),
                None => StatusCode::NOT_FOUND.into_response(),
            };
        }
        let places: Vec<Value> = held
            .iter()
            .filter(|(of, _, _)| *of == wanted)
            .map(|(_, id, _)| json!({ "id": id, "lang": "fra", "url": format!("http://{host}/subtitles/file/{id}") }))
            .collect();
        return axum::Json(json!({ "subtitles": places })).into_response();
    }
    if path == "/intros" {
        let mut packed = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let text = upstream.intros.lock().unwrap().clone();
        packed.write_all(text.as_bytes()).unwrap();
        return packed.finish().unwrap().into_response();
    }
    if path == "/ratings" {
        let mut packed = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        writeln!(packed, "tconst\taverageRating\tnumVotes").unwrap();
        for number in 1..900 {
            let (score, votes) = match number {
                720 => ("9.2".to_owned(), 900_000),
                721 => ("8.4".to_owned(), 900_000),
                722 => ("7.0".to_owned(), 1_500),
                723 => ("8.1".to_owned(), 900_000),
                724 => ("9.1".to_owned(), 900_000),
                _ => {
                    let votes = if number < 60 { 500_000 } else { 9_000 };
                    (format!("{}.{}", 5 + number % 4, number % 10), votes)
                }
            };
            writeln!(packed, "tt{number}\t{score}\t{votes}").unwrap();
        }
        return packed.finish().unwrap().into_response();
    }
    let query = axum::extract::Query::<HashMap<String, String>>::try_from_uri(request.uri())
        .unwrap()
        .0;
    match tmdb_answer(&upstream, &path, &query) {
        Some(answer) => axum::Json(answer).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// A listening test server that stops and frees its threads when dropped.
struct Server {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop.send(()).ok();
        }
        if let Some(thread) = self.thread.take() {
            thread.join().ok();
        }
    }
}

/// Listens on a free port until the returned guard is dropped.
fn listen(multi_thread: bool, router: impl FnOnce(SocketAddr) -> Router) -> (SocketAddr, Server) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let router = router(address);
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let thread = std::thread::spawn(move || {
        let runtime = if multi_thread {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .max_blocking_threads(16)
                .enable_all()
                .build()
                .unwrap()
        } else {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
        };
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<web::Line>(),
            )
            .with_graceful_shutdown(async {
                stop_rx.await.ok();
            })
            .await
            .unwrap();
        });
        runtime.shutdown_timeout(Duration::from_millis(200));
    });
    (
        address,
        Server {
            stop: Some(stop_tx),
            thread: Some(thread),
        },
    )
}

pub(crate) struct Couch {
    pub address: SocketAddr,
    pub upstream: Arc<Upstream>,
    pub refresher: Arc<Refresher>,
    pub playback: Arc<Playback>,
    pub ahead: Arc<LookAhead>,
    pub diary: Arc<Diary>,
    pub state_dir: PathBuf,
    pub config: Config,
    agent: ureq::Agent,
    /// Stopped before the temporary folder goes.
    _servers: [Server; 3],
    /// Goes, with everything in it, when the test ends.
    pub dir: tempfile::TempDir,
}

pub(crate) struct Reply {
    pub status: u16,
    pub headers: ureq::http::HeaderMap,
    pub bytes: Vec<u8>,
}

impl Reply {
    pub(crate) fn text(&self) -> &str {
        std::str::from_utf8(&self.bytes).unwrap()
    }

    pub(crate) fn json(&self) -> Value {
        serde_json::from_slice(&self.bytes).unwrap()
    }
}

impl Couch {
    pub(crate) fn start() -> Self {
        Self::start_with(FINE)
    }

    pub(crate) fn start_with(aio_mode: u8) -> Self {
        Self::start_configured(aio_mode, Vec::new(), GuideClock::Utc, |_, _, _| {})
    }

    pub(crate) fn start_with_cors(cors_origins: Vec<String>) -> Self {
        Self::start_configured(FINE, cors_origins, GuideClock::Utc, |_, _, _| {})
    }

    pub(crate) fn start_with_guide_clock(guide_clock: GuideClock) -> Self {
        Self::start_configured(FINE, Vec::new(), guide_clock, |_, _, _| {})
    }

    pub(crate) fn start_custom(edit: impl FnOnce(&mut Config, &Upstream, SocketAddr)) -> Self {
        Self::start_configured(FINE, Vec::new(), GuideClock::Utc, edit)
    }

    pub(crate) fn start_with_diary_off() -> Self {
        Self::start_configured(FINE, Vec::new(), GuideClock::Utc, |config, _, _| {
            config.diary_enabled = false;
        })
    }

    pub(crate) fn start_with_recommender(recommender: recommender::RecommenderConfig) -> Self {
        Self::start_configured(FINE, Vec::new(), GuideClock::Utc, |config, _, _| {
            config.recommender = recommender;
        })
    }

    fn start_configured(
        aio_mode: u8,
        cors_origins: Vec<String>,
        guide_clock: GuideClock,
        edit: impl FnOnce(&mut Config, &Upstream, SocketAddr),
    ) -> Self {
        let upstream = Arc::new(Upstream::default());
        upstream.aio_mode.store(aio_mode, Ordering::SeqCst);
        let (aio_address, aio_server) = listen(false, |_| {
            Router::new()
                .fallback(aio)
                .with_state(Arc::clone(&upstream))
        });
        upstream
            .aio_port
            .store(u64::from(aio_address.port()), Ordering::SeqCst);
        let (tmdb_address, tmdb_server) = listen(false, |_| {
            Router::new()
                .fallback(tmdb)
                .with_state(Arc::clone(&upstream))
        });
        let dir = tempfile::tempdir().unwrap();
        let site_dir = dir.path().join("site");
        std::fs::create_dir(&site_dir).unwrap();
        std::fs::write(
            site_dir.join("index.html"),
            "<!doctype html><title>Couch</title>",
        )
        .unwrap();
        let state_dir = dir.path().join("state");
        let household = |label: &str, user: &str| Household {
            label: label.to_owned(),
            user: Secret::new(user),
            password: Some(Secret::new(PASSWORD)),
            user_agent: None,
            live_tv_only_on: None,
        };
        let mut config = Config {
            listen: aio_address,
            state_dir: state_dir.clone(),
            site_dir,
            aio_url: format!("http://{aio_address}/jellyfin"),
            tmdb_url: format!("http://{tmdb_address}/3"),
            tmdb_image_url: format!("http://{tmdb_address}/images"),
            tmdb_exports_url: format!("http://{tmdb_address}/exports"),
            ratings_url: format!("http://{tmdb_address}/ratings"),
            chart_url: None,
            intros_url: Some(format!("http://{tmdb_address}/intros")),
            subtitle_list_url: Some(format!("http://{tmdb_address}/subtitles")),
            tmdb_token: Secret::new("pretend-tmdb-token"),
            households: vec![
                household("home", "uuid-home"),
                household("solo", "uuid-solo"),
            ],
            country: "NL".to_owned(),
            language: "en".to_owned(),
            hosts: Vec::new(),
            client_ip_header: Some("x-real-ip".to_owned()),
            image_cache_bytes: 10_000_000,
            logo_hosts: vec!["logos.example".to_owned()],
            cors_origins,
            guide_clock,
            tv_guides: couch::tv_guides::TvGuidesConfig::default(),
            stream_hosts: Vec::new(),
            diary_enabled: true,
            look_ahead_enabled: true,
            look_ahead_hours: 22,
            look_ahead_per_day: 40,
            recommender: recommender::RecommenderConfig::from_builtin().unwrap(),
            scenes_socket: None,
        };
        edit(&mut config, &upstream, aio_address);
        let mut refresher = None;
        let mut playback = None;
        let mut ahead = None;
        let mut diary = None;
        let (address, app_server) = listen(true, |address| {
            config.hosts.push(address.to_string());
            let Service {
                app,
                refresher: made,
                ahead: made_ahead,
                diary: made_diary,
            } = build(&config).unwrap();
            let routes = TestMediaRoutes {
                mock_cdn: Some(("media.example".to_owned(), aio_address)),
                mock_hosts: Vec::new(),
                simulated_dns: vec![("loopback-name.example".to_owned(), aio_address)],
            };
            app.playback.set_test_media_routes(routes.clone());
            app.playback.set_test_search_intervals(
                Duration::from_secs(20),
                Duration::from_secs(5),
                Duration::from_millis(20),
            );
            made.library.aio.set_test_routes(routes.clone());
            made.library.tv_guides.set_test_routes(routes.clone());
            app.images.set_test_live_picture_routes(routes);
            playback = Some(Arc::clone(&app.playback));
            refresher = Some(made);
            ahead = Some(made_ahead);
            diary = Some(made_diary);
            web::router(app)
        });
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(60)))
            .allow_non_standard_methods(true)
            // The service may answer before it has read a body and then closes the line. A line of
            // its own per question, as Caddy does, keeps that from failing the next question.
            .max_idle_connections(0)
            .max_idle_connections_per_host(0)
            .build()
            .into();
        Self {
            address,
            upstream,
            refresher: refresher.unwrap(),
            playback: playback.unwrap(),
            ahead: ahead.unwrap(),
            diary: diary.unwrap(),
            state_dir,
            config,
            agent,
            _servers: [app_server, aio_server, tmdb_server],
            dir,
        }
    }

    pub(crate) fn send(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<&str>,
    ) -> Reply {
        let mut request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("http://{}{path}", self.address));
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        if body.is_some() {
            request = request.header("content-type", "application/json");
        }
        let sent = match body {
            Some(body) => self.agent.run(request.body(body.to_owned()).unwrap()),
            None => self.agent.run(request.body(()).unwrap()),
        };
        let mut reply = sent.unwrap();
        Reply {
            status: reply.status().as_u16(),
            headers: reply.headers().clone(),
            bytes: reply.body_mut().read_to_vec().unwrap(),
        }
    }

    /// Stops the service and starts it again on the same folder. All that it only had in memory is gone.
    pub(crate) fn restart(&mut self) {
        self.diary.stop();
        let mut made = None;
        let (address, server) = listen(true, |address| {
            self.config.hosts.push(address.to_string());
            let service = build(&self.config).unwrap();
            let app = service.app;
            made = Some((
                service.refresher,
                Arc::clone(&app.playback),
                service.ahead,
                service.diary,
            ));
            web::router(app)
        });
        let (refresher, playback, ahead, diary) = made.unwrap();
        self.refresher = refresher;
        self.playback = playback;
        self.ahead = ahead;
        self.diary = diary;
        self.address = address;
        self._servers[0] = server;
    }

    /// The same device again, as it goes on after a restart.
    pub(crate) fn device(&self, header: &str) -> Device<'_> {
        Device {
            couch: self,
            header: header.to_owned(),
        }
    }

    /// Connects a device to a household, the way an app does.
    pub(crate) fn connect(&self, household: &str) -> Device<'_> {
        self.connect_named(household, "TV")
    }

    pub(crate) fn connect_named(&self, household: &str, name: &str) -> Device<'_> {
        let code = self.refresher.library.keep.new_code(household).unwrap();
        let reply = self.send(
            "POST",
            "/api/connect",
            &[],
            Some(&json!({ "code": code, "name": name }).to_string()),
        );
        assert_eq!(reply.status, 200, "{}", reply.text());
        Device {
            couch: self,
            header: format!("Bearer {}", reply.json()["token"].as_str().unwrap()),
        }
    }

    /// Makes the copies of a profile look old, so the next page wants new ones.
    pub(crate) fn age(&self, profile: &str) {
        let connection = rusqlite::Connection::open(self.state_dir.join("couch.db")).unwrap();
        connection.busy_timeout(Duration::from_secs(5)).unwrap();
        let changed = connection
            .execute(
                "UPDATE profile_part SET made_at = 1000 WHERE profile_id = ?1 AND part = 'watch'",
                [profile],
            )
            .unwrap();
        assert_eq!(changed, 1);
    }

    /// Waits for the rows that are made after the first page.
    pub(crate) fn wait_for_all_rows(&self, profile: &str) {
        for _ in 0..200 {
            let rows = self.refresher.library.rows(profile).unwrap();
            if rows.is_some_and(|rows| rows.body.is_current()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("the rows were never finished");
    }

    pub(crate) fn wait_for_live_tasks(&self) {
        assert!(
            self.refresher
                .tasks
                .wait_for_prefix("tv-guides", Duration::from_secs(10)),
            "tv-guides task never finished"
        );
        assert!(
            self.refresher
                .tasks
                .wait_for_prefix("live:", Duration::from_secs(10)),
            "live refresh tasks never finished"
        );
    }
}

pub(crate) struct Device<'couch> {
    couch: &'couch Couch,
    pub header: String,
}

impl Device<'_> {
    pub(crate) fn send(&self, method: &str, path: &str, body: Option<&str>) -> Reply {
        self.couch
            .send(method, path, &[("authorization", &self.header)], body)
    }

    pub(crate) fn get(&self, path: &str) -> Reply {
        self.send("GET", path, None)
    }

    pub(crate) fn page(&self, path: &str) -> Value {
        let reply = self.get(path);
        assert_eq!(reply.status, 200, "{path}: {}", reply.text());
        reply.json()
    }
}
