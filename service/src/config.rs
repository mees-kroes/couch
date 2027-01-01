//! Settings from the environment, secrets from files. Secrets never go through the environment or arguments.
use std::{
    collections::{BTreeMap, HashMap},
    fmt, fs,
    net::SocketAddr,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::title::is_language;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{0} is missing or not usable")]
    Setting(&'static str),
    #[error("cannot read the file named by {0}")]
    File(&'static str),
    #[error("COUCH_LISTEN must be a loopback address: this service has no sign-in of its own")]
    NotLoopback,
    #[error(
        "COUCH_CLIENT_IP_HEADER must be set when COUCH_HOSTS names a non-local host: without it, all clients behind the proxy share one rate limit"
    )]
    MissingClientIpHeader,
    #[error("COUCH_GUIDE_CLOCK must be 'utc' or 'cet'")]
    InvalidGuideClock,
    #[error(
        "COUCH_CORS_ORIGINS no longer accepts 'null' or 'file://': use 'tizen' for the packaged Samsung TV app"
    )]
    LegacyCorsOrigin,
    #[error("COUCH_RECOMMENDER: {0}")]
    Recommender(String),
    #[error("COUCH_TV_GUIDES: {0}")]
    TvGuides(String),
}

const USER_AGENT_CHARS_MAX: usize = 300;
pub const DEFAULT_INTROS_URL: &str = "https://data.introdb.app/latest/segments.csv.gz";
/// The two lists Couch can read but never asks by itself: only who sets their address turns them on.
pub const DEFAULT_SUBTITLE_LIST_URL: &str = "https://opensubtitles-v3.strem.io/subtitles";
pub const DEFAULT_CHART_URL: &str =
    "https://www.netflix.com/tudum/top10/data/all-weeks-countries.tsv";
pub const DEFAULT_TMDB_EXPORTS_URL: &str = "https://files.tmdb.org/p/exports";

/// How Live TV programme timestamps from the provider are interpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GuideClock {
    /// Programme timestamps are real UTC.
    #[default]
    Utc,
    /// Programme timestamps carry Central European wall-clock times marked as UTC.
    Cet,
}

/// Text that must not end up in a log or an error.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("<secret>")
    }
}

