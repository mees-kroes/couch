//! Play goes on where somebody was, however little they saw, and begins at the beginning when there is no such place.

use std::time::Duration;

use serde_json::{Value, json};

use crate::common::{self, Couch, Device};

const EPISODE_MS: i64 = 2_619_249;
const MINUTE_MS: i64 = 60_000;

fn line(item: Value, is_played: bool, position_ms: i64, duration_ms: i64, ago_ms: i64) -> Value {
    json!({
        "played": is_played, "playCount": i32::from(is_played), "positionMs": position_ms,
        "durationMs": duration_ms, "lastPlayedAt": common::now_ms() - ago_ms, "item": item,
    })
}

fn film(number: u64) -> Value {
    let mut item = common::movie_item(number);
    item["RunTimeTicks"] = json!(60_000_000_000_i64);
    item
}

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

fn is_near(value: &Value, wanted: f64) -> bool {
    value
        .as_f64()
        .is_some_and(|held| (held - wanted).abs() < 0.0006)
}

#[test]
fn play_goes_on_after_eighty_seconds_and_starts_again_after_the_end() {
    let couch = Couch::start();
    let episode = |number| common::episode_season_item(1000, 1, number);
    couch.upstream.extra_history.lock().unwrap().insert(
        "home-owner".to_owned(),
        vec![
            // The fifth episode, 80 seconds of it: far too little to call it begun, but this is where they were.
            line(episode(5), false, 80_000, EPISODE_MS, MINUTE_MS),
            // Left in the middle once, and then the next one was played.
            line(episode(3), false, 1_309_624, EPISODE_MS, 2 * MINUTE_MS),
            // Six minutes from the end this one got its tick, so it is over.
            line(episode(2), false, 2_304_939, EPISODE_MS, 8 * MINUTE_MS),
            line(film(31), false, 180_000, 6_000_000, 3 * MINUTE_MS),
            // Watched to the end, and somebody is halfway for the second time.
            line(film(32), true, 3_000_000, 6_000_000, 4 * MINUTE_MS),
            // Watched to the end, the last words of the credits not.
            line(film(33), true, 5_400_000, 6_000_000, 5 * MINUTE_MS),
            line(film(34), false, 5_880_000, 6_000_000, 6 * MINUTE_MS),
            // Watched to the end; what was played last was a clip of two minutes.
            line(film(35), true, 47_000, 120_000, 7 * MINUTE_MS),
        ],
    );
    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    // The card of the next episode says how far it is, and its page as well.
    let home = device.page("/api/home?profile=home");
    let place = &home["titles"]["series-1000"]["place"];
    assert_eq!(
        (&place["season"], &place["episode"]),
        (&json!(1), &json!(5))
    );
    assert!(is_near(&place["at"], 0.031), "{place}");
    let page = device.page("/api/title/series-1000?profile=home&season=1");
    assert!(is_near(&page["title"]["place"]["at"], 0.031), "{page}");
    let part_of = |number: usize| page["episodes"][number - 1]["at"].clone();
    assert!(is_near(&part_of(5), 0.031), "{}", part_of(5));
    assert!(is_near(&part_of(3), 0.5), "{}", part_of(3));
    assert_eq!(page["episodes"][1]["is_watched"], json!(true));
    assert!(is_near(&part_of(2), 1.0), "{}", part_of(2));

    let place_of = |title: &str, body: &str| ready(&device, title, body)["place_at"].clone();
    let fifth = place_of("series-1000", r#"{"season":1,"episode":5}"#);
    assert!(is_near(&fifth, 80_000.0 / 2_619_249.0), "{fifth}");
    let sixth = place_of("series-1000", r#"{"season":1,"episode":6}"#);
    assert!(sixth.is_null(), "never begun: {sixth}");
    let second = place_of("series-1000", r#"{"season":1,"episode":2}"#);
    assert!(second.is_null(), "it has its tick: {second}");
    assert!(is_near(&place_of("movie-31", "{}"), 0.03));
    assert!(is_near(&place_of("movie-32", "{}"), 0.5));
    for title in ["movie-33", "movie-34", "movie-35", "movie-36"] {
        assert!(place_of(title, "{}").is_null(), "{title}");
    }

    let can = device.page("/api/health")["can"].clone();
    assert!(can.as_array().unwrap().contains(&json!("place")), "{can}");
}
