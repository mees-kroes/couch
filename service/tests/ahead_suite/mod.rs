//! Integration tests for background look-ahead (`src/ahead.rs`) and `nothing` home hiding.
use std::{
    collections::HashSet,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

use couch::{
    diary::DIARY_FILE,
    server::{Service, build},
    store::LookAheadOutcome,
    title::TitleId,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::common::{Couch, DOWN, FINE, LIMITED};

const HOUR: Duration = Duration::from_hours(1);
const MINUTE: Duration = Duration::from_mins(1);
const DAY: Duration = Duration::from_hours(24);

fn poll_until(limit: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    condition()
}

fn words(list: &Value) -> Vec<String> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|val| val.as_str().unwrap().to_owned())
        .collect()
}

fn wait_play_terminal(device: &crate::common::Device<'_>, play_id: &str, profile: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let reply = device.get(&format!("/api/play/{play_id}?profile={profile}"));
        assert_eq!(reply.status, 200, "{}", reply.text());
        let body = reply.json();
        if body["status"] != "searching" {
            return body;
        }
        assert!(
            Instant::now() < deadline,
            "play {play_id} never finished searching: {body}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn prepare_home(couch: &Couch, device: &crate::common::Device<'_>, profile: &str) -> Value {
    device.page(&format!("/api/home?profile={profile}"));
    couch.wait_for_all_rows(profile);
    device.page(&format!("/api/home?profile={profile}"))
}

fn playback_info_calls(couch: &Couch) -> Vec<String> {
    couch
        .upstream
        .aio_asked()
        .into_iter()
        .filter(|req| req.contains("/PlaybackInfo"))
        .collect()
}

#[test]
fn order_of_list_and_turns_between_people_including_hidden_active_profile() {
    let couch = Couch::start();
    // Hide the `kids` profile upstream; hidden people still count when they used Couch recently.
    couch
        .upstream
        .hidden_people
        .lock()
        .unwrap()
        .insert("kids".to_owned());

    let device = couch.connect("home");
    drop(prepare_home(&couch, &device, "home"));
    drop(prepare_home(&couch, &device, "home-kids"));
    // Give both people distinct saved titles that are not on their home rows via the real Saved API.
    assert_eq!(
        device
            .send("PUT", "/api/saved/movie-25?profile=home", None)
            .status,
        200
    );
    assert_eq!(
        device
            .send("PUT", "/api/saved/movie-26?profile=home", None)
            .status,
        200
    );
    assert_eq!(
        device
            .send("PUT", "/api/saved/movie-27?profile=home-kids", None)
            .status,
        200
    );
    let home_owner = device.page("/api/home?profile=home");
    let home_kids = device.page("/api/home?profile=home-kids");

    // Verify `home-kids` is indeed marked hidden, yet still included because it opened /api/home.
    let profiles = couch.refresher.library.profiles_of("home").unwrap();
    let kids_profile = profiles.iter().find(|prof| prof.id == "home-kids").unwrap();
    assert_eq!(kids_profile.is_hidden, Some(true));

    // Building the candidate list makes ZERO network calls.
    let aio_before = couch.upstream.aio_asked().len();
    let tmdb_before = couch.upstream.tmdb_asked().len();
    let candidates = couch.ahead.candidates_for_household("home").unwrap();
    assert_eq!(couch.upstream.aio_asked().len(), aio_before);
    assert_eq!(couch.upstream.tmdb_asked().len(), tmdb_before);
    assert!(!candidates.is_empty());

    // Build expected per-person sequence: hero -> first 3 CW -> first 3 of each row -> first 3 saved.
    let expected_for = |page: &Value, saved_ids: &[&str]| -> Vec<String> {
        let mut list = Vec::new();
        if let Some(hero_id) = page["hero"]["id"].as_str() {
            list.push(hero_id.to_owned());
        }
        let rows = page["rows"].as_array().unwrap();
        if let Some(cont) = rows
            .iter()
            .find(|row| row["name"]["key"] == "continue_watching")
        {
            list.extend(words(&cont["titles"]).into_iter().take(3));
        }
        for row in rows
            .iter()
            .filter(|row| row["name"]["key"] != "continue_watching")
        {
            list.extend(words(&row["titles"]).into_iter().take(3));
        }
        for saved in saved_ids.iter().take(3) {
            list.push((*saved).to_owned());
        }
        let mut deduped = Vec::new();
        let mut seen = HashSet::new();
        for item in list {
            if seen.insert(item.clone()) {
                deduped.push(item);
            }
        }
        deduped
    };
    let owner_list = expected_for(&home_owner, &["movie-25", "movie-26"]);
    let kids_list = expected_for(&home_kids, &["movie-27"]);

    // Verify turns between `home` and `home/kids` at the start of the list.
    assert_eq!(candidates[0].profile.id, "home");
    assert_eq!(candidates[0].title.as_str(), owner_list[0]);
    // Continue watching hero `series-1000` must resolve to the episode Play starts (S1E5).
    assert_eq!(candidates[0].title.as_str(), "series-1000");
    assert_eq!(
        (candidates[0].season, candidates[0].episode),
        (Some(1), Some(5))
    );

    assert_eq!(candidates[1].profile.id, "home-kids");
    assert_eq!(candidates[1].title.as_str(), kids_list[0]);

    // No target `(title, season, episode)` appears twice.
    let mut seen_targets = HashSet::new();
    for target in &candidates {
        let key = (target.title.clone(), target.season, target.episode);
        assert!(seen_targets.insert(key.clone()), "duplicate target {key:?}");
    }

    // Unstarted series in home rows resolve to the episode their Play button starts (S1E1).
    let unstarted_series = candidates
        .iter()
        .find(|target| {
            target.title.as_str().starts_with("series-") && target.title.as_str() != "series-1000"
        })
        .expect("should include at least one unstarted series");
    assert_eq!(
        (unstarted_series.season, unstarted_series.episode),
        (Some(1), Some(1))
    );

    // Saved titles appear after the home rows.
    let pos_saved = candidates
        .iter()
        .position(|target| target.title.as_str() == "movie-25");
    assert!(
        pos_saved.is_some(),
        "saved title movie-25 missing from candidates"
    );
    let pos_first_row = candidates
        .iter()
        .position(|target| target.title.as_str() == "movie-4")
        .unwrap();
    assert!(pos_saved.unwrap() > pos_first_row);

    // Locked profile is never included, and profiles that have not used Couch in 7 days drop out.
    assert!(
        candidates
            .iter()
            .all(|target| target.profile.id != "home-locked")
    );
    couch.refresher.library.store.advance_test_clock(8 * DAY);
    let after_week = couch.ahead.candidates_for_household("home").unwrap();
    assert!(
        after_week.is_empty(),
        "inactive profiles after 8 days must be excluded: {after_week:?}"
    );
}

#[test]
fn due_after_22_hours_and_person_own_search_counts() {
    let couch = Couch::start();
    let device = couch.connect("home");
    prepare_home(&couch, &device, "home");

    let candidates = couch.ahead.candidates_for_household("home").unwrap();
    assert!(candidates.len() >= 3);
    let first = candidates[0].clone();
    let second = candidates[1].clone();

    // A person's own early search marks the first candidate so look-ahead skips it.
    let early = device.send(
        "POST",
        &format!(
            "/api/play/{}?profile={}",
            first.title.as_str(),
            first.profile.id
        ),
        Some(
            &json!({
                "season": first.season,
                "episode": first.episode,
                "early": true
            })
            .to_string(),
        ),
    );
    assert!(matches!(early.status, 200 | 202), "{}", early.text());
    let early_id = early.json()["id"].as_str().unwrap().to_owned();
    let done = wait_play_terminal(&device, &early_id, &first.profile.id);
    assert_eq!(done["status"], "ready", "{done}");

    // Advance past the 60 s search quiet window.
    couch
        .refresher
        .library
        .store
        .advance_test_clock(MINUTE + Duration::from_secs(5));

    // Look-ahead must skip `first` (already marked by the person) and look up `second`.
    let state_first = couch
        .refresher
        .library
        .store
        .look_ahead_state("home", &first.title, first.season, first.episode)
        .unwrap()
        .expect("person early search must record look-ahead state");
    assert_eq!(state_first.outcome, LookAheadOutcome::Ready);
    assert!(!state_first.by_ahead);

    assert!(couch.ahead.step().unwrap());
    let state_second = couch
        .refresher
        .library
        .store
        .look_ahead_state("home", &second.title, second.season, second.episode)
        .unwrap()
        .expect("look-ahead must advance to second candidate");
    assert_eq!(state_second.outcome, LookAheadOutcome::Ready);
    assert!(state_second.by_ahead);

    // Exhaust remaining candidates so nothing is due right now.
    let mut safety = 0;
    while couch.ahead.step().unwrap() {
        safety += 1;
        assert!(safety < 100);
    }
    let count_before = playback_info_calls(&couch).len();

    // 21h 55m later: still NOT due.
    couch
        .refresher
        .library
        .store
        .advance_test_clock(21 * HOUR + 55 * MINUTE);
    assert!(!couch.ahead.step().unwrap());
    assert_eq!(playback_info_calls(&couch).len(), count_before);

    // 10m later (>22h): due again!
    couch
        .refresher
        .library
        .store
        .advance_test_clock(10 * MINUTE);
    assert!(couch.ahead.step().unwrap());
    assert!(playback_info_calls(&couch).len() > count_before);
}

#[test]
fn daily_limit_of_40_by_itself_and_rolling_24h() {
    let couch = Couch::start();
    let device = couch.connect("home");
    prepare_home(&couch, &device, "home");

    let candidates = couch.ahead.candidates_for_household("home").unwrap();
    assert!(!candidates.is_empty());

    // Pre-record 39 look-ahead lookups in the last hour, plus 5 person searches (which must NOT count).
    let store = &couch.refresher.library.store;
    let base_now = store.clock_ms();
    for idx in 1..=39_u32 {
        let fake_id = TitleId::parse(&format!("movie-{}", 500 + idx)).unwrap();
        store
            .record_look_ahead(
                "home",
                &fake_id,
                None,
                None,
                base_now - 10_000,
                LookAheadOutcome::Ready,
                100,
                2,
                true,
                22 * 3_600_000,
            )
            .unwrap();
    }
    for idx in 1..=5_u32 {
        let fake_id = TitleId::parse(&format!("movie-{}", 600 + idx)).unwrap();
        store
            .record_look_ahead(
                "home",
                &fake_id,
                None,
                None,
                base_now - 5_000,
                LookAheadOutcome::Ready,
                100,
                2,
                false,
                22 * 3_600_000,
            )
            .unwrap();
    }

    // 40th look-ahead succeeds.
    assert!(couch.ahead.step().unwrap());
    assert_eq!(
        store
            .look_ahead_count_since("home", store.clock_ms() - 86_400_000)
            .unwrap(),
        40
    );

    // 41st look-ahead is blocked by the 40/day limit.
    let calls_at_limit = playback_info_calls(&couch).len();
    assert!(!couch.ahead.step().unwrap());
    assert_eq!(playback_info_calls(&couch).len(), calls_at_limit);

    // Rolling 24h later: quota frees up and look-ahead runs again.
    store.advance_test_clock(DAY + MINUTE);
    assert!(couch.ahead.step().unwrap());
    assert!(playback_info_calls(&couch).len() > calls_at_limit);
}

#[test]
fn waits_while_someone_searches_or_watches() {
    let couch = Couch::start();
    let device = couch.connect("home");
    prepare_home(&couch, &device, "home");

    // 1. Person searches -> look-ahead waits during and for 60s after.
    let started = device.send(
        "POST",
        "/api/play/movie-4?profile=home",
        Some(&json!({}).to_string()),
    );
    assert!(matches!(started.status, 200 | 202), "{}", started.text());
    let play_id = started.json()["id"].as_str().unwrap().to_owned();
    let ready = wait_play_terminal(&device, &play_id, "home");
    assert_eq!(ready["status"], "ready", "{ready}");

    let calls_after_search = playback_info_calls(&couch).len();
    assert!(
        !couch.ahead.step().unwrap(),
        "must wait right after a person search"
    );
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_secs(50));
    assert!(
        !couch.ahead.step().unwrap(),
        "must still wait within 60 s of search"
    );
    assert_eq!(playback_info_calls(&couch).len(), calls_after_search);

    // 2. Person reports watching -> look-ahead waits for 3 minutes after report.
    let rep = device.send(
        "POST",
        &format!("/api/play/{play_id}/report?profile=home"),
        Some(
            &json!({ "event": "progress", "position_ms": 120_000, "duration_ms": 3_600_000 })
                .to_string(),
        ),
    );
    assert_eq!(rep.status, 200, "{}", rep.text());

    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_secs(170));
    assert!(
        !couch.ahead.step().unwrap(),
        "must still wait within 3 min of watching report"
    );
    assert_eq!(playback_info_calls(&couch).len(), calls_after_search);

    // Past 3 minutes (and past 60s of search): look-ahead proceeds.
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_secs(20));
    assert!(couch.ahead.step().unwrap());
    assert!(playback_info_calls(&couch).len() > calls_after_search);
}

