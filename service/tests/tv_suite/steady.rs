//! Checks for Live TV steadiness: picture gating, strict URL parsing, refresh memory,
//! outage retention, short-page pagination, backward clock steps, task isolation, and diary lookup.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt::Write as _,
    io::{Read, Write},
    net::{SocketAddr, TcpListener},
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use axum::{
    Router,
    extract::{Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use couch::{
    aio::{Aio, LiveChannelItem},
    config::{Config, GuideClock, Household, Secret, parse_stream_hosts},
    diary::{
        DIARY_FILE,
        store::{list_plays, open_diary_db},
    },
    error::SourceError,
    fetch::{TestMediaRoutes, is_safe_public_url, url_host},
    lineup::Channel,
    live::LIVE_RULES,
    live_index::StoredLiveLineup,
    live_pictures::{LivePictureSize, LivePictures},
    server::build,
    tv_guides::{CountryGuideConfig, LivePictureTarget, TvGuidesConfig},
};
use serde_json::json;
use tokio::sync::{Notify, oneshot};

use super::{attach_mock_routes, make_channel, tiny_jpeg};
use crate::common::{Couch, DOWN, FINE};

#[cfg(target_os = "linux")]
fn proc_status_kb(field: &str) -> u64 {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix(field)
            && let Some(num) = rest.split_whitespace().next()
            && let Ok(kilobytes) = num.parse::<u64>()
        {
            return kilobytes;
        }
    }
    0
}

#[cfg(not(target_os = "linux"))]
fn proc_status_kb(_field: &str) -> u64 {
    0
}

fn reset_vm_hwm() -> bool {
    #[cfg(target_os = "linux")]
    {
        std::fs::write("/proc/self/clear_refs", b"5\n").is_ok()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

fn vm_hwm_mb() -> f64 {
    proc_status_kb("VmHWM:") as f64 / 1024.0
}

fn vm_rss_mb() -> f64 {
    proc_status_kb("VmRSS:") as f64 / 1024.0
}

struct HangablePicState {
    hang: AtomicBool,
    release: Notify,
    in_flight: AtomicUsize,
    peak_in_flight: AtomicUsize,
    arrived: AtomicUsize,
    jpeg: Vec<u8>,
}

struct ActiveCount<'state>(&'state AtomicUsize);

impl Drop for ActiveCount<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

struct HangablePicServer {
    addr: SocketAddr,
    state: Arc<HangablePicState>,
    stop: Option<oneshot::Sender<()>>,
    join: Option<thread::JoinHandle<()>>,
}

impl Drop for HangablePicServer {
    fn drop(&mut self) {
        self.state.hang.store(false, Ordering::SeqCst);
        self.state.release.notify_waiters();
        if let Some(stop) = self.stop.take() {
            let _sent = stop.send(());
        }
        if let Some(join) = self.join.take() {
            drop(join.join());
        }
    }
}

impl HangablePicServer {
    fn start(jpeg: Vec<u8>) -> Self {
        let state = Arc::new(HangablePicState {
            hang: AtomicBool::new(false),
            release: Notify::new(),
            in_flight: AtomicUsize::new(0),
            peak_in_flight: AtomicUsize::new(0),
            arrived: AtomicUsize::new(0),
            jpeg,
        });
        let shared = Arc::clone(&state);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = oneshot::channel();
        let join = thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr = listener.local_addr().unwrap();
                ready_tx.send(addr).unwrap();
                let app = Router::new()
                    .fallback(hangable_pic_handler)
                    .with_state(shared);
                drop(
                    axum::serve(listener, app)
                        .with_graceful_shutdown(async {
                            drop(stop_rx.await);
                        })
                        .await,
                );
            });
        });
        let addr = ready_rx.recv().unwrap();
        Self {
            addr,
            state,
            stop: Some(stop_tx),
            join: Some(join),
        }
    }
}

async fn hangable_pic_handler(
    State(state): State<Arc<HangablePicState>>,
    request: Request,
) -> Response {
    let path = request.uri().path().to_owned();
    let active = state.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
    state.peak_in_flight.fetch_max(active, Ordering::SeqCst);
    let _active = ActiveCount(&state.in_flight);
    if path.starts_with("/pic/hang-") {
        state.arrived.fetch_add(1, Ordering::SeqCst);
        while state.hang.load(Ordering::SeqCst) {
            state.release.notified().await;
        }
    }
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "image/jpeg")],
        state.jpeg.clone(),
    )
        .into_response()
}

async fn raw_http_get(addr: SocketAddr, path: &str) -> (u16, String) {
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    let bytes = req.as_bytes();
    let mut written = 0_usize;
    while written < bytes.len() {
        stream.writable().await.unwrap();
        match stream.try_write(&bytes[written..]) {
            Ok(0) => break,
            Ok(num) => written += num,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(err) => panic!("write failed: {err}"),
        }
    }
    let mut raw = Vec::new();
    let mut buf = [0_u8; 4096];
    loop {
        stream.readable().await.unwrap();
        match stream.try_read(&mut buf) {
            Ok(0) => break,
            Ok(num) => raw.extend_from_slice(&buf[..num]),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(err) => panic!("read failed: {err}"),
        }
    }
    let text = String::from_utf8_lossy(&raw);
    let status = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    let headers_part = text.split("\r\n\r\n").next().unwrap_or("").to_owned();
    (status, headers_part)
}

#[test]
fn live_picture_storm_never_blocks_health_or_play_and_recovers() {
    let jpeg = tiny_jpeg(1);
    let pic_server = HangablePicServer::start(jpeg.clone());
    let couch = Couch::start_custom(|config, upstream, _| {
        let mut known = BTreeMap::new();
        known.insert("warm".to_owned(), "Warm Channel".to_owned());
        for idx in 1..=200_u32 {
            known.insert(format!("hang-{idx:03}"), format!("Hang Channel {idx}"));
        }
        let mut countries = BTreeMap::new();
        countries.insert(
            "NL".to_owned(),
            CountryGuideConfig {
                known,
                picture: Some("http://pic.example/pic/{id}".to_owned()),
                hosts: vec!["pic.example".to_owned()],
                ..CountryGuideConfig::default()
            },
        );
        config.tv_guides = TvGuidesConfig {
            countries,
            prefixes: BTreeMap::new(),
        };
        upstream.custom_live_playback.lock().unwrap().insert(
            "c9000000000000000000000000000001".to_owned(),
            json!({
                "MediaSources": [{
                    "Id": "ms-live-fast",
                    "Path": "https://relay.example/live-fast.m3u8"
                }]
            }),
        );
    });
    attach_mock_routes(&couch, pic_server.addr);
    let now = couch.refresher.library.store.clock_ms();
    let mut channels = Vec::with_capacity(201);
    let mut playable = make_channel(
        "ch-d000000000000000",
        "NL",
        Some(1),
        "Warm Channel",
        "general",
        Some("warm"),
        false,
    );
    playable.sources = vec!["c9000000000000000000000000000001".to_owned()];
    channels.push(playable);
    for idx in 1..=200_u32 {
        channels.push(make_channel(
            &format!("ch-d00000000000{idx:04x}"),
            "NL",
            Some(idx + 1),
            &format!("Hang Channel {idx}"),
            "general",
            Some(&format!("hang-{idx:03}")),
            false,
        ));
    }
    couch
        .refresher
        .library
        .set_test_live_lineup(
            "home",
            StoredLiveLineup {
                rules: LIVE_RULES,
                clock: GuideClock::Utc,
                config_hash: couch.refresher.library.tv_guides.config_hash().to_owned(),
                official_hash: couch.refresher.library.tv_guides.official_hash(),
                channels,
                aio_programs: HashMap::new(),
                channels_at: now,
                guide_at: now,
            },
        )
        .unwrap();

    let dev_one = couch.connect_named("home", "Living Room TV");
    let dev_two = couch.connect_named("home", "Bedroom TV");
    let img_one = dev_one.page("/api/profiles")["images"]
        .as_str()
        .unwrap()
        .to_owned();
    let img_two = dev_two.page("/api/profiles")["images"]
        .as_str()
        .unwrap()
        .to_owned();

    // Warm one live picture in memory before the upstream stalls.
    let warm_path = format!("{img_one}live/ch-d000000000000000-s.jpg");
    let warm_reply = couch.send("GET", &warm_path, &[], None);
    assert_eq!(warm_reply.status, 200);
    assert_eq!(warm_reply.bytes, jpeg);

    // Put upstream into perpetual hang mode and launch 200 concurrent live picture requests
    // split across two devices.
    pic_server.state.hang.store(true, Ordering::SeqCst);
    let addr = couch.address;
    let img_one_storm = img_one.clone();
    let img_two_storm = img_two;
    let storm = thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let mut handles = Vec::with_capacity(200);
            for idx in 1..=200_u32 {
                let prefix = if idx <= 100 {
                    img_one_storm.clone()
                } else {
                    img_two_storm.clone()
                };
                let path = format!("{prefix}live/ch-d00000000000{idx:04x}-s.jpg");
                handles.push(tokio::spawn(async move { raw_http_get(addr, &path).await }));
            }
            let mut replies = Vec::with_capacity(200);
            for handle in handles {
                replies.push(handle.await.unwrap());
            }
            replies
        })
    });

    // Wait until the hanging upstream actually has active connections from the storm.
    let wait_start = Instant::now();
    while pic_server.state.arrived.load(Ordering::SeqCst) < 8
        && wait_start.elapsed() < Duration::from_secs(2)
    {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        pic_server.state.arrived.load(Ordering::SeqCst) >= 8,
        "storm should have reached the picture server"
    );
    // Give the remaining ~192 requests a brief moment to hit the gate.
    thread::sleep(Duration::from_millis(150));

    // Meanwhile: /api/health, live play, and the already-cached live picture all stay under 300 ms.
    let health_start = Instant::now();
    let health = dev_one.get("/api/health");
    let health_elapsed = health_start.elapsed();
    assert_eq!(health.status, 200);
    assert!(
        health_elapsed < Duration::from_millis(300),
        "/api/health took {health_elapsed:?} during live picture storm"
    );

    let play_start = Instant::now();
    let play = dev_two.send(
        "POST",
        "/api/live/ch-d000000000000000/play?profile=home",
        Some("{}"),
    );
    let play_elapsed = play_start.elapsed();
    assert_eq!(play.status, 200);
    assert_eq!(
        play.json()["stream"],
        "https://relay.example/live-fast.m3u8"
    );
    assert!(
        play_elapsed < Duration::from_millis(300),
        "live play took {play_elapsed:?} during live picture storm"
    );

    let cached_start = Instant::now();
    let cached_pic = couch.send("GET", &warm_path, &[], None);
    let cached_elapsed = cached_start.elapsed();
    assert_eq!(cached_pic.status, 200);
    assert_eq!(cached_pic.bytes, jpeg);
    assert!(
        cached_elapsed < Duration::from_millis(300),
        "cached live picture took {cached_elapsed:?} during live picture storm"
    );

    let storm_replies = storm.join().unwrap();
    assert_eq!(storm_replies.len(), 200);
    for (pos, (status, headers_text)) in storm_replies.iter().enumerate() {
        assert_eq!(*status, 404, "storm request {pos} should time out to 404");
        assert!(
            headers_text
                .to_ascii_lowercase()
                .contains("cache-control: no-store"),
            "storm 404 response {pos} must not be browser-cacheable: {headers_text}"
        );
    }

    // Once the upstream answers again, both previously-queued and previously-timed-out pictures recover.
    pic_server.state.hang.store(false, Ordering::SeqCst);
    pic_server.state.release.notify_waiters();
    for idx in [1_u32, 12, 100, 150, 200] {
        let path = format!("{img_one}live/ch-d00000000000{idx:04x}-s.jpg");
        let recovered = couch.send("GET", &path, &[], None);
        assert_eq!(recovered.status, 200, "picture {idx} should recover");
        assert_eq!(recovered.bytes, jpeg);
    }
}

