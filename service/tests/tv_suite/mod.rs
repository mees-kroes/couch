//! Live TV v33 integration & index tests: official guides, windowed lists, in-memory index,
//! held channel numbers, live pictures, and `COUCH_STREAM_HOSTS` lock.

use std::{
    collections::{BTreeMap, HashMap},
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicUsize, Ordering},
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
    aio::Aio,
    config::{GuideClock, parse_public_hosts, parse_stream_hosts},
    fetch::TestMediaRoutes,
    lineup::{Channel, KINDS as LINEUP_KINDS, REST},
    live::{LIVE_RULES, Programme},
    live_index::{
        AIO_GUIDE_CHANNELS_MAX, FoundChannel, HouseholdLiveIndex, LiveWindow, StoredLiveLineup,
    },
    tv_guides::{
        CountryGuideConfig, OfficialEventsSnapshot, TV_GUIDES_FILE_BYTES_MAX, TvGuidesConfig,
        active_event_blocks, format_block_start, load_tv_guides_file, parse_tv_guides,
    },
};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::common::Couch;

mod joined;
mod lines;
mod lists;
mod logos;
mod one_tv;
mod steady;

#[derive(Clone)]
struct MockEventBlock {
    etag: String,
    body: Vec<u8>,
}

type AskedEvent = (String, Option<String>);

struct TvMockState {
    channels_status: AtomicU16,
    channels_etag: Mutex<String>,
    channels_body: Mutex<Vec<u8>>,
    channels_hits: AtomicU64,
    /// Every question for the official list waits until this is false again.
    is_list_held: AtomicBool,
    channels_inm: Mutex<Vec<Option<String>>>,

    events_status: AtomicU16,
    events_by_stamp: Mutex<HashMap<String, MockEventBlock>>,
    events_hits: AtomicU64,
    events_asked: Mutex<Vec<AskedEvent>>,

    pic_hits: AtomicU64,
    pic_delay_ms: AtomicU64,
    pic_in_flight: AtomicUsize,
    pic_peak_in_flight: AtomicUsize,
    pic_by_path: Mutex<HashMap<String, MockPicReply>>,
    pic_asked: Mutex<Vec<String>>,
}

#[derive(Clone)]
enum MockPicReply {
    Jpeg(Vec<u8>),
    Png(Vec<u8>),
    Html(Vec<u8>),
    NotFound,
    Redirect(String),
    Hang(Duration),
    ServerError,
}

impl Default for TvMockState {
    fn default() -> Self {
        Self {
            channels_status: AtomicU16::new(200),
            channels_etag: Mutex::new("\"ch-v1\"".to_owned()),
            channels_body: Mutex::new(b"[]".to_vec()),
            channels_hits: AtomicU64::new(0),
            is_list_held: AtomicBool::new(false),
            channels_inm: Mutex::new(Vec::new()),
            events_status: AtomicU16::new(200),
            events_by_stamp: Mutex::new(HashMap::new()),
            events_hits: AtomicU64::new(0),
            events_asked: Mutex::new(Vec::new()),
            pic_hits: AtomicU64::new(0),
            pic_delay_ms: AtomicU64::new(0),
            pic_in_flight: AtomicUsize::new(0),
            pic_peak_in_flight: AtomicUsize::new(0),
            pic_by_path: Mutex::new(HashMap::new()),
            pic_asked: Mutex::new(Vec::new()),
        }
    }
}

struct MockTvServer {
    addr: SocketAddr,
    state: Arc<TvMockState>,
    stop: Option<oneshot::Sender<()>>,
    join: Option<thread::JoinHandle<()>>,
}

impl Drop for MockTvServer {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _sent = stop.send(());
        }
        if let Some(join) = self.join.take() {
            drop(join.join());
        }
    }
}

struct ActiveGuard<'a>(&'a AtomicUsize);

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl MockTvServer {
    fn start() -> Self {
        let state = Arc::new(TvMockState::default());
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
                let app = Router::new().fallback(mock_tv_handler).with_state(shared);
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

async fn mock_tv_handler(State(state): State<Arc<TvMockState>>, request: Request) -> Response {
    let uri = request.uri().clone();
    let path = uri.path().to_owned();
    let path_and_query = uri
        .path_and_query()
        .map_or_else(|| path.clone(), ToString::to_string);
    let inm = request
        .headers()
        .get(header::IF_NONE_MATCH)
        .and_then(|val| val.to_str().ok())
        .map(ToOwned::to_owned);

    if path == "/v2/channels" {
        state.channels_hits.fetch_add(1, Ordering::SeqCst);
        state.channels_inm.lock().unwrap().push(inm.clone());
        while state.is_list_held.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let status = state.channels_status.load(Ordering::SeqCst);
        if status != 200 {
            return StatusCode::from_u16(status)
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
                .into_response();
        }
        let etag = state.channels_etag.lock().unwrap().clone();
        if inm.as_deref() == Some(etag.as_str()) {
            return (StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response();
        }
        let body = state.channels_body.lock().unwrap().clone();
        return (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/json".to_owned()),
                (header::ETAG, etag),
            ],
            body,
        )
            .into_response();
    }

    if let Some(stamp) = path.strip_prefix("/events/") {
        state.events_hits.fetch_add(1, Ordering::SeqCst);
        state
            .events_asked
            .lock()
            .unwrap()
            .push((stamp.to_owned(), inm.clone()));
        let status = state.events_status.load(Ordering::SeqCst);
        if status != 200 {
            return StatusCode::from_u16(status)
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
                .into_response();
        }
        let entry = state.events_by_stamp.lock().unwrap().get(stamp).cloned();
        let Some(MockEventBlock { etag, body }) = entry else {
            return StatusCode::NOT_FOUND.into_response();
        };
        if inm.as_deref() == Some(etag.as_str()) {
            return (StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response();
        }
        return (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/json".to_owned()),
                (header::ETAG, etag),
            ],
            body,
        )
            .into_response();
    }

    if path.starts_with("/pic/") {
        state.pic_hits.fetch_add(1, Ordering::SeqCst);
        let active = state.pic_in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        state.pic_peak_in_flight.fetch_max(active, Ordering::SeqCst);
        let _active_guard = ActiveGuard(&state.pic_in_flight);
        state.pic_asked.lock().unwrap().push(path_and_query.clone());
        let delay = state.pic_delay_ms.load(Ordering::SeqCst);
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        let reply = {
            let pics = state.pic_by_path.lock().unwrap();
            pics.get(&path_and_query)
                .or_else(|| pics.get(&path))
                .cloned()
        };
        return match reply {
            Some(MockPicReply::Jpeg(bytes)) => (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "image/jpeg")],
                bytes,
            )
                .into_response(),
            Some(MockPicReply::Png(bytes)) => {
                (StatusCode::OK, [(header::CONTENT_TYPE, "image/png")], bytes).into_response()
            }
            Some(MockPicReply::Html(bytes)) => {
                (StatusCode::OK, [(header::CONTENT_TYPE, "text/html")], bytes).into_response()
            }
            Some(MockPicReply::Redirect(target)) => {
                (StatusCode::FOUND, [(header::LOCATION, target)]).into_response()
            }
            Some(MockPicReply::Hang(dur)) => {
                tokio::time::sleep(dur).await;
                StatusCode::GATEWAY_TIMEOUT.into_response()
            }
            Some(MockPicReply::ServerError) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            Some(MockPicReply::NotFound) | None => StatusCode::NOT_FOUND.into_response(),
        };
    }

    StatusCode::NOT_FOUND.into_response()
}

fn tiny_jpeg(tag: u8) -> Vec<u8> {
    vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, tag, 0xFF, 0xD9]
}

fn make_channel(
    id: &str,
    list: &str,
    number: Option<u32>,
    name: &str,
    kind: &str,
    official: Option<&str>,
    is_adult: bool,
) -> Channel {
    Channel {
        id: id.to_owned(),
        list: list.to_owned(),
        number,
        name: name.to_owned(),
        kind: kind.to_owned(),
        official: official.map(ToOwned::to_owned),
        is_adult,
        about: None,
        starts_at: None,
        ends_at: None,
        logo: None,
        sources: vec![format!("a100000000000000{}", id.trim_start_matches("ch-"))],
    }
}

fn attach_mock_routes(couch: &Couch, server_addr: SocketAddr) {
    let routes = TestMediaRoutes {
        mock_cdn: Some(("media.example".to_owned(), server_addr)),
        mock_hosts: vec![
            ("guide-a.example".to_owned(), server_addr),
            ("guide-b.example".to_owned(), server_addr),
            ("pic.example".to_owned(), server_addr),
        ],
        simulated_dns: vec![("loopback-name.example".to_owned(), server_addr)],
    };
    couch.refresher.library.set_test_tv_routes(routes.clone());
    couch.refresher.images.set_test_live_picture_routes(routes);
}

