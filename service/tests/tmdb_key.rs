//! Where the key for TMDB comes from, whose it is, and that it never shows anywhere.
#[expect(dead_code, reason = "the other suites use the rest of it")]
mod common;

use std::{
    fmt::Write as _,
    net::SocketAddr,
    path::Path,
    process::Command,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use common::Couch;
use couch::{
    config::{Household, Secret},
    tmdb::KeyTrouble,
};
use serde_json::{Value, json};

const HOME: &str = "Basic dXVpZC1ob21lOnByZXRlbmQtcGFzc3dvcmQtNw==";
const SHORT: &str = "0123456789abcdef0123456789abcdef";
const OTHER_SHORT: &str = "fedcba9876543210fedcba9876543210";
const LONG: &str = "eyJwcmV0ZW5k.long-token_of-home";
const OWN: &str = "pretend-tmdb-token";

/// Addresses, each with the `authorization` header that came along.
type Asked = Vec<(String, String)>;

#[derive(Default)]
struct Told {
    /// What the households `home` and `solo` have in AIOStreams. `None`: it does not say.
    home: Mutex<Option<Value>>,
    solo: Mutex<Option<Value>>,
    user_reads: Mutex<usize>,
    /// What TMDB was asked.
    asked: Mutex<Asked>,
    /// Keys that TMDB refuses.
    refused: Mutex<Vec<String>>,
    tmdb_is_down: Mutex<bool>,
}

struct Front {
    told: Arc<Told>,
    aio: SocketAddr,
    tmdb: String,
}

/// Stands before the two pretend servers of `common`, and adds keys to what they know.
async fn front(State(front): State<Arc<Front>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path().to_owned();
    let whole = parts.uri.path_and_query().unwrap().to_string();
    let sign = parts
        .headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let told = &front.told;
    if path == "/api/v1/user" {
        *told.user_reads.lock().unwrap() += 1;
        let is_home = sign == HOME;
        let keys = if is_home { &told.home } else { &told.solo };
        let Some(mut user) = keys.lock().unwrap().clone() else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        user["services"] = json!([]);
        user["profiles"] = json!([{ "id": "", "name": "Ann" }]);
        return Json(json!({ "success": true, "data": { "userData": user } })).into_response();
    }
    let to = if path.starts_with("/3/") {
        told.asked
            .lock()
            .unwrap()
            .push((whole.clone(), sign.clone()));
        if *told.tmdb_is_down.lock().unwrap() {
            return StatusCode::BAD_GATEWAY.into_response();
        }
        let refused = told.refused.lock().unwrap().clone();
        if refused
            .iter()
            .any(|key| whole.contains(key) || sign.contains(key))
        {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        format!("{}{whole}", front.tmdb)
    } else {
        format!("http://{}{whole}", front.aio)
    };
    let bytes = to_bytes(body, 1 << 20).await.unwrap().to_vec();
    let mut onward = ureq::http::Request::builder().method(parts.method).uri(to);
    for (name, value) in &parts.headers {
        if name != header::HOST && name != header::CONTENT_LENGTH {
            onward = onward.header(name, value);
        }
    }
    let answer = tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .allow_non_standard_methods(true)
            .build()
            .into();
        let mut reply = if bytes.is_empty() {
            agent.run(onward.body(()).unwrap())
        } else {
            agent.run(onward.body(bytes).unwrap())
        }
        .unwrap();
        let kind = reply.headers().get(header::CONTENT_TYPE).cloned();
        let body = reply
            .body_mut()
            .with_config()
            .limit(1 << 26)
            .read_to_vec()
            .unwrap();
        (reply.status(), kind, body)
    })
    .await
    .unwrap();
    let mut response = Response::new(Body::from(answer.2));
    *response.status_mut() = answer.0;
    if let Some(kind) = answer.1 {
        response.headers_mut().insert(header::CONTENT_TYPE, kind);
    }
    response
}

/// A Couch without a key of its own, unless `own` says so. `households`: how many of `home` and `solo` it has.
fn start(told: &Arc<Told>, own: &str, households: usize) -> Couch {
    Couch::start_custom(|config, _, aio| {
        let state = Arc::new(Front {
            told: Arc::clone(told),
            aio,
            tmdb: config.tmdb_url.trim_end_matches("/3").to_owned(),
        });
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                    let router = Router::new().fallback(front).with_state(state);
                    axum::serve(listener, router).await.unwrap();
                });
        });
        config.aio_url = format!("http://{address}/jellyfin");
        config.tmdb_url = format!("http://{address}/3");
        config.tmdb_token = Secret::new(own);
        config.households.truncate(households);
        config.look_ahead_enabled = false;
    })
}