#[test]
fn person_press_wins_at_once_and_cancelled_is_not_marked() {
    let couch = Couch::start();
    let device = couch.connect("home");
    prepare_home(&couch, &device, "home");

    let candidates = couch.ahead.candidates_for_household("home").unwrap();
    let first = candidates[0].clone();
    // Pick a different movie for the person to play.
    let other_title = "movie-15";
    assert_ne!(first.title.as_str(), other_title);

    // Gate the FIRST PlaybackInfo call (which belongs to look-ahead).
    let gate = Arc::new(Notify::new());
    couch
        .upstream
        .playback_gates
        .lock()
        .unwrap()
        .push_back(Arc::clone(&gate));

    let ahead = Arc::clone(&couch.ahead);
    let worker = std::thread::spawn(move || ahead.step());

    // Wait until look-ahead's PlaybackInfo request is actually in flight at the fake upstream.
    assert!(poll_until(Duration::from_secs(10), || {
        !couch.upstream.playback_started.lock().unwrap().is_empty()
    }));

    // Person presses Play on a different title -> must win AT ONCE without waiting for `gate`.
    let started = device.send(
        "POST",
        &format!("/api/play/{other_title}?profile=home"),
        Some(&json!({}).to_string()),
    );
    assert!(matches!(started.status, 200 | 202), "{}", started.text());
    let play_id = started.json()["id"].as_str().unwrap().to_owned();
    let ready = wait_play_terminal(&device, &play_id, "home");
    assert_eq!(ready["status"], "ready", "{ready}");

    // Look-ahead step already returned promptly upon cancellation.
    assert!(worker.join().unwrap().unwrap());

    // Release the old cancelled upstream call cleanly.
    gate.notify_waiters();
    // Wait briefly for the cancelled background thread to unwind cleanly (poll via no running ahead).
    std::thread::sleep(Duration::from_millis(50));

    // The cancelled title MUST NOT be marked in `look_ahead`, and IS tried again once quiet.
    assert!(
        couch
            .refresher
            .library
            .store
            .look_ahead_state("home", &first.title, first.season, first.episode)
            .unwrap()
            .is_none(),
        "cancelled look-ahead must not be marked"
    );

    couch
        .refresher
        .library
        .store
        .advance_test_clock(MINUTE + Duration::from_secs(5));
    assert!(couch.ahead.step().unwrap());
    let retried = couch
        .refresher
        .library
        .store
        .look_ahead_state("home", &first.title, first.season, first.episode)
        .unwrap()
        .expect("cancelled title must be retried on next step");
    assert_eq!(retried.outcome, LookAheadOutcome::Ready);
}

