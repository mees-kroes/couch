//! The whole service, asked over HTTP as an app does, with pretend servers behind it.
mod common;

use std::{
    collections::{HashSet, VecDeque},
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

use common::{
    Couch, DOWN, Device, EXPIRED, FINE, LIMITED, NONSENSE, PASSWORD, ProbeMock, Reply, SLOW,
    SlowCloud, UPSTREAM_TOKEN, build_test_mkv, build_test_mp4, cues_to_dutch_vtt, synth_dialogue,
};
use couch::turns::Pace;
use serde_json::{Value, json};

fn words(list: &Value) -> Vec<String> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|word| word.as_str().unwrap().to_owned())
        .collect()
}

fn row<'page>(page: &'page Value, key: &str) -> Option<&'page Value> {
    page["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"]["key"] == key)
}

fn keys(page: &Value) -> Vec<String> {
    page["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["name"]["key"].as_str().unwrap().to_owned())
        .collect()
}

/// What the first person at home watched, is watching, or both.
fn watched() -> HashSet<String> {
    ["movie-1", "movie-2", "movie-3", "movie-4", "series-1000"]
        .map(ToOwned::to_owned)
        .into()
}

#[test]
fn home_has_the_rows_in_order_and_never_what_was_watched() {
    let couch = Couch::start();
    couch
        .refresher
        .library
        .ratings
        .refresh(&couch.refresher.library.store)
        .unwrap();
    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");
    let page = device.page("/api/home?profile=home");

    let order = keys(&page);
    let core: Vec<&str> = order
        .iter()
        .map(String::as_str)
        .filter(|key| {
            matches!(
                *key,
                "continue_watching"
                    | "for_you"
                    | "because_you_watched"
                    | "movie_tonight"
                    | "series_to_start"
                    | "streaming_in_country"
            )
        })
        .collect();
    assert!(
        core.starts_with(&[
            "continue_watching",
            "for_you",
            "because_you_watched",
            "movie_tonight",
            "series_to_start",
        ]),
        "{order:?}"
    );
    assert!(core.contains(&"streaming_in_country"), "{order:?}");
    // Hero picks the top Continue Watching title touched within 2 days; legacy `featured` stays empty.
    assert_eq!(
        page["hero"],
        json!({ "id": "series-1000", "from": "continue" })
    );
    assert!(words(&page["featured"]).is_empty());
    // The movie that is halfway, and the episode after the last one.
    assert_eq!(
        words(&row(&page, "continue_watching").unwrap()["titles"]),
        ["series-1000", "movie-4"]
    );
    assert_eq!(page["titles"]["movie-4"]["place"]["at"], 0.4);
    assert_eq!(
        page["titles"]["movie-4"]["length"],
        json!([{ "key": "time_left", "minutes": 60 }])
    );
    assert_eq!(page["has_all_rows"], true);
    let next = &page["titles"]["series-1000"];
    assert_eq!(
        (
            &next["place"]["episode"],
            &next["place"]["episode_name"],
            &next["place"]["still"]
        ),
        (&json!(5), &json!("Episode 5!"), &json!("still100005.jpg"))
    );
    assert!(page["titles"]["movie-4"]["place"].get("still").is_none());
    assert_eq!(
        next["length"],
        json!([{ "key": "duration", "minutes": 50 }, { "key": "episodes_left", "count": 4 }])
    );

    let mut held = HashSet::new();
    for row in page["rows"].as_array().unwrap().iter().skip(1) {
        let titles = words(&row["titles"]);
        let key = row["name"]["key"].as_str().unwrap();
        let max_len = if key == "because_you_watched" { 15 } else { 20 };
        assert!(
            (6..=max_len).contains(&titles.len()),
            "{key} had len {}",
            titles.len()
        );
        for id in &titles {
            assert!(!watched().contains(id), "{id} was watched");
            assert!(!page["titles"][id].is_null());
            assert_eq!(page["titles"][id]["is_out"], true, "{id}");
            assert!(held.insert(id.clone()), "{id} is there twice in {key}");
        }
    }
    let picks = words(&device.page("/api/pick?profile=home")["picks"]);
    assert!(picks.len() > 10 && picks.iter().all(|id| !watched().contains(id)));
    let similar = words(&device.page("/api/title/movie-60?profile=home")["similar"]);
    assert!(!similar.is_empty() && similar.iter().all(|id| !watched().contains(id)));
}

#[test]
fn something_watched_a_moment_ago_leaves_the_rows_at_once() {
    let couch = Couch::start();
    let device = couch.connect("home");
    let page = device.page("/api/home?profile=home");
    let shown = words(&row(&page, "for_you").unwrap()["titles"])
        .into_iter()
        .find(|id| id.starts_with("movie-"))
        .unwrap();
    let library = &couch.refresher.library;
    let mut watch = library.watch("home").unwrap().unwrap().body;
    let mut seen = watch.seen[0].clone();
    seen.title = couch::title::TitleId::parse(&shown).unwrap();
    watch.seen.push(seen);
    library.store.save_part("home", "watch", &watch).unwrap();
    assert!(
        !device
            .get("/api/home?profile=home")
            .text()
            .contains(&format!("\"{shown}\""))
    );
}

#[test]
fn without_history_the_rows_are_popular_and_say_so() {
    let couch = Couch::start();
    couch
        .refresher
        .library
        .ratings
        .refresh(&couch.refresher.library.store)
        .unwrap();
    let device = couch.connect("home");
    device.page("/api/home?profile=home-kids");
    couch.wait_for_all_rows("home-kids");
    let page = device.page("/api/home?profile=home-kids");
    let order = keys(&page);
    let core: Vec<&str> = order
        .iter()
        .map(String::as_str)
        .filter(|key| {
            matches!(
                *key,
                "movie_tonight" | "series_to_start" | "streaming_in_country"
            )
        })
        .collect();
    assert_eq!(
        core,
        ["movie_tonight", "series_to_start", "streaming_in_country"],
        "{order:?}"
    );
    assert!(!order.iter().any(|key| key.contains("you")), "{order:?}");
    assert_eq!(page["hero"]["from"], "pick");
    let hero_id = page["hero"]["id"].as_str().unwrap();
    assert_eq!(words(&page["featured"]), [hero_id]);
}

#[test]
fn titles_and_artwork_come_in_the_language_of_the_profile() {
    let couch = Couch::start();
    couch.refresher.library.refresh_languages().unwrap();
    let device = couch.connect("home");
    let english = device.page("/api/home?profile=home");
    assert_eq!(english["titles"]["movie-4"]["name"], "Movie 4");
    assert_eq!(
        english["titles"]["movie-4"]["art"]["card"],
        "titled000004.jpg"
    );

    let mut settings = device.page("/api/settings?profile=home");
    assert_eq!(
        settings,
        json!({
            "language": "en",
            "trailers": true,
            "ask_after": 3,
            "audio": ["original"],
            "subtitles": ["en"],
            "subtitles_on": true,
            "subtitle_size": "medium"
        })
    );
    assert!(settings.get("face").is_none());
    settings["language"] = json!("nl");
    settings["ask_after"] = json!(0);
    let saved = device.send(
        "PUT",
        "/api/settings?profile=home",
        Some(&settings.to_string()),
    );
    assert_eq!((saved.status, saved.json()), (200, settings.clone()));

    couch.wait_for_all_rows("home");
    let dutch = device.page("/api/home?profile=home");
    assert_eq!(dutch["language"], "nl");
    assert_eq!(dutch["titles"]["movie-4"]["name"], "Film 4");
    assert_eq!(dutch["titles"]["movie-4"]["synopsis"], "In het Nederlands.");
    assert_eq!(
        dutch["titles"]["movie-4"]["art"]["card"],
        "dutchwide000004.jpg"
    );
    assert_eq!(
        dutch["titles"]["series-1000"]["place"]["episode_name"],
        "Aflevering met naam 5!"
    );
    let because = row(&dutch, "because_you_watched").unwrap();
    assert!(
        because["name"]["values"]["title"]
            .as_str()
            .unwrap()
            .starts_with("Film "),
        "{because}"
    );
    let next = device.page("/api/next/series-1000?profile=home&season=1&episode=5");
    assert_eq!(
        (&next["next"]["episode"], &next["next"]["name"]),
        (&json!(6), &json!("Aflevering met naam 6!"))
    );
    assert_eq!(
        (&next["countdown_seconds"], &next["ask_after"]),
        (&json!(10), &json!(0))
    );
    assert!(device.page("/api/next/series-1000?profile=home&season=1&episode=8")["next"].is_null());

    // Everyone else keeps their own.
    assert_eq!(device.page("/api/home?profile=home-kids")["language"], "en");
    // French has nothing, so it is English.
    settings["language"] = json!("fr");
    assert_eq!(
        device
            .send(
                "PUT",
                "/api/settings?profile=home",
                Some(&settings.to_string())
            )
            .status,
        200
    );
    assert_eq!(
        device.page("/api/home?profile=home")["titles"]["movie-4"]["name"],
        "Movie 4"
    );
}

#[test]
fn settings_only_take_what_makes_sense() {
    let couch = Couch::start();
    let device = couch.connect("home");
    let good = json!({
        "language": "nl",
        "trailers": false,
        "ask_after": 10,
        "audio": ["nl", "original"],
        "subtitles": ["nl", "en"],
        "subtitles_on": false,
        "subtitle_size": "large",
        "face": { "animal": "fox", "colour": "warm-amber" }
    });
    for (name, value) in [
        ("language", json!("xx")),
        ("ask_after", json!(11)),
        ("ask_after", json!(-1)),
        ("audio", json!([])),
        ("audio", json!(["off"])),
        ("audio", json!(["nl", "nl"])),
        ("subtitles", json!(["original"])),
        ("subtitles_on", json!("no")),
        ("subtitle_size", json!("huge")),
        ("face", json!({ "animal": "Fox", "colour": "blue" })),
        (
            "face",
            json!({ "animal": "fox", "colour": "blue", "extra": 1 }),
        ),
        ("trailers", json!("no")),
        ("extra", json!(1)),
    ] {
        let mut bad = good.clone();
        bad[name] = value;
        assert_eq!(
            device
                .send("PUT", "/api/settings?profile=home", Some(&bad.to_string()))
                .status,
            400,
            "{bad}"
        );
    }
    let huge = format!("{{\"language\":\"{}\"}}", "n".repeat(100_000));
    assert!(matches!(
        device
            .send("PUT", "/api/settings?profile=home", Some(&huge))
            .status,
        400 | 413
    ));
    assert_eq!(device.page("/api/settings?profile=home")["trailers"], true);
    assert!(
        device.page("/api/profiles")["profiles"][0]["settings"]
            .get("face")
            .is_none()
    );
    assert_eq!(
        device
            .send("PUT", "/api/settings?profile=home", Some(&good.to_string()))
            .status,
        200
    );
    assert_eq!(device.page("/api/settings?profile=home"), good);
    assert_eq!(
        device.page("/api/profiles")["profiles"][0]["settings"]["face"],
        json!({ "animal": "fox", "colour": "warm-amber" })
    );

    // Per-show choices require a title known to this household, are kept per profile, and clear on `{}`.
    assert_eq!(
        device
            .send(
                "PUT",
                "/api/choice/series-1000?profile=home",
                Some(r#"{"audio":"nl"}"#)
            )
            .status,
        404
    );
    device.page("/api/title/series-1000?profile=home");
    assert_eq!(
        device.page("/api/choice/series-1000?profile=home"),
        json!({})
    );
    let choice = json!({ "audio": "nl", "subtitles_on": true, "subtitle": "en" });
    assert_eq!(
        device
            .send(
                "PUT",
                "/api/choice/series-1000?profile=home",
                Some(&choice.to_string())
            )
            .status,
        200
    );
    assert_eq!(device.page("/api/choice/series-1000?profile=home"), choice);
    assert_eq!(
        device.page("/api/choice/series-1000?profile=home-kids"),
        json!({})
    );
    assert_eq!(
        device
            .send(
                "PUT",
                "/api/choice/series-1000?profile=home",
                Some(r#"{"subtitle":"original"}"#)
            )
            .status,
        400
    );
    assert_eq!(
        device
            .send("PUT", "/api/choice/series-1000?profile=home", Some("{}"))
            .status,
        200
    );
    assert_eq!(
        device.page("/api/choice/series-1000?profile=home"),
        json!({})
    );
}

#[test]
fn one_household_never_sees_another() {
    let couch = Couch::start();
    let (home, solo) = (couch.connect("home"), couch.connect("solo"));
    let mut said = String::new();
    for path in [
        "/api/profiles",
        "/api/home?profile=home",
        "/api/saved?profile=home",
        "/api/health",
    ] {
        let reply = home.get(path);
        assert_eq!(reply.status, 200, "{path}");
        said.push_str(reply.text());
    }
    assert!(!said.contains("solo") && !said.contains("Bob"));

    let page = solo.page("/api/home?profile=solo");
    assert!(
        row(&page, "continue_watching").is_none(),
        "someone else's movie"
    );
    assert_eq!(
        words(&json!(
            solo.page("/api/profiles")["profiles"]
                .as_array()
                .unwrap()
                .iter()
                .map(|person| &person["id"])
                .collect::<Vec<_>>()
        )),
        ["solo"]
    );
    let health = solo.get("/api/health");
    assert!(!health.text().contains("home"), "{}", health.text());

    // Exactly the same answer for a profile elsewhere and for one that does not exist.
    for path in [
        "/api/home",
        "/api/saved",
        "/api/pick",
        "/api/settings",
        "/api/choice/series-1000",
        "/api/search",
        "/api/title/movie-4",
        "/api/next/series-1000",
        "/api/live",
    ] {
        let theirs = solo.get(&format!("{path}?profile=home&season=1&episode=1"));
        let nobody = solo.get(&format!("{path}?profile=nobody&season=1&episode=1"));
        assert_eq!(
            (theirs.status, theirs.text()),
            (404, r#"{"error":"unknown_profile"}"#),
            "{path}"
        );
        assert_eq!(
            (nobody.status, nobody.text()),
            (404, r#"{"error":"unknown_profile"}"#),
            "{path}"
        );
    }
    let settings = json!({
        "language": "nl",
        "trailers": false,
        "ask_after": 1,
        "audio": ["nl"],
        "subtitles": ["en"],
        "subtitles_on": true,
        "subtitle_size": "medium"
    })
    .to_string();
    assert_eq!(
        solo.send("PUT", "/api/settings?profile=home", Some(&settings))
            .status,
        404
    );
    assert_eq!(
        solo.send(
            "PUT",
            "/api/choice/series-1000?profile=home",
            Some(r#"{"audio":"nl"}"#)
        )
        .status,
        404
    );
    assert_eq!(
        solo.send("PUT", "/api/saved/movie-1?profile=home", None)
            .status,
        404
    );
    assert_eq!(
        solo.send("DELETE", "/api/saved/movie-5?profile=home", None)
            .status,
        404
    );
    assert_eq!(
        solo.send("DELETE", "/api/continue/movie-4?profile=home", None)
            .status,
        404
    );
    assert_eq!(home.page("/api/settings?profile=home")["trailers"], true);

    // The same title says nothing about someone else having watched it.
    let title = solo.page("/api/title/movie-1?profile=solo");
    assert_eq!(
        (&title["is_watched"], &title["is_saved"]),
        (&json!(false), &json!(false))
    );
    assert_eq!(
        home.page("/api/title/movie-1?profile=home")["is_watched"],
        true
    );
    // Upstream was asked for each history by name.
    assert!(
        couch
            .upstream
            .aio_asked()
            .iter()
            .filter(|asked| asked.contains("/AIOStreams/History"))
            .all(|asked| asked.contains("userId="))
    );
}

#[test]
fn a_profile_with_a_pin_stays_closed() {
    let couch = Couch::start();
    let device = couch.connect("home");
    let people = device.page("/api/profiles");
    assert_eq!(people["profiles"][2]["is_locked"], true);
    let reply = device.get("/api/home?profile=home-locked");
    assert_eq!(
        (reply.status, reply.text()),
        (403, r#"{"error":"locked_profile"}"#)
    );
}

#[test]
fn someone_hidden_in_aiostreams_is_marked_and_never_everybody() {
    let couch = Couch::start();
    let device = couch.connect("home");
    let marks = || {
        device.page("/api/profiles")["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|person| {
                (
                    person["id"].as_str().unwrap().to_owned(),
                    person["is_hidden"].as_bool().unwrap(),
                )
            })
            .collect::<Vec<_>>()
    };
    let expected = |own: bool, kids: bool| {
        vec![
            ("home".to_owned(), own),
            ("home-kids".to_owned(), kids),
            ("home-locked".to_owned(), false),
        ]
    };
    let hide = |people: &[&str]| {
        *couch.upstream.hidden_people.lock().unwrap() =
            people.iter().map(|&name| name.to_owned()).collect();
        couch.refresher.library.refresh_profiles("home").unwrap();
    };
    assert_eq!(marks(), expected(false, false));

    // The family's own account, that only holds the others together.
    hide(&[""]);
    assert_eq!(marks(), expected(true, false));

    // AIOStreams does not say it this time: it stays as it was.
    couch
        .upstream
        .is_user_api_down
        .store(true, Ordering::SeqCst);
    couch.refresher.library.refresh_profiles("home").unwrap();
    assert_eq!(marks(), expected(true, false));
    couch
        .upstream
        .is_user_api_down
        .store(false, Ordering::SeqCst);

    // Everybody who can be chosen is hidden: then nobody is.
    hide(&["", "kids"]);
    assert_eq!(marks(), expected(false, false));

    // A household of one is hidden at AIOStreams, and still there.
    let solo = couch.connect("solo");
    let alone = solo.page("/api/profiles");
    assert_eq!(alone["profiles"][0]["id"], "solo");
    assert_eq!(alone["profiles"][0]["is_hidden"], false);

    // Hidden is not closed: their page still opens for whoever has it open.
    hide(&["kids"]);
    assert_eq!(marks(), expected(false, true));
    assert_eq!(device.get("/api/home?profile=home-kids").status, 200);
}

#[test]
fn before_aiostreams_told_who_is_hidden_the_own_account_is() {
    let couch = Couch::start();
    couch
        .upstream
        .is_user_api_down
        .store(true, Ordering::SeqCst);
    let device = couch.connect("home");
    let people = device.page("/api/profiles");
    assert_eq!(people["profiles"][0]["is_hidden"], true);
    assert_eq!(people["profiles"][1]["is_hidden"], false);
    let solo = couch.connect("solo");
    assert_eq!(
        solo.page("/api/profiles")["profiles"][0]["is_hidden"],
        false
    );
}

#[test]
fn nothing_works_without_a_device_token() {
    let couch = Couch::start();
    let device = couch.connect("home");
    let calls = [
        ("GET", "/api/profiles"),
        ("GET", "/api/health"),
        ("GET", "/api/languages"),
        ("GET", "/api/home?profile=home"),
        ("GET", "/api/title/movie-1?profile=home"),
        (
            "GET",
            "/api/next/series-1000?profile=home&season=1&episode=1",
        ),
        ("GET", "/api/search?q=x&profile=home"),
        ("GET", "/api/saved?profile=home"),
        ("PUT", "/api/saved/movie-1?profile=home"),
        ("DELETE", "/api/saved/movie-1?profile=home"),
        ("DELETE", "/api/continue/movie-4?profile=home"),
        ("GET", "/api/pick?profile=home"),
        ("GET", "/api/settings?profile=home"),
        ("PUT", "/api/settings?profile=home"),
        ("GET", "/api/choice/series-1000?profile=home"),
        ("PUT", "/api/choice/series-1000?profile=home"),
        ("POST", "/api/play/movie-1?profile=home"),
        (
            "GET",
            "/api/play/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa?profile=home",
        ),
        (
            "DELETE",
            "/api/play/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa?profile=home",
        ),
        (
            "POST",
            "/api/play/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/choose?profile=home",
        ),
        (
            "POST",
            "/api/play/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/reject?profile=home",
        ),
        (
            "POST",
            "/api/play/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/check?profile=home",
        ),
        (
            "POST",
            "/api/play/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/report?profile=home",
        ),
        ("GET", "/api/subtitles/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        ("GET", "/api/live?profile=home"),
        ("PUT", "/api/live/ch-0123456789abcdef/saved?profile=home"),
        ("DELETE", "/api/live/ch-0123456789abcdef/saved?profile=home"),
        ("PUT", "/api/live/ch-0123456789abcdef/watched?profile=home"),
        ("POST", "/api/live/ch-0123456789abcdef/play?profile=home"),
    ];
    let almost = format!("{}0", device.header.strip_suffix(|_| true).unwrap());
    let almost = if almost == device.header {
        almost.replace('0', "1")
    } else {
        almost
    };
    for (method, path) in calls {
        for headers in [
            &[][..],
            &[("authorization", "Bearer x")],
            &[("authorization", almost.as_str())],
            &[("authorization", "")],
        ] {
            let body = (method != "GET").then_some("{}");
            let reply = couch.send(method, path, headers, body);
            assert_eq!(
                (reply.status, reply.text()),
                (401, r#"{"error":"unknown_device"}"#),
                "{method} {path}"
            );
        }
    }
    assert_eq!(device.get("/api/profiles").status, 200);
    let id = couch.refresher.library.keep.devices("home").unwrap()[0]
        .id
        .clone();
    assert!(
        couch
            .refresher
            .library
            .keep
            .remove_device("home", &id)
            .unwrap()
    );
    assert_eq!(device.get("/api/profiles").status, 401);
}

#[test]
fn play_ranks_files_groups_subtitles_and_reports_progress() {
    let couch = Couch::start();
    let home = couch.connect("home");
    let solo = couch.connect("solo");
    // Browsing never asks AIOStreams for streams.
    home.page("/api/home?profile=home");
    home.page("/api/home?profile=home-kids");
    home.page("/api/title/series-1000?profile=home");
    assert!(
        couch
            .upstream
            .aio_asked()
            .iter()
            .all(|asked| !asked.contains("PlaybackInfo"))
    );

    // Series needs season and episode; movie refuses them.
    assert_eq!(
        home.send("POST", "/api/play/series-1000?profile=home", Some("{}"))
            .status,
        400
    );
    assert_eq!(
        home.send(
            "POST",
            "/api/play/movie-1?profile=home",
            Some(r#"{"season":1,"episode":1}"#)
        )
        .status,
        400
    );

    // Play an episode of a show `home` watched before (`watched_before: true`).
    let reply = home.send(
        "POST",
        "/api/play/series-1000?profile=home",
        Some(r#"{"season":1,"episode":5}"#),
    );
    assert_eq!(reply.status, 200, "{}", reply.text());
    assert_no_secrets(&reply, "/api/play/series-1000");
    assert!(!reply.text().contains("SECRETNAME"));
    assert!(!reply.text().contains("rel-4k-hdr-secret-hash"));
    assert!(!reply.text().contains("fhd-netflix.mkv"));
    let body = reply.json();
    assert_eq!(body["status"], "ready");
    assert_eq!(body["watched_before"], true);
    assert_eq!(body["stream"], "https://cdn.example/4k-hdr.mkv");
    // Parts are sorted and translated to milliseconds.
    assert_eq!(
        body["parts"],
        json!([
            { "kind": "recap", "start_ms": 0, "end_ms": 10_000 },
            { "kind": "intro", "start_ms": 10_000, "end_ms": 95_000 },
            { "kind": "ads", "start_ms": 1_200_000, "end_ms": 1_230_000 },
            { "kind": "credits", "start_ms": 2_700_000, "end_ms": 2_880_000 },
            { "kind": "preview", "start_ms": 2_880_000, "end_ms": 2_910_000 },
        ])
    );
    // Unsafe, token-leaking and placeholder sources are gone.
    let groups = body["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0]["quality"], "4k");
    assert_eq!(groups[1]["quality"], "full_hd");
    assert_eq!(groups[0]["files"].as_array().unwrap().len(), 2);
    let best_id = groups[0]["files"][0]["id"].as_str().unwrap().to_owned();
    let fhd_id = groups[1]["files"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(body["chosen"], best_id);
    assert_eq!(groups[0]["files"][0]["is_hdr"], true);
    assert_eq!(groups[0]["files"][0]["is_instant"], true);
    assert_eq!(groups[0]["files"][0]["addon"], "Lantern");
    assert_eq!(groups[0]["files"][0]["release"], "bluray");
    assert_eq!(groups[1]["files"][0]["release"], "web");

    // Subtitles: one entry per language, ordered embedded -> matched -> other.
    let subs = body["subtitles"].as_array().unwrap();
    let dutch = subs.iter().find(|group| group["language"] == "nl").unwrap();
    let origins: Vec<&str> = dutch["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|track| track["origin"].as_str().unwrap())
        .collect();
    assert_eq!(origins, ["embedded", "matched", "other"]);
    assert_eq!(dutch["tracks"][0]["is_synced"], true);
    assert_eq!(dutch["tracks"][1]["is_synced"], false);
    assert_eq!(dutch["tracks"][2]["is_synced"], false);
    let sub_url = dutch["tracks"][1]["url"].as_str().unwrap();
    let vtt = home.get(sub_url);
    assert_eq!(vtt.status, 200);
    assert!(vtt.text().starts_with("WEBVTT"));
    assert_no_secrets(&vtt, sub_url);
    // Another household cannot fetch this subtitle or inspect this play session.
    assert_eq!(solo.get(sub_url).status, 404);
    let play_id = body["id"].as_str().unwrap();
    assert_eq!(
        solo.get(&format!("/api/play/{play_id}?profile=solo"))
            .status,
        404
    );

    // Another household gets a different opaque file id for the exact same upstream file.
    let solo_play = solo
        .send(
            "POST",
            "/api/play/series-1000?profile=solo",
            Some(r#"{"season":1,"episode":5}"#),
        )
        .json();
    assert_ne!(solo_play["chosen"].as_str().unwrap(), best_id);
    assert_eq!(solo_play["watched_before"], false);

    // A profile in the same household that has never watched the show gets `watched_before: false`.
    let kids_play = home
        .send(
            "POST",
            "/api/play/series-1000?profile=home-kids",
            Some(r#"{"season":1,"episode":5}"#),
        )
        .json();
    assert_eq!(kids_play["watched_before"], false);

    // Switching to another file works.
    let chosen_reply = home.send(
        "POST",
        &format!("/api/play/{play_id}/choose?profile=home"),
        Some(&json!({ "file": fhd_id }).to_string()),
    );
    assert_eq!(chosen_reply.status, 200);
    assert_eq!(chosen_reply.json()["chosen"], fhd_id);
    assert_eq!(
        chosen_reply.json()["stream"],
        "https://cdn.example/fhd-netflix.mkv"
    );

    // A file that only started too slowly makes room in this play and is forgiven in the next.
    let slow = home.send(
        "POST",
        &format!("/api/play/{play_id}/reject?profile=home"),
        Some(&json!({ "file": fhd_id, "once": true }).to_string()),
    );
    assert_eq!(slow.status, 200, "{}", slow.text());
    let after_slow = slow.json();
    assert_ne!(after_slow["chosen"], fhd_id);
    for group in after_slow["groups"].as_array().unwrap() {
        for file in group["files"].as_array().unwrap() {
            assert_eq!(file["is_rejected"], false);
        }
    }
    let again = home
        .send(
            "POST",
            &format!("/api/play/{play_id}/reject?profile=home"),
            Some(&json!({ "file": best_id, "once": true }).to_string()),
        )
        .json();
    assert_eq!(
        again["chosen"], fhd_id,
        "nothing else is ready, so the first slow one gets a second try before anything is downloaded"
    );
    let forgiven = home
        .send(
            "POST",
            "/api/play/series-1000?profile=home",
            Some(r#"{"season":1,"episode":5,"refresh":true}"#),
        )
        .json();
    assert_eq!(forgiven["chosen"], best_id, "a new search starts clean");
    let play_id = forgiven["id"].as_str().unwrap().to_owned();

    // Rejecting the best file puts it last, picks the next instant file, and stays in keep.db.
    let rejected = home.send(
        "POST",
        &format!("/api/play/{play_id}/reject?profile=home"),
        Some(&json!({ "file": best_id }).to_string()),
    );
    assert_eq!(rejected.status, 200);
    let rejected_json = rejected.json();
    assert_eq!(rejected_json["groups"][0]["files"][1]["id"], best_id);
    assert_eq!(rejected_json["groups"][0]["files"][1]["is_rejected"], true);
    // A fresh play knows it still: the one nobody refused goes first.
    let fresh = home
        .send(
            "POST",
            "/api/play/series-1000?profile=home",
            Some(r#"{"season":1,"episode":5,"refresh":true}"#),
        )
        .json();
    assert_eq!(fresh["chosen"], fhd_id);

    // Start, progress, pause and stop are reported to AIOStreams.
    for (event, pos, paused) in [
        ("start", 0_u64, false),
        ("progress", 60_000, false),
        ("pause", 65_000, true),
        ("stop", 120_000, false),
    ] {
        let reported = home.send(
            "POST",
            &format!("/api/play/{play_id}/report?profile=home"),
            Some(
                &json!({
                    "event": event,
                    "position_ms": pos,
                    "duration_ms": 3_000_000,
                    "is_paused": paused
                })
                .to_string(),
            ),
        );
        assert_eq!(reported.status, 200, "{event}: {}", reported.text());
    }
    let reports = couch.upstream.aio_reports();
    assert_eq!(reports.len(), 4);
    assert_eq!(reports[0].1, "/Sessions/Playing");
    assert_eq!(reports[1].1, "/Sessions/Playing/Progress");
    assert_eq!(reports[1].2["IsPaused"], false);
    assert_eq!(reports[1].2["PositionTicks"], 600_000_000);
    assert_eq!(reports[2].1, "/Sessions/Playing/Progress");
    assert_eq!(reports[2].2["IsPaused"], true);
    assert_eq!(reports[3].1, "/Sessions/Playing/Stopped");
    assert_eq!(reports[3].2["PositionTicks"], 1_200_000_000);
    assert_eq!(reports[3].2["RunTimeTicks"], 30_000_000_000_i64);
}

#[test]
fn a_search_that_ran_out_of_time_is_asked_again_and_never_counts_against_the_title() {
    let couch = Couch::start();
    let home = couch.connect("home");
    home.page("/api/profiles");
    couch.playback.set_test_search_intervals(
        Duration::from_secs(5),
        Duration::from_millis(200),
        Duration::from_millis(20),
    );
    let searches = |movie: u64| {
        let path = format!("/Items/a11201{movie:012x}ffffffff000000/PlaybackInfo");
        couch
            .upstream
            .aio_asked()
            .iter()
            .filter(|asked| asked.contains(&path))
            .count()
    };
    let failed = |title: &str| {
        let kept = couch.refresher.library.keep.failed_plays("home").unwrap();
        kept.iter().any(|item| item.title_id == title)
    };
    let play = |movie: u64| {
        let started = home.send(
            "POST",
            &format!("/api/play/movie-{movie}?profile=home"),
            Some("{}"),
        );
        let mut answer = started.json();
        let deadline = Instant::now() + Duration::from_secs(12);
        while answer["status"] == "searching" && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(40));
            let id = answer["id"].as_str().unwrap().to_owned();
            answer = home.page(&format!("/api/play/{id}?profile=home"));
        }
        answer
    };

    // Twice the cloud is still looking when the back end gives up. The third look has the list.
    let slow = |times: usize| {
        let mut lists = couch.upstream.empty_lists_first.lock().unwrap();
        lists.clear();
        lists.extend(std::iter::repeat_n(300, times));
    };
    slow(2);
    let found = play(1);
    assert_eq!(found["status"], "ready", "{found}");
    // Three lists, and then the chosen version by its name.
    assert_eq!(searches(1), 4);
    assert!(!failed("movie-1"));

    // A quick empty list is looked at once more, and then it is the truth.
    let nothing = play(22);
    assert_eq!(nothing["reason"], "no_streams", "{nothing}");
    assert_eq!(searches(22), 2);
    assert!(failed("movie-22"));

    // Nobody waits forever, and a cloud that never answers says nothing about the title.
    couch.playback.set_test_search_intervals(
        Duration::from_millis(900),
        Duration::from_millis(200),
        Duration::from_millis(20),
    );
    slow(50);
    let gave_up = play(3);
    assert_eq!(gave_up["reason"], "not_ready", "{gave_up}");
    assert!((2..=4).contains(&searches(3)), "{}", searches(3));
    assert!(!failed("movie-3"));

    // Whoever leaves stops the asking.
    couch.playback.set_test_search_intervals(
        Duration::from_secs(20),
        Duration::from_millis(200),
        Duration::from_millis(20),
    );
    slow(50);
    let started = home.send("POST", "/api/play/movie-4?profile=home", Some("{}"));
    assert_eq!(started.status, 202, "{}", started.text());
    let id = started.json()["id"].as_str().unwrap().to_owned();
    home.send("DELETE", &format!("/api/play/{id}?profile=home"), None);
    std::thread::sleep(Duration::from_millis(400));
    let asked = searches(4);
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(searches(4), asked);
}

/// The first list for a title takes the cloud much longer than the back end waits, and too many lists at a time are
/// all lost. This is an evening when nothing started on a TV, sixty times as fast.
#[test]
fn a_slow_cloud_is_asked_with_patience_and_play_goes_before_pages_that_were_only_opened() {
    let couch = Couch::start();
    let home = couch.connect("home");
    home.page("/api/profiles");
    let millis = Duration::from_millis;
    let pace = Pace {
        pauses: [130, 300, 470, 630].map(millis).to_vec(),
        after_empty: millis(50),
        lasts: millis(670),
        early_max: 2,
        pressed_max: 3,
        pressed_waits: millis(130),
    };
    couch
        .playback
        .set_test_search_pace(Duration::from_secs(6), millis(80), pace);
    let new_cloud = |list_takes: u64| {
        *couch.upstream.slow_cloud.lock().unwrap() =
            Some(SlowCloud::new(millis(list_takes), millis(120), 5));
    };
    let start = |movie: u64, body: &str| {
        let answer = home.send(
            "POST",
            &format!("/api/play/movie-{movie}?profile=home"),
            Some(body),
        );
        assert!(answer.status < 300, "{movie}: {}", answer.text());
        answer.json()
    };
    let wait_for = |mut answer: Value| {
        let deadline = Instant::now() + Duration::from_secs(12);
        while answer["status"] == "searching" && Instant::now() < deadline {
            std::thread::sleep(millis(20));
            let id = answer["id"].as_str().unwrap().to_owned();
            answer = home.page(&format!("/api/play/{id}?profile=home"));
        }
        answer
    };

    // A list that takes a whole minute. Asked for every ten seconds it was refused after the fifth time, for good.
    new_cloud(1000);
    let found = wait_for(start(1, "{}"));
    assert_eq!(found["status"], "ready", "{found}");
    {
        let guard = couch.upstream.slow_cloud.lock().unwrap();
        let cloud = guard.as_ref().unwrap();
        assert_eq!(cloud.times_refused, 0);
        assert!(cloud.most_at_once <= 4, "{}", cloud.most_at_once);
        assert!(cloud.asked.len() <= 5, "{}", cloud.asked.len());
    }

    // Somebody walks through six pages and then presses Play on the seventh.
    new_cloud(600);
    for movie in [3, 4, 5, 6, 7, 8] {
        start(movie, r#"{"early":true}"#);
        std::thread::sleep(millis(60));
    }
    {
        let guard = couch.upstream.slow_cloud.lock().unwrap();
        let cloud = guard.as_ref().unwrap();
        assert_eq!(cloud.most_at_once, 2, "{:?}", cloud.asked);
    }
    let pressed_at = Instant::now();
    let found = wait_for(start(9, "{}"));
    assert_eq!(found["status"], "ready", "{found}");
    let guard = couch.upstream.slow_cloud.lock().unwrap();
    let cloud = guard.as_ref().unwrap();
    let nine = format!("a11201{:012x}ffffffff000000", 9);
    let first = cloud.asked.iter().find(|(item, _)| *item == nine).unwrap();
    assert!(first.1 < pressed_at + millis(400));
    assert_eq!(cloud.times_refused, 0);
}

#[test]
fn slow_search_can_be_polled_cancelled_and_early_is_one_per_household() {
    let couch = Couch::start();
    let home = couch.connect("home");
    let solo = couch.connect("solo");
    home.page("/api/profiles");
    solo.page("/api/profiles");
    couch.upstream.play_delay_ms.store(1500, Ordering::SeqCst);

    // Slow search returns 202 searching, then ready when polled.
    let started = home.send("POST", "/api/play/movie-1?profile=home", Some("{}"));
    assert_eq!(started.status, 202, "{}", started.text());
    let play_id = started.json()["id"].as_str().unwrap().to_owned();
    assert_eq!(started.json()["status"], "searching");
    let mut final_state = home.page(&format!("/api/play/{play_id}?profile=home"));
    for _ in 0..40 {
        if final_state["status"] != "searching" {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
        final_state = home.page(&format!("/api/play/{play_id}?profile=home"));
    }
    assert_eq!(final_state["status"], "ready");

    // Cancelling an in-flight search transitions immediately to cancelled.
    let to_cancel = home.send("POST", "/api/play/movie-2?profile=home", Some("{}"));
    assert_eq!(to_cancel.status, 202);
    let cancel_id = to_cancel.json()["id"].as_str().unwrap().to_owned();
    let cancelled = home.send(
        "DELETE",
        &format!("/api/play/{cancel_id}?profile=home"),
        None,
    );
    assert_eq!(cancelled.status, 200);
    assert_eq!(cancelled.json()["status"], "cancelled");
    assert_eq!(
        home.page(&format!("/api/play/{cancel_id}?profile=home"))["status"],
        "cancelled"
    );

    // Early search: strictly one at a time per household, independent across households.
    let early1 = home.send(
        "POST",
        "/api/play/movie-3?profile=home",
        Some(r#"{"early":true}"#),
    );
    assert_eq!(early1.status, 202);
    let early1_id = early1.json()["id"].as_str().unwrap().to_owned();
    // Somebody else in the household waits their turn.
    let other = home.send(
        "POST",
        "/api/play/movie-4?profile=home-kids",
        Some(r#"{"early":true}"#),
    );
    assert_eq!(
        (other.status, other.text()),
        (409, r#"{"error":"search_busy"}"#)
    );
    // The same person opened another page, so that one is looked up instead.
    let early2 = home.send(
        "POST",
        "/api/play/movie-5?profile=home",
        Some(r#"{"early":true}"#),
    );
    assert_eq!(early2.status, 202, "{}", early2.text());
    assert_eq!(
        home.page(&format!("/api/play/{early1_id}?profile=home"))["status"],
        "cancelled"
    );
    let early2_id = early2.json()["id"].as_str().unwrap().to_owned();
    // Another household is not blocked.
    let solo_early = solo.send(
        "POST",
        "/api/play/movie-4?profile=solo",
        Some(r#"{"early":true}"#),
    );
    assert_eq!(solo_early.status, 202);
    // A real Play press cancels the running early search and proceeds.
    let real_play = home.send("POST", "/api/play/movie-4?profile=home", Some("{}"));
    assert_eq!(real_play.status, 202);
    assert_eq!(
        home.page(&format!("/api/play/{early2_id}?profile=home"))["status"],
        "cancelled"
    );
}

#[test]
fn saving_and_removing_from_continue_watching() {
    let couch = Couch::start();
    let home = couch.connect("home");
    let before_home = home.page("/api/home?profile=home");
    assert_eq!(
        words(&before_home["rows"][0]["titles"]),
        ["series-1000", "movie-4"]
    );

    // Save a title: shows up at once and survives a refresh from AIOStreams.
    let saved = home.send("PUT", "/api/saved/movie-10?profile=home", None);
    assert_eq!(saved.status, 200, "{}", saved.text());
    assert_eq!(saved.json(), json!({ "id": "movie-10", "is_saved": true }));
    assert_eq!(
        home.page("/api/title/movie-10?profile=home")["is_saved"],
        true
    );
    assert!(
        words(&home.page("/api/saved?profile=home")["rows"][0]["titles"])
            .contains(&"movie-10".to_owned())
    );
    let profile = couch
        .refresher
        .profiles("home")
        .unwrap()
        .into_iter()
        .find(|person| person.id == "home")
        .unwrap();
    couch
        .refresher
        .library
        .refresh_watch(&profile, "en")
        .unwrap();
    assert_eq!(
        home.page("/api/title/movie-10?profile=home")["is_saved"],
        true
    );

    // Unsave: disappears at once and stays gone after refresh.
    let unsaved = home.send("DELETE", "/api/saved/movie-10?profile=home", None);
    assert_eq!(unsaved.status, 200);
    assert_eq!(
        unsaved.json(),
        json!({ "id": "movie-10", "is_saved": false })
    );
    assert_eq!(
        home.page("/api/title/movie-10?profile=home")["is_saved"],
        false
    );
    couch
        .refresher
        .library
        .refresh_watch(&profile, "en")
        .unwrap();
    assert_eq!(
        home.page("/api/title/movie-10?profile=home")["is_saved"],
        false
    );

    // Remove an in-progress movie from Continue watching.
    let removed_movie = home.send("DELETE", "/api/continue/movie-4?profile=home", None);
    assert_eq!(removed_movie.status, 200, "{}", removed_movie.text());
    assert_eq!(
        removed_movie.json(),
        json!({ "id": "movie-4", "removed": true })
    );
    assert_eq!(
        words(&home.page("/api/home?profile=home")["rows"][0]["titles"]),
        ["series-1000"]
    );
    couch
        .refresher
        .library
        .refresh_watch(&profile, "en")
        .unwrap();
    assert_eq!(
        words(&home.page("/api/home?profile=home")["rows"][0]["titles"]),
        ["series-1000"]
    );

    // Remove a finished-episode series from Continue watching; stays hidden across refresh.
    let removed_series = home.send("DELETE", "/api/continue/series-1000?profile=home", None);
    assert_eq!(removed_series.status, 200, "{}", removed_series.text());
    assert!(!keys(&home.page("/api/home?profile=home")).contains(&"continue_watching".to_owned()));
    couch
        .refresher
        .library
        .refresh_watch(&profile, "en")
        .unwrap();
    assert!(!keys(&home.page("/api/home?profile=home")).contains(&"continue_watching".to_owned()));
    assert!(!couch.upstream.dropped_series.lock().unwrap().is_empty());

    // Starting playback of that series again clears our dismissal.
    let play = home
        .send(
            "POST",
            "/api/play/series-1000?profile=home",
            Some(r#"{"season":1,"episode":5}"#),
        )
        .json();
    let play_id = play["id"].as_str().unwrap();
    assert_eq!(
        home.send(
            "POST",
            &format!("/api/play/{play_id}/report?profile=home"),
            Some(r#"{"event":"start","position_ms":0}"#),
        )
        .status,
        200
    );
    assert!(
        couch
            .refresher
            .library
            .keep
            .dismissed_continue("home")
            .unwrap()
            .is_empty()
    );

    // Bad title ids and locked profiles are refused.
    assert_eq!(
        home.send("PUT", "/api/saved/not-a-title?profile=home", None)
            .status,
        404
    );
    assert_eq!(
        home.send("PUT", "/api/saved/movie-1?profile=home-locked", None)
            .status,
        403
    );
}

#[test]
fn live_tv_merges_channels_refreshes_in_background_and_guards_logos() {
    let couch = Couch::start();
    let home = couch.connect("home");
    let solo = couch.connect("solo");

    // Before background refresh, Live TV is hidden and GET /api/live never contacts AIOStreams.
    assert_eq!(home.page("/api/profiles")["has_live_tv"], false);
    assert_eq!(solo.page("/api/profiles")["has_live_tv"], false);
    let empty_live = home.page("/api/live?profile=home");
    assert_eq!(empty_live["channels"], json!([]));
    assert!(
        couch
            .upstream
            .aio_asked()
            .iter()
            .all(|asked| !asked.contains("/LiveTv/"))
    );

    // Background tick reads Live TV for households that have it and hides it for those without.
    couch.refresher.tick().unwrap();
    couch.wait_for_live_tasks();
    assert_eq!(home.page("/api/profiles")["has_live_tv"], true);
    assert_eq!(home.page("/api/home?profile=home")["has_live_tv"], true);
    assert_eq!(solo.page("/api/profiles")["has_live_tv"], false);
    assert_eq!(solo.page("/api/home?profile=solo")["has_live_tv"], false);
    assert_eq!(solo.page("/api/live?profile=solo")["channels"], json!([]));

    let live = home.page("/api/live?profile=home");
    assert_eq!(live["countries"], json!(["NL", "GB"]));
    assert_eq!(live["kinds"], json!(["general", "sport", "news"]));
    // Without `list` the answer carries the household's own country; another one comes when it is asked for.
    let british = home.page("/api/live?profile=home&country=GB");
    let own = live["channels"].as_array().unwrap();
    let foreign = british["channels"].as_array().unwrap();
    assert_eq!((own.len(), foreign.len()), (2, 1));

    let find = |name: &str| {
        own.iter()
            .chain(foreign)
            .find(|channel| channel["name"] == name)
            .unwrap()
    };
    let harbour = find("Harbour Sport 1");
    let beacon = find("Beacon 1");
    let lantern = find("Lantern News");
    assert_eq!(
        (&harbour["country"], &harbour["kind"], &harbour["sources"]),
        (&json!("NL"), &json!("sport"), &json!(2))
    );
    assert_eq!(harbour["now"]["name"], "Harbour Match Live");
    assert_eq!(harbour["next"]["name"], "Nabeschouwing");
    assert_eq!(
        (&beacon["country"], &beacon["kind"], &beacon["sources"]),
        (&json!("NL"), &json!("general"), &json!(2))
    );
    assert_eq!(beacon["now"]["name"], "Avond Journaal");
    assert_eq!(beacon["next"]["name"], "Avondsport");
    assert_eq!(
        (&lantern["country"], &lantern["kind"], &lantern["sources"]),
        (&json!("GB"), &json!("news"), &json!(1))
    );

    // Filters and search across both channels and programmes.
    assert_eq!(
        home.page("/api/live?profile=home&country=GB")["channels"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        home.page("/api/live?profile=home&kind=sport")["channels"][0]["name"],
        "Harbour Sport 1"
    );
    assert_eq!(
        home.page("/api/live?profile=home&q=journaal")["channels"][0]["name"],
        "Beacon 1"
    );
    assert_eq!(
        home.page("/api/live?profile=home&q=nabeschouwing")["channels"][0]["name"],
        "Harbour Sport 1"
    );
    assert_eq!(
        home.page("/api/live?profile=home&q=lantern")["channels"][0]["name"],
        "Lantern News"
    );
    assert_eq!(home.get("/api/live?profile=home&country=123").status, 400);
    assert_eq!(home.get("/api/live?profile=home&kind=unknown").status, 400);

    // Save and unsave channels in keep.db, isolated per profile and household.
    let harbour_id = harbour["id"].as_str().unwrap().to_owned();
    let beacon_id = beacon["id"].as_str().unwrap().to_owned();
    let saved = home.send(
        "PUT",
        &format!("/api/live/{harbour_id}/saved?profile=home"),
        None,
    );
    assert_eq!(saved.status, 200);
    assert_eq!(saved.json(), json!({ "id": harbour_id, "is_saved": true }));
    assert_eq!(
        home.page("/api/live?profile=home")["saved"],
        json!([harbour_id])
    );
    assert_eq!(home.page("/api/live?profile=home-kids")["saved"], json!([]));
    assert_eq!(
        solo.send(
            "PUT",
            &format!("/api/live/{harbour_id}/saved?profile=solo"),
            None
        )
        .status,
        404
    );
    let unsaved = home.send(
        "DELETE",
        &format!("/api/live/{harbour_id}/saved?profile=home"),
        None,
    );
    assert_eq!(unsaved.status, 200);
    assert_eq!(home.page("/api/live?profile=home")["saved"], json!([]));

    // Play primary and fallback streams, skipping unsafe internal addresses automatically.
    let play0 = home.send(
        "POST",
        &format!("/api/live/{harbour_id}/play?profile=home"),
        Some("{}"),
    );
    assert_eq!(play0.status, 200, "{}", play0.text());
    assert_no_secrets(&play0, "/api/live/play");
    assert_eq!(
        play0.json(),
        json!({
            "id": harbour_id,
            "name": "Harbour Sport 1",
            "stream": "https://live.example/harbour1-4k.m3u8",
            "source": 0,
            "sources": 2,
            "way": 0
        })
    );
    let play1 = home.send(
        "POST",
        &format!("/api/live/{harbour_id}/play?profile=home"),
        Some(r#"{"source":1}"#),
    );
    assert_eq!(play1.status, 200);
    assert_eq!(
        play1.json()["stream"],
        "https://live.example/harbour1-sd.m3u8"
    );
    assert_eq!(play1.json()["source"], 1);
    // Beacon primary is 192.168.1.50 (internal): skipped automatically in favour of fallback source 1.
    let play_beacon = home.send(
        "POST",
        &format!("/api/live/{beacon_id}/play?profile=home"),
        Some("{}"),
    );
    assert_eq!(play_beacon.status, 200, "{}", play_beacon.text());
    assert_eq!(
        play_beacon.json()["stream"],
        "https://live.example/beacon1-hd.m3u8"
    );
    assert_eq!(play_beacon.json()["source"], 1);
    assert_eq!(
        home.send(
            "POST",
            &format!("/api/live/{harbour_id}/play?profile=home"),
            Some(r#"{"source":9}"#),
        )
        .status,
        400
    );
    assert_eq!(
        solo.send(
            "POST",
            &format!("/api/live/{harbour_id}/play?profile=solo"),
            Some("{}")
        )
        .status,
        404
    );
    // Opening /play no longer counts toward most_watched: only PUT /watched counts (after 1 min of playback).
    assert_eq!(
        home.page("/api/live?profile=home")["most_watched"],
        json!([])
    );
    for _ in 0..2 {
        let watched = home.send(
            "PUT",
            &format!("/api/live/{harbour_id}/watched?profile=home"),
            None,
        );
        assert_eq!(
            (watched.status, watched.json()),
            (200, json!({ "id": harbour_id, "watched": true }))
        );
    }
    let watched_beacon = home.send(
        "PUT",
        &format!("/api/live/{beacon_id}/watched?profile=home"),
        None,
    );
    assert_eq!(
        (watched_beacon.status, watched_beacon.json()),
        (200, json!({ "id": beacon_id, "watched": true }))
    );
    assert_eq!(
        solo.send(
            "PUT",
            &format!("/api/live/{harbour_id}/watched?profile=solo"),
            None
        )
        .status,
        404
    );
    assert_eq!(
        home.send(
            "PUT",
            "/api/live/ch-0000000000000000/watched?profile=home",
            None
        )
        .status,
        404
    );
    // Most watched reflects Harbour Sport (2 watches) ahead of Beacon (1 watch), per profile.
    assert_eq!(
        home.page("/api/live?profile=home")["most_watched"],
        json!([harbour_id, beacon_id])
    );
    assert_eq!(
        home.page("/api/live?profile=home-kids")["most_watched"],
        json!([])
    );

    // Channel logos: relayed logo works and is resized; other households cannot read it;
    // redirects to internal network addresses or unlisted hosts are refused with zero hits.
    let home_images = home.page("/api/profiles")["images"]
        .as_str()
        .unwrap()
        .to_owned();
    let solo_images = solo.page("/api/profiles")["images"]
        .as_str()
        .unwrap()
        .to_owned();
    let harbour_logo = harbour["logo"].as_str().unwrap();
    let beacon_logo = beacon["logo"].as_str().unwrap();
    let lantern_logo = lantern["logo"].as_str().unwrap();

    let fetched = couch.send(
        "GET",
        &format!("{home_images}channel/{harbour_logo}"),
        &[],
        None,
    );
    assert_eq!(fetched.status, 200);
    assert_eq!(fetched.headers["content-type"], "image/png");
    let decoded = image::load_from_memory(&fetched.bytes).unwrap();
    assert!(decoded.width() <= 240 && decoded.height() <= 160);
    // Another household's image key cannot fetch this household's channel logo.
    assert_eq!(
        couch
            .send(
                "GET",
                &format!("{solo_images}channel/{harbour_logo}"),
                &[],
                None
            )
            .status,
        404
    );
    // TMDB sizes cannot fetch channel logos.
    assert_eq!(
        couch
            .send(
                "GET",
                &format!("{home_images}card/{harbour_logo}"),
                &[],
                None
            )
            .status,
        404
    );
    // Redirect to 127.0.0.1 is refused before connecting.
    assert_eq!(
        couch
            .send(
                "GET",
                &format!("{home_images}channel/{beacon_logo}"),
                &[],
                None
            )
            .status,
        404
    );
    assert_eq!(couch.upstream.ssrf_hits.load(Ordering::SeqCst), 0);
    // Redirect to a host not in COUCH_LOGO_HOSTS is refused.
    assert_eq!(
        couch
            .send(
                "GET",
                &format!("{home_images}channel/{lantern_logo}"),
                &[],
                None
            )
            .status,
        404
    );
}

#[test]
fn every_wrong_code_gets_the_same_answer_and_then_has_to_wait() {
    let couch = Couch::start();
    let code = couch.refresher.library.keep.new_code("home").unwrap();
    let from = |address: &str, body: &str| {
        couch.send(
            "POST",
            "/api/connect",
            &[("x-real-ip", address)],
            Some(body),
        )
    };
    // Valid-shape wrong codes (8 chars from the 31-char alphabet after removing spaces/dashes)
    // all enter the gate, get 403 wrong_code, and after 5 trigger a 2s wait.
    for body in [
        r#"{"code":"ABCDEFGH"}"#,
        r#"{"code":"abcd-efgh"}"#,
        r#"{"code":"2345 6789"}"#,
        r#"{"code":"K7RM-4WQ9"}"#,
        r#"{"code":"ZZZZZZZZ"}"#,
    ] {
        let reply = from("192.0.2.1", body);
        assert_eq!(
            (reply.status, reply.text()),
            (403, r#"{"error":"wrong_code"}"#),
            "{body}"
        );
    }
    let right = json!({ "code": code.to_lowercase() }).to_string();
    let waiting = from("192.0.2.1", &right);
    assert_eq!(waiting.status, 429);
    assert_eq!(waiting.headers["retry-after"], "2");
    // Someone else can still connect, and so can this one after the wait.
    assert_eq!(from("192.0.2.2", &right).status, 200);
    std::thread::sleep(Duration::from_millis(2100));
    let reply = from("192.0.2.1", &right);
    assert_eq!(reply.status, 200);
    assert_eq!(reply.json()["token"].as_str().unwrap().len(), 64);
    assert_eq!(reply.json()["household"], "home");
}

#[test]
fn bad_connect_requests_get_415_or_400_without_touching_gate() {
    let couch = Couch::start();
    let code = couch.refresher.library.keep.new_code("home").unwrap();
    let family_ip = "198.51.100.55";

    let raw_post = |content_type: Option<&str>, body: &str| {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(15)))
            .build()
            .into();
        let mut req = ureq::http::Request::builder()
            .method("POST")
            .uri(format!("http://{}/api/connect", couch.address))
            .header("x-real-ip", family_ip);
        if let Some(mime) = content_type {
            req = req.header("content-type", mime);
        }
        let mut reply = agent.run(req.body(body.to_owned()).unwrap()).unwrap();
        let status = reply.status().as_u16();
        let text = String::from_utf8(reply.body_mut().read_to_vec().unwrap()).unwrap();
        (status, text)
    };

    // 1. Non-JSON Content-Type (forms / text posts) -> 415 before JSON or gate.
    for (mime, body) in [
        (Some("text/plain"), "code=ABCDEFGH"),
        (Some("application/x-www-form-urlencoded"), "code=ABCDEFGH"),
        (None, r#"{"code":"ABCDEFGH"}"#),
        (Some("text/plain; charset=utf-8"), "x=1"),
        (Some("application/xml"), "<code/>"),
        (Some("text/plain"), "sixth-post"),
    ] {
        let (status, text) = raw_post(mime, body);
        assert_eq!(
            (status, text.as_str()),
            (415, r#"{"error":"unsupported_media_type"}"#)
        );
    }

    // 2. Valid Content-Type: application/json, but invalid JSON or malformed code -> 400 before gate.
    let long = json!({ "code": "A".repeat(3000) }).to_string();
    for body in [
        "nonsense",
        r#"{"code":""}"#,
        r#"{"code":7}"#,
        r#"{"other":1}"#,
        r#"{"code":"ABCDEFG"}"#,
        r#"{"code":"ABCDEFGHJ"}"#,
        r#"{"code":"WRNGCODE"}"#,
        r#"{"code":"ABCD01IL"}"#,
        &long,
    ] {
        let reply = couch.send(
            "POST",
            "/api/connect",
            &[("x-real-ip", family_ip)],
            Some(body),
        );
        assert_eq!(
            (reply.status, reply.text()),
            (400, r#"{"error":"bad_request"}"#),
            "{}",
            body.len()
        );
    }

    // None of the 415/400 posts touched CodeGate or connect_by_address: family connects right away.
    let ok = couch.send(
        "POST",
        "/api/connect",
        &[("x-real-ip", family_ip)],
        Some(&json!({ "code": code, "name": "Living Room TV" }).to_string()),
    );
    assert_eq!(ok.status, 200);
}

#[test]
fn slow_and_large_requests_are_cut_off() {
    use std::io::{Read, Write};
    let couch = Couch::start();
    let mut slow = std::net::TcpStream::connect(couch.address).unwrap();
    slow.set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    let start = Instant::now();
    write!(slow, "POST /api/connect HTTP/1.1\r\nhost: {}\r\ncontent-type: application/json\r\ncontent-length: 50\r\n\r\n{{", couch.address).unwrap();
    let mut answer = [0; 12];
    slow.read_exact(&mut answer).unwrap();
    assert_eq!(&answer, b"HTTP/1.1 408");
    assert!(start.elapsed() < Duration::from_secs(8));
    let large = json!({ "code": "A".repeat(5000) }).to_string();
    let reply = couch.send("POST", "/api/connect", &[], Some(&large));
    assert_eq!(
        (reply.status, reply.text()),
        (413, r#"{"error":"too_large"}"#)
    );
}

/// Asks something on a connection of its own. The answer waits until somebody reads it.
fn ask_and_leave(couch: &Couch, stranger: &str, question: &str) -> std::net::TcpStream {
    use std::io::Write;
    let mut line = std::net::TcpStream::connect(couch.address).unwrap();
    line.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
    let host = couch.address;
    write!(
        line,
        "{question}\r\nhost: {host}\r\nx-real-ip: {stranger}\r\n\r\n"
    )
    .unwrap();
    line
}

/// Asks the same thing until it is refused. That takes at least so many times; a few more come back while we ask.
fn refused_after(
    device: &Device<'_>,
    (method, path): (&str, &str),
    body: &str,
    times: usize,
) -> Reply {
    for turn in 0..times * 2 {
        let reply = device.send(method, path, Some(body));
        if reply.status == 429 {
            assert!(turn >= times, "refused after only {turn}");
            return reply;
        }
        assert_eq!(reply.status, 200, "turn {turn}");
    }
    panic!("never refused: {path}")
}

/// Reads only the start of an answer.
fn status_on(line: &mut std::net::TcpStream) -> String {
    use std::io::Read;
    let mut start = [0; 12];
    line.read_exact(&mut start).unwrap();
    String::from_utf8_lossy(&start).replace("HTTP/1.1 ", "")
}

#[test]
fn one_stranger_keeps_only_so_many_answers_open() {
    let couch = Couch::start();
    let ask = |stranger| {
        couch
            .send("GET", "/", &[("x-real-ip", stranger)], None)
            .status
    };
    let mut open: Vec<_> = (0..256)
        .map(|_| ask_and_leave(&couch, "203.0.113.9", "GET / HTTP/1.1"))
        .collect();
    assert!(open.iter_mut().all(|line| status_on(line) == "200"));
    assert_eq!((ask("203.0.113.9"), ask("203.0.113.10")), (429, 200));
    // Whoever leaves gives the room back.
    drop(open);
    let is_back = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(20));
        ask("203.0.113.9") == 200
    });
    assert!(is_back);
}

#[test]
fn nobody_waits_for_a_body_that_does_not_count() {
    let couch = Couch::start();
    for (question, status) in [
        ("GET / HTTP/1.1", "200"),
        ("POST / HTTP/1.1", "405"),
        ("GET /api/health HTTP/1.1", "401"),
    ] {
        let start = Instant::now();
        let promised = format!("{question}\r\ncontent-length: 50");
        let mut line = ask_and_leave(&couch, "203.0.113.9", &promised);
        assert_eq!(status_on(&mut line), status, "{question}");
        assert!(start.elapsed() < Duration::from_secs(2), "{question}");
    }
}

#[test]
fn asking_too_often_is_refused_per_person() {
    let couch = Couch::start();
    let statuses: Vec<u16> = (0..320)
        .map(|_| {
            couch
                .send("GET", "/api/health", &[("x-real-ip", "192.0.2.1")], None)
                .status
        })
        .collect();
    assert_eq!((statuses[0], *statuses.last().unwrap()), (401, 429));
    assert_eq!(
        couch
            .send("GET", "/api/health", &[("x-real-ip", "192.0.2.2")], None)
            .status,
        401
    );
}

fn answers_while(couch: &Couch, mode: u8) {
    let device = couch.connect("home");
    let good = device.page("/api/home?profile=home");
    couch.upstream.aio_mode.store(mode, Ordering::SeqCst);
    couch.age("home");
    let start = Instant::now();
    let page = device.page("/api/home?profile=home");
    assert!(
        start.elapsed() < Duration::from_millis(2500),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(
        row(&page, "continue_watching"),
        row(&good, "continue_watching")
    );
    assert_eq!(page["is_old"], true);
    assert_eq!(device.get("/api/title/movie-1?profile=home").status, 200);
}

#[test]
fn when_aiostreams_is_down_the_last_good_copy_stays() {
    let couch = Couch::start();
    answers_while(&couch, DOWN);
    let device = couch.connect("home");
    let mut health = device.page("/api/health");
    for _ in 0..50 {
        if health["aiostreams"]["is_ok"] == false {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
        health = device.page("/api/health");
    }
    assert_eq!(
        (
            &health["is_ok"],
            &health["is_old"],
            &health["aiostreams"]["is_ok"]
        ),
        (&json!(false), &json!(true), &json!(false))
    );
    assert_eq!(
        health["aiostreams"]["last_error"],
        "answered with status 502"
    );
}

#[test]
fn when_aiostreams_is_slow_nobody_waits_for_it() {
    let couch = Couch::start();
    answers_while(&couch, SLOW);
    assert_eq!(couch.connect("home").page("/api/health")["is_old"], true);
}

#[test]
fn when_aiostreams_talks_nonsense_the_last_good_copy_stays() {
    let couch = Couch::start();
    answers_while(&couch, NONSENSE);
    let health = couch.connect("home").page("/api/health");
    assert_eq!(
        health["aiostreams"]["last_error"],
        "answered with something unusable"
    );
}

#[test]
fn without_any_copy_a_page_says_that_it_is_not_ready() {
    let couch = Couch::start_with(DOWN);
    let device = couch.connect("home");
    for path in ["/api/profiles", "/api/home?profile=home"] {
        let reply = device.get(path);
        assert!(
            reply.status == 503 || reply.status == 404,
            "{path}: {}",
            reply.status
        );
    }
    assert_eq!(device.page("/api/health")["is_ok"], false);
    // And it recovers by itself.
    couch.upstream.aio_mode.store(FINE, Ordering::SeqCst);
    let is_back = (0..150).any(|_| {
        std::thread::sleep(Duration::from_millis(200));
        device.get("/api/home?profile=home").status == 200
    });
    assert!(is_back);
}

#[test]
fn unknown_titles_and_odd_questions() {
    let couch = Couch::start();
    let device = couch.connect("home");
    let missing = device.get("/api/title/movie-999?profile=home");
    assert_eq!(
        (missing.status, missing.text()),
        (404, r#"{"error":"unknown_title"}"#)
    );
    for id in [
        "x",
        "movie-",
        "movie-1%2F..",
        "movie-1%00",
        "tv-1",
        "aio-zz",
        "MOVIE-1",
        "movie-99999999999999999999",
    ] {
        assert_eq!(
            device.get(&format!("/api/title/{id}?profile=home")).status,
            404,
            "{id}"
        );
    }
    for path in [
        "/api/home",
        "/api/title/movie-1?profile=home&season=x",
        "/api/next/series-1000?profile=home",
        "/api/search?profile=home&genre=x%26y",
        &format!("/api/search?profile=home&q={}", "a".repeat(101)),
        "/api/home?profile=home&profile=home-kids",
    ] {
        assert_eq!(device.get(path).status, 400, "{path}");
    }
    assert_eq!(device.get("/api/other").status, 404);
    // TMDB being away is no reason to say that a title does not exist.
    couch.upstream.tmdb_mode.store(DOWN, Ordering::SeqCst);
    assert_eq!(device.get("/api/title/movie-777?profile=home").status, 503);
    // What is known goes on.
    assert_eq!(device.get("/api/title/movie-4?profile=home").status, 200);
}

#[test]
fn a_title_page_has_all_a_screen_needs() {
    let couch = Couch::start();
    let device = couch.connect("home");
    let page = device.page("/api/title/series-1000?profile=home");
    assert_eq!(
        page["play"],
        json!({ "season": 1, "episode": 5, "at": 0.0 })
    );
    assert_eq!(
        page["seasons"],
        json!([{ "season": 1, "episodes": 8, "watched": 4 }])
    );
    let episodes = page["episodes"].as_array().unwrap();
    assert_eq!(
        episodes
            .iter()
            .map(|episode| episode["is_watched"].as_bool().unwrap())
            .collect::<Vec<_>>(),
        [true, true, true, true, false, false, false, false]
    );
    assert_eq!(episodes[0]["still"], "still100001.jpg");
    assert_eq!(page["is_watched"], false);
    let film = device.page("/api/title/movie-5?profile=home");
    assert_eq!(
        (
            &film["is_saved"],
            &film["title"]["rating"],
            &film["title"]["synopsis"]
        ),
        (&json!(true), &Value::Null, &json!("In English."))
    );
    couch
        .refresher
        .library
        .ratings
        .refresh(&couch.refresher.library.store)
        .unwrap();
    // IMDb says 6.5.
    assert_eq!(
        device.page("/api/title/movie-5?profile=home")["title"]["rating"],
        3.3
    );
}

#[test]
fn a_title_page_does_not_wait_for_similar_titles() {
    let couch = Couch::start();
    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");
    couch.upstream.aio_mode.store(SLOW, Ordering::SeqCst);
    let start = Instant::now();
    let page = device.page("/api/title/movie-300?profile=home");
    assert!(
        start.elapsed() < Duration::from_millis(2500),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(
        (&page["title"]["name"], &page["is_similar_ready"]),
        (&json!("Movie 300"), &json!(false))
    );
    let is_there = (0..80).any(|_| {
        std::thread::sleep(Duration::from_millis(100));
        let page = device.page("/api/title/movie-300?profile=home");
        page["is_similar_ready"] == true && !words(&page["similar"]).is_empty()
    });
    assert!(is_there);
}

#[test]
fn search_and_saved() {
    let couch = Couch::start();
    let device = couch.connect("home");
    let popular = device.page("/api/search?profile=home");
    assert_eq!(keys(&popular), ["popular_now"]);
    assert!(!popular["genres"].as_array().unwrap().is_empty());
    let found = device.page("/api/search?profile=home&q=%20some%20%20thing");
    // Searching also finds what was watched, but nothing for adults only.
    assert_eq!(
        words(&found["rows"][0]["titles"]),
        ["movie-60", "movie-1", "series-1001"]
    );
    assert_eq!(
        keys(&device.page("/api/search?profile=home&genre=crime")),
        ["highly_rated_genre"]
    );
    let saved = device.page("/api/saved?profile=home");
    assert_eq!(keys(&saved), ["list_movies"]);
    assert_eq!(words(&saved["rows"][0]["titles"]), ["movie-5"]);
    assert_eq!(
        keys(&device.page("/api/saved?profile=home-kids")),
        Vec::<String>::new()
    );
    // Without TMDB, what is in the cache is still found.
    couch.upstream.tmdb_mode.store(DOWN, Ordering::SeqCst);
    assert!(
        words(&device.page("/api/search?profile=home&q=movie%204")["rows"][0]["titles"])
            .contains(&"movie-4".to_owned())
    );
}

#[test]
fn only_chosen_pictures_are_fetched() {
    let couch = Couch::start();
    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    let images = device.page("/api/profiles")["images"]
        .as_str()
        .unwrap()
        .to_owned();
    let picture = |path: &str| couch.send("GET", &format!("{images}{path}"), &[], None);
    for path in [
        "card/notchosen123.jpg",
        "card/..%2F..%2Fcouch.db",
        "card/https%3A%2F%2Fexample.com%2Fa.jpg",
        "huge/titled000004.jpg",
        "original/titled000004.jpg",
        "logo/titled000004.jpg",
        "..%2Fcard/titled000004.jpg",
        "card/titled000004.jpg.part",
        "card/TITLED000004.jpg",
    ] {
        assert_eq!(picture(path).status, 404, "{path}");
    }
    assert_eq!(couch.upstream.image_count(), 0);

    for (size, width, height) in [
        ("card", 480, 270),
        ("hero-tv", 1536, 864),
        ("hero-phone", 1080, 608),
    ] {
        let reply = picture(&format!(
            "{size}/titled000004.jpg?url=https://example.com/x.jpg"
        ));
        assert_eq!(
            (reply.status, &reply.headers["content-type"]),
            (200, &"image/jpeg".parse().unwrap())
        );
        let made = image::load_from_memory(&reply.bytes).unwrap().into_rgb8();
        assert_eq!(made.dimensions(), (width, height));
        let is_black = made
            .get_pixel(width / 2, height - 1)
            .0
            .iter()
            .all(|color| *color < 6);
        assert_eq!(is_black, size.starts_with("hero"), "{size}");
    }
    let count = couch.upstream.image_count();
    assert_eq!(picture("card/titled000004.jpg").status, 200);
    assert_eq!(couch.upstream.image_count(), count);
    assert_eq!(
        picture("logo/logo000004.png").headers["content-type"],
        "image/png"
    );

    // Not even a picture that is there without the key of a device that is still connected.
    for key in ["x", "", "00000000", &"0".repeat(72)] {
        assert_eq!(
            couch
                .send(
                    "GET",
                    &format!("/img/{key}/card/titled000004.jpg"),
                    &[],
                    None
                )
                .status,
            404
        );
    }
    assert_eq!(
        couch
            .send("GET", "/img/card/titled000004.jpg", &[], None)
            .status,
        404
    );
    let keep = &couch.refresher.library.keep;
    let id = keep.devices("home").unwrap()[0].id.clone();
    keep.remove_device("home", &id).unwrap();
    assert_eq!(picture("card/titled000004.jpg").status, 404);
}

fn assert_no_secrets(reply: &Reply, path: &str) {
    for secret in [
        PASSWORD,
        UPSTREAM_TOKEN,
        "uuid-home",
        "home-owner",
        "pretend-tmdb-token",
        "relay.example",
        "127.0.0.1",
    ] {
        assert!(!reply.text().contains(secret), "{path} has {secret}");
    }
}

#[test]
fn aiostreams_is_only_read_and_no_secret_comes_out() {
    let couch = Couch::start();
    let device = couch.connect("home");
    for path in [
        "/api/profiles",
        "/api/home?profile=home",
        "/api/home?profile=home-kids",
        "/api/title/movie-4?profile=home",
        "/api/title/series-1000?profile=home",
        "/api/search?profile=home&q=x",
        "/api/search?profile=home",
        "/api/saved?profile=home",
        "/api/pick?profile=home",
        "/api/next/series-1000?profile=home&season=1&episode=1",
        "/api/settings?profile=home",
        "/api/languages",
        "/api/live?profile=home",
    ] {
        assert_no_secrets(&device.get(path), path);
    }
    couch.wait_for_all_rows("home");
    couch.upstream.aio_mode.store(DOWN, Ordering::SeqCst);
    couch.age("home");
    device.page("/api/home?profile=home");
    assert_no_secrets(&device.get("/api/health"), "/api/health");
    couch.upstream.aio_mode.store(FINE, Ordering::SeqCst);

    // Before pressing Play, AIOStreams is strictly read-only and never asked for streams.
    let allowed = [
        "/Users",
        "/UserItems/Resume",
        "/Shows/NextUp",
        "/UserViews",
        "/AIOStreams/History",
    ];
    for asked in couch.upstream.aio_asked() {
        let (method, rest) = asked.split_once(' ').unwrap();
        let (path, query) = rest.split_once('?').unwrap();
        let is_fine = match method {
            "POST" => path == "/Users/AuthenticateByName",
            // One title is asked for as a list with `Fields`: by its own address it would start a search for streams.
            "GET" => {
                allowed.contains(&path)
                    || (path == "/Items" && query.contains("Fields=ProviderIds"))
                    || (path.starts_with("/Items/") && path.ends_with("/Similar"))
                    || (path.starts_with("/Shows/") && path.ends_with("/Episodes"))
            }
            _ => false,
        };
        assert!(is_fine, "{asked}");
        assert!(!query.contains("MediaSources"), "{asked}");
    }

    // Pressing Play and reporting progress only use the explicit playback endpoints and leak no secrets.
    let before = couch.upstream.aio_asked().len();
    let play = device.send("POST", "/api/play/movie-1?profile=home", Some("{}"));
    assert_eq!(play.status, 200);
    assert_no_secrets(&play, "/api/play/movie-1");
    let play_id = play.json()["id"].as_str().unwrap().to_owned();
    let reported = device.send(
        "POST",
        &format!("/api/play/{play_id}/report?profile=home"),
        Some(r#"{"event":"start","position_ms":0}"#),
    );
    assert_eq!(reported.status, 200);
    assert_no_secrets(&reported, "/api/play/report");
    let saved = device.send("PUT", "/api/saved/movie-2?profile=home", None);
    assert_eq!(saved.status, 200);
    assert_no_secrets(&saved, "/api/saved/movie-2");
    let unsaved = device.send("DELETE", "/api/saved/movie-2?profile=home", None);
    assert_eq!(unsaved.status, 200);
    assert_no_secrets(&unsaved, "/api/saved/movie-2");
    let removed = device.send("DELETE", "/api/continue/movie-4?profile=home", None);
    assert_eq!(removed.status, 200);
    assert_no_secrets(&removed, "/api/continue/movie-4");
    for asked in couch.upstream.aio_asked().into_iter().skip(before) {
        let (method, rest) = asked.split_once(' ').unwrap();
        let (path, _) = rest.split_once('?').unwrap();
        let is_playback = match method {
            "POST" => {
                (path.starts_with("/Items/") && path.ends_with("/PlaybackInfo"))
                    || path == "/Sessions/Playing"
                    || path.starts_with("/UserFavoriteItems/")
                    || (path.starts_with("/UserItems/") && path.ends_with("/UserData"))
                    || (path.starts_with("/UserItems/") && path.ends_with("/Rating"))
            }
            "DELETE" => path.starts_with("/UserFavoriteItems/"),
            "GET" => path.starts_with("/MediaSegments/"),
            _ => false,
        };
        assert!(is_playback, "{asked}");
    }
}

#[test]
fn a_session_is_kept_until_it_is_refused() {
    let couch = Couch::start();
    let ask =
        |service: &couch::server::Service| service.refresher.library.aio.profiles("home").unwrap();
    couch.refresher.library.aio.profiles("home").unwrap();
    couch.refresher.library.aio.profiles("solo").unwrap();
    assert_eq!(couch.upstream.sign_in_count(), 2);

    // A restart signs nobody in.
    let restarted = couch::server::build(&couch.config).unwrap();
    ask(&restarted);
    assert_eq!(couch.upstream.sign_in_count(), 2);

    // A refused token does, once.
    couch.upstream.aio_mode.store(EXPIRED, Ordering::SeqCst);
    ask(&restarted);
    ask(&restarted);
    assert_eq!(couch.upstream.sign_in_count(), 3);
    ask(&couch::server::build(&couch.config).unwrap());
    assert_eq!(couch.upstream.sign_in_count(), 3);

    // The account behind a household changed, so its session is someone else's.
    let mut config = couch.config;
    config.households[0].user = couch::config::Secret::new("uuid-solo");
    assert_eq!(ask(&couch::server::build(&config).unwrap()).len(), 1);
    // A household that is gone leaves no session behind.
    config.households.remove(1);
    config.households.remove(0);
    couch::server::build(&config).unwrap();
    assert!(
        couch
            .refresher
            .library
            .keep
            .session("uuid-home")
            .unwrap()
            .is_none()
    );

    let mode = std::fs::metadata(couch.state_dir.join("keep.db"))
        .unwrap()
        .permissions();
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777,
        0o600
    );
}

#[test]
fn when_there_are_no_more_sign_ins_nobody_keeps_trying() {
    let couch = Couch::start_with(LIMITED);
    let aio = &couch.refresher.library.aio;
    let asked = aio.profiles("home").unwrap_err();
    assert_eq!(
        asked,
        couch::error::SourceError::SlowDown(Some(Duration::from_secs(90)))
    );
    for household in ["home", "solo", "home"] {
        assert_eq!(
            aio.profiles(household).unwrap_err(),
            couch::error::SourceError::Paused
        );
    }
    assert_eq!(couch.upstream.sign_in_count(), 1);
}

#[test]
fn the_front_end_is_served_carefully() {
    let couch = Couch::start();
    let page = couch.send("GET", "/", &[], None);
    assert_eq!(
        (page.status, page.text()),
        (200, "<!doctype html><title>Couch</title>")
    );
    assert_eq!(page.headers["x-content-type-options"], "nosniff");
    assert!(
        page.headers["content-security-policy"]
            .to_str()
            .unwrap()
            .contains("frame-ancestors 'none'")
    );
    let tag = page.headers["etag"].to_str().unwrap();
    assert_eq!(
        couch
            .send("GET", "/", &[("if-none-match", tag)], None)
            .status,
        304
    );
    // The copy we keep of a file goes when the file changes.
    let index = couch.config.site_dir.join("index.html");
    std::fs::write(index, "<!doctype html><title>Couch 2</title>").unwrap();
    assert_eq!(
        couch
            .send("GET", "/", &[("if-none-match", tag)], None)
            .text(),
        "<!doctype html><title>Couch 2</title>"
    );
    assert_eq!(couch.send("GET", "/state/couch.db", &[], None).status, 404);
    assert_eq!(
        couch
            .send("GET", "/", &[("host", "evil.example")], None)
            .status,
        421
    );
    let state = std::fs::metadata(&couch.state_dir).unwrap();
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&state.permissions()) & 0o777,
        0o700
    );
    assert!(couch.dir.path().exists());
}

#[test]
fn cors_is_off_by_default_and_only_allows_named_origins() {
    // Off by default: no Access-Control-* headers anywhere, preflight not approved.
    let off = Couch::start();
    let off_device = off.connect("home");
    let preflight_off = off.send(
        "OPTIONS",
        "/api/profiles",
        &[
            ("origin", "https://localhost"),
            ("access-control-request-method", "GET"),
            ("access-control-request-headers", "authorization"),
        ],
        None,
    );
    assert!(
        !preflight_off
            .headers
            .contains_key("access-control-allow-origin")
    );
    let get_off = off.send(
        "GET",
        "/api/profiles",
        &[
            ("authorization", off_device.header.as_str()),
            ("origin", "https://localhost"),
        ],
        None,
    );
    assert_eq!(get_off.status, 200);
    assert!(!get_off.headers.contains_key("access-control-allow-origin"));

    // On only for the exact configured origins.
    let enabled = Couch::start_with_cors(vec![
        "https://localhost".to_owned(),
        "capacitor://localhost".to_owned(),
    ]);
    let device = enabled.connect("home");

    // Preflight for a named origin succeeds without needing a token and never allows credentials.
    let preflight = enabled.send(
        "OPTIONS",
        "/api/home?profile=home",
        &[
            ("origin", "https://localhost"),
            ("access-control-request-method", "POST"),
            (
                "access-control-request-headers",
                "authorization, content-type",
            ),
        ],
        None,
    );
    assert_eq!(preflight.status, 204);
    assert_eq!(
        preflight.headers["access-control-allow-origin"],
        "https://localhost"
    );
    assert!(
        preflight.headers["access-control-allow-headers"]
            .to_str()
            .unwrap()
            .contains("Authorization")
    );
    assert!(
        preflight.headers["access-control-allow-methods"]
            .to_str()
            .unwrap()
            .contains("DELETE")
    );
    assert_eq!(preflight.headers["vary"], "Origin");
    assert!(
        !preflight
            .headers
            .contains_key("access-control-allow-credentials")
    );

    // Actual API call with Bearer token receives CORS headers and exposes Retry-After.
    let ok = enabled.send(
        "GET",
        "/api/profiles",
        &[
            ("authorization", device.header.as_str()),
            ("origin", "https://localhost"),
        ],
        None,
    );
    assert_eq!(ok.status, 200);
    assert_eq!(
        ok.headers["access-control-allow-origin"],
        "https://localhost"
    );
    assert_eq!(
        ok.headers["access-control-expose-headers"],
        "Retry-After, X-Couch-Timing"
    );
    assert_eq!(ok.headers["vary"], "Origin");
    assert!(!ok.headers.contains_key("access-control-allow-credentials"));

    // Unauthorized call still carries CORS for an allowed origin so the app can read the error.
    let unauth = enabled.send(
        "GET",
        "/api/profiles",
        &[("origin", "https://localhost")],
        None,
    );
    assert_eq!(unauth.status, 401);
    assert_eq!(
        unauth.headers["access-control-allow-origin"],
        "https://localhost"
    );

    // Pictures under /img/ also allow configured origins.
    device.page("/api/home?profile=home");
    let images = ok.json()["images"].as_str().unwrap().to_owned();
    let img = enabled.send(
        "GET",
        &format!("{images}card/titled000004.jpg"),
        &[("origin", "capacitor://localhost")],
        None,
    );
    assert_eq!(img.status, 200);
    assert_eq!(
        img.headers["access-control-allow-origin"],
        "capacitor://localhost"
    );
    assert_eq!(img.headers["vary"], "Origin");

    // Unknown origins (including null and file:// when tizen is not configured) are refused.
    for evil in [
        "https://evil.example",
        "null",
        "file://",
        "https://localhost:8443",
    ] {
        let bad_pre = enabled.send(
            "OPTIONS",
            "/api/profiles",
            &[("origin", evil), ("access-control-request-method", "GET")],
            None,
        );
        assert_eq!(bad_pre.status, 403, "{evil}");
        assert!(
            !bad_pre.headers.contains_key("access-control-allow-origin"),
            "{evil}"
        );
        let bad_get = enabled.send(
            "GET",
            "/api/profiles",
            &[("authorization", device.header.as_str()), ("origin", evil)],
            None,
        );
        assert_eq!(bad_get.status, 200);
        assert!(
            !bad_get.headers.contains_key("access-control-allow-origin"),
            "{evil}"
        );
        assert_eq!(bad_get.headers["vary"], "Origin");
    }

    // Front-end static files never get CORS headers.
    let site = enabled.send("GET", "/", &[("origin", "https://localhost")], None);
    assert_eq!(site.status, 200);
    assert!(!site.headers.contains_key("access-control-allow-origin"));

    // Legacy `null` and `file://` values in COUCH_CORS_ORIGINS are refused at startup with a clear message.
    for legacy in ["null", "file://"] {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = enabled.config.clone();
        cfg.state_dir = dir.path().join("state");
        cfg.cors_origins = vec![legacy.to_owned()];
        let err = match couch::server::build(&cfg) {
            Ok(_) => panic!("expected build to refuse {legacy}"),
            Err(err) => err.to_string(),
        };
        assert!(err.contains("tizen"), "{legacy}: {err}");
    }

    // `tizen` answers Access-Control-Allow-Origin with that same origin ONLY when Origin is null or file://
    // AND User-Agent contains Tizen; a sandboxed frame in an ordinary browser gets nothing.
    let tv_cors = Couch::start_with_cors(vec!["tizen".to_owned()]);
    let tv_device = tv_cors.connect("home");
    let tv_code = tv_cors.refresher.library.keep.new_code("home").unwrap();
    let tizen_ua = "Mozilla/5.0 (SMART-TV; LINUX; Tizen 4.0) AppleWebKit/537.36";
    let chrome_ua = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/131.0.0.0";

    for origin in ["null", "file://"] {
        // Real Samsung TV app succeeds on preflight and API calls. Its browser wants to read its own origin back.
        let tv_pre = tv_cors.send(
            "OPTIONS",
            "/api/connect",
            &[
                ("origin", origin),
                ("user-agent", tizen_ua),
                ("access-control-request-method", "POST"),
                ("access-control-request-headers", "content-type"),
            ],
            None,
        );
        assert_eq!(tv_pre.status, 204, "{origin}");
        assert_eq!(tv_pre.headers["access-control-allow-origin"], origin);
        assert!(
            !tv_pre
                .headers
                .contains_key("access-control-allow-credentials")
        );
        let tv_get = tv_cors.send(
            "GET",
            "/api/profiles",
            &[
                ("authorization", tv_device.header.as_str()),
                ("origin", origin),
                ("user-agent", tizen_ua),
            ],
            None,
        );
        assert_eq!(tv_get.status, 200, "{origin}");
        assert_eq!(tv_get.headers["access-control-allow-origin"], origin);

        // Sandboxed iframe in a regular browser (Chrome/no UA) is refused on preflight and gets no ACAO.
        for browser_headers in [
            vec![
                ("origin", origin),
                ("user-agent", chrome_ua),
                ("access-control-request-method", "POST"),
            ],
            vec![
                ("origin", origin),
                ("access-control-request-method", "POST"),
            ],
        ] {
            let browser_pre = tv_cors.send("OPTIONS", "/api/connect", &browser_headers, None);
            assert_eq!(browser_pre.status, 403, "{origin}");
            assert!(
                !browser_pre
                    .headers
                    .contains_key("access-control-allow-origin")
            );
        }
        let browser_connect = tv_cors.send(
            "POST",
            "/api/connect",
            &[
                ("origin", origin),
                ("user-agent", chrome_ua),
                ("x-real-ip", "198.51.100.44"),
            ],
            Some(&json!({ "code": tv_code, "name": "Sandboxed Iframe" }).to_string()),
        );
        assert!(
            !browser_connect
                .headers
                .contains_key("access-control-allow-origin"),
            "sandboxed browser iframe must never receive ACAO for {origin}"
        );
    }
    // On some models an app goes by the name of the TV's own browser: it gets in all the same.
    let like_the_browser = "Mozilla/5.0 (SMART-TV; LINUX; Tizen 6.5) AppleWebKit/537.36 SamsungBrowser/5.0 TV Safari/537.36";
    let app_pre = tv_cors.send(
        "OPTIONS",
        "/api/profiles",
        &[
            ("origin", "null"),
            ("user-agent", like_the_browser),
            ("access-control-request-method", "GET"),
        ],
        None,
    );
    assert_eq!(app_pre.status, 204);
    assert_eq!(app_pre.headers["access-control-allow-origin"], "null");
    // A frame on a website says where it stands, and is refused even with a Tizen User-Agent.
    let framed = tv_cors.send(
        "OPTIONS",
        "/api/profiles",
        &[
            ("origin", "null"),
            ("user-agent", tizen_ua),
            ("referer", "https://evil.example/frame"),
            ("access-control-request-method", "GET"),
        ],
        None,
    );
    assert_eq!(framed.status, 403);
    assert!(!framed.headers.contains_key("access-control-allow-origin"));
    // Unlisted web origins are still refused even with a Tizen User-Agent.
    let evil_pre = tv_cors.send(
        "OPTIONS",
        "/api/profiles",
        &[
            ("origin", "https://evil.example"),
            ("user-agent", tizen_ua),
            ("access-control-request-method", "GET"),
        ],
        None,
    );
    assert_eq!(evil_pre.status, 403);
}

#[test]
fn device_capabilities_and_inside_subtitles() {
    let couch = Couch::start();
    let home = couch.connect("home");
    home.page("/api/profiles");

    // 1. Browser: 1080p SDR, AAC/MP3/Opus/FLAC, no inside subtitles.
    let browser_req = json!({
        "can_play": {
            "containers": ["mkv", "mp4"],
            "video": ["h264", "hevc"],
            "audio": ["aac", "mp3", "opus", "flac"],
            "inside_subtitles": [],
            "hdr": false,
            "height": 1080
        }
    })
    .to_string();
    let browser_reply = home.send(
        "POST",
        "/api/play/movie-20?profile=home",
        Some(&browser_req),
    );
    assert_eq!(browser_reply.status, 200, "{}", browser_reply.text());
    let browser = browser_reply.json();
    assert_eq!(browser["status"], "ready");
    // 4K group disappeared completely; DTS-only file disappeared; surely-playable mixed file comes BEFORE unknown Codec:null file!
    let groups = browser["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["quality"], "full_hd");
    let files = groups[0]["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    assert_eq!(browser["chosen"], files[0]["id"]);
    assert_eq!(browser["stream"], "https://cdn.example/m20-mixed.mkv");
    // Read file has its own inside subtitle list (empty for browser since browser shows no inside subs);
    // unread file (`Codec: null`) has NO `subtitles` key at all!
    assert_eq!(files[0]["subtitles"], json!([]));
    assert!(files[1].get("subtitles").is_none(), "{}", files[1]);
    // Only playable AAC audio tracks appear (Track 0 DTS excluded), preserving real per-kind `track` numbers (1 and 2).
    assert_eq!(files[0]["audio"], json!(["nl", "en"]));
    let audio = browser["audio"].as_array().unwrap();
    assert_eq!(audio.len(), 2);
    assert_eq!(
        (
            &audio[0]["index"],
            &audio[0]["track"],
            &audio[0]["language"]
        ),
        (&json!(2), &json!(1), &json!("nl"))
    );
    assert_eq!(
        (
            &audio[1]["index"],
            &audio[1]["track"],
            &audio[1]["language"]
        ),
        (&json!(3), &json!(2), &json!("en"))
    );
    // Profile audio is ["original"] and movie-20 is English -> picks index 3 (playable en AAC, skipping unplayable Track 0 DTS).
    assert_eq!(browser["default_audio"], 3);
    // Browser gets NO embedded subtitles, only outside WebVTT tracks.
    for group in browser["subtitles"].as_array().unwrap() {
        for track in group["tracks"].as_array().unwrap() {
            assert_ne!(track["origin"], "embedded");
            assert!(track.get("track").is_none());
        }
    }
    assert_eq!(browser["hidden_inside"], json!([0, 1, 2]));

    // Switching profile audio preference to Dutch picks index 2 (track 1, nl AAC).
    let dutch_settings = json!({
        "language": "nl",
        "trailers": true,
        "ask_after": 3,
        "audio": ["nl", "en"],
        "subtitles": ["nl", "en"],
        "subtitles_on": true,
        "subtitle_size": "medium"
    })
    .to_string();
    assert_eq!(
        home.send("PUT", "/api/settings?profile=home", Some(&dutch_settings))
            .status,
        200
    );
    let play_id = browser["id"].as_str().unwrap();
    assert_eq!(
        home.page(&format!("/api/play/{play_id}?profile=home"))["default_audio"],
        2
    );

    // 2. Samsung TV (reuses cached search): text inside subtitles (`srt`, `ass`) offered, PGS excluded, `track` preserved!
    let samsung_req = json!({
        "can_play": {
            "containers": ["mkv", "mp4"],
            "video": ["h264", "hevc"],
            "audio": ["aac", "ac3", "eac3"],
            "inside_subtitles": ["srt", "ass"],
            "hdr": false,
            "height": 1080
        }
    })
    .to_string();
    let samsung = home
        .send(
            "POST",
            "/api/play/movie-20?profile=home",
            Some(&samsung_req),
        )
        .json();
    assert_eq!(samsung["status"], "ready");
    // FileCard.subtitles holds ONLY inside subtitles (`nl`, `en`), never outside French (`fr`).
    assert_eq!(
        samsung["groups"][0]["files"][0]["subtitles"],
        json!(["nl", "en"])
    );
    let subs = samsung["subtitles"].as_array().unwrap();
    let nl_emb = subs.iter().find(|group| group["language"] == "nl").unwrap()["tracks"]
        .as_array()
        .unwrap();
    assert_eq!(nl_emb[0]["origin"], "embedded");
    assert_eq!(
        (&nl_emb[0]["index"], &nl_emb[0]["track"]),
        (&json!(4), &json!(0))
    );
    let en_emb: Vec<&Value> =
        subs.iter().find(|group| group["language"] == "en").unwrap()["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|track| track["origin"] == "embedded")
            .collect();
    // PGS (track 1) was dropped; ASS (track 2) remains with its true file track number 2!
    assert_eq!(en_emb.len(), 1);
    assert_eq!(
        (&en_emb[0]["index"], &en_emb[0]["track"]),
        (&json!(6), &json!(2))
    );

    // The player finds the PGS track in the file by itself, so the app is told not to offer it.
    assert_eq!(samsung["hidden_inside"], json!([1]));

    // 3. Absent `can_play` (plays everything, e.g. Android TV): 4K HDR TrueHD is chosen; choosing mixed shows PGS too.
    let full = home
        .send("POST", "/api/play/movie-20?profile=home", Some("{}"))
        .json();
    assert_eq!(full["status"], "ready");
    assert_eq!(full["groups"][0]["quality"], "4k");
    assert_eq!(full["stream"], "https://cdn.example/m20-4k.mkv");
    let full_id = full["id"].as_str().unwrap();
    let mixed_id = full["groups"][1]["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["addon"] == "Harbour")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let switched = home
        .send(
            "POST",
            &format!("/api/play/{full_id}/choose?profile=home"),
            Some(&json!({ "file": mixed_id }).to_string()),
        )
        .json();
    let en_all_emb: Vec<u64> = switched["subtitles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["language"] == "en")
        .unwrap()["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|track| track["origin"] == "embedded")
        .map(|track| track["track"].as_u64().unwrap())
        .collect();
    assert_eq!(en_all_emb, [1, 2]);
    assert!(switched.get("hidden_inside").is_none(), "{switched}");

    // 4. `not_playable` vs `no_streams`: movie-21 plays on TV, but nothing left for the browser.
    let not_playable = home
        .send(
            "POST",
            "/api/play/movie-21?profile=home",
            Some(&browser_req),
        )
        .json();
    assert_eq!(not_playable["status"], "failed");
    assert_eq!(not_playable["reason"], "not_playable");
    let on_tv = home
        .send("POST", "/api/play/movie-21?profile=home", Some("{}"))
        .json();
    assert_eq!(on_tv["status"], "ready");
    assert_eq!(on_tv["stream"], "https://cdn.example/only-4k-truehd.mkv");

    // movie-22 has nothing found upstream -> `no_streams`.
    let no_streams = home
        .send(
            "POST",
            "/api/play/movie-22?profile=home",
            Some(&browser_req),
        )
        .json();
    assert_eq!(no_streams["status"], "failed");
    assert_eq!(no_streams["reason"], "no_streams");
}

#[test]
fn a_message_in_place_of_a_subtitle_never_reaches_the_screen() {
    let couch = Couch::start();
    let home = couch.connect("home");
    home.page("/api/profiles");
    let message = "WEBVTT\n\nheader\n00:00:01.000 --> 02:00:00.000\n&gt;&gt;OpenSubtitles v3+ v0.0.4&lt;&lt;\nerror getting sub, Sub ID:8288975\n";
    couch
        .upstream
        .custom_subtitles
        .lock()
        .unwrap()
        .insert("1005".to_owned(), message.to_owned());
    let french = |play: &Value| -> String {
        let group = play["subtitles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|group| group["language"] == "fr")
            .expect("still offered: it may come back")
            .clone();
        group["tracks"][0]["url"].as_str().unwrap().to_owned()
    };
    let play = home
        .send("POST", "/api/play/movie-1?profile=home", Some("{}"))
        .json();
    let reply = home.get(&french(&play));
    assert_eq!(
        (reply.status, reply.text()),
        (422, r#"{"error":"wrong_subtitle"}"#)
    );

    // Nothing of it is remembered: when the source has the words again, they are there.
    couch.upstream.custom_subtitles.lock().unwrap().clear();
    let play_id = play["id"].as_str().unwrap();
    let polled = home.page(&format!("/api/play/{play_id}?profile=home"));
    let reply = home.get(&french(&polled));
    assert_eq!(reply.status, 200);
    assert!(reply.text().contains("Bonjour!"));
}

#[test]
fn words_the_box_cannot_get_come_straight_from_the_list() {
    let couch = Couch::start();
    let home = couch.connect("home");
    home.page("/api/profiles");
    couch.upstream.custom_subtitles.lock().unwrap().insert(
        "1005".to_owned(),
        "WEBVTT\n\n00:00:01.000 --> 02:00:00.000\nerror getting sub, Sub ID:8288975\n".to_owned(),
    );
    let srt = |words: &str| format!("1\r\n00:00:01,000 --> 00:00:03,500\r\n{words}\r\n");
    couch.upstream.direct_words.lock().unwrap().extend([
        ("movie/tt1".to_owned(), "77".to_owned(), srt("Un autre")),
        (
            "movie/tt1".to_owned(),
            "8288975".to_owned(),
            srt("Bonjour, Thom."),
        ),
    ]);
    let play = home
        .send("POST", "/api/play/movie-1?profile=home", Some("{}"))
        .json();
    let url = play["subtitles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["language"] == "fr")
        .unwrap()["tracks"][0]["url"]
        .as_str()
        .unwrap()
        .to_owned();
    let expected = "WEBVTT\n\n00:00:01.000 --> 00:00:03.500\nBonjour, Thom.\n";
    let reply = home.get(&url);
    assert_eq!((reply.status, reply.text()), (200, expected));
    let asked = || couch.upstream.direct_words_asked.lock().unwrap().clone();
    assert_eq!(
        asked(),
        ["/subtitles/movie/tt1.json", "/subtitles/file/8288975"]
    );
    // From then on it is held here like any other.
    assert_eq!(home.get(&url).text(), expected);
    assert_eq!(asked().len(), 2);
}

#[test]
fn outside_subtitles_are_checked_and_bad_ones_are_remembered() {
    let couch = Couch::start();
    let home = couch.connect("home");
    home.page("/api/profiles");

    let play = home
        .send("POST", "/api/play/movie-1?profile=home", Some("{}"))
        .json();
    assert_eq!(play["status"], "ready");
    let play_id = play["id"].as_str().unwrap();

    // First file lists ONLY its inside subtitle (`nl`), never external `en` or `fr`;
    // unread second file omits `subtitles` completely.
    assert_eq!(play["groups"][0]["files"][0]["subtitles"], json!(["nl"]));
    assert!(play["groups"][0]["files"][1].get("subtitles").is_none());

    // Outside French subtitle with only 3 cues (not enough text to judge) is let through.
    let fr_url = play["subtitles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["language"] == "fr")
        .unwrap()["tracks"][0]["url"]
        .as_str()
        .unwrap();
    assert_eq!(home.get(fr_url).status, 200);

    // Outside English tracks: one valid (1002), one Hebrew (1003), one 30%-length (1004).
    let en_tracks = play["subtitles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["language"] == "en")
        .unwrap()["tracks"]
        .as_array()
        .unwrap();
    assert_eq!(en_tracks.len(), 3);
    let mut good_count = 0;
    let mut bad_urls = Vec::new();
    for track in en_tracks {
        let url = track["url"].as_str().unwrap();
        let reply = home.get(url);
        if reply.status == 200 {
            good_count += 1;
            assert!(reply.text().starts_with("WEBVTT"));
        } else {
            assert_eq!(
                (reply.status, reply.text()),
                (422, r#"{"error":"wrong_subtitle"}"#),
                "{url}"
            );
            bad_urls.push(url.to_owned());
        }
    }
    assert_eq!((good_count, bad_urls.len()), (1, 2));

    // Re-fetching a remembered bad subtitle immediately answers 422 without hitting AIOStreams again.
    let asked_before = couch.upstream.aio_asked().len();
    let again = home.get(&bad_urls[0]);
    assert_eq!(
        (again.status, again.text()),
        (422, r#"{"error":"wrong_subtitle"}"#)
    );
    assert_eq!(couch.upstream.aio_asked().len(), asked_before);

    // Later answers for this file leave out the two bad subtitles (both same session and fresh search).
    let polled = home.page(&format!("/api/play/{play_id}?profile=home"));
    let remaining = polled["subtitles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["language"] == "en")
        .unwrap()["tracks"]
        .as_array()
        .unwrap();
    assert_eq!(remaining.len(), 1);
    let refreshed = home
        .send(
            "POST",
            "/api/play/movie-1?profile=home",
            Some(r#"{"refresh":true}"#),
        )
        .json();
    let refreshed_en = refreshed["subtitles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["language"] == "en")
        .unwrap()["tracks"]
        .as_array()
        .unwrap();
    assert_eq!(refreshed_en.len(), 1);
}

#[test]
fn stranger_and_abuse_checks_on_all_new_calls() {
    let couch = Couch::start();
    let home = couch.connect("home");
    let solo = couch.connect("solo");
    home.page("/api/profiles");
    solo.page("/api/profiles");

    // 1. Another profile in the same household AND another household cannot touch `home`'s play session.
    let home_play = home
        .send("POST", "/api/play/movie-1?profile=home", Some("{}"))
        .json();
    let home_play_id = home_play["id"].as_str().unwrap();
    let home_file_id = home_play["chosen"].as_str().unwrap();
    let home_sub_url = home_play["subtitles"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|group| group["tracks"].as_array().unwrap())
        .find_map(|track| track["url"].as_str())
        .unwrap();
    let solo_play = solo
        .send("POST", "/api/play/movie-1?profile=solo", Some("{}"))
        .json();
    let solo_play_id = solo_play["id"].as_str().unwrap();
    let solo_file_id = solo_play["chosen"].as_str().unwrap();

    for (who, profile) in [(&home, "home-kids"), (&solo, "solo")] {
        assert_eq!(
            who.get(&format!("/api/play/{home_play_id}?profile={profile}"))
                .status,
            404
        );
        assert_eq!(
            who.send(
                "DELETE",
                &format!("/api/play/{home_play_id}?profile={profile}"),
                None
            )
            .status,
            404
        );
        assert_eq!(
            who.send(
                "POST",
                &format!("/api/play/{home_play_id}/choose?profile={profile}"),
                Some(&json!({ "file": home_file_id }).to_string()),
            )
            .status,
            404
        );
        assert_eq!(
            who.send(
                "POST",
                &format!("/api/play/{home_play_id}/reject?profile={profile}"),
                Some("{}"),
            )
            .status,
            404
        );
        assert_eq!(
            who.send(
                "POST",
                &format!("/api/play/{home_play_id}/report?profile={profile}"),
                Some(r#"{"event":"start","position_ms":0}"#),
            )
            .status,
            404
        );
    }
    assert_eq!(solo.get(home_sub_url).status, 404);

    // 2. Someone else's file id or an unplayable file id is refused on choose and reject.
    assert_eq!(
        home.send(
            "POST",
            &format!("/api/play/{home_play_id}/choose?profile=home"),
            Some(&json!({ "file": solo_file_id }).to_string()),
        )
        .status,
        400
    );
    assert_eq!(
        home.send(
            "POST",
            &format!("/api/play/{home_play_id}/reject?profile=home"),
            Some(&json!({ "file": solo_file_id }).to_string()),
        )
        .status,
        400
    );
    assert_eq!(
        solo.send(
            "POST",
            &format!("/api/play/{solo_play_id}/choose?profile=solo"),
            Some(&json!({ "file": home_file_id }).to_string()),
        )
        .status,
        400
    );
    // Unplayable 4K file cannot be forced via choose on a 1080p browser session.
    let browser_play = home
        .send(
            "POST",
            "/api/play/movie-20?profile=home",
            Some(r#"{"can_play":{"height":1080,"hdr":false,"audio":["aac"]}}"#),
        )
        .json();
    let full_play = home
        .send("POST", "/api/play/movie-20?profile=home", Some("{}"))
        .json();
    let uhd_file_id = full_play["groups"][0]["files"][0]["id"].as_str().unwrap();
    assert_eq!(
        home.send(
            "POST",
            &format!(
                "/api/play/{}/choose?profile=home",
                browser_play["id"].as_str().unwrap()
            ),
            Some(&json!({ "file": uhd_file_id }).to_string()),
        )
        .status,
        400
    );

    // 3. Very long or odd input is refused cleanly with 400/404/413.
    let huge = format!(r#"{{"can_play":{{"video":["{}"]}}}}"#, "a".repeat(5000));
    assert_eq!(
        home.send("POST", "/api/play/movie-1?profile=home", Some(&huge))
            .status,
        413
    );
    for bad_play_body in [
        r#"{"can_play":{"video":["H264"]}}"#,
        r#"{"can_play":{"height":0}}"#,
        r#"{"can_play":{"height":99999}}"#,
        r#"{"can_play":{"unknown":true}}"#,
        r#"{"can_play":{"audio":["a-very-long-codec-name-over-twenty"]}}"#,
        r#"{"season":10000,"episode":1}"#,
    ] {
        let path = if bad_play_body.contains("season") {
            "/api/play/series-1000?profile=home"
        } else {
            "/api/play/movie-1?profile=home"
        };
        assert_eq!(
            home.send("POST", path, Some(bad_play_body)).status,
            400,
            "{bad_play_body}"
        );
    }
    assert_eq!(
        home.send(
            "POST",
            &format!("/api/play/{home_play_id}/report?profile=home"),
            Some(r#"{"event":"progress","position_ms":9999999999999}"#),
        )
        .status,
        400
    );
    assert_eq!(
        home.send(
            "POST",
            &format!("/api/play/{home_play_id}/choose?profile=home"),
            Some(r#"{"file":"../etc/passwd"}"#),
        )
        .status,
        400
    );
    assert_eq!(home.get("/api/subtitles/..%2Fetc%2Fpasswd").status, 404);
    assert_eq!(
        home.get(&format!("/api/live?profile=home&q={}", "a".repeat(101)))
            .status,
        400
    );
    assert_eq!(home.get("/api/live?profile=home&q=bad%0Aline").status, 400);
    assert_eq!(
        home.send("PUT", "/api/live/not-a-channel/saved?profile=home", None)
            .status,
        404
    );

    // 4. Many concurrent play searches at once are capped cleanly per household (`409 search_busy`, 5 live threads).
    // Launch 5 plays concurrently so all 5 threads stay in flight together despite PLAY_WAIT (800ms).
    couch.upstream.play_delay_ms.store(2200, Ordering::SeqCst);
    let home_ref = &home;
    let running_ids: Vec<String> = std::thread::scope(|scope| {
        let handles: Vec<_> = (10..15)
            .map(|movie_num| {
                scope.spawn(move || {
                    let reply = home_ref.send(
                        "POST",
                        &format!("/api/play/movie-{movie_num}?profile=home"),
                        Some("{}"),
                    );
                    assert_eq!(reply.status, 202, "movie-{movie_num}");
                    reply.json()["id"].as_str().unwrap().to_owned()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });
    let sixth = home.send("POST", "/api/play/movie-15?profile=home", Some("{}"));
    assert_eq!(
        (sixth.status, sixth.text()),
        (409, r#"{"error":"search_busy"}"#)
    );
    // Another household is still free to search.
    let solo_run = solo.send("POST", "/api/play/movie-15?profile=solo", Some("{}"));
    assert_eq!(solo_run.status, 202);
    // Cancelling marks the session cancelled, while its live upstream thread still counts until done.
    assert_eq!(
        home.send(
            "DELETE",
            &format!("/api/play/{}?profile=home", running_ids[0]),
            None,
        )
        .status,
        200
    );
    assert_eq!(
        home.send("POST", "/api/play/movie-16?profile=home", Some("{}"))
            .status,
        409
    );
    couch.upstream.play_delay_ms.store(0, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(2400));
    let after_done = home.send("POST", "/api/play/movie-16?profile=home", Some("{}"));
    assert_eq!(after_done.status, 200);
}

#[test]
fn rows_keep_only_out_at_home_titles_with_variety_and_stills() {
    let couch = Couch::start();
    // Put cinema-only (701), future-digital (702), old-classic (703) and five films of one collection
    // (710..=714) right at the top of the popular catalogue.
    *couch.upstream.extra_popular_movies.lock().unwrap() =
        vec![701, 702, 703, 710, 711, 712, 713, 714];
    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");
    let home = device.page("/api/home?profile=home");
    assert_eq!(home["has_all_rows"], true);
    assert_eq!(
        home["titles"]["series-1000"]["place"]["still"],
        "still100005.jpg"
    );
    assert!(home["titles"]["movie-4"]["place"].get("still").is_none());

    let collection: HashSet<&str> = [
        "movie-710",
        "movie-711",
        "movie-712",
        "movie-713",
        "movie-714",
    ]
    .into_iter()
    .collect();

    // Check every recommended row on Home: no cinema-only or future titles, at most 1 from one collection
    // per row and at most 2 across the page.
    let mut page_col_count = 0usize;
    for row in home["rows"].as_array().unwrap().iter().skip(1) {
        let ids = words(&row["titles"]);
        assert!(!ids.contains(&"movie-701".to_owned()), "{row}");
        assert!(!ids.contains(&"movie-702".to_owned()), "{row}");
        let col_count = ids
            .iter()
            .filter(|id| collection.contains(id.as_str()))
            .count();
        assert!(col_count <= 1, "too many from collection in {row}");
        page_col_count += col_count;
    }
    assert!(page_col_count <= 2, "too many from collection on page");

    // "Popular now" on /api/search also drops cinema-only/future films, keeps the old classic, and enforces variety.
    let popular = device.page("/api/search?profile=home");
    let pop_ids = words(&popular["rows"][0]["titles"]);
    assert!(!pop_ids.contains(&"movie-701".to_owned()));
    assert!(!pop_ids.contains(&"movie-702".to_owned()));
    assert!(pop_ids.contains(&"movie-703".to_owned()));
    let pop_col: Vec<usize> = pop_ids
        .iter()
        .enumerate()
        .filter(|(_, id)| collection.contains(id.as_str()))
        .map(|(idx, _)| idx)
        .collect();
    assert_eq!(pop_col.len(), 2, "{pop_ids:?}");
    assert!(pop_col[1] > pop_col[0] + 1, "adjacent in {pop_ids:?}");

    // Search, Saved, and Title pages still find unreleased titles with is_out: false and out_on.
    let found = device.page("/api/search?profile=home&q=unreleased");
    assert_eq!(
        words(&found["rows"][0]["titles"]),
        ["movie-701", "movie-702", "series-1701"]
    );
    assert_eq!(found["titles"]["movie-701"]["is_out"], false);
    assert!(found["titles"]["movie-701"].get("out_on").is_none());
    assert_eq!(found["titles"]["movie-702"]["is_out"], false);
    assert_eq!(found["titles"]["movie-702"]["out_on"], "2027-03-12");
    assert_eq!(found["titles"]["series-1701"]["is_out"], false);
    assert_eq!(found["titles"]["series-1701"]["out_on"], "2027-03-12");

    let page_702 = device.page("/api/title/movie-702?profile=home");
    assert_eq!(page_702["title"]["is_out"], false);
    assert_eq!(page_702["title"]["out_on"], "2027-03-12");
    let page_703 = device.page("/api/title/movie-703?profile=home");
    assert_eq!(page_703["title"]["is_out"], true);
    assert!(page_703["title"].get("out_on").is_none());

    // Saving an unreleased title keeps it visible in /api/saved with is_out: false and out_on.
    assert_eq!(
        device
            .send("PUT", "/api/saved/movie-702?profile=home", None)
            .status,
        200
    );
    let saved = device.page("/api/saved?profile=home");
    let soon = row(&saved, "list_soon").unwrap();
    assert!(words(&soon["titles"]).contains(&"movie-702".to_owned()));
    assert_eq!(saved["titles"]["movie-702"]["is_out"], false);
    assert_eq!(saved["titles"]["movie-702"]["out_on"], "2027-03-12");

    // Verify release_dates rode on the existing /3/movie/{id} call (no extra /release_dates endpoint calls).
    let tmdb_calls = couch.upstream.tmdb_asked();
    assert!(
        tmdb_calls
            .iter()
            .any(|call| call.contains("/3/movie/702?") && call.contains("release_dates"))
    );
    assert!(
        tmdb_calls
            .iter()
            .all(|call| !call.contains("/release_dates"))
    );
}

#[test]
fn live_tv_reads_any_two_letter_pipe_country_and_keeps_channel_number_order() {
    let couch = Couch::start();
    *couch.upstream.extra_live_channels.lock().unwrap() = vec![
        json!({
            "Id": "c1000000000000000000000000000020",
            "Name": "AL| RTSH 2 HD",
            "Type": "TvChannel",
            "Genres": ["AL| ALBANIA GENERAL"],
            "ChannelNumber": "20"
        }),
        json!({
            "Id": "c1000000000000000000000000000021",
            "Name": "AL| Top Channel FHD",
            "Type": "TvChannel",
            "Genres": ["AL| ALBANIA GENERAL"],
            "ChannelNumber": "2"
        }),
        json!({
            "Id": "c1000000000000000000000000000022",
            "Name": "AL| Klan HD",
            "Type": "TvChannel",
            "Genres": ["AL| ALBANIA GENERAL"],
            "ChannelNumber": "12"
        }),
        json!({
            "Id": "c1000000000000000000000000000023",
            "Name": "BA| BHT 1 HD",
            "Type": "TvChannel",
            "Genres": ["BA| BOSNIA"],
            "ChannelNumber": "30"
        }),
    ];
    let home = couch.connect("home");
    couch.refresher.tick().unwrap();
    couch.wait_for_live_tasks();

    let live = home.page("/api/live?profile=home");
    let countries = words(&live["countries"]);
    assert!(countries.contains(&"AL".to_owned()), "{countries:?}");
    assert!(countries.contains(&"BA".to_owned()), "{countries:?}");

    let albanian = home.page("/api/live?profile=home&country=AL");
    let al_names: Vec<&str> = albanian["channels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|channel| channel["name"].as_str().unwrap())
        .collect();
    // Strictly in ChannelNumber order: 2, 12, 20.
    assert_eq!(al_names, ["Top Channel", "Klan", "RTSH 2"]);
}

#[test]
fn outside_subtitles_respect_rate_limits_with_retry_after_and_cache_for_the_day() {
    let couch = Couch::start();
    let home = couch.connect("home");
    let play = home
        .send("POST", "/api/play/movie-1?profile=home", Some("{}"))
        .json();
    let play_id = play["id"].as_str().unwrap();

    let sub_url_of = |lang: &str| {
        play["subtitles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|group| group["language"] == lang)
            .unwrap()["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|track| track["url"].is_string())
            .unwrap()["url"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let nl_url = sub_url_of("nl");
    let fr_url = sub_url_of("fr");

    // 1. Fetch Dutch subtitle once -> succeeds and is cached for the rest of the day.
    let first = home.get(&nl_url);
    assert_eq!(first.status, 200);
    assert!(first.text().starts_with("WEBVTT"));

    // Even while AIOStreams rate-limits subtitles, choosing the cached subtitle asks AIOStreams nothing!
    couch
        .upstream
        .subtitle_mode
        .store(LIMITED, Ordering::SeqCst);
    let asked_before = couch.upstream.aio_asked().len();
    let cached = home.get(&nl_url);
    assert_eq!(cached.status, 200);
    assert_eq!(cached.text(), first.text());
    assert_eq!(couch.upstream.aio_asked().len(), asked_before);

    // 2. An uncached subtitle during upstream 429 returns 429 with Retry-After and is NOT marked wrong.
    let limited = home.get(&fr_url);
    assert_eq!(limited.status, 429);
    let retry_secs: u64 = limited.headers["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(retry_secs >= 1, "{retry_secs}");

    // During the pause window, another uncached subtitle request also gets 429 + Retry-After
    // without hammering AIOStreams, while playstate reporting keeps working on its own fetcher!
    let asked_during = couch.upstream.aio_asked().len();
    let paused = home.get(&fr_url);
    assert_eq!(paused.status, 429);
    assert!(paused.headers.contains_key("retry-after"));
    assert_eq!(couch.upstream.aio_asked().len(), asked_during);
    assert_eq!(
        home.send(
            "POST",
            &format!("/api/play/{play_id}/report?profile=home"),
            Some(r#"{"event":"progress","position_ms":60000}"#),
        )
        .status,
        200
    );

    // Verify the French subtitle was NOT blacklisted in bad_subtitle (still present in play state).
    let polled = home.page(&format!("/api/play/{play_id}?profile=home"));
    assert!(
        polled["subtitles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|group| group["language"] == "fr")
    );

    // 3. Separate server instance tests upstream 502 refusal -> 503 with Retry-After, never marked wrong,
    //    and succeeds once upstream recovers.
    let couch2 = Couch::start();
    let home2 = couch2.connect("home");
    let play2 = home2
        .send("POST", "/api/play/movie-1?profile=home", Some("{}"))
        .json();
    let fr_url2 = play2["subtitles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["language"] == "fr")
        .unwrap()["tracks"][0]["url"]
        .as_str()
        .unwrap()
        .to_owned();
    couch2.upstream.subtitle_mode.store(DOWN, Ordering::SeqCst);
    let refused = home2.get(&fr_url2);
    assert_eq!(refused.status, 503);
    assert!(refused.headers.contains_key("retry-after"));
    // Once upstream recovers, fetching that same subtitle succeeds (it was never marked as bad).
    couch2.upstream.subtitle_mode.store(FINE, Ordering::SeqCst);
    let recovered = home2.get(&fr_url2);
    assert_eq!(recovered.status, 200);
    assert!(recovered.text().starts_with("WEBVTT"));
}

#[test]
fn fresh_cache_first_home_page_returns_quickly_and_backfills_legacy_titles() {
    let couch = Couch::start();
    // Simulate slow AIOStreams /Similar calls: a fresh cache must not wait on them for the first page.
    couch
        .upstream
        .similar_delay_ms
        .store(1500, Ordering::SeqCst);
    let device = couch.connect("home");
    let start = Instant::now();
    let first = device.page("/api/home?profile=home");
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "first home page waited too long: {:?}",
        start.elapsed()
    );
    assert_eq!(first["has_all_rows"], false);
    assert!(!first["rows"].as_array().unwrap().is_empty());

    // Speed up /Similar so the background complete build finishes and flips has_all_rows to true.
    couch.upstream.similar_delay_ms.store(0, Ordering::SeqCst);
    couch.wait_for_all_rows("home");
    let full = device.page("/api/home?profile=home");
    assert_eq!(full["has_all_rows"], true);

    // Seed an older saved title without release_dates/collection info and verify slow backfill reads it once.
    let legacy = couch::tmdb::Fetched {
        title: couch::title::Title {
            id: couch::title::TitleId::tmdb(couch::title::Kind::Movie, 702),
            kind: couch::title::Kind::Movie,
            name: "Legacy 702".into(),
            original_name: None,
            has_original_name: false,
            imdb_id: None,
            year: Some("2026".into()),
            last_year: None,
            released: Some("2026-11-20".into()),
            home_release: None,
            collection: None,
            has_release_info: false,
            has_genre_keywords: true,
            minutes: Some(100),
            genres: vec!["drama".into()],
            synopsis: String::new(),
            cast: Vec::new(),
            directors: Vec::new(),
            popularity: 1.0,
            vote_average: 7.5,
            vote_count: 500,
            status: Some("Released".into()),
            has_providers_info: false,
            provider_countries: Vec::new(),
            trailer: None,
            language: Some("en".into()),
            seasons: Vec::new(),
            art: couch::title::Art::default(),
        },
        texts: std::collections::BTreeMap::new(),
    };
    couch.refresher.library.store.save_title(&legacy).unwrap();
    let before = couch.upstream.tmdb_asked().len();
    assert!(
        !couch
            .refresher
            .library
            .backfill_titles(10)
            .unwrap()
            .is_empty()
    );
    assert_eq!(couch.upstream.tmdb_asked().len(), before + 1);
    let updated = device.page("/api/title/movie-702?profile=home");
    assert_eq!(updated["title"]["is_out"], false);
    assert_eq!(updated["title"]["out_on"], "2027-03-12");

    // Second backfill pass sees nothing left and makes zero TMDB requests.
    let after = couch.upstream.tmdb_asked().len();
    assert!(
        couch
            .refresher
            .library
            .backfill_titles(10)
            .unwrap()
            .is_empty()
    );
    assert_eq!(couch.upstream.tmdb_asked().len(), after);
}

#[test]
fn stranger_ip_limits_never_lock_out_devices_and_calls_count_once() {
    let couch = Couch::start();
    let home = couch.connect("home");
    let profiles = home.page("/api/profiles");
    let images = profiles["images"].as_str().unwrap().to_owned();
    home.page("/api/home?profile=home");

    // Exhaust the stranger per-IP API limit on 198.51.100.7 (300/min). The minute may turn over halfway,
    // so there are enough questions here for one of the two minutes to be full.
    let mut saw_limit = false;
    for _ in 0..610 {
        let reply = couch.send("GET", "/api/health", &[("x-real-ip", "198.51.100.7")], None);
        if reply.status == 429 {
            saw_limit = true;
            break;
        }
    }
    assert!(saw_limit);

    // A valid device token from that exact same IP is checked before stranger IP limits and succeeds.
    let authed = couch.send(
        "GET",
        "/api/home?profile=home",
        &[
            ("authorization", home.header.as_str()),
            ("x-real-ip", "198.51.100.7"),
        ],
        None,
    );
    assert_eq!(authed.status, 200);

    // Exhaust the stranger per-IP file limit on 198.51.100.8 (1500/min) with bogus picture keys.
    let mut saw_file_limit = false;
    for _ in 0..3010 {
        let reply = couch.send(
            "GET",
            "/img/badkey/card/titled000004.jpg",
            &[("x-real-ip", "198.51.100.8")],
            None,
        );
        if reply.status == 429 {
            saw_file_limit = true;
            break;
        }
    }
    assert!(saw_file_limit);

    // A valid picture key from that same IP is checked before stranger limits and succeeds.
    let good_img = couch.send(
        "GET",
        &format!("{images}card/titled000004.jpg"),
        &[("x-real-ip", "198.51.100.8")],
        None,
    );
    assert_eq!(good_img.status, 200);

    // Each API call counts once against DEVICE_PER_MINUTE (200), not twice:
    // we already used 3 calls on `home` (profiles, home, home); 150 more profile calls must all succeed.
    for count in 0..150 {
        let reply = home.get("/api/home?profile=home");
        assert_eq!(reply.status, 200, "failed at call {count}");
    }
    // Continuing past 200 total calls in a minute hits 429 cleanly.
    let mut device_limited = false;
    for _ in 0..600 {
        if home.get("/api/home?profile=home").status == 429 {
            device_limited = true;
            break;
        }
    }
    assert!(device_limited);
}

#[test]
fn code_gate_ipv6_48_shares_mistakes_and_clean_family_connects() {
    let couch = Couch::start();
    let code = couch.refresher.library.keep.new_code("home").unwrap();
    // 5 wrong guesses across 5 distinct /64s inside the same IPv6 /48 share one mistake counter.
    for subnet in 0..5 {
        let address = format!("2001:db8:cafe:{subnet}::1");
        let reply = couch.send(
            "POST",
            "/api/connect",
            &[("x-real-ip", &address)],
            Some(r#"{"code":"AAAAAAAA"}"#),
        );
        assert_eq!(reply.status, 403, "{address}");
    }
    // A 6th try from a 6th /64 in the same /48 hits CodeGate's 2s backoff.
    let blocked = couch.send(
        "POST",
        "/api/connect",
        &[("x-real-ip", "2001:db8:cafe:5::1")],
        Some(&json!({ "code": code }).to_string()),
    );
    assert_eq!(blocked.status, 429);
    assert_eq!(blocked.headers["retry-after"], "2");

    // Meanwhile a clean family address connects right away.
    let family = couch.send(
        "POST",
        "/api/connect",
        &[("x-real-ip", "203.0.113.50")],
        Some(&json!({ "code": code }).to_string()),
    );
    assert_eq!(family.status, 200);
}

#[test]
fn non_local_hosts_without_client_ip_header_refuses_to_start() {
    let couch = Couch::start();
    let dir = tempfile::tempdir().unwrap();
    let mut config = couch.config;
    config.state_dir = dir.path().join("state");
    config.hosts = vec!["couch.example.org".to_owned()];
    config.client_ip_header = None;
    let err = match couch::server::build(&config) {
        Ok(_) => panic!("expected build to fail without COUCH_CLIENT_IP_HEADER"),
        Err(err) => err.to_string(),
    };
    assert!(
        err.contains("COUCH_CLIENT_IP_HEADER") && err.contains("COUCH_HOSTS"),
        "{err}"
    );
    // Local-only hosts still start cleanly without a proxy IP header.
    config.hosts = vec!["127.0.0.1:4185".to_owned(), "localhost:4185".to_owned()];
    assert!(couch::server::build(&config).is_ok());
}

#[test]
fn oversized_live_tv_channel_logo_is_refused() {
    let couch = Couch::start();
    *couch.upstream.extra_live_channels.lock().unwrap() = vec![json!({
        "Id": "c1000000000000000000000000000090",
        "Name": "NL| Huge Logo TV",
        "Type": "TvChannel",
        "Genres": ["NL| ALGEMEEN"],
        "ChannelNumber": "90",
        "ImageTags": { "Primary": "logo-huge" }
    })];
    let device = couch.connect("home");
    let images = device.page("/api/profiles")["images"]
        .as_str()
        .unwrap()
        .to_owned();
    couch.refresher.tick().unwrap();
    couch.wait_for_live_tasks();
    let live = device.page("/api/live?profile=home");
    let huge = live["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|channel| channel["name"] == "Huge Logo TV")
        .unwrap();
    let logo = huge["logo"].as_str().unwrap();
    let reply = couch.send("GET", &format!("{images}channel/{logo}"), &[], None);
    assert_eq!(reply.status, 404);
}

#[test]
fn play_threads_and_sessions_are_isolated_per_household() {
    let couch = Couch::start();
    let (home, solo) = (couch.connect("home"), couch.connect("solo"));
    home.page("/api/home?profile=home");
    solo.page("/api/home?profile=solo");
    couch.wait_for_all_rows("home");
    couch.wait_for_all_rows("solo");

    // Everybody goes at once here: this is about the threads, not about sparing the cloud.
    let pace = Pace {
        pressed_max: 50,
        ..Pace::default()
    };
    couch
        .playback
        .set_test_search_pace(Duration::from_secs(20), Duration::from_secs(5), pace);

    // 1. solo spamming start + cancel hits solo's own 5-thread limit and never blocks home.
    couch.upstream.play_delay_ms.store(2200, Ordering::SeqCst);
    let solo_ref = &solo;
    std::thread::scope(|scope| {
        let handles: Vec<_> = (10..15)
            .map(|num| {
                scope.spawn(move || {
                    let started = solo_ref.send(
                        "POST",
                        &format!("/api/play/movie-{num}?profile=solo"),
                        Some("{}"),
                    );
                    assert_eq!(started.status, 202);
                    let id = started.json()["id"].as_str().unwrap().to_owned();
                    assert_eq!(
                        solo_ref
                            .send("DELETE", &format!("/api/play/{id}?profile=solo"), None)
                            .status,
                        200
                    );
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
    });
    assert_eq!(
        solo.send("POST", "/api/play/movie-15?profile=solo", Some("{}"))
            .status,
        409
    );
    // home can still start playback immediately.
    let home_started = home.send("POST", "/api/play/movie-4?profile=home", Some("{}"));
    assert_eq!(home_started.status, 202);
    couch.upstream.play_delay_ms.store(0, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(2400));

    // Poll home's play until ready and grab a valid Dutch external subtitle URL.
    let home_play_id = home_started.json()["id"].as_str().unwrap().to_owned();
    let home_ready = home.page(&format!("/api/play/{home_play_id}?profile=home"));
    assert_eq!(home_ready["status"], "ready");
    let home_sub_url = home_ready["subtitles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["language"] == "nl")
        .unwrap()["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|track| track["url"].as_str().map(ToOwned::to_owned))
        .unwrap();

    // 2. solo minting 40 cached play sessions evicts solo's oldest session, never home's.
    let mut solo_ids = Vec::new();
    for _ in 0..40 {
        let reply = solo.send("POST", "/api/play/movie-1?profile=solo", Some("{}"));
        assert_eq!(reply.status, 200);
        solo_ids.push(reply.json()["id"].as_str().unwrap().to_owned());
    }
    assert_eq!(
        solo.get(&format!("/api/play/{}?profile=solo", solo_ids[0]))
            .status,
        404
    );
    assert_eq!(
        solo.get(&format!(
            "/api/play/{}?profile=solo",
            solo_ids.last().unwrap()
        ))
        .status,
        200
    );
    // home's active session, progress reporting, and subtitle map are untouched.
    assert_eq!(
        home.get(&format!("/api/play/{home_play_id}?profile=home"))
            .status,
        200
    );
    assert_eq!(
        home.send(
            "POST",
            &format!("/api/play/{home_play_id}/report?profile=home"),
            Some(r#"{"event":"progress","position_ms":60000}"#),
        )
        .status,
        200
    );
    assert_eq!(home.get(&home_sub_url).status, 200);
}

#[test]
fn connect_is_rate_limited_even_with_right_code_and_full_household_keeps_backoff() {
    let couch = Couch::start();
    let solo_code = couch.refresher.library.keep.new_code("solo").unwrap();
    let home_code = couch.refresher.library.keep.new_code("home").unwrap();

    // Fill all 40 device slots for solo.
    for idx in 0..40 {
        assert!(
            couch
                .refresher
                .library
                .keep
                .add_device("solo", &format!("Dev {idx}"))
                .unwrap()
                .is_some()
        );
    }
    let solo_body = json!({ "code": solo_code }).to_string();
    // 5 tries with the right code hit 409 and do NOT clear CodeGate's mistake counter.
    for _ in 0..5 {
        let reply = couch.send(
            "POST",
            "/api/connect",
            &[("x-real-ip", "198.51.100.20")],
            Some(&solo_body),
        );
        assert_eq!(reply.status, 409);
    }
    // 6th try from that IP is immediately throttled by CodeGate (429) before running PBKDF2.
    let throttled = couch.send(
        "POST",
        "/api/connect",
        &[("x-real-ip", "198.51.100.20")],
        Some(&solo_body),
    );
    assert_eq!(throttled.status, 429);
    assert_eq!(throttled.headers["retry-after"], "2");

    // Per-address connect limit (10/min) applies even with a valid code and free slots.
    let home_body = json!({ "code": home_code }).to_string();
    for idx in 0..10 {
        let reply = couch.send(
            "POST",
            "/api/connect",
            &[("x-real-ip", "198.51.100.21")],
            Some(&home_body),
        );
        assert_eq!(reply.status, 200, "address attempt {idx}");
    }
    // The limit gives a little back while the tests run, so a slow computer gets a few more through.
    let mut tries = 0..20;
    assert!(tries.any(|_| {
        let reply = couch.send(
            "POST",
            "/api/connect",
            &[("x-real-ip", "198.51.100.21")],
            Some(&home_body),
        );
        reply.status == 429
    }));

    // Per-household connect limit (10/min) stops valid-code rotation across distinct IPs.
    let fresh = Couch::start();
    let fresh_home_code = fresh.refresher.library.keep.new_code("home").unwrap();
    let fresh_solo_code = fresh.refresher.library.keep.new_code("solo").unwrap();
    let fresh_home_body = json!({ "code": fresh_home_code }).to_string();
    for idx in 0..10 {
        let address = format!("198.51.100.{}", 30 + idx);
        let reply = fresh.send(
            "POST",
            "/api/connect",
            &[("x-real-ip", &address)],
            Some(&fresh_home_body),
        );
        assert_eq!(reply.status, 200, "household attempt {idx}");
    }
    let mut tries = 0..20;
    assert!(tries.any(|turn| {
        let address = format!("198.51.100.{}", 60 + turn);
        let reply = fresh.send(
            "POST",
            "/api/connect",
            &[("x-real-ip", &address)],
            Some(&fresh_home_body),
        );
        reply.status == 429
    }));
    // Another household can still connect cleanly.
    let other_hh = fresh.send(
        "POST",
        "/api/connect",
        &[("x-real-ip", "198.51.100.42")],
        Some(&json!({ "code": fresh_solo_code }).to_string()),
    );
    assert_eq!(other_hh.status, 200);
}

#[test]
fn title_choice_rejects_unknown_titles_without_writing_keep_db() {
    let couch = Couch::start();
    let solo = couch.connect("solo");
    for fake_id in ["aio-deadbeefdeadbeefdeadbeefdeadbeef", "movie-999"] {
        let reply = solo.send(
            "PUT",
            &format!("/api/choice/{fake_id}?profile=solo"),
            Some(r#"{"audio":"en"}"#),
        );
        assert_eq!(
            (reply.status, reply.text()),
            (404, r#"{"error":"unknown_title"}"#),
            "{fake_id}"
        );
    }
    let connection = rusqlite::Connection::open(couch.state_dir.join("keep.db")).unwrap();
    let count: i64 = connection
        .query_row("SELECT count(*) FROM title_choice", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn per_household_expensive_limits_and_dead_live_tv_never_pauses_others() {
    let couch = Couch::start();
    // Add one dead Live TV channel backed by 3 failing HTTP 500 sources.
    let dead_ids = [
        "c1000000000000000000000000000091",
        "c1000000000000000000000000000092",
        "c1000000000000000000000000000093",
    ];
    {
        let mut dead = couch.upstream.dead_live_items.lock().unwrap();
        for id in dead_ids {
            dead.insert(id.to_owned());
        }
    }
    *couch.upstream.extra_live_channels.lock().unwrap() = vec![
        json!({
            "Id": dead_ids[0], "Name": "NL| Dead Channel 4K", "Type": "TvChannel",
            "Genres": ["NL| ALGEMEEN"], "ChannelNumber": "91"
        }),
        json!({
            "Id": dead_ids[1], "Name": "NL| Dead Channel FHD", "Type": "TvChannel",
            "Genres": ["NL| ALGEMEEN"], "ChannelNumber": "92"
        }),
        json!({
            "Id": dead_ids[2], "Name": "NL| Dead Channel HD", "Type": "TvChannel",
            "Genres": ["NL| ALGEMEEN"], "ChannelNumber": "93"
        }),
    ];

    let (home, solo) = (couch.connect("home"), couch.connect("solo"));
    home.page("/api/home?profile=home");
    solo.page("/api/home?profile=solo");
    couch.wait_for_all_rows("home");
    couch.wait_for_all_rows("solo");
    couch.refresher.tick().unwrap();
    couch.wait_for_live_tasks();

    // 1. Dead Live TV channel failing all 3 sources with HTTP 500 never pauses Live TV, reports, or subtitles.
    let live = home.page("/api/live?profile=home");
    let channels = live["channels"].as_array().unwrap();
    let dead_channel = channels
        .iter()
        .find(|channel| channel["name"] == "Dead Channel")
        .unwrap();
    assert_eq!(dead_channel["sources"], 3);
    let good_channel = channels
        .iter()
        .find(|channel| channel["name"] == "Harbour Sport 1")
        .unwrap();
    assert_eq!(
        home.send(
            "POST",
            &format!(
                "/api/live/{}/play?profile=home",
                dead_channel["id"].as_str().unwrap()
            ),
            Some("{}"),
        )
        .status,
        503
    );
    assert_eq!(
        home.send(
            "POST",
            &format!(
                "/api/live/{}/play?profile=home",
                good_channel["id"].as_str().unwrap()
            ),
            Some("{}"),
        )
        .status,
        200
    );
    let home_play = home
        .send("POST", "/api/play/movie-1?profile=home", Some("{}"))
        .json();
    let home_play_id = home_play["id"].as_str().unwrap();
    assert_eq!(
        home.send(
            "POST",
            &format!("/api/play/{home_play_id}/report?profile=home"),
            Some(r#"{"event":"start","position_ms":0}"#),
        )
        .status,
        200
    );
    let sub_url = home_play["subtitles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["language"] == "nl")
        .unwrap()["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|track| track["url"].as_str())
        .unwrap();
    assert_eq!(home.get(sub_url).status, 200);

    // 2. Per-household refresh: true limit (6/min) on solo never blocks home.
    for idx in 0..6 {
        let reply = solo.send(
            "POST",
            "/api/play/movie-1?profile=solo",
            Some(r#"{"refresh":true}"#),
        );
        assert_eq!(reply.status, 200, "refresh {idx}");
    }
    let blocked_refresh = solo.send(
        "POST",
        "/api/play/movie-1?profile=solo",
        Some(r#"{"refresh":true}"#),
    );
    assert_eq!(blocked_refresh.status, 429);
    assert!(blocked_refresh.headers.contains_key("retry-after"));
    assert_eq!(
        home.send(
            "POST",
            "/api/play/movie-1?profile=home",
            Some(r#"{"refresh":true}"#),
        )
        .status,
        200
    );

    // 3. Per-household /choose limit (60/min) on solo never blocks home.
    let solo_play = solo
        .send("POST", "/api/play/movie-1?profile=solo", Some("{}"))
        .json();
    let solo_play_id = solo_play["id"].as_str().unwrap();
    let solo_file = solo_play["groups"][0]["files"][0]["id"].as_str().unwrap();
    let choose_body = json!({ "file": solo_file }).to_string();
    let choose = format!("/api/play/{solo_play_id}/choose?profile=solo");
    let blocked_choose = refused_after(&solo, ("POST", &choose), &choose_body, 60);
    assert!(blocked_choose.headers.contains_key("retry-after"));
    let home_file = home_play["groups"][0]["files"][0]["id"].as_str().unwrap();
    assert_eq!(
        home.send(
            "POST",
            &format!("/api/play/{home_play_id}/choose?profile=home"),
            Some(&json!({ "file": home_file }).to_string()),
        )
        .status,
        200
    );

    // 4. Per-household new search word limit (30/min): cached words stay free and home stays unaffected.
    let mut blocked_search = None;
    for idx in 0..40 {
        let reply = solo.get(&format!("/api/search?profile=solo&q=freshword{idx}"));
        if reply.status == 429 {
            assert!(idx >= 30, "rate limited too early at search {idx}");
            blocked_search = Some(reply);
            break;
        }
        assert_eq!(reply.status, 200, "search {idx}");
    }
    let blocked_search = blocked_search.expect("expected 429 after 30 fresh searches");
    assert!(blocked_search.headers.contains_key("retry-after"));
    // Repeating an already-cached search query still succeeds.
    assert_eq!(
        solo.get("/api/search?profile=solo&q=freshword0").status,
        200
    );
    // home can still run fresh searches.
    assert_eq!(
        home.get("/api/search?profile=home&q=homelookup").status,
        200
    );
}

#[test]
fn non_tmdb_titles_and_similar_lists_are_isolated_per_household() {
    let couch = Couch::start();
    let private_item_id = "f0000000000000000000000000000042";
    let private_title_id = format!("aio-{private_item_id}");
    *couch.upstream.extra_home_history.lock().unwrap() = vec![json!({
        "Id": private_item_id,
        "Name": "Home Private Recording",
        "Type": "Movie",
        "Overview": "Only for home.",
        "RunTimeTicks": 36_000_000_000_i64
    })];
    let (home, solo) = (couch.connect("home"), couch.connect("solo"));
    home.page("/api/home?profile=home");
    solo.page("/api/home?profile=solo");
    couch.wait_for_all_rows("home");
    couch.wait_for_all_rows("solo");

    // home can open its own non-TMDB title; solo gets 404 everywhere.
    let home_title = home.page(&format!("/api/title/{private_title_id}?profile=home"));
    assert_eq!(home_title["title"]["name"], "Home Private Recording");
    assert_eq!(
        solo.get(&format!("/api/title/{private_title_id}?profile=solo"))
            .status,
        404
    );
    assert_eq!(
        solo.send(
            "PUT",
            &format!("/api/choice/{private_title_id}?profile=solo"),
            Some(r#"{"audio":"en"}"#),
        )
        .status,
        404
    );

    // Similar lists on movie-62 are cached per household (home gets 70..77, solo gets 80..87).
    let mut home_sim = Vec::new();
    for _ in 0..40 {
        let page = home.page("/api/title/movie-62?profile=home");
        if page["is_similar_ready"] == true {
            home_sim = words(&page["similar"]);
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut solo_sim = Vec::new();
    for _ in 0..40 {
        let page = solo.page("/api/title/movie-62?profile=solo");
        if page["is_similar_ready"] == true {
            solo_sim = words(&page["similar"]);
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!home_sim.is_empty());
    assert!(!solo_sim.is_empty());
    assert!(home_sim.iter().all(|id| id.starts_with("movie-7")));
    assert!(solo_sim.iter().all(|id| id.starts_with("movie-8")));

    // Even when TMDB is down and search falls back to local titles, solo never sees home's private item.
    couch.upstream.tmdb_mode.store(DOWN, Ordering::SeqCst);
    let home_found = home.page("/api/search?profile=home&q=Private");
    assert!(
        home_found["titles"]
            .as_object()
            .unwrap()
            .contains_key(&private_title_id)
    );
    let solo_found = solo.page("/api/search?profile=solo&q=Private");
    assert!(
        !solo_found["titles"]
            .as_object()
            .unwrap()
            .contains_key(&private_title_id)
    );
}

#[test]
fn disconnect_expiry_and_case_insensitive_stream_url_secret_checks() {
    let couch = Couch::start();
    // Use a token with `+` and `/` so percent-encoding differs from raw form.
    *couch.upstream.token_suffix.lock().unwrap() = "+sig/9".to_owned();
    let dev1 = couch.connect("home");
    let dev2 = couch.connect("home");
    let dev3 = couch.connect("home");
    let images1 = dev1.page("/api/profiles")["images"]
        .as_str()
        .unwrap()
        .to_owned();
    let images3 = dev3.page("/api/profiles")["images"]
        .as_str()
        .unwrap()
        .to_owned();
    dev1.page("/api/home?profile=home");

    // 1. Stream URL secret check drops lowercase apikey=, account name, user id, and encoded token.
    let play = dev1
        .send("POST", "/api/play/movie-23?profile=home", Some("{}"))
        .json();
    assert_eq!(play["status"], "ready");
    assert_eq!(play["stream"], "https://cdn.example/safe-23.mkv");
    let total_files: usize = play["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|group| group["files"].as_array().unwrap().len())
        .sum();
    assert_eq!(total_files, 1);

    // 2. POST /api/disconnect revokes only the calling device (token + image_key).
    assert_eq!(couch.send("POST", "/api/disconnect", &[], None).status, 401);
    let gone = dev1.send("POST", "/api/disconnect", None);
    assert_eq!((gone.status, gone.json()), (200, json!({ "ok": true })));
    assert_eq!(dev1.get("/api/profiles").status, 401);
    assert_eq!(dev1.send("POST", "/api/disconnect", None).status, 401);
    assert_eq!(
        couch
            .send("GET", &format!("{images1}card/titled000004.jpg"), &[], None)
            .status,
        404
    );
    // Sibling device in the same household keeps working.
    assert_eq!(dev2.get("/api/profiles").status, 200);

    // 3. A device unused for 180 days expires on both token and image_key.
    let dev3_id = images3
        .trim_start_matches("/img/")
        .get(..8)
        .unwrap()
        .to_owned();
    let old_seen = couch::store::now_ms() - 181 * 86_400_000;
    {
        let connection = rusqlite::Connection::open(couch.state_dir.join("keep.db")).unwrap();
        connection
            .execute(
                "UPDATE device SET seen_at = ?1 WHERE id = ?2",
                rusqlite::params![old_seen, dev3_id],
            )
            .unwrap();
    }
    assert_eq!(
        couch
            .send("GET", &format!("{images3}card/titled000004.jpg"), &[], None)
            .status,
        404
    );
    assert_eq!(dev3.get("/api/profiles").status, 401);
}

#[test]
fn previous_version_store_shows_old_page_at_once_and_renews_in_one_round() {
    let mut couch = Couch::start();
    *couch.upstream.extra_popular_movies.lock().unwrap() = vec![710, 711, 712, 713, 714, 715];
    *couch.upstream.extra_live_channels.lock().unwrap() = vec![
        json!({
            "Id": "c1000000000000000000000000000020",
            "Name": "AL| RTSH 2 HD",
            "Type": "TvChannel",
            "Genres": ["AL| ALBANIA GENERAL"],
            "ChannelNumber": "20"
        }),
        json!({
            "Id": "c1000000000000000000000000000021",
            "Name": "AL| Top Channel FHD",
            "Type": "TvChannel",
            "Genres": ["AL| ALBANIA GENERAL"],
            "ChannelNumber": "2"
        }),
    ];
    let header = {
        let device = couch.connect("home");
        // Load profiles once so the profile row exists, then seed a previous-version store (~25 min old).
        device.page("/api/profiles");
        device.header
    };
    let now = couch::store::now_ms();
    let old_25m = now - 25 * 60_000;
    {
        let connection = rusqlite::Connection::open(couch.state_dir.join("couch.db")).unwrap();
        connection.busy_timeout(Duration::from_secs(5)).unwrap();
        // Legacy titles without release_dates/collection info (`has_release_info` absent -> false).
        let seed_legacy_movie = |num: u64, name: &str| {
            let body = json!({
                "id": format!("movie-{num}"),
                "kind": "movie",
                "name": name,
                "imdb_id": format!("tt{num}"),
                "year": "2024",
                "last_year": null,
                "released": "2024-01-01",
                "minutes": 110,
                "genres": ["action"],
                "synopsis": "Legacy.",
                "cast": [],
                "popularity": 5.0,
                "trailer": null,
                "language": "en",
                "seasons": [],
                "art": { "titled": null, "clean": null, "poster": null, "logo": null }
            })
            .to_string();
            connection
                .execute(
                    "INSERT OR REPLACE INTO title VALUES (?1, ?2, ?3)",
                    rusqlite::params![format!("movie-{num}"), body, old_25m],
                )
                .unwrap();
        };
        for num in 1..=3 {
            seed_legacy_movie(num, &format!("Movie {num}"));
        }
        for num in 710..=715 {
            seed_legacy_movie(num, &format!("Starbound Part {}", num - 709));
        }
        for num in 10..=30 {
            seed_legacy_movie(num, &format!("Movie {num}"));
        }
        // Fresh watch history (watched movies 1..=3) so GET /api/home serves the stored rows immediately.
        let watch = json!({
            "started": [],
            "seen": [
                { "title": "movie-1", "season": null, "episode": null, "is_finished": true, "at": 1.0, "last_ms": old_25m },
                { "title": "movie-2", "season": null, "episode": null, "is_finished": true, "at": 1.0, "last_ms": old_25m },
                { "title": "movie-3", "season": null, "episode": null, "is_finished": true, "at": 1.0, "last_ms": old_25m }
            ],
            "saved": []
        })
        .to_string();
        connection
            .execute(
                "INSERT OR REPLACE INTO profile_part VALUES ('home', 'watch', ?1, ?2)",
                rusqlite::params![watch, now],
            )
            .unwrap();
        // Cached similar lists placing all six Starbound films at the top of Movies for you.
        let mut sim: Vec<String> = (710..=715).map(|num| format!("movie-{num}")).collect();
        sim.extend((10..=25).map(|num| format!("movie-{num}")));
        let sim_json = serde_json::to_string(&sim).unwrap();
        for liked in 1..=3 {
            connection
                .execute(
                    "INSERT OR REPLACE INTO title_list VALUES (?1, ?2, ?3)",
                    rusqlite::params![format!("similar:home:movie-{liked}"), sim_json, old_25m],
                )
                .unwrap();
        }
        // Previous-version rows (25 min old, NO `rules` field!) with all 6 Starbound films adjacent.
        let old_rows = json!({
            "is_complete": true,
            "rows": [{
                "id": "movies",
                "name": { "key": "movies_for_you" },
                "titles": [
                    "movie-710", "movie-711", "movie-712",
                    "movie-713", "movie-714", "movie-715",
                    "movie-10", "movie-11", "movie-12", "movie-13"
                ]
            }]
        })
        .to_string();
        connection
            .execute(
                "INSERT OR REPLACE INTO profile_part VALUES ('home', 'rows', ?1, ?2)",
                rusqlite::params![old_rows, old_25m],
            )
            .unwrap();
        // Previous-version Live TV store (25 min old, NO `rules` field!) with AL channels lacking country.
        let old_live = json!({
            "channels": [
                {
                    "id": "ch-aaaa000000000001",
                    "name": "AL| RTSH 2",
                    "country": null,
                    "kind": "general",
                    "logo": null,
                    "sources": ["c1000000000000000000000000000020"]
                },
                {
                    "id": "ch-aaaa000000000002",
                    "name": "AL| Top Channel",
                    "country": null,
                    "kind": "general",
                    "logo": null,
                    "sources": ["c1000000000000000000000000000021"]
                }
            ],
            "programs": {},
            "channels_at": old_25m,
            "guide_at": now
        })
        .to_string();
        connection
            .execute(
                "INSERT OR REPLACE INTO live_tv VALUES ('home', ?1, ?2)",
                rusqlite::params![old_live, old_25m],
            )
            .unwrap();
    }

    // 1. The new program starts on that store: before any background round the old page and the old channel
    //    list are shown at once.
    couch.restart();
    let device = couch.device(&header);
    let before_home = device.page("/api/home?profile=home");
    assert_eq!(before_home["has_all_rows"], false);
    let before_movies = words(&row(&before_home, "movies_for_you").unwrap()["titles"]);
    assert_eq!(
        &before_movies[..6],
        [
            "movie-710",
            "movie-711",
            "movie-712",
            "movie-713",
            "movie-714",
            "movie-715"
        ]
    );
    let before_live = device.page("/api/live?profile=home");
    assert!(!words(&before_live["countries"]).contains(&"AL".to_owned()));
    assert!(before_live["channels"][0]["country"].is_null());

    // 2. One background round renews both rows (loading collection info for shown titles first, without
    //    waiting for the 4-at-a-time backfill) and the Live TV channel list.
    couch.refresher.tick().unwrap();
    couch.wait_for_live_tasks();

    let after_home = device.page("/api/home?profile=home");
    assert_eq!(after_home["has_all_rows"], true);
    let collection: HashSet<&str> = [
        "movie-710",
        "movie-711",
        "movie-712",
        "movie-713",
        "movie-714",
        "movie-715",
    ]
    .into_iter()
    .collect();
    let mut page_starbound = 0usize;
    for row in after_home["rows"].as_array().unwrap() {
        let ids = words(&row["titles"]);
        let row_starbound = ids
            .iter()
            .filter(|id| collection.contains(id.as_str()))
            .count();
        assert!(
            row_starbound <= 1,
            "expected at most 1 Starbound film per row, got {ids:?}"
        );
        page_starbound += row_starbound;
    }
    assert!(
        (1..=2).contains(&page_starbound),
        "expected 1..=2 Starbound films on page, got {page_starbound}"
    );

    let after_live = device.page("/api/live?profile=home");
    assert!(words(&after_live["countries"]).contains(&"AL".to_owned()));
    let albanian = device.page("/api/live?profile=home&country=AL");
    let al_names: Vec<&str> = albanian["channels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|channel| channel["name"].as_str().unwrap())
        .collect();
    assert_eq!(al_names, ["Top Channel", "RTSH 2"]);
}

#[test]
fn backfill_rebuilds_affected_rows_at_most_once_in_15_minutes() {
    let couch = Couch::start();
    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    // Seed cinema-only movie-701 with legacy `has_release_info: false` and an old release date so it
    // appears in home's current rows (with current rules), and backdate rows by 20 minutes (< 6h).
    let now = couch::store::now_ms();
    let old_20m = now - 20 * 60_000;
    let legacy_701 = couch::tmdb::Fetched {
        title: couch::title::Title {
            id: couch::title::TitleId::tmdb(couch::title::Kind::Movie, 701),
            kind: couch::title::Kind::Movie,
            name: "Cinema Only 701".into(),
            original_name: None,
            has_original_name: false,
            imdb_id: None,
            year: Some("2020".into()),
            last_year: None,
            released: Some("2020-01-01".into()),
            home_release: None,
            collection: None,
            has_release_info: false,
            has_genre_keywords: true,
            minutes: Some(100),
            genres: vec!["drama".into()],
            synopsis: String::new(),
            cast: Vec::new(),
            directors: Vec::new(),
            popularity: 5.0,
            vote_average: 7.5,
            vote_count: 500,
            status: Some("Released".into()),
            has_providers_info: false,
            provider_countries: Vec::new(),
            trailer: None,
            language: Some("en".into()),
            seasons: Vec::new(),
            art: couch::title::Art::default(),
        },
        texts: std::collections::BTreeMap::new(),
    };
    couch
        .refresher
        .library
        .store
        .save_title(&legacy_701)
        .unwrap();
    let mut stored = couch.refresher.library.rows("home").unwrap().unwrap().body;
    stored.rows[1].titles.insert(
        0,
        couch::title::TitleId::tmdb(couch::title::Kind::Movie, 701),
    );
    {
        let connection = rusqlite::Connection::open(couch.state_dir.join("couch.db")).unwrap();
        connection.busy_timeout(Duration::from_secs(5)).unwrap();
        connection
            .execute(
                "INSERT OR REPLACE INTO profile_part VALUES ('home', 'rows', ?1, ?2)",
                rusqlite::params![serde_json::to_string(&stored).unwrap(), old_20m],
            )
            .unwrap();
    }
    assert!(
        words(&device.page("/api/home?profile=home")["rows"][1]["titles"])
            .contains(&"movie-701".to_owned())
    );

    // One background tick runs backfill on movie-701 (now known cinema-only), marks home dirty,
    // and rebuilds home's 20-minute-old rows right away (without waiting 6 hours).
    couch.refresher.tick().unwrap();
    let rebuilt_at = couch.refresher.library.rows("home").unwrap().unwrap().at_ms;
    assert!(rebuilt_at > old_20m);
    assert!(
        !words(&device.page("/api/home?profile=home")["rows"][1]["titles"])
            .contains(&"movie-701".to_owned())
    );

    // Marking home dirty again immediately does NOT rebuild while rows are under 15 minutes old.
    let first_shown = couch
        .refresher
        .library
        .rows("home")
        .unwrap()
        .unwrap()
        .body
        .rows[1]
        .titles[0]
        .clone();
    couch
        .refresher
        .mark_rows_needing_rebuild(&[first_shown])
        .unwrap();
    couch.refresher.tick().unwrap();
    assert_eq!(
        couch.refresher.library.rows("home").unwrap().unwrap().at_ms,
        rebuilt_at
    );

    // Existing Live TV watched counts in keep.db stay intact across restarts.
    couch
        .refresher
        .library
        .keep
        .record_channel_watch("home", "ch-1111222233334444")
        .unwrap();
    let reopened = couch::keep::Keep::open(&couch.state_dir.join("keep.db")).unwrap();
    assert_eq!(
        reopened.most_watched_channels("home", 10).unwrap(),
        vec!["ch-1111222233334444".to_owned()]
    );
}

#[test]
fn ranking_rules_v5_renews_legacy_rows_and_backfills_tmdb_details() {
    let couch = Couch::start();
    let device = couch.connect("home");
    device.page("/api/profiles");
    couch.refresher.library.refresh_languages().unwrap();

    // Put 720..=724 at the top of TMDB recommendations for watched movies 1..=3 so build_rows
    // must refresh missing release_dates/watch_providers/language details from TMDB.
    {
        let mut recs = couch.upstream.custom_tmdb_recs.lock().unwrap();
        let mut list: Vec<Value> = [722_u64, 720, 724, 721, 723]
            .into_iter()
            .map(common::tmdb_movie_hit)
            .collect();
        list.extend((30..45).map(common::tmdb_movie_hit));
        for seed in 1..=3 {
            recs.insert(format!("movie-{seed}"), list.clone());
        }
    }

    let now = couch::store::now_ms();
    let old_25m = now - 25 * 60_000;
    {
        let connection = rusqlite::Connection::open(couch.state_dir.join("couch.db")).unwrap();
        connection.busy_timeout(Duration::from_secs(5)).unwrap();
        let seed_movie = |num: u64,
                          name: &str,
                          year: &str,
                          language: Option<&str>,
                          has_release_info: bool,
                          read_at: i64| {
            let body = json!({
                "id": format!("movie-{num}"),
                "kind": "movie",
                "name": name,
                "imdb_id": format!("tt{num}"),
                "year": year,
                "last_year": null,
                "released": format!("{year}-02-01"),
                "home_release": format!("{year}-02-01"),
                "collection": null,
                "has_release_info": has_release_info,
                "minutes": 110,
                "genres": ["crime"],
                "synopsis": "Test.",
                "cast": [],
                "popularity": 5.0,
                "trailer": null,
                "language": language,
                "seasons": [],
                "art": { "titled": null, "clean": null, "poster": null, "logo": null }
            })
            .to_string();
            connection
                .execute(
                    "INSERT OR REPLACE INTO title VALUES (?1, ?2, ?3)",
                    rusqlite::params![format!("movie-{num}"), body, read_at],
                )
                .unwrap();
        };
        for num in 1..=3 {
            seed_movie(
                num,
                &format!("Movie {num}"),
                "2024",
                Some("en"),
                true,
                old_25m,
            );
        }
        // Seed 720 (Japanese) and 724 (French) WITHOUT language/has_release_info so build_rows refreshes them.
        seed_movie(
            720,
            "Quiet Signal 720",
            "2026",
            None,
            false,
            old_25m - 60_000,
        );
        seed_movie(721, "Bright Harbor 721", "2026", Some("en"), true, old_25m);
        seed_movie(722, "Dusty Cellar 722", "1991", Some("en"), true, old_25m);
        seed_movie(723, "Grand Avenue 723", "2020", Some("en"), true, old_25m);
        seed_movie(
            724,
            "Paper Lantern 724",
            "2026",
            None,
            false,
            old_25m - 60_000,
        );

        let watch = json!({
            "started": [],
            "seen": [
                { "title": "movie-1", "season": null, "episode": null, "is_finished": true, "at": 1.0, "last_ms": old_25m },
                { "title": "movie-2", "season": null, "episode": null, "is_finished": true, "at": 1.0, "last_ms": old_25m - 10_000 },
                { "title": "movie-3", "season": null, "episode": null, "is_finished": true, "at": 1.0, "last_ms": old_25m - 20_000 }
            ],
            "saved": []
        })
        .to_string();
        connection
            .execute(
                "INSERT OR REPLACE INTO profile_part VALUES ('home', 'watch', ?1, ?2)",
                rusqlite::params![watch, now],
            )
            .unwrap();

        // Stored rows from an older rules version (`rules: 2`): shown at once, then automatically renewed to `ROWS_RULES`.
        let v2_rows = json!({
            "is_complete": true,
            "rules": 2,
            "rows": [
                { "id": "movies", "name": { "key": "movies_for_you" }, "titles": ["movie-722", "movie-723", "movie-721", "movie-720", "movie-724"] }
            ]
        })
        .to_string();
        connection
            .execute(
                "INSERT OR REPLACE INTO profile_part VALUES ('home', 'rows', ?1, ?2)",
                rusqlite::params![v2_rows, old_25m],
            )
            .unwrap();
    }

    // 1. Before background tick: stored v2 rows are served immediately with `has_all_rows: false`.
    let before = device.page("/api/home?profile=home");
    assert_eq!(before["has_all_rows"], false);
    assert_eq!(
        words(&row(&before, "movies_for_you").unwrap()["titles"])[0],
        "movie-722"
    );

    // 2. One background tick reads TMDB details (including language & providers) and rebuilds under ROWS_RULES.
    couch.refresher.tick().unwrap();
    let stored = couch.refresher.library.rows("home").unwrap().unwrap().body;
    assert_eq!(stored.rules, couch::library::ROWS_RULES);
    assert!(stored.is_current());

    let movie_720 = couch
        .refresher
        .library
        .store
        .title(
            &couch::title::TitleId::tmdb(couch::title::Kind::Movie, 720),
            "en",
        )
        .unwrap()
        .unwrap();
    assert_eq!(movie_720.language.as_deref(), Some("ja"));
    assert!(movie_720.has_providers_info);

    let after = device.page("/api/home?profile=home");
    assert_eq!(after["has_all_rows"], true);
    assert!(row(&after, "for_you").is_some());
}

#[test]
fn live_tv_guide_clock_cet_shifts_window_corrects_times_and_reloads_stored_guide() {
    use couch::{config::GuideClock, live::guide_window};

    let couch = Couch::start_with_guide_clock(GuideClock::Cet);
    let device = couch.connect("home");
    device.page("/api/profiles");

    // Seed a freshly stored guide from `clock: "utc"` (1 min old, current LIVE_RULES):
    // it must still be reloaded immediately on the first tick because COUCH_GUIDE_CLOCK is now `cet`.
    let now = couch::store::now_ms();
    let fresh_1m = now - 60_000;
    {
        let connection = rusqlite::Connection::open(couch.state_dir.join("couch.db")).unwrap();
        connection.busy_timeout(Duration::from_secs(5)).unwrap();
        let stored_utc = json!({
            "rules": couch::live::LIVE_RULES,
            "clock": "utc",
            "channels": [{
                "id": "ch-aaaa000000000009",
                "name": "Stale UTC Channel",
                "country": "NL",
                "kind": "general",
                "logo": null,
                "sources": ["c1000000000000000000000000000004"]
            }],
            "programs": {},
            "channels_at": fresh_1m,
            "guide_at": fresh_1m
        })
        .to_string();
        connection
            .execute(
                "INSERT OR REPLACE INTO live_tv VALUES ('home', ?1, ?2)",
                rusqlite::params![stored_utc, fresh_1m],
            )
            .unwrap();
    }

    // Provider sends Central European wall-clock times marked as UTC (`Z`) for Beacon 1,
    // and filters responses strictly by MinEndDate/MaxStartDate.
    let fake_cet_iso = |utc_ms: i64| {
        let (wall_ms, _) = guide_window(GuideClock::Cet, utc_ms, utc_ms);
        jiff::Timestamp::from_millisecond(wall_ms)
            .unwrap()
            .to_string()
    };
    let (want_from, want_to) =
        guide_window(GuideClock::Cet, now - 15 * 60_000, now + 4 * 3_600_000);
    let current_start_utc = now - 20 * 60_000;
    let current_end_utc = now + 40 * 60_000;
    let next_start_utc = current_end_utc;
    let next_end_utc = now + 100 * 60_000;
    // Also place a programme right near the 4h horizon (3h50m ahead in real UTC) that would be
    // missed if MaxStartDate were not shifted by the CET/CEST offset.
    let late_start_utc = now + 230 * 60_000;
    let late_end_utc = now + 290 * 60_000;
    *couch.upstream.live_programs_override.lock().unwrap() = Some(vec![
        json!({
            "Id": "cet-1",
            "ChannelId": "c1000000000000000000000000000004",
            "Name": "Ochtendjournaal",
            "StartDate": fake_cet_iso(current_start_utc),
            "EndDate": fake_cet_iso(current_end_utc)
        }),
        json!({
            "Id": "cet-2",
            "ChannelId": "c1000000000000000000000000000004",
            "Name": "Middagblad",
            "StartDate": fake_cet_iso(next_start_utc),
            "EndDate": fake_cet_iso(next_end_utc)
        }),
        json!({
            "Id": "cet-3",
            "ChannelId": "c1000000000000000000000000000004",
            "Name": "Laat Nieuws",
            "StartDate": fake_cet_iso(late_start_utc),
            "EndDate": fake_cet_iso(late_end_utc)
        }),
    ]);

    couch.refresher.tick().unwrap();
    couch.wait_for_live_tasks();

    // 1. Stored guide was reloaded and now records `clock == Cet`.
    let guide = couch
        .refresher
        .library
        .live_tv("home")
        .unwrap()
        .unwrap()
        .body;
    assert_eq!(guide.clock, GuideClock::Cet);
    assert!(guide.is_current(GuideClock::Cet));

    // 2. The /LiveTv/Programs query window was shifted forward by the CET/CEST offset.
    let program_req = couch
        .upstream
        .aio_asked()
        .into_iter()
        .find(|req| req.contains("/LiveTv/Programs?"))
        .expect("expected /LiveTv/Programs request");
    let query_part = program_req.split_once('?').unwrap().1;
    let mut params = std::collections::HashMap::new();
    for pair in query_part.split('&') {
        if let Some((key, val)) = pair.split_once('=') {
            params.insert(key, val.replace("%3A", ":"));
        }
    }
    let asked_from = params["MinEndDate"]
        .parse::<jiff::Timestamp>()
        .unwrap()
        .as_millisecond();
    let asked_to = params["MaxStartDate"]
        .parse::<jiff::Timestamp>()
        .unwrap()
        .as_millisecond();
    assert!(
        (asked_from - want_from).abs() < 60_000,
        "MinEndDate was not shifted by CET/CEST offset: {program_req}"
    );
    assert!(
        (asked_to - want_to).abs() < 60_000,
        "MaxStartDate was not shifted by CET/CEST offset: {program_req}"
    );

    // 3. /api/live shows corrected real-UTC times, picks right now/next, and leaks no clock field.
    let live = device.page("/api/live?profile=home");
    assert!(live.get("clock").is_none());
    assert!(live.get("guide_clock").is_none());
    let beacon1 = live["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|channel| channel["name"] == "Beacon 1")
        .unwrap();
    assert_eq!(beacon1["now"]["name"], "Ochtendjournaal");
    assert_eq!(beacon1["now"]["start_at"], current_start_utc);
    assert_eq!(beacon1["now"]["end_at"], current_end_utc);
    assert_eq!(beacon1["next"]["name"], "Middagblad");
    assert_eq!(beacon1["next"]["start_at"], next_start_utc);
    assert_eq!(beacon1["next"]["end_at"], next_end_utc);
    // And the late programme near the 4h horizon was fetched because MaxStartDate was shifted.
    let beacon1_id = beacon1["id"].as_str().unwrap();
    assert!(
        guide.programs[beacon1_id]
            .iter()
            .any(|program| program.name == "Laat Nieuws"),
        "shifted MaxStartDate should have included programme near 4h horizon"
    );
}

#[test]
fn connect_gate_lets_clean_family_through_crowd_of_40_networks_and_10_repeat_guessers() {
    let couch = Couch::start();
    let code = couch.refresher.library.keep.new_code("home").unwrap();
    let family_ip = "198.51.100.88";

    // Family makes two typos on the TV remote (wrong == 2 still counts as clean!).
    for wrong_code in ["23456789", "3456789A"] {
        let typo = couch.send(
            "POST",
            "/api/connect",
            &[("x-real-ip", family_ip)],
            Some(&json!({ "code": wrong_code, "name": "TV" }).to_string()),
        );
        assert_eq!(typo.status, 403);
    }

    // 40 other /48 networks guess once each AND 10 addresses guess four times each!
    std::thread::scope(|scope| {
        for worker in 0..8_u16 {
            let couch_ref = &couch;
            scope.spawn(move || {
                for step in 0..5_u16 {
                    let block = worker * 5 + step;
                    let addr = format!("2001:db8:{:x}::1", 0x100 + block);
                    let reply = couch_ref.send(
                        "POST",
                        "/api/connect",
                        &[("x-real-ip", &addr)],
                        Some(&json!({ "code": "ABCDEFGH", "name": "Bot" }).to_string()),
                    );
                    assert!(
                        matches!(reply.status, 403 | 429),
                        "block {block}: {}",
                        reply.status
                    );
                }
            });
        }
        for attacker in 1..=10_u8 {
            let couch_ref = &couch;
            scope.spawn(move || {
                let addr = format!("203.0.113.{attacker}");
                for _ in 0..4 {
                    let reply = couch_ref.send(
                        "POST",
                        "/api/connect",
                        &[("x-real-ip", &addr)],
                        Some(&json!({ "code": "ABCDEFGH", "name": "Bot" }).to_string()),
                    );
                    assert!(matches!(reply.status, 403 | 429));
                }
            });
        }
    });

    // Clean family (even after 2 typos) gets through with the right code. These 82 guesses are more than the
    // budget holds at once (60, and 5 more each second): where the crowd is done within seconds, the family may
    // have to wait for one more, never longer than the second the service names itself.
    let connect = || {
        couch.send(
            "POST",
            "/api/connect",
            &[("x-real-ip", family_ip)],
            Some(&json!({ "code": code, "name": "TV" }).to_string()),
        )
    };
    let mut retry = connect();
    if retry.status == 429 {
        assert_eq!(retry.headers["retry-after"], "1");
        std::thread::sleep(Duration::from_secs(1));
        retry = connect();
    }
    assert_eq!(
        retry.status, 200,
        "family with two typos should still connect through the crowd"
    );
}

#[test]
fn slash48_limits_never_evict_waiting_and_unknown_tokens_or_keys_skip_db() {
    let couch = Couch::start();
    let device = couch.connect("home");
    let device_id = couch.refresher.library.keep.devices("home").unwrap()[0]
        .id
        .clone();
    let images = device.page("/api/profiles")["images"]
        .as_str()
        .unwrap()
        .to_owned();
    device.page("/api/home?profile=home");

    // 1. One IPv6 /48 shares api_by_address across all /64 subnets (cannot reset by rotating /64s).
    let mut hit_429 = false;
    for subnet in 0..310_u16 {
        let addr = format!("2001:db8:9999:{subnet:x}::1");
        let reply = couch.send(
            "GET",
            "/api/profiles",
            &[
                ("x-real-ip", &addr),
                ("authorization", &format!("Bearer {}", "a".repeat(64))),
            ],
            None,
        );
        if reply.status == 429 {
            hit_429 = true;
            break;
        }
        assert_eq!(reply.status, 401);
    }
    assert!(hit_429, "rotating /64s in one /48 must hit 429 at 300/min");

    // Same for /img/* unknown picture keys across /64s inside one /48.
    let fake_key = format!("deadbeef{}", "0".repeat(64));
    assert_eq!(
        couch
            .send(
                "GET",
                &format!("/img/{fake_key}/card/poster000001.jpg"),
                &[("x-real-ip", "2001:db8:8888:1::1")],
                None,
            )
            .status,
        404
    );

    // 2. Removing a device directly in keep.db (simulating `couch admin remove-device`) stops it at once.
    assert_eq!(device.get("/api/profiles").status, 200);
    assert_eq!(
        couch
            .send("GET", &format!("{images}card/poster000001.jpg"), &[], None)
            .status,
        200
    );
    {
        let conn = rusqlite::Connection::open(couch.state_dir.join("keep.db")).unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        conn.execute("DELETE FROM device WHERE id = ?1", [&device_id])
            .unwrap();
    }
    assert_eq!(device.get("/api/profiles").status, 401);
    assert_eq!(
        couch
            .send("GET", &format!("{images}card/poster000001.jpg"), &[], None)
            .status,
        404
    );
}

#[test]
fn reject_shares_choose_household_limit_before_touching_source() {
    let couch = Couch::start();
    let solo = couch.connect("solo");
    solo.page("/api/home?profile=solo");

    // Exhaust choose_by_household (60/min) via /choose.
    let started = solo
        .send("POST", "/api/play/movie-2?profile=solo", Some("{}"))
        .json();
    let play_id = started["id"].as_str().unwrap();
    let file0 = started["groups"][0]["files"][0]["id"].as_str().unwrap();
    let choose_body = json!({ "file": file0 }).to_string();
    let choose = format!("/api/play/{play_id}/choose?profile=solo");
    refused_after(&solo, ("POST", &choose), &choose_body, 60);

    // Now /reject MUST immediately return 429 with Retry-After before contacting AIOStreams!
    let before_aio = couch.upstream.aio_asked().len();
    let rejected = solo.send(
        "POST",
        &format!("/api/play/{play_id}/reject?profile=solo"),
        Some("{}"),
    );
    assert_eq!(rejected.status, 429);
    assert!(rejected.headers.contains_key("retry-after"));
    assert_eq!(
        couch.upstream.aio_asked().len(),
        before_aio,
        "/reject must not call AIOStreams once choose_by_household is exhausted"
    );

    // Another household is completely unaffected.
    let home = couch.connect("home");
    home.page("/api/home?profile=home");
    let home_play = home
        .send("POST", "/api/play/movie-2?profile=home", Some("{}"))
        .json();
    let home_pid = home_play["id"].as_str().unwrap();
    assert_eq!(
        home.send(
            "POST",
            &format!("/api/play/{home_pid}/reject?profile=home"),
            Some("{}"),
        )
        .status,
        200
    );
}

#[test]
fn tasks_cap_per_household_and_full_pool_answers_503_retry_after_2_never_404() {
    let couch = Couch::start();
    let home = couch.connect("home");
    let solo = couch.connect("solo");
    home.page("/api/home?profile=home");
    solo.page("/api/home?profile=solo");
    couch.wait_for_all_rows("home");
    couch.wait_for_all_rows("solo");

    // 1. Make /Similar slow and have `solo` open 10 title pages -> `solo` holds at most 4 `similar:`
    //    slots, so neither `home` NOR `solo`'s own title details are starved by similar lists!
    couch
        .upstream
        .similar_delay_ms
        .store(5000, Ordering::SeqCst);
    for offset in 0..10_u64 {
        let got = solo.get(&format!("/api/title/movie-{}?profile=solo", 201 + offset));
        assert_eq!(
            got.status, 200,
            "solo's 4-slot similar cap must not starve solo's own title details"
        );
    }

    // `home` requesting an uncached TMDB title succeeds immediately (200 OK), never starved by `solo`.
    let home_unseen = home.get("/api/title/movie-350?profile=home");
    assert_eq!(
        home_unseen.status, 200,
        "solo's similar cap must leave slots free for home"
    );

    // Now fill all 8 of `solo`'s task slots -> `solo` asking for an uncached TMDB title MUST get
    // 503 not_ready with Retry-After: 2, NEVER false 404!
    let gate = std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    for idx in 0..8 {
        let gate = std::sync::Arc::clone(&gate);
        couch.refresher.tasks.run_for(
            Some("solo"),
            &format!("hold-solo-{idx}"),
            Duration::ZERO,
            move || {
                let mut open = gate.0.lock().unwrap();
                while !*open {
                    open = gate.1.wait(open).unwrap();
                }
            },
        );
    }
    let solo_unseen = solo.get("/api/title/movie-351?profile=solo");
    assert_eq!(
        (solo_unseen.status, solo_unseen.text()),
        (503, r#"{"error":"not_ready"}"#),
        "full task slots must answer 503 not_ready, never 404"
    );
    assert_eq!(solo_unseen.headers["retry-after"], "2");

    // Same for /api/next/{id} when details cannot be fetched.
    let solo_next = solo.get("/api/next/series-1351?profile=solo&season=1&episode=1");
    assert_eq!(
        (solo_next.status, solo_next.text()),
        (503, r#"{"error":"not_ready"}"#)
    );
    assert_eq!(solo_next.headers["retry-after"], "2");

    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    couch.upstream.similar_delay_ms.store(0, Ordering::SeqCst);

    // Once TMDB really returns 404 (movie-999), the answer is 404 unknown_title.
    let missing = home.get("/api/title/movie-999?profile=home");
    assert_eq!(
        (missing.status, missing.text()),
        (404, r#"{"error":"unknown_title"}"#)
    );
}

#[test]
fn the_service_itself_gives_out_every_kind_of_file_a_page_has_and_no_other() {
    let couch = Couch::start();
    let site_dir = &couch.config.site_dir;
    let kinds = [
        ("js/main.js", "text/javascript; charset=utf-8"),
        ("css/base.css", "text/css; charset=utf-8"),
        ("files.json", "application/json"),
        ("manifest.webmanifest", "application/json"),
        ("assets/couch.svg", "image/svg+xml"),
        ("assets/couch.png", "image/png"),
        ("assets/fonts/letters.woff2", "font/woff2"),
        ("assets/fonts/OFL.txt", "text/plain; charset=utf-8"),
        ("app/couch.apk", "application/vnd.android.package-archive"),
    ];
    for (name, kind) in kinds {
        let file = site_dir.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, name).unwrap();
        let reply = couch.send("GET", &format!("/{name}"), &[], None);
        assert_eq!((reply.status, reply.text()), (200, name));
        assert_eq!(reply.headers["content-type"], kind, "{name}");
        assert_eq!(reply.headers["x-content-type-options"], "nosniff", "{name}");
    }
    for name in ["notes.md", "couch.db", "service.env", "README"] {
        std::fs::write(site_dir.join(name), name).unwrap();
        let reply = couch.send("GET", &format!("/{name}"), &[], None);
        assert_eq!(reply.status, 404, "{name}");
    }
}

#[test]
fn site_folders_serve_index_or_redirect_and_every_answer_has_no_referrer() {
    let couch = Couch::start();
    let site_dir = &couch.config.site_dir;
    std::fs::create_dir_all(site_dir.join("t56")).unwrap();
    std::fs::create_dir_all(site_dir.join("empty")).unwrap();
    std::fs::create_dir_all(couch.dir.path().join("outside_folder")).unwrap();
    std::fs::write(
        site_dir.join("t56/index.html"),
        "<!doctype html><title>Old TV</title>",
    )
    .unwrap();
    std::fs::write(
        couch.dir.path().join("outside_folder/index.html"),
        "outside",
    )
    .unwrap();
    std::os::unix::fs::symlink(
        couch.dir.path().join("outside_folder"),
        site_dir.join("escape"),
    )
    .unwrap();

    let no_redirect: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into();
    let raw_get = |path: &str, host: Option<&str>| {
        let mut req = ureq::http::Request::builder()
            .method("GET")
            .uri(format!("http://{}{path}", couch.address));
        if let Some(host_val) = host {
            req = req.header("host", host_val);
        }
        let mut reply = no_redirect.run(req.body(()).unwrap()).unwrap();
        let status = reply.status().as_u16();
        let headers = reply.headers().clone();
        let body = String::from_utf8(reply.body_mut().read_to_vec().unwrap()).unwrap();
        (status, headers, body)
    };

    // 1. `/t56/` serves `t56/index.html` with the same headers as `/`.
    let (root_status, root_headers, _) = raw_get("/", None);
    let (sub_status, sub_headers, sub_body) = raw_get("/t56/", None);
    assert_eq!(root_status, 200);
    assert_eq!(sub_status, 200);
    assert_eq!(sub_body, "<!doctype html><title>Old TV</title>");
    for name in [
        "content-type",
        "cache-control",
        "content-security-policy",
        "x-content-type-options",
        "x-frame-options",
        "referrer-policy",
    ] {
        assert_eq!(sub_headers[name], root_headers[name], "header {name}");
    }
    assert!(sub_headers.contains_key("etag"));

    // 2. Folder without trailing slash redirects to `/t56/`, never lists directories, never escapes.
    let (redir_status, redir_headers, _) = raw_get("/t56", None);
    assert_eq!(redir_status, 301);
    assert_eq!(redir_headers["location"], "/t56/");
    assert_eq!(redir_headers["referrer-policy"], "no-referrer");

    assert_eq!(raw_get("/empty/", None).0, 404);
    assert_eq!(raw_get("/escape", None).0, 404);
    assert_eq!(raw_get("/escape/", None).0, 404);
    assert_eq!(raw_get("//t56", None).0, 404);
    assert_eq!(raw_get("//evil.example", None).0, 404);

    // 3. Every answer of the service carries `Referrer-Policy: no-referrer`.
    assert_eq!(root_headers["referrer-policy"], "no-referrer");
    assert_eq!(
        raw_get("/missing", None).1["referrer-policy"],
        "no-referrer"
    );
    assert_eq!(
        raw_get("/", Some("evil.example")).1["referrer-policy"],
        "no-referrer"
    );
    assert_eq!(
        couch.send("GET", "/api/profiles", &[], None).headers["referrer-policy"],
        "no-referrer"
    );
    let device = couch.connect("home");
    let prof = device.get("/api/profiles");
    assert_eq!(prof.status, 200);
    assert_eq!(prof.headers["referrer-policy"], "no-referrer");
    let images = prof.json()["images"].as_str().unwrap().to_owned();
    device.page("/api/home?profile=home");
    assert_eq!(
        couch
            .send("GET", &format!("{images}card/poster000001.jpg"), &[], None)
            .headers["referrer-policy"],
        "no-referrer"
    );
}

type ExtSubSpec<'spec> = (u32, &'spec str, bool, &'spec str);

fn make_timing_source(
    msid: &str,
    release: &str,
    container: &str,
    media_url: &str,
    external_subs: &[ExtSubSpec<'_>],
) -> Value {
    let mut streams = vec![
        json!({ "Type": "Video", "Index": 0, "Codec": "h264", "Width": 1920, "Height": 1080 }),
        json!({ "Type": "Audio", "Index": 1, "Codec": "aac", "Language": "eng", "Channels": 2, "IsDefault": true }),
        json!({ "Type": "Subtitle", "Index": 2, "Codec": "subrip", "Language": "eng", "IsExternal": false, "IsTextSubtitleStream": true }),
    ];
    for (pos, &(url_index, lang, is_forced, title)) in external_subs.iter().enumerate() {
        streams.push(json!({
            "Type": "Subtitle",
            "Index": 10 + pos,
            "Language": lang,
            "Title": title,
            "IsForced": is_forced,
            "IsExternal": true,
            "DeliveryUrl": format!("/Videos/item/{msid}/Subtitles/{url_index}/0/Stream.vtt?ApiKey=ignored"),
        }));
    }
    json!({
        "Id": msid,
        "Type": "Default",
        "Container": container,
        "Path": media_url,
        "Bitrate": 12_000_000,
        "RunTimeTicks": 12_000_000_000_i64,
        "MediaStreams": streams,
        "aiostreams": {
            "id": msid,
            "release": release,
            "addon": "Lantern",
            "cached": true,
            "resolution": "1080p",
            "quality": "WEB-DL",
            "encode": "AVC",
            "mediaInfoQuality": "probe",
            "languages": ["English"],
            "type": "debrid"
        }
    })
}

fn median_cue_error(got_vtt: &str, truth: &[subtitle_timing::Cue]) -> f64 {
    let got = couch::subcheck::extract_vtt_cues(got_vtt);
    assert_eq!(got.len(), truth.len());
    let mut errs: Vec<f64> = got
        .iter()
        .zip(truth.iter())
        .map(|(lhs, rhs)| (lhs.start - rhs.start).abs())
        .collect();
    errs.sort_by(f64::total_cmp);
    errs[errs.len() / 2]
}

#[test]
fn subtitle_alignment_moves_shifted_mkv_and_mp4_and_caches_ruler_across_plays() {
    let couch = Couch::start();
    let home = couch.connect("home");
    // Profile prefers Dutch subtitles first (only outside), while the files carry embedded English.
    let saved = home.send(
        "PUT",
        "/api/settings?profile=home",
        Some(
            &json!({
                "language": "en",
                "trailers": true,
                "ask_after": 3,
                "audio": ["original", "en"],
                "subtitles": ["nl", "en"],
                "subtitles_on": true,
                "subtitle_size": "medium"
            })
            .to_string(),
        ),
    );
    assert_eq!(saved.status, 200);

    let duration = 1200.0;
    let truth_a = synth_dialogue(801, duration);
    let truth_b = synth_dialogue(802, duration);
    let truth_mp4 = synth_dialogue(803, duration);
    let mkv_a = build_test_mkv(duration, &truth_a, true);
    let mkv_b = build_test_mkv(duration, &truth_b, true);
    let mp4_file = build_test_mp4(duration, &truth_mp4);

    {
        let mut files = couch.upstream.media_files.lock().unwrap();
        files.insert("/film801a.mkv".to_owned(), mkv_a);
        files.insert("/film801b.mkv".to_owned(), mkv_b);
        files.insert("/film802.mp4".to_owned(), mp4_file);
    }
    let shifted_a_vtt = cues_to_dutch_vtt(&truth_a, -15.5);
    let aligned_a_vtt = cues_to_dutch_vtt(&truth_a, 0.04);
    let forced_a_vtt = cues_to_dutch_vtt(&truth_a[..25], -15.5);
    let short_a_vtt = cues_to_dutch_vtt(&truth_a[..10], -15.5);
    let shifted_b_vtt = cues_to_dutch_vtt(&truth_b, 19.0);
    let shifted_mp4_vtt = cues_to_dutch_vtt(&truth_mp4, 12.0);
    {
        let mut subs = couch.upstream.custom_subtitles.lock().unwrap();
        subs.insert("2001".to_owned(), shifted_a_vtt.clone());
        subs.insert("2002".to_owned(), aligned_a_vtt.clone());
        subs.insert("2003".to_owned(), forced_a_vtt.clone());
        subs.insert("2004".to_owned(), short_a_vtt.clone());
        subs.insert("2005".to_owned(), shifted_b_vtt);
        subs.insert("2006".to_owned(), shifted_mp4_vtt);
    }
    {
        let mut playback = couch.upstream.custom_playback.lock().unwrap();
        let src_a = make_timing_source(
            "b8010000000000000000000000000001",
            "rel-801-a",
            "mkv",
            "http://media.example/media/film801a.mkv",
            &[
                (2001, "nld", false, "addon nl shifted"),
                (2002, "nld", false, "addon nl right"),
                (2003, "nld", true, "addon nl forced"),
                (2004, "nld", false, "addon nl short"),
            ],
        );
        let mut src_b = make_timing_source(
            "b8010000000000000000000000000002",
            "rel-801-b",
            "mkv",
            "http://media.example/media/film801b.mkv",
            &[(2005, "nld", false, "addon nl b")],
        );
        src_b["Bitrate"] = json!(8_000_000);
        playback.insert(801, json!([src_a, src_b]));
        playback.insert(
            802,
            json!([make_timing_source(
                "b8020000000000000000000000000001",
                "rel-802-mp4",
                "mp4",
                "http://media.example/media/film802.mp4",
                &[(2006, "nld", false, "addon nl mp4")],
            )]),
        );
    }

    // 1. Play MKV movie 801: shifted subtitle is moved to match truth; already-right, forced, and
    //    < 20-line subtitles stay untouched.
    let play1 = home.send("POST", "/api/play/movie-801?profile=home", Some("{}"));
    assert_eq!(play1.status, 200, "{}", play1.text());
    let body1 = play1.json();
    let nl1 = body1["subtitles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["language"] == "nl")
        .unwrap();
    let tracks1 = nl1["tracks"].as_array().unwrap();
    assert_eq!(tracks1.len(), 4);
    // Before checking, outside tracks have is_synced = false.
    assert!(tracks1.iter().all(|track| track["is_synced"] == false));

    let url_shifted = tracks1[0]["url"].as_str().unwrap().to_owned();
    let url_right = tracks1[1]["url"].as_str().unwrap().to_owned();
    let url_short = tracks1[2]["url"].as_str().unwrap().to_owned();
    let url_forced = tracks1[3]["url"].as_str().unwrap().to_owned();

    let got_shifted = home.get(&url_shifted);
    assert_eq!(got_shifted.status, 200);
    assert_eq!(got_shifted.headers["x-couch-timing"], "right");
    assert_ne!(got_shifted.text(), shifted_a_vtt);
    let expected_shifted_truth: Vec<_> = truth_a
        .iter()
        .copied()
        .filter(|cue| cue.start >= 15.5)
        .collect();
    let got_cues = couch::subcheck::extract_vtt_cues(got_shifted.text());
    let tail_offset = got_cues.len() - expected_shifted_truth.len();
    let mut errs: Vec<f64> = got_cues[tail_offset..]
        .iter()
        .zip(expected_shifted_truth.iter())
        .map(|(lhs, rhs)| (lhs.start - rhs.start).abs())
        .collect();
    errs.sort_by(f64::total_cmp);
    assert!(
        errs[errs.len() / 2] < 0.15,
        "median shift error too high: {}",
        errs[errs.len() / 2]
    );

    // Already right stays untouched.
    let got_right = home.get(&url_right);
    assert_eq!(got_right.status, 200);
    assert_eq!(got_right.text(), aligned_a_vtt);
    assert_eq!(got_right.headers["x-couch-timing"], "right");

    // Fewer than 20 cues and forced subtitles are never moved.
    let got_short = home.get(&url_short);
    assert_eq!(got_short.status, 200);
    assert_eq!(got_short.text(), short_a_vtt);
    assert_eq!(got_short.headers["x-couch-timing"], "unchecked");
    let got_forced = home.get(&url_forced);
    assert_eq!(got_forced.status, 200);
    assert_eq!(got_forced.text(), forced_a_vtt);
    assert_eq!(got_forced.headers["x-couch-timing"], "unchecked");

    let reqs_after_first_play = couch.upstream.media_range_requests().len();
    assert!(
        reqs_after_first_play > 0,
        "expected range reads for first play"
    );

    // 2. Second play of the SAME file (fresh search) reads NOTHING from the media server (ruler is
    //    cached in couch.db) and marks known-to-fit/moved tracks with is_synced: true!
    let play2 = home.send(
        "POST",
        "/api/play/movie-801?profile=home",
        Some(r#"{"refresh":true}"#),
    );
    assert_eq!(play2.status, 200, "{}", play2.text());
    let body2 = play2.json();
    let nl2 = body2["subtitles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["language"] == "nl")
        .unwrap();
    let tracks2 = nl2["tracks"].as_array().unwrap();
    assert_eq!(tracks2[0]["is_synced"], true);
    assert_eq!(tracks2[1]["is_synced"], true);
    assert_eq!(body2["default_subtitle"], tracks2[0]["id"]);
    // What was put right once stays right, also when it comes out of the cupboard.
    for track in &tracks2[..2] {
        let again = home.get(track["url"].as_str().unwrap());
        assert_eq!(again.status, 200);
        assert_eq!(again.headers["x-couch-timing"], "right");
    }
    assert_eq!(
        couch.upstream.media_range_requests().len(),
        reqs_after_first_play,
        "second play of same file must read 0 bytes from media server"
    );

    // 3. After "try another one" (reject), the newly chosen file's ruler is read and aligns its sub.
    let play2_id = body2["id"].as_str().unwrap();
    let rejected = home.send(
        "POST",
        &format!("/api/play/{play2_id}/reject?profile=home"),
        Some("{}"),
    );
    assert_eq!(rejected.status, 200, "{}", rejected.text());
    let rej_body = rejected.json();
    let nl_b = rej_body["subtitles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["language"] == "nl")
        .unwrap();
    let sub_b_url = nl_b["tracks"][0]["url"].as_str().unwrap();
    let got_b = home.get(sub_b_url);
    assert_eq!(got_b.status, 200);
    assert!(
        median_cue_error(got_b.text(), &truth_b) < 0.15,
        "rejected fallback file subtitle was not aligned"
    );

    // 4. Synthetic MP4 (moov tx3g at end): shifted subtitle is aligned cleanly.
    let play_mp4 = home.send("POST", "/api/play/movie-802?profile=home", Some("{}"));
    assert_eq!(play_mp4.status, 200, "{}", play_mp4.text());
    let mp4_body = play_mp4.json();
    let nl_mp4 = mp4_body["subtitles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["language"] == "nl")
        .unwrap();
    let got_mp4 = home.get(nl_mp4["tracks"][0]["url"].as_str().unwrap());
    assert_eq!(got_mp4.status, 200);
    assert!(
        median_cue_error(got_mp4.text(), &truth_mp4) < 0.15,
        "MP4 subtitle was not aligned"
    );
}

#[test]
fn subtitle_alignment_refuses_wrong_film_tries_next_keeps_last_and_caps_at_four() {
    let couch = Couch::start();
    let home = couch.connect("home");
    let saved = home.send(
        "PUT",
        "/api/settings?profile=home",
        Some(
            &json!({
                "language": "en",
                "trailers": true,
                "ask_after": 3,
                "audio": ["original", "en"],
                "subtitles": ["nl", "en"],
                "subtitles_on": true,
                "subtitle_size": "medium"
            })
            .to_string(),
        ),
    );
    assert_eq!(saved.status, 200);

    let duration = 1200.0;
    let truth = synth_dialogue(8030, duration);
    let wrong_film = synth_dialogue(99_991, duration);
    let mkv_803 = build_test_mkv(duration, &truth, true);
    let mkv_804 = build_test_mkv(duration, &truth, true);
    let mkv_805 = build_test_mkv(duration, &truth, true);
    {
        let mut files = couch.upstream.media_files.lock().unwrap();
        files.insert("/film803.mkv".to_owned(), mkv_803);
        files.insert("/film804.mkv".to_owned(), mkv_804);
        files.insert("/film805.mkv".to_owned(), mkv_805);
    }
    let wrong_vtt = cues_to_dutch_vtt(&wrong_film, 0.0);
    let right_shifted_vtt = cues_to_dutch_vtt(&truth, 18.0);
    {
        let mut subs = couch.upstream.custom_subtitles.lock().unwrap();
        subs.insert("2101".to_owned(), wrong_vtt.clone());
        subs.insert("2102".to_owned(), right_shifted_vtt);
        for idx in 2110..=2117 {
            subs.insert(idx.to_string(), wrong_vtt.clone());
        }
    }
    {
        let mut playback = couch.upstream.custom_playback.lock().unwrap();
        // Movie 803: first sub is matched but wrong film; second is other and right film (+18s).
        playback.insert(
            803,
            json!([make_timing_source(
                "b8030000000000000000000000000001",
                "rel-803",
                "mkv",
                "http://media.example/media/film803.mkv",
                &[
                    (2101, "nld", false, "matched wrong film"),
                    (2102, "nld", false, "addon right film"),
                ],
            )]),
        );
        // Movie 804: only 2 Dutch subs, BOTH wrong film -> 1st returns 422, last left returns 200.
        playback.insert(
            804,
            json!([make_timing_source(
                "b8040000000000000000000000000001",
                "rel-804",
                "mkv",
                "http://media.example/media/film804.mkv",
                &[
                    (2110, "nld", false, "addon wrong 1"),
                    (2111, "nld", false, "addon wrong 2"),
                ],
            )]),
        );
        // Movie 805: 6 Dutch subs, ALL wrong film -> first 3 return 422, 4th returns 200 (cap = 4).
        playback.insert(
            805,
            json!([make_timing_source(
                "b8050000000000000000000000000001",
                "rel-805",
                "mkv",
                "http://media.example/media/film805.mkv",
                &[
                    (2112, "nld", false, "addon wrong a"),
                    (2113, "nld", false, "addon wrong b"),
                    (2114, "nld", false, "addon wrong c"),
                    (2115, "nld", false, "addon wrong d"),
                    (2116, "nld", false, "addon wrong e"),
                    (2117, "nld", false, "addon wrong f"),
                ],
            )]),
        );
    }

    // 1. Movie 803: wrong film -> 422 wrong_subtitle; next one -> 200 moved!
    let play803 = home.send("POST", "/api/play/movie-803?profile=home", Some("{}"));
    assert_eq!(play803.status, 200);
    let nl803 = play803.json()["subtitles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["language"] == "nl")
        .unwrap()
        .clone();
    let t803 = nl803["tracks"].as_array().unwrap();
    assert_eq!(t803[0]["origin"], "matched");
    assert_eq!(t803[1]["origin"], "other");

    let first_try = home.get(t803[0]["url"].as_str().unwrap());
    assert_eq!(first_try.status, 422);
    assert_eq!(first_try.json()["error"], "wrong_subtitle");

    let second_try = home.get(t803[1]["url"].as_str().unwrap());
    assert_eq!(second_try.status, 200);
    assert!(median_cue_error(second_try.text(), &truth) < 0.15);

    // Next play of movie 803 puts known-to-fit (`other`, is_synced: true) BEFORE known-not-to-fit
    // (`matched`, is_synced: false), and default_subtitle picks it!
    let play803_again = home.send(
        "POST",
        "/api/play/movie-803?profile=home",
        Some(r#"{"refresh":true}"#),
    );
    assert_eq!(play803_again.status, 200);
    let body803_again = play803_again.json();
    let nl803_again = body803_again["subtitles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["language"] == "nl")
        .unwrap();
    let t803_again = nl803_again["tracks"].as_array().unwrap();
    assert_eq!(t803_again[0]["origin"], "other");
    assert_eq!(t803_again[0]["is_synced"], true);
    assert_eq!(t803_again[1]["origin"], "matched");
    assert_eq!(t803_again[1]["is_synced"], false);
    assert_eq!(body803_again["default_subtitle"], t803_again[0]["id"]);

    // 2. Movie 804: 2 wrong subs -> 1st gets 422, last one left gets 200 as-is!
    let play804 = home.send("POST", "/api/play/movie-804?profile=home", Some("{}"));
    assert_eq!(play804.status, 200);
    let nl804 = play804.json()["subtitles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["language"] == "nl")
        .unwrap()
        .clone();
    let t804 = nl804["tracks"].as_array().unwrap();
    assert_eq!(home.get(t804[0]["url"].as_str().unwrap()).status, 422);
    let last_one = home.get(t804[1]["url"].as_str().unwrap());
    assert_eq!(last_one.status, 200);
    assert_eq!(last_one.text(), wrong_vtt);
    assert_eq!(last_one.headers["x-couch-timing"], "unchecked");

    // 3. Movie 805: 6 wrong subs -> first 3 get 422, 4th gets 200 as-is (at most 4 tried)!
    let play805 = home.send("POST", "/api/play/movie-805?profile=home", Some("{}"));
    assert_eq!(play805.status, 200);
    let nl805 = play805.json()["subtitles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["language"] == "nl")
        .unwrap()
        .clone();
    let t805 = nl805["tracks"].as_array().unwrap();
    assert_eq!(home.get(t805[0]["url"].as_str().unwrap()).status, 422);
    assert_eq!(home.get(t805[1]["url"].as_str().unwrap()).status, 422);
    assert_eq!(home.get(t805[2]["url"].as_str().unwrap()).status, 422);
    let fourth = home.get(t805[3]["url"].as_str().unwrap());
    assert_eq!(fourth.status, 200);
    assert_eq!(fourth.text(), wrong_vtt);
}

#[test]
fn subtitle_alignment_handles_no_index_slow_server_and_blocks_internal_redirects() {
    let couch = Couch::start();
    couch
        .playback
        .set_test_ruler_timeouts(Duration::from_millis(450), Duration::from_millis(900));
    let home = couch.connect("home");
    let saved = home.send(
        "PUT",
        "/api/settings?profile=home",
        Some(
            &json!({
                "language": "en",
                "trailers": true,
                "ask_after": 3,
                "audio": ["original", "en"],
                "subtitles": ["nl", "en"],
                "subtitles_on": true,
                "subtitle_size": "medium"
            })
            .to_string(),
        ),
    );
    assert_eq!(saved.status, 200);

    let duration = 1200.0;
    let truth = synth_dialogue(8060, duration);
    let unindexed_mkv = build_test_mkv(duration, &truth, false);
    let indexed_mkv = build_test_mkv(duration, &truth, true);
    let shifted_vtt = cues_to_dutch_vtt(&truth, 14.0);
    let aio_port = couch.upstream.aio_port.load(Ordering::SeqCst);

    {
        let mut files = couch.upstream.media_files.lock().unwrap();
        files.insert("/noindex.mkv".to_owned(), unindexed_mkv);
        files.insert("/slow.mkv".to_owned(), indexed_mkv);
    }
    {
        let mut delays = couch.upstream.media_delay_ms.lock().unwrap();
        delays.insert("/slow.mkv".to_owned(), 1800);
    }
    {
        let mut redirects = couch.upstream.media_redirects.lock().unwrap();
        redirects.insert(
            "/redir-ip.mkv".to_owned(),
            format!("http://127.0.0.1:{aio_port}/ssrf-trap"),
        );
        redirects.insert(
            "/redir-dns.mkv".to_owned(),
            "http://loopback-name.example/ssrf-trap".to_owned(),
        );
    }
    {
        let mut subs = couch.upstream.custom_subtitles.lock().unwrap();
        for idx in 2201..=2204 {
            subs.insert(idx.to_string(), shifted_vtt.clone());
        }
    }
    {
        let mut playback = couch.upstream.custom_playback.lock().unwrap();
        playback.insert(
            806,
            json!([make_timing_source(
                "b8060000000000000000000000000001",
                "rel-806-noindex",
                "mkv",
                "http://media.example/media/noindex.mkv",
                &[(2201, "nld", false, "addon nl")],
            )]),
        );
        playback.insert(
            807,
            json!([make_timing_source(
                "b8070000000000000000000000000001",
                "rel-807-slow",
                "mkv",
                "http://media.example/media/slow.mkv",
                &[(2202, "nld", false, "addon nl")],
            )]),
        );
        playback.insert(
            808,
            json!([make_timing_source(
                "b8080000000000000000000000000001",
                "rel-808-redir-ip",
                "mkv",
                "http://media.example/media/redir-ip.mkv",
                &[(2203, "nld", false, "addon nl")],
            )]),
        );
        playback.insert(
            809,
            json!([make_timing_source(
                "b8090000000000000000000000000001",
                "rel-809-redir-dns",
                "mkv",
                "http://media.example/media/redir-dns.mkv",
                &[(2204, "nld", false, "addon nl")],
            )]),
        );
    }

    // 1. No subtitle index in MKV Cues -> returns subtitle as-is without reading film windows.
    let play806 = home.send("POST", "/api/play/movie-806?profile=home", Some("{}"));
    assert_eq!(play806.status, 200);
    let url806 = play806.json()["subtitles"][0]["tracks"][0]["url"]
        .as_str()
        .unwrap()
        .to_owned();
    let got806 = home.get(&url806);
    assert_eq!(got806.status, 200);
    assert_eq!(got806.text(), shifted_vtt);

    // 2. Slow media server -> the look at its first bytes outlasts the call (202, ready when asked
    //    again), the subtitle waits up to the ruler timeout and is then returned as-is.
    let mut play807 = home.send("POST", "/api/play/movie-807?profile=home", Some("{}"));
    let play807_id = play807.json()["id"].as_str().unwrap().to_owned();
    let deadline = Instant::now() + Duration::from_secs(6);
    while play807.json()["status"] == "searching" && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
        play807 = home.get(&format!("/api/play/{play807_id}?profile=home"));
    }
    assert_eq!(play807.status, 200, "{}", play807.text());
    let url807 = play807.json()["subtitles"][0]["tracks"][0]["url"]
        .as_str()
        .unwrap()
        .to_owned();
    let started = Instant::now();
    let got807 = home.get(&url807);
    let waited = started.elapsed();
    assert_eq!(got807.status, 200);
    assert_eq!(got807.text(), shifted_vtt);
    assert!(
        waited < Duration::from_secs(2),
        "slow media server stalled subtitle request for {waited:?}"
    );

    // 3. Redirect to 127.0.0.1 -> refused, zero SSRF hits, returns subtitle as-is.
    let play808 = home.send("POST", "/api/play/movie-808?profile=home", Some("{}"));
    assert_eq!(play808.status, 200);
    let url808 = play808.json()["subtitles"][0]["tracks"][0]["url"]
        .as_str()
        .unwrap()
        .to_owned();
    let got808 = home.get(&url808);
    assert_eq!(got808.status, 200);
    assert_eq!(got808.text(), shifted_vtt);

    // 4. Redirect to a hostname resolving to 127.0.0.1 -> refused by public-IP resolver, zero SSRF hits.
    let play809 = home.send("POST", "/api/play/movie-809?profile=home", Some("{}"));
    assert_eq!(play809.status, 200);
    let url809 = play809.json()["subtitles"][0]["tracks"][0]["url"]
        .as_str()
        .unwrap()
        .to_owned();
    let got809 = home.get(&url809);
    assert_eq!(got809.status, 200);
    assert_eq!(got809.text(), shifted_vtt);
    assert_eq!(
        couch.upstream.ssrf_hits.load(Ordering::SeqCst),
        0,
        "redirect to 127.0.0.1 or internal DNS target reached the trap!"
    );
}

fn make_aio_source(
    id_hex: &str,
    path: &str,
    cached: bool,
    resolution: &str,
    filename: &str,
) -> Value {
    json!({
        "Id": id_hex,
        "Type": "Default",
        "Container": "mkv",
        "Path": path,
        "Bitrate": 15_000_000,
        "RunTimeTicks": 60_000_000_000_i64,
        "MediaStreams": [
            { "Type": "Video", "Index": 0, "Codec": "h264", "Height": 1080 },
            { "Type": "Audio", "Index": 1, "Codec": "aac", "Language": "eng", "Channels": 2, "IsDefault": true }
        ],
        "aiostreams": {
            "id": id_hex,
            "release": format!("rel-{id_hex}"),
            "addon": "Lantern",
            "cached": cached,
            "resolution": resolution,
            "quality": "BluRay",
            "encode": "AVC",
            "mediaInfoQuality": "probe",
            "languages": ["English"],
            "filename": filename,
            "folderName": filename.trim_end_matches(".mkv"),
            "type": "debrid"
        }
    })
}

#[test]
fn downloading_and_static_error_files_fallback_fetch_poll_and_check() {
    let couch = Couch::start();
    couch
        .playback
        .set_test_probe_intervals(Duration::from_millis(350), Duration::from_millis(250));
    let home = couch.connect("home");
    // Who is hidden comes from the same call: read that first.
    home.page("/api/profiles");
    let asked_before = couch.upstream.user_api_hits.load(Ordering::SeqCst);

    // Helper paths on AIOStreams' own public host (https://aio.example/api/v1/...).
    let broken_1 = "/api/v1/debrid/playback/tok/broken1/Film.A.2024.1080p.mkv";
    let broken_2 = "/api/v1/debrid/playback/tok/broken2/Film.A.2024.1080p.mkv";
    let good_3 = "/api/v1/debrid/playback/tok/good3/Film.A.2024.1080p.mkv";
    let inst_dl_1 = "/api/v1/debrid/playback/tok/instdl1/Film.B.2024.1080p.mkv";
    let inst_dl_2 = "/api/v1/debrid/playback/tok/instdl2/Film.B.2024.1080p.mkv";
    let inst_dl_3 = "/api/v1/debrid/playback/tok/instdl3/Film.B.2024.1080p.mkv";
    let inst_dl_4 = "/api/v1/debrid/playback/tok/instdl4/Film.B.2024.1080p.mkv";
    let uncached_1 = "/api/v1/debrid/playback/tok/unc1/Film.C.2024.1080p.mkv";
    let uncached_2 = "/api/v1/debrid/playback/tok/unc2/Film.C.2024.1080p.mkv";
    let turns_broken = "/api/v1/debrid/playback/tok/tb/Film.D.2024.1080p.mkv";
    let turns_good = "/api/v1/debrid/playback/tok/tg/Film.D.2024.1080p.mkv";
    let check_short = "/api/v1/debrid/playback/tok/chk1/Film.E.2024.1080p.mkv";
    let check_next = "/api/v1/debrid/playback/tok/chk2/Film.E.2024.1080p.mkv";
    let slow_probe = "/api/v1/debrid/playback/tok/slow/Film.F.2024.1080p.mkv";

    {
        let mut replies = couch.upstream.stream_probe_replies.lock().unwrap();
        replies.insert(
            broken_1.to_owned(),
            ProbeMock::Redirect("/static/unavailable.mp4".to_owned()),
        );
        replies.insert(
            broken_2.to_owned(),
            ProbeMock::Redirect("/static/internal_server_error.mp4".to_owned()),
        );
        replies.insert(
            good_3.to_owned(),
            ProbeMock::Redirect("https://cdn.files.example/real-film-a.mkv".to_owned()),
        );
        // First instant file downloads, then becomes ready on the second probe!
        replies.insert(
            inst_dl_1.to_owned(),
            ProbeMock::Sequence(VecDeque::from([
                ProbeMock::Redirect("/static/downloading.mp4".to_owned()),
                ProbeMock::Redirect("https://cdn.files.example/real-film-b.mkv".to_owned()),
            ])),
        );
        replies.insert(
            inst_dl_2.to_owned(),
            ProbeMock::Redirect("/static/downloading.mp4".to_owned()),
        );
        replies.insert(
            inst_dl_3.to_owned(),
            ProbeMock::Redirect("/static/downloading.mp4".to_owned()),
        );
        replies.insert(
            inst_dl_4.to_owned(),
            ProbeMock::Redirect("https://cdn.files.example/should-not-be-probed.mkv".to_owned()),
        );
        replies.insert(
            uncached_1.to_owned(),
            ProbeMock::Redirect("/static/downloading.mp4".to_owned()),
        );
        replies.insert(
            uncached_2.to_owned(),
            ProbeMock::Redirect("/static/downloading.mp4".to_owned()),
        );
        // Starts downloading, then turns into a broken static error on re-probe -> falls back to turns_good!
        replies.insert(
            turns_broken.to_owned(),
            ProbeMock::Sequence(VecDeque::from([
                ProbeMock::Redirect("/static/downloading.mp4".to_owned()),
                ProbeMock::Redirect("/static/no_matching_file.mp4".to_owned()),
            ])),
        );
        replies.insert(turns_good.to_owned(), ProbeMock::Ok200);
        // Starts ready, then when app calls /check, AIOStreams reveals it is broken -> switches to check_next!
        replies.insert(
            check_short.to_owned(),
            ProbeMock::Sequence(VecDeque::from([
                ProbeMock::Ok200,
                ProbeMock::Redirect("/static/unavailable.mp4".to_owned()),
            ])),
        );
        replies.insert(check_next.to_owned(), ProbeMock::Ok200);
        // Slow probe (> 350ms timeout) counts as the film, as today.
        replies.insert(
            slow_probe.to_owned(),
            ProbeMock::SlowMs(800, "/static/downloading.mp4".to_owned()),
        );
    }

    {
        let mut custom = couch.upstream.custom_playback.lock().unwrap();
        // Movie 821: 2 broken static error files followed by working file.
        custom.insert(
            821,
            json!([
                make_aio_source(
                    "a8210000000000000000000000000001",
                    &format!("https://aio.example{broken_1}"),
                    true,
                    "2160p",
                    "Film.A.2024.2160p.mkv"
                ),
                make_aio_source(
                    "a8210000000000000000000000000002",
                    &format!("https://aio.example{broken_2}"),
                    true,
                    "1080p",
                    "Film.A.2024.1080p.mkv"
                ),
                make_aio_source(
                    "a8210000000000000000000000000003",
                    &format!("https://aio.example{good_3}"),
                    true,
                    "720p",
                    "Film.A.2024.720p.mkv"
                ),
            ]),
        );
        // Movie 822: 4 instant files (first 3 downloading -> cap at 3, never touch 4th or uncached!).
        custom.insert(
            822,
            json!([
                make_aio_source(
                    "a8220000000000000000000000000001",
                    &format!("https://aio.example{inst_dl_1}"),
                    true,
                    "2160p",
                    "Film.B.2024.2160p.mkv"
                ),
                make_aio_source(
                    "a8220000000000000000000000000002",
                    &format!("https://aio.example{inst_dl_2}"),
                    true,
                    "1080p",
                    "Film.B.2024.1080p.mkv"
                ),
                make_aio_source(
                    "a8220000000000000000000000000003",
                    &format!("https://aio.example{inst_dl_3}"),
                    true,
                    "720p",
                    "Film.B.2024.720p.mkv"
                ),
                make_aio_source(
                    "a8220000000000000000000000000004",
                    &format!("https://aio.example{inst_dl_4}"),
                    true,
                    "480p",
                    "Film.B.2024.480p.mkv"
                ),
            ]),
        );
        // Movie 823: 2 non-instant files -> never start more than 1 non-instant file for one press!
        custom.insert(
            823,
            json!([
                make_aio_source(
                    "a8230000000000000000000000000001",
                    &format!("https://aio.example{uncached_1}"),
                    false,
                    "2160p",
                    "Film.C.2024.2160p.mkv"
                ),
                make_aio_source(
                    "a8230000000000000000000000000002",
                    &format!("https://aio.example{uncached_2}"),
                    false,
                    "1080p",
                    "Film.C.2024.1080p.mkv"
                ),
            ]),
        );
        // Movie 824: fetching file turns into a broken static error -> moves to next best!
        custom.insert(
            824,
            json!([
                make_aio_source(
                    "a8240000000000000000000000000001",
                    &format!("https://aio.example{turns_broken}"),
                    false,
                    "2160p",
                    "Film.D.2024.2160p.mkv"
                ),
                make_aio_source(
                    "a8240000000000000000000000000002",
                    &format!("https://aio.example{turns_good}"),
                    false,
                    "1080p",
                    "Film.D.2024.1080p.mkv"
                ),
            ]),
        );
        // Movie 825: /check endpoint detects broken static video and falls back to next file.
        custom.insert(
            825,
            json!([
                make_aio_source(
                    "a8250000000000000000000000000001",
                    &format!("https://aio.example{check_short}"),
                    true,
                    "2160p",
                    "Film.E.2024.2160p.mkv"
                ),
                make_aio_source(
                    "a8250000000000000000000000000002",
                    &format!("https://aio.example{check_next}"),
                    true,
                    "1080p",
                    "Film.E.2024.1080p.mkv"
                ),
            ]),
        );
        // Movie 826: slow probe times out -> counts as the film!
        custom.insert(
            826,
            json!([make_aio_source(
                "a8260000000000000000000000000001",
                &format!("https://aio.example{slow_probe}"),
                true,
                "1080p",
                "Film.F.2024.1080p.mkv"
            ),]),
        );
    }

    // 1. early: true NEVER probes any play address!
    let early = home.send(
        "POST",
        "/api/play/movie-821?profile=home",
        Some(r#"{"early":true}"#),
    );
    assert!(matches!(early.status, 200 | 202));
    std::thread::sleep(Duration::from_millis(120));
    assert!(
        couch.upstream.stream_probes.lock().unwrap().is_empty(),
        "early: true must never probe play addresses"
    );

    // 2. Real press on Movie 821 skips broken_1 & broken_2 (GET, never HEAD), picks good_3, and does NOT persist them as rejected!
    let p821 = home.send("POST", "/api/play/movie-821?profile=home", Some("{}"));
    assert_eq!(p821.status, 200);
    let b821 = p821.json();
    assert_eq!(b821["status"], "ready");
    assert_eq!(b821["stream"], format!("https://aio.example{good_3}"));
    // Neither broken_1 nor broken_2 is marked is_rejected in keep.db!
    for group in b821["groups"].as_array().unwrap() {
        for file in group["files"].as_array().unwrap() {
            assert_eq!(file["is_rejected"], false);
        }
    }
    let probes_821 = couch.upstream.stream_probes.lock().unwrap().clone();
    assert!(probes_821.iter().all(|(method, _)| method == "GET"));
    assert_eq!(probes_821.len(), 3);

    // 3. Movie 822: 3 instant files all downloading -> stops at 3, never touches 4th, returns fetching on POST!
    couch.upstream.stream_probes.lock().unwrap().clear();
    let p822 = home.send("POST", "/api/play/movie-822?profile=home", Some("{}"));
    assert_eq!(p822.status, 200);
    let b822 = p822.json();
    assert_eq!(b822["status"], "fetching");
    assert!(b822["since"].as_i64().unwrap() > 0);
    assert!(b822["progress"].is_null());
    let id822 = b822["id"].as_str().unwrap().to_owned();
    let probes_822: Vec<String> = couch
        .upstream
        .stream_probes
        .lock()
        .unwrap()
        .iter()
        .map(|(_, path)| path.clone())
        .collect();
    assert_eq!(probes_822, [inst_dl_1, inst_dl_2, inst_dl_3]);
    // Polling immediately (< reprobe_every) does NOT re-probe AIOStreams!
    let poll_early = home.get(&format!("/api/play/{id822}?profile=home"));
    assert_eq!(poll_early.status, 200);
    assert_eq!(poll_early.json()["status"], "fetching");
    assert_eq!(couch.upstream.stream_probes.lock().unwrap().len(), 3);
    // After reprobe_every elapses, polling re-probes inst_dl_1 -> now redirects to CDN -> full ready answer!
    std::thread::sleep(Duration::from_millis(300));
    let poll_ready = home.get(&format!("/api/play/{id822}?profile=home"));
    assert_eq!(poll_ready.status, 200);
    let ready822 = poll_ready.json();
    assert_eq!(ready822["status"], "ready");
    assert_eq!(
        ready822["stream"],
        format!("https://aio.example{inst_dl_1}")
    );
    // Waiting for a file asks nothing about the household itself.
    assert_eq!(
        couch.upstream.user_api_hits.load(Ordering::SeqCst),
        asked_before
    );

    // 4. Movie 823: non-instant downloading -> NEVER starts a 2nd non-instant file!
    couch.upstream.stream_probes.lock().unwrap().clear();
    let p823 = home.send("POST", "/api/play/movie-823?profile=home", Some("{}"));
    assert_eq!(p823.status, 200);
    assert_eq!(p823.json()["status"], "fetching");
    let probes_823: Vec<String> = couch
        .upstream
        .stream_probes
        .lock()
        .unwrap()
        .iter()
        .map(|(_, path)| path.clone())
        .collect();
    assert_eq!(probes_823, [uncached_1]);

    // 5. Movie 824: fetching turns into a broken static error on re-probe -> moves to next best (turns_good)!
    let p824 = home.send("POST", "/api/play/movie-824?profile=home", Some("{}"));
    assert_eq!(p824.status, 200);
    assert_eq!(p824.json()["status"], "fetching");
    let id824 = p824.json()["id"].as_str().unwrap().to_owned();
    std::thread::sleep(Duration::from_millis(300));
    let poll824 = home.get(&format!("/api/play/{id824}?profile=home"));
    assert_eq!(poll824.status, 200);
    assert_eq!(poll824.json()["status"], "ready");
    assert_eq!(
        poll824.json()["stream"],
        format!("https://aio.example{turns_good}")
    );

    // 6. Movie 825: POST /api/play/{id}/check detects broken video and switches to check_next!
    let p825 = home.send("POST", "/api/play/movie-825?profile=home", Some("{}"));
    assert_eq!(p825.status, 200);
    let b825 = p825.json();
    assert_eq!(b825["status"], "ready");
    assert_eq!(b825["stream"], format!("https://aio.example{check_short}"));
    let id825 = b825["id"].as_str().unwrap().to_owned();
    let checked = home.send(
        "POST",
        &format!("/api/play/{id825}/check?profile=home"),
        Some("{}"),
    );
    assert_eq!(checked.status, 200);
    assert_eq!(checked.json()["status"], "ready");
    assert_eq!(
        checked.json()["stream"],
        format!("https://aio.example{check_next}")
    );
    // Another household cannot call /check on home's play session.
    let solo = couch.connect("solo");
    assert_eq!(
        solo.send(
            "POST",
            &format!("/api/play/{id825}/check?profile=solo"),
            Some("{}")
        )
        .status,
        404
    );

    // 7. Movie 826: slow probe (> timeout) counts as the film (ready), as today.
    let p826 = home.send("POST", "/api/play/movie-826?profile=home", Some("{}"));
    assert_eq!(p826.status, 200);
    assert_eq!(p826.json()["status"], "ready");
    assert_eq!(
        p826.json()["stream"],
        format!("https://aio.example{slow_probe}")
    );

    // 8. /check shares the 60/min per-household limit with /choose. This test used some of it already.
    let check = format!("/api/play/{id825}/check?profile=home");
    refused_after(&home, ("POST", &check), "{}", 30);
}

#[test]
fn barely_started_movie_at_two_percent_leaves_home_saved_and_history_byte_for_byte_identical() {
    let couch = Couch::start();
    let device = couch.connect("home");
    let now = couch::store::now_ms();

    // Pin deterministic timestamps on upstream history and resume so `watched_at` never drifts.
    let base_history = vec![
        json!({ "played": true, "playCount": 1, "positionMs": 0, "durationMs": 6_000_000, "lastPlayedAt": now - 86_400_000, "item": common::movie_item(1) }),
        json!({ "played": true, "playCount": 1, "positionMs": 0, "durationMs": 6_000_000, "lastPlayedAt": now - 86_400_000 - 10_000, "item": common::movie_item(2) }),
        json!({ "played": true, "playCount": 1, "positionMs": 0, "durationMs": 6_000_000, "lastPlayedAt": now - 86_400_000 - 20_000, "item": common::movie_item(3) }),
        json!({ "played": true, "playCount": 1, "positionMs": 0, "durationMs": 3_000_000, "lastPlayedAt": now - 36 * 3_600_000, "item": common::episode_season_item(1000, 1, 1) }),
        json!({ "played": true, "playCount": 1, "positionMs": 0, "durationMs": 3_000_000, "lastPlayedAt": now - 36 * 3_600_000 + 1_000, "item": common::episode_season_item(1000, 1, 2) }),
        json!({ "played": true, "playCount": 1, "positionMs": 0, "durationMs": 3_000_000, "lastPlayedAt": now - 36 * 3_600_000 + 2_000, "item": common::episode_season_item(1000, 1, 3) }),
        json!({ "played": true, "playCount": 1, "positionMs": 0, "durationMs": 3_000_000, "lastPlayedAt": now - 36 * 3_600_000 + 3_000, "item": common::episode_season_item(1000, 1, 4) }),
    ];
    couch
        .upstream
        .override_history
        .lock()
        .unwrap()
        .insert("home-owner".to_owned(), base_history);
    // Clear default movie-4 resume and replace with a fixed-timestamp movie-6 resume item.
    couch.upstream.cleared_resume.lock().unwrap().insert((
        "home-owner".to_owned(),
        format!("a11201{:012x}ffffffff000000", 4_u64),
    ));
    let mut fixed_movie6 = common::movie_item(6);
    fixed_movie6["UserData"] = json!({
        "PlayedPercentage": 40.0,
        "PlaybackPositionTicks": 24_000_000_000_i64,
        "LastPlayedDate": jiff::Timestamp::from_millisecond(now - 3 * 86_400_000).unwrap().to_string(),
    });
    couch
        .upstream
        .extra_resume
        .lock()
        .unwrap()
        .insert("home-owner".to_owned(), vec![fixed_movie6.clone()]);

    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");
    let pinned_read_at = couch::store::now_ms();
    let profile = couch
        .refresher
        .profiles("home")
        .unwrap()
        .into_iter()
        .find(|person| person.id == "home")
        .unwrap();
    let pin_watch_made_at = || {
        let conn = rusqlite::Connection::open(couch.state_dir.join("couch.db")).unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        conn.execute(
            "UPDATE profile_part SET made_at = ?1 WHERE profile_id = 'home' AND part = 'watch'",
            rusqlite::params![pinned_read_at],
        )
        .unwrap();
    };
    couch
        .refresher
        .library
        .refresh_watch(&profile, "en")
        .unwrap();
    pin_watch_made_at();
    couch.refresher.library.build_rows(&profile, true).unwrap();

    let home_without = device.get("/api/home?profile=home");
    let saved_without = device.get("/api/saved?profile=home");
    let history_without = device.get("/api/history?profile=home");
    assert_eq!(home_without.status, 200);
    assert_eq!(saved_without.status, 200);
    assert_eq!(history_without.status, 200);

    // Pick a movie currently recommended on the home page so we also prove 2% never excludes it.
    let cand_id = words(&row(&home_without.json(), "for_you").unwrap()["titles"])
        .into_iter()
        .find(|id| id.starts_with("movie-"))
        .unwrap();
    let cand_num: u64 = cand_id.strip_prefix("movie-").unwrap().parse().unwrap();

    // Add `cand_num` at 2% (3 minutes of a 150-minute movie) to both Resume and History upstream.
    let mut barely_movie = common::movie_item(cand_num);
    barely_movie["RunTimeTicks"] = json!(90_000_000_000_i64);
    barely_movie["UserData"] = json!({
        "PlayedPercentage": 2.0,
        "PlaybackPositionTicks": 1_800_000_000_i64,
        "LastPlayedDate": jiff::Timestamp::from_millisecond(now - 600_000).unwrap().to_string(),
    });
    couch.upstream.extra_resume.lock().unwrap().insert(
        "home-owner".to_owned(),
        vec![fixed_movie6, barely_movie.clone()],
    );
    couch.upstream.extra_history.lock().unwrap().insert(
        "home-owner".to_owned(),
        vec![json!({
            "played": false,
            "playCount": 0,
            "positionMs": 180_000,
            "durationMs": 9_000_000,
            "lastPlayedAt": now - 600_000,
            "item": barely_movie,
        })],
    );

    couch
        .refresher
        .library
        .refresh_watch(&profile, "en")
        .unwrap();
    pin_watch_made_at();
    couch.refresher.library.build_rows(&profile, true).unwrap();

    let home_with = device.get("/api/home?profile=home");
    let saved_with = device.get("/api/saved?profile=home");
    let history_with = device.get("/api/history?profile=home");
    assert_eq!(home_with.status, 200);
    assert_eq!(saved_with.status, 200);
    assert_eq!(history_with.status, 200);

    // Byte-for-byte identical answers for home, saved, and history!
    assert_eq!(
        home_with.bytes,
        home_without.bytes,
        "home differed with a 2% movie:\nWITHOUT: {}\nWITH: {}",
        home_without.text(),
        home_with.text()
    );
    assert_eq!(
        saved_with.bytes, saved_without.bytes,
        "saved differed with a 2% movie"
    );
    assert_eq!(
        history_with.bytes, history_without.bytes,
        "history differed with a 2% movie"
    );

    // Only the title's own page still knows the 2% place.
    let title_page = device.page(&format!("/api/title/{cand_id}?profile=home"));
    let play_at = title_page["play"]["at"].as_f64().unwrap();
    assert!(
        (play_at - 0.02).abs() < 0.005,
        "expected play.at near 0.02 on title page, got {play_at}"
    );
}

#[test]
fn why_endpoint_explains_seeds_scores_rejections_skipped_rows_hero_and_config() {
    let couch = Couch::start();
    couch.refresher.library.refresh_languages().unwrap();
    let now = couch::store::now_ms();
    // Inject an abandoned movie-15 (15% watched 20 days ago) so `ignored_history` shows it clearly.
    let mut abandoned = common::movie_item(15);
    abandoned["RunTimeTicks"] = json!(90_000_000_000_i64);
    abandoned["UserData"] = json!({
        "PlayedPercentage": 15.0,
        "PlaybackPositionTicks": 13_500_000_000_i64,
        "LastPlayedDate": jiff::Timestamp::from_millisecond(now - 20 * 86_400_000).unwrap().to_string(),
    });
    couch
        .upstream
        .extra_resume
        .lock()
        .unwrap()
        .insert("home-owner".to_owned(), vec![abandoned]);

    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");
    device.page("/api/home?profile=home-kids");
    couch.wait_for_all_rows("home-kids");

    let why_en = device.page("/api/why?profile=home");
    let seeds = why_en["seeds"].as_array().unwrap();
    assert!(seeds.len() >= 4, "{why_en}");
    let seed_m1 = seeds.iter().find(|entry| entry["id"] == "movie-1").unwrap();
    assert_eq!(seed_m1["name"], "Movie 1");
    assert!(seed_m1["table_weight"].as_f64().unwrap() >= 0.99);
    assert!(seed_m1["final_weight"].as_f64().unwrap() > 0.5);

    let ignored = why_en["ignored_history"].as_array().unwrap();
    assert!(
        ignored
            .iter()
            .any(|entry| entry["id"] == "movie-15" && entry["reason"] == "abandoned_movie"),
        "expected movie-15 in ignored: {ignored:?}"
    );

    let for_you = why_en["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == "for_you")
        .unwrap();
    let first_placed = &for_you["placed"][0];
    assert!(first_placed["name"].as_str().unwrap().starts_with("Movie "));
    assert!(first_placed["s"].is_number());
    assert!(first_placed["q"].is_number());
    assert!(first_placed["wr"].is_number());
    assert!(first_placed["f"].is_number());
    assert!(first_placed["p"].is_number());
    assert!(first_placed["jitter"].is_number());
    assert!(first_placed["multipliers"].is_array());
    assert!(!first_placed["sources"].as_array().unwrap().is_empty());
    assert!(first_placed["is_filler"].is_boolean());
    assert!(for_you["rejected"].is_array());
    assert_eq!(why_en["hero"]["chosen"]["id"], "series-1000");
    assert_eq!(why_en["hero"]["rule"], "top_continue_touched_within_2d");
    assert_eq!(why_en["config"]["availability"]["cinema_only"], "hide");
    assert_eq!(why_en["config"]["seeds"]["saved_seed_weight"], 0.0);

    // Switch profile language to Dutch -> `/api/why` localizes title names.
    let mut settings = device.page("/api/settings?profile=home");
    settings["language"] = json!("nl");
    assert_eq!(
        device
            .send(
                "PUT",
                "/api/settings?profile=home",
                Some(&settings.to_string()),
            )
            .status,
        200
    );
    let why_nl = device.page("/api/why?profile=home");
    let seed_m1_nl = why_nl["seeds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == "movie-1")
        .unwrap();
    assert_eq!(seed_m1_nl["name"], "Film 1");

    // Cold-start profile skips `for_you` with reason `no_seeds`.
    let why_kids = device.page("/api/why?profile=home-kids");
    assert!(
        why_kids["skipped_rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == "for_you" && entry["reason"] == "no_seeds"),
        "{why_kids}"
    );
}

#[test]
fn shown_play_from_hero_cooldown_and_failed_play_hiding() {
    let couch = Couch::start();
    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");
    device.page("/api/home?profile=home-kids");
    couch.wait_for_all_rows("home-kids");

    // 1. POST /api/shown validation and per-day deduplication in keep.db.
    let good_shown = device.send(
        "POST",
        "/api/shown?profile=home",
        Some(
            &json!({
                "visit": "0123456789abcdef0123",
                "shown": [
                    { "row": "for_you", "at": 0, "id": "movie-30" },
                    { "row": "for_you", "at": 1, "id": "movie-31" },
                    { "row": "popular", "at": 0, "id": "movie-30" }
                ]
            })
            .to_string(),
        ),
    );
    assert_eq!(good_shown.status, 200, "{}", good_shown.text());
    assert_eq!(good_shown.json(), json!({ "ok": true }));
    {
        let conn = rusqlite::Connection::open(couch.state_dir.join("keep.db")).unwrap();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM shown WHERE profile_id = 'home'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 2, "expected once per title per day in keep.db");
    }
    // Invalid visit, >100 items, bad id -> 400.
    assert_eq!(
        device
            .send(
                "POST",
                "/api/shown?profile=home",
                Some(r#"{"visit":"short","shown":[{"row":"for_you","at":0,"id":"movie-1"}]}"#),
            )
            .status,
        400
    );
    assert_eq!(
        device
            .send(
                "POST",
                "/api/shown?profile=home",
                Some(r#"{"visit":"zzzzzzzzzzzzzzzz","shown":[{"row":"for_you","at":0,"id":"movie-1"}]}"#),
            )
            .status,
        400
    );
    let too_many: Vec<Value> = (0..101)
        .map(|idx| json!({ "row": "for_you", "at": idx, "id": format!("movie-{}", idx + 1) }))
        .collect();
    assert_eq!(
        device
            .send(
                "POST",
                "/api/shown?profile=home",
                Some(&json!({ "visit": "0123456789abcdef", "shown": too_many }).to_string()),
            )
            .status,
        400
    );

    // 2. POST /api/play/{id} with `from` persists in keep.db `play_log`.
    let home_before = device.page("/api/home?profile=home");
    let target_id = words(&row(&home_before, "for_you").unwrap()["titles"])
        .into_iter()
        .find(|id| id.starts_with("movie-"))
        .unwrap();
    let play_resp = device.send(
        "POST",
        &format!("/api/play/{target_id}?profile=home"),
        Some(r#"{"from":{"row":"for_you","at":2}}"#),
    );
    assert_eq!(play_resp.status, 200, "{}", play_resp.text());
    let play_id = play_resp.json()["id"].as_str().unwrap().to_owned();
    {
        let conn = rusqlite::Connection::open(couch.state_dir.join("keep.db")).unwrap();
        let (from_row, from_at): (Option<String>, Option<i64>) = conn
            .query_row(
                "SELECT row_id, slot FROM play_log WHERE profile_id = 'home' AND title_id = ?1 ORDER BY started_at DESC LIMIT 1",
                [&target_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(from_row.as_deref(), Some("for_you"));
        assert_eq!(from_at, Some(2));
    }

    // 3. Failed play via player report (`event: "failed"`) hides title immediately from home.
    assert_eq!(
        device
            .send(
                "POST",
                &format!("/api/play/{play_id}/report?profile=home"),
                Some(r#"{"event":"failed","position_ms":0}"#),
            )
            .status,
        200
    );
    let home_after_fail = device.page("/api/home?profile=home");
    assert!(
        !words(&row(&home_after_fail, "for_you").unwrap()["titles"]).contains(&target_id),
        "failed title {target_id} should leave for_you immediately"
    );
    // Second failure bumps count to 2; progress > 0 clears failed play.
    assert_eq!(
        device
            .send(
                "POST",
                &format!("/api/play/{play_id}/report?profile=home"),
                Some(r#"{"event":"failed","position_ms":0}"#),
            )
            .status,
        200
    );
    let failed_list = couch.refresher.library.keep.failed_plays("home").unwrap();
    assert_eq!(
        failed_list
            .iter()
            .find(|item| item.title_id == target_id)
            .map(|item| item.count),
        Some(2)
    );
    assert_eq!(
        device
            .send(
                "POST",
                &format!("/api/play/{play_id}/report?profile=home"),
                Some(r#"{"event":"progress","position_ms":15000}"#),
            )
            .status,
        200
    );
    assert!(
        !couch
            .refresher
            .library
            .keep
            .failed_plays("home")
            .unwrap()
            .iter()
            .any(|item| item.title_id == target_id)
    );

    // 4. `NoStreams` (movie-22) records a failed play; upstream DOWN (`NotReady`) NEVER records one.
    let no_streams = device.send("POST", "/api/play/movie-22?profile=home", Some("{}"));
    assert_eq!(no_streams.status, 200);
    assert_eq!(no_streams.json()["reason"], "no_streams");
    assert!(
        couch
            .refresher
            .library
            .keep
            .failed_plays("home")
            .unwrap()
            .iter()
            .any(|item| item.title_id == "movie-22" && item.count == 1)
    );

    couch.upstream.aio_mode.store(DOWN, Ordering::SeqCst);
    let down_play = device.send("POST", "/api/play/movie-24?profile=home", Some("{}"));
    assert_eq!(down_play.status, 200);
    assert_eq!(down_play.json()["reason"], "not_ready");
    couch.upstream.aio_mode.store(FINE, Ordering::SeqCst);
    assert!(
        !couch
            .refresher
            .library
            .keep
            .failed_plays("home")
            .unwrap()
            .iter()
            .any(|item| item.title_id == "movie-24"),
        "network/server outage must never record a failed play"
    );

    // 5. Pick hero 7-day repeat cooldown rotates away from yesterday's hero.
    let kids_before = device.page("/api/home?profile=home-kids");
    assert_eq!(kids_before["hero"]["from"], "pick");
    let first_hero = kids_before["hero"]["id"].as_str().unwrap().to_owned();
    let yesterday = recommender::Date::from_unix_ms(couch::store::now_ms())
        .subtract_days(1)
        .to_iso();
    couch
        .refresher
        .library
        .keep
        .record_hero(
            "home-kids",
            &first_hero,
            &yesterday,
            couch::store::now_ms() - 86_400_000,
        )
        .unwrap();
    let kids_profile = couch
        .refresher
        .profiles("home")
        .unwrap()
        .into_iter()
        .find(|person| person.id == "home-kids")
        .unwrap();
    couch
        .refresher
        .library
        .rebuild_rows_local(&kids_profile)
        .unwrap();
    let kids_after = device.page("/api/home?profile=home-kids");
    assert_eq!(kids_after["hero"]["from"], "pick");
    assert_ne!(
        kids_after["hero"]["id"].as_str().unwrap(),
        first_hero,
        "hero should rotate away from a title shown yesterday"
    );
}

#[test]
fn a_place_left_in_a_notice_is_no_place_in_the_film() {
    let couch = Couch::start();
    let now = couch::store::now_ms();
    let at = |ago_ms: i64| {
        jiff::Timestamp::from_millisecond(now - ago_ms)
            .unwrap()
            .to_string()
    };
    // Films of 100 minutes. In both somebody saw 47 seconds, once of a notice of two minutes, once of the film.
    let with_place = |number: u64, percentage: f64, seconds: i64, ago_ms: i64| {
        let mut film = common::movie_item(number);
        film["RunTimeTicks"] = json!(60_000_000_000_i64);
        film["UserData"] = json!({
            "PlayedPercentage": percentage,
            "PlaybackPositionTicks": seconds * 10_000_000,
            "LastPlayedDate": at(ago_ms),
        });
        film
    };
    let line = |film: &Value, is_played: bool, seconds: i64, length_ms: i64, ago_ms: i64| {
        json!({
            "played": is_played, "playCount": i32::from(is_played), "positionMs": seconds * 1000,
            "durationMs": length_ms, "lastPlayedAt": now - ago_ms, "item": film,
        })
    };
    let notice = with_place(21, 39.0, 47, 60_000);
    let real = with_place(22, 40.0, 2_400, 120_000);
    let finished = with_place(23, 39.0, 47, 180_000);
    couch.upstream.override_history.lock().unwrap().insert(
        "home-owner".to_owned(),
        vec![
            line(&notice, false, 47, 120_000, 60_000),
            line(&real, false, 2_400, 6_000_000, 120_000),
            line(&finished, true, 47, 120_000, 180_000),
        ],
    );
    couch
        .upstream
        .extra_resume
        .lock()
        .unwrap()
        .insert("home-owner".to_owned(), vec![notice, real, finished]);

    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");
    let ids = |list: &Value| {
        list.as_array()
            .unwrap()
            .iter()
            .filter_map(|entry| entry["id"].as_str().or(entry.as_str()))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };

    let home = device.page("/api/home?profile=home");
    let watching = ids(&row(&home, "continue_watching").unwrap()["titles"]);
    assert!(
        watching.contains(&"movie-22".to_owned())
            && !watching.contains(&"movie-21".to_owned())
            && !watching.contains(&"movie-23".to_owned()),
        "{watching:?}"
    );
    let history = ids(&device.page("/api/history?profile=home")["items"]);
    assert!(
        history.contains(&"movie-22".to_owned())
            && history.contains(&"movie-23".to_owned())
            && !history.contains(&"movie-21".to_owned()),
        "{history:?}"
    );

    // Play starts at the beginning, not in the middle of a film nobody saw.
    let page = device.page("/api/title/movie-21?profile=home");
    assert_eq!(page["play"]["at"], 0.0, "{}", page["play"]);
    assert!(page["title"]["place"].is_null(), "{}", page["title"]);
    let page = device.page("/api/title/movie-22?profile=home");
    assert_eq!(page["play"]["at"], 0.4, "{}", page["play"]);
    let page = device.page("/api/title/movie-23?profile=home");
    assert_eq!(page["is_watched"], true);
    assert_eq!(page["play"]["at"], 0.0, "{}", page["play"]);
}

#[test]
fn a_film_that_is_watched_again_says_where_they_are_on_its_card() {
    let couch = Couch::start();
    let now = couch::store::now_ms();
    // Seen to the end once, and 40 of 100 minutes on the way for the second time.
    let mut film = common::movie_item(24);
    film["RunTimeTicks"] = json!(60_000_000_000_i64);
    film["UserData"] = json!({
        "Played": true,
        "PlayCount": 1,
        "PlayedPercentage": 40.0,
        "PlaybackPositionTicks": 24_000_000_000_i64,
        "LastPlayedDate": jiff::Timestamp::from_millisecond(now - 120_000).unwrap().to_string(),
    });
    couch.upstream.override_history.lock().unwrap().insert(
        "home-owner".to_owned(),
        vec![json!({
            "played": true, "playCount": 1, "positionMs": 2_400_000, "durationMs": 6_000_000,
            "lastPlayedAt": now - 120_000, "item": film,
        })],
    );
    couch
        .upstream
        .extra_resume
        .lock()
        .unwrap()
        .insert("home-owner".to_owned(), vec![film]);

    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");
    let home = device.page("/api/home?profile=home");
    let watching = row(&home, "continue_watching").unwrap();
    assert!(
        watching["titles"]
            .as_array()
            .unwrap()
            .contains(&json!("movie-24")),
        "{watching}"
    );
    let card = &home["titles"]["movie-24"];
    assert_eq!(card["place"]["at"], 0.4, "{card}");
    assert_eq!(card["length"][0]["key"], "time_left", "{card}");

    // The same as on its own page, and still one they have seen.
    let page = device.page("/api/title/movie-24?profile=home");
    assert_eq!(page["title"]["place"], card["place"]);
    assert_eq!(page["is_watched"], true);
}

#[test]
fn a_notice_behind_a_stream_proxy_is_known_by_its_size_and_leaves_no_place() {
    let couch = Couch::start();
    let home = couch.connect("home");
    {
        let mut files = couch.upstream.media_files.lock().unwrap();
        files.insert(
            "/downloading".to_owned(),
            common::notice_video(common::DOWNLOADING_NOTICE_BYTES),
        );
        files.insert("/error".to_owned(), common::notice_video(21_982));
        files.insert("/film".to_owned(), vec![0x1a; 2 * 1024 * 1024]);
        files.insert(
            "/tiny-playlist".to_owned(),
            b"#EXTM3U\n#EXT-X-VERSION:3".to_vec(),
        );
        let source = |id: &str, file: &str, cached: bool, resolution: &str| {
            make_aio_source(
                id,
                &format!("http://media.example/media/{file}"),
                cached,
                resolution,
                &format!("Film.2024.{resolution}.mkv"),
            )
        };
        let mut custom = couch.upstream.custom_playback.lock().unwrap();
        custom.insert(
            827,
            json!([
                source("a8270000000000000000000000000001", "error", true, "2160p"),
                source("a8270000000000000000000000000002", "film", true, "1080p"),
            ]),
        );
        custom.insert(
            828,
            json!([source(
                "a8280000000000000000000000000001",
                "downloading",
                false,
                "1080p"
            )]),
        );
        custom.insert(
            829,
            json!([source(
                "a8290000000000000000000000000001",
                "tiny-playlist",
                true,
                "1080p"
            )]),
        );
    }

    // Another notice than "still downloading": the next file is taken without a word.
    let error_first = home.send("POST", "/api/play/movie-827?profile=home", Some("{}"));
    assert_eq!(error_first.status, 200);
    let ready = error_first.json();
    assert_eq!(ready["status"], "ready");
    assert_eq!(ready["stream"], "http://media.example/media/film");
    assert_eq!(ready["expected_ms"], 6_000_000);

    // Two minutes of notice are no place in a film of a hundred.
    let play_id = ready["id"].as_str().unwrap();
    let report = |event: &str, position_ms: u64, duration_ms: u64| {
        let body = json!({"event": event, "position_ms": position_ms, "duration_ms": duration_ms});
        home.send(
            "POST",
            &format!("/api/play/{play_id}/report?profile=home"),
            Some(&body.to_string()),
        )
        .status
    };
    couch.upstream.aio_reports.lock().unwrap().clear();
    for event in ["start", "progress", "stop"] {
        assert_eq!(report(event, 46_000, 120_000), 200);
    }
    assert_eq!(couch.upstream.aio_reports.lock().unwrap().len(), 0);
    assert_eq!(report("progress", 46_000, 6_000_000), 200);
    assert_eq!(couch.upstream.aio_reports.lock().unwrap().len(), 1);

    // Still being fetched, also when a proxy follows the redirect for us. Then the film is there.
    let waiting = home.send("POST", "/api/play/movie-828?profile=home", Some("{}"));
    assert_eq!(waiting.json()["status"], "fetching", "{}", waiting.text());
    let waiting_id = waiting.json()["id"].as_str().unwrap().to_owned();
    couch
        .upstream
        .media_files
        .lock()
        .unwrap()
        .insert("/downloading".to_owned(), vec![0x1a; 2 * 1024 * 1024]);
    let checked = home.send(
        "POST",
        &format!("/api/play/{waiting_id}/check?profile=home"),
        None,
    );
    assert_eq!(checked.json()["status"], "ready");

    // Small, but not a video file: a playlist is played as before.
    let playlist = home.send("POST", "/api/play/movie-829?profile=home", Some("{}"));
    assert_eq!(playlist.json()["status"], "ready");
}

fn make_aio_source_with_codecs(
    id_hex: &str,
    path: &str,
    cached: bool,
    resolution: &str,
    bitrate: u64,
    video_codec: Option<&str>,
    audio_codec: Option<&str>,
    filename: &str,
    folder_name: &str,
) -> Value {
    let height: u32 = match resolution {
        "2160p" => 2160,
        "1080p" => 1080,
        "720p" => 720,
        _ => 480,
    };
    json!({
        "Id": id_hex,
        "Type": "Default",
        "Container": "mkv",
        "Path": path,
        "Bitrate": bitrate,
        "RunTimeTicks": 60_000_000_000_i64,
        "MediaStreams": [
            { "Type": "Video", "Index": 0, "Codec": video_codec, "Height": height, "VideoRange": "SDR", "VideoRangeType": "SDR" },
            { "Type": "Audio", "Index": 1, "Codec": audio_codec, "Language": "eng", "Channels": 2, "IsDefault": true }
        ],
        "aiostreams": {
            "id": id_hex,
            "release": format!("rel-{id_hex}"),
            "addon": "Lantern",
            "cached": cached,
            "resolution": resolution,
            "quality": "BluRay",
            "mediaInfoQuality": "probe",
            "languages": ["English"],
            "filename": filename,
            "folderName": folder_name,
            "type": "debrid"
        }
    })
}

fn browser_can_play_json() -> Value {
    json!({
        "containers": ["mkv", "mp4"],
        "video": ["h264", "hevc", "av1"],
        "audio": ["aac", "mp3", "opus", "flac"],
        "inside_subtitles": [],
        "hdr": false,
        "height": 1080
    })
}

fn probed_paths(couch: &Couch) -> Vec<String> {
    couch
        .upstream
        .stream_probes
        .lock()
        .unwrap()
        .iter()
        .map(|(_, path)| path.clone())
        .collect()
}

#[test]
fn a_download_is_waited_for_and_no_other_one_begins() {
    let couch = Couch::start();
    couch
        .playback
        .set_test_probe_intervals(Duration::from_millis(400), Duration::from_millis(240));
    let home = couch.connect("home");

    let path_b = "/api/v1/debrid/playback/tok/f-b/Fallback.B.2024.2160p.mkv";
    let path_c = "/api/v1/debrid/playback/tok/f-c/Fallback.C.2024.1080p.mkv";
    {
        let mut replies = couch.upstream.stream_probe_replies.lock().unwrap();
        replies.insert(
            path_b.to_owned(),
            ProbeMock::Sequence(VecDeque::from([
                ProbeMock::Redirect("/static/downloading.mp4".to_owned()),
                ProbeMock::Redirect("https://cdn.files.example/fallback-b.mkv".to_owned()),
            ])),
        );
        replies.insert(
            path_c.to_owned(),
            ProbeMock::Redirect("/static/downloading.mp4".to_owned()),
        );
    }
    couch.upstream.custom_playback.lock().unwrap().insert(
        847,
        json!([
            make_aio_source(
                "a8470000000000000000000000000001",
                &format!("https://aio.example{path_b}"),
                false,
                "2160p",
                "Fallback.B.2024.2160p.mkv"
            ),
            make_aio_source(
                "a8470000000000000000000000000002",
                &format!("https://aio.example{path_c}"),
                false,
                "1080p",
                "Fallback.C.2024.1080p.mkv"
            ),
        ]),
    );

    let started = home.send("POST", "/api/play/movie-847?profile=home", Some("{}"));
    assert_eq!(started.status, 200, "{}", started.text());
    assert_eq!(started.json()["status"], "fetching");
    let play_id = started.json()["id"].as_str().unwrap().to_owned();

    // Before reprobe_every (240ms): nobody is asked again, and C is left alone.
    std::thread::sleep(Duration::from_millis(120));
    let mid = home.get(&format!("/api/play/{play_id}?profile=home"));
    assert_eq!(mid.json()["status"], "fetching");
    assert_eq!(
        probed_paths(&couch),
        vec![path_b.to_owned()],
        "must not switch to C"
    );

    // Past reprobe_every: re-probes B at AIOStreams and returns ready.
    std::thread::sleep(Duration::from_millis(150));
    let ready = home.get(&format!("/api/play/{play_id}?profile=home"));
    assert_eq!(ready.json()["status"], "ready");
    assert_eq!(
        ready.json()["stream"],
        format!("https://aio.example{path_b}")
    );
}

#[test]
fn not_sure_instant_beats_sure_fetch_and_falls_back_when_enrich_unplayable() {
    let couch = Couch::start();
    couch
        .playback
        .set_test_probe_intervals(Duration::from_millis(400), Duration::from_secs(60));
    let home = couch.connect("home");

    let sure_fetch_1 = "/api/v1/debrid/playback/tok/h1/SureFetch1.1080p.mkv";
    let unsure_inst_1 = "/api/v1/debrid/playback/tok/h2/UnsureInst1.1080p.mkv";
    let sure_fetch_2 = "/api/v1/debrid/playback/tok/h3/SureFetch2.1080p.mkv";
    let unsure_inst_2 = "/api/v1/debrid/playback/tok/h4/UnsureInst2.1080p.mkv";
    {
        let mut replies = couch.upstream.stream_probe_replies.lock().unwrap();
        replies.insert(
            sure_fetch_1.to_owned(),
            ProbeMock::Redirect("/static/downloading.mp4".to_owned()),
        );
        replies.insert(
            unsure_inst_1.to_owned(),
            ProbeMock::Redirect("https://cdn.files.example/unsure-ok.mkv".to_owned()),
        );
        replies.insert(
            sure_fetch_2.to_owned(),
            ProbeMock::Redirect("/static/downloading.mp4".to_owned()),
        );
        replies.insert(
            unsure_inst_2.to_owned(),
            ProbeMock::Redirect("https://cdn.files.example/unsure-ac3.mkv".to_owned()),
        );
    }

    // Part 1: "not sure, instant" beats "sure, must be fetched", and plays when enrich confirms aac.
    couch.upstream.custom_playback.lock().unwrap().insert(
        850,
        json!([
            make_aio_source_with_codecs(
                "a8500000000000000000000000000001",
                &format!("https://aio.example{sure_fetch_1}"),
                false,
                "1080p",
                20_000_000,
                Some("h264"),
                Some("aac"),
                "SureFetch1.1080p.mkv",
                "SureFetch1.1080p"
            ),
            make_aio_source_with_codecs(
                "a8500000000000000000000000000002",
                &format!("https://aio.example{unsure_inst_1}"),
                true,
                "1080p",
                12_000_000,
                None,
                None,
                "UnsureInst1.1080p.mkv",
                "UnsureInst1.1080p"
            ),
        ]),
    );
    couch.upstream.custom_enrich.lock().unwrap().insert(
        "a8500000000000000000000000000002".to_owned(),
        make_aio_source_with_codecs(
            "a8500000000000000000000000000002",
            &format!("https://aio.example{unsure_inst_1}"),
            true,
            "1080p",
            12_000_000,
            Some("h264"),
            Some("aac"),
            "UnsureInst1.1080p.mkv",
            "UnsureInst1.1080p",
        ),
    );
    let body_req = json!({ "can_play": browser_can_play_json() }).to_string();
    // Before enrichment, rank_sources (Quality menu) must also place "not sure, instant" before "sure, fetch".
    let early_req = json!({ "early": true, "can_play": browser_can_play_json() }).to_string();
    let early = home.send("POST", "/api/play/movie-850?profile=home", Some(&early_req));
    assert!(matches!(early.status, 200 | 202));
    let early_id = early.json()["id"].as_str().unwrap().to_owned();
    let mut early_body = early.json();
    for _ in 0..40 {
        if early_body["status"] == "ready" {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        early_body = home
            .get(&format!("/api/play/{early_id}?profile=home"))
            .json();
    }
    assert_eq!(early_body["status"], "ready");
    let ranked_files = early_body["groups"][0]["files"].as_array().unwrap();
    assert_eq!(
        ranked_files[0]["is_instant"], true,
        "rank_sources must place not-sure instant before sure fetch: {ranked_files:?}"
    );
    assert_eq!(
        early_body["stream"],
        format!("https://aio.example{unsure_inst_1}")
    );

    let play1 = home.send("POST", "/api/play/movie-850?profile=home", Some(&body_req));
    assert_eq!(play1.status, 200, "{}", play1.text());
    assert_eq!(play1.json()["status"], "ready");
    assert_eq!(
        play1.json()["stream"],
        format!("https://aio.example{unsure_inst_1}")
    );
    assert_eq!(probed_paths(&couch), vec![unsure_inst_1.to_owned()]);

    // Part 2: When enrich reveals "not sure, instant" is ac3 (unplayable on browser),
    // Couch probes the next version (sure_fetch_2) in the same loop instead of handing it out unprobed!
    couch.upstream.stream_probes.lock().unwrap().clear();
    couch.upstream.custom_playback.lock().unwrap().insert(
        851,
        json!([
            make_aio_source_with_codecs(
                "a8510000000000000000000000000001",
                &format!("https://aio.example{sure_fetch_2}"),
                false,
                "1080p",
                20_000_000,
                Some("h264"),
                Some("aac"),
                "SureFetch2.1080p.mkv",
                "SureFetch2.1080p"
            ),
            make_aio_source_with_codecs(
                "a8510000000000000000000000000002",
                &format!("https://aio.example{unsure_inst_2}"),
                true,
                "1080p",
                12_000_000,
                None,
                None,
                "UnsureInst2.1080p.mkv",
                "UnsureInst2.1080p"
            ),
        ]),
    );
    couch.upstream.custom_enrich.lock().unwrap().insert(
        "a8510000000000000000000000000002".to_owned(),
        make_aio_source_with_codecs(
            "a8510000000000000000000000000002",
            &format!("https://aio.example{unsure_inst_2}"),
            true,
            "1080p",
            12_000_000,
            Some("h264"),
            Some("ac3"),
            "UnsureInst2.1080p.mkv",
            "UnsureInst2.1080p",
        ),
    );
    let play2 = home.send("POST", "/api/play/movie-851?profile=home", Some(&body_req));
    assert_eq!(play2.status, 200, "{}", play2.text());
    assert_eq!(
        play2.json()["status"],
        "fetching",
        "must probe sure_fetch_2 and enter fetching, never hand it out unprobed as ready: {}",
        play2.text()
    );
    assert_eq!(
        probed_paths(&couch),
        vec![unsure_inst_2.to_owned(), sure_fetch_2.to_owned()]
    );
}

#[test]
fn manual_choose_and_early_search_respect_rules() {
    let couch = Couch::start();
    couch
        .playback
        .set_test_probe_intervals(Duration::from_millis(400), Duration::from_secs(60));
    let home = couch.connect("home");

    let path_inst = "/api/v1/debrid/playback/tok/m1/Manual.Instant.2024.1080p.mkv";
    let path_chosen = "/api/v1/debrid/playback/tok/m2/Manual.Chosen.2024.1080p.mkv";
    let path_fallback = "/api/v1/debrid/playback/tok/m3/Manual.Fallback.2024.720p.mkv";
    {
        let mut replies = couch.upstream.stream_probe_replies.lock().unwrap();
        replies.insert(
            path_inst.to_owned(),
            ProbeMock::Redirect("https://cdn.files.example/manual-inst.mkv".to_owned()),
        );
        replies.insert(
            path_chosen.to_owned(),
            ProbeMock::Redirect("/static/downloading.mp4".to_owned()),
        );
        replies.insert(
            path_fallback.to_owned(),
            ProbeMock::Redirect("/static/downloading.mp4".to_owned()),
        );
    }
    couch.upstream.custom_playback.lock().unwrap().insert(
        853,
        json!([
            make_aio_source(
                "a8530000000000000000000000000001",
                &format!("https://aio.example{path_inst}"),
                true,
                "1080p",
                "Manual.Instant.2024.1080p.mkv"
            ),
            make_aio_source(
                "a8530000000000000000000000000002",
                &format!("https://aio.example{path_chosen}"),
                false,
                "1080p",
                "Manual.Chosen.2024.1080p.mkv"
            ),
            make_aio_source(
                "a8530000000000000000000000000003",
                &format!("https://aio.example{path_fallback}"),
                false,
                "720p",
                "Manual.Fallback.2024.720p.mkv"
            ),
        ]),
    );

    // 1. early: true must never probe streams.
    let early = home.send(
        "POST",
        "/api/play/movie-853?profile=home",
        Some(r#"{"early":true}"#),
    );
    assert!(matches!(early.status, 200 | 202));
    std::thread::sleep(Duration::from_millis(80));
    assert!(probed_paths(&couch).is_empty());

    // 2. Real Play picks instant file; viewer rejects it ("Try another one"), then picks path_chosen by hand.
    let started = home.send("POST", "/api/play/movie-853?profile=home", Some("{}"));
    assert_eq!(started.json()["status"], "ready");
    let play_id = started.json()["id"].as_str().unwrap().to_owned();
    let files_1080 = started.json()["groups"][0]["files"]
        .as_array()
        .unwrap()
        .clone();
    let chosen_file_id = files_1080
        .iter()
        .find(|file| file["is_instant"] == false)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let inst_file_id = files_1080
        .iter()
        .find(|file| file["is_instant"] == true)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Reject instant so fallback is path_fallback; choose path_chosen by hand -> tried first!
    let rejected = home.send(
        "POST",
        &format!("/api/play/{play_id}/reject?profile=home"),
        Some(&json!({ "file": inst_file_id }).to_string()),
    );
    assert_eq!(rejected.status, 200, "{}", rejected.text());
    couch.upstream.stream_probes.lock().unwrap().clear();
    let chosen = home.send(
        "POST",
        &format!("/api/play/{play_id}/choose?profile=home"),
        Some(&json!({ "file": chosen_file_id }).to_string()),
    );
    assert_eq!(chosen.status, 200, "{}", chosen.text());
    assert_eq!(chosen.json()["status"], "fetching");
    assert_eq!(probed_paths(&couch), vec![path_chosen.to_owned()]);

    // Polling waits for what somebody chose by hand, and starts no other download.
    std::thread::sleep(Duration::from_millis(140));
    let waited = home.get(&format!("/api/play/{play_id}?profile=home"));
    assert_eq!(waited.status, 200, "{}", waited.text());
    assert_eq!(waited.json()["status"], "fetching");
    assert_eq!(probed_paths(&couch), vec![path_chosen.to_owned()]);
}

#[test]
fn connect_counts_address_before_slow_code_check() {
    let couch = Couch::start();
    // Create a household code so PBKDF2 runs real work (~0.1s per check).
    let _code = couch.refresher.library.keep.new_code("home").unwrap();
    let addr = couch.address;
    // Fire 10 simultaneous wrong-code requests from the same IP: address counting happens
    // synchronously BEFORE PBKDF2, so at most 5 reach 403 wrong_code and the rest get 429!
    let statuses: Vec<u16> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..10)
            .map(|_| {
                scope.spawn(move || {
                    let agent: ureq::Agent = ureq::Agent::config_builder()
                        .http_status_as_error(false)
                        .timeout_global(Some(Duration::from_secs(30)))
                        .build()
                        .into();
                    let req = ureq::http::Request::builder()
                        .method("POST")
                        .uri(format!("http://{addr}/api/connect"))
                        .header("content-type", "application/json")
                        .header("x-real-ip", "198.51.100.77")
                        .body(r#"{"code":"23456789","name":"Flood"}"#.to_owned())
                        .unwrap();
                    agent.run(req).unwrap().status().as_u16()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });
    let wrong_count = statuses.iter().filter(|&&code| code == 403).count();
    let limited_count = statuses.iter().filter(|&&code| code == 429).count();
    assert_eq!(wrong_count, 5, "statuses={statuses:?}");
    assert_eq!(limited_count, 5, "statuses={statuses:?}");
}

#[test]
fn saved_four_sections_new_episodes_is_new_and_finished_disappears() {
    let couch = Couch::start();
    let now = couch::store::now_ms();
    let today = recommender::Date::from_unix_ms(now);
    let old_air = today.subtract_days(90).to_iso();
    let new_air = today.subtract_days(1).to_iso();

    // Series 1020: S1 E1..4 aired 90d ago, S2 E1 aired yesterday!
    let s1_eps: Vec<Value> = (1..=4)
        .map(|num| {
            json!({
                "episode_number": num,
                "name": format!("S1E{num}"),
                "overview": "Text.",
                "runtime": 45,
                "air_date": old_air,
                "still_path": format!("/still10200{num}.jpg")
            })
        })
        .collect();
    let s2_eps = vec![json!({
        "episode_number": 1,
        "name": "Fresh Return",
        "overview": "New season!",
        "runtime": 50,
        "air_date": new_air,
        "still_path": "/still102021.jpg"
    })];
    couch.upstream.custom_tmdb_tv.lock().unwrap().insert(
        1020,
        json!({
            "name": "Returning Show 1020",
            "original_name": "Returning Show 1020",
            "original_language": "en",
            "overview": "In English.",
            "first_air_date": old_air,
            "genres": [{ "id": 18 }],
            "poster_path": "/poster001020.jpg",
            "images": { "backdrops": [{ "file_path": "/clean001020.jpg", "iso_639_1": null, "width": 1920, "height": 1080 }], "logos": [], "posters": [{ "file_path": "/poster001020.jpg", "iso_639_1": "en", "width": 500, "height": 750 }] },
            "popularity": 55.0,
            "vote_average": 8.1,
            "vote_count": 1500,
            "status": "Returning Series",
            "watch/providers": { "results": { "NL": { "flatrate": [{ "provider_id": 8 }] } } },
            "seasons": [
                { "season_number": 1, "episode_count": 4, "air_date": old_air },
                { "season_number": 2, "episode_count": 1, "air_date": new_air }
            ],
            "season/1": { "episodes": s1_eps },
            "season/2": { "episodes": s2_eps }
        }),
    );

    // User finished S1 of series-1020 80 days ago (so S2E1 airing yesterday brings it back with is_new: true!).
    let mut extra_hist: Vec<Value> = (1..=4)
        .map(|ep_num| {
            json!({
                "played": true,
                "playCount": 1,
                "positionMs": 0,
                "durationMs": 2_700_000,
                "lastPlayedAt": now - 80 * 86_400_000,
                "item": common::episode_season_item(1020, 1, ep_num),
            })
        })
        .collect();
    // Also add an UNSAVED movie-18 started halfway 45 days ago -> leaves CW (>30d idle), enters Started!
    let mut idle_movie = common::movie_item(18);
    idle_movie["UserData"] = json!({
        "PlayedPercentage": 50.0,
        "PlaybackPositionTicks": 30_000_000_000_i64,
        "LastPlayedDate": jiff::Timestamp::from_millisecond(now - 45 * 86_400_000).unwrap().to_string(),
    });
    extra_hist.push(json!({
        "played": false,
        "playCount": 0,
        "positionMs": 3_000_000,
        "durationMs": 6_000_000,
        "lastPlayedAt": now - 45 * 86_400_000,
        "item": idle_movie.clone(),
    }));
    couch
        .upstream
        .extra_history
        .lock()
        .unwrap()
        .insert("home-owner".to_owned(), extra_hist);
    couch
        .upstream
        .extra_resume
        .lock()
        .unwrap()
        .insert("home-owner".to_owned(), vec![idle_movie]);

    // Saved at AIOStreams: finished movie-1, started movie-4, unwatched movie-5, unwatched series-1015, soon movie-702.
    couch.upstream.favorites.lock().unwrap().insert(
        "home-owner".to_owned(),
        vec![
            format!("a11201{:012x}ffffffff000000", 1_u64),
            format!("a11201{:012x}ffffffff000000", 4_u64),
            format!("a11201{:012x}ffffffff000000", 5_u64),
            format!("a12202{:012x}ffffffff000000", 1015_u64),
            format!("a11201{:012x}ffffffff000000", 702_u64),
        ],
    );

    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    let home = device.page("/api/home?profile=home");
    let cw_ids = words(&row(&home, "continue_watching").unwrap()["titles"]);
    assert!(cw_ids.contains(&"series-1020".to_owned()), "{cw_ids:?}");
    assert!(!cw_ids.contains(&"movie-18".to_owned()), "{cw_ids:?}");
    let returning = &home["titles"]["series-1020"]["place"];
    assert_eq!(returning["season"], 2);
    assert_eq!(returning["episode"], 1);
    assert_eq!(returning["is_new"], true);

    let saved = device.page("/api/saved?profile=home");
    assert_eq!(
        keys(&saved),
        ["list_started", "list_movies", "list_series", "list_soon"]
    );
    let started_ids = words(&row(&saved, "list_started").unwrap()["titles"]);
    assert_eq!(started_ids, ["movie-4", "movie-18"]);
    let movie_ids = words(&row(&saved, "list_movies").unwrap()["titles"]);
    assert_eq!(movie_ids, ["movie-5"]);
    assert!(
        !movie_ids.contains(&"movie-1".to_owned()),
        "finished movie-1 must disappear from watchlist"
    );
    assert!(
        couch
            .upstream
            .favorites
            .lock()
            .unwrap()
            .get("home-owner")
            .unwrap()
            .contains(&format!("a11201{:012x}ffffffff000000", 1_u64)),
        "finished movie-1 must remain saved at AIOStreams"
    );
    assert_eq!(
        words(&row(&saved, "list_series").unwrap()["titles"]),
        ["series-1015"]
    );
    assert_eq!(
        words(&row(&saved, "list_soon").unwrap()["titles"]),
        ["movie-702"]
    );
}

#[test]
fn watched_by_hand_all_variants_minimal_aio_calls_undo_recovery_and_rate_limit() {
    let couch = Couch::start();
    // Multi-season series-1030: S0 (2 specials), S1 (4 aired), S2 (4 aired), S3 (2 aired, 2 future).
    let make_eps = |count: u32, air: &str| -> Vec<Value> {
        (1..=count)
            .map(|num| {
                json!({
                    "episode_number": num,
                    "name": format!("Ep {num}"),
                    "overview": "Text.",
                    "runtime": 50,
                    "air_date": air,
                    "still_path": format!("/still10300{num}.jpg")
                })
            })
            .collect()
    };
    let s3_eps = vec![
        json!({ "episode_number": 1, "name": "S3E1", "overview": "Text.", "runtime": 50, "air_date": "2026-01-01" }),
        json!({ "episode_number": 2, "name": "S3E2", "overview": "Text.", "runtime": 50, "air_date": "2026-01-08" }),
        json!({ "episode_number": 3, "name": "S3E3", "overview": "Text.", "runtime": 50, "air_date": "2027-05-01" }),
        json!({ "episode_number": 4, "name": "S3E4", "overview": "Text.", "runtime": 50, "air_date": "2027-05-08" }),
    ];
    couch.upstream.custom_tmdb_tv.lock().unwrap().insert(
        1030,
        json!({
            "name": "Saga 1030",
            "original_name": "Saga 1030",
            "original_language": "en",
            "overview": "In English.",
            "first_air_date": "2025-02-01",
            "genres": [{ "id": 18 }],
            "poster_path": "/poster001030.jpg",
            "images": { "backdrops": [], "logos": [], "posters": [{ "file_path": "/poster001030.jpg", "iso_639_1": "en", "width": 500, "height": 750 }] },
            "popularity": 40.0,
            "vote_average": 8.0,
            "vote_count": 900,
            "status": "Returning Series",
            "watch/providers": { "results": { "NL": { "flatrate": [{ "provider_id": 8 }] } } },
            "seasons": [
                { "season_number": 0, "episode_count": 2, "air_date": "2025-01-01" },
                { "season_number": 1, "episode_count": 4, "air_date": "2025-02-01" },
                { "season_number": 2, "episode_count": 4, "air_date": "2025-06-01" },
                { "season_number": 3, "episode_count": 4, "air_date": "2026-01-01" }
            ],
            "season/0": { "episodes": make_eps(2, "2025-01-01") },
            "season/1": { "episodes": make_eps(4, "2025-02-01") },
            "season/2": { "episodes": make_eps(4, "2025-06-01") },
            "season/3": { "episodes": s3_eps }
        }),
    );

    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    // 1. Movie mark watched, unmark with `at: 0.434`, re-mark and undo via `before`.
    couch.upstream.watched_calls.lock().unwrap().clear();
    let mark_m12 = device.send(
        "PUT",
        "/api/watched/movie-12?profile=home",
        Some(r#"{"watched":true}"#),
    );
    assert_eq!(mark_m12.status, 200, "{}", mark_m12.text());
    assert_eq!(
        mark_m12.json(),
        json!({ "id": "movie-12", "is_watched": true, "before": { "watched": false } })
    );
    assert_eq!(couch.upstream.watched_calls().len(), 1);
    assert_eq!(
        device.page("/api/title/movie-12?profile=home")["is_watched"],
        true
    );
    assert!(
        device.page("/api/history?profile=home")["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == "movie-12" && item["is_watched"] == true)
    );

    let restore_at = device.send(
        "PUT",
        "/api/watched/movie-12?profile=home",
        Some(r#"{"watched":false,"at":0.434}"#),
    );
    assert_eq!(restore_at.status, 200, "{}", restore_at.text());
    assert_eq!(restore_at.json()["is_watched"], false);
    let title_m12 = device.page("/api/title/movie-12?profile=home");
    assert!((title_m12["play"]["at"].as_f64().unwrap() - 0.434).abs() < 0.01);

    let mark_again = device.send(
        "PUT",
        "/api/watched/movie-12?profile=home",
        Some(r#"{"watched":true}"#),
    );
    assert_eq!(mark_again.status, 200);
    let before_body = mark_again.json()["before"].clone();
    assert_eq!(before_body["watched"], false);
    assert!((before_body["at"].as_f64().unwrap() - 0.434).abs() < 0.01);
    let undone = device.send(
        "PUT",
        "/api/watched/movie-12?profile=home",
        Some(&before_body.to_string()),
    );
    assert_eq!(undone.status, 200);
    assert!(
        (device.page("/api/title/movie-12?profile=home")["play"]["at"]
            .as_f64()
            .unwrap()
            - 0.434)
            .abs()
            < 0.01
    );

    // 2. Whole series `watched: true` -> single PlayedUpTo call on last aired episode (S3E2), excludes specials.
    couch.upstream.watched_calls.lock().unwrap().clear();
    let mark_series = device.send(
        "PUT",
        "/api/watched/series-1030?profile=home",
        Some(r#"{"watched":true}"#),
    );
    assert_eq!(mark_series.status, 200, "{}", mark_series.text());
    assert_eq!(mark_series.json()["is_watched"], true);
    let calls = couch.upstream.watched_calls();
    assert_eq!(calls.len(), 1, "expected 1 PlayedUpTo call, got {calls:?}");
    let expected_s3e2 = couch::title::TitleId::tmdb(couch::title::Kind::Series, 1030)
        .packed_episode_id(3, 2)
        .unwrap();
    assert_eq!(calls[0].1, "POST");
    assert_eq!(
        calls[0].2,
        format!("/AIOStreams/PlayedUpTo/{expected_s3e2}")
    );

    // Mark special S0E1 so we verify `up_to` leaves specials untouched.
    assert_eq!(
        device
            .send(
                "PUT",
                "/api/watched/series-1030?profile=home",
                Some(r#"{"watched":true,"season":0,"episode":1}"#),
            )
            .status,
        200
    );

    // 3. `up_to` S2E2: uses 1 season DELETE for S3 + single DELETEs for S2E3 & S2E4, keeping S0E1 intact.
    couch.upstream.watched_calls.lock().unwrap().clear();
    let up_to = device.send(
        "PUT",
        "/api/watched/series-1030?profile=home",
        Some(r#"{"up_to":{"season":2,"episode":2}}"#),
    );
    assert_eq!(up_to.status, 200, "{}", up_to.text());
    assert_eq!(up_to.json()["is_watched"], false);
    let up_to_calls = couch.upstream.watched_calls();
    let expected_s3_season = couch::title::TitleId::tmdb(couch::title::Kind::Series, 1030)
        .packed_season_id(3)
        .unwrap();
    assert!(
        up_to_calls.len() <= 4,
        "expected minimal calls for up_to, got {up_to_calls:?}"
    );
    assert!(
        up_to_calls
            .iter()
            .any(|(_, method, path)| method == "DELETE" && path.ends_with(&expected_s3_season)),
        "expected season-level DELETE for season 3: {up_to_calls:?}"
    );
    // Special S0E1 must remain watched locally!
    let watch_now = couch.refresher.library.watch("home").unwrap().unwrap().body;
    assert!(watch_now.seen.iter().any(|entry| {
        entry.title.as_str() == "series-1030"
            && entry.season == Some(0)
            && entry.episode == Some(1)
            && entry.is_finished
    }));

    // Undo `up_to` using `before` -> back to `is_watched: true`.
    let before_up_to = up_to.json()["before"].clone();
    let undo_up_to = device.send(
        "PUT",
        "/api/watched/series-1030?profile=home",
        Some(&before_up_to.to_string()),
    );
    assert_eq!(undo_up_to.status, 200, "{}", undo_up_to.text());
    assert_eq!(undo_up_to.json()["is_watched"], true);

    // 4. Exact `episodes` list + empty `[]` + whole series `watched: false` (1 DELETE, clears specials too).
    let exact = device.send(
        "PUT",
        "/api/watched/series-1030?profile=home",
        Some(r#"{"episodes":[[1,1],[1,3],[2,1]]}"#),
    );
    assert_eq!(exact.status, 200, "{}", exact.text());
    assert_eq!(exact.json()["is_watched"], false);
    let s1_page = device.page("/api/title/series-1030?profile=home&season=1");
    let watched_flags: Vec<bool> = s1_page["episodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["is_watched"].as_bool().unwrap())
        .collect();
    assert_eq!(watched_flags, [true, false, true, false]);

    couch.upstream.watched_calls.lock().unwrap().clear();
    let unmark_all = device.send(
        "PUT",
        "/api/watched/series-1030?profile=home",
        Some(r#"{"watched":false}"#),
    );
    assert_eq!(unmark_all.status, 200, "{}", unmark_all.text());
    assert_eq!(unmark_all.json()["is_watched"], false);
    let unmark_calls = couch.upstream.watched_calls();
    assert_eq!(unmark_calls.len(), 1, "{unmark_calls:?}");
    assert_eq!(unmark_calls[0].1, "DELETE");
    let watch_cleared = couch.refresher.library.watch("home").unwrap().unwrap().body;
    assert!(
        !watch_cleared
            .seen
            .iter()
            .any(|entry| entry.title.as_str() == "series-1030" && entry.is_finished),
        "watched: false must clear specials too"
    );

    // 5. Halfway failure re-reads profile state from AIOStreams and answers 503 not_ready.
    assert_eq!(
        device
            .send(
                "PUT",
                "/api/watched/series-1030?profile=home",
                Some(r#"{"watched":true}"#),
            )
            .status,
        200
    );
    couch.upstream.watched_calls.lock().unwrap().clear();
    *couch.upstream.fail_watched_call_at.lock().unwrap() = Some(1);
    let partial = device.send(
        "PUT",
        "/api/watched/series-1030?profile=home",
        Some(r#"{"up_to":{"season":1,"episode":2}}"#),
    );
    assert_eq!(partial.status, 503, "{}", partial.text());
    assert_eq!(partial.json(), json!({ "error": "not_ready" }));
    *couch.upstream.fail_watched_call_at.lock().unwrap() = None;
    // Local copy was re-read from AIOStreams after the halfway failure.
    assert!(
        couch
            .upstream
            .aio_asked()
            .iter()
            .rev()
            .take(10)
            .any(|call| call.contains("/AIOStreams/History")),
        "halfway failure must re-read watch state from AIOStreams"
    );

    // 6. Validation errors -> 400.
    for bad in [
        "{}",
        r#"{"watched":true,"at":0.5}"#,
        r#"{"watched":false,"at":0.0}"#,
        r#"{"watched":false,"at":0.95}"#,
        r#"{"watched":true,"up_to":{"season":1,"episode":1}}"#,
        r#"{"episodes":[[1,1]],"watched":false}"#,
    ] {
        assert_eq!(
            device
                .send("PUT", "/api/watched/movie-12?profile=home", Some(bad))
                .status,
            400,
            "expected 400 for {bad}"
        );
    }

    // 7. 60 watched changes at once per device, then 60 a minute.
    let rate_dev = couch.connect("home");
    refused_after(
        &rate_dev,
        ("PUT", "/api/watched/movie-12?profile=home"),
        r#"{"watched":true}"#,
        60,
    );
}

#[test]
fn history_pagination_filtering_and_recommender_config_override() {
    let couch = Couch::start();
    let now = couch::store::now_ms();
    // 65 finished movies + 1 series (4 eps) + 1 barely-started movie (2%) + default halfway movie-4.
    let mut rows: Vec<Value> = (100_u64..165)
        .map(|num| {
            json!({
                "played": true,
                "playCount": 1,
                "positionMs": 0,
                "durationMs": 6_000_000,
                "lastPlayedAt": now - i64::try_from(num).unwrap() * 60_000,
                "item": common::movie_item(num),
            })
        })
        .collect();
    for ep_num in 1..=4 {
        rows.push(json!({
            "played": true,
            "playCount": 1,
            "positionMs": 0,
            "durationMs": 3_000_000,
            "lastPlayedAt": now - 10_000 + i64::from(ep_num) * 1_000,
            "item": common::episode_season_item(1000, 1, ep_num),
        }));
    }
    let mut barely = common::movie_item(99);
    barely["RunTimeTicks"] = json!(90_000_000_000_i64);
    barely["UserData"] = json!({
        "PlayedPercentage": 2.0,
        "PlaybackPositionTicks": 1_800_000_000_i64,
        "LastPlayedDate": jiff::Timestamp::from_millisecond(now - 1_000).unwrap().to_string(),
    });
    rows.push(json!({
        "played": false,
        "playCount": 0,
        "positionMs": 180_000,
        "durationMs": 9_000_000,
        "lastPlayedAt": now - 1_000,
        "item": barely.clone(),
    }));
    couch
        .upstream
        .override_history
        .lock()
        .unwrap()
        .insert("home-owner".to_owned(), rows);
    couch
        .upstream
        .extra_resume
        .lock()
        .unwrap()
        .insert("home-owner".to_owned(), vec![barely]);

    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    let page1 = device.page("/api/history?profile=home");
    let items1 = page1["items"].as_array().unwrap();
    assert_eq!(items1.len(), 60);
    assert_eq!(page1["titles"].as_object().unwrap().len(), 60);
    let next_cursor = page1["next"].as_str().unwrap().to_owned();
    assert_eq!(items1[0]["id"], "series-1000");
    assert_eq!(items1[0]["is_watched"], false);
    assert_eq!(items1[0]["episodes"], 4);
    assert_eq!(items1[0]["last"], json!({ "season": 1, "episode": 4 }));

    let page2 = device.page(&format!("/api/history?profile=home&from={next_cursor}"));
    let items2 = page2["items"].as_array().unwrap();
    assert_eq!(items2.len(), 7);
    assert!(page2["next"].is_null());
    let all_ids: Vec<&str> = items1
        .iter()
        .chain(items2.iter())
        .map(|entry| entry["id"].as_str().unwrap())
        .collect();
    assert!(
        !all_ids.contains(&"movie-99"),
        "barely-started 2% movie must not appear in history"
    );
    let movie4 = items2
        .iter()
        .find(|entry| entry["id"] == "movie-4")
        .unwrap();
    assert_eq!(movie4["is_watched"], false);
    assert!((movie4["at"].as_f64().unwrap() - 0.4).abs() < 0.01);

    // Invalid cursor -> 400.
    assert_eq!(
        device
            .get("/api/history?profile=home&from=not-valid")
            .status,
        400
    );

    // Recommender config overlay validation & live override via Couch::start_with_recommender.
    let overlaid = recommender::RecommenderConfig::from_toml_overlay(
        "[availability]\ncinema_only = 0.5\n[seeds]\nsaved_seed_weight = 0.25\n",
    )
    .unwrap();
    assert_eq!(
        overlaid.availability.cinema_only,
        recommender::CinemaOnly::Multiplier(0.5)
    );
    assert!((overlaid.seeds.saved_seed_weight - 0.25).abs() < 1e-9);
    // Missing keys keep their default.
    assert_eq!(overlaid.rows.for_you_size, 20);

    let err_unknown =
        recommender::RecommenderConfig::from_toml_overlay("[rows]\nnot_a_real_key = 5\n")
            .unwrap_err();
    assert!(err_unknown.contains("not_a_real_key"), "{err_unknown}");

    let err_impossible =
        recommender::RecommenderConfig::from_toml_overlay("[rows]\nmax_seed_share = 1.5\n")
            .unwrap_err();
    assert!(
        err_impossible.contains("max_seed_share"),
        "{err_impossible}"
    );

    let custom_couch = Couch::start_with_recommender(overlaid);
    let custom_dev = custom_couch.connect("home");
    custom_dev.page("/api/home?profile=home");
    custom_couch.wait_for_all_rows("home");
    let custom_why = custom_dev.page("/api/why?profile=home");
    assert_eq!(custom_why["config"]["availability"]["cinema_only"], 0.5);
    assert_eq!(custom_why["config"]["seeds"]["saved_seed_weight"], 0.25);
}

fn test_mp4_box(fourcc: [u8; 4], body: &[u8]) -> Vec<u8> {
    let total = u32::try_from(8 + body.len()).expect("box fits u32");
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(&fourcc);
    out.extend_from_slice(body);
    out
}

fn build_over_cap_test_mp4() -> Vec<u8> {
    let ftyp = test_mp4_box(*b"ftyp", b"isom\0\0\x02\0isommp41");
    let mut mvhd = vec![0_u8; 100];
    mvhd[12..16].copy_from_slice(&1000_u32.to_be_bytes());
    mvhd[16..20].copy_from_slice(&3_600_000_u32.to_be_bytes());
    let mut moov_body = test_mp4_box(*b"mvhd", &mvhd);
    for tid in 1_u32..=4 {
        let mut tkhd = vec![0_u8; 84];
        tkhd[12..16].copy_from_slice(&tid.to_be_bytes());
        let mut mdhd = vec![0_u8; 24];
        mdhd[12..16].copy_from_slice(&1000_u32.to_be_bytes());
        mdhd[16..20].copy_from_slice(&3_600_000_u32.to_be_bytes());
        let mut hdlr = vec![0_u8; 25];
        hdlr[8..12].copy_from_slice(b"sbtl");
        let tx3g = test_mp4_box(*b"tx3g", &[0_u8; 32]);
        let mut stsd_body = Vec::with_capacity(8 + tx3g.len());
        stsd_body.extend_from_slice(&0_u32.to_be_bytes());
        stsd_body.extend_from_slice(&1_u32.to_be_bytes());
        stsd_body.extend_from_slice(&tx3g);
        let mut stts_body = Vec::with_capacity(16);
        stts_body.extend_from_slice(&0_u32.to_be_bytes());
        stts_body.extend_from_slice(&1_u32.to_be_bytes());
        stts_body.extend_from_slice(&50_000_u32.to_be_bytes());
        stts_body.extend_from_slice(&1000_u32.to_be_bytes());
        let mut stsz_body = Vec::with_capacity(12);
        stsz_body.extend_from_slice(&0_u32.to_be_bytes());
        stsz_body.extend_from_slice(&16_u32.to_be_bytes());
        stsz_body.extend_from_slice(&50_000_u32.to_be_bytes());
        let mut stbl_body = Vec::new();
        stbl_body.extend_from_slice(&test_mp4_box(*b"stsd", &stsd_body));
        stbl_body.extend_from_slice(&test_mp4_box(*b"stts", &stts_body));
        stbl_body.extend_from_slice(&test_mp4_box(*b"stsz", &stsz_body));
        let minf = test_mp4_box(*b"minf", &test_mp4_box(*b"stbl", &stbl_body));
        let mut mdia_body = Vec::new();
        mdia_body.extend_from_slice(&test_mp4_box(*b"mdhd", &mdhd));
        mdia_body.extend_from_slice(&test_mp4_box(*b"hdlr", &hdlr));
        mdia_body.extend_from_slice(&minf);
        let mut trak_body = Vec::new();
        trak_body.extend_from_slice(&test_mp4_box(*b"tkhd", &tkhd));
        trak_body.extend_from_slice(&test_mp4_box(*b"mdia", &mdia_body));
        moov_body.extend_from_slice(&test_mp4_box(*b"trak", &trak_body));
    }
    let moov = test_mp4_box(*b"moov", &moov_body);
    let mdat = test_mp4_box(*b"mdat", &vec![0_u8; 1100 * 1024]);
    let mut file = Vec::with_capacity(ftyp.len() + mdat.len() + moov.len());
    file.extend_from_slice(&ftyp);
    file.extend_from_slice(&mdat);
    file.extend_from_slice(&moov);
    file
}

#[test]
fn over_cap_mp4_returns_untouched_subtitle_200() {
    let couch = Couch::start();
    let home = couch.connect("home");
    let saved = home.send(
        "PUT",
        "/api/settings?profile=home",
        Some(
            &json!({
                "language": "en",
                "trailers": true,
                "ask_after": 3,
                "audio": ["original", "en"],
                "subtitles": ["nl", "en"],
                "subtitles_on": true,
                "subtitle_size": "medium"
            })
            .to_string(),
        ),
    );
    assert_eq!(saved.status, 200);
    let truth = synth_dialogue(8101, 1200.0);
    let shifted_vtt = cues_to_dutch_vtt(&truth, 14.0);
    {
        couch
            .upstream
            .media_files
            .lock()
            .unwrap()
            .insert("/bomb.mp4".to_owned(), build_over_cap_test_mp4());
        couch
            .upstream
            .custom_subtitles
            .lock()
            .unwrap()
            .insert("2301".to_owned(), shifted_vtt.clone());
        couch.upstream.custom_playback.lock().unwrap().insert(
            810,
            json!([make_timing_source(
                "b8100000000000000000000000000001",
                "rel-810-bomb",
                "mp4",
                "http://media.example/media/bomb.mp4",
                &[(2301, "nld", false, "addon nl")],
            )]),
        );
    }
    let play = home.send("POST", "/api/play/movie-810?profile=home", Some("{}"));
    assert_eq!(play.status, 200, "{}", play.text());
    let body = play.json();
    assert_eq!(body["status"], "ready", "{}", play.text());
    let dutch = body["subtitles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["language"] == "nl")
        .unwrap();
    let sub_url = dutch["tracks"][0]["url"].as_str().unwrap().to_owned();
    let got = home.get(&sub_url);
    assert_eq!(
        got.status, 200,
        "over-cap MP4 must not return an error page"
    );
    assert_eq!(got.text(), shifted_vtt);
}

#[test]
fn cached_play_reuses_probe_charges_budget_protects_active_sessions_and_caps_at_32() {
    // 1. Cached POST /api/play/{id} within 60s reuses probe_state & broken_for_play with 0 upstream probes;
    //    after reprobe_every elapses, skips broken files and charges choose_by_household (20/min).
    let couch = Couch::start();
    couch
        .playback
        .set_test_probe_intervals(Duration::from_millis(350), Duration::from_secs(60));
    let home = couch.connect("home");

    let broken_1 = "/api/v1/debrid/playback/tok/f9-b1/Film.9.2024.2160p.mkv";
    let broken_2 = "/api/v1/debrid/playback/tok/f9-b2/Film.9.2024.1080p.mkv";
    let good_3 = "/api/v1/debrid/playback/tok/f9-g3/Film.9.2024.720p.mkv";
    {
        let mut replies = couch.upstream.stream_probe_replies.lock().unwrap();
        replies.insert(
            broken_1.to_owned(),
            ProbeMock::Redirect("/static/unavailable.mp4".to_owned()),
        );
        replies.insert(
            broken_2.to_owned(),
            ProbeMock::Redirect("/static/unavailable.mp4".to_owned()),
        );
        replies.insert(good_3.to_owned(), ProbeMock::Ok200);
        couch.upstream.custom_playback.lock().unwrap().insert(
            831,
            json!([
                make_aio_source(
                    "a8310000000000000000000000000001",
                    &format!("https://aio.example{broken_1}"),
                    true,
                    "2160p",
                    "Film.9.2024.2160p.mkv"
                ),
                make_aio_source(
                    "a8310000000000000000000000000002",
                    &format!("https://aio.example{broken_2}"),
                    true,
                    "1080p",
                    "Film.9.2024.1080p.mkv"
                ),
                make_aio_source(
                    "a8310000000000000000000000000003",
                    &format!("https://aio.example{good_3}"),
                    true,
                    "720p",
                    "Film.9.2024.720p.mkv"
                ),
            ]),
        );
    }

    let first = home.send("POST", "/api/play/movie-831?profile=home", Some("{}"));
    assert_eq!(first.status, 200);
    assert_eq!(
        first.json()["stream"],
        format!("https://aio.example{good_3}")
    );
    assert_eq!(couch.upstream.stream_probes.lock().unwrap().len(), 3);

    // Repeated cached POSTs under 60s MUST reuse the probe result (0 new upstream probes).
    couch.upstream.stream_probes.lock().unwrap().clear();
    for _ in 0..5 {
        let again = home.send("POST", "/api/play/movie-831?profile=home", Some("{}"));
        assert_eq!(again.status, 200);
        assert_eq!(
            again.json()["stream"],
            format!("https://aio.example{good_3}")
        );
    }
    assert_eq!(
        couch.upstream.stream_probes.lock().unwrap().len(),
        0,
        "cached POST /api/play within 60s must not re-probe upstream"
    );

    // Once reprobe_every elapses, broken_for_play is still preserved (only good_3 is probed, not broken_1/2),
    // and each upstream probe charges choose_by_household (60/min) until 429.
    couch
        .playback
        .set_test_probe_intervals(Duration::from_millis(350), Duration::from_millis(10));
    std::thread::sleep(Duration::from_millis(20));
    let after_ttl = home.send("POST", "/api/play/movie-831?profile=home", Some("{}"));
    assert_eq!(after_ttl.status, 200);
    let reprobes: Vec<String> = couch
        .upstream
        .stream_probes
        .lock()
        .unwrap()
        .iter()
        .map(|(_, path)| path.clone())
        .collect();
    assert_eq!(
        reprobes,
        vec![good_3.to_owned()],
        "broken_for_play must be kept on cached play reuse"
    );

    let mut hit_429 = false;
    for _ in 0..80 {
        std::thread::sleep(Duration::from_millis(15));
        let rep = home.send("POST", "/api/play/movie-831?profile=home", Some("{}"));
        if rep.status == 429 {
            hit_429 = true;
            break;
        }
        assert_eq!(rep.status, 200);
    }
    assert!(
        hit_429,
        "upstream probing from repeated POST /api/play must charge choose_by_household and return 429"
    );

    // 2. Active session that reported within last 10 min is NEVER evicted by 40 silent POST /api/play calls.
    let couch2 = Couch::start();
    let home2 = couch2.connect("home");
    let active_play = home2.send("POST", "/api/play/movie-20?profile=home", Some("{}"));
    assert_eq!(active_play.status, 200);
    let active_id = active_play.json()["id"].as_str().unwrap().to_owned();
    assert_eq!(
        home2
            .send(
                "POST",
                &format!("/api/play/{active_id}/report?profile=home"),
                Some(r#"{"event":"start","position_ms":5000,"duration_ms":6000000}"#),
            )
            .status,
        200
    );
    // Flood 40 silent POST /api/play/movie-21 calls (cached, no /report).
    for _ in 0..40 {
        let rep = home2.send("POST", "/api/play/movie-21?profile=home", Some("{}"));
        assert_eq!(rep.status, 200);
    }
    assert_eq!(
        home2
            .get(&format!("/api/play/{active_id}?profile=home"))
            .status,
        200,
        "active reported session was evicted by silent POST /api/play flood"
    );
    assert_eq!(
        home2
            .send(
                "POST",
                &format!("/api/play/{active_id}/report?profile=home"),
                Some(r#"{"event":"progress","position_ms":60000,"duration_ms":6000000}"#),
            )
            .status,
        200,
        "active reported session lost /report after flood"
    );

    // 3. When all 32 sessions of a household reported lately, whoever presses Play still gets in. The one of the same
    // person that was quiet longest makes room. The film of somebody else keeps its place, although it reported first.
    let couch3 = Couch::start();
    let home3 = couch3.connect("home");
    let watch = |profile: &str| {
        let start = format!("/api/play/movie-20?profile={profile}");
        let started = home3.send("POST", &start, Some("{}"));
        assert_eq!(started.status, 200);
        let play = started.json()["id"].as_str().unwrap().to_owned();
        let report = r#"{"event":"start","position_ms":1000,"duration_ms":6000000}"#;
        let path = format!("/api/play/{play}/report?profile={profile}");
        assert_eq!(home3.send("POST", &path, Some(report)).status, 200);
        play
    };
    let hers = watch("home-kids");
    let his: Vec<String> = (0..31).map(|_| watch("home")).collect();
    let last = watch("home");
    let status_of = |play: &str, profile: &str| {
        home3
            .get(&format!("/api/play/{play}?profile={profile}"))
            .status
    };
    assert_eq!(status_of(&his[0], "home"), 404);
    for (play, profile) in [(&hers, "home-kids"), (&his[1], "home"), (&last, "home")] {
        assert_eq!(status_of(play, profile), 200);
    }
}

#[test]
fn health_can_lists_newer_capabilities_and_omits_diary_when_off() {
    let couch = Couch::start();
    let device = couch.connect("home");
    device.page("/api/profiles");
    let health = device.page("/api/health");
    let can: Vec<&str> = health["can"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item.as_str().unwrap())
        .collect();
    for expected in [
        "watched",
        "history",
        "shown",
        "why",
        "dislike",
        "row",
        "fetching",
        "play_check",
        "reject_once",
        "chart",
        "elsewhere",
        "place",
        "diary",
    ] {
        assert!(can.contains(&expected), "missing {expected} in {can:?}");
    }

    let no_diary = Couch::start_with_diary_off();
    let dev_off = no_diary.connect("home");
    dev_off.page("/api/profiles");
    let health_off = dev_off.page("/api/health");
    let can_off: Vec<&str> = health_off["can"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item.as_str().unwrap())
        .collect();
    for expected in [
        "watched",
        "history",
        "shown",
        "why",
        "dislike",
        "row",
        "fetching",
        "play_check",
        "reject_once",
    ] {
        assert!(
            can_off.contains(&expected),
            "missing {expected} in {can_off:?}"
        );
    }
    assert!(
        !can_off.contains(&"diary"),
        "diary capability must be omitted when COUCH_DIARY=off: {can_off:?}"
    );
}

#[test]
fn dislike_full_lifecycle_hides_immediately_preserves_search_title_history_and_clears_on_real_start()
 {
    let couch = Couch::start();
    let device = couch.connect("home");
    let solo_device = couch.connect("solo");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");
    device.page("/api/home?profile=home-kids");
    couch.wait_for_all_rows("home-kids");
    solo_device.page("/api/home?profile=solo");
    couch.wait_for_all_rows("solo");

    // Validation: bad id -> 404 unknown_title; bad body -> 400 bad_request.
    assert_eq!(
        device
            .send(
                "PUT",
                "/api/dislike/bad-id?profile=home",
                Some(r#"{"on":true}"#)
            )
            .status,
        404
    );
    assert_eq!(
        device
            .send(
                "PUT",
                "/api/dislike/movie-4?profile=home",
                Some(r#"{"wrong":true}"#),
            )
            .status,
        400
    );

    // Accepts movie, series, and add-on (aio-...) ids; sends NOTHING to AIOStreams.
    let aio_before = couch.upstream.aio_asked().len();
    let aio_id = "aio-0123456789abcdef0123456789abcdef";
    for id in ["movie-4", "series-1000", aio_id] {
        let reply = device.send(
            "PUT",
            &format!("/api/dislike/{id}?profile=home"),
            Some(r#"{"on":true}"#),
        );
        assert_eq!(reply.status, 200, "{id}: {}", reply.text());
        assert_eq!(reply.json(), json!({ "id": id, "is_disliked": true }));
    }
    assert_eq!(
        couch.upstream.aio_asked().len(),
        aio_before,
        "dislike must never contact AIOStreams"
    );

    // movie-4 (was in Continue Watching at 40%): STAYS in Continue watching with is_disliked=true,
    // may still be the CW hero (never a Pick hero / featured), leaves all suggestion rows, and
    // keeps its place on its own title page.
    let home = device.page("/api/home?profile=home");
    let suggestion_ids = |page: &Value| -> Vec<String> {
        let mut ids: Vec<String> = page["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["id"] != "continue")
            .flat_map(|row| row["titles"].as_array().unwrap())
            .filter_map(|val| val.as_str().map(ToOwned::to_owned))
            .collect();
        if page["hero"]["from"] == "pick"
            && let Some(hero) = page["hero"]["id"].as_str()
        {
            ids.push(hero.to_owned());
        }
        if let Some(featured) = page["featured"].as_array() {
            ids.extend(
                featured
                    .iter()
                    .filter_map(|val| val.as_str().map(ToOwned::to_owned)),
            );
        }
        ids
    };
    let cw_row = home["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "continue")
        .expect("continue row must keep disliked movie-4");
    assert!(
        cw_row["titles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|val| val.as_str() == Some("movie-4")),
        "disliked movie-4 must remain in continue watching: {cw_row}"
    );
    assert_eq!(home["titles"]["movie-4"]["is_disliked"], true);
    assert!(!suggestion_ids(&home).iter().any(|id| id == "movie-4"));
    let why_cw = device.page("/api/why?profile=home");
    let cw_why_row = why_cw["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "continue")
        .unwrap();
    assert!(
        cw_why_row["placed"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == "movie-4"),
        "continue row in /api/why must list disliked movie-4 normally in placed"
    );
    assert!(
        !cw_why_row["rejected"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == "movie-4" && item["reason"] == "disliked")
    );
    let movie4_page = device.page("/api/title/movie-4?profile=home");
    assert_eq!(movie4_page["is_disliked"], true);
    assert!(
        movie4_page["title"]["place"]["at"]
            .as_f64()
            .is_some_and(|at| (at - 0.4).abs() < 0.05),
        "disliked title must keep its known place on its own page: {movie4_page}"
    );
    // Undo series-1000 & aio_id dislike check.
    let undo_aio = device.send(
        "PUT",
        &format!("/api/dislike/{aio_id}?profile=home"),
        Some(r#"{"on":false}"#),
    );
    assert_eq!(undo_aio.status, 200);
    assert_eq!(
        undo_aio.json(),
        json!({ "id": aio_id, "is_disliked": false })
    );

    // Disliking a saved movie (movie-5) KEEPS it in /api/saved in its normal section with is_disliked=true;
    // undoing clears is_disliked while keeping it in place.
    let saved_before = device.page("/api/saved?profile=home");
    assert!(saved_before["titles"].get("movie-5").is_some());
    assert!(
        saved_before["titles"]["movie-5"]
            .get("is_disliked")
            .is_none()
    );
    let dislike_5 = device.send(
        "PUT",
        "/api/dislike/movie-5?profile=home",
        Some(r#"{"on":true}"#),
    );
    assert_eq!(dislike_5.status, 200);
    let saved_disliked = device.page("/api/saved?profile=home");
    assert!(
        saved_disliked["titles"].get("movie-5").is_some(),
        "disliked saved movie-5 must stay in /api/saved"
    );
    assert_eq!(saved_disliked["titles"]["movie-5"]["is_disliked"], true);
    let undislike_5 = device.send(
        "PUT",
        "/api/dislike/movie-5?profile=home",
        Some(r#"{"on":false}"#),
    );
    assert_eq!(undislike_5.status, 200);
    let saved_restored = device.page("/api/saved?profile=home");
    assert!(saved_restored["titles"].get("movie-5").is_some());
    assert!(
        saved_restored["titles"]["movie-5"]
            .get("is_disliked")
            .is_none(),
        "undoing dislike must clear is_disliked on saved movie-5"
    );

    // Disliking a recommended candidate (pick0): removed immediately from home, pick, and reported as
    // "disliked" in /api/why (verified before disliking seeds so pick0 stays a scored candidate).
    let picks_before = device.page("/api/pick?profile=home");
    let pick0 = picks_before["picks"][0].as_str().unwrap().to_owned();
    assert_eq!(
        device
            .send(
                "PUT",
                &format!("/api/dislike/{pick0}?profile=home"),
                Some(r#"{"on":true}"#)
            )
            .status,
        200
    );
    let why_cand = device.page("/api/why?profile=home");
    assert!(
        why_cand["rows"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|row| row["rejected"].as_array().unwrap())
            .any(|item| item["id"] == pick0 && item["reason"] == "disliked"),
        "expected {pick0} rejected as disliked in /api/why"
    );

    // Disliking a watched seed (movie-1): removed immediately from home, pick, because-movie-1, and
    // older pre-v1 rows; stays in /api/search?q=... and reported as "disliked" in /api/why.
    assert_eq!(
        device
            .send(
                "PUT",
                "/api/dislike/movie-1?profile=home",
                Some(r#"{"on":true}"#)
            )
            .status,
        200
    );
    let home_after = device.page("/api/home?profile=home");
    let all_after = suggestion_ids(&home_after);
    assert!(!all_after.iter().any(|id| id == "movie-1" || id == &pick0));
    assert!(
        home_after["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["id"] != "because-movie-1"),
        "disliked seed must not produce a because row"
    );
    let picks_after = device.page("/api/pick?profile=home");
    assert!(
        picks_after["picks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|val| val.as_str() != Some(pick0.as_str()))
    );
    // Legacy pre-v1 stored row filtering: even if stored rows have rules = 0 and include pick0, /api/home hides it!
    let legacy_rows = couch::library::Rows {
        is_complete: false,
        rules: 0,
        hero: Some(recommender::Hero {
            id: recommender::TitleId::raw(pick0.clone()),
            from: recommender::HeroFrom::Pick,
        }),
        featured: vec![couch::title::TitleId::parse(&pick0).unwrap()],
        rows: vec![
            couch::rows::RowPlan {
                id: "legacy".to_owned(),
                name: couch::rows::RowName::PopularNow,
                titles: vec![
                    couch::title::TitleId::parse(&pick0).unwrap(),
                    couch::title::TitleId::parse("movie-2").unwrap(),
                ],
            },
            couch::rows::RowPlan {
                id: "because-movie-1".to_owned(),
                name: couch::rows::RowName::BecauseYouWatched {
                    id: couch::title::TitleId::parse("movie-1").unwrap(),
                    title: "Movie 1".to_owned(),
                },
                titles: vec![couch::title::TitleId::parse("movie-2").unwrap()],
            },
        ],
        ..couch::library::Rows::default()
    };
    couch
        .refresher
        .library
        .store
        .save_part("home", couch::library::ROWS, &legacy_rows)
        .unwrap();
    let legacy_home = device.page("/api/home?profile=home");
    assert!(!suggestion_ids(&legacy_home).iter().any(|id| id == &pick0));
    assert!(legacy_home["hero"].is_null());
    assert!(legacy_home["featured"].as_array().unwrap().is_empty());
    assert!(
        legacy_home["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["id"] != "because-movie-1")
    );
    // Restore live rows for subsequent checks.
    couch
        .refresher
        .library
        .rebuild_rows_local(&couch.refresher.library.profiles_of("home").unwrap()[0])
        .unwrap();

    // Disliked movie-1 stays in /api/search?q=...
    let search_res = device.page("/api/search?profile=home&q=Movie");
    let search_ids: Vec<&str> = search_res["rows"][0]["titles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|val| val.as_str().unwrap())
        .collect();
    assert!(
        search_ids.contains(&"movie-1"),
        "disliked title must stay in /api/search?q=...: {search_ids:?}"
    );

    // /api/why names "disliked" for disliked seeds (ignored_history).
    let why = device.page("/api/why?profile=home");
    assert!(
        why["ignored_history"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == "movie-1" && item["reason"] == "disliked"),
        "expected movie-1 ignored as disliked in /api/why"
    );

    // `similar` on another title's page: excludes disliked unless nothing non-disliked is left!
    let sim_first = device.page("/api/title/movie-60?profile=home");
    let sim_list: Vec<String> = sim_first["similar"]
        .as_array()
        .unwrap()
        .iter()
        .map(|val| val.as_str().unwrap().to_owned())
        .collect();
    assert!(
        sim_list.len() >= 2,
        "need at least 2 similar titles: {sim_list:?}"
    );
    // Dislike the first similar title -> sorted out while others remain.
    assert_eq!(
        device
            .send(
                "PUT",
                &format!("/api/dislike/{}?profile=home", sim_list[0]),
                Some(r#"{"on":true}"#),
            )
            .status,
        200
    );
    let sim_filtered = device.page("/api/title/movie-60?profile=home");
    let sim_filtered_ids: Vec<&str> = sim_filtered["similar"]
        .as_array()
        .unwrap()
        .iter()
        .map(|val| val.as_str().unwrap())
        .collect();
    assert!(!sim_filtered_ids.contains(&sim_list[0].as_str()));
    assert!(!sim_filtered_ids.is_empty());
    // Dislike ALL remaining similar titles -> falls back to showing them because nothing else is left!
    for other in &sim_list[1..] {
        assert_eq!(
            device
                .send(
                    "PUT",
                    &format!("/api/dislike/{other}?profile=home"),
                    Some(r#"{"on":true}"#),
                )
                .status,
            200
        );
    }
    let sim_all_disliked = device.page("/api/title/movie-60?profile=home");
    assert!(
        !sim_all_disliked["similar"].as_array().unwrap().is_empty(),
        "similar must fall back to disliked titles only when nothing else is left"
    );

    // /api/history includes is_disliked on watched items AND never-watched disliked movie-60!
    assert_eq!(
        device
            .send(
                "PUT",
                "/api/dislike/movie-60?profile=home",
                Some(r#"{"on":true}"#)
            )
            .status,
        200
    );
    let history = device.page("/api/history?profile=home");
    let hist_items = history["items"].as_array().unwrap();
    let hist_1 = hist_items
        .iter()
        .find(|entry| entry["id"] == "movie-1")
        .unwrap();
    assert_eq!(hist_1["is_watched"], true);
    assert_eq!(hist_1["is_disliked"], true);
    let hist_60 = hist_items
        .iter()
        .find(|entry| entry["id"] == "movie-60")
        .unwrap();
    assert_eq!(hist_60["is_watched"], false);
    assert_eq!(hist_60["is_disliked"], true);
    assert!(hist_60["at"].is_null());
    assert!(hist_60["episodes"].is_null());
    assert!(hist_60["last"].is_null());
    assert!(hist_60["watched_at"].as_i64().unwrap() > 0);
    assert!(history["titles"].get("movie-60").is_some());

    // Marking movie-60 watched does NOT clear dislike!
    let watched_60 = device.send(
        "PUT",
        "/api/watched/movie-60?profile=home",
        Some(r#"{"watched":true}"#),
    );
    assert_eq!(watched_60.status, 200, "{}", watched_60.text());
    let title_60_after_watch = device.page("/api/title/movie-60?profile=home");
    assert_eq!(title_60_after_watch["is_watched"], true);
    assert_eq!(
        title_60_after_watch["is_disliked"], true,
        "marking watched must NOT take dislike off"
    );

    // Really starting playback clears dislike at the report crossing min(10m, 40%), ignoring notice videos!
    let start_play = device.send("POST", "/api/play/movie-60?profile=home", Some("{}"));
    assert!(
        matches!(start_play.status, 200 | 202),
        "{}",
        start_play.text()
    );
    let mut play_body = start_play.json();
    let play_id = play_body["id"].as_str().unwrap().to_owned();
    for _ in 0..40 {
        if play_body["status"] == "ready" {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
        play_body = device.page(&format!("/api/play/{play_id}?profile=home"));
    }
    assert_eq!(play_body["status"], "ready");
    // 1. start event -> still disliked.
    assert_eq!(
        device
            .send(
                "POST",
                &format!("/api/play/{play_id}/report?profile=home"),
                Some(r#"{"event":"start","position_ms":0,"duration_ms":6000000}"#),
            )
            .status,
        200
    );
    assert_eq!(
        device.page("/api/title/movie-60?profile=home")["is_disliked"],
        true
    );
    // 2. progress at 2m of 100m (2%, below 10m and 40%) -> still disliked.
    assert_eq!(
        device
            .send(
                "POST",
                &format!("/api/play/{play_id}/report?profile=home"),
                Some(r#"{"event":"progress","position_ms":120000,"duration_ms":6000000}"#),
            )
            .status,
        200
    );
    assert_eq!(
        device.page("/api/title/movie-60?profile=home")["is_disliked"],
        true
    );
    // 3. notice-length video (2m duration vs 100m expected) at 100s -> ignored, still disliked!
    assert_eq!(
        device
            .send(
                "POST",
                &format!("/api/play/{play_id}/report?profile=home"),
                Some(r#"{"event":"progress","position_ms":100000,"duration_ms":120000}"#),
            )
            .status,
        200
    );
    assert_eq!(
        device.page("/api/title/movie-60?profile=home")["is_disliked"],
        true
    );
    // 4. progress at 10m of 100m -> crosses real-start border -> auto-clears dislike!
    assert_eq!(
        device
            .send(
                "POST",
                &format!("/api/play/{play_id}/report?profile=home"),
                Some(r#"{"event":"progress","position_ms":600000,"duration_ms":6000000}"#),
            )
            .status,
        200
    );
    assert_eq!(
        device.page("/api/title/movie-60?profile=home")["is_disliked"],
        false
    );

    // Also test 40% border on a shorter 20-minute video (8 min = 480_000 ms < 10 min!).
    assert_eq!(
        device
            .send(
                "PUT",
                "/api/dislike/movie-60?profile=home",
                Some(r#"{"on":true}"#)
            )
            .status,
        200
    );
    assert_eq!(
        device
            .send(
                "POST",
                &format!("/api/play/{play_id}/report?profile=home"),
                Some(r#"{"event":"progress","position_ms":480000,"duration_ms":1200000}"#),
            )
            .status,
        200
    );
    assert_eq!(
        device.page("/api/title/movie-60?profile=home")["is_disliked"],
        false,
        "40% of 20m (8m) must clear dislike even though it is under 10m"
    );

    // Profiles are independent: home-kids does NOT see home's dislikes.
    assert_eq!(
        device.page("/api/title/movie-4?profile=home-kids")["is_disliked"],
        false
    );

    // Profile removal cleans up that profile's dislikes in keep.db.
    assert_eq!(
        device
            .send(
                "PUT",
                "/api/dislike/movie-4?profile=home-kids",
                Some(r#"{"on":true}"#)
            )
            .status,
        200
    );
    assert!(
        couch
            .refresher
            .library
            .keep
            .is_disliked("home-kids", "movie-4")
            .unwrap()
    );
    couch
        .upstream
        .hidden_profiles
        .lock()
        .unwrap()
        .insert("home-kids".to_owned());
    couch.refresher.library.refresh_profiles("home").unwrap();
    assert!(
        !couch
            .refresher
            .library
            .keep
            .is_disliked("home-kids", "movie-4")
            .unwrap(),
        "removing a profile must delete its disliked rows"
    );
    assert!(
        couch
            .refresher
            .library
            .keep
            .is_disliked("home", "movie-4")
            .unwrap(),
        "other profiles keep their dislikes"
    );

    // Household removal cleans up that household's dislikes in keep.db on startup (`server::build`).
    assert_eq!(
        solo_device
            .send(
                "PUT",
                "/api/dislike/movie-4?profile=solo",
                Some(r#"{"on":true}"#)
            )
            .status,
        200
    );
    assert!(
        couch
            .refresher
            .library
            .keep
            .is_disliked("solo", "movie-4")
            .unwrap()
    );
    let mut only_home = couch.config.clone();
    only_home
        .households
        .retain(|household| household.label == "home");
    let rebuilt = couch::server::build(&only_home).unwrap();
    assert!(
        !rebuilt
            .refresher
            .library
            .keep
            .is_disliked("solo", "movie-4")
            .unwrap(),
        "removing a household must delete its disliked rows"
    );
    assert!(
        rebuilt
            .refresher
            .library
            .keep
            .is_disliked("home", "movie-4")
            .unwrap()
    );

    // Shared 60 changes/min per device limit between /api/watched and /api/dislike.
    // Send 30 watched changes first, then fast dislikes so token refill (1/s) cannot mask the shared cap.
    let rate_device = couch.connect_named("home", "Rate TV");
    for idx in 1..=30_u64 {
        let rep = rate_device.send(
            "PUT",
            &format!("/api/watched/movie-{idx}?profile=home"),
            Some(r#"{"watched":true}"#),
        );
        assert_eq!(rep.status, 200, "watched {idx}: {}", rep.text());
    }
    let mut hit_429 = false;
    for idx in 1..=45_u64 {
        let rep = rate_device.send(
            "PUT",
            &format!("/api/dislike/movie-{idx}?profile=home"),
            Some(r#"{"on":true}"#),
        );
        if rep.status == 429 {
            hit_429 = true;
            break;
        }
        assert_eq!(rep.status, 200, "dislike {idx}: {}", rep.text());
    }
    assert!(
        hit_429,
        "combined watched + dislike changes must hit the shared 60/min per-device limit"
    );
}

#[test]
fn own_language_names_and_descriptions_everywhere_including_backfill_and_logbook() {
    let couch = Couch::start();
    let now = couch::store::now_ms();
    let dutch_movie = |id: u64, en_title: &str, nl_orig: &str, nl_overview: &str| {
        json!({
            "title": en_title,
            "original_title": nl_orig,
            "original_language": "nl",
            "overview": "English summary.",
            "release_date": "2024-01-01",
            "runtime": 110,
            "genres": [{ "id": 18 }],
            "poster_path": format!("/poster{id:06}.jpg"),
            "images": { "backdrops": [{ "file_path": format!("/clean{id:06}.jpg"), "iso_639_1": null, "width": 1920, "height": 1080 }], "logos": [], "posters": [] },
            "popularity": 60.0,
            "vote_average": 8.3,
            "vote_count": 2000,
            "status": "Released",
            "watch/providers": { "results": { "NL": { "flatrate": [{ "provider_id": 8 }] } } },
            "release_dates": { "results": [{ "iso_3166_1": "NL", "release_dates": [{ "type": 4, "release_date": "2024-06-01T00:00:00.000Z" }] }] },
            "translations": { "translations": [
                { "iso_639_1": "nl", "iso_3166_1": "NL", "data": { "title": "", "overview": nl_overview } }
            ] }
        })
    };
    {
        let mut movies = couch.upstream.custom_tmdb_movie.lock().unwrap();
        // 730: Dutch film, no Dutch translated title, empty Dutch overview -> keeps English overview fallback.
        movies.insert(
            730,
            dutch_movie(730, "Soldier of Orange", "Soldaat van Oranje", ""),
        );
        // 731: Dutch film, no Dutch translated title, non-empty Dutch overview -> keeps Dutch overview!
        movies.insert(
            731,
            dutch_movie(731, "Harbor Wind", "Havenwind", "Nederlandse beschrijving."),
        );
        // 732: French film with EXPLICIT non-empty French translated title & description -> never overwritten!
        movies.insert(
            732,
            json!({
                "title": "English Name",
                "original_title": "Nom Original",
                "original_language": "fr",
                "overview": "English summary.",
                "release_date": "2024-01-01",
                "runtime": 100,
                "genres": [{ "id": 18 }],
                "poster_path": "/poster000732.jpg",
                "images": { "backdrops": [], "logos": [], "posters": [] },
                "popularity": 50.0,
                "vote_average": 7.8,
                "vote_count": 1000,
                "status": "Released",
                "watch/providers": { "results": { "NL": { "flatrate": [{ "provider_id": 8 }] } } },
                "release_dates": { "results": [{ "iso_3166_1": "FR", "release_dates": [{ "type": 4, "release_date": "2024-06-01T00:00:00.000Z" }] }] },
                "translations": { "translations": [
                    { "iso_639_1": "fr", "iso_3166_1": "FR", "data": { "title": "Titre Traduit", "overview": "Résumé traduit." } }
                ] }
            }),
        );
        // 733 & 735: legacy Dutch films for backfill & on-demand title refresh tests.
        movies.insert(
            733,
            dutch_movie(
                733,
                "English Legacy",
                "Nederlandse Klassieker",
                "Oude film.",
            ),
        );
        movies.insert(735, dutch_movie(735, "Old Bridge", "Oude Brug", ""));
    }
    // Japanese series 1730 (country JP != language ja, empty translated name, Japanese overview).
    couch.upstream.custom_tmdb_tv.lock().unwrap().insert(
        1730,
        json!({
            "name": "Autumn Harbour",
            "original_name": "秋の港",
            "original_language": "ja",
            "overview": "English autumn.",
            "first_air_date": "2024-01-01",
            "genres": [{ "id": 18 }],
            "poster_path": "/poster001730.jpg",
            "images": { "backdrops": [], "logos": [], "posters": [] },
            "popularity": 55.0,
            "vote_average": 8.2,
            "vote_count": 1500,
            "status": "Ended",
            "watch/providers": { "results": { "NL": { "flatrate": [{ "provider_id": 8 }] } } },
            "seasons": [{ "season_number": 1, "episode_count": 1, "air_date": "2024-01-01" }],
            "season/1": { "episodes": [{ "episode_number": 1, "name": "Ep 1", "overview": "Text.", "runtime": 45, "air_date": "2024-01-01" }] },
            "translations": { "translations": [
                { "iso_639_1": "ja", "iso_3166_1": "JP", "data": { "name": "", "overview": "日本語のあらすじ。" } }
            ] }
        }),
    );

    // Put movie-730 in home's recent finished history (seed -> because-movie-730 + history + why),
    // movie-731 in home's saved list AND in movie-730's recommendations (for_you + because + saved + why).
    let mut item_730 = common::movie_item(730);
    item_730["UserData"] = json!({ "Played": true, "PlayCount": 1 });
    couch.upstream.override_history.lock().unwrap().insert(
        "home-owner".to_owned(),
        vec![json!({
            "played": true,
            "playCount": 1,
            "positionMs": 0,
            "durationMs": 6_600_000,
            "lastPlayedAt": now - 3_600_000,
            "item": item_730,
        })],
    );
    couch.upstream.favorites.lock().unwrap().insert(
        "home-owner".to_owned(),
        vec![
            couch::title::TitleId::tmdb(couch::title::Kind::Movie, 731)
                .packed_item_id()
                .unwrap(),
        ],
    );
    let mut recs_p1 = vec![common::tmdb_movie_hit(731)];
    for num in 30..49_u64 {
        recs_p1.push(common::tmdb_movie_hit(num));
    }
    let recs_p2: Vec<Value> = (50..70_u64).map(common::tmdb_movie_hit).collect();
    {
        let mut recs = couch.upstream.custom_tmdb_recs.lock().unwrap();
        recs.insert("movie-730:p1".to_owned(), recs_p1);
        recs.insert("movie-730:p2".to_owned(), recs_p2);
    }
    *couch.upstream.custom_tmdb_search.lock().unwrap() = Some(vec![
        json!({ "id": 730, "media_type": "movie" }),
        json!({ "id": 731, "media_type": "movie" }),
    ]);

    let device = couch.connect("home");
    let solo_device = couch.connect("solo");
    couch.refresher.library.refresh_languages().unwrap();
    device.page("/api/profiles");
    // Switch `home` profile language to Dutch ("nl").
    let nl_settings = json!({
        "language": "nl",
        "trailers": true,
        "ask_after": 3,
        "audio": ["original"],
        "subtitles": ["nl", "en"],
        "subtitles_on": true,
        "subtitle_size": "medium"
    });
    assert_eq!(
        device
            .send(
                "PUT",
                "/api/settings?profile=home",
                Some(&nl_settings.to_string())
            )
            .status,
        200
    );

    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    // 1. Home rows: card name AND `because-movie-730` row name use "Soldaat van Oranje" / "Havenwind"!
    let home = device.page("/api/home?profile=home");
    let because_730 = home["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "because-movie-730")
        .expect("expected because-movie-730 row");
    assert_eq!(because_730["name"]["values"]["title"], "Soldaat van Oranje");
    assert_eq!(home["titles"]["movie-731"]["name"], "Havenwind");
    assert_eq!(
        home["titles"]["movie-731"]["synopsis"],
        "Nederlandse beschrijving."
    );

    // 2. Title pages: nl gets original_title (+ English overview fallback when nl overview empty, nl overview when present);
    //    en (solo) gets English name!
    let t730_nl = device.page("/api/title/movie-730?profile=home");
    assert_eq!(t730_nl["title"]["name"], "Soldaat van Oranje");
    assert_eq!(t730_nl["title"]["synopsis"], "English summary.");
    let t731_nl = device.page("/api/title/movie-731?profile=home");
    assert_eq!(t731_nl["title"]["name"], "Havenwind");
    assert_eq!(t731_nl["title"]["synopsis"], "Nederlandse beschrijving.");

    solo_device.page("/api/home?profile=solo");
    let t730_en = solo_device.page("/api/title/movie-730?profile=solo");
    assert_eq!(t730_en["title"]["name"], "Soldier of Orange");

    // 3. Search (online TMDB search): Dutch profile gets "Soldaat van Oranje".
    let search_online = device.page("/api/search?profile=home&q=oranje");
    assert_eq!(
        search_online["titles"]["movie-730"]["name"],
        "Soldaat van Oranje"
    );

    // 4. History, Saved, and Why: all localized to Dutch original names!
    let history = device.page("/api/history?profile=home");
    assert_eq!(history["titles"]["movie-730"]["name"], "Soldaat van Oranje");

    let saved = device.page("/api/saved?profile=home");
    assert_eq!(saved["titles"]["movie-731"]["name"], "Havenwind");

    let why = device.page("/api/why?profile=home");
    assert!(
        why["seeds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|seed| seed["id"] == "movie-730" && seed["name"] == "Soldaat van Oranje"),
        "expected Soldaat van Oranje in /api/why seeds"
    );
    assert!(
        why["rows"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|row| row["placed"].as_array().unwrap())
            .any(|item| item["id"] == "movie-731" && item["name"] == "Havenwind"),
        "expected Havenwind in /api/why placed"
    );

    // 5. Logbook (diary plays & trouble notification): uses profile's Dutch own-language title name!
    let play_730 = device.send("POST", "/api/play/movie-730?profile=home", Some("{}"));
    assert!(matches!(play_730.status, 200 | 202), "{}", play_730.text());
    let trouble = device.send(
        "POST",
        "/api/diary",
        Some(r#"{"entries":[],"trouble":{"screen":"player","words":"check"}}"#),
    );
    assert_eq!(trouble.status, 200);
    let mut found_play_name = None;
    for _ in 0..40 {
        let conn = rusqlite::Connection::open(couch.state_dir.join("diary.db")).unwrap();
        let name: Option<String> = conn
            .query_row(
                "SELECT title_name FROM play WHERE title_id = 'movie-730' LIMIT 1",
                [],
                |row| row.get(0),
            )
            .ok()
            .flatten();
        if name.is_some() {
            found_play_name = name;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        found_play_name.as_deref(),
        Some("Soldaat van Oranje"),
        "logbook play record must store profile's own-language title name"
    );

    // 6. Other languages (Japanese & French): works for every language, not only Dutch!
    let ja_settings = json!({
        "language": "ja",
        "trailers": true,
        "ask_after": 3,
        "audio": ["original"],
        "subtitles": ["ja", "en"],
        "subtitles_on": true,
        "subtitle_size": "medium"
    });
    assert_eq!(
        device
            .send(
                "PUT",
                "/api/settings?profile=home-kids",
                Some(&ja_settings.to_string()),
            )
            .status,
        200
    );
    device.page("/api/home?profile=home-kids");
    let ja_page = device.page("/api/title/series-1730?profile=home-kids");
    assert_eq!(ja_page["title"]["name"], "秋の港");
    assert_eq!(ja_page["title"]["synopsis"], "日本語のあらすじ。");

    let fr_settings = json!({
        "language": "fr",
        "trailers": true,
        "ask_after": 3,
        "audio": ["original"],
        "subtitles": ["fr", "en"],
        "subtitles_on": true,
        "subtitle_size": "medium"
    });
    assert_eq!(
        device
            .send(
                "PUT",
                "/api/settings?profile=home-kids",
                Some(&fr_settings.to_string()),
            )
            .status,
        200
    );
    let fr_page = device.page("/api/title/movie-732?profile=home-kids");
    assert_eq!(fr_page["title"]["name"], "Titre Traduit");
    assert_eq!(fr_page["title"]["synopsis"], "Résumé traduit.");

    // 7. Legacy cached titles get backfilled gently (English-original skipped; on-demand title page refreshes immediately).
    let make_legacy = |id: u64, name: &str, lang: &str| couch::tmdb::Fetched {
        title: couch::title::Title {
            id: couch::title::TitleId::tmdb(couch::title::Kind::Movie, id),
            kind: couch::title::Kind::Movie,
            name: name.to_owned(),
            original_name: None,
            has_original_name: false,
            imdb_id: None,
            year: Some("2024".into()),
            last_year: None,
            released: Some("2024-01-01".into()),
            home_release: Some("2024-06-01".into()),
            collection: None,
            has_release_info: true,
            has_genre_keywords: true,
            minutes: Some(100),
            genres: vec!["drama".into()],
            synopsis: "English summary.".into(),
            cast: Vec::new(),
            directors: Vec::new(),
            popularity: 10.0,
            vote_average: 7.5,
            vote_count: 500,
            status: Some("Released".into()),
            has_providers_info: true,
            provider_countries: vec!["NL".into()],
            trailer: None,
            language: Some(lang.to_owned()),
            seasons: Vec::new(),
            art: couch::title::Art::default(),
        },
        texts: std::collections::BTreeMap::new(),
    };
    couch
        .refresher
        .library
        .store
        .save_title(&make_legacy(733, "English Legacy", "nl"))
        .unwrap();
    couch
        .refresher
        .library
        .store
        .save_title(&make_legacy(734, "Legacy English Film", "en"))
        .unwrap();
    let asked_before_backfill = couch.upstream.tmdb_asked().len();
    let updated = couch.refresher.library.backfill_titles(4).unwrap();
    assert_eq!(
        updated,
        [couch::title::TitleId::tmdb(couch::title::Kind::Movie, 733)],
        "only legacy non-English title without own name should be backfilled, not English 734"
    );
    let asked_during: Vec<String> = couch
        .upstream
        .tmdb_asked()
        .into_iter()
        .skip(asked_before_backfill)
        .collect();
    assert!(
        asked_during
            .iter()
            .any(|path| path.contains("/3/movie/733"))
    );
    assert!(
        !asked_during
            .iter()
            .any(|path| path.contains("/3/movie/734"))
    );
    assert!(
        couch
            .refresher
            .library
            .backfill_titles(4)
            .unwrap()
            .is_empty()
    );
    let t733 = device.page("/api/title/movie-733?profile=home");
    assert_eq!(t733["title"]["name"], "Nederlandse Klassieker");

    // On-demand single-title refresh when opening a legacy Dutch title page before backfill reaches it.
    couch
        .refresher
        .library
        .store
        .save_title(&make_legacy(735, "Old Bridge", "nl"))
        .unwrap();
    let t735 = device.page("/api/title/movie-735?profile=home");
    assert_eq!(t735["title"]["name"], "Oude Brug");

    // 8. Offline cache search fallback (when TMDB is down) also uses own-language names!
    couch
        .upstream
        .tmdb_mode
        .store(common::DOWN, Ordering::SeqCst);
    let search_offline = device.page("/api/search?profile=home&q=Soldaat");
    assert_eq!(
        search_offline["titles"]["movie-730"]["name"],
        "Soldaat van Oranje"
    );
    couch
        .upstream
        .tmdb_mode
        .store(common::FINE, Ordering::SeqCst);
}

#[test]
fn few_seeds_dislikes_keep_for_you_populated_and_200_dislikes_timing_benchmark() {
    let couch = Couch::start();
    let now = couch::store::now_ms();

    // Few-seeds phase: 2 watched movies (movie-1 and movie-2).
    let mut history_rows = Vec::new();
    for num in [1_u64, 2] {
        let mut item = common::movie_item(num);
        item["UserData"] = json!({ "Played": true, "PlayCount": 1 });
        history_rows.push(json!({
            "played": true,
            "playCount": 1,
            "positionMs": 0,
            "durationMs": 6_000_000,
            "lastPlayedAt": now - i64::try_from(num).unwrap() * 86_400_000,
            "item": item,
        }));
    }
    couch
        .upstream
        .override_history
        .lock()
        .unwrap()
        .insert("home-owner".to_owned(), history_rows);
    couch.upstream.cleared_resume.lock().unwrap().insert((
        "home-owner".to_owned(),
        format!("a11201{:012x}ffffffff000000", 4_u64),
    ));
    let recs: Vec<Value> = (30..42_u64).map(common::tmdb_movie_hit).collect();
    {
        let mut map = couch.upstream.custom_tmdb_recs.lock().unwrap();
        map.insert("movie-1".to_owned(), recs.clone());
        map.insert("movie-2".to_owned(), recs);
    }

    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    // Dislike 8 of the 12 personal recommendations (30..38, leaving 4 >= 4 personal) ->
    // popular/fillers fill the general half so for_you stays populated with zero disliked titles!
    for num in 30..38_u64 {
        assert_eq!(
            device
                .send(
                    "PUT",
                    &format!("/api/dislike/movie-{num}?profile=home"),
                    Some(r#"{"on":true}"#),
                )
                .status,
            200
        );
    }
    let after_dislikes = device.page("/api/home?profile=home");
    let for_you = after_dislikes["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "for_you")
        .expect("for_you must stay populated when >= 4 personal items remain");
    let fy_titles = for_you["titles"].as_array().unwrap();
    assert!(
        fy_titles.len() >= 8,
        "expected >= 8 titles in for_you, got {}",
        fy_titles.len()
    );
    for num in 30..38_u64 {
        let disliked = format!("movie-{num}");
        assert!(
            fy_titles
                .iter()
                .all(|val| val.as_str() != Some(disliked.as_str())),
            "disliked {disliked} leaked into for_you"
        );
    }
    // Disliking the remaining personal titles drops personal below 4 -> for_you skips silently (#54).
    for num in 38..42_u64 {
        assert_eq!(
            device
                .send(
                    "PUT",
                    &format!("/api/dislike/movie-{num}?profile=home"),
                    Some(r#"{"on":true}"#),
                )
                .status,
            200
        );
    }
    let after_all_disliked = device.page("/api/home?profile=home");
    assert!(
        after_all_disliked["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["id"] != "for_you"),
        "for_you must be skipped silently when fewer than 4 personal titles remain"
    );

    // Timing comparison: 0 dislikes vs 200 dislikes (local row rebuild + GET /api/home).
    let profile = couch
        .refresher
        .library
        .profiles_of("home")
        .unwrap()
        .into_iter()
        .find(|prof| prof.id == "home")
        .unwrap();
    couch
        .refresher
        .library
        .keep
        .forget_disliked_for_profile("home")
        .unwrap();
    couch
        .refresher
        .library
        .rebuild_rows_local(&profile)
        .unwrap();

    let runs = 20_u32;
    let start_zero_rebuild = std::time::Instant::now();
    for _ in 0..runs {
        couch
            .refresher
            .library
            .rebuild_rows_local(&profile)
            .unwrap();
    }
    let zero_rebuild_ms = start_zero_rebuild.elapsed().as_secs_f64() * 1000.0 / f64::from(runs);

    let start_zero_home = std::time::Instant::now();
    for _ in 0..runs {
        device.page("/api/home?profile=home");
    }
    let zero_home_ms = start_zero_home.elapsed().as_secs_f64() * 1000.0 / f64::from(runs);

    for num in 30..230_u64 {
        couch
            .refresher
            .library
            .keep
            .set_disliked("home", "home", &format!("movie-{num}"), true)
            .unwrap();
    }
    couch
        .refresher
        .library
        .rebuild_rows_local(&profile)
        .unwrap();

    let start_200_rebuild = std::time::Instant::now();
    for _ in 0..runs {
        couch
            .refresher
            .library
            .rebuild_rows_local(&profile)
            .unwrap();
    }
    let d200_rebuild_ms = start_200_rebuild.elapsed().as_secs_f64() * 1000.0 / f64::from(runs);

    let start_200_home = std::time::Instant::now();
    for _ in 0..runs {
        device.page("/api/home?profile=home");
    }
    let d200_home_ms = start_200_home.elapsed().as_secs_f64() * 1000.0 / f64::from(runs);

    eprintln!(
        "TIMING_BENCH: rebuild_rows_local 0_dislikes={zero_rebuild_ms:.2}ms 200_dislikes={d200_rebuild_ms:.2}ms | GET /api/home 0_dislikes={zero_home_ms:.2}ms 200_dislikes={d200_home_ms:.2}ms"
    );
    assert!(
        d200_rebuild_ms < (zero_rebuild_ms * 3.0).max(25.0),
        "200 dislikes rebuild too slow: 0={zero_rebuild_ms:.2}ms 200={d200_rebuild_ms:.2}ms"
    );
    assert!(
        d200_home_ms < (zero_home_ms * 3.0).max(25.0),
        "200 dislikes /api/home too slow: 0={zero_home_ms:.2}ms 200={d200_home_ms:.2}ms"
    );
}

#[test]
fn disliked_half_watched_saved_title_stays_in_cw_saved_search_and_leaves_all_suggestions() {
    let couch = Couch::start();
    // Put movie-4 into recommendations and trending too, to prove it is still barred from every suggestion!
    let mut recs: Vec<Value> = vec![common::tmdb_movie_hit(4)];
    recs.extend((30..65_u64).map(common::tmdb_movie_hit));
    {
        let mut map = couch.upstream.custom_tmdb_recs.lock().unwrap();
        map.insert("movie-1".to_owned(), recs.clone());
        map.insert("movie-2".to_owned(), recs.clone());
        map.insert("movie-3".to_owned(), recs.clone());
    }
    *couch.upstream.custom_tmdb_trending.lock().unwrap() = Some(recs);
    *couch.upstream.custom_tmdb_search.lock().unwrap() =
        Some(vec![common::tmdb_movie_hit(4), common::tmdb_movie_hit(60)]);

    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    // One profile (`home`), one title (`movie-4`): half-watched (40% in default fixture), saved, AND disliked!
    assert_eq!(
        device
            .send("PUT", "/api/saved/movie-4?profile=home", None)
            .status,
        200
    );
    assert_eq!(
        device
            .send(
                "PUT",
                "/api/dislike/movie-4?profile=home",
                Some(r#"{"on":true}"#),
            )
            .status,
        200
    );

    // 1. Continue watching: YES, with is_disliked=true; CW hero allowed (never Pick hero / featured);
    //    every other row on /api/home: NO.
    let home = device.page("/api/home?profile=home");
    let rows = home["rows"].as_array().unwrap();
    let cw_row = rows
        .iter()
        .find(|row| row["id"] == "continue")
        .expect("continue watching row must exist");
    assert!(
        cw_row["titles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|val| val.as_str() == Some("movie-4")),
        "half-watched+saved+disliked movie-4 must be in continue watching"
    );
    assert_eq!(home["titles"]["movie-4"]["is_disliked"], true);
    if home["hero"]["id"] == "movie-4" {
        assert_eq!(home["hero"]["from"], "continue");
    }
    assert!(
        home["featured"]
            .as_array()
            .unwrap()
            .iter()
            .all(|val| val.as_str() != Some("movie-4")),
        "disliked title must never appear in featured"
    );
    assert!(rows.len() >= 3, "expected suggestion rows alongside CW");
    for row in rows {
        if row["id"] == "continue" {
            continue;
        }
        assert_ne!(row["id"], "because-movie-4");
        assert!(
            row["titles"]
                .as_array()
                .unwrap()
                .iter()
                .all(|val| val.as_str() != Some("movie-4")),
            "disliked movie-4 must not appear in suggestion row {}",
            row["id"]
        );
    }

    // 2. Saved: YES, in its normal section (`list_started`) with is_disliked=true.
    let saved = device.page("/api/saved?profile=home");
    assert!(
        saved["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == "list_started"
                && row["titles"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|val| val.as_str() == Some("movie-4"))),
        "half-watched+saved+disliked movie-4 must stay in /api/saved: {saved}"
    );
    assert_eq!(saved["titles"]["movie-4"]["is_disliked"], true);

    // 3. /api/pick: NO over 50 pulls!
    for pull in 0..50 {
        let pick = device.page("/api/pick?profile=home");
        assert!(
            pick["picks"]
                .as_array()
                .unwrap()
                .iter()
                .all(|val| val.as_str() != Some("movie-4")),
            "disliked movie-4 leaked into /api/pick on pull {pull}"
        );
    }

    // 4. Browse search (no `q`): NO; typed search (`q=...`): YES!
    let browse = device.page("/api/search?profile=home");
    for row in browse["rows"].as_array().unwrap() {
        assert!(
            row["titles"]
                .as_array()
                .unwrap()
                .iter()
                .all(|val| val.as_str() != Some("movie-4")),
            "disliked movie-4 must not appear in browse search without q"
        );
    }
    let typed = device.page("/api/search?profile=home&q=Movie%204");
    assert!(
        typed["rows"][0]["titles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|val| val.as_str() == Some("movie-4")),
        "typed search must still find disliked movie-4: {typed}"
    );
    assert_eq!(typed["titles"]["movie-4"]["is_disliked"], true);

    // 5. /api/why: continue row explains movie-4 normally (not "disliked"), while ignored_history marks it "disliked".
    let why = device.page("/api/why?profile=home");
    let cw_why = why["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "continue")
        .unwrap();
    assert!(
        cw_why["placed"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == "movie-4")
    );
    assert!(
        !cw_why["rejected"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == "movie-4" && item["reason"] == "disliked")
    );
    assert!(
        why["ignored_history"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == "movie-4" && item["reason"] == "disliked")
    );
}

#[test]
fn longer_rows_paging_preserves_home_order_across_rebuilds_and_caps_at_120() {
    let couch = Couch::start();
    // Seed 5 finished movies so 40% cap + rich pools are active, and pre-cache 260 movies in store
    // so the extended pools reach the 120-item ceiling with zero extra TMDB detail calls.
    let now = couch::store::now_ms();
    let mut history_rows = Vec::new();
    for seed in 1..=5_u64 {
        let mut item = common::movie_item(seed);
        item["UserData"] = json!({ "Played": true, "PlayCount": 1 });
        history_rows.push(json!({
            "played": true,
            "playCount": 1,
            "positionMs": 0,
            "durationMs": 6_000_000,
            "lastPlayedAt": now - i64::try_from(seed).unwrap() * 86_400_000,
            "item": item,
        }));
    }
    couch
        .upstream
        .override_history
        .lock()
        .unwrap()
        .insert("home-owner".to_owned(), history_rows);

    let mut trending_hits = Vec::new();
    for seed in 1..=5_u64 {
        let mut seed_recs = Vec::new();
        for offset in 0..45_u64 {
            let num = seed * 100 + offset;
            let hit = common::tmdb_movie_hit(num);
            seed_recs.push(hit.clone());
            trending_hits.push(hit);
            let title = couch::title::Title {
                id: couch::title::TitleId::tmdb(couch::title::Kind::Movie, num),
                kind: couch::title::Kind::Movie,
                name: format!("Movie {num}"),
                original_name: None,
                has_original_name: true,
                year: Some("2024".to_owned()),
                last_year: None,
                released: Some("2024-06-15".to_owned()),
                home_release: Some("2024-06-15".to_owned()),
                has_release_info: true,
                has_genre_keywords: true,
                status: Some("Released".to_owned()),
                genres: vec!["drama".to_owned()],
                minutes: Some(105),
                seasons: Vec::new(),
                synopsis: format!("Overview {num}."),
                cast: Vec::new(),
                directors: Vec::new(),
                trailer: None,
                imdb_id: None,
                collection: None,
                language: Some("en".to_owned()),
                popularity: 80.0 - (offset as f64) * 0.5,
                vote_average: 7.8,
                vote_count: 500,
                has_providers_info: true,
                provider_countries: vec!["NL".to_owned()],
                art: couch::title::Art {
                    clean: Some(format!("bg{num}.jpg")),
                    titled: None,
                    poster: Some(format!("p{num}.jpg")),
                    logo: None,
                },
            };
            couch
                .refresher
                .library
                .store
                .save_title(&couch::tmdb::Fetched {
                    title,
                    texts: std::collections::BTreeMap::new(),
                })
                .unwrap();
        }
        couch
            .upstream
            .custom_tmdb_recs
            .lock()
            .unwrap()
            .insert(format!("movie-{seed}"), seed_recs);
    }
    *couch.upstream.custom_tmdb_trending.lock().unwrap() = Some(trending_hits);

    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    // 1. Home before paging vs after paging must be identical for the same input and clock.
    let home_before = device.page("/api/home?profile=home");
    let home_for_you: Vec<String> = home_before["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "for_you")
        .expect("for_you row")["titles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|val| val.as_str().unwrap().to_owned())
        .collect();
    assert!(home_for_you.len() >= 18);

    // 2. Zero TMDB calls while paging cached rows!
    let tmdb_before = couch.upstream.tmdb_asked().len();

    // 3. First page (`after=0`) starts with the exact home row in the exact same order, and card shape matches home!
    let page0 = device.page("/api/row/for_you?profile=home&after=0");
    let page0_titles = page0["titles"].as_array().unwrap();
    assert_eq!(page0_titles.len(), 24);
    assert_eq!(page0["is_end"], false);
    let page0_ids: Vec<String> = page0_titles
        .iter()
        .map(|card| card["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        &page0_ids[..home_for_you.len()],
        home_for_you.as_slice(),
        "first N titles of /api/row must exactly match /api/home"
    );
    // Card shape matches home's card for the same title (+ id).
    let first_id = &home_for_you[0];
    let home_card = &home_before["titles"][first_id];
    let row_card = &page0_titles[0];
    assert_eq!(row_card["id"], *first_id);
    assert_eq!(row_card["kind"], home_card["kind"]);
    assert_eq!(row_card["name"], home_card["name"]);
    assert_eq!(row_card["year"], home_card["year"]);
    assert_eq!(row_card["art"], home_card["art"]);
    assert_eq!(row_card["is_out"], home_card["is_out"]);

    // 4. Walk `for_you` all the way to the end: <= 24 per page, no duplicates, capped at 120!
    let mut all_for_you = home_for_you.clone();
    let mut after = home_for_you.len();
    loop {
        let page = device.page(&format!("/api/row/for_you?profile=home&after={after}"));
        let cards = page["titles"].as_array().unwrap();
        assert!(cards.len() <= 24);
        for card in cards {
            let id = card["id"].as_str().unwrap().to_owned();
            assert!(
                !all_for_you.contains(&id),
                "duplicate {id} while paging for_you at after={after}"
            );
            all_for_you.push(id);
        }
        after = all_for_you.len();
        if page["is_end"] == true {
            break;
        }
        assert!(!cards.is_empty(), "non-end page must not be empty");
    }
    assert_eq!(all_for_you.len(), 120, "for_you must cap cleanly at 120");
    let past_end = device.page("/api/row/for_you?profile=home&after=120");
    assert!(past_end["titles"].as_array().unwrap().is_empty());
    assert_eq!(past_end["is_end"], true);

    // 5. Short row (`continue`, `because-movie-1`) stops naturally with `is_end: true`.
    let cont_page = device.page("/api/row/continue?profile=home&after=0");
    assert_eq!(cont_page["is_end"], true);
    assert!(!cont_page["titles"].as_array().unwrap().is_empty());
    let because_row = home_before["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| {
            row["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("because-"))
        })
        .expect("expected a because-* row");
    let because_key = because_row["id"].as_str().unwrap();
    let because_home_ids: Vec<&str> = because_row["titles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|val| val.as_str().unwrap())
        .collect();
    let mut because_all = Vec::new();
    let mut b_after = 0;
    loop {
        let page = device.page(&format!(
            "/api/row/{because_key}?profile=home&after={b_after}"
        ));
        let cards = page["titles"].as_array().unwrap();
        for card in cards {
            because_all.push(card["id"].as_str().unwrap().to_owned());
        }
        b_after = because_all.len();
        if page["is_end"] == true {
            break;
        }
    }
    assert!(because_all.len() >= because_home_ids.len());
    assert!(because_all.len() < 120);
    for (idx, expected) in because_home_ids.iter().enumerate() {
        assert_eq!(because_all[idx], *expected);
    }

    // Zero TMDB requests were made for any of those cached row pages!
    assert_eq!(
        couch.upstream.tmdb_asked().len(),
        tmdb_before,
        "paging cached rows must not call TMDB"
    );

    // Home is still identical after paging!
    let home_after = device.page("/api/home?profile=home");
    assert_eq!(home_before["hero"], home_after["hero"]);
    assert_eq!(home_before["featured"], home_after["featured"]);
    assert_eq!(home_before["rows"], home_after["rows"]);
    assert_eq!(home_before["titles"], home_after["titles"]);

    // 6. Rebuild between two pages: pinned served_build preserves original build order!
    let mut builds = couch
        .refresher
        .library
        .row_builds("home")
        .unwrap()
        .expect("row_builds must exist");
    let original_build_id = builds.served_build.expect("home must pin served_build");
    let reversed_for_you: Vec<couch::title::TitleId> = all_for_you
        .iter()
        .rev()
        .map(|id| couch::title::TitleId::parse(id).unwrap())
        .collect();
    // Push 3 newer builds with reversed order; original_build_id remains pinned!
    for offset in 1..=3_i64 {
        let mut rows_map = std::collections::BTreeMap::new();
        rows_map.insert("for_you".to_owned(), reversed_for_you.clone());
        builds.builds.push(couch::library::RowBuild {
            id: original_build_id + offset,
            rows: rows_map,
        });
    }
    couch
        .refresher
        .library
        .store
        .save_part("home", couch::library::ROW_BUILDS, &builds)
        .unwrap();
    let after_rebuild = device.page(&format!(
        "/api/row/for_you?profile=home&after={}",
        home_for_you.len()
    ));
    let after_rebuild_ids: Vec<String> = after_rebuild["titles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|card| card["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        after_rebuild_ids,
        all_for_you[home_for_you.len()..home_for_you.len() + 24],
        "pinned build must keep serving the exact order shown on home across rebuilds"
    );

    // 7. When the old build IS GONE: fall back to the newest build without repeating any id in `seen`!
    let mut evicted_builds = couch::library::RowBuilds {
        served_build: Some(original_build_id), // points to a build that is now GONE
        builds: vec![couch::library::RowBuild {
            id: original_build_id + 10,
            rows: {
                let mut rows_map = std::collections::BTreeMap::new();
                // Put some of home_for_you at the VERY FRONT of the new build to verify dedupe!
                let mut mixed: Vec<couch::title::TitleId> = home_for_you
                    .iter()
                    .take(5)
                    .map(|id| couch::title::TitleId::parse(id).unwrap())
                    .collect();
                mixed.extend(reversed_for_you);
                rows_map.insert("for_you".to_owned(), mixed);
                rows_map
            },
        }],
    };
    evicted_builds.builds[0]
        .rows
        .get_mut("for_you")
        .unwrap()
        .truncate(120);
    couch
        .refresher
        .library
        .store
        .save_part("home", couch::library::ROW_BUILDS, &evicted_builds)
        .unwrap();
    let seen_csv = home_for_you.join(",");
    let fallback = device.page(&format!(
        "/api/row/for_you?profile=home&after={}&seen={seen_csv}",
        home_for_you.len()
    ));
    let fallback_ids: Vec<String> = fallback["titles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|card| card["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(fallback_ids.len(), 24);
    for id in &fallback_ids {
        assert!(
            !home_for_you.contains(id),
            "fallback build must not repeat seen title {id}"
        );
    }

    // 8. Genre row (`genre-drama`) matches /api/search?genre=drama and uses cache with zero TMDB calls once cached.
    let search_genre = device.page("/api/search?profile=home&genre=drama");
    let search_genre_ids: Vec<String> = search_genre["rows"][0]["titles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|val| val.as_str().unwrap().to_owned())
        .collect();
    let tmdb_after_search = couch.upstream.tmdb_asked().len();
    let genre_page = device.page("/api/row/genre-drama?profile=home&after=0");
    let genre_page_ids: Vec<String> = genre_page["titles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|card| card["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        couch.upstream.tmdb_asked().len(),
        tmdb_after_search,
        "cached genre row paging must not call TMDB"
    );
    let prefix_len = genre_page_ids.len().min(search_genre_ids.len());
    assert!(prefix_len > 0);
    assert_eq!(
        &genre_page_ids[..prefix_len],
        &search_genre_ids[..prefix_len]
    );

    // 9. Bad keys & invalid `seen` return 400 bad_request.
    for bad in [
        "/api/row/not_a_real_row?profile=home&after=0",
        "/api/row/genre-nonexistent?profile=home&after=0",
        "/api/row/because-bad?profile=home&after=0",
        "/api/row/for_you?profile=home&after=0&seen=not-a-title",
    ] {
        assert_eq!(device.send("GET", bad, None).status, 400, "{bad}");
    }
}

#[test]
fn profiles_keep_joined_emoji_and_rtl_while_admin_strips_them() {
    let couch = Couch::start();
    *couch.upstream.custom_home_users.lock().unwrap() = Some(vec![
        json!({ "Id": "home-eva", "Name": "Eva 👩‍💻", "aiostreams": { "profile": "" } }),
        json!({ "Id": "home-gezin", "Name": "Gezin 👨‍👩‍👧‍👦", "aiostreams": { "profile": "gezin" } }),
        json!({ "Id": "home-flag", "Name": "🏳️‍🌈", "aiostreams": { "profile": "flag" } }),
        json!({
            "Id": "home-rtl",
            "Name": "RTL \u{200F}123\u{200E}\u{200C}\u{061C}\x1b[31m\u{009b}31m\u{202E}\u{2066}\u{2069}ok",
            "aiostreams": { "profile": "rtl" }
        }),
    ]);
    couch.refresher.library.refresh_profiles("home").unwrap();

    let device = couch.connect("home");
    let profiles = device.page("/api/profiles");
    let names: Vec<String> = profiles["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        names.contains(&"Eva 👩‍💻".to_owned()),
        "missing Eva ZWJ: {names:?}"
    );
    assert!(
        names.contains(&"Gezin 👨‍👩‍👧‍👦".to_owned()),
        "missing Gezin ZWJ: {names:?}"
    );
    assert!(
        names.contains(&"🏳️‍🌈".to_owned()),
        "missing flag ZWJ: {names:?}"
    );

    let rtl = names
        .iter()
        .find(|name| name.starts_with("RTL "))
        .expect("missing RTL profile");
    for kept in ['\u{200F}', '\u{200E}', '\u{200C}', '\u{061C}'] {
        assert!(
            rtl.contains(kept),
            "display name lost U+{:04X}: {rtl:?}",
            u32::from(kept)
        );
    }
    for stripped in ['\x1b', '\u{009b}', '\u{202E}', '\u{2066}', '\u{2069}'] {
        assert!(
            !rtl.contains(stripped),
            "display name kept unsafe U+{:04X}: {rtl:?}",
            u32::from(stripped)
        );
    }

    // In `couch admin` terminal output, ZWJ/ZWNJ/RTL marks are still stripped.
    let eva_id = profiles["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "Eva 👩‍💻")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let play = device.send(
        "POST",
        &format!("/api/play/movie-20?profile={eva_id}"),
        Some("{}"),
    );
    assert_eq!(play.status, 200);
    couch.diary.flush();

    let mut admin_out = Vec::new();
    couch::admin::run(&couch.state_dir, &["plays", "--days", "7"], &mut admin_out).unwrap();
    let admin_text = String::from_utf8(admin_out).unwrap();
    assert!(admin_text.contains("Eva"), "{admin_text:?}");
    for gone in ['\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{061C}'] {
        assert!(
            !admin_text.contains(gone),
            "couch admin terminal output must still strip U+{:04X}: {admin_text:?}",
            u32::from(gone)
        );
    }
}

#[test]
fn parse_seen_caps_and_dislike_throttles_network_and_budget() {
    let couch = Couch::start();
    let device = couch.connect("home");
    let home = device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    // 1. `parse_seen` rejects > ROW_MAX_ITEMS comma-separated parts (including duplicates) and > 6,000 chars with 400.
    let dup_121 = vec!["movie-1"; couch::pages::ROW_MAX_ITEMS + 1].join(",");
    assert!(dup_121.len() < 6_000);
    assert_eq!(
        device
            .send(
                "GET",
                &format!("/api/row/for_you?profile=home&after=0&seen={dup_121}"),
                None
            )
            .status,
        400,
        "more than ROW_MAX_ITEMS duplicate seen parts must return 400"
    );
    let over_6000 = format!("movie-1{}", "+".repeat(6_000));
    assert_eq!(
        device
            .send(
                "GET",
                &format!("/api/row/for_you?profile=home&after=0&seen={over_6000}"),
                None
            )
            .status,
        400,
        "seen over 6,000 chars must return 400"
    );
    let dup_120 = vec!["movie-1"; couch::pages::ROW_MAX_ITEMS].join(",");
    assert_eq!(
        device
            .send(
                "GET",
                &format!("/api/row/for_you?profile=home&after=0&seen={dup_120}"),
                None
            )
            .status,
        200,
        "exactly ROW_MAX_ITEMS seen parts should succeed"
    );

    // 2. `set_dislike`: local rebuild removes the title immediately, while the network rebuild uses the 1/min gate.
    let for_you: Vec<String> = home["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "for_you")
        .unwrap()["titles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|val| val.as_str().unwrap().to_owned())
        .collect();
    assert!(
        for_you.len() >= 2,
        "need at least 2 for_you items: {for_you:?}"
    );
    let first_id = for_you[0].clone();
    let second_id = for_you[1].clone();

    let clear_trending = || {
        let conn =
            rusqlite::Connection::open(couch.state_dir.join(couch::server::CACHE_FILE)).unwrap();
        conn.execute(
            "DELETE FROM outside_link WHERE outside_id = 'tmdb:trending:week'",
            [],
        )
        .unwrap();
    };
    let trending_hits = || {
        couch
            .upstream
            .tmdb_asked()
            .iter()
            .filter(|req| req.contains("/3/trending/"))
            .count()
    };

    clear_trending();
    let trending_before_first = trending_hits();
    assert_eq!(
        device
            .send(
                "PUT",
                &format!("/api/dislike/{first_id}?profile=home"),
                Some(r#"{"on":true}"#)
            )
            .status,
        200
    );
    // First dislike within the minute is allowed to run the background network rebuild.
    let mut first_rebuilt = false;
    for _ in 0..40 {
        if trending_hits() > trending_before_first {
            first_rebuilt = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(
        first_rebuilt,
        "first dislike should run the background network rebuild"
    );

    // Clear the trending cache again; a second dislike right away must still remove the title locally
    // at once, while throttling the network rebuild through `rebuild_rows_soon`.
    clear_trending();
    let trending_before_second = trending_hits();

    assert_eq!(
        device
            .send(
                "PUT",
                &format!("/api/dislike/{second_id}?profile=home"),
                Some(r#"{"on":true}"#)
            )
            .status,
        200
    );
    // Local rebuild must remove `second_id` from `/api/home` immediately!
    let home_after = device.page("/api/home?profile=home");
    let after_ids: Vec<&str> = home_after["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "for_you")
        .unwrap()["titles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|val| val.as_str().unwrap())
        .collect();
    assert!(
        !after_ids.contains(&second_id.as_str()),
        "second disliked title must disappear immediately via local rebuild"
    );
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        trending_hits(),
        trending_before_second,
        "second set_dislike within a minute must throttle the network rebuild"
    );

    // 3. Unknown title detail fetches are gated by the household search budget (30/min),
    //    yet all dislikes are still saved even when budget is spent.
    let mut fetched_prefix = 0_usize;
    for num in 9_999_001_u64..=9_999_035 {
        let rep = device.send(
            "PUT",
            &format!("/api/dislike/movie-{num}?profile=home"),
            Some(r#"{"on":true}"#),
        );
        assert_eq!(rep.status, 200, "movie-{num}: {}", rep.text());
        assert_eq!(rep.json()["is_disliked"], true);
        assert!(
            couch
                .refresher
                .library
                .keep
                .is_disliked("home", &format!("movie-{num}"))
                .unwrap(),
            "dislike must still be saved even without search budget: movie-{num}"
        );
    }
    std::thread::sleep(Duration::from_millis(400));
    for req in couch.upstream.tmdb_asked() {
        if req.contains("/3/movie/99990") {
            fetched_prefix += 1;
        }
    }
    assert!(
        fetched_prefix <= 30,
        "unknown disliked title fetches must stay within household 30/min search budget (got {fetched_prefix})"
    );
    assert!(
        fetched_prefix > 0,
        "initial unknown disliked titles within budget should still fetch details"
    );
}

#[test]
fn rows_are_filled_only_with_titles_many_people_voted_for() {
    let couch = Couch::start();
    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");
    let best_rated: Vec<String> = couch
        .upstream
        .tmdb_asked()
        .into_iter()
        .filter(|asked| asked.contains("/discover/") && asked.contains("vote_average.desc"))
        .collect();
    assert!(!best_rated.is_empty());
    for asked in best_rated {
        assert!(asked.contains("vote_count.gte=1500"), "{asked}");
    }
}

#[test]
fn r27_no_six_hour_rebuild_and_play_since_build_rebuilds() {
    let couch = Couch::start();
    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    let initial_rows = couch.refresher.library.rows("home").unwrap().unwrap();
    let initial_build_id = initial_rows.body.build_id;
    assert!(initial_rows.body.is_current());

    // 1. Backdate stored rows by 8 hours (same UTC day, current rules, no play since build):
    //    `tick()` must NOT rebuild rows every 6 hours any more.
    let now = couch::store::now_ms();
    {
        let conn = rusqlite::Connection::open(couch.state_dir.join("couch.db")).unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        conn.execute(
            "UPDATE profile_part SET made_at = ?1 WHERE profile_id = 'home' AND part = 'rows'",
            rusqlite::params![now - 8 * 3_600_000],
        )
        .unwrap();
    }
    couch.refresher.tick().unwrap();
    let after_tick = couch.refresher.library.rows("home").unwrap().unwrap();
    assert_eq!(
        after_tick.body.build_id, initial_build_id,
        "rows must not rebuild automatically after 6+ hours when nothing changed"
    );

    // 2. Record a play in play_log newer than the last build, then open the app (`GET /api/home`)
    //    -> triggers a rebuild and advances `build_id`.
    couch
        .refresher
        .library
        .keep
        .record_play_start(
            "play-r27-trigger",
            "home",
            "movie-1",
            Some("for_you"),
            Some(0),
            now + 10_000,
        )
        .unwrap();
    device.page("/api/home?profile=home");
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let current = couch.refresher.library.rows("home").unwrap().unwrap();
        if current.body.build_id > initial_build_id {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let after_play = couch.refresher.library.rows("home").unwrap().unwrap();
    assert!(
        after_play.body.build_id > initial_build_id,
        "opening the app after a play since the last build must rebuild rows"
    );
}

#[test]
fn r27_day_rollover_local_rebuild_under_100ms_with_2000_cached_titles_and_open_page_stays_pinned() {
    let couch = Couch::start();
    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    let profile = couch
        .refresher
        .profiles("home")
        .unwrap()
        .into_iter()
        .find(|person| person.id == "home")
        .unwrap();

    // Populate 2000 cached titles in couch.db (1000 movies + 1000 series) and link them into
    // cached TMDB lists so `rebuild_rows_local` reads and scores across all 2000 cached titles.
    let mut rec_hits = Vec::new();
    let mut pop_hits = Vec::new();
    let mut movie_fill_hits = Vec::new();
    let mut series_fill_hits = Vec::new();
    for idx in 0..1000_u64 {
        let m_num = 2000 + idx;
        let m_id = couch::title::TitleId::tmdb(couch::title::Kind::Movie, m_num);
        let m_title = couch::title::Title {
            id: m_id.clone(),
            kind: couch::title::Kind::Movie,
            name: format!("Cached Film {m_num}"),
            original_name: None,
            has_original_name: true,
            imdb_id: None,
            year: Some("2024".to_owned()),
            last_year: None,
            released: Some("2024-06-01".to_owned()),
            home_release: Some("2024-06-01".to_owned()),
            collection: None,
            has_release_info: true,
            has_genre_keywords: true,
            minutes: Some(105),
            genres: vec!["drama".to_owned()],
            synopsis: "Cached synopsis.".to_owned(),
            cast: Vec::new(),
            directors: vec![format!("Director {}", idx % 80)],
            popularity: 10.0 + (idx % 100) as f64,
            vote_average: 6.5 + (idx % 20) as f64 * 0.1,
            vote_count: 500,
            status: Some("Released".to_owned()),
            has_providers_info: true,
            provider_countries: vec!["NL".to_owned()],
            trailer: None,
            language: Some("en".to_owned()),
            seasons: Vec::new(),
            art: couch::title::Art {
                clean: Some(format!("bg{m_num}.jpg")),
                titled: None,
                poster: Some(format!("p{m_num}.jpg")),
                logo: None,
            },
        };
        couch
            .refresher
            .library
            .store
            .save_title(&couch::tmdb::Fetched {
                title: m_title,
                texts: std::collections::BTreeMap::new(),
            })
            .unwrap();
        let m_hit = couch::tmdb::TmdbHit {
            id: m_id,
            kind: couch::title::Kind::Movie,
            name: format!("Cached Film {m_num}"),
            released: Some("2024-06-01".to_owned()),
            genres: vec!["drama".to_owned()],
            vote_average: 6.5 + (idx % 20) as f64 * 0.1,
            vote_count: 500,
            popularity: 10.0 + (idx % 100) as f64,
            adult: false,
            has_poster: true,
            has_backdrop: true,
        };
        if idx < 40 {
            rec_hits.push(m_hit.clone());
        }
        if idx < 500 {
            pop_hits.push(m_hit);
        } else {
            movie_fill_hits.push(m_hit);
        }

        let s_num = 2000 + idx;
        let s_id = couch::title::TitleId::tmdb(couch::title::Kind::Series, s_num);
        let s_title = couch::title::Title {
            id: s_id.clone(),
            kind: couch::title::Kind::Series,
            name: format!("Cached Show {s_num}"),
            original_name: None,
            has_original_name: true,
            imdb_id: None,
            year: Some("2024".to_owned()),
            last_year: None,
            released: Some("2024-06-01".to_owned()),
            home_release: Some("2024-06-01".to_owned()),
            collection: None,
            has_release_info: true,
            has_genre_keywords: true,
            minutes: Some(45),
            genres: vec!["drama".to_owned()],
            synopsis: "Cached series.".to_owned(),
            cast: Vec::new(),
            directors: vec![format!("Creator {}", idx % 80)],
            popularity: 10.0 + (idx % 100) as f64,
            vote_average: 6.5 + (idx % 20) as f64 * 0.1,
            vote_count: 400,
            status: Some("Returning Series".to_owned()),
            has_providers_info: true,
            provider_countries: vec!["NL".to_owned()],
            trailer: None,
            language: Some("en".to_owned()),
            seasons: vec![couch::title::SeasonSize {
                number: 1,
                episodes: 8,
                total_episodes: Some(8),
            }],
            art: couch::title::Art {
                clean: Some(format!("sbg{s_num}.jpg")),
                titled: None,
                poster: Some(format!("sp{s_num}.jpg")),
                logo: None,
            },
        };
        couch
            .refresher
            .library
            .store
            .save_title(&couch::tmdb::Fetched {
                title: s_title,
                texts: std::collections::BTreeMap::new(),
            })
            .unwrap();
        let s_hit = couch::tmdb::TmdbHit {
            id: s_id,
            kind: couch::title::Kind::Series,
            name: format!("Cached Show {s_num}"),
            released: Some("2024-06-01".to_owned()),
            genres: vec!["drama".to_owned()],
            vote_average: 6.5 + (idx % 20) as f64 * 0.1,
            vote_count: 400,
            popularity: 10.0 + (idx % 100) as f64,
            adult: false,
            has_poster: true,
            has_backdrop: true,
        };
        if idx < 500 {
            pop_hits.push(s_hit);
        } else {
            series_fill_hits.push(s_hit);
        }
    }
    couch
        .refresher
        .library
        .store
        .save_outside_link("tmdb:rec:movie-1:p1", &rec_hits)
        .unwrap();
    couch
        .refresher
        .library
        .store
        .save_outside_link("tmdb:trending:week", &pop_hits)
        .unwrap();
    couch
        .refresher
        .library
        .store
        .save_outside_link("tmdb:discover:filler:movie:all:1500", &movie_fill_hits)
        .unwrap();
    couch
        .refresher
        .library
        .store
        .save_outside_link("tmdb:discover:filler:series:all:1500", &series_fill_hits)
        .unwrap();
    // Flush the 2000-title setup WAL writes before timing so measurement reflects a steady-state
    // cache rather than an autocheckpoint triggered by seeding 2000 test rows.
    {
        let conn = rusqlite::Connection::open(couch.state_dir.join("couch.db")).unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
    }

    // Measure `rebuild_rows_local` directly over 2000 cached titles: must be < 100 ms.
    let started = Instant::now();
    couch
        .refresher
        .library
        .rebuild_rows_local(&profile)
        .unwrap();
    let local_ms = started.elapsed();
    eprintln!(
        "r27 local rebuild with 2000 cached titles: {:.2} ms",
        local_ms.as_secs_f64() * 1000.0
    );
    assert!(
        local_ms < Duration::from_millis(100),
        "local rebuild with 2000 cached titles took {local_ms:?} (>= 100 ms)"
    );

    // Simulate yesterday's build pinned on screen (`built_day = yesterday`, distinctive `for_you` prefix).
    let today = couch::library::day_of(couch::store::now_ms());
    let yesterday = recommender::Date::parse(&today)
        .unwrap()
        .subtract_days(1)
        .to_iso();
    let mut yest_rows = couch.refresher.library.rows("home").unwrap().unwrap().body;
    let yest_build_id = yest_rows.build_id;
    yest_rows.built_day = yesterday.clone();
    if let Some(why) = &mut yest_rows.why {
        why.date = yesterday.clone();
    }
    couch
        .refresher
        .library
        .store
        .save_part("home", couch::library::ROWS, &yest_rows)
        .unwrap();
    couch
        .refresher
        .library
        .mark_served_build("home", yest_build_id)
        .unwrap();
    let yest_row_before = device.page("/api/row/for_you?profile=home&after=0");
    let yest_ids_before: Vec<String> = yest_row_before["titles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|card| card["id"].as_str().unwrap().to_owned())
        .collect();

    // Pause TMDB (`DOWN`) so any synchronous network call during day rollover would fail or stall.
    couch
        .upstream
        .tmdb_mode
        .store(common::DOWN, Ordering::SeqCst);
    let tmdb_before_home = couch.upstream.tmdb_asked().len();

    // 1. Someone still looking at yesterday's page scrolls a row -> does NOT rebuild or change under their hands!
    let still_open_row = device.page("/api/row/for_you?profile=home&after=0");
    let still_open_ids: Vec<String> = still_open_row["titles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|card| card["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(still_open_ids, yest_ids_before);
    assert_eq!(
        couch
            .refresher
            .library
            .rows("home")
            .unwrap()
            .unwrap()
            .body
            .built_day,
        yesterday,
        "scrolling an already-open row must not trigger a day-rollover rebuild"
    );

    // 2. Now somebody opens the app (`GET /api/home`) on the new day -> instant local rebuild BEFORE
    //    answering (zero network wait!), returning today's order at once!
    let t_home = Instant::now();
    let today_home = device.page("/api/home?profile=home");
    let home_elapsed = t_home.elapsed();
    assert_eq!(today_home["has_all_rows"], true);
    let local_rows = couch.refresher.library.rows("home").unwrap().unwrap().body;
    assert_eq!(local_rows.built_day, today);
    assert!(local_rows.build_id > yest_build_id);
    assert!(
        home_elapsed < Duration::from_millis(500),
        "day-rollover /api/home should answer immediately via local rebuild, took {home_elapsed:?}"
    );
    let pinned_local_build = couch
        .refresher
        .library
        .row_builds("home")
        .unwrap()
        .unwrap()
        .served_build;
    assert_eq!(pinned_local_build, Some(local_rows.build_id));

    // 3. Re-enable TMDB so the network half can complete in the background; confirm an already-open
    //    row page keeps paging from the pinned local build without changing under the user's hands!
    couch
        .upstream
        .tmdb_mode
        .store(common::FINE, Ordering::SeqCst);
    let home_fy_ids: Vec<String> = words(&row(&today_home, "for_you").unwrap()["titles"]);
    couch.refresher.library.build_rows(&profile, true).unwrap();
    let net_rows = couch.refresher.library.rows("home").unwrap().unwrap().body;
    assert!(net_rows.build_id > local_rows.build_id);
    assert_eq!(
        couch
            .refresher
            .library
            .row_builds("home")
            .unwrap()
            .unwrap()
            .served_build,
        Some(local_rows.build_id),
        "background network rebuild must not unpin the served build"
    );
    let paged_row = device.page("/api/row/for_you?profile=home&after=0");
    let paged_ids: Vec<String> = paged_row["titles"]
        .as_array()
        .unwrap()
        .iter()
        .take(home_fy_ids.len())
        .map(|card| card["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        paged_ids, home_fy_ids,
        "an open page must not change under the viewer's hands after the background network rebuild"
    );
    let _ = tmdb_before_home;
}

#[test]
fn r29_seed_recommendations_page_1_uses_combined_call_when_missing_or_stale_and_separate_when_fresh()
 {
    let couch = Couch::start();
    let now = couch::store::now_ms();

    // Single watched seed: movie-1 finished 70d ago (weight ~0.67 < 0.75 so NO page 2, >= 10 recs so
    // NO /similar, no collection) and NO resume items so call counts for movie-1 are exact!
    couch.upstream.override_history.lock().unwrap().insert(
        "home-owner".to_owned(),
        vec![json!({
            "played": true,
            "playCount": 1,
            "positionMs": 0,
            "durationMs": 6_000_000,
            "lastPlayedAt": now - 70 * 86_400_000,
            "item": common::movie_item(1),
        })],
    );
    couch.upstream.cleared_resume.lock().unwrap().insert((
        "home-owner".to_owned(),
        format!("a11201{:012x}ffffffff000000", 4_u64),
    ));
    couch
        .upstream
        .favorites
        .lock()
        .unwrap()
        .insert("home-owner".to_owned(), Vec::new());

    let profile = couch
        .refresher
        .profiles("home")
        .unwrap()
        .into_iter()
        .find(|person| person.id == "home")
        .unwrap();

    let count_movie1_calls = || -> (usize, usize, usize) {
        let asked = couch.upstream.tmdb_asked();
        let details_with_recs = asked
            .iter()
            .filter(|req| req.contains("/3/movie/1?") && req.contains("recommendations"))
            .count();
        let details_plain = asked
            .iter()
            .filter(|req| req.contains("/3/movie/1?") && !req.contains("recommendations"))
            .count();
        let separate_recs = asked
            .iter()
            .filter(|req| req.contains("/3/movie/1/recommendations"))
            .count();
        (details_with_recs, details_plain, separate_recs)
    };

    // 1. Missing details: refresh_watch + build_rows makes EXACTLY 1 combined call and 0 separate rec calls.
    couch.upstream.tmdb_asked.lock().unwrap().clear();
    couch
        .refresher
        .library
        .refresh_watch(&profile, "en")
        .unwrap();
    couch.refresher.library.build_rows(&profile, true).unwrap();
    assert_eq!(
        count_movie1_calls(),
        (1, 0, 0),
        "missing seed details must use 1 combined details+recommendations call: {:?}",
        couch.upstream.tmdb_asked()
    );

    // 2. Fresh details in cache, expired page-1 recommendations -> 0 details calls, 1 separate rec call.
    couch.upstream.tmdb_asked.lock().unwrap().clear();
    {
        let conn = rusqlite::Connection::open(couch.state_dir.join("couch.db")).unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        conn.execute(
            "DELETE FROM outside_link WHERE outside_id = 'tmdb:rec:movie-1:p1'",
            [],
        )
        .unwrap();
    }
    couch.refresher.library.build_rows(&profile, true).unwrap();
    assert_eq!(
        count_movie1_calls(),
        (0, 0, 1),
        "fresh seed details must use the separate /recommendations?page=1 call: {:?}",
        couch.upstream.tmdb_asked()
    );

    // 3. Stale details (> 30d old) and expired page-1 recommendations -> 1 combined call, 0 separate calls.
    couch.upstream.tmdb_asked.lock().unwrap().clear();
    {
        let conn = rusqlite::Connection::open(couch.state_dir.join("couch.db")).unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        conn.execute(
            "UPDATE title SET read_at = ?1 WHERE id = 'movie-1'",
            rusqlite::params![now - 35 * 86_400_000],
        )
        .unwrap();
        conn.execute(
            "DELETE FROM outside_link WHERE outside_id = 'tmdb:rec:movie-1:p1'",
            [],
        )
        .unwrap();
    }
    couch.refresher.library.build_rows(&profile, true).unwrap();
    assert_eq!(
        count_movie1_calls(),
        (1, 0, 0),
        "stale seed details must use 1 combined details+recommendations call: {:?}",
        couch.upstream.tmdb_asked()
    );

    // 4. Both fresh -> 0 calls at all!
    couch.upstream.tmdb_asked.lock().unwrap().clear();
    couch.refresher.library.build_rows(&profile, true).unwrap();
    assert_eq!(count_movie1_calls(), (0, 0, 0));
}

#[test]
fn r86_two_percent_never_cached_movie_leaves_home_saved_pick_why_and_similar_identical() {
    let couch = Couch::start();
    let device = couch.connect("home");
    let now = couch::store::now_ms();

    // Use 4 finished movies watched 400 days ago (all at the exact 0.25 recency floor so scores
    // have zero millisecond wall-clock drift between builds).
    let base_history: Vec<Value> = (1..=4_u64)
        .map(|num| {
            json!({
                "played": true,
                "playCount": 1,
                "positionMs": 0,
                "durationMs": 6_000_000,
                "lastPlayedAt": now - 400 * 86_400_000 - i64::try_from(num).unwrap() * 10_000,
                "item": common::movie_item(num),
            })
        })
        .collect();
    couch
        .upstream
        .override_history
        .lock()
        .unwrap()
        .insert("home-owner".to_owned(), base_history);
    couch.upstream.cleared_resume.lock().unwrap().insert((
        "home-owner".to_owned(),
        format!("a11201{:012x}ffffffff000000", 4_u64),
    ));

    // Movie 87: NEVER in cache before (outside 1..=4, rotated_movie_recs 30..75, and discover
    // 100..130), extreme rating (1.5 / 5000 votes) that would dramatically shift C if it leaked
    // into the mean, and present in movie-11's AIOStreams `/Items/.../Similar` list (77..=90).
    couch.upstream.custom_tmdb_movie.lock().unwrap().insert(
        87,
        json!({
            "title": "Never Cached 87",
            "original_title": "Never Cached 87",
            "original_language": "en",
            "overview": "Extreme rating film.",
            "release_date": "2024-01-01",
            "runtime": 150,
            "genres": [{ "id": 18 }],
            "poster_path": "/poster000087.jpg",
            "images": { "backdrops": [{ "file_path": "/clean000087.jpg", "iso_639_1": null, "width": 1920, "height": 1080, "vote_count": 10, "vote_average": 5.0 }], "logos": [], "posters": [] },
            "popularity": 50.0,
            "vote_average": 1.5,
            "vote_count": 5000,
            "status": "Released",
            "watch/providers": { "results": { "NL": { "flatrate": [{ "provider_id": 8 }] } } },
            "release_dates": { "results": [{ "iso_3166_1": "US", "release_dates": [{ "type": 4, "release_date": "2024-01-01T00:00:00.000Z" }] }] },
            "translations": { "translations": [] }
        }),
    );

    let profile = couch
        .refresher
        .profiles("home")
        .unwrap()
        .into_iter()
        .find(|person| person.id == "home")
        .unwrap();

    let pinned_read_at = couch::store::now_ms();
    let pin_watch_made_at = || {
        let conn = rusqlite::Connection::open(couch.state_dir.join("couch.db")).unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        conn.execute(
            "UPDATE profile_part SET made_at = ?1 WHERE profile_id = 'home' AND part = 'watch'",
            rusqlite::params![pinned_read_at],
        )
        .unwrap();
    };
    let strip_why_wall_clock = |mut val: Value| -> Vec<u8> {
        if let Some(seeds) = val["seeds"].as_array_mut() {
            for seed in seeds {
                seed["days_since_watch"] = json!(0);
                if let Some(mods) = seed["modifiers"].as_array_mut() {
                    for modifier in mods {
                        if modifier["name"] == "recency" {
                            modifier["factor"] = json!(0);
                            modifier["note"] = json!("");
                        }
                    }
                }
            }
        }
        serde_json::to_vec(&val).unwrap()
    };

    // Phase 1: WITHOUT movie-87 (confirm movie-87 has never been cached in couch.db!).
    couch
        .refresher
        .library
        .refresh_watch(&profile, "en")
        .unwrap();
    pin_watch_made_at();
    couch.refresher.library.build_rows(&profile, true).unwrap();
    assert!(
        couch
            .refresher
            .library
            .store
            .title_read_at(&couch::title::TitleId::tmdb(couch::title::Kind::Movie, 87))
            .unwrap()
            .is_none(),
        "movie-87 must never have been in cache before the 2% watch"
    );

    let home_without = device.get("/api/home?profile=home");
    let saved_without = device.get("/api/saved?profile=home");
    let pick_without = device.get("/api/pick?profile=home");
    let why_without = device.get("/api/why?profile=home");
    assert_eq!(home_without.status, 200);
    assert_eq!(saved_without.status, 200);
    assert_eq!(pick_without.status, 200);
    assert_eq!(why_without.status, 200);

    // Phase 2: Add never-cached movie-87 at 2% (3 min of 150 min) to Resume & History upstream.
    let mut barely_87 = common::movie_item(87);
    barely_87["RunTimeTicks"] = json!(90_000_000_000_i64);
    barely_87["UserData"] = json!({
        "PlayedPercentage": 2.0,
        "PlaybackPositionTicks": 1_800_000_000_i64,
        "LastPlayedDate": jiff::Timestamp::from_millisecond(now - 300_000).unwrap().to_string(),
    });
    couch
        .upstream
        .extra_resume
        .lock()
        .unwrap()
        .insert("home-owner".to_owned(), vec![barely_87.clone()]);
    couch.upstream.extra_history.lock().unwrap().insert(
        "home-owner".to_owned(),
        vec![json!({
            "played": false,
            "playCount": 0,
            "positionMs": 180_000,
            "durationMs": 9_000_000,
            "lastPlayedAt": now - 300_000,
            "item": barely_87,
        })],
    );

    couch
        .refresher
        .library
        .refresh_watch(&profile, "en")
        .unwrap();
    pin_watch_made_at();
    couch.refresher.library.build_rows(&profile, true).unwrap();

    let home_with = device.get("/api/home?profile=home");
    let saved_with = device.get("/api/saved?profile=home");
    let pick_with = device.get("/api/pick?profile=home");
    let why_with = device.get("/api/why?profile=home");
    assert_eq!(home_with.bytes, home_without.bytes, "home differed");
    assert_eq!(saved_with.bytes, saved_without.bytes, "saved differed");
    assert_eq!(pick_with.bytes, pick_without.bytes, "pick differed");
    assert_eq!(
        why_with.json()["quality_mean_c"],
        why_without.json()["quality_mean_c"],
        "C must not shift when a 2% movie enters the cache"
    );
    assert_eq!(
        strip_why_wall_clock(why_with.json()),
        strip_why_wall_clock(why_without.json()),
        "why differed with a 2% movie"
    );

    // Phase 3: Check `similar` on `/api/title/movie-11` WITH vs WITHOUT movie-87 at 2%.
    let wait_similar = || {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let reply = device.get("/api/title/movie-11?profile=home");
            assert_eq!(reply.status, 200);
            if reply.json()["is_similar_ready"] == true || Instant::now() >= deadline {
                return reply;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let title_with = wait_similar();
    assert!(
        words(&title_with.json()["similar"]).contains(&"movie-87".to_owned()),
        "2%-watched movie-87 must NOT be removed from similar: {}",
        title_with.json()["similar"]
    );

    // Remove the 2% watch and compare `/api/title/movie-11` byte for byte.
    couch.upstream.extra_resume.lock().unwrap().clear();
    couch.upstream.extra_history.lock().unwrap().clear();
    couch
        .refresher
        .library
        .refresh_watch(&profile, "en")
        .unwrap();
    pin_watch_made_at();
    let title_without = wait_similar();
    assert_eq!(
        title_with.bytes, title_without.bytes,
        "title page (including similar) must be byte-for-byte identical with and without 2% watch"
    );
}

mod ahead_suite;
mod asking_suite;
mod diary_suite;
mod find_suite;
mod intros_suite;
mod keep_suite;
mod next_suite;
mod place_suite;
mod ready_suite;
mod restart_suite;
mod rows25_suite;
mod scenes_suite;
mod tv_suite;