fn told(home: Option<Value>, solo: Option<Value>) -> Arc<Told> {
    Arc::new(Told {
        home: Mutex::new(home),
        solo: Mutex::new(solo),
        ..Told::default()
    })
}

fn look(couch: &Couch) -> bool {
    couch.refresher.library.refresh_tmdb_key().unwrap()
}

/// Asks TMDB two things, one with a `?` in its address and one without. Gives what TMDB saw of it.
fn ask(couch: &Couch, told: &Told) -> Asked {
    told.asked.lock().unwrap().clear();
    let tmdb = &couch.refresher.library.tmdb;
    drop(tmdb.languages());
    drop(tmdb.trending_week());
    drop(tmdb.search("lamp", "en"));
    told.asked.lock().unwrap().clone()
}

fn trouble(couch: &Couch) -> Option<KeyTrouble> {
    couch.refresher.library.tmdb.key_trouble()
}

#[test]
fn a_key_of_its_own_wins_and_no_household_is_asked_for_one() {
    let told = told(
        Some(json!({ "tmdbAccessToken": LONG, "tmdbApiKey": SHORT })),
        Some(json!({ "tmdbApiKey": OTHER_SHORT })),
    );
    let couch = start(&told, OWN, 2);
    assert!(!look(&couch));
    assert_eq!(*told.user_reads.lock().unwrap(), 0);
    let asked = ask(&couch, &told);
    assert!(!asked.is_empty());
    for (address, sign) in asked {
        assert_eq!(sign, format!("Bearer {OWN}"));
        assert!(!address.contains("api_key"), "{address}");
    }
    assert_eq!(trouble(&couch), None);
}

#[test]
fn the_access_token_of_the_household_comes_before_its_short_key() {
    let told = told(
        Some(json!({ "tmdbAccessToken": format!(" {LONG}\n"), "tmdbApiKey": SHORT })),
        None,
    );
    let couch = start(&told, "", 1);
    assert!(look(&couch));
    for (address, sign) in ask(&couch, &told) {
        assert_eq!(sign, format!("Bearer {LONG}"));
        assert!(!address.contains("api_key"), "{address}");
    }

    // An empty box is no token, and a short key goes in the address, never in the header.
    *told.home.lock().unwrap() = Some(json!({ "tmdbAccessToken": "", "tmdbApiKey": SHORT }));
    assert!(look(&couch));
    let asked = ask(&couch, &told);
    assert!(asked.len() >= 2, "{asked:?}");
    for (address, sign) in &asked {
        assert_eq!(sign, "");
        assert_eq!(address.matches(&format!("api_key={SHORT}")).count(), 1);
        assert_eq!(address.matches('?').count(), 1, "{address}");
    }
    assert!(couch.refresher.library.tmdb.languages().is_ok());

    // The long token in the box of the short key.
    *told.home.lock().unwrap() = Some(json!({ "tmdbApiKey": LONG }));
    assert!(look(&couch));
    assert_eq!(ask(&couch, &told)[0].1, format!("Bearer {LONG}"));
}

#[test]
fn odd_values_are_no_key_and_never_reach_an_address() {
    for odd in [
        json!({}),
        json!({ "tmdbAccessToken": null, "tmdbApiKey": null }),
        json!({ "tmdbAccessToken": 7, "tmdbApiKey": ["x"] }),
        json!({ "tmdbApiKey": "abc&append_to_response=x" }),
        json!({ "tmdbAccessToken": "two words\r\nx-other: 1" }),
        json!({ "tmdbApiKey": "a".repeat(5000) }),
    ] {
        let told = told(Some(odd), None);
        let couch = start(&told, "", 1);
        assert!(!look(&couch));
        assert!(ask(&couch, &told).is_empty());
        assert_eq!(trouble(&couch), Some(KeyTrouble::Missing));
    }
}