#[test]
fn same_title_and_person_share_one_search() {
    let couch = Couch::start();
    let device = couch.connect("home");
    prepare_home(&couch, &device, "home");

    let candidates = couch.ahead.candidates_for_household("home").unwrap();
    let first = candidates[0].clone();

    let gate = Arc::new(Notify::new());
    couch
        .upstream
        .playback_gates
        .lock()
        .unwrap()
        .push_back(Arc::clone(&gate));

    let ahead = Arc::clone(&couch.ahead);
    let worker = std::thread::spawn(move || ahead.step());

    assert!(poll_until(Duration::from_secs(10), || {
        couch.upstream.playback_started.lock().unwrap().len() == 1
    }));

    // Same person presses Play for the EXACT same title (and episode) -> shares the running search.
    let started = device.send(
        "POST",
        &format!(
            "/api/play/{}?profile={}",
            first.title.as_str(),
            first.profile.id
        ),
        Some(
            &json!({
                "season": first.season,
                "episode": first.episode
            })
            .to_string(),
        ),
    );
    assert!(matches!(started.status, 200 | 202), "{}", started.text());
    let play_id = started.json()["id"].as_str().unwrap().to_owned();

    // Still ONLY ONE PlaybackInfo call was made upstream!
    assert_eq!(couch.upstream.playback_started.lock().unwrap().len(), 1);

    // Release the single shared upstream call -> both the person and look-ahead finish cleanly.
    gate.notify_waiters();
    let ready = wait_play_terminal(&device, &play_id, &first.profile.id);
    assert_eq!(ready["status"], "ready", "{ready}");
    assert!(worker.join().unwrap().unwrap());
    assert_eq!(couch.upstream.playback_started.lock().unwrap().len(), 1);
}