#[test]
fn live_picture_coalesced_waiter_gives_up_at_fetch_deadline() {
    let jpeg = tiny_jpeg(2);
    let pic_server = HangablePicServer::start(jpeg);
    pic_server.state.hang.store(true, Ordering::SeqCst);

    let cache = Arc::new(LivePictures::new());
    cache.set_test_timings(
        Duration::from_secs(10),
        Duration::from_secs(60),
        Duration::from_secs(60),
        Duration::from_millis(120),
    );
    cache.set_test_routes(TestMediaRoutes {
        mock_cdn: None,
        mock_hosts: vec![("pic.example".to_owned(), pic_server.addr)],
        simulated_dns: Vec::new(),
    });
    let target = LivePictureTarget {
        base_url: "http://pic.example/pic/hang-shared".to_owned(),
        small_suffix: String::new(),
        large_suffix: String::new(),
        hosts: vec!["pic.example".to_owned()],
    };

    let started = Instant::now();
    let (res_one, res_two) = thread::scope(|scope| {
        let cache_one = Arc::clone(&cache);
        let target_one = target.clone();
        let handle_one = scope.spawn(move || cache_one.get(&target_one, LivePictureSize::Small));
        thread::sleep(Duration::from_millis(30));
        let cache_two = Arc::clone(&cache);
        let target_two = target.clone();
        let handle_two = scope.spawn(move || cache_two.get(&target_two, LivePictureSize::Small));
        (handle_one.join().unwrap(), handle_two.join().unwrap())
    });
    let elapsed = started.elapsed();
    assert!(res_one.is_none());
    assert!(res_two.is_none());
    assert!(
        elapsed < Duration::from_secs(1),
        "coalesced waiter must give up at fetch deadline, took {elapsed:?}"
    );
}

#[test]
fn strict_url_authority_refuses_ambiguous_shapes_and_agrees_with_url_host() {
    // The four report shapes plus every forbidden authority character and non-plain port.
    let refused = [
        "http://127.0.0.1\\a.example/x",
        "http://192.168.1.%31/x",
        "http://127.0.0.1\u{3002}/x",
        "http://[::1%25eth0.a]/x",
        "http://127.0.0.1\u{FF0E}/x",
        "http://127.0.0.1\u{FF61}/x",
        "https://m\u{00fc}nchen.example/x",
        "https://user:pass@cdn.example/x",
        "https://@cdn.example/x",
        "https://cdn.example:+443/x",
        "https://[2606:2800:220:1:248:1893:25c8:1946]:+443/x",
        "https://cdn.example:/x",
        "https://cdn.example:99999/x",
        "https://cdn.example:80:90/x",
        "https://[fe80::1%eth0]/x",
        "https://[2606:2800:220:1:248:1893:25c8:1946%25eth0]/x",
        "https://[cdn.example]/x",
        "https://[93.184.216.34]/x",
        "https://[::1]extra/x",
        "https://cdn%2eexample/x",
        "https://cdn.example\\path",
        "https://a..example/x",
        "https://.example/x",
        "https://cdn.example../x",
        "https://cdn.example/video mkv",
    ];
    for url in refused {
        assert!(
            !is_safe_public_url(url, &[]),
            "is_safe_public_url must refuse {url}"
        );
        assert!(url_host(url).is_none(), "url_host must refuse {url}");
    }

    let public_ok = [
        (
            "https://cdn_01.my-host.example:8443/stream.m3u8",
            "cdn_01.my-host.example",
        ),
        ("https://CDN.EXAMPLE./video.mkv", "cdn.example"),
        (
            "https://[2606:2800:220:1:248:1893:25C8:1946]:443/video.mkv",
            "2606:2800:220:1:248:1893:25c8:1946",
        ),
        ("http://93.184.216.34:8080/live.ts", "93.184.216.34"),
    ];
    for (url, expected_host) in public_ok {
        assert!(is_safe_public_url(url, &[]), "must allow {url}");
        assert_eq!(url_host(url).as_deref(), Some(expected_host), "{url}");
    }

    let local_plain = [
        ("http://127.0.0.1:8080/x", "127.0.0.1"),
        ("http://[::1]:3000/x", "::1"),
        ("http://localhost:3000/x", "localhost"),
    ];
    for (url, expected_host) in local_plain {
        assert!(!is_safe_public_url(url, &[]), "must refuse local {url}");
        assert_eq!(url_host(url).as_deref(), Some(expected_host), "{url}");
    }
}

