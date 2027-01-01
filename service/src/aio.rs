//! Reads the AIOStreams server through its Jellyfin-compatible API. Never writes to it: this file sends
//! GET requests and sign-ins, and nothing else.
//!
//! Two habits of that server matter here:
//! - `GET /Items/{id}` for a movie or episode starts a search for streams. So one title is asked for as a
//!   list, `/Items?Ids=`, with `Fields` set. That never starts a search.
//! - Its answers can hold signed links to streams all the same. So only the fields named below are read,
//!   and no answer is ever logged or kept whole.
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use subtitle_timing::{Bytes, ReadError};

use crate::{
    config::{Config, Household, Secret},
    diary::{Diary, OutwardKind},
    error::{SourceError, SourceResult},
    fetch::{
        Condition, Fetcher, HeaderProbe, Limits, RangeReader, RedirectReply, Reply, Request,
        TestMediaRoutes, encoded, locked, probe_headers_only, url_host,
    },
    keep::Keep,
    log::note,
    title::{Kind, TICKS_PER_MINUTE, is_item_id},
    tmdb::TmdbKey,
};

const JSON_BYTES_MAX: u64 = 16 * 1024 * 1024;
const LOGO_BYTES_MAX: u64 = 4 * 1024 * 1024;
const PROFILES_MAX: usize = 20;
const HISTORY_PAGE: usize = 200;
/// 10,000 rows. Enough for years, and an end to a cursor that goes round.
const HISTORY_PAGES_MAX: usize = 50;
const IDS_PER_REQUEST: usize = 50;
const LIVE_CHANNELS_PAGE: usize = 500;
const LIVE_CHANNELS_PAGES_MAX: usize = 400;
const LIVE_CHANNELS_MAX: usize = 40_000;
const LIVE_CHANNEL_NAME_CHARS_MAX: usize = 300;
const LIVE_CHANNEL_GROUPS_MAX: usize = 8;
const LIVE_CHANNEL_GROUP_CHARS_MAX: usize = 200;
const LIVE_LOGO_TAG_CHARS_MAX: usize = 200;
const LIVE_CHANNEL_NUMBER_CHARS_MAX: usize = 64;
const LIVE_CHANNEL_ID_CHARS_MAX: usize = 128;
const LIVE_PROGRAMS_CHUNK: usize = 60;
const SIGN_IN_PAUSE: Duration = Duration::from_secs(120);
/// Upstream allows 10 sign-ins in 5 minutes, for everything that reaches it from the same address. So we stay
/// well below that, and keep some for a person who is waiting. A session is kept until upstream refuses it.
const SIGN_IN_WINDOW: Duration = Duration::from_secs(300);
const SIGN_IN_WAIT_MAX: Duration = Duration::from_hours(1);
const SIGN_INS_MAX: usize = 7;
const SIGN_INS_UNASKED_MAX: usize = 4;
/// A video this short that is also under a quarter of the title's length is a notice, not the title.
const NOTICE_LENGTH_MAX_MS: f64 = 10.0 * 60_000.0;
const TICKS_PER_MS: f64 = 10_000.0;

/// One person at AIOStreams.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    /// Ours, such as `base` or `base-kids`. The only id that leaves this service.
    pub id: String,
    pub household: String,
    pub name: String,
    /// Upstream's name for it inside the household. Empty for the owner.
    pub source_name: String,
    /// Upstream's user id. For an owner this is also the sign-in name, so it stays inside.
    pub source_user: String,
    /// Behind a PIN upstream. We do not go around that.
    pub is_locked: bool,
    /// The household hid this person in AIOStreams. `None` while that was never read.
    #[serde(default)]
    pub is_hidden: Option<bool>,
}

const PUBLIC_BASE_URL_TTL: Duration = Duration::from_mins(10);
/// No film is this small. AIOStreams' notice videos are 18 to 32 KB.
const NOTICE_BYTES_MAX: u64 = 1024 * 1024;
/// Enough of a file to see `ftyp`, the mark of an MP4, at byte 4.
const FILE_START_BYTES: u64 = 8;

/// What a play address gives: a film, or one of AIOStreams' notice videos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamProbe {
    /// Real media, or no answer in time.
    Film,
    /// The notice `/static/downloading.mp4`: the source is still fetching the file.
    Downloading,
    /// Any other `/static/...` notice (or `404`/`410`).
    Broken,
}

type CachedPublicBaseUrl = Option<(Option<String>, Instant)>;
type CachedNoticeSize = Option<(Option<u64>, Instant)>;

pub struct Aio {
    fetcher: Fetcher,
    /// Separate quick local fetcher for `/api/v1/status` and `/api/v1/user`.
    api_fetcher: Fetcher,
    base_url: String,
    /// Where films may come from, see `Config::stream_hosts`.
    stream_hosts: Vec<String>,
    households: Vec<Household>,
    keep: Arc<Keep>,
    sessions: Mutex<HashMap<String, Session>>,
    sign_ins: Mutex<Vec<Instant>>,
    /// Upstream said so.
    no_sign_in_until: Mutex<Option<Instant>>,
    /// One sign-in at a time, so two requests of one profile share it.
    signing_in: Mutex<()>,
    /// AIOStreams' own public `baseUrl` learned from `/api/v1/status`.
    public_base_url: Mutex<CachedPublicBaseUrl>,
    /// How many bytes AIOStreams' "still downloading" notice has.
    downloading_notice_size: Mutex<CachedNoticeSize>,
    test_routes: Mutex<Option<TestMediaRoutes>>,
    diary: OnceLock<Arc<Diary>>,
}

enum Session {
    Open(Secret),
    RefusedAt(Instant),
}

