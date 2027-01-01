//! Integration tests for fast fuzzy search, words, sentences, `quick=1`, background names index,
//! 30-day renewal, collection exports, offline/401 fallback, and typing rate limits.
use std::{
    collections::BTreeMap,
    io::Write,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use crate::common::{Couch, DOWN, EXPIRED, FINE};
use couch::{
    names::{DAY_MS, PREFETCH_TOP_MAX, export_date_tag},
    server::build,
    store::StoredNameTitle,
    title::{Kind, TitleId},
};
use serde_json::{Value, json};

fn gzip_bytes(raw: &[u8]) -> Vec<u8> {
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    enc.write_all(raw).unwrap();
    enc.finish().unwrap()
}

fn title_ids(row: &Value) -> Vec<String> {
    row["titles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|val| val.as_str().unwrap().to_owned())
        .collect()
}

fn custom_movie_detail(id: u64, title: &str, year: &str, home_release: &str, votes: u32) -> Value {
    json!({
        "id": id,
        "title": title,
        "original_title": title,
        "original_language": "en",
        "release_date": format!("{year}-05-01"),
        "runtime": 115,
        "overview": format!("Overview of {title}."),
        "genres": [{"id": 28, "name": "Action"}],
        "popularity": 50.0,
        "vote_average": 7.8,
        "vote_count": votes,
        "poster_path": "/poster1234.jpg",
        "credits": {"cast": [], "crew": []},
        "videos": {"results": []},
        "images": {"backdrops": [], "posters": [], "logos": []},
        "external_ids": {"imdb_id": format!("tt{id:07}")},
        "translations": {"translations": []},
        "release_dates": {
            "results": [{
                "iso_3166_1": "US",
                "release_dates": [{"type": 4, "release_date": format!("{home_release}T00:00:00.000Z")}]
            }]
        },
        "watch/providers": {"results": {}}
    })
}

fn custom_tv_detail(id: u64, name: &str, first_air: &str, votes: u32) -> Value {
    json!({
        "id": id,
        "name": name,
        "original_name": name,
        "original_language": "en",
        "first_air_date": first_air,
        "status": "Returning Series",
        "overview": format!("Overview of {name}."),
        "genres": [{"id": 35, "name": "Comedy"}],
        "popularity": 45.0,
        "vote_average": 8.0,
        "vote_count": votes,
        "poster_path": "/poster5678.jpg",
        "seasons": [{"season_number": 1, "episode_count": 8, "air_date": first_air}],
        "season/1": {"episodes": [{"episode_number": 1, "name": "Pilot", "air_date": first_air}]},
        "credits": {"cast": [], "crew": []},
        "videos": {"results": []},
        "images": {"backdrops": [], "posters": [], "logos": []},
        "external_ids": {"imdb_id": format!("tt{id:07}")},
        "translations": {"translations": []},
        "watch/providers": {"results": {}},
        "keywords": {"results": []}
    })
}

fn discover_movie_hit(id: u64, title: &str, release: &str, votes: u32, pop: f64) -> Value {
    json!({
        "id": id,
        "title": title,
        "original_title": title,
        "original_language": "en",
        "release_date": release,
        "genre_ids": [28, 35],
        "vote_average": 7.9,
        "vote_count": votes,
        "popularity": pop,
        "poster_path": "/poster1234.jpg",
        "backdrop_path": "/backdrop1234.jpg",
        "adult": false
    })
}

fn discover_tv_hit(id: u64, name: &str, air: &str, votes: u32, pop: f64, genres: &[u32]) -> Value {
    json!({
        "id": id,
        "name": name,
        "original_name": name,
        "original_language": "en",
        "first_air_date": air,
        "genre_ids": genres,
        "vote_average": 8.1,
        "vote_count": votes,
        "popularity": pop,
        "poster_path": "/poster5678.jpg",
        "backdrop_path": "/backdrop5678.jpg",
        "adult": false
    })
}

fn seed_names_title(
    couch: &Couch,
    id: TitleId,
    kind: Kind,
    name: &str,
    year: Option<u16>,
    votes: u32,
) {
    let store = &couch.refresher.library.store;
    store
        .upsert_name_titles(
            1,
            &[StoredNameTitle {
                id,
                kind,
                year,
                votes,
                popularity: 40.0,
                genre_ids: vec![28],
                original_language: Some("en".to_owned()),
                names: BTreeMap::from([("en".to_owned(), name.to_owned())]),
            }],
        )
        .unwrap();
    store
        .save_fact(
            "names_state",
            &json!({
                "active_gen": 1,
                "active_at_ms": store.clock_ms(),
                "building": null,
                "daily": null,
                "daily_pop_at_ms": store.clock_ms(),
                "export_at_ms": store.clock_ms(),
                "export_tried_at_ms": store.clock_ms()
            })
            .to_string(),
        )
        .unwrap();
    couch.refresher.library.names.reload(store).unwrap();
}

#[test]
fn quick_never_waits_for_slow_tmdb_and_keeps_earlier_title_order() {
    let couch = Couch::start();
    let device = couch.connect("home");
    device.page("/api/profiles");

    // Pre-seed movie-801 in `names` AND load its full details into `couch.db`.
    couch.upstream.custom_tmdb_movie.lock().unwrap().insert(
        801,
        custom_movie_detail(801, "Dune Classic", "1984", "2000-01-01", 3_000),
    );
    couch.upstream.custom_tmdb_movie.lock().unwrap().insert(
        802,
        custom_movie_detail(802, "Dune Modern", "2021", "2021-10-22", 25_000),
    );
    couch
        .refresher
        .library
        .load_title(&TitleId::tmdb(Kind::Movie, 801))
        .unwrap();
    seed_names_title(
        &couch,
        TitleId::tmdb(Kind::Movie, 801),
        Kind::Movie,
        "Dune Classic",
        Some(1984),
        3_000,
    );

    // Block `/3/search/multi` behind a deterministic Notify gate (simulates a 2s+ TMDB answer
    // without relying on wall-clock timing).
    let gate = Arc::new(tokio::sync::Notify::new());
    let arrived = Arc::new(tokio::sync::Notify::new());
    *couch.upstream.tmdb_search_gate.lock().unwrap() = Some(Arc::clone(&gate));
    *couch.upstream.tmdb_search_arrived.lock().unwrap() = Some(Arc::clone(&arrived));
    *couch.upstream.custom_tmdb_search.lock().unwrap() = Some(vec![
        json!({
            "id": 802,
            "media_type": "movie",
            "title": "Dune Modern",
            "release_date": "2021-10-22",
            "vote_count": 25_000,
            "popularity": 90.0
        }),
        json!({
            "id": 801,
            "media_type": "movie",
            "title": "Dune Classic",
            "release_date": "1984-12-14",
            "vote_count": 3_000,
            "popularity": 30.0
        }),
    ]);

    // Poll 1: quick=1 returns IMMEDIATELY while `/3/search/multi` is STILL blocked!
    let first = device.page("/api/search?profile=home&q=dune&quick=1");
    assert_eq!(first["is_complete"], false);
    assert_eq!(title_ids(&first["rows"][0]), vec!["movie-801"]);
    assert!(first["titles"].get("movie-801").is_some());
    assert!(first["titles"].get("movie-802").is_none());

    // Release the gate so TMDB finishes answering with higher-voted movie-802!
    *couch.upstream.tmdb_search_gate.lock().unwrap() = None;
    gate.notify_waiters();

    // Poll until complete (deterministic loop bounded by iterations, not timing assumptions).
    let mut second = first;
    for _ in 0..200 {
        second = device.page("/api/search?profile=home&q=dune&quick=1");
        if second["is_complete"] == true {
            break;
        }
        std::thread::yield_now();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(second["is_complete"], true);
    // Crucial: movie-801 was in the earlier answer, so it KEEPS its first place and higher-voted
    // movie-802 comes BEHIND it within the `results` row!
    assert_eq!(
        title_ids(&second["rows"][0]),
        vec!["movie-801", "movie-802"]
    );
    assert!(second["titles"].get("movie-801").is_some());
    assert!(second["titles"].get("movie-802").is_some());

    // An old app (without quick=1) gets the optimal order (movie-802 first by higher votes) and is_complete: true.
    let legacy = device.page("/api/search?profile=home&q=dune");
    assert_eq!(legacy["is_complete"], true);
    assert_eq!(
        title_ids(&legacy["rows"][0]),
        vec!["movie-802", "movie-801"]
    );
}

#[test]
fn contract_words_errors_health_can_and_sentence_search() {
    let couch = Couch::start();
    let device = couch.connect("home");
    device.page("/api/profiles");

    // 1. /api/health `can` includes `"find"`.
    let health = device.page("/api/health");
    let can: Vec<&str> = health["can"]
        .as_array()
        .unwrap()
        .iter()
        .map(|val| val.as_str().unwrap())
        .collect();
    assert!(
        can.contains(&"find"),
        "missing 'find' in health can: {can:?}"
    );

    // 2. Parameter validation: word + q -> 400, malformed -> 400, unknown -> 404 unknown_word.
    assert_eq!(
        device
            .get("/api/search?profile=home&word=maker-marvel&q=dune")
            .status,
        400
    );
    assert_eq!(
        device
            .get("/api/search?profile=home&word=maker-marvel&genre=comedy")
            .status,
        400
    );
    assert_eq!(
        device.get("/api/search?profile=home&q=dune&quick=2").status,
        400
    );
    for bad in [
        "badprefix-1",
        "maker-UPPER",
        "person-0",
        "films-abc",
        "from-nld",
    ] {
        let rep = device.get(&format!("/api/search?profile=home&word={bad}"));
        assert_eq!(rep.status, 400, "expected 400 for {bad}");
        assert_eq!(rep.json()["error"], "bad_request");
    }
    for unknown in ["maker-nope", "genre-nope", "theme-nope", "from-zz"] {
        let rep = device.get(&format!("/api/search?profile=home&word={unknown}"));
        assert_eq!(rep.status, 404, "expected 404 for {unknown}");
        assert_eq!(rep.json()["error"], "unknown_word");
    }
    // Dynamic unknown person / film series -> 404 unknown_word.
    couch
        .upstream
        .missing_tmdb_collections
        .lock()
        .unwrap()
        .insert(999_999);
    let rep_col = device.get("/api/search?profile=home&word=films-999999");
    assert_eq!(rep_col.status, 404);
    assert_eq!(rep_col.json()["error"], "unknown_word");
    let rep_person = device.get("/api/search?profile=home&word=person-999999");
    assert_eq!(rep_person.status, 404);
    assert_eq!(rep_person.json()["error"], "unknown_word");

    // 3. Configure movies, series, collection, and person credits on fake TMDB.
    {
        let mut movies = couch.upstream.custom_tmdb_movie.lock().unwrap();
        movies.insert(
            810,
            custom_movie_detail(810, "Marvel Hero Out", "2020", "2020-08-01", 8_000),
        );
        // Cinema-only future movie (must be filtered out of word rows!).
        movies.insert(
            811,
            custom_movie_detail(811, "Marvel Hero Future", "2028", "2028-12-01", 5_000),
        );
        movies.insert(
            812,
            custom_movie_detail(812, "Bond First", "1962", "1990-01-01", 4_000),
        );
        movies.insert(
            813,
            custom_movie_detail(813, "Bond Second", "1963", "1990-01-01", 4_500),
        );
        movies.insert(
            814,
            custom_movie_detail(814, "Hanks Comedy Film", "1994", "1995-01-01", 20_000),
        );
        movies.insert(
            815,
            custom_movie_detail(815, "Hanks Self Doc", "2010", "2010-06-01", 15_000),
        );
    }
    {
        let mut tv = couch.upstream.custom_tmdb_tv.lock().unwrap();
        tv.insert(
            1810,
            custom_tv_detail(1810, "Marvel Show", "2021-01-15", 4_000),
        );
        tv.insert(
            1811,
            custom_tv_detail(1811, "Hanks Comedy Series", "2019-03-01", 3_000),
        );
        tv.insert(
            1812,
            custom_tv_detail(1812, "Late Night Talk", "2015-01-01", 10_000),
        );
    }
    couch
        .upstream
        .custom_tmdb_discover_movie_by_query
        .lock()
        .unwrap()
        .push((
            "with_companies=420".to_owned(),
            vec![
                discover_movie_hit(810, "Marvel Hero Out", "2020-05-01", 8_000, 60.0),
                discover_movie_hit(811, "Marvel Hero Future", "2028-05-01", 5_000, 70.0),
            ],
        ));
    couch
        .upstream
        .custom_tmdb_discover_movie_by_query
        .lock()
        .unwrap()
        .push((
            "with_people=31".to_owned(),
            vec![discover_movie_hit(
                814,
                "Hanks Comedy Film",
                "1994-06-23",
                20_000,
                80.0,
            )],
        ));
    couch
        .upstream
        .custom_tmdb_discover_tv_by_query
        .lock()
        .unwrap()
        .push((
            "with_companies=420".to_owned(),
            vec![discover_tv_hit(
                1810,
                "Marvel Show",
                "2021-01-15",
                4_000,
                55.0,
                &[10759],
            )],
        ));
    couch
        .upstream
        .custom_tmdb_collection_meta
        .lock()
        .unwrap()
        .insert(
            645,
            json!({
                "id": 645,
                "name": "James Bond Collection",
                "parts": [
                    discover_movie_hit(813, "Bond Second", "1963-10-10", 4_500, 40.0),
                    discover_movie_hit(812, "Bond First", "1962-10-05", 4_000, 35.0)
                ]
            }),
        );
    couch
        .upstream
        .custom_tmdb_person
        .lock()
        .unwrap()
        .insert(31, json!({ "id": 31, "name": "Tom Hanks", "adult": false }));
    couch
        .upstream
        .custom_tmdb_person_credits
        .lock()
        .unwrap()
        .insert(
            31,
            json!({
                "id": 31,
                "cast": [
                    {
                        "id": 814,
                        "media_type": "movie",
                        "title": "Hanks Comedy Film",
                        "release_date": "1994-06-23",
                        "genre_ids": [35, 18],
                        "vote_count": 20_000,
                        "vote_average": 8.5,
                        "popularity": 80.0,
                        "character": "Forrest Gump"
                    },
                    {
                        "id": 815,
                        "media_type": "movie",
                        "title": "Hanks Self Doc",
                        "release_date": "2010-06-01",
                        "genre_ids": [99],
                        "vote_count": 15_000,
                        "vote_average": 7.0,
                        "popularity": 30.0,
                        "character": "Himself"
                    },
                    {
                        "id": 1811,
                        "media_type": "tv",
                        "name": "Hanks Comedy Series",
                        "first_air_date": "2019-03-01",
                        "genre_ids": [35],
                        "vote_count": 3_000,
                        "vote_average": 8.0,
                        "popularity": 45.0,
                        "character": "Lead"
                    },
                    {
                        "id": 1812,
                        "media_type": "tv",
                        "name": "Late Night Talk",
                        "first_air_date": "2015-01-01",
                        "genre_ids": [10767],
                        "vote_count": 10_000,
                        "vote_average": 6.5,
                        "popularity": 50.0,
                        "character": "Guest"
                    }
                ],
                "crew": []
            }),
        );

    // 4. Dislike movie-810: disliked titles MUST stay findable in word rows!
    device.send(
        "PUT",
        "/api/dislike/movie-810?profile=home",
        Some(r#"{"on":true}"#),
    );

    // 5. GET /api/search?word=maker-marvel: returns watchable movie-810 (even though disliked!)
    //    + series-1810, and omits future cinema-only movie-811.
    let marvel_word = device.page("/api/search?profile=home&word=maker-marvel");
    assert_eq!(marvel_word["is_complete"], true);
    assert_eq!(marvel_word["rows"][0]["id"], "word-maker-marvel");
    assert_eq!(marvel_word["rows"][0]["name"]["key"], "search_word");
    assert_eq!(
        marvel_word["rows"][0]["name"]["words"][0]["id"],
        "maker-marvel"
    );
    assert_eq!(marvel_word["rows"][0]["name"]["words"][0]["name"], "Marvel");
    let marvel_ids = title_ids(&marvel_word["rows"][0]);
    assert!(
        marvel_ids.contains(&"movie-810".to_owned()),
        "{marvel_ids:?}"
    );
    assert!(
        marvel_ids.contains(&"series-1810".to_owned()),
        "{marvel_ids:?}"
    );
    assert!(
        !marvel_ids.contains(&"movie-811".to_owned()),
        "future cinema-only movie must be excluded from word row: {marvel_ids:?}"
    );
    assert_eq!(marvel_word["titles"]["movie-810"]["is_disliked"], true);

    // 6. GET /api/search?word=films-645: chronological release order (1962 before 1963) + name without "Collection"!
    let bond = device.page("/api/search?profile=home&word=films-645");
    assert_eq!(bond["rows"][0]["name"]["words"][0]["name"], "James Bond");
    assert_eq!(title_ids(&bond["rows"][0]), vec!["movie-812", "movie-813"]);

    // 7. GET /api/search?word=person-31: excludes "Himself" (movie-815) and talk show 10767 (series-1812)!
    let hanks = device.page("/api/search?profile=home&word=person-31");
    assert_eq!(hanks["rows"][0]["name"]["words"][0]["name"], "Tom Hanks");
    assert_eq!(
        title_ids(&hanks["rows"][0]),
        vec!["movie-814", "series-1811"]
    );

    // 8. Sentence search: "marvel series" returns only series-1810!
    *couch.upstream.custom_tmdb_search.lock().unwrap() = Some(Vec::new());
    let marvel_series = device.page("/api/search?profile=home&q=marvel%20series");
    assert_eq!(marvel_series["rows"][0]["id"], "word-maker-marvel");
    assert_eq!(title_ids(&marvel_series["rows"][0]), vec!["series-1810"]);

    // 9. Multi-word sentence: "komedie met tom hanks" (needs Tom Hanks in names index).
    couch
        .refresher
        .library
        .store
        .upsert_name_people(
            1,
            &[couch::store::StoredNamePerson {
                id: 31,
                name: "Tom Hanks".to_owned(),
                popularity: 85.0,
                known_for_votes: 20_000,
            }],
        )
        .unwrap();
    couch
        .refresher
        .library
        .store
        .save_fact(
            "names_state",
            &json!({
                "active_gen": 1,
                "active_at_ms": couch.refresher.library.store.clock_ms(),
                "building": null,
                "daily": null,
                "daily_pop_at_ms": couch.refresher.library.store.clock_ms(),
                "export_at_ms": couch.refresher.library.store.clock_ms(),
                "export_tried_at_ms": couch.refresher.library.store.clock_ms()
            })
            .to_string(),
        )
        .unwrap();
    couch
        .refresher
        .library
        .names
        .reload(&couch.refresher.library.store)
        .unwrap();

    let combo = device.page("/api/search?profile=home&q=komedie%20met%20tom%20hanks");
    assert_eq!(combo["rows"][0]["id"], "word-genre-comedy+person-31");
    assert_eq!(combo["rows"][0]["name"]["key"], "search_word");
    assert_eq!(combo["rows"][0]["name"]["words"][0]["id"], "genre-comedy");
    assert_eq!(combo["rows"][0]["name"]["words"][0]["genre"], "comedy");
    assert_eq!(combo["rows"][0]["name"]["words"][1]["id"], "person-31");
    assert_eq!(combo["rows"][0]["name"]["words"][1]["name"], "Tom Hanks");
    let combo_ids = title_ids(&combo["rows"][0]);
    assert!(combo_ids.contains(&"movie-814".to_owned()), "{combo_ids:?}");
    assert!(
        combo_ids.contains(&"series-1811".to_owned()),
        "{combo_ids:?}"
    );

    // 10. Nothing found -> empty `rows` array!
    let nothing = device.page("/api/search?profile=home&q=zzzznothingfound");
    assert_eq!(nothing["rows"].as_array().unwrap().len(), 0);
}

#[test]
fn rapid_typing_with_quick_is_never_refused_while_tmdb_stays_limited() {
    let couch = Couch::start();
    let device = couch.connect("home");
    device.page("/api/profiles");
    *couch.upstream.custom_tmdb_search.lock().unwrap() = Some(Vec::new());

    // 250 rapid quick=1 calls exceed the general 200/min device limit and the 30/min TMDB budget,
    // yet every single keystroke returns 200 OK!
    for idx in 0..250 {
        let rep = device.get(&format!("/api/search?profile=home&q=type{idx}&quick=1"));
        assert_eq!(rep.status, 200, "typing request {idx} was refused");
    }

    // TMDB /search/multi stayed capped around the 30/min household limit!
    let tmdb_search_calls = couch
        .upstream
        .tmdb_asked()
        .iter()
        .filter(|path| path.starts_with("/3/search/multi"))
        .count();
    assert!(
        tmdb_search_calls <= 35,
        "TMDB search calls exceeded budget: {tmdb_search_calls}"
    );
}

#[test]
fn names_background_fill_restart_30_day_renewal_daily_exports_and_prefetch() {
    let couch = Couch::start();
    let now = couch.refresher.library.store.clock_ms();

    // Build 25 movies (2 pages: 20 on page 1, 5 on page 2) + 5 series + 2 people + export file.
    let mut gen1_movies: Vec<Value> = (900..925_u64)
        .map(|id| discover_movie_hit(id, &format!("Alpha Film {id}"), "2020-01-01", 2_000, 30.0))
        .collect();
    gen1_movies.push(discover_movie_hit(
        925,
        "Soldaat van Oranje",
        "1977-09-22",
        5_000,
        40.0,
    ));
    *couch.upstream.custom_tmdb_discover_movie.lock().unwrap() = Some(gen1_movies);
    *couch.upstream.custom_tmdb_discover_tv.lock().unwrap() = Some(
        (1900..1905_u64)
            .map(|id| {
                discover_tv_hit(
                    id,
                    &format!("Alpha Series {id}"),
                    "2021-01-01",
                    1_500,
                    25.0,
                    &[18],
                )
            })
            .collect(),
    );
    *couch.upstream.custom_tmdb_people_popular.lock().unwrap() = Some(vec![
        json!({
            "id": 31,
            "name": "Tom Hanks",
            "adult": false,
            "popularity": 85.0,
            "known_for": [{"id": 13, "vote_count": 25_000, "adult": false}]
        }),
        json!({
            "id": 77,
            "name": "Adult Person",
            "adult": true,
            "popularity": 99.0,
            "known_for": [{"id": 14, "vote_count": 10_000, "adult": false}]
        }),
    ]);

    // Put the collection export 2 days older than yesterday (3 days ago) to test fallback!
    let three_days_ago = export_date_tag(now - 3 * DAY_MS).unwrap();
    let export_lines = "{\"id\": 645, \"name\": \"James Bond Collection\"}\n\
                        {\"id\": 1241, \"name\": \"Harry Potter Collection\"}\n";
    couch
        .upstream
        .collection_exports
        .lock()
        .unwrap()
        .insert(three_days_ago, gzip_bytes(export_lines.as_bytes()));

    // Step 2 requests only (still in the middle of building gen 1!).
    let stepped = couch
        .refresher
        .library
        .step_names(2, Duration::ZERO, || false)
        .unwrap();
    assert_eq!(stepped, 2);
    assert_eq!(
        couch
            .refresher
            .library
            .names
            .active_gen(&couch.refresher.library.store)
            .unwrap(),
        0,
        "incomplete build must not become active yet"
    );

    // Simulate a restart in the middle of building by rebuilding Service on the SAME state_dir!
    let restarted = build(&couch.config).unwrap();
    assert_eq!(
        restarted
            .refresher
            .library
            .names
            .active_gen(&restarted.refresher.library.store)
            .unwrap(),
        0
    );
    // Resume to completion!
    for _ in 0..40 {
        let did = restarted
            .refresher
            .library
            .step_names(4, Duration::ZERO, || false)
            .unwrap();
        if did == 0 {
            break;
        }
    }
    assert_eq!(
        restarted
            .refresher
            .library
            .names
            .active_gen(&restarted.refresher.library.store)
            .unwrap(),
        1
    );
    let snap1 = restarted.refresher.library.names.snapshot();
    assert!(snap1.titles.iter().any(|entry| entry.tmdb_id == 925));
    assert!(snap1.people.iter().any(|person| person.id == 31));
    assert!(
        !snap1.people.iter().any(|person| person.id == 77),
        "adult person must be excluded"
    );
    assert_eq!(snap1.collection_name(645), Some("James Bond"));
    assert_eq!(snap1.collection_name(1241), Some("Harry Potter"));

    // Broken export & oversized (> 20 MB) export must NOT wipe existing collections!
    let yesterday_tag = export_date_tag(now - DAY_MS).unwrap();
    couch
        .upstream
        .collection_exports
        .lock()
        .unwrap()
        .insert(yesterday_tag.clone(), b"not-gzip-at-all".to_vec());
    let ok_broken = couch::names::fetch_and_save_collections(
        &restarted.refresher.library.store,
        &restarted.refresher.library.tmdb,
        now,
    )
    .unwrap();
    assert!(!ok_broken);
    restarted
        .refresher
        .library
        .names
        .reload(&restarted.refresher.library.store)
        .unwrap();
    assert_eq!(
        restarted
            .refresher
            .library
            .names
            .snapshot()
            .collection_name(645),
        Some("James Bond")
    );

    // Oversized export: > 20 MB unpacked (compresses tiny in gzip because it's repetitive JSON!).
    let big_line = "{\"id\": 1, \"name\": \"Huge Export Collection\"}\n";
    let mut big_raw = Vec::with_capacity(21 * 1024 * 1024);
    while big_raw.len() < 21 * 1024 * 1024 {
        big_raw.extend_from_slice(big_line.as_bytes());
    }
    couch
        .upstream
        .collection_exports
        .lock()
        .unwrap()
        .insert(yesterday_tag, gzip_bytes(&big_raw));
    let ok_big = couch::names::fetch_and_save_collections(
        &restarted.refresher.library.store,
        &restarted.refresher.library.tmdb,
        now,
    )
    .unwrap();
    assert!(!ok_big);
    assert_eq!(
        restarted
            .refresher
            .library
            .names
            .snapshot()
            .collection_name(645),
        Some("James Bond")
    );

    // Daily 5-page popularity update after 1 day adds newly popular title 990!
    restarted
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_hours(25));
    couch
        .upstream
        .custom_tmdb_discover_movie_by_query
        .lock()
        .unwrap()
        .push((
            "sort_by=popularity.desc".to_owned(),
            vec![discover_movie_hit(
                990,
                "Brand New Hit",
                "2026-12-20",
                900,
                300.0,
            )],
        ));
    for _ in 0..10 {
        let did = restarted
            .refresher
            .library
            .step_names(4, Duration::ZERO, || false)
            .unwrap();
        if did == 0 {
            break;
        }
    }
    assert!(
        restarted
            .refresher
            .library
            .names
            .snapshot()
            .titles
            .iter()
            .any(|entry| entry.tmdb_id == 990),
        "daily popularity pass should add new title"
    );

    // 30-day renewal: swap discover dataset to Beta films, advance clock 30 days, step 1 page ->
    // old Alpha names MUST stay active until gen 2 completes!
    couch
        .upstream
        .custom_tmdb_discover_movie_by_query
        .lock()
        .unwrap()
        .clear();
    *couch.upstream.custom_tmdb_discover_movie.lock().unwrap() = Some(
        (950..975_u64)
            .map(|id| discover_movie_hit(id, &format!("Beta Film {id}"), "2024-01-01", 3_000, 40.0))
            .collect(),
    );
    restarted
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_hours(30 * 24 + 1));
    restarted
        .refresher
        .library
        .step_names(1, Duration::ZERO, || false)
        .unwrap();
    assert_eq!(
        restarted
            .refresher
            .library
            .names
            .active_gen(&restarted.refresher.library.store)
            .unwrap(),
        1
    );
    assert!(
        restarted
            .refresher
            .library
            .names
            .snapshot()
            .titles
            .iter()
            .any(|entry| entry.tmdb_id == 925),
        "old names must remain active while gen 2 is building"
    );

    // Finish gen 2 -> swaps cleanly to gen 2!
    for _ in 0..40 {
        let did = restarted
            .refresher
            .library
            .step_names(4, Duration::ZERO, || false)
            .unwrap();
        if did == 0 {
            break;
        }
    }
    assert_eq!(
        restarted
            .refresher
            .library
            .names
            .active_gen(&restarted.refresher.library.store)
            .unwrap(),
        2
    );
    let snap2 = restarted.refresher.library.names.snapshot();
    assert!(snap2.titles.iter().any(|entry| entry.tmdb_id == 950));
    assert!(!snap2.titles.iter().any(|entry| entry.tmdb_id == 925));

    // Top-600 prefetch fetches details for top known titles (capped at PREFETCH_TOP_MAX = 600).
    let prefetched = restarted
        .refresher
        .library
        .step_prefetch_names(3, Duration::ZERO, || false)
        .unwrap();
    assert_eq!(prefetched, 3);
    assert!(restarted.refresher.library.names.top_known_ids().len() <= PREFETCH_TOP_MAX);
}

#[test]
fn wrong_key_or_no_network_still_searches_from_local_names_and_cache() {
    let couch = Couch::start();
    let device = couch.connect("home");
    device.page("/api/profiles");

    // Pre-seed movie-830 in `names` AND full details in `couch.db`.
    couch.upstream.custom_tmdb_movie.lock().unwrap().insert(
        830,
        custom_movie_detail(830, "Soldaat van Oranje", "1977", "1990-01-01", 6_000),
    );
    couch
        .refresher
        .library
        .load_title(&TitleId::tmdb(Kind::Movie, 830))
        .unwrap();
    seed_names_title(
        &couch,
        TitleId::tmdb(Kind::Movie, 830),
        Kind::Movie,
        "Soldaat van Oranje",
        Some(1977),
        6_000,
    );

    // 1. Wrong TMDB key (401 Unauthorized): fuzzy search still works from local names + store!
    couch.upstream.tmdb_mode.store(EXPIRED, Ordering::SeqCst);
    let offline_401 = device.page("/api/search?profile=home&q=soldaat%20fan%20oranje");
    assert_eq!(title_ids(&offline_401["rows"][0]), vec!["movie-830"]);

    // On quick=1, after background fails once with 401, subsequent poll settles to is_complete: true!
    let mut settled = false;
    for _ in 0..100 {
        let rep = device.page("/api/search?profile=home&q=soldaat%20fan%20oranje&quick=1");
        assert_eq!(title_ids(&rep["rows"][0]), vec!["movie-830"]);
        if rep["is_complete"] == true {
            settled = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        settled,
        "quick=1 must settle to is_complete=true when TMDB returns 401"
    );

    // 2. Network completely down (502): still works!
    couch.upstream.tmdb_mode.store(DOWN, Ordering::SeqCst);
    let offline_down = device.page("/api/search?profile=home&q=soldaat%20fan&quick=1");
    assert_eq!(title_ids(&offline_down["rows"][0]), vec!["movie-830"]);

    couch.upstream.tmdb_mode.store(FINE, Ordering::SeqCst);
}

#[test]
fn a_film_couch_knows_is_found_with_a_mistake_before_the_names_are_in() {
    let couch = Couch::start();
    let device = couch.connect("home");
    device.page("/api/profiles");
    couch.upstream.custom_tmdb_movie.lock().unwrap().insert(
        830,
        custom_movie_detail(830, "Soldaat van Oranje", "1977", "1990-01-01", 6_000),
    );
    couch
        .refresher
        .library
        .load_title(&TitleId::tmdb(Kind::Movie, 830))
        .unwrap();
    assert!(couch.refresher.library.names.snapshot().titles.is_empty());

    // TMDB answers, but does not forgive the mistake: what Couch knows itself stays in the answer.
    let typed = device.page("/api/search?profile=home&q=soldaat%20fan%20oranje");
    assert_eq!(typed["is_complete"], true);
    let found: Vec<String> = typed["rows"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(title_ids)
        .collect();
    assert!(found.contains(&"movie-830".to_owned()), "{found:?}");
}
