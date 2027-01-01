//! Preparing the next ready version of a film ahead of `/choose` or `/reject`, without touching what is on.

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use axum::{
    Router,
    body::Bytes,
    extract::{Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio::sync::{Notify, oneshot};

use crate::{
    common::{Couch, Device, ProbeMock},
    make_aio_source, probed_paths,
};

fn address(number: u64, name: &str) -> String {
    format!("/api/v1/debrid/playback/tok/{number}/{name}.mkv")
}

fn is_there(name: &str) -> ProbeMock {
    ProbeMock::Redirect(format!("https://cdn.files.example/{name}.mkv"))
}

fn is_on_its_way() -> ProbeMock {
    ProbeMock::Redirect("/static/downloading.mp4".to_owned())
}

fn is_broken() -> ProbeMock {
    ProbeMock::Redirect("/static/error.mp4".to_owned())
}

/// The name of a version, whether the list calls it ready, and its picture.
type Version<'name> = (&'name str, bool, &'name str);

fn source_id(number: u64, at: usize) -> String {
    format!("a{number}{at:028}")
}

fn film(couch: &Couch, number: u64, versions: &[Version<'_>]) -> Vec<String> {
    let mut sources = Vec::new();
    let mut raw_ids = Vec::new();
    for (at, (name, is_ready, picture)) in versions.iter().enumerate() {
        let path = address(number, name);
        let id = source_id(number, at);
        sources.push(make_aio_source(
            &id,
            &format!("https://aio.example{path}"),
            *is_ready,
            picture,
            &format!("{name}.mkv"),
        ));
        raw_ids.push(id);
        let answer = if *is_ready {
            is_there(name)
        } else {
            is_on_its_way()
        };
        answers(couch, number, name, answer);
    }
    couch
        .upstream
        .custom_playback
        .lock()
        .unwrap()
        .insert(number, json!(sources));
    raw_ids
}

fn answers(couch: &Couch, number: u64, name: &str, answer: ProbeMock) {
    couch
        .upstream
        .stream_probe_replies
        .lock()
        .unwrap()
        .insert(address(number, name), answer);
}

fn press(device: &Device<'_>, number: u64) -> Value {
    ask(
        device,
        &format!("/api/play/movie-{number}?profile=home"),
        &json!({ "refresh": true }),
    )
}

fn ask(device: &Device<'_>, path: &str, body: &Value) -> Value {
    let reply = device.send("POST", path, Some(&body.to_string()));
    assert_eq!(reply.status, 200, "{path}: {}", reply.text());
    reply.json()
}

fn step(device: &Device<'_>, answer: &Value, what: &str, body: &Value) -> Value {
    let play_id = answer["id"].as_str().unwrap();
    ask(
        device,
        &format!("/api/play/{play_id}/{what}?profile=home"),
        body,
    )
}

fn plays(answer: &Value) -> String {
    match answer["stream"].as_str() {
        Some(stream) => stream
            .rsplit('/')
            .next()
            .unwrap()
            .trim_end_matches(".mkv")
            .to_owned(),
        None => answer["status"].as_str().unwrap().to_owned(),
    }
}

fn playback_info_count(couch: &Couch) -> usize {
    couch
        .upstream
        .aio_asked()
        .into_iter()
        .filter(|entry| entry.starts_with("POST /Items/") && entry.contains("/PlaybackInfo"))
        .count()
}

fn file_id_in_groups(answer: &Value, index: usize) -> String {
    let all: Vec<String> = answer["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|group| group["files"].as_array().unwrap())
        .map(|file| file["id"].as_str().unwrap().to_owned())
        .collect();
    all[index].clone()
}

fn first_external_sub_url(answer: &Value) -> String {
    answer["subtitles"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|group| group["tracks"].as_array().unwrap())
        .find_map(|track| track["url"].as_str().map(ToOwned::to_owned))
        .expect("expected an external subtitle track")
}

/// Tiny loopback proxy in front of fake AIOStreams so each enriched `MediaSourceId` receives its
/// own distinct `PlaySessionId` (`ps-for-<msid>`), while initial searches get `ps-search`.
struct SessionProxy {
    address: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
    subtitle_queries: Arc<Mutex<Vec<String>>>,
}

impl Drop for SessionProxy {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _sent = stop.send(());
        }
        if let Some(handle) = self.thread.take() {
            let _joined = handle.join();
        }
    }
}

#[derive(Clone)]
struct ProxyState {
    upstream_addr: SocketAddr,
    agent: ureq::Agent,
    subtitle_queries: Arc<Mutex<Vec<String>>>,
}

async fn proxy_handler(State(state): State<ProxyState>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let req_bytes: Bytes = axum::body::to_bytes(body, 2 * 1024 * 1024).await.unwrap();
    let path_and_query = parts
        .uri
        .path_and_query()
        .map_or("/", axum::http::uri::PathAndQuery::as_str)
        .to_owned();
    if path_and_query.contains("/Subtitles/") {
        state
            .subtitle_queries
            .lock()
            .unwrap()
            .push(path_and_query.clone());
    }
    let is_playback_info =
        parts.method == axum::http::Method::POST && parts.uri.path().ends_with("/PlaybackInfo");
    let requested_msid = if is_playback_info {
        serde_json::from_slice::<Value>(&req_bytes)
            .ok()
            .and_then(|val| {
                val.get("MediaSourceId")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            })
    } else {
        None
    };

    let target_url = format!("http://{}{path_and_query}", state.upstream_addr);
    let method_str = parts.method.as_str().to_owned();
    let mut forwarded_headers = Vec::new();
    for (name, value) in &parts.headers {
        if name == header::HOST || name == header::CONTENT_LENGTH {
            continue;
        }
        if let Ok(text) = value.to_str() {
            forwarded_headers.push((name.as_str().to_owned(), text.to_owned()));
        }
    }
    let agent = state.agent.clone();
    let upstream_reply = tokio::task::spawn_blocking(move || {
        let mut builder = ureq::http::Request::builder()
            .method(method_str.as_str())
            .uri(&target_url);
        for (name, value) in &forwarded_headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        let req = builder.body(req_bytes.to_vec()).unwrap();
        let mut reply = agent.run(req).unwrap();
        let status = reply.status().as_u16();
        let headers: Vec<(String, String)> = reply
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                value
                    .to_str()
                    .ok()
                    .map(|text| (name.as_str().to_owned(), text.to_owned()))
            })
            .collect();
        let bytes = reply.body_mut().read_to_vec().unwrap();
        (status, headers, bytes)
    })
    .await
    .unwrap();

    let (status_u16, resp_headers, mut resp_bytes) = upstream_reply;
    if is_playback_info
        && status_u16 == 200
        && let Ok(mut parsed) = serde_json::from_slice::<Value>(&resp_bytes)
    {
        let psid = match requested_msid {
            Some(msid) => format!("ps-for-{msid}"),
            None => "ps-search".to_owned(),
        };
        if let Some(obj) = parsed.as_object_mut() {
            obj.insert("PlaySessionId".to_owned(), Value::String(psid));
        }
        resp_bytes = serde_json::to_vec(&parsed).unwrap();
    }

    let status = StatusCode::from_u16(status_u16).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut response = (status, resp_bytes).into_response();
    for (name, value) in resp_headers {
        let lower = name.to_ascii_lowercase();
        if lower == "content-length" || lower == "transfer-encoding" {
            continue;
        }
        if let (Ok(header_name), Ok(header_val)) = (
            axum::http::HeaderName::from_bytes(name.as_bytes()),
            axum::http::HeaderValue::from_str(&value),
        ) {
            response.headers_mut().insert(header_name, header_val);
        }
    }
    response
}

