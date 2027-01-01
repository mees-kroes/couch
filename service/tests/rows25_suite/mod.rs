//! Integration tests for shelves, asking row (`which_liked` + `seen_elsewhere`),
//! Netflix weekly country chart + badges, TV 10765 keyword split + backfill,
//! `/api/health` capabilities, and zero-outward-request stored `/api/home`.

use std::{collections::HashSet, fmt::Write as _, sync::atomic::Ordering};

use couch::title::{Kind, TitleId};
use serde_json::{Value, json};

use crate::common::Couch;

fn row_by_id<'page>(page: &'page Value, id: &str) -> Option<&'page Value> {
    page["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
}

fn words(list: &Value) -> Vec<String> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|word| word.as_str().unwrap().to_owned())
        .collect()
}

fn make_chart_tsv(week: &str, film_names: &[&str], show_names: &[&str], pad_tail: bool) -> Vec<u8> {
    let mut out = String::from(
        "country_name\tcountry_iso2\tweek\tcategory\tweekly_rank\tshow_title\tseason_title\tcumulative_weeks_in_top_10\n",
    );
    // Earlier country before NL.
    for rank in 1..=10_u32 {
        writeln!(
            out,
            "Belgium\tBE\t{week}\tFilms\t{rank}\tOther Country Film #{rank}\tN/A\t1"
        )
        .unwrap();
    }
    for rank in 1..=10_u32 {
        writeln!(
            out,
            "Belgium\tBE\t{week}\tTV\t{rank}\tOther Country Show #{rank}\tSeason 1\t1"
        )
        .unwrap();
    }
    // Newest week for NL.
    for (idx, name) in film_names.iter().enumerate() {
        writeln!(
            out,
            "Netherlands\tNL\t{week}\tFilms\t{}\t{name}\tN/A\t1",
            idx + 1
        )
        .unwrap();
    }
    for (idx, name) in show_names.iter().enumerate() {
        writeln!(
            out,
            "Netherlands\tNL\t{week}\tTV\t{}\t{name}\t{name}: Season 1\t2",
            idx + 1
        )
        .unwrap();
    }
    // Older week for NL (must be ignored).
    out.push_str("Netherlands\tNL\t2025-01-01\tFilms\t1\tOld Week Film\tN/A\t5\n");
    if pad_tail {
        for _ in 0..20_000 {
            out.push_str(
                "United States\tUS\t2026-06-14\tFilms\t1\tTrailing Padding Title\tN/A\t2\n",
            );
        }
    }
    out.into_bytes()
}

fn tv_details_with_keywords(
    id: u64,
    name: &str,
    first_air_date: &str,
    genre_ids: &[u32],
    keywords: &[&str],
) -> Value {
    let genres: Vec<Value> = genre_ids
        .iter()
        .map(|gid| json!({ "id": gid, "name": format!("G{gid}") }))
        .collect();
    let kw_list: Vec<Value> = keywords
        .iter()
        .enumerate()
        .map(|(idx, word)| json!({ "id": idx + 1, "name": word }))
        .collect();
    json!({
        "id": id,
        "name": name,
        "original_name": name,
        "original_language": "en",
        "overview": format!("Overview of {name}."),
        "first_air_date": first_air_date,
        "last_air_date": "2026-05-01",
        "status": "Returning Series",
        "popularity": 80.0,
        "vote_average": 7.8,
        "vote_count": 3000,
        "poster_path": format!("/poster{id:06}.jpg"),
        "genres": genres,
        "created_by": [{ "name": format!("Creator {id}") }],
        "seasons": [{ "season_number": 1, "episode_count": 6, "air_date": first_air_date }],
        "season/1": {
            "episodes": (1..=6).map(|episode| json!({
                "episode_number": episode,
                "name": format!("Episode {episode}"),
                "overview": "An episode.",
                "runtime": 45,
                "air_date": first_air_date,
                "still_path": format!("/still{id:06}{episode:02}.jpg")
            })).collect::<Vec<_>>()
        },
        "credits": { "cast": [{ "name": "Actor One" }], "crew": [] },
        "videos": { "results": [] },
        "images": {
            "backdrops": [{ "file_path": format!("/clean{id:06}.jpg"), "iso_639_1": null, "width": 1920, "height": 1080, "vote_count": 10, "vote_average": 8.0 }],
            "logos": [],
            "posters": [{ "file_path": format!("/poster{id:06}.jpg"), "iso_639_1": "en", "width": 1000, "height": 1500, "vote_count": 10, "vote_average": 8.0 }]
        },
        "external_ids": { "imdb_id": format!("tt{id}") },
        "translations": { "translations": [] },
        "watch/providers": { "results": { "NL": { "flatrate": [{ "provider_id": 8 }] } } },
        "keywords": { "results": kw_list }
    })
}