#[test]
fn tv_lists_windows_at_number_radio_mine_unknown_search_and_all_400s() {
    let couch = Couch::start();
    let home = couch.connect("home");

    // `/api/health` advertises `"lists"`.
    home.page("/api/profiles");
    let health = home.page("/api/health");
    let can: Vec<&str> = health["can"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item.as_str().unwrap())
        .collect();
    assert!(can.contains(&"lists"), "can missing 'lists': {can:?}");

    let now = couch.refresher.library.store.clock_ms();
    let mut channels = Vec::new();
    // 25 NL general/sport/movies channels (numbers 1..=25)
    for num in 1..=25_u32 {
        let kind = match num {
            1..=15 => "general",
            16..=20 => "sport",
            _ => "movies",
        };
        channels.push(make_channel(
            &format!("ch-{num:016x}"),
            "NL",
            Some(num),
            &format!("Dutch Channel {num}"),
            kind,
            None,
            false,
        ));
    }
    // NL radio channel (number 801)
    channels.push(make_channel(
        "ch-0000000000000801",
        "NL",
        Some(801),
        "Radio Een",
        "radio",
        None,
        false,
    ));
    // NL nonstop channel (number 900)
    channels.push(make_channel(
        "ch-0000000000000900",
        "NL",
        Some(900),
        "Nonstop Comedy",
        "nonstop",
        None,
        false,
    ));
    // NL event with `about` and `starts_at`, number=None
    let mut nl_event = make_channel(
        "ch-0000000000000950",
        "NL",
        None,
        "Rotterdam vs Utrecht",
        "events",
        None,
        false,
    );
    nl_event.about = Some("Harbour Cup Round 18".to_owned());
    nl_event.starts_at = Some(now + 3_600_000);
    channels.push(nl_event);

    // BE channels (3) + DE channels (5) + ZZ channels (2) to verify list ordering:
    // NL (own country) -> DE (5) -> BE (3) -> ZZ (last).
    for num in 1..=3_u32 {
        channels.push(make_channel(
            &format!("ch-be00000000000{num:03x}"),
            "BE",
            Some(num),
            &format!("Shared Match {num}"),
            "general",
            None,
            false,
        ));
    }
    for num in 1..=5_u32 {
        channels.push(make_channel(
            &format!("ch-de00000000000{num:03x}"),
            "DE",
            Some(num),
            &format!("German Channel {num}"),
            "news",
            None,
            false,
        ));
    }
    // Add an NL channel with the same prefix "Shared Match" to test own-country tie-breaking in `q=`.
    channels.push(make_channel(
        "ch-0000000000000099",
        "NL",
        Some(99),
        "Shared Match NL",
        "sport",
        None,
        false,
    ));
    for num in 1..=2_u32 {
        channels.push(make_channel(
            &format!("ch-ff00000000000{num:03x}"),
            REST,
            Some(num),
            &format!("World Feed {num}"),
            "other",
            None,
            false,
        ));
    }

    let mut aio_programs = HashMap::new();
    aio_programs.insert(
        "ch-0000000000000001".to_owned(),
        vec![
            Programme {
                name: "Morning News".to_owned(),
                episode: Some("Daybreak".to_owned()),
                synopsis: None,
                start_ms: now - 600_000,
                end_ms: now + 600_000,
            },
            Programme {
                name: "Midday Talk".to_owned(),
                episode: None,
                synopsis: None,
                start_ms: now + 600_000,
                end_ms: now + 1_800_000,
            },
        ],
    );
    // Attach a programme to the event channel too to verify events NEVER emit `now`/`next`.
    aio_programs.insert(
        "ch-0000000000000950".to_owned(),
        vec![Programme {
            name: "Should Not Appear".to_owned(),
            episode: None,
            synopsis: None,
            start_ms: now - 600_000,
            end_ms: now + 600_000,
        }],
    );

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
                channels: channels.clone(),
                aio_programs: aio_programs.clone(),
                channels_at: now,
                guide_at: now,
            },
        )
        .unwrap();

    // Unknown list `XX` and empty `mine` both fall back to own country `NL`.
    for query in [
        "/api/live?profile=home&list=XX",
        "/api/live?profile=home&list=mine",
    ] {
        let page = home.page(query);
        assert_eq!(page["list"], "NL", "{query}");
        assert_eq!(page["kind"], "all", "{query}");
        // Lists order: NL (29 total), DE (5), BE (3), ZZ (2) — no `mine` while empty.
        let clock = page["clock"].as_i64().unwrap();
        assert!((clock - crate::common::now_ms()).abs() < 60_000, "{clock}");
        let list_order: Vec<(&str, u64)> = page["lists"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                (
                    entry["list"].as_str().unwrap(),
                    entry["channels"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            list_order,
            [("NL", 29), ("DE", 5), ("BE", 3), ("ZZ", 2)],
            "{query}"
        );
        // `all` excludes radio (1), nonstop (1), events (1) -> 26 channels.
        assert_eq!(page["total"], 26);
        let kind_order: Vec<(&str, u64)> = page["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                (
                    entry["kind"].as_str().unwrap(),
                    entry["channels"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            kind_order,
            [
                ("all", 26),
                ("general", 15),
                ("sport", 6),
                ("movies", 5),
                ("radio", 1),
                ("events", 1),
                ("nonstop", 1),
            ]
        );
    }

    // Windows at both ends: start, middle, tail, beyond end.
    let head = home.page("/api/live?profile=home&list=NL&from=0&count=10");
    assert_eq!(head["from"], 0);
    assert_eq!(head["channels"].as_array().unwrap().len(), 10);
    assert!(head["found"].is_null());
    assert_eq!(head["channels"][0]["now"]["name"], "Morning News");
    assert_eq!(head["channels"][0]["now"]["episode"], "Daybreak");
    assert_eq!(head["channels"][0]["next"]["name"], "Midday Talk");
    assert!(head["channels"][0]["next"]["episode"].is_null());

    let tail = home.page("/api/live?profile=home&list=NL&from=22&count=10");
    assert_eq!(tail["from"], 22);
    assert_eq!(tail["channels"].as_array().unwrap().len(), 4);

    let past_end = home.page("/api/live?profile=home&list=NL&from=100&count=10");
    assert_eq!(past_end["channels"].as_array().unwrap().len(), 0);

    // `at=` near start clamps `from` to 0; near end clamps `from` to `total - count`; middle centers.
    let at_start = home.page("/api/live?profile=home&list=NL&at=ch-0000000000000002&count=10");
    assert_eq!(at_start["from"], 0);
    assert_eq!(
        at_start["found"],
        json!({ "id": "ch-0000000000000002", "index": 1 })
    );
    assert_eq!(at_start["channels"].as_array().unwrap().len(), 10);

    let at_mid = home.page("/api/live?profile=home&list=NL&at=ch-000000000000000d&count=10");
    assert_eq!(at_mid["from"], 7);
    assert_eq!(
        at_mid["found"],
        json!({ "id": "ch-000000000000000d", "index": 12 })
    );
    assert_eq!(at_mid["channels"].as_array().unwrap().len(), 10);

    let at_end = home.page("/api/live?profile=home&list=NL&at=ch-0000000000000099&count=10");
    assert_eq!(at_end["from"], 16);
    assert_eq!(
        at_end["found"],
        json!({ "id": "ch-0000000000000099", "index": 25 })
    );
    assert_eq!(at_end["channels"].as_array().unwrap().len(), 10);

    let at_missing = home.page("/api/live?profile=home&list=NL&at=ch-9999999999999999&count=10");
    assert_eq!(at_missing["from"], 0);
    assert!(at_missing["found"].is_null());
    assert_eq!(at_missing["channels"].as_array().unwrap().len(), 10);

    // `number=`: normal channel, radio channel (switches `kind` to `"radio"`), and not found.
    let num_tv = home.page("/api/live?profile=home&list=NL&kind=sport&number=12&count=10");
    assert_eq!(num_tv["kind"], "all");
    assert_eq!(
        num_tv["found"],
        json!({ "id": "ch-000000000000000c", "index": 11 })
    );
    assert_eq!(num_tv["from"], 6);

    let num_radio = home.page("/api/live?profile=home&list=NL&number=801&count=10");
    assert_eq!(num_radio["kind"], "radio");
    assert_eq!(
        num_radio["found"],
        json!({ "id": "ch-0000000000000801", "index": 0 })
    );
    assert_eq!(num_radio["channels"][0]["name"], "Radio Een");

    let num_missing = home.page("/api/live?profile=home&list=NL&number=777&count=10");
    assert_eq!(num_missing["kind"], "all");
    assert!(num_missing["found"].is_null());
    assert_eq!(num_missing["from"], 0);

    // Events kind: `number: null`, `now: null`, `next: null`, `starts_at` and `about` set.
    let events_page = home.page("/api/live?profile=home&list=NL&kind=events");
    assert_eq!(events_page["total"], 1);
    let event_card = &events_page["channels"][0];
    assert!(event_card["number"].is_null());
    assert!(event_card["now"].is_null());
    assert!(event_card["next"].is_null());
    assert_eq!(event_card["about"], "Harbour Cup Round 18");
    assert_eq!(event_card["starts_at"], now + 3_600_000);

    // `ZZ` list returns `country: null` on its cards.
    let rest_page = home.page("/api/live?profile=home&list=ZZ");
    assert_eq!(rest_page["list"], "ZZ");
    assert_eq!(rest_page["total"], 2);
    assert!(rest_page["channels"][0]["country"].is_null());

    // `mine`: saved first, then most watched, each once, no kinds; disappeared channels left out, not deleted!
    assert_eq!(
        home.send(
            "PUT",
            "/api/live/ch-be00000000000001/saved?profile=home",
            None
        )
        .status,
        200
    );
    assert_eq!(
        home.send(
            "PUT",
            "/api/live/ch-0000000000000002/saved?profile=home",
            None
        )
        .status,
        200
    );
    assert_eq!(
        home.send(
            "PUT",
            "/api/live/ch-0000000000000002/watched?profile=home",
            None
        )
        .status,
        200
    );
    assert_eq!(
        home.send(
            "PUT",
            "/api/live/ch-0000000000000801/watched?profile=home",
            None
        )
        .status,
        200
    );
    let mine = home.page("/api/live?profile=home&list=mine");
    assert_eq!(mine["list"], "mine");
    assert_eq!(mine["kinds"], json!([]));
    assert_eq!(mine["lists"][0], json!({ "list": "mine", "channels": 3 }));
    let mine_ids: Vec<&str> = mine["channels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|channel| channel["id"].as_str().unwrap())
        .collect();
    // Saved (2) first, then watched Radio Een (deduped ch-2).
    assert_eq!(mine_ids.len(), 3);
    assert_eq!(mine_ids[2], "ch-0000000000000801");
    assert!(mine_ids[..2].contains(&"ch-be00000000000001"));
    assert!(mine_ids[..2].contains(&"ch-0000000000000002"));

    // Temporarily remove `ch-be00000000000001` from the lineup -> left out of `mine`/`saved`, NOT deleted!
    let without_be1: Vec<Channel> = channels
        .iter()
        .filter(|channel| channel.id != "ch-be00000000000001")
        .cloned()
        .collect();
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
                channels: without_be1,
                aio_programs: aio_programs.clone(),
                channels_at: now,
                guide_at: now,
            },
        )
        .unwrap();
    let mine_gone = home.page("/api/live?profile=home&list=mine");
    assert_eq!(mine_gone["total"], 2);
    assert_eq!(mine_gone["saved"], json!(["ch-0000000000000002"]));
    // Restore channel -> still saved in keep.db!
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
                aio_programs,
                channels_at: now,
                guide_at: now,
            },
        )
        .unwrap();
    let mine_back = home.page("/api/live?profile=home&list=mine");
    assert_eq!(mine_back["total"], 3);

    // `q=` searches everything including events & `about`, own country first on ties!
    let search_tie = home.page("/api/live?profile=home&q=shared+match");
    assert_eq!(
        search_tie["channels"][0]["id"], "ch-0000000000000099",
        "own country NL must come before BE on equal rank"
    );
    let search_about = home.page("/api/live?profile=home&q=harbour+cup");
    assert_eq!(search_about["channels"][0]["id"], "ch-0000000000000950");
    assert_eq!(search_about["channels"][0]["about"], "Harbour Cup Round 18");
    let search_episode = home.page("/api/live?profile=home&q=daybreak");
    assert_eq!(search_episode["channels"][0]["id"], "ch-0000000000000001");
    let search_radio = home.page("/api/live?profile=home&q=radio+een");
    assert_eq!(search_radio["channels"][0]["id"], "ch-0000000000000801");

    // All 400s:
    for bad in [
        "/api/live?profile=home&list=NL&from=0&at=ch-0000000000000001",
        "/api/live?profile=home&list=NL&from=0&number=1",
        "/api/live?profile=home&list=NL&at=ch-0000000000000001&number=1",
        "/api/live?profile=home&list=NL&from=0&at=ch-0000000000000001&number=1",
        "/api/live?profile=home&list=NL&count=0",
        "/api/live?profile=home&list=NL&count=121",
        "/api/live?profile=home&list=NL&count=-5",
        "/api/live?profile=home&list=NL&count=abc",
        "/api/live?profile=home&list=NL&from=-1",
        "/api/live?profile=home&list=NL&from=abc",
        "/api/live?profile=home&list=NL&at=not-a-channel",
        "/api/live?profile=home&list=NL&number=abc",
        "/api/live?profile=home&list=nl",
        "/api/live?profile=home&list=USA",
        "/api/live?profile=home&list=12",
        "/api/live?profile=home&list=NL&kind=bogus",
        "/api/live?profile=home&kind=radio",
    ] {
        let reply = home.get(bad);
        assert_eq!(
            reply.status, 400,
            "expected 400 for {bad}, got {}",
            reply.status
        );
    }
}

#[test]
fn legacy_live_answer_for_older_pages_caps_own_country_at_600_and_omits_apart() {
    let couch = Couch::start();
    let home = couch.connect("home");
    let now = couch.refresher.library.store.clock_ms();

    let mut channels = Vec::new();
    for num in 1..=650_u32 {
        channels.push(make_channel(
            &format!("ch-{num:016x}"),
            "NL",
            Some(num),
            &format!("NL TV {num}"),
            "general",
            None,
            false,
        ));
    }
    channels.push(make_channel(
        "ch-0000000000000801",
        "NL",
        Some(801),
        "NL Radio",
        "radio",
        None,
        false,
    ));
    channels.push(make_channel(
        "ch-0000000000000802",
        "NL",
        None,
        "NL Match",
        "events",
        None,
        false,
    ));
    channels.push(make_channel(
        "ch-0000000000000803",
        "NL",
        Some(803),
        "NL 24/7",
        "nonstop",
        None,
        false,
    ));
    channels.push(make_channel(
        "ch-be00000000000001",
        "BE",
        Some(1),
        "Belgium Saved",
        "sport",
        None,
        false,
    ));
    channels.push(make_channel(
        "ch-be00000000000002",
        "BE",
        Some(2),
        "Belgium Watched",
        "news",
        None,
        false,
    ));
    let mut aio_programs = HashMap::new();
    aio_programs.insert(
        "ch-0000000000000001".to_owned(),
        vec![
            Programme {
                name: "Evening Show".to_owned(),
                episode: None,
                synopsis: Some("Details.".to_owned()),
                start_ms: now - 300_000,
                end_ms: now + 300_000,
            },
            Programme {
                name: "Late Show".to_owned(),
                episode: None,
                synopsis: None,
                start_ms: now + 300_000,
                end_ms: now + 900_000,
            },
        ],
    );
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
                aio_programs,
                channels_at: now,
                guide_at: now,
            },
        )
        .unwrap();

    assert_eq!(
        home.send(
            "PUT",
            "/api/live/ch-be00000000000001/saved?profile=home",
            None
        )
        .status,
        200
    );
    assert_eq!(
        home.send(
            "PUT",
            "/api/live/ch-be00000000000002/watched?profile=home",
            None
        )
        .status,
        200
    );

    let legacy = home.page("/api/live?profile=home");
    assert!(legacy.get("list").is_none());
    assert_eq!(legacy["countries"], json!(["NL", "BE"]));
    assert_eq!(legacy["kinds"], json!(["general", "sport", "news"]));
    assert_eq!(legacy["saved"], json!(["ch-be00000000000001"]));
    assert_eq!(legacy["most_watched"], json!(["ch-be00000000000002"]));

    let list = legacy["channels"].as_array().unwrap();
    // 2 BE (saved + watched) + 600 NL = 602; radio/events/nonstop excluded.
    assert_eq!(list.len(), 602);
    assert_eq!(list[0]["id"], "ch-be00000000000001");
    assert_eq!(list[1]["id"], "ch-be00000000000002");
    assert!(
        list.iter()
            .all(|item| !matches!(item["kind"].as_str(), Some("radio" | "events" | "nonstop")))
    );
    let nl1 = list
        .iter()
        .find(|item| item["id"] == "ch-0000000000000001")
        .unwrap();
    assert_eq!(nl1["now"]["name"], "Evening Show");
    assert_eq!(nl1["next"]["name"], "Late Show");
}