#[test]
fn aio_channel_fields_are_truncated_and_noop_guide_round_does_nothing() {
    // 1. Names (300 chars), groups (8 of 200 chars), and one Primary logo tag (200 chars) are cut while reading.
    let long_name = format!("NL| {}", "\u{00e9}".repeat(900));
    let long_group = format!("NL| {}", "G".repeat(400));
    let long_tag = "T".repeat(400);
    let groups: Vec<String> = (0..15).map(|idx| format!("{long_group}-{idx}")).collect();
    let payload = json!({
        "Id": "c1000000000000000000000000000001",
        "Name": long_name,
        "Genres": groups,
        "ChannelNumber": "12",
        "ImageTags": {
            "Primary": long_tag,
            "Backdrop": "should-be-dropped",
            "Banner": "also-dropped"
        }
    });
    let parsed: LiveChannelItem = serde_json::from_value(payload).unwrap();
    assert_eq!(parsed.name.chars().count(), 300);
    assert_eq!(parsed.genres.len(), 8);
    for group in &parsed.genres {
        assert_eq!(group.chars().count(), 200);
    }
    assert_eq!(parsed.image_tags.len(), 1);
    assert_eq!(
        parsed
            .image_tags
            .get("Primary")
            .map(|tag| tag.chars().count()),
        Some(200)
    );

    // 2. A 15-minute programme round with no eligible AIO channels does nothing except note the moment in memory.
    let couch = Couch::start_custom(|config, _, _| {
        let mut known = BTreeMap::new();
        known.insert("NL_1".to_owned(), "Beacon 1".to_owned());
        let mut countries = BTreeMap::new();
        countries.insert(
            "NL".to_owned(),
            CountryGuideConfig {
                known,
                events: Some("https://guide.example/events/{start}".to_owned()),
                hosts: vec!["guide.example".to_owned()],
                ..CountryGuideConfig::default()
            },
        );
        config.tv_guides = TvGuidesConfig {
            countries,
            prefixes: BTreeMap::new(),
        };
    });
    let now = couch.refresher.library.store.clock_ms();
    couch
        .refresher
        .library
        .set_test_live_lineup(
            "home",
            StoredLiveLineup {
                rules: LIVE_RULES,
                clock: GuideClock::Utc,
                config_hash: couch.refresher.library.tv_guides.config_hash().to_owned(),
                official_hash: couch.refresher.library.tv_guides.official_hash(),
                channels: vec![make_channel(
                    "ch-0000000000000001",
                    "NL",
                    Some(1),
                    "Beacon 1",
                    "general",
                    Some("NL_1"),
                    false,
                )],
                aio_programs: HashMap::new(),
                channels_at: now,
                guide_at: now,
            },
        )
        .unwrap();

    let index_before = couch.refresher.library.live_index("home").unwrap();
    let stored_before = couch
        .refresher
        .library
        .store
        .live_lineup::<StoredLiveLineup>("home")
        .unwrap()
        .unwrap()
        .at_ms;
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_mins(16));
    let owner = Aio::owner("home");
    let did_save = couch.refresher.library.refresh_live_tv(&owner).unwrap();
    assert!(!did_save, "no-op guide round must not save or rebuild");

    let index_after = couch.refresher.library.live_index("home").unwrap();
    assert!(
        Arc::ptr_eq(&index_before, &index_after),
        "no-op guide round must leave the in-memory index untouched"
    );
    let stored_after = couch
        .refresher
        .library
        .store
        .live_lineup::<StoredLiveLineup>("home")
        .unwrap()
        .unwrap()
        .at_ms;
    assert_eq!(
        stored_before, stored_after,
        "no-op guide round must not rewrite SQLite"
    );
    assert!(
        couch
            .upstream
            .aio_asked()
            .iter()
            .all(|req| !req.contains("/LiveTv/Programs")),
        "no-op guide round must not call /LiveTv/Programs"
    );
}

#[test]
fn outage_and_empty_answers_never_wipe_live_tv_prematurely() {
    let couch = Couch::start();
    let home = couch.connect("home");
    let owner = Aio::owner("home");

    assert!(couch.refresher.library.refresh_live_tv(&owner).unwrap());
    let initial = home.page("/api/live?profile=home&list=NL");
    assert!(initial["channels"].as_array().unwrap().len() >= 2);
    assert_eq!(initial["is_old"], false);

    // 1. 25 hours old + AIOStreams error (/LiveTv/Channels 500) -> channels stay (is_old == true),
    //    then healthy -> fresh in one round.
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_hours(25));
    *couch.upstream.fail_live_channels_at_start.lock().unwrap() = Some(0);
    assert!(couch.refresher.library.refresh_live_tv(&owner).is_err());
    let during_ch_error = home.page("/api/live?profile=home&list=NL");
    assert!(during_ch_error["channels"].as_array().unwrap().len() >= 2);
    assert_eq!(during_ch_error["is_old"], true);

    *couch.upstream.fail_live_channels_at_start.lock().unwrap() = None;
    assert!(couch.refresher.library.refresh_live_tv(&owner).unwrap());
    let after_ch_error = home.page("/api/live?profile=home&list=NL");
    assert!(after_ch_error["channels"].as_array().unwrap().len() >= 2);
    assert_eq!(after_ch_error["is_old"], false);

    // 1b. 25 hours old + full AIOStreams outage -> channels stay, then healthy -> fresh in one round.
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_hours(25));
    couch.upstream.aio_mode.store(DOWN, Ordering::SeqCst);
    assert!(couch.refresher.library.refresh_live_tv(&owner).is_err());
    let during_error = home.page("/api/live?profile=home&list=NL");
    assert!(during_error["channels"].as_array().unwrap().len() >= 2);
    assert_eq!(during_error["is_old"], true);

    couch.upstream.aio_mode.store(FINE, Ordering::SeqCst);
    assert!(couch.refresher.library.refresh_live_tv(&owner).unwrap());
    let after_error = home.page("/api/live?profile=home&list=NL");
    assert!(after_error["channels"].as_array().unwrap().len() >= 2);
    assert_eq!(after_error["is_old"], false);

    // 2. 25 hours old + empty answer -> channels stay for an hour, then healthy -> fresh in one round.
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_hours(25));
    *couch.upstream.override_live_channels.lock().unwrap() = Some(Vec::new());
    assert!(!couch.refresher.library.refresh_live_tv(&owner).unwrap());
    let after_first_empty = home.page("/api/live?profile=home&list=NL");
    assert!(after_first_empty["channels"].as_array().unwrap().len() >= 2);
    assert_eq!(after_first_empty["is_old"], true);

    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_mins(30));
    assert!(!couch.refresher.library.refresh_live_tv(&owner).unwrap());
    assert!(
        home.page("/api/live?profile=home&list=NL")["channels"]
            .as_array()
            .unwrap()
            .len()
            >= 2
    );

    *couch.upstream.override_live_channels.lock().unwrap() = None;
    assert!(couch.refresher.library.refresh_live_tv(&owner).unwrap());
    let after_empty_recovery = home.page("/api/live?profile=home&list=NL");
    assert!(after_empty_recovery["channels"].as_array().unwrap().len() >= 2);
    assert_eq!(after_empty_recovery["is_old"], false);

    // 3. Really switched off (IsEnabled = false): stays during the hour, emptied once the hour passes.
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_hours(7));
    couch
        .upstream
        .live_tv_disabled_home
        .store(true, Ordering::SeqCst);
    assert!(!couch.refresher.library.refresh_live_tv(&owner).unwrap());
    assert!(
        home.page("/api/live?profile=home&list=NL")["channels"]
            .as_array()
            .unwrap()
            .len()
            >= 2
    );

    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_mins(45));
    assert!(!couch.refresher.library.refresh_live_tv(&owner).unwrap());
    assert!(
        home.page("/api/live?profile=home&list=NL")["channels"]
            .as_array()
            .unwrap()
            .len()
            >= 2
    );

    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_mins(20));
    assert!(couch.refresher.library.refresh_live_tv(&owner).unwrap());
    assert_eq!(
        home.page("/api/live?profile=home&list=NL")["channels"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // 4. Empty household is asked again after 30 minutes (not 6 hours).
    couch
        .upstream
        .live_tv_disabled_home
        .store(false, Ordering::SeqCst);
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_mins(20));
    assert!(!couch.refresher.library.refresh_live_tv(&owner).unwrap());
    assert_eq!(
        home.page("/api/live?profile=home&list=NL")["channels"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_mins(15));
    assert!(couch.refresher.library.refresh_live_tv(&owner).unwrap());
    assert!(
        home.page("/api/live?profile=home&list=NL")["channels"]
            .as_array()
            .unwrap()
            .len()
            >= 2
    );
}

struct PagedAioMode {
    page_size: usize,
    total_available: usize,
    reported_total: Option<usize>,
    empty_from_start: Option<usize>,
}

struct CustomPagedAio {
    addr: SocketAddr,
    mode: Arc<Mutex<PagedAioMode>>,
    asked_starts: Arc<Mutex<Vec<usize>>>,
    stop: Arc<AtomicBool>,
    join: Option<thread::JoinHandle<()>>,
}

impl Drop for CustomPagedAio {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _wake = std::net::TcpStream::connect(self.addr);
        if let Some(join) = self.join.take() {
            drop(join.join());
        }
    }
}

