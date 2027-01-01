//! Specification tests for shelves, liked/untried genres, `which_liked`, `seen_elsewhere`,
//! `top10`, 2nd/3rd `because`, and the 18-row page order.

use std::collections::{BTreeMap, BTreeSet};

use recommender::{
    AskingShown, ChartList, DEFAULT_TOML, Date, Input, Kind, OutputRow, RecommenderConfig, RowKey,
    SeedListEntry, SeenElsewhere, Shelf, TitleFacts, TitleId, WatchMovie, compute_seeds, history,
    recommend, shelf_genres,
};

const TODAY: &str = "2026-06-15";
const NOW_MS: i64 = 1_781_520_000_000; // 2026-06-15T12:00:00Z
const DAY_MS: i64 = 86_400_000;

fn base_input() -> Input {
    Input {
        profile_id: "parent-a".to_owned(),
        country: "NL".to_owned(),
        today: TODAY.to_owned(),
        now_ms: NOW_MS,
        config: RecommenderConfig::from_builtin().unwrap_or_else(|err| {
            assert_eq!(err, "");
            RecommenderConfig::default()
        }),
        movies: Vec::new(),
        episodes: Vec::new(),
        seen_elsewhere: Vec::new(),
        saved: Vec::new(),
        dismissed_continue: BTreeMap::new(),
        disliked: BTreeMap::new(),
        failed_plays: Vec::new(),
        recent_heroes: Vec::new(),
        titles: BTreeMap::new(),
        seed_lists: BTreeMap::new(),
        collections: BTreeMap::new(),
        popular_pool: Vec::new(),
        movie_fillers: Vec::new(),
        series_fillers: Vec::new(),
        movie_general_fillers: Vec::new(),
        series_general_fillers: Vec::new(),
        shelves: Vec::new(),
        asking_pool: Vec::new(),
        asking_country_pool: Vec::new(),
        asking_shown: Vec::new(),
        keep_which_liked: None,
        chart_list: None,
    }
}

fn movie(num: u64) -> TitleFacts {
    TitleFacts {
        id: TitleId::tmdb(Kind::Movie, num),
        kind: Kind::Movie,
        name: format!("Film {num}"),
        released: Some("2023-05-01".to_owned()),
        home_release: Some("2023-08-01".to_owned()),
        has_release_info: true,
        status: Some("Released".to_owned()),
        minutes: Some(100),
        collection: None,
        genres: vec!["drama".to_owned()],
        directors: Vec::new(),
        vote_average: 7.5,
        vote_count: 2500,
        popularity: 60.0,
        adult: false,
        has_poster: true,
        has_backdrop: true,
        has_country_provider: Some(true),
        seasons: Vec::new(),
        aired_episodes: Vec::new(),
    }
}

fn series(num: u64) -> TitleFacts {
    TitleFacts {
        id: TitleId::tmdb(Kind::Series, num),
        kind: Kind::Series,
        name: format!("Show {num}"),
        released: Some("2024-03-01".to_owned()),
        home_release: Some("2024-03-01".to_owned()),
        has_release_info: true,
        status: Some("Returning Series".to_owned()),
        minutes: Some(45),
        collection: None,
        genres: vec!["drama".to_owned()],
        directors: Vec::new(),
        vote_average: 7.6,
        vote_count: 600,
        popularity: 55.0,
        adult: false,
        has_poster: true,
        has_backdrop: true,
        has_country_provider: Some(true),
        seasons: Vec::new(),
        aired_episodes: Vec::new(),
    }
}

fn watch_movie(num: u64, days_ago: i64) -> WatchMovie {
    WatchMovie {
        title: TitleId::tmdb(Kind::Movie, num),
        is_finished: true,
        play_count: 1,
        position_ms: 0,
        duration_ms: 100 * 60_000,
        at: 1.0,
        last_ms: NOW_MS - days_ago * DAY_MS,
    }
}

fn shelf(id: &str, key: RowKey, pairs: &[(&str, &str)], titles: Vec<TitleId>) -> Shelf {
    let mut values = BTreeMap::new();
    for &(field, value) in pairs {
        values.insert(field.to_owned(), value.to_owned());
    }
    Shelf {
        id: id.to_owned(),
        key,
        values,
        titles,
    }
}

fn find_row<'rows>(rows: &'rows [OutputRow], id: &str) -> Option<&'rows OutputRow> {
    rows.iter().find(|row| row.id == id)
}