/// One AIOStreams account. It has one profile or several.
#[derive(Debug, Clone)]
pub struct Household {
    /// Our own short name. The only part that may be shown.
    pub label: String,
    pub user: Secret,
    /// None until someone adds it with `couch admin password`.
    pub password: Option<Secret>,
    /// What AIOStreams sees as `User-Agent` when Couch asks for this household, so its rules for one kind of device count here too.
    pub user_agent: Option<String>,
    /// Live TV only shows on devices whose own `User-Agent` has this in it (lowercase). None: on every device.
    pub live_tv_only_on: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub listen: SocketAddr,
    pub state_dir: PathBuf,
    pub site_dir: PathBuf,
    pub aio_url: String,
    pub tmdb_url: String,
    pub tmdb_image_url: String,
    pub tmdb_exports_url: String,
    pub ratings_url: String,
    /// Weekly country chart TSV URL (`COUCH_CHART_URL`; `None` = off, which it is until somebody names a list).
    pub chart_url: Option<String>,
    /// When intros and credits are, for all series at once (`COUCH_INTROS_URL`; `None` when explicitly set to empty = off).
    pub intros_url: Option<String>,
    /// Where a subtitle lies that an add-on of the box could not get (`COUCH_SUBTITLE_LIST_URL`; `None` = off, which it is until somebody names a list).
    pub subtitle_list_url: Option<String>,
    /// `TMDB_READ_TOKEN`. Empty: the key the household has in AIOStreams.
    pub tmdb_token: Secret,
    pub households: Vec<Household>,
    /// Two capitals: which country's streaming services count for "streaming now".
    pub country: String,
    /// For a profile that did not choose one yet.
    pub language: String,
    /// The Host names this service answers to, so a web page elsewhere cannot reach it by a trick with DNS.
    pub hosts: Vec<String>,
    /// The header in which the proxy on this machine puts the address of the real client.
    pub client_ip_header: Option<String>,
    pub image_cache_bytes: u64,
    /// Public host names allowed when fetching redirected Live TV channel logos.
    pub logo_hosts: Vec<String>,
    /// Exact origins allowed by CORS for packaged apps. Empty means CORS is off.
    pub cors_origins: Vec<String>,
    /// Clock used to interpret Live TV guide timestamps from the provider.
    pub guide_clock: GuideClock,
    /// Live TV country lists, guides, live pictures and numbering rules (`COUCH_TV_GUIDES`).
    pub tv_guides: crate::tv_guides::TvGuidesConfig,
    /// Hosts films and channels may come from (`COUCH_STREAM_HOSTS`). Empty = every public host. A
    /// machine at home only counts when it is named here.
    pub stream_hosts: Vec<String>,
    /// Whether `diary.db` is enabled (`COUCH_DIARY=off` disables it).
    pub diary_enabled: bool,
    /// Whether background look-ahead searches are enabled (`COUCH_LOOK_AHEAD=off` disables them).
    pub look_ahead_enabled: bool,
    /// Hours before a title is due for look-ahead again (`COUCH_LOOK_AHEAD_HOURS`, 1..=720).
    pub look_ahead_hours: u32,
    /// Maximum background look-ahead searches per household per rolling 24 hours (`COUCH_LOOK_AHEAD_PER_DAY`, 0..=500).
    pub look_ahead_per_day: u32,
    /// Recommender configuration (built-in `recommender.toml`, optionally overlaid by `COUCH_RECOMMENDER`).
    pub recommender: recommender::RecommenderConfig,
    /// Unix socket of the fenced `couch scenes` helper (`COUCH_SCENES_SOCKET`; `None` = off).
    pub scenes_socket: Option<PathBuf>,
}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        let setting = |name: &str| std::env::var(name).ok().filter(|text| !text.is_empty());
        let listen: SocketAddr = setting("COUCH_LISTEN")
            .unwrap_or_else(|| "127.0.0.1:4185".to_owned())
            .parse()
            .map_err(|_| ConfigError::Setting("COUCH_LISTEN"))?;
        if !listen.ip().is_loopback() {
            return Err(ConfigError::NotLoopback);
        }
        // systemd puts the files of LoadCredential in this folder.
        let credentials = setting("CREDENTIALS_DIRECTORY").map(PathBuf::from);
        let households_path = setting("COUCH_HOUSEHOLDS")
            .map(PathBuf::from)
            .or_else(|| credentials.as_ref().map(|dir| dir.join("households.json")))
            .ok_or(ConfigError::Setting("COUCH_HOUSEHOLDS"))?;
        let households_text = fs::read_to_string(households_path)
            .map_err(|_| ConfigError::File("COUCH_HOUSEHOLDS"))?;
        let country = setting("COUCH_COUNTRY").unwrap_or_else(|| "US".to_owned());
        if country.len() != 2 || !country.bytes().all(|byte| byte.is_ascii_uppercase()) {
            return Err(ConfigError::Setting("COUCH_COUNTRY"));
        }
        let language = setting("COUCH_LANGUAGE").unwrap_or_else(|| "en".to_owned());
        if !is_language(&language) {
            return Err(ConfigError::Setting("COUCH_LANGUAGE"));
        }
        let mut households = households(&households_text)?;
        if let Some(path) = setting("COUCH_SERVICE_ENV") {
            households.push(service_household(Path::new(&path))?);
        }
        let metadata_file = setting("COUCH_METADATA_ENV")
            .map(PathBuf::from)
            .or_else(|| {
                let file = credentials.as_ref()?.join("metadata.env");
                file.exists().then_some(file)
            });
        let tmdb_token = own_tmdb_token(metadata_file.as_deref(), setting("TMDB_READ_TOKEN"))?;
        let mut hosts = vec![listen.to_string(), format!("localhost:{}", listen.port())];
        if let Some(more) = setting("COUCH_HOSTS") {
            hosts.extend(
                more.split(',')
                    .map(|host| host.trim().to_ascii_lowercase())
                    .filter(|host| !host.is_empty()),
            );
        }
        let cache_mb: u64 = match setting("COUCH_IMAGE_CACHE_MB") {
            Some(text) => text
                .parse()
                .map_err(|_| ConfigError::Setting("COUCH_IMAGE_CACHE_MB"))?,
            None => 1024,
        };
        let logo_hosts = match setting("COUCH_LOGO_HOSTS") {
            Some(text) => parse_public_hosts(&text, "COUCH_LOGO_HOSTS")?,
            None => Vec::new(),
        };
        let cors_origins = match setting("COUCH_CORS_ORIGINS") {
            Some(text) => parse_cors_origins(&text)?,
            None => Vec::new(),
        };
        let guide_clock = match setting("COUCH_GUIDE_CLOCK") {
            Some(text) => parse_guide_clock(&text)?,
            None => GuideClock::Utc,
        };
        let tv_guides = match setting("COUCH_TV_GUIDES") {
            Some(path) => crate::tv_guides::load_tv_guides_file(Path::new(&path))?,
            None => crate::tv_guides::TvGuidesConfig::default(),
        };
        let stream_hosts = match setting("COUCH_STREAM_HOSTS") {
            Some(text) => parse_stream_hosts(&text)?,
            None => Vec::new(),
        };
        let tmdb_exports_url = match setting("COUCH_TMDB_EXPORTS_URL") {
            Some(text) => parse_public_or_local_url(&text, "COUCH_TMDB_EXPORTS_URL")?
                .trim_end_matches('/')
                .to_owned(),
            None => DEFAULT_TMDB_EXPORTS_URL.to_owned(),
        };
        let chart_url = asked_url(std::env::var("COUCH_CHART_URL").ok(), "COUCH_CHART_URL")?;
        let intros_url = match std::env::var("COUCH_INTROS_URL") {
            Ok(text) => parse_optional_url(&text, "COUCH_INTROS_URL")?,
            Err(_) => Some(DEFAULT_INTROS_URL.to_owned()),
        };
        let subtitle_list_url = asked_url(
            std::env::var("COUCH_SUBTITLE_LIST_URL").ok(),
            "COUCH_SUBTITLE_LIST_URL",
        )?;
        let diary_enabled = match setting("COUCH_DIARY") {
            Some(text) => parse_diary_enabled(&text)?,
            None => true,
        };
        let look_ahead_enabled = match setting("COUCH_LOOK_AHEAD") {
            Some(text) => parse_on_off(&text, "COUCH_LOOK_AHEAD")?,
            None => true,
        };
        let look_ahead_hours = match setting("COUCH_LOOK_AHEAD_HOURS") {
            Some(text) => parse_u32_range(&text, 1, 720, "COUCH_LOOK_AHEAD_HOURS")?,
            None => 22,
        };
        let look_ahead_per_day = match setting("COUCH_LOOK_AHEAD_PER_DAY") {
            Some(text) => parse_u32_range(&text, 0, 500, "COUCH_LOOK_AHEAD_PER_DAY")?,
            None => 40,
        };
        let recommender = match setting("COUCH_RECOMMENDER") {
            Some(path) => {
                let text = fs::read_to_string(&path)
                    .map_err(|_| ConfigError::File("COUCH_RECOMMENDER"))?;
                recommender::RecommenderConfig::from_toml_overlay(&text)
                    .map_err(ConfigError::Recommender)?
            }
            None => {
                recommender::RecommenderConfig::from_builtin().map_err(ConfigError::Recommender)?
            }
        };
        let config = Self {
            listen,
            state_dir: setting("STATE_DIRECTORY")
                .or_else(|| setting("COUCH_STATE_DIR"))
                .map(PathBuf::from)
                .ok_or(ConfigError::Setting("COUCH_STATE_DIR"))?,
            site_dir: setting("COUCH_SITE_DIR")
                .map(PathBuf::from)
                .ok_or(ConfigError::Setting("COUCH_SITE_DIR"))?,
            aio_url: setting("COUCH_AIO_URL")
                .unwrap_or_else(|| "http://127.0.0.1:3000/jellyfin".to_owned())
                .trim_end_matches('/')
                .to_owned(),
            tmdb_url: "https://api.themoviedb.org/3".to_owned(),
            tmdb_image_url: "https://image.tmdb.org/t/p".to_owned(),
            tmdb_exports_url,
            ratings_url: "https://datasets.imdbws.com/title.ratings.tsv.gz".to_owned(),
            chart_url,
            intros_url,
            subtitle_list_url,
            tmdb_token,
            households,
            country,
            language,
            hosts,
            client_ip_header: setting("COUCH_CLIENT_IP_HEADER")
                .map(|name| name.to_ascii_lowercase()),
            image_cache_bytes: cache_mb.saturating_mul(1024 * 1024),
            logo_hosts,
            cors_origins,
            guide_clock,
            tv_guides,
            stream_hosts,
            diary_enabled,
            look_ahead_enabled,
            look_ahead_hours,
            look_ahead_per_day,
            recommender,
            scenes_socket: setting("COUCH_SCENES_SOCKET").map(PathBuf::from),
        };
        config.check_hosts_and_proxy()?;
        config.check_cors_origins()?;
        Ok(config)
    }

    /// Refuses to expose a non-local `COUCH_HOSTS` without `COUCH_CLIENT_IP_HEADER`,
    /// so clients behind a reverse proxy never collapse into one shared loopback address.
    pub fn check_hosts_and_proxy(&self) -> Result<(), ConfigError> {
        if self.hosts.iter().any(|host| !is_local_host(host)) && self.client_ip_header.is_none() {
            return Err(ConfigError::MissingClientIpHeader);
        }
        Ok(())
    }

    /// Checks `cors_origins` entries so `null` and `file://` are refused even when built directly.
    pub fn check_cors_origins(&self) -> Result<(), ConfigError> {
        for origin in &self.cors_origins {
            let lower = origin.trim().to_ascii_lowercase();
            check_cors_origin(&lower)?;
        }
        Ok(())
    }
}

