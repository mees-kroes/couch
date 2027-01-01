//! Official Live TV channel lists, programme guides and settings (`COUCH_TV_GUIDES`).
//!
//! One shared copy per country is kept in `couch.db` and in memory (`Arc` snapshots),
//! never fetched on page requests. Only HTTPS (in production), public addresses, explicit
//! `hosts`, and no redirects are allowed.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    io::Read,
    path::Path,
    sync::{
        Arc, Mutex, OnceLock, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use jiff::Timestamp;
use ring::digest;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    config::{ConfigError, is_valid_public_host},
    diary::{Diary, OutwardKind, ingest::clean_display_text},
    error::SourceError,
    fetch::{ConditionalReply, PublicClient, TestMediaRoutes, is_allowed_host_url, locked},
    lineup::{
        CHANNEL_NUMBER_MAX, CountryRules, LineupRules, OfficialChannel, is_valid_channel_number,
        name_key,
    },
    live::{NAME_CHARS_MAX, Programme, ProgrammeText, is_country_code, short_hex},
    log::note,
    store::{Store, gunzip_json},
};

/// Maximum size of the `COUCH_TV_GUIDES` JSON file (1 MiB).
pub const TV_GUIDES_FILE_BYTES_MAX: u64 = 1024 * 1024;
const OFFICIAL_JSON_BYTES_MAX: u64 = 16 * 1024 * 1024;
const OFFICIAL_FETCH_TIMEOUT: Duration = Duration::from_secs(20);
const OFFICIAL_CHANNELS_EVERY_MS: i64 = 12 * 3_600_000;
const OFFICIAL_EVENTS_EVERY_MS: i64 = 15 * 60_000;
const NEXT_BLOCK_LEAD_SECS: i64 = 5 * 3600;
const DEFAULT_RETRY_WAIT_MS: i64 = 5 * 60_000;
/// How long channels wait for official lists that were never read, and how often they look.
const FIRST_ROUND_WAIT: Duration = Duration::from_secs(60);
const FIRST_ROUND_LOOK: Duration = Duration::from_millis(50);
const ENDED_KEEP_MS: i64 = 3_600_000;
const OFFICIAL_DROP_GRACE_MS: i64 = 3 * 86_400_000;
const OFFICIAL_ID_CHARS_MAX: usize = 128;
const SUFFIX_CHARS_MAX: usize = 256;
const PROGRAMS_PER_OFFICIAL_CHANNEL_MAX: usize = 200;
/// Shorter names (`W`) say too little to share a logo between countries.
const NAMESAKE_KEY_CHARS_MIN: usize = 3;

/// True when `past_ms` is not in the future and less than `span_ms` ago.
/// A stored moment in the future (after a clock step back) counts as due.
const fn is_within(now_ms: i64, past_ms: i64, span_ms: i64) -> bool {
    let elapsed = now_ms.saturating_sub(past_ms);
    elapsed >= 0 && elapsed < span_ms
}

/// Official channel ids may not contain `:`, so `CC:<id>` can only ever denote a borrowed id.
fn is_valid_official_id(id: &str) -> bool {
    !id.is_empty()
        && id.chars().count() <= OFFICIAL_ID_CHARS_MAX
        && !id.chars().any(char::is_control)
        && !id.contains(':')
}

fn expected_channels_key(cfg: &CountryGuideConfig) -> Option<&str> {
    cfg.known
        .is_empty()
        .then_some(cfg.channels.as_deref())
        .flatten()
}

fn known_ids_hash(known: &BTreeMap<String, String>) -> String {
    let mut joined = String::new();
    for id in known.keys() {
        joined.push_str(id);
        joined.push('\n');
    }
    short_hex(&joined, 8)
}

fn events_block_url(template: &str, block_start: i64) -> Option<String> {
    let stamp = format_block_start(block_start)?;
    Some(template.replace("{start}", &stamp))
}

/// Storage key for one country's event block: plain block URL without `known`, or block URL plus
/// `#` and a short hash of the sorted `known` ids so changing `known` invalidates stored blocks.
fn events_store_key(cfg: &CountryGuideConfig, block_start: i64) -> Option<String> {
    let template = cfg.events.as_deref()?;
    let base = events_block_url(template, block_start)?;
    if cfg.known.is_empty() {
        Some(base)
    } else {
        Some(format!("{base}#{}", known_ids_hash(&cfg.known)))
    }
}

const fn default_event_hours() -> u32 {
    6
}

const fn default_official_numbers() -> bool {
    true
}

/// Validated settings from `COUCH_TV_GUIDES`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct TvGuidesConfig {
    pub countries: BTreeMap<String, CountryGuideConfig>,
    pub prefixes: BTreeMap<String, String>,
}

/// Validated per-country settings inside `COUCH_TV_GUIDES`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CountryGuideConfig {
    pub channels: Option<String>,
    /// Official ids with their names, for a company that does publish its guide and pictures but no
    /// list (instead of `channels`).
    pub known: BTreeMap<String, String>,
    /// Where the live picture of a `known` channel stands, with `{id}` in it.
    pub picture: Option<String>,
    /// Official id to official id: a channel without a live picture of its own shows the one of
    /// another (the same channel of another region).
    pub pictures: BTreeMap<String, String>,
    pub events: Option<String>,
    pub event_hours: u32,
    pub small_picture: String,
    pub large_picture: String,
    pub hosts: Vec<String>,
    pub official_numbers: bool,
    pub aliases: BTreeMap<String, Vec<String>>,
    pub numbers: BTreeMap<String, u32>,
}

impl Default for CountryGuideConfig {
    fn default() -> Self {
        Self {
            channels: None,
            known: BTreeMap::new(),
            picture: None,
            pictures: BTreeMap::new(),
            events: None,
            event_hours: default_event_hours(),
            small_picture: String::new(),
            large_picture: String::new(),
            hosts: Vec::new(),
            official_numbers: default_official_numbers(),
            aliases: BTreeMap::new(),
            numbers: BTreeMap::new(),
        }
    }
}

impl TvGuidesConfig {
    pub fn is_empty(&self) -> bool {
        self.countries.is_empty() && self.prefixes.is_empty()
    }

    /// Deterministic SHA-256 hex digest of the canonical settings, used to refresh household lineups
    /// immediately whenever the settings file changes.
    pub fn fingerprint(&self) -> String {
        match serde_json::to_vec(self) {
            Ok(bytes) => sha256_hex(&bytes),
            Err(error) => {
                note(&format!("tv guides: cannot fingerprint settings: {error}"));
                String::new()
            }
        }
    }