#[test]
fn each_shelf_enforces_its_filters() {
    let mut input = base_input();
    input.config.shelves.jitter_amplitude = 0.0;

    // 1. `new`: movies <= 150d & >= 30 votes, series <= 90d & >= 10 votes.
    let mut new_ids = Vec::new();
    for num in 101..=105 {
        let mut film = movie(num);
        film.released = Some("2026-03-01".to_owned());
        film.home_release = Some("2026-05-01".to_owned());
        film.vote_count = 35;
        new_ids.push(film.id.clone());
        input.titles.insert(film.id.clone(), film);
    }
    for num in 106..=110 {
        let mut show = series(num);
        show.released = Some("2026-04-20".to_owned());
        show.home_release = Some("2026-04-20".to_owned());
        show.vote_count = 15;
        new_ids.push(show.id.clone());
        input.titles.insert(show.id.clone(), show);
    }
    // Bad `new` candidates: too old movie, too few votes movie, too old series, cinema-only movie.
    let mut old_m = movie(111);
    old_m.released = Some("2025-11-01".to_owned());
    old_m.home_release = Some("2025-12-01".to_owned());
    old_m.vote_count = 500;
    let mut low_m = movie(112);
    low_m.released = Some("2026-05-01".to_owned());
    low_m.home_release = Some("2026-05-20".to_owned());
    low_m.vote_count = 29;
    let mut old_s = series(113);
    old_s.released = Some("2026-01-01".to_owned());
    old_s.home_release = Some("2026-01-01".to_owned());
    old_s.vote_count = 500;
    let mut cinema_m = movie(114);
    cinema_m.released = Some("2026-05-01".to_owned());
    cinema_m.home_release = None;
    cinema_m.has_release_info = true;
    cinema_m.vote_count = 500;
    for bad in [old_m, low_m, old_s, cinema_m] {
        new_ids.push(bad.id.clone());
        input.titles.insert(bad.id.clone(), bad);
    }
    input
        .shelves
        .push(shelf("new", RowKey::NewAtHome, &[], new_ids));

    // 2. `genre-comedy`: movies >= 1500 votes & >= 6.8, series >= 300 & >= 7.0.
    let mut comedy_ids = Vec::new();
    for num in 201..=205 {
        let mut film = movie(num);
        film.genres = vec!["comedy".to_owned()];
        film.vote_count = 1600;
        film.vote_average = 6.9;
        comedy_ids.push(film.id.clone());
        input.titles.insert(film.id.clone(), film);
    }
    for num in 206..=210 {
        let mut show = series(num);
        show.genres = vec!["comedy".to_owned()];
        show.vote_count = 320;
        show.vote_average = 7.1;
        comedy_ids.push(show.id.clone());
        input.titles.insert(show.id.clone(), show);
    }
    let mut low_avg_m = movie(211);
    low_avg_m.genres = vec!["comedy".to_owned()];
    low_avg_m.vote_count = 5000;
    low_avg_m.vote_average = 6.7;
    let mut wrong_genre = movie(212);
    wrong_genre.genres = vec!["western".to_owned()];
    wrong_genre.vote_count = 5000;
    wrong_genre.vote_average = 8.5;
    let mut low_votes_s = series(213);
    low_votes_s.genres = vec!["comedy".to_owned()];
    low_votes_s.vote_count = 299;
    low_votes_s.vote_average = 8.0;
    for bad in [low_avg_m, wrong_genre, low_votes_s] {
        comedy_ids.push(bad.id.clone());
        input.titles.insert(bad.id.clone(), bad);
    }
    input.shelves.push(shelf(
        "genre-comedy",
        RowKey::Genre,
        &[("genre", "comedy")],
        comedy_ids,
    ));

    // 3. `from_country`: movie >= 60 votes, series >= 8 votes.
    let mut country_ids = Vec::new();
    for num in 301..=305 {
        let mut film = movie(num);
        film.vote_count = 65;
        country_ids.push(film.id.clone());
        input.titles.insert(film.id.clone(), film);
    }
    for num in 306..=310 {
        let mut show = series(num);
        show.vote_count = 9;
        country_ids.push(show.id.clone());
        input.titles.insert(show.id.clone(), show);
    }
    let mut low_c_m = movie(311);
    low_c_m.vote_count = 59;
    let mut low_c_s = series(312);
    low_c_s.vote_count = 7;
    for bad in [low_c_m, low_c_s] {
        country_ids.push(bad.id.clone());
        input.titles.insert(bad.id.clone(), bad);
    }
    input.shelves.push(shelf(
        "from_country",
        RowKey::FromCountry,
        &[("country", "NL")],
        country_ids,
    ));

    // 4. `short_films`: movies 60..=95 min, >= 1500 votes, >= 6.8, NO animation in first half.
    let mut short_ids = Vec::new();
    // Make animation films super high quality & popularity so they WOULD jump to the front if not deferred!
    for num in 401..=406 {
        let mut anim = movie(num);
        anim.minutes = Some(85);
        anim.genres = vec!["animation".to_owned(), "family".to_owned()];
        anim.vote_count = 10_000;
        anim.vote_average = 8.9;
        anim.popularity = 900.0;
        short_ids.push(anim.id.clone());
        input.titles.insert(anim.id.clone(), anim);
    }
    for num in 407..=415 {
        let mut live = movie(num);
        live.minutes = Some(88);
        live.genres = vec!["thriller".to_owned()];
        live.vote_count = 1800;
        live.vote_average = 7.0;
        live.popularity = 30.0;
        short_ids.push(live.id.clone());
        input.titles.insert(live.id.clone(), live);
    }
    let mut too_short = movie(416);
    too_short.minutes = Some(59);
    let mut too_long = movie(417);
    too_long.minutes = Some(96);
    let mut wrong_kind = series(418);
    wrong_kind.minutes = Some(80);
    wrong_kind.vote_count = 5000;
    for bad in [too_short, too_long, wrong_kind] {
        short_ids.push(bad.id.clone());
        input.titles.insert(bad.id.clone(), bad);
    }
    input
        .shelves
        .push(shelf("short_films", RowKey::ShortFilms, &[], short_ids));

    // 5. `short_series`: series >= 300 votes.
    let mut mini_ids = Vec::new();
    for num in 501..=509 {
        let mut show = series(num);
        show.vote_count = 350;
        mini_ids.push(show.id.clone());
        input.titles.insert(show.id.clone(), show);
    }
    let mut low_mini = series(510);
    low_mini.vote_count = 250;
    let mut movie_in_mini = movie(511);
    movie_in_mini.vote_count = 5000;
    for bad in [low_mini, movie_in_mini] {
        mini_ids.push(bad.id.clone());
        input.titles.insert(bad.id.clone(), bad);
    }
    input
        .shelves
        .push(shelf("short_series", RowKey::ShortSeries, &[], mini_ids));

    // 6. `true_story`: movie >= 1500 & >= 6.8, series >= 200.
    let mut true_ids = Vec::new();
    for num in 601..=605 {
        let mut film = movie(num);
        film.vote_count = 1600;
        film.vote_average = 7.0;
        true_ids.push(film.id.clone());
        input.titles.insert(film.id.clone(), film);
    }
    for num in 606..=610 {
        let mut show = series(num);
        show.vote_count = 220;
        show.vote_average = 6.5;
        true_ids.push(show.id.clone());
        input.titles.insert(show.id.clone(), show);
    }
    let mut low_true_m = movie(611);
    low_true_m.vote_count = 1400;
    low_true_m.vote_average = 8.0;
    let mut low_true_s = series(612);
    low_true_s.vote_count = 190;
    for bad in [low_true_m, low_true_s] {
        true_ids.push(bad.id.clone());
        input.titles.insert(bad.id.clone(), bad);
    }
    input
        .shelves
        .push(shelf("true_story", RowKey::TrueStory, &[], true_ids));

    // 7. `classics`: movie older than 20 years, >= 8000 votes, >= 7.6.
    let mut classic_ids = Vec::new();
    for num in 701..=709 {
        let mut film = movie(num);
        film.released = Some("1995-04-01".to_owned());
        film.home_release = Some("1996-01-01".to_owned());
        film.vote_count = 9000;
        film.vote_average = 7.9;
        classic_ids.push(film.id.clone());
        input.titles.insert(film.id.clone(), film);
    }
    let mut too_new = movie(710);
    too_new.released = Some("2010-01-01".to_owned());
    too_new.vote_count = 20_000;
    too_new.vote_average = 8.5;
    let mut too_few = movie(711);
    too_few.released = Some("1985-01-01".to_owned());
    too_few.vote_count = 7999;
    too_few.vote_average = 8.5;
    let mut low_rating = movie(712);
    low_rating.released = Some("1985-01-01".to_owned());
    low_rating.vote_count = 15_000;
    low_rating.vote_average = 7.5;
    for bad in [too_new, too_few, low_rating] {
        classic_ids.push(bad.id.clone());
        input.titles.insert(bad.id.clone(), bad);
    }
    input
        .shelves
        .push(shelf("classics", RowKey::Classics, &[], classic_ids));

    let out = recommend(&input);

    let new_row = find_row(&out.rows, "new").expect("new shelf present");
    assert_eq!(new_row.titles.len(), 10);
    assert!(!new_row.titles.contains(&TitleId::tmdb(Kind::Movie, 111)));
    assert!(!new_row.titles.contains(&TitleId::tmdb(Kind::Movie, 112)));
    assert!(!new_row.titles.contains(&TitleId::tmdb(Kind::Series, 113)));
    assert!(!new_row.titles.contains(&TitleId::tmdb(Kind::Movie, 114)));

    let comedy_row = find_row(&out.rows, "genre-comedy").expect("genre-comedy present");
    assert_eq!(comedy_row.titles.len(), 10);
    assert_eq!(
        comedy_row.values.get("genre").map(String::as_str),
        Some("comedy")
    );
    assert!(!comedy_row.titles.contains(&TitleId::tmdb(Kind::Movie, 211)));
    assert!(!comedy_row.titles.contains(&TitleId::tmdb(Kind::Movie, 212)));
    assert!(
        !comedy_row
            .titles
            .contains(&TitleId::tmdb(Kind::Series, 213))
    );

    let country_row = find_row(&out.rows, "from_country").expect("from_country present");
    assert_eq!(country_row.titles.len(), 10);
    assert_eq!(
        country_row.values.get("country").map(String::as_str),
        Some("NL")
    );
    assert!(
        !country_row
            .titles
            .contains(&TitleId::tmdb(Kind::Movie, 311))
    );
    assert!(
        !country_row
            .titles
            .contains(&TitleId::tmdb(Kind::Series, 312))
    );

    let short_row = find_row(&out.rows, "short_films").expect("short_films present");
    assert_eq!(short_row.titles.len(), 15);
    assert!(!short_row.titles.contains(&TitleId::tmdb(Kind::Movie, 416)));
    assert!(!short_row.titles.contains(&TitleId::tmdb(Kind::Movie, 417)));
    assert!(!short_row.titles.contains(&TitleId::tmdb(Kind::Series, 418)));
    let half = short_row.titles.len().div_ceil(2);
    for id in short_row.titles.iter().take(half) {
        let facts = input.titles.get(id).expect("title facts");
        assert!(
            !facts.genres.iter().any(|genre| genre == "animation"),
            "animation {id} must not appear in first half (0..{half})"
        );
    }
    assert!(
        short_row.titles.iter().skip(half).any(|id| input.titles[id]
            .genres
            .iter()
            .any(|genre| genre == "animation")),
        "animation should still appear in the second half"
    );

    let mini_row = find_row(&out.rows, "short_series").expect("short_series present");
    assert_eq!(mini_row.titles.len(), 9);
    assert!(!mini_row.titles.contains(&TitleId::tmdb(Kind::Series, 510)));
    assert!(!mini_row.titles.contains(&TitleId::tmdb(Kind::Movie, 511)));

    let true_row = find_row(&out.rows, "true_story").expect("true_story present");
    assert_eq!(true_row.titles.len(), 10);
    assert!(!true_row.titles.contains(&TitleId::tmdb(Kind::Movie, 611)));
    assert!(!true_row.titles.contains(&TitleId::tmdb(Kind::Series, 612)));

    let classic_row = find_row(&out.rows, "classics").expect("classics present");
    assert_eq!(classic_row.titles.len(), 9);
    assert!(
        !classic_row
            .titles
            .contains(&TitleId::tmdb(Kind::Movie, 710))
    );
    assert!(
        !classic_row
            .titles
            .contains(&TitleId::tmdb(Kind::Movie, 711))
    );
    assert!(
        !classic_row
            .titles
            .contains(&TitleId::tmdb(Kind::Movie, 712))
    );
}

