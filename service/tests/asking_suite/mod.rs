//! Versions and subtitles are asked for by the number that most places know, and however many subtitles come back, the
//! ones that people read are among them, the closest to the file first.

use std::{sync::atomic::Ordering, time::Duration};

use serde_json::{Value, json};

use crate::common::{Couch, Device};

/// Presses Play and gives the first answer that has something to play.
fn ready(device: &Device<'_>, title: &str, body: &str) -> Value {
    let mut answer = device
        .send(
            "POST",
            &format!("/api/play/{title}?profile=home"),
            Some(body),
        )
        .json();
    let play_id = answer["id"].as_str().unwrap().to_owned();
    for _ in 0..100 {
        if answer["status"] == "ready" {
            return answer;
        }
        std::thread::sleep(Duration::from_millis(50));
        answer = device.page(&format!("/api/play/{play_id}?profile=home"));
    }
    panic!("{title} never got ready: {answer}");
}

fn report(device: &Device<'_>, play: &Value) {
    let play_id = play["id"].as_str().unwrap();
    let told = device.send(
        "POST",
        &format!("/api/play/{play_id}/report?profile=home"),
        Some(r#"{"event":"start","position_ms":0,"duration_ms":3000000}"#),
    );
    assert_eq!(told.status, 200, "{}", told.text());
}

#[test]
fn versions_are_asked_for_by_the_imdb_number_and_the_place_stays_where_it_was() {
    let couch = Couch::start_custom(|_, upstream, _| {
        upstream.has_real_imdb_ids.store(true, Ordering::SeqCst);
    });
    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    let episode = ready(&device, "series-1000", r#"{"season":1,"episode":5}"#);
    report(&device, &episode);
    let film = ready(&device, "movie-31", "{}");
    report(&device, &film);

    let asked: Vec<String> = couch
        .upstream
        .aio_asked()
        .into_iter()
        .filter(|path| path.contains("PlaybackInfo"))
        .collect();
    let by_imdb = [
        // tt9001000, season 1, episode 5
        format!("a14102{:012x}00010005000000", 9_001_000_u64),
        format!("a11101{:012x}ffffffff000000", 9_000_031_u64),
    ];
    for item in &by_imdb {
        assert!(
            asked.iter().any(|path| path.contains(item.as_str())),
            "{item} in {asked:?}"
        );
    }
    assert!(
        asked
            .iter()
            .all(|path| by_imdb.iter().any(|item| path.contains(item.as_str()))),
        "nothing is asked for by the other number: {asked:?}"
    );

    // What AIOStreams keeps about a title does not move to another number.
    let reports = couch.upstream.aio_reports();
    assert_eq!(
        reports[0].2["ItemId"],
        format!("a14202{:012x}00010005000000", 1000)
    );
    assert_eq!(
        reports[1].2["ItemId"],
        format!("a11201{:012x}ffffffff000000", 31)
    );
}

fn subtitle(index: usize, language: &str, title: &str, is_external: bool) -> Value {
    json!({
        "Type": "Subtitle", "Index": index, "Codec": if is_external { "webvtt" } else { "subrip" },
        "Language": language, "Title": title, "IsExternal": is_external, "IsTextSubtitleStream": true,
        "DeliveryUrl": is_external.then(|| format!("/Videos/item/file/Subtitles/{index}/0/Stream.vtt?ApiKey=ignored")),
    })
}

/// A well-known film: forty languages inside, and hundreds more from outside with Dutch far down the list.
fn film_with_many_subtitles() -> (Value, Value) {
    let mut inside = vec![
        json!({ "Type": "Video", "Index": 0, "Codec": "h264", "Width": 1920, "Height": 1080 }),
        json!({ "Type": "Audio", "Index": 1, "Codec": "aac", "Language": "eng", "IsDefault": true }),
    ];
    for index in 2..42 {
        inside.push(subtitle(index, "eng", "", false));
    }
    let mut all = inside.clone();
    for number in 0..90 {
        all.push(subtitle(
            42 + number,
            "eng",
            &format!("The.Lamp.Keeper.2019.1080p.WEB.x264-PINE{number}"),
            true,
        ));
    }
    let mut dutch = |title: &str| {
        let index = all.len();
        all.push(subtitle(index, "nld", title, true));
        index
    };
    let from_the_web = dutch("The.Lamp.Keeper.2019.1080p.AMZN.WEB-DL.x264-ELM");
    for number in 0..9 {
        dutch(&format!(
            "The.Lamp.Keeper.2019.EXTENDED.720p.WEB.x264-PINE{number}"
        ));
    }
    let same_disc = dutch("The.Lamp.Keeper.2019.720p.BluRay.x264-ELM");
    let same_makers = dutch("The Lamp Keeper 2019 720p BluRay x264-OAK");
    let same_name = dutch("The.Lamp.Keeper.2019.1080p.BluRay.x264-OAK");
    let nothing_said = dutch("Dutch");
    for number in 0..200 {
        let index = all.len();
        let language = ["spa", "fra", "por", "ita", "pol", "tur", "ara"][number % 7];
        all.push(subtitle(index, language, "The.Lamp.Keeper.2019", true));
    }
    let source = |streams: Vec<Value>| {
        json!({
            "Id": "ac100000000000000000000000000001", "Type": "Default", "Container": "mkv",
            "Path": "https://cdn.example/lamp.mkv", "Bitrate": 12_000_000, "RunTimeTicks": 60_000_000_000_i64,
            "MediaStreams": streams,
            "aiostreams": {
                "id": "ac100000000000000000000000000001", "cached": true, "resolution": "1080p", "quality": "BluRay",
                "encode": "AVC", "mediaInfoQuality": "probe", "type": "debrid",
                "filename": "The.Lamp.Keeper.2019.1080p.BluRay.x264-OAK.mkv"
            }
        })
    };
    let wanted = json!([
        same_name,
        same_makers,
        same_disc,
        nothing_said,
        from_the_web
    ]);
    (json!([source(inside), source(all)]), wanted)
}

#[test]
fn what_people_read_is_among_hundreds_of_subtitles_and_the_closest_comes_first() {
    let couch = Couch::start();
    let (sources, wanted) = film_with_many_subtitles();
    couch
        .upstream
        .custom_playback
        .lock()
        .unwrap()
        .insert(801, json!([sources[0]]));
    couch.upstream.custom_enrich.lock().unwrap().insert(
        "ac100000000000000000000000000001".to_owned(),
        sources[1].clone(),
    );
    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    let play = ready(&device, "movie-801", "{}");

    let groups = play["subtitles"].as_array().unwrap();
    let of = |language: &str| {
        groups
            .iter()
            .find(|group| group["language"] == language)
            .unwrap_or_else(|| panic!("no {language}: {groups:?}"))["tracks"]
            .as_array()
            .unwrap()
    };
    // Dutch stood at 133 and further, behind everything that used to be kept.
    let dutch = of("nl");
    assert_eq!(dutch.len(), 8, "the closest eight of a language stay");
    assert_eq!(
        dutch[0]["origin"], "matched",
        "made for a file of this name"
    );
    assert_eq!(dutch[1]["origin"], "other");
    // Fetching them shows which ones they are.
    for (track, index) in dutch.iter().zip(wanted.as_array().unwrap()) {
        let before = couch.upstream.aio_asked().len();
        device.get(track["url"].as_str().unwrap());
        let asked = couch.upstream.aio_asked();
        let fetched = asked[before..]
            .iter()
            .find(|path| path.contains("/Subtitles/"))
            .unwrap_or_else(|| panic!("nothing was fetched for {index}"));
        assert!(
            fetched.contains(&format!("/Subtitles/{index}/")),
            "{fetched} is not {index}"
        );
    }

    // Every language has its share, and what is inside the file is all there.
    for language in ["es", "fr", "pt", "it", "pl", "tr", "ar"] {
        assert_eq!(of(language).len(), 8, "{language}");
    }
    let english = of("en");
    assert_eq!(english.len(), 48);
    assert!(
        english[..40]
            .iter()
            .all(|track| track["origin"] == "embedded")
    );
}

#[test]
fn signs_alone_do_not_make_a_version_that_somebody_can_read() {
    let couch = Couch::start();
    let version = |id: &str, bitrate: u64, language: &str, title: &str| {
        json!({
            "Id": id, "Type": "Default", "Container": "mkv", "Path": format!("https://cdn.example/{id}.mkv"),
            "Bitrate": bitrate, "RunTimeTicks": 60_000_000_000_i64,
            "MediaStreams": [
                { "Type": "Video", "Index": 0, "Codec": "h264", "Width": 1920, "Height": 1080 },
                { "Type": "Audio", "Index": 1, "Codec": "aac", "Language": "eng", "IsDefault": true },
                subtitle(2, language, title, false),
            ],
            "aiostreams": { "id": id, "cached": true, "resolution": "1080p", "quality": "WEB-DL", "encode": "AVC",
                "mediaInfoQuality": "probe", "type": "debrid" }
        })
    };
    couch.upstream.custom_playback.lock().unwrap().insert(
        802,
        json!([
            version(
                "ac200000000000000000000000000001",
                9_000_000,
                "nld",
                "Dutch (Forced)"
            ),
            version(
                "ac200000000000000000000000000002",
                5_000_000,
                "nld",
                "Dutch"
            ),
        ]),
    );
    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    let mut settings = device.page("/api/settings?profile=home");
    settings["subtitles"] = json!(["nl"]);
    settings["subtitles_on"] = json!(true);
    let kept = device.send(
        "PUT",
        "/api/settings?profile=home",
        Some(&settings.to_string()),
    );
    assert_eq!(kept.status, 200, "{}", kept.text());
    let play = ready(&device, "movie-802", "{}");
    let files = play["groups"][0]["files"].as_array().unwrap();
    assert_eq!(files[0]["id"], play["chosen"]);
    assert_eq!(files[0]["subtitles"], json!(["nl"]));
    assert_eq!(
        files[1]["subtitles"],
        json!([]),
        "the bigger one only translates signs"
    );
}
