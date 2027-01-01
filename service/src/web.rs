//! The web server: who may ask what, and how often. What is in a page is up to `pages.rs`.
use std::{
    cell::OnceCell,
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

use axum::{
    Extension, Json, Router,
    body::{Body, Bytes},
    extract::{
        ConnectInfo, Path as UrlPath, Query, RawQuery, Request, State,
        connect_info::Connected,
        rejection::{JsonRejection, PathRejection},
    },
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
    serve::IncomingStream,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::{net::TcpListener, sync::Semaphore};

use crate::{
    aio::Profile,
    config::Config,
    diary::{
        Diary, OwnPlay,
        ingest::{DIARY_BODY_MAX, clean_started_from, route_pattern},
        store::PlayStartInput,
    },
    error::{PageError, PageResult},
    fetch::locked,
    gate::{CodeGate, Limiter, OpenAnswer, OpenCount, block_of},
    images::{CHANNEL, Images, LIVE, Picture},
    keep::{Device, Keep, is_valid_code},
    live::is_channel_id,
    live_pictures::{CachedLivePicture, LivePictureSize},
    log::note,
    pages::{DislikeRequest, LiveQuery, Pages, ShownRequest},
    playback::{
        ChooseRequest, EpisodeRef, FailReason, LivePlayRequest, NextAnswer, NextRequest,
        PLACES_MAX, PlacesRequest, PlayAnswer, PlayReport, PlayRequest, Playback, ReadyAnswer,
        RejectRequest, WatchedRequest,
    },
    scenes::{Kept, parse_scene_second},
    settings::{Settings, TitleChoice},
    store::now_ms,
    title::{Kind, TitleId, is_item_id},
    tmdb::ENGLISH,
};

const BODY_BYTES_MAX: usize = 4096;
const SHOWN_BODY_BYTES_MAX: usize = 16 * 1024;
const PLACES_BODY_BYTES_MAX: usize = 16 * 1024;
const WATCHED_BODY_BYTES_MAX: usize = 64 * 1024;
const SEND_TIME: Duration = Duration::from_secs(5);
/// A little longer than the very first page may take.
const ANSWER_TIME: Duration = Duration::from_secs(45);
/// Preparing the next version of a film takes at most 20 seconds.
const NEXT_ANSWER_TIME: Duration = Duration::from_secs(20);
/// A page of a TV has some 40 pictures, and someone scrolls through a few hundred.
const FILES_PER_MINUTE: u32 = 1500;
/// Answers that wait to be read, for somebody without a device. Five screens that open at once need some 150.
const OPEN_BY_ADDRESS_MAX: usize = 256;
const API_PER_MINUTE: u32 = 300;
const DEVICE_PER_MINUTE: u32 = 200;
/// Typing 5 letters/s with 2 `quick=1` repeats each is 900 calls/min; leave plenty of headroom.
const SEARCH_DEVICE_PER_MINUTE: u32 = 1500;
const WATCHED_PER_MINUTE: u32 = 60;
const PLACES_PER_MINUTE: u32 = 6;
const CONNECT_PER_MINUTE_ADDRESS: u32 = 10;
const CONNECT_PER_MINUTE_HOUSEHOLD: u32 = 10;
/// A device token has 64 characters.
const TOKEN_LENGTH: usize = 64;
/// Whether an outside subtitle was held against the film: `right` or `unchecked`.
const SUBTITLE_TIMING: HeaderName = HeaderName::from_static("x-couch-timing");
const FILE_BYTES_MAX: u64 = 16 * 1024 * 1024;
/// Maximum blocking picture requests across posters, channel logos, and live previews combined.
const PICTURES_AT_ONCE: usize = 24;
/// Maximum blocking live picture fetches, leaving half of the picture gate free for posters and logos.
const LIVE_PICTURES_AT_ONCE: usize = 12;
/// How long a live picture waits at the gate before the answer is 404 (not kept by a browser): the page asks
/// for a new one soon enough.
const LIVE_PICTURE_GATE_WAIT: Duration = Duration::from_secs(3);
/// A poster or a logo is asked for once. A whole new home at a time takes a while, so these wait longer.
const PICTURE_GATE_WAIT: Duration = Duration::from_secs(20);
/// How long a browser keeps a live picture: a while when the address says of which moment it is (`?t=`).
const LIVE_PICTURE_KEEP: &str = "private, max-age=10";
const LIVE_PICTURE_KEEP_TIMED: &str = "private, max-age=60";
/// The whole front end, with room for a few versions of the app.
const SITE_BYTES_MAX: usize = 32 * 1024 * 1024;

/// Trailers play in a frame of YouTube. Everything else comes from here.
const CONTENT_POLICY: &str = "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; \
    frame-src https://www.youtube-nocookie.com; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

pub struct App {
    pub pages: Pages,
    pub playback: Arc<Playback>,
    pub keep: Arc<Keep>,
    pub images: Arc<Images>,
    pub diary: Arc<Diary>,
    site_dir: PathBuf,
    site_files: SiteFiles,
    hosts: Vec<String>,
    cors_origins: Vec<(String, HeaderValue)>,
    cors_tizen: bool,
    client_ip_header: Option<HeaderName>,
    open_by_address: Arc<OpenCount>,
    files_by_address: Limiter<IpAddr>,
    files_by_device: Limiter<String>,
    api_by_address: Limiter<IpAddr>,
    api_by_device: Limiter<String>,
    search_by_device: Limiter<String>,
    watched_by_device: Limiter<String>,
    places_by_device: Limiter<String>,
    connect_by_address: Limiter<IpAddr>,
    connect_by_household: Limiter<String>,
    codes: CodeGate,
    pictures_all: Arc<Semaphore>,
    pictures_live: Arc<Semaphore>,
}

type Shared = State<Arc<App>>;

/// One connection. It remembers whose answer it carries, until the next question comes in or it closes.
#[derive(Clone)]
pub struct Line {
    peer: SocketAddr,
    carries: Arc<Mutex<Option<OpenAnswer>>>,
}

impl Connected<IncomingStream<'_, TcpListener>> for Line {
    fn connect_info(stream: IncomingStream<'_, TcpListener>) -> Self {
        Self {
            peer: *stream.remote_addr(),
            carries: Arc::default(),
        }
    }
}

/// A file of the front end, and the tag that tells when it last changed.
struct SiteFile {
    tag: HeaderValue,
    bytes: Bytes,
}

/// Files of the front end that were asked for before. Everybody who reads one shares the same copy.
#[derive(Default)]
struct SiteFiles(Mutex<HashMap<PathBuf, SiteFile>>);

impl SiteFiles {
    fn read(&self, path: PathBuf, tag: &HeaderValue) -> Option<Bytes> {
        if let Some(file) = locked(&self.0).get(&path).filter(|file| file.tag == tag) {
            return Some(file.bytes.clone());
        }
        let bytes = Bytes::from(std::fs::read(&path).ok()?);
        let mut held = locked(&self.0);
        let size: usize = held.values().map(|file| file.bytes.len()).sum();
        if size + bytes.len() > SITE_BYTES_MAX {
            held.clear();
        }
        let file = SiteFile {
            tag: tag.clone(),
            bytes: bytes.clone(),
        };
        held.insert(path, file);
        Some(bytes)
    }
}

/// Where a request really came from.
#[derive(Debug, Clone, Copy)]
struct Client(IpAddr);

/// A device already authenticated and counted once in `guard`, and whether it shows the Live TV of its household.
#[derive(Clone)]
struct AuthedDevice(Device, bool);

/// A picture request whose `image_key` was already verified and counted once in `guard`.
#[derive(Clone)]
struct AuthedImageHousehold(String);

/// Error key attached to failed responses for diary metrics without touching response bodies.
#[derive(Clone, Copy)]
struct ErrorKey(&'static str);

impl App {
    /// None when the name of the header for client addresses is no header name.
    pub fn new(
        config: &Config,
        pages: Pages,
        playback: Arc<Playback>,
        keep: Arc<Keep>,
        images: Arc<Images>,
        diary: Arc<Diary>,
    ) -> Option<Self> {
        let client_ip_header = match &config.client_ip_header {
            Some(name) => Some(HeaderName::try_from(name.as_str()).ok()?),
            None => None,
        };
        let mut cors_origins = Vec::with_capacity(config.cors_origins.len());
        let mut cors_tizen = false;
        for origin in &config.cors_origins {
            let lower = origin.trim().to_ascii_lowercase();
            if lower == "tizen" {
                cors_tizen = true;
                continue;
            }
            let value = HeaderValue::from_str(&lower).ok()?;
            cors_origins.push((lower, value));
        }
        Some(Self {
            pages,
            playback,
            keep,
            images,
            diary,
            site_dir: config.site_dir.clone(),
            site_files: SiteFiles::default(),
            hosts: config.hosts.clone(),
            cors_origins,
            cors_tizen,
            client_ip_header,
            open_by_address: OpenCount::new(OPEN_BY_ADDRESS_MAX),
            files_by_address: Limiter::new(FILES_PER_MINUTE),
            files_by_device: Limiter::new(FILES_PER_MINUTE),
            api_by_address: Limiter::new(API_PER_MINUTE),
            api_by_device: Limiter::new(DEVICE_PER_MINUTE),
            search_by_device: Limiter::new(SEARCH_DEVICE_PER_MINUTE),
            watched_by_device: Limiter::new(WATCHED_PER_MINUTE),
            places_by_device: Limiter::new(PLACES_PER_MINUTE),
            connect_by_address: Limiter::new(CONNECT_PER_MINUTE_ADDRESS),
            connect_by_household: Limiter::new(CONNECT_PER_MINUTE_HOUSEHOLD),
            codes: CodeGate::default(),
            pictures_all: Arc::new(Semaphore::new(PICTURES_AT_ONCE)),
            pictures_live: Arc::new(Semaphore::new(LIVE_PICTURES_AT_ONCE)),
        })
    }

    fn is_our_host(&self, headers: &HeaderMap) -> bool {
        let host = headers
            .get(header::HOST)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        self.hosts.contains(&host)
    }

    fn allowed_cors_origin(&self, headers: &HeaderMap) -> Option<HeaderValue> {
        let origin = headers.get(header::ORIGIN)?.to_str().ok()?;
        if self.cors_tizen && matches!(origin, "null" | "file://") {
            let user_agent = headers
                .get(header::USER_AGENT)
                .and_then(|value| value.to_str().ok())
                .unwrap_or("");
            // Not every model tells its apps apart from its own browser, so the name of that browser
            // is no reason to refuse. Such a page has no token, and may do nothing without one.
            let is_tizen_webapp = user_agent.contains("Tizen");
            let has_web_referer = headers
                .get(header::REFERER)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| {
                    let lower = value.trim().to_ascii_lowercase();
                    lower.starts_with("http://") || lower.starts_with("https://")
                });
            // The browser compares the answer letter by letter with what it called itself.
            let same = if origin == "null" { "null" } else { "file://" };
            return (is_tizen_webapp && !has_web_referer).then_some(HeaderValue::from_static(same));
        }
        self.cors_origins
            .iter()
            .find(|(allowed, _)| allowed == origin)
            .map(|(_, value)| value.clone())
    }

    /// The profile, if it belongs to the household of the authenticated device.
    fn profile(&self, device: &Device, id: Option<&str>) -> PageResult<Profile> {
        let id = id.ok_or(PageError::BadRequest)?;
        let profiles = self.pages.refresher.profiles(&device.household)?;
        if profiles.is_empty() {
            return Err(PageError::NotReadyAfter(Duration::from_secs(2)));
        }
        let profile = profiles
            .into_iter()
            .find(|profile| profile.id == id)
            .ok_or(PageError::UnknownProfile)?;
        if profile.is_locked {
            Err(PageError::LockedProfile)
        } else {
            Ok(profile)
        }
    }
}

impl IntoResponse for PageError {
    fn into_response(self) -> Response {
        let (status, key) = match &self {
            Self::UnknownDevice => (StatusCode::UNAUTHORIZED, "unknown_device"),
            Self::UnknownProfile => (StatusCode::NOT_FOUND, "unknown_profile"),
            Self::LockedProfile => (StatusCode::FORBIDDEN, "locked_profile"),
            Self::UnknownTitle => (StatusCode::NOT_FOUND, "unknown_title"),
            Self::UnknownWord => (StatusCode::NOT_FOUND, "unknown_word"),
            Self::UnknownChannel => (StatusCode::NOT_FOUND, "unknown_channel"),
            Self::UnknownPlay => (StatusCode::NOT_FOUND, "unknown_play"),
            Self::UnknownImage => (StatusCode::NOT_FOUND, "unknown_image"),
            Self::NotReady | Self::NotReadyAfter(_) => {
                (StatusCode::SERVICE_UNAVAILABLE, "not_ready")
            }
            Self::NotAvailable => (StatusCode::NOT_IMPLEMENTED, "not_available"),
            Self::BadRequest => (StatusCode::BAD_REQUEST, "bad_request"),
            Self::WrongCode => (StatusCode::FORBIDDEN, "wrong_code"),
            Self::TooManyDevices => (StatusCode::CONFLICT, "too_many_devices"),
            Self::SearchBusy => (StatusCode::CONFLICT, "search_busy"),
            Self::WrongSubtitle => (StatusCode::UNPROCESSABLE_ENTITY, "wrong_subtitle"),
            Self::TooManyRequests(_) => (StatusCode::TOO_MANY_REQUESTS, "too_many_requests"),
            Self::Store(error) => {
                note(&error.to_string());
                (StatusCode::INTERNAL_SERVER_ERROR, "internal")
            }
        };
        let mut response = (status, Json(json!({ "error": key }))).into_response();
        response.extensions_mut().insert(ErrorKey(key));
        if let Self::TooManyRequests(wait) | Self::NotReadyAfter(wait) = self {
            // Rounded up, so that asking again after this long does work.
            let seconds = (wait.as_secs() + u64::from(wait.subsec_nanos() > 0)).max(1);
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
        }
        response
    }
}

/// Runs `work` where it may wait for files and other servers.
async fn answer<Page: Serialize + Send + 'static>(
    work: impl FnOnce() -> PageResult<Page> + Send + 'static,
) -> Response {
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(page)) => Json(page).into_response(),
        Ok(Err(error)) => error.into_response(),
        Err(_) => refusal(StatusCode::INTERNAL_SERVER_ERROR, "internal"),
    }
}