fn is_local_host(host: &str) -> bool {
    if let Ok(addr) = host.parse::<std::net::IpAddr>() {
        return addr.is_loopback();
    }
    let bare = if let Some(bracketed) = host.strip_prefix('[') {
        let Some((inside, after)) = bracketed.split_once(']') else {
            return false;
        };
        if !after.is_empty()
            && after
                .strip_prefix(':')
                .is_none_or(|port| port.parse::<u16>().is_err())
        {
            return false;
        }
        inside
    } else if let Some((name, port)) = host.rsplit_once(':') {
        if port.parse::<u16>().is_err() {
            return false;
        }
        name
    } else {
        host
    };
    let lower = bare.trim_end_matches('.').to_ascii_lowercase();
    if lower == "localhost" {
        return true;
    }
    lower
        .parse::<std::net::IpAddr>()
        .is_ok_and(|addr| addr.is_loopback())
}

/// Checks whether `host` (already trimmed, lowercase, without trailing dot) is a valid public domain name.
pub(crate) fn is_valid_public_host(host: &str) -> bool {
    host.contains('.')
        && host.parse::<std::net::IpAddr>().is_err()
        && has_plain_labels(host)
        && crate::fetch::is_safe_public_url(&format!("https://{host}/"), &[])
}

fn has_plain_labels(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
}