#[test]
fn look_ahead_never_cancels_early_probes_files_or_writes_person_plays() {
    let couch = Couch::start();
    let device = couch.connect("home");
    prepare_home(&couch, &device, "home");

    // 1. Look-ahead never probes files, never writes `play` rows, and never writes `failed_play`.
    couch.upstream.stream_probes.lock().unwrap().clear();
    assert!(couch.ahead.step().unwrap());
    couch.diary.flush();
    assert!(
        couch.upstream.stream_probes.lock().unwrap().is_empty(),
        "look-ahead must never probe media files"
    );
    let conn = Connection::open(couch.state_dir.join(DIARY_FILE)).unwrap();
    let play_count: i64 = conn
        .query_row("SELECT count(*) FROM play", [], |row| row.get(0))
        .unwrap();
    assert_eq!(
        play_count, 0,
        "look-ahead must never write a person's play entry"
    );
    let ahead_count: i64 = conn
        .query_row("SELECT count(*) FROM look_ahead", [], |row| row.get(0))
        .unwrap();
    assert_eq!(ahead_count, 1, "look-ahead must record its own diary row");

    // 2. Look-ahead never cancels somebody's own running early search.
    let gate = Arc::new(Notify::new());
    couch
        .upstream
        .playback_gates
        .lock()
        .unwrap()
        .push_back(Arc::clone(&gate));
    let early = device.send(
        "POST",
        "/api/play/movie-16?profile=home",
        Some(&json!({ "early": true }).to_string()),
    );
    assert!(matches!(early.status, 200 | 202), "{}", early.text());
    let early_id = early.json()["id"].as_str().unwrap().to_owned();
    assert!(poll_until(Duration::from_secs(10), || {
        couch.upstream.playback_started.lock().unwrap().len() >= 2
    }));

    // Even with zero quiet window, look-ahead sees the running person search and refuses to cancel it.
    couch.ahead.set_test_quiet(Duration::ZERO, Duration::ZERO);
    assert!(!couch.ahead.step().unwrap());
    gate.notify_waiters();
    let done = wait_play_terminal(&device, &early_id, "home");
    assert_eq!(
        done["status"], "ready",
        "person early search must not be cancelled"
    );
}