fn start_session_proxy(upstream_addr: SocketAddr) -> SessionProxy {
    let subtitle_queries = Arc::new(Mutex::new(Vec::new()));
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .max_idle_connections(0)
        .max_idle_connections_per_host(0)
        .build()
        .into();
    let state = ProxyState {
        upstream_addr,
        agent,
        subtitle_queries: Arc::clone(&subtitle_queries),
    };
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (stop_tx, stop_rx) = oneshot::channel();
    let handle = thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            ready_tx.send(addr).unwrap();
            let app = Router::new().fallback(proxy_handler).with_state(state);
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _stopped = stop_rx.await;
                })
                .await
                .unwrap();
        });
    });
    let address = ready_rx.recv().unwrap();
    SessionProxy {
        address,
        stop: Some(stop_tx),
        thread: Some(handle),
        subtitle_queries,
    }
}

#[test]
fn health_can_advertises_next() {
    let couch = Couch::start();
    let home = couch.connect("home");
    home.page("/api/profiles");
    let health = home.page("/api/health");
    let can: Vec<&str> = health["can"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item.as_str().unwrap())
        .collect();
    assert!(can.contains(&"next"), "missing \"next\" in {can:?}");
}

#[test]
fn prepared_file_matches_reject_and_leaves_play_state_unchanged() {
    let couch = Couch::start();
    let home = couch.connect("home");
    let raw_ids = film(
        &couch,
        871,
        &[
            ("best", true, "2160p"),
            ("second", true, "1080p"),
            ("third", true, "720p"),
            ("far", false, "2160p"),
        ],
    );
    // Give `second` extra tracks and size ONLY on enrichment so mutating `ready.sources`
    // would visibly change `GET /api/play/{id}`'s `groups`.
    let mut enriched_second = make_aio_source(
        &raw_ids[1],
        &format!("https://aio.example{}", address(871, "second")),
        true,
        "1080p",
        "second.mkv",
    );
    enriched_second["Size"] = json!(4_200_000_000_u64);
    enriched_second["MediaStreams"] = json!([
        { "Type": "Video", "Index": 0, "Codec": "h264", "Height": 1080 },
        { "Type": "Audio", "Index": 1, "Codec": "aac", "Language": "eng", "Channels": 2, "IsDefault": true },
        { "Type": "Audio", "Index": 2, "Codec": "aac", "Language": "dut", "Channels": 2, "IsDefault": false },
        { "Type": "Subtitle", "Index": 3, "Codec": "subrip", "Language": "nld", "IsExternal": false, "IsTextSubtitleStream": true }
    ]);
    couch
        .upstream
        .custom_enrich
        .lock()
        .unwrap()
        .insert(raw_ids[1].clone(), enriched_second);

    let first = press(&home, 871);
    assert_eq!(plays(&first), "best");
    let play_id = first["id"].as_str().unwrap();
    let before = home.page(&format!("/api/play/{play_id}?profile=home"));

    let prepared = step(&home, &first, "next", &json!({}));
    assert_eq!(prepared["status"], "ready", "{prepared}");
    assert_eq!(plays(&prepared), "second");
    assert_eq!(prepared["chosen_bytes"], 4_200_000_000_u64);
    assert_eq!(prepared["id"], play_id);
    assert!(prepared["audio"].is_array());
    assert!(prepared["subtitles"].is_array());
    assert!(prepared["groups"].is_array());
    assert!(prepared["parts"].is_array());

    // `GET /api/play/{id}` must be identical JSON before and after `next`.
    let after = home.page(&format!("/api/play/{play_id}?profile=home"));
    assert_eq!(before, after, "GET /api/play/{{id}} changed after /next");

    // Nothing was refused in keep.db: a fresh press still picks `best`.
    let fresh = press(&home, 871);
    assert_eq!(plays(&fresh), "best");

    // Actual `/reject` picks the exact same file `/next` prepared.
    let rejected = step(&home, &first, "reject", &json!({}));
    assert_eq!(rejected["chosen"], prepared["chosen"]);
    assert_eq!(rejected["stream"], prepared["stream"]);

    // Explicit `{"file": ...}` prepares the requested version (`third` is in the `hd` group, index 3
    // because `4k` has `best` and `far`, `full_hd` has `second`, `hd` has `third`).
    let third_id = file_id_in_groups(&before, 3);
    let play_explicit = press(&home, 871);
    let prepared_third = step(&home, &play_explicit, "next", &json!({ "file": third_id }));
    assert_eq!(prepared_third["status"], "ready");
    assert_eq!(prepared_third["chosen"], third_id);
    assert_eq!(plays(&prepared_third), "third");

    // `second_try` parity: after `once: true` on `best` (with only 2 ready files), `/next` on
    // `second` prepares `best`, matching `/reject` (`once: false`).
    film(
        &couch,
        872,
        &[
            ("first", true, "1080p"),
            ("second", true, "720p"),
            ("far", false, "2160p"),
        ],
    );
    let two_ready = press(&home, 872);
    assert_eq!(plays(&two_ready), "first");
    let gave_up = step(&home, &two_ready, "reject", &json!({ "once": true }));
    assert_eq!(plays(&gave_up), "second");
    let prepared_retry = step(&home, &gave_up, "next", &json!({}));
    assert_eq!(prepared_retry["status"], "ready");
    assert_eq!(plays(&prepared_retry), "first");
    let rejected_retry = step(&home, &gave_up, "reject", &json!({}));
    assert_eq!(rejected_retry["chosen"], prepared_retry["chosen"]);
}