#[test]
fn documentary_genre_shelf_uses_lower_series_vote_floor() {
    let mut input = base_input();
    // Watch a documentary so documentary becomes liked[0].
    let mut seed = movie(1);
    seed.genres = vec!["documentary".to_owned()];
    input.titles.insert(seed.id.clone(), seed);
    input.movies.push(watch_movie(1, 1));

    let mut doc_ids = Vec::new();
    for num in 10..=18 {
        let mut show = series(num);
        show.genres = vec!["documentary".to_owned()];
        show.vote_count = 160; // Below 300, above 150 niche floor.
        show.vote_average = 7.5;
        doc_ids.push(show.id.clone());
        input.titles.insert(show.id.clone(), show);
    }
    let mut too_few = series(19);
    too_few.genres = vec!["documentary".to_owned()];
    too_few.vote_count = 149;
    too_few.vote_average = 8.0;
    doc_ids.push(too_few.id.clone());
    input.titles.insert(too_few.id.clone(), too_few);

    input.shelves.push(shelf(
        "genre-documentary",
        RowKey::Genre,
        &[("genre", "documentary")],
        doc_ids,
    ));

    let out = recommend(&input);
    let row = find_row(&out.rows, "genre-documentary").expect("documentary shelf present");
    assert_eq!(row.titles.len(), 9);
    assert!(!row.titles.contains(&TitleId::tmdb(Kind::Series, 19)));
}