#[test]
fn not_in_time_retried_once_after_30_minutes_then_waits_22_hours() {
    let couch = Couch::start();
    let device = couch.connect("home");
    prepare_home(&couch, &device, "home");

    // Shorten search deadline so a slow empty reply triggers `NotInTime` (not `Nothing`).
    couch.playback.set_test_search_intervals(
        Duration::from_millis(80),
        Duration::from_millis(40),
        Duration::from_millis(20),
    );
    couch.upstream.play_delay_ms.store(120, Ordering::SeqCst);
    couch
        .upstream
        .empty_lists_first
        .lock()
        .unwrap()
        .push_back(0);

    let candidates = couch.ahead.candidates_for_household("home").unwrap();
    let first = candidates[0].clone();

    assert!(couch.ahead.step().unwrap());
    let state1 = couch
        .refresher
        .library
        .store
        .look_ahead_state("home", &first.title, first.season, first.episode)
        .unwrap()
        .expect("not_in_time must be recorded");
    assert_eq!(state1.outcome, LookAheadOutcome::NotInTime);
    assert_eq!(state1.retries, 0);

    // Timeout must NEVER hide the title from `/api/home`.
    let page = device.page("/api/home?profile=home");
    assert_eq!(page["hero"]["id"], first.title.as_str());

    // Mark all OTHER candidates ready so only `first` can be picked if due.
    let store = &couch.refresher.library.store;
    let now = store.clock_ms();
    for target in candidates.iter().skip(1) {
        store
            .record_look_ahead(
                "home",
                &target.title,
                target.season,
                target.episode,
                now,
                LookAheadOutcome::Ready,
                100,
                2,
                false,
                22 * 3_600_000,
            )
            .unwrap();
    }

    // At +29 min: still NOT due.
    store.advance_test_clock(29 * MINUTE);
    assert!(!couch.ahead.step().unwrap());

    // At +30 min: retried ONCE! Let it time out once more -> retries becomes 1.
    couch
        .upstream
        .empty_lists_first
        .lock()
        .unwrap()
        .push_back(0);
    store.advance_test_clock(MINUTE);
    assert!(couch.ahead.step().unwrap());
    let state2 = store
        .look_ahead_state("home", &first.title, first.season, first.episode)
        .unwrap()
        .unwrap();
    assert_eq!(state2.outcome, LookAheadOutcome::NotInTime);
    assert_eq!(state2.retries, 1);

    // Another +30 min (or +5 hours): NOT retried a second time!
    store.advance_test_clock(5 * HOUR);
    assert!(!couch.ahead.step().unwrap());

    // At +22h after the retry: due again, and now upstream answers quickly -> Ready!
    couch.upstream.play_delay_ms.store(0, Ordering::SeqCst);
    couch.playback.set_test_search_intervals(
        Duration::from_secs(20),
        Duration::from_secs(5),
        Duration::from_millis(20),
    );
    store.advance_test_clock(17 * HOUR + MINUTE);
    assert!(couch.ahead.step().unwrap());
    let state3 = store
        .look_ahead_state("home", &first.title, first.season, first.episode)
        .unwrap()
        .unwrap();
    assert_eq!(state3.outcome, LookAheadOutcome::Ready);
}