/// Comma-separated public host names (used for `COUCH_LOGO_HOSTS`).
pub fn parse_public_hosts(
    text: &str,
    setting_name: &'static str,
) -> Result<Vec<String>, ConfigError> {
    parse_hosts(text, setting_name, is_valid_public_host)
}

/// `COUCH_STREAM_HOSTS`: public host names, and machines at home by name or IPv4 address.
pub fn parse_stream_hosts(text: &str) -> Result<Vec<String>, ConfigError> {
    parse_hosts(text, "COUCH_STREAM_HOSTS", |host| {
        is_valid_public_host(host) || (has_plain_labels(host) && crate::fetch::is_home_host(host))
    })
}

fn parse_hosts(
    text: &str,
    setting_name: &'static str,
    is_valid: impl Fn(&str) -> bool,
) -> Result<Vec<String>, ConfigError> {
    let mut hosts = Vec::new();
    for raw in text.split(',') {
        let host = raw.trim().trim_end_matches('.').to_ascii_lowercase();
        if !is_valid(&host) {
            return Err(ConfigError::Setting(setting_name));
        }
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    Ok(hosts)
}

/// The address of an outside list that is off until somebody names one.
fn asked_url(text: Option<String>, name: &'static str) -> Result<Option<String>, ConfigError> {
    text.map_or(Ok(None), |text| parse_optional_url(&text, name))
}

/// Empty turns it off (`Ok(None)`). Otherwise requires a public HTTPS URL or loopback HTTP URL.
fn parse_optional_url(text: &str, name: &'static str) -> Result<Option<String>, ConfigError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    parse_public_or_local_url(trimmed, name).map(Some)
}

fn parse_public_or_local_url(text: &str, name: &'static str) -> Result<String, ConfigError> {
    let url = text.trim();
    if url.is_empty() || url.len() > 2048 || url.bytes().any(|byte| byte <= b' ' || byte == 0x7f) {
        return Err(ConfigError::Setting(name));
    }
    if url.starts_with("https://") && crate::fetch::is_safe_public_url(url, &[]) {
        return Ok(url.to_owned());
    }
    if let Some(after) = url.strip_prefix("http://") {
        let authority = after.split(['/', '?', '#']).next().unwrap_or("");
        if !authority.is_empty() && !authority.contains('@') && is_local_host(authority) {
            return Ok(url.to_owned());
        }
    }
    Err(ConfigError::Setting(name))
}

fn parse_guide_clock(text: &str) -> Result<GuideClock, ConfigError> {
    match text.trim().to_ascii_lowercase().as_str() {
        "utc" => Ok(GuideClock::Utc),
        "cet" => Ok(GuideClock::Cet),
        _ => Err(ConfigError::InvalidGuideClock),
    }
}

fn parse_diary_enabled(text: &str) -> Result<bool, ConfigError> {
    parse_on_off(text, "COUCH_DIARY")
}

/// Whether titles come with their trailer. None at all until somebody sets `COUCH_TRAILERS=on`.
pub fn trailers_from_env() -> Result<bool, ConfigError> {
    asked_trailers(std::env::var("COUCH_TRAILERS").ok())
}

fn asked_trailers(text: Option<String>) -> Result<bool, ConfigError> {
    text.filter(|text| !text.is_empty())
        .map_or(Ok(false), |text| parse_on_off(&text, "COUCH_TRAILERS"))
}

fn parse_on_off(text: &str, name: &'static str) -> Result<bool, ConfigError> {
    match text.trim().to_ascii_lowercase().as_str() {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(ConfigError::Setting(name)),
    }
}

fn parse_u32_range(text: &str, min: u32, max: u32, name: &'static str) -> Result<u32, ConfigError> {
    let val: u32 = text
        .trim()
        .parse()
        .map_err(|_| ConfigError::Setting(name))?;
    if (min..=max).contains(&val) {
        Ok(val)
    } else {
        Err(ConfigError::Setting(name))
    }
}

/// Comma-separated exact origins for packaged apps, plus the keyword `tizen` for packaged Samsung
/// TV apps. Never `*`, `null`, `file://`, paths or credentials.
fn parse_cors_origins(text: &str) -> Result<Vec<String>, ConfigError> {
    let mut origins = Vec::new();
    for raw in text.split(',') {
        let origin = raw.trim().to_ascii_lowercase();
        check_cors_origin(&origin)?;
        if !origins.contains(&origin) {
            origins.push(origin);
        }
    }
    Ok(origins)
}

fn check_cors_origin(origin: &str) -> Result<(), ConfigError> {
    if origin == "null" || origin == "file://" {
        return Err(ConfigError::LegacyCorsOrigin);
    }
    if is_valid_cors_origin(origin) {
        Ok(())
    } else {
        Err(ConfigError::Setting("COUCH_CORS_ORIGINS"))
    }
}

fn is_valid_cors_origin(origin: &str) -> bool {
    if origin == "tizen" {
        return true;
    }
    if origin.is_empty()
        || origin.len() > 256
        || origin == "*"
        || origin.bytes().any(|byte| byte <= b' ' || byte == 0x7f)
    {
        return false;
    }
    let Some((scheme, authority)) = origin.split_once("://") else {
        return false;
    };
    let scheme_ok = scheme
        .bytes()
        .next()
        .is_some_and(|byte| byte.is_ascii_lowercase())
        && scheme.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"+.-".contains(&byte)
        });
    if !scheme_ok || scheme == "file" {
        return false;
    }
    if authority.is_empty()
        || authority.contains(['/', '?', '#', '@', '*'])
        || authority.starts_with('.')
        || authority.ends_with('.')
    {
        return false;
    }
    if let Some(bracketed) = authority.strip_prefix('[') {
        let Some((host, after)) = bracketed.split_once(']') else {
            return false;
        };
        let port_ok = after.is_empty()
            || after
                .strip_prefix(':')
                .is_some_and(|port| port.parse::<u16>().is_ok());
        return port_ok && host.parse::<std::net::Ipv6Addr>().is_ok();
    }
    let host = if let Some((host, port)) = authority.rsplit_once(':') {
        if port.parse::<u16>().is_err() {
            return false;
        }
        host
    } else {
        authority
    };
    !host.is_empty()
        && host
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b".-".contains(&byte))
}