#[test]
fn official_guide_handles_overlap_exact_boundary_304_broken_entries_and_outages() {
    let mock = MockTvServer::start();
    // Start with the official guide server DOWN (503).
    mock.state.channels_status.store(503, Ordering::SeqCst);
    mock.state.events_status.store(503, Ordering::SeqCst);

    let mut countries = BTreeMap::new();
    countries.insert(
        "NL".to_owned(),
        CountryGuideConfig {
            channels: Some("http://guide-a.example/v2/channels?x=1".to_owned()),
            events: Some("http://guide-b.example/events/{start}".to_owned()),
            event_hours: 6,
            small_picture: "?w=480&h=270".to_owned(),
            large_picture: String::new(),
            hosts: vec![
                "guide-a.example".to_owned(),
                "guide-b.example".to_owned(),
                "pic.example".to_owned(),
            ],
            ..CountryGuideConfig::default()
        },
    );
    let tv_cfg = TvGuidesConfig {
        countries,
        prefixes: BTreeMap::new(),
    };

    let mut couch = Couch::start_custom(|config, _, _| {
        config.tv_guides = tv_cfg.clone();
    });
    attach_mock_routes(&couch, mock.addr);
    couch
        .refresher
        .library
        .tv_guides
        .set_test_retry_wait(Duration::ZERO);

    let home = couch.connect("home");
    let now = couch.refresher.library.store.clock_ms();

    // Seed an official NL channel and an adult NL channel in the household index.
    let seed_lineup = |couch: &Couch, at_ms: i64| {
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
                    channels: vec![
                        make_channel(
                            "ch-0000000000000001",
                            "NL",
                            Some(1),
                            "Channel One",
                            "general",
                            Some("NL_0001"),
                            false,
                        ),
                        make_channel(
                            "ch-0000000000000099",
                            "NL",
                            Some(99),
                            "Adult One",
                            "other",
                            Some("NL_ADULT"),
                            true,
                        ),
                    ],
                    aio_programs: HashMap::new(),
                    channels_at: at_ms,
                    guide_at: at_ms,
                },
            )
            .unwrap();
    };
    seed_lineup(&couch, now);

    // 1. Guide away at start: refresh does not crash; programmes are empty, is_old is true.
    couch.refresher.library.refresh_tv_guides();
    assert!(mock.state.channels_hits.load(Ordering::SeqCst) >= 1);
    assert!(mock.state.events_hits.load(Ordering::SeqCst) >= 1);
    let while_down = home.page("/api/live?profile=home&list=NL");
    assert!(while_down["channels"][0]["now"].is_null());
    assert_eq!(while_down["is_old"], true);

    // 2. Guide comes up with broken entries, adult entries, disallowed picture host, and a programme
    //    crossing two consecutive 6-hour blocks.
    let block_secs = 6 * 3600_i64;
    let now_secs = now.div_euclid(1000);
    let cur_block = now_secs.div_euclid(block_secs) * block_secs;
    let next_block = cur_block + block_secs;
    // Advance clock to 30 minutes before `next_block` so BOTH blocks are active (within 5h lead)
    // and we can test crossing the block edge cleanly!
    let near_edge_ms = (next_block - 1800) * 1000;
    let shift_ms = near_edge_ms - now;
    if shift_ms > 0 {
        couch
            .refresher
            .library
            .store
            .advance_test_clock(Duration::from_millis(u64::try_from(shift_ms).unwrap()));
    }
    let test_now = couch.refresher.library.store.clock_ms();
    let test_blocks = active_event_blocks(test_now, 6);
    assert_eq!(test_blocks.len(), 2);
    let stamp_a = format_block_start(test_blocks[0]).unwrap();
    let stamp_b = format_block_start(test_blocks[1]).unwrap();
    let edge_sec = test_blocks[1];
    // Programme 1: crosses block boundary [edge_sec - 3600, edge_sec + 1800] (stands in BOTH blocks!)
    // Programme 2: starts at exact second Programme 1 ends [edge_sec + 1800, edge_sec + 5400]
    // Programme 3: starts after Programme 2 [edge_sec + 5400, edge_sec + 9000]
    let cross_start = edge_sec - 3600;
    let cross_end = edge_sec + 1800;
    let second_end = edge_sec + 5400;
    let third_end = edge_sec + 9000;

    *mock.state.channels_body.lock().unwrap() = serde_json::to_vec(&json!([
        {
            "id": "NL_0001",
            "name": "Channel One\u{0007}",
            "logicalChannelNumber": 1,
            "genre": ["Algemeen"],
            "imageStream": { "full": "http://pic.example/pic/ch1" }
        },
        { "broken_entry": 123 },
        {
            "id": "NL_ADULT",
            "name": "Adult One",
            "logicalChannelNumber": 99,
            "isAdult": true,
            "imageStream": { "full": "http://pic.example/pic/adult" }
        },
        {
            "id": "NL_BADHOST",
            "name": "Bad Host",
            "logicalChannelNumber": 2,
            "imageStream": { "full": "http://evil.example/pic/bad" }
        }
    ]))
    .unwrap();

    let events_a = serde_json::to_vec(&json!({
        "entries": [
            { "not_a_valid_entry": true },
            {
                "channelId": "NL_0001",
                "events": [
                    { "title": "Broken Event", "startTime": "bad", "endTime": cross_end },
                    { "title": "Crossing Show\u{202e}", "seriesName": "Episode Seven", "startTime": cross_start, "endTime": cross_end }
                ]
            },
            {
                "channelId": "NL_ADULT",
                "events": [
                    { "title": "Adult Program", "startTime": cross_start, "endTime": cross_end, "isAdult": true }
                ]
            }
        ]
    }))
    .unwrap();
    let events_b = serde_json::to_vec(&json!({
        "entries": [
            {
                "channelId": "NL_0001",
                "events": [
                    { "title": "Crossing Show", "seriesName": "Episode Seven", "startTime": cross_start, "endTime": cross_end, "isPlaceHolder": true },
                    { "title": "Right After", "seriesName": "Part Two", "startTime": cross_end, "endTime": second_end },
                    { "title": "Third Show", "startTime": second_end, "endTime": third_end }
                ]
            }
        ]
    }))
    .unwrap();
    {
        let mut map = mock.state.events_by_stamp.lock().unwrap();
        map.insert(
            stamp_a,
            MockEventBlock {
                etag: "\"ev-a\"".to_owned(),
                body: events_a,
            },
        );
        map.insert(
            stamp_b.clone(),
            MockEventBlock {
                etag: "\"ev-b\"".to_owned(),
                body: events_b,
            },
        );
    }
    mock.state.channels_status.store(200, Ordering::SeqCst);
    mock.state.events_status.store(200, Ordering::SeqCst);

    assert!(couch.refresher.library.refresh_tv_guides());

    // Verify deduplication: the crossing programme stands ONCE in the merged snapshot.
    let snap = couch.refresher.library.tv_guides.events_snapshot();
    let nl1_progs = snap.programs_for("NL", "NL_0001");
    assert_eq!(
        nl1_progs.len(),
        3,
        "crossing programme must appear once: {nl1_progs:?}"
    );
    assert_eq!(nl1_progs[0].name, "Crossing Show");
    assert_eq!(nl1_progs[0].episode.as_deref(), Some("Episode Seven"));

    // Exact millisecond boundary check on the in-memory index (`cross_end * 1000 - 1` vs `cross_end * 1000`).
    let idx = couch.refresher.library.live_index("home").unwrap();
    let at_minus_one = idx.query_list(
        "NL",
        "all",
        &LiveWindow::From(0),
        10,
        &[],
        &[],
        &snap,
        &couch.refresher.library.tv_guides.config,
        cross_end * 1000 - 1,
        3_600_000,
    );
    assert_eq!(
        at_minus_one.channels[0].now.as_ref().unwrap().name,
        "Crossing Show"
    );
    assert_eq!(
        at_minus_one.channels[0].next.as_ref().unwrap().name,
        "Right After"
    );
    let at_exact = idx.query_list(
        "NL",
        "all",
        &LiveWindow::From(0),
        10,
        &[],
        &[],
        &snap,
        &couch.refresher.library.tv_guides.config,
        cross_end * 1000,
        3_600_000,
    );
    assert_eq!(
        at_exact.channels[0].now.as_ref().unwrap().name,
        "Right After"
    );
    assert_eq!(
        at_exact.channels[0].next.as_ref().unwrap().name,
        "Third Show"
    );

    // Over HTTP right before `cross_end` (500 ms margin for wall-clock execution): now = Crossing Show, next = Right After.
    let before_delta = (cross_end * 1000 - 500) - couch.refresher.library.store.clock_ms();
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_millis(u64::try_from(before_delta).unwrap()));
    let just_before = home.page("/api/live?profile=home&list=NL");
    assert_eq!(just_before["is_old"], false);
    assert_eq!(just_before["channels"][0]["picture"], true);
    assert_eq!(just_before["channels"][0]["now"]["name"], "Crossing Show");
    assert_eq!(
        just_before["channels"][0]["now"]["episode"],
        "Episode Seven"
    );
    assert_eq!(just_before["channels"][0]["next"]["name"], "Right After");
    assert_eq!(just_before["channels"][0]["next"]["episode"], "Part Two");
    // Adult channel has NO programmes and NO picture.
    assert!(just_before["channels"][1]["now"].is_null());
    assert!(just_before["channels"][1]["next"].is_null());
    assert_eq!(just_before["channels"][1]["picture"], false);

    // Crossing `cross_end`: now flips to Right After, next flips to Third Show!
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_secs(1));
    let exact_edge = home.page("/api/live?profile=home&list=NL");
    assert_eq!(exact_edge["channels"][0]["now"]["name"], "Right After");
    assert_eq!(exact_edge["channels"][0]["now"]["episode"], "Part Two");
    assert_eq!(exact_edge["channels"][0]["next"]["name"], "Third Show");
    assert!(exact_edge["channels"][0]["next"]["episode"].is_null());

    // 3. 304 Not Modified: advance 16 minutes -> sends `If-None-Match` with stored ETags, keeps programmes.
    mock.state.events_asked.lock().unwrap().clear();
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_mins(16));
    couch.refresher.library.refresh_tv_guides();
    let asked = mock.state.events_asked.lock().unwrap().clone();
    assert!(
        asked
            .iter()
            .any(|(stamp, tag)| stamp == &stamp_b && tag.as_deref() == Some("\"ev-b\"")),
        "expected If-None-Match for {stamp_b}, got {asked:?}"
    );
    let after_304 = home.page("/api/live?profile=home&list=NL");
    assert_eq!(after_304["channels"][0]["now"]["name"], "Right After");

    // 4. Guide goes away later AND service restarts: newest stored good answer is loaded at start!
    mock.state.channels_status.store(503, Ordering::SeqCst);
    mock.state.events_status.store(503, Ordering::SeqCst);
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_mins(16));
    couch.refresher.library.refresh_tv_guides();
    let still_there = home.page("/api/live?profile=home&list=NL");
    assert_eq!(still_there["channels"][0]["now"]["name"], "Right After");

    let ch_hits_before_restart = mock.state.channels_hits.load(Ordering::SeqCst);
    let ev_hits_before_restart = mock.state.events_hits.load(Ordering::SeqCst);
    let token_header = home.header;
    couch.restart();
    attach_mock_routes(&couch, mock.addr);
    // Shift restarted store clock to the exact same `cross_end + 1s` point so the loaded stored guide matches.
    let restarted_delta = (cross_end * 1000 + 1000) - couch.refresher.library.store.clock_ms();
    if restarted_delta > 0 {
        couch
            .refresher
            .library
            .store
            .advance_test_clock(Duration::from_millis(
                u64::try_from(restarted_delta).unwrap(),
            ));
    }
    let home_after = couch.device(&token_header);
    let after_restart = home_after.page("/api/live?profile=home&list=NL");
    assert_eq!(after_restart["channels"][0]["now"]["name"], "Right After");
    assert_eq!(after_restart["channels"][0]["picture"], true);
    assert_eq!(
        mock.state.channels_hits.load(Ordering::SeqCst),
        ch_hits_before_restart
    );
    assert_eq!(
        mock.state.events_hits.load(Ordering::SeqCst),
        ev_hits_before_restart
    );

    // 5. `official_numbers: false`: `lineup_rules()` strips official numbers while keeping official channels.
    let mut no_num_cfg = tv_cfg;
    no_num_cfg.countries.get_mut("NL").unwrap().official_numbers = false;
    let guides_no_num = couch::tv_guides::TvGuides::new(no_num_cfg, &couch.refresher.library.store);
    let rules = guides_no_num.lineup_rules();
    let nl_official = &rules.countries["NL"].official;
    assert!(!nl_official.is_empty());
    assert!(nl_official.iter().all(|channel| channel.number.is_none()));
}