    /// True when `country` has an official `events` guide configured.
    pub fn has_official_events(&self, country: &str) -> bool {
        self.countries
            .get(country)
            .is_some_and(|entry| entry.events.is_some())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTvGuidesConfig {
    #[serde(default)]
    countries: BTreeMap<String, RawCountryGuideConfig>,
    #[serde(default)]
    prefixes: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCountryGuideConfig {
    #[serde(default)]
    channels: Option<String>,
    #[serde(default)]
    known: BTreeMap<String, String>,
    #[serde(default)]
    picture: Option<String>,
    #[serde(default)]
    pictures: BTreeMap<String, String>,
    #[serde(default)]
    events: Option<String>,
    #[serde(default = "default_event_hours")]
    event_hours: u32,
    #[serde(default)]
    small_picture: String,
    #[serde(default)]
    large_picture: String,
    #[serde(default)]
    hosts: Vec<String>,
    #[serde(default = "default_official_numbers")]
    official_numbers: bool,
    #[serde(default)]
    aliases: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    numbers: BTreeMap<String, u32>,
}

/// Reads and validates `COUCH_TV_GUIDES` (at most 1 MB, `deny_unknown_fields`, HTTPS + public hosts only).
pub fn load_tv_guides_file(path: &Path) -> Result<TvGuidesConfig, ConfigError> {
    let file = fs::File::open(path).map_err(|_| ConfigError::File("COUCH_TV_GUIDES"))?;
    let meta = file
        .metadata()
        .map_err(|_| ConfigError::File("COUCH_TV_GUIDES"))?;
    if meta.len() > TV_GUIDES_FILE_BYTES_MAX {
        return Err(ConfigError::TvGuides(
            "settings file is larger than 1 MB".to_owned(),
        ));
    }
    let mut bytes = Vec::new();
    file.take(TV_GUIDES_FILE_BYTES_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ConfigError::File("COUCH_TV_GUIDES"))?;
    if bytes.len() as u64 > TV_GUIDES_FILE_BYTES_MAX {
        return Err(ConfigError::TvGuides(
            "settings file is larger than 1 MB".to_owned(),
        ));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| ConfigError::TvGuides("settings file must be valid UTF-8".to_owned()))?;
    parse_tv_guides(&text).map_err(ConfigError::TvGuides)
}

/// Parses and validates the JSON body of `COUCH_TV_GUIDES`.
pub fn parse_tv_guides(text: &str) -> Result<TvGuidesConfig, String> {
    if text.len() as u64 > TV_GUIDES_FILE_BYTES_MAX {
        return Err("settings file is larger than 1 MB".to_owned());
    }
    let raw: RawTvGuidesConfig =
        serde_json::from_str(text).map_err(|error| format!("invalid JSON: {error}"))?;
    let mut countries = BTreeMap::new();
    for (country, entry) in raw.countries {
        if !is_country_code(&country) {
            return Err(format!(
                "country key '{country}' must be two uppercase ASCII letters"
            ));
        }
        let validated = validate_country(&country, entry)?;
        countries.insert(country, validated);
    }
    let mut prefixes = BTreeMap::new();
    for (prefix, list) in raw.prefixes {
        let valid_prefix = !prefix.is_empty()
            && prefix.len() <= 16
            && prefix
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit());
        if !valid_prefix {
            return Err(format!(
                "prefix '{prefix}' must be 1 to 16 uppercase ASCII letters or digits"
            ));
        }
        if !is_country_code(&list) {
            return Err(format!(
                "prefix '{prefix}' target '{list}' must be two uppercase ASCII letters"
            ));
        }
        prefixes.insert(prefix, list);
    }
    Ok(TvGuidesConfig {
        countries,
        prefixes,
    })
}

fn validate_country(
    country: &str,
    raw: RawCountryGuideConfig,
) -> Result<CountryGuideConfig, String> {
    if raw.event_hours == 0 || raw.event_hours > 24 || !24_u32.is_multiple_of(raw.event_hours) {
        return Err(format!(
            "{country}: event_hours must divide 24 (1, 2, 3, 4, 6, 8, 12 or 24)"
        ));
    }
    let mut hosts = Vec::new();
    for raw_host in raw.hosts {
        let host = raw_host.trim().trim_end_matches('.').to_ascii_lowercase();
        if !is_valid_public_host(&host) {
            return Err(format!(
                "{country}: host '{raw_host}' is not a valid public domain name"
            ));
        }
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    let channels = match raw.channels {
        Some(url) => {
            let trimmed = url.trim().to_owned();
            validate_https_url(country, "channels", &trimmed, &hosts)?;
            Some(trimmed)
        }
        None => None,
    };
    let events = match raw.events {
        Some(template) => {
            let trimmed = template.trim().to_owned();
            if !trimmed.contains("{start}") {
                return Err(format!(
                    "{country}: events URL must contain the {{start}} placeholder"
                ));
            }
            let sample = trimmed.replace("{start}", "20260101000000");
            validate_https_url(country, "events", &sample, &hosts)?;
            Some(trimmed)
        }
        None => None,
    };
    validate_known(country, &raw.known)?;
    if channels.is_some() && !raw.known.is_empty() {
        return Err(format!("{country}: either 'channels' or 'known', not both"));
    }
    let picture = match raw.picture {
        Some(template) => {
            let trimmed = template.trim().to_owned();
            if raw.known.is_empty() || !trimmed.contains("{id}") {
                return Err(format!(
                    "{country}: picture URL goes with 'known' and must contain the {{id}} placeholder"
                ));
            }
            validate_https_url(country, "picture", &trimmed.replace("{id}", "x"), &hosts)?;
            Some(trimmed)
        }
        None => None,
    };
    for (id, other) in &raw.pictures {
        for official_id in [id, other] {
            if !is_valid_official_id(official_id.trim()) {
                return Err(format!("{country}: pictures has an empty or invalid id"));
            }
        }
    }
    validate_picture_suffix(country, "small_picture", &raw.small_picture)?;
    validate_picture_suffix(country, "large_picture", &raw.large_picture)?;
    for (official_id, alias_list) in &raw.aliases {
        if !is_valid_official_id(official_id.trim()) {
            return Err(format!("{country}: aliases key is empty or invalid"));
        }
        for alias in alias_list {
            if alias.trim().is_empty()
                || alias.chars().count() > NAME_CHARS_MAX
                || alias.chars().any(char::is_control)
            {
                return Err(format!(
                    "{country}: alias for '{official_id}' is empty or invalid"
                ));
            }
        }
    }
    for (name, &number) in &raw.numbers {
        if name.trim().is_empty()
            || name.chars().count() > NAME_CHARS_MAX
            || name.chars().any(char::is_control)
        {
            return Err(format!("{country}: numbers name is empty or invalid"));
        }
        if !is_valid_channel_number(number) {
            return Err(format!(
                "{country}: channel number must be between 1 and {CHANNEL_NUMBER_MAX}"
            ));
        }
    }
    Ok(CountryGuideConfig {
        channels,
        known: raw.known,
        picture,
        pictures: raw.pictures,
        events,
        event_hours: raw.event_hours,
        small_picture: raw.small_picture,
        large_picture: raw.large_picture,
        hosts,
        official_numbers: raw.official_numbers,
        aliases: raw.aliases,
        numbers: raw.numbers,
    })
}

/// The ids go into addresses, so only letters, digits, `-` and `_` (never `:`).
fn validate_known(country: &str, known: &BTreeMap<String, String>) -> Result<(), String> {
    for (official_id, name) in known {
        if official_id.contains(':') {
            return Err(format!(
                "{country}: known id '{official_id}' may not contain ':'"
            ));
        }
        let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
        if official_id.is_empty()
            || official_id.len() > OFFICIAL_ID_CHARS_MAX
            || !official_id.bytes().all(is_plain)
        {
            return Err(format!("{country}: known id '{official_id}' is invalid"));
        }
        if name.trim().is_empty()
            || name.chars().count() > NAME_CHARS_MAX
            || name.chars().any(char::is_control)
        {
            return Err(format!(
                "{country}: name of known id '{official_id}' is empty or invalid"
            ));
        }
    }
    Ok(())
}

fn validate_https_url(
    country: &str,
    field: &str,
    url: &str,
    hosts: &[String],
) -> Result<(), String> {
    if url.is_empty() || url.len() > 2048 || url.bytes().any(|byte| byte <= b' ' || byte == 0x7f) {
        return Err(format!("{country}: {field} URL is empty or malformed"));
    }
    if !url.starts_with("https://") {
        return Err(format!("{country}: {field} URL must use https"));
    }
    if !is_allowed_host_url(url, hosts, true) {
        return Err(format!(
            "{country}: {field} URL must be a public address whose host is listed in hosts"
        ));
    }
    Ok(())
}

fn validate_picture_suffix(country: &str, field: &str, suffix: &str) -> Result<(), String> {
    if suffix.is_empty() {
        return Ok(());
    }
    if suffix.len() > SUFFIX_CHARS_MAX
        || suffix.bytes().any(|byte| byte <= b' ' || byte == 0x7f)
        || suffix.contains("://")
        || suffix.contains('@')
        || suffix.contains('#')
        || suffix.contains("..")
    {
        return Err(format!("{country}: {field} suffix is invalid"));
    }
    if !matches!(
        suffix.as_bytes().first(),
        Some(b'?' | b'&' | b'/' | b'.' | b'-' | b'_')
    ) {
        return Err(format!(
            "{country}: {field} suffix must start with '?', '&', '/', '.', '-', or '_'"
        ));
    }
    Ok(())
}

/// One parsed entry from a country's official channel list (stored in `tv_official_channels`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfficialChannelRecord {
    pub id: String,
    pub name: String,
    pub number: Option<u32>,
    pub genres: Vec<String>,
    pub is_adult: bool,
    pub is_hidden: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_stream: Option<String>,
    /// The address of its own logo, drawn for a dark screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
}

/// Where an official channel's own logo comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfficialLogo {
    pub url: String,
    pub hosts: Vec<String>,
}

/// The name a client asks an official logo by: another address is another file.
fn official_logo_file(url: &str) -> String {
    format!("live{}.png", short_hex(&format!("official-logo|{url}"), 12))
}

/// What is needed to fetch a live screenshot for one channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LivePictureTarget {
    pub base_url: String,
    pub small_suffix: String,
    pub large_suffix: String,
    pub hosts: Vec<String>,
}

pub type OfficialKey = (String, String);
/// Programmes per official channel id for one country.
pub type CountryPrograms = HashMap<String, Vec<Programme>>;
type ChannelEventMap = HashMap<String, Vec<StoredOfficialEvent>>;
type CountryEventMap = HashMap<String, ChannelEventMap>;

/// Immutable in-memory snapshot of all configured countries' official channel lists.
#[derive(Debug, Clone, Default)]
pub struct OfficialChannelsSnapshot {
    pub by_country: BTreeMap<String, Vec<OfficialChannelRecord>>,
    pub by_key: HashMap<OfficialKey, OfficialChannelRecord>,
    pub fingerprint: String,
    /// The country and the address of every official logo, by the file a client asks for.
    logo_sources: HashMap<String, (String, String)>,
    /// The logo files of a name, by country.
    logos_by_name: HashMap<String, BTreeMap<String, String>>,
}