#[test]
fn reject_and_choose_after_next_send_no_new_playback_info_or_probe_unlike_without_next() {
    let couch = Couch::start();
    let home = couch.connect("home");
    film(
        &couch,
        873,
        &[
            ("best", true, "2160p"),
            ("second", true, "1080p"),
            ("third", true, "720p"),
        ],
    );

    // 1. With `/next`, `/reject` sends 0 new PlaybackInfo and 0 new stream probes.
    let with_next = press(&home, 873);
    assert_eq!(plays(&with_next), "best");
    let prepared = step(&home, &with_next, "next", &json!({}));
    assert_eq!(plays(&prepared), "second");

    let info_before = playback_info_count(&couch);
    let probes_before = probed_paths(&couch).len();
    let switched = step(&home, &with_next, "reject", &json!({}));
    assert_eq!(plays(&switched), "second");
    assert_eq!(switched["chosen"], prepared["chosen"]);
    assert_eq!(
        playback_info_count(&couch),
        info_before,
        "/reject after /next must not call PlaybackInfo again"
    );
    assert_eq!(
        probed_paths(&couch).len(),
        probes_before,
        "/reject after /next must not probe again"
    );

    // 2. With `/next {"file": third}`, `/choose` sends 0 new PlaybackInfo and 0 new probes.
    let with_choose = press(&home, 873);
    let third_id = file_id_in_groups(&with_choose, 2);
    let prepared_third = step(&home, &with_choose, "next", &json!({ "file": third_id }));
    assert_eq!(plays(&prepared_third), "third");
    let info_before = playback_info_count(&couch);
    let probes_before = probed_paths(&couch).len();
    let chosen = step(&home, &with_choose, "choose", &json!({ "file": third_id }));
    assert_eq!(plays(&chosen), "third");
    assert_eq!(playback_info_count(&couch), info_before);
    assert_eq!(probed_paths(&couch).len(), probes_before);

    // 3. Without `/next`, `/reject` DOES send 1 new PlaybackInfo and 1 new stream probe.
    let without_next = press(&home, 873);
    // Clear refusal from step 1 so `best` is first again.
    let best_id = file_id_in_groups(&with_next, 0);
    let back_to_best = step(&home, &without_next, "choose", &json!({ "file": best_id }));
    assert_eq!(plays(&back_to_best), "best");
    let fresh = press(&home, 873);
    assert_eq!(plays(&fresh), "best");

    let info_before = playback_info_count(&couch);
    let probes_before = probed_paths(&couch).len();
    let switched_cold = step(&home, &fresh, "reject", &json!({}));
    assert_eq!(plays(&switched_cold), "second");
    assert_eq!(
        playback_info_count(&couch),
        info_before + 1,
        "/reject without /next must call PlaybackInfo"
    );
    assert_eq!(
        probed_paths(&couch).len(),
        probes_before + 1,
        "/reject without /next must probe the file"
    );
}