fn refusal(status: StatusCode, key: &'static str) -> Response {
    let mut response = (status, Json(json!({ "error": key }))).into_response();
    response.extensions_mut().insert(ErrorKey(key));
    response
}

/// Everything that can follow the `?`. Each page looks at its own part.
#[derive(Debug, Default, Deserialize)]
struct Asked {
    profile: Option<String>,
    q: Option<String>,
    word: Option<String>,
    quick: Option<String>,
    genre: Option<String>,
    country: Option<String>,
    kind: Option<String>,
    season: Option<u32>,
    episode: Option<u32>,
    from: Option<String>,
    after: Option<usize>,
    seen: Option<String>,
    list: Option<String>,
    count: Option<String>,
    at: Option<String>,
    number: Option<String>,
}

/// Key, size and file.
type PicturePath = (String, String, String);
/// Key, play id, file id and `{second}.jpg`.
type ScenePath = (String, String, String, String);
type InPath<Parts> = Result<UrlPath<Parts>, PathRejection>;

type Asks = Result<Query<Asked>, axum::extract::rejection::QueryRejection>;

fn authed_device(device: Option<Extension<AuthedDevice>>) -> PageResult<Device> {
    device
        .map(|Extension(AuthedDevice(device, _))| device)
        .ok_or(PageError::UnknownDevice)
}

fn shows_live(device: Option<&Extension<AuthedDevice>>) -> bool {
    device.is_some_and(|Extension(AuthedDevice(_, shows_live))| *shows_live)
}

/// A page for one profile, also handing the authenticated device to the handler.
async fn page_with_device<Page: Serialize + Send + 'static>(
    app: Arc<App>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
    make: impl FnOnce(&App, &Device, &Profile, Asked) -> PageResult<Page> + Send + 'static,
) -> Response {
    answer(move || {
        let device = authed_device(device)?;
        let Query(asked) = asks.map_err(|_| PageError::BadRequest)?;
        let profile = app.profile(&device, asked.profile.as_deref())?;
        make(&app, &device, &profile, asked)
    })
    .await
}

/// A page for one profile.
async fn page<Page: Serialize + Send + 'static>(
    app: Arc<App>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
    make: impl FnOnce(&App, &Profile, Asked) -> PageResult<Page> + Send + 'static,
) -> Response {
    page_with_device(app, device, asks, |app, _device, profile, asked| {
        make(app, profile, asked)
    })
    .await
}

