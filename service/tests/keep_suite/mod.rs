//! Keeping films and episodes on the phone: version choice for keeping, resuming a file by its
//! stable id, playing a kept file online without a search, and syncing offline watch places.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::{
    common::{self, Couch, Device, ProbeMock, Reply},
    probed_paths, row, words,
};

const DAY_MS: i64 = 86_400_000;

fn probe_path(number: u64, name: &str) -> String {
    format!("/api/v1/debrid/playback/tok/{number}/{name}.mkv")
}

fn is_ready(name: &str) -> ProbeMock {
    ProbeMock::Redirect(format!("https://cdn.files.example/{name}.mkv"))
}

fn is_downloading() -> ProbeMock {
    ProbeMock::Redirect("/static/downloading.mp4".to_owned())
}

struct KeepVersion<'spec> {
    id_hex: &'spec str,
    release: &'spec str,
    name: &'spec str,
    cached: bool,
    resolution: &'spec str,
    height: u32,
    size_bytes: Option<u64>,
    audio_lang: &'spec str,
    sub_lang: Option<&'spec str>,
    video_codec: &'spec str,
    probe: ProbeMock,
}

fn build_source(number: u64, spec: &KeepVersion<'_>) -> Value {
    let mut video = json!({
        "Type": "Video",
        "Index": 0,
        "Codec": spec.video_codec,
        "VideoRange": "SDR",
        "VideoRangeType": "SDR"
    });
    if spec.height > 0 {
        video["Height"] = json!(spec.height);
    }
    let mut streams = vec![
        video,
        json!({
            "Type": "Audio",
            "Index": 1,
            "Codec": "aac",
            "Language": spec.audio_lang,
            "Channels": 2,
            "IsDefault": true
        }),
    ];
    if let Some(sub_lang) = spec.sub_lang {
        streams.push(json!({
            "Type": "Subtitle",
            "Index": 2,
            "Codec": "subrip",
            "Language": sub_lang,
            "IsExternal": false,
            "IsForced": false,
            "IsTextSubtitleStream": true
        }));
    }
    let mut ext = json!({
        "id": spec.id_hex,
        "release": spec.release,
        "addon": "TestAddon",
        "cached": spec.cached,
        "quality": "WEB-DL",
        "encode": spec.video_codec,
        "mediaInfoQuality": "probe",
        "languages": [spec.audio_lang],
        "filename": format!("{}.mkv", spec.name),
        "folderName": spec.name,
        "type": "debrid"
    });
    if !spec.resolution.is_empty() {
        ext["resolution"] = json!(spec.resolution);
    }
    if let Some(bytes) = spec.size_bytes {
        ext["size"] = json!(bytes);
    }
    let mut source = json!({
        "Id": spec.id_hex,
        "Type": "Default",
        "Container": "mkv",
        "Path": format!("https://aio.example{}", probe_path(number, spec.name)),
        "Bitrate": 15_000_000,
        "RunTimeTicks": 60_000_000_000_i64,
        "MediaStreams": streams,
        "aiostreams": ext
    });
    if let Some(bytes) = spec.size_bytes {
        source["Size"] = json!(bytes);
    }
    source
}

