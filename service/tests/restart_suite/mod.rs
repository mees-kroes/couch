//! A film that is on goes on when the service is started again, and nobody loses their place in it.

use std::time::Duration;

use serde_json::{Value, json};

use crate::common::{Couch, Device, Reply};

const LENGTH_MS: u64 = 3_000_000;

fn report(device: &Device<'_>, profile: &str, play_id: &str, body: &Value) -> Reply {
    device.send(
        "POST",
        &format!("/api/play/{play_id}/report?profile={profile}"),
        Some(&body.to_string()),
    )
}

fn at(event: &str, position_ms: u64) -> Value {
    json!({ "event": event, "position_ms": position_ms, "duration_ms": LENGTH_MS, "is_paused": false })
}

/// Presses Play and waits until there is something to play.
fn play(device: &Device<'_>, title: &str, body: &str) -> String {
    let path = format!("/api/play/{title}?profile=home");
    let mut answer = device.send("POST", &path, Some(body)).json();
    let play_id = answer["id"].as_str().unwrap().to_owned();
    for _ in 0..100 {
        if answer["status"] == "ready" {
            return play_id;
        }
        std::thread::sleep(Duration::from_millis(50));
        answer = device.page(&format!("/api/play/{play_id}?profile=home"));
    }
    panic!("{title} never got ready: {answer}");
}

/// How the logbook says that a play went.
fn outcome(couch: &Couch, play_id: &str) -> (String, u64) {
    couch.diary.flush();
    let logbook = rusqlite::Connection::open(couch.diary.db_path()).unwrap();
    logbook
        .query_row(
            "SELECT outcome, position_ms FROM play WHERE play_id = ?1",
            [play_id],
            |row| Ok((row.get(0)?, u64::try_from(row.get::<_, i64>(1)?).unwrap())),
        )
        .unwrap()
}

#[test]
fn a_restart_in_the_middle_of_an_episode_loses_no_place() {
    let mut couch = Couch::start();
    let (header, solo, play_id) = {
        let home = couch.connect("home");
        let play_id = play(&home, "series-1000", r#"{"season":1,"episode":5}"#);
        assert_eq!(report(&home, "home", &play_id, &at("start", 0)).status, 200);
        assert_eq!(
            report(&home, "home", &play_id, &at("progress", 60_000)).status,
            200
        );
        (home.header, couch.connect("solo").header, play_id)
    };
    let before = couch.upstream.aio_reports();
    assert_eq!(before.len(), 2);

    couch.restart();
    // Twenty minutes later the logbook has given the play up, because nobody could say anything about it.
    rusqlite::Connection::open(couch.diary.db_path())
        .unwrap()
        .execute("UPDATE play SET outcome = 'lost'", [])
        .unwrap();
    let home = couch.device(&header);

    // Nobody else can say how far it is, and no play is made up.
    let solo = couch.device(&solo);
    assert_eq!(
        report(&home, "home-kids", &play_id, &at("progress", 1)).status,
        404
    );
    assert_eq!(
        report(&solo, "solo", &play_id, &at("progress", 1)).status,
        404
    );
    let unknown = report(&home, "home", &"0".repeat(32), &at("progress", 1));
    assert_eq!(unknown.status, 404);
    assert_eq!(unknown.json()["error"], "unknown_play");
    assert_eq!(couch.upstream.aio_reports().len(), 2);

    // Couch does not look ahead for a household that watches, also when the film began before the restart.
    let is_watching = |couch: &Couch| {
        couch
            .playback
            .is_household_busy_for_ahead("home", 60_000, 180_000)
    };
    assert!(!is_watching(&couch));
    // The film never stopped, so it is not started again: the next word is how far it is.
    assert_eq!(
        report(&home, "home", &play_id, &at("progress", 1_200_000)).status,
        200
    );
    assert!(is_watching(&couch));
    assert_eq!(outcome(&couch, &play_id), ("playing".to_owned(), 1_200_000));
    // A clip of two minutes is no place in an episode, also now.
    let clip = json!({ "event": "progress", "position_ms": 47_000, "duration_ms": 120_000 });
    assert_eq!(report(&home, "home", &play_id, &clip).status, 200);
    assert_eq!(
        report(&home, "home", &play_id, &at("stop", 2_900_000)).status,
        200
    );
    assert_eq!(
        outcome(&couch, &play_id),
        ("finished".to_owned(), 2_900_000)
    );
    assert!(!is_watching(&couch));

    let reports = couch.upstream.aio_reports();
    assert_eq!(reports.len(), 4);
    assert_eq!(reports[2].0, before[1].0, "the same person");
    assert_eq!(reports[2].1, "/Sessions/Playing/Progress");
    assert_eq!(reports[2].2["ItemId"], before[1].2["ItemId"]);
    assert_eq!(reports[2].2["PositionTicks"], 12_000_000_000_i64);
    assert_eq!(reports[2].2["RunTimeTicks"], 30_000_000_000_i64);
    assert_eq!(reports[3].1, "/Sessions/Playing/Stopped");
    assert_eq!(reports[3].2["ItemId"], before[1].2["ItemId"]);
}

#[test]
fn a_film_that_breaks_after_a_restart_is_still_written_down_as_broken() {
    let mut couch = Couch::start();
    let (header, play_id) = {
        let home = couch.connect("home");
        let play_id = play(&home, "movie-1", "{}");
        assert_eq!(report(&home, "home", &play_id, &at("start", 0)).status, 200);
        (home.header, play_id)
    };
    couch.restart();
    let home = couch.device(&header);
    assert_eq!(
        report(&home, "home", &play_id, &at("failed", 5_000)).status,
        200
    );
    let failed = couch.refresher.library.keep.failed_plays("home").unwrap();
    assert_eq!(
        failed
            .iter()
            .map(|row| row.title_id.as_str())
            .collect::<Vec<_>>(),
        ["movie-1"]
    );
}

#[test]
fn a_play_of_days_ago_is_not_taken_up_again() {
    let mut couch = Couch::start();
    let (header, play_id) = {
        let home = couch.connect("home");
        let play_id = play(&home, "movie-1", "{}");
        (home.header, play_id)
    };
    couch.restart();
    rusqlite::Connection::open(couch.diary.db_path())
        .unwrap()
        .execute("UPDATE play SET started_at = started_at - 259200000", [])
        .unwrap();
    let home = couch.device(&header);
    assert_eq!(
        report(&home, "home", &play_id, &at("progress", 1_000)).status,
        404
    );
    assert!(couch.upstream.aio_reports().is_empty());
}

#[test]
fn what_somebody_saw_elsewhere_goes_together_with_their_household() {
    let mut couch = Couch::start();
    let keep = std::sync::Arc::clone(&couch.refresher.library.keep);
    let now_ms = couch.refresher.library.store.clock_ms();
    for (household, profile) in [("home", "home"), ("moved-out", "moved-out-1")] {
        keep.set_seen_elsewhere(household, profile, "movie-1", now_ms, None)
            .unwrap();
    }
    couch.restart();
    let keep = &couch.refresher.library.keep;
    assert!(keep.is_seen_elsewhere("home", "movie-1").unwrap());
    assert!(!keep.is_seen_elsewhere("moved-out-1", "movie-1").unwrap());
}