fn diverse_movie_details(id: u64, release_date: &str, genre_id: u32) -> Value {
    json!({
        "id": id,
        "title": format!("Diverse Film {id}"),
        "original_title": format!("Diverse Film {id}"),
        "original_language": "en",
        "overview": format!("Overview of film {id}."),
        "release_date": release_date,
        "runtime": 105,
        "genres": [{ "id": genre_id, "name": format!("G{genre_id}") }],
        "poster_path": format!("/poster{id:06}.jpg"),
        "popularity": 85.0,
        "vote_average": 7.9,
        "vote_count": 5000,
        "status": "Released",
        "credits": {
            "cast": [{ "name": "Lead One" }],
            "crew": [{ "job": "Director", "name": format!("Director {id}") }]
        },
        "videos": { "results": [] },
        "images": {
            "backdrops": [{ "file_path": format!("/clean{id:06}.jpg"), "iso_639_1": null, "width": 1920, "height": 1080, "vote_count": 10, "vote_average": 8.0 }],
            "logos": [],
            "posters": [{ "file_path": format!("/poster{id:06}.jpg"), "iso_639_1": "en", "width": 1000, "height": 1500, "vote_count": 10, "vote_average": 8.0 }]
        },
        "external_ids": { "imdb_id": format!("tt{id}") },
        "release_dates": { "results": [{ "iso_3166_1": "US", "release_dates": [
            { "type": 4, "release_date": format!("{release_date}T00:00:00.000Z") }
        ] }] },
        "watch/providers": { "results": { "NL": { "flatrate": [{ "provider_id": 8 }] } } },
        "translations": { "translations": [] }
    })
}