impl OfficialChannelsSnapshot {
    pub fn from_map(by_country: BTreeMap<String, Vec<OfficialChannelRecord>>) -> Self {
        let mut by_key = HashMap::new();
        let mut logo_sources = HashMap::new();
        let mut logos_by_name: HashMap<String, BTreeMap<String, String>> = HashMap::new();
        for (country, list) in &by_country {
            for record in list {
                by_key.insert((country.clone(), record.id.clone()), record.clone());
                let Some(url) = record.logo.as_ref().filter(|_| !record.is_adult) else {
                    continue;
                };
                let file = official_logo_file(url);
                logo_sources
                    .entry(file.clone())
                    .or_insert_with(|| (country.clone(), url.clone()));
                let key = name_key(&record.name);
                if key.chars().count() >= NAMESAKE_KEY_CHARS_MIN {
                    logos_by_name
                        .entry(key)
                        .or_default()
                        .entry(country.clone())
                        .or_insert(file);
                }
            }
        }
        let fingerprint = match serde_json::to_vec(&by_country) {
            Ok(bytes) => sha256_hex(&bytes),
            Err(error) => {
                note(&format!("tv guides: cannot fingerprint channels: {error}"));
                String::new()
            }
        };
        Self {
            by_country,
            by_key,
            fingerprint,
            logo_sources,
            logos_by_name,
        }
    }

    /// The file of the official logo a channel wears: its own (`official` is its country and id), or that of
    /// the one called `name` elsewhere, in `own_country` first. The same brand looks the same everywhere.
    pub fn logo_file(
        &self,
        official: Option<(&str, &str)>,
        name: Option<&str>,
        own_country: &str,
    ) -> Option<String> {
        let record = official.and_then(|(country, id)| self.get(country, id));
        if let Some(record) = record {
            if record.is_adult {
                return None;
            }
            if let Some(url) = &record.logo {
                return Some(official_logo_file(url));
            }
        }
        let namesakes = self.logos_by_name.get(&name_key(name?))?;
        namesakes
            .get(own_country)
            .or_else(|| namesakes.values().next())
            .cloned()
    }

    pub fn get(&self, country: &str, official_id: &str) -> Option<&OfficialChannelRecord> {
        self.by_key
            .get(&(country.to_owned(), official_id.to_owned()))
    }
}

/// One parsed event kept per block in `tv_official_events`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StoredOfficialEvent {
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    episode: Option<String>,
    start_ms: i64,
    end_ms: i64,
    #[serde(default)]
    is_placeholder: bool,
}

/// Sorted programmes of one official channel alongside pre-normalized search text.
#[derive(Debug, Clone, Default)]
pub struct OfficialChannelPrograms {
    pub items: Vec<Programme>,
    pub text: Vec<ProgrammeText>,
}

impl OfficialChannelPrograms {
    pub fn new(items: Vec<Programme>) -> Self {
        let text = items.iter().map(ProgrammeText::from_programme).collect();
        Self { items, text }
    }
}

/// Immutable in-memory snapshot of merged official programmes across active blocks.
#[derive(Debug, Clone, Default)]
pub struct OfficialEventsSnapshot {
    /// `country -> official_channel_id -> sorted, deduplicated programmes`.
    pub programs: HashMap<String, HashMap<String, OfficialChannelPrograms>>,
    /// Per country: most recent successful check (200 or 304) timestamp in ms.
    pub checked_at: HashMap<String, i64>,
    /// Per country: most recent 200 payload read timestamp in ms.
    pub read_at: HashMap<String, i64>,
}

impl OfficialEventsSnapshot {
    pub fn from_programs(
        by_country: HashMap<String, CountryPrograms>,
        checked_at: HashMap<String, i64>,
        read_at: HashMap<String, i64>,
    ) -> Self {
        let programs = by_country
            .into_iter()
            .map(|(country, channels)| {
                let indexed = channels
                    .into_iter()
                    .map(|(channel_id, list)| (channel_id, OfficialChannelPrograms::new(list)))
                    .collect();
                (country, indexed)
            })
            .collect();
        Self {
            programs,
            checked_at,
            read_at,
        }
    }

    pub fn programs_for(&self, country: &str, official_id: &str) -> &[Programme] {
        self.programs
            .get(country)
            .and_then(|by_id| by_id.get(official_id))
            .map_or(&[][..], |entry| entry.items.as_slice())
    }

    pub fn programs_and_text_for(
        &self,
        country: &str,
        official_id: &str,
    ) -> (&[Programme], &[ProgrammeText]) {
        self.programs
            .get(country)
            .and_then(|by_id| by_id.get(official_id))
            .map_or((&[][..], &[][..]), |entry| {
                (entry.items.as_slice(), entry.text.as_slice())
            })
    }

    pub fn latest_checked_at(&self) -> i64 {
        self.checked_at.values().copied().max().unwrap_or(0)
    }

    pub fn latest_read_at(&self) -> i64 {
        self.read_at.values().copied().max().unwrap_or(0)
    }
}

/// Coordinates shared per-country official channel lists and event guides.
pub struct TvGuides {
    pub config: TvGuidesConfig,
    config_hash: String,
    channels: RwLock<Arc<OfficialChannelsSnapshot>>,
    events: RwLock<Arc<OfficialEventsSnapshot>>,
    client: Mutex<Arc<PublicClient>>,
    last_failure_ms: Mutex<HashMap<String, i64>>,
    retry_wait_ms: Mutex<i64>,
    /// Whether a round of official lists and guides has ended since the start, well or not.
    has_ended_round: AtomicBool,
    first_round_wait: Mutex<Duration>,
    diary: OnceLock<Arc<Diary>>,
}

impl TvGuides {
    /// Builds the shared guides holder and loads the newest stored good answers from SQLite once.
    pub fn new(config: TvGuidesConfig, store: &Store) -> Self {
        let config_hash = config.fingerprint();
        if let Err(error) = store.prune_official_stale(
            |country, url| {
                config
                    .countries
                    .get(country)
                    .and_then(expected_channels_key)
                    .is_some_and(|expected| expected == url)
            },
            |country, block_start, url| {
                config
                    .countries
                    .get(country)
                    .and_then(|cfg| events_store_key(cfg, block_start))
                    .is_some_and(|expected| expected == url)
            },
        ) {
            note(&format!("tv guides: {error}"));
        }
        let channels = load_channels_snapshot(&config, store);
        let events = load_events_snapshot(&config, store, store.clock_ms());
        Self {
            config,
            config_hash,
            channels: RwLock::new(Arc::new(channels)),
            events: RwLock::new(Arc::new(events)),
            client: Mutex::new(Arc::new(PublicClient::new(OFFICIAL_FETCH_TIMEOUT, None))),
            last_failure_ms: Mutex::new(HashMap::new()),
            retry_wait_ms: Mutex::new(DEFAULT_RETRY_WAIT_MS),
            has_ended_round: AtomicBool::new(false),
            first_round_wait: Mutex::new(FIRST_ROUND_WAIT),
            diary: OnceLock::new(),
        }
    }

    pub fn attach_diary(&self, diary: Arc<Diary>) {
        drop(self.diary.set(diary));
    }

    #[doc(hidden)]
    pub fn set_test_routes(&self, routes: TestMediaRoutes) {
        *locked(&self.client) = Arc::new(PublicClient::new(OFFICIAL_FETCH_TIMEOUT, Some(routes)));
    }

    #[doc(hidden)]
    pub fn set_test_first_round_wait(&self, wait: Duration) {
        *locked(&self.first_round_wait) = wait;
    }

    #[doc(hidden)]
    pub fn set_test_retry_wait(&self, wait: Duration) {
        *locked(&self.retry_wait_ms) = i64::try_from(wait.as_millis()).unwrap_or(i64::MAX);
    }

    pub fn config_hash(&self) -> &str {
        &self.config_hash
    }

    pub fn channels_snapshot(&self) -> Arc<OfficialChannelsSnapshot> {
        let guard = self
            .channels
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(&guard)
    }

    pub fn events_snapshot(&self) -> Arc<OfficialEventsSnapshot> {
        let guard = self
            .events
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(&guard)
    }

    pub fn official_hash(&self) -> String {
        self.channels_snapshot().fingerprint.clone()
    }

    /// The countries with an official list of channels that was never read so far, and that `counts`.
    fn unread_lists(&self, counts: impl Fn(&CountryGuideConfig) -> bool) -> BTreeSet<String> {
        let snapshot = self.channels_snapshot();
        self.config
            .countries
            .iter()
            .filter(|(country, cfg)| {
                cfg.channels.is_some() && !snapshot.by_country.contains_key(*country) && counts(cfg)
            })
            .map(|(country, _)| country.clone())
            .collect()
    }