#[test]
fn reports_keep_playing_session_and_source_after_next_and_switch_after_reject() {
    let mut proxy_slot: Option<SessionProxy> = None;
    let couch = Couch::start_custom(|config, _, aio_address| {
        let proxy = start_session_proxy(aio_address);
        config.aio_url = format!("http://{}/jellyfin", proxy.address);
        proxy_slot = Some(proxy);
    });
    let _proxy = proxy_slot.expect("proxy started");
    let home = couch.connect("home");
    let raw_ids = film(
        &couch,
        874,
        &[("first", true, "2160p"), ("second", true, "1080p")],
    );

    let started = press(&home, 874);
    assert_eq!(plays(&started), "first");
    let first_file_id = started["chosen"].as_str().unwrap().to_owned();

    // Report while `first` is playing.
    step(
        &home,
        &started,
        "report",
        &json!({ "event": "progress", "position_ms": 60_000, "duration_ms": 6_000_000 }),
    );
    let reports = couch.upstream.aio_reports();
    let first_report = &reports.last().unwrap().2;
    assert_eq!(first_report["MediaSourceId"], raw_ids[0]);
    assert_eq!(
        first_report["PlaySessionId"],
        format!("ps-for-{}", raw_ids[0])
    );

    // Prepare `second` (which enriches with `ps-for-<raw_ids[1]>`).
    let prepared = step(&home, &started, "next", &json!({}));
    assert_eq!(plays(&prepared), "second");

    // Report after `/next` MUST still carry `first`'s PlaySessionId and MediaSourceId.
    step(
        &home,
        &started,
        "report",
        &json!({ "event": "progress", "position_ms": 120_000, "duration_ms": 6_000_000 }),
    );
    let reports = couch.upstream.aio_reports();
    let still_first = &reports.last().unwrap().2;
    assert_eq!(still_first["MediaSourceId"], raw_ids[0]);
    assert_eq!(
        still_first["PlaySessionId"],
        format!("ps-for-{}", raw_ids[0]),
        "reports after /next must keep the playing film's PlaySessionId"
    );

    // Switch via `/reject` (no new PlaybackInfo or probe) -> reports MUST now carry `second`'s id.
    let info_before = playback_info_count(&couch);
    let switched = step(&home, &started, "reject", &json!({}));
    assert_eq!(plays(&switched), "second");
    assert_eq!(playback_info_count(&couch), info_before);

    step(
        &home,
        &started,
        "report",
        &json!({ "event": "progress", "position_ms": 180_000, "duration_ms": 6_000_000 }),
    );
    let reports = couch.upstream.aio_reports();
    let now_second = &reports.last().unwrap().2;
    assert_eq!(now_second["MediaSourceId"], raw_ids[1]);
    assert_eq!(
        now_second["PlaySessionId"],
        format!("ps-for-{}", raw_ids[1]),
        "reports after /reject to prepared file must use the prepared file's PlaySessionId"
    );

    // Switching back to `first` via `/choose` restores `first`'s PlaySessionId.
    let back = step(&home, &started, "choose", &json!({ "file": first_file_id }));
    assert_eq!(plays(&back), "first");
    step(
        &home,
        &started,
        "report",
        &json!({ "event": "progress", "position_ms": 240_000, "duration_ms": 6_000_000 }),
    );
    let reports = couch.upstream.aio_reports();
    let back_first = &reports.last().unwrap().2;
    assert_eq!(back_first["MediaSourceId"], raw_ids[0]);
    assert_eq!(
        back_first["PlaySessionId"],
        format!("ps-for-{}", raw_ids[0])
    );
}

#[test]
fn none_when_only_downloads_remain_and_no_download_begun() {
    let couch = Couch::start();
    let home = couch.connect("home");
    film(
        &couch,
        875,
        &[
            ("ready_only", true, "1080p"),
            ("dl_one", false, "2160p"),
            ("dl_two", false, "1080p"),
        ],
    );

    let started = press(&home, 875);
    assert_eq!(plays(&started), "ready_only");
    let play_id = started["id"].as_str().unwrap();

    let answer = step(&home, &started, "next", &json!({}));
    assert_eq!(answer, json!({ "id": play_id, "status": "none" }));
    let probed = probed_paths(&couch);
    assert!(!probed.contains(&address(875, "dl_one")), "{probed:?}");
    assert!(!probed.contains(&address(875, "dl_two")), "{probed:?}");

    // Even asking explicitly for a download file returns `none` and does not probe/start it.
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_secs(3));
    let dl_id = file_id_in_groups(&started, 0);
    assert_ne!(dl_id, started["chosen"].as_str().unwrap());
    let explicit = step(&home, &started, "next", &json!({ "file": dl_id }));
    assert_eq!(explicit, json!({ "id": play_id, "status": "none" }));
    let probed_after = probed_paths(&couch);
    assert!(
        !probed_after.contains(&address(875, "dl_one")),
        "{probed_after:?}"
    );
    assert!(
        !probed_after.contains(&address(875, "dl_two")),
        "{probed_after:?}"
    );
}