impl CustomPagedAio {
    fn start(mode: PagedAioMode) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mode = Arc::new(Mutex::new(mode));
        let asked_starts = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let mode_ref = Arc::clone(&mode);
        let asked_ref = Arc::clone(&asked_starts);
        let stop_ref = Arc::clone(&stop);
        let join = thread::spawn(move || {
            while !stop_ref.load(Ordering::SeqCst) {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                if stop_ref.load(Ordering::SeqCst) {
                    break;
                }
                let mut buf = [0_u8; 4096];
                let got = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..got]);
                let first_line = req.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let target = parts.next().unwrap_or("/");
                let (path, query) = target.split_once('?').unwrap_or((target, ""));
                let body = if method == "POST" && path.ends_with("/Users/AuthenticateByName") {
                    r#"{"AccessToken":"paged-token"}"#.to_owned()
                } else if path.ends_with("/LiveTv/Info") {
                    r#"{"IsEnabled":true}"#.to_owned()
                } else if path.ends_with("/LiveTv/Channels") {
                    let start: usize = query
                        .split('&')
                        .find_map(|pair| pair.strip_prefix("StartIndex="))
                        .and_then(|val| val.parse().ok())
                        .unwrap_or(0);
                    asked_ref.lock().unwrap().push(start);
                    let cfg = mode_ref.lock().unwrap();
                    let count = if cfg.empty_from_start.is_some_and(|cut| start >= cut) {
                        0
                    } else {
                        cfg.total_available.saturating_sub(start).min(cfg.page_size)
                    };
                    let mut out = String::with_capacity(count * 96 + 64);
                    out.push_str(r#"{"Items":["#);
                    for offset in 0..count {
                        let idx = start + offset;
                        if offset > 0 {
                            out.push(',');
                        }
                        write!(
                            out,
                            r#"{{"Id":"e10000000000000000000000{idx:08x}","Name":"NL| Chan {idx}","Genres":["NL| GENERAL"],"ChannelNumber":"{}"}}"#,
                            idx + 1
                        )
                        .unwrap();
                    }
                    out.push(']');
                    if let Some(reported) = cfg.reported_total {
                        write!(out, r#","TotalRecordCount":{reported}"#).unwrap();
                    }
                    out.push('}');
                    out
                } else {
                    r#"{"Items":[],"TotalRecordCount":0}"#.to_owned()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                drop(stream.write_all(resp.as_bytes()));
            }
        });
        Self {
            addr,
            mode,
            asked_starts,
            stop,
            join: Some(join),
        }
    }
}

#[test]
fn aio_live_channels_handles_short_pages_empty_truncation_and_limits() {
    let mock = CustomPagedAio::start(PagedAioMode {
        page_size: 200,
        total_available: 650,
        reported_total: Some(650),
        empty_from_start: None,
    });
    let (_dir, service) = bench_service(mock.addr, TvGuidesConfig::default());
    let owner = Aio::owner("home");

    // 1. Short pages (200 < 500) continue from received count until TotalRecordCount (650) is reached.
    let short_list = service.refresher.library.aio.live_channels(&owner).unwrap();
    assert_eq!(short_list.len(), 650);
    assert_eq!(*mock.asked_starts.lock().unwrap(), vec![0, 200, 400, 600]);

    // 2. When TotalRecordCount is absent, a short page ends cleanly.
    mock.asked_starts.lock().unwrap().clear();
    *mock.mode.lock().unwrap() = PagedAioMode {
        page_size: 500,
        total_available: 620,
        reported_total: None,
        empty_from_start: None,
    };
    let no_total = service.refresher.library.aio.live_channels(&owner).unwrap();
    assert_eq!(no_total.len(), 620);
    assert_eq!(*mock.asked_starts.lock().unwrap(), vec![0, 500]);

    // 3. Seed an earlier lineup, then return an empty page while TotalRecordCount says there is more:
    //    live_channels returns Nonsense and refresh_live_tv keeps the earlier lineup intact.
    assert!(service.refresher.library.refresh_live_tv(&owner).unwrap());
    let kept_count = service
        .refresher
        .library
        .live_index("home")
        .unwrap()
        .channels
        .len();
    assert_eq!(kept_count, 620);
    service
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_hours(7));
    mock.asked_starts.lock().unwrap().clear();
    *mock.mode.lock().unwrap() = PagedAioMode {
        page_size: 200,
        total_available: 1000,
        reported_total: Some(1000),
        empty_from_start: Some(200),
    };
    let err = service
        .refresher
        .library
        .aio
        .live_channels(&owner)
        .unwrap_err();
    assert_eq!(err, SourceError::Nonsense);
    assert!(service.refresher.library.refresh_live_tv(&owner).is_err());
    assert_eq!(
        service
            .refresher
            .library
            .live_index("home")
            .unwrap()
            .channels
            .len(),
        kept_count
    );

    // 4. 400-question cap: past 400 pages, what was read counts.
    mock.asked_starts.lock().unwrap().clear();
    *mock.mode.lock().unwrap() = PagedAioMode {
        page_size: 10,
        total_available: 5000,
        reported_total: Some(5000),
        empty_from_start: None,
    };
    let capped_pages = service.refresher.library.aio.live_channels(&owner).unwrap();
    assert_eq!(mock.asked_starts.lock().unwrap().len(), 400);
    assert_eq!(capped_pages.len(), 4000);

    // 5. 40,000-channel cap: stops at 40,000 and returns what was read.
    mock.asked_starts.lock().unwrap().clear();
    *mock.mode.lock().unwrap() = PagedAioMode {
        page_size: 500,
        total_available: 45_000,
        reported_total: Some(45_000),
        empty_from_start: None,
    };
    let capped_items = service.refresher.library.aio.live_channels(&owner).unwrap();
    assert_eq!(capped_items.len(), 40_000);
    assert_eq!(mock.asked_starts.lock().unwrap().len(), 80);
}

#[test]
fn backward_clock_step_makes_live_refreshes_and_blocked_stream_log_due() {
    let couch = Couch::start_custom(|config, upstream, _| {
        config.stream_hosts = parse_stream_hosts("allowed.example").unwrap();
        upstream.custom_live_playback.lock().unwrap().insert(
            "c7000000000000000000000000000001".to_owned(),
            json!({
                "MediaSources": [{
                    "Id": "ms-bad",
                    "Path": "https://blocked.example/live.m3u8"
                }]
            }),
        );
    });
    let home = couch.connect("home");
    let owner = Aio::owner("home");

    // 1. channels_at lies in the future -> treated as due immediately.
    let now = couch.refresher.library.store.clock_ms();
    let future = now + 3 * 3_600_000;
    let mut blocked_chan = make_channel(
        "ch-0000000000000001",
        "NL",
        Some(1),
        "Future TV",
        "general",
        None,
        false,
    );
    blocked_chan.sources = vec!["c7000000000000000000000000000001".to_owned()];
    couch
        .refresher
        .library
        .set_test_live_lineup(
            "home",
            StoredLiveLineup {
                rules: LIVE_RULES,
                clock: GuideClock::Utc,
                config_hash: couch.refresher.library.tv_guides.config_hash().to_owned(),
                official_hash: couch.refresher.library.tv_guides.official_hash(),
                channels: vec![blocked_chan.clone()],
                aio_programs: HashMap::new(),
                channels_at: future,
                guide_at: now,
            },
        )
        .unwrap();
    let ch_reqs_before = couch
        .upstream
        .aio_asked()
        .into_iter()
        .filter(|req| req.contains("/LiveTv/Channels?"))
        .count();
    assert!(couch.refresher.library.refresh_live_tv(&owner).unwrap());
    let ch_reqs_after = couch
        .upstream
        .aio_asked()
        .into_iter()
        .filter(|req| req.contains("/LiveTv/Channels?"))
        .count();
    assert!(
        ch_reqs_after > ch_reqs_before,
        "future channels_at must trigger channel refresh immediately"
    );

    // 2. guide_at lies in the future (while channels_at is current) -> guide refresh runs immediately.
    let now_guide = couch.refresher.library.store.clock_ms();
    couch
        .refresher
        .library
        .set_test_live_lineup(
            "home",
            StoredLiveLineup {
                rules: LIVE_RULES,
                clock: GuideClock::Utc,
                config_hash: couch.refresher.library.tv_guides.config_hash().to_owned(),
                official_hash: couch.refresher.library.tv_guides.official_hash(),
                channels: vec![blocked_chan],
                aio_programs: HashMap::new(),
                channels_at: now_guide,
                guide_at: now_guide + 3 * 3_600_000,
            },
        )
        .unwrap();
    let prog_reqs_before = couch
        .upstream
        .aio_asked()
        .into_iter()
        .filter(|req| req.contains("/LiveTv/Programs?"))
        .count();
    assert!(couch.refresher.library.refresh_live_tv(&owner).unwrap());
    let prog_reqs_after = couch
        .upstream
        .aio_asked()
        .into_iter()
        .filter(|req| req.contains("/LiveTv/Programs?"))
        .count();
    assert!(
        prog_reqs_after > prog_reqs_before,
        "future guide_at must trigger programme refresh immediately"
    );

    // 3. Backward clock step makes blocked-stream hourly log due again instead of freezing.
    assert_eq!(
        home.send(
            "POST",
            "/api/live/ch-0000000000000001/play?profile=home",
            Some("{}")
        )
        .status,
        503
    );
    assert_eq!(couch.playback.blocked_stream_stats("home"), (1, 1));
    couch
        .refresher
        .library
        .store
        .rewind_test_clock(Duration::from_hours(2));
    assert_eq!(
        home.send(
            "POST",
            "/api/live/ch-0000000000000001/play?profile=home",
            Some("{}")
        )
        .status,
        503
    );
    assert_eq!(couch.playback.blocked_stream_stats("home"), (2, 2));
}