#[test]
fn shelves_eight_or_nothing_no_title_twice_caps_and_extended_rows() {
    let mut input = base_input();
    input.config.shelves.jitter_amplitude = 0.0;

    // Put 25 eligible titles into `true_story`, with two sharing a collection and three sharing a director.
    let mut true_ids = Vec::new();
    for num in 1..=25 {
        let mut film = movie(num);
        film.vote_count = 2000;
        film.vote_average = 7.5 + (num as f64) * 0.01;
        if num == 24 || num == 25 {
            film.collection = Some(500);
        }
        if num == 20 || num == 21 || num == 22 {
            film.directors = vec!["Director Alpha".to_owned()];
        }
        true_ids.push(film.id.clone());
        input.titles.insert(film.id.clone(), film);
    }
    input
        .shelves
        .push(shelf("true_story", RowKey::TrueStory, &[], true_ids));

    // Put only 7 eligible titles into `short_series` -> must be skipped.
    let mut short_s_ids = Vec::new();
    for num in 101..=107 {
        let mut show = series(num);
        show.vote_count = 500;
        short_s_ids.push(show.id.clone());
        input.titles.insert(show.id.clone(), show);
    }
    input
        .shelves
        .push(shelf("short_series", RowKey::ShortSeries, &[], short_s_ids));

    // Put 10 classics, 2 of which overlap with `true_story` -> those 2 must not appear twice on the page.
    let mut classic_ids = vec![TitleId::tmdb(Kind::Movie, 1), TitleId::tmdb(Kind::Movie, 2)];
    // Make movies 1 and 2 qualify as classics too (older than 20y, >= 8000 votes, >= 7.6)
    for num in [1_u64, 2] {
        let film = input
            .titles
            .get_mut(&TitleId::tmdb(Kind::Movie, num))
            .unwrap();
        film.released = Some("1990-01-01".to_owned());
        film.vote_count = 10_000;
        film.vote_average = 8.8;
    }
    for num in 201..=209 {
        let mut film = movie(num);
        film.released = Some("1995-01-01".to_owned());
        film.vote_count = 9000;
        film.vote_average = 7.9;
        classic_ids.push(film.id.clone());
        input.titles.insert(film.id.clone(), film);
    }
    input
        .shelves
        .push(shelf("classics", RowKey::Classics, &[], classic_ids));

    let out = recommend(&input);

    // 7-title shelf skipped.
    assert!(find_row(&out.rows, "short_series").is_none());
    assert!(
        out.why.skipped_rows.iter().any(
            |skipped| skipped.id == "short_series" && skipped.reason.contains("below_row_gate")
        )
    );

    let true_row = find_row(&out.rows, "true_story").expect("true_story present");
    assert_eq!(true_row.titles.len(), 15);
    // Collection cap: at most one of movie-24 / movie-25 in the row.
    let col_count = true_row
        .titles
        .iter()
        .filter(|id| input.titles[*id].collection == Some(500))
        .count();
    assert!(col_count <= 1);
    // Director cap in first 6: at most one Director Alpha in first 6.
    let dir_first_6 = true_row
        .titles
        .iter()
        .take(6)
        .filter(|id| {
            input.titles[*id]
                .directors
                .iter()
                .any(|dir| dir == "Director Alpha")
        })
        .count();
    assert!(dir_first_6 <= 1);

    // Extended row begins with the exact home row prefix and holds more titles.
    let ext = out.extended_rows.get("true_story").expect("extended row");
    assert!(ext.len() > 15);
    assert_eq!(ext.get(..15), Some(true_row.titles.as_slice()));

    // No title appears twice across non-top10 rows on the page.
    let mut seen = BTreeSet::new();
    for row in &out.rows {
        for id in &row.titles {
            assert!(seen.insert(id.clone()), "duplicate {id} in row {}", row.id);
        }
    }
}

#[test]
fn shelf_order_same_day_same_order_another_day_another_and_seed_support_boosts() {
    let mut input = base_input();
    for num in 1..=15 {
        let mut film = movie(num);
        film.vote_count = 3000;
        film.vote_average = 7.4;
        film.popularity = 50.0;
        input.titles.insert(film.id.clone(), film);
    }
    let ids: Vec<TitleId> = (1..=15)
        .map(|num| TitleId::tmdb(Kind::Movie, num))
        .collect();
    input
        .shelves
        .push(shelf("true_story", RowKey::TrueStory, &[], ids));

    let out_day1_a = recommend(&input);
    let out_day1_b = recommend(&input);
    let row_day1_a = &find_row(&out_day1_a.rows, "true_story").unwrap().titles;
    let row_day1_b = &find_row(&out_day1_b.rows, "true_story").unwrap().titles;
    assert_eq!(
        row_day1_a, row_day1_b,
        "same person + same day = same order"
    );

    let mut next_day = input.clone();
    next_day.today = "2026-06-16".to_owned();
    next_day.now_ms += DAY_MS;
    let out_day2 = recommend(&next_day);
    let row_day2 = &find_row(&out_day2.rows, "true_story").unwrap().titles;
    assert_ne!(row_day1_a, row_day2, "another day must shuffle the shelf");

    // With jitter=0, a candidate supported by a watched seed rises to the top.
    let mut with_seed = input;
    with_seed.config.shelves.jitter_amplitude = 0.0;
    let seed = movie(999);
    with_seed.titles.insert(seed.id.clone(), seed);
    with_seed.movies.push(watch_movie(999, 1));
    with_seed.seed_lists.insert(
        TitleId::tmdb(Kind::Movie, 999),
        vec![SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 15),
            rank: 1,
            from_similar: false,
        }],
    );
    let out_seeded = recommend(&with_seed);
    let row_seeded = &find_row(&out_seeded.rows, "true_story").unwrap().titles;
    assert_eq!(row_seeded.first(), Some(&TitleId::tmdb(Kind::Movie, 15)));
}

#[test]
fn liked_and_untried_genres_and_horror_rule() {
    // 1. Cold start -> comedy & crime; untried excludes comedy, crime, and never horror.
    let cold = base_input();
    let g_cold = shelf_genres(&cold);
    assert_eq!(g_cold.liked, vec!["comedy", "crime"]);
    assert_eq!(g_cold.untried.len(), 2);
    for genre in &g_cold.untried {
        assert_ne!(genre, "comedy");
        assert_ne!(genre, "crime");
        assert_ne!(genre, "horror");
    }

    // 2. Rotation every `untried_genre_rotate_days` gives a different pair.
    let mut later = cold;
    let rot = i64::from(later.config.shelves.untried_genre_rotate_days);
    let next_date = Date::parse(TODAY).unwrap().subtract_days(-rot);
    later.today = next_date.to_iso();
    later.now_ms += rot * DAY_MS;
    let g_later = shelf_genres(&later);
    assert_ne!(g_cold.untried, g_later.untried);

    // 3. Passing a `genre-horror` shelf when user never watched horror must be skipped.
    let mut no_horror = base_input();
    let mut horror_ids = Vec::new();
    for num in 1..=10 {
        let mut film = movie(num);
        film.genres = vec!["horror".to_owned()];
        horror_ids.push(film.id.clone());
        no_horror.titles.insert(film.id.clone(), film);
    }
    no_horror.shelves.push(shelf(
        "genre-horror",
        RowKey::Genre,
        &[("genre", "horror")],
        horror_ids,
    ));
    let out_no_horror = recommend(&no_horror);
    assert!(find_row(&out_no_horror.rows, "genre-horror").is_none());

    // 4. Watching a horror film unlocks horror as a liked genre and allows `genre-horror`.
    let mut with_horror = no_horror;
    let mut watched_h = movie(500);
    watched_h.genres = vec!["horror".to_owned()];
    with_horror.titles.insert(watched_h.id.clone(), watched_h);
    with_horror.movies.push(watch_movie(500, 1));
    let g_horror = shelf_genres(&with_horror);
    assert_eq!(g_horror.liked, vec!["horror"]);
    assert!(!g_horror.untried.contains(&"horror".to_owned()));
    let out_with_horror = recommend(&with_horror);
    assert!(find_row(&out_with_horror.rows, "genre-horror").is_some());
}