#[test]
fn broken_and_downloading_candidates_are_skipped_up_to_three() {
    let couch = Couch::start();
    let home = couch.connect("home");

    // 1. Broken + boasting downloading skipped -> 3rd candidate is prepared; GET /api/play stays identical.
    film(
        &couch,
        876,
        &[
            ("playing", true, "2160p"),
            ("broken_one", true, "1080p"),
            ("boasting", true, "720p"),
            ("good_next", true, "480p"),
        ],
    );
    answers(&couch, 876, "broken_one", is_broken());
    answers(&couch, 876, "boasting", is_on_its_way());

    let started = press(&home, 876);
    assert_eq!(plays(&started), "playing");
    let play_id = started["id"].as_str().unwrap();
    let before = home.page(&format!("/api/play/{play_id}?profile=home"));

    let prepared = step(&home, &started, "next", &json!({}));
    assert_eq!(prepared["status"], "ready");
    assert_eq!(plays(&prepared), "good_next");

    let after = home.page(&format!("/api/play/{play_id}?profile=home"));
    assert_eq!(before, after);

    // 2. Broken candidate remembered for this play -> subsequent `/reject` skips it without re-probing.
    film(
        &couch,
        877,
        &[
            ("playing", true, "2160p"),
            ("broken_one", true, "1080p"),
            ("good_next", true, "720p"),
        ],
    );
    answers(&couch, 877, "broken_one", is_broken());

    let started_broken = press(&home, 877);
    assert_eq!(plays(&started_broken), "playing");
    let prepared_good = step(&home, &started_broken, "next", &json!({}));
    assert_eq!(plays(&prepared_good), "good_next");

    let probes_before = probed_paths(&couch).len();
    let info_before = playback_info_count(&couch);
    let rejected = step(&home, &started_broken, "reject", &json!({}));
    assert_eq!(plays(&rejected), "good_next");
    assert_eq!(
        probed_paths(&couch).len(),
        probes_before,
        "broken file remembered by /next must not be re-probed on /reject"
    );
    assert_eq!(playback_info_count(&couch), info_before);

    // 3. At most 3 ready candidates tried: 4th ready file is never probed.
    film(
        &couch,
        878,
        &[
            ("playing", true, "2160p"),
            ("bad_one", true, "1080p"),
            ("bad_two", true, "720p"),
            ("bad_three", true, "576p"),
            ("fourth_good", true, "480p"),
        ],
    );
    answers(&couch, 878, "bad_one", is_broken());
    answers(&couch, 878, "bad_two", is_on_its_way());
    answers(&couch, 878, "bad_three", is_broken());

    let capped = press(&home, 878);
    assert_eq!(plays(&capped), "playing");
    let capped_id = capped["id"].as_str().unwrap();
    let none = step(&home, &capped, "next", &json!({}));
    assert_eq!(none, json!({ "id": capped_id, "status": "none" }));
    let probed = probed_paths(&couch);
    assert!(
        !probed.contains(&address(878, "fourth_good")),
        "/next must try at most 3 candidates: {probed:?}"
    );
}

#[test]
fn subtitles_of_both_playing_and_prepared_versions_work_immediately() {
    let mut proxy_slot: Option<SessionProxy> = None;
    let couch = Couch::start_custom(|config, _, aio_address| {
        let proxy = start_session_proxy(aio_address);
        config.aio_url = format!("http://{}/jellyfin", proxy.address);
        proxy_slot = Some(proxy);
    });
    let proxy = proxy_slot.expect("proxy started");
    let home = couch.connect("home");

    let item_hex = format!("a11201{:012x}ffffffff000000", 879_u64);
    let msid_one = source_id(879, 0);
    let msid_two = source_id(879, 1);

    let mut source_one = make_aio_source(
        &msid_one,
        &format!("https://aio.example{}", address(879, "first")),
        true,
        "2160p",
        "first.mkv",
    );
    source_one["MediaStreams"] = json!([
        { "Type": "Video", "Index": 0, "Codec": "h264", "Height": 2160 },
        { "Type": "Audio", "Index": 1, "Codec": "aac", "Language": "eng", "Channels": 2, "IsDefault": true },
        {
            "Type": "Subtitle", "Index": 2, "Language": "eng", "IsExternal": true,
            "DeliveryUrl": format!("/Videos/{item_hex}/{msid_one}/Subtitles/2101/0/Stream.vtt?ApiKey=tok")
        }
    ]);

    let source_two = make_aio_source(
        &msid_two,
        &format!("https://aio.example{}", address(879, "second")),
        true,
        "1080p",
        "second.mkv",
    );
    let mut enriched_two = source_two.clone();
    enriched_two["MediaStreams"] = json!([
        { "Type": "Video", "Index": 0, "Codec": "h264", "Height": 1080 },
        { "Type": "Audio", "Index": 1, "Codec": "aac", "Language": "eng", "Channels": 2, "IsDefault": true },
        {
            "Type": "Subtitle", "Index": 3, "Language": "eng", "IsExternal": true, "Title": "addon english",
            "DeliveryUrl": format!("/Videos/{item_hex}/{msid_two}/Subtitles/2102/0/Stream.vtt?ApiKey=tok")
        }
    ]);

    couch
        .upstream
        .custom_playback
        .lock()
        .unwrap()
        .insert(879, json!([source_one, source_two]));
    couch
        .upstream
        .custom_enrich
        .lock()
        .unwrap()
        .insert(msid_two.clone(), enriched_two);
    answers(&couch, 879, "first", is_there("first"));
    answers(&couch, 879, "second", is_there("second"));

    let mut subs = couch.upstream.custom_subtitles.lock().unwrap();
    subs.insert(
        "2101".to_owned(),
        "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\nFirst version line\n".to_owned(),
    );
    subs.insert(
        "2102".to_owned(),
        "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\nSecond version line\n".to_owned(),
    );
    drop(subs);

    let started = press(&home, 879);
    assert_eq!(plays(&started), "first");
    let sub_url_one = first_external_sub_url(&started);

    let prepared = step(&home, &started, "next", &json!({}));
    assert_eq!(plays(&prepared), "second");
    let sub_url_two = first_external_sub_url(&prepared);
    assert_ne!(sub_url_one, sub_url_two);

    // Fetch BOTH immediately, while `first` is still playing!
    let reply_one = home.get(&sub_url_one);
    assert_eq!(reply_one.status, 200, "{}", reply_one.text());
    assert!(reply_one.text().contains("First version line"));

    let reply_two = home.get(&sub_url_two);
    assert_eq!(reply_two.status, 200, "{}", reply_two.text());
    assert!(reply_two.text().contains("Second version line"));

    let queries = proxy.subtitle_queries.lock().unwrap().clone();
    assert!(
        queries.iter().any(|query| query.contains(&msid_one)
            && query.contains(&format!("PlaySessionId=ps-for-{msid_one}"))),
        "first subtitle did not use first PlaySessionId: {queries:?}"
    );
    assert!(
        queries.iter().any(|query| query.contains(&msid_two)
            && query.contains(&format!("PlaySessionId=ps-for-{msid_two}"))),
        "second subtitle did not use second PlaySessionId: {queries:?}"
    );
}