#[test]
fn held_numbers_survive_absence_and_restart_and_empty_or_halfway_failure_keeps_old_list() {
    let mut couch = Couch::start();
    let home = couch.connect("home");
    let owner = Aio::owner("home");

    let make_raw = |idx: u32, name: &str| {
        json!({
            "Id": format!("c200000000000000000000000000{idx:04x}"),
            "Name": format!("NL| {name}"),
            "Type": "TvChannel",
            "Genres": ["NL| GENERAL"],
            "ChannelNumber": idx.to_string()
        })
    };

    *couch.upstream.override_live_channels.lock().unwrap() = Some(vec![
        make_raw(1, "Alpha TV"),
        make_raw(2, "Beta TV"),
        make_raw(3, "Gamma TV"),
    ]);
    assert!(couch.refresher.library.refresh_live_tv(&owner).unwrap());

    // Verify `AddCurrentProgram=false` and `Limit=500`.
    let live_reqs: Vec<String> = couch
        .upstream
        .aio_asked()
        .into_iter()
        .filter(|req| req.contains("/LiveTv/Channels?"))
        .collect();
    assert!(
        live_reqs
            .iter()
            .any(|req| req.contains("Limit=500") && req.contains("AddCurrentProgram=false")),
        "{live_reqs:?}"
    );

    let first = home.page("/api/live?profile=home&list=NL");
    let numbers_map = |page: &Value| -> HashMap<String, u64> {
        page["channels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|channel| {
                (
                    channel["name"].as_str().unwrap().to_owned(),
                    channel["number"].as_u64().unwrap(),
                )
            })
            .collect()
    };
    let nums_initial = numbers_map(&first);
    assert_eq!(nums_initial["Alpha TV"], 1);
    assert_eq!(nums_initial["Beta TV"], 2);
    assert_eq!(nums_initial["Gamma TV"], 3);

    // 1. Beta disappears for 7 hours -> refresh runs without Beta.
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_hours(7));
    *couch.upstream.override_live_channels.lock().unwrap() =
        Some(vec![make_raw(1, "Alpha TV"), make_raw(3, "Gamma TV")]);
    assert!(couch.refresher.library.refresh_live_tv(&owner).unwrap());
    let without_beta = numbers_map(&home.page("/api/live?profile=home&list=NL"));
    assert_eq!(without_beta.len(), 2);
    assert_eq!(without_beta["Alpha TV"], 1);
    assert_eq!(without_beta["Gamma TV"], 3);

    // 2. Beta comes back 7 hours later in reversed raw order -> keeps its held number 2!
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_hours(7));
    *couch.upstream.override_live_channels.lock().unwrap() = Some(vec![
        make_raw(3, "Gamma TV"),
        make_raw(2, "Beta TV"),
        make_raw(1, "Alpha TV"),
    ]);
    assert!(couch.refresher.library.refresh_live_tv(&owner).unwrap());
    let back = numbers_map(&home.page("/api/live?profile=home&list=NL"));
    assert_eq!(back["Alpha TV"], 1);
    assert_eq!(back["Beta TV"], 2);
    assert_eq!(back["Gamma TV"], 3);

    // 3. Numbers stay after a restart, loaded directly from store into memory!
    let token_header = home.header;
    couch.restart();
    // Keep the simulated test clock monotonic across the restart (+14h accumulated above).
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_hours(14));
    let home_restarted = couch.device(&token_header);
    let after_restart = numbers_map(&home_restarted.page("/api/live?profile=home&list=NL"));
    assert_eq!(after_restart["Alpha TV"], 1);
    assert_eq!(after_restart["Beta TV"], 2);
    assert_eq!(after_restart["Gamma TV"], 3);

    // 4. Suddenly empty answer from AIOStreams (< 1 day): old list stays!
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_hours(7));
    *couch.upstream.override_live_channels.lock().unwrap() = Some(Vec::new());
    let reqs_before_empty = couch
        .upstream
        .aio_asked()
        .into_iter()
        .filter(|req| req.contains("/LiveTv/Channels?"))
        .count();
    let refreshed = couch.refresher.library.refresh_live_tv(&owner).unwrap();
    let reqs_after_empty = couch
        .upstream
        .aio_asked()
        .into_iter()
        .filter(|req| req.contains("/LiveTv/Channels?"))
        .count();
    assert!(
        reqs_after_empty > reqs_before_empty,
        "step 4 must actually ask AIOStreams for channels"
    );
    assert!(!refreshed, "empty answer within 1 day must keep old list");
    let still_old = numbers_map(&home_restarted.page("/api/live?profile=home&list=NL"));
    assert_eq!(still_old.len(), 3);

    // 5. Halfway page failure (page 2 fails on 600 channels): old list still stays!
    let many: Vec<Value> = (1..=600_u32)
        .map(|idx| make_raw(idx, &format!("Paged {idx}")))
        .collect();
    *couch.upstream.override_live_channels.lock().unwrap() = Some(many);
    *couch.upstream.fail_live_channels_at_start.lock().unwrap() = Some(500);
    assert!(couch.refresher.library.refresh_live_tv(&owner).is_err());
    let paged_reqs = couch.upstream.aio_asked();
    assert!(
        paged_reqs
            .iter()
            .any(|req| req.contains("/LiveTv/Channels?StartIndex=500")),
        "page 2 must have been attempted before failing"
    );
    let still_three = numbers_map(&home_restarted.page("/api/live?profile=home&list=NL"));
    assert_eq!(still_three.len(), 3);
    *couch.upstream.fail_live_channels_at_start.lock().unwrap() = None;

    // 6. After > 24 hours with empty answer, old list expires.
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_hours(25));
    *couch.upstream.override_live_channels.lock().unwrap() = Some(Vec::new());
    assert!(couch.refresher.library.refresh_live_tv(&owner).unwrap());
    assert_eq!(
        home_restarted.page("/api/live?profile=home&list=NL")["channels"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // 7. After 31 days away, Beta's held number (2) has come free!
    let cutoff = couch.refresher.library.store.clock_ms();
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_hours(31 * 24));
    let held_after_31d = couch
        .refresher
        .library
        .store
        .live_channel_numbers(
            "home",
            couch.refresher.library.store.clock_ms() - 30 * 86_400_000,
        )
        .unwrap();
    assert!(
        held_after_31d.is_empty(),
        "numbers unseen since {cutoff} must come free after 30 days: {held_after_31d:?}"
    );
}

/// One guide block for every stamp that can be asked for around `now_ms`.
fn serve_guide(mock: &MockTvServer, now_ms: i64, etag: &str, entries: &Value) {
    let body = serde_json::to_vec(&json!({ "entries": entries })).unwrap();
    let mut blocks = mock.state.events_by_stamp.lock().unwrap();
    for start in active_event_blocks(now_ms, 6) {
        blocks.insert(
            format_block_start(start).unwrap(),
            MockEventBlock {
                etag: etag.to_owned(),
                body: body.clone(),
            },
        );
    }
}

fn provider_channel(idx: u32, group: &str, name: &str) -> Value {
    json!({
        "Id": format!("c300000000000000000000000000{idx:04x}"),
        "Name": name,
        "Type": "TvChannel",
        "Genres": [group],
        "ChannelNumber": idx.to_string()
    })
}

#[test]
fn an_empty_answer_of_the_cable_company_takes_nothing_away() {
    let mock = MockTvServer::start();
    let mut countries = BTreeMap::new();
    countries.insert(
        "NL".to_owned(),
        CountryGuideConfig {
            channels: Some("http://guide-a.example/v2/channels".to_owned()),
            events: Some("http://guide-b.example/events/{start}".to_owned()),
            hosts: vec![
                "guide-a.example".to_owned(),
                "guide-b.example".to_owned(),
                "pic.example".to_owned(),
            ],
            ..CountryGuideConfig::default()
        },
    );
    let couch = Couch::start_custom(|config, _, _| {
        config.tv_guides = TvGuidesConfig {
            countries,
            prefixes: BTreeMap::new(),
        };
    });
    attach_mock_routes(&couch, mock.addr);
    let library = &couch.refresher.library;
    library.tv_guides.set_test_retry_wait(Duration::ZERO);
    let home = couch.connect("home");
    let now = library.store.clock_ms();
    let from = now.div_euclid(1000) - 3600;

    *mock.state.channels_body.lock().unwrap() = serde_json::to_vec(&json!([{
        "id": "NL_0007",
        "name": "Channel Seven",
        "logicalChannelNumber": 7,
        "imageStream": { "full": "http://pic.example/pic/ch7" }
    }]))
    .unwrap();
    let programmes = json!([{
        "channelId": "NL_0007",
        "events": [{ "title": "Long Show", "startTime": from, "endTime": from + 40_000 }]
    }]);
    serve_guide(&mock, now, "\"full\"", &programmes);
    *couch.upstream.override_live_channels.lock().unwrap() = Some(vec![
        provider_channel(1, "NL| GENERAL", "NL| Channel One"),
        provider_channel(2, "NL| GENERAL", "NL| Channel Seven"),
    ]);
    assert!(library.refresh_tv_guides());
    assert!(library.refresh_live_tv(&Aio::owner("home")).unwrap());

    let seven = |page: &Value| {
        page["channels"]
            .as_array()
            .unwrap()
            .iter()
            .find(|channel| channel["name"] == "Channel Seven")
            .cloned()
            .unwrap()
    };
    let is_complete = |when: &str| {
        let channel = seven(&home.page("/api/live?profile=home&list=NL"));
        assert_eq!(channel["number"], 7, "{when}");
        assert_eq!(channel["picture"], true, "{when}");
        assert_eq!(channel["now"]["name"], "Long Show", "{when}");
    };
    is_complete("before");

    // The guide answers with nobody in it.
    serve_guide(&mock, now, "\"empty\"", &json!([]));
    library.store.advance_test_clock(Duration::from_mins(16));
    let asked = mock.state.events_hits.load(Ordering::SeqCst);
    library.refresh_tv_guides();
    assert!(mock.state.events_hits.load(Ordering::SeqCst) > asked);
    is_complete("after an empty guide");

    // The list of channels answers with an empty list. A refresh of the lineup must not lose the number either.
    *mock.state.channels_body.lock().unwrap() = b"[]".to_vec();
    *mock.state.channels_etag.lock().unwrap() = "\"ch-empty\"".to_owned();
    serve_guide(
        &mock,
        now + 13 * 3_600_000,
        "\"later\"",
        &json!([{
            "channelId": "NL_0007",
            "events": [{ "title": "Long Show", "startTime": from, "endTime": from + 80_000 }]
        }]),
    );
    library.store.advance_test_clock(Duration::from_hours(13));
    let asked = mock.state.channels_hits.load(Ordering::SeqCst);
    library.refresh_tv_guides();
    assert!(mock.state.channels_hits.load(Ordering::SeqCst) > asked);
    library.refresh_live_tv(&Aio::owner("home")).unwrap();
    is_complete("after an empty list of channels");
}

