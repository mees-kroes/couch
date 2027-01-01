//! Which version of a film comes first when there are several. One that is ready always goes before a download, also when
//! somebody refused it another day or when it stopped halfway once.

use std::time::Duration;

use serde_json::{Value, json};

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

/// The name of a version, whether the list calls it ready, and its picture.
type Version<'name> = (&'name str, bool, &'name str);

/// A film with these versions.
fn film(couch: &Couch, number: u64, versions: &[Version<'_>]) {
    let mut sources = Vec::new();
    for (at, (name, is_ready, picture)) in versions.iter().enumerate() {
        let path = address(number, name);
        let id = format!("a{number}{at:028}");
        sources.push(make_aio_source(
            &id,
            &format!("https://aio.example{path}"),
            *is_ready,
            picture,
            &format!("{name}.mkv"),
        ));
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
}

fn answers(couch: &Couch, number: u64, name: &str, answer: ProbeMock) {
    couch
        .upstream
        .stream_probe_replies
        .lock()
        .unwrap()
        .insert(address(number, name), answer);
}

/// Presses Play on a new day: nothing of an earlier search is used.
fn press(device: &Device<'_>, number: u64) -> Value {
    ask(
        device,
        &format!("/api/play/movie-{number}?profile=home"),
        &json!({ "refresh": true }),
    )
}

fn ask(device: &Device<'_>, path: &str, body: &Value) -> Value {
    let reply = device.send("POST", path, Some(&body.to_string()));
    assert_eq!(reply.status, 200, "{}", reply.text());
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

/// "Try another one".
fn refuse(device: &Device<'_>, answer: &Value) -> Value {
    step(device, answer, "reject", &json!({}))
}

/// The player gave up on it, somebody did not.
fn gave_up(device: &Device<'_>, answer: &Value) -> Value {
    step(device, answer, "reject", &json!({ "once": true }))
}

/// The name of the version that plays now, or how the play stands.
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

fn crossed_off(answer: &Value) -> Vec<String> {
    answer["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|group| group["files"].as_array().unwrap())
        .filter(|file| file["is_rejected"] == true)
        .map(|file| file["id"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_version_refused_another_day_still_goes_before_a_download() {
    let couch = Couch::start();
    let home = couch.connect("home");
    film(
        &couch,
        861,
        &[
            ("best", true, "1080p"),
            ("small", true, "720p"),
            ("far", false, "2160p"),
        ],
    );

    let first = press(&home, 861);
    assert_eq!(plays(&first), "best");
    let second = refuse(&home, &first);
    assert_eq!(plays(&second), "small");
    assert_eq!(crossed_off(&second), [first["chosen"].as_str().unwrap()]);

    // In this play no stays no: now there is only a download left. Who does not want to wait gets the way out.
    let waiting = refuse(&home, &second);
    assert_eq!(plays(&waiting), "fetching");
    assert_eq!(waiting["instead"], first["chosen"], "not the one just left");
    let play_id = waiting["id"].as_str().unwrap();
    let still = home.page(&format!("/api/play/{play_id}?profile=home"));
    assert_eq!(plays(&still), "fetching");
    assert_eq!(still["instead"], first["chosen"]);
    let asked = probed_paths(&couch)
        .into_iter()
        .filter(|path| *path == address(861, "far"))
        .count();
    assert_eq!(asked, 1);

    // Another day both are ready still, and nothing is downloaded. The one refused longest ago comes first.
    let later = press(&home, 861);
    assert_eq!(plays(&later), "best");
    assert!(crossed_off(&later).is_empty(), "{later}");
    std::thread::sleep(Duration::from_millis(5));
    assert_eq!(plays(&refuse(&home, &later)), "small");
    assert_eq!(plays(&press(&home, 861)), "small");
    let asked = probed_paths(&couch)
        .into_iter()
        .filter(|path| *path == address(861, "far"))
        .count();
    assert_eq!(asked, 1, "the download is not touched any more");
}

#[test]
fn a_version_nobody_refused_goes_before_one_that_was() {
    let couch = Couch::start();
    let home = couch.connect("home");
    film(
        &couch,
        862,
        &[
            ("best", true, "2160p"),
            ("plain", true, "480p"),
            ("far", false, "2160p"),
        ],
    );
    let first = press(&home, 862);
    assert_eq!(plays(&first), "best");
    refuse(&home, &first);
    assert_eq!(plays(&press(&home, 862)), "plain");
    // Somebody else in the house never refused it.
    let other = ask(
        &home,
        "/api/play/movie-862?profile=home-kids",
        &json!({ "refresh": true }),
    );
    assert_eq!(plays(&other), "best");
}

#[test]
fn who_asks_for_a_refused_version_by_hand_takes_the_refusal_back() {
    let couch = Couch::start();
    let home = couch.connect("home");
    film(
        &couch,
        863,
        &[("best", true, "1080p"), ("small", true, "720p")],
    );
    let first = press(&home, 863);
    let refused = refuse(&home, &first);
    assert_eq!(plays(&refused), "small");
    let back = step(
        &home,
        &refused,
        "choose",
        &json!({ "file": first["chosen"] }),
    );
    assert_eq!(plays(&back), "best");
    assert!(crossed_off(&back).is_empty(), "{back}");
    assert_eq!(plays(&press(&home, 863)), "best");
}

#[test]
fn a_version_that_stopped_halfway_gets_a_second_try_before_a_download() {
    let couch = Couch::start();
    let home = couch.connect("home");
    film(
        &couch,
        864,
        &[
            ("best", true, "1080p"),
            ("small", true, "720p"),
            ("far", false, "2160p"),
        ],
    );
    let first = press(&home, 864);
    assert_eq!(plays(&first), "best");
    let second = gave_up(&home, &first);
    assert_eq!(plays(&second), "small");
    assert!(crossed_off(&second).is_empty(), "{second}");
    // Never the very one that just stopped.
    let third = gave_up(&home, &second);
    assert_eq!(plays(&third), "best");
    let fourth = gave_up(&home, &third);
    assert_eq!(plays(&fourth), "small");
    // Both had their two tries.
    let waiting = gave_up(&home, &fourth);
    assert_eq!(plays(&waiting), "fetching");
    assert_eq!(waiting["instead"], first["chosen"]);
    // Out of the waiting it goes on at once.
    let out = step(
        &home,
        &waiting,
        "choose",
        &json!({ "file": waiting["instead"] }),
    );
    assert_eq!(plays(&out), "best");
    assert_eq!(plays(&press(&home, 864)), "best", "nothing is remembered");
}

#[test]
fn a_version_that_only_said_it_was_ready_is_not_waited_for_while_another_one_is_ready() {
    let couch = Couch::start();
    let home = couch.connect("home");
    film(
        &couch,
        865,
        &[
            ("boasts", true, "2160p"),
            ("honest", true, "1080p"),
            ("far", false, "2160p"),
        ],
    );
    let first = press(&home, 865);
    assert_eq!(plays(&first), "boasts");
    // The player got the little film that says it is still being downloaded.
    answers(&couch, 865, "boasts", is_on_its_way());
    let checked = step(&home, &first, "check", &json!({}));
    assert_eq!(plays(&checked), "honest");

    // When it was the only one that is ready, it is waited for, and there is no way out to offer.
    film(
        &couch,
        866,
        &[("alone", true, "1080p"), ("far", false, "720p")],
    );
    let alone = press(&home, 866);
    assert_eq!(plays(&alone), "alone");
    answers(&couch, 866, "alone", is_on_its_way());
    let waiting = step(&home, &alone, "check", &json!({}));
    assert_eq!(plays(&waiting), "fetching");
    assert!(waiting.get("instead").is_none(), "{waiting}");
    let asked = probed_paths(&couch);
    assert!(!asked.contains(&address(866, "far")), "{asked:?}");
}

#[test]
fn a_boasting_version_makes_way_for_one_that_was_refused_another_day() {
    let couch = Couch::start();
    let home = couch.connect("home");
    film(
        &couch,
        867,
        &[
            ("best", true, "1080p"),
            ("boasts", true, "720p"),
            ("far", false, "2160p"),
        ],
    );
    let first = press(&home, 867);
    assert_eq!(plays(&first), "best");
    refuse(&home, &first);
    answers(&couch, 867, "boasts", is_on_its_way());
    let later = press(&home, 867);
    assert_eq!(plays(&later), "best", "{later}");
}