#[test]
fn rests_15_minutes_after_upstream_refusal() {
    let couch = Couch::start();
    let device = couch.connect("home");
    prepare_home(&couch, &device, "home");

    let candidates = couch.ahead.candidates_for_household("home").unwrap();
    let first = candidates[0].clone();

    // Upstream returns 500 (DOWN) -> look-ahead gets Refused, does NOT mark title, rests 15 min.
    couch.upstream.aio_mode.store(DOWN, Ordering::SeqCst);
    assert!(couch.ahead.step().unwrap());
    assert!(
        couch
            .refresher
            .library
            .store
            .look_ahead_state("home", &first.title, first.season, first.episode)
            .unwrap()
            .is_none(),
        "refusal must not mark the title"
    );

    // Restore upstream; during the 15-minute rest, look-ahead stays quiet for this household.
    couch.upstream.aio_mode.store(FINE, Ordering::SeqCst);
    let calls_before = playback_info_calls(&couch).len();
    couch
        .refresher
        .library
        .store
        .advance_test_clock(14 * MINUTE);
    assert!(!couch.ahead.step().unwrap());
    assert_eq!(playback_info_calls(&couch).len(), calls_before);

    // After 15 minutes: resumes and succeeds.
    couch.refresher.library.store.advance_test_clock(MINUTE);
    assert!(couch.ahead.step().unwrap());
    let state = couch
        .refresher
        .library
        .store
        .look_ahead_state("home", &first.title, first.season, first.episode)
        .unwrap()
        .unwrap();
    assert_eq!(state.outcome, LookAheadOutcome::Ready);

    // 429 (LIMITED) also triggers 15 minutes of rest.
    couch.upstream.aio_mode.store(LIMITED, Ordering::SeqCst);
    assert!(couch.ahead.step().unwrap());
    couch.upstream.aio_mode.store(FINE, Ordering::SeqCst);
    assert!(!couch.ahead.step().unwrap());
    couch
        .refresher
        .library
        .store
        .advance_test_clock(15 * MINUTE);
    assert!(couch.ahead.step().unwrap());
}