#[test]
fn errors_400_404_429_and_separate_rate_limit() {
    let couch = Couch::start();
    let home = couch.connect("home");
    film(
        &couch,
        880,
        &[
            ("best", true, "2160p"),
            ("second", true, "1080p"),
            ("third", true, "720p"),
        ],
    );
    film(&couch, 881, &[("other_film", true, "1080p")]);

    // 404 unknown_play (unknown 32-hex, malformed id, and another profile's play).
    for unknown_id in ["deadbeefdeadbeefdeadbeefdeadbeef", "not-a-valid-id!"] {
        let reply = home.send(
            "POST",
            &format!("/api/play/{unknown_id}/next?profile=home"),
            Some("{}"),
        );
        assert_eq!(reply.status, 404, "{}", reply.text());
        assert_eq!(reply.json()["error"], "unknown_play");
    }

    let started = press(&home, 880);
    let play_id = started["id"].as_str().unwrap().to_owned();
    let other_profile = home.send(
        "POST",
        &format!("/api/play/{play_id}/next?profile=home-kids"),
        Some("{}"),
    );
    assert_eq!(other_profile.status, 404, "{}", other_profile.text());
    assert_eq!(other_profile.json()["error"], "unknown_play");

    // 400: file belonging to another play, malformed file id, unknown body field.
    let other_play = press(&home, 881);
    let foreign_file = other_play["chosen"].as_str().unwrap();
    for bad_body in [
        json!({ "file": foreign_file }),
        json!({ "file": "bad-id!" }),
        json!({ "extra": true }),
    ] {
        let reply = home.send(
            "POST",
            &format!("/api/play/{play_id}/next?profile=home"),
            Some(&bad_body.to_string()),
        );
        assert_eq!(reply.status, 400, "{bad_body}: {}", reply.text());
        assert_eq!(reply.json()["error"], "bad_request");
    }

    // 400: early play (even after search completes).
    let early = ask(
        &home,
        "/api/play/movie-881?profile=home",
        &json!({ "early": true }),
    );
    let early_id = early["id"].as_str().unwrap();
    let early_reply = home.send(
        "POST",
        &format!("/api/play/{early_id}/next?profile=home"),
        Some("{}"),
    );
    assert_eq!(early_reply.status, 400, "{}", early_reply.text());
    assert_eq!(early_reply.json()["error"], "bad_request");

    // 400: searching play (gated upstream).
    let gate = Arc::new(Notify::new());
    couch
        .upstream
        .playback_gates
        .lock()
        .unwrap()
        .push_back(Arc::clone(&gate));
    let searching_reply = home.send(
        "POST",
        "/api/play/movie-882?profile=home",
        Some(&json!({ "refresh": true }).to_string()),
    );
    assert_eq!(searching_reply.status, 202, "{}", searching_reply.text());
    let searching_id = searching_reply.json()["id"].as_str().unwrap().to_owned();
    let on_searching = home.send(
        "POST",
        &format!("/api/play/{searching_id}/next?profile=home"),
        Some("{}"),
    );
    assert_eq!(on_searching.status, 400, "{}", on_searching.text());
    assert_eq!(on_searching.json()["error"], "bad_request");
    gate.notify_waiters();

    // 400: cancelled play.
    let to_cancel = press(&home, 881);
    let cancel_id = to_cancel["id"].as_str().unwrap();
    let deleted = home.send(
        "DELETE",
        &format!("/api/play/{cancel_id}?profile=home"),
        None,
    );
    assert_eq!(deleted.status, 200);
    let on_cancelled = home.send(
        "POST",
        &format!("/api/play/{cancel_id}/next?profile=home"),
        Some("{}"),
    );
    assert_eq!(on_cancelled.status, 400, "{}", on_cancelled.text());
    assert_eq!(on_cancelled.json()["error"], "bad_request");

    // 429: asked more often than once in 2 seconds -> 429 with Retry-After; allowed after 2 s.
    let ok_first = home.send(
        "POST",
        &format!("/api/play/{play_id}/next?profile=home"),
        Some("{}"),
    );
    assert_eq!(ok_first.status, 200, "{}", ok_first.text());
    let too_soon = home.send(
        "POST",
        &format!("/api/play/{play_id}/next?profile=home"),
        Some("{}"),
    );
    assert_eq!(too_soon.status, 429, "{}", too_soon.text());
    assert_eq!(too_soon.json()["error"], "too_many_requests");
    let retry_after: u64 = too_soon
        .headers
        .get("retry-after")
        .expect("429 must carry Retry-After")
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(retry_after >= 1, "Retry-After={retry_after}");

    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_secs(3));
    let ok_again = home.send(
        "POST",
        &format!("/api/play/{play_id}/next?profile=home"),
        Some("{}"),
    );
    assert_eq!(ok_again.status, 200, "{}", ok_again.text());

    // 429: concurrent call while an earlier `/next` is still busy.
    film(
        &couch,
        883,
        &[("playing", true, "2160p"), ("slow_next", true, "1080p")],
    );
    answers(
        &couch,
        883,
        "slow_next",
        ProbeMock::SlowMs(400, "https://cdn.files.example/slow_next.mkv".to_owned()),
    );
    let slow_play = press(&home, 883);
    let slow_id = slow_play["id"].as_str().unwrap().to_owned();
    let header_copy = home.header.clone();
    let busy_check = thread::scope(|scope| {
        let first_req = scope.spawn(|| {
            let dev = couch.device(&header_copy);
            dev.send(
                "POST",
                &format!("/api/play/{slow_id}/next?profile=home"),
                Some("{}"),
            )
        });
        thread::sleep(Duration::from_millis(80));
        let concurrent = home.send(
            "POST",
            &format!("/api/play/{slow_id}/next?profile=home"),
            Some("{}"),
        );
        let first_reply = first_req.join().unwrap();
        (first_reply, concurrent)
    });
    assert_eq!(busy_check.0.status, 200, "{}", busy_check.0.text());
    assert_eq!(busy_check.1.status, 429, "{}", busy_check.1.text());
    assert_eq!(busy_check.1.json()["error"], "too_many_requests");
    assert!(busy_check.1.headers.get("retry-after").is_some());

    // Own limit separate from `choose_by_household`: exhausting `choose_by_household` does not
    // block `/next`, and calling `/next` never steals budget from `/choose`.
    let couch_limit = Couch::start();
    let limit_home = couch_limit.connect("home");
    film(
        &couch_limit,
        884,
        &[("one", true, "2160p"), ("two", true, "1080p")],
    );
    let limit_play = press(&limit_home, 884);
    let limit_id = limit_play["id"].as_str().unwrap().to_owned();
    let one_id = file_id_in_groups(&limit_play, 0);
    let two_id = file_id_in_groups(&limit_play, 1);

    // Prepare `two` first, plus 9 more `/next` calls (10 total): none of these may consume
    // `choose_by_household` (60/min), so all 60 `/choose` calls right after must succeed.
    for _ in 0..10 {
        let prepared = limit_home.send(
            "POST",
            &format!("/api/play/{limit_id}/next?profile=home"),
            Some("{}"),
        );
        assert_eq!(prepared.status, 200, "{}", prepared.text());
        couch_limit
            .refresher
            .library
            .store
            .advance_test_clock(Duration::from_secs(3));
    }

    // All 60 `choose_by_household` tokens must still be intact for `/choose`.
    for idx in 0..60 {
        let target = if idx % 2 == 0 { &two_id } else { &one_id };
        let reply = limit_home.send(
            "POST",
            &format!("/api/play/{limit_id}/choose?profile=home"),
            Some(&json!({ "file": target }).to_string()),
        );
        assert_eq!(
            reply.status,
            200,
            "choose #{idx} refused despite /next having its own limit: {}",
            reply.text()
        );
    }
    // Exhaust `choose_by_household` completely (`429`), then confirm `/next` STILL returns 200.
    let mut hit_choose_429 = false;
    for _ in 0..5 {
        let reply = limit_home.send(
            "POST",
            &format!("/api/play/{limit_id}/choose?profile=home"),
            Some(&json!({ "file": one_id }).to_string()),
        );
        if reply.status == 429 {
            hit_choose_429 = true;
            break;
        }
    }
    assert!(hit_choose_429, "expected choose_by_household to hit 429");

    let next_still_ok = limit_home.send(
        "POST",
        &format!("/api/play/{limit_id}/next?profile=home"),
        Some("{}"),
    );
    assert_eq!(next_still_ok.status, 200, "{}", next_still_ok.text());
}