    /// Countries whose official numbers are not known yet: a number given out there now is no promise.
    pub fn countries_without_numbers(&self) -> BTreeSet<String> {
        self.unread_lists(|cfg| cfg.official_numbers)
    }

    /// Lets the first round of official lists finish before anybody builds channels without them.
    /// Returns at once when every list is known or a round has ended, and after `FIRST_ROUND_WAIT` at the latest.
    pub fn wait_for_first_round(&self, is_stopping: impl Fn() -> bool) {
        let deadline = Instant::now() + *locked(&self.first_round_wait);
        while !self.has_ended_round.load(Ordering::Acquire)
            && Instant::now() < deadline
            && !is_stopping()
            && !self.unread_lists(|_| true).is_empty()
        {
            std::thread::sleep(FIRST_ROUND_LOOK);
        }
    }

    /// Builds `lineup::LineupRules` from the settings file and currently loaded official channel lists.
    pub fn lineup_rules(&self) -> LineupRules {
        let snapshot = self.channels_snapshot();
        let mut countries = HashMap::new();
        for (country, cfg) in &self.config.countries {
            let official = snapshot
                .by_country
                .get(country)
                .map(|records| {
                    records
                        .iter()
                        .map(|record| OfficialChannel {
                            id: record.id.clone(),
                            name: record.name.clone(),
                            number: if cfg.official_numbers {
                                record.number
                            } else {
                                None
                            },
                            genres: record.genres.clone(),
                            is_adult: record.is_adult,
                            is_hidden: record.is_hidden,
                        })
                        .collect()
                })
                .unwrap_or_default();
            let aliases: HashMap<String, Vec<String>> = cfg
                .aliases
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            let numbers: Vec<(String, u32)> = cfg
                .numbers
                .iter()
                .map(|(name, &number)| (name.clone(), number))
                .collect();
            countries.insert(
                country.clone(),
                CountryRules {
                    official,
                    aliases,
                    numbers,
                },
            );
        }
        let prefixes: HashMap<String, String> = self
            .config
            .prefixes
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        LineupRules {
            countries,
            prefixes,
        }
    }

    /// Where the official logo behind `file` comes from. `None` for a file that is no official logo.
    pub fn official_logo(&self, file: &str) -> Option<OfficialLogo> {
        let snapshot = self.channels_snapshot();
        let (country, url) = snapshot.logo_sources.get(file)?;
        let cfg = self.config.countries.get(country)?;
        Some(OfficialLogo {
            url: url.clone(),
            hosts: cfg.hosts.clone(),
        })
    }

    /// Resolves the validated live picture target for `(country, official_id)` from the given snapshot.
    pub fn picture_target_from(
        &self,
        snapshot: &OfficialChannelsSnapshot,
        country: &str,
        official_id: &str,
    ) -> Option<LivePictureTarget> {
        let cfg = self.config.countries.get(country)?;
        let record = snapshot.get(country, official_id)?;
        if record.is_adult {
            return None;
        }
        let base_url = record.image_stream.as_ref()?;
        let require_https = locked(&self.client).requires_https();
        let small_url = format!("{base_url}{}", cfg.small_picture);
        let large_url = format!("{base_url}{}", cfg.large_picture);
        if !is_allowed_host_url(base_url, &cfg.hosts, require_https)
            || !is_allowed_host_url(&small_url, &cfg.hosts, require_https)
            || !is_allowed_host_url(&large_url, &cfg.hosts, require_https)
        {
            return None;
        }
        Some(LivePictureTarget {
            base_url: base_url.clone(),
            small_suffix: cfg.small_picture.clone(),
            large_suffix: cfg.large_picture.clone(),
            hosts: cfg.hosts.clone(),
        })
    }

    /// Refreshes any due official channel lists (every 12h) and event blocks (every 15m) in the background.
    /// Stops between addresses when `is_stopping` returns `true`.
    /// Returns `true` if any official channel list changed.
    pub fn refresh_due(&self, store: &Store, now_ms: i64, is_stopping: impl Fn() -> bool) -> bool {
        if self.config.countries.is_empty() || is_stopping() {
            return false;
        }
        let client = Arc::clone(&locked(&self.client));
        let require_https = client.requires_https();
        let mut channels_changed = false;
        let mut events_changed = false;

        for (country, cfg) in &self.config.countries {
            if is_stopping() {
                break;
            }
            if let Some(channels_url) = &cfg.channels
                && self.refresh_country_channels(
                    store,
                    &client,
                    country,
                    channels_url,
                    &cfg.hosts,
                    require_https,
                    now_ms,
                )
            {
                channels_changed = true;
            }
            if is_stopping() {
                break;
            }
            if let Some(events_template) = &cfg.events
                && self.refresh_country_events(
                    store,
                    &client,
                    country,
                    events_template,
                    cfg,
                    now_ms,
                    &is_stopping,
                )
            {
                events_changed = true;
            }
        }

        if channels_changed {
            let fresh = load_channels_snapshot(&self.config, store);
            let mut guard = self
                .channels
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *guard = Arc::new(fresh);
        }
        if events_changed {
            let fresh = load_events_snapshot(&self.config, store, now_ms);
            let mut guard = self
                .events
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *guard = Arc::new(fresh);
        }
        self.has_ended_round.store(true, Ordering::Release);
        channels_changed
    }

    fn in_backoff(&self, key: &str, now_ms: i64) -> bool {
        let wait = *locked(&self.retry_wait_ms);
        if wait <= 0 {
            return false;
        }
        locked(&self.last_failure_ms)
            .get(key)
            .is_some_and(|failed_at| is_within(now_ms, *failed_at, wait))
    }

    fn mark_failed(&self, key: &str, now_ms: i64) {
        locked(&self.last_failure_ms).insert(key.to_owned(), now_ms);
    }

    fn clear_failed(&self, key: &str) {
        locked(&self.last_failure_ms).remove(key);
    }

    fn record_outward(&self, started: Instant, error: Option<&SourceError>) {
        if let Some(diary) = self.diary.get() {
            diary.record_outward(OutwardKind::Guide, started.elapsed(), error);
        }
    }

    fn refresh_country_channels(
        &self,
        store: &Store,
        client: &PublicClient,
        country: &str,
        url: &str,
        hosts: &[String],
        require_https: bool,
        now_ms: i64,
    ) -> bool {
        let backoff_key = format!("ch:{country}");
        if self.in_backoff(&backoff_key, now_ms) {
            return false;
        }
        let stored = match store.official_channels(country) {
            Ok(row) => row.filter(|entry| entry.url == url),
            Err(error) => {
                note(&format!("tv guides ({country} channels): {error}"));
                return false;
            }
        };
        if stored
            .as_ref()
            .is_some_and(|row| is_within(now_ms, row.checked_at, OFFICIAL_CHANNELS_EVERY_MS))
        {
            return false;
        }
        let if_none_match = stored.as_ref().and_then(|row| row.etag.as_deref());
        let started = Instant::now();
        let outcome = client.get_conditional(
            url,
            if_none_match,
            "application/json",
            OFFICIAL_JSON_BYTES_MAX,
            OFFICIAL_FETCH_TIMEOUT,
            hosts,
        );
        self.record_outward(started, outcome.as_ref().err());
        match outcome {
            Ok(ConditionalReply::NotModified) => {
                if if_none_match.is_none() {
                    self.mark_failed(&backoff_key, now_ms);
                    note(&format!(
                        "tv guides ({country} channels): unexpected 304 without stored list"
                    ));
                    return false;
                }
                self.clear_failed(&backoff_key);
                if let Err(error) = store.mark_official_channels_checked(country, now_ms) {
                    note(&format!("tv guides ({country} channels): {error}"));
                }
                false
            }
            Ok(ConditionalReply::Body { etag, body }) => {
                let parsed = parse_official_channels(&body, hosts, require_https);
                // A fresh list with less than half the stored channels counts as a hiccup for 3 days.
                let sudden_drop = parsed.as_ref().is_some_and(|fresh| {
                    stored
                        .as_ref()
                        .filter(|row| is_within(now_ms, row.checked_at, OFFICIAL_DROP_GRACE_MS))
                        .and_then(|row| gunzip_json::<Vec<OfficialChannelRecord>>(&row.body))
                        .is_some_and(|earlier| fresh.len().saturating_mul(2) < earlier.len())
                });
                if let Some(records) = parsed.filter(|_| !sudden_drop) {
                    self.clear_failed(&backoff_key);
                    if let Err(error) = store.save_official_channels(
                        country,
                        url,
                        etag.as_deref(),
                        &records,
                        now_ms,
                        now_ms,
                    ) {
                        note(&format!("tv guides ({country} channels): {error}"));
                        false
                    } else {
                        true
                    }
                } else {
                    self.mark_failed(&backoff_key, now_ms);
                    note(&format!(
                        "tv guides ({country} channels): no usable list, the earlier one stays"
                    ));
                    false
                }
            }
            Err(error) => {
                self.mark_failed(&backoff_key, now_ms);
                note(&format!("tv guides ({country} channels): {error}"));
                false
            }
        }
    }