fn pick_at<T>(slice: &[T], index: usize) -> Option<&T> {
    slice.get(index % slice.len())
}

fn populate_asking_pools(input: &mut Input) {
    let genres = [
        "action", "comedy", "crime", "drama", "fantasy", "history", "mystery", "romance", "sci-fi",
        "thriller",
    ];
    let decades = [1954_u32, 1964, 1974, 1984, 1994, 2004, 2014, 2024];
    for idx in 0..30_usize {
        let offset = u64::try_from(idx).unwrap_or(0);
        let step = u32::try_from(idx).unwrap_or(0);
        let movie_genre = pick_at(&genres, idx).copied().unwrap_or("drama");
        let movie_year = pick_at(&decades, idx).copied().unwrap_or(2024);

        let mut film = movie(1000 + offset);
        film.genres = vec![movie_genre.to_owned()];
        film.released = Some(format!("{movie_year}-05-01"));
        film.home_release = Some(format!("{movie_year}-08-01"));
        film.directors = vec![format!("Global Dir M{idx}")];
        film.vote_count = 20_000 - step * 100;
        input.asking_pool.push(film.id.clone());
        input.titles.insert(film.id.clone(), film);

        let show_genre = pick_at(&genres, idx + 3).copied().unwrap_or("drama");
        let show_year = pick_at(&decades, idx + 2).copied().unwrap_or(2024);
        let mut show = series(2000 + offset);
        show.genres = vec![show_genre.to_owned()];
        show.released = Some(format!("{show_year}-03-01"));
        show.home_release.clone_from(&show.released);
        show.directors = vec![format!("Global Dir S{idx}")];
        show.vote_count = 15_000 - step * 100;
        input.asking_pool.push(show.id.clone());
        input.titles.insert(show.id.clone(), show);
    }
    // Country C pool (movies & series).
    for idx in 0..8_usize {
        let offset = u64::try_from(idx).unwrap_or(0);
        let step = u32::try_from(idx).unwrap_or(0);
        let movie_genre = pick_at(&genres, idx + 1).copied().unwrap_or("drama");
        let movie_year = pick_at(&decades, idx).copied().unwrap_or(2024);

        let mut film = movie(3000 + offset);
        film.genres = vec![movie_genre.to_owned()];
        film.released = Some(format!("{movie_year}-04-01"));
        film.home_release = Some(format!("{movie_year}-07-01"));
        film.directors = vec![format!("Country Dir M{idx}")];
        film.vote_count = 5000 - step * 50;
        input.asking_country_pool.push(film.id.clone());
        input.titles.insert(film.id.clone(), film);

        let show_genre = pick_at(&genres, idx + 5).copied().unwrap_or("drama");
        let show_year = pick_at(&decades, idx + 1).copied().unwrap_or(2024);
        let mut show = series(4000 + offset);
        show.genres = vec![show_genre.to_owned()];
        show.released = Some(format!("{show_year}-02-01"));
        show.home_release.clone_from(&show.released);
        show.directors = vec![format!("Country Dir S{idx}")];
        show.vote_count = 4000 - step * 50;
        input.asking_country_pool.push(show.id.clone());
        input.titles.insert(show.id.clone(), show);
    }
}

#[test]
fn which_liked_spread_country_count_alternating_and_daily_change() {
    let mut input = base_input();
    populate_asking_pools(&mut input);

    // Add duplicate-collection & duplicate-director candidates to verify spread caps.
    for idx in 0..4_u64 {
        let film = input
            .titles
            .get_mut(&TitleId::tmdb(Kind::Movie, 1000 + idx))
            .unwrap();
        film.collection = Some(900);
        film.directors = vec!["Shared Maker".to_owned()];
    }

    let out = recommend(&input);
    let row = find_row(&out.rows, "which_liked").expect("which_liked present");
    assert_eq!(row.key, RowKey::WhichLiked);
    assert_eq!(row.titles.len(), 15);

    let country_set: BTreeSet<&TitleId> = input.asking_country_pool.iter().collect();
    let country_hits = row
        .titles
        .iter()
        .filter(|id| country_set.contains(id))
        .count();
    assert_eq!(country_hits, 3, "3 of 15 must be from country C");

    let mut genre_counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut decade_counts: BTreeMap<i32, usize> = BTreeMap::new();
    let mut col_counts: BTreeMap<u64, usize> = BTreeMap::new();
    let mut dir_counts: BTreeMap<String, usize> = BTreeMap::new();

    for (idx, id) in row.titles.iter().enumerate() {
        let facts = &input.titles[id];
        let expected_kind = if idx % 2 == 0 {
            Kind::Movie
        } else {
            Kind::Series
        };
        assert_eq!(
            facts.kind, expected_kind,
            "slot {idx} must alternate movie/series"
        );
        if let Some(main_g) = facts.genres.first() {
            *genre_counts.entry(main_g.as_str()).or_default() += 1;
        }
        if let Some(rel) = facts.released.as_deref().and_then(Date::parse) {
            *decade_counts.entry(rel.year.div_euclid(10)).or_default() += 1;
        }
        if let Some(col) = facts.collection {
            *col_counts.entry(col).or_default() += 1;
        }
        for dir in &facts.directors {
            *dir_counts.entry(dir.to_ascii_lowercase()).or_default() += 1;
        }
    }
    assert!(
        genre_counts.values().all(|&count| count <= 2),
        "main genre <= 2: {genre_counts:?}"
    );
    assert!(
        decade_counts.values().all(|&count| count <= 2),
        "decade <= 2: {decade_counts:?}"
    );
    assert!(
        col_counts.values().all(|&count| count <= 1),
        "collection <= 1: {col_counts:?}"
    );
    assert!(
        dir_counts.values().all(|&count| count <= 1),
        "director <= 1: {dir_counts:?}"
    );

    // Another day gives a different selection.
    let mut next_day = input;
    next_day.today = "2026-06-16".to_owned();
    next_day.now_ms += DAY_MS;
    let out2 = recommend(&next_day);
    let row2 = find_row(&out2.rows, "which_liked").unwrap();
    assert_ne!(row.titles, row2.titles);
}