/// The part of an item that this service uses.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Item {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(rename = "Type")]
    pub item_type: String,
    #[serde(default)]
    provider_ids: HashMap<String, Value>,
    pub series_id: Option<String>,
    #[serde(default)]
    pub series_name: Option<String>,
    pub index_number: Option<u32>,
    pub parent_index_number: Option<u32>,
    pub run_time_ticks: Option<i64>,
    pub overview: Option<String>,
    pub premiere_date: Option<String>,
    pub production_year: Option<u32>,
    pub path: Option<String>,
    pub collection_type: Option<String>,
    pub user_data: Option<UserData>,
    #[serde(rename = "aiostreams")]
    pub aiostreams: Option<Extension>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct UserData {
    #[serde(default)]
    pub playback_position_ticks: i64,
    pub played_percentage: Option<f64>,
    #[serde(default)]
    pub played: bool,
    #[serde(default)]
    pub play_count: u32,
    pub last_played_date: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Extension {
    pub show_watched_at: Option<String>,
    #[serde(default)]
    pub genre_required: bool,
}

/// AIOStreams plays a clip of its own when a film is not there yet or cannot be had. The clip is no film.
pub fn is_notice_length(played_ms: Option<u64>, title_ms: Option<u64>) -> bool {
    played_ms
        .zip(title_ms)
        .is_some_and(|(played, title)| is_notice(played as f64, title as f64))
}

fn is_notice(played_ms: f64, title_ms: f64) -> bool {
    played_ms < NOTICE_LENGTH_MAX_MS && played_ms < title_ms / 4.0
}

impl Item {
    /// Whether the place in this title was left in such a clip, by an app that took it for the film: 47 seconds of
    /// a clip of two minutes are kept as 39% of the film. The seconds and the part tell how long the thing was.
    pub fn is_place_in_notice(&self) -> bool {
        self.user_data
            .as_ref()
            .zip(self.length_ms())
            .is_some_and(|(user, title_ms)| {
                let watched_ms = user.playback_position_ticks as f64 / TICKS_PER_MS;
                let part = user.played_percentage.unwrap_or(0.0) / 100.0;
                watched_ms > 0.0 && part > 0.0 && is_notice(watched_ms / part, title_ms)
            })
    }

    fn length_ms(&self) -> Option<f64> {
        self.run_time_ticks.map(|ticks| ticks as f64 / TICKS_PER_MS)
    }

    pub fn kind(&self) -> Option<Kind> {
        match self.item_type.as_str() {
            "Movie" => Some(Kind::Movie),
            "Series" => Some(Kind::Series),
            _ => None,
        }
    }

    pub fn provider(&self, site: &str) -> Option<String> {
        match self.provider_ids.get(site)? {
            Value::String(text) if !text.is_empty() => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        }
    }

    pub fn minutes(&self) -> Option<u32> {
        let minutes = (self.run_time_ticks? + TICKS_PER_MINUTE / 2) / TICKS_PER_MINUTE;
        u32::try_from(minutes).ok().filter(|minutes| *minutes > 0)
    }
}

/// One line of what a profile watched.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryRow {
    #[serde(default)]
    pub played: bool,
    #[serde(default)]
    pub play_count: u32,
    #[serde(default)]
    pub position_ms: f64,
    #[serde(default)]
    pub duration_ms: f64,
    pub last_played_at: Option<f64>,
    pub sort_at: Option<f64>,
    pub item: Item,
}

impl HistoryRow {
    /// Somebody only saw the clip that plays while a film is not there, see `Item::is_place_in_notice`.
    pub fn is_of_notice(&self) -> bool {
        !self.played && self.is_place_in_notice()
    }

    /// The last thing played was that clip, also when the film itself was watched to the end before.
    pub fn is_place_in_notice(&self) -> bool {
        self.duration_ms > 0.0
            && self
                .item
                .length_ms()
                .is_some_and(|title_ms| is_notice(self.duration_ms, title_ms))
    }
}

#[derive(Deserialize)]
struct HistoryPage {
    items: Vec<Value>,
    cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ItemPage {
    items: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct LiveChannelsPage {
    items: LiveChannelList,
    total_record_count: Option<usize>,
}

struct LiveChannelList {
    received: usize,
    items: Vec<LiveChannelItem>,
}

/// One entry of a long list. An odd one is left out; it never costs the whole list.
#[derive(Deserialize)]
#[serde(untagged)]
enum Entry<Item> {
    Good(Item),
    Odd(serde::de::IgnoredAny),
}

impl<Item> Entry<Item> {
    fn good(self) -> Option<Item> {
        match self {
            Self::Good(item) => Some(item),
            Self::Odd(serde::de::IgnoredAny) => None,
        }
    }
}

impl<'de> Deserialize<'de> for LiveChannelList {
    fn deserialize<Des: serde::Deserializer<'de>>(deserializer: Des) -> Result<Self, Des::Error> {
        struct ListVisitor;

        impl<'de> serde::de::Visitor<'de> for ListVisitor {
            type Value = LiveChannelList;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a sequence of live channels")
            }

            fn visit_seq<Seq: serde::de::SeqAccess<'de>>(
                self,
                mut seq: Seq,
            ) -> Result<Self::Value, Seq::Error> {
                let mut received = 0_usize;
                let mut items = Vec::new();
                while let Some(entry) = seq.next_element::<Entry<LiveChannelItem>>()? {
                    received = received.saturating_add(1);
                    if let Some(item) = entry.good()
                        && items.len() < LIVE_CHANNELS_MAX
                        && is_item_id(&item.id)
                    {
                        items.push(item);
                    }
                }
                Ok(LiveChannelList { received, items })
            }
        }

        deserializer.deserialize_seq(ListVisitor)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct LiveProgramsPage {
    items: Vec<Entry<LiveProgramItem>>,
}

fn truncate_str(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => text.get(..byte_idx).unwrap_or(text).to_owned(),
        None => text.to_owned(),
    }
}

fn truncate_string(mut text: String, max_chars: usize) -> String {
    if let Some((byte_idx, _)) = text.char_indices().nth(max_chars) {
        text.truncate(byte_idx);
        text.shrink_to_fit();
    }
    text
}

struct BoundedText<const MAX: usize>(String);

impl<'de, const MAX: usize> Deserialize<'de> for BoundedText<MAX> {
    fn deserialize<Des: serde::Deserializer<'de>>(deserializer: Des) -> Result<Self, Des::Error> {
        struct TextVisitor<const LIMIT: usize>;

        impl<const LIMIT: usize> serde::de::Visitor<'_> for TextVisitor<LIMIT> {
            type Value = BoundedText<LIMIT>;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a string")
            }

            fn visit_str<ErrType: serde::de::Error>(
                self,
                val: &str,
            ) -> Result<Self::Value, ErrType> {
                Ok(BoundedText(truncate_str(val, LIMIT)))
            }

            fn visit_string<ErrType: serde::de::Error>(
                self,
                val: String,
            ) -> Result<Self::Value, ErrType> {
                Ok(BoundedText(truncate_string(val, LIMIT)))
            }
        }

        deserializer.deserialize_string(TextVisitor::<MAX>)
    }
}

fn deserialize_live_id<'de, Des: serde::Deserializer<'de>>(
    deserializer: Des,
) -> Result<String, Des::Error> {
    Ok(
        Option::<BoundedText<LIVE_CHANNEL_ID_CHARS_MAX>>::deserialize(deserializer)?
            .map_or_else(String::new, |text| text.0),
    )
}

fn deserialize_live_name<'de, Des: serde::Deserializer<'de>>(
    deserializer: Des,
) -> Result<String, Des::Error> {
    Ok(
        Option::<BoundedText<LIVE_CHANNEL_NAME_CHARS_MAX>>::deserialize(deserializer)?
            .map_or_else(String::new, |text| text.0),
    )
}

fn deserialize_live_number<'de, Des: serde::Deserializer<'de>>(
    deserializer: Des,
) -> Result<Option<String>, Des::Error> {
    Ok(
        Option::<BoundedText<LIVE_CHANNEL_NUMBER_CHARS_MAX>>::deserialize(deserializer)?
            .map(|text| text.0),
    )
}