    fn refresh_country_events(
        &self,
        store: &Store,
        client: &PublicClient,
        country: &str,
        template: &str,
        cfg: &CountryGuideConfig,
        now_ms: i64,
        is_stopping: &impl Fn() -> bool,
    ) -> bool {
        let blocks = active_event_blocks(now_ms, cfg.event_hours);
        let block_secs = i64::from(cfg.event_hours) * 3600;
        let min_keep = blocks
            .first()
            .copied()
            .unwrap_or(0)
            .saturating_sub(block_secs);
        let mut updated = false;

        for block_start in blocks {
            if is_stopping() {
                break;
            }
            let backoff_key = format!("ev:{country}:{block_start}");
            if self.in_backoff(&backoff_key, now_ms) {
                continue;
            }
            let (Some(url), Some(store_key)) = (
                events_block_url(template, block_start),
                events_store_key(cfg, block_start),
            ) else {
                continue;
            };
            let stored = match store.official_events_block(country, block_start) {
                Ok(row) => row.filter(|entry| entry.url == store_key),
                Err(error) => {
                    note(&format!("tv guides ({country} events): {error}"));
                    continue;
                }
            };
            if stored
                .as_ref()
                .is_some_and(|row| is_within(now_ms, row.checked_at, OFFICIAL_EVENTS_EVERY_MS))
            {
                continue;
            }
            let if_none_match = stored.as_ref().and_then(|row| row.etag.as_deref());
            let started = Instant::now();
            let outcome = client.get_conditional(
                &url,
                if_none_match,
                "application/json",
                OFFICIAL_JSON_BYTES_MAX,
                OFFICIAL_FETCH_TIMEOUT,
                &cfg.hosts,
            );
            self.record_outward(started, outcome.as_ref().err());
            match outcome {
                Ok(ConditionalReply::NotModified) => {
                    if if_none_match.is_none() {
                        self.mark_failed(&backoff_key, now_ms);
                        note(&format!(
                            "tv guides ({country} events): unexpected 304 without stored block"
                        ));
                        continue;
                    }
                    self.clear_failed(&backoff_key);
                    if let Err(error) =
                        store.mark_official_events_checked(country, block_start, now_ms)
                    {
                        note(&format!("tv guides ({country} events): {error}"));
                    } else {
                        updated = true;
                    }
                }
                Ok(ConditionalReply::Body { etag, body }) => {
                    let mut parsed = parse_official_events(&body);
                    if let Some(fresh) = &mut parsed
                        && !cfg.known.is_empty()
                    {
                        fresh.retain(|channel_id, _| cfg.known.contains_key(channel_id));
                    }
                    let parsed = parsed.filter(|fresh| {
                        // Suddenly empty while there were programmes: that is a hiccup, not the truth.
                        has_programmes(fresh)
                            || !stored
                                .as_ref()
                                .and_then(|row| gunzip_json(&row.body))
                                .is_some_and(|earlier| has_programmes(&earlier))
                    });
                    if let Some(parsed) = parsed {
                        self.clear_failed(&backoff_key);
                        if let Err(error) = store.save_official_events_block(
                            country,
                            block_start,
                            &store_key,
                            etag.as_deref(),
                            &parsed,
                            now_ms,
                            now_ms,
                        ) {
                            note(&format!("tv guides ({country} events): {error}"));
                        } else {
                            updated = true;
                        }
                    } else {
                        self.mark_failed(&backoff_key, now_ms);
                        note(&format!(
                            "tv guides ({country} events): no usable guide, the earlier one stays"
                        ));
                    }
                }
                Err(error) => {
                    self.mark_failed(&backoff_key, now_ms);
                    note(&format!("tv guides ({country} events): {error}"));
                }
            }
        }
        if let Err(error) = store.prune_official_events(country, min_keep) {
            note(&format!("tv guides ({country} events): {error}"));
        }
        updated
    }
}

/// UTC epoch seconds of the active event blocks for `now_ms`:
/// always the block containing `now_ms`, plus the next block from 5 hours before it begins.
pub fn active_event_blocks(now_ms: i64, event_hours: u32) -> Vec<i64> {
    let block_secs = i64::from(event_hours.max(1)) * 3600;
    let now_secs = now_ms.div_euclid(1000);
    let current = now_secs.div_euclid(block_secs) * block_secs;
    let next = current + block_secs;
    if next - now_secs <= NEXT_BLOCK_LEAD_SECS {
        vec![current, next]
    } else {
        vec![current]
    }
}

/// Formats UTC epoch seconds as `YYYYMMDDHHMMSS`.
pub fn format_block_start(block_secs: i64) -> Option<String> {
    let timestamp = Timestamp::from_second(block_secs).ok()?;
    let datetime = jiff::tz::TimeZone::UTC.to_datetime(timestamp);
    Some(format!(
        "{:04}{:02}{:02}{:02}{:02}{:02}",
        datetime.year(),
        datetime.month(),
        datetime.day(),
        datetime.hour(),
        datetime.minute(),
        datetime.second()
    ))
}

/// Parses an official country channel list JSON array, skipping any broken entries without
/// discarding the rest of the response. Returns `None` when nothing usable is in it: an empty list
/// would take the numbers, names, guide and pictures of a whole country away.
pub(crate) fn parse_official_channels(
    bytes: &[u8],
    allowed_hosts: &[String],
    require_https: bool,
) -> Option<Vec<OfficialChannelRecord>> {
    let raw_list: Vec<Value> = serde_json::from_slice(bytes).ok()?;
    let mut parsed = Vec::with_capacity(raw_list.len());
    let mut seen_ids = HashSet::new();
    for item in raw_list {
        let Some(record) = parse_one_official_channel(&item, allowed_hosts, require_https) else {
            continue;
        };
        if seen_ids.insert(record.id.clone()) {
            parsed.push(record);
        }
    }
    (!parsed.is_empty()).then_some(parsed)
}

fn parse_one_official_channel(
    value: &Value,
    allowed_hosts: &[String],
    require_https: bool,
) -> Option<OfficialChannelRecord> {
    let map = value.as_object()?;
    let id = map.get("id")?.as_str()?.trim();
    if !is_valid_official_id(id) {
        return None;
    }
    let raw_name = map.get("name")?.as_str()?;
    let name: String = clean_display_text(raw_name)
        .trim()
        .chars()
        .take(NAME_CHARS_MAX)
        .collect();
    if name.is_empty() {
        return None;
    }
    let number = map
        .get("logicalChannelNumber")
        .and_then(Value::as_u64)
        .and_then(|num| u32::try_from(num).ok())
        .filter(|&num| is_valid_channel_number(num));
    let genres: Vec<String> = map
        .get("genre")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|text| {
                    clean_display_text(text)
                        .trim()
                        .chars()
                        .take(NAME_CHARS_MAX)
                        .collect::<String>()
                })
                .filter(|text| !text.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let is_adult = map.get("isAdult").and_then(Value::as_bool).unwrap_or(false);
    let is_hidden = map
        .get("isHidden")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let picture_address = |field: &str, which: &str| {
        map.get(field)
            .filter(|_| !is_adult)
            .and_then(Value::as_object)
            .and_then(|addresses| addresses.get(which))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|url| is_allowed_host_url(url, allowed_hosts, require_https))
            .map(ToOwned::to_owned)
    };
    let image_stream = picture_address("imageStream", "full");
    let logo = picture_address("logo", "focused");
    Some(OfficialChannelRecord {
        id: id.to_owned(),
        name,
        number,
        genres,
        is_adult,
        is_hidden,
        image_stream,
        logo,
    })
}

fn has_programmes(block: &ChannelEventMap) -> bool {
    block.values().any(|events| !events.is_empty())
}

/// Parses an official events block JSON (`{"entries": [{"channelId", "events": [...]}]}`),
/// skipping broken entries and broken events without discarding the whole answer.
/// `title` is the programme name and `seriesName` is the episode name.
fn parse_official_events(bytes: &[u8]) -> Option<ChannelEventMap> {
    let root: Value = serde_json::from_slice(bytes).ok()?;
    let entries = root.as_object()?.get("entries")?.as_array()?;
    let mut by_channel: ChannelEventMap = HashMap::new();
    for entry in entries {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(channel_id) = obj.get("channelId").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if !is_valid_official_id(channel_id) {
            continue;
        }
        let Some(raw_events) = obj.get("events").and_then(Value::as_array) else {
            continue;
        };
        let bucket = by_channel.entry(channel_id.to_owned()).or_default();
        for raw_event in raw_events {
            if let Some(event) = parse_one_official_event(raw_event) {
                bucket.push(event);
            }
        }
    }
    Some(by_channel)
}