#[test]
fn ten_minute_mark_expiry_and_check_invalidation() {
    let couch = Couch::start();
    let home = couch.connect("home");
    film(
        &couch,
        885,
        &[
            ("first", true, "2160p"),
            ("second", true, "1080p"),
            ("third", true, "720p"),
        ],
    );

    // 1. Within 10 minutes (at 9 min): `/reject` reuses the mark (0 probes, 0 PlaybackInfo).
    let within = press(&home, 885);
    assert_eq!(plays(&within), "first");
    let prepared = step(&home, &within, "next", &json!({}));
    assert_eq!(plays(&prepared), "second");

    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_mins(9));
    let probes_before = probed_paths(&couch).len();
    let info_before = playback_info_count(&couch);
    let rejected = step(&home, &within, "reject", &json!({}));
    assert_eq!(plays(&rejected), "second");
    assert_eq!(probed_paths(&couch).len(), probes_before);
    assert_eq!(playback_info_count(&couch), info_before);

    // 2. Past 10 minutes (10 min + 1 s): `/reject` MUST check again.
    let first_id = file_id_in_groups(&within, 0);
    step(&home, &within, "choose", &json!({ "file": first_id }));
    let expired = press(&home, 885);
    assert_eq!(plays(&expired), "first");
    let prepared = step(&home, &expired, "next", &json!({}));
    assert_eq!(plays(&prepared), "second");

    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_secs(601));
    let probes_before = probed_paths(&couch).len();
    let rejected_after_ttl = step(&home, &expired, "reject", &json!({}));
    assert_eq!(plays(&rejected_after_ttl), "second");
    assert_eq!(
        probed_paths(&couch).len(),
        probes_before + 1,
        "after 10 minutes, /reject must probe the file again"
    );

    // 3. `/check` always probes for real, and clears the mark when it finds something else.
    step(&home, &expired, "choose", &json!({ "file": first_id }));
    let for_check = press(&home, 885);
    assert_eq!(plays(&for_check), "first");
    let prepared = step(&home, &for_check, "next", &json!({}));
    assert_eq!(plays(&prepared), "second");
    let second_id = prepared["chosen"].as_str().unwrap().to_owned();

    // Switch to `second` within 10 minutes (0 probes).
    let probes_before = probed_paths(&couch).len();
    let on_second = step(&home, &for_check, "reject", &json!({}));
    assert_eq!(plays(&on_second), "second");
    assert_eq!(probed_paths(&couch).len(), probes_before);

    // Now `second` turns into Downloading upstream. `/check` MUST probe it for real and switch away.
    answers(&couch, 885, "second", is_on_its_way());
    let probes_before = probed_paths(&couch).len();
    let checked = step(&home, &for_check, "check", &json!({}));
    assert_eq!(plays(&checked), "third");
    assert!(
        probed_paths(&couch)[probes_before..].contains(&address(885, "second")),
        "/check must probe the current file for real"
    );

    // Restore `second` upstream: because `/check` found Downloading, `second` lost its `/next` mark,
    // so `/choose {"file": second}` within the same 10 minutes MUST probe it again!
    answers(&couch, 885, "second", is_there("second"));
    let probes_before = probed_paths(&couch).len();
    let back_to_second = step(&home, &for_check, "choose", &json!({ "file": second_id }));
    assert_eq!(plays(&back_to_second), "second");
    assert!(
        probed_paths(&couch)[probes_before..].contains(&address(885, "second")),
        "file whose /check found something else must lose its /next mark"
    );
}

