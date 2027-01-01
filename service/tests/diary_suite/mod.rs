//! Integration tests for the service diary (`diary.db`), `POST /api/diary`, troubles, `couch admin`,
//! privacy/secret scrubbing, deletion, resilience, retention, and performance/size budgets.
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

use couch::{
    admin,
    config::{Config, Secret},
    diary::{
        DIARY_FILE, Diary, OutwardKind, PANIC_FILE, PanicRecord, append_panic_file,
        clear_panic_hook, install_panic_hook,
        store::{
            DAY_MS, db_size_bytes, diary_overview, get_trouble, list_plays, list_troubles,
            open_diary_db, prune,
        },
    },
    error::SourceError,
    server::{KEEP_FILE, build},
    store::now_ms,
};
use rusqlite::Connection;
use serde_json::{Value, json};

use crate::common::{Couch, DOWN, FINE, PASSWORD, UPSTREAM_TOKEN};

fn admin_run(state_dir: &Path, words: &[&str]) -> Result<String, String> {
    let mut out = Vec::new();
    admin::run(state_dir, words, &mut out).map_err(|err| err.to_string())?;
    Ok(String::from_utf8(out).unwrap())
}

fn checkpoint_diary(state_dir: &Path) {
    let path = state_dir.join(DIARY_FILE);
    if path.exists() {
        let conn = Connection::open(&path).unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
    }
}

/// Stops the service and keeps its folder, for a test that starts it again.
fn stopped(couch: Couch) -> (Config, tempfile::TempDir) {
    let Couch { config, dir, .. } = couch;
    (config, dir)
}

fn device_id_of(couch: &Couch, name: &str) -> String {
    let listed = admin_run(&couch.state_dir, &["devices", "home"]).unwrap();
    let line = listed.lines().find(|line| line.contains(name)).unwrap();
    line.split_whitespace().next().unwrap().to_owned()
}

fn read_all_diary_bytes(state_dir: &Path) -> Vec<u8> {
    let mut all = Vec::new();
    for name in [DIARY_FILE, "diary.db-wal", "diary.db-shm", PANIC_FILE] {
        let path = state_dir.join(name);
        if let Ok(bytes) = fs::read(path) {
            all.extend_from_slice(&bytes);
        }
    }
    all
}

#[test]
fn diary_db_mode_600_and_recreated_if_deleted_mid_run() {
    let couch = Couch::start();
    let home = couch.connect_named("home", "TV in the living room");
    home.page("/api/profiles");
    couch.diary.flush();

    let db_path = couch.state_dir.join(DIARY_FILE);
    assert!(db_path.exists());
    let mode = fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "diary.db must be mode 600, got {mode:o}");

    // Delete diary.db and its sidecars while the service is running.
    for name in [DIARY_FILE, "diary.db-wal", "diary.db-shm"] {
        drop(fs::remove_file(couch.state_dir.join(name)));
    }
    assert!(!db_path.exists());

    // Service keeps answering and recreates diary.db on the next write.
    let press = home.send(
        "POST",
        "/api/diary",
        Some(
            &json!({
                "app": {"build": "ab12cd", "view": "tv", "player": "avplay"},
                "trouble": {"screen": "home", "words": "recreated after deletion"}
            })
            .to_string(),
        ),
    );
    assert_eq!(press.status, 200);
    assert!(press.json()["trouble"].as_str().is_some());
    couch.diary.flush();

    assert!(db_path.exists());
    let mode2 = fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode2, 0o600);
    let listed = admin_run(&couch.state_dir, &["troubles"]).unwrap();
    assert!(listed.contains("recreated after deletion"), "{listed}");
}

#[test]
fn locked_or_corrupt_diary_never_slows_or_stops_service() {
    // 1. Exclusively locked diary.db never blocks browsing or fails POST /api/diary.
    let couch = Couch::start();
    let home = couch.connect("home");
    home.page("/api/profiles");
    couch.diary.flush();

    let locker = Connection::open(couch.state_dir.join(DIARY_FILE)).unwrap();
    locker.execute_batch("BEGIN EXCLUSIVE;").unwrap();

    let started = Instant::now();
    for _ in 0..5 {
        let reply = home.get("/api/profiles");
        assert_eq!(reply.status, 200);
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "locked diary slowed normal requests: {elapsed:?}"
    );
    let post = home.send(
        "POST",
        "/api/diary",
        Some(&json!({"entries": [{"at": now_ms(), "kind": "step", "what": "open"}]}).to_string()),
    );
    assert_eq!(post.status, 200);
    assert_eq!(post.json()["ok"], true);

    // Flood beyond the bounded queue capacity while the DB is locked: entries drop and are counted without blocking.
    let flood_start = Instant::now();
    for _ in 0..5000 {
        couch.diary.record_request(
            "GET /api/home",
            503,
            Duration::from_millis(5),
            Some("home"),
            Some("dev-flood"),
            Some("not_ready"),
        );
    }
    assert!(
        flood_start.elapsed() < Duration::from_secs(1),
        "full queue blocked caller"
    );
    assert!(
        couch.diary.dropped_count() > 0,
        "full queue must drop and count excess entries"
    );
    locker.execute_batch("ROLLBACK;").unwrap();
    drop(locker);

    // 2. Corrupt diary.db never stops startup or requests.
    let corrupt_dir = tempfile::tempdir().unwrap();
    let corrupt_state = corrupt_dir.path().join("state");
    fs::create_dir_all(&corrupt_state).unwrap();
    fs::write(corrupt_state.join(DIARY_FILE), b"not a valid sqlite file!").unwrap();

    let diary = Diary::open(&corrupt_state, true);
    let start = Instant::now();
    diary.record_request(
        "GET /api/home",
        200,
        Duration::from_millis(5),
        Some("home"),
        Some("dev1"),
        None,
    );
    assert!(start.elapsed() < Duration::from_millis(50));
    diary.stop();
}