struct ControlledGuideState {
    hang: AtomicBool,
    release: Notify,
    arrived: AtomicUsize,
    in_flight: AtomicUsize,
    hits: AtomicUsize,
    stop_on_first_hit: Option<Arc<AtomicBool>>,
}

struct ControlledGuideServer {
    addr: SocketAddr,
    state: Arc<ControlledGuideState>,
    stop: Option<oneshot::Sender<()>>,
    join: Option<thread::JoinHandle<()>>,
}

impl Drop for ControlledGuideServer {
    fn drop(&mut self) {
        self.state.hang.store(false, Ordering::SeqCst);
        self.state.release.notify_waiters();
        if let Some(stop) = self.stop.take() {
            let _sent = stop.send(());
        }
        if let Some(join) = self.join.take() {
            drop(join.join());
        }
    }
}

impl ControlledGuideServer {
    fn start(hang: bool, stop_on_first_hit: Option<Arc<AtomicBool>>) -> Self {
        let state = Arc::new(ControlledGuideState {
            hang: AtomicBool::new(hang),
            release: Notify::new(),
            arrived: AtomicUsize::new(0),
            in_flight: AtomicUsize::new(0),
            hits: AtomicUsize::new(0),
            stop_on_first_hit,
        });
        let shared = Arc::clone(&state);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = oneshot::channel();
        let join = thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr = listener.local_addr().unwrap();
                ready_tx.send(addr).unwrap();
                let app = Router::new()
                    .fallback(controlled_guide_handler)
                    .with_state(shared);
                drop(
                    axum::serve(listener, app)
                        .with_graceful_shutdown(async {
                            drop(stop_rx.await);
                        })
                        .await,
                );
            });
        });
        let addr = ready_rx.recv().unwrap();
        Self {
            addr,
            state,
            stop: Some(stop_tx),
            join: Some(join),
        }
    }
}

async fn controlled_guide_handler(
    State(state): State<Arc<ControlledGuideState>>,
    request: Request,
) -> Response {
    let path = request.uri().path().to_owned();
    state.hits.fetch_add(1, Ordering::SeqCst);
    state.arrived.fetch_add(1, Ordering::SeqCst);
    state.in_flight.fetch_add(1, Ordering::SeqCst);
    let _active = ActiveCount(&state.in_flight);
    if let Some(flag) = &state.stop_on_first_hit {
        flag.store(true, Ordering::SeqCst);
    }
    while state.hang.load(Ordering::SeqCst) {
        state.release.notified().await;
    }
    let body = if path.contains("channels") {
        r#"[{"id":"C1","name":"Channel 1","logicalChannelNumber":1,"genre":"general","isAdult":false,"isHidden":false}]"#
    } else {
        r#"{"entries":[]}"#
    };
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        body,
    )
        .into_response()
}

#[test]
fn slow_live_or_guide_server_does_not_hold_up_other_households_or_tick() {
    let guide_server = ControlledGuideServer::start(true, None);
    let couch = Couch::start_custom(|config, upstream, _| {
        upstream.live_tv_enabled_solo.store(true, Ordering::SeqCst);
        let mut countries = BTreeMap::new();
        countries.insert(
            "NL".to_owned(),
            CountryGuideConfig {
                channels: Some("http://guide.example/v2/channels".to_owned()),
                hosts: vec!["guide.example".to_owned()],
                ..CountryGuideConfig::default()
            },
        );
        config.tv_guides = TvGuidesConfig {
            countries,
            prefixes: BTreeMap::new(),
        };
    });
    couch.refresher.library.set_test_tv_routes(TestMediaRoutes {
        mock_cdn: None,
        mock_hosts: vec![("guide.example".to_owned(), guide_server.addr)],
        simulated_dns: Vec::new(),
    });

    // The official list was never read here, so the channels wait for it a moment, but not for ever.
    couch
        .refresher
        .library
        .tv_guides
        .set_test_first_round_wait(Duration::from_millis(300));

    // Seed profiles so tick() does not spend time building rows before reaching Live TV.
    let home_dev = couch.connect("home");
    let solo_dev = couch.connect("solo");
    home_dev.page("/api/profiles");
    solo_dev.page("/api/profiles");

    // Gate `home`'s /LiveTv/Channels while `solo` answers immediately.
    let home_arrived = Arc::new(AtomicBool::new(false));
    let home_release = Arc::new(Notify::new());
    couch.upstream.path_gates.lock().unwrap().insert(
        "home-owner:/LiveTv/Channels".to_owned(),
        (Arc::clone(&home_arrived), Arc::clone(&home_release)),
    );

    // Run tick() while BOTH `tv-guides` and `home`'s Live TV server hang indefinitely.
    // Neither gate is released until after tick() returns AND `solo` finishes.
    couch.refresher.tick().unwrap();

    // Confirm both background tasks actually started and reached their hanging servers.
    let wait_arrived = Instant::now();
    while (guide_server.state.arrived.load(Ordering::SeqCst) == 0
        || !home_arrived.load(Ordering::SeqCst))
        && wait_arrived.elapsed() < Duration::from_secs(3)
    {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        guide_server.state.arrived.load(Ordering::SeqCst) >= 1,
        "tv-guides task must have started"
    );
    assert!(
        home_arrived.load(Ordering::SeqCst),
        "live:home task must have started"
    );

    // Wait for `solo` to finish while BOTH `tv-guides` and `live:home` are still hanging!
    let wait_solo = Instant::now();
    while !couch.refresher.library.has_live_tv("solo").unwrap()
        && wait_solo.elapsed() < Duration::from_secs(3)
    {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        couch.refresher.library.has_live_tv("solo").unwrap(),
        "solo must finish its Live TV refresh while home and tv-guides are stalled"
    );
    assert!(
        guide_server.state.in_flight.load(Ordering::SeqCst) >= 1,
        "tv-guides request must still be in flight while solo finished (not waited to timeout)"
    );
    assert!(
        !couch.refresher.library.has_live_tv("home").unwrap(),
        "home should still be paused at its upstream gate"
    );

    // Release both hanging servers and wait cleanly.
    guide_server.state.hang.store(false, Ordering::SeqCst);
    guide_server.state.release.notify_waiters();
    home_release.notify_waiters();
    couch.wait_for_live_tasks();
    assert!(couch.refresher.library.has_live_tv("home").unwrap());
}

#[test]
fn tv_guides_stops_between_addresses_when_service_is_stopping() {
    let stopping = Arc::new(AtomicBool::new(false));
    let guide_server = ControlledGuideServer::start(false, Some(Arc::clone(&stopping)));
    let couch = Couch::start_custom(|config, _, _| {
        let mut countries = BTreeMap::new();
        for code in ["DE", "NL"] {
            countries.insert(
                code.to_owned(),
                CountryGuideConfig {
                    channels: Some(format!("http://guide.example/{code}/channels")),
                    events: Some(format!("http://guide.example/{code}/events/{{start}}")),
                    hosts: vec!["guide.example".to_owned()],
                    ..CountryGuideConfig::default()
                },
            );
        }
        config.tv_guides = TvGuidesConfig {
            countries,
            prefixes: BTreeMap::new(),
        };
    });
    couch.refresher.library.set_test_tv_routes(TestMediaRoutes {
        mock_cdn: None,
        mock_hosts: vec![("guide.example".to_owned(), guide_server.addr)],
        simulated_dns: Vec::new(),
    });

    let flag = Arc::clone(&stopping);
    couch
        .refresher
        .library
        .refresh_tv_guides_until(move || flag.load(Ordering::SeqCst));
    assert_eq!(
        guide_server.state.hits.load(Ordering::SeqCst),
        1,
        "tv_guides must stop between addresses once stopping is set"
    );
}