#[test]
fn concurrent_choose_and_cancel_while_next_is_in_flight_store_nothing_wrong() {
    let couch = Couch::start();
    let home = couch.connect("home");
    film(
        &couch,
        886,
        &[
            ("first", true, "2160p"),
            ("slow_second", true, "1080p"),
            ("third", true, "720p"),
        ],
    );
    answers(
        &couch,
        886,
        "slow_second",
        ProbeMock::SlowMs(400, "https://cdn.files.example/slow_second.mkv".to_owned()),
    );

    // 1. Concurrent GET and `/choose` run immediately without waiting for `/next`'s network work,
    //    and `/next` stores nothing wrong once it returns.
    let started = press(&home, 886);
    assert_eq!(plays(&started), "first");
    let play_id = started["id"].as_str().unwrap().to_owned();
    let second_id = file_id_in_groups(&started, 1);
    let third_id = file_id_in_groups(&started, 2);
    let header_copy = home.header.clone();

    let (next_reply, get_elapsed, choose_reply) = thread::scope(|scope| {
        let next_handle = scope.spawn(|| {
            let dev = couch.device(&header_copy);
            dev.send(
                "POST",
                &format!("/api/play/{play_id}/next?profile=home"),
                Some("{}"),
            )
        });
        thread::sleep(Duration::from_millis(70));
        let get_started = Instant::now();
        let state = home.page(&format!("/api/play/{play_id}?profile=home"));
        let get_elapsed = get_started.elapsed();
        assert_eq!(plays(&state), "first");
        let chosen = step(&home, &started, "choose", &json!({ "file": third_id }));
        let next_reply = next_handle.join().unwrap();
        (next_reply, get_elapsed, chosen)
    });

    assert!(
        get_elapsed < Duration::from_millis(250),
        "GET /api/play blocked on /next network work: {get_elapsed:?}"
    );
    assert_eq!(plays(&choose_reply), "third");
    assert_eq!(next_reply.status, 200, "{}", next_reply.text());
    assert_eq!(
        next_reply.json(),
        json!({ "id": play_id, "status": "none" })
    );
    let current = home.page(&format!("/api/play/{play_id}?profile=home"));
    assert_eq!(plays(&current), "third");

    // Because `/next` stored nothing after `/choose` changed the play, choosing `slow_second`
    // probes it for real instead of trusting the discarded `/next`.
    answers(&couch, 886, "slow_second", is_there("slow_second"));
    let probes_before = probed_paths(&couch).len();
    let on_second = step(&home, &started, "choose", &json!({ "file": second_id }));
    assert_eq!(plays(&on_second), "slow_second");
    assert!(probed_paths(&couch)[probes_before..].contains(&address(886, "slow_second")));

    // 2. Concurrent DELETE cancels immediately; in-flight `/next` answers 400 and stores nothing.
    answers(
        &couch,
        886,
        "slow_second",
        ProbeMock::SlowMs(400, "https://cdn.files.example/slow_second.mkv".to_owned()),
    );
    let to_cancel = press(&home, 886);
    let cancel_id = to_cancel["id"].as_str().unwrap().to_owned();
    let cancel_header = home.header.clone();
    let next_after_cancel = thread::scope(|scope| {
        let next_handle = scope.spawn(|| {
            let dev = couch.device(&cancel_header);
            dev.send(
                "POST",
                &format!("/api/play/{cancel_id}/next?profile=home"),
                Some("{}"),
            )
        });
        thread::sleep(Duration::from_millis(70));
        let deleted = home.send(
            "DELETE",
            &format!("/api/play/{cancel_id}?profile=home"),
            None,
        );
        assert_eq!(deleted.status, 200);
        next_handle.join().unwrap()
    });
    assert_eq!(
        next_after_cancel.status,
        400,
        "{}",
        next_after_cancel.text()
    );
    assert_eq!(next_after_cancel.json()["error"], "bad_request");
}