#[test]
fn which_liked_min_six_cooldowns_20_known_and_keep_after_tick() {
    // 1. Min 6 titles (5 -> absent, 6 -> present).
    let mut small = base_input();
    for idx in 0..5_u64 {
        let mut film = movie(10 + idx);
        film.genres = vec![format!("g{idx}")];
        film.released = Some(format!("{}-01-01", 1970 + idx * 10));
        small.asking_pool.push(film.id.clone());
        small.titles.insert(film.id.clone(), film);
    }
    assert!(find_row(&recommend(&small).rows, "which_liked").is_none());

    let mut sixth = series(20);
    sixth.genres = vec!["g9".to_owned()];
    sixth.released = Some("2022-01-01".to_owned());
    small.asking_pool.push(sixth.id.clone());
    small.titles.insert(sixth.id.clone(), sixth);
    assert_eq!(
        find_row(&recommend(&small).rows, "which_liked")
            .unwrap()
            .titles
            .len(),
        6
    );

    // 2. Per-title 3-day shown -> 60-day cooldown.
    let mut cooled = base_input();
    populate_asking_pools(&mut cooled);
    let today_d = Date::parse(TODAY).unwrap();
    let initial = find_row(&recommend(&cooled).rows, "which_liked")
        .unwrap()
        .titles
        .clone();
    let target = initial.first().cloned().unwrap();
    for back in [10_i64, 5, 1] {
        cooled.asking_shown.push(AskingShown {
            title: target.clone(),
            day: today_d.subtract_days(back).to_iso(),
        });
    }
    let cooled_out = recommend(&cooled);
    let after_cool = find_row(&cooled_out.rows, "which_liked").unwrap();
    assert!(
        !after_cool.titles.contains(&target),
        "shown 3d must cool down 60d"
    );

    // 3. Gone at 20 known titles (19 -> present, 20 -> absent).
    let mut known19 = base_input();
    populate_asking_pools(&mut known19);
    for num in 1..=15_u64 {
        let film = movie(num);
        known19.titles.insert(film.id.clone(), film);
        known19.movies.push(watch_movie(num, 2));
    }
    for num in 16..=19_u64 {
        let film = movie(num);
        known19.titles.insert(film.id.clone(), film);
        known19.seen_elsewhere.push(SeenElsewhere {
            title: TitleId::tmdb(Kind::Movie, num),
            seen_at_ms: NOW_MS - DAY_MS,
            episodes: None,
        });
    }
    assert!(find_row(&recommend(&known19).rows, "which_liked").is_some());

    let mut known20 = known19;
    let m20 = movie(20);
    known20.titles.insert(m20.id.clone(), m20);
    known20.seen_elsewhere.push(SeenElsewhere {
        title: TitleId::tmdb(Kind::Movie, 20),
        seen_at_ms: NOW_MS,
        episodes: None,
    });
    assert!(find_row(&recommend(&known20).rows, "which_liked").is_none());

    // 4. `keep_which_liked` keeps the row intact on the same day after ticking (including ticked card).
    let mut kept = known20;
    let kept_cards = vec![
        TitleId::tmdb(Kind::Movie, 20), // just ticked!
        TitleId::tmdb(Kind::Series, 2001),
        TitleId::tmdb(Kind::Movie, 1002),
    ];
    kept.keep_which_liked = Some(kept_cards.clone());
    let kept_out = recommend(&kept);
    let kept_row = find_row(&kept_out.rows, "which_liked").expect("kept row stays after tick");
    assert_eq!(kept_row.titles, kept_cards);

    // 5. Gone after 14 distinct shown days without any tick; returns after 90 days.
    let mut tired = base_input();
    populate_asking_pools(&mut tired);
    for back in 1..=14_i64 {
        tired.asking_shown.push(AskingShown {
            title: TitleId::tmdb(Kind::Movie, 9999),
            day: today_d.subtract_days(back).to_iso(),
        });
    }
    assert!(
        find_row(&recommend(&tired).rows, "which_liked").is_none(),
        "must hide after 14 unticked shown days"
    );

    // 89 days after last shown day (still < 90): still hidden.
    let mut day89 = tired.clone();
    let date89 = today_d.subtract_days(-88); // last shown was today - 1, so +88 -> 89d since last shown.
    day89.today = date89.to_iso();
    day89.now_ms += 88 * DAY_MS;
    assert!(find_row(&recommend(&day89).rows, "which_liked").is_none());

    // 90 days after last shown day: returns!
    let mut day90 = tired;
    let date90 = today_d.subtract_days(-89);
    day90.today = date90.to_iso();
    day90.now_ms += 89 * DAY_MS;
    assert!(find_row(&recommend(&day90).rows, "which_liked").is_some());
}

#[test]
fn seen_elsewhere_counts_for_seeds_and_stays_out_of_history_and_continue() {
    let mut input = base_input();
    let film1 = movie(1);
    let show1 = series(2);
    let show2 = series(3);
    let show3 = series(4);
    for title in [film1, show1, show2, show3] {
        input.titles.insert(title.id.clone(), title);
    }
    input.seen_elsewhere = vec![
        SeenElsewhere {
            title: TitleId::tmdb(Kind::Movie, 1),
            seen_at_ms: NOW_MS,
            episodes: None,
        },
        SeenElsewhere {
            title: TitleId::tmdb(Kind::Series, 2),
            seen_at_ms: NOW_MS,
            episodes: None, // null episodes -> watched far (series_weight_second_season = 1.0)
        },
        SeenElsewhere {
            title: TitleId::tmdb(Kind::Series, 3),
            seen_at_ms: NOW_MS,
            episodes: Some(4), // band2 (4..=5 -> 0.5)
        },
        SeenElsewhere {
            title: TitleId::tmdb(Kind::Series, 4),
            seen_at_ms: NOW_MS,
            episodes: Some(1), // pilot only -> ignored
        },
    ];

    let (seeds, ignored) = compute_seeds(&input);
    let by_id: BTreeMap<TitleId, f64> = seeds
        .iter()
        .map(|seed| (seed.id.clone(), seed.final_weight))
        .collect();
    assert!((by_id[&TitleId::tmdb(Kind::Movie, 1)] - 1.0).abs() < 1e-6);
    assert!((by_id[&TitleId::tmdb(Kind::Series, 2)] - 1.0).abs() < 1e-6);
    assert!((by_id[&TitleId::tmdb(Kind::Series, 3)] - 0.5).abs() < 1e-6);
    assert!(!by_id.contains_key(&TitleId::tmdb(Kind::Series, 4)));
    assert!(
        ignored
            .iter()
            .any(|item| item.id == TitleId::tmdb(Kind::Series, 4))
    );

    // Never in history or Continue watching.
    assert!(history(&input).is_empty());
    let out = recommend(&input);
    assert!(out.continue_items.is_empty());
    assert!(out.started_places.is_empty());

    // Never suggested again even if in popular_pool.
    input.popular_pool.push(TitleId::tmdb(Kind::Movie, 1));
    input.popular_pool.push(TitleId::tmdb(Kind::Series, 2));
    for num in 50..=60 {
        let film = movie(num);
        input.popular_pool.push(film.id.clone());
        input.titles.insert(film.id.clone(), film);
    }
    let out2 = recommend(&input);
    for row in &out2.rows {
        assert!(!row.titles.contains(&TitleId::tmdb(Kind::Movie, 1)));
        assert!(!row.titles.contains(&TitleId::tmdb(Kind::Series, 2)));
    }
}