#[test]
fn slower_live_refresh_never_overwrites_newer_lineup() {
    let couch = Couch::start();
    let owner = Aio::owner("home");

    *couch.upstream.override_live_channels.lock().unwrap() = Some(vec![json!({
        "Id": "c1000000000000000000000000000010",
        "Name": "NL| Stale Slow Channel",
        "Type": "TvChannel",
        "Genres": ["NL| GENERAL"],
        "ChannelNumber": "1"
    })]);
    let arrived = Arc::new(AtomicBool::new(false));
    let release = Arc::new(Notify::new());
    couch.upstream.path_gates.lock().unwrap().insert(
        "home-owner:/LiveTv/Channels".to_owned(),
        (Arc::clone(&arrived), Arc::clone(&release)),
    );

    let library = Arc::clone(&couch.refresher.library);
    let slow_thread = thread::spawn(move || library.refresh_live_tv(&owner).unwrap());

    let wait_start = Instant::now();
    while !arrived.load(Ordering::SeqCst) && wait_start.elapsed() < Duration::from_secs(3) {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(
        arrived.load(Ordering::SeqCst),
        "slow refresh must reach gate"
    );

    // While the slow refresh is mid-flight, install a newer lineup.
    let now = couch.refresher.library.store.clock_ms();
    couch
        .refresher
        .library
        .set_test_live_lineup(
            "home",
            StoredLiveLineup {
                rules: LIVE_RULES,
                clock: GuideClock::Utc,
                config_hash: couch.refresher.library.tv_guides.config_hash().to_owned(),
                official_hash: couch.refresher.library.tv_guides.official_hash(),
                channels: vec![make_channel(
                    "ch-0000000000000099",
                    "NL",
                    Some(1),
                    "Fresh Newer Channel",
                    "general",
                    None,
                    false,
                )],
                aio_programs: HashMap::new(),
                channels_at: now,
                guide_at: now,
            },
        )
        .unwrap();

    // Release the slow task: it must NOT overwrite the newer lineup.
    release.notify_waiters();
    let slow_saved = slow_thread.join().unwrap();
    assert!(!slow_saved, "superseded slow refresh must not save");

    let index = couch.refresher.library.live_index("home").unwrap();
    assert_eq!(index.channels.len(), 1);
    assert_eq!(index.channels[0].name, "Fresh Newer Channel");
}

#[test]
fn live_programs_caps_at_six_hundred_sources_primary_first() {
    let couch = Couch::start();
    let owner = Aio::owner("home");
    let now = couch.refresher.library.store.clock_ms();

    let mut channels = Vec::with_capacity(300);
    let mut expected_primary = HashSet::new();
    let mut expected_secondary = HashSet::new();
    let mut forbidden_later = HashSet::new();
    for idx in 1..=300_u32 {
        let primary = format!("a00000000000000000000000{idx:08x}");
        let secondary = format!("a10000000000000000000000{idx:08x}");
        let third = format!("a20000000000000000000000{idx:08x}");
        let fourth = format!("a30000000000000000000000{idx:08x}");
        expected_primary.insert(primary.clone());
        expected_secondary.insert(secondary.clone());
        forbidden_later.insert(third.clone());
        forbidden_later.insert(fourth.clone());
        let mut chan = make_channel(
            &format!("ch-f00000000000{idx:04x}"),
            "NL",
            Some(idx),
            &format!("Multi Source {idx}"),
            "general",
            None,
            false,
        );
        chan.sources = vec![primary, secondary, third, fourth];
        channels.push(chan);
    }
    couch
        .refresher
        .library
        .set_test_live_lineup(
            "home",
            StoredLiveLineup {
                rules: LIVE_RULES,
                clock: GuideClock::Utc,
                config_hash: couch.refresher.library.tv_guides.config_hash().to_owned(),
                official_hash: couch.refresher.library.tv_guides.official_hash(),
                channels,
                aio_programs: HashMap::new(),
                channels_at: now,
                guide_at: now,
            },
        )
        .unwrap();

    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_mins(16));
    assert!(couch.refresher.library.refresh_live_tv(&owner).unwrap());

    let mut asked_ids: Vec<String> = Vec::new();
    for req in couch.upstream.aio_asked() {
        if let Some((_, rest)) = req.split_once("/LiveTv/Programs?") {
            for pair in rest.split('&') {
                if let Some(ids) = pair.strip_prefix("ChannelIds=") {
                    for item in ids.split(',') {
                        if !item.is_empty() {
                            asked_ids.push(item.to_owned());
                        }
                    }
                }
            }
        }
    }
    assert_eq!(asked_ids.len(), 600, "must ask at most 600 item ids");
    let first_half: HashSet<String> = asked_ids[..300].iter().cloned().collect();
    let second_half: HashSet<String> = asked_ids[300..].iter().cloned().collect();
    assert_eq!(
        first_half, expected_primary,
        "first 300 requested ids must be every channel's first source"
    );
    assert_eq!(
        second_half, expected_secondary,
        "next 300 requested ids must be every channel's second source"
    );
    assert!(
        asked_ids.iter().all(|item| !forbidden_later.contains(item)),
        "third and fourth sources must not be requested once 600 ids are reached"
    );
}

#[test]
fn full_task_pool_retries_live_refresh_on_next_round() {
    let couch = Couch::start();
    let gate = Arc::new((Mutex::new(false), Condvar::new()));

    // Occupy all 8 per-household task slots for `home` so `live:home` cannot start during tick().
    for idx in 0..8_u32 {
        let gate_ref = Arc::clone(&gate);
        assert!(!couch.refresher.tasks.run_for(
            Some("home"),
            &format!("blocker-{idx}"),
            Duration::ZERO,
            move || {
                let mut open = gate_ref.0.lock().unwrap_or_else(PoisonError::into_inner);
                while !*open {
                    open = gate_ref
                        .1
                        .wait(open)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            },
        ));
    }

    couch.refresher.tick().unwrap();
    assert!(!couch.refresher.library.has_live_tv("home").unwrap());

    // Free the 8 slots and wait for them to exit.
    *gate.0.lock().unwrap_or_else(PoisonError::into_inner) = true;
    gate.1.notify_all();
    assert!(
        couch
            .refresher
            .tasks
            .wait_for_prefix("blocker-", Duration::from_secs(5))
    );

    // Immediately run the next round (without waiting 5 minutes): `live:home` starts right away!
    couch.refresher.tick().unwrap();
    couch.wait_for_live_tasks();
    assert!(
        couch.refresher.library.has_live_tv("home").unwrap(),
        "live refresh refused by a full task pool must retry on the next round"
    );
}

#[test]
fn diary_live_channel_post_looks_up_single_channel_without_cloning_all() {
    let couch = Couch::start();
    let home = couch.connect_named("home", "Living Room TV");
    let now = couch.refresher.library.store.clock_ms();

    let count = 18_000_u32;
    let long_suffix = " Broadcast Network HD";
    let mut channels = Vec::with_capacity(usize::try_from(count).unwrap());
    for idx in 0..count {
        channels.push(make_channel(
            &format!("ch-a0000000{idx:08x}"),
            "NL",
            Some(idx + 1),
            &format!("Station {idx:05}{long_suffix}"),
            "general",
            None,
            false,
        ));
    }
    couch
        .refresher
        .library
        .set_test_live_lineup(
            "home",
            StoredLiveLineup {
                rules: LIVE_RULES,
                clock: GuideClock::Utc,
                config_hash: couch.refresher.library.tv_guides.config_hash().to_owned(),
                official_hash: couch.refresher.library.tv_guides.official_hash(),
                channels,
                aio_programs: HashMap::new(),
                channels_at: now,
                guide_at: now,
            },
        )
        .unwrap();

    // Warm up diary post path with a non-channel payload so diary threads/tables are initialized.
    let warm = home.send(
        "POST",
        "/api/diary",
        Some(&json!({ "app": { "build": "b1" }, "entries": [] }).to_string()),
    );
    assert_eq!(warm.status, 200);

    let target_id = "ch-a000000000002328";
    let payload = json!({
        "app": { "build": "b1" },
        "entries": [
            {
                "at": couch::store::now_ms(),
                "kind": "play",
                "play": target_id,
                "event": "first_picture",
                "ms": 400
            }
        ]
    })
    .to_string();

    // Measure peak allocation spike of a single live diary post on 18,000 channels.
    // Cloning all 18,000 `(id, name)` entries spikes VmHWM by several MB; single lookup stays tiny.
    let reset_ok = reset_vm_hwm();
    let rss_before = vm_rss_mb();
    let reply = home.send("POST", "/api/diary", Some(&payload));
    let hwm_after = vm_hwm_mb();
    assert_eq!(reply.status, 200);
    if reset_ok {
        let spike_mb = hwm_after - rss_before;
        assert!(
            spike_mb < 1.5,
            "post_diary on 18,000 channels spiked VmHWM by {spike_mb:.2} MB (must look up one channel)"
        );
    }

    // Also verify the diary recorded the exact channel name in diary.db.
    couch.diary.flush();
    let (conn, _) = open_diary_db(&couch.state_dir.join(DIARY_FILE), 2000).unwrap();
    let plays = list_plays(&conn, 0).unwrap();
    let found = plays
        .iter()
        .find(|play| play.title_id == target_id)
        .expect("live channel play must be recorded in diary.db");
    assert_eq!(
        found.title_name.as_deref(),
        Some(format!("Station 09000{long_suffix}").as_str())
    );
}

#[test]
fn live_answer_clock_is_taken_when_answer_is_made_after_waiting() {
    let couch = Couch::start();
    let home = couch.connect("home");
    let now = couch.refresher.library.store.clock_ms();
    couch
        .refresher
        .library
        .set_test_live_lineup(
            "home",
            StoredLiveLineup {
                rules: LIVE_RULES,
                clock: GuideClock::Utc,
                config_hash: couch.refresher.library.tv_guides.config_hash().to_owned(),
                official_hash: couch.refresher.library.tv_guides.official_hash(),
                channels: vec![make_channel(
                    "ch-0000000000000001",
                    "NL",
                    Some(1),
                    "Clock TV",
                    "general",
                    None,
                    false,
                )],
                aio_programs: HashMap::new(),
                channels_at: now,
                guide_at: now,
            },
        )
        .unwrap();

    // Pause the first `/Users` profile fetch so `GET /api/live` has to wait in `app.profile`.
    let arrived = Arc::new(AtomicBool::new(false));
    let release = Arc::new(Notify::new());
    couch.upstream.path_gates.lock().unwrap().insert(
        "home-owner:/Users".to_owned(),
        (Arc::clone(&arrived), Arc::clone(&release)),
    );

    let after_wait_ms = Arc::new(AtomicU64::new(0));
    let arrived_ref = Arc::clone(&arrived);
    let release_ref = Arc::clone(&release);
    let mark_ref = Arc::clone(&after_wait_ms);
    let releaser = thread::spawn(move || {
        let wait_start = Instant::now();
        while !arrived_ref.load(Ordering::SeqCst) && wait_start.elapsed() < Duration::from_secs(3) {
            thread::sleep(Duration::from_millis(5));
        }
        thread::sleep(Duration::from_millis(250));
        mark_ref.store(
            u64::try_from(couch::store::now_ms()).unwrap_or(0),
            Ordering::SeqCst,
        );
        release_ref.notify_waiters();
    });

    let page = home.page("/api/live?profile=home&list=NL");
    releaser.join().unwrap();
    let clock = page["clock"].as_i64().unwrap();
    let released_at = i64::try_from(after_wait_ms.load(Ordering::SeqCst)).unwrap();
    assert!(
        clock >= released_at - 5,
        "clock {clock} must be taken after waiting (released_at={released_at})"
    );
}

struct StreamingAioMock {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    join: Option<thread::JoinHandle<()>>,
}

impl Drop for StreamingAioMock {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _wake = std::net::TcpStream::connect(self.addr);
        if let Some(join) = self.join.take() {
            drop(join.join());
        }
    }
}