fn title_id(path: InPath<String>) -> PageResult<TitleId> {
    let UrlPath(text) = path.map_err(|_| PageError::UnknownTitle)?;
    TitleId::parse(&text).ok_or(PageError::UnknownTitle)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Connecting {
    code: String,
    /// What to call this device, such as "TV in the living room".
    #[serde(default)]
    name: String,
}

fn is_json_content_type(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|text| text.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
}

async fn connect(
    State(app): Shared,
    Extension(Client(address)): Extension<Client>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !is_json_content_type(&headers) {
        return refusal(StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_media_type");
    }
    let Ok(asked) = serde_json::from_slice::<Connecting>(&body) else {
        return PageError::BadRequest.into_response();
    };
    if !is_valid_code(&asked.code) {
        return PageError::BadRequest.into_response();
    }
    // Count the address and enter the code gate BEFORE spawning a blocking thread for slow PBKDF2.
    let now = Instant::now();
    if !app.connect_by_address.allows(block_of(address), now) {
        return PageError::TooManyRequests(Duration::from_secs(6)).into_response();
    }
    if let Err(wait) = app.codes.enter(address, now) {
        return PageError::TooManyRequests(wait).into_response();
    }
    answer(move || {
        let found = app.keep.household_of_code(&asked.code)?;
        let Some(household) = found.filter(|label| app.pages.has_household(label)) else {
            app.codes.finish_failed(address);
            return Err(PageError::WrongCode);
        };
        if !app
            .connect_by_household
            .allows(household.clone(), Instant::now())
        {
            app.codes.finish_failed(address);
            return Err(PageError::TooManyRequests(Duration::from_secs(6)));
        }
        let Some(added) = app.keep.add_device(&household, &asked.name)? else {
            app.codes.finish_failed(address);
            return Err(PageError::TooManyDevices);
        };
        app.codes.was_right(address);
        note(&format!("{household}: a device connected"));
        Ok(json!({ "token": added.token, "household": household, "images": images_at(&added.image_key) }))
    })
    .await
}

async fn disconnect(State(app): Shared, device: Option<Extension<AuthedDevice>>) -> Response {
    answer(move || {
        let device = authed_device(device)?;
        app.keep.remove_device(&device.household, &device.id)?;
        app.diary.device_left(&device.id);
        note(&format!("{}: a device disconnected", device.household));
        Ok(json!({ "ok": true }))
    })
    .await
}

/// What comes before the size and the name of a picture.
fn images_at(key: &str) -> String {
    format!("/img/{key}/")
}

/// Puts the picture key of this device in front of where the small pictures of a film are.
fn attach_picture_key(keep: &Keep, device_id: &str, ready: &mut ReadyAnswer) -> PageResult<()> {
    if let Some(scenes) = ready.scenes.as_mut() {
        scenes.insert_str(0, &images_at(&keep.image_key(device_id)?));
    }
    Ok(())
}

fn with_picture_key(
    keep: &Keep,
    device_id: &str,
    mut answer: PlayAnswer,
) -> PageResult<PlayAnswer> {
    if let PlayAnswer::Ready(ready) = &mut answer {
        attach_picture_key(keep, device_id, ready)?;
    }
    Ok(answer)
}

async fn profiles(State(app): Shared, device: Option<Extension<AuthedDevice>>) -> Response {
    answer(move || {
        let shows_live = shows_live(device.as_ref());
        let device = authed_device(device)?;
        let images = images_at(&app.keep.image_key(&device.id)?);
        let mut page = app.pages.profiles(&device.household, images)?;
        page.has_live_tv &= shows_live;
        Ok(page)
    })
    .await
}

async fn health(State(app): Shared, device: Option<Extension<AuthedDevice>>) -> Response {
    answer(move || {
        let mut page = app
            .pages
            .health(&authed_device(device)?.household, app.diary.is_enabled())?;
        page.can.push("next");
        Ok(page)
    })
    .await
}

async fn languages(State(app): Shared, device: Option<Extension<AuthedDevice>>) -> Response {
    answer(move || {
        let _device = authed_device(device)?;
        app.pages.languages()
    })
    .await
}

async fn home(State(app): Shared, device: Option<Extension<AuthedDevice>>, asks: Asks) -> Response {
    let shows_live = shows_live(device.as_ref());
    page(app, device, asks, move |app, profile, _| {
        let mut page = app.pages.home(profile)?;
        page.has_live_tv &= shows_live;
        Ok(page)
    })
    .await
}

fn parse_seen(raw: Option<&str>) -> PageResult<Vec<TitleId>> {
    const SEEN_RAW_MAX: usize = 6_000;
    let Some(raw_text) = raw else {
        return Ok(Vec::new());
    };
    if raw_text.len() > SEEN_RAW_MAX {
        return Err(PageError::BadRequest);
    }
    let text = raw_text.trim();
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let mut ids = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (count, part) in text.split(',').enumerate() {
        if count >= crate::pages::ROW_MAX_ITEMS {
            return Err(PageError::BadRequest);
        }
        let id = TitleId::parse(part.trim()).ok_or(PageError::BadRequest)?;
        if seen.insert(id.clone()) {
            ids.push(id);
        }
    }
    Ok(ids)
}

async fn get_row(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
) -> Response {
    page(app, device, asks, move |app, profile, asked| {
        let UrlPath(key) = path.map_err(|_| PageError::BadRequest)?;
        let after = asked.after.unwrap_or(0);
        let seen = parse_seen(asked.seen.as_deref())?;
        app.pages.row(profile, &key, after, &seen)
    })
    .await
}

async fn pick(State(app): Shared, device: Option<Extension<AuthedDevice>>, asks: Asks) -> Response {
    page(app, device, asks, |app, profile, _| app.pages.pick(profile)).await
}

async fn why(State(app): Shared, device: Option<Extension<AuthedDevice>>, asks: Asks) -> Response {
    page(app, device, asks, |app, profile, _| app.pages.why(profile)).await
}

async fn history(
    State(app): Shared,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
) -> Response {
    page(app, device, asks, |app, profile, asked| {
        app.pages.history(profile, asked.from.as_deref())
    })
    .await
}

async fn record_shown(
    State(app): Shared,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
    body: Result<Json<ShownRequest>, JsonRejection>,
) -> Response {
    page(app, device, asks, move |app, profile, _| {
        let Json(request) = body.map_err(|_| PageError::BadRequest)?;
        app.pages.record_shown(profile, &request)?;
        Ok(json!({ "ok": true }))
    })
    .await
}

async fn record_places(
    State(app): Shared,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
    body: Result<Json<PlacesRequest>, JsonRejection>,
) -> Response {
    answer(move || {
        let device = authed_device(device)?;
        let Query(asked) = asks.map_err(|_| PageError::BadRequest)?;
        let profile = app.profile(&device, asked.profile.as_deref())?;
        let Json(request) = body.map_err(|_| PageError::BadRequest)?;
        if request.places.len() > PLACES_MAX {
            return Err(PageError::BadRequest);
        }
        if !app.places_by_device.allows(device.id, Instant::now()) {
            return Err(PageError::TooManyRequests(Duration::from_secs(10)));
        }
        app.playback.sync_places(&profile, request.places)
    })
    .await
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WebWatchedRequest {
    watched: Option<bool>,
    elsewhere: Option<bool>,
    season: Option<u32>,
    episode: Option<u32>,
    at: Option<f64>,
    up_to: Option<EpisodeRef>,
    episodes: Option<Vec<[u32; 2]>>,
}

async fn set_watched(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
    body: Result<Json<WebWatchedRequest>, JsonRejection>,
) -> Response {
    answer(move || {
        let device = authed_device(device)?;
        let Query(asked) = asks.map_err(|_| PageError::BadRequest)?;
        let profile = app.profile(&device, asked.profile.as_deref())?;
        let id = title_id(path)?;
        let Json(request) = body.map_err(|_| PageError::BadRequest)?;
        if !app.watched_by_device.allows(device.id, Instant::now()) {
            return Err(PageError::TooManyRequests(Duration::from_secs(2)));
        }
        let is_plain_whole = request.season.is_none()
            && request.episode.is_none()
            && request.at.is_none()
            && request.up_to.is_none()
            && request.episodes.is_none();
        if request.elsewhere == Some(true) {
            let Some(watched) = request.watched else {
                return Err(PageError::BadRequest);
            };
            if !is_plain_whole {
                return Err(PageError::BadRequest);
            }
            let out = app.pages.set_watched_elsewhere(&profile, &id, watched)?;
            return serde_json::to_value(out).map_err(|_| PageError::BadRequest);
        }
        let is_plain_unwatch = request.watched == Some(false) && is_plain_whole;
        let was_elsewhere = is_plain_unwatch && app.pages.is_seen_elsewhere(&profile, &id)?;
        if was_elsewhere && !app.pages.has_aio_watch_for(&profile, &id)? {
            let out = app.pages.set_watched_elsewhere(&profile, &id, false)?;
            return serde_json::to_value(out).map_err(|_| PageError::BadRequest);
        }
        let inner = WatchedRequest {
            watched: request.watched,
            season: request.season,
            episode: request.episode,
            at: request.at,
            up_to: request.up_to,
            episodes: request.episodes,
        };
        let out = app.playback.set_watched(&profile, &id, inner)?;
        if was_elsewhere {
            app.pages.clear_seen_elsewhere_local(&profile, &id)?;
        }
        serde_json::to_value(out).map_err(|_| PageError::BadRequest)
    })
    .await
}

async fn set_dislike(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
    body: Result<Json<DislikeRequest>, JsonRejection>,
) -> Response {
    answer(move || {
        let device = authed_device(device)?;
        let Query(asked) = asks.map_err(|_| PageError::BadRequest)?;
        let profile = app.profile(&device, asked.profile.as_deref())?;
        let id = title_id(path)?;
        let Json(request) = body.map_err(|_| PageError::BadRequest)?;
        if !app.watched_by_device.allows(device.id, Instant::now()) {
            return Err(PageError::TooManyRequests(Duration::from_secs(2)));
        }
        let is_disliked = app.pages.set_dislike(&profile, &id, request.is_on)?;
        Ok(json!({ "id": id, "is_disliked": is_disliked }))
    })
    .await
}

async fn saved(
    State(app): Shared,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
) -> Response {
    page(app, device, asks, |app, profile, _| {
        app.pages.saved(profile)
    })
    .await
}

async fn save_title(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
) -> Response {
    page(app, device, asks, move |app, profile, _| {
        let id = title_id(path)?;
        let is_saved = app.playback.set_saved(profile, &id, true)?;
        Ok(json!({ "id": id, "is_saved": is_saved }))
    })
    .await
}

async fn unsave_title(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
) -> Response {
    page(app, device, asks, move |app, profile, _| {
        let id = title_id(path)?;
        let is_saved = app.playback.set_saved(profile, &id, false)?;
        Ok(json!({ "id": id, "is_saved": is_saved }))
    })
    .await
}

async fn remove_continue(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
) -> Response {
    page(app, device, asks, move |app, profile, _| {
        let id = title_id(path)?;
        app.playback.remove_continue(profile, &id)?;
        Ok(json!({ "id": id, "removed": true }))
    })
    .await
}

async fn search(
    State(app): Shared,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
) -> Response {
    page_with_device(app, device, asks, |app, device, profile, asked| {
        let quick = match asked.quick.as_deref() {
            None | Some("0") => false,
            Some("1") => true,
            Some(_) => return Err(PageError::BadRequest),
        };
        let result = app.pages.search(
            profile,
            asked.q.as_deref(),
            asked.word.as_deref(),
            asked.genre.as_deref(),
            quick,
        )?;
        if let Some(query) = asked.q.as_deref().filter(|text| !text.is_empty()) {
            let count: usize = result.rows.iter().map(|row| row.titles.len()).sum();
            app.diary.record_search_meta(
                &device.id,
                "GET /api/search",
                query.chars().count(),
                count,
            );
        }
        Ok(result)
    })
    .await
}

async fn title(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
) -> Response {
    page(app, device, asks, move |app, profile, asked| {
        app.pages.title(profile, &title_id(path)?, asked.season)
    })
    .await
}

async fn next(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
) -> Response {
    page(app, device, asks, move |app, profile, asked| {
        let (season, episode) = asked
            .season
            .zip(asked.episode)
            .ok_or(PageError::BadRequest)?;
        app.pages.next(profile, &title_id(path)?, season, episode)
    })
    .await
}

async fn settings(
    State(app): Shared,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
) -> Response {
    page(app, device, asks, |app, profile, _| {
        app.pages.settings(profile)
    })
    .await
}

async fn save_settings(
    State(app): Shared,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
    body: Result<Json<Settings>, JsonRejection>,
) -> Response {
    page(app, device, asks, move |app, profile, _| {
        let Json(settings) = body.map_err(|_| PageError::BadRequest)?;
        app.pages.save_settings(profile, &settings)?;
        Ok(settings)
    })
    .await
}

async fn title_choice(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
) -> Response {
    page(app, device, asks, move |app, profile, _| {
        app.pages.title_choice(profile, &title_id(path)?)
    })
    .await
}

async fn save_title_choice(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
    body: Result<Json<TitleChoice>, JsonRejection>,
) -> Response {
    page(app, device, asks, move |app, profile, _| {
        let Json(choice) = body.map_err(|_| PageError::BadRequest)?;
        app.pages
            .save_title_choice(profile, &title_id(path)?, &choice)?;
        Ok(choice)
    })
    .await
}

fn opaque_id(path: InPath<String>) -> PageResult<String> {
    let UrlPath(text) = path.map_err(|_| PageError::UnknownPlay)?;
    is_item_id(&text)
        .then_some(text)
        .ok_or(PageError::UnknownPlay)
}

fn optional_json<Body: Default + serde::de::DeserializeOwned>(bytes: &Bytes) -> PageResult<Body> {
    if bytes.is_empty() {
        Ok(Body::default())
    } else {
        serde_json::from_slice(bytes).map_err(|_| PageError::BadRequest)
    }
}

async fn start_play(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
    body: Bytes,
) -> Response {
    let work = move || {
        let device = authed_device(device)?;
        let Query(asked) = asks.map_err(|_| PageError::BadRequest)?;
        let profile = app.profile(&device, asked.profile.as_deref())?;
        let id = title_id(path)?;
        let request: PlayRequest = optional_json(&body)?;
        let is_early = request.early;
        let is_keep = request.keep;
        let season = request.season;
        let episode = request.episode;
        let started_from = request
            .from
            .as_ref()
            .and_then(|from| clean_started_from(&from.row));
        let mut started = app.playback.start_play(&profile, &id, request)?;
        started.answer = with_picture_key(&app.keep, &device.id, started.answer)?;
        if !is_early && !is_keep {
            diary_after_start_play(
                &app,
                &device,
                &profile,
                &id,
                season,
                episode,
                started_from,
                &started.answer,
            );
        }
        Ok::<_, PageError>(started)
    };
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(started)) => {
            let status = if started.is_searching {
                StatusCode::ACCEPTED
            } else {
                StatusCode::OK
            };
            (status, Json(started.answer)).into_response()
        }
        Ok(Err(error)) => error.into_response(),
        Err(_) => refusal(StatusCode::INTERNAL_SERVER_ERROR, "internal"),
    }
}

async fn play_state(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
) -> Response {
    page_with_device(app, device, asks, move |app, device, profile, _| {
        let play_id = opaque_id(path)?;
        let answer = app.playback.play_state(profile, &play_id)?;
        let answer = with_picture_key(&app.keep, &device.id, answer)?;
        if !app.playback.is_keep_play(&play_id) {
            diary_after_play_answer(app, &device.household, &device.id, &answer, false);
        }
        Ok(answer)
    })
    .await
}

async fn cancel_play(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
) -> Response {
    page_with_device(app, device, asks, move |app, device, profile, _| {
        let play_id = opaque_id(path)?;
        let is_keep = app.playback.is_keep_play(&play_id);
        let answer = app.playback.cancel_play(profile, &play_id)?;
        if !is_keep {
            app.diary.record_play_cancelled(play_id, &device.id);
        }
        Ok(answer)
    })
    .await
}

async fn choose_file(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
    body: Result<Json<ChooseRequest>, JsonRejection>,
) -> Response {
    page_with_device(app, device, asks, move |app, device, profile, _| {
        let Json(asked) = body.map_err(|_| PageError::BadRequest)?;
        let answer = app
            .playback
            .choose_file(profile, &opaque_id(path)?, &asked.file)?;
        let answer = with_picture_key(&app.keep, &device.id, answer)?;
        diary_after_play_answer(app, &device.household, &device.id, &answer, true);
        Ok(answer)
    })
    .await
}

async fn reject_file(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
    body: Bytes,
) -> Response {
    page_with_device(app, device, asks, move |app, device, profile, _| {
        let play_id = opaque_id(path)?;
        let asked: RejectRequest = optional_json(&body)?;
        let rejected_meta =
            app.playback
                .diary_file_info(&profile.household, &play_id, asked.file.as_deref());
        let answer =
            app.playback
                .reject_file(profile, &play_id, asked.file.as_deref(), asked.once)?;
        let answer = with_picture_key(&app.keep, &device.id, answer)?;
        if let PlayAnswer::Ready(ready) = &answer {
            let next_meta = ready.chosen.as_deref().and_then(|file| {
                app.playback
                    .diary_file_info(&profile.household, &ready.id, Some(file))
            });
            let (audio_lang, subtitle_lang) = ready_languages(ready);
            app.diary.record_play_rejected(
                play_id,
                rejected_meta,
                next_meta,
                audio_lang,
                subtitle_lang,
            );
        }
        Ok(answer)
    })
    .await
}

async fn check_play(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
) -> Response {
    page_with_device(app, device, asks, move |app, device, profile, _| {
        let answer = app.playback.check_play(profile, &opaque_id(path)?)?;
        with_picture_key(&app.keep, &device.id, answer)
    })
    .await
}

async fn next_play(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
    body: Bytes,
) -> Response {
    let work = move || {
        let device = authed_device(device)?;
        let Query(asked) = asks.map_err(|_| PageError::BadRequest)?;
        let profile = app.profile(&device, asked.profile.as_deref())?;
        let play_id = opaque_id(path)?;
        let request: NextRequest = optional_json(&body)?;
        let mut answer = app
            .playback
            .next_file(&profile, &play_id, request.file.as_deref())?;
        if let NextAnswer::Ready(ready) = &mut answer {
            attach_picture_key(&app.keep, &device.id, ready)?;
        }
        Ok::<_, PageError>(answer)
    };
    match tokio::time::timeout(NEXT_ANSWER_TIME, tokio::task::spawn_blocking(work)).await {
        Ok(Ok(Ok(page))) => Json(page).into_response(),
        Ok(Ok(Err(error))) => error.into_response(),
        Ok(Err(_)) => refusal(StatusCode::INTERNAL_SERVER_ERROR, "internal"),
        Err(_) => PageError::NotReady.into_response(),
    }
}

async fn report_play(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
    body: Result<Json<PlayReport>, JsonRejection>,
) -> Response {
    page_with_device(app, device, asks, move |app, device, profile, _| {
        let Json(report) = body.map_err(|_| PageError::BadRequest)?;
        let play_id = opaque_id(path)?;
        let (event, position_ms, duration_ms) =
            (report.event, report.position_ms, report.duration_ms);
        match app.playback.report(profile, &play_id, report) {
            // It was on already when this service was started again.
            Err(PageError::UnknownPlay) => {
                let known = app.diary.known_play(&play_id);
                let known = known.ok_or(PageError::UnknownPlay)?;
                app.playback.adopt(profile, &play_id, &known)?;
                app.playback.report(profile, &play_id, report)?;
            }
            reported => reported?,
        }
        app.diary
            .record_play_report(play_id, &device.id, event, position_ms, duration_ms);
        Ok(json!({ "ok": true }))
    })
    .await
}

async fn post_diary(
    State(app): Shared,
    device: Option<Extension<AuthedDevice>>,
    body: Bytes,
) -> Response {
    let Ok(device) = authed_device(device) else {
        return PageError::UnknownDevice.into_response();
    };
    let work = move || {
        let live_index = OnceCell::new();
        app.diary.ingest_app_post_checked(
            &device,
            &body,
            |play_id, file_id| {
                app.playback
                    .diary_file_info(&device.household, play_id, file_id)
            },
            |play_id| {
                if is_channel_id(play_id) {
                    let index = live_index
                        .get_or_init(|| app.pages.refresher.library.live_index(&device.household))
                        .as_ref()?;
                    index
                        .channel(play_id)
                        .map(|channel| OwnPlay::Channel(channel.name.clone()))
                } else {
                    app.playback
                        .owns_play(&device.household, play_id)
                        .then_some(OwnPlay::Title)
                }
            },
        )
    };
    let trouble = tokio::task::spawn_blocking(work).await.ok().flatten();
    Json(json!({ "ok": true, "trouble": trouble })).into_response()
}

fn diary_after_start_play(
    app: &App,
    device: &Device,
    profile: &Profile,
    title_id: &TitleId,
    season: Option<u32>,
    episode: Option<u32>,
    started_from: Option<String>,
    answer: &PlayAnswer,
) {
    if !app.diary.is_enabled() {
        return;
    }
    let play_id = match answer {
        PlayAnswer::Searching { id }
        | PlayAnswer::Fetching { id, .. }
        | PlayAnswer::Cancelled { id }
        | PlayAnswer::Failed { id, .. } => id.clone(),
        PlayAnswer::Ready(ready) => ready.id.clone(),
    };
    let language = app
        .pages
        .refresher
        .settings(&profile.id)
        .map(|settings| settings.language)
        .unwrap_or_else(|_| ENGLISH.to_owned());
    let title = app
        .pages
        .refresher
        .library
        .store
        .title_for(&profile.household, title_id, &language)
        .ok()
        .flatten();
    let (title_name, title_kind) = match title {
        Some(held) => (
            Some(
                crate::diary::clean_terminal_text(&held.name, false)
                    .trim()
                    .to_owned(),
            )
            .filter(|name| !name.is_empty()),
            Some(match held.kind {
                Kind::Movie => "movie".to_owned(),
                Kind::Series => "series".to_owned(),
            }),
        ),
        None => (None, None),
    };
    let clean_profile_name = crate::diary::clean_terminal_text(&profile.name, false)
        .trim()
        .to_owned();
    app.diary.record_play_start(PlayStartInput {
        play_id,
        household: device.household.clone(),
        profile_id: profile.id.clone(),
        profile_name: (!clean_profile_name.is_empty()).then_some(clean_profile_name),
        device_id: device.id.clone(),
        device_name: crate::diary::clean_terminal_text(&device.name, false)
            .trim()
            .to_owned(),
        title_id: title_id.as_str().to_owned(),
        title_name,
        title_kind,
        season,
        episode,
        started_from,
        started_at: now_ms(),
    });
    diary_after_play_answer(app, &device.household, &device.id, answer, false);
}

fn diary_after_play_answer(
    app: &App,
    household: &str,
    device_id: &str,
    answer: &PlayAnswer,
    is_switch: bool,
) {
    if !app.diary.is_enabled() {
        return;
    }
    match answer {
        PlayAnswer::Ready(ready) => {
            if let Some(meta) =
                app.playback
                    .diary_file_info(household, &ready.id, ready.chosen.as_deref())
            {
                let (audio_lang, subtitle_lang) = ready_languages(ready);
                app.diary.record_play_file(
                    ready.id.clone(),
                    meta,
                    audio_lang,
                    subtitle_lang,
                    is_switch,
                );
            }
        }
        PlayAnswer::Failed { id, reason } => {
            let reason_str = match reason {
                FailReason::NoStreams => "no_streams",
                FailReason::NotPlayable => "not_playable",
                FailReason::NotReady => "not_ready",
            };
            app.diary
                .record_play_search_failed(id.clone(), device_id, reason_str);
        }
        PlayAnswer::Searching { .. }
        | PlayAnswer::Fetching { .. }
        | PlayAnswer::Cancelled { .. } => {}
    }
}

fn ready_languages(ready: &ReadyAnswer) -> (Option<String>, Option<String>) {
    let audio_lang = ready
        .default_audio
        .and_then(|idx| ready.audio.iter().find(|track| track.index == idx))
        .or_else(|| ready.audio.first())
        .and_then(|track| track.language.clone());
    let subtitle_lang = ready.default_subtitle.as_deref().and_then(|wanted| {
        ready.subtitles.iter().find_map(|group| {
            group
                .tracks
                .iter()
                .any(|track| track.id == wanted)
                .then(|| group.language.clone())
        })
    });
    (audio_lang, subtitle_lang)
}

fn channel_id(path: InPath<String>) -> PageResult<String> {
    let UrlPath(text) = path.map_err(|_| PageError::UnknownChannel)?;
    is_channel_id(&text)
        .then_some(text)
        .ok_or(PageError::UnknownChannel)
}

async fn live(State(app): Shared, device: Option<Extension<AuthedDevice>>, asks: Asks) -> Response {
    let is_off = !shows_live(device.as_ref());
    page_with_device(app, device, asks, move |app, device, profile, asked| {
        let query = LiveQuery {
            list: asked.list.as_deref(),
            country: asked.country.as_deref(),
            kind: asked.kind.as_deref(),
            q: asked.q.as_deref(),
            from: asked.from.as_deref(),
            count: asked.count.as_deref(),
            at: asked.at.as_deref(),
            number: asked.number.as_deref(),
            is_off,
        };
        let page = app.pages.live(profile, &query)?;
        if let Some(typed) = asked.q.as_deref().filter(|text| !text.is_empty()) {
            app.diary.record_search_meta(
                &device.id,
                "GET /api/live",
                typed.chars().count(),
                page.channel_count(),
            );
        }
        Ok(page)
    })
    .await
}

async fn save_channel(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
) -> Response {
    page(app, device, asks, move |app, profile, _| {
        let id = channel_id(path)?;
        let is_saved = app.pages.set_channel_saved(profile, &id, true)?;
        Ok(json!({ "id": id, "is_saved": is_saved }))
    })
    .await
}

async fn unsave_channel(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
) -> Response {
    page(app, device, asks, move |app, profile, _| {
        let id = channel_id(path)?;
        let is_saved = app.pages.set_channel_saved(profile, &id, false)?;
        Ok(json!({ "id": id, "is_saved": is_saved }))
    })
    .await
}

async fn watch_channel(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
) -> Response {
    page(app, device, asks, move |app, profile, _| {
        let id = channel_id(path)?;
        app.pages.record_channel_watched(profile, &id)?;
        Ok(json!({ "id": id, "watched": true }))
    })
    .await
}

async fn play_live(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
    asks: Asks,
    body: Bytes,
) -> Response {
    let shows_live = shows_live(device.as_ref());
    page(app, device, asks, move |app, profile, _| {
        let id = channel_id(path)?;
        let asked: LivePlayRequest = optional_json(&body)?;
        if !shows_live {
            return Err(PageError::UnknownChannel);
        }
        app.playback.play_live(profile, &id, &asked)
    })
    .await
}

async fn subtitle(
    State(app): Shared,
    path: InPath<String>,
    device: Option<Extension<AuthedDevice>>,
) -> Response {
    let work = move || {
        let device = authed_device(device)?;
        let sub_id = opaque_id(path)?;
        let sub_info = app.playback.diary_subtitle_info(&sub_id);
        let words = app.playback.subtitle(&device.household, &sub_id)?;
        if let Some((play_id, Some(lang))) = sub_info {
            app.diary.record_play_subtitle(play_id, lang);
        }
        Ok::<_, PageError>(words)
    };
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(words)) => {
            let timing = if words.is_in_time {
                "right"
            } else {
                "unchecked"
            };
            (
                [
                    (header::CONTENT_TYPE, "text/vtt; charset=utf-8"),
                    (SUBTITLE_TIMING, timing),
                ],
                words.vtt,
            )
                .into_response()
        }
        Ok(Err(error)) => error.into_response(),
        Err(_) => refusal(StatusCode::INTERNAL_SERVER_ERROR, "internal"),
    }
}