#[test]
fn elsewhere_tick_counts_skips_aiostreams_and_history_keeps_card_and_unticks_both_ways() {
    let movie_genres: [u32; 10] = [28, 12, 16, 35, 80, 99, 18, 10751, 14, 36];
    let series_genres: [u32; 10] = [35, 80, 99, 18, 10751, 9648, 10759, 10765, 16, 37];
    let couch = Couch::start_custom(|_, upstream, _| {
        let mut movie_hits = Vec::new();
        let mut custom_movies = upstream.custom_tmdb_movie.lock().unwrap();
        for idx in 0..20_u64 {
            let id = 201 + idx;
            let year = 1935 + (idx % 10) * 10;
            let release_date = format!("{year}-05-10");
            let genre_id = movie_genres[usize::try_from(idx % 10).unwrap()];
            movie_hits.push(json!({
                "id": id,
                "media_type": "movie",
                "title": format!("Diverse Film {id}"),
                "release_date": release_date,
                "genre_ids": [genre_id],
                "vote_average": 7.9,
                "vote_count": 5000,
                "popularity": 85.0 - idx as f64,
                "adult": false,
                "poster_path": format!("/poster{id:06}.jpg"),
                "backdrop_path": format!("/clean{id:06}.jpg")
            }));
            custom_movies.insert(id, diverse_movie_details(id, &release_date, genre_id));
        }
        drop(custom_movies);
        *upstream.custom_tmdb_discover_movie.lock().unwrap() = Some(movie_hits);

        let mut tv_hits = Vec::new();
        let mut custom_tv = upstream.custom_tmdb_tv.lock().unwrap();
        for idx in 0..20_u64 {
            let id = 2001 + idx;
            let year = 1936 + (idx % 10) * 10;
            let air_date = format!("{year}-03-15");
            let genre_id = series_genres[usize::try_from(idx % 10).unwrap()];
            tv_hits.push(json!({
                "id": id,
                "media_type": "tv",
                "name": format!("Diverse Show {id}"),
                "first_air_date": air_date,
                "genre_ids": [genre_id],
                "vote_average": 7.8,
                "vote_count": 3000,
                "popularity": 80.0 - idx as f64,
                "adult": false,
                "poster_path": format!("/poster{id:06}.jpg"),
                "backdrop_path": format!("/clean{id:06}.jpg")
            }));
            custom_tv.insert(
                id,
                tv_details_with_keywords(
                    id,
                    &format!("Diverse Show {id}"),
                    &air_date,
                    &[genre_id],
                    &[],
                ),
            );
        }
        drop(custom_tv);
        *upstream.custom_tmdb_discover_tv.lock().unwrap() = Some(tv_hits);
    });

    let device = couch.connect("home");
    device.page("/api/home?profile=home-kids");
    couch.wait_for_all_rows("home-kids");

    let before_home = device.page("/api/home?profile=home-kids");
    let asking = row_by_id(&before_home, "which_liked").expect("which_liked on cold start");
    let asking_before = words(&asking["titles"]);
    assert_eq!(asking_before.len(), 15, "{asking_before:?}");

    // Pick a series from `which_liked` so we can verify Play/next/episodes are untouched too.
    let ticked = asking_before
        .iter()
        .find(|id| id.starts_with("series-"))
        .cloned()
        .expect("which_liked alternates movies and series");

    // Clear AIOStreams logs right before ticking.
    couch.upstream.aio_asked.lock().unwrap().clear();
    couch.upstream.watched_calls.lock().unwrap().clear();

    let tick_reply = device.send(
        "PUT",
        &format!("/api/watched/{ticked}?profile=home-kids"),
        Some(&json!({ "watched": true, "elsewhere": true }).to_string()),
    );
    assert_eq!(tick_reply.status, 200, "{}", tick_reply.text());
    let tick_json = tick_reply.json();
    assert_eq!(tick_json["id"], ticked);
    assert_eq!(tick_json["is_watched"], true);
    assert_eq!(
        tick_json["before"],
        json!({ "watched": false, "elsewhere": true })
    );

    // Zero requests sent to AIOStreams!
    assert!(
        couch.upstream.watched_calls.lock().unwrap().is_empty(),
        "elsewhere tick must never call AIOStreams"
    );
    assert!(
        couch.upstream.aio_asked.lock().unwrap().is_empty(),
        "elsewhere tick must not touch AIOStreams: {:?}",
        couch.upstream.aio_asked.lock().unwrap()
    );

    // After ticking: `which_liked` keeps the exact same cards (including the ticked card),
    // while the ticked title counts as a seed in `/api/why` and is NOT in `/api/history` or CW!
    let after_home = device.page("/api/home?profile=home-kids");
    let asking_after = words(&row_by_id(&after_home, "which_liked").unwrap()["titles"]);
    assert_eq!(
        asking_after, asking_before,
        "which_liked must not change until next day or full rebuild"
    );
    // Every card of the row says whether it is ticked, so the tick is still there when Couch is opened again.
    for id in &asking_after {
        assert_eq!(after_home["titles"][id]["is_watched"], *id == ticked);
    }
    let marked = after_home["titles"].as_object().unwrap().values();
    assert_eq!(
        marked
            .filter(|card| card.get("is_watched").is_some())
            .count(),
        asking_after.len(),
        "only the cards of the row that asks"
    );
    assert!(row_by_id(&after_home, "continue").is_none());

    let why = device.page("/api/why?profile=home-kids");
    assert!(
        why["seeds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|seed| seed["id"] == ticked),
        "ticked title {ticked} must count as a seed in /api/why: {}",
        why["seeds"]
    );

    let hist = device.page("/api/history?profile=home-kids");
    assert!(
        hist["items"].as_array().unwrap().is_empty(),
        "elsewhere tick must NOT appear in /api/history: {hist}"
    );

    // Title page shows `is_watched: true`, while Play still starts at S1E1 (0.0) and next is untouched.
    let title_page = device.page(&format!("/api/title/{ticked}?profile=home-kids"));
    assert_eq!(title_page["is_watched"], true);
    assert_eq!(
        title_page["play"],
        json!({ "season": 1, "episode": 1, "at": 0.0 })
    );
    let next = device.page(&format!(
        "/api/next/{ticked}?profile=home-kids&season=1&episode=1"
    ));
    assert_eq!(next["next"]["season"], 1);
    assert_eq!(next["next"]["episode"], 2);

    // Way 1 to take it back: `{"watched": false, "elsewhere": true}` (zero AIOStreams calls).
    couch.upstream.watched_calls.lock().unwrap().clear();
    let untick1 = device.send(
        "PUT",
        &format!("/api/watched/{ticked}?profile=home-kids"),
        Some(&json!({ "watched": false, "elsewhere": true }).to_string()),
    );
    assert_eq!(untick1.status, 200, "{}", untick1.text());
    assert_eq!(untick1.json()["is_watched"], false);
    assert!(couch.upstream.watched_calls.lock().unwrap().is_empty());
    let title_after1 = device.page(&format!("/api/title/{ticked}?profile=home-kids"));
    assert_eq!(title_after1["is_watched"], false);

    // Tick again, then take it back Way 2: plain `{"watched": false}` (without `elsewhere`).
    let retick = device.send(
        "PUT",
        &format!("/api/watched/{ticked}?profile=home-kids"),
        Some(&json!({ "watched": true, "elsewhere": true }).to_string()),
    );
    assert_eq!(retick.status, 200);
    couch.upstream.watched_calls.lock().unwrap().clear();
    let untick2 = device.send(
        "PUT",
        &format!("/api/watched/{ticked}?profile=home-kids"),
        Some(&json!({ "watched": false }).to_string()),
    );
    assert_eq!(untick2.status, 200, "{}", untick2.text());
    assert_eq!(untick2.json()["is_watched"], false);
    assert!(couch.upstream.watched_calls.lock().unwrap().is_empty());
    let title_after2 = device.page(&format!("/api/title/{ticked}?profile=home-kids"));
    assert_eq!(title_after2["is_watched"], false);
}

#[test]
fn chart_end_to_end_badges_top10_failure_keeps_previous_and_off() {
    let film_names = [
        "Café L'Étoile!",
        "Harbor Signal",
        "Copper Horizon",
        "Glass Bridge",
        "Autumn Compass",
        "Night Ferry",
        "Velvet Echo",
        "Northbound Train",
        "Unmatched Mystery Film", // No exact TMDB match -> left out
        "Stone Courtyard",
    ];
    let show_names = [
        "Silver Lantern",
        "Pinecrest Station",
        "Tidewater Watch",
        "Maple Street",
        "Clockwork Alley",
        "Blue Mesa",
        "Amber Coast",
        "Quiet Valley",
        "Canal House",
        "Lighthouse Point",
    ];

    let couch = Couch::start_custom(|config, upstream, _| {
        config.chart_url = Some(config.ratings_url.replace("/ratings", "/chart"));
        *upstream.chart_tsv.lock().unwrap() =
            Some(make_chart_tsv("2026-06-14", &film_names, &show_names, true));

        // Exact TMDB search matches for films (ids 1..=10, where movie-1 is watched by `home`!).
        let mut search_movies = upstream.custom_tmdb_search_movie.lock().unwrap();
        // Film #1: accented/punctuated match + old popular vs recent less-popular -> recent wins (id 1).
        search_movies.insert(
            film_names[0].to_lowercase(),
            vec![
                json!({ "id": 901, "title": "Cafe Letoile", "release_date": "2008-01-01", "popularity": 900.0 }),
                json!({ "id": 1, "title": "Cafe Letoile", "release_date": "2025-05-01", "popularity": 120.0 }),
            ],
        );
        for (idx, name) in film_names.iter().enumerate().skip(1) {
            if idx == 8 {
                // Only non-exact match -> must be left out!
                search_movies.insert(
                    name.to_lowercase(),
                    vec![json!({ "id": 999, "title": "Unmatched Mystery Film Part 2", "release_date": "2025-01-01", "popularity": 500.0 })],
                );
                continue;
            }
            let tmdb_id = (idx + 1) as u64; // movie-2..movie-10
            search_movies.insert(
                name.to_lowercase(),
                vec![json!({ "id": tmdb_id, "title": name, "release_date": "2025-04-01", "popularity": 100.0 })],
            );
        }

        // Exact TMDB search matches for series (ids 1001..=1010).
        let mut search_tv = upstream.custom_tmdb_search_tv.lock().unwrap();
        for (idx, name) in show_names.iter().enumerate() {
            let tmdb_id = 1001 + idx as u64;
            search_tv.insert(
                name.to_lowercase(),
                vec![json!({ "id": tmdb_id, "name": name, "first_air_date": "2025-03-01", "popularity": 90.0 })],
            );
        }

        // Trending week includes movie-150 (NOT in Netflix chart) so it gets `"chart": {"list": "week"}`.
        // Also configure search/multi to return movie-1, movie-150, and movie-50 (in neither).
        *upstream.custom_tmdb_search.lock().unwrap() = Some(vec![
            json!({ "id": 1, "media_type": "movie" }),
            json!({ "id": 150, "media_type": "movie" }),
            json!({ "id": 50, "media_type": "movie" }),
        ]);
    });

    // Refresh chart synchronously (never uses HEAD).
    assert!(couch.refresher.library.refresh_chart().unwrap());
    assert_eq!(couch.upstream.chart_head_hits.load(Ordering::SeqCst), 0);
    assert_eq!(couch.upstream.chart_hits.load(Ordering::SeqCst), 1);

    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    // Dislike movie-2 (rank 2 in chart) -> must leave top10.
    let dis = device.send(
        "PUT",
        "/api/dislike/movie-2?profile=home",
        Some(&json!({ "on": true }).to_string()),
    );
    assert_eq!(dis.status, 200);

    let home = device.page("/api/home?profile=home");
    let top10 = row_by_id(&home, "top10").expect("top10 row present");
    assert_eq!(
        top10["name"],
        json!({ "key": "top_in_country", "values": { "list": "netflix", "country": "NL" } })
    );
    let top10_ids = words(&top10["titles"]);
    // Film 1 (movie-1, watched!) stays in top10, followed by Series 1 (series-1001).
    assert_eq!(top10_ids[0], "movie-1");
    assert_eq!(top10_ids[1], "series-1001");
    // Disliked movie-2 is excluded.
    assert!(!top10_ids.contains(&"movie-2".to_owned()));
    // Unmatched movie-999 was left out.
    assert!(!top10_ids.contains(&"movie-999".to_owned()));

    // Chart badge on home: movie-1 gets netflix rank 1; series-1001 gets netflix rank 1.
    assert_eq!(
        home["titles"]["movie-1"]["chart"],
        json!({ "list": "netflix", "country": "NL", "rank": 1 })
    );
    assert_eq!(
        home["titles"]["series-1001"]["chart"],
        json!({ "list": "netflix", "country": "NL", "rank": 1 })
    );

    // `/api/row/top10` serves the chart row too.
    let row_page = device.page("/api/row/top10?profile=home");
    assert_eq!(row_page["titles"][0]["id"], "movie-1");
    assert_eq!(
        row_page["titles"][0]["chart"],
        json!({ "list": "netflix", "country": "NL", "rank": 1 })
    );

    // Search page carries `"chart"` on both Netflix-ranked and TMDB-week titles, omitted on others.
    let search = device.page("/api/search?profile=home&q=signal");
    assert_eq!(
        search["titles"]["movie-1"]["chart"],
        json!({ "list": "netflix", "country": "NL", "rank": 1 })
    );
    assert_eq!(
        search["titles"]["movie-150"]["chart"],
        json!({ "list": "week" })
    );
    assert!(
        search["titles"]["movie-50"].get("chart").is_none(),
        "non-chart title must omit chart field: {}",
        search["titles"]["movie-50"]
    );

    // Title page carries `"chart"` as well.
    let title_nf = device.page("/api/title/movie-1?profile=home");
    assert_eq!(
        title_nf["title"]["chart"],
        json!({ "list": "netflix", "country": "NL", "rank": 1 })
    );
    let title_wk = device.page("/api/title/movie-150?profile=home");
    assert_eq!(title_wk["title"]["chart"], json!({ "list": "week" }));
    let title_none = device.page("/api/title/movie-50?profile=home");
    assert!(title_none["title"].get("chart").is_none());

    // Simulate 10 days later (week > 8 days old, tried_at > 1 day ago) with a half/broken TSV:
    // previous week must be KEPT!
    {
        let conn = rusqlite::Connection::open(couch.state_dir.join("couch.db")).unwrap();
        conn.execute(
            "UPDATE chart SET week = '2026-01-01', tried_at = 1000 WHERE country = 'NL'",
            [],
        )
        .unwrap();
    }
    *couch.upstream.chart_tsv.lock().unwrap() =
        Some(b"country_name\tcountry_iso2\tweek\tcategory\tweekly_rank\tshow_title\tseason_title\tcumulative_weeks_in_top_10\nNetherlands\tNL\t2026-06-21\tFilms\t1\tHalf File".to_vec());
    assert!(!couch.refresher.library.refresh_chart().unwrap());
    assert_eq!(couch.upstream.chart_hits.load(Ordering::SeqCst), 2);
    // Stored chart is still intact!
    let held = couch
        .refresher
        .library
        .chart
        .stored(&couch.refresher.library.store)
        .unwrap()
        .expect("previous week kept after broken file");
    assert_eq!(held.films[0].id, TitleId::tmdb(Kind::Movie, 1));

    // Chart OFF (`chart_url = None`): zero HTTP requests to `/chart`.
    let off = Couch::start();
    assert!(!off.refresher.library.refresh_chart().unwrap());
    assert_eq!(off.upstream.chart_hits.load(Ordering::SeqCst), 0);
}

#[test]
fn tv_10765_keywords_split_on_fetch_and_legacy_series_backfill() {
    let couch = Couch::start_custom(|_, upstream, _| {
        let mut tv = upstream.custom_tmdb_tv.lock().unwrap();
        // Series about knights (10765 + fantasy keywords) -> fantasy only!
        tv.insert(
            5501,
            tv_details_with_keywords(
                5501,
                "Iron Citadel",
                "2024-03-01",
                &[10765, 18],
                &["knight", "kingdom"],
            ),
        );
        // Series about spaceships (10765 + sci-fi keywords) -> sci-fi only!
        tv.insert(
            5502,
            tv_details_with_keywords(
                5502,
                "Orbit Relay",
                "2024-03-01",
                &[10765],
                &["space opera", "robot"],
            ),
        );
        // Legacy series that will be backfilled: knights -> drops sci-fi!
        tv.insert(
            5503,
            tv_details_with_keywords(
                5503,
                "Crown of Ash",
                "2024-03-01",
                &[10765],
                &["dragon", "sword and sorcery"],
            ),
        );
    });

    let device = couch.connect("home");
    device.page("/api/home?profile=home");

    let knight = device.page("/api/title/series-5501?profile=home");
    assert_eq!(knight["title"]["genres"], json!(["fantasy", "drama"]));

    let space = device.page("/api/title/series-5502?profile=home");
    assert_eq!(space["title"]["genres"], json!(["sci-fi"]));

    // Store a legacy 10765 series without `has_genre_keywords` directly in `couch.db`.
    let legacy_id = TitleId::tmdb(Kind::Series, 5503);
    let legacy_title = couch::title::Title {
        id: legacy_id.clone(),
        kind: Kind::Series,
        name: "Crown of Ash".to_owned(),
        original_name: Some("Crown of Ash".to_owned()),
        has_original_name: true,
        imdb_id: None,
        year: Some("2024".to_owned()),
        last_year: None,
        released: Some("2024-03-01".to_owned()),
        home_release: Some("2024-03-01".to_owned()),
        collection: None,
        has_release_info: true,
        has_genre_keywords: false,
        minutes: Some(45),
        genres: vec!["sci-fi".to_owned(), "fantasy".to_owned()],
        synopsis: "Old copy.".to_owned(),
        cast: Vec::new(),
        directors: Vec::new(),
        popularity: 50.0,
        vote_average: 7.5,
        vote_count: 500,
        status: Some("Returning Series".to_owned()),
        has_providers_info: true,
        provider_countries: vec!["NL".to_owned()],
        trailer: None,
        language: Some("en".to_owned()),
        seasons: Vec::new(),
        art: couch::title::Art::default(),
    };
    couch
        .refresher
        .library
        .store
        .save_title(&couch::tmdb::Fetched {
            title: legacy_title,
            texts: std::collections::BTreeMap::new(),
        })
        .unwrap();

    // Background backfill refreshes the legacy 10765 series once and drops sci-fi.
    let updated = couch.refresher.library.backfill_titles(10).unwrap();
    assert!(updated.contains(&legacy_id), "{updated:?}");
    let after = couch
        .refresher
        .library
        .store
        .title(&legacy_id, "en")
        .unwrap()
        .unwrap();
    assert!(after.has_genre_keywords);
    assert_eq!(after.genres, vec!["fantasy"]);

    // Second backfill makes zero TMDB requests for 5503.
    couch.upstream.tmdb_asked.lock().unwrap().clear();
    let again = couch.refresher.library.backfill_titles(10).unwrap();
    assert!(!again.contains(&legacy_id));
}

#[test]
fn health_capabilities_new_rows_api_and_zero_outward_requests_on_stored_home() {
    let couch = Couch::start();
    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");

    // 1. `/api/health` includes `"chart"` and `"elsewhere"`.
    let health = device.page("/api/health");
    let can = words(&health["can"]);
    assert!(can.contains(&"chart".to_owned()), "{can:?}");
    assert!(can.contains(&"elsewhere".to_owned()), "{can:?}");

    // 2. `/api/home` with everything stored makes ZERO outward requests!
    couch.upstream.tmdb_asked.lock().unwrap().clear();
    couch.upstream.aio_asked.lock().unwrap().clear();
    couch.upstream.chart_hits.store(0, Ordering::SeqCst);

    let home = device.page("/api/home?profile=home");
    assert!(
        couch.upstream.tmdb_asked.lock().unwrap().is_empty(),
        "stored /api/home must make zero TMDB calls: {:?}",
        couch.upstream.tmdb_asked.lock().unwrap()
    );
    assert!(
        couch.upstream.aio_asked.lock().unwrap().is_empty(),
        "stored /api/home must make zero AIOStreams calls: {:?}",
        couch.upstream.aio_asked.lock().unwrap()
    );
    assert_eq!(couch.upstream.chart_hits.load(Ordering::SeqCst), 0);

    // 3. No title twice across home rows (outside continue/top10).
    let mut seen_on_page = HashSet::new();
    let rows = home["rows"].as_array().unwrap();
    assert!(
        rows.len() > 4,
        "home should now have shelves/asking rows too: {rows:?}"
    );
    for row in rows {
        let id = row["id"].as_str().unwrap();
        if id == "continue" || id == "top10" {
            continue;
        }
        for title_id in words(&row["titles"]) {
            assert!(
                seen_on_page.insert(title_id.clone()),
                "duplicate {title_id} in row {id}"
            );
        }
    }

    // 4. `/api/row/{key}` accepts all new row keys.
    for key in [
        "new",
        "from_country",
        "short_films",
        "short_series",
        "true_story",
        "classics",
        "which_liked",
        "top10",
        "genre-comedy",
    ] {
        let reply = device.get(&format!("/api/row/{key}?profile=home"));
        assert_eq!(reply.status, 200, "/api/row/{key}: {}", reply.text());
    }

    // 5. `/api/shown` accepts `which_liked` and new shelf row ids.
    let shown_reply = device.send(
        "POST",
        "/api/shown?profile=home",
        Some(
            &json!({
                "visit": "0123456789abcdef",
                "shown": [
                    { "row": "which_liked", "at": 0, "id": "movie-100" },
                    { "row": "from_country", "at": 0, "id": "movie-101" }
                ]
            })
            .to_string(),
        ),
    );
    assert_eq!(shown_reply.status, 200, "{}", shown_reply.text());

    // 6. `/api/why` lists the new rows.
    let why = device.page("/api/why?profile=home");
    let why_row_ids: Vec<&str> = why["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap())
        .collect();
    assert!(
        why_row_ids.contains(&"which_liked") || why_row_ids.contains(&"from_country"),
        "{why_row_ids:?}"
    );
}