impl StreamingAioMock {
    fn start(total_raw_channels: usize, extra_long_fields: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let join = thread::spawn(move || {
            let countries = ["NL", "BE", "DE", "GB", "FR", "ES", "IT", "US", "TR", "PL"];
            let qualities = ["FHD", "HD"];
            let long_name_pad = if extra_long_fields {
                " ".to_owned() + &"X".repeat(2000)
            } else {
                String::new()
            };
            let long_group_pad = if extra_long_fields {
                " ".to_owned() + &"G".repeat(500)
            } else {
                String::new()
            };
            let long_tag_pad = if extra_long_fields {
                "T".repeat(500)
            } else {
                String::new()
            };
            while !stop_flag.load(Ordering::SeqCst) {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                if stop_flag.load(Ordering::SeqCst) {
                    break;
                }
                let mut buf = [0_u8; 8192];
                let got = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..got]);
                let first_line = req.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let target = parts.next().unwrap_or("/");
                let (path, query) = target.split_once('?').unwrap_or((target, ""));
                let mut params: HashMap<&str, &str> = HashMap::new();
                for pair in query.split('&') {
                    if let Some((key, val)) = pair.split_once('=') {
                        params.insert(key, val);
                    }
                }
                let body = if method == "POST" && path.ends_with("/Users/AuthenticateByName") {
                    r#"{"AccessToken":"bench-token"}"#.to_owned()
                } else if path.ends_with("/LiveTv/Info") {
                    r#"{"IsEnabled":true}"#.to_owned()
                } else if path.ends_with("/LiveTv/Channels") {
                    let start: usize = params
                        .get("StartIndex")
                        .and_then(|val| val.parse().ok())
                        .unwrap_or(0);
                    let limit: usize = params
                        .get("Limit")
                        .and_then(|val| val.parse().ok())
                        .unwrap_or(500);
                    let end = start.saturating_add(limit).min(total_raw_channels);
                    let mut out = String::with_capacity(limit * 240);
                    out.push_str(r#"{"Items":["#);
                    for idx in start..end {
                        if idx > start {
                            out.push(',');
                        }
                        let base = idx / 2;
                        let variant = idx % 2;
                        let country = countries[base % countries.len()];
                        let quality = qualities[variant];
                        let chan_num = base / countries.len() + 1;
                        let id_hex = format!("b10000000000000000000000{idx:08x}");
                        let name =
                            format!("{country}| Channel {chan_num} {quality}{long_name_pad}");
                        let tag = format!("logo-{idx}{long_tag_pad}");
                        if extra_long_fields {
                            let group = format!("{country}| GENERAL{long_group_pad}");
                            write!(
                                out,
                                r#"{{"Id":"{id_hex}","Name":"{name}","Type":"TvChannel","Genres":["{group}","{group}","{group}","{group}","{group}","{group}","{group}","{group}","{group}","{group}","{group}","{group}"],"ChannelNumber":"{chan_num}","ImageTags":{{"Primary":"{tag}","Backdrop":"ignored-backdrop-tag","Banner":"ignored-banner-tag"}},"ServerId":"srv-1","MediaSources":[{{"Path":"https://cdn.example/live/{idx}.ts"}}]}}"#
                            )
                            .unwrap();
                        } else {
                            let group = format!("{country}| GENERAL");
                            write!(
                                out,
                                r#"{{"Id":"{id_hex}","Name":"{name}","Type":"TvChannel","Genres":["{group}"],"ChannelNumber":"{chan_num}","ImageTags":{{"Primary":"{tag}","Backdrop":"ignored-backdrop-tag"}},"ServerId":"srv-1","MediaSources":[{{"Path":"https://cdn.example/live/{idx}.ts"}}]}}"#
                            )
                            .unwrap();
                        }
                    }
                    write!(out, r#"],"TotalRecordCount":{total_raw_channels}}}"#).unwrap();
                    out
                } else if path.ends_with("/LiveTv/Programs") {
                    let ids: Vec<&str> = params
                        .get("ChannelIds")
                        .map(|list| list.split(',').filter(|item| !item.is_empty()).collect())
                        .unwrap_or_default();
                    let now_secs = couch::store::now_ms() / 1000;
                    let start_iso = jiff::Timestamp::from_second(now_secs - 600)
                        .unwrap()
                        .to_string();
                    let end_iso = jiff::Timestamp::from_second(now_secs + 3000)
                        .unwrap()
                        .to_string();
                    let mut out = String::from(r#"{"Items":["#);
                    for (pos, chan_id) in ids.iter().enumerate() {
                        if pos > 0 {
                            out.push(',');
                        }
                        write!(
                            out,
                            r#"{{"ChannelId":"{chan_id}","Name":"Evening Show {pos}","Overview":"Live broadcast.","StartDate":"{start_iso}","EndDate":"{end_iso}"}}"#
                        )
                        .unwrap();
                    }
                    out.push_str(r#"],"TotalRecordCount":0}"#);
                    out
                } else {
                    r#"{"Items":[],"TotalRecordCount":0}"#.to_owned()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                drop(stream.write_all(resp.as_bytes()));
            }
        });
        Self {
            addr,
            stop,
            join: Some(join),
        }
    }
}

fn bench_service(
    aio_addr: SocketAddr,
    tv_guides: TvGuidesConfig,
) -> (tempfile::TempDir, couch::server::Service) {
    let dir = tempfile::tempdir().unwrap();
    let site_dir = dir.path().join("site");
    std::fs::create_dir_all(&site_dir).unwrap();
    std::fs::write(site_dir.join("index.html"), "<!doctype html>").unwrap();
    let config = Config {
        listen: aio_addr,
        state_dir: dir.path().join("state"),
        site_dir,
        aio_url: format!("http://{aio_addr}/jellyfin"),
        tmdb_url: format!("http://{aio_addr}/3"),
        tmdb_image_url: format!("http://{aio_addr}/images"),
        tmdb_exports_url: format!("http://{aio_addr}/exports"),
        ratings_url: format!("http://{aio_addr}/ratings"),
        chart_url: None,
        intros_url: None,
        subtitle_list_url: None,
        tmdb_token: Secret::new("bench-tmdb"),
        households: vec![Household {
            label: "home".to_owned(),
            user: Secret::new("uuid-home"),
            password: Some(Secret::new("bench-password")),
            user_agent: None,
            live_tv_only_on: None,
        }],
        country: "NL".to_owned(),
        language: "en".to_owned(),
        hosts: vec!["127.0.0.1:4185".to_owned()],
        client_ip_header: None,
        image_cache_bytes: 10_000_000,
        logo_hosts: Vec::new(),
        cors_origins: Vec::new(),
        guide_clock: GuideClock::Utc,
        tv_guides,
        stream_hosts: Vec::new(),
        diary_enabled: false,
        look_ahead_enabled: false,
        look_ahead_hours: 22,
        look_ahead_per_day: 40,
        recommender: recommender::RecommenderConfig::from_builtin().unwrap(),
        scenes_socket: None,
    };
    let service = build(&config).unwrap();
    (dir, service)
}

#[test]
#[ignore = "run by hand in --release to measure VmHWM of 22,000-channel refresh and 15-minute programme rounds"]
fn benchmark_twenty_two_thousand_channel_refresh_memory() {
    let raw_count = 22_000_usize;
    let mock = StreamingAioMock::start(raw_count, false);
    let (dir, service) = bench_service(mock.addr, TvGuidesConfig::default());
    let owner = Aio::owner("home");

    let reset_one = reset_vm_hwm();
    let rss_before_one = vm_rss_mb();
    assert!(service.refresher.library.refresh_live_tv(&owner).unwrap());
    let hwm_one = vm_hwm_mb();
    let rss_after_one = vm_rss_mb();
    let merged_count = service
        .refresher
        .library
        .live_index("home")
        .unwrap()
        .channels
        .len();

    service
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_hours(7));
    let reset_two = reset_vm_hwm();
    let rss_before_two = vm_rss_mb();
    assert!(service.refresher.library.refresh_live_tv(&owner).unwrap());
    let hwm_two = vm_hwm_mb();
    let rss_after_two = vm_rss_mb();

    service
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_mins(16));
    let reset_guide = reset_vm_hwm();
    let rss_before_guide = vm_rss_mb();
    assert!(service.refresher.library.refresh_live_tv(&owner).unwrap());
    let hwm_guide = vm_hwm_mb();
    let rss_after_guide = vm_rss_mb();
    drop(service);
    drop(dir);

    let mut official_countries = BTreeMap::new();
    for code in ["NL", "BE", "DE", "GB", "FR", "ES", "IT", "US", "TR", "PL"] {
        let mut known = BTreeMap::new();
        for num in 1..=1100_u32 {
            known.insert(format!("{code}_{num:04}"), format!("Channel {num}"));
        }
        official_countries.insert(
            code.to_owned(),
            CountryGuideConfig {
                known,
                events: Some("https://guide.example/events/{start}".to_owned()),
                hosts: vec!["guide.example".to_owned()],
                ..CountryGuideConfig::default()
            },
        );
    }
    let (dir_noop, service_noop) = bench_service(
        mock.addr,
        TvGuidesConfig {
            countries: official_countries,
            prefixes: BTreeMap::new(),
        },
    );
    assert!(
        service_noop
            .refresher
            .library
            .refresh_live_tv(&owner)
            .unwrap()
    );
    let noop_index = service_noop.refresher.library.live_index("home").unwrap();
    let noop_selected = noop_index
        .select_aio_guide_channels(&[], &service_noop.refresher.library.tv_guides.config)
        .len();
    drop(noop_index);
    service_noop
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_mins(16));
    let reset_noop = reset_vm_hwm();
    let rss_before_noop = vm_rss_mb();
    let _noop_res = service_noop
        .refresher
        .library
        .refresh_live_tv(&owner)
        .unwrap();
    let hwm_noop = vm_hwm_mb();
    let rss_after_noop = vm_rss_mb();
    drop(service_noop);
    drop(dir_noop);
    drop(mock);