fn parse_one_official_event(value: &Value) -> Option<StoredOfficialEvent> {
    let obj = value.as_object()?;
    if obj.get("isAdult").and_then(Value::as_bool).unwrap_or(false) {
        return None;
    }
    let start_secs = obj.get("startTime")?.as_i64()?;
    let end_secs = obj.get("endTime")?.as_i64()?;
    let start_ms = start_secs.checked_mul(1000)?;
    let end_ms = end_secs.checked_mul(1000)?;
    if end_ms <= start_ms {
        return None;
    }
    let raw_title = obj.get("title")?.as_str()?;
    let name: String = clean_display_text(raw_title)
        .trim()
        .chars()
        .take(NAME_CHARS_MAX)
        .collect();
    if name.is_empty() {
        return None;
    }
    let episode = obj
        .get("seriesName")
        .and_then(Value::as_str)
        .map(|text| {
            clean_display_text(text)
                .trim()
                .chars()
                .take(NAME_CHARS_MAX)
                .collect::<String>()
        })
        .filter(|text| !text.is_empty());
    let is_placeholder = obj
        .get("isPlaceHolder")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(StoredOfficialEvent {
        name,
        episode,
        start_ms,
        end_ms,
        is_placeholder,
    })
}

fn load_channels_snapshot(config: &TvGuidesConfig, store: &Store) -> OfficialChannelsSnapshot {
    let rows = match store.official_channels_all() {
        Ok(rows) => rows,
        Err(error) => {
            note(&format!("tv guides: cannot load stored channels: {error}"));
            return OfficialChannelsSnapshot::default();
        }
    };
    let mut by_country = BTreeMap::new();
    for row in rows {
        // Only rows fetched under the present settings count.
        let Some(cfg) = config.countries.get(&row.country) else {
            continue;
        };
        if expected_channels_key(cfg) != Some(row.url.as_str()) {
            continue;
        }
        if let Some(mut records) = gunzip_json::<Vec<OfficialChannelRecord>>(&row.body) {
            records.retain(|record| is_valid_official_id(&record.id));
            borrow_pictures(&mut records, &cfg.pictures);
            by_country.insert(row.country, records);
        }
    }
    for (country, cfg) in &config.countries {
        if !cfg.known.is_empty() {
            by_country.insert(country.clone(), known_channels(cfg));
        }
    }
    OfficialChannelsSnapshot::from_map(by_country)
}

/// Only for channels that have no live picture themselves.
fn borrow_pictures(records: &mut [OfficialChannelRecord], pictures: &BTreeMap<String, String>) {
    for (id, other) in pictures {
        let Some(image_stream) = records
            .iter()
            .find(|record| record.id == *other)
            .and_then(|record| record.image_stream.clone())
        else {
            continue;
        };
        for record in records.iter_mut() {
            if record.id == *id && record.image_stream.is_none() && !record.is_adult {
                record.image_stream = Some(image_stream.clone());
            }
        }
    }
}

fn known_channels(cfg: &CountryGuideConfig) -> Vec<OfficialChannelRecord> {
    cfg.known
        .iter()
        .map(|(id, name)| OfficialChannelRecord {
            id: id.clone(),
            name: name.clone(),
            number: None,
            genres: Vec::new(),
            is_adult: false,
            is_hidden: false,
            image_stream: cfg
                .picture
                .as_ref()
                .map(|template| template.replace("{id}", id)),
            logo: None,
        })
        .collect()
}

fn load_events_snapshot(
    config: &TvGuidesConfig,
    store: &Store,
    now_ms: i64,
) -> OfficialEventsSnapshot {
    let rows = match store.official_events_all() {
        Ok(rows) => rows,
        Err(error) => {
            note(&format!("tv guides: cannot load stored events: {error}"));
            return OfficialEventsSnapshot::default();
        }
    };
    let mut merged_raw: CountryEventMap = HashMap::new();
    let mut checked_at: HashMap<String, i64> = HashMap::new();
    let mut read_at: HashMap<String, i64> = HashMap::new();

    for row in rows {
        let Some(cfg) = config.countries.get(&row.country) else {
            continue;
        };
        if events_store_key(cfg, row.block_start).as_deref() != Some(row.url.as_str()) {
            continue;
        }
        let checked_entry = checked_at.entry(row.country.clone()).or_insert(0);
        *checked_entry = (*checked_entry).max(row.checked_at);
        let read_entry = read_at.entry(row.country.clone()).or_insert(0);
        *read_entry = (*read_entry).max(row.read_at);

        if let Some(block_map) = gunzip_json::<ChannelEventMap>(&row.body) {
            let country_raw = merged_raw.entry(row.country).or_default();
            for (channel_id, events) in block_map {
                if !is_valid_official_id(&channel_id) {
                    continue;
                }
                if !cfg.known.is_empty() && !cfg.known.contains_key(&channel_id) {
                    continue;
                }
                country_raw.entry(channel_id).or_default().extend(events);
            }
        }
    }

    let mut programs: HashMap<String, HashMap<String, OfficialChannelPrograms>> =
        HashMap::with_capacity(merged_raw.len());
    for (country, by_channel) in merged_raw {
        let mut country_programs = HashMap::with_capacity(by_channel.len());
        for (channel_id, list) in by_channel {
            let deduped = merge_official_event_list(list, now_ms);
            if !deduped.is_empty() {
                country_programs.insert(channel_id, OfficialChannelPrograms::new(deduped));
            }
        }
        if !country_programs.is_empty() {
            programs.insert(country, country_programs);
        }
    }

    OfficialEventsSnapshot {
        programs,
        checked_at,
        read_at,
    }
}

fn merge_official_event_list(mut list: Vec<StoredOfficialEvent>, now_ms: i64) -> Vec<Programme> {
    // Drop programmes that ended more than an hour ago before capping, so old blocks never crowd out now/next.
    let cutoff_ms = now_ms.saturating_sub(ENDED_KEEP_MS);
    list.retain(|event| event.end_ms >= cutoff_ms);
    list.sort_by(|one, other| {
        one.start_ms
            .cmp(&other.start_ms)
            .then_with(|| one.is_placeholder.cmp(&other.is_placeholder))
            .then_with(|| one.episode.is_none().cmp(&other.episode.is_none()))
            .then_with(|| other.end_ms.cmp(&one.end_ms))
    });
    let mut kept: Vec<Programme> =
        Vec::with_capacity(list.len().min(PROGRAMS_PER_OFFICIAL_CHANNEL_MAX));
    for event in list {
        if let Some(last) = kept.last_mut() {
            if event.start_ms <= last.start_ms {
                continue;
            }
            if last.end_ms > event.start_ms {
                last.end_ms = event.start_ms;
            }
        }
        kept.push(Programme {
            name: event.name,
            episode: event.episode,
            synopsis: None,
            start_ms: event.start_ms,
            end_ms: event.end_ms,
        });
        if kept.len() >= PROGRAMS_PER_OFFICIAL_CHANNEL_MAX {
            break;
        }
    }
    kept
}