#[test]
fn the_key_of_one_household_is_never_used_for_another() {
    for (home, solo, expected) in [
        (
            json!({ "tmdbApiKey": SHORT }),
            json!({ "tmdbApiKey": OTHER_SHORT }),
            KeyTrouble::Differs,
        ),
        (
            json!({ "tmdbApiKey": SHORT }),
            json!({}),
            KeyTrouble::Differs,
        ),
        (
            json!({}),
            json!({ "tmdbApiKey": SHORT }),
            KeyTrouble::Differs,
        ),
        (json!({}), json!({}), KeyTrouble::Missing),
    ] {
        let told = told(Some(home), Some(solo));
        let couch = start(&told, "", 2);
        assert!(!look(&couch));
        assert_eq!(trouble(&couch), Some(expected));
        assert!(ask(&couch, &told).is_empty());
    }

    // As long as one of them cannot be read, nobody knows whether it is theirs too.
    let told = told(Some(json!({ "tmdbApiKey": SHORT })), None);
    let couch = start(&told, "", 2);
    assert!(!look(&couch));
    assert_eq!(trouble(&couch), Some(KeyTrouble::Unread));
    assert!(ask(&couch, &told).is_empty());

    // The same key in both is the key of both.
    *told.solo.lock().unwrap() = Some(json!({ "tmdbApiKey": SHORT }));
    assert!(look(&couch));
    assert!(!ask(&couch, &told).is_empty());
    assert_eq!(trouble(&couch), None);

    // AIOStreams away for a moment: as it was.
    *told.solo.lock().unwrap() = None;
    assert!(!look(&couch));
    assert!(!ask(&couch, &told).is_empty());

    // One of them takes another key: nobody's is used any more.
    *told.solo.lock().unwrap() = Some(json!({ "tmdbApiKey": OTHER_SHORT }));
    look(&couch);
    assert!(ask(&couch, &told).is_empty());
}

#[test]
fn a_household_without_a_password_does_not_count_yet() {
    let told = told(Some(json!({ "tmdbApiKey": SHORT })), None);
    let mut couch = start(&told, "", 1);
    couch.config.households.push(Household {
        label: "later".to_owned(),
        user: Secret::new("uuid-later"),
        password: None,
        user_agent: None,
        live_tv_only_on: None,
    });
    couch.restart();
    couch.refresher.tick().unwrap();
    assert!(!ask(&couch, &told).is_empty());

    // From the very round after it got one, the key has to be its key too.
    let keep = &couch.refresher.library.keep;
    keep.save_password("later", &Secret::new("pretend-password-9"))
        .unwrap();
    *told.solo.lock().unwrap() = Some(json!({ "tmdbApiKey": OTHER_SHORT }));
    couch.refresher.tick().unwrap();
    assert_eq!(trouble(&couch), Some(KeyTrouble::Differs));
    assert!(ask(&couch, &told).is_empty());
}

#[test]
fn a_changed_or_removed_key_needs_no_restart() {
    let told = told(Some(json!({ "tmdbApiKey": SHORT })), None);
    let couch = start(&told, "", 1);
    // The round that Couch makes every few seconds looks by itself.
    couch.refresher.tick().unwrap();
    assert_eq!(trouble(&couch), None);
    assert!(
        told.asked
            .lock()
            .unwrap()
            .iter()
            .any(|(address, _)| address.contains(SHORT))
    );
    let reads = *told.user_reads.lock().unwrap();
    couch.refresher.tick().unwrap();
    assert!(
        *told.user_reads.lock().unwrap() <= reads + 1,
        "not every round"
    );

    *told.home.lock().unwrap() = Some(json!({ "tmdbApiKey": OTHER_SHORT }));
    assert!(look(&couch));
    assert!(!look(&couch), "the same key is no news");
    let asked = ask(&couch, &told);
    assert!(
        asked
            .iter()
            .all(|(address, _)| { address.contains(OTHER_SHORT) && !address.contains(SHORT) })
    );

    *told.home.lock().unwrap() = Some(json!({}));
    assert!(!look(&couch));
    assert!(ask(&couch, &told).is_empty());
    assert_eq!(trouble(&couch), Some(KeyTrouble::Missing));
}

#[test]
fn without_a_key_or_with_a_refused_one_couch_runs_and_says_what_to_do() {
    let told = told(Some(json!({})), None);
    let couch = start(&told, "", 1);
    couch.refresher.tick().unwrap();
    let device = couch.connect("home");
    let advice = |device: &common::Device<'_>| {
        let health = device.page("/api/health");
        assert_eq!(health["is_ok"], false);
        assert_eq!(health["tmdb"]["is_ok"], false);
        health["tmdb"]["last_error"].as_str().unwrap().to_owned()
    };
    let said = advice(&device);
    assert!(
        said.contains("AIOStreams") && said.contains("TMDB_READ_TOKEN"),
        "{said}"
    );
    device.page("/api/profiles");
    device.page("/api/home?profile=home");
    assert!(told.asked.lock().unwrap().is_empty());

    told.refused.lock().unwrap().push(SHORT.to_owned());
    *told.home.lock().unwrap() = Some(json!({ "tmdbApiKey": SHORT }));
    assert!(look(&couch));
    assert!(!ask(&couch, &told).is_empty());
    assert_eq!(trouble(&couch), Some(KeyTrouble::Refused));
    let said = advice(&device);
    assert!(
        said.contains("refuses") && said.contains("TMDB_READ_TOKEN"),
        "{said}"
    );
    // Reading the same key again does not make it a good one.
    assert!(!look(&couch));
    assert_eq!(trouble(&couch), Some(KeyTrouble::Refused));

    // TMDB takes it after all.
    told.refused.lock().unwrap().clear();
    ask(&couch, &told);
    assert_eq!(trouble(&couch), None);
    assert_eq!(device.page("/api/health")["tmdb"]["is_ok"], true);
}