fn deserialize_live_genres<'de, Des: serde::Deserializer<'de>>(
    deserializer: Des,
) -> Result<Vec<String>, Des::Error> {
    struct BoundedGenres(Vec<String>);

    impl<'de> Deserialize<'de> for BoundedGenres {
        fn deserialize<Inner: serde::Deserializer<'de>>(
            deserializer: Inner,
        ) -> Result<Self, Inner::Error> {
            struct GenresVisitor;

            impl<'de> serde::de::Visitor<'de> for GenresVisitor {
                type Value = BoundedGenres;

                fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    formatter.write_str("a sequence of group names")
                }

                fn visit_seq<Seq: serde::de::SeqAccess<'de>>(
                    self,
                    mut seq: Seq,
                ) -> Result<Self::Value, Seq::Error> {
                    let mut groups = Vec::new();
                    while groups.len() < LIVE_CHANNEL_GROUPS_MAX {
                        let Some(entry) = seq
                            .next_element::<Option<BoundedText<LIVE_CHANNEL_GROUP_CHARS_MAX>>>()?
                        else {
                            return Ok(BoundedGenres(groups));
                        };
                        if let Some(text) = entry {
                            groups.push(text.0);
                        }
                    }
                    // Skip remaining entries without allocating strings past the per-channel cap.
                    while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                    Ok(BoundedGenres(groups))
                }
            }

            deserializer.deserialize_seq(GenresVisitor)
        }
    }

    Ok(Option::<BoundedGenres>::deserialize(deserializer)?.map_or_else(Vec::new, |list| list.0))
}

type ImageTags = HashMap<String, String>;