#[test]
fn channels_named_by_hand_and_borrowed_ones_have_the_right_guide_and_picture() {
    let mock = MockTvServer::start();
    let hosts = vec![
        "guide-a.example".to_owned(),
        "guide-b.example".to_owned(),
        "pic.example".to_owned(),
    ];
    let events = Some("http://guide-b.example/events/{start}".to_owned());
    let mut countries = BTreeMap::new();
    // Italy: no list to be had, but the guide and the pictures are open. The names are given by hand.
    countries.insert(
        "IT".to_owned(),
        CountryGuideConfig {
            known: BTreeMap::from([("SV01".to_owned(), "Rai 1".to_owned())]),
            picture: Some("http://pic.example/pic/{id}".to_owned()),
            events: events.clone(),
            hosts: hosts.clone(),
            numbers: BTreeMap::from([("Rai 1".to_owned(), 1), ("TV8".to_owned(), 8)]),
            ..CountryGuideConfig::default()
        },
    );
    // The Dutch company has both of them too, under its own numbers.
    countries.insert(
        "NL".to_owned(),
        CountryGuideConfig {
            channels: Some("http://guide-a.example/v2/channels".to_owned()),
            events,
            hosts,
            aliases: BTreeMap::from([
                ("NL_0074".to_owned(), vec!["IT:Rai 1".to_owned()]),
                ("NL_0075".to_owned(), vec!["IT:TV8".to_owned()]),
            ]),
            ..CountryGuideConfig::default()
        },
    );
    let couch = Couch::start_custom(|config, _, _| {
        config.tv_guides = TvGuidesConfig {
            countries,
            prefixes: BTreeMap::new(),
        };
    });
    attach_mock_routes(&couch, mock.addr);
    let library = &couch.refresher.library;
    let home = couch.connect("home");
    let now = library.store.clock_ms();
    let from = now.div_euclid(1000) - 60;
    let shows = |id: &str, title: &str| {
        json!({
            "channelId": id,
            "events": [{ "title": title, "startTime": from, "endTime": from + 7200 }]
        })
    };
    *mock.state.channels_body.lock().unwrap() = serde_json::to_vec(&json!([
        { "id": "NL_0074", "name": "Rai 1", "logicalChannelNumber": 74, "imageStream": { "full": "http://pic.example/pic/nl74" } },
        { "id": "NL_0075", "name": "TV8", "logicalChannelNumber": 75, "imageStream": { "full": "http://pic.example/pic/nl75" } }
    ]))
    .unwrap();
    serve_guide(
        &mock,
        now,
        "\"one\"",
        &json!([
            shows("SV01", "From Italy"),
            shows("SV09", "Nobody asked for this one"),
            shows("NL_0074", "From here"),
            shows("NL_0075", "Eight from here")
        ]),
    );
    for (path, tag) in [("/pic/SV01", 1), ("/pic/nl74", 74), ("/pic/nl75", 75)] {
        mock.state
            .pic_by_path
            .lock()
            .unwrap()
            .insert(path.to_owned(), MockPicReply::Jpeg(tiny_jpeg(tag)));
    }
    *couch.upstream.override_live_channels.lock().unwrap() = Some(vec![
        provider_channel(1, "IT| GENERAL", "IT: RAI 1 HD"),
        provider_channel(2, "IT| GENERAL", "IT: TV8 HD"),
    ]);
    library.refresh_tv_guides();
    assert!(library.refresh_live_tv(&Aio::owner("home")).unwrap());

    let snapshot = library.tv_guides.events_snapshot();
    assert_eq!(snapshot.programs_for("IT", "SV01")[0].name, "From Italy");
    assert!(
        snapshot.programs_for("IT", "SV09").is_empty()
            && snapshot.programs_for("IT", "NL_0074").is_empty(),
        "only the channels with a name are kept"
    );

    let images = home.page("/api/profiles")["images"]
        .as_str()
        .unwrap()
        .to_owned();
    // Number, name, what is on now, and the mark in the picture.
    let line = |list: &str| -> Vec<String> {
        home.page(&format!("/api/live?profile=home&list={list}"))["channels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|channel| {
                let id = channel["id"].as_str().unwrap();
                assert_eq!(channel["picture"], true, "{channel}");
                let picture = couch
                    .send("GET", &format!("{images}live/{id}-l.jpg"), &[], None)
                    .bytes;
                format!(
                    "{} {}: {} ({})",
                    channel["number"],
                    channel["name"].as_str().unwrap(),
                    channel["now"]["name"].as_str().unwrap_or("-"),
                    picture[6]
                )
            })
            .collect()
    };
    // Rai 1 has a guide and a picture of its own; TV8 has none and takes those of the one that borrows it.
    assert_eq!(
        line("IT"),
        ["1 Rai 1: From Italy (1)", "8 TV8: Eight from here (75)"]
    );
    assert_eq!(
        line("NL"),
        ["74 Rai 1: From here (74)", "75 TV8: Eight from here (75)"]
    );
}

#[test]
fn names_given_by_hand_are_checked() {
    let with = |inside: &str| {
        parse_tv_guides(&format!(
            r#"{{"countries":{{"IT":{{"hosts":["a.example"],{inside}}}}}}}"#
        ))
    };
    let good = with(
        r#""known":{"SV_09-1":"Rai 1"},"picture":"https://a.example/latest/{id}","events":"https://a.example/e/{start}""#,
    )
    .unwrap();
    assert_eq!(good.countries["IT"].known["SV_09-1"], "Rai 1");
    for bad in [
        r#""known":{"SV/../1":"Rai 1"},"picture":"https://a.example/{id}""#,
        r#""known":{"":"Rai 1"}"#,
        r#""known":{"SV1":" "}"#,
        r#""known":{"SV1":"Rai 1"},"picture":"https://a.example/latest""#,
        r#""known":{"SV1":"Rai 1"},"picture":"https://b.example/{id}""#,
        r#""known":{"SV1":"Rai 1"},"picture":"http://a.example/{id}""#,
        r#""picture":"https://a.example/{id}""#,
        r#""known":{"SV1":"Rai 1"},"channels":"https://a.example/list""#,
    ] {
        assert!(with(bad).is_err(), "{bad}");
    }
}