#[test]
fn top10_is_a_list_not_a_suggestion() {
    let mut input = base_input();
    // Watch movie-1, dislike movie-2, cinema-only movie-3, put movie-4..15 in BOTH top10 and popular_pool.
    let mut chart_ids = Vec::new();
    for num in 1..=12_u64 {
        let mut film = movie(num);
        film.minutes = Some(140); // > 120m so film_tonight does not take them from popular
        if num == 3 {
            film.released = Some("2026-06-01".to_owned());
            film.home_release = None;
            film.has_release_info = true;
        }
        chart_ids.push(film.id.clone());
        input.popular_pool.push(film.id.clone());
        input.titles.insert(film.id.clone(), film);
    }
    input.movies.push(watch_movie(1, 1));
    input.disliked.insert(TitleId::tmdb(Kind::Movie, 2), NOW_MS);
    input.chart_list = Some(ChartList {
        list: "netflix".to_owned(),
        country: "NL".to_owned(),
        titles: chart_ids,
    });

    let out = recommend(&input);
    let top10 = find_row(&out.rows, "top10").expect("top10 present");
    assert_eq!(top10.key, RowKey::TopInCountry);
    assert_eq!(
        top10.values.get("list").map(String::as_str),
        Some("netflix")
    );
    assert_eq!(top10.values.get("country").map(String::as_str), Some("NL"));
    // Watched stays in top10; disliked & cinema-only are removed.
    assert!(top10.titles.contains(&TitleId::tmdb(Kind::Movie, 1)));
    assert!(!top10.titles.contains(&TitleId::tmdb(Kind::Movie, 2)));
    assert!(!top10.titles.contains(&TitleId::tmdb(Kind::Movie, 3)));
    assert_eq!(top10.titles.len(), 10);

    // Titles in top10 are NOT taken away from `popular`.
    let popular = find_row(&out.rows, "popular").expect("popular still present");
    assert!(popular.titles.contains(&TitleId::tmdb(Kind::Movie, 4)));

    // Fewer than 8 titles -> top10 skipped.
    let mut short_chart = input;
    short_chart.chart_list = Some(ChartList {
        list: "netflix".to_owned(),
        country: "NL".to_owned(),
        titles: (4..=10)
            .map(|num| TitleId::tmdb(Kind::Movie, num))
            .collect(), // 7 titles
    });
    assert!(find_row(&recommend(&short_chart).rows, "top10").is_none());
}

fn build_full_page_fixture(seed_count: usize) -> Input {
    let mut input = base_input();
    input.config.scoring.jitter_amplitude = 0.0;
    input.config.shelves.jitter_amplitude = 0.0;

    // One active Continue Watching movie (in progress, 40%).
    let cw_movie = movie(99_000);
    input.titles.insert(cw_movie.id.clone(), cw_movie);
    input.movies.push(WatchMovie {
        title: TitleId::tmdb(Kind::Movie, 99_000),
        is_finished: false,
        play_count: 0,
        position_ms: 40 * 60_000,
        duration_ms: 100 * 60_000,
        at: 0.4,
        last_ms: NOW_MS - DAY_MS,
    });

    // Watched seeds with distinct recommendations so `for_you` and up to 3 `because-` rows all fill.
    let mut next_id = 10_000_u64;
    for s_idx in 0..seed_count {
        let seed_num = 1 + u64::try_from(s_idx).unwrap_or(0);
        let days_ago = 1 + i64::try_from(s_idx).unwrap_or(0);
        let mut seed_m = movie(seed_num);
        seed_m.genres = vec!["drama".to_owned(), "thriller".to_owned()];
        input.titles.insert(seed_m.id.clone(), seed_m);
        input.movies.push(watch_movie(seed_num, days_ago));

        let mut recs = Vec::new();
        for rank in 1..=20 {
            let mut rec = movie(next_id);
            next_id += 1;
            rec.vote_count = 3000;
            rec.vote_average = 8.0;
            rec.popularity = 80.0;
            rec.minutes = Some(100);
            recs.push(SeedListEntry {
                id: rec.id.clone(),
                rank,
                from_similar: false,
            });
            input.titles.insert(rec.id.clone(), rec);
        }
        input
            .seed_lists
            .insert(TitleId::tmdb(Kind::Movie, seed_num), recs);
    }

    // Fillers & popular pool.
    for _ in 0..25 {
        let mut film = movie(next_id);
        next_id += 1;
        film.minutes = Some(105);
        input.movie_general_fillers.push(film.id.clone());
        input.titles.insert(film.id.clone(), film);
    }
    for _ in 0..25 {
        let show = series(next_id);
        next_id += 1;
        input.series_general_fillers.push(show.id.clone());
        input.titles.insert(show.id.clone(), show);
    }
    for _ in 0..25 {
        let film = movie(next_id);
        next_id += 1;
        input.popular_pool.push(film.id.clone());
        input.titles.insert(film.id.clone(), film);
    }

    // Chart top10.
    let mut chart_ids = Vec::new();
    for _ in 0..10 {
        let film = movie(next_id);
        next_id += 1;
        chart_ids.push(film.id.clone());
        input.titles.insert(film.id.clone(), film);
    }
    input.chart_list = Some(ChartList {
        list: "netflix".to_owned(),
        country: "NL".to_owned(),
        titles: chart_ids,
    });

    // Asking pools.
    populate_asking_pools(&mut input);

    // Genre shelves (computed from shelf_genres).
    let chosen_genres = shelf_genres(&input);
    for genre in chosen_genres.liked.iter().chain(&chosen_genres.untried) {
        let mut ids = Vec::new();
        for _ in 0..12 {
            let mut film = movie(next_id);
            next_id += 1;
            film.genres = vec![genre.clone()];
            film.vote_count = 2000;
            film.vote_average = 7.5;
            ids.push(film.id.clone());
            input.titles.insert(film.id.clone(), film);
        }
        input.shelves.push(shelf(
            &format!("genre-{genre}"),
            RowKey::Genre,
            &[("genre", genre.as_str())],
            ids,
        ));
    }

    // All non-genre shelves.
    let mut make_shelf =
        |id: &str, key: RowKey, pairs: &[(&str, &str)], build: &dyn Fn(u64) -> TitleFacts| {
            let mut ids = Vec::new();
            for _ in 0..12 {
                let title = build(next_id);
                next_id += 1;
                ids.push(title.id.clone());
                input.titles.insert(title.id.clone(), title);
            }
            input.shelves.push(shelf(id, key, pairs, ids));
        };
    make_shelf("new", RowKey::NewAtHome, &[], &|num| {
        let mut film = movie(num);
        film.released = Some("2026-04-01".to_owned());
        film.home_release = Some("2026-05-01".to_owned());
        film.vote_count = 80;
        film
    });
    make_shelf(
        "from_country",
        RowKey::FromCountry,
        &[("country", "NL")],
        &|num| {
            let mut film = movie(num);
            film.vote_count = 100;
            film
        },
    );
    make_shelf("short_films", RowKey::ShortFilms, &[], &|num| {
        let mut film = movie(num);
        film.minutes = Some(85);
        film.genres = vec!["drama".to_owned()];
        film.vote_count = 2000;
        film.vote_average = 7.5;
        film
    });
    make_shelf("true_story", RowKey::TrueStory, &[], &|num| {
        let mut film = movie(num);
        film.vote_count = 2000;
        film.vote_average = 7.5;
        film
    });
    make_shelf("short_series", RowKey::ShortSeries, &[], &|num| {
        let mut show = series(num);
        show.vote_count = 400;
        show
    });
    make_shelf("classics", RowKey::Classics, &[], &|num| {
        let mut film = movie(num);
        film.released = Some("1992-01-01".to_owned());
        film.home_release = Some("1993-01-01".to_owned());
        film.vote_count = 10_000;
        film.vote_average = 8.1;
        film
    });

    input
}