fn files_with(folder: &Path, words: &[&str], found: &mut Vec<String>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files_with(&path, words, found);
        } else if let Ok(bytes) = std::fs::read(&path) {
            for word in words {
                if bytes
                    .windows(word.len())
                    .any(|part| part.eq_ignore_ascii_case(word.as_bytes()))
                {
                    found.push(format!("{} has {word}", path.display()));
                }
            }
        }
    }
}

const INSIDE: &str = "COUCH_TEST_KEY_STAYS_IN";

/// Runs itself once more, to read everything that Couch writes to its log.
#[test]
fn the_key_is_in_no_log_diary_error_database_or_answer() {
    if std::env::var_os(INSIDE).is_none() {
        let run = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "the_key_is_in_no_log_diary_error_database_or_answer",
                "--nocapture",
            ])
            .env(INSIDE, "1")
            .output()
            .unwrap();
        let log = format!(
            "{}{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        for key in [SHORT, OTHER_SHORT, LONG] {
            assert!(!log.contains(key), "the log has a key");
        }
        assert!(run.status.success(), "{log}");
        // It did say something, so there was a log to look in.
        assert!(log.contains("TMDB refuses the key"), "{log}");
        return;
    }
    let told = told(Some(json!({ "tmdbApiKey": SHORT })), None);
    let couch = start(&told, "", 1);
    couch.refresher.tick().unwrap();
    let device = couch.connect("home");
    couch.wait_for_all_rows("home");
    let mut answers = String::new();
    let mut read = |device: &common::Device<'_>| {
        for path in [
            "/api/health",
            "/api/profiles",
            "/api/home?profile=home",
            "/api/search?profile=home&q=lamp",
            "/api/titles/movie-77001?profile=home",
            "/api/title/movie-77001?profile=home",
            "/api/settings?profile=home",
            "/api/why?profile=home",
        ] {
            let reply = device.get(path);
            answers.push_str(&String::from_utf8_lossy(&reply.bytes));
            write!(answers, "{:?}", reply.headers).unwrap();
        }
    };
    read(&device);
    // Every way it can go wrong: refused, out of order, and nobody there.
    told.refused.lock().unwrap().push(SHORT.to_owned());
    let tmdb = &couch.refresher.library.tmdb;
    let mut errors = String::new();
    write!(errors, "{:?}", tmdb.languages().map(|_| ())).unwrap();
    read(&device);
    *told.tmdb_is_down.lock().unwrap() = true;
    *told.home.lock().unwrap() = Some(json!({ "tmdbAccessToken": LONG }));
    look(&couch);
    for outcome in [
        tmdb.languages().map(|_| ()),
        tmdb.trending_week().map(|_| ()),
    ] {
        write!(errors, "{outcome:?} {}", outcome.as_ref().unwrap_err()).unwrap();
    }
    read(&device);
    write!(errors, "{:?}", couch.refresher.library.tmdb.last_error()).unwrap();
    // A page may send back what it has seen in an error. The diary takes the key out.
    let words = format!("failed: https://x.example/3/a?b=1&api_key={SHORT} {LONG}");
    let sent = device.send(
        "POST",
        "/api/diary",
        Some(
            &json!({
                "app": {"build": "ab12cd", "view": "tv", "player": "avplay"},
                "trouble": {"screen": "home", "words": words}
            })
            .to_string(),
        ),
    );
    assert_eq!(sent.status, 200);
    couch.diary.flush();
    answers.push_str(&String::from_utf8_lossy(&sent.bytes));
    std::thread::sleep(Duration::from_millis(300));
    couch.diary.stop();
    for key in [SHORT, LONG] {
        assert!(!answers.contains(key), "an answer has a key");
        assert!(!errors.contains(key), "an error has a key");
    }
    let mut found = Vec::new();
    files_with(&couch.state_dir, &[SHORT, LONG], &mut found);
    assert!(found.is_empty(), "{found:?}");
}