/// One small picture of a film, for whoever skips through it.
async fn scene_picture(
    State(app): Shared,
    path: InPath<ScenePath>,
    household: Option<Extension<AuthedImageHousehold>>,
) -> Response {
    match find_scene_picture(app, path, household).await {
        Some(jpeg) => {
            let headers = [
                (header::CONTENT_TYPE, "image/jpeg"),
                (header::CACHE_CONTROL, "private, max-age=86400, immutable"),
            ];
            (headers, jpeg).into_response()
        }
        None => PageError::UnknownImage.into_response(),
    }
}

async fn find_scene_picture(
    app: Arc<App>,
    path: InPath<ScenePath>,
    household: Option<Extension<AuthedImageHousehold>>,
) -> Option<Vec<u8>> {
    let UrlPath((_key, play_id, file_id, file)) = path.ok()?;
    let Extension(AuthedImageHousehold(household)) = household?;
    let scenes = Arc::clone(app.playback.scenes()?);
    let second = parse_scene_second(&file)?;
    if !is_item_id(&play_id) || !is_item_id(&file_id) {
        return None;
    }
    let answer = async {
        let look = {
            let scenes = Arc::clone(&scenes);
            tokio::task::spawn_blocking(move || {
                let file = app.playback.scene_file(&household, &play_id, &file_id)?;
                Some((scenes.kept(&file, second), file))
            })
        };
        // What is kept never waits for what is still made.
        let file = match look.await.ok()?? {
            (Kept::Picture(jpeg), _) => return Some(jpeg),
            (Kept::Nothing, _) => return None,
            (Kept::Missing, file) => file,
        };
        let turn = scenes.wait_for_turn(&file, second).await?;
        // What has begun goes on to its end, also when the browser hangs up or waited long enough: then the picture
        // is there the next time.
        tokio::task::spawn_blocking(move || turn.make())
            .await
            .ok()?
    };
    tokio::time::timeout(scenes.tuning().request_wait, answer)
        .await
        .ok()?
}