#[test]
fn live_pictures_coalesce_serve_stale_cache_404_and_enforce_security_and_isolation() {
    let mock = MockTvServer::start();
    let jpeg_small = tiny_jpeg(1);
    let jpeg_large = tiny_jpeg(2);
    {
        let mut pics = mock.state.pic_by_path.lock().unwrap();
        pics.insert(
            "/pic/ch1?w=480&h=270".to_owned(),
            MockPicReply::Jpeg(jpeg_small.clone()),
        );
        pics.insert(
            "/pic/ch1".to_owned(),
            MockPicReply::Jpeg(jpeg_large.clone()),
        );
        pics.insert(
            "/pic/missing?w=480&h=270".to_owned(),
            MockPicReply::NotFound,
        );
        pics.insert(
            "/pic/redir?w=480&h=270".to_owned(),
            MockPicReply::Redirect("http://pic.example/pic/ch1?w=480&h=270".to_owned()),
        );
        pics.insert(
            "/pic/html?w=480&h=270".to_owned(),
            MockPicReply::Html(b"<!doctype html><h1>oops</h1>".to_vec()),
        );
        pics.insert(
            "/pic/adult?w=480&h=270".to_owned(),
            MockPicReply::Jpeg(tiny_jpeg(9)),
        );
    }

    *mock.state.channels_body.lock().unwrap() = serde_json::to_vec(&json!([
        { "id": "OFF_1", "name": "One", "logicalChannelNumber": 1, "imageStream": { "full": "http://pic.example/pic/ch1" } },
        { "id": "OFF_MISS", "name": "Missing", "logicalChannelNumber": 2, "imageStream": { "full": "http://pic.example/pic/missing" } },
        { "id": "OFF_REDIR", "name": "Redir", "logicalChannelNumber": 3, "imageStream": { "full": "http://pic.example/pic/redir" } },
        { "id": "OFF_HTML", "name": "Html", "logicalChannelNumber": 4, "imageStream": { "full": "http://pic.example/pic/html" } },
        { "id": "OFF_EVIL", "name": "Evil", "logicalChannelNumber": 5, "imageStream": { "full": "http://evil.example/pic/evil" } },
        { "id": "OFF_ADULT", "name": "Adult", "logicalChannelNumber": 6, "isAdult": true, "imageStream": { "full": "http://pic.example/pic/adult" } }
    ]))
    .unwrap();

    let mut countries = BTreeMap::new();
    countries.insert(
        "NL".to_owned(),
        CountryGuideConfig {
            channels: Some("http://guide-a.example/v2/channels".to_owned()),
            events: None,
            event_hours: 6,
            small_picture: "?w=480&h=270".to_owned(),
            large_picture: String::new(),
            hosts: vec!["guide-a.example".to_owned(), "pic.example".to_owned()],
            ..CountryGuideConfig::default()
        },
    );
    let couch = Couch::start_custom(|config, _, _| {
        config.tv_guides = TvGuidesConfig {
            countries,
            prefixes: BTreeMap::new(),
        };
    });
    attach_mock_routes(&couch, mock.addr);
    // Short timings for fast deterministic fresh/stale/404/timeout checks.
    couch.refresher.images.live_pictures.set_test_timings(
        Duration::from_millis(250),
        Duration::from_secs(5),
        Duration::from_secs(5),
        Duration::from_millis(200),
    );
    assert!(couch.refresher.library.refresh_tv_guides());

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
                channels: vec![
                    make_channel(
                        "ch-0000000000000001",
                        "NL",
                        Some(1),
                        "One",
                        "general",
                        Some("OFF_1"),
                        false,
                    ),
                    make_channel(
                        "ch-0000000000000002",
                        "NL",
                        Some(2),
                        "Missing",
                        "general",
                        Some("OFF_MISS"),
                        false,
                    ),
                    make_channel(
                        "ch-0000000000000003",
                        "NL",
                        Some(3),
                        "Redir",
                        "general",
                        Some("OFF_REDIR"),
                        false,
                    ),
                    make_channel(
                        "ch-0000000000000004",
                        "NL",
                        Some(4),
                        "Html",
                        "general",
                        Some("OFF_HTML"),
                        false,
                    ),
                    make_channel(
                        "ch-0000000000000005",
                        "NL",
                        Some(5),
                        "Evil",
                        "general",
                        Some("OFF_EVIL"),
                        false,
                    ),
                    make_channel(
                        "ch-0000000000000006",
                        "NL",
                        Some(6),
                        "Adult",
                        "other",
                        Some("OFF_ADULT"),
                        true,
                    ),
                ],
                aio_programs: HashMap::new(),
                channels_at: now,
                guide_at: now,
            },
        )
        .unwrap();

    let home = couch.connect("home");
    let solo = couch.connect("solo");
    let home_img = home.page("/api/profiles")["images"]
        .as_str()
        .unwrap()
        .to_owned();
    let solo_img = solo.page("/api/profiles")["images"]
        .as_str()
        .unwrap()
        .to_owned();

    // Nothing is fetched before anyone looks.
    assert_eq!(mock.state.pic_hits.load(Ordering::SeqCst), 0);

    // 1. Ten screens at once for the same channel = ONE outward request!
    mock.state.pic_delay_ms.store(80, Ordering::SeqCst);
    let url_small = format!("{home_img}live/ch-0000000000000001-s.jpg?t=1");
    let replies: Vec<_> = thread::scope(|scope| {
        let handles: Vec<_> = (0..10)
            .map(|_| {
                let path = url_small.clone();
                let couch_ref = &couch;
                scope.spawn(move || couch_ref.send("GET", &path, &[], None))
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });
    for reply in &replies {
        assert_eq!(reply.status, 200);
        assert_eq!(reply.headers["content-type"], "image/jpeg");
        // The address says of which moment it is, so a browser may keep it a while.
        assert_eq!(reply.headers["cache-control"], "private, max-age=60");
        assert_eq!(reply.bytes, jpeg_small);
    }
    assert_eq!(
        mock.state.pic_hits.load(Ordering::SeqCst),
        1,
        "10 concurrent screens must trigger only 1 upstream fetch"
    );
    mock.state.pic_delay_ms.store(0, Ordering::SeqCst);

    // Large size `-l.jpg` fetches with `large_picture` suffix (`""`).
    let large_reply = couch.send(
        "GET",
        &format!("{home_img}live/ch-0000000000000001-l.jpg?t=2"),
        &[],
        None,
    );
    assert_eq!(large_reply.status, 200);
    assert_eq!(large_reply.bytes, jpeg_large);

    // 2. When the source hangs after `fresh` expires, the old picture (<= stale) is still given!
    thread::sleep(Duration::from_millis(300));
    mock.state.pic_by_path.lock().unwrap().insert(
        "/pic/ch1?w=480&h=270".to_owned(),
        MockPicReply::Hang(Duration::from_secs(2)),
    );
    let stale_reply = couch.send(
        "GET",
        &format!("{home_img}live/ch-0000000000000001-s.jpg?t=3"),
        &[],
        None,
    );
    assert_eq!(stale_reply.status, 200);
    assert_eq!(stale_reply.bytes, jpeg_small);

    // 3. 404 is remembered (second request does NOT hit upstream).
    let hits_before_404 = mock.state.pic_hits.load(Ordering::SeqCst);
    assert_eq!(
        couch
            .send(
                "GET",
                &format!("{home_img}live/ch-0000000000000002-s.jpg"),
                &[],
                None,
            )
            .status,
        404
    );
    assert_eq!(
        mock.state.pic_hits.load(Ordering::SeqCst),
        hits_before_404 + 1
    );
    assert_eq!(
        couch
            .send(
                "GET",
                &format!("{home_img}live/ch-0000000000000002-s.jpg"),
                &[],
                None,
            )
            .status,
        404
    );
    assert_eq!(
        mock.state.pic_hits.load(Ordering::SeqCst),
        hits_before_404 + 1,
        "404 must be remembered without re-asking upstream"
    );

    // 4. Redirect -> 404; HTML -> 404; disallowed host -> 404 (0 hits); adult -> 404 (0 hits).
    assert_eq!(
        couch
            .send(
                "GET",
                &format!("{home_img}live/ch-0000000000000003-s.jpg"),
                &[],
                None,
            )
            .status,
        404
    );
    assert_eq!(
        couch
            .send(
                "GET",
                &format!("{home_img}live/ch-0000000000000004-s.jpg"),
                &[],
                None,
            )
            .status,
        404
    );
    let hits_before_blocked = mock.state.pic_hits.load(Ordering::SeqCst);
    assert_eq!(
        couch
            .send(
                "GET",
                &format!("{home_img}live/ch-0000000000000005-s.jpg"),
                &[],
                None,
            )
            .status,
        404
    );
    assert_eq!(
        couch
            .send(
                "GET",
                &format!("{home_img}live/ch-0000000000000006-s.jpg"),
                &[],
                None,
            )
            .status,
        404
    );
    // 5. Another household (`solo`) cannot see a picture or channel not in its own list!
    assert_eq!(
        couch
            .send(
                "GET",
                &format!("{solo_img}live/ch-0000000000000001-s.jpg"),
                &[],
                None,
            )
            .status,
        404
    );
    assert_eq!(
        solo.send(
            "POST",
            "/api/live/ch-0000000000000001/play?profile=solo",
            Some("{}"),
        )
        .status,
        404
    );
    assert_eq!(
        solo.send(
            "PUT",
            "/api/live/ch-0000000000000001/saved?profile=solo",
            None,
        )
        .status,
        404
    );
    assert_eq!(
        mock.state.pic_hits.load(Ordering::SeqCst),
        hits_before_blocked,
        "disallowed host, adult channel, and other household must never contact upstream"
    );
}

#[test]
fn stream_hosts_lock_blocks_film_keep_next_and_live_channel_fallback() {
    let couch = Couch::start_custom(|config, upstream, _| {
        config.stream_hosts = vec!["relay.example".to_owned()];

        let make_movie_source = |msid: &str, url: &str, bitrate: u64, size: u64| {
            json!({
                "Id": msid,
                "Type": "Default",
                "Container": "mkv",
                "Path": url,
                "Bitrate": bitrate,
                "Size": size,
                "RunTimeTicks": 60_000_000_000_i64,
                "MediaStreams": [
                    { "Type": "Video", "Index": 0, "Codec": "h264", "Width": 1920, "Height": 1080, "VideoRange": "SDR", "VideoRangeType": "SDR" },
                    { "Type": "Audio", "Index": 1, "Codec": "aac", "Language": "eng", "Channels": 2, "IsDefault": true }
                ],
                "aiostreams": {
                    "id": msid,
                    "release": format!("rel-{msid}"),
                    "addon": "Lantern",
                    "cached": true,
                    "resolution": "1080p",
                    "quality": "WEB-DL",
                    "encode": "AVC",
                    "size": size,
                    "mediaInfoQuality": "probe",
                    "languages": ["English"],
                    "type": "debrid"
                }
            })
        };

        let mut custom = upstream.custom_playback.lock().unwrap();
        // movie-30: ONLY a disallowed host -> must fail with `no_streams`.
        custom.insert(
            30,
            json!([make_movie_source(
                "d0000000000000000000000000000030",
                "https://direct.example/film30.mkv",
                20_000_000,
                5_000_000_000
            )]),
        );
        // movie-31: higher-bitrate disallowed host + lower-bitrate allowed host -> ONLY relay.example returned;
        // `/next` finds no second version because the disallowed host is dropped!
        custom.insert(
            31,
            json!([
                make_movie_source(
                    "d000000000000000000000000000031a",
                    "https://direct.example/film31-best.mkv",
                    30_000_000,
                    6_000_000_000
                ),
                make_movie_source(
                    "d000000000000000000000000000031b",
                    "https://relay.example/film31-ok.mkv",
                    12_000_000,
                    3_000_000_000
                )
            ]),
        );
        // movie-32: two allowed hosts + one disallowed host -> `/next` returns the second allowed host.
        custom.insert(
            32,
            json!([
                make_movie_source(
                    "d000000000000000000000000000032a",
                    "https://relay.example/film32-first.mkv",
                    20_000_000,
                    5_000_000_000
                ),
                make_movie_source(
                    "d000000000000000000000000000032b",
                    "https://direct.example/film32-bad.mkv",
                    18_000_000,
                    4_500_000_000
                ),
                make_movie_source(
                    "d000000000000000000000000000032c",
                    "https://relay.example/film32-second.mkv",
                    10_000_000,
                    2_500_000_000
                )
            ]),
        );

        let mut live_pb = upstream.custom_live_playback.lock().unwrap();
        live_pb.insert(
            "c9000000000000000000000000000001".to_owned(),
            json!({ "MediaSources": [{ "Id": "c9000000000000000000000000000001", "Type": "Default", "Path": "https://direct.example/live-bad.m3u8" }] }),
        );
        live_pb.insert(
            "c9000000000000000000000000000002".to_owned(),
            json!({ "MediaSources": [{ "Id": "c9000000000000000000000000000002", "Type": "Default", "Path": "https://relay.example/live-good.m3u8" }] }),
        );
    });

    let home = couch.connect("home");
    home.page("/api/profiles");
    // Ensure titles 30, 31, 32 are cached so `/api/play` can start them.
    for num in [30, 31, 32] {
        home.page(&format!("/api/title/movie-{num}?profile=home"));
    }

    // 1. Film with only disallowed host -> failed (`no_streams`), no stream ever returned.
    let play_blocked = home
        .send("POST", "/api/play/movie-30?profile=home", Some("{}"))
        .json();
    assert_eq!(play_blocked["status"], "failed");
    assert_eq!(play_blocked["reason"], "no_streams");
    assert!(play_blocked.get("stream").is_none());

    // 2. Film with disallowed + allowed -> returns ONLY relay.example; `/next` returns `none`.
    let play_mixed = home
        .send("POST", "/api/play/movie-31?profile=home", Some("{}"))
        .json();
    assert_eq!(play_mixed["status"], "ready");
    assert_eq!(play_mixed["stream"], "https://relay.example/film31-ok.mkv");
    let play_mixed_id = play_mixed["id"].as_str().unwrap();
    let next_none = home
        .send(
            "POST",
            &format!("/api/play/{play_mixed_id}/next?profile=home"),
            Some("{}"),
        )
        .json();
    assert_eq!(next_none["status"], "none");

    // 3. `keep` download on movie-30 (blocked) fails; on movie-31 (mixed) returns ONLY relay.example!
    let keep_blocked = home
        .send(
            "POST",
            "/api/play/movie-30?profile=home",
            Some(r#"{"keep": true}"#),
        )
        .json();
    assert_eq!(keep_blocked["status"], "failed");
    let keep_ok = home
        .send(
            "POST",
            "/api/play/movie-31?profile=home",
            Some(r#"{"keep": true}"#),
        )
        .json();
    assert_eq!(keep_ok["status"], "ready");
    assert_eq!(keep_ok["stream"], "https://relay.example/film31-ok.mkv");

    // 4. `next` on movie-32 skips the disallowed middle source and hands back the second relay.example source!
    let play32 = home
        .send("POST", "/api/play/movie-32?profile=home", Some("{}"))
        .json();
    assert_eq!(play32["status"], "ready");
    assert_eq!(play32["stream"], "https://relay.example/film32-first.mkv");
    let play32_id = play32["id"].as_str().unwrap();
    let next32 = home
        .send(
            "POST",
            &format!("/api/play/{play32_id}/next?profile=home"),
            Some("{}"),
        )
        .json();
    assert_eq!(next32["status"], "ready");
    assert_eq!(next32["stream"], "https://relay.example/film32-second.mkv");

    // 5. Live channel with two sources where the second is allowed -> skips source 0, returns source 1!
    let now = couch.refresher.library.store.clock_ms();
    let mut dual = make_channel(
        "ch-00000000000000a1",
        "NL",
        Some(1),
        "Dual Source TV",
        "general",
        None,
        false,
    );
    dual.sources = vec![
        "c9000000000000000000000000000001".to_owned(),
        "c9000000000000000000000000000002".to_owned(),
    ];
    let mut only_bad = make_channel(
        "ch-00000000000000a2",
        "NL",
        Some(2),
        "Bad Only TV",
        "general",
        None,
        false,
    );
    only_bad.sources = vec!["c9000000000000000000000000000001".to_owned()];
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
                channels: vec![dual, only_bad],
                aio_programs: HashMap::new(),
                channels_at: now,
                guide_at: now,
            },
        )
        .unwrap();

    let live_ok = home.send(
        "POST",
        "/api/live/ch-00000000000000a1/play?profile=home",
        Some("{}"),
    );
    assert_eq!(live_ok.status, 200);
    assert_eq!(
        live_ok.json(),
        json!({
            "id": "ch-00000000000000a1",
            "name": "Dual Source TV",
            "stream": "https://relay.example/live-good.m3u8",
            "source": 1,
            "sources": 2,
            "way": 0
        })
    );
    assert_eq!(
        home.send(
            "POST",
            "/api/live/ch-00000000000000a2/play?profile=home",
            Some("{}"),
        )
        .status,
        503
    );

    // 6. At most one log line per household per hour, counting all refusals; next hour emits a second line.
    let (lines_first_hour, refused_first_hour) = couch.playback.blocked_stream_stats("home");
    assert_eq!(lines_first_hour, 1);
    assert!(
        refused_first_hour >= 5,
        "expected >= 5 refusals, got {refused_first_hour}"
    );

    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_mins(61));
    assert_eq!(
        home.send(
            "POST",
            "/api/live/ch-00000000000000a2/play?profile=home",
            Some("{}"),
        )
        .status,
        503
    );
    let (lines_second_hour, refused_second_hour) = couch.playback.blocked_stream_stats("home");
    assert_eq!(lines_second_hour, 2);
    assert_eq!(refused_second_hour, refused_first_hour + 1);
}