#[test]
fn nothing_hides_from_hero_and_rows_refills_stays_in_cw_saved_search_and_comes_back() {
    let couch = Couch::start();
    let device = couch.connect("home");
    let solo = couch.connect("solo");
    // Save a title that will also be in `for_you` so we can verify Saved still shows it.
    let home_before = prepare_home(&couch, &device, "home");
    let _solo_before = prepare_home(&couch, &solo, "solo");

    let hero_id = home_before["hero"]["id"].as_str().unwrap().to_owned();
    let for_you_before = words(
        &home_before["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == "for_you")
            .unwrap()["titles"],
    );
    let hidden_film = for_you_before[0].clone();
    let expected_row_len = for_you_before.len();
    assert!(expected_row_len >= 6);

    // Save `hidden_film` via the real Saved API so Saved keeps showing it even when marked `nothing`.
    assert_eq!(
        device
            .send(
                "PUT",
                &format!("/api/saved/{hidden_film}?profile=home"),
                None
            )
            .status,
        200
    );

    // Two quick empty answers for `hero_id` (which is also in Continue watching!) -> `Nothing`.
    couch
        .upstream
        .empty_lists_first
        .lock()
        .unwrap()
        .extend([5_u64, 5_u64]);
    assert!(couch.ahead.step().unwrap());
    let hero_tid = TitleId::parse(&hero_id).unwrap();
    let hero_state = couch
        .refresher
        .library
        .store
        .look_ahead_state("home", &hero_tid, Some(1), Some(5))
        .unwrap()
        .unwrap();
    assert_eq!(hero_state.outcome, LookAheadOutcome::Nothing);

    // Also mark `hidden_film` (first title in `for_you`) as `Nothing` via look-ahead's store.
    let hidden_tid = TitleId::parse(&hidden_film).unwrap();
    couch
        .refresher
        .library
        .store
        .record_look_ahead(
            "home",
            &hidden_tid,
            None,
            None,
            couch.refresher.library.store.clock_ms(),
            LookAheadOutcome::Nothing,
            10,
            0,
            true,
            22 * 3_600_000,
        )
        .unwrap();

    // 1. `/api/home`: hero disappears; `hidden_film` disappears from `for_you` and row refills!
    let home_after = device.page("/api/home?profile=home");
    assert!(
        home_after["hero"].is_null(),
        "nothing title must disappear from hero: {}",
        home_after["hero"]
    );
    let cw_after = words(
        &home_after["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"]["key"] == "continue_watching")
            .unwrap()["titles"],
    );
    assert!(
        cw_after.contains(&hero_id),
        "Continue watching must KEEP showing nothing titles: {cw_after:?}"
    );
    let for_you_after = words(
        &home_after["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == "for_you")
            .unwrap()["titles"],
    );
    assert!(
        !for_you_after.contains(&hidden_film),
        "nothing title must disappear from for_you: {for_you_after:?}"
    );
    assert_eq!(
        for_you_after.len(),
        expected_row_len,
        "for_you must refill from extended_rows so it does not get shorter"
    );

    // 2. `/api/row` for `for_you` also omits `hidden_film`.
    let row_page = device.page("/api/row/for_you?profile=home&after=0");
    let row_ids: Vec<String> = row_page["titles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|card| card["id"].as_str().unwrap().to_owned())
        .collect();
    assert!(!row_ids.contains(&hidden_film));

    // 3. Saved, Title page, and Search KEEP showing `hidden_film`, and History keeps showing watched titles.
    let saved_page = device.page("/api/saved?profile=home");
    let saved_ids: Vec<String> = saved_page["rows"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|row| words(&row["titles"]))
        .collect();
    assert!(
        saved_ids.contains(&hidden_film),
        "Saved must keep showing nothing title: {saved_ids:?}"
    );
    let title_page = device.page(&format!("/api/title/{hidden_film}?profile=home"));
    assert_eq!(title_page["id"], hidden_film);
    let (media_type, tmdb_num) = if let Some(num) = hidden_film.strip_prefix("movie-") {
        ("movie", num.parse::<u64>().unwrap())
    } else {
        (
            "tv",
            hidden_film
                .strip_prefix("series-")
                .unwrap()
                .parse::<u64>()
                .unwrap(),
        )
    };
    *couch.upstream.custom_tmdb_search.lock().unwrap() =
        Some(vec![json!({ "id": tmdb_num, "media_type": media_type })]);
    let search_page = device.page("/api/search?profile=home&q=hiddenprobe");
    let search_ids: Vec<String> = search_page["rows"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|row| words(&row["titles"]))
        .collect();
    assert!(
        search_ids.contains(&hidden_film),
        "Search must keep showing nothing title: {search_ids:?}"
    );
    let history_page = device.page("/api/history?profile=home");
    let history_ids: Vec<String> = history_page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["id"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        history_ids.contains(&hero_id),
        "History must keep showing nothing title: {history_ids:?}"
    );

    // 4. Household isolation: `nothing` in `home` does NOT hide `hidden_film` in `solo`.
    let solo_nothing = couch
        .refresher
        .library
        .store
        .nothing_titles(
            "solo",
            couch.refresher.library.store.clock_ms() - 7 * 86_400_000,
        )
        .unwrap();
    assert!(!solo_nothing.contains(&hidden_tid));

    // 5. Look-ahead `nothing` never counts as a failed play in `keep.db`.
    let failed_plays = couch.refresher.library.keep.failed_plays("home").unwrap();
    assert!(failed_plays.is_empty());

    // 6. When a later search finds streams (`Ready`), the title comes right back on `/api/home`!
    let play_found = device.send(
        "POST",
        &format!("/api/play/{hidden_film}?profile=home"),
        Some(&json!({ "early": true }).to_string()),
    );
    assert!(
        matches!(play_found.status, 200 | 202),
        "{}",
        play_found.text()
    );
    let play_id = play_found.json()["id"].as_str().unwrap().to_owned();
    let ready = wait_play_terminal(&device, &play_id, "home");
    assert_eq!(ready["status"], "ready", "{ready}");

    let home_restored = device.page("/api/home?profile=home");
    let for_you_restored = words(
        &home_restored["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == "for_you")
            .unwrap()["titles"],
    );
    assert!(
        for_you_restored.contains(&hidden_film),
        "title must return to /api/home once a search finds streams"
    );

    // 7. `hero_id` (`nothing`) comes back automatically after 7 days expire.
    couch
        .refresher
        .library
        .store
        .advance_test_clock(7 * DAY + MINUTE);
    let home_after_week = device.page("/api/home?profile=home");
    assert_eq!(home_after_week["hero"]["id"], hero_id);
}

#[test]
fn survives_restart_and_respects_off_and_runs_background_thread() {
    // 1. Survives a restart on the same state_dir.
    let couch = Couch::start();
    let device = couch.connect("home");
    prepare_home(&couch, &device, "home");
    let first = couch.ahead.candidates_for_household("home").unwrap()[0].clone();
    assert!(couch.ahead.step().unwrap());

    let Couch {
        config, dir: _dir, ..
    } = couch;
    let Service {
        app: _app2,
        refresher: refresher2,
        ahead: ahead2,
        diary: _diary2,
    } = build(&config).unwrap();
    let survived = refresher2
        .library
        .store
        .look_ahead_state("home", &first.title, first.season, first.episode)
        .unwrap()
        .expect("look-ahead state must survive restart");
    assert_eq!(survived.outcome, LookAheadOutcome::Ready);
    let next_candidates = ahead2.candidates_for_household("home").unwrap();
    assert!(!next_candidates.is_empty());

    // 2. `COUCH_LOOK_AHEAD=off` does nothing.
    let couch_off = Couch::start_custom(|cfg, _, _| {
        cfg.look_ahead_enabled = false;
    });
    assert!(!couch_off.ahead.is_enabled());
    let dev_off = couch_off.connect("home");
    prepare_home(&couch_off, &dev_off, "home");
    let calls_off = playback_info_calls(&couch_off).len();
    assert!(!couch_off.ahead.step().unwrap());
    assert_eq!(playback_info_calls(&couch_off).len(), calls_off);

    // 3. Background thread `ahead.run()` with short test interval looks up titles and stops cleanly.
    let couch_bg = Couch::start();
    let dev_bg = couch_bg.connect("home");
    prepare_home(&couch_bg, &dev_bg, "home");
    couch_bg.ahead.set_test_interval(Duration::from_millis(20));
    let runner = Arc::clone(&couch_bg.ahead);
    let handle = std::thread::spawn(move || runner.run());

    assert!(poll_until(Duration::from_secs(10), || {
        couch_bg
            .refresher
            .library
            .store
            .look_ahead_count_since("home", 0)
            .unwrap_or(0)
            >= 2
    }));
    couch_bg.ahead.stop();
    handle.thread().unpark();
    handle.join().unwrap();
}