#[test]
fn page_order_matches_spec_and_caps_at_18_rows_after_continue() {
    // With 3 finished seeds + 1 active CW movie = 4 counting titles -> 2 because rows, which_liked is EARLY (< 5).
    let input4 = build_full_page_fixture(3);
    let out4 = recommend(&input4);
    let keys4: Vec<RowKey> = out4.rows.iter().map(|row| row.key).collect();
    assert_eq!(
        keys4,
        vec![
            RowKey::ContinueWatching,
            RowKey::ForYou,
            RowKey::WhichLiked,
            RowKey::BecauseYouWatched,
            RowKey::TopInCountry,
            RowKey::MovieTonight,
            RowKey::SeriesToStart,
            RowKey::BecauseYouWatched,
            RowKey::StreamingInCountry,
            RowKey::Genre, // 1st liked genre
            RowKey::NewAtHome,
            RowKey::Genre, // 1st untried genre
            RowKey::FromCountry,
            RowKey::ShortFilms,
            RowKey::Genre, // 2nd liked genre
            RowKey::TrueStory,
            RowKey::Genre, // 2nd untried genre
            RowKey::ShortSeries,
            RowKey::Classics,
        ]
    );
    assert_eq!(out4.rows.len() - 1, 18);

    // 9 finished seeds (+1 CW = 10 counting titles) -> 3 because rows, which_liked AFTER `new`,
    // capped at 18 rows after `continue` (so `classics` is dropped by the 18-row cap).
    let input10 = build_full_page_fixture(9);
    let out10 = recommend(&input10);
    let keys10: Vec<RowKey> = out10.rows.iter().map(|row| row.key).collect();
    assert_eq!(
        keys10,
        vec![
            RowKey::ContinueWatching,
            RowKey::ForYou,
            RowKey::BecauseYouWatched, // 1st
            RowKey::TopInCountry,
            RowKey::MovieTonight,
            RowKey::SeriesToStart,
            RowKey::BecauseYouWatched, // 2nd
            RowKey::StreamingInCountry,
            RowKey::Genre, // 1st liked genre
            RowKey::NewAtHome,
            RowKey::WhichLiked, // after `new` once >= 5 counting titles
            RowKey::Genre,      // 1st untried genre
            RowKey::FromCountry,
            RowKey::ShortFilms,
            RowKey::BecauseYouWatched, // 3rd
            RowKey::Genre,             // 2nd liked genre
            RowKey::TrueStory,
            RowKey::Genre, // 2nd untried genre
            RowKey::ShortSeries,
        ]
    );
    assert_eq!(out10.rows.len() - 1, 18);
    assert!(
        out10
            .why
            .skipped_rows
            .iter()
            .any(|skipped| skipped.id == "classics" && skipped.reason == "max_rows_after_continue")
    );

    // 20 finished seeds -> `which_liked` is gone, so all 18 rows including `classics` fit!
    let input20 = build_full_page_fixture(20);
    let out20 = recommend(&input20);
    let keys20: Vec<RowKey> = out20.rows.iter().map(|row| row.key).collect();
    assert!(!keys20.contains(&RowKey::WhichLiked));
    assert_eq!(keys20.last(), Some(&RowKey::Classics));
    assert_eq!(out20.rows.len() - 1, 18);
}

#[test]
fn new_config_sections_validate() {
    let base = RecommenderConfig::from_toml_overlay(DEFAULT_TOML).expect("default config valid");
    assert_eq!(base.rows.because_max_rows, 3);
    assert_eq!(base.rows.because_second_row_min_seeds, 4);
    assert_eq!(base.rows.because_third_row_min_seeds, 8);
    assert_eq!(base.rows.max_rows_after_continue, 18);

    let bad_weights = DEFAULT_TOML.replace("weight_quality = 0.45", "weight_quality = 0.80");
    assert!(RecommenderConfig::from_toml_overlay(&bad_weights).is_err());

    let bad_asking = DEFAULT_TOML.replace("country_count = 3", "country_count = 20");
    assert!(RecommenderConfig::from_toml_overlay(&bad_asking).is_err());

    let bad_chart = DEFAULT_TOML.replace("min_titles = 8", "min_titles = 0");
    assert!(RecommenderConfig::from_toml_overlay(&bad_chart).is_err());
}