#[test]
fn retention_90_days_and_size_cap_oldest_first_out() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let cap_bytes = 160 * 1024;
    let diary = Diary::open_with_options(state, true, "0.1.0", cap_bytes, Duration::from_secs(180));
    diary.flush();

    let now = now_ms();
    let old_ms = now - 95 * DAY_MS;
    let recent_ms = now - DAY_MS;
    {
        let (conn, _) = open_diary_db(&state.join(DIARY_FILE), 2000).unwrap();
        conn.execute(
            "INSERT INTO app_entry (household, device_id, received_at, kind, body_json)
             VALUES ('home', 'd1', ?1, 'step', '{\"what\":\"old_marker\"}')",
            [old_ms],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO app_entry (household, device_id, received_at, kind, body_json)
             VALUES ('home', 'd1', ?1, 'step', '{\"what\":\"recent_marker\"}')",
            [recent_ms],
        )
        .unwrap();
    }

    diary.prune_at(now);
    {
        let (conn, _) = open_diary_db(&state.join(DIARY_FILE), 2000).unwrap();
        let old_count: i64 = conn
            .query_row(
                "SELECT count(*) FROM app_entry WHERE body_json LIKE '%old_marker%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let recent_count: i64 = conn
            .query_row(
                "SELECT count(*) FROM app_entry WHERE body_json LIKE '%recent_marker%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(old_count, 0, "95-day row must be pruned");
        assert_eq!(recent_count, 1, "1-day row must be kept");
    }

    // Flood enough rows to exceed the 96 KB test cap, then verify oldest-first pruning shrinks DB.
    {
        let (mut conn, _) = open_diary_db(&state.join(DIARY_FILE), 2000).unwrap();
        let txn = conn.transaction().unwrap();
        let payload = "x".repeat(400);
        for idx in 0..800_i64 {
            let body = format!("{{\"seq\":{idx},\"pad\":\"{payload}\"}}");
            txn.execute(
                "INSERT INTO app_entry (household, device_id, received_at, kind, body_json)
                 VALUES ('home', 'd1', ?1, 'step', ?2)",
                rusqlite::params![recent_ms + idx * 1000, body],
            )
            .unwrap();
        }
        txn.commit().unwrap();
        assert!(db_size_bytes(&conn).unwrap() > cap_bytes);
    }

    diary.prune_at(now + 10_000);
    {
        let (conn, _) = open_diary_db(&state.join(DIARY_FILE), 2000).unwrap();
        let final_size = db_size_bytes(&conn).unwrap();
        assert!(
            final_size <= cap_bytes,
            "expected DB size <= {cap_bytes} after prune, got {final_size}"
        );
        // Oldest entries (seq=0) were evicted first; newest (seq=799) remain.
        let has_oldest: i64 = conn
            .query_row(
                "SELECT count(*) FROM app_entry WHERE body_json LIKE '%\"seq\":0,%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let has_newest: i64 = conn
            .query_row(
                "SELECT count(*) FROM app_entry WHERE body_json LIKE '%\"seq\":799,%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(has_oldest, 0, "oldest rows should be evicted first");
        assert_eq!(has_newest, 1, "newest rows should be kept");
    }
    diary.stop();
}

#[test]
fn requests_outward_calls_and_outage_detection() {
    let couch = Couch::start();
    couch.diary.set_outage_threshold(Duration::from_millis(60));
    let home = couch.connect_named("home", "TV in the living room");

    // Exercise multiple routes + outward calls (AIOStreams, TMDB, pictures, live guide, logos).
    let profiles = home.page("/api/profiles");
    let img_prefix = profiles["images"].as_str().unwrap();
    let home_page = home.page("/api/home?profile=home");
    let card_file = home_page["titles"]
        .as_object()
        .unwrap()
        .values()
        .find_map(|title| title["art"]["card"].as_str())
        .unwrap();
    assert_eq!(
        home.get(&format!("{img_prefix}card/{card_file}")).status,
        200
    );
    home.page("/api/title/movie-1?profile=home");
    home.page("/api/title/movie-2?profile=home");
    assert_eq!(home.get("/api/title/movie-999999?profile=home").status, 404);
    home.page("/api/live?profile=home");

    // Trigger a slow (>1s) request and a 5xx request.
    couch.diary.record_request(
        "GET /api/home",
        200,
        Duration::from_millis(1250),
        Some("home"),
        Some("dev-slow"),
        None,
    );
    couch.diary.record_request(
        "GET /api/home",
        503,
        Duration::from_millis(45),
        Some("home"),
        Some("dev-slow"),
        Some("not_ready"),
    );

    // Simulate AIOStreams away > threshold -> ONE outage trouble, then back -> recovery line.
    couch.upstream.aio_mode.store(DOWN, Ordering::SeqCst);
    couch.diary.record_outward(
        OutwardKind::Aiostreams,
        Duration::from_millis(10),
        Some(&SourceError::Unreachable),
    );
    std::thread::sleep(Duration::from_millis(80));
    couch.diary.record_outward(
        OutwardKind::Aiostreams,
        Duration::from_millis(10),
        Some(&SourceError::Refused(502)),
    );
    // Repeated failure during the same outage must NOT create a second trouble.
    couch.diary.record_outward(
        OutwardKind::Aiostreams,
        Duration::from_millis(10),
        Some(&SourceError::TimedOut),
    );
    // Recovery!
    couch.upstream.aio_mode.store(FINE, Ordering::SeqCst);
    couch
        .diary
        .record_outward(OutwardKind::Aiostreams, Duration::from_millis(12), None);

    // Also verify TMDB outage > threshold -> ONE trouble + recovery line.
    couch.upstream.tmdb_mode.store(DOWN, Ordering::SeqCst);
    couch.diary.record_outward(
        OutwardKind::Tmdb,
        Duration::from_millis(10),
        Some(&SourceError::TimedOut),
    );
    std::thread::sleep(Duration::from_millis(80));
    couch.diary.record_outward(
        OutwardKind::Tmdb,
        Duration::from_millis(10),
        Some(&SourceError::Refused(502)),
    );
    couch.upstream.tmdb_mode.store(FINE, Ordering::SeqCst);
    couch
        .diary
        .record_outward(OutwardKind::Tmdb, Duration::from_millis(12), None);

    couch.diary.flush();

    let (conn, _) = open_diary_db(&couch.state_dir.join(DIARY_FILE), 2000).unwrap();
    let title_bucket_count: i64 = conn
        .query_row(
            "SELECT sum(count) FROM request_bucket WHERE route = 'GET /api/title/{id}'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(title_bucket_count >= 3, "grouped under route pattern");
    let raw_id_routes: i64 = conn
        .query_row(
            "SELECT count(*) FROM request_bucket WHERE route LIKE '%movie-%'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(raw_id_routes, 0, "never store raw ids in route patterns");

    let slow_count: i64 = conn
        .query_row("SELECT count(*) FROM slow_request", [], |row| row.get(0))
        .unwrap();
    assert!(slow_count >= 2);

    let outward_kinds: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT DISTINCT kind FROM outward_bucket ORDER BY kind")
            .unwrap();
        stmt.query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    assert!(outward_kinds.contains(&"aiostreams".to_owned()));
    assert!(outward_kinds.contains(&"tmdb".to_owned()));
    assert!(outward_kinds.contains(&"pictures".to_owned()));

    let outage_troubles: i64 = conn
        .query_row(
            "SELECT count(*) FROM trouble WHERE kind = 'outage'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        outage_troubles, 2,
        "one outage trouble for AIOStreams and one for TMDB"
    );

    let diary_out = admin_run(&couch.state_dir, &["diary", "--hours", "24"]).unwrap();
    assert!(diary_out.contains("AIOStreams"), "{diary_out}");
    assert!(diary_out.contains("TMDB"), "{diary_out}");
    assert!(diary_out.contains("recovered"), "{diary_out}");
    assert!(diary_out.contains("GET /api/title/{id}"), "{diary_out}");
}

#[test]
fn plays_lifecycle_stalls_and_failed_play_troubles() {
    let couch = Couch::start();
    let tv = couch.connect_named("home", "TV in the living room");
    tv.page("/api/profiles");
    tv.page("/api/home?profile=home");

    // 1. Successful finished play with metadata, first picture, stall, subtitle, and progress.
    let started = tv.send(
        "POST",
        "/api/play/movie-20?profile=home",
        Some(&json!({"from": {"row": "home", "at": 0}}).to_string()),
    );
    assert_eq!(started.status, 200);
    let ready = started.json();
    let play_id = ready["id"].as_str().unwrap().to_owned();
    let app_events = tv.send(
        "POST",
        "/api/diary",
        Some(
            &json!({
                "app": {"build": "ab12cd", "view": "tv", "player": "avplay", "system": "Tizen 4.0"},
                "entries": [
                    {"at": now_ms(), "kind": "play", "play": play_id, "event": "first_picture", "ms": 1820},
                    {"at": now_ms(), "kind": "play", "play": play_id, "event": "stall", "ms": 2000},
                    {"at": now_ms(), "kind": "play", "play": play_id, "event": "resumed"}
                ]
            })
            .to_string(),
        ),
    );
    assert_eq!(app_events.status, 200);
    assert_eq!(
        tv.send(
            "POST",
            &format!("/api/play/{play_id}/report?profile=home"),
            Some(
                &json!({"event": "start", "position_ms": 0, "duration_ms": 6_000_000}).to_string()
            ),
        )
        .status,
        200
    );
    assert_eq!(
        tv.send(
            "POST",
            &format!("/api/play/{play_id}/report?profile=home"),
            Some(
                &json!({"event": "stop", "position_ms": 5_700_000, "duration_ms": 6_000_000})
                    .to_string()
            ),
        )
        .status,
        200
    );

    // 2. Failed play: 3 files fail and ended without ever showing a picture -> trouble!
    let fail_start = tv.send("POST", "/api/play/movie-20?profile=home", Some("{}"));
    assert_eq!(fail_start.status, 200);
    let fail_play_id = fail_start.json()["id"].as_str().unwrap().to_owned();
    let files: Vec<String> = fail_start.json()["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|grp| grp["files"].as_array().unwrap().iter())
        .map(|file| file["id"].as_str().unwrap().to_owned())
        .collect();
    assert!(files.len() >= 3);
    tv.send(
        "POST",
        "/api/diary",
        Some(
            &json!({
                "app": {"build": "ab12cd", "view": "tv", "player": "avplay"},
                "entries": [
                    {"at": now_ms(), "kind": "play", "play": fail_play_id, "event": "file_failed", "code": "MEDIA_ERR_DECODE", "file": files[0]},
                    {"at": now_ms(), "kind": "play", "play": fail_play_id, "event": "file_failed", "code": "MEDIA_ERR_SRC", "file": files[1]},
                    {"at": now_ms(), "kind": "play", "play": fail_play_id, "event": "file_failed", "code": "TIMEOUT", "file": files[2]},
                    {"at": now_ms(), "kind": "play", "play": fail_play_id, "event": "ended", "code": "no_playable_file"}
                ]
            })
            .to_string(),
        ),
    );

    // 3. Stalling play: > 3 stalls -> play_stalls trouble!
    let stall_start = tv.send("POST", "/api/play/movie-1?profile=home", Some("{}"));
    assert_eq!(stall_start.status, 200);
    let stall_play_id = stall_start.json()["id"].as_str().unwrap().to_owned();
    let stall_base = now_ms();
    tv.send(
        "POST",
        "/api/diary",
        Some(
            &json!({
                "app": {"build": "ab12cd", "view": "tv", "player": "avplay"},
                "entries": [
                    {"at": stall_base, "kind": "play", "play": stall_play_id, "event": "first_picture", "ms": 900},
                    {"at": stall_base + 1, "kind": "play", "play": stall_play_id, "event": "stall", "ms": 8000},
                    {"at": stall_base + 2, "kind": "play", "play": stall_play_id, "event": "stall", "ms": 9000},
                    {"at": stall_base + 3, "kind": "play", "play": stall_play_id, "event": "stall", "ms": 9000},
                    {"at": stall_base + 4, "kind": "play", "play": stall_play_id, "event": "stall", "ms": 9000}
                ]
            })
            .to_string(),
        ),
    );

    // 4. Lost play: started and abandoned.
    let lost_start = tv.send("POST", "/api/play/movie-2?profile=home", Some("{}"));
    assert_eq!(lost_start.status, 200);
    let lost_play_id = lost_start.json()["id"].as_str().unwrap().to_owned();
    tv.send(
        "POST",
        "/api/diary",
        Some(
            &json!({
                "entries": [{"at": now_ms(), "kind": "play", "play": lost_play_id, "event": "first_picture", "ms": 700}]
            })
            .to_string(),
        ),
    );
    couch.diary.flush();
    couch
        .diary
        .expire_lost_at(now_ms() + 60_000, now_ms() + 60_000);
    couch.diary.flush();

    let plays_out = admin_run(&couch.state_dir, &["plays", "--days", "7"]).unwrap();
    assert!(plays_out.contains("finished"), "{plays_out}");
    assert!(plays_out.contains("failed"), "{plays_out}");
    assert!(plays_out.contains("lost"), "{plays_out}");
    assert!(plays_out.contains("avplay"), "{plays_out}");
    assert!(plays_out.contains("from=home"), "{plays_out}");
    assert!(plays_out.contains("1st=1820ms"), "{plays_out}");

    let troubles_json: Value = serde_json::from_str(
        &admin_run(&couch.state_dir, &["troubles", "--new", "--json"]).unwrap(),
    )
    .unwrap();
    let arr = troubles_json.as_array().unwrap();
    let fail_item = arr
        .iter()
        .find(|item| item["kind"] == "play_failed")
        .expect("missing play_failed trouble");
    let fail_line = fail_item["line"].as_str().unwrap();
    assert!(fail_line.chars().count() <= 160, "{fail_line}");
    assert!(fail_line.contains("TV in the living room"), "{fail_line}");
    assert!(fail_line.contains("did not start"), "{fail_line}");
    assert!(fail_line.contains("3 files tried"), "{fail_line}");
    assert!(
        arr.iter().any(|item| item["kind"] == "play_stalls"),
        "missing play_stalls trouble: {arr:?}"
    );
}

/// Starts a film and says when that was, so a test needs no waiting.
fn play_started(
    couch: &Couch,
    device: &crate::common::Device<'_>,
    title: &str,
    ago_ms: i64,
) -> String {
    let started = device.send(
        "POST",
        &format!("/api/play/{title}?profile=home"),
        Some("{}"),
    );
    assert_eq!(started.status, 200);
    let play = started.json()["id"].as_str().unwrap().to_owned();
    couch.diary.flush();
    let (conn, _) = open_diary_db(&couch.state_dir.join(DIARY_FILE), 2000).unwrap();
    let moved = conn
        .execute(
            "UPDATE play SET started_at = started_at - ?2 WHERE play_id = ?1",
            rusqlite::params![play, ago_ms],
        )
        .unwrap();
    assert_eq!(moved, 1);
    play
}

/// What the logbook says about one play: how it ended and why it failed.
fn play_told(couch: &Couch, play: &str) -> (String, Option<String>) {
    couch.diary.flush();
    let (conn, _) = open_diary_db(&couch.state_dir.join(DIARY_FILE), 2000).unwrap();
    conn.query_row(
        "SELECT outcome, fail_reason FROM play WHERE play_id = ?1",
        [play],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .unwrap()
}

/// The lines the owner gets on a phone, with how often it happened.
fn failed_plays_told(couch: &Couch) -> Vec<(String, u64)> {
    couch.diary.flush();
    let told: Value =
        serde_json::from_str(&admin_run(&couch.state_dir, &["troubles", "--json"]).unwrap())
            .unwrap();
    told.as_array()
        .unwrap()
        .iter()
        .filter(|item| item["kind"] == "play_failed")
        .map(|item| {
            (
                item["line"].as_str().unwrap().to_owned(),
                item["count"].as_u64().unwrap(),
            )
        })
        .collect()
}

#[test]
fn stopping_a_film_is_no_failure_and_waiting_in_vain_is() {
    let couch = Couch::start();
    let tv = couch.connect_named("home", "Den TV");
    tv.page("/api/profiles");
    let say = |entries: Value| {
        let body = json!({"app": {"build": "end1", "view": "tv"}, "entries": entries}).to_string();
        assert_eq!(tv.send("POST", "/api/diary", Some(&body)).status, 200);
    };
    let ended = |play: &str, code: &str| json!({"at": now_ms(), "kind": "play", "play": play, "event": "ended", "code": code});
    let picture = |play: &str| json!({"at": now_ms(), "kind": "play", "play": play, "event": "first_picture", "ms": 900});

    // Watched for a while, then back: somebody stopped, nothing is wrong.
    let stopped = play_started(&couch, &tv, "movie-20", 600_000);
    say(json!([picture(&stopped), ended(&stopped, "back")]));
    assert_eq!(play_told(&couch, &stopped), ("left".to_owned(), None));

    // The film came to its end, also when no place was ever reported.
    let to_the_end = play_started(&couch, &tv, "movie-20", 600_000);
    say(json!([picture(&to_the_end), ended(&to_the_end, "eof")]));
    assert_eq!(
        play_told(&couch, &to_the_end),
        ("finished".to_owned(), None)
    );

    // Back within seconds: a wrong press.
    let wrong_press = play_started(&couch, &tv, "movie-20", 3_000);
    say(json!([ended(&wrong_press, "back")]));
    assert_eq!(play_told(&couch, &wrong_press), ("left".to_owned(), None));
    assert_eq!(failed_plays_told(&couch), []);

    // Waited 50 seconds for a file, went back, and the app only told it half a minute later.
    let in_vain = play_started(&couch, &tv, "movie-20", 82_000);
    let now = now_ms();
    say(json!([
        {"at": now - 32_000, "kind": "play", "play": in_vain, "event": "ended", "code": "fetching_back"},
        {"at": now, "kind": "step", "what": "home"}
    ]));
    assert_eq!(
        play_told(&couch, &in_vain),
        ("failed".to_owned(), Some("fetching_back".to_owned()))
    );
    let told = failed_plays_told(&couch);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].0.contains("Den TV"), "{told:?}");
    let words = "a film was still being fetched, they gave up after ";
    let (_, after) = told[0].0.split_once(words).expect(&told[0].0);
    assert!(
        after.starts_with("50s") || after.starts_with("49s"),
        "{told:?}"
    );

    // "We cannot find this film", and then back: it stays what it was.
    let not_found = play_started(&couch, &tv, "movie-1", 4_000);
    say(json!([
        ended(&not_found, "no_streams"),
        ended(&not_found, "back")
    ]));
    assert_eq!(
        play_told(&couch, &not_found),
        ("failed".to_owned(), Some("no_streams".to_owned()))
    );
}

#[test]
fn another_film_that_does_not_start_is_another_trouble() {
    let couch = Couch::start();
    let tv = couch.connect_named("home", "Den TV");
    tv.page("/api/profiles");
    let fails = |title: &str| {
        let play = play_started(&couch, &tv, title, 60_000);
        let body = json!({"app": {"build": "two1"}, "entries": [{"at": now_ms(), "kind": "play", "play": play, "event": "ended", "code": "fetching_back"}]});
        assert_eq!(
            tv.send("POST", "/api/diary", Some(&body.to_string()))
                .status,
            200
        );
    };
    fails("movie-20");
    fails("movie-20");
    fails("movie-1");
    let mut counts: Vec<u64> = failed_plays_told(&couch)
        .into_iter()
        .map(|(_, count)| count)
        .collect();
    counts.sort_unstable();
    assert_eq!(counts, [1, 2]);
}

#[test]
fn logging_out_and_a_restart_keep_what_was_written_down() {
    let couch = Couch::start();
    let tv = couch.connect_named("home", "Den TV");
    tv.page("/api/profiles");
    let play = play_started(&couch, &tv, "movie-20", 60_000);
    let body = json!({"entries": [{"at": now_ms(), "kind": "play", "play": play, "event": "ended", "code": "fetching_back"}]});
    assert_eq!(
        tv.send("POST", "/api/diary", Some(&body.to_string()))
            .status,
        200
    );
    assert_eq!(tv.send("POST", "/api/disconnect", None).status, 200);
    couch.diary.flush();

    let (config, _dir) = stopped(couch);
    let again = build(&config).unwrap();
    again.diary.flush();
    again.diary.stop();
    let plays = admin_run(&config.state_dir, &["plays", "--days", "7"]).unwrap();
    assert!(plays.contains("failed"), "{plays}");
    let troubles = admin_run(&config.state_dir, &["troubles"]).unwrap();
    assert!(troubles.contains("still being fetched"), "{troubles}");
}

#[test]
fn api_diary_limits_sanitization_clock_skew_and_trouble_lifecycle() {
    let couch = Couch::start();
    // Unauthenticated POST /api/diary -> 401 unknown_device.
    assert_eq!(
        couch.send("POST", "/api/diary", &[], Some("{}")).status,
        401
    );

    let tv = couch.connect_named("home", "TV in the living room");
    tv.page("/api/profiles");
    tv.page("/api/search?profile=home&q=example+title");

    // 1. Oversize (> 60 KB) is dropped & counted, never an error to viewer.
    let huge = format!("{{\"pad\":\"{}\"}}", "x".repeat(65 * 1024));
    let over = tv.send("POST", "/api/diary", Some(&huge));
    assert_eq!(over.status, 200);
    assert_eq!(over.json(), json!({"ok": true, "trouble": null}));

    // 2. > 100 entries: keeps 100, drops excess, counts dropped.
    let server_now = now_ms();
    let skewed_tv_now = server_now - 3_600_000; // TV clock 1 hour behind!
    let mut entries: Vec<Value> = (0..115)
        .map(|idx| json!({"at": skewed_tv_now + idx * 10, "kind": "step", "what": "open", "screen": "home", "id": format!("movie-{idx}")}))
        .collect();
    entries.push(json!({"at": skewed_tv_now, "kind": "bogus_kind", "foo": "bar"}));
    let batch = tv.send(
        "POST",
        "/api/diary",
        Some(
            &json!({
                "app": {"build": "ab12cd", "view": "tv", "player": "avplay", "system": "Tizen 4.0", "model": "UE49", "browser": "Chromium 56", "screen": "1920x1080", "motion": "light", "unknown_app_field": 1},
                "entries": entries,
                "trouble": {"screen": "player", "words": "picture froze after skipping"}
            })
            .to_string(),
        ),
    );
    assert_eq!(batch.status, 200);
    let press_id = batch.json()["trouble"]
        .as_str()
        .expect("expected trouble id")
        .to_owned();
    assert!(press_id.starts_with("T-"), "{press_id}");

    // Second identical press MUST create its own separate trouble (never deduped).
    let press2 = tv.send(
        "POST",
        "/api/diary",
        Some(
            &json!({"trouble": {"screen": "player", "words": "picture froze after skipping"}})
                .to_string(),
        ),
    );
    assert_eq!(press2.status, 200);
    let press2_id = press2.json()["trouble"].as_str().unwrap().to_owned();
    assert_ne!(press_id, press2_id);

    // Inspect press trouble detail: has 100-entry trail, app info, clock skew, and 5-min service events (with q_chars/results!).
    let detail = admin_run(&couch.state_dir, &["trouble", &press_id]).unwrap();
    assert!(detail.contains("Device trail (100 entries"), "{detail}");
    assert!(detail.contains("clock_skew="), "{detail}");
    assert!(detail.contains("Tizen 4.0"), "{detail}");
    assert!(detail.contains("q_chars=13 results="), "{detail}");
    assert!(!detail.contains("example title"), "{detail}");

    // 3. Deduplication (different numbers/ids, same stack & build), --new milestones (1, 10, 100), --done, reopen on newer build!
    let send_err = |build: &str, num: usize| {
        let rep = tv.send(
            "POST",
            "/api/diary",
            Some(
                &json!({
                    "app": {"build": build},
                    "entries": [{
                        "at": now_ms(),
                        "kind": "error",
                        "message": format!("Cannot play movie-{num} after {}ms", num * 10),
                        "stack": "TypeError: boom\n  at renderPlayer (app.js:42:10)",
                        "screen": "player"
                    }]
                })
                .to_string(),
            ),
        );
        assert_eq!(rep.status, 200);
    };

    // First clear existing presses as told.
    let _initial: Value = serde_json::from_str(
        &admin_run(&couch.state_dir, &["troubles", "--new", "--json"]).unwrap(),
    )
    .unwrap();

    // Hit error once -> appears in --new and marks told.
    send_err("build-1", 1);
    couch.diary.flush();
    let new1: Value = serde_json::from_str(
        &admin_run(&couch.state_dir, &["troubles", "--new", "--json"]).unwrap(),
    )
    .unwrap();
    assert_eq!(new1.as_array().unwrap().len(), 1);
    let err_tid = new1[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(new1[0]["count"], 1);

    // Calling --new again immediately returns empty.
    let new2: Value = serde_json::from_str(
        &admin_run(&couch.state_dir, &["troubles", "--new", "--json"]).unwrap(),
    )
    .unwrap();
    assert_eq!(new2.as_array().unwrap().len(), 0);

    // 8 more hits (count = 9) -> still deduped into same trouble, not yet at 10.
    let entries_8: Vec<Value> = (2..=9)
        .map(|num| {
            json!({
                "at": now_ms(),
                "kind": "error",
                "message": format!("Cannot play movie-{num} after {}ms", num * 10),
                "stack": "TypeError: boom\n  at renderPlayer (app.js:42:10)",
                "screen": "player"
            })
        })
        .collect();
    tv.send(
        "POST",
        "/api/diary",
        Some(&json!({"app": {"build": "build-1"}, "entries": entries_8}).to_string()),
    );
    couch.diary.flush();
    let at_9: Value = serde_json::from_str(
        &admin_run(&couch.state_dir, &["troubles", "--new", "--json"]).unwrap(),
    )
    .unwrap();
    assert_eq!(at_9.as_array().unwrap().len(), 0);

    // 10th hit -> returns in --new!
    send_err("build-1", 10);
    couch.diary.flush();
    let at_10: Value = serde_json::from_str(
        &admin_run(&couch.state_dir, &["troubles", "--new", "--json"]).unwrap(),
    )
    .unwrap();
    assert_eq!(at_10.as_array().unwrap().len(), 1);
    assert_eq!(at_10[0]["id"], err_tid);
    assert_eq!(at_10[0]["count"], 10);

    // 90 more hits in one batch -> count reaches 100 -> returns in --new again!
    let entries_90: Vec<Value> = (11..=100)
        .map(|num| {
            json!({
                "at": now_ms(),
                "kind": "error",
                "message": format!("Cannot play movie-{num} after {}ms", num * 10),
                "stack": "TypeError: boom\n  at renderPlayer (app.js:42:10)",
                "screen": "player"
            })
        })
        .collect();
    tv.send(
        "POST",
        "/api/diary",
        Some(&json!({"app": {"build": "build-1"}, "entries": entries_90}).to_string()),
    );
    couch.diary.flush();
    let at_100: Value = serde_json::from_str(
        &admin_run(&couch.state_dir, &["troubles", "--new", "--json"]).unwrap(),
    )
    .unwrap();
    assert_eq!(at_100.as_array().unwrap().len(), 1);
    assert_eq!(at_100[0]["id"], err_tid);
    assert_eq!(at_100[0]["count"], 100);

    // Close it with --done.
    let closed = admin_run(
        &couch.state_dir,
        &["trouble", &err_tid, "--done", "fixed null check"],
    )
    .unwrap();
    assert!(closed.contains(&err_tid));

    // Same error on OLD build ("build-1") stays closed.
    send_err("build-1", 101);
    couch.diary.flush();
    let after_old: Value = serde_json::from_str(
        &admin_run(&couch.state_dir, &["troubles", "--new", "--json"]).unwrap(),
    )
    .unwrap();
    assert_eq!(after_old.as_array().unwrap().len(), 0);

    // Same error on NEWER build ("build-2") reopens the SAME trouble id automatically!
    send_err("build-2", 102);
    couch.diary.flush();
    let reopened: Value = serde_json::from_str(
        &admin_run(&couch.state_dir, &["troubles", "--new", "--json"]).unwrap(),
    )
    .unwrap();
    assert_eq!(reopened.as_array().unwrap().len(), 1);
    assert_eq!(reopened[0]["id"], err_tid);
    assert_eq!(reopened[0]["status"], "open");
    assert_eq!(reopened[0]["build"], "build-2");

    // 4. Per-device 30/min rate limit drops cleanly without erroring.
    let dev2 = couch.connect_named("home", "Phone");
    for _ in 0..35 {
        let rep = dev2.send(
            "POST",
            "/api/diary",
            Some(
                &json!({"entries": [{"at": now_ms(), "kind": "step", "what": "tap"}]}).to_string(),
            ),
        );
        assert_eq!(rep.status, 200);
        assert_eq!(rep.json()["ok"], true);
    }
    couch.diary.flush();
    let overview = admin_run(&couch.state_dir, &["diary", "--hours", "24"]).unwrap();
    assert!(overview.contains("Dropped diary items"), "{overview}");
}

#[test]
fn lifecycle_unclean_restart_and_panic_hook_file() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();

    // Run 1: clean stop -> no restart trouble on Run 2.
    {
        let diary1 =
            Diary::open_with_options(state, true, "0.1.0", 10_000_000, Duration::from_secs(180));
        diary1.flush();
        diary1.stop();
    }
    {
        let diary2 =
            Diary::open_with_options(state, true, "0.1.0", 10_000_000, Duration::from_secs(180));
        diary2.flush();
        let listed = admin_run(state, &["troubles"]).unwrap();
        assert!(!listed.contains("unexpected restart"), "{listed}");
        // Simulate an unclean stop (process killed before tidy stop).
        diary2.set_skip_clean_stop();
        diary2.stop();
    }

    // Write a panic record into diary.panic (simulating panic hook right before death).
    let panic_path = state.join(PANIC_FILE);
    append_panic_file(
        &panic_path,
        &PanicRecord {
            at_ms: now_ms(),
            version: "0.1.0".to_owned(),
            thread: "couch-worker".to_owned(),
            place: "src/example.rs:42:5".to_owned(),
            message: "simulated crash".to_owned(),
        },
    );
    assert!(panic_path.exists());
    assert_eq!(
        fs::metadata(&panic_path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // Run 3: starts after unclean stop + picks up diary.panic!
    let diary3 = std::sync::Arc::new(Diary::open_with_options(
        state,
        true,
        "0.1.0",
        10_000_000,
        Duration::from_secs(180),
    ));
    diary3.flush();
    assert!(
        !panic_path.exists(),
        "diary.panic should be consumed on start"
    );

    let troubles: Value =
        serde_json::from_str(&admin_run(state, &["troubles", "--json"]).unwrap()).unwrap();
    let arr = troubles.as_array().unwrap();
    assert!(arr.iter().any(|item| item["kind"] == "restart"), "{arr:?}");
    assert!(arr.iter().any(|item| item["kind"] == "panic"), "{arr:?}");

    // Live panic hook test: a panicking thread writes diary.panic immediately and service keeps running.
    diary3.register_secret("top-secret-panic-pw");
    install_panic_hook(&diary3);
    let handle = std::thread::Builder::new()
        .name("test-panic-thread".to_owned())
        .spawn(|| {
            panic!("boom with top-secret-panic-pw and https://cdn.example/secret.mkv");
        })
        .unwrap();
    assert!(handle.join().is_err());
    clear_panic_hook();

    assert!(
        panic_path.exists(),
        "panic hook must write diary.panic immediately"
    );
    let raw_panic = fs::read_to_string(&panic_path).unwrap();
    assert!(raw_panic.contains("test-panic-thread"), "{raw_panic}");
    assert!(!raw_panic.contains("top-secret-panic-pw"), "{raw_panic}");
    assert!(!raw_panic.contains("cdn.example"), "{raw_panic}");
    diary3.flush();
    diary3.stop();
}

#[test]
fn no_secrets_anywhere_in_diary_db_or_admin_output() {
    let couch = Couch::start();
    let code = couch.refresher.library.keep.new_code("home").unwrap();
    let connect_reply = couch.send(
        "POST",
        "/api/connect",
        &[("x-real-ip", "198.51.100.77")],
        Some(&json!({"code": code, "name": "TV in the living room"}).to_string()),
    );
    assert_eq!(connect_reply.status, 200);
    let conn_json = connect_reply.json();
    let bearer_token = conn_json["token"].as_str().unwrap().to_owned();
    let images_prefix = conn_json["images"].as_str().unwrap().to_owned();
    let image_key = images_prefix
        .trim_start_matches("/img/")
        .trim_end_matches('/')
        .to_owned();
    let auth = format!("Bearer {bearer_token}");

    let search_secret = "xyzzysupersecretquery";
    let live_secret = "xyzzysupersecretlive";
    let stream_url = "https://cdn.example/secret-stream-path-999/Secret.Movie.2026.2160p.REMUX.mkv";
    let filename_secret = "Secret.Movie.2026.2160p.REMUX.mkv";
    let ipv4_secret = "198.51.100.77";
    let ipv6_secret = "2001:db8:cafe::42";

    // Browse, search, live search, fetch picture, play video, and report playback with real client IPs.
    assert_eq!(
        couch
            .send(
                "GET",
                "/api/profiles",
                &[("authorization", &auth), ("x-real-ip", ipv4_secret)],
                None
            )
            .status,
        200
    );
    let home_reply = couch.send(
        "GET",
        "/api/home?profile=home",
        &[("authorization", &auth), ("x-real-ip", ipv6_secret)],
        None,
    );
    assert_eq!(home_reply.status, 200);
    assert_eq!(
        couch
            .send(
                "GET",
                &format!("/api/search?profile=home&q={search_secret}"),
                &[("authorization", &auth), ("x-real-ip", ipv4_secret)],
                None,
            )
            .status,
        200
    );
    assert_eq!(
        couch
            .send(
                "GET",
                &format!("/api/live?profile=home&q={live_secret}"),
                &[("authorization", &auth), ("x-real-ip", ipv4_secret)],
                None,
            )
            .status,
        200
    );
    let card = home_reply.json()["titles"]
        .as_object()
        .unwrap()
        .values()
        .find_map(|title| title["art"]["card"].as_str())
        .unwrap()
        .to_owned();
    assert_eq!(
        couch
            .send(
                "GET",
                &format!("{images_prefix}card/{card}"),
                &[("x-real-ip", ipv4_secret)],
                None,
            )
            .status,
        200
    );

    let play = couch.send(
        "POST",
        "/api/play/movie-20?profile=home",
        &[("authorization", &auth), ("x-real-ip", ipv4_secret)],
        Some("{}"),
    );
    assert_eq!(play.status, 200);
    let play_id = play.json()["id"].as_str().unwrap().to_owned();

    let upstream_session = format!("{UPSTREAM_TOKEN}.home-owner");
    // Inject EVERY secret into POST /api/diary (error, stack, call route, play code, trouble words).
    let tainted_msg = format!(
        "failed code: {code} Bearer {bearer_token} pw {PASSWORD} uuid-home {upstream_session} token={UPSTREAM_TOKEN} pretend-tmdb-token {stream_url} file {filename_secret} from {ipv4_secret} and {ipv6_secret} /img/{image_key}/card/x.jpg"
    );
    let diary_rep = couch.send(
        "POST",
        "/api/diary",
        &[("authorization", &auth), ("x-real-ip", ipv4_secret)],
        Some(
            &json!({
                "app": {"build": "sec1", "view": "tv", "player": "avplay"},
                "entries": [
                    {"at": now_ms(), "kind": "error", "message": tainted_msg, "stack": tainted_msg, "screen": "player"},
                    {"at": now_ms(), "kind": "call", "route": format!("/api/search?profile=home&q={search_secret}"), "status": 503, "ms": 400},
                    {"at": now_ms(), "kind": "call", "route": format!("/img/{image_key}/card/poster.jpg"), "status": 404, "ms": 50},
                    {"at": now_ms(), "kind": "play", "play": play_id, "event": "file_failed", "code": format!("err {stream_url} {filename_secret}")},
                    {"at": now_ms(), "kind": "play", "play": play_id, "event": "ended"}
                ],
                "trouble": {"screen": "player", "words": format!("code={code} {ipv4_secret} {filename_secret} {PASSWORD}")}
            })
            .to_string(),
        ),
    );
    assert_eq!(diary_rep.status, 200);
    let press_tid = diary_rep.json()["trouble"].as_str().unwrap().to_owned();

    couch.diary.flush();
    checkpoint_diary(&couch.state_dir);

    let secrets = [
        code.as_str(),
        bearer_token.as_str(),
        image_key.as_str(),
        "uuid-home",
        PASSWORD,
        UPSTREAM_TOKEN,
        "pretend-tmdb-token",
        "secret-stream-path-999",
        filename_secret,
        "m20-mixed.mkv",
        ipv4_secret,
        ipv6_secret,
        search_secret,
        live_secret,
    ];

    let raw_bytes = read_all_diary_bytes(&couch.state_dir);
    let raw_lower = String::from_utf8_lossy(&raw_bytes).to_ascii_lowercase();
    for secret in secrets {
        let needle = secret.to_ascii_lowercase();
        assert!(
            !raw_lower.contains(&needle),
            "SECRET LEAKED IN diary.db: {secret}"
        );
    }

    // Check every admin command output too.
    for args in [
        &["troubles"][..],
        &["troubles", "--json"],
        &["trouble", &press_tid],
        &["plays", "--days", "7"],
        &["diary", "--hours", "24"],
    ] {
        let text = admin_run(&couch.state_dir, args).unwrap();
        let lower = text.to_ascii_lowercase();
        for secret in secrets {
            assert!(
                !lower.contains(&secret.to_ascii_lowercase()),
                "SECRET LEAKED IN `couch admin {args:?}`: {secret}"
            );
        }
    }
}

#[test]
fn removing_device_or_household_erases_all_its_diary_data() {
    let couch = Couch::start();
    let dev_a = couch.connect_named("home", "LivingTVAlpha");
    let dev_b = couch.connect_named("home", "BedroomPhoneBeta");
    let dev_c = couch.connect_named("solo", "StudioTabletGamma");

    for (dev, words) in [
        (&dev_a, "alpha_unique_marker"),
        (&dev_b, "beta_unique_marker"),
        (&dev_c, "gamma_unique_marker"),
    ] {
        dev.page("/api/profiles");
        dev.send(
            "POST",
            "/api/diary",
            Some(
                &json!({
                    "app": {"build": "del1", "view": "tv"},
                    "entries": [
                        {"at": now_ms(), "kind": "step", "what": words},
                        {"at": now_ms(), "kind": "crash", "message": "shared crash xyz", "stack": "at sharedFn (app.js:10:1)"}
                    ],
                    "trouble": {"screen": "home", "words": words}
                })
                .to_string(),
            ),
        );
    }
    couch.diary.flush();

    // 1. Logging out is not erasing: what went wrong before it is still there to be read.
    let dev_a_id = device_id_of(&couch, "LivingTVAlpha");
    assert_eq!(dev_a.send("POST", "/api/disconnect", None).status, 200);
    couch.diary.flush();
    checkpoint_diary(&couch.state_dir);
    let logged_out = String::from_utf8_lossy(&read_all_diary_bytes(&couch.state_dir)).into_owned();
    assert!(logged_out.contains("LivingTVAlpha"));
    assert!(logged_out.contains("alpha_unique_marker"));

    // The owner can still erase a device that logged out -> all alpha data gone, the shared crash remains for beta/gamma.
    admin_run(&couch.state_dir, &["remove-device", "home", &dev_a_id]).unwrap();
    assert!(admin_run(&couch.state_dir, &["remove-device", "home", &dev_a_id]).is_err());
    checkpoint_diary(&couch.state_dir);
    let after_a = String::from_utf8_lossy(&read_all_diary_bytes(&couch.state_dir)).into_owned();
    assert!(!after_a.contains("LivingTVAlpha"), "dev_a name remained");
    assert!(
        !after_a.contains("alpha_unique_marker"),
        "dev_a words remained"
    );
    assert!(after_a.contains("beta_unique_marker"));
    assert!(after_a.contains("gamma_unique_marker"));

    // 2. Remove dev_b via `couch admin remove-device home <id>`.
    let dev_b_id = device_id_of(&couch, "BedroomPhoneBeta");
    admin_run(&couch.state_dir, &["remove-device", "home", &dev_b_id]).unwrap();
    checkpoint_diary(&couch.state_dir);
    let after_b = String::from_utf8_lossy(&read_all_diary_bytes(&couch.state_dir)).into_owned();
    assert!(!after_b.contains("BedroomPhoneBeta"), "dev_b name remained");
    assert!(
        !after_b.contains("beta_unique_marker"),
        "dev_b words remained"
    );
    assert!(after_b.contains("gamma_unique_marker"));

    // 3. Remove household `solo` by rebuilding with only `home` in config -> all solo data gone!
    let (mut reduced_config, _dir) = stopped(couch);
    reduced_config
        .households
        .retain(|home| home.label == "home");
    let still_there = read_all_diary_bytes(&reduced_config.state_dir);
    assert!(String::from_utf8_lossy(&still_there).contains("gamma_unique_marker"));
    let rebuilt = build(&reduced_config).unwrap();
    rebuilt.diary.flush();
    rebuilt.diary.stop();
    checkpoint_diary(&reduced_config.state_dir);

    let after_solo =
        String::from_utf8_lossy(&read_all_diary_bytes(&reduced_config.state_dir)).into_owned();
    assert!(
        !after_solo.contains("StudioTabletGamma"),
        "solo device remained"
    );
    assert!(
        !after_solo.contains("gamma_unique_marker"),
        "solo words remained"
    );
}

#[test]
fn diary_off_creates_nothing_and_still_answers_ok() {
    let couch = Couch::start_with_diary_off();
    let home = couch.connect("home");
    home.page("/api/profiles");
    let reply = home.send(
        "POST",
        "/api/diary",
        Some(&json!({"trouble": {"screen": "home", "words": "test"}}).to_string()),
    );
    assert_eq!(reply.status, 200);
    assert_eq!(reply.json(), json!({"ok": true, "trouble": null}));
    assert!(!couch.state_dir.join(DIARY_FILE).exists());
}

#[test]
fn measure_request_overhead_and_day_size_budget() {
    let rss_kb = || -> Option<u64> {
        let status = fs::read_to_string("/proc/self/status").ok()?;
        status.lines().find_map(|line| {
            line.strip_prefix("VmRSS:")?
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
    };

    let rss_before = rss_kb().unwrap_or(0);
    let dir = tempfile::tempdir().unwrap();
    let diary = Diary::open(dir.path(), true);

    // Populate realistic active state: 10 routes, 6 outward kinds, 20 devices x 100 service events.
    let routes = [
        "GET /api/home",
        "GET /api/profiles",
        "GET /api/title/{id}",
        "GET /api/search",
        "GET /api/saved",
        "GET /api/pick",
        "GET /api/live",
        "POST /api/play/{id}",
        "POST /api/play/{id}/report",
        "GET /img/{key}/{size}/{file}",
    ];
    for dev in 0..20 {
        let dev_id = format!("dev{dev:05}");
        for idx in 0..100 {
            diary.record_request(
                routes[idx % routes.len()],
                200,
                Duration::from_millis((idx as u64) % 40),
                Some("home"),
                Some(&dev_id),
                None,
            );
        }
    }
    diary.flush();
    let rss_after = rss_kb().unwrap_or(0);

    // 1. Measure per-request overhead (median and p95 of 50,000 calls, including route_pattern).
    let mut samples_ns = Vec::with_capacity(50_000);
    for idx in 0..50_000_u64 {
        let started = Instant::now();
        let route = couch::diary::ingest::route_pattern("GET", "/api/title/movie-603?profile=home");
        diary.record_request(
            route,
            200,
            Duration::from_millis(idx % 40),
            Some("home"),
            Some("dev00001"),
            None,
        );
        samples_ns.push(started.elapsed().as_nanos());
    }
    samples_ns.sort_unstable();
    let median_ns = samples_ns[samples_ns.len() / 2];
    let p95_ns = samples_ns[samples_ns.len() * 95 / 100];
    assert!(
        median_ns < 100_000,
        "median request overhead {median_ns}ns exceeds 0.1ms (100_000ns)"
    );

    // 2. Simulate one day: 50,000 requests across 144 ten-minute buckets + 20 full plays + slow/5xx + troubles.
    let day_dir = tempfile::tempdir().unwrap();
    let (mut conn, _) = open_diary_db(&day_dir.path().join(DIARY_FILE), 2000).unwrap();
    let base_ms = now_ms() - DAY_MS;
    {
        let txn = conn.transaction().unwrap();
        for bucket in 0..144_i64 {
            let bucket_ms = base_ms + bucket * 600_000;
            for (ridx, route) in routes.iter().enumerate() {
                let count = if ridx == 9 { 250 } else { 11 }; // ~50,256 requests across 144 buckets
                txn.execute(
                    "INSERT INTO request_bucket (bucket_ms, route, run_id, count, fail_json, p50_ms, p95_ms, max_ms)
                     VALUES (?1, ?2, 'sim', ?3, '{}', 12, 48, 180)",
                    rusqlite::params![bucket_ms, route, count],
                )
                .unwrap();
            }
            for kind in [
                "aiostreams",
                "tmdb",
                "pictures",
                "logos",
                "guide",
                "subtitles",
            ] {
                txn.execute(
                    "INSERT INTO outward_bucket (bucket_ms, kind, run_id, count, fail_json, p50_ms, p95_ms, max_ms)
                     VALUES (?1, ?2, 'sim', 8, '{}', 85, 210, 450)",
                    rusqlite::params![bucket_ms, kind],
                )
                .unwrap();
            }
        }
        for slow_idx in 0..50_i64 {
            txn.execute(
                "INSERT INTO slow_request (at_ms, route, household, device_id, status, ms, error_key)
                 VALUES (?1, 'POST /api/play/{id}', 'home', 'dev00001', 200, 1450, NULL)",
                [base_ms + slow_idx * 1_500_000],
            )
            .unwrap();
        }
        for play_idx in 0..20_i64 {
            let pid = format!("{play_idx:032x}");
            let start = base_ms + play_idx * 3_600_000;
            txn.execute(
                "INSERT INTO play (
                   play_id, household, profile_id, profile_name, device_id, device_name, player,
                   title_id, title_name, title_kind, started_from, started_at, updated_at,
                   first_picture_ms, quality, container, video_codec, audio_codec, is_hdr,
                   size_bytes, release, is_instant, files_tried, file_failures_json,
                   audio_lang, subtitle_lang, stall_count, stall_ms, position_ms, duration_ms, outcome
                 ) VALUES (?1, 'home', 'home', 'Viewer', 'dev00001', 'TV in the living room', 'avplay',
                   'movie-1', 'Example Film', 'movie', 'home', ?2, ?2,
                   1800, '4k', 'mkv', 'hevc', 'eac3', 1, 8000000000, 'bluray', 1, 1, '[]',
                   'en', 'nl', 1, 1200, 5400000, 5600000, 'finished')",
                rusqlite::params![pid, start],
            )
            .unwrap();
            for step in 0..40_i64 {
                txn.execute(
                    "INSERT INTO app_entry (household, device_id, received_at, client_at, skew_ms, kind, body_json)
                     VALUES ('home', 'dev00001', ?1, ?1, 0, 'step', '{\"kind\":\"step\",\"what\":\"open\",\"screen\":\"title\",\"id\":\"movie-1\"}')",
                    [start + step * 1000],
                )
                .unwrap();
            }
        }
        txn.commit().unwrap();
    }
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .unwrap();
    let day_bytes = fs::metadata(day_dir.path().join(DIARY_FILE)).unwrap().len();
    println!(
        "MEASUREMENTS: median_req_ns={median_ns} ({:.4} ms), p95_req_ns={p95_ns} ({:.4} ms), diary_struct_bytes={}, rss_delta_kb={}, day_20plays_50kreqs_bytes={day_bytes} ({:.1} KB)",
        median_ns as f64 / 1_000_000.0,
        p95_ns as f64 / 1_000_000.0,
        std::mem::size_of::<Diary>(),
        rss_after.saturating_sub(rss_before),
        day_bytes as f64 / 1024.0,
    );
    assert!(
        day_bytes < 5 * 1024 * 1024,
        "simulated day DB too large: {day_bytes} bytes"
    );
    diary.stop();
}

#[test]
fn trail_cap_quotas_byte_prune_even_prune_no_trail_lists_new_cap_and_pre_body_gate() {
    // 1. Per-post trail cap (<= 3), per-device hourly quota (<= 10), and per-household daily quota (<= 60).
    let couch = Couch::start();
    let dev0 = couch.connect("home");
    let big_stack = "at fn (app.js:1:1)\n".repeat(120);
    let seed_entries: Vec<Value> = (0..15)
        .map(|idx| {
            json!({
                "at": now_ms(),
                "kind": "step",
                "what": format!("seed-{idx}"),
                "screen": "home",
                "id": format!("movie-{idx}")
            })
        })
        .collect();
    assert_eq!(
        dev0.send(
            "POST",
            "/api/diary",
            Some(&json!({"app": {"build": "b4"}, "entries": seed_entries}).to_string())
        )
        .status,
        200
    );

    let hundred_errors: Vec<Value> = (0_u8..100)
        .map(|idx| {
            let ch1 = (b'a' + (idx % 26)) as char;
            let ch2 = (b'a' + ((idx / 26) % 26)) as char;
            json!({
                "at": now_ms(),
                "kind": "error",
                "message": format!("unique_err_{ch1}{ch2}_kind_{ch2}{ch1}"),
                "screen": "player"
            })
        })
        .collect();
    let body_100 = json!({"app": {"build": "b4"}, "entries": hundred_errors}).to_string();
    assert!(body_100.len() < 60 * 1024);
    assert_eq!(dev0.send("POST", "/api/diary", Some(&body_100)).status, 200);
    drop(big_stack);
    couch.diary.flush();
    {
        let (conn, _) = open_diary_db(&couch.state_dir.join(DIARY_FILE), 2000).unwrap();
        let total_troubles: i64 = conn
            .query_row("SELECT count(*) FROM trouble", [], |row| row.get(0))
            .unwrap();
        assert!(
            total_troubles <= 10,
            "single device created {total_troubles} new troubles in 1 hour (cap is 10)"
        );
        let with_trail: i64 = conn
            .query_row(
                "SELECT count(*) FROM trouble WHERE trail_json != '{}'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            with_trail <= 3,
            "single POST attached {with_trail} full trails (cap is 3)"
        );
        // Excess troubles must be counted in dropped.
        let overview = diary_overview(&conn, 0).unwrap();
        assert!(
            overview.dropped_total > 0 || couch.diary.dropped_count() > 0,
            "excess troubles beyond quota must be counted as dropped"
        );
        // Lists must NEVER load trail_json into RAM.
        let mut conn_rw = conn;
        let listed = list_troubles(&mut conn_rw, false, false).unwrap();
        assert!(!listed.is_empty());
        for rec in &listed {
            assert!(
                rec.trail.entries.is_empty() && rec.trail.app.is_none(),
                "list_troubles loaded trail for T-{}",
                rec.id
            );
        }
        let overview_after = diary_overview(&conn_rw, 0).unwrap();
        for rec in &overview_after.open_troubles {
            assert!(
                rec.trail.entries.is_empty() && rec.trail.app.is_none(),
                "diary_overview loaded trail for T-{}",
                rec.id
            );
        }
        let first_with_trail_id: i64 = conn_rw
            .query_row(
                "SELECT id FROM trouble WHERE trail_json != '{}' LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let detailed = get_trouble(&conn_rw, first_with_trail_id).unwrap().unwrap();
        assert!(
            !detailed.trail.entries.is_empty(),
            "get_trouble must still load trail_json"
        );
    }

    // 7 more devices each sending 10 unique errors -> household daily cap of 60 applies across devices.
    for dev_idx in 1_u8..=7 {
        let dev = couch.connect("home");
        let entries: Vec<Value> = (0_u8..10)
            .map(|err_idx| {
                let ch1 = (b'a' + (dev_idx % 26)) as char;
                let ch2 = (b'a' + (err_idx % 26)) as char;
                json!({
                    "at": now_ms(),
                    "kind": "error",
                    "message": format!("hhcap_{ch1}_{ch2}_word_{ch1}{ch2}"),
                    "screen": "home"
                })
            })
            .collect();
        assert_eq!(
            dev.send(
                "POST",
                "/api/diary",
                Some(&json!({"app": {"build": "b4"}, "entries": entries}).to_string())
            )
            .status,
            200
        );
    }
    couch.diary.flush();
    {
        let (conn, _) = open_diary_db(&couch.state_dir.join(DIARY_FILE), 2000).unwrap();
        let hh_troubles: i64 = conn
            .query_row(
                "SELECT count(*) FROM trouble WHERE household = 'home'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            hh_troubles <= 60,
            "household stored {hh_troubles} troubles in 1 day (cap is 60)"
        );
    }

    // 2. Exhausted per-device call gate drops 31st POST before body read.
    let gate_dev = couch.connect("home");
    for _ in 0..30 {
        let rep = gate_dev.send(
            "POST",
            "/api/diary",
            Some(&json!({"entries": []}).to_string()),
        );
        assert_eq!(rep.status, 200);
    }
    let dropped_before = couch.diary.dropped_count();
    let over = gate_dev.send(
        "POST",
        "/api/diary",
        Some(&json!({"trouble": {"screen": "home", "words": "should drop early"}}).to_string()),
    );
    assert_eq!(over.status, 200);
    assert_eq!(over.json()["ok"], true);
    assert!(over.json()["trouble"].is_null());
    assert!(
        couch.diary.dropped_count() > dropped_before,
        "pre-body gate must drop and count excess call"
    );

    // 3. Size-cap pruning order: closed trails -> open trails -> even across tables, NEVER wipes a table.
    let prune_dir = tempfile::tempdir().unwrap();
    let (mut conn, _) = open_diary_db(&prune_dir.path().join(DIARY_FILE), 2000).unwrap();
    let now = now_ms();
    let huge_trail = format!(
        "{{\"entries\":[{{\"received_at\":1,\"kind\":\"step\",\"body\":\"{}\"}}]}}",
        "z".repeat(40_000)
    );
    {
        let txn = conn.transaction().unwrap();
        for idx in 1..=4_i64 {
            // 4 closed troubles with large trails
            txn.execute(
                "INSERT INTO trouble (id, kind, status, fingerprint, base_key, build, message, first_at, last_at, count, household, device_id, devices_json, trail_json)
                 VALUES (?1, 'error', 'done', ?2, ?2, 'b1', 'closed err', ?3, ?3, 1, 'home', 'd1', '[]', ?4)",
                rusqlite::params![idx, format!("home|closed|{idx}"), now - (100 - idx) * 1000, huge_trail],
            ).unwrap();
            // 4 open troubles with large trails
            txn.execute(
                "INSERT INTO trouble (id, kind, status, fingerprint, base_key, build, message, first_at, last_at, count, household, device_id, devices_json, trail_json)
                 VALUES (?1, 'error', 'open', ?2, ?2, 'b1', 'open err', ?3, ?3, 1, 'home', 'd1', '[]', ?4)",
                rusqlite::params![10 + idx, format!("home|open|{idx}"), now - (50 - idx) * 1000, huge_trail],
            ).unwrap();
        }
        for idx in 0..8_i64 {
            txn.execute(
                "INSERT INTO play (play_id, household, profile_id, device_id, device_name, title_id, started_at, updated_at)
                 VALUES (?1, 'home', 'home', 'd1', 'TV', 'movie-1', ?2, ?2)",
                rusqlite::params![format!("{idx:032x}"), now - (20 - idx) * 1000],
            ).unwrap();
            txn.execute(
                "INSERT INTO request_bucket (bucket_ms, route, run_id, count, fail_json, p50_ms, p95_ms, max_ms)
                 VALUES (?1, 'GET /api/home', 'r1', 1, '{}', 10, 20, 30)",
                [now - (20 - idx) * 600_000],
            ).unwrap();
            txn.execute(
                "INSERT INTO lifecycle (at_ms, kind, version) VALUES (?1, 'start', '0.1.0')",
                [now - (20 - idx) * 1000],
            )
            .unwrap();
            txn.execute(
                "INSERT INTO app_entry (household, device_id, received_at, kind, body_json)
                 VALUES ('home', 'd1', ?1, 'step', ?2)",
                rusqlite::params![now - (20 - idx) * 1000, "x".repeat(4000)],
            )
            .unwrap();
        }
        txn.commit().unwrap();
    }
    let initial_bytes = db_size_bytes(&conn).unwrap();
    // Phase 1: cap tight enough to shed closed trails, while keeping open trails and all plays.
    let mid_cap = initial_bytes.saturating_sub(140_000);
    prune(&mut conn, now, mid_cap).unwrap();
    let closed_with_trail: i64 = conn
        .query_row(
            "SELECT count(*) FROM trouble WHERE status = 'done' AND trail_json != '{}'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let open_with_trail: i64 = conn
        .query_row(
            "SELECT count(*) FROM trouble WHERE status = 'open' AND trail_json != '{}'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let plays_after_mid: i64 = conn
        .query_row("SELECT count(*) FROM play", [], |row| row.get(0))
        .unwrap();
    assert!(
        closed_with_trail < 4,
        "closed trouble trails should be cleared first"
    );
    assert_eq!(
        open_with_trail, 4,
        "open trouble trails must remain while closed trails suffice"
    );
    assert_eq!(
        plays_after_mid, 8,
        "plays must not be deleted while trails suffice"
    );

    // Very tight cap: even after removing trails and rows evenly, NO table is completely wiped!
    prune(&mut conn, now, 64 * 1024).unwrap();
    for table in [
        "play",
        "request_bucket",
        "lifecycle",
        "trouble",
        "app_entry",
    ] {
        let count: i64 = conn
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert!(
            count >= 1,
            "size-cap prune wiped entire table {table} (expected >= 1 row left)"
        );
    }

    // 4. Byte-triggered automatic pruning (without calling prune_at or waiting 300s / 2000 events).
    let byte_dir = tempfile::tempdir().unwrap();
    let byte_cap = 192 * 1024;
    let byte_diary = Diary::open_with_options(
        byte_dir.path(),
        true,
        "0.1.0",
        byte_cap,
        Duration::from_secs(180),
    );
    let dev = couch::keep::Device {
        id: "devbyte1".to_owned(),
        household: "home".to_owned(),
        name: "TV".to_owned(),
        made_at: now,
        seen_at: now,
    };
    let big_msg = "m".repeat(450);
    for batch_idx in 0_i64..20 {
        let entries: Vec<Value> = (0_i64..50)
            .map(|idx| {
                json!({
                    "at": now + (batch_idx * 50 + idx) * 10,
                    "kind": "step",
                    "what": format!("{big_msg}-{batch_idx}-{idx}")
                })
            })
            .collect();
        let body = json!({"entries": entries}).to_string();
        byte_diary.ingest_app_post(&dev, body.as_bytes(), |_, _| None);
    }
    byte_diary.flush();
    {
        let (bconn, _) = open_diary_db(&byte_dir.path().join(DIARY_FILE), 2000).unwrap();
        let size = db_size_bytes(&bconn).unwrap();
        assert!(
            size <= byte_cap,
            "byte-triggered prune did not keep DB <= {byte_cap} (got {size})"
        );
    }
    byte_diary.stop();

    // 5. `couch admin troubles --new` prints at most 50 lines and says how many more there are.
    let new_dir = tempfile::tempdir().unwrap();
    {
        let (mut nconn, _) = open_diary_db(&new_dir.path().join(DIARY_FILE), 2000).unwrap();
        let txn = nconn.transaction().unwrap();
        for idx in 1..=65_i64 {
            txn.execute(
                "INSERT INTO trouble (id, kind, status, fingerprint, base_key, build, message, first_at, last_at, count, household, device_id, devices_json, trail_json)
                 VALUES (?1, 'error', 'open', ?2, ?2, 'b1', ?3, ?4, ?4, 1, 'home', 'd1', '[]', '{}')",
                rusqlite::params![idx, format!("home|new|{idx}"), format!("err {idx}"), now + idx],
            ).unwrap();
        }
        txn.commit().unwrap();
    }
    let out = admin_run(new_dir.path(), &["troubles", "--new"]).unwrap();
    let lines: Vec<&str> = out.lines().collect();
    assert!(
        lines.len() <= 50,
        "troubles --new printed {} lines (cap is 50)",
        lines.len()
    );
    assert!(
        lines.last().is_some_and(|last| last.contains("16 more")),
        "expected footer mentioning '16 more', got: {:?}",
        lines.last()
    );
}

#[test]
fn cross_household_isolation_and_old_v1_diary_opens() {
    let couch = Couch::start();
    let home = couch.connect("home");
    let other = couch.connect("solo");

    // Start a play in `home`.
    let play = home.send("POST", "/api/play/movie-20?profile=home", Some("{}"));
    assert_eq!(play.status, 200);
    let home_play_id = play.json()["id"].as_str().unwrap().to_owned();
    couch.diary.flush();

    // `other` tries to sabotage `home`'s play_id and invent bogus/unowned play ids.
    let bogus_hex = "deadbeefdeadbeefdeadbeefdeadbeef";
    assert_eq!(
        other
            .send(
                "POST",
                "/api/diary",
                Some(
                    &json!({
                        "app": {"build": "b6"},
                        "entries": [
                            {"at": now_ms(), "kind": "play", "play": home_play_id, "event": "ended", "code": "sabotage"},
                            {"at": now_ms(), "kind": "play", "play": "not-a-valid-play-id", "event": "ended", "code": "fake"},
                            {"at": now_ms(), "kind": "play", "play": bogus_hex, "event": "ended", "code": "unowned"}
                        ]
                    })
                    .to_string()
                )
            )
            .status,
        200
    );

    // Identical error in `home` and `other` must create TWO separate troubles (never colliding).
    let same_err = json!({
        "app": {"build": "b6"},
        "entries": [{"at": now_ms(), "kind": "error", "message": "identical boom across homes", "screen": "home"}]
    })
    .to_string();
    assert_eq!(home.send("POST", "/api/diary", Some(&same_err)).status, 200);
    assert_eq!(
        other.send("POST", "/api/diary", Some(&same_err)).status,
        200
    );

    // Each household pressing "Something is wrong" gets its own trouble id.
    let p_home = home
        .send(
            "POST",
            "/api/diary",
            Some(&json!({"trouble": {"screen": "home", "words": "home press"}}).to_string()),
        )
        .json()["trouble"]
        .as_str()
        .unwrap()
        .to_owned();
    let p_other = other
        .send(
            "POST",
            "/api/diary",
            Some(&json!({"trouble": {"screen": "home", "words": "other press"}}).to_string()),
        )
        .json()["trouble"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(p_home, p_other);

    couch.diary.flush();
    {
        let (conn, _) = open_diary_db(&couch.state_dir.join(DIARY_FILE), 2000).unwrap();
        let (outcome, fail_reason): (String, Option<String>) = conn
            .query_row(
                "SELECT outcome, fail_reason FROM play WHERE play_id = ?1",
                [&home_play_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            outcome, "playing",
            "other household mutated home's play outcome"
        );
        assert_eq!(
            fail_reason, None,
            "other household injected fail_reason into home's play"
        );

        let bogus_count: i64 = conn
            .query_row(
                "SELECT count(*) FROM play WHERE play_id IN ('not-a-valid-play-id', ?1)",
                [bogus_hex],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            bogus_count, 0,
            "unowned/invalid play ids must not create play rows"
        );

        let boom_households: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT household FROM trouble WHERE message LIKE '%identical boom%' ORDER BY household")
                .unwrap();
            stmt.query_map([], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        assert_eq!(
            boom_households,
            vec!["home".to_owned(), "solo".to_owned()],
            "same error in two households must create two separate troubles"
        );
    }

    // Old v1 diary.db shape (user_version = 1, unprefixed fingerprint/base_key) must still open and migrate cleanly.
    let old_dir = tempfile::tempdir().unwrap();
    let old_path = old_dir.path().join(DIARY_FILE);
    {
        let conn = Connection::open(&old_path).unwrap();
        conn.execute_batch(
            "PRAGMA user_version = 1;
             CREATE TABLE meta (name TEXT PRIMARY KEY, val TEXT NOT NULL) WITHOUT ROWID;
             CREATE TABLE request_bucket (bucket_ms INTEGER NOT NULL, route TEXT NOT NULL, run_id TEXT NOT NULL, count INTEGER NOT NULL, fail_json TEXT NOT NULL, p50_ms INTEGER NOT NULL, p95_ms INTEGER NOT NULL, max_ms INTEGER NOT NULL, PRIMARY KEY (bucket_ms, route)) WITHOUT ROWID;
             CREATE TABLE slow_request (id INTEGER PRIMARY KEY AUTOINCREMENT, at_ms INTEGER NOT NULL, route TEXT NOT NULL, household TEXT, device_id TEXT, status INTEGER NOT NULL, ms INTEGER NOT NULL, error_key TEXT);
             CREATE TABLE outward_bucket (bucket_ms INTEGER NOT NULL, kind TEXT NOT NULL, run_id TEXT NOT NULL, count INTEGER NOT NULL, fail_json TEXT NOT NULL, p50_ms INTEGER NOT NULL, p95_ms INTEGER NOT NULL, max_ms INTEGER NOT NULL, PRIMARY KEY (bucket_ms, kind)) WITHOUT ROWID;
             CREATE TABLE device_info (device_id TEXT PRIMARY KEY, household TEXT NOT NULL, device_name TEXT NOT NULL, build TEXT, view TEXT, player TEXT, system TEXT, model TEXT, browser TEXT, screen TEXT, motion TEXT, clock_skew_ms INTEGER, updated_at INTEGER NOT NULL) WITHOUT ROWID;
             CREATE TABLE play (play_id TEXT PRIMARY KEY, household TEXT NOT NULL, profile_id TEXT NOT NULL, profile_name TEXT, device_id TEXT NOT NULL, device_name TEXT NOT NULL, player TEXT, title_id TEXT NOT NULL, title_name TEXT, title_kind TEXT, season INTEGER, episode INTEGER, started_from TEXT, started_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, first_picture_ms INTEGER, quality TEXT, container TEXT, video_codec TEXT, audio_codec TEXT, is_hdr INTEGER, size_bytes INTEGER, release TEXT, is_instant INTEGER, files_tried INTEGER NOT NULL DEFAULT 0, file_failures_json TEXT NOT NULL DEFAULT '[]', audio_lang TEXT, subtitle_lang TEXT, stall_count INTEGER NOT NULL DEFAULT 0, stall_ms INTEGER NOT NULL DEFAULT 0, stall_open_at INTEGER, position_ms INTEGER NOT NULL DEFAULT 0, duration_ms INTEGER, saw_start INTEGER NOT NULL DEFAULT 0, outcome TEXT NOT NULL DEFAULT 'playing', fail_reason TEXT, fail_trouble_sent INTEGER NOT NULL DEFAULT 0, stall_trouble_sent INTEGER NOT NULL DEFAULT 0) WITHOUT ROWID;
             CREATE TABLE app_entry (id INTEGER PRIMARY KEY AUTOINCREMENT, household TEXT NOT NULL, device_id TEXT NOT NULL, received_at INTEGER NOT NULL, client_at INTEGER, skew_ms INTEGER, kind TEXT NOT NULL, body_json TEXT NOT NULL);
             CREATE TABLE lifecycle (id INTEGER PRIMARY KEY AUTOINCREMENT, at_ms INTEGER NOT NULL, kind TEXT NOT NULL, version TEXT NOT NULL, detail TEXT);
             CREATE TABLE trouble (id INTEGER PRIMARY KEY, kind TEXT NOT NULL, status TEXT NOT NULL, fingerprint TEXT NOT NULL, base_key TEXT NOT NULL, build TEXT NOT NULL, closed_builds_json TEXT NOT NULL DEFAULT '[]', message TEXT NOT NULL, stack TEXT, screen TEXT, words TEXT, first_at INTEGER NOT NULL, last_at INTEGER NOT NULL, count INTEGER NOT NULL, told_at INTEGER, told_count INTEGER NOT NULL DEFAULT 0, done_at INTEGER, done_note TEXT, household TEXT, device_id TEXT, devices_json TEXT NOT NULL DEFAULT '[]', play_summary_json TEXT, trail_json TEXT NOT NULL DEFAULT '{}');
             CREATE TABLE trouble_link (trouble_id INTEGER NOT NULL REFERENCES trouble (id) ON DELETE CASCADE, household TEXT NOT NULL, device_id TEXT NOT NULL, PRIMARY KEY (trouble_id, household, device_id)) WITHOUT ROWID;
             INSERT INTO trouble (id, kind, status, fingerprint, base_key, build, message, first_at, last_at, count, household, device_id, devices_json, trail_json)
             VALUES (1, 'error', 'open', 'error|b1|legacy boom|', 'error|legacy boom|', 'b1', 'legacy boom', 1000, 1000, 1, 'home', 'd1', '[]', '{}');",
        )
        .unwrap();
    }
    let (mut migrated, _) = open_diary_db(&old_path, 2000).unwrap();
    let migrated_fp: String = migrated
        .query_row("SELECT fingerprint FROM trouble WHERE id = 1", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(migrated_fp, "home|error|b1|legacy boom|");
    let listed = list_troubles(&mut migrated, false, false).unwrap();
    assert_eq!(listed.len(), 1);
}

#[test]
fn secondary_device_forget_device_info_prune_and_180d_expiry() {
    let couch = Couch::start();
    let dev1 = couch.connect("home");
    let dev2 = couch.connect_named("home", "GuestBox");

    // D1 opens trouble "shared_boom_err".
    assert_eq!(
        dev1.send(
            "POST",
            "/api/diary",
            Some(&json!({"app": {"build": "b8"}, "entries": [{"at": now_ms(), "kind": "error", "message": "shared_boom_err"}]}).to_string())
        )
        .status,
        200
    );
    couch.diary.flush();

    // D2 watches a movie and hits the same trouble "shared_boom_err" (making D2 the secondary device whose trail overwrote trail_json).
    let play2 = dev2.send("POST", "/api/play/movie-20?profile=home", Some("{}"));
    assert_eq!(play2.status, 200);
    assert_eq!(
        dev2.send(
            "POST",
            "/api/diary",
            Some(
                &json!({
                    "app": {"build": "b8", "model": "SecretGuestTV"},
                    "entries": [
                        {"at": now_ms(), "kind": "step", "what": "guest_trail_marker", "screen": "player"},
                        {"at": now_ms(), "kind": "error", "message": "shared_boom_err"}
                    ]
                })
                .to_string()
            )
        )
        .status,
        200
    );
    couch.diary.flush();

    // Remove D2 -> ALL traces of D2 (including secondary trail_json & play_summary_json) must vanish!
    let dev2_id = device_id_of(&couch, "GuestBox");
    admin_run(&couch.state_dir, &["remove-device", "home", &dev2_id]).unwrap();
    checkpoint_diary(&couch.state_dir);

    {
        let (conn, _) = open_diary_db(&couch.state_dir.join(DIARY_FILE), 2000).unwrap();
        let (trail_json, play_summary): (String, Option<String>) = conn
            .query_row(
                "SELECT trail_json, play_summary_json FROM trouble WHERE message = 'shared_boom_err'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            trail_json, "{}",
            "secondary device's trail_json was left behind after its removal"
        );
        assert!(
            play_summary.is_none(),
            "secondary device's play_summary_json was left behind after its removal"
        );
    }
    let raw_after_d2 =
        String::from_utf8_lossy(&read_all_diary_bytes(&couch.state_dir)).into_owned();
    assert!(
        !raw_after_d2.contains("guest_trail_marker") && !raw_after_d2.contains("SecretGuestTV"),
        "D2 data remained in diary.db after its removal"
    );

    // 2. 90-day prune must delete old device_info rows too.
    let now = now_ms();
    {
        let (mut conn, _) = open_diary_db(&couch.state_dir.join(DIARY_FILE), 2000).unwrap();
        conn.execute(
            "INSERT INTO device_info (device_id, household, device_name, updated_at) VALUES ('olddev01', 'home', 'OldTV', ?1)",
            [now - 95 * DAY_MS],
        )
        .unwrap();
        prune(&mut conn, now, 200 * 1024 * 1024).unwrap();
        let left: i64 = conn
            .query_row(
                "SELECT count(*) FROM device_info WHERE device_id = 'olddev01'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(left, 0, "device_info older than 90 days must be pruned");
    }

    // 3. 180-day device expiry in keep.db must forget the device in diary.db too.
    let dev3 = couch.connect("home");
    assert_eq!(
        dev3.send(
            "POST",
            "/api/diary",
            Some(
                &json!({
                    "app": {"build": "b8", "model": "ExpiredBoxModel"},
                    "entries": [{"at": now_ms(), "kind": "step", "what": "expired_box_marker"}]
                })
                .to_string()
            )
        )
        .status,
        200
    );
    couch.diary.flush();

    // Age dev3's seen_at in keep.db by 181 days.
    let dev3_id = couch
        .refresher
        .library
        .keep
        .devices("home")
        .unwrap()
        .into_iter()
        .max_by_key(|dev| dev.made_at)
        .unwrap()
        .id;
    {
        let kconn = Connection::open(couch.state_dir.join(KEEP_FILE)).unwrap();
        kconn
            .execute(
                "UPDATE device SET seen_at = ?2 WHERE id = ?1",
                rusqlite::params![dev3_id, now_ms() - 181 * DAY_MS],
            )
            .unwrap();
    }
    // Calling with dev3's token triggers 180-day expiry -> 401 AND forgets dev3 in diary.db.
    assert_eq!(dev3.get("/api/profiles").status, 401);
    couch.diary.flush();
    checkpoint_diary(&couch.state_dir);

    let raw_after_expiry =
        String::from_utf8_lossy(&read_all_diary_bytes(&couch.state_dir)).into_owned();
    assert!(
        !raw_after_expiry.contains("expired_box_marker")
            && !raw_after_expiry.contains("ExpiredBoxModel"),
        "180-day expired device data remained in diary.db"
    );
}

#[test]
fn admin_sanitization_and_runtime_secrets() {
    let couch = Couch::start();
    let home = couch.connect("home");

    // Save a runtime password AFTER service startup (like `couch admin password`), read it via keep,
    // and confirm it is scrubbed from diary.db.
    let runtime_pw = "RuntimeAdminPass9944";
    couch
        .refresher
        .library
        .keep
        .save_password("home", &Secret::new(runtime_pw))
        .unwrap();
    drop(couch.refresher.library.keep.password("home").unwrap());

    // Inject raw terminal escapes & BiDi into diary.db rows directly (simulating pre-existing dirty data)
    // and verify every `couch admin` command strips them cleanly.
    couch.diary.flush();
    {
        let (conn, _) = open_diary_db(&couch.state_dir.join(DIARY_FILE), 2000).unwrap();
        let dirty = "Dirty \x1b[31m\x1b]2;spoof\x07\u{009b}31m\u{202e}\u{2028}\u{200b}Name";
        conn.execute(
            "INSERT INTO play (play_id, household, profile_id, profile_name, device_id, device_name, title_id, title_name, started_at, updated_at)
             VALUES ('0123456789abcdef0123456789abcdef', 'home', 'home', ?1, 'd1', ?1, 'aio-1', ?1, ?2, ?2)",
            rusqlite::params![dirty, now_ms()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO trouble (id, kind, status, fingerprint, base_key, build, message, screen, words, first_at, last_at, count, household, device_id, devices_json, trail_json)
             VALUES (99, 'press', 'open', 'press:99', 'press:99', ?1, ?1, ?1, ?1, ?2, ?2, 1, 'home', 'd1', ?3, '{}')",
            rusqlite::params![
                dirty,
                now_ms(),
                json!([{"household": "home", "device_id": "d1", "device_name": dirty, "profile_id": "home", "profile_name": dirty}]).to_string()
            ],
        )
        .unwrap();
    }

    assert_eq!(
        home.send(
            "POST",
            "/api/diary",
            Some(
                &json!({
                    "entries": [
                        {"at": now_ms(), "kind": "error", "message": format!("auth failed with {runtime_pw} and K7RM4WQ9")}
                    ]
                })
                .to_string()
            )
        )
        .status,
        200
    );
    couch.diary.flush();
    checkpoint_diary(&couch.state_dir);

    let raw_bytes =
        String::from_utf8_lossy(&read_all_diary_bytes(&couch.state_dir)).to_ascii_lowercase();
    assert!(
        !raw_bytes.contains(&runtime_pw.to_ascii_lowercase()),
        "runtime password leaked into diary.db"
    );
    assert!(
        !raw_bytes.contains("k7rm4wq9"),
        "bare household code leaked into diary.db"
    );

    for args in [
        &["plays", "--days", "7"][..],
        &["troubles"],
        &["troubles", "--json"],
        &["trouble", "T-99"],
        &["diary", "--hours", "24"],
        &["devices", "home"],
    ] {
        let out = admin_run(&couch.state_dir, args).unwrap();
        for bad in [
            '\x1b', '\x07', '\u{009b}', '\u{202e}', '\u{2028}', '\u{200b}',
        ] {
            assert!(
                !out.contains(bad),
                "couch admin {args:?} leaked U+{:04X}: {out:?}",
                u32::from(bad)
            );
        }
    }
}

#[test]
fn a_person_and_a_crash_get_through_when_small_errors_took_all_room() {
    let couch = Couch::start();
    let tv = couch.connect("home");
    let send = |body: Value| {
        let reply = tv.send("POST", "/api/diary", Some(&body.to_string()));
        assert_eq!(reply.status, 200);
        reply.json()
    };
    let errors: Vec<Value> = (b'a'..=b'z')
        .map(|letter| {
            let name = (letter as char).to_string().repeat(3);
            json!({ "at": now_ms(), "kind": "error", "message": format!("small {name} error"), "screen": "home" })
        })
        .collect();
    send(json!({ "app": { "build": "b1" }, "entries": errors }));
    send(
        json!({ "app": { "build": "b1" }, "entries": [{ "at": now_ms(), "kind": "crash", "message": "the app was gone" }] }),
    );
    let pressed =
        send(json!({ "app": { "build": "b1" }, "trouble": { "screen": "home", "words": "" } }));
    assert!(pressed["trouble"].is_string(), "{pressed}");
    couch.diary.flush();
    let (mut conn, _) = open_diary_db(&couch.state_dir.join(DIARY_FILE), 2000).unwrap();
    let troubles = list_troubles(&mut conn, false, false).unwrap();
    let count = |kind: &str| {
        troubles
            .iter()
            .filter(|trouble| trouble.kind == kind)
            .count()
    };
    assert_eq!((count("error"), count("crash"), count("press")), (10, 1, 1));
}

#[test]
fn what_a_device_watches_on_live_tv_is_a_play_of_its_own() {
    let couch = Couch::start();
    let downstairs = couch.connect_named("home", "TV downstairs");
    let upstairs = couch.connect_named("home", "TV upstairs");
    let elsewhere = couch.connect("solo");
    couch.refresher.tick().unwrap();
    couch.wait_for_live_tasks();
    let live = downstairs.page("/api/live?profile=home");
    let channels = live["channels"].as_array().unwrap();
    let beacon = channels
        .iter()
        .find(|channel| channel["name"] == "Beacon 1")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    // Household `solo` has no such channel, and the second one is nobody's.
    for device in [&downstairs, &upstairs, &elsewhere] {
        for channel in [beacon, "ch-0000000000000000"] {
            let entry = json!({ "at": now_ms(), "kind": "play", "play": channel, "event": "first_picture", "ms": 900 });
            let body = json!({ "app": { "build": "b1" }, "entries": [entry] }).to_string();
            assert_eq!(device.send("POST", "/api/diary", Some(&body)).status, 200);
        }
    }
    couch.diary.flush();
    let (conn, _) = open_diary_db(&couch.state_dir.join(DIARY_FILE), 2000).unwrap();
    let plays = list_plays(&conn, 0).unwrap();
    let mut watched: Vec<_> = plays
        .iter()
        .map(|play| {
            (
                play.device_name.as_str(),
                play.title_id.as_str(),
                play.title_name.as_deref(),
            )
        })
        .collect();
    watched.sort_unstable();
    assert_eq!(
        watched,
        [
            ("TV downstairs", beacon, Some("Beacon 1")),
            ("TV upstairs", beacon, Some("Beacon 1"))
        ]
    );
}

#[test]
fn codec_names_and_admin_json_terminal_safety() {
    let couch = Couch::start();
    let home = couch.connect("home");

    // 1. Hostile container/video/audio names from upstream become "unknown" instead of entering diary.db.
    let hostile_msid = "badc0dec00000000000000000000beef";
    let valid_msid = "900dc0dec0000000000000000000beef";
    couch.upstream.custom_playback.lock().unwrap().insert(
        20,
        json!([
            {
                "Id": hostile_msid,
                "Type": "Default",
                "Container": "mkv\u{009b}31m\u{202e}",
                "Path": "https://cdn.example/hostile.mkv",
                "Bitrate": 12_000_000,
                "RunTimeTicks": 12_000_000_000_i64,
                "MediaStreams": [
                    { "Type": "Video", "Index": 0, "Codec": "hevc\u{202e}bad", "Width": 1920, "Height": 1080 },
                    { "Type": "Audio", "Index": 1, "Codec": "aaaaaaaaaaaaaaaaaaaaaaaaa", "Language": "eng", "IsDefault": true }
                ],
                "aiostreams": {
                    "id": hostile_msid,
                    "cached": true,
                    "resolution": "1080p",
                    "encode": "h264\u{009b}31m",
                    "languages": ["English"],
                    "type": "debrid"
                }
            }
        ]),
    );
    let play_bad = home.send("POST", "/api/play/movie-20?profile=home", Some("{}"));
    assert_eq!(play_bad.status, 200, "{}", play_bad.text());
    assert_eq!(play_bad.json()["status"], "ready", "{}", play_bad.text());
    let bad_play_id = play_bad.json()["id"].as_str().unwrap().to_owned();

    // Valid [a-z0-9._+-] names (<= 24 chars) still normalize and are kept.
    couch.upstream.custom_playback.lock().unwrap().insert(
        21,
        json!([
            {
                "Id": valid_msid,
                "Type": "Default",
                "Container": "mp4",
                "Path": "https://cdn.example/valid.mp4",
                "Bitrate": 12_000_000,
                "RunTimeTicks": 12_000_000_000_i64,
                "MediaStreams": [
                    { "Type": "Video", "Index": 0, "Codec": "h.264", "Width": 1920, "Height": 1080 },
                    { "Type": "Audio", "Index": 1, "Codec": "dd+", "Language": "eng", "IsDefault": true }
                ],
                "aiostreams": {
                    "id": valid_msid,
                    "cached": true,
                    "resolution": "1080p",
                    "languages": ["English"],
                    "type": "debrid"
                }
            }
        ]),
    );
    let play_ok = home.send("POST", "/api/play/movie-21?profile=home", Some("{}"));
    assert_eq!(play_ok.status, 200, "{}", play_ok.text());
    assert_eq!(play_ok.json()["status"], "ready", "{}", play_ok.text());
    let ok_play_id = play_ok.json()["id"].as_str().unwrap().to_owned();
    couch.diary.flush();

    {
        type CodecRow = (Option<String>, Option<String>, Option<String>);
        let (conn, _) = open_diary_db(&couch.state_dir.join(DIARY_FILE), 2000).unwrap();
        let (bad_cont, bad_vid, bad_aud): CodecRow = conn
            .query_row(
                "SELECT container, video_codec, audio_codec FROM play WHERE play_id = ?1",
                [&bad_play_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            bad_cont.as_deref(),
            Some("unknown"),
            "hostile container must become unknown"
        );
        assert_eq!(
            bad_vid.as_deref(),
            Some("unknown"),
            "hostile video codec must become unknown"
        );
        assert_eq!(
            bad_aud.as_deref(),
            Some("unknown"),
            "overlong audio codec must become unknown"
        );

        let (ok_cont, ok_vid, ok_aud): CodecRow = conn
            .query_row(
                "SELECT container, video_codec, audio_codec FROM play WHERE play_id = ?1",
                [&ok_play_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(ok_cont.as_deref(), Some("mp4"));
        assert_eq!(ok_vid.as_deref(), Some("h264"));
        assert_eq!(ok_aud.as_deref(), Some("eac3"));

        // 2. Even if pre-existing DB rows contain raw C1 CSI / BiDi in trail_json or message,
        // `couch admin trouble <id> --json` and `troubles --json` emit valid JSON with \uXXXX escapes.
        let dirty = "mkv\u{009b}31m\u{202e}\u{2066}\u{200d}\u{200f}\u{2028}end";
        let trail = json!({
            "last_play": {
                "play_id": "p-dirty",
                "household": "home",
                "profile_id": "home",
                "device_id": "d1",
                "device_name": "TV",
                "title_id": "movie-20",
                "container": dirty,
                "started_at": now_ms(),
                "updated_at": now_ms(),
                "files_tried": 1,
                "stall_count": 0,
                "stall_ms": 0,
                "position_ms": 0,
                "outcome": "failed"
            }
        })
        .to_string();
        conn.execute(
            "INSERT INTO trouble (id, kind, status, fingerprint, base_key, build, message, first_at, last_at, count, household, device_id, devices_json, trail_json)
             VALUES (101, 'error', 'open', 'f8:101', 'f8:101', 'b8', ?1, ?2, ?2, 1, 'home', 'd1', '[]', ?3)",
            rusqlite::params![dirty, now_ms(), trail],
        )
        .unwrap();
    }

    for args in [&["trouble", "T-101", "--json"][..], &["troubles", "--json"]] {
        let out = admin_run(&couch.state_dir, args).unwrap();
        for bad in [
            '\x1b', '\x07', '\u{009b}', '\u{202e}', '\u{2066}', '\u{200d}', '\u{200f}', '\u{2028}',
        ] {
            assert!(
                !out.contains(bad),
                "couch admin {args:?} leaked raw U+{:04X}: {out:?}",
                u32::from(bad)
            );
        }
        let parsed: Value = serde_json::from_str(&out).unwrap_or_else(|err| {
            panic!("couch admin {args:?} output was not valid JSON: {err}\n{out}")
        });
        assert!(parsed.is_object() || parsed.is_array());
    }
    let detail_json = admin_run(&couch.state_dir, &["trouble", "T-101", "--json"]).unwrap();
    assert!(
        detail_json.contains("\\u009b") && detail_json.contains("\\u202e"),
        "expected \\uXXXX escapes in trouble --json: {detail_json}"
    );
}

fn utc_ms(iso: &str) -> i64 {
    iso.parse::<jiff::Timestamp>().unwrap().as_millisecond()
}

fn run_day_at(state_dir: &Path, args: &[&str], now_ms_override: i64) -> String {
    let mut out = Vec::new();
    couch::diary::day::run_at(state_dir, args, Some(now_ms_override), &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
fn day_report_full_made_up_day_order_width_json_and_short() {
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path();
    let (conn, _) = open_diary_db(&state_dir.join(DIARY_FILE), 5_000).unwrap();

    // Invented day: 2026-03-10 in UTC.
    let day_now = utc_ms("2026-03-11T09:00:00Z");

    // 1. Service lifecycle: started previous day, stopped at 03:00, restarted at 03:07 (7 min downtime).
    conn.execute(
        "INSERT INTO lifecycle (at_ms, kind, version, detail) VALUES (?1, 'start', '1.4.0', '')",
        [utc_ms("2026-03-09T12:00:00Z")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO lifecycle (at_ms, kind, version, detail) VALUES (?1, 'stop', '1.4.0', 'signal')",
        [utc_ms("2026-03-10T03:00:00Z")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO lifecycle (at_ms, kind, version, detail) VALUES (?1, 'start', '1.5.0', '')",
        [utc_ms("2026-03-10T03:07:00Z")],
    )
    .unwrap();

    // 2. Plays (all invented titles and people):
    // Play 1: Person One watched Invented Film A cleanly (first picture 2 s, 30 min watched, 2 stalls = 8 s > 5 s).
    conn.execute(
        "INSERT INTO play (
            play_id, household, profile_id, profile_name, device_id, device_name,
            title_id, title_name, season, episode, started_at, updated_at,
            first_picture_ms, files_tried, stall_count, stall_ms, position_ms, outcome, player, file_failures_json
         ) VALUES (?1, 'home', 'home', 'Person One', 'dev-tv', 'Living Room TV',
                   'movie-101', 'Invented Film A', NULL, NULL, ?2, ?3,
                   2000, 1, 2, 8000, 1800000, 'finished', 'avplay', '[]')",
        rusqlite::params![
            "play-1",
            utc_ms("2026-03-10T18:00:00Z"),
            utc_ms("2026-03-10T18:30:02Z")
        ],
    )
    .unwrap();
    // Play 2: Person Two watched Invented Series B S01E02 (first picture 4 s, small 3 s stall <= 5 s omitted, switched quality / rejected / file failed).
    let play2_failures = json!([
        {"reason": "rejected", "at_ms": utc_ms("2026-03-10T19:01:00Z")},
        {"reason": "decoder", "at_ms": utc_ms("2026-03-10T19:02:00Z")}
    ])
    .to_string();
    conn.execute(
        "INSERT INTO play (
            play_id, household, profile_id, profile_name, device_id, device_name,
            title_id, title_name, season, episode, started_at, updated_at,
            first_picture_ms, files_tried, stall_count, stall_ms, position_ms, outcome, player, file_failures_json
         ) VALUES (?1, 'home', 'home-two', 'Person Two', 'dev-phone', 'Small Phone',
                   'series-202', 'Invented Series B', 1, 2, ?2, ?3,
                   4000, 2, 1, 3000, 1200000, 'stopped', 'web', ?4)",
        rusqlite::params![
            "play-2",
            utc_ms("2026-03-10T19:00:00Z"),
            utc_ms("2026-03-10T19:20:04Z"),
            play2_failures
        ],
    )
    .unwrap();
    // Play 3: Never gave a picture (failed with no_streams after 12 s).
    conn.execute(
        "INSERT INTO play (
            play_id, household, profile_id, profile_name, device_id, device_name,
            title_id, title_name, season, episode, started_at, updated_at,
            first_picture_ms, files_tried, stall_count, stall_ms, position_ms, outcome, fail_reason, player, file_failures_json
         ) VALUES (?1, 'home', 'home', 'Person One', 'dev-tv', 'Living Room TV',
                   'series-303', 'Invented Series C', 2, 4, ?2, ?3,
                   NULL, 1, 0, 0, 0, 'failed', 'no_streams', 'avplay', '[]')",
        rusqlite::params![
            "play-3",
            utc_ms("2026-03-10T20:00:00Z"),
            utc_ms("2026-03-10T20:00:12Z")
        ],
    )
    .unwrap();
    // Play 4: Gave picture (10 s) then left within a minute because of an error.
    let play4_failures = json!([
        {"reason": "timeout", "at_ms": utc_ms("2026-03-10T20:30:20Z")}
    ])
    .to_string();
    conn.execute(
        "INSERT INTO play (
            play_id, household, profile_id, profile_name, device_id, device_name,
            title_id, title_name, season, episode, started_at, updated_at,
            first_picture_ms, files_tried, stall_count, stall_ms, position_ms, outcome, fail_reason, player, file_failures_json
         ) VALUES (?1, 'home', 'home-two', 'Person Two', 'dev-phone', 'Small Phone',
                   'movie-404', 'Invented Film D', NULL, NULL, ?2, ?3,
                   10000, 1, 0, 0, 15000, 'stopped', 'network_error', 'web', ?4)",
        rusqlite::params![
            "play-4",
            utc_ms("2026-03-10T20:30:00Z"),
            utc_ms("2026-03-10T20:30:35Z"),
            play4_failures
        ],
    )
    .unwrap();

    // 3. Look-ahead entries (3 ready + 1 nothing).
    for (offset, tid, outcome, ms, versions) in [
        (0, "movie-501", "ready", 3_000, 5),
        (60_000, "movie-502", "ready", 5_000, 3),
        (120_000, "movie-503", "ready", 25_000, 2),
        (180_000, "movie-504", "nothing", 1_000, 0),
    ] {
        conn.execute(
            "INSERT INTO look_ahead (at_ms, household, title_id, season, episode, outcome, ms, versions)
             VALUES (?1, 'home', ?2, 0, 0, ?3, ?4, ?5)",
            rusqlite::params![utc_ms("2026-03-10T10:00:00Z") + offset, tid, outcome, ms, versions],
        )
        .unwrap();
    }

    // 4. Slow screens (>2 s shown, <=2 s omitted).
    conn.execute(
        "INSERT INTO slow_request (at_ms, route, household, device_id, status, ms, error_key)
         VALUES (?1, 'GET /api/home', 'home', 'dev-tv', 200, 3400, NULL)",
        [utc_ms("2026-03-10T18:00:00Z")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO slow_request (at_ms, route, household, device_id, status, ms, error_key)
         VALUES (?1, 'GET /api/home', 'home', 'dev-tv', 200, 2600, NULL)",
        [utc_ms("2026-03-10T18:05:00Z")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO slow_request (at_ms, route, household, device_id, status, ms, error_key)
         VALUES (?1, 'GET /api/saved', 'home', 'dev-tv', 200, 1500, NULL)",
        [utc_ms("2026-03-10T18:00:00Z")],
    )
    .unwrap();

    // 5. Trouble on that day.
    conn.execute(
        "INSERT INTO trouble (id, kind, status, fingerprint, base_key, build, message, first_at, last_at, count, household, device_id, devices_json, trail_json)
         VALUES (17, 'error', 'open', 'fp-17', 'fp-17', 'b42', 'player gave up', ?1, ?1, 3, 'home', 'dev-tv', '[]', '{}')",
        [utc_ms("2026-03-10T20:05:00Z")],
    )
    .unwrap();

    // 6. Device info.
    conn.execute(
        "INSERT INTO device_info (device_id, household, device_name, build, view, player, updated_at)
         VALUES ('dev-tv', 'home', 'Living Room TV', 'build-99', 'tv', 'avplay', ?1)",
        [utc_ms("2026-03-10T20:10:00Z")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO device_info (device_id, household, device_name, build, view, player, updated_at)
         VALUES ('dev-phone', 'home', 'Small Phone', 'build-99', 'mobile', 'web', ?1)",
        [utc_ms("2026-03-10T20:35:00Z")],
    )
    .unwrap();
    drop(conn);

    // Plain report: verify section order, content, and 100-char line width cap.
    let plain = run_day_at(state_dir, &["2026-03-10", "--zone", "UTC"], day_now);
    for line in plain.lines() {
        assert!(
            line.chars().count() <= 100,
            "line exceeded 100 chars ({}): {line}",
            line.chars().count()
        );
    }
    let sections = [
        "2026-03-10 (UTC)",
        "Restarted at 03:07 (v1.5.0)",
        "Not running for 7 minutes.",
        "Who watched",
        "Plays",
        "Did not play",
        "Stalls (over 5 s)",
        "Versions",
        "Looking ahead",
        "Slow screens and errors",
        "Devices",
    ];
    let mut prev_pos = 0;
    for marker in sections {
        let pos = plain
            .find(marker)
            .unwrap_or_else(|| panic!("missing section '{marker}' in:\n{plain}"));
        assert!(
            pos >= prev_pos,
            "section '{marker}' out of order in:\n{plain}"
        );
        prev_pos = pos;
    }
    assert!(plain.contains("Invented Film A"));
    assert!(plain.contains("Invented Series C S02E04"));
    assert!(plain.contains("Invented Film D"));
    assert!(plain.contains("movie-504"));
    assert!(plain.contains("GET /api/home"));
    assert!(!plain.contains("GET /api/saved"));
    assert!(plain.contains("T-17"));
    assert!(plain.contains("Living Room TV"));
    assert!(plain.contains("Small Phone"));

    // `--json`: valid JSON with matching facts.
    let json_text = run_day_at(
        state_dir,
        &["2026-03-10", "--zone", "UTC", "--json"],
        day_now,
    );
    let parsed: Value = serde_json::from_str(&json_text).unwrap();
    assert_eq!(parsed["date"], "2026-03-10");
    assert_eq!(parsed["plays"]["started"], 4);
    assert_eq!(parsed["plays"]["with_picture"], 3);
    assert_eq!(parsed["plays"]["middle_first_picture_ms"], 4000);
    assert_eq!(parsed["plays"]["slowest_first_picture_ms"], 10000);
    assert_eq!(parsed["failed_plays"].as_array().unwrap().len(), 2);
    assert_eq!(parsed["stalls"].as_array().unwrap().len(), 1);
    assert_eq!(parsed["versions"].as_array().unwrap().len(), 2);
    assert_eq!(parsed["look_ahead"]["count"], 4);
    assert_eq!(parsed["look_ahead"]["nothing_titles"], json!(["movie-504"]));
    assert_eq!(parsed["slow_screens"].as_array().unwrap().len(), 1);
    assert_eq!(parsed["troubles"].as_array().unwrap().len(), 1);
    assert_eq!(parsed["devices"].as_array().unwrap().len(), 2);

    // `--short`: strictly ONE line with NO title and NO person or device name.
    let short = run_day_at(
        state_dir,
        &["2026-03-10", "--zone", "UTC", "--short"],
        day_now,
    );
    let short_lines: Vec<&str> = short.lines().collect();
    assert_eq!(short_lines.len(), 1, "expected 1 line, got: {short:?}");
    let one_line = short_lines[0];
    assert!(one_line.contains("4 started"), "{one_line}");
    assert!(one_line.contains("3 with a picture"), "{one_line}");
    assert!(one_line.contains("2 did not play"), "{one_line}");
    assert!(one_line.contains("1 error"), "{one_line}");
    for forbidden in [
        "Person One",
        "Person Two",
        "Invented Film A",
        "Invented Series B",
        "Invented Series C",
        "Invented Film D",
        "Living Room TV",
        "Small Phone",
        "movie-504",
    ] {
        assert!(
            !one_line.contains(forbidden),
            "--short must not contain '{forbidden}': {one_line}"
        );
    }
}

#[test]
fn day_report_restart_around_midnight_and_dst_summer_winter() {
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path();
    let (conn, _) = open_diary_db(&state_dir.join(DIARY_FILE), 5_000).unwrap();

    // 1. Restart spanning midnight in Europe/Amsterdam (winter +01:00):
    // Started 2026-01-13 10:00 CET -> stopped 2026-01-14 23:55 CET (22:55Z) -> started 2026-01-15 00:08 CET (23:08Z).
    conn.execute(
        "INSERT INTO lifecycle (at_ms, kind, version, detail) VALUES (?1, 'start', '1.0.0', '')",
        [utc_ms("2026-01-13T09:00:00Z")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO lifecycle (at_ms, kind, version, detail) VALUES (?1, 'stop', '1.0.0', 'signal')",
        [utc_ms("2026-01-14T22:55:00Z")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO lifecycle (at_ms, kind, version, detail) VALUES (?1, 'start', '1.1.0', '')",
        [utc_ms("2026-01-14T23:08:00Z")],
    )
    .unwrap();

    // 2. Winter play at 2026-01-15T22:30:00Z -> 2026-01-15 23:30 CET (+01:00) -> belongs to 2026-01-15!
    conn.execute(
        "INSERT INTO play (
            play_id, household, profile_id, profile_name, device_id, device_name,
            title_id, title_name, started_at, updated_at, first_picture_ms,
            files_tried, stall_count, stall_ms, position_ms, outcome, file_failures_json
         ) VALUES ('play-winter', 'home', 'home', 'Person W', 'dev-1', 'Screen W',
                   'movie-701', 'Winter Film', ?1, ?2, 1500, 1, 0, 0, 600000, 'finished', '[]')",
        rusqlite::params![
            utc_ms("2026-01-15T22:30:00Z"),
            utc_ms("2026-01-15T22:40:00Z")
        ],
    )
    .unwrap();

    // 3. Summer play at 2026-07-15T22:30:00Z -> 2026-07-16 00:30 CEST (+02:00) -> belongs to 2026-07-16!
    conn.execute(
        "INSERT INTO play (
            play_id, household, profile_id, profile_name, device_id, device_name,
            title_id, title_name, started_at, updated_at, first_picture_ms,
            files_tried, stall_count, stall_ms, position_ms, outcome, file_failures_json
         ) VALUES ('play-summer', 'home', 'home', 'Person S', 'dev-1', 'Screen S',
                   'movie-702', 'Summer Film', ?1, ?2, 1500, 1, 0, 0, 600000, 'finished', '[]')",
        rusqlite::params![
            utc_ms("2026-07-15T22:30:00Z"),
            utc_ms("2026-07-15T22:40:00Z")
        ],
    )
    .unwrap();
    drop(conn);

    // Check midnight split on 2026-01-14 vs 2026-01-15.
    let jan14: Value = serde_json::from_str(&run_day_at(
        state_dir,
        &["2026-01-14", "--zone", "Europe/Amsterdam", "--json"],
        utc_ms("2026-01-16T10:00:00Z"),
    ))
    .unwrap();
    assert_eq!(jan14["service"]["downtime_minutes"], 5);
    assert!(jan14["service"]["restarts"].as_array().unwrap().is_empty());

    let jan15: Value = serde_json::from_str(&run_day_at(
        state_dir,
        &["2026-01-15", "--zone", "Europe/Amsterdam", "--json"],
        utc_ms("2026-01-16T10:00:00Z"),
    ))
    .unwrap();
    assert_eq!(jan15["service"]["downtime_minutes"], 8);
    assert_eq!(jan15["service"]["restarts"][0]["time"], "00:08");
    assert_eq!(jan15["service"]["restarts"][0]["version"], "1.1.0");
    // Winter play at 22:30Z is 23:30 CET -> counted on Jan 15.
    assert_eq!(jan15["plays"]["started"], 1);

    // Default date (omitted) on 2026-01-16 09:00 CET -> yesterday = 2026-01-15.
    let default_yesterday: Value = serde_json::from_str(&run_day_at(
        state_dir,
        &["--zone", "Europe/Amsterdam", "--json"],
        utc_ms("2026-01-16T08:00:00Z"),
    ))
    .unwrap();
    assert_eq!(default_yesterday["date"], "2026-01-15");
    assert_eq!(default_yesterday["plays"]["started"], 1);

    // Summer time (+02:00): 2026-07-15T22:30Z is 2026-07-16 00:30 CEST -> NOT on Jul 15, YES on Jul 16.
    let jul15: Value = serde_json::from_str(&run_day_at(
        state_dir,
        &["2026-07-15", "--zone", "Europe/Amsterdam", "--json"],
        utc_ms("2026-07-17T10:00:00Z"),
    ))
    .unwrap();
    assert_eq!(jul15["plays"]["started"], 0);

    let jul16: Value = serde_json::from_str(&run_day_at(
        state_dir,
        &["2026-07-16", "--zone", "Europe/Amsterdam", "--json"],
        utc_ms("2026-07-17T10:00:00Z"),
    ))
    .unwrap();
    assert_eq!(jul16["plays"]["started"], 1);
}

#[test]
fn day_report_empty_day_and_strictly_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path();

    // Missing DB: exits Ok with "Nobody watched." and does NOT create diary.db.
    let out = admin_run(state_dir, &["day", "2026-05-01", "--zone", "UTC"]).unwrap();
    assert!(out.contains("2026-05-01 (UTC)"), "{out}");
    assert!(out.contains("Nobody watched."), "{out}");
    assert!(
        !state_dir.join(DIARY_FILE).exists(),
        "couch admin day must never create diary.db"
    );

    let short = admin_run(
        state_dir,
        &["day", "2026-05-01", "--zone", "UTC", "--short"],
    )
    .unwrap();
    assert_eq!(short.trim(), "Nobody watched.");
}

#[test]
fn duplicate_app_entries_stored_once_and_counters_not_double_counted() {
    let couch = Couch::start();
    let home = couch.connect_named("home", "Living Room TV");

    // Start a real play so stall counters attach to a play row.
    let started = home.send(
        "POST",
        "/api/play/movie-4?profile=home",
        Some(&json!({}).to_string()),
    );
    assert_eq!(started.status, 200);
    let play_id = started.json()["id"].as_str().unwrap().to_owned();
    couch.diary.flush();

    let batch = json!({
        "app": { "build": "dedup-b1", "view": "tv", "player": "avplay" },
        "entries": [
            { "at": 1_700_000_001_000_i64, "kind": "play", "play": play_id, "event": "stall", "ms": 4000 },
            { "at": 1_700_000_002_000_i64, "kind": "error", "screen": "player", "message": "buffer broke" },
            { "kind": "step", "what": "open", "screen": "home" }
        ]
    })
    .to_string();

    // Send the exact same batch twice (simulating app retry after a late HTTP answer).
    let first = home.send("POST", "/api/diary", Some(&batch));
    assert_eq!(first.status, 200, "{}", first.text());
    let second = home.send("POST", "/api/diary", Some(&batch));
    assert_eq!(second.status, 200, "{}", second.text());
    couch.diary.flush();

    let conn = Connection::open(couch.state_dir.join(DIARY_FILE)).unwrap();
    let stall_rows: i64 = conn
        .query_row(
            "SELECT count(*) FROM app_entry WHERE kind = 'play'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stall_rows, 1, "duplicate stall entry must be stored once");

    let error_rows: i64 = conn
        .query_row(
            "SELECT count(*) FROM app_entry WHERE kind = 'error'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(error_rows, 1, "duplicate error entry must be stored once");

    let no_at_rows: i64 = conn
        .query_row(
            "SELECT count(*) FROM app_entry WHERE kind = 'step'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        no_at_rows, 2,
        "entries without client_at must always be stored"
    );

    // Play stall counter must NOT count the duplicate stall!
    let (stall_count, stall_ms): (i64, i64) = conn
        .query_row(
            "SELECT stall_count, stall_ms FROM play WHERE play_id = ?1",
            [&play_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((stall_count, stall_ms), (1, 4000));

    // Trouble count must NOT count the duplicate error entry!
    let trouble_count: i64 = conn
        .query_row(
            "SELECT count FROM trouble WHERE message LIKE '%buffer broke%'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(trouble_count, 1);
}

#[test]
fn diary_db_upgrade_v2_to_v3_removes_duplicate_app_entries() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join(DIARY_FILE);

    // Build an explicit schema v2 database with duplicate app_entry rows (and NULL client_at rows).
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "PRAGMA user_version = 2;
             CREATE TABLE app_entry (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 household TEXT NOT NULL,
                 device_id TEXT NOT NULL,
                 received_at INTEGER NOT NULL,
                 client_at INTEGER,
                 skew_ms INTEGER,
                 kind TEXT NOT NULL,
                 body_json TEXT NOT NULL
             );
             CREATE INDEX app_entry_device ON app_entry (device_id, id);
             CREATE INDEX app_entry_received ON app_entry (received_at);
             CREATE INDEX app_entry_household ON app_entry (household);",
        )
        .unwrap();
        // Two identical rows with client_at -> must collapse to 1 (keeping id = 1).
        conn.execute(
            "INSERT INTO app_entry (household, device_id, received_at, client_at, skew_ms, kind, body_json)
             VALUES ('home', 'dev-a', 1000, 900, 0, 'play', '{\"event\":\"stall\",\"ms\":3000}')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO app_entry (household, device_id, received_at, client_at, skew_ms, kind, body_json)
             VALUES ('home', 'dev-a', 1500, 900, 0, 'play', '{\"event\":\"stall\",\"ms\":3000}')",
            [],
        )
        .unwrap();
        // Same client_at & body on a DIFFERENT device -> must keep both.
        conn.execute(
            "INSERT INTO app_entry (household, device_id, received_at, client_at, skew_ms, kind, body_json)
             VALUES ('home', 'dev-b', 1600, 900, 0, 'play', '{\"event\":\"stall\",\"ms\":3000}')",
            [],
        )
        .unwrap();
        // Two identical rows WITHOUT client_at (NULL) -> must keep BOTH.
        conn.execute(
            "INSERT INTO app_entry (household, device_id, received_at, client_at, skew_ms, kind, body_json)
             VALUES ('home', 'dev-a', 2000, NULL, NULL, 'step', '{\"what\":\"open\"}')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO app_entry (household, device_id, received_at, client_at, skew_ms, kind, body_json)
             VALUES ('home', 'dev-a', 2100, NULL, NULL, 'step', '{\"what\":\"open\"}')",
            [],
        )
        .unwrap();
    }

    // Open with `open_diary_db` -> runs v2 -> v3 migration cleanly.
    let (mut conn, _) = open_diary_db(&db_path, 5_000).unwrap();
    let version: u32 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 3);

    let dev_a_stalls: Vec<i64> = {
        let mut stmt = conn
            .prepare("SELECT id FROM app_entry WHERE device_id = 'dev-a' AND kind = 'play'")
            .unwrap();
        stmt.query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(
        dev_a_stalls,
        vec![1],
        "must keep earliest row and drop duplicate"
    );

    let total_rows: i64 = conn
        .query_row("SELECT count(*) FROM app_entry", [], |row| row.get(0))
        .unwrap();
    assert_eq!(
        total_rows, 4,
        "1 deduped dev-a + 1 dev-b + 2 NULL client_at"
    );

    // Unique index prevents inserting the same duplicate again, while NULL client_at still inserts freely.
    let txn = conn.transaction().unwrap();
    let entry_with_at = couch::diary::ingest::CleanEntry {
        client_at: Some(900),
        skew_ms: None,
        body: couch::diary::ingest::EntryBody::Step {
            what: Some("open".to_owned()),
            screen: Some("home".to_owned()),
            id: None,
        },
    };
    let first_step =
        couch::diary::store::insert_app_entry(&txn, "home", "dev-a", 3000, &entry_with_at).unwrap();
    assert!(first_step.is_some());
    let dup_step =
        couch::diary::store::insert_app_entry(&txn, "home", "dev-a", 3050, &entry_with_at).unwrap();
    assert!(dup_step.is_none());

    let entry_without_at = couch::diary::ingest::CleanEntry {
        client_at: None,
        skew_ms: None,
        body: couch::diary::ingest::EntryBody::Step {
            what: Some("open".to_owned()),
            screen: Some("home".to_owned()),
            id: None,
        },
    };
    let null_one =
        couch::diary::store::insert_app_entry(&txn, "home", "dev-a", 3100, &entry_without_at)
            .unwrap();
    let null_two =
        couch::diary::store::insert_app_entry(&txn, "home", "dev-a", 3200, &entry_without_at)
            .unwrap();
    assert!(null_one.is_some());
    assert!(null_two.is_some());
    txn.commit().unwrap();
}