#[derive(Deserialize)]
struct RawHousehold {
    uuid: String,
    password: Option<String>,
    user_agent: Option<String>,
    live_tv_only_on: Option<String>,
}

/// `{ "<group>": { "<name>": { "uuid": "...", "password": "..." or null } } }`. The groups are only for the reader.
/// `user_agent` and `live_tv_only_on` may stand beside them.
fn households(text: &str) -> Result<Vec<Household>, ConfigError> {
    let problem = || ConfigError::Setting("COUCH_HOUSEHOLDS");
    let groups: BTreeMap<String, BTreeMap<String, RawHousehold>> =
        serde_json::from_str(text).map_err(|_| problem())?;
    let mut found: Vec<Household> = Vec::new();
    for (label, raw) in groups.into_values().flatten() {
        let is_plain = (1..=20).contains(&label.len())
            && label
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
        if !is_plain || raw.uuid.is_empty() || found.iter().any(|held| held.label == label) {
            return Err(problem());
        }
        let is_line = |text: &String| {
            (1..=USER_AGENT_CHARS_MAX).contains(&text.trim().len())
                && text
                    .bytes()
                    .all(|byte| byte.is_ascii_graphic() || byte == b' ')
        };
        if ![&raw.user_agent, &raw.live_tv_only_on]
            .into_iter()
            .flatten()
            .all(is_line)
        {
            return Err(problem());
        }
        found.push(Household {
            label,
            user: Secret::new(raw.uuid),
            password: raw.password.map(Secret::new),
            user_agent: raw.user_agent.map(|text| text.trim().to_owned()),
            live_tv_only_on: raw
                .live_tv_only_on
                .map(|text| text.trim().to_ascii_lowercase()),
        });
    }
    Ok(found)
}