/// Many people run their own stream proxy on a machine at home, without a public name.
#[test]
fn a_film_from_a_proxy_at_home_plays_once_the_settings_name_it() {
    let start = |named: &[&str]| {
        let couch = Couch::start_custom(|config, upstream, _| {
            config.stream_hosts = named.iter().map(|host| (*host).to_owned()).collect();
            let mut files = upstream.media_files.lock().unwrap();
            files.insert("/error".to_owned(), crate::common::notice_video(21_982));
            files.insert("/film".to_owned(), vec![0x1a; 2 * 1024 * 1024]);
            let source = |id: &str, url: &str, resolution: &str| {
                crate::make_aio_source(
                    id,
                    url,
                    true,
                    resolution,
                    &format!("Film.2024.{resolution}.mkv"),
                )
            };
            let mut films = upstream.custom_playback.lock().unwrap();
            // The best version is a notice: to know that, the service has to look into the file at home.
            films.insert(
                831,
                json!([
                    source(
                        "a8310000000000000000000000000001",
                        "http://192.168.1.50:8888/media/error",
                        "2160p"
                    ),
                    source(
                        "a8310000000000000000000000000002",
                        "http://192.168.1.50:8888/media/film",
                        "1080p"
                    ),
                ]),
            );
            films.insert(
                832,
                json!([source(
                    "a8320000000000000000000000000001",
                    "http://192.168.1.51:8888/media/film",
                    "1080p"
                )]),
            );
            films.insert(
                833,
                json!([source(
                    "a8330000000000000000000000000001",
                    "http://127.0.0.1:8888/media/film",
                    "1080p"
                )]),
            );
            upstream.custom_live_playback.lock().unwrap().insert(
                "c9000000000000000000000000000003".to_owned(),
                json!({ "MediaSources": [{
                    "Id": "c9000000000000000000000000000003",
                    "Type": "Default",
                    "Path": "http://192.168.1.50:8888/live.m3u8"
                }] }),
            );
        });
        let library = &couch.refresher.library;
        let machine = library.aio.api_root().trim_start_matches("http://");
        library.aio.set_test_routes(TestMediaRoutes {
            mock_cdn: None,
            mock_hosts: vec![("192.168.1.50".to_owned(), machine.parse().unwrap())],
            simulated_dns: Vec::new(),
        });
        let mut channel = make_channel(
            "ch-00000000000000a3",
            "NL",
            Some(1),
            "Home TV",
            "general",
            None,
            false,
        );
        channel.sources = vec!["c9000000000000000000000000000003".to_owned()];
        library
            .set_test_live_lineup(
                "home",
                StoredLiveLineup {
                    rules: LIVE_RULES,
                    clock: GuideClock::Utc,
                    config_hash: library.tv_guides.config_hash().to_owned(),
                    official_hash: library.tv_guides.official_hash(),
                    channels: vec![channel],
                    aio_programs: HashMap::new(),
                    channels_at: library.store.clock_ms(),
                    guide_at: library.store.clock_ms(),
                },
            )
            .unwrap();
        couch
    };
    let play = |device: &crate::common::Device<'_>, number: u32| {
        let path = format!("/api/play/movie-{number}?profile=home");
        device.send("POST", &path, Some("{}")).json()
    };
    let live = "/api/live/ch-00000000000000a3/play?profile=home";

    // Nobody named it: refused, and counted, so that the logbook can say why nothing plays.
    let couch = start(&[]);
    let home = couch.connect("home");
    assert_eq!(play(&home, 831)["reason"], "no_streams");
    assert_eq!(home.send("POST", live, Some("{}")).status, 503);
    let (lines, refused) = couch.playback.blocked_stream_stats("home");
    assert_eq!(lines, 1);
    assert!(refused >= 3, "{refused}");

    // Named: that machine, and no other one at home. Never this machine itself.
    let couch = start(&["192.168.1.50", "127.0.0.1"]);
    let home = couch.connect("home");
    let ready = play(&home, 831);
    assert_eq!(ready["status"], "ready", "{ready}");
    assert_eq!(ready["stream"], "http://192.168.1.50:8888/media/film");
    let watching = home.send("POST", live, Some("{}"));
    assert_eq!(watching.status, 200);
    assert_eq!(
        watching.json()["stream"],
        "http://192.168.1.50:8888/live.m3u8"
    );
    assert_eq!(play(&home, 832)["reason"], "no_streams");
    assert_eq!(play(&home, 833)["reason"], "no_streams");
}

#[test]
fn handmade_index_covers_all_twelve_kinds_and_300_channel_aio_guide_priority() {
    let mut channels = Vec::new();
    // One channel of every single one of the 12 `KINDS` in NL.
    for (idx, &kind_name) in LINEUP_KINDS.iter().enumerate() {
        let num = u32::try_from(idx + 1).unwrap();
        let mut channel = make_channel(
            &format!("ch-100000000000{num:04x}"),
            "NL",
            if kind_name == "events" {
                None
            } else {
                Some(num)
            },
            &format!("Kind {kind_name}"),
            kind_name,
            None,
            false,
        );
        if kind_name == "events" {
            channel.about = Some("Cup Final".to_owned());
            channel.starts_at = Some(5_000_000);
        }
        channels.push(channel);
    }
    // Add 350 more NL channels (numbers 100..450), 1 official NL channel, 1 adult NL channel,
    // 1 manually numbered IT channel (`Rai 1` = 1), and 1 saved DE channel.
    for offset in 0..350_u32 {
        let num = 100 + offset;
        channels.push(make_channel(
            &format!("ch-200000000000{num:04x}"),
            "NL",
            Some(num),
            &format!("Extra NL {num}"),
            "general",
            None,
            false,
        ));
    }
    channels.push(make_channel(
        "ch-3000000000000001",
        "NL",
        Some(50),
        "Official NL",
        "general",
        Some("OFF_NL_50"),
        false,
    ));
    channels.push(make_channel(
        "ch-3000000000000002",
        "NL",
        Some(51),
        "Adult NL",
        "other",
        None,
        true,
    ));
    channels.push(make_channel(
        "ch-4000000000000001",
        "IT",
        Some(1),
        "Rai 1",
        "general",
        None,
        false,
    ));
    channels.push(make_channel(
        "ch-5000000000000001",
        "DE",
        Some(1),
        "Saved German",
        "general",
        None,
        false,
    ));

    let index = HouseholdLiveIndex::build_with_resolver(
        "home",
        "NL",
        StoredLiveLineup {
            rules: LIVE_RULES,
            clock: GuideClock::Utc,
            config_hash: String::new(),
            official_hash: String::new(),
            channels,
            aio_programs: HashMap::new(),
            channels_at: 1000,
            guide_at: 1000,
        },
        |_, _| (false, None),
    );

    // Every single one of the 12 kinds is represented in display order; `all` excludes radio, events, nonstop.
    let page = index.query_list(
        "NL",
        "all",
        &LiveWindow::From(0),
        60,
        &[],
        &[],
        &OfficialEventsSnapshot::default(),
        &TvGuidesConfig::default(),
        1000,
        3_600_000,
    );
    let kind_names: Vec<&str> = page.kinds.iter().map(|entry| entry.kind).collect();
    let mut expected_kinds = vec!["all"];
    expected_kinds.extend_from_slice(&LINEUP_KINDS);
    assert_eq!(kind_names, expected_kinds);
    // 12 base - 3 apart + 350 extra + 1 official + 1 adult = 361 in `all`.
    assert_eq!(page.total, 361);
    // `number` lookup on radio finds it with `kind: "radio"`.
    let radio_num = u32::try_from(
        LINEUP_KINDS
            .iter()
            .position(|&kind| kind == "radio")
            .unwrap()
            + 1,
    )
    .unwrap();
    let radio_hit = index.query_list(
        "NL",
        "all",
        &LiveWindow::Number(radio_num),
        10,
        &[],
        &[],
        &OfficialEventsSnapshot::default(),
        &TvGuidesConfig::default(),
        1000,
        3_600_000,
    );
    assert_eq!(radio_hit.kind, "radio");
    assert_eq!(
        radio_hit.found,
        Some(FoundChannel {
            id: format!("ch-100000000000{radio_num:04x}"),
            index: 0,
        })
    );

    // AIOStreams guide selection: capped at 300; saved DE first, then manual IT `Rai 1`,
    // then NL by number; excludes official-guide NL channel, adult NL channel, and events!
    let mut countries = BTreeMap::new();
    countries.insert(
        "NL".to_owned(),
        CountryGuideConfig {
            events: Some("https://b.example/events/{start}".to_owned()),
            hosts: vec!["b.example".to_owned()],
            ..CountryGuideConfig::default()
        },
    );
    let mut it_numbers = BTreeMap::new();
    it_numbers.insert("Rai 1".to_owned(), 1);
    countries.insert(
        "IT".to_owned(),
        CountryGuideConfig {
            numbers: it_numbers,
            ..CountryGuideConfig::default()
        },
    );
    let cfg = TvGuidesConfig {
        countries,
        prefixes: BTreeMap::new(),
    };
    let selected = index.select_aio_guide_channels(&["ch-5000000000000001".to_owned()], &cfg);
    assert_eq!(selected.len(), AIO_GUIDE_CHANNELS_MAX);
    assert_eq!(
        selected[0].id, "ch-5000000000000001",
        "saved channel must go first"
    );
    assert_eq!(
        selected[1].id, "ch-4000000000000001",
        "manual number must go second"
    );
    assert!(
        selected
            .iter()
            .all(|channel| channel.id != "ch-3000000000000001"),
        "channel with official guide must not ask AIOStreams"
    );
    assert!(
        selected.iter().all(|channel| !channel.is_adult),
        "adult channels must not ask AIOStreams"
    );
    assert!(
        selected.iter().all(|channel| channel.kind != "events"),
        "events must not ask AIOStreams"
    );
}