fn sha256_hex(bytes: &[u8]) -> String {
    let sum = digest::digest(&digest::SHA256, bytes);
    sum.as_ref()
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 15])
        .filter_map(|half| char::from_digit(u32::from(half), 16))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_parser_validates_fields_hosts_https_and_size() {
        let valid = r#"{
            "countries": {
                "NL": {
                    "channels": "https://a.example/v2/channels?x=1",
                    "events": "https://b.example/events/{start}",
                    "event_hours": 6,
                    "small_picture": "?w=480&h=270",
                    "large_picture": "",
                    "hosts": ["a.example", "b.example"],
                    "official_numbers": true,
                    "aliases": {"NL_0001": ["Veronica", "BE:Een"]},
                    "numbers": {"Some name": 12}
                },
                "IT": {"numbers": {"Rai 1": 1}}
            },
            "prefixes": {"8K": "ZZ", "CS": "ZZ"}
        }"#;
        let parsed = parse_tv_guides(valid).unwrap();
        assert_eq!(parsed.countries.len(), 2);
        assert_eq!(parsed.countries["NL"].event_hours, 6);
        assert!(parsed.countries["IT"].official_numbers);
        assert_eq!(parsed.prefixes["8K"], "ZZ");

        for bad in [
            r#"{"unknown": 1}"#,
            r#"{"countries": {"NL": {"extra": true}}}"#,
            r#"{"countries": {"nl": {}}}"#,
            r#"{"countries": {"NL": {"channels": "http://a.example/c", "hosts": ["a.example"]}}}"#,
            r#"{"countries": {"NL": {"channels": "https://other.example/c", "hosts": ["a.example"]}}}"#,
            r#"{"countries": {"NL": {"channels": "https://127.0.0.1/c", "hosts": ["127.0.0.1"]}}}"#,
            r#"{"countries": {"NL": {"events": "https://b.example/events/fixed", "hosts": ["b.example"]}}}"#,
            r#"{"countries": {"NL": {"event_hours": 5}}}"#,
            r#"{"countries": {"NL": {"small_picture": "@evil.example"}}}"#,
            r#"{"countries": {"NL": {"numbers": {"Zero": 0}}}}"#,
            r#"{"prefixes": {"bad": "ZZ"}}"#,
            r#"{"prefixes": {"8K": "zzz"}}"#,
        ] {
            assert!(parse_tv_guides(bad).is_err(), "should fail: {bad}");
        }
    }

    #[test]
    fn a_channel_without_a_live_picture_borrows_the_one_of_another_region() {
        let hosts = vec!["a.example".to_owned()];
        let mut records = parse_official_channels(
            br#"[
            {"id": "1", "name": "One London"},
            {"id": "2", "name": "One Scotland", "imageStream": {"full": "https://a.example/img/2"}},
            {"id": "3", "name": "Two", "imageStream": {"full": "https://a.example/img/3"}},
            {"id": "4", "name": "Adult", "isAdult": true}
        ]"#,
            &hosts,
            true,
        )
        .unwrap();
        let pictures: BTreeMap<String, String> =
            [("1", "2"), ("3", "2"), ("4", "2"), ("2", "gone")]
                .into_iter()
                .map(|(id, other)| (id.to_owned(), other.to_owned()))
                .collect();
        borrow_pictures(&mut records, &pictures);
        let shown: Vec<Option<&str>> = records
            .iter()
            .map(|record| record.image_stream.as_deref())
            .collect();
        assert_eq!(
            shown,
            [
                Some("https://a.example/img/2"),
                Some("https://a.example/img/2"),
                Some("https://a.example/img/3"),
                None
            ]
        );
        assert!(parse_tv_guides(r#"{"countries": {"GB": {"pictures": {"1": "2"}}}}"#).is_ok());
        assert!(parse_tv_guides(r#"{"countries": {"GB": {"pictures": {"1": " "}}}}"#).is_err());
    }

    #[test]
    fn a_logo_is_its_own_or_that_of_the_same_brand_at_home_first() {
        let list = |json: &str| {
            parse_official_channels(json.as_bytes(), &["a.example".to_owned()], true).unwrap()
        };
        let snapshot = OfficialChannelsSnapshot::from_map(BTreeMap::from([
            (
                "BE".to_owned(),
                list(
                    r#"[{"id": "B1", "name": "Brand", "logo": {"focused": "https://a.example/be.png"}},
                    {"id": "B2", "name": "Only There HD", "logo": {"focused": "https://a.example/there.png"}},
                    {"id": "B3", "name": "W", "logo": {"focused": "https://a.example/w.png"}}]"#,
                ),
            ),
            (
                "NL".to_owned(),
                list(
                    r#"[{"id": "N1", "name": "BRAND HD", "logo": {"focused": "https://a.example/nl.png"}},
                    {"id": "N2", "name": "Without"},
                    {"id": "N3", "name": "Odd", "logo": {"focused": "http://a.example/plain.png"}},
                    {"id": "N4", "name": "Late", "isAdult": true, "logo": {"focused": "https://a.example/late.png"}}]"#,
                ),
            ),
        ]));
        let logo = |url: &str| Some(official_logo_file(&format!("https://a.example/{url}.png")));
        let worn = |official, name, home| snapshot.logo_file(official, name, home);
        assert_eq!(worn(Some(("BE", "B1")), Some("Brand"), "NL"), logo("be"));
        assert_eq!(worn(None, Some("brand UHD"), "NL"), logo("nl"));
        assert_eq!(worn(None, Some("Brand"), "BE"), logo("be"));
        assert_eq!(worn(None, Some("Brand"), "IT"), logo("be"));
        assert_eq!(worn(None, Some("only there"), "NL"), logo("there"));
        assert_eq!(worn(None, None, "NL"), None);
        assert_eq!(worn(None, Some("W"), "NL"), None);
        assert_eq!(worn(None, Some("Brands"), "NL"), None);
        assert_eq!(worn(Some(("NL", "N2")), Some("Without"), "NL"), None);
        assert_eq!(worn(Some(("NL", "N3")), Some("Odd"), "NL"), None);
        assert_eq!(worn(Some(("NL", "N4")), Some("Brand"), "NL"), None);
        assert_eq!(worn(None, Some("Late"), "NL"), None);
    }

    #[test]
    fn event_blocks_follow_utc_boundaries_and_five_hour_lookahead() {
        let ms = |iso: &str| iso.parse::<Timestamp>().unwrap().as_millisecond();
        // 00:30 UTC: 5h30m before 06:00 -> only 00:00 block.
        let early = active_event_blocks(ms("2026-12-30T00:30:00Z"), 6);
        assert_eq!(early.len(), 1);
        assert_eq!(format_block_start(early[0]).unwrap(), "20261230000000");

        // 01:00 UTC: exactly 5h00m before 06:00 -> both 00:00 and 06:00 blocks.
        let on_edge = active_event_blocks(ms("2026-12-30T01:00:00Z"), 6);
        assert_eq!(on_edge.len(), 2);
        assert_eq!(format_block_start(on_edge[0]).unwrap(), "20261230000000");
        assert_eq!(format_block_start(on_edge[1]).unwrap(), "20261230060000");

        // 23:30 UTC: crosses midnight into next day 00:00 block.
        let late = active_event_blocks(ms("2026-12-30T23:30:00Z"), 6);
        assert_eq!(late.len(), 2);
        assert_eq!(format_block_start(late[0]).unwrap(), "20261230180000");
        assert_eq!(format_block_start(late[1]).unwrap(), "20261231000000");
    }

    #[test]
    fn broken_entries_are_skipped_and_overlapping_blocks_deduplicate() {
        let hosts = vec!["a.example".to_owned()];
        let channels_json = br#"[
            {"id": "NL_1", "name": "NPO 1\u0007", "logicalChannelNumber": 1, "genre": ["Algemeen"], "imageStream": {"full": "https://a.example/img/1"}},
            {"broken": true},
            {"id": "NL_2", "name": "Bad Host", "logicalChannelNumber": 2, "imageStream": {"full": "https://evil.example/img/2"}},
            {"id": "NL_3", "name": "Adult Ch", "logicalChannelNumber": 99, "isAdult": true, "imageStream": {"full": "https://a.example/img/3"}}
        ]"#;
        let parsed = parse_official_channels(channels_json, &hosts, true).unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].name, "NPO 1");
        assert_eq!(
            parsed[0].image_stream.as_deref(),
            Some("https://a.example/img/1")
        );
        assert!(parsed[1].image_stream.is_none());
        assert!(parsed[2].is_adult);
        assert!(parsed[2].image_stream.is_none());

        let block_a = br#"{"entries": [
            {"broken": 1},
            {"channelId": "NL_1", "events": [
                {"title": "Show One", "seriesName": "Ep 1", "startTime": 1000, "endTime": 2000},
                {"title": "Broken Times", "startTime": "bad", "endTime": 2500},
                {"title": "Adult Event", "startTime": 2000, "endTime": 2500, "isAdult": true},
                {"title": "Bridge Show", "seriesName": "Part A", "startTime": 3000, "endTime": 5000}
            ]}
        ]}"#;
        let block_b = br#"{"entries": [
            {"channelId": "NL_1", "events": [
                {"title": "Bridge Show", "seriesName": "Part A", "startTime": 3000, "endTime": 5000, "isPlaceHolder": true},
                {"title": "Show Two", "startTime": 5000, "endTime": 6000}
            ]}
        ]}"#;
        let mut combined = parse_official_events(block_a).unwrap()["NL_1"].clone();
        combined.extend(parse_official_events(block_b).unwrap()["NL_1"].clone());
        let merged = merge_official_event_list(combined, 1_500_000);
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].name, "Show One");
        assert_eq!(merged[0].episode.as_deref(), Some("Ep 1"));
        assert_eq!(merged[1].name, "Bridge Show");
        assert_eq!(merged[1].start_ms, 3_000_000);
        assert_eq!(merged[1].end_ms, 5_000_000);
        assert_eq!(merged[2].name, "Show Two");
        assert!(merged[2].episode.is_none());
    }

    #[test]
    fn channel_numbers_and_colon_ids_are_validated_in_settings_and_feeds() {
        // Settings: 1 and 99_999 pass; 0 and 100_000 fail with clear message.
        assert!(
            parse_tv_guides(r#"{"countries": {"NL": {"numbers": {"One": 1, "Top": 99999}}}}"#)
                .is_ok()
        );
        let too_high =
            parse_tv_guides(r#"{"countries": {"NL": {"numbers": {"High": 100000}}}}"#).unwrap_err();
        assert!(too_high.contains("99999"), "{too_high}");
        let zero =
            parse_tv_guides(r#"{"countries": {"NL": {"numbers": {"Zero": 0}}}}"#).unwrap_err();
        assert!(zero.contains("99999"), "{zero}");

        // Colon in known id, aliases key, or pictures id is refused.
        let colon_known =
            parse_tv_guides(r#"{"countries": {"IT": {"known": {"DE:1": "Rai 1"}}}}"#).unwrap_err();
        assert!(colon_known.contains(':'), "{colon_known}");
        assert!(
            parse_tv_guides(r#"{"countries": {"NL": {"aliases": {"DE:1": ["One"]}}}}"#).is_err()
        );
        assert!(parse_tv_guides(r#"{"countries": {"NL": {"pictures": {"1": "DE:2"}}}}"#).is_err());
        // Cross-list alias values (`BE:Een`) remain allowed.
        assert!(
            parse_tv_guides(r#"{"countries": {"NL": {"aliases": {"NL_1": ["BE:Een"]}}}}"#).is_ok()
        );

        // Official channel list strips numbers > 99_999 and rejects ids containing ':'.
        let hosts = vec!["a.example".to_owned()];
        let parsed = parse_official_channels(
            br#"[
                {"id": "DE:42", "name": "Bad Colon", "logicalChannelNumber": 42},
                {"id": "NL_1", "name": "Too Big", "logicalChannelNumber": 4294967295},
                {"id": "NL_2", "name": "At Limit", "logicalChannelNumber": 99999},
                {"id": "NL_3", "name": "Just Over", "logicalChannelNumber": 100000}
            ]"#,
            &hosts,
            true,
        )
        .unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].id, "NL_1");
        assert_eq!(parsed[0].number, None);
        assert_eq!(parsed[1].id, "NL_2");
        assert_eq!(parsed[1].number, Some(99_999));
        assert_eq!(parsed[2].id, "NL_3");
        assert_eq!(parsed[2].number, None);

        // Official guide drops channelId containing ':'.
        let events = parse_official_events(
            br#"{"entries": [
                {"channelId": "DE:42", "events": [{"title": "Ignored", "startTime": 100, "endTime": 200}]},
                {"channelId": "NL_1", "events": [{"title": "Kept", "startTime": 100, "endTime": 200}]}
            ]}"#,
        )
        .unwrap();
        assert!(!events.contains_key("DE:42"));
        assert_eq!(events["NL_1"][0].name, "Kept");
    }

    #[test]
    fn old_programmes_are_dropped_before_the_200_cap() {
        let now_ms = 10_000_000_000_i64;
        let mut raw = Vec::new();
        // 220 short programmes that all ended more than an hour ago.
        for idx in 0..220_i64 {
            let end_ms = now_ms - ENDED_KEEP_MS - 1_000 - idx * 60_000;
            raw.push(StoredOfficialEvent {
                name: format!("Old {idx}"),
                episode: None,
                start_ms: end_ms - 60_000,
                end_ms,
                is_placeholder: false,
            });
        }
        // One programme that ended 30 minutes ago (kept), one airing now, and one next.
        raw.push(StoredOfficialEvent {
            name: "Recent".to_owned(),
            episode: None,
            start_ms: now_ms - 3_600_000,
            end_ms: now_ms - 1_800_000,
            is_placeholder: false,
        });
        raw.push(StoredOfficialEvent {
            name: "On Now".to_owned(),
            episode: None,
            start_ms: now_ms - 600_000,
            end_ms: now_ms + 600_000,
            is_placeholder: false,
        });
        raw.push(StoredOfficialEvent {
            name: "Up Next".to_owned(),
            episode: None,
            start_ms: now_ms + 600_000,
            end_ms: now_ms + 1_800_000,
            is_placeholder: false,
        });

        let merged = merge_official_event_list(raw, now_ms);
        let names: Vec<&str> = merged.iter().map(|prog| prog.name.as_str()).collect();
        assert_eq!(names, ["Recent", "On Now", "Up Next"]);
    }

    #[test]
    fn clock_stepped_back_marks_stored_moments_and_backoff_as_due() {
        assert!(is_within(1_000, 900, 200));
        assert!(!is_within(1_000, 800, 200));
        assert!(!is_within(1_000, 1_001, 200));

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("couch.db")).unwrap();
        let guides = TvGuides::new(TvGuidesConfig::default(), &store);
        guides.mark_failed("ch:NL", 10_000_000);
        assert!(guides.in_backoff("ch:NL", 10_060_000));
        assert!(!guides.in_backoff("ch:NL", 9_999_999));
    }

    #[test]
    fn events_store_key_tracks_known_ids_and_prunes_mismatched_rows_on_start() {
        let block_start = 1_798_502_400_i64;
        let base_cfg = CountryGuideConfig {
            events: Some("https://a.example/e/{start}".to_owned()),
            hosts: vec!["a.example".to_owned()],
            ..CountryGuideConfig::default()
        };
        let plain_key = events_store_key(&base_cfg, block_start).unwrap();
        assert!(!plain_key.contains('#'));

        let mut known_one = base_cfg;
        known_one
            .known
            .insert("SV01".to_owned(), "Rai 1".to_owned());
        let key_one = events_store_key(&known_one, block_start).unwrap();
        assert!(key_one.starts_with(&format!("{plain_key}#")));

        let mut known_two = known_one.clone();
        known_two
            .known
            .insert("SV02".to_owned(), "Rai 2".to_owned());
        let key_two = events_store_key(&known_two, block_start).unwrap();
        assert_ne!(key_one, key_two);

        // Changing display name without changing known ids keeps the exact same key.
        let mut renamed = known_one.clone();
        renamed
            .known
            .insert("SV01".to_owned(), "Rai Uno".to_owned());
        assert_eq!(events_store_key(&renamed, block_start).unwrap(), key_one);

        // Stored rows under old settings are pruned when TvGuides::new runs while matching rows stay.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("couch.db")).unwrap();
        let now_ms = store.clock_ms();
        let sample_ch = vec![OfficialChannelRecord {
            id: "NL_1".to_owned(),
            name: "NPO 1".to_owned(),
            number: Some(1),
            genres: Vec::new(),
            is_adult: false,
            is_hidden: false,
            image_stream: None,
            logo: None,
        }];
        store
            .save_official_channels(
                "NL",
                "https://a.example/ch-keep",
                None,
                &sample_ch,
                now_ms,
                now_ms,
            )
            .unwrap();
        store
            .save_official_channels(
                "BE",
                "https://a.example/ch-old",
                None,
                &sample_ch,
                now_ms,
                now_ms,
            )
            .unwrap();
        let sample_ev: ChannelEventMap = HashMap::from([(
            "SV01".to_owned(),
            vec![StoredOfficialEvent {
                name: "Show".to_owned(),
                episode: None,
                start_ms: now_ms - 10_000,
                end_ms: now_ms + 3_600_000,
                is_placeholder: false,
            }],
        )]);
        store
            .save_official_events_block(
                "IT",
                block_start,
                &key_one,
                None,
                &sample_ev,
                now_ms,
                now_ms,
            )
            .unwrap();
        store
            .save_official_events_block(
                "NL",
                block_start,
                &plain_key,
                None,
                &sample_ev,
                now_ms,
                now_ms,
            )
            .unwrap();

        let mut cfg = TvGuidesConfig::default();
        cfg.countries.insert(
            "NL".to_owned(),
            CountryGuideConfig {
                channels: Some("https://a.example/ch-keep".to_owned()),
                events: Some("https://a.example/e/{start}".to_owned()),
                hosts: vec!["a.example".to_owned()],
                ..CountryGuideConfig::default()
            },
        );
        // BE removed channels URL (kept only numbers); IT added SV02 to known.
        cfg.countries.insert(
            "BE".to_owned(),
            CountryGuideConfig {
                numbers: BTreeMap::from([("Een".to_owned(), 1)]),
                ..CountryGuideConfig::default()
            },
        );
        cfg.countries.insert("IT".to_owned(), known_two);

        let guides = TvGuides::new(cfg, &store);
        assert!(store.official_channels("NL").unwrap().is_some());
        assert!(store.official_channels("BE").unwrap().is_none());
        assert!(
            store
                .official_events_block("NL", block_start)
                .unwrap()
                .is_some()
        );
        assert!(
            store
                .official_events_block("IT", block_start)
                .unwrap()
                .is_none()
        );
        assert!(guides.channels_snapshot().get("NL", "NL_1").is_some());
        assert!(guides.channels_snapshot().get("BE", "NL_1").is_none());
        assert!(
            guides
                .events_snapshot()
                .programs_for("IT", "SV01")
                .is_empty()
        );
        assert!(
            !guides
                .events_snapshot()
                .programs_for("NL", "SV01")
                .is_empty()
        );
    }
}