/// An account of the service itself, `base`, to try things out with. Not needed otherwise.
fn service_household(path: &Path) -> Result<Household, ConfigError> {
    let pairs = read_pairs(path).map_err(|_| ConfigError::File("COUCH_SERVICE_ENV"))?;
    let value = |name| {
        pairs
            .get(name)
            .map(Secret::new)
            .ok_or(ConfigError::Setting("COUCH_SERVICE_ENV"))
    };
    Ok(Household {
        label: "base".to_owned(),
        user: value("COUCH_ACCOUNT_BASE_USER")?,
        password: Some(value("COUCH_ACCOUNT_BASE_PASSWORD")?),
        user_agent: None,
        live_tv_only_on: None,
    })
}

/// `NAME=value` lines. Quotes around the whole value are taken off.
fn read_pairs(path: &Path) -> std::io::Result<HashMap<String, String>> {
    let mut pairs = HashMap::new();
    for line in fs::read_to_string(path)?.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        let bare = ['"', '\'']
            .iter()
            .find_map(|quote| value.strip_prefix(*quote)?.strip_suffix(*quote))
            .unwrap_or(value);
        pairs.insert(name.trim().to_owned(), bare.to_owned());
    }
    Ok(pairs)
}

/// Couch's own TMDB token, from its file or else from the environment. Empty when there is none.
fn own_tmdb_token(file: Option<&Path>, setting: Option<String>) -> Result<Secret, ConfigError> {
    let in_file = match file {
        Some(path) => read_pairs(path)
            .map_err(|_| ConfigError::File("COUCH_METADATA_ENV"))?
            .get("TMDB_READ_TOKEN")
            .cloned(),
        None => None,
    };
    let token = in_file
        .filter(|token| !token.trim().is_empty())
        .or(setting)
        .unwrap_or_default();
    Ok(Secret::new(token.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn households_with_and_without_a_password() {
        let text = r#"{ "families": { "home": { "uuid": "u-1", "password": "p=1#" } }, "solo": { "one": { "uuid": "u-2", "password": null } } }"#;
        let found = households(text).unwrap();
        assert_eq!(found[0].password.as_ref().unwrap().expose(), "p=1#");
        assert_eq!(
            (found[1].label.as_str(), found[1].password.is_none()),
            ("one", true)
        );
        let shown = format!("{found:?}");
        assert!(!shown.contains("p=1#") && !shown.contains("u-1"), "{shown}");
    }

    #[test]
    fn a_household_can_go_by_the_name_of_its_tv() {
        let text = r#"{ "a": { "home": { "uuid": "u", "user_agent": " My TV; Tizen 4.0 ", "live_tv_only_on": "Tizen 4.0" }, "other": { "uuid": "v" } } }"#;
        let found = households(text).unwrap();
        assert_eq!(found[0].user_agent.as_deref(), Some("My TV; Tizen 4.0"));
        assert_eq!(found[0].live_tv_only_on.as_deref(), Some("tizen 4.0"));
        assert_eq!(
            (&found[1].user_agent, &found[1].live_tv_only_on),
            (&None, &None)
        );
        for wrong in ["", " ", "a\\nb", "caf\u{e9}", &"x".repeat(301)] {
            for name in ["user_agent", "live_tv_only_on"] {
                let text =
                    format!(r#"{{ "a": {{ "home": {{ "uuid": "u", "{name}": "{wrong}" }} }} }}"#);
                assert!(households(&text).is_err(), "{text}");
            }
        }
    }

    #[test]
    fn labels_are_plain_and_different() {
        for text in [
            r#"{ "a": { "../x": { "uuid": "u" } } }"#,
            r#"{ "a": { "x": { "uuid": "u" } }, "b": { "x": { "uuid": "u" } } }"#,
            r#"{ "a": { "x": { "uuid": "" } } }"#,
            "[]",
        ] {
            assert!(households(text).is_err(), "{text}");
        }
    }

    #[test]
    fn values_may_have_quotes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.env");
        fs::write(&path, "# note\nA='b=c'\nD=e\n").unwrap();
        let pairs = read_pairs(&path).unwrap();
        assert_eq!(
            (pairs["A"].as_str(), pairs["D"].as_str(), pairs.len()),
            ("b=c", "e", 2)
        );
    }

    #[test]
    fn logo_hosts_only_allow_public_domain_names() {
        assert_eq!(
            parse_public_hosts(
                "Logos.Example, cdn.logos.example, logos.example",
                "COUCH_LOGO_HOSTS"
            )
            .unwrap(),
            ["logos.example", "cdn.logos.example"]
        );
        for bad in [
            "",
            "localhost",
            "127.0.0.1",
            "192.168.1.1",
            "logos.local",
            "logos.internal",
            "https://logos.example",
            "logos.example:8080",
            "*.logos.example",
            "intranet",
        ] {
            assert!(
                parse_public_hosts(bad, "COUCH_LOGO_HOSTS").is_err(),
                "{bad}"
            );
            assert!(
                parse_public_hosts(bad, "COUCH_STREAM_HOSTS").is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn cors_origins_only_allow_exact_origins() {
        assert_eq!(
            parse_cors_origins(
                "https://Localhost, capacitor://localhost, Tizen, http://localhost:8080"
            )
            .unwrap(),
            [
                "https://localhost",
                "capacitor://localhost",
                "tizen",
                "http://localhost:8080"
            ]
        );
        for legacy in ["null", "file://", "https://localhost, null", "FILE://"] {
            let err = parse_cors_origins(legacy).unwrap_err();
            assert!(
                matches!(err, ConfigError::LegacyCorsOrigin),
                "{legacy}: {err}"
            );
            assert!(err.to_string().contains("tizen"), "{err}");
        }
        for bad in [
            "",
            "*",
            "https://*",
            "https://localhost/",
            "https://localhost/path",
            "https://user:pass@localhost",
            "https://localhost:99999",
            "file://something",
            "localhost",
        ] {
            assert!(parse_cors_origins(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn non_local_hosts_require_client_ip_header() {
        for local in [
            "localhost",
            "localhost:4185",
            "127.0.0.1",
            "127.0.0.1:4185",
            "[::1]:4185",
            "::1",
        ] {
            assert!(is_local_host(local), "{local}");
        }
        for remote in [
            "couch.example.org",
            "couch.example.org:443",
            "192.168.1.5:4185",
            "box.local",
            "",
        ] {
            assert!(!is_local_host(remote), "{remote}");
        }
    }

    #[test]
    fn guide_clock_only_allows_utc_or_cet() {
        assert_eq!(GuideClock::default(), GuideClock::Utc);
        assert_eq!(parse_guide_clock("utc").unwrap(), GuideClock::Utc);
        assert_eq!(parse_guide_clock("UTC").unwrap(), GuideClock::Utc);
        assert_eq!(parse_guide_clock("cet").unwrap(), GuideClock::Cet);
        assert_eq!(parse_guide_clock(" CET ").unwrap(), GuideClock::Cet);
        for bad in ["", "cest", "europe/amsterdam", "gmt+1", "local", "1"] {
            let error = parse_guide_clock(bad).unwrap_err();
            assert_eq!(
                error.to_string(),
                "COUCH_GUIDE_CLOCK must be 'utc' or 'cet'"
            );
        }
    }

    #[test]
    fn diary_setting_allows_only_on_or_off() {
        assert!(parse_diary_enabled("on").unwrap());
        assert!(parse_diary_enabled(" ON ").unwrap());
        assert!(!parse_diary_enabled("off").unwrap());
        assert!(!parse_diary_enabled("OFF").unwrap());
        for bad in ["", "yes", "no", "0", "1", "true"] {
            assert!(parse_diary_enabled(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn lists_of_others_are_off_until_somebody_names_one() {
        for name in ["COUCH_CHART_URL", "COUCH_SUBTITLE_LIST_URL"] {
            assert_eq!(asked_url(None, name).unwrap(), None);
            assert_eq!(asked_url(Some(String::new()), name).unwrap(), None);
            assert_eq!(
                asked_url(Some(DEFAULT_CHART_URL.to_owned()), name)
                    .unwrap()
                    .as_deref(),
                Some(DEFAULT_CHART_URL)
            );
            assert!(asked_url(Some("http://lists.example/a.tsv".to_owned()), name).is_err());
        }
    }

    #[test]
    fn chart_url_accepts_empty_off_public_https_and_loopback_http() {
        assert_eq!(parse_optional_url("", "COUCH_CHART_URL").unwrap(), None);
        assert_eq!(parse_optional_url("   ", "COUCH_CHART_URL").unwrap(), None);
        assert_eq!(
            parse_optional_url(DEFAULT_CHART_URL, "COUCH_CHART_URL")
                .unwrap()
                .as_deref(),
            Some(DEFAULT_CHART_URL)
        );
        assert_eq!(
            parse_optional_url("http://127.0.0.1:4999/top10.tsv", "COUCH_CHART_URL")
                .unwrap()
                .as_deref(),
            Some("http://127.0.0.1:4999/top10.tsv")
        );
        for bad in [
            "http://www.netflix.com/top10.tsv",
            "http://169.254.169.254/latest",
            "https://10.0.0.1/top10.tsv",
            "file:///tmp/top10.tsv",
        ] {
            assert!(parse_optional_url(bad, "COUCH_CHART_URL").is_err(), "{bad}");
        }
    }

    #[test]
    fn look_ahead_settings_validate_ranges() {
        assert!(parse_on_off("on", "COUCH_LOOK_AHEAD").unwrap());
        assert!(!parse_on_off(" off ", "COUCH_LOOK_AHEAD").unwrap());
        assert!(parse_on_off("yes", "COUCH_LOOK_AHEAD").is_err());

        assert_eq!(
            parse_u32_range("1", 1, 720, "COUCH_LOOK_AHEAD_HOURS").unwrap(),
            1
        );
        assert_eq!(
            parse_u32_range(" 22 ", 1, 720, "COUCH_LOOK_AHEAD_HOURS").unwrap(),
            22
        );
        assert_eq!(
            parse_u32_range("720", 1, 720, "COUCH_LOOK_AHEAD_HOURS").unwrap(),
            720
        );
        for bad in ["", "0", "721", "-1", "abc"] {
            assert!(
                parse_u32_range(bad, 1, 720, "COUCH_LOOK_AHEAD_HOURS").is_err(),
                "{bad}"
            );
        }

        assert_eq!(
            parse_u32_range("0", 0, 500, "COUCH_LOOK_AHEAD_PER_DAY").unwrap(),
            0
        );
        assert_eq!(
            parse_u32_range("40", 0, 500, "COUCH_LOOK_AHEAD_PER_DAY").unwrap(),
            40
        );
        assert_eq!(
            parse_u32_range("500", 0, 500, "COUCH_LOOK_AHEAD_PER_DAY").unwrap(),
            500
        );
        for bad in ["", "501", "-1", "many"] {
            assert!(
                parse_u32_range(bad, 0, 500, "COUCH_LOOK_AHEAD_PER_DAY").is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn trailers_are_off_until_somebody_turns_them_on() {
        let asked = |text: Option<&str>| asked_trailers(text.map(str::to_owned));
        assert!(!asked(None).unwrap());
        assert!(!asked(Some("")).unwrap());
        assert!(asked(Some("on")).unwrap());
        assert!(!asked(Some("off")).unwrap());
        assert!(asked(Some("no")).is_err());
    }

    #[test]
    fn the_own_tmdb_token_is_optional_and_its_file_wins() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("metadata.env");
        let token = |file: Option<&Path>, setting: Option<&str>| {
            own_tmdb_token(file, setting.map(str::to_owned)).map(|token| token.expose().to_owned())
        };
        assert_eq!(token(None, None).unwrap(), "");
        assert_eq!(token(None, Some("from-setting")).unwrap(), "from-setting");
        fs::write(&file, "# nothing yet\nTMDB_READ_TOKEN=\n").unwrap();
        assert_eq!(token(Some(&file), None).unwrap(), "");
        assert_eq!(
            token(Some(&file), Some("from-setting")).unwrap(),
            "from-setting"
        );
        fs::write(&file, "TMDB_READ_TOKEN=from-file\n").unwrap();
        assert_eq!(
            token(Some(&file), Some("from-setting")).unwrap(),
            "from-file"
        );
        assert!(token(Some(&dir.path().join("gone.env")), None).is_err());
    }
}