    let noisy_mock = StreamingAioMock::start(raw_count, true);
    let (_dir_noisy, service_noisy) = bench_service(noisy_mock.addr, TvGuidesConfig::default());
    let reset_noisy = reset_vm_hwm();
    let rss_before_noisy = vm_rss_mb();
    assert!(
        service_noisy
            .refresher
            .library
            .refresh_live_tv(&owner)
            .unwrap()
    );
    let hwm_noisy = vm_hwm_mb();
    let rss_after_noisy = vm_rss_mb();

    eprintln!(
        "MEM 22k raw -> {merged_count} merged:\n\
         - first refresh (clear_refs={reset_one}): VmRSS {rss_before_one:.2} -> {rss_after_one:.2} MB, VmHWM={hwm_one:.2} MB (peak delta +{:.2} MB)\n\
         - steady refresh (clear_refs={reset_two}): VmRSS {rss_before_two:.2} -> {rss_after_two:.2} MB, VmHWM={hwm_two:.2} MB (peak delta +{:.2} MB)\n\
         - 15m guide round with AIO (clear_refs={reset_guide}): VmRSS {rss_before_guide:.2} -> {rss_after_guide:.2} MB, VmHWM={hwm_guide:.2} MB (peak delta +{:.2} MB)\n\
         - 15m guide round no-op (selected={noop_selected}, clear_refs={reset_noop}): VmRSS {rss_before_noop:.2} -> {rss_after_noop:.2} MB, VmHWM={hwm_noop:.2} MB (peak delta +{:.2} MB)\n\
         - noisy 22k refresh (clear_refs={reset_noisy}): VmRSS {rss_before_noisy:.2} -> {rss_after_noisy:.2} MB, VmHWM={hwm_noisy:.2} MB (peak delta +{:.2} MB)",
        hwm_one - rss_before_one,
        hwm_two - rss_before_two,
        hwm_guide - rss_before_guide,
        hwm_noop - rss_before_noop,
        hwm_noisy - rss_before_noisy,
    );
}

#[test]
#[ignore = "run by hand in --release to measure VmHWM of a clean 15-minute programme round"]
fn benchmark_fifteen_minute_guide_round_memory() {
    let countries = ["NL", "BE", "DE", "GB", "FR", "ES", "IT", "US", "TR", "PL"];
    let mut official_countries = BTreeMap::new();
    for code in countries {
        let mut known = BTreeMap::new();
        for num in 1..=1100_u32 {
            known.insert(format!("{code}_{num:04}"), format!("Channel {num}"));
        }
        official_countries.insert(
            code.to_owned(),
            CountryGuideConfig {
                known,
                events: Some("https://guide.example/events/{start}".to_owned()),
                hosts: vec!["guide.example".to_owned()],
                ..CountryGuideConfig::default()
            },
        );
    }
    let mock = StreamingAioMock::start(0, false);
    let (_dir, service) = bench_service(
        mock.addr,
        TvGuidesConfig {
            countries: official_countries,
            prefixes: BTreeMap::new(),
        },
    );
    let now = service.refresher.library.store.clock_ms();
    let mut channels = Vec::with_capacity(11_000);
    for idx in 0..11_000_u32 {
        let code = countries[usize::try_from(idx).unwrap() % countries.len()];
        let num = idx / 10 + 1;
        channels.push(Channel {
            id: format!("ch-{idx:016x}"),
            list: code.to_owned(),
            number: Some(num),
            name: format!("Channel {num}"),
            kind: "general".to_owned(),
            official: Some(format!("{code}_{num:04}")),
            is_adult: false,
            about: None,
            starts_at: None,
            ends_at: None,
            logo: Some((
                format!("b10000000000000000000000{idx:08x}"),
                format!("logo-{idx}"),
            )),
            sources: vec![
                format!("b10000000000000000000000{idx:08x}"),
                format!("b20000000000000000000000{idx:08x}"),
            ],
        });
    }
    service
        .refresher
        .library
        .set_test_live_lineup(
            "home",
            StoredLiveLineup {
                rules: LIVE_RULES,
                clock: GuideClock::Utc,
                config_hash: service.refresher.library.tv_guides.config_hash().to_owned(),
                official_hash: service.refresher.library.tv_guides.official_hash(),
                channels,
                aio_programs: HashMap::new(),
                channels_at: now,
                guide_at: now,
            },
        )
        .unwrap();
    let owner = Aio::owner("home");
    service
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_mins(16));
    let reset_ok = reset_vm_hwm();
    let rss_before = vm_rss_mb();
    let _did_work = service.refresher.library.refresh_live_tv(&owner).unwrap();
    let hwm_after = vm_hwm_mb();
    let rss_after = vm_rss_mb();
    eprintln!(
        "MEM clean 15m guide round (no AIO channels, clear_refs={reset_ok}): VmRSS {rss_before:.2} -> {rss_after:.2} MB, VmHWM={hwm_after:.2} MB (peak delta +{:.2} MB)",
        hwm_after - rss_before,
    );
}