fn install_movie_versions(couch: &Couch, number: u64, versions: &[KeepVersion<'_>]) {
    let mut sources = Vec::with_capacity(versions.len());
    let mut probes = couch.upstream.stream_probe_replies.lock().unwrap();
    for spec in versions {
        sources.push(build_source(number, spec));
        probes.insert(probe_path(number, spec.name), spec.probe.clone());
    }
    drop(probes);
    couch
        .upstream
        .custom_playback
        .lock()
        .unwrap()
        .insert(number, json!(sources));
}

fn play_and_wait(device: &Device<'_>, title: &str, body: &Value) -> Value {
    let reply = device.send(
        "POST",
        &format!("/api/play/{title}?profile=home"),
        Some(&body.to_string()),
    );
    assert!(
        matches!(reply.status, 200 | 202),
        "unexpected status {} for {title}: {}",
        reply.status,
        reply.text()
    );
    let mut answer = reply.json();
    let play_id = answer["id"].as_str().unwrap().to_owned();
    for _ in 0..100 {
        if answer["status"] != "searching" {
            return answer;
        }
        std::thread::sleep(Duration::from_millis(40));
        answer = device.page(&format!("/api/play/{play_id}?profile=home"));
    }
    panic!("{title} stayed searching: {answer}");
}

fn stream_name(answer: &Value) -> String {
    answer["stream"]
        .as_str()
        .unwrap()
        .rsplit('/')
        .next()
        .unwrap()
        .trim_end_matches(".mkv")
        .to_owned()
}

fn search_count(couch: &Couch) -> usize {
    couch.upstream.playback_started.lock().unwrap().len()
}

fn aio_write_calls(couch: &Couch) -> Vec<(String, String, String)> {
    couch.upstream.watched_calls.lock().unwrap().clone()
}

fn post_places(device: &Device<'_>, body: &Value) -> Reply {
    device.send("POST", "/api/places?profile=home", Some(&body.to_string()))
}

fn poll_until(limit: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed() < limit {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    condition()
}

fn wait_play_terminal(device: &Device<'_>, play_id: &str, profile: &str) -> Value {
    for _ in 0..150 {
        let answer = device.page(&format!("/api/play/{play_id}?profile={profile}"));
        if answer["status"] != "searching" {
            return answer;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    panic!("play {play_id} stayed searching");
}

#[test]
fn keep_choice_picks_smallest_ready_meeting_floor_and_ordinary_play_keeps_best() {
    let couch = Couch::start();
    let home = couch.connect("home");
    home.page("/api/profiles");

    // Movie 40 has runtime 100 min (6_000_000 ms), so 1.5 Mbit/s average is 1_125_000_000 bytes.
    // Five made-up versions: too small, right, bigger, wrong language, not ready.
    let versions = [
        KeepVersion {
            id_hex: "b4000000000000000000000000000001",
            release: "rel-40-too-small",
            name: "amber-small",
            cached: true,
            resolution: "720p",
            height: 720,
            size_bytes: Some(800_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("amber-small"),
        },
        KeepVersion {
            id_hex: "b4000000000000000000000000000002",
            release: "rel-40-right",
            name: "amber-right",
            cached: true,
            resolution: "720p",
            height: 720,
            size_bytes: Some(1_400_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("amber-right"),
        },
        KeepVersion {
            id_hex: "b4000000000000000000000000000003",
            release: "rel-40-bigger",
            name: "amber-bigger",
            cached: true,
            resolution: "1080p",
            height: 1080,
            size_bytes: Some(6_000_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("amber-bigger"),
        },
        KeepVersion {
            id_hex: "b4000000000000000000000000000004",
            release: "rel-40-wrong-lang",
            name: "amber-french",
            cached: true,
            resolution: "720p",
            height: 720,
            size_bytes: Some(1_200_000_000),
            audio_lang: "fra",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("amber-french"),
        },
        KeepVersion {
            id_hex: "b4000000000000000000000000000005",
            release: "rel-40-not-ready",
            name: "amber-uncached",
            cached: false,
            resolution: "720p",
            height: 720,
            size_bytes: Some(1_200_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_downloading(),
        },
    ];
    install_movie_versions(&couch, 40, &versions);

    let searches_before = search_count(&couch);
    let keep_answer = play_and_wait(&home, "movie-40", &json!({ "keep": true }));
    assert_eq!(keep_answer["status"], "ready", "{keep_answer}");
    assert_eq!(stream_name(&keep_answer), "amber-right");
    assert_eq!(keep_answer["chosen_bytes"], 1_400_000_000_u64);
    assert_eq!(search_count(&couch) - searches_before, 1);
    assert!(
        !probed_paths(&couch)
            .iter()
            .any(|path| path.contains("amber-uncached")),
        "uncached version must never be probed"
    );

    // An ordinary play right afterwards reuses the search and starts with its own best (1080p bigger).
    let ordinary = play_and_wait(&home, "movie-40", &json!({}));
    assert_eq!(ordinary["status"], "ready", "{ordinary}");
    assert_eq!(stream_name(&ordinary), "amber-bigger");
    assert_eq!(
        search_count(&couch) - searches_before,
        1,
        "ordinary play may reuse the search without asking AIOStreams again"
    );

    // When the preferred keep version turns out to be downloading on probe, move to the next one
    // (bigger) without ever entering fetching.
    couch
        .upstream
        .stream_probe_replies
        .lock()
        .unwrap()
        .insert(probe_path(40, "amber-right"), is_downloading());
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_mins(4));
    let fallback = play_and_wait(&home, "movie-40", &json!({ "keep": true }));
    assert_eq!(fallback["status"], "ready", "{fallback}");
    assert_eq!(stream_name(&fallback), "amber-bigger");

    // When nothing meets 720 lines + 1.5 Mbit/s, pick the smallest with a known size; unknown size last.
    let small_only = [
        KeepVersion {
            id_hex: "b4100000000000000000000000000001",
            release: "rel-41-unknown",
            name: "cedar-nosize",
            cached: true,
            resolution: "1080p",
            height: 1080,
            size_bytes: None,
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("cedar-nosize"),
        },
        KeepVersion {
            id_hex: "b4100000000000000000000000000002",
            release: "rel-41-sd",
            name: "cedar-480p",
            cached: true,
            resolution: "480p",
            height: 480,
            size_bytes: Some(2_000_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("cedar-480p"),
        },
        KeepVersion {
            id_hex: "b4100000000000000000000000000003",
            release: "rel-41-tiny",
            name: "cedar-tiny",
            cached: true,
            resolution: "720p",
            height: 720,
            size_bytes: Some(500_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("cedar-tiny"),
        },
    ];
    install_movie_versions(&couch, 41, &small_only);
    let smallest_answer = play_and_wait(&home, "movie-41", &json!({ "keep": true }));
    assert_eq!(smallest_answer["status"], "ready", "{smallest_answer}");
    assert_eq!(stream_name(&smallest_answer), "cedar-tiny");

    // Inside subtitles matter when subtitles_on is true, and are ignored when subtitles_on is false.
    let with_subs = [
        KeepVersion {
            id_hex: "b4200000000000000000000000000001",
            release: "rel-42-nosub",
            name: "birch-nosub",
            cached: true,
            resolution: "720p",
            height: 720,
            size_bytes: Some(1_300_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("birch-nosub"),
        },
        KeepVersion {
            id_hex: "b4200000000000000000000000000002",
            release: "rel-42-ensub",
            name: "birch-ensub",
            cached: true,
            resolution: "1080p",
            height: 1080,
            size_bytes: Some(2_400_000_000),
            audio_lang: "eng",
            sub_lang: Some("eng"),
            video_codec: "h264",
            probe: is_ready("birch-ensub"),
        },
    ];
    install_movie_versions(&couch, 42, &with_subs);
    let subs_on_pick = play_and_wait(&home, "movie-42", &json!({ "keep": true }));
    assert_eq!(subs_on_pick["status"], "ready", "{subs_on_pick}");
    assert_eq!(stream_name(&subs_on_pick), "birch-ensub");

    let mut settings = home.page("/api/settings?profile=home");
    settings["subtitles_on"] = json!(false);
    let saved = home.send(
        "PUT",
        "/api/settings?profile=home",
        Some(&settings.to_string()),
    );
    assert_eq!(saved.status, 200, "{}", saved.text());
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_mins(4));
    let subs_off_pick = play_and_wait(&home, "movie-42", &json!({ "keep": true }));
    assert_eq!(subs_off_pick["status"], "ready", "{subs_off_pick}");
    assert_eq!(stream_name(&subs_off_pick), "birch-nosub");

    // Device capability filtering applies to keep just like ordinary play.
    let codec_versions = [
        KeepVersion {
            id_hex: "b4700000000000000000000000000001",
            release: "rel-47-hevc",
            name: "elm-hevc",
            cached: true,
            resolution: "720p",
            height: 720,
            size_bytes: Some(1_300_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "hevc",
            probe: is_ready("elm-hevc"),
        },
        KeepVersion {
            id_hex: "b4700000000000000000000000000002",
            release: "rel-47-h264",
            name: "elm-h264",
            cached: true,
            resolution: "1080p",
            height: 1080,
            size_bytes: Some(2_200_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("elm-h264"),
        },
    ];
    install_movie_versions(&couch, 47, &codec_versions);
    let filtered = play_and_wait(
        &home,
        "movie-47",
        &json!({
            "keep": true,
            "can_play": {
                "containers": ["mkv"],
                "video": ["h264"],
                "audio": ["aac"]
            }
        }),
    );
    assert_eq!(filtered["status"], "ready", "{filtered}");
    assert_eq!(stream_name(&filtered), "elm-h264");
}

#[test]
fn keep_leaves_no_place_no_failed_play_and_no_watch_state() {
    let couch = Couch::start();
    let home = couch.connect("home");
    home.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    let versions = [KeepVersion {
        id_hex: "b4300000000000000000000000000001",
        release: "rel-43-only",
        name: "dune-keep",
        cached: true,
        resolution: "1080p",
        height: 1080,
        size_bytes: Some(2_000_000_000),
        audio_lang: "eng",
        sub_lang: None,
        video_codec: "h264",
        probe: is_ready("dune-keep"),
    }];
    install_movie_versions(&couch, 43, &versions);

    let keep_ready = play_and_wait(&home, "movie-43", &json!({ "keep": true }));
    assert_eq!(keep_ready["status"], "ready", "{keep_ready}");
    let play_id = keep_ready["id"].as_str().unwrap();
    let chosen_id = keep_ready["chosen"].as_str().unwrap();

    // Reporting, choosing, rejecting, checking or preparing next on a keep play is refused and
    // leaves zero watch or refusal state.
    let report_reply = home.send(
        "POST",
        &format!("/api/play/{play_id}/report?profile=home"),
        Some(
            &json!({ "event": "progress", "position_ms": 600_000, "duration_ms": 6_000_000 })
                .to_string(),
        ),
    );
    assert_eq!(report_reply.status, 400, "{}", report_reply.text());
    let fail_report = home.send(
        "POST",
        &format!("/api/play/{play_id}/report?profile=home"),
        Some(&json!({ "event": "failed", "position_ms": 0 }).to_string()),
    );
    assert_eq!(fail_report.status, 400, "{}", fail_report.text());
    let reject_reply = home.send(
        "POST",
        &format!("/api/play/{play_id}/reject?profile=home"),
        Some(&json!({ "file": chosen_id }).to_string()),
    );
    assert_eq!(reject_reply.status, 400, "{}", reject_reply.text());
    let choose_reply = home.send(
        "POST",
        &format!("/api/play/{play_id}/choose?profile=home"),
        Some(&json!({ "file": chosen_id }).to_string()),
    );
    assert_eq!(choose_reply.status, 400, "{}", choose_reply.text());
    let check_reply = home.send(
        "POST",
        &format!("/api/play/{play_id}/check?profile=home"),
        None,
    );
    assert_eq!(check_reply.status, 400, "{}", check_reply.text());
    let next_reply = home.send(
        "POST",
        &format!("/api/play/{play_id}/next?profile=home"),
        Some("{}"),
    );
    assert_eq!(next_reply.status, 400, "{}", next_reply.text());

    // A failing keep play (movie-22 has zero streams upstream) must also record no failed play.
    let failed_keep = play_and_wait(&home, "movie-22", &json!({ "keep": true }));
    assert_eq!(failed_keep["status"], "failed", "{failed_keep}");
    assert_eq!(failed_keep["reason"], "no_streams", "{failed_keep}");

    assert!(couch.upstream.aio_reports().is_empty());
    assert!(aio_write_calls(&couch).is_empty());
    assert!(
        couch
            .refresher
            .library
            .keep
            .failed_plays("home")
            .unwrap()
            .is_empty(),
        "keep plays must never record failed plays"
    );
    assert!(
        couch
            .refresher
            .library
            .keep
            .rejected_files("home", "movie-43")
            .unwrap()
            .is_empty()
    );
    assert!(
        couch
            .refresher
            .library
            .keep
            .last_play_at("home")
            .unwrap()
            .is_none(),
        "keep plays must not write play_log"
    );

    let title_page = home.page("/api/title/movie-43?profile=home");
    assert_eq!(title_page["is_watched"], false);
    assert!(title_page["title"]["place"].is_null());
    let home_page = home.page("/api/home?profile=home");
    let continue_titles = words(&row(&home_page, "continue_watching").unwrap()["titles"]);
    assert!(!continue_titles.contains(&"movie-43".to_owned()));
}

#[test]
fn keep_by_file_id_finds_same_file_after_four_minutes_and_fails_when_gone() {
    let couch = Couch::start();
    let home = couch.connect("home");
    home.page("/api/profiles");

    let first_versions = [
        KeepVersion {
            id_hex: "b4400000000000000000000000000001",
            release: "rel-44-stable-target",
            name: "fjord-first",
            cached: true,
            resolution: "720p",
            height: 720,
            size_bytes: Some(1_600_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("fjord-first"),
        },
        KeepVersion {
            id_hex: "b4400000000000000000000000000002",
            release: "rel-44-other",
            name: "fjord-other",
            cached: true,
            resolution: "1080p",
            height: 1080,
            size_bytes: Some(4_000_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("fjord-other"),
        },
    ];
    install_movie_versions(&couch, 44, &first_versions);

    let first = play_and_wait(&home, "movie-44", &json!({ "keep": true }));
    assert_eq!(first["status"], "ready", "{first}");
    assert_eq!(stream_name(&first), "fjord-first");
    let stable_file_id = first["chosen"].as_str().unwrap().to_owned();
    let searches_after_first = search_count(&couch);

    // Four minutes later (> 3-minute search cache): AIOStreams returns new source ids, a fresh URL
    // for the same release, and an even smaller new release that a plain keep would prefer.
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_mins(4));
    let refreshed_versions = [
        KeepVersion {
            id_hex: "c4400000000000000000000000000099",
            release: "rel-44-smaller-newcomer",
            name: "fjord-smaller",
            cached: true,
            resolution: "720p",
            height: 720,
            size_bytes: Some(1_200_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("fjord-smaller"),
        },
        KeepVersion {
            id_hex: "c4400000000000000000000000000077",
            release: "rel-44-stable-target",
            name: "fjord-refreshed",
            cached: true,
            resolution: "720p",
            height: 720,
            size_bytes: Some(1_600_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("fjord-refreshed"),
        },
    ];
    install_movie_versions(&couch, 44, &refreshed_versions);

    let resumed = play_and_wait(
        &home,
        "movie-44",
        &json!({ "keep": true, "file": stable_file_id }),
    );
    assert_eq!(resumed["status"], "ready", "{resumed}");
    assert_eq!(resumed["chosen"], stable_file_id);
    assert_eq!(stream_name(&resumed), "fjord-refreshed");
    assert_eq!(
        search_count(&couch),
        searches_after_first + 1,
        "after 4 minutes a fresh AIOStreams search must run"
    );
    assert!(
        probed_paths(&couch)
            .iter()
            .any(|path| path.contains("fjord-refreshed")),
        "resumed file must be probed"
    );

    // Four more minutes later, that file is gone from the search: must fail with no_streams rather
    // than switching to another version.
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_mins(4));
    let without_target = [KeepVersion {
        id_hex: "d4400000000000000000000000000011",
        release: "rel-44-smaller-newcomer",
        name: "fjord-smaller",
        cached: true,
        resolution: "720p",
        height: 720,
        size_bytes: Some(1_200_000_000),
        audio_lang: "eng",
        sub_lang: None,
        video_codec: "h264",
        probe: is_ready("fjord-smaller"),
    }];
    install_movie_versions(&couch, 44, &without_target);
    let gone = play_and_wait(
        &home,
        "movie-44",
        &json!({ "keep": true, "file": stable_file_id }),
    );
    assert_eq!(gone["status"], "failed", "{gone}");
    assert_eq!(gone["reason"], "no_streams", "{gone}");
}

#[test]
fn keep_nothing_ready_fails_with_no_streams_and_never_starts_a_download() {
    let couch = Couch::start();
    let home = couch.connect("home");
    home.page("/api/profiles");

    let uncached_only = [
        KeepVersion {
            id_hex: "b4500000000000000000000000000001",
            release: "rel-45-dl-1",
            name: "glacier-dl-1",
            cached: false,
            resolution: "720p",
            height: 720,
            size_bytes: Some(1_500_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_downloading(),
        },
        KeepVersion {
            id_hex: "b4500000000000000000000000000002",
            release: "rel-45-dl-2",
            name: "glacier-dl-2",
            cached: false,
            resolution: "1080p",
            height: 1080,
            size_bytes: Some(3_000_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_downloading(),
        },
    ];
    install_movie_versions(&couch, 45, &uncached_only);

    let answer = play_and_wait(&home, "movie-45", &json!({ "keep": true }));
    assert_eq!(answer["status"], "failed", "{answer}");
    assert_eq!(answer["reason"], "no_streams", "{answer}");
    assert!(
        probed_paths(&couch).is_empty(),
        "uncached files must never be probed on keep: {:?}",
        probed_paths(&couch)
    );

    // Sources claiming cached=true that all turn out to be downloading on probe: never fetching.
    let all_downloading = [
        KeepVersion {
            id_hex: "b4600000000000000000000000000001",
            release: "rel-46-lying-1",
            name: "harbor-lying-1",
            cached: true,
            resolution: "720p",
            height: 720,
            size_bytes: Some(1_400_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_downloading(),
        },
        KeepVersion {
            id_hex: "b4600000000000000000000000000002",
            release: "rel-46-lying-2",
            name: "harbor-lying-2",
            cached: true,
            resolution: "1080p",
            height: 1080,
            size_bytes: Some(2_500_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_downloading(),
        },
        KeepVersion {
            id_hex: "b4600000000000000000000000000003",
            release: "rel-46-uncached",
            name: "harbor-uncached",
            cached: false,
            resolution: "720p",
            height: 720,
            size_bytes: Some(1_300_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_downloading(),
        },
    ];
    install_movie_versions(&couch, 46, &all_downloading);

    let lying_answer = play_and_wait(&home, "movie-46", &json!({ "keep": true }));
    assert_eq!(lying_answer["status"], "failed", "{lying_answer}");
    assert_eq!(lying_answer["reason"], "no_streams", "{lying_answer}");
    let probed = probed_paths(&couch);
    assert!(
        probed.iter().any(|path| path.contains("harbor-lying-1"))
            && probed.iter().any(|path| path.contains("harbor-lying-2")),
        "both supposedly ready files should have been checked: {probed:?}"
    );
    assert!(
        !probed.iter().any(|path| path.contains("harbor-uncached")),
        "uncached file must never be probed: {probed:?}"
    );
}

#[test]
fn kept_play_answers_at_once_without_search_and_sends_reports_without_version() {
    let intro_csv = "\
imdb_id,is_movie,season,episode,segment,start_ms,end_ms,confidence,submission_count,updated_at
tt1000,f,1,5,intro,5000,45000,1.000,1,2026-07-22T14:37:22Z
";
    let couch = Couch::start_custom(|_, upstream, _| {
        intro_csv.clone_into(&mut upstream.intros.lock().unwrap());
    });
    let home = couch.connect("home");
    home.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");
    couch
        .refresher
        .library
        .intros
        .refresh(&couch.refresher.library.store)
        .unwrap();

    let aio_before = couch.upstream.aio_asked().len();
    let searches_before = search_count(&couch);
    let reply = home.send(
        "POST",
        "/api/play/series-1000?profile=home",
        Some(&json!({ "kept": true, "season": 1, "episode": 5 }).to_string()),
    );
    assert_eq!(
        reply.status,
        200,
        "kept play must answer 200 at once: {}",
        reply.text()
    );
    let answer = reply.json();
    assert_eq!(answer["status"], "ready", "{answer}");
    assert_eq!(answer["title"], "series-1000");
    assert_eq!(answer["season"], 1);
    assert_eq!(answer["episode"], 5);
    assert_eq!(answer["watched_before"], true);
    assert_eq!(answer["expected_ms"], 3_000_000_u64);
    assert_eq!(
        answer["parts"],
        json!([{ "kind": "intro", "start_ms": 5000, "end_ms": 45000 }])
    );
    assert!(answer["chosen"].is_null(), "{answer}");
    assert!(answer["stream"].is_null(), "{answer}");
    assert_eq!(answer["groups"], json!([]));
    assert_eq!(answer["subtitles"], json!([]));
    assert_eq!(
        couch.upstream.aio_asked().len(),
        aio_before,
        "kept play must not talk to AIOStreams at all"
    );
    assert_eq!(search_count(&couch), searches_before);

    // Also verify place_at on movie-4 (at 40% in default resume) with zero AIOStreams calls.
    let movie_reply = home.send(
        "POST",
        "/api/play/movie-4?profile=home",
        Some(&json!({ "kept": true }).to_string()),
    );
    assert_eq!(movie_reply.status, 200, "{}", movie_reply.text());
    let movie_kept = movie_reply.json();
    assert_eq!(movie_kept["status"], "ready");
    assert!((movie_kept["place_at"].as_f64().unwrap() - 0.4).abs() < 0.001);
    assert!(movie_kept["chosen"].is_null());
    assert!(movie_kept["stream"].is_null());
    assert_eq!(couch.upstream.aio_asked().len(), aio_before);

    // Reports reach AIOStreams with ItemId, PositionTicks, IsPaused, and optional RunTimeTicks,
    // without MediaSourceId or PlaySessionId.
    let play_id = answer["id"].as_str().unwrap();
    for payload in [
        json!({ "event": "start", "position_ms": 0, "duration_ms": 3_000_000 }),
        json!({ "event": "progress", "position_ms": 900_000, "duration_ms": 3_000_000, "is_paused": false }),
        json!({ "event": "pause", "position_ms": 900_000 }),
        json!({ "event": "stop", "position_ms": 2_850_000, "duration_ms": 3_000_000 }),
    ] {
        let rep = home.send(
            "POST",
            &format!("/api/play/{play_id}/report?profile=home"),
            Some(&payload.to_string()),
        );
        assert_eq!(rep.status, 200, "{}", rep.text());
    }

    let reports = couch.upstream.aio_reports();
    assert_eq!(reports.len(), 4, "{reports:?}");
    let expected_ep_id = couch::title::TitleId::parse("series-1000")
        .unwrap()
        .packed_episode_id(1, 5)
        .unwrap();
    assert_eq!(reports[0].1, "/Sessions/Playing");
    assert_eq!(reports[1].1, "/Sessions/Playing/Progress");
    assert_eq!(reports[2].1, "/Sessions/Playing/Progress");
    assert_eq!(reports[3].1, "/Sessions/Playing/Stopped");
    for (_, _, body) in &reports {
        assert_eq!(body["ItemId"], expected_ep_id);
        assert!(body.get("MediaSourceId").is_none(), "no version: {body}");
        assert!(
            body.get("PlaySessionId").is_none(),
            "no search session: {body}"
        );
        assert!(body.get("PositionTicks").is_some(), "{body}");
        assert!(body.get("IsPaused").is_some(), "{body}");
    }
    assert_eq!(reports[1].2["PositionTicks"], 9_000_000_000_i64);
    assert_eq!(reports[1].2["RunTimeTicks"], 30_000_000_000_i64);
    assert_eq!(reports[1].2["IsPaused"], false);
    assert_eq!(reports[2].2["IsPaused"], true);
    assert!(
        reports[2].2.get("RunTimeTicks").is_none(),
        "unknown duration must be omitted: {}",
        reports[2].2
    );
    assert_eq!(reports[3].2["PositionTicks"], 28_500_000_000_i64);
    assert_eq!(reports[3].2["RunTimeTicks"], 30_000_000_000_i64);

    // Version-switching calls on a kept play return 400.
    for (suffix, body) in [
        (
            "choose",
            Some(r#"{"file":"00000000000000000000000000000001"}"#),
        ),
        ("reject", Some("{}")),
        ("check", None),
        ("next", Some("{}")),
    ] {
        let bad = home.send(
            "POST",
            &format!("/api/play/{play_id}/{suffix}?profile=home"),
            body,
        );
        assert_eq!(bad.status, 400, "{suffix}: {}", bad.text());
    }
}

#[test]
fn places_syncs_newer_skips_older_and_finished_tolerates_broken_and_enforces_limits() {
    let couch = Couch::start();
    let home = couch.connect("home");
    home.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    let now = common::now_ms();
    // Default home-owner state in tests/common:
    // - movie-1: watched 1 day ago (finished)
    // - movie-4: resumed at 40%, 3 days ago
    // - series-1000 S1E1..E4: watched 36 hours ago (S1E5 is synthetic NextUp)
    let mixed_batch = json!({
        "places": [
            // 1. Newer in-progress movie (never watched at AIOStreams).
            {
                "id": "movie-30",
                "position_ms": 3_000_000,
                "duration_ms": 6_000_000,
                "at_ms": now - 600_000
            },
            // 2. Broken entries between good ones must not stop the others.
            { "id": "not-a-title", "position_ms": 1_000, "duration_ms": 2_000, "at_ms": now - 60_000 },
            { "id": "movie-31", "season": 1, "episode": 1, "position_ms": 1_000, "duration_ms": 2_000, "at_ms": now - 60_000 },
            { "id": "movie-9999", "position_ms": 1_000, "duration_ms": 2_000, "at_ms": now - 60_000 },
            { "missing": "everything" },
            // 3. Time in the future and older than 60 days: ignored.
            { "id": "movie-32", "position_ms": 1_200_000, "duration_ms": 6_000_000, "at_ms": now + 60_000 },
            { "id": "movie-33", "position_ms": 1_200_000, "duration_ms": 6_000_000, "at_ms": now - 61 * DAY_MS },
            // 4. Older than AIOStreams' resume on movie-4 (3 days ago): counted in older.
            {
                "id": "movie-4",
                "position_ms": 600_000,
                "duration_ms": 6_000_000,
                "at_ms": now - 4 * DAY_MS
            },
            // 5. Film finished later at AIOStreams (movie-1 finished 1 day ago): never set back, counted in older.
            {
                "id": "movie-1",
                "position_ms": 2_400_000,
                "duration_ms": 6_000_000,
                "at_ms": now - 2 * DAY_MS
            },
            // 6. Newer movie at >= 90%: marked as watched.
            {
                "id": "movie-34",
                "position_ms": 5_520_000,
                "duration_ms": 6_000_000,
                "at_ms": now - 300_000
            },
            // 7. Newer episode (series-1000 S1E5, currently only synthetic NextUp) at >= 90%: marked as watched.
            {
                "id": "series-1000",
                "season": 1,
                "episode": 5,
                "position_ms": 2_850_000,
                "duration_ms": 3_000_000,
                "at_ms": now - 240_000
            }
        ]
    });

    let reply = post_places(&home, &mixed_batch);
    assert_eq!(reply.status, 200, "{}", reply.text());
    assert_eq!(reply.json(), json!({ "taken": 3, "older": 2 }));

    let calls = aio_write_calls(&couch);
    let movie30_id = couch::title::TitleId::parse("movie-30")
        .unwrap()
        .packed_item_id()
        .unwrap();
    let movie34_id = couch::title::TitleId::parse("movie-34")
        .unwrap()
        .packed_item_id()
        .unwrap();
    let ep5_id = couch::title::TitleId::parse("series-1000")
        .unwrap()
        .packed_episode_id(1, 5)
        .unwrap();
    assert_eq!(
        calls.len(),
        3,
        "exact AIOStreams writes expected: {calls:?}"
    );
    assert_eq!(calls[0].1, "POST");
    assert_eq!(calls[0].2, format!("/UserItems/{movie30_id}/UserData"));
    assert_eq!(calls[1].1, "POST");
    assert_eq!(calls[1].2, format!("/UserPlayedItems/{movie34_id}"));
    assert_eq!(calls[2].1, "POST");
    assert_eq!(calls[2].2, format!("/UserPlayedItems/{ep5_id}"));

    // Home page right afterwards reflects all three taken updates and keeps movie-1 finished and movie-4 at 0.4.
    let home_after = home.page("/api/home?profile=home");
    let continue_ids = words(&row(&home_after, "continue_watching").unwrap()["titles"]);
    assert!(
        continue_ids.contains(&"movie-30".to_owned()),
        "movie-30 must appear in Continue watching immediately: {continue_ids:?}"
    );
    assert!(
        (home_after["titles"]["movie-30"]["place"]["at"]
            .as_f64()
            .unwrap()
            - 0.5)
            .abs()
            < 0.001
    );
    assert!(!continue_ids.contains(&"movie-34".to_owned()));
    assert!(!continue_ids.contains(&"movie-1".to_owned()));
    assert!(continue_ids.contains(&"movie-4".to_owned()));
    assert!(
        (home_after["titles"]["movie-4"]["place"]["at"]
            .as_f64()
            .unwrap()
            - 0.4)
            .abs()
            < 0.001
    );
    assert_eq!(home_after["titles"]["series-1000"]["place"]["season"], 1);
    assert_eq!(home_after["titles"]["series-1000"]["place"]["episode"], 6);

    let movie34_title = home.page("/api/title/movie-34?profile=home");
    assert_eq!(movie34_title["is_watched"], true);
    let movie1_title = home.page("/api/title/movie-1?profile=home");
    assert_eq!(movie1_title["is_watched"], true);
    let series_title = home.page("/api/title/series-1000?profile=home&season=1");
    assert_eq!(series_title["episodes"][4]["is_watched"], true);

    // Exact 90% marks watched while 89% stays in progress.
    let boundary = post_places(
        &home,
        &json!({
            "places": [
                {
                    "id": "movie-36",
                    "position_ms": 5_340_000,
                    "duration_ms": 6_000_000,
                    "at_ms": now - 120_000
                },
                {
                    "id": "movie-37",
                    "position_ms": 5_400_000,
                    "duration_ms": 6_000_000,
                    "at_ms": now - 120_000
                }
            ]
        }),
    );
    assert_eq!(boundary.status, 200, "{}", boundary.text());
    assert_eq!(boundary.json(), json!({ "taken": 2, "older": 0 }));
    assert_eq!(
        home.page("/api/title/movie-36?profile=home")["is_watched"],
        false
    );
    assert_eq!(
        home.page("/api/title/movie-37?profile=home")["is_watched"],
        true
    );

    // Standalone future timestamp: accepted as 200 with zero taken, zero older, zero AIOStreams calls.
    let aio_before_future = couch.upstream.aio_asked().len();
    let future_only = post_places(
        &home,
        &json!({
            "places": [{
                "id": "movie-35",
                "position_ms": 1_200_000,
                "duration_ms": 6_000_000,
                "at_ms": now + 300_000
            }]
        }),
    );
    assert_eq!(future_only.status, 200, "{}", future_only.text());
    assert_eq!(future_only.json(), json!({ "taken": 0, "older": 0 }));
    assert_eq!(couch.upstream.aio_asked().len(), aio_before_future);

    // 51 entries: 400 bad_request and zero AIOStreams calls.
    let aio_before_51 = couch.upstream.aio_asked().len();
    let too_many: Vec<Value> = (1..=51)
        .map(|num| {
            json!({
                "id": format!("movie-{}", 50 + num),
                "position_ms": 1_200_000,
                "duration_ms": 6_000_000,
                "at_ms": now - 60_000
            })
        })
        .collect();
    let over_limit = post_places(&home, &json!({ "places": too_many }));
    assert_eq!(over_limit.status, 400, "{}", over_limit.text());
    assert_eq!(over_limit.json()["error"], "bad_request");
    assert_eq!(couch.upstream.aio_asked().len(), aio_before_51);
}

#[test]
fn keep_400s_places_429_and_health_can() {
    let couch = Couch::start();
    let device_one = couch.connect("home");
    let device_two = couch.connect("home");
    device_one.page("/api/profiles");

    // Health `can` lists "keep".
    let health = device_one.page("/api/health");
    let can = words(&health["can"]);
    assert!(can.contains(&"keep".to_owned()), "missing keep in {can:?}");

    // Forbidden PlayRequest combinations return 400 and never ask AIOStreams.
    let aio_before = couch.upstream.aio_asked().len();
    for bad_body in [
        json!({ "keep": true, "early": true }),
        json!({ "keep": true, "refresh": true }),
        json!({ "keep": true, "kept": true }),
        json!({ "kept": true, "early": true }),
        json!({ "kept": true, "refresh": true }),
        json!({ "file": "00000000000000000000000000000001" }),
        json!({ "keep": true, "file": "not-a-valid-file-id" }),
    ] {
        let reply = device_one.send(
            "POST",
            "/api/play/movie-10?profile=home",
            Some(&bad_body.to_string()),
        );
        assert_eq!(
            reply.status,
            400,
            "expected 400 for {bad_body}, got {}: {}",
            reply.status,
            reply.text()
        );
        assert_eq!(reply.json()["error"], "bad_request");
    }
    assert_eq!(couch.upstream.aio_asked().len(), aio_before);

    // Own per-device rate limit on POST /api/places: 6 calls/minute succeed, 7th returns 429.
    let empty = json!({ "places": [] });
    for call_num in 1..=6 {
        let ok = post_places(&device_one, &empty);
        assert_eq!(ok.status, 200, "call {call_num}: {}", ok.text());
        assert_eq!(ok.json(), json!({ "taken": 0, "older": 0 }));
    }
    let limited = post_places(&device_one, &empty);
    assert_eq!(
        limited.status,
        429,
        "7th call must be 429: {}",
        limited.text()
    );
    assert_eq!(limited.json()["error"], "too_many_requests");
    assert!(limited.headers.get("retry-after").is_some());

    // Another device in the same household has its own budget, and device_one's ordinary calls still work.
    let other_ok = post_places(&device_two, &empty);
    assert_eq!(other_ok.status, 200, "{}", other_ok.text());
    let still_ok = device_one.get("/api/health");
    assert_eq!(still_ok.status, 200);
}

#[test]
fn keep_by_file_id_refreshes_within_cache_window_obeys_refresh_limit_and_returns_same_url_once() {
    let couch = Couch::start();
    let home = couch.connect("home");
    let solo = couch.connect("solo");
    home.page("/api/profiles");
    solo.page("/api/profiles");

    let initial = [KeepVersion {
        id_hex: "b5100000000000000000000000000001",
        release: "rel-51-target",
        name: "birch-old-link",
        cached: true,
        resolution: "720p",
        height: 720,
        size_bytes: Some(1_500_000_000),
        audio_lang: "eng",
        sub_lang: None,
        video_codec: "h264",
        probe: is_ready("birch-old-link"),
    }];
    install_movie_versions(&couch, 51, &initial);

    let first = play_and_wait(&home, "movie-51", &json!({ "keep": true }));
    assert_eq!(first["status"], "ready", "{first}");
    assert_eq!(stream_name(&first), "birch-old-link");
    let stable_file_id = first["chosen"].as_str().unwrap().to_owned();
    let searches_after_first = search_count(&couch);

    // Still inside the 3-minute search cache (clock NOT advanced): AIOStreams now hands out a fresh link.
    let updated = [KeepVersion {
        id_hex: "b5100000000000000000000000000002",
        release: "rel-51-target",
        name: "birch-fresh-link",
        cached: true,
        resolution: "720p",
        height: 720,
        size_bytes: Some(1_500_000_000),
        audio_lang: "eng",
        sub_lang: None,
        video_codec: "h264",
        probe: is_ready("birch-fresh-link"),
    }];
    install_movie_versions(&couch, 51, &updated);

    let refreshed = play_and_wait(
        &home,
        "movie-51",
        &json!({ "keep": true, "file": stable_file_id }),
    );
    assert_eq!(refreshed["status"], "ready", "{refreshed}");
    assert_eq!(refreshed["chosen"], stable_file_id);
    assert_eq!(stream_name(&refreshed), "birch-fresh-link");
    assert_eq!(
        search_count(&couch),
        searches_after_first + 1,
        "keep with file must bypass the 3-minute cache and ask AIOStreams again"
    );
    let last_req = couch
        .upstream
        .playback_requests
        .lock()
        .unwrap()
        .last()
        .cloned()
        .unwrap();
    assert_eq!(
        last_req.1["Refresh"], true,
        "must ask AIOStreams to refresh"
    );
    assert_eq!(last_req.1["Fresh"], false);

    // When AIOStreams itself still hands back the very same address, answer with it once.
    let same_again = play_and_wait(
        &home,
        "movie-51",
        &json!({ "keep": true, "file": stable_file_id }),
    );
    assert_eq!(same_again["status"], "ready", "{same_again}");
    assert_eq!(same_again["chosen"], stable_file_id);
    assert_eq!(stream_name(&same_again), "birch-fresh-link");
    assert_eq!(search_count(&couch), searches_after_first + 2);

    // Four more file refreshes use up the household's 6/min refresh budget; the 7th returns 429
    // with Retry-After, never the old cached address.
    for attempt in 3..=6 {
        let reply = home.send(
            "POST",
            "/api/play/movie-51?profile=home",
            Some(&json!({ "keep": true, "file": stable_file_id }).to_string()),
        );
        assert_eq!(reply.status, 200, "refresh {attempt}: {}", reply.text());
    }
    let searches_before_limited = search_count(&couch);
    let limited = home.send(
        "POST",
        "/api/play/movie-51?profile=home",
        Some(&json!({ "keep": true, "file": stable_file_id }).to_string()),
    );
    assert_eq!(
        limited.status,
        429,
        "7th file refresh must return 429: {}",
        limited.text()
    );
    assert_eq!(limited.json()["error"], "too_many_requests");
    assert!(limited.headers.contains_key("retry-after"));
    assert_eq!(
        search_count(&couch),
        searches_before_limited,
        "429 must not call AIOStreams"
    );

    // Another household keeps its own refresh budget.
    let solo_first_reply = solo.send(
        "POST",
        "/api/play/movie-51?profile=solo",
        Some(&json!({ "keep": true }).to_string()),
    );
    assert!(
        matches!(solo_first_reply.status, 200 | 202),
        "{}",
        solo_first_reply.text()
    );
    let solo_first_id = solo_first_reply.json()["id"].as_str().unwrap().to_owned();
    let solo_first = wait_play_terminal(&solo, &solo_first_id, "solo");
    let solo_file = solo_first["chosen"].as_str().unwrap().to_owned();
    let solo_refresh = solo.send(
        "POST",
        "/api/play/movie-51?profile=solo",
        Some(&json!({ "keep": true, "file": solo_file }).to_string()),
    );
    assert_eq!(solo_refresh.status, 200, "{}", solo_refresh.text());
}

#[test]
fn keep_never_cancels_early_joins_same_early_pushes_ahead_and_checks_limit_first() {
    let couch = Couch::start();
    let home = couch.connect("home");
    home.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    let install_pair =
        |number: u64, id_small: &str, id_big: &str, small_name: &str, big_name: &str| {
            let small_rel = format!("rel-{small_name}");
            let big_rel = format!("rel-{big_name}");
            let versions = [
                KeepVersion {
                    id_hex: id_small,
                    release: &small_rel,
                    name: small_name,
                    cached: true,
                    resolution: "720p",
                    height: 720,
                    size_bytes: Some(1_500_000_000),
                    audio_lang: "eng",
                    sub_lang: None,
                    video_codec: "h264",
                    probe: is_ready(small_name),
                },
                KeepVersion {
                    id_hex: id_big,
                    release: &big_rel,
                    name: big_name,
                    cached: true,
                    resolution: "1080p",
                    height: 1080,
                    size_bytes: Some(6_000_000_000),
                    audio_lang: "eng",
                    sub_lang: None,
                    video_codec: "h264",
                    probe: is_ready(big_name),
                },
            ];
            install_movie_versions(&couch, number, &versions);
        };
    install_pair(
        60,
        "b6000000000000000000000000000001",
        "b6000000000000000000000000000002",
        "oak-720",
        "oak-1080",
    );
    install_pair(
        61,
        "b6100000000000000000000000000001",
        "b6100000000000000000000000000002",
        "pine-720",
        "pine-1080",
    );
    install_pair(
        62,
        "b6200000000000000000000000000001",
        "b6200000000000000000000000000002",
        "yew-720",
        "yew-1080",
    );
    install_pair(
        63,
        "b6300000000000000000000000000001",
        "b6300000000000000000000000000002",
        "ash-720",
        "ash-1080",
    );

    // (a) A keep download for another film NEVER cancels an in-flight `early: true` search.
    let gate_early = Arc::new(Notify::new());
    couch
        .upstream
        .playback_gates
        .lock()
        .unwrap()
        .push_back(Arc::clone(&gate_early));
    let before_a = search_count(&couch);
    let early_reply = home.send(
        "POST",
        "/api/play/movie-10?profile=home",
        Some(&json!({ "early": true }).to_string()),
    );
    assert_eq!(early_reply.status, 202, "{}", early_reply.text());
    let early_id = early_reply.json()["id"].as_str().unwrap().to_owned();
    assert!(poll_until(Duration::from_secs(5), || {
        search_count(&couch) == before_a + 1
    }));

    let keep_other = play_and_wait(&home, "movie-60", &json!({ "keep": true }));
    assert_eq!(keep_other["status"], "ready", "{keep_other}");
    assert_eq!(stream_name(&keep_other), "oak-720");
    assert_eq!(
        home.page(&format!("/api/play/{early_id}?profile=home"))["status"],
        "searching",
        "keep download must not cancel an early search"
    );
    gate_early.notify_waiters();
    assert_eq!(
        wait_play_terminal(&home, &early_id, "home")["status"],
        "ready"
    );

    // (b) A keep download for the SAME film with the SAME wishes joins the running early search
    // instead of cancelling it or asking AIOStreams twice.
    let phone_caps = json!({
        "containers": ["mkv"],
        "video": ["h264"],
        "audio": ["aac"]
    });
    let tv_caps = json!({
        "containers": ["mkv"],
        "video": ["h264", "hevc"],
        "audio": ["aac"]
    });
    let gate_same = Arc::new(Notify::new());
    couch
        .upstream
        .playback_gates
        .lock()
        .unwrap()
        .push_back(Arc::clone(&gate_same));
    let before_b = search_count(&couch);
    let early_same = home.send(
        "POST",
        "/api/play/movie-61?profile=home",
        Some(&json!({ "early": true, "can_play": phone_caps }).to_string()),
    );
    assert_eq!(early_same.status, 202, "{}", early_same.text());
    let early_same_id = early_same.json()["id"].as_str().unwrap().to_owned();
    assert!(poll_until(Duration::from_secs(5), || {
        search_count(&couch) == before_b + 1
    }));

    let joined_keep = home.send(
        "POST",
        "/api/play/movie-61?profile=home",
        Some(&json!({ "keep": true, "can_play": phone_caps }).to_string()),
    );
    assert_eq!(joined_keep.status, 202, "{}", joined_keep.text());
    assert_eq!(
        joined_keep.json()["id"],
        early_same_id,
        "keep must join the running early search with matching wishes"
    );
    assert_eq!(
        search_count(&couch),
        before_b + 1,
        "joining early search must not ask AIOStreams a second time"
    );
    gate_same.notify_waiters();
    let joined_ready = wait_play_terminal(&home, &early_same_id, "home");
    assert_eq!(joined_ready["status"], "ready", "{joined_ready}");
    assert_eq!(
        stream_name(&joined_ready),
        "pine-720",
        "joined search must apply keep ranking"
    );

    // Different wishes (`can_play`): keep neither hijacks nor cancels the early search.
    let gate_diff = Arc::new(Notify::new());
    couch
        .upstream
        .playback_gates
        .lock()
        .unwrap()
        .push_back(Arc::clone(&gate_diff));
    let before_diff = search_count(&couch);
    let early_tv = home.send(
        "POST",
        "/api/play/movie-62?profile=home",
        Some(&json!({ "early": true, "can_play": tv_caps }).to_string()),
    );
    assert_eq!(early_tv.status, 202, "{}", early_tv.text());
    let early_tv_id = early_tv.json()["id"].as_str().unwrap().to_owned();
    assert!(poll_until(Duration::from_secs(5), || {
        search_count(&couch) == before_diff + 1
    }));
    let keep_phone_reply = home.send(
        "POST",
        "/api/play/movie-62?profile=home",
        Some(&json!({ "keep": true, "can_play": phone_caps }).to_string()),
    );
    assert!(
        matches!(keep_phone_reply.status, 200 | 202),
        "{}",
        keep_phone_reply.text()
    );
    let keep_phone_id = keep_phone_reply.json()["id"].as_str().unwrap().to_owned();
    assert_ne!(
        keep_phone_id, early_tv_id,
        "keep with different wishes must not hijack the TV early search"
    );
    assert_eq!(
        home.page(&format!("/api/play/{early_tv_id}?profile=home"))["status"],
        "searching",
        "early search with different wishes must stay alive"
    );
    gate_diff.notify_waiters();
    assert_eq!(
        wait_play_terminal(&home, &early_tv_id, "home")["status"],
        "ready"
    );
    let keep_phone = wait_play_terminal(&home, &keep_phone_id, "home");
    assert_eq!(keep_phone["status"], "ready", "{keep_phone}");
    assert_eq!(stream_name(&keep_phone), "yew-720");

    // (c) A keep download DOES push aside quiet background look-ahead (`is_ahead`).
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_mins(2));
    let gate_ahead = Arc::new(Notify::new());
    couch
        .upstream
        .playback_gates
        .lock()
        .unwrap()
        .push_back(Arc::clone(&gate_ahead));
    let before_ahead = search_count(&couch);
    let ahead_ref = Arc::clone(&couch.ahead);
    let ahead_thread = std::thread::spawn(move || ahead_ref.step());
    assert!(poll_until(Duration::from_secs(5), || {
        search_count(&couch) == before_ahead + 1
    }));
    let keep_vs_ahead = play_and_wait(&home, "movie-63", &json!({ "keep": true }));
    assert_eq!(keep_vs_ahead["status"], "ready", "{keep_vs_ahead}");
    assert!(
        ahead_thread.join().unwrap().unwrap(),
        "look-ahead must yield immediately to a keep download"
    );
    gate_ahead.notify_waiters();
    std::thread::sleep(Duration::from_millis(40));

    // (d) Household limit (5 running searches) is checked BEFORE cancelling anything.
    // Three pressed searches hold `Turns` slots via gates; the 4th pressed and 5th early wait
    // inside `Turns` so all 5 count toward `running_by_household` (`running == 5`).
    let mut busy_gates = Vec::new();
    for _ in 0..3 {
        let gate = Arc::new(Notify::new());
        couch
            .upstream
            .playback_gates
            .lock()
            .unwrap()
            .push_back(Arc::clone(&gate));
        busy_gates.push(gate);
    }
    let before_busy = search_count(&couch);
    for movie_num in 11..=14 {
        let started = home.send(
            "POST",
            &format!("/api/play/movie-{movie_num}?profile=home"),
            Some("{}"),
        );
        assert_eq!(started.status, 202, "movie-{movie_num}: {}", started.text());
    }
    let fifth_early = home.send(
        "POST",
        "/api/play/movie-15?profile=home",
        Some(&json!({ "early": true }).to_string()),
    );
    assert_eq!(fifth_early.status, 202, "{}", fifth_early.text());
    let fifth_early_id = fifth_early.json()["id"].as_str().unwrap().to_owned();
    assert!(poll_until(Duration::from_secs(5), || {
        search_count(&couch) >= before_busy + 3
    }));

    // Both a keep play and an ordinary play get 409 search_busy WITHOUT cancelling the 5th early search.
    let busy_keep = home.send(
        "POST",
        "/api/play/movie-16?profile=home",
        Some(&json!({ "keep": true }).to_string()),
    );
    assert_eq!(busy_keep.status, 409, "{}", busy_keep.text());
    assert_eq!(busy_keep.json()["error"], "search_busy");
    assert_eq!(
        home.page(&format!("/api/play/{fifth_early_id}?profile=home"))["status"],
        "searching",
        "early search must not be cancelled when household search limit is full"
    );

    let busy_play = home.send("POST", "/api/play/movie-16?profile=home", Some("{}"));
    assert_eq!(busy_play.status, 409, "{}", busy_play.text());
    assert_eq!(busy_play.json()["error"], "search_busy");
    assert_eq!(
        home.page(&format!("/api/play/{fifth_early_id}?profile=home"))["status"],
        "searching",
        "ordinary play over limit must not cancel early search either"
    );

    for gate in busy_gates {
        gate.notify_waiters();
    }
    assert_eq!(
        wait_play_terminal(&home, &fifth_early_id, "home")["status"],
        "ready"
    );
}

#[test]
fn keep_choice_uses_quality_for_cropped_widescreen_and_keeps_unknown_last() {
    let couch = Couch::start();
    let home = couch.connect("home");
    home.page("/api/profiles");

    // 2.39:1 cinema 720p (1280x534) counts as 720p quality and beats a huge 1080p, 480p, unknown
    // resolution, and unknown-size versions.
    let scope_720 = [
        KeepVersion {
            id_hex: "b4800000000000000000000000000001",
            release: "rel-48-scope-720",
            name: "cinema-720p",
            cached: true,
            resolution: "720p",
            height: 534,
            size_bytes: Some(1_500_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("cinema-720p"),
        },
        KeepVersion {
            id_hex: "b4800000000000000000000000000002",
            release: "rel-48-huge-1080",
            name: "huge-1080p",
            cached: true,
            resolution: "1080p",
            height: 1080,
            size_bytes: Some(6_000_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("huge-1080p"),
        },
        KeepVersion {
            id_hex: "b4800000000000000000000000000003",
            release: "rel-48-sd-480",
            name: "sd-480p",
            cached: true,
            resolution: "480p",
            height: 480,
            size_bytes: Some(1_300_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("sd-480p"),
        },
        KeepVersion {
            id_hex: "b4800000000000000000000000000004",
            release: "rel-48-unknown-res",
            name: "unknown-res",
            cached: true,
            resolution: "",
            height: 0,
            size_bytes: Some(1_200_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("unknown-res"),
        },
        KeepVersion {
            id_hex: "b4800000000000000000000000000005",
            release: "rel-48-unknown-size",
            name: "unknown-size",
            cached: true,
            resolution: "720p",
            height: 720,
            size_bytes: None,
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("unknown-size"),
        },
    ];
    install_movie_versions(&couch, 48, &scope_720);
    let pick_720 = play_and_wait(&home, "movie-48", &json!({ "keep": true }));
    assert_eq!(pick_720["status"], "ready", "{pick_720}");
    assert_eq!(stream_name(&pick_720), "cinema-720p");

    // Ultra-wide 2.76:1 1080p (1920x696) stays in the HD tier ahead of unknown resolution and unknown size.
    let scope_1080 = [
        KeepVersion {
            id_hex: "b4900000000000000000000000000001",
            release: "rel-49-unknown-res",
            name: "unknown-qual",
            cached: true,
            resolution: "",
            height: 0,
            size_bytes: Some(1_200_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("unknown-qual"),
        },
        KeepVersion {
            id_hex: "b4900000000000000000000000000002",
            release: "rel-49-scope-1080",
            name: "cinema-1080p",
            cached: true,
            resolution: "1080p",
            height: 696,
            size_bytes: Some(2_500_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("cinema-1080p"),
        },
        KeepVersion {
            id_hex: "b4900000000000000000000000000003",
            release: "rel-49-unknown-size",
            name: "nosize-hd",
            cached: true,
            resolution: "720p",
            height: 720,
            size_bytes: None,
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("nosize-hd"),
        },
    ];
    install_movie_versions(&couch, 49, &scope_1080);
    let pick_1080 = play_and_wait(&home, "movie-49", &json!({ "keep": true }));
    assert_eq!(pick_1080["status"], "ready", "{pick_1080}");
    assert_eq!(stream_name(&pick_1080), "cinema-1080p");

    // Unknown resolution stays below 720p, and unknown size stays last of all.
    let unknown_only = [
        KeepVersion {
            id_hex: "b5000000000000000000000000000001",
            release: "rel-50-nosize",
            name: "last-nosize",
            cached: true,
            resolution: "1080p",
            height: 1080,
            size_bytes: None,
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("last-nosize"),
        },
        KeepVersion {
            id_hex: "b5000000000000000000000000000002",
            release: "rel-50-unknown-res",
            name: "known-size-unknown-res",
            cached: true,
            resolution: "",
            height: 0,
            size_bytes: Some(1_500_000_000),
            audio_lang: "eng",
            sub_lang: None,
            video_codec: "h264",
            probe: is_ready("known-size-unknown-res"),
        },
    ];
    install_movie_versions(&couch, 50, &unknown_only);
    let pick_fallback = play_and_wait(&home, "movie-50", &json!({ "keep": true }));
    assert_eq!(pick_fallback["status"], "ready", "{pick_fallback}");
    assert_eq!(stream_name(&pick_fallback), "known-size-unknown-res");
}

#[test]
fn places_checks_known_first_stops_at_deadline_and_never_blocks_watched_on_other_film() {
    let couch = Couch::start();
    let home = couch.connect("home");
    let now = common::now_ms();

    home.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    // (a) Put 26 older watched movies in history AFTER the initial row build so the oldest
    // (movie-295) is beyond QUICK_SEEN_TITLES (24) and NOT cached in couch.db. An older place
    // for movie-295 must count as `older` without ever fetching /3/movie/295 from TMDB.
    {
        let mut extra = couch.upstream.extra_history.lock().unwrap();
        let rows = extra.entry("home-owner".to_owned()).or_default();
        for offset in 0..26_u64 {
            let movie_num = 270 + offset;
            rows.push(json!({
                "played": true,
                "playCount": 1,
                "positionMs": 0,
                "durationMs": 6_000_000,
                "lastPlayedAt": now - (offset.cast_signed() + 5) * DAY_MS,
                "item": {
                    "Id": format!("a11201{movie_num:012x}ffffffff000000"),
                    "Name": format!("Archive {movie_num}"),
                    "Type": "Movie",
                    "RunTimeTicks": 60_000_000_000_i64,
                }
            }));
        }
    }
    let archive_id = couch::title::TitleId::parse("movie-295").unwrap();
    assert!(
        couch
            .refresher
            .library
            .store
            .title_for("home", &archive_id, "en")
            .unwrap()
            .is_none(),
        "movie-295 must start uncached"
    );
    couch.upstream.tmdb_asked.lock().unwrap().clear();

    let older_uncached = post_places(
        &home,
        &json!({
            "places": [{
                "id": "movie-295",
                "position_ms": 1_200_000,
                "duration_ms": 6_000_000,
                "at_ms": now - 40 * DAY_MS
            }]
        }),
    );
    assert_eq!(older_uncached.status, 200, "{}", older_uncached.text());
    assert_eq!(older_uncached.json(), json!({ "taken": 0, "older": 1 }));
    let tmdb_calls = couch.upstream.tmdb_asked();
    assert!(
        !tmdb_calls
            .iter()
            .any(|path| path.starts_with("/3/movie/295")),
        "older entry must not fetch uncached title from TMDB: {tmdb_calls:?}"
    );
    assert!(
        couch
            .refresher
            .library
            .store
            .title_for("home", &archive_id, "en")
            .unwrap()
            .is_none(),
        "movie-295 must remain uncached after being skipped as older"
    );

    // (b) Deadline stops cleanly: what finished is persisted and counted, the rest answers
    // 503 not_ready, and the next call continues with the remaining entries.
    couch
        .playback
        .set_test_places_deadline(Duration::from_millis(240));
    couch
        .upstream
        .watched_write_delay_ms
        .store(120, Ordering::SeqCst);
    let batch: Vec<Value> = (51..=55)
        .map(|movie_num| {
            json!({
                "id": format!("movie-{movie_num}"),
                "position_ms": 3_000_000,
                "duration_ms": 6_000_000,
                "at_ms": now - 600_000
            })
        })
        .collect();
    let partial = post_places(&home, &json!({ "places": batch }));
    assert_eq!(partial.status, 503, "{}", partial.text());
    assert_eq!(partial.json()["error"], "not_ready");

    let done_first_pass = aio_write_calls(&couch).len();
    assert!(
        (1..5).contains(&done_first_pass),
        "expected partial progress before deadline, got {done_first_pass} writes"
    );
    let home_partial = home.page("/api/home?profile=home");
    let continue_partial = words(&row(&home_partial, "continue_watching").unwrap()["titles"]);
    assert!(
        continue_partial.contains(&"movie-51".to_owned()),
        "already-synced entry must be persisted and visible right after 503: {continue_partial:?}"
    );

    // Retry the exact same batch once deadline/upstream allow: done entries skip as older and the rest finish.
    couch
        .upstream
        .watched_write_delay_ms
        .store(0, Ordering::SeqCst);
    couch
        .playback
        .set_test_places_deadline(Duration::from_secs(30));
    let resumed = post_places(&home, &json!({ "places": batch }));
    assert_eq!(resumed.status, 200, "{}", resumed.text());
    assert_eq!(
        resumed.json(),
        json!({ "taken": 5 - done_first_pass, "older": done_first_pass })
    );
    assert_eq!(
        aio_write_calls(&couch).len(),
        5,
        "already-synced entries must not be written twice"
    );

    // (c) TV press on "Watched" (`PUT /api/watched/{other}`) NEVER waits while a phone's
    // `POST /api/places` is fetching titles or writing another film.
    let tmdb_arrived = Arc::new(AtomicBool::new(false));
    let tmdb_release = Arc::new(Notify::new());
    couch.upstream.path_gates.lock().unwrap().insert(
        "/3/movie/256".to_owned(),
        (Arc::clone(&tmdb_arrived), Arc::clone(&tmdb_release)),
    );
    let movie257_packed = couch::title::TitleId::parse("movie-257")
        .unwrap()
        .packed_item_id()
        .unwrap();
    let write_arrived = Arc::new(AtomicBool::new(false));
    let write_release = Arc::new(Notify::new());
    couch.upstream.path_gates.lock().unwrap().insert(
        format!("/UserItems/{movie257_packed}/UserData"),
        (Arc::clone(&write_arrived), Arc::clone(&write_release)),
    );

    let phone_batch = json!({
        "places": [
            {
                "id": "movie-256",
                "position_ms": 2_400_000,
                "duration_ms": 6_000_000,
                "at_ms": now - 300_000
            },
            {
                "id": "movie-257",
                "position_ms": 2_400_000,
                "duration_ms": 6_000_000,
                "at_ms": now - 240_000
            }
        ]
    });
    let places_reply = std::thread::scope(|scope| {
        let phone = couch.connect("home");
        let places_thread = scope.spawn(move || post_places(&phone, &phone_batch));

        // 1. Wait until sync_places is blocked fetching /3/movie/256 from TMDB.
        assert!(poll_until(Duration::from_secs(5), || {
            tmdb_arrived.load(Ordering::SeqCst)
        }));
        let tv_mark_first = home.send(
            "PUT",
            "/api/watched/movie-10?profile=home",
            Some(r#"{"watched":true}"#),
        );
        assert_eq!(tv_mark_first.status, 200, "{}", tv_mark_first.text());
        assert_eq!(tv_mark_first.json()["is_watched"], true);
        tmdb_release.notify_one();

        // 2. Wait until sync_places is blocked mid-AIOStreams write for movie-257.
        assert!(poll_until(Duration::from_secs(5), || {
            write_arrived.load(Ordering::SeqCst)
        }));
        let tv_mark_second = home.send(
            "PUT",
            "/api/watched/movie-11?profile=home",
            Some(r#"{"watched":true}"#),
        );
        assert_eq!(tv_mark_second.status, 200, "{}", tv_mark_second.text());
        assert_eq!(tv_mark_second.json()["is_watched"], true);
        write_release.notify_one();

        places_thread.join().unwrap()
    });
    assert_eq!(places_reply.status, 200, "{}", places_reply.text());
    assert_eq!(places_reply.json(), json!({ "taken": 2, "older": 0 }));

    // Neither the TV watched presses nor the phone's synced places were lost in SQLite.
    assert_eq!(
        home.page("/api/title/movie-10?profile=home")["is_watched"],
        true
    );
    assert_eq!(
        home.page("/api/title/movie-11?profile=home")["is_watched"],
        true
    );
    let home_final = home.page("/api/home?profile=home");
    let continue_final = words(&row(&home_final, "continue_watching").unwrap()["titles"]);
    assert!(continue_final.contains(&"movie-256".to_owned()));
    assert!(continue_final.contains(&"movie-257".to_owned()));
}

#[test]
fn a_mark_made_while_aiostreams_is_being_read_is_not_lost() {
    let couch = Couch::start();
    let home = couch.connect("home");
    home.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    // One more watched film nobody ever looked up: the list has been read, and the look waits for TMDB.
    couch
        .upstream
        .extra_history
        .lock()
        .unwrap()
        .entry("home-owner".to_owned())
        .or_default()
        .push(json!({
            "played": true,
            "playCount": 1,
            "positionMs": 0,
            "durationMs": 6_000_000,
            "lastPlayedAt": common::now_ms() - DAY_MS,
            "item": {
                "Id": format!("a11201{:012x}ffffffff000000", 296),
                "Name": "Archive 296",
                "Type": "Movie",
                "RunTimeTicks": 60_000_000_000_i64,
            }
        }));
    let arrived = Arc::new(AtomicBool::new(false));
    let release = Arc::new(Notify::new());
    couch.upstream.path_gates.lock().unwrap().insert(
        "/3/movie/296".to_owned(),
        (Arc::clone(&arrived), Arc::clone(&release)),
    );
    let library = &couch.refresher.library;
    let profile = library
        .profiles_of("home")
        .unwrap()
        .into_iter()
        .find(|profile| profile.id == "home")
        .unwrap();
    std::thread::scope(|scope| {
        let look = scope.spawn(|| library.refresh_watch(&profile, "en").unwrap());
        assert!(poll_until(Duration::from_secs(5), || arrived.load(Ordering::SeqCst)));
        let marked = home.send(
            "PUT",
            "/api/watched/movie-10?profile=home",
            Some(r#"{"watched":true}"#),
        );
        assert_eq!(marked.status, 200, "{}", marked.text());
        release.notify_one();
        look.join().unwrap();
    });
    let watched =
        |id: &str| home.page(&format!("/api/title/{id}?profile=home"))["is_watched"].clone();
    assert_eq!(watched("movie-10"), true, "the mark made meanwhile");
    assert_eq!(watched("movie-296"), true, "what AIOStreams told");
}

#[test]
fn places_skips_broken_short_duration_as_neither_taken_nor_older() {
    let couch = Couch::start();
    let home = couch.connect("home");
    home.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    let now = common::now_ms();
    let reply = post_places(
        &home,
        &json!({
            "places": [
                // Truncated 5-second duration on a 100-minute movie -> skipped.
                {
                    "id": "movie-38",
                    "position_ms": 5_000,
                    "duration_ms": 5_000,
                    "at_ms": now - 300_000
                },
                // 1 ms / 1 ms -> skipped.
                {
                    "id": "movie-39",
                    "position_ms": 1,
                    "duration_ms": 1,
                    "at_ms": now - 240_000
                },
                // 2-minute notice clip on a 50-minute episode -> skipped.
                {
                    "id": "series-1000",
                    "season": 1,
                    "episode": 6,
                    "position_ms": 120_000,
                    "duration_ms": 120_000,
                    "at_ms": now - 180_000
                },
                // Real length on movie-35 -> taken.
                {
                    "id": "movie-35",
                    "position_ms": 5_520_000,
                    "duration_ms": 6_000_000,
                    "at_ms": now - 120_000
                }
            ]
        }),
    );
    assert_eq!(reply.status, 200, "{}", reply.text());
    assert_eq!(
        reply.json(),
        json!({ "taken": 1, "older": 0 }),
        "broken lengths must count as neither taken nor older"
    );
    assert_eq!(aio_write_calls(&couch).len(), 1);
    assert_eq!(
        home.page("/api/title/movie-38?profile=home")["is_watched"],
        false
    );
    assert_eq!(
        home.page("/api/title/movie-39?profile=home")["is_watched"],
        false
    );
    assert_eq!(
        home.page("/api/title/movie-35?profile=home")["is_watched"],
        true
    );
    let series_page = home.page("/api/title/series-1000?profile=home&season=1");
    assert_eq!(series_page["episodes"][5]["is_watched"], false);
}

#[test]
fn places_sends_watch_timestamp_so_two_offline_phones_keep_the_newer_place() {
    let couch = Couch::start();
    let phone_a = couch.connect("home");
    let phone_b = couch.connect("home");
    phone_a.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    let now = common::now_ms();
    let watched_earlier_ms = now - 2 * 3_600_000;
    let watched_later_ms = now - 3_600_000;
    let watched_oldest_ms = now - 3 * 3_600_000;
    let earlier_iso = jiff::Timestamp::from_millisecond(watched_earlier_ms)
        .unwrap()
        .to_string();

    // Phone A watched movie-30 offline at 10:00 (20%) and reconnects first at 12:00.
    let first_sync = post_places(
        &phone_a,
        &json!({
            "places": [{
                "id": "movie-30",
                "position_ms": 1_200_000,
                "duration_ms": 6_000_000,
                "at_ms": watched_earlier_ms
            }]
        }),
    );
    assert_eq!(first_sync.status, 200, "{}", first_sync.text());
    assert_eq!(first_sync.json(), json!({ "taken": 1, "older": 0 }));

    let reports = couch.upstream.aio_reports();
    let movie30_id = couch::title::TitleId::parse("movie-30")
        .unwrap()
        .packed_item_id()
        .unwrap();
    let user_data_report = reports
        .iter()
        .find(|(_, path, _)| path == &format!("/UserItems/{movie30_id}/UserData"))
        .expect("UserData call must be recorded");
    assert_eq!(
        user_data_report.2["LastPlayedDate"], earlier_iso,
        "UserData body must include LastPlayedDate of watching time"
    );

    // Phone B watched movie-30 offline at 11:00 (70%) and reconnects afterwards at 12:05:
    // must NOT be discarded as older, and must move movie-30 forward to 70%.
    let second_sync = post_places(
        &phone_b,
        &json!({
            "places": [{
                "id": "movie-30",
                "position_ms": 4_200_000,
                "duration_ms": 6_000_000,
                "at_ms": watched_later_ms
            }]
        }),
    );
    assert_eq!(second_sync.status, 200, "{}", second_sync.text());
    assert_eq!(
        second_sync.json(),
        json!({ "taken": 1, "older": 0 }),
        "newer offline watch from second phone must beat older watch synced first"
    );
    let home_after = phone_b.page("/api/home?profile=home");
    assert!(
        (home_after["titles"]["movie-30"]["place"]["at"]
            .as_f64()
            .unwrap()
            - 0.7)
            .abs()
            < 0.001,
        "expected movie-30 at 0.7, got {}",
        home_after["titles"]["movie-30"]["place"]
    );

    // Finished places send `DatePlayed` in the query string of POST /UserPlayedItems/{id}.
    let finished_first = post_places(
        &phone_a,
        &json!({
            "places": [{
                "id": "movie-31",
                "position_ms": 5_700_000,
                "duration_ms": 6_000_000,
                "at_ms": watched_earlier_ms
            }]
        }),
    );
    assert_eq!(finished_first.status, 200, "{}", finished_first.text());
    assert_eq!(finished_first.json(), json!({ "taken": 1, "older": 0 }));
    let movie31_id = couch::title::TitleId::parse("movie-31")
        .unwrap()
        .packed_item_id()
        .unwrap();
    let expected_query = format!(
        "POST /UserPlayedItems/{movie31_id}?DatePlayed={}",
        couch::fetch::encoded(&earlier_iso)
    );
    assert!(
        couch
            .upstream
            .aio_asked()
            .iter()
            .any(|asked| asked == &expected_query),
        "UserPlayedItems must send DatePlayed query param: {:?}",
        couch.upstream.aio_asked()
    );

    // An older watch (09:00) on movie-31 is skipped as older, while a newer watch (11:00) is taken.
    let older_watch = post_places(
        &phone_b,
        &json!({
            "places": [{
                "id": "movie-31",
                "position_ms": 3_000_000,
                "duration_ms": 6_000_000,
                "at_ms": watched_oldest_ms
            }]
        }),
    );
    assert_eq!(older_watch.status, 200, "{}", older_watch.text());
    assert_eq!(older_watch.json(), json!({ "taken": 0, "older": 1 }));

    let newer_rewatch = post_places(
        &phone_b,
        &json!({
            "places": [{
                "id": "movie-31",
                "position_ms": 5_700_000,
                "duration_ms": 6_000_000,
                "at_ms": watched_later_ms
            }]
        }),
    );
    assert_eq!(newer_rewatch.status, 200, "{}", newer_rewatch.text());
    assert_eq!(newer_rewatch.json(), json!({ "taken": 1, "older": 0 }));
}