fn deserialize_live_image_tags<'de, Des: serde::Deserializer<'de>>(
    deserializer: Des,
) -> Result<ImageTags, Des::Error> {
    enum LogoTagKey {
        Primary,
        Other,
    }

    impl<'de> Deserialize<'de> for LogoTagKey {
        fn deserialize<Inner: serde::Deserializer<'de>>(
            deserializer: Inner,
        ) -> Result<Self, Inner::Error> {
            struct KeyVisitor;

            impl serde::de::Visitor<'_> for KeyVisitor {
                type Value = LogoTagKey;

                fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    formatter.write_str("an image tag key")
                }

                fn visit_str<ErrType: serde::de::Error>(
                    self,
                    val: &str,
                ) -> Result<Self::Value, ErrType> {
                    if val == "Primary" {
                        Ok(LogoTagKey::Primary)
                    } else {
                        Ok(LogoTagKey::Other)
                    }
                }
            }

            deserializer.deserialize_str(KeyVisitor)
        }
    }

    struct BoundedLogoTags(HashMap<String, String>);

    impl<'de> Deserialize<'de> for BoundedLogoTags {
        fn deserialize<Inner: serde::Deserializer<'de>>(
            deserializer: Inner,
        ) -> Result<Self, Inner::Error> {
            struct TagsVisitor;

            impl<'de> serde::de::Visitor<'de> for TagsVisitor {
                type Value = BoundedLogoTags;

                fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    formatter.write_str("an image tag map")
                }

                fn visit_map<Map: serde::de::MapAccess<'de>>(
                    self,
                    mut map: Map,
                ) -> Result<Self::Value, Map::Error> {
                    let mut tags = HashMap::new();
                    while let Some(key) = map.next_key::<LogoTagKey>()? {
                        match key {
                            LogoTagKey::Primary => {
                                if let Some(tag) = map
                                    .next_value::<Option<BoundedText<LIVE_LOGO_TAG_CHARS_MAX>>>()?
                                {
                                    tags.reserve(1);
                                    tags.insert("Primary".to_owned(), tag.0);
                                }
                            }
                            LogoTagKey::Other => {
                                map.next_value::<serde::de::IgnoredAny>()?;
                            }
                        }
                    }
                    Ok(BoundedLogoTags(tags))
                }
            }

            deserializer.deserialize_map(TagsVisitor)
        }
    }

    Ok(Option::<BoundedLogoTags>::deserialize(deserializer)?
        .map_or_else(HashMap::new, |tags| tags.0))
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct LiveInfo {
    #[serde(default)]
    is_enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct LiveChannelItem {
    #[serde(default, deserialize_with = "deserialize_live_id")]
    pub id: String,
    #[serde(default, deserialize_with = "deserialize_live_name")]
    pub name: String,
    #[serde(default, deserialize_with = "deserialize_live_genres")]
    pub genres: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_live_number")]
    pub channel_number: Option<String>,
    #[serde(default, deserialize_with = "deserialize_live_number")]
    pub number: Option<String>,
    #[serde(default, deserialize_with = "deserialize_live_image_tags")]
    pub image_tags: HashMap<String, String>,
    pub current_program: Option<LiveProgramItem>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct LiveProgramItem {
    #[serde(default)]
    pub channel_id: String,
    #[serde(default)]
    pub name: String,
    pub overview: Option<String>,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
}

pub enum LogoAnswer {
    Bytes(Vec<u8>),
    Redirect(String),
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SignedIn {
    access_token: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawUser {
    id: String,
    name: String,
    enable_auto_login: Option<bool>,
    #[serde(rename = "aiostreams")]
    aiostreams: Option<RawUserExtension>,
}

#[derive(Deserialize)]
struct RawUserExtension {
    #[serde(default)]
    profile: String,
}

impl Aio {
    pub fn new(config: &Config, keep: Arc<Keep>, limits: Limits) -> Self {
        Self {
            fetcher: Fetcher::new(limits),
            api_fetcher: Fetcher::new(Limits {
                at_once: 4,
                spacing: Duration::from_millis(10),
                timeout: Duration::from_secs(5),
                tries: 1,
                retry_wait: Duration::from_secs(1),
            }),
            base_url: config.aio_url.clone(),
            stream_hosts: config.stream_hosts.clone(),
            households: config.households.clone(),
            keep,
            sessions: Mutex::new(HashMap::new()),
            sign_ins: Mutex::new(Vec::new()),
            no_sign_in_until: Mutex::new(None),
            signing_in: Mutex::new(()),
            public_base_url: Mutex::new(None),
            downloading_notice_size: Mutex::new(None),
            test_routes: Mutex::new(None),
            diary: OnceLock::new(),
        }
    }

    pub fn attach_diary(&self, diary: Arc<Diary>) {
        self.fetcher
            .attach_diary(Arc::clone(&diary), OutwardKind::Aiostreams);
        drop(self.diary.set(diary));
    }

    /// Root URL of AIOStreams (without the `/jellyfin` mount suffix).
    pub fn api_root(&self) -> &str {
        let trimmed = self.base_url.trim_end_matches('/');
        trimmed.strip_suffix("/jellyfin").unwrap_or(trimmed)
    }

    /// Reads AIOStreams' own public `baseUrl` from `/api/v1/status` (cached for 10 minutes).
    fn public_base_url(&self) -> Option<String> {
        if let Some((cached, at)) = locked(&self.public_base_url).as_ref()
            && at.elapsed() < PUBLIC_BASE_URL_TTL
        {
            return cached.clone();
        }
        let url = format!("{}/api/v1/status", self.api_root());
        let request = Request::Get {
            url: &url,
            header: ("accept", "application/json"),
            user_agent: None,
        };
        let found = self
            .api_fetcher
            .send_no_pause(&request, 256 * 1024)
            .ok()
            .filter(|reply| reply.status == 200)
            .and_then(|reply| serde_json::from_slice::<RawStatusReply>(&reply.body).ok())
            .and_then(|parsed| parsed.data)
            .and_then(|data| data.settings)
            .and_then(|settings| settings.base_url)
            .map(|text| text.trim().trim_end_matches('/').to_owned())
            .filter(|text| !text.is_empty());
        let value = found.or_else(|| {
            let root = self.api_root();
            (!root.is_empty()).then(|| root.to_owned())
        });
        *locked(&self.public_base_url) = Some((value.clone(), Instant::now()));
        value
    }

    #[doc(hidden)]
    pub fn set_test_routes(&self, routes: TestMediaRoutes) {
        *locked(&self.test_routes) = Some(routes);
    }

    /// Looks at a play address before a player gets it. On AIOStreams' own host the redirect tells
    /// what it is. A stream proxy in between follows that redirect itself, so there the file tells.
    pub fn probe_stream_url(&self, stream_url: &str, timeout: Duration) -> StreamProbe {
        let Some(public_base) = self.public_base_url() else {
            return StreamProbe::Film;
        };
        match local_api_probe_url(self.api_root(), &public_base, stream_url) {
            Some(local_url) => {
                classify_probe(&probe_headers_only(&local_url, timeout), &public_base)
            }
            None => self.probe_file(stream_url, timeout),
        }
    }

    /// An MP4 of less than a megabyte is a notice, and its size says which one.
    fn probe_file(&self, stream_url: &str, timeout: Duration) -> StreamProbe {
        let reader = RangeReader::with_test_routes(
            stream_url.to_owned(),
            Vec::new(),
            &self.stream_hosts,
            FILE_START_BYTES,
            timeout,
            locked(&self.test_routes).clone(),
        );
        match reader.read(0, FILE_START_BYTES, Instant::now() + timeout) {
            Ok(part) => match part.total_size {
                Some(size)
                    if size < NOTICE_BYTES_MAX
                        && part.bytes.get(4..8) == Some(b"ftyp".as_slice()) =>
                {
                    if Some(size) == self.downloading_notice_size() {
                        StreamProbe::Downloading
                    } else {
                        StreamProbe::Broken
                    }
                }
                _ => StreamProbe::Film,
            },
            Err(ReadError::HttpStatus(404 | 410)) => StreamProbe::Broken,
            Err(_) => StreamProbe::Film,
        }
    }

    fn downloading_notice_size(&self) -> Option<u64> {
        if let Some((cached, at)) = locked(&self.downloading_notice_size).as_ref()
            && cached.is_some()
            && at.elapsed() < PUBLIC_BASE_URL_TTL
        {
            return *cached;
        }
        let url = format!("{}/static/downloading.mp4", self.api_root());
        let request = Request::Get {
            url: &url,
            header: ("accept", "video/mp4"),
            user_agent: None,
        };
        let size = self
            .api_fetcher
            .send_no_pause(&request, NOTICE_BYTES_MAX)
            .ok()
            .filter(|reply| reply.status == 200)
            .and_then(|reply| u64::try_from(reply.body.len()).ok());
        *locked(&self.downloading_notice_size) = Some((size, Instant::now()));
        size
    }

    /// The household's own configuration, from AIOStreams' `GET /api/v1/user` with the household's
    /// own name and password. Read when needed; never stored, logged, or echoed.
    fn user_config(&self, household_label: &str) -> Option<RawUserApiConfig> {
        let household = self
            .households
            .iter()
            .find(|entry| entry.label == household_label)?;
        let password = household.password.clone().or_else(|| {
            let loaded = self.keep.password(&household.label).ok().flatten()?;
            if let Some(diary) = self.diary.get() {
                diary.register_secret(loaded.expose());
            }
            Some(loaded)
        })?;
        let raw_creds = format!("{}:{}", household.user.expose(), password.expose());
        let auth_header = format!("Basic {}", encode_base64(raw_creds.as_bytes()));
        let url = format!("{}/api/v1/user", self.api_root());
        let request = Request::Get {
            url: &url,
            header: ("authorization", &auth_header),
            user_agent: None,
        };
        let reply = self
            .api_fetcher
            .send_no_pause(&request, 512 * 1024)
            .ok()
            .filter(|reply| reply.status == 200)?;
        let parsed: RawUserApiReply = serde_json::from_slice(&reply.body).ok()?;
        parsed.data?.user_data
    }

    /// Who the household hid in AIOStreams, by upstream's name for the profile (empty for the
    /// household's own account). `None` when that could not be read.
    pub fn hidden_people(&self, household_label: &str) -> Option<HashSet<String>> {
        let people = self.user_config(household_label)?.profiles;
        Some(
            people
                .unwrap_or_default()
                .into_iter()
                .filter(|person| person.hidden == Some(true))
                .map(|person| person.id)
                .collect(),
        )
    }

    /// The household's own TMDB key, for in-memory use. A key that AIOStreams has for everybody is not in here.
    pub fn tmdb_key(&self, household_label: &str) -> HouseholdKey {
        let Some(config) = self.user_config(household_label) else {
            return HouseholdKey::Unread;
        };
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let key = TmdbKey::token(&text(&config.tmdb_access_token))
            .or_else(|| TmdbKey::short(&text(&config.tmdb_api_key)));
        let Some(key) = key else {
            return HouseholdKey::Nothing;
        };
        if let Some(diary) = self.diary.get() {
            diary.register_secret(key.expose());
        }
        HouseholdKey::Key(key)
    }

    pub fn limits() -> Limits {
        Limits {
            at_once: 2,
            spacing: Duration::from_millis(20),
            timeout: Duration::from_secs(20),
            tries: 2,
            retry_wait: Duration::from_secs(1),
        }
    }

    pub fn condition(&self) -> Condition {
        self.fetcher.condition()
    }

    pub fn last_error(&self) -> Option<SourceError> {
        self.fetcher.last_error()
    }

    /// Before the profiles are known: the owner of the household's account.
    pub fn owner(label: &str) -> Profile {
        Profile {
            id: label.to_owned(),
            household: label.to_owned(),
            name: String::new(),
            source_name: String::new(),
            source_user: String::new(),
            is_locked: false,
            is_hidden: None,
        }
    }

    fn device_header(profile: &Profile, token: Option<&Secret>) -> String {
        let header = format!(
            r#"MediaBrowser Client="Couch", Device="Couch service", DeviceId="couch-{}", Version="0.1""#,
            profile.id
        );
        match token {
            Some(token) => format!(r#"{header}, Token="{}""#, encoded(token.expose())),
            None => header,
        }
    }

    fn household(&self, profile: &Profile) -> SourceResult<&Household> {
        let mut households = self.households.iter();
        households
            .find(|household| household.label == profile.household)
            .ok_or(SourceError::NoPassword)
    }

    /// Whether a device that calls itself `user_agent` may show the Live TV of this household.
    pub fn shows_live_on(&self, label: &str, user_agent: &str) -> bool {
        self.households
            .iter()
            .find(|household| household.label == label)
            .and_then(|household| household.live_tv_only_on.as_deref())
            .is_none_or(|only| user_agent.to_ascii_lowercase().contains(only))
    }

    /// What to sign in as. Also what a session belongs to, because our own ids may one day mean someone else.
    fn sign_in_name(&self, profile: &Profile) -> SourceResult<String> {
        let user = self.household(profile)?.user.expose();
        Ok(if profile.source_name.is_empty() {
            user.to_owned()
        } else {
            format!("{user}/{}", profile.source_name)
        })
    }

    fn sign_in(&self, profile: &Profile, name: &str) -> SourceResult<Secret> {
        let household = self.household(profile)?;
        let added = || {
            let loaded = self.keep.password(&household.label).ok().flatten()?;
            if let Some(diary) = self.diary.get() {
                diary.register_secret(loaded.expose());
            }
            Some(loaded)
        };
        let password = household
            .password
            .clone()
            .or_else(added)
            .ok_or(SourceError::NoPassword)?;
        let body = serde_json::to_vec(&json!({ "Username": name, "Pw": password.expose() }))
            .map_err(|_| SourceError::SignInRefused)?;
        let url = format!("{}/Users/AuthenticateByName", self.base_url);
        let header = Self::device_header(profile, None);
        let request = Request::Post {
            url: &url,
            header: ("authorization", &header),
            user_agent: household.user_agent.as_deref(),
            json: &body,
        };
        locked(&self.sign_ins).push(Instant::now());
        let reply = match self.fetcher.send_up_to(&request, JSON_BYTES_MAX, 1) {
            Err(SourceError::SlowDown(asked)) => {
                // Someone else at this address may have used them up.
                let wait = asked.unwrap_or(SIGN_IN_WINDOW).min(SIGN_IN_WAIT_MAX);
                *locked(&self.no_sign_in_until) = Some(Instant::now() + wait);
                return Err(SourceError::SlowDown(asked));
            }
            reply => reply?,
        };
        if reply.status == 401 {
            return Err(SourceError::SignInRefused);
        }
        let signed_in: SignedIn = self.decoded(&reply)?;
        Ok(Secret::new(signed_in.access_token))
    }

    /// Whether this profile can be read now, without using up the sign-ins that a waiting person may need.
    pub fn is_ready_unasked(&self, profile: &Profile) -> bool {
        let Ok(name) = self.sign_in_name(profile) else {
            return false;
        };
        matches!(self.known_session(&name), Some(Ok(_))) || self.may_sign_in(SIGN_INS_UNASKED_MAX)
    }

    fn may_sign_in(&self, sign_ins_max: usize) -> bool {
        if locked(&self.no_sign_in_until).is_some_and(|until| until > Instant::now()) {
            return false;
        }
        let mut sign_ins = locked(&self.sign_ins);
        sign_ins.retain(|at| at.elapsed() < SIGN_IN_WINDOW);
        sign_ins.len() < sign_ins_max
    }

    /// None when a sign-in may be tried. A token stays good across restarts, so the kept one is used first.
    fn known_session(&self, name: &str) -> Option<SourceResult<Secret>> {
        let mut sessions = locked(&self.sessions);
        match sessions.get(name) {
            Some(Session::Open(token)) => return Some(Ok(token.clone())),
            Some(Session::RefusedAt(at)) => {
                return (at.elapsed() < SIGN_IN_PAUSE).then_some(Err(SourceError::SignInRefused));
            }
            None => {}
        }
        // A file that cannot be read now costs one sign-in more.
        let token = self.keep.session(name).ok().flatten()?;
        if let Some(diary) = self.diary.get() {
            diary.register_secret(token.expose());
        }
        sessions.insert(name.to_owned(), Session::Open(token.clone()));
        Some(Ok(token))
    }

    fn token(&self, profile: &Profile) -> SourceResult<Secret> {
        let name = self.sign_in_name(profile)?;
        if let Some(known) = self.known_session(&name) {
            return known;
        }
        let _turn = locked(&self.signing_in);
        if let Some(known) = self.known_session(&name) {
            return known;
        }
        if !self.may_sign_in(SIGN_INS_MAX) {
            return Err(SourceError::Paused);
        }
        let outcome = self.sign_in(profile, &name);
        let session = match &outcome {
            Ok(token) => {
                if let Some(diary) = self.diary.get() {
                    diary.register_secret(token.expose());
                }
                if let Err(error) = self.keep.save_session(&profile.household, &name, token) {
                    note(&format!("aiostreams: cannot keep a session: {error}"));
                }
                Session::Open(token.clone())
            }
            Err(SourceError::SignInRefused) => Session::RefusedAt(Instant::now()),
            Err(_) => return outcome,
        };
        locked(&self.sessions).insert(name, session);
        outcome
    }

    /// Upstream no longer takes this token. Another request may have replaced it already.
    fn forget_session(&self, profile: &Profile, refused: &Secret) -> SourceResult<()> {
        let name = self.sign_in_name(profile)?;
        let mut sessions = locked(&self.sessions);
        if matches!(sessions.get(&name), Some(Session::Open(token)) if token.expose() == refused.expose())
        {
            sessions.remove(&name);
            if let Err(error) = self.keep.forget_session(&name) {
                note(&format!("aiostreams: cannot forget a session: {error}"));
            }
        }
        Ok(())
    }

    /// `path` holds only our own words and checked ids, `query` only encoded values.
    fn read<Answer: DeserializeOwned>(
        &self,
        profile: &Profile,
        path: &str,
        query: &str,
    ) -> SourceResult<Answer> {
        self.read_as(profile, path, query, None)
    }

    fn read_as<Answer: DeserializeOwned>(
        &self,
        profile: &Profile,
        path: &str,
        query: &str,
        outward_kind: Option<OutwardKind>,
    ) -> SourceResult<Answer> {
        let reply = self.send_inner(
            &self.fetcher,
            profile,
            "GET",
            path,
            query,
            None,
            JSON_BYTES_MAX,
            true,
            outward_kind,
        )?;
        self.decoded(&reply)
    }

    /// Sends one authenticated request through `fetcher`, refreshing the session once on 401.
    /// Writes and stream searches call this only from `playback.rs`.
    pub(crate) fn send_with(
        &self,
        fetcher: &Fetcher,
        profile: &Profile,
        method: &str,
        path: &str,
        query: &str,
        json: Option<&[u8]>,
        bytes_max: u64,
    ) -> SourceResult<Reply> {
        self.send_inner(
            fetcher, profile, method, path, query, json, bytes_max, true, None,
        )
    }

    /// Like `send_with`, without tripping `fetcher`'s circuit breaker on upstream 5xx errors
    /// (used when probing Live TV channel fallbacks so one dead channel never pauses others).
    pub(crate) fn send_probe(
        &self,
        fetcher: &Fetcher,
        profile: &Profile,
        method: &str,
        path: &str,
        query: &str,
        json: Option<&[u8]>,
        bytes_max: u64,
    ) -> SourceResult<Reply> {
        self.send_inner(
            fetcher, profile, method, path, query, json, bytes_max, false, None,
        )
    }

    fn send_inner(
        &self,
        fetcher: &Fetcher,
        profile: &Profile,
        method: &str,
        path: &str,
        query: &str,
        json: Option<&[u8]>,
        bytes_max: u64,
        count_failures: bool,
        outward_kind: Option<OutwardKind>,
    ) -> SourceResult<Reply> {
        if profile.is_locked {
            return Err(SourceError::SignInRefused);
        }
        let url = if query.is_empty() {
            format!("{}{path}", self.base_url)
        } else {
            format!("{}{path}?{query}", self.base_url)
        };
        let user_agent = self.household(profile)?.user_agent.as_deref();
        for _ in 0..2 {
            let token = self.token(profile)?;
            let header = Self::device_header(profile, Some(&token));
            let request = match method {
                "GET" => Request::Get {
                    url: &url,
                    header: ("authorization", &header),
                    user_agent,
                },
                "POST" => Request::Post {
                    url: &url,
                    header: ("authorization", &header),
                    user_agent,
                    json: json.unwrap_or(b"{}"),
                },
                "DELETE" => Request::Delete {
                    url: &url,
                    header: ("authorization", &header),
                    user_agent,
                },
                _ => return Err(SourceError::Nonsense),
            };
            let reply = if count_failures {
                match outward_kind {
                    Some(kind) => fetcher.send_as(&request, bytes_max, kind)?,
                    None => fetcher.send(&request, bytes_max)?,
                }
            } else {
                fetcher.send_no_pause(&request, bytes_max)?
            };
            if reply.status != 401 {
                return Ok(reply);
            }
            self.forget_session(profile, &token)?;
        }
        Err(SourceError::SignInRefused)
    }

    /// Substrings that must never appear (case-insensitively) inside a stream URL handed to an app:
    /// `apikey=`, the household's account name/UUID, the profile's upstream user id, and the raw or
    /// URL-encoded session token.
    pub(crate) fn forbidden_url_parts(&self, profile: &Profile) -> Vec<String> {
        let mut parts = vec!["apikey=".to_owned()];
        let mut push_secret = |raw: &str| {
            if raw.len() < 4 {
                return;
            }
            let enc = encoded(raw);
            if !parts.iter().any(|held| held.eq_ignore_ascii_case(raw)) {
                parts.push(raw.to_owned());
            }
            if !parts.iter().any(|held| held.eq_ignore_ascii_case(&enc)) {
                parts.push(enc);
            }
        };
        if let Ok(household) = self.household(profile) {
            push_secret(household.user.expose());
        }
        if !profile.source_user.is_empty() {
            push_secret(&profile.source_user);
        }
        if let Ok(name) = self.sign_in_name(profile)
            && let Some(Ok(token)) = self.known_session(&name)
        {
            push_secret(token.expose());
        }
        parts
    }

    fn decoded<Answer: DeserializeOwned>(&self, reply: &Reply) -> SourceResult<Answer> {
        serde_json::from_slice(&reply.body).map_err(|_| self.fetcher.report_nonsense())
    }

    fn items(&self, profile: &Profile, path: &str, query: &str) -> SourceResult<Vec<Item>> {
        let page: ItemPage = self.read(profile, path, query)?;
        // One odd item does not spoil the list.
        Ok(page
            .items
            .into_iter()
            .filter_map(|raw| Item::deserialize(raw).ok())
            .collect())
    }

    pub fn profiles(&self, label: &str) -> SourceResult<Vec<Profile>> {
        let raw: Vec<RawUser> = self.read(&Self::owner(label), "/Users", "")?;
        let mut found: Vec<Profile> = Vec::new();
        for user in raw.into_iter().take(PROFILES_MAX) {
            let source_name = user
                .aiostreams
                .map(|extension| extension.profile)
                .unwrap_or_default();
            let id = profile_id(label, &source_name, &found);
            found.push(Profile {
                id,
                household: label.to_owned(),
                name: crate::diary::ingest::clean_display_text(&user.name)
                    .trim()
                    .chars()
                    .take(60)
                    .collect(),
                source_name,
                source_user: user.id,
                is_locked: user.enable_auto_login == Some(false),
                is_hidden: None,
            });
        }
        if found.is_empty() {
            return Err(self.fetcher.report_nonsense());
        }
        Ok(found)
    }

    /// Movies and episodes that were started and not finished, latest first.
    pub fn resume(&self, profile: &Profile) -> SourceResult<Vec<Item>> {
        self.items(
            profile,
            "/UserItems/Resume",
            "Limit=50&MediaTypes=Video&Fields=ProviderIds",
        )
    }

    /// The episode after the last one watched, for each series.
    pub fn next_up(&self, profile: &Profile) -> SourceResult<Vec<Item>> {
        self.items(
            profile,
            "/Shows/NextUp",
            "Limit=50&EnableResumable=false&Fields=ProviderIds",
        )
    }

    pub fn favourites(&self, profile: &Profile) -> SourceResult<Vec<Item>> {
        self.items(
            profile,
            "/Items",
            "Filters=IsFavorite&Recursive=true&IncludeItemTypes=Movie,Series&Limit=200&Fields=ProviderIds",
        )
    }

    /// Everything the profile watched or started, latest first.
    pub fn history(&self, profile: &Profile) -> SourceResult<Vec<HistoryRow>> {
        let mut rows = Vec::new();
        let mut cursor = String::new();
        for _ in 0..HISTORY_PAGES_MAX {
            // An owner's session could read everyone's history, so this always names one user.
            let user = encoded(&profile.source_user);
            let from = if cursor.is_empty() {
                String::new()
            } else {
                format!("&cursor={}", encoded(&cursor))
            };
            let query = format!("userId={user}&limit={HISTORY_PAGE}{from}");
            let page: HistoryPage = self.read(profile, "/AIOStreams/History", &query)?;
            rows.extend(
                page.items
                    .into_iter()
                    .filter_map(|raw| HistoryRow::deserialize(raw).ok()),
            );
            match page.cursor {
                Some(next) if next != cursor => cursor = next,
                _ => break,
            }
        }
        Ok(rows)
    }

    /// The lists that the household's addons offer, without those made by a language model.
    pub fn catalogues(&self, profile: &Profile) -> SourceResult<Vec<Item>> {
        let mut views = self.items(profile, "/UserViews", "")?;
        views.retain(|view| {
            let path = view.path.as_deref().unwrap_or("");
            let has_titles = matches!(view.collection_type.as_deref(), Some("movies" | "tvshows"));
            let needs_genre = view
                .aiostreams
                .as_ref()
                .is_some_and(|extension| extension.genre_required);
            has_titles && !needs_genre && !path.contains("aisearch") && is_item_id(&view.id)
        });
        Ok(views)
    }

    pub fn catalogue(&self, profile: &Profile, view_id: &str) -> SourceResult<Vec<Item>> {
        self.items(
            profile,
            "/Items",
            &format!(
                "ParentId={}&Limit=40&EnableTotalRecordCount=false&Fields=ProviderIds",
                encoded(view_id)
            ),
        )
    }

    /// Details of titles by their ids. Never starts a search for streams.
    pub fn details(&self, profile: &Profile, item_ids: &[String]) -> SourceResult<Vec<Item>> {
        let mut found = Vec::new();
        for some in item_ids.chunks(IDS_PER_REQUEST) {
            let ids = some
                .iter()
                .filter(|id| is_item_id(id))
                .cloned()
                .collect::<Vec<_>>();
            if !ids.is_empty() {
                found.extend(self.items(
                    profile,
                    "/Items",
                    &format!("Ids={}&Fields=ProviderIds", ids.join(",")),
                )?);
            }
        }
        Ok(found)
    }

    pub fn similar(&self, profile: &Profile, item_id: &str) -> SourceResult<Vec<Item>> {
        self.items(
            profile,
            &format!("/Items/{}/Similar", checked(item_id)?),
            "Limit=50&Fields=ProviderIds",
        )
    }

    /// All episodes of a series, seasons included.
    pub fn episodes(&self, profile: &Profile, item_id: &str) -> SourceResult<Vec<Item>> {
        self.items(
            profile,
            &format!("/Shows/{}/Episodes", checked(item_id)?),
            "Fields=Overview",
        )
    }

    /// Whether this household has any Live TV channels at AIOStreams.
    pub fn live_tv_enabled(&self, profile: &Profile) -> SourceResult<bool> {
        let info: LiveInfo = self.read_as(profile, "/LiveTv/Info", "", Some(OutwardKind::Guide))?;
        Ok(info.is_enabled)
    }

    /// Every Live TV channel of a household, paged until `TotalRecordCount` is reached (or a
    /// short page when no total is given), capped at 400 requests and 40,000 channels.
    pub fn live_channels(&self, profile: &Profile) -> SourceResult<Vec<LiveChannelItem>> {
        let mut channels = Vec::new();
        let mut start = 0_usize;
        let mut expected_total: Option<usize> = None;
        for _ in 0..LIVE_CHANNELS_PAGES_MAX {
            if channels.len() >= LIVE_CHANNELS_MAX {
                break;
            }
            let query =
                format!("StartIndex={start}&Limit={LIVE_CHANNELS_PAGE}&AddCurrentProgram=false");
            let page: LiveChannelsPage = self.read_as(
                profile,
                "/LiveTv/Channels",
                &query,
                Some(OutwardKind::Guide),
            )?;
            let total = page.total_record_count.or(expected_total);
            expected_total = total;
            let got = page.items.received;
            if got == 0 {
                if total.is_some_and(|count| start < count) {
                    return Err(SourceError::Nonsense);
                }
                break;
            }
            let room = LIVE_CHANNELS_MAX.saturating_sub(channels.len());
            channels.extend(page.items.items.into_iter().take(room));
            start = start.saturating_add(got);
            if channels.len() >= LIVE_CHANNELS_MAX {
                break;
            }
            let is_done = match total {
                Some(count) => start >= count,
                None => got < LIVE_CHANNELS_PAGE,
            };
            if is_done {
                break;
            }
        }
        Ok(channels)
    }

    /// Programmes for these channels in the given ISO-8601 window, 60 channel ids at a time.
    pub fn live_programs(
        &self,
        profile: &Profile,
        channel_ids: &[String],
        from_iso: &str,
        to_iso: &str,
    ) -> SourceResult<Vec<LiveProgramItem>> {
        let mut found = Vec::new();
        for chunk in channel_ids.chunks(LIVE_PROGRAMS_CHUNK) {
            let ids: Vec<&str> = chunk
                .iter()
                .map(String::as_str)
                .filter(|id| is_item_id(id))
                .collect();
            if ids.is_empty() {
                continue;
            }
            let query = format!(
                "ChannelIds={}&MinEndDate={}&MaxStartDate={}",
                ids.join(","),
                encoded(from_iso),
                encoded(to_iso),
            );
            let page: LiveProgramsPage = self.read_as(
                profile,
                "/LiveTv/Programs",
                &query,
                Some(OutwardKind::Guide),
            )?;
            found.extend(page.items.into_iter().filter_map(Entry::good));
        }
        Ok(found)
    }

    /// Asks AIOStreams for a channel logo without following redirects, so `images.rs` can check
    /// the target host and refuse internal network addresses before fetching.
    pub fn live_logo(
        &self,
        profile: &Profile,
        item_id: &str,
        tag: &str,
    ) -> SourceResult<LogoAnswer> {
        if profile.is_locked {
            return Err(SourceError::SignInRefused);
        }
        let item_id = checked(item_id)?;
        let query = if tag.is_empty() {
            String::new()
        } else {
            format!("tag={}", encoded(tag))
        };
        let url = if query.is_empty() {
            format!("{}/Items/{item_id}/Images/Primary", self.base_url)
        } else {
            format!("{}/Items/{item_id}/Images/Primary?{query}", self.base_url)
        };
        let user_agent = self.household(profile)?.user_agent.as_deref();
        for _ in 0..2 {
            let token = self.token(profile)?;
            let header = Self::device_header(profile, Some(&token));
            let request = Request::Get {
                url: &url,
                header: ("authorization", &header),
                user_agent,
            };
            match self.fetcher.send_or_redirect_as(
                &request,
                LOGO_BYTES_MAX,
                Some(OutwardKind::Logos),
            )? {
                RedirectReply::Redirect(location) => return Ok(LogoAnswer::Redirect(location)),
                RedirectReply::Body(reply) if reply.status == 401 => {
                    self.forget_session(profile, &token)?;
                }
                RedirectReply::Body(reply) => return Ok(LogoAnswer::Bytes(reply.body)),
            }
        }
        Err(SourceError::SignInRefused)
    }
}

fn checked(item_id: &str) -> SourceResult<&str> {
    is_item_id(item_id)
        .then_some(item_id)
        .ok_or(SourceError::NotFound)
}

#[derive(Deserialize)]
struct RawStatusReply {
    data: Option<RawStatusData>,
}

#[derive(Deserialize)]
struct RawStatusData {
    settings: Option<RawStatusSettings>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStatusSettings {
    base_url: Option<String>,
}

#[derive(Deserialize)]
struct RawUserApiReply {
    data: Option<RawUserApiData>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawUserApiData {
    user_data: Option<RawUserApiConfig>,
}

#[derive(Deserialize)]
struct RawUserApiConfig {
    profiles: Option<Vec<RawUserApiPerson>>,
    #[serde(default, rename = "tmdbAccessToken")]
    tmdb_access_token: Value,
    #[serde(default, rename = "tmdbApiKey")]
    tmdb_api_key: Value,
}

/// What a household has in AIOStreams to ask TMDB with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HouseholdKey {
    /// Its settings could not be read this time.
    Unread,
    Nothing,
    Key(TmdbKey),
}

#[derive(Deserialize)]
struct RawUserApiPerson {
    /// Empty for the household's own account.
    #[serde(default)]
    id: String,
    hidden: Option<bool>,
}

/// If `stream_url` points to `public_base`'s host with path `/api/v1/...`, returns the matching
/// local AIOStreams URL `{aio_root}/api/v1/...`. Returns `None` for every other host or path.
fn local_api_probe_url(aio_root: &str, public_base: &str, stream_url: &str) -> Option<String> {
    let public_host = url_host(public_base)?;
    let stream_host = url_host(stream_url)?;
    if public_host != stream_host {
        return None;
    }
    let (_, after_scheme) = stream_url.split_once("://")?;
    let slash_pos = after_scheme.find('/')?;
    let path_and_more = after_scheme.get(slash_pos..)?;
    let path_and_query = path_and_more.split('#').next().unwrap_or(path_and_more);
    let base_path = public_base
        .split_once("://")
        .and_then(|(_, rest)| rest.find('/').and_then(|pos| rest.get(pos..)))
        .map_or("", |path| path.trim_end_matches('/'));
    let relative = if base_path.is_empty() {
        path_and_query
    } else {
        path_and_query.strip_prefix(base_path)?
    };
    if !relative.starts_with("/api/v1/") {
        return None;
    }
    Some(format!("{aio_root}{relative}"))
}

fn classify_probe(probe: &HeaderProbe, public_base: &str) -> StreamProbe {
    match probe {
        HeaderProbe::Redirect(_, location) => {
            if let Some(static_file) = static_notice_file(location, public_base) {
                if static_file.eq_ignore_ascii_case("downloading.mp4") {
                    StreamProbe::Downloading
                } else {
                    StreamProbe::Broken
                }
            } else {
                StreamProbe::Film
            }
        }
        HeaderProbe::Status(400 | 404 | 410) => StreamProbe::Broken,
        HeaderProbe::Status(_) | HeaderProbe::TimedOutOrUnreachable => StreamProbe::Film,
    }
}

/// If `location` points into `/static/<file>` (relative or on `public_base`), returns `<file>`.
fn static_notice_file<'loc>(location: &'loc str, public_base: &str) -> Option<&'loc str> {
    let without_frag = location.split(['?', '#']).next().unwrap_or(location);
    let path = if let Some((_, after_scheme)) = without_frag.split_once("://") {
        let public_host = url_host(public_base)?;
        let loc_host = url_host(without_frag)?;
        if public_host != loc_host {
            return None;
        }
        let slash = after_scheme.find('/')?;
        after_scheme.get(slash..)?
    } else {
        without_frag
    };
    let base_path = public_base
        .split_once("://")
        .and_then(|(_, rest)| rest.find('/').and_then(|pos| rest.get(pos..)))
        .map_or("", |prefix| prefix.trim_end_matches('/'));
    let relative = if base_path.is_empty() {
        path
    } else {
        path.strip_prefix(base_path).unwrap_or(path)
    };
    relative
        .strip_prefix("/static/")
        .filter(|file| !file.is_empty())
}

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = u32::from(chunk.first().copied().unwrap_or(0));
        let second = u32::from(chunk.get(1).copied().unwrap_or(0));
        let third = u32::from(chunk.get(2).copied().unwrap_or(0));
        let triple = (first << 16) | (second << 8) | third;
        let pick = |shift: u32| -> char {
            let idx = ((triple >> shift) & 0x3f) as usize;
            char::from(TABLE.get(idx).copied().unwrap_or(b'A'))
        };
        out.push(pick(18));
        out.push(pick(12));
        if chunk.len() > 1 {
            out.push(pick(6));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(pick(0));
        } else {
            out.push('=');
        }
    }
    out
}

/// `base` for the owner, `base-kids` for the others, `base-kids-2` when two names look the same.
fn profile_id(label: &str, source_name: &str, taken: &[Profile]) -> String {
    let plain: String = source_name
        .to_lowercase()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(24)
        .collect();
    let wanted = match (source_name.is_empty(), plain.is_empty()) {
        (true, _) => label.to_owned(),
        (false, true) => format!("{label}-profile"),
        (false, false) => format!("{label}-{plain}"),
    };
    let is_taken = |id: &str| taken.iter().any(|profile| profile.id == id);
    if !is_taken(&wanted) {
        return wanted;
    }
    let mut number = 2;
    loop {
        let id = format!("{wanted}-{number}");
        if !is_taken(&id) {
            return id;
        }
        number += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_links_in_an_item_are_never_kept() {
        let raw = json!({
            "Id": "a112010000000f504cffffffff000000", "Name": "A", "Type": "Movie",
            "ProviderIds": { "Tmdb": 1_003_596, "Imdb": "tt1" }, "RunTimeTicks": 91_200_000_000_i64,
            "MediaSources": [{ "Path": "https://relay.example/_token_secret/x" }],
        });
        let item = Item::deserialize(raw).unwrap();
        assert!(!format!("{item:?}").contains("_token_"));
        assert_eq!(item.provider("Tmdb").as_deref(), Some("1003596"));
        assert_eq!(item.minutes(), Some(152));
    }

    #[test]
    fn profile_ids_are_plain_and_different() {
        let mut taken = Vec::new();
        for (source_name, id) in [
            ("", "home"),
            ("Kids!", "home-kids"),
            ("kids", "home-kids-2"),
            ("ü", "home-profile"),
        ] {
            assert_eq!(profile_id("home", source_name, &taken), id);
            taken.push(Profile {
                id: id.into(),
                ..Aio::owner("home")
            });
        }
    }

    #[test]
    fn probes_only_aiostreams_api_v1_urls_and_classifies_static_redirects() {
        assert_eq!(
            local_api_probe_url(
                "http://127.0.0.1:3000",
                "https://aio.example",
                "https://aio.example/api/v1/debrid/playback/abc/def?x=1"
            )
            .as_deref(),
            Some("http://127.0.0.1:3000/api/v1/debrid/playback/abc/def?x=1")
        );
        // Other hosts and non-/api/v1/ paths are never asked.
        assert!(
            local_api_probe_url(
                "http://127.0.0.1:3000",
                "https://aio.example",
                "https://cdn.example/api/v1/debrid/playback/abc"
            )
            .is_none()
        );
        assert!(
            local_api_probe_url(
                "http://127.0.0.1:3000",
                "https://aio.example",
                "https://aio.example/other/video.mkv"
            )
            .is_none()
        );

        assert_eq!(
            classify_probe(
                &HeaderProbe::Redirect(307, "/static/downloading.mp4".to_owned()),
                "https://aio.example"
            ),
            StreamProbe::Downloading
        );
        assert_eq!(
            classify_probe(
                &HeaderProbe::Redirect(
                    307,
                    "https://aio.example/static/unavailable.mp4".to_owned()
                ),
                "https://aio.example"
            ),
            StreamProbe::Broken
        );
        assert_eq!(
            classify_probe(
                &HeaderProbe::Redirect(307, "https://cdn.files.example/movie.mkv".to_owned()),
                "https://aio.example"
            ),
            StreamProbe::Film
        );
        assert_eq!(
            classify_probe(&HeaderProbe::Status(200), "https://aio.example"),
            StreamProbe::Film
        );
        assert_eq!(
            classify_probe(&HeaderProbe::Status(206), "https://aio.example"),
            StreamProbe::Film
        );
        assert_eq!(
            classify_probe(&HeaderProbe::TimedOutOrUnreachable, "https://aio.example"),
            StreamProbe::Film
        );
        assert_eq!(
            encode_base64(b"uuid-home:pretend-password-7"),
            "dXVpZC1ob21lOnByZXRlbmQtcGFzc3dvcmQtNw=="
        );
    }
}