/// An `<img>` cannot send a token, so the address has a key in it that opens pictures and nothing else.
async fn picture(
    State(app): Shared,
    path: InPath<PicturePath>,
    household: Option<Extension<AuthedImageHousehold>>,
    RawQuery(query): RawQuery,
) -> Response {
    let Ok(UrlPath((_key, size, file))) = path else {
        return PageError::UnknownImage.into_response();
    };
    let Some(Extension(AuthedImageHousehold(household))) = household else {
        return PageError::UnknownImage.into_response();
    };
    if size == LIVE {
        let Some((channel_id, pic_size)) = LivePictureSize::parse_file(&file) else {
            return PageError::UnknownImage.into_response();
        };
        if !is_channel_id(channel_id) {
            return PageError::UnknownImage.into_response();
        }
        let target = {
            let Some(index) = app.pages.refresher.library.live_index(&household) else {
                return PageError::UnknownImage.into_response();
            };
            let Some(channel) = index.channel(channel_id) else {
                return PageError::UnknownImage.into_response();
            };
            if channel.is_adult {
                return PageError::UnknownImage.into_response();
            }
            let Some(picture) = channel.picture.clone() else {
                return PageError::UnknownImage.into_response();
            };
            picture
        };
        let keep = if query.is_some_and(|text| text.starts_with("t=")) {
            LIVE_PICTURE_KEEP_TIMED
        } else {
            LIVE_PICTURE_KEEP
        };
        let live_ok = |bytes: Bytes| {
            let headers = [
                (header::CONTENT_TYPE, "image/jpeg"),
                (header::CACHE_CONTROL, keep),
            ];
            (headers, bytes).into_response()
        };
        match app.images.live_pictures.cached(&target, pic_size) {
            CachedLivePicture::Hit(bytes) => return live_ok(bytes),
            CachedLivePicture::NotFound => return PageError::UnknownImage.into_response(),
            CachedLivePicture::Miss => {}
        }
        // Acquire the live permit before the shared permit so slow live previews can fill at most
        // half of the shared gate and never starve posters or channel logos.
        let deadline = tokio::time::Instant::now() + LIVE_PICTURE_GATE_WAIT;
        let Ok(Ok(live_permit)) =
            tokio::time::timeout_at(deadline, Arc::clone(&app.pictures_live).acquire_owned()).await
        else {
            return PageError::UnknownImage.into_response();
        };
        let Ok(Ok(all_permit)) =
            tokio::time::timeout_at(deadline, Arc::clone(&app.pictures_all).acquire_owned()).await
        else {
            return PageError::UnknownImage.into_response();
        };
        let work = move || {
            let bytes = app.images.live_pictures.get(&target, pic_size);
            drop((live_permit, all_permit));
            bytes
        };
        return match tokio::task::spawn_blocking(work).await {
            Ok(Some(bytes)) => live_ok(bytes),
            _ => PageError::UnknownImage.into_response(),
        };
    }
    let Ok(Ok(all_permit)) = tokio::time::timeout(
        PICTURE_GATE_WAIT,
        Arc::clone(&app.pictures_all).acquire_owned(),
    )
    .await
    else {
        return PageError::UnknownImage.into_response();
    };
    let work = move || {
        let library = &app.pages.refresher.library;
        let outcome = if size != CHANNEL {
            app.images.get(&library.store, &library.tmdb, &size, &file)
        } else if let Some(logo) = library.tv_guides.official_logo(&file) {
            app.images.get_official_logo(&file, &logo)
        } else {
            app.images
                .get_live_logo(&library.store, &library.aio, &household, &file)
        };
        drop(all_permit);
        outcome
    };
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(Picture { size, bytes })) => {
            // A file at TMDB never changes: another picture has another name.
            let headers = [
                (header::CONTENT_TYPE, size.content_type()),
                (header::CACHE_CONTROL, "private, max-age=2592000, immutable"),
            ];
            (headers, bytes).into_response()
        }
        Ok(Err(error)) => error.into_response(),
        Err(_) => refusal(StatusCode::INTERNAL_SERVER_ERROR, "internal"),
    }
}