#[test]
fn tv_guides_settings_file_and_stream_hosts_validation() {
    let dir = tempfile::tempdir().unwrap();
    let valid_path = dir.path().join("tv.json");
    std::fs::write(
        &valid_path,
        r#"{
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
        }"#,
    )
    .unwrap();
    let loaded = load_tv_guides_file(&valid_path).unwrap();
    assert_eq!(loaded.countries.len(), 2);
    assert_eq!(loaded.prefixes.len(), 2);

    // Oversized file (> 1 MB) is refused with a plain message.
    let huge_path = dir.path().join("huge.json");
    let huge_len = usize::try_from(TV_GUIDES_FILE_BYTES_MAX + 16).unwrap();
    std::fs::write(&huge_path, vec![b' '; huge_len]).unwrap();
    let huge_err = load_tv_guides_file(&huge_path).unwrap_err().to_string();
    assert!(huge_err.contains("1 MB"), "{huge_err}");

    // Unknown field is refused (`deny_unknown_fields`).
    assert!(parse_tv_guides(r#"{"mystery": true}"#).is_err());

    // Logos only come from public names. Films may also come from a machine at home, when it is named.
    assert_eq!(
        parse_public_hosts("Relay.Example, cdn.relay.example", "COUCH_LOGO_HOSTS").unwrap(),
        ["relay.example", "cdn.relay.example"]
    );
    assert_eq!(
        parse_stream_hosts(
            "Relay.Example, 192.168.1.50, NAS.local., nas, films.home.arpa, 100.100.1.2"
        )
        .unwrap(),
        [
            "relay.example",
            "192.168.1.50",
            "nas.local",
            "nas",
            "films.home.arpa",
            "100.100.1.2"
        ]
    );
    for bad in ["relay.local", "nas", "192.168.1.50"] {
        assert!(
            parse_public_hosts(bad, "COUCH_LOGO_HOSTS").is_err(),
            "{bad}"
        );
    }
    for bad in [
        "",
        "localhost",
        "films.localhost",
        "127.0.0.1",
        "0.0.0.0",
        "169.254.169.254",
        "8.8.8.8",
        "0x7f000001",
        "2130706433",
        "127.1",
        "https://relay.example",
        "nas:8080",
        "nas lan",
        "-nas",
    ] {
        assert!(
            parse_public_hosts(bad, "COUCH_LOGO_HOSTS").is_err(),
            "{bad}"
        );
        assert!(parse_stream_hosts(bad).is_err(), "{bad}");
    }
}

#[test]
fn live_pictures_cap_concurrency_at_eight_and_reject_oversized_and_expired_stale() {
    let mock = MockTvServer::start();
    let mut official_rows = Vec::new();
    let mut channels = Vec::new();
    {
        let mut pics = mock.state.pic_by_path.lock().unwrap();
        for num in 1..=12_u32 {
            let off_id = format!("OFF_{num}");
            let path = format!("/pic/c{num}?w=480&h=270");
            pics.insert(
                path,
                MockPicReply::Jpeg(tiny_jpeg(u8::try_from(num).unwrap())),
            );
            official_rows.push(json!({
                "id": off_id,
                "name": format!("Chan {num}"),
                "logicalChannelNumber": num,
                "imageStream": { "full": format!("http://pic.example/pic/c{num}") }
            }));
            channels.push(make_channel(
                &format!("ch-c00000000000{num:04x}"),
                "NL",
                Some(num),
                &format!("Chan {num}"),
                "general",
                Some(&off_id),
                false,
            ));
        }
        // Channel 13 returns > 1 MB JPEG -> must be refused with 404.
        let mut huge = tiny_jpeg(99);
        huge.resize(1_048_576 + 1024, 0x20);
        pics.insert("/pic/huge?w=480&h=270".to_owned(), MockPicReply::Jpeg(huge));
        official_rows.push(json!({
            "id": "OFF_HUGE",
            "name": "Huge",
            "logicalChannelNumber": 13,
            "imageStream": { "full": "http://pic.example/pic/huge" }
        }));
        channels.push(make_channel(
            "ch-c00000000000000d",
            "NL",
            Some(13),
            "Huge",
            "general",
            Some("OFF_HUGE"),
            false,
        ));
    }
    *mock.state.channels_body.lock().unwrap() = serde_json::to_vec(&official_rows).unwrap();

    let mut countries = BTreeMap::new();
    countries.insert(
        "NL".to_owned(),
        CountryGuideConfig {
            channels: Some("http://guide-a.example/v2/channels".to_owned()),
            events: None,
            event_hours: 6,
            small_picture: "?w=480&h=270".to_owned(),
            large_picture: String::new(),
            hosts: vec!["guide-a.example".to_owned(), "pic.example".to_owned()],
            ..CountryGuideConfig::default()
        },
    );
    let couch = Couch::start_custom(|config, _, _| {
        config.tv_guides = TvGuidesConfig {
            countries,
            prefixes: BTreeMap::new(),
        };
    });
    attach_mock_routes(&couch, mock.addr);
    couch.refresher.images.live_pictures.set_test_timings(
        Duration::from_millis(80),
        Duration::from_millis(200),
        Duration::from_secs(5),
        Duration::from_millis(150),
    );
    assert!(couch.refresher.library.refresh_tv_guides());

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
                channels,
                aio_programs: HashMap::new(),
                channels_at: now,
                guide_at: now,
            },
        )
        .unwrap();

    let home = couch.connect("home");
    let home_img = home.page("/api/profiles")["images"]
        .as_str()
        .unwrap()
        .to_owned();

    // 1. 12 distinct live pictures fetched simultaneously -> at most 8 outward requests in flight!
    mock.state.pic_delay_ms.store(60, Ordering::SeqCst);
    let statuses: Vec<u16> = thread::scope(|scope| {
        let handles: Vec<_> = (1..=12_u32)
            .map(|num| {
                let path = format!("{home_img}live/ch-c00000000000{num:04x}-s.jpg");
                let couch_ref = &couch;
                scope.spawn(move || couch_ref.send("GET", &path, &[], None).status)
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });
    assert!(statuses.iter().all(|&status| status == 200), "{statuses:?}");
    let peak = mock.state.pic_peak_in_flight.load(Ordering::SeqCst);
    assert!(
        (1..=8).contains(&peak),
        "peak concurrent outward picture requests must be 1..=8, got {peak}"
    );
    mock.state.pic_delay_ms.store(0, Ordering::SeqCst);

    // 2. Picture larger than 1 MB is refused with 404.
    assert_eq!(
        couch
            .send(
                "GET",
                &format!("{home_img}live/ch-c00000000000000d-s.jpg"),
                &[],
                None,
            )
            .status,
        404
    );

    // 3. Once stale window (200 ms) has elapsed and upstream fails, returns 404.
    thread::sleep(Duration::from_millis(240));
    mock.state
        .pic_by_path
        .lock()
        .unwrap()
        .insert("/pic/c1?w=480&h=270".to_owned(), MockPicReply::ServerError);
    assert_eq!(
        couch
            .send(
                "GET",
                &format!("{home_img}live/ch-c000000000000001-s.jpg"),
                &[],
                None,
            )
            .status,
        404
    );
}

#[test]
fn live_refresh_cadence_uses_two_hours_with_events_and_immediate_on_settings_change() {
    let couch = Couch::start();
    let owner = Aio::owner("home");
    let now = couch.refresher.library.store.clock_ms();

    // Seed lineup WITHOUT events.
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
                    "Regular TV",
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

    // After 3 hours without events: channel list is NOT re-fetched (6h cadence).
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_hours(3));
    let before = couch
        .upstream
        .aio_asked()
        .into_iter()
        .filter(|req| req.contains("/LiveTv/Channels?"))
        .count();
    couch.refresher.library.refresh_live_tv(&owner).unwrap();
    let after = couch
        .upstream
        .aio_asked()
        .into_iter()
        .filter(|req| req.contains("/LiveTv/Channels?"))
        .count();
    assert_eq!(
        after, before,
        "without events, 3h must not re-fetch channels"
    );

    // Seed lineup WITH an event channel at current clock.
    let now_events = couch.refresher.library.store.clock_ms();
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
                    "ch-0000000000000002",
                    "NL",
                    None,
                    "Match Day",
                    "events",
                    None,
                    false,
                )],
                aio_programs: HashMap::new(),
                channels_at: now_events,
                guide_at: now_events,
            },
        )
        .unwrap();

    // After 2h05m WITH events: channel list IS re-fetched (2h cadence)!
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_mins(125));
    let before_ev = couch
        .upstream
        .aio_asked()
        .into_iter()
        .filter(|req| req.contains("/LiveTv/Channels?"))
        .count();
    couch.refresher.library.refresh_live_tv(&owner).unwrap();
    let after_ev = couch
        .upstream
        .aio_asked()
        .into_iter()
        .filter(|req| req.contains("/LiveTv/Channels?"))
        .count();
    assert!(
        after_ev > before_ev,
        "with events, 2h05m must re-fetch channels"
    );

    // Changing settings fingerprint (different `config_hash`) triggers immediate refresh!
    let now_cfg = couch.refresher.library.store.clock_ms();
    couch
        .refresher
        .library
        .set_test_live_lineup(
            "home",
            StoredLiveLineup {
                rules: LIVE_RULES,
                clock: GuideClock::Utc,
                config_hash: "stale-settings-fingerprint".to_owned(),
                official_hash: couch.refresher.library.tv_guides.official_hash(),
                channels: vec![make_channel(
                    "ch-0000000000000001",
                    "NL",
                    Some(1),
                    "Regular TV",
                    "general",
                    None,
                    false,
                )],
                aio_programs: HashMap::new(),
                channels_at: now_cfg,
                guide_at: now_cfg,
            },
        )
        .unwrap();
    assert!(
        couch
            .refresher
            .library
            .live_tv_needs_immediate_refresh("home")
    );
    let before_cfg = couch
        .upstream
        .aio_asked()
        .into_iter()
        .filter(|req| req.contains("/LiveTv/Channels?"))
        .count();
    couch.refresher.library.refresh_live_tv(&owner).unwrap();
    let after_cfg = couch
        .upstream
        .aio_asked()
        .into_iter()
        .filter(|req| req.contains("/LiveTv/Channels?"))
        .count();
    assert!(
        after_cfg > before_cfg,
        "changed tv.json settings fingerprint must trigger immediate channel refresh"
    );
}

#[cfg(target_os = "linux")]
fn process_rss_kb() -> u32 {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:")
            && let Some(num) = rest.split_whitespace().next()
            && let Ok(kilobytes) = num.parse::<u32>()
        {
            return kilobytes;
        }
    }
    0
}

#[test]
#[ignore = "run in --release to measure 12,000-channel latency (< 5 ms) and memory (< 60 MB)"]
fn benchmark_twelve_thousand_channels_latency_and_memory() {
    let rss_before_kb = process_rss_kb();
    let now_ms = 1_798_515_000_000_i64;
    let countries = ["NL", "BE", "DE", "GB", "FR", "ES", "IT", "US", "TR", "ZZ"];
    let mut channels = Vec::with_capacity(12_000);
    let mut official_programs: HashMap<String, couch::tv_guides::CountryPrograms> = HashMap::new();

    for idx in 0..12_000_u32 {
        let list = countries[usize::try_from(idx).unwrap() % countries.len()];
        let kind = LINEUP_KINDS[usize::try_from(idx).unwrap() % LINEUP_KINDS.len()];
        let off_id = if idx < 1500 {
            Some(format!("{list}_{idx:04}"))
        } else {
            None
        };
        let mut channel = make_channel(
            &format!("ch-{idx:016x}"),
            list,
            if kind == "events" {
                None
            } else {
                Some(idx / 10 + 1)
            },
            &format!("{list} Broadcast Channel {idx}"),
            kind,
            off_id.as_deref(),
            false,
        );
        channel.logo = Some((format!("c100000000000000{idx:016x}"), format!("tag-{idx}")));
        channel.sources.push(format!("a200000000000000{idx:016x}"));
        if kind == "events" {
            channel.about = Some("Championship Round 12".to_owned());
            channel.starts_at = Some(now_ms + 3_600_000);
        }
        if let Some(official) = off_id {
            let mut progs = Vec::with_capacity(12);
            for slot in -2_i64..10 {
                progs.push(Programme {
                    name: format!("Show {idx} Slot {slot}"),
                    episode: Some(format!("Episode {}", (slot + 5))),
                    synopsis: None,
                    start_ms: now_ms + slot * 1_800_000,
                    end_ms: now_ms + (slot + 1) * 1_800_000,
                });
            }
            official_programs
                .entry(list.to_owned())
                .or_default()
                .insert(official, progs);
        }
        channels.push(channel);
    }

    let mut aio_programs = HashMap::new();
    for idx in 1500..1800_u32 {
        let mut progs = Vec::with_capacity(8);
        for slot in -1_i64..7 {
            progs.push(Programme {
                name: format!("AIO Show {idx} Slot {slot}"),
                episode: None,
                synopsis: Some("Short fallback overview text.".to_owned()),
                start_ms: now_ms + slot * 1_800_000,
                end_ms: now_ms + (slot + 1) * 1_800_000,
            });
        }
        aio_programs.insert(format!("ch-{idx:016x}"), progs);
    }

    let stored = StoredLiveLineup {
        rules: LIVE_RULES,
        clock: GuideClock::Utc,
        config_hash: "bench".to_owned(),
        official_hash: "bench".to_owned(),
        channels,
        aio_programs,
        channels_at: now_ms,
        guide_at: now_ms,
    };
    let pic_hosts = vec!["pic.example".to_owned()];
    let index = Arc::new(HouseholdLiveIndex::build_with_resolver(
        "home",
        "NL",
        stored,
        |_, official_id| {
            (
                false,
                Some(couch::tv_guides::LivePictureTarget {
                    base_url: format!("https://pic.example/img/{official_id}"),
                    small_suffix: "?w=480&h=270".to_owned(),
                    large_suffix: String::new(),
                    hosts: pic_hosts.clone(),
                }),
            )
        },
    ));
    let events =
        OfficialEventsSnapshot::from_programs(official_programs, HashMap::new(), HashMap::new());
    let rss_after_kb = process_rss_kb();
    let rss_delta_mb = f64::from(rss_after_kb.saturating_sub(rss_before_kb)) / 1024.0;
    let total_rss_mb = f64::from(rss_after_kb) / 1024.0;

    let mut cfg = TvGuidesConfig::default();
    cfg.countries.insert(
        "NL".to_owned(),
        CountryGuideConfig {
            events: Some("https://b.example/events/{start}".to_owned()),
            hosts: vec!["b.example".to_owned()],
            ..CountryGuideConfig::default()
        },
    );

    // Warm up once, then measure 200 iterations of 60-card query + JSON serialization.
    let _warm = index.query_list(
        "NL",
        "all",
        &LiveWindow::From(0),
        60,
        &[],
        &[],
        &events,
        &cfg,
        now_ms,
        3_600_000,
    );
    let iterations = 200_u32;
    let mut best = Duration::MAX;
    let mut worst = Duration::ZERO;
    let mut total_bytes = 0_usize;
    let started_all = Instant::now();
    for iter in 0..iterations {
        let from = usize::try_from(iter % 10).unwrap() * 60;
        let started = Instant::now();
        let page = index.query_list(
            "NL",
            "all",
            &LiveWindow::From(from),
            60,
            &[],
            &[],
            &events,
            &cfg,
            now_ms,
            3_600_000,
        );
        let bytes = serde_json::to_vec(&page).unwrap();
        let elapsed = started.elapsed();
        best = best.min(elapsed);
        worst = worst.max(elapsed);
        total_bytes = bytes.len();
    }
    let avg_ms = started_all.elapsed().as_secs_f64() * 1000.0 / f64::from(iterations);
    let worst_ms = worst.as_secs_f64() * 1000.0;
    let best_ms = best.as_secs_f64() * 1000.0;

    eprintln!(
        "BENCH 12,000 channels: 60-card query+JSON avg={avg_ms:.3} ms (best={best_ms:.3} ms, worst={worst_ms:.3} ms, payload={total_bytes} B); index+events RSS delta={rss_delta_mb:.2} MB (process VmRSS={total_rss_mb:.2} MB)"
    );
    assert!(
        avg_ms < 5.0,
        "average 60-card answer took {avg_ms:.3} ms (budget < 5 ms)"
    );
    assert!(
        rss_delta_mb < 60.0,
        "index RSS delta {rss_delta_mb:.2} MB exceeded 60 MB budget"
    );
}