enum SiteEntry {
    File(PathBuf, &'static str),
    Redirect(String),
}

fn is_plain_site_path(rel: &str) -> bool {
    !rel.is_empty()
        && rel
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_./".contains(&byte))
        && !rel
            .split('/')
            .any(|part| part.is_empty() || part.starts_with('.'))
        && Path::new(rel)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

fn site_content_type(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()? {
        "html" => Some("text/html; charset=utf-8"),
        "js" => Some("text/javascript; charset=utf-8"),
        "css" => Some("text/css; charset=utf-8"),
        "json" | "webmanifest" => Some("application/json"),
        "svg" => Some("image/svg+xml"),
        "png" => Some("image/png"),
        "jpg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "ico" => Some("image/x-icon"),
        "woff2" => Some("font/woff2"),
        // The licence of the fonts: the page's list of files names it, and a phone keeps nothing for later when one of them is missing.
        "txt" => Some("text/plain; charset=utf-8"),
        "apk" => Some("application/vnd.android.package-archive"),
        _ => None,
    }
}

/// The front end. Only kinds of files that a front end has, and nothing outside its folder.
/// A path ending in `/` resolves to that folder's `index.html`; a folder without `/` redirects to it.
fn site_entry(site_dir: &Path, path: &str) -> Option<SiteEntry> {
    let rel = path.strip_prefix('/')?;
    // Follows links, so one that points out of the folder is refused.
    let root = site_dir.canonicalize().ok()?;
    if rel.is_empty() {
        let file = root.join("index.html").canonicalize().ok()?;
        return file
            .starts_with(&root)
            .then_some(SiteEntry::File(file, "text/html; charset=utf-8"));
    }
    if let Some(dir_rel) = rel.strip_suffix('/') {
        if !is_plain_site_path(dir_rel) {
            return None;
        }
        let file = root.join(dir_rel).join("index.html").canonicalize().ok()?;
        return file
            .starts_with(&root)
            .then_some(SiteEntry::File(file, "text/html; charset=utf-8"));
    }
    if !is_plain_site_path(rel) {
        return None;
    }
    let target = root.join(rel).canonicalize().ok()?;
    if !target.starts_with(&root) {
        return None;
    }
    if target.is_dir() {
        return Some(SiteEntry::Redirect(format!("/{rel}/")));
    }
    let content_type = site_content_type(&target)?;
    Some(SiteEntry::File(target, content_type))
}

fn is_only_reading(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD)
}

async fn site(State(app): Shared, request: Request) -> Response {
    let (path, held) = (
        request.uri().path().to_owned(),
        request.headers().get(header::IF_NONE_MATCH).cloned(),
    );
    if !is_only_reading(request.method()) {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let work = move || {
        let (file, content_type) = match site_entry(&app.site_dir, &path)? {
            SiteEntry::Redirect(target) => {
                let location = HeaderValue::from_str(&target).ok()?;
                return Some(
                    (
                        StatusCode::MOVED_PERMANENTLY,
                        [(header::LOCATION, location)],
                    )
                        .into_response(),
                );
            }
            SiteEntry::File(file, content_type) => (file, content_type),
        };
        let about = std::fs::metadata(&file)
            .ok()
            .filter(|about| about.is_file() && about.len() <= FILE_BYTES_MAX)?;
        let changed = about
            .modified()
            .ok()?
            .duration_since(SystemTime::UNIX_EPOCH)
            .ok()?
            .as_nanos();
        let tag = HeaderValue::from_str(&format!("\"{changed:x}-{:x}\"", about.len())).ok()?;
        let headers = [
            (header::CONTENT_TYPE, HeaderValue::from_static(content_type)),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
            (header::ETAG, tag.clone()),
        ];
        if held.as_ref() == Some(&tag) {
            return Some((StatusCode::NOT_MODIFIED, headers).into_response());
        }
        Some((headers, app.site_files.read(file, &tag)?).into_response())
    };
    match tokio::task::spawn_blocking(work).await {
        Ok(Some(response)) => response,
        _ => (StatusCode::NOT_FOUND, "Not found").into_response(),
    }
}

/// The proxy puts the address of the client in a header, as the last one if there are more. That counts only when
/// the request comes from this machine, where the proxy is: from elsewhere anyone could write anything in it.
fn client_address(name: Option<&HeaderName>, peer: IpAddr, headers: &HeaderMap) -> IpAddr {
    let Some(name) = name.filter(|_| peer.is_loopback()) else {
        return peer;
    };
    let told = headers
        .get_all(name)
        .iter()
        .next_back()
        .and_then(|value| value.to_str().ok());
    let last = told
        .and_then(|text| text.rsplit(',').next())
        .and_then(|text| text.trim().parse().ok());
    last.unwrap_or(peer)
}

/// Reads the whole request first, so that someone who sends slowly keeps nothing busy. Then answers in time or not at all.
/// Only a call that changes something has a body that counts: nobody can make us wait for another one.
async fn run_in_time(request: Request, next: Next) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path();
    let body = if path.starts_with("/api/") && !is_only_reading(&parts.method) {
        body
    } else {
        Body::empty()
    };
    let max_bytes = if path == "/api/shown" {
        SHOWN_BODY_BYTES_MAX
    } else if path == "/api/places" {
        PLACES_BODY_BYTES_MAX
    } else if path.starts_with("/api/watched/") {
        WATCHED_BODY_BYTES_MAX
    } else {
        BODY_BYTES_MAX
    };
    let body = match tokio::time::timeout(SEND_TIME, axum::body::to_bytes(body, max_bytes)).await {
        Ok(Ok(body)) => body,
        Ok(Err(_)) => return refusal(StatusCode::PAYLOAD_TOO_LARGE, "too_large"),
        Err(_) => return refusal(StatusCode::REQUEST_TIMEOUT, "too_slow"),
    };
    match tokio::time::timeout(
        ANSWER_TIME,
        next.run(Request::from_parts(parts, body.into())),
    )
    .await
    {
        Ok(response) => response,
        Err(_) => PageError::NotReady.into_response(),
    }
}

/// Reads `POST /api/diary` up to 60 KB; oversize or slow payloads are dropped and counted, never an error.
async fn run_diary_in_time(app: &App, request: Request, next: Next) -> Response {
    let (parts, body) = request.into_parts();
    let Ok(Ok(body)) =
        tokio::time::timeout(SEND_TIME, axum::body::to_bytes(body, DIARY_BODY_MAX)).await
    else {
        app.diary.record_dropped(1);
        return Json(json!({ "ok": true, "trouble": null })).into_response();
    };
    if let Ok(response) = tokio::time::timeout(
        ANSWER_TIME,
        next.run(Request::from_parts(parts, body.into())),
    )
    .await
    {
        response
    } else {
        app.diary.record_dropped(1);
        Json(json!({ "ok": true, "trouble": null })).into_response()
    }
}

fn bearer_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|text| text.strip_prefix("Bearer "))
        .filter(|token| {
            token.len() == TOKEN_LENGTH
                && token
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        .map(ToOwned::to_owned)
}

fn image_key_in_path(path: &str) -> Option<String> {
    let rest = path.strip_prefix("/img/")?;
    let mut parts = rest.split('/');
    let key = parts.next()?;
    let second = parts.next()?;
    let third = parts.next()?;
    if key.is_empty() {
        return None;
    }
    match (parts.next(), parts.next(), parts.next()) {
        (None, None, None) => Some(key.to_owned()),
        (Some(_), Some(_), None) if second == "scene" && !third.is_empty() => Some(key.to_owned()),
        _ => None,
    }
}

/// Before every request: the right host, device/picture auth before stranger IP limits, and not too often.
/// After it: headers that keep a browser careful.
async fn guard(
    State(app): Shared,
    ConnectInfo(line): ConnectInfo<Line>,
    mut request: Request,
    next: Next,
) -> Response {
    let started = Instant::now();
    let address = client_address(
        app.client_ip_header.as_ref(),
        line.peer.ip(),
        request.headers(),
    );
    // Whoever asks something new has taken the answer before it.
    locked(&line.carries).take();
    let path = request.uri().path().to_owned();
    let route = route_pattern(request.method().as_str(), &path);
    let mut diary_household: Option<String> = None;
    let mut diary_device_id: Option<String> = None;
    let is_api = path.starts_with("/api/");
    let is_img = path.starts_with("/img/");
    let is_cors_path = is_api || is_img;
    let has_cors = is_cors_path && (!app.cors_origins.is_empty() || app.cors_tizen);
    let allowed_origin = if has_cors {
        app.allowed_cors_origin(request.headers())
    } else {
        None
    };
    let is_preflight = has_cors
        && is_api
        && *request.method() == Method::OPTIONS
        && request
            .headers()
            .contains_key(header::ACCESS_CONTROL_REQUEST_METHOD);
    let our_host = app.is_our_host(request.headers());
    let mut response = if !our_host {
        (StatusCode::MISDIRECTED_REQUEST, "Unknown host").into_response()
    } else if is_preflight {
        if !app.api_by_address.allows(block_of(address), Instant::now()) {
            PageError::TooManyRequests(Duration::from_secs(5)).into_response()
        } else if allowed_origin.is_some() {
            let mut reply = StatusCode::NO_CONTENT.into_response();
            let headers = reply.headers_mut();
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("GET, POST, PUT, DELETE, OPTIONS"),
            );
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static("Authorization, Content-Type"),
            );
            headers.insert(
                header::ACCESS_CONTROL_MAX_AGE,
                HeaderValue::from_static("600"),
            );
            reply
        } else {
            StatusCode::FORBIDDEN.into_response()
        }
    } else if is_api && path != "/api/connect" {
        let looked = match bearer_token(request.headers())
            .filter(|token| app.keep.knows_token(token))
        {
            Some(token) => {
                let check_app = Arc::clone(&app);
                match tokio::task::spawn_blocking(move || check_app.keep.device_of_token(&token))
                    .await
                {
                    Ok(Ok(device)) => {
                        Ok(device.filter(|device| app.pages.has_household(&device.household)))
                    }
                    Ok(Err(error)) => Err(PageError::Store(error).into_response()),
                    Err(_) => Err(refusal(StatusCode::INTERNAL_SERVER_ERROR, "internal")),
                }
            }
            None => Ok(None),
        };
        match looked {
            Err(reply) => reply,
            Ok(Some(device)) => {
                diary_household = Some(device.household.clone());
                diary_device_id = Some(device.id.clone());
                let user_agent = request.headers().get(header::USER_AGENT);
                let shows_live = app.pages.shows_live_on(
                    &device.household,
                    user_agent
                        .and_then(|name| name.to_str().ok())
                        .unwrap_or_default(),
                );
                if path == "/api/diary" && *request.method() == Method::POST {
                    if !app.diary.begin_app_post(&device.id) {
                        Json(json!({ "ok": true, "trouble": null })).into_response()
                    } else {
                        request.extensions_mut().insert(Client(address));
                        request
                            .extensions_mut()
                            .insert(AuthedDevice(device, shows_live));
                        run_diary_in_time(&app, request, next).await
                    }
                } else if path == "/api/search" && *request.method() == Method::GET {
                    if !app
                        .search_by_device
                        .allows(device.id.clone(), Instant::now())
                    {
                        PageError::TooManyRequests(Duration::from_secs(5)).into_response()
                    } else {
                        request.extensions_mut().insert(Client(address));
                        request
                            .extensions_mut()
                            .insert(AuthedDevice(device, shows_live));
                        run_in_time(request, next).await
                    }
                } else if !app.api_by_device.allows(device.id.clone(), Instant::now()) {
                    PageError::TooManyRequests(Duration::from_secs(5)).into_response()
                } else {
                    request.extensions_mut().insert(Client(address));
                    request
                        .extensions_mut()
                        .insert(AuthedDevice(device, shows_live));
                    run_in_time(request, next).await
                }
            }
            Ok(None) => {
                // Unknown or revoked tokens never touch SQLite or spawn a blocking thread.
                if !app.api_by_address.allows(block_of(address), Instant::now()) {
                    PageError::TooManyRequests(Duration::from_secs(5)).into_response()
                } else {
                    PageError::UnknownDevice.into_response()
                }
            }
        }
    } else if is_img {
        let looked = match image_key_in_path(&path).filter(|key| app.keep.knows_image_key(key)) {
            Some(key) => {
                let check_app = Arc::clone(&app);
                match tokio::task::spawn_blocking(move || check_app.keep.device_of_image_key(&key))
                    .await
                {
                    Ok(Ok(found)) => {
                        Ok(found.filter(|(_, household)| app.pages.has_household(household)))
                    }
                    Ok(Err(error)) => Err(PageError::Store(error).into_response()),
                    Err(_) => Err(refusal(StatusCode::INTERNAL_SERVER_ERROR, "internal")),
                }
            }
            None => Ok(None),
        };
        match looked {
            Err(reply) => reply,
            Ok(Some((device_id, household))) => {
                diary_household = Some(household.clone());
                diary_device_id = Some(device_id.clone());
                if !app.files_by_device.allows(device_id, Instant::now()) {
                    PageError::TooManyRequests(Duration::from_secs(5)).into_response()
                } else {
                    request.extensions_mut().insert(Client(address));
                    request
                        .extensions_mut()
                        .insert(AuthedImageHousehold(household));
                    run_in_time(request, next).await
                }
            }
            Ok(None) => {
                // Unknown picture keys never touch SQLite or spawn a blocking thread.
                if !app
                    .files_by_address
                    .allows(block_of(address), Instant::now())
                {
                    PageError::TooManyRequests(Duration::from_secs(5)).into_response()
                } else {
                    PageError::UnknownImage.into_response()
                }
            }
        }
    } else {
        let limiter = if is_api {
            &app.api_by_address
        } else {
            &app.files_by_address
        };
        let open = limiter
            .allows(block_of(address), Instant::now())
            .then(|| app.open_by_address.open(block_of(address)))
            .flatten();
        if open.is_none() {
            PageError::TooManyRequests(Duration::from_secs(5)).into_response()
        } else {
            *locked(&line.carries) = open;
            request.extensions_mut().insert(Client(address));
            run_in_time(request, next).await
        }
    };
    let is_success = response.status().is_success();
    let headers = response.headers_mut();
    if is_api || (is_img && !is_success) {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    if has_cors && our_host {
        headers.append(header::VARY, HeaderValue::from_static("Origin"));
        if app.cors_tizen {
            headers.append(header::VARY, HeaderValue::from_static("User-Agent"));
        }
        if let Some(origin) = allowed_origin {
            headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
            if is_api {
                headers.insert(
                    header::ACCESS_CONTROL_EXPOSE_HEADERS,
                    HeaderValue::from_static("Retry-After, X-Couch-Timing"),
                );
            }
        }
    }
    for (name, value) in [
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CONTENT_SECURITY_POLICY, CONTENT_POLICY),
        (header::X_FRAME_OPTIONS, "DENY"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    let error_key = response.extensions().get::<ErrorKey>().map(|key| key.0);
    app.diary.record_request(
        route,
        response.status().as_u16(),
        started.elapsed(),
        diary_household.as_deref(),
        diary_device_id.as_deref(),
        error_key,
    );
    response
}

async fn no_such_call() -> Response {
    refusal(StatusCode::NOT_FOUND, "unknown_call")
}

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/api/connect", post(connect))
        .route("/api/disconnect", post(disconnect))
        .route("/api/profiles", get(profiles))
        .route("/api/health", get(health))
        .route("/api/languages", get(languages))
        .route("/api/home", get(home))
        .route("/api/row/{key}", get(get_row))
        .route("/api/why", get(why))
        .route("/api/shown", post(record_shown))
        .route("/api/places", post(record_places))
        .route("/api/history", get(history))
        .route("/api/watched/{id}", put(set_watched))
        .route("/api/dislike/{id}", put(set_dislike))
        .route("/api/title/{id}", get(title))
        .route("/api/next/{id}", get(next))
        .route("/api/search", get(search))
        .route("/api/saved", get(saved))
        .route("/api/saved/{id}", put(save_title).delete(unsave_title))
        .route("/api/continue/{id}", delete(remove_continue))
        .route("/api/pick", get(pick))
        .route("/api/settings", get(settings).put(save_settings))
        .route("/api/choice/{id}", get(title_choice).put(save_title_choice))
        .route(
            "/api/play/{id}",
            post(start_play).get(play_state).delete(cancel_play),
        )
        .route("/api/play/{id}/choose", post(choose_file))
        .route("/api/play/{id}/reject", post(reject_file))
        .route("/api/play/{id}/check", post(check_play))
        .route("/api/play/{id}/next", post(next_play))
        .route("/api/play/{id}/report", post(report_play))
        .route("/api/subtitles/{id}", get(subtitle))
        .route("/api/live", get(live))
        .route(
            "/api/live/{id}/saved",
            put(save_channel).delete(unsave_channel),
        )
        .route("/api/live/{id}/watched", put(watch_channel))
        .route("/api/live/{id}/play", post(play_live))
        .route("/api/diary", post(post_diary))
        .route("/api/{*rest}", get(no_such_call).fallback(no_such_call))
        .route(
            "/img/{key}/scene/{play}/{file}/{second}",
            get(scene_picture),
        )
        .route("/img/{key}/{size}/{file}", get(picture))
        .fallback(site)
        .layer(middleware::from_fn_with_state(Arc::clone(&app), guard))
        .with_state(app)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_the_proxy_may_say_who_the_client_is() {
        let name = HeaderName::from_static("x-real-ip");
        let headers = |values: &[&str]| {
            let mut headers = HeaderMap::new();
            for value in values {
                headers.append(&name, HeaderValue::from_str(value).unwrap());
            }
            headers
        };
        let (proxy, stranger, client): (IpAddr, IpAddr, IpAddr) = (
            "127.0.0.1".parse().unwrap(),
            "192.0.2.9".parse().unwrap(),
            "198.51.100.7".parse().unwrap(),
        );
        let told = |peer, values: &[&str]| client_address(Some(&name), peer, &headers(values));
        assert_eq!(told(proxy, &["198.51.100.7"]), client);
        assert_eq!(told(stranger, &["198.51.100.7"]), stranger);
        // What the client wrote itself comes first, and the proxy adds the truth.
        assert_eq!(told(proxy, &["10.0.0.1, 198.51.100.7"]), client);
        assert_eq!(told(proxy, &["10.0.0.1", "198.51.100.7"]), client);
        assert_eq!(told(proxy, &["nonsense"]), proxy);
        assert_eq!(told(proxy, &[]), proxy);
        assert_eq!(
            client_address(None, proxy, &headers(&["198.51.100.7"])),
            proxy
        );
    }

    #[test]
    fn only_files_of_the_front_end_are_served() {
        let dir = tempfile::tempdir().unwrap();
        let site = dir.path().join("site");
        fs::create_dir_all(site.join("js")).unwrap();
        fs::create_dir_all(site.join("t56")).unwrap();
        fs::create_dir_all(dir.path().join("outside_dir")).unwrap();
        for file in [
            "index.html",
            "t56/index.html",
            "t56/app.js",
            "js/main.js",
            "js/main.js.map",
            ".env.json",
            "notes.md",
        ] {
            fs::write(site.join(file), "x").unwrap();
        }
        fs::write(dir.path().join("secret.json"), "x").unwrap();
        fs::write(dir.path().join("outside_dir/index.html"), "secret").unwrap();
        std::os::unix::fs::symlink(dir.path().join("secret.json"), site.join("link.json")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("outside_dir"), site.join("escape")).unwrap();
        for good in ["/", "/index.html", "/js/main.js", "/t56/", "/t56/app.js"] {
            assert!(
                matches!(site_entry(&site, good), Some(SiteEntry::File(_, _))),
                "{good}"
            );
        }
        assert!(matches!(
            site_entry(&site, "/t56"),
            Some(SiteEntry::Redirect(ref to)) if to == "/t56/"
        ));
        assert!(matches!(
            site_entry(&site, "/js"),
            Some(SiteEntry::Redirect(ref to)) if to == "/js/"
        ));
        for bad in [
            "/js/",
            "/js/main.js.map",
            "/.env.json",
            "/notes.md",
            "/link.json",
            "/escape",
            "/escape/",
            "//t56",
            "//evil.example",
            "/t56//",
            "/../secret.json",
            "/js/../../secret.json",
            "/%2e%2e/secret.json",
            "/js//main.js",
            "/none.js",
            "/js/main.js%00",
        ] {
            assert!(site_entry(&site, bad).is_none(), "{bad}");
        }
    }
}
