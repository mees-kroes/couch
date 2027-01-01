//! Specification tests for recommender v1: watch definitions, seed weights, scoring, hard filters,
//! page assembly, Continue watching, hero selection, watchlist, and cold-start rules.
//! Each test is named after its section/paragraph (`s3_1_...`, `s3_2_...`, ...).
use std::collections::{BTreeMap, BTreeSet};

use recommender::{
    CinemaOnly, DAY_MS, Date, EpisodeAir, FailedPlay, Hero, HeroFrom, HeroShown, Input, Kind,
    MINUTE_MS, ROW_EXTENDED_MAX, RecommenderConfig, RowKey, SavedItem, SeasonInfo, SeedListEntry,
    TitleFacts, TitleId, WatchEpisode, WatchMovie, compute_seeds, first_pass_candidates, genres,
    history, is_movie_finished, is_real_start, recommend,
};

const TODAY: &str = "2026-12-29";

fn today_ms() -> i64 {
    Date::parse(TODAY)
        .unwrap_or(Date {
            year: 2026,
            month: 12,
            day: 29,
        })
        .to_unix_ms()
        + 12 * 3_600_000
}

fn days_ago(days: i64) -> i64 {
    today_ms() - days * DAY_MS
}

fn base_input() -> Input {
    Input {
        profile_id: "profile-a".to_owned(),
        country: "NL".to_owned(),
        today: TODAY.to_owned(),
        now_ms: today_ms(),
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

fn movie_facts(num: u64) -> TitleFacts {
    TitleFacts {
        id: TitleId::tmdb(Kind::Movie, num),
        kind: Kind::Movie,
        name: format!("Film {num}"),
        released: Some("2020-06-01".to_owned()),
        home_release: Some("2020-09-01".to_owned()),
        has_release_info: true,
        status: Some("Released".to_owned()),
        minutes: Some(110),
        collection: None,
        genres: vec!["drama".to_owned()],
        directors: Vec::new(),
        vote_average: 7.6,
        vote_count: 1500,
        popularity: 40.0 + (num % 20) as f64,
        adult: false,
        has_poster: true,
        has_backdrop: true,
        has_country_provider: Some(true),
        seasons: Vec::new(),
        aired_episodes: Vec::new(),
    }
}

fn series_facts(num: u64, season_sizes: &[u32]) -> TitleFacts {
    let mut seasons = Vec::new();
    let mut aired = Vec::new();
    for (idx, &count) in season_sizes.iter().enumerate() {
        let season_num = u32::try_from(idx + 1).unwrap_or(1);
        seasons.push(SeasonInfo {
            number: season_num,
            aired_episodes: count,
            total_episodes: count,
        });
        for episode in 1..=count {
            aired.push(EpisodeAir {
                season: season_num,
                episode,
                air_date: Some("2024-01-01".to_owned()),
                minutes: Some(45),
            });
        }
    }
    TitleFacts {
        id: TitleId::tmdb(Kind::Series, num),
        kind: Kind::Series,
        name: format!("Show {num}"),
        released: Some("2024-01-01".to_owned()),
        home_release: Some("2024-01-01".to_owned()),
        has_release_info: true,
        status: Some("Returning Series".to_owned()),
        minutes: Some(45),
        collection: None,
        genres: vec!["crime".to_owned()],
        directors: Vec::new(),
        vote_average: 7.8,
        vote_count: 1200,
        popularity: 50.0 + (num % 20) as f64,
        adult: false,
        has_poster: true,
        has_backdrop: true,
        has_country_provider: Some(true),
        seasons,
        aired_episodes: aired,
    }
}

fn frac_ms(at: f64, duration_ms: u64) -> u64 {
    let clamped = at.clamp(0.0, 1.0);
    let scaled = (clamped * 10_000.0).round();
    let basis = u64::from(
        (0..=10_000_u32)
            .min_by(|lhs, rhs| {
                (f64::from(*lhs) - scaled)
                    .abs()
                    .total_cmp(&(f64::from(*rhs) - scaled).abs())
            })
            .unwrap_or(0),
    );
    (duration_ms.saturating_mul(basis) + 5_000) / 10_000
}

fn watch_movie(num: u64, at: f64, minutes: u32, days: i64, finished: bool) -> WatchMovie {
    let duration_ms = u64::from(minutes) * MINUTE_MS;
    let position_ms = if finished && at == 0.0 {
        0
    } else {
        frac_ms(at, duration_ms)
    };
    WatchMovie {
        title: TitleId::tmdb(Kind::Movie, num),
        is_finished: finished,
        play_count: u32::from(finished),
        position_ms,
        duration_ms,
        at,
        last_ms: days_ago(days),
    }
}

fn watch_ep(
    num: u64,
    season: u32,
    episode: u32,
    at: f64,
    minutes: u32,
    days: i64,
    finished: bool,
) -> WatchEpisode {
    let duration_ms = u64::from(minutes) * MINUTE_MS;
    let position_ms = if finished && at == 0.0 {
        0
    } else {
        frac_ms(at, duration_ms)
    };
    WatchEpisode {
        title: TitleId::tmdb(Kind::Series, num),
        season,
        episode,
        is_finished: finished,
        play_count: u32::from(finished),
        position_ms,
        duration_ms,
        at,
        last_ms: days_ago(days),
    }
}

fn approx(actual: f64, expected: f64, tol: f64) {
    assert!(
        (actual - expected).abs() <= tol,
        "expected {expected} (+/- {tol}), got {actual}"
    );
}

fn seed_weight_of(input: &Input, id: &TitleId) -> f64 {
    let (active, ignored) = compute_seeds(input);
    if let Some(found) = active.iter().find(|seed| &seed.id == id) {
        return found.final_weight;
    }
    if let Some(found) = ignored.iter().find(|entry| &entry.id == id) {
        return found.final_weight;
    }
    0.0
}

// --- Config tests ------------------------------------------------------------

#[test]
fn config_default_toml_parses_validates_and_partial_override_works() {
    let cfg = RecommenderConfig::from_builtin().unwrap();
    approx(cfg.scoring.weight_support, 0.55, 1e-9);
    approx(cfg.scoring.weight_quality, 0.30, 1e-9);
    approx(cfg.scoring.weight_freshness, 0.10, 1e-9);
    approx(cfg.scoring.weight_popularity, 0.05, 1e-9);
    approx(cfg.seeds.saved_seed_weight, 0.0, 1e-9);
    assert_eq!(cfg.availability.cinema_only, CinemaOnly::Hide);
    assert_eq!(cfg.rows.few_seeds_max, 3);
    approx(cfg.rows.few_seeds_personal_share, 0.50, 1e-9);
    approx(cfg.rows.short_series_boost, 1.10, 1e-9);

    let overlay = RecommenderConfig::from_toml_overlay(
        r"
        [seeds]
        saved_seed_weight = 0.25
        [availability]
        cinema_only = 0.5
        ",
    )
    .unwrap();
    approx(overlay.seeds.saved_seed_weight, 0.25, 1e-9);
    assert_eq!(
        overlay.availability.cinema_only,
        CinemaOnly::Multiplier(0.5)
    );
    // Unmentioned values keep defaults.
    approx(overlay.scoring.weight_support, 0.55, 1e-9);
    assert_eq!(overlay.continue_watching.movie_idle_days, 30);
    assert_eq!(overlay.continue_watching.series_idle_days, 60);
}

#[test]
fn config_unknown_key_or_impossible_value_returns_clear_error() {
    let unknown = RecommenderConfig::from_toml_overlay("[seeds]\nmade_up_knob = 1.0\n");
    assert!(unknown.is_err());
    assert!(unknown.unwrap_err().contains("made_up_knob"));

    let bad_cinema =
        RecommenderConfig::from_toml_overlay("[availability]\ncinema_only = \"show\"\n");
    assert!(bad_cinema.is_err());

    let negative_weight =
        RecommenderConfig::from_toml_overlay("[scoring]\nweight_support = -0.1\n");
    assert!(negative_weight.is_err());

    let inverted_bands = RecommenderConfig::from_toml_overlay(
        "[seeds]\nmovie_low_progress_max = 0.6\nmovie_mid_progress_max = 0.5\n",
    );
    assert!(inverted_bands.is_err());

    let zero_half_life =
        RecommenderConfig::from_toml_overlay("[seeds]\nrecency_half_life_days = 0.0\n");
    assert!(zero_half_life.is_err());
}

// --- Watch Definitions -------------------------------------------------------

#[test]
fn s3_1_real_start_is_min_of_10_minutes_and_40_percent() {
    let cfg = RecommenderConfig::from_builtin().unwrap();
    // 148-min movie: min(10m, 59.2m) = 10m. 3 min (2%) is barely started; 10 min is real start.
    assert!(!is_real_start(
        3 * MINUTE_MS,
        148 * MINUTE_MS,
        0.02,
        Some(148),
        false,
        &cfg
    ));
    assert!(!is_real_start(
        9 * MINUTE_MS + 59_000,
        148 * MINUTE_MS,
        0.067,
        Some(148),
        false,
        &cfg
    ));
    assert!(is_real_start(
        10 * MINUTE_MS,
        148 * MINUTE_MS,
        0.068,
        Some(148),
        false,
        &cfg
    ));

    // 11-min episode: min(10m, 4.4m) = 4.4m. 2 min is barely started; 4.5 min is real start.
    assert!(!is_real_start(
        2 * MINUTE_MS,
        11 * MINUTE_MS,
        0.18,
        Some(11),
        false,
        &cfg
    ));
    assert!(is_real_start(
        270_000,
        11 * MINUTE_MS,
        0.41,
        Some(11),
        false,
        &cfg
    ));

    // Marked watched (played=true) with position 0 is a real start and finished.
    assert!(is_real_start(
        0,
        100 * MINUTE_MS,
        0.0,
        Some(100),
        true,
        &cfg
    ));
}

#[test]
fn s3_1_finished_movie_is_90_percent_or_95_percent_under_60_minutes() {
    let cfg = RecommenderConfig::from_builtin().unwrap();
    assert!(!is_movie_finished(
        &watch_movie(1, 0.89, 100, 1, false),
        Some(100),
        &cfg
    ));
    assert!(is_movie_finished(
        &watch_movie(1, 0.90, 100, 1, false),
        Some(100),
        &cfg
    ));
    // Short movie (< 60 min) needs 95%.
    assert!(!is_movie_finished(
        &watch_movie(2, 0.92, 45, 1, false),
        Some(45),
        &cfg
    ));
    assert!(is_movie_finished(
        &watch_movie(2, 0.95, 45, 1, false),
        Some(45),
        &cfg
    ));
    // Exactly 60 min uses 90%.
    assert!(is_movie_finished(
        &watch_movie(3, 0.90, 60, 1, false),
        Some(60),
        &cfg
    ));
    // Explicitly played with position 0 counts as finished.
    assert!(is_movie_finished(
        &watch_movie(4, 0.0, 100, 1, true),
        Some(100),
        &cfg
    ));
}

#[test]
fn s3_1_completed_episode_at_85_percent_or_when_next_episode_really_started() {
    let mut input = base_input();
    input
        .titles
        .insert(TitleId::tmdb(Kind::Series, 10), series_facts(10, &[8]));
    // E1 at 85% (completed), E2 at 70% + E3 really started at 25% -> E2 counts as completed!
    // Total 2 completed episodes -> weight 0.20.
    input.episodes = vec![
        watch_ep(10, 1, 1, 0.85, 45, 1, false),
        watch_ep(10, 1, 2, 0.70, 45, 1, false),
        watch_ep(10, 1, 3, 0.25, 45, 0, false),
    ];
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Series, 10)),
        0.20,
        0.01,
    );

    // If E3 is only BARELY started (2%), E2 is NOT completed -> only 1 completed episode -> weight 0.
    input.episodes[2] = watch_ep(10, 1, 3, 0.02, 45, 0, false);
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Series, 10)),
        0.0,
        1e-9,
    );
}

// --- Taste Weight Tables & Modifiers -----------------------------------------

#[test]
fn s3_2_movie_table_all_progress_bands_active_and_abandoned() {
    let mut input = base_input();
    for num in 1..=10 {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, num), movie_facts(num));
    }
    // Today (0 days) so recency factor = 1.0 for active tests; 15 days for abandoned tests.
    let decay_15 = 0.5_f64.powf(15.0 / 120.0);
    input.movies = vec![
        watch_movie(1, 0.02, 148, 0, false),  // < real start -> 0
        watch_movie(2, 0.15, 110, 0, false), // real start..25% active -> 0.10 (below 0.20 min_weight)
        watch_movie(3, 0.15, 110, 15, false), // real start..25% abandoned -> 0
        watch_movie(4, 0.30, 110, 0, false), // 25..50% active -> 0.30
        watch_movie(5, 0.30, 110, 15, false), // 25..50% abandoned -> 0
        watch_movie(6, 0.55, 110, 0, false), // 50..80% active -> 0.60
        watch_movie(7, 0.55, 110, 15, false), // 50..80% abandoned -> 0.40 * decay_15
        watch_movie(8, 0.85, 110, 0, false), // >= 80% active -> 1.0
        watch_movie(9, 0.85, 110, 15, false), // >= 80% abandoned -> 1.0 * decay_15
        watch_movie(10, 0.0, 110, 0, true),  // finished (played=true, pos=0) -> 1.0
    ];

    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 1)),
        0.0,
        1e-9,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 2)),
        0.10,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 3)),
        0.0,
        1e-9,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 4)),
        0.30,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 5)),
        0.0,
        1e-9,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 6)),
        0.60,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 7)),
        0.40 * decay_15,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 8)),
        1.0,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 9)),
        1.0 * decay_15,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 10)),
        1.0,
        1e-3,
    );

    let (active, _) = compute_seeds(&input);
    let active_ids: BTreeSet<TitleId> = active.iter().map(|seed| seed.id.clone()).collect();
    assert!(!active_ids.contains(&TitleId::tmdb(Kind::Movie, 1)));
    assert!(!active_ids.contains(&TitleId::tmdb(Kind::Movie, 2))); // 0.10 < 0.20
    assert!(!active_ids.contains(&TitleId::tmdb(Kind::Movie, 5)));
    assert!(active_ids.contains(&TitleId::tmdb(Kind::Movie, 4)));
    assert!(active_ids.contains(&TitleId::tmdb(Kind::Movie, 6)));
    assert!(active_ids.contains(&TitleId::tmdb(Kind::Movie, 7)));
    assert!(active_ids.contains(&TitleId::tmdb(Kind::Movie, 10)));
}

#[test]
fn s3_2_movie_rewatch_multiplies_by_1_3_capped_and_barely_started_second_play_does_not() {
    let mut input = base_input();
    for num in 1..=3 {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, num), movie_facts(num));
    }
    // Movie 1: playCount = 2 -> 1.3
    let mut mov1 = watch_movie(1, 0.0, 110, 0, true);
    mov1.play_count = 2;
    // Movie 2: played = true + second real start at 30% -> 1.3
    let mut mov2 = watch_movie(2, 0.30, 110, 0, true);
    mov2.play_count = 1;
    // Movie 3: played = true + barely started second play at 2% -> stays 1.0
    let mut mov3 = watch_movie(3, 0.02, 110, 0, true);
    mov3.play_count = 1;
    input.movies = vec![mov1, mov2, mov3];

    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 1)),
        1.3,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 2)),
        1.3,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 3)),
        1.0,
        1e-3,
    );
}

#[test]
fn s3_2_series_table_episode_bands_full_season_second_season_binge_and_abandoned() {
    let mut input = base_input();
    // Show 1: 1 episode (pilot only) -> 0
    input
        .titles
        .insert(TitleId::tmdb(Kind::Series, 1), series_facts(1, &[10]));
    input.episodes.push(watch_ep(1, 1, 1, 0.0, 45, 0, true));

    // Show 2: 2 episodes -> 0.20 (same day, so no binge bonus)
    input
        .titles
        .insert(TitleId::tmdb(Kind::Series, 2), series_facts(2, &[10]));
    for episode in 1..=2 {
        input
            .episodes
            .push(watch_ep(2, 1, episode, 0.0, 45, 0, true));
    }

    // Show 3: 4 episodes (same day) -> 0.50
    input
        .titles
        .insert(TitleId::tmdb(Kind::Series, 3), series_facts(3, &[10]));
    for episode in 1..=4 {
        input
            .episodes
            .push(watch_ep(3, 1, episode, 0.0, 45, 0, true));
    }

    // Show 4: 7 episodes (same day) -> 0.75
    input
        .titles
        .insert(TitleId::tmdb(Kind::Series, 4), series_facts(4, &[23]));
    for episode in 1..=7 {
        input
            .episodes
            .push(watch_ep(4, 1, episode, 0.0, 45, 0, true));
    }

    // Show 5: 9 episodes (same day) -> 0.90
    input
        .titles
        .insert(TitleId::tmdb(Kind::Series, 5), series_facts(5, &[12]));
    for episode in 1..=9 {
        input
            .episodes
            .push(watch_ep(5, 1, episode, 0.0, 45, 0, true));
    }

    // Show 6: 4-episode miniseries, full season completed (same day) -> 0.90
    input
        .titles
        .insert(TitleId::tmdb(Kind::Series, 6), series_facts(6, &[4]));
    for episode in 1..=4 {
        input
            .episodes
            .push(watch_ep(6, 1, episode, 0.0, 45, 0, true));
    }

    // Show 7: S1 (4 eps) + started S2E1 (real start 30%, same day) -> 1.0
    input
        .titles
        .insert(TitleId::tmdb(Kind::Series, 7), series_facts(7, &[4, 4]));
    for episode in 1..=4 {
        input
            .episodes
            .push(watch_ep(7, 1, episode, 0.0, 45, 0, true));
    }
    input.episodes.push(watch_ep(7, 2, 1, 0.30, 45, 0, false));

    // Show 8: 7 episodes over 3 days within 7 days -> 0.75 * 1.15 = 0.8625
    input
        .titles
        .insert(TitleId::tmdb(Kind::Series, 8), series_facts(8, &[23]));
    for (episode, day) in [(1, 2), (2, 2), (3, 1), (4, 1), (5, 0), (6, 0), (7, 0)] {
        input
            .episodes
            .push(watch_ep(8, 1, episode, 0.0, 45, day, true));
    }

    // Show 9: 2 episodes watched 61 days ago -> abandoned (< 3 eps, > 60 days) -> 0
    input
        .titles
        .insert(TitleId::tmdb(Kind::Series, 9), series_facts(9, &[10]));
    input.episodes.push(watch_ep(9, 1, 1, 0.0, 45, 62, true));
    input.episodes.push(watch_ep(9, 1, 2, 0.0, 45, 61, true));

    // Show 10: S1 (4 eps) + BARELY started S2E1 (2%) -> stays 0.90 (full S1), NOT 1.0!
    input
        .titles
        .insert(TitleId::tmdb(Kind::Series, 10), series_facts(10, &[4, 4]));
    for episode in 1..=4 {
        input
            .episodes
            .push(watch_ep(10, 1, episode, 0.0, 45, 0, true));
    }
    input.episodes.push(watch_ep(10, 2, 1, 0.02, 45, 0, false));

    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Series, 1)),
        0.0,
        1e-9,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Series, 2)),
        0.20,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Series, 3)),
        0.50,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Series, 4)),
        0.75,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Series, 5)),
        0.90,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Series, 6)),
        0.90,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Series, 7)),
        1.0,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Series, 8)),
        0.75 * 1.15,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Series, 9)),
        0.0,
        1e-9,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Series, 10)),
        0.90,
        1e-3,
    );
}

#[test]
fn s3_2_recency_decay_and_weight_floor_of_0_25() {
    let mut input = base_input();
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 1), movie_facts(1));
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 2), movie_facts(2));
    input
        .titles
        .insert(TitleId::tmdb(Kind::Series, 3), series_facts(3, &[10]));
    input
        .titles
        .insert(TitleId::tmdb(Kind::Series, 4), series_facts(4, &[10]));

    // Movie 1: finished 120 days ago -> 1.0 * 0.5 = 0.50.
    input.movies.push(watch_movie(1, 0.0, 110, 120, true));
    // Movie 2: finished 1000 days ago -> weight floored at 0.25 (floor holds for weight, not factor).
    input.movies.push(watch_movie(2, 0.0, 110, 1000, true));
    // Series 3: 5 episodes (table weight 0.75), 1000 days ago -> floored at 0.25.
    for episode in 1..=5 {
        input
            .episodes
            .push(watch_ep(3, 1, episode, 0.0, 45, 1000, true));
    }
    // Series 4: 4 episodes (table weight 0.50 < 0.75), 1000 days ago -> NO floor, drops below 0.01.
    for episode in 1..=4 {
        input
            .episodes
            .push(watch_ep(4, 1, episode, 0.0, 45, 1000, true));
    }

    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 1)),
        0.50,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 2)),
        0.25,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Series, 3)),
        0.25,
        1e-3,
    );
    assert!(seed_weight_of(&input, &TitleId::tmdb(Kind::Series, 4)) < 0.01);
}

#[test]
fn s3_2_saved_seed_weight_default_zero_and_configurable_with_linear_decay() {
    let mut input = base_input();
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 1), movie_facts(1));
    input.saved.push(SavedItem {
        title: TitleId::tmdb(Kind::Movie, 1),
        saved_at_ms: Some(days_ago(30)),
    });
    // Default saved_seed_weight = 0.0 -> not a seed.
    assert!(compute_seeds(&input).0.is_empty());

    // Configured to 0.25 -> at 30/60 days, decays linearly to 0.125 (< 0.20); at 0 days -> 0.25 (>= 0.20).
    input.config.seeds.saved_seed_weight = 0.25;
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 1)),
        0.125,
        1e-3,
    );
    input.saved[0].saved_at_ms = Some(days_ago(0));
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 1)),
        0.25,
        1e-3,
    );
    let (active, _) = compute_seeds(&input);
    assert_eq!(active.len(), 1);
    assert!(active[0].is_saved_only);
}

#[test]
fn s3_2_non_tmdb_aio_title_is_never_a_seed() {
    let mut input = base_input();
    let aio_id = TitleId::raw("aio-0123456789abcdef0123456789abcdef");
    let mut facts = movie_facts(1);
    facts.id = aio_id.clone();
    input.titles.insert(aio_id.clone(), facts);
    input.movies.push(WatchMovie {
        title: aio_id.clone(),
        is_finished: true,
        play_count: 2,
        position_ms: 0,
        duration_ms: 100 * MINUTE_MS,
        at: 0.0,
        last_ms: days_ago(0),
    });
    let (active, ignored) = compute_seeds(&input);
    assert!(active.is_empty());
    assert!(
        ignored
            .iter()
            .any(|entry| entry.id == aio_id && entry.reason == "not_tmdb")
    );
}

// --- Candidates, Collections, IDs, Genres ------------------------------------

#[test]
fn s3_3_top_15_seeds_cap_and_movie_series_id_collision_safety() {
    let mut input = base_input();
    // Watch 20 movies spaced 5 days apart; only top 15 by weight become active seeds.
    for num in 1..=20 {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, num), movie_facts(num));
        input
            .movies
            .push(watch_movie(num, 0.0, 110, (num * 5).cast_signed(), true));
    }
    // Also add series-603 and movie-603 (same TMDB number, different kinds!).
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 603), movie_facts(603));
    input
        .titles
        .insert(TitleId::tmdb(Kind::Series, 603), series_facts(603, &[10]));
    input.movies.push(watch_movie(603, 0.0, 110, 0, true));
    for episode in 1..=9 {
        input
            .episodes
            .push(watch_ep(603, 1, episode, 0.0, 45, 0, true));
    }
    let (active, ignored) = compute_seeds(&input);
    assert_eq!(active.len(), 15);
    assert!(
        active
            .iter()
            .any(|seed| seed.id == TitleId::tmdb(Kind::Movie, 603))
    );
    assert!(
        active
            .iter()
            .any(|seed| seed.id == TitleId::tmdb(Kind::Series, 603))
    );
    assert!(ignored.iter().any(|entry| entry.reason == "outside_top_15"));
}

#[test]
fn s3_3_movie_and_tv_genres_are_mapped_separately() {
    // TV-specific TMDB genre IDs: 10759, 10762, 10763, 10764, 10765, 10766, 10767, 10768.
    assert_eq!(
        genres::keys_for(Kind::Series, [10759]),
        ["action", "adventure"]
    );
    assert_eq!(genres::keys_for(Kind::Series, [10762]), ["kids"]);
    assert_eq!(genres::keys_for(Kind::Series, [10763]), ["news"]);
    assert_eq!(genres::keys_for(Kind::Series, [10764]), ["reality"]);
    assert_eq!(
        genres::keys_for(Kind::Series, [10765]),
        ["sci-fi", "fantasy"]
    );
    assert_eq!(genres::keys_for(Kind::Series, [10766]), ["soap"]);
    assert_eq!(genres::keys_for(Kind::Series, [10767]), ["talk"]);
    assert_eq!(genres::keys_for(Kind::Series, [10768]), ["war"]);

    // TV-only genre IDs must NOT match in the movie genre map, and movie-only IDs must NOT match TV.
    assert!(genres::keys_for(Kind::Movie, [10759, 10762, 10765, 10768]).is_empty());
    assert!(genres::keys_for(Kind::Series, [28, 12, 878, 53, 10752]).is_empty());
    assert_eq!(genres::tmdb_id_for(Kind::Movie, "action"), Some(28));
    assert_eq!(genres::tmdb_id_for(Kind::Series, "action"), Some(10759));
    assert_eq!(genres::tmdb_id_for(Kind::Movie, "sci-fi"), Some(878));
    assert_eq!(genres::tmdb_id_for(Kind::Series, "sci-fi"), Some(10765));
}

#[test]
fn s3_3_collection_logic_only_next_unwatched_if_seed_at_least_0_6() {
    let mut input = base_input();
    input.config.scoring.jitter_amplitude = 0.0;
    // Collection 999 has parts 101 (2015), 102 (2017), 103 (2019), 104 (2021).
    let parts = [
        (101, "2015-01-01"),
        (102, "2017-01-01"),
        (103, "2019-01-01"),
        (104, "2021-01-01"),
    ];
    let mut col_ids = Vec::new();
    for (num, date) in parts {
        let mut facts = movie_facts(num);
        facts.collection = Some(999);
        facts.released = Some(date.to_owned());
        facts.home_release = Some(date.to_owned());
        input.titles.insert(facts.id.clone(), facts);
        col_ids.push(TitleId::tmdb(Kind::Movie, num));
    }
    input.collections.insert(999, col_ids);

    // Extra standalone candidates so For you passes the 8-title gate.
    let mut rec_list = vec![
        SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 102),
            rank: 1,
            from_similar: false,
        },
        SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 103),
            rank: 2,
            from_similar: false,
        },
        SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 104),
            rank: 3,
            from_similar: false,
        },
    ];
    for num in 200..215 {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, num), movie_facts(num));
        rec_list.push(SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, num),
            rank: usize::try_from(num - 196).unwrap(),
            from_similar: false,
        });
    }
    input
        .seed_lists
        .insert(TitleId::tmdb(Kind::Movie, 101), rec_list);

    // Case 1: Watched part 101 finished (weight 1.0 >= 0.6) -> ONLY 102 is eligible; 103 & 104 removed!
    input.movies = vec![watch_movie(101, 0.0, 110, 0, true)];
    let out = recommend(&input);
    let for_you = out
        .rows
        .iter()
        .find(|row| row.key == RowKey::ForYou)
        .unwrap();
    assert!(for_you.titles.contains(&TitleId::tmdb(Kind::Movie, 102)));
    assert!(!for_you.titles.contains(&TitleId::tmdb(Kind::Movie, 103)));
    assert!(!for_you.titles.contains(&TitleId::tmdb(Kind::Movie, 104)));

    // Case 2: Watched part 101 only to 30% active (weight 0.3 < 0.6) -> ALL of 102, 103, 104 removed!
    input.movies = vec![watch_movie(101, 0.30, 110, 0, false)];
    let out_weak = recommend(&input);
    for row in out_weak
        .rows
        .iter()
        .filter(|row| row.key != RowKey::ContinueWatching)
    {
        assert!(!row.titles.contains(&TitleId::tmdb(Kind::Movie, 102)));
        assert!(!row.titles.contains(&TitleId::tmdb(Kind::Movie, 103)));
        assert!(!row.titles.contains(&TitleId::tmdb(Kind::Movie, 104)));
    }
}

// --- Scoring, Availability, Jitter -------------------------------------------

#[test]
fn s3_4_support_rank_factors_similar_half_overlap_cap_and_saturation() {
    let mut input = base_input();
    input.config.scoring.jitter_amplitude = 0.0;
    // 5 finished seeds (weight 1.0 each) so we can test rank bands, similar 0.5x, and 1.75x cap.
    for seed in 1..=5 {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, seed), movie_facts(seed));
        input.movies.push(watch_movie(seed, 0.0, 110, 0, true));
    }
    // Candidate 10: rank 1 in seed 1 -> support = 1.0 -> S = 1.0 / 1.5 = 0.6667
    // Candidate 11: rank 8 in seed 1 -> support = 0.8 -> S = 0.8 / 1.3 = 0.6154
    // Candidate 12: rank 15 in seed 1 -> support = 0.6 -> S = 0.6 / 1.1 = 0.5455
    // Candidate 13: rank 25 in seed 1 -> support = 0.4 -> S = 0.4 / 0.9 = 0.4444
    // Candidate 14: rank 1 from /similar in seed 1 -> support = 0.5 -> S = 0.5 / 1.0 = 0.5000
    // Candidate 15: rank 1 in all 5 seeds -> raw 5.0 * cap 1.75 = 8.75 -> S = 8.75 / 9.25 = 0.9459
    for cand in 10..42 {
        let mut facts = movie_facts(cand);
        facts.popularity = 50.0; // equal P
        input.titles.insert(facts.id.clone(), facts);
    }
    let list1 = vec![
        SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 15),
            rank: 1,
            from_similar: false,
        },
        SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 10),
            rank: 2,
            from_similar: false,
        },
        SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 11),
            rank: 8,
            from_similar: false,
        },
        SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 12),
            rank: 15,
            from_similar: false,
        },
        SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 13),
            rank: 25,
            from_similar: false,
        },
        SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 14),
            rank: 1,
            from_similar: true,
        },
    ];
    input
        .seed_lists
        .insert(TitleId::tmdb(Kind::Movie, 1), list1);
    for seed in 2..=5 {
        let base = 20 + (seed - 2) * 3;
        input.seed_lists.insert(
            TitleId::tmdb(Kind::Movie, seed),
            vec![
                SeedListEntry {
                    id: TitleId::tmdb(Kind::Movie, 15),
                    rank: 1,
                    from_similar: false,
                },
                SeedListEntry {
                    id: TitleId::tmdb(Kind::Movie, base),
                    rank: 2,
                    from_similar: false,
                },
                SeedListEntry {
                    id: TitleId::tmdb(Kind::Movie, base + 1),
                    rank: 3,
                    from_similar: false,
                },
                SeedListEntry {
                    id: TitleId::tmdb(Kind::Movie, base + 2),
                    rank: 4,
                    from_similar: false,
                },
            ],
        );
    }

    let out = recommend(&input);
    let fy_why = out
        .why
        .rows
        .iter()
        .find(|row| row.key == RowKey::ForYou)
        .unwrap();
    let s_of = |num: u64| {
        fy_why
            .placed
            .iter()
            .find(|item| item.id == TitleId::tmdb(Kind::Movie, num))
            .unwrap()
            .support
    };
    approx(s_of(15), 8.75 / 9.25, 1e-3);
    approx(s_of(10), 1.0 / 1.5, 1e-3);
    approx(s_of(11), 0.8 / 1.3, 1e-3);
    approx(s_of(12), 0.6 / 1.1, 1e-3);
    approx(s_of(13), 0.4 / 0.9, 1e-3);
    approx(s_of(14), 0.5 / 1.0, 1e-3);
}

#[test]
fn s3_4_quality_freshness_popularity_availability_and_failed_plays() {
    let mut input = base_input();
    input.config.scoring.jitter_amplitude = 0.0;
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 1), movie_facts(1));
    input.movies.push(watch_movie(1, 0.0, 110, 0, true));

    // Seed several candidates with known attributes to check Q, F, availability, failed plays.
    // 10: fresh (6 months ago, F=1.0), NL provider, no theatrical window -> clean baseline.
    let mut m10 = movie_facts(10);
    m10.released = Some("2026-06-01".to_owned());
    m10.home_release = Some("2026-06-01".to_owned());
    // 11: mid-age (24 months ago, F=0.5).
    let mut m11 = movie_facts(11);
    m11.released = Some("2024-12-01".to_owned());
    m11.home_release = Some("2024-12-01".to_owned());
    // 12: theatrical window (< 60 days ago, home release today -> out at home, x0.5 theatrical!).
    let mut m12 = movie_facts(12);
    m12.released = Some("2026-12-01".to_owned());
    m12.home_release = Some("2026-12-20".to_owned());
    // 13: no country provider -> x0.8.
    let mut m13 = movie_facts(13);
    m13.has_country_provider = Some(false);
    // 14: 1 failed play 10 days ago -> HIDDEN (< 30d).
    let m14 = movie_facts(14);
    // 15: 1 failed play 45 days ago -> visible, x0.6.
    let m15 = movie_facts(15);
    // 16: 2 failed plays 100 days ago -> HIDDEN (< 180d).
    let m16 = movie_facts(16);
    // 17: cinema-only movie (released 2026-11-20, no home_release) -> hidden when cinema_only="hide".
    let mut m17 = movie_facts(17);
    m17.released = Some("2026-11-20".to_owned());
    m17.home_release = None;

    for facts in [m10, m11, m12, m13, m14, m15, m16, m17] {
        input.titles.insert(facts.id.clone(), facts);
    }
    for extra in 20..30 {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, extra), movie_facts(extra));
    }
    input.failed_plays = vec![
        FailedPlay {
            title: TitleId::tmdb(Kind::Movie, 14),
            count: 1,
            last_failed_ms: days_ago(10),
        },
        FailedPlay {
            title: TitleId::tmdb(Kind::Movie, 15),
            count: 1,
            last_failed_ms: days_ago(45),
        },
        FailedPlay {
            title: TitleId::tmdb(Kind::Movie, 16),
            count: 2,
            last_failed_ms: days_ago(100),
        },
    ];
    let recs: Vec<SeedListEntry> = [
        10, 11, 12, 13, 14, 15, 16, 17, 20, 21, 22, 23, 24, 25, 26, 27,
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, num)| SeedListEntry {
        id: TitleId::tmdb(Kind::Movie, num),
        rank: idx.min(4) + 1,
        from_similar: false,
    })
    .collect();
    input.seed_lists.insert(TitleId::tmdb(Kind::Movie, 1), recs);

    let out = recommend(&input);
    let for_you = out
        .rows
        .iter()
        .find(|row| row.key == RowKey::ForYou)
        .unwrap();
    let fy_why = out
        .why
        .rows
        .iter()
        .find(|row| row.key == RowKey::ForYou)
        .unwrap();
    let placed = |num: u64| {
        fy_why
            .placed
            .iter()
            .find(|item| item.id == TitleId::tmdb(Kind::Movie, num))
    };

    approx(placed(10).unwrap().freshness, 1.0, 1e-9);
    approx(placed(11).unwrap().freshness, 0.5, 1e-9);
    assert!(
        placed(12)
            .unwrap()
            .multipliers
            .iter()
            .any(|mult| mult.name == "theatrical_window")
    );
    assert!(
        placed(13)
            .unwrap()
            .multipliers
            .iter()
            .any(|mult| mult.name == "no_country_provider")
    );
    assert!(
        placed(15)
            .unwrap()
            .multipliers
            .iter()
            .any(|mult| mult.name == "failed_play_cooldown")
    );
    assert!(!for_you.titles.contains(&TitleId::tmdb(Kind::Movie, 14)));
    assert!(!for_you.titles.contains(&TitleId::tmdb(Kind::Movie, 16)));
    assert!(!for_you.titles.contains(&TitleId::tmdb(Kind::Movie, 17)));

    // When cinema_only is a multiplier (0.5), movie 17 becomes allowed with that multiplier.
    input.config.availability.cinema_only = CinemaOnly::Multiplier(0.5);
    let out_mult = recommend(&input);
    let fy_why_mult = out_mult
        .why
        .rows
        .iter()
        .find(|row| row.key == RowKey::ForYou)
        .unwrap();
    assert!(
        fy_why_mult
            .placed
            .iter()
            .any(|item| item.id == TitleId::tmdb(Kind::Movie, 17))
            || fy_why_mult
                .rejected
                .iter()
                .any(|item| item.id == TitleId::tmdb(Kind::Movie, 17)
                    && item.reason == "below_score_gate")
    );
}

#[test]
fn s3_4_jitter_is_deterministic_same_day_and_changes_next_day() {
    let mut input = base_input();
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 1), movie_facts(1));
    input.movies.push(watch_movie(1, 0.0, 110, 0, true));
    let mut recs = Vec::new();
    for num in 10..30 {
        let mut facts = movie_facts(num);
        facts.popularity = 50.0;
        input.titles.insert(facts.id.clone(), facts);
        recs.push(SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, num),
            rank: 1,
            from_similar: false,
        });
    }
    input.seed_lists.insert(TitleId::tmdb(Kind::Movie, 1), recs);

    let out_a = recommend(&input);
    let out_b = recommend(&input);
    assert_eq!(out_a, out_b);

    let mut next_day = input;
    next_day.today = "2026-12-30".to_owned();
    next_day.now_ms += DAY_MS;
    let out_next = recommend(&next_day);
    let fy_today = &out_a
        .rows
        .iter()
        .find(|row| row.key == RowKey::ForYou)
        .unwrap()
        .titles;
    let fy_tomorrow = &out_next
        .rows
        .iter()
        .find(|row| row.key == RowKey::ForYou)
        .unwrap()
        .titles;
    assert_ne!(fy_today, fy_tomorrow);
}

// --- Hard Filters ------------------------------------------------------------

#[test]
fn s3_5_hard_filters_exclude_adult_low_votes_no_poster_unreleased_finished_and_in_progress() {
    let mut input = base_input();
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 1), movie_facts(1));
    input.movies.push(watch_movie(1, 0.0, 110, 0, true));

    // Movie 2: in progress (40% active) -> excluded from personal rows.
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 2), movie_facts(2));
    input.movies.push(watch_movie(2, 0.40, 110, 1, false));
    // Movie 3: adult -> excluded.
    let mut mov3 = movie_facts(3);
    mov3.adult = true;
    input.titles.insert(mov3.id.clone(), mov3);
    // Movie 4: low movie vote_count (19 < 20) -> excluded.
    let mut mov4 = movie_facts(4);
    mov4.vote_count = 19;
    input.titles.insert(mov4.id.clone(), mov4);
    // Series 5: low TV vote_count (9 < 10) -> excluded.
    let mut ser5 = series_facts(5, &[8]);
    ser5.vote_count = 9;
    input.titles.insert(ser5.id.clone(), ser5);
    // Movie 6: no poster -> excluded.
    let mut mov6 = movie_facts(6);
    mov6.has_poster = false;
    input.titles.insert(mov6.id.clone(), mov6);
    // Movie 7: future release -> excluded.
    let mut mov7 = movie_facts(7);
    mov7.released = Some("2027-06-01".to_owned());
    mov7.home_release = Some("2027-06-01".to_owned());
    input.titles.insert(mov7.id.clone(), mov7);
    // Movie 8: status != Released -> excluded.
    let mut mov8 = movie_facts(8);
    mov8.status = Some("Post Production".to_owned());
    input.titles.insert(mov8.id.clone(), mov8);

    let mut recs = vec![
        SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 1),
            rank: 1,
            from_similar: false,
        },
        SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 2),
            rank: 1,
            from_similar: false,
        },
        SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 3),
            rank: 1,
            from_similar: false,
        },
        SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 4),
            rank: 1,
            from_similar: false,
        },
        SeedListEntry {
            id: TitleId::tmdb(Kind::Series, 5),
            rank: 1,
            from_similar: false,
        },
        SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 6),
            rank: 1,
            from_similar: false,
        },
        SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 7),
            rank: 1,
            from_similar: false,
        },
        SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 8),
            rank: 1,
            from_similar: false,
        },
    ];
    for good in 20..32 {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, good), movie_facts(good));
        recs.push(SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, good),
            rank: 2,
            from_similar: false,
        });
    }
    input.seed_lists.insert(TitleId::tmdb(Kind::Movie, 1), recs);

    let out = recommend(&input);
    let for_you = out
        .rows
        .iter()
        .find(|row| row.key == RowKey::ForYou)
        .unwrap();
    for bad in [
        TitleId::tmdb(Kind::Movie, 1),
        TitleId::tmdb(Kind::Movie, 2),
        TitleId::tmdb(Kind::Movie, 3),
        TitleId::tmdb(Kind::Movie, 4),
        TitleId::tmdb(Kind::Series, 5),
        TitleId::tmdb(Kind::Movie, 6),
        TitleId::tmdb(Kind::Movie, 7),
        TitleId::tmdb(Kind::Movie, 8),
    ] {
        assert!(!for_you.titles.contains(&bad), "{bad} should be filtered");
    }
}

// --- Page Assembly, Caps, Fillers, Row Gates ---------------------------------

#[test]
fn s3_7_per_seed_40_percent_cap_only_applies_with_4_or_more_active_seeds() {
    let mut input = base_input();
    input.config.scoring.jitter_amplitude = 0.0;
    // 4 finished seeds: seed 1 has 20 strong candidates, seeds 2..=4 have 10 candidates each.
    for seed in 1..=4 {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, seed), movie_facts(seed));
        input.movies.push(watch_movie(seed, 0.0, 110, 0, true));
    }
    let mut seed1_list = Vec::new();
    for num in 100..120 {
        let mut facts = movie_facts(num);
        facts.vote_average = 8.4; // highest scores all from seed 1
        input.titles.insert(facts.id.clone(), facts);
        seed1_list.push(SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, num),
            rank: 1,
            from_similar: false,
        });
    }
    input
        .seed_lists
        .insert(TitleId::tmdb(Kind::Movie, 1), seed1_list);
    for seed in 2..=4 {
        let mut list = Vec::new();
        for offset in 0..10 {
            let num = seed * 100 + offset;
            let mut facts = movie_facts(num);
            facts.vote_average = 7.4;
            input.titles.insert(facts.id.clone(), facts);
            list.push(SeedListEntry {
                id: TitleId::tmdb(Kind::Movie, num),
                rank: 2,
                from_similar: false,
            });
        }
        input
            .seed_lists
            .insert(TitleId::tmdb(Kind::Movie, seed), list);
    }

    let out = recommend(&input);
    let for_you = out
        .rows
        .iter()
        .find(|row| row.key == RowKey::ForYou)
        .unwrap();
    assert_eq!(for_you.titles.len(), 20);
    let from_seed_1 = for_you
        .titles
        .iter()
        .filter(|id| matches!(id.tmdb_ref(), Some((Kind::Movie, 100..=119))))
        .count();
    assert!(from_seed_1 <= 8, "seed 1 took {from_seed_1}/20 > 40%");

    // A "Because you watched" row comes from one seed by nature and has NO 40% cap!
    let because_1 = out
        .rows
        .iter()
        .find(|row| row.id == "because-movie-1")
        .unwrap();
    assert!(because_1.titles.len() >= 8);
    assert!(
        because_1
            .titles
            .iter()
            .all(|id| matches!(id.tmdb_ref(), Some((Kind::Movie, 100..=119))))
    );
}

#[test]
fn s3_7_discover_fillers_fill_film_and_series_rows_and_skip_0_35_gate() {
    let mut input = base_input();
    input.config.scoring.jitter_amplitude = 0.0;
    // 1 active seed with 10 high-score recommendations that are all long (> 120 min) movies,
    // so film_tonight and series_to_start have 0 personal candidates and must fill from Discover fillers!
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 1), movie_facts(1));
    input.movies.push(watch_movie(1, 0.0, 110, 0, true));
    let mut recs = Vec::new();
    for num in 10..22 {
        let mut long_movie = movie_facts(num);
        long_movie.minutes = Some(160); // excluded from film_tonight (> 120 min)
        input.titles.insert(long_movie.id.clone(), long_movie);
        recs.push(SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, num),
            rank: 1,
            from_similar: false,
        });
    }
    input.seed_lists.insert(TitleId::tmdb(Kind::Movie, 1), recs);

    // 18 movie fillers (S = 0, score ~ 0.25 < 0.35): must fill film_tonight up to 15!
    // Include one too-long movie (130m) and one low-WR movie (vote 6.0) to verify other rules still hold.
    for num in 100..118 {
        let mut filler = movie_facts(num);
        filler.minutes = Some(if num == 100 { 130 } else { 105 });
        filler.vote_average = if num == 101 { 6.0 } else { 7.5 };
        input.movie_fillers.push(filler.id.clone());
        input.titles.insert(filler.id.clone(), filler);
    }
    // 18 series fillers (S = 0, score < 0.35): must fill series_to_start up to 15, boosting <= 3 seasons!
    for num in 200..218 {
        let seasons = if num % 2 == 0 {
            &[8, 8][..]
        } else {
            &[8, 8, 8, 8, 8][..]
        };
        let mut show = series_facts(num, seasons);
        show.popularity = 50.0;
        show.vote_average = 7.6;
        input.series_fillers.push(show.id.clone());
        input.titles.insert(show.id.clone(), show);
    }

    let out = recommend(&input);
    let film = out
        .rows
        .iter()
        .find(|row| row.key == RowKey::MovieTonight)
        .unwrap();
    assert_eq!(film.titles.len(), 15);
    assert!(!film.titles.contains(&TitleId::tmdb(Kind::Movie, 100))); // > 120 min
    assert!(!film.titles.contains(&TitleId::tmdb(Kind::Movie, 101))); // WR < 6.8

    let series = out
        .rows
        .iter()
        .find(|row| row.key == RowKey::SeriesToStart)
        .unwrap();
    assert_eq!(series.titles.len(), 15);
    // Short series (<= 3 seasons, even numbers) boosted x1.10 come before 5-season series!
    let first_id = &series.titles[0];
    let (_, first_num) = first_id.tmdb_ref().unwrap();
    assert_eq!(first_num % 2, 0, "short series should lead series_to_start");

    let film_why = out
        .why
        .rows
        .iter()
        .find(|row| row.key == RowKey::MovieTonight)
        .unwrap();
    assert!(film_why.placed.iter().all(|item| item.is_filler));
}

#[test]
fn s3_7_collection_caps_1_per_row_and_2_per_page() {
    let mut input = base_input();
    input.config.scoring.jitter_amplitude = 0.0;
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 1), movie_facts(1));
    input.movies.push(watch_movie(1, 0.0, 110, 0, true));

    // Three films in collection 555 (not belonging to any seed).
    let mut recs = Vec::new();
    for num in 50..53 {
        let mut facts = movie_facts(num);
        facts.collection = Some(555);
        facts.vote_average = 8.5;
        input.titles.insert(facts.id.clone(), facts);
        recs.push(SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, num),
            rank: 1,
            from_similar: false,
        });
    }
    for num in 60..95 {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, num), movie_facts(num));
        recs.push(SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, num),
            rank: 2,
            from_similar: false,
        });
    }
    input.seed_lists.insert(TitleId::tmdb(Kind::Movie, 1), recs);

    let out = recommend(&input);
    let mut page_col_count = 0;
    for row in &out.rows {
        let in_row = row
            .titles
            .iter()
            .filter(|id| input.titles.get(*id).and_then(|info| info.collection) == Some(555))
            .count();
        assert!(
            in_row <= 1,
            "row {} had {in_row} from collection 555",
            row.id
        );
        page_col_count += in_row;
    }
    assert!(
        page_col_count <= 2,
        "page had {page_col_count} from collection 555"
    );
}

// --- Continue Watching -------------------------------------------------------

#[test]
fn s3_8_continue_watching_idle_30d_movie_60d_series_new_episodes_and_order() {
    let mut input = base_input();
    // Movie 1: 40% progress, 1 day ago (sweet spot, recent) -> in CW.
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 1), movie_facts(1));
    input.movies.push(watch_movie(1, 0.40, 110, 1, false));
    // Movie 2: 40% progress, 31 days ago (> 30d idle) -> leaves CW, moves to Started!
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 2), movie_facts(2));
    input.movies.push(watch_movie(2, 0.40, 110, 31, false));
    // Movie 3: 2% progress, 0 days ago (barely started) -> NOT in CW, NOT in Started!
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 3), movie_facts(3));
    input.movies.push(watch_movie(3, 0.02, 148, 0, false));
    // Series 10: completed 4 eps (binged on 2 days in last 7), next episode E5 -> in CW, beats movie 1?
    input
        .titles
        .insert(TitleId::tmdb(Kind::Series, 10), series_facts(10, &[8]));
    input.episodes.push(watch_ep(10, 1, 1, 0.0, 45, 2, true));
    input.episodes.push(watch_ep(10, 1, 2, 0.0, 45, 1, true));
    // Series 11: completed E1 65 days ago (> 60d idle, E2 aired long ago) -> leaves CW, moves to Started!
    input
        .titles
        .insert(TitleId::tmdb(Kind::Series, 11), series_facts(11, &[8]));
    input.episodes.push(watch_ep(11, 1, 1, 0.0, 45, 65, true));
    // Series 12: finished S1 200 days ago, S2E1 aired 5 days ago -> REAPPEARS in CW with is_new = true!
    let mut s12 = series_facts(12, &[4, 1]);
    if let Some(item) = s12
        .aired_episodes
        .iter_mut()
        .find(|item| item.season == 2 && item.episode == 1)
    {
        item.air_date = Some("2026-12-24".to_owned());
    }
    input.titles.insert(TitleId::tmdb(Kind::Series, 12), s12);
    for episode in 1..=4 {
        input
            .episodes
            .push(watch_ep(12, 1, episode, 0.0, 45, 200, true));
    }

    let out = recommend(&input);
    let cont = out
        .rows
        .iter()
        .find(|row| row.key == RowKey::ContinueWatching)
        .unwrap();
    assert_eq!(out.rows[0].key, RowKey::ContinueWatching);
    // Series 10 (binged, next episode, 1d ago) > Movie 1 (40%, 1d ago) > Series 12 (is_new, 5d ago).
    assert_eq!(
        cont.titles,
        [
            TitleId::tmdb(Kind::Series, 10),
            TitleId::tmdb(Kind::Movie, 1),
            TitleId::tmdb(Kind::Series, 12),
        ]
    );
    let item12 = out
        .continue_items
        .iter()
        .find(|item| item.id == TitleId::tmdb(Kind::Series, 12))
        .unwrap();
    assert!(item12.is_new);
    assert_eq!((item12.season, item12.episode), (2, 1));
    assert!(item12.idle_days <= 6.0);

    // Stale movie 2 and stale series 11 moved to Started (list_started) even though not saved!
    let started = out
        .saved_sections
        .iter()
        .find(|row| row.key == RowKey::ListStarted)
        .unwrap();
    assert_eq!(
        started.titles,
        [
            TitleId::tmdb(Kind::Movie, 2),
            TitleId::tmdb(Kind::Series, 11)
        ]
    );
    assert!(!started.titles.contains(&TitleId::tmdb(Kind::Movie, 3)));
}

// --- Hero --------------------------------------------------------------------

#[test]
fn s3_9_hero_rules_continue_within_2d_and_for_you_pick_with_7d_cooldown() {
    let mut input = base_input();
    input.config.scoring.jitter_amplitude = 0.0;
    // Active CW movie at 30% watched 1 day ago -> takes hero as Continue, featured is empty!
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 1), movie_facts(1));
    input.movies.push(watch_movie(1, 0.30, 110, 1, false));
    // Strong seed + candidates for For you.
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 2), movie_facts(2));
    input.movies.push(watch_movie(2, 0.0, 110, 0, true));
    let mut recs = Vec::new();
    for num in 20..35 {
        let mut facts = movie_facts(num);
        facts.vote_average = 8.5 - (num - 20) as f64 * 0.05;
        facts.popularity = 50.0; // isolate quality ordering
        if num == 20 {
            facts.has_backdrop = false; // disqualified as hero
        }
        input.titles.insert(facts.id.clone(), facts);
        recs.push(SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, num),
            rank: 1,
            from_similar: false,
        });
    }
    input.seed_lists.insert(TitleId::tmdb(Kind::Movie, 2), recs);

    let out_cw = recommend(&input);
    assert_eq!(
        out_cw.hero,
        Some(Hero {
            id: TitleId::tmdb(Kind::Movie, 1),
            from: HeroFrom::Continue,
        })
    );
    assert!(out_cw.featured.is_empty());

    // Make CW movie 3 days old (> 2 days) -> hero falls back to For you pick!
    // Movie 20 has no backdrop; mark Movie 21 as hero 3 days ago -> Movie 22 wins!
    input.movies[0].last_ms = days_ago(3);
    input.recent_heroes.push(HeroShown {
        title: TitleId::tmdb(Kind::Movie, 21),
        day: "2026-12-26".to_owned(),
    });
    let out_pick = recommend(&input);
    assert_eq!(
        out_pick.hero,
        Some(Hero {
            id: TitleId::tmdb(Kind::Movie, 22),
            from: HeroFrom::Pick,
        })
    );
    assert_eq!(out_pick.featured, [TitleId::tmdb(Kind::Movie, 22)]);

    // If top CW movie was touched today but failed to play in last 30 days -> CANNOT be hero!
    input.movies[0].last_ms = days_ago(0);
    input.failed_plays.push(FailedPlay {
        title: TitleId::tmdb(Kind::Movie, 1),
        count: 1,
        last_failed_ms: days_ago(5),
    });
    let out_failed = recommend(&input);
    assert_ne!(
        out_failed.hero.as_ref().map(|hero| &hero.id),
        Some(&TitleId::tmdb(Kind::Movie, 1))
    );
}

// --- Worked Example ----------------------------------------------------------

#[test]
fn s4_worked_example_mixed_watch_history() {
    let mut input = base_input();
    input.config.scoring.jitter_amplitude = 0.0;

    // Harbour Run: 3 min of 148 (2%) -> 0
    let mut harbour_run = movie_facts(206_647);
    harbour_run.minutes = Some(148);
    input.titles.insert(harbour_run.id.clone(), harbour_run);
    input
        .movies
        .push(watch_movie(206_647, 3.0 / 148.0, 148, 0, false));

    // Lantern Watch: 7 eps in S1 over 3 days, last watched yesterday -> 0.75 * 1.15 ≈ 0.86
    let lantern_watch = series_facts(1411, &[23]);
    input.titles.insert(lantern_watch.id.clone(), lantern_watch);
    for (episode, day) in [(1, 3), (2, 3), (3, 2), (4, 2), (5, 2), (6, 1), (7, 1)] {
        input
            .episodes
            .push(watch_ep(1411, 1, episode, 0.0, 43, day, true));
    }

    // Northern Coast: 30% (~50 min of 167), 2 days ago -> 0.30 * decay(2d)
    let mut northern_coast = movie_facts(4159);
    northern_coast.minutes = Some(167);
    input
        .titles
        .insert(northern_coast.id.clone(), northern_coast);
    input.movies.push(watch_movie(4159, 0.30, 167, 2, false));

    // Glass Harbour: 6 min into 58-min pilot -> 0
    let mut glass_harbour = series_facts(1396, &[7]);
    glass_harbour.minutes = Some(58);
    input.titles.insert(glass_harbour.id.clone(), glass_harbour);
    input
        .episodes
        .push(watch_ep(1396, 1, 1, 6.0 / 58.0, 58, 0, false));

    // Pebble Cove: 2 min of 11-min episode (< 4.4 min) -> 0
    let mut pebble_cove = series_facts(387, &[20]);
    pebble_cove.minutes = Some(11);
    input.titles.insert(pebble_cove.id.clone(), pebble_cove);
    input
        .episodes
        .push(watch_ep(387, 1, 1, 2.0 / 11.0, 11, 0, false));

    let (active, _) = compute_seeds(&input);
    let ids: Vec<TitleId> = active.iter().map(|seed| seed.id.clone()).collect();
    assert_eq!(
        ids,
        [
            TitleId::tmdb(Kind::Series, 1411),
            TitleId::tmdb(Kind::Movie, 4159)
        ]
    );
    approx(
        active[0].final_weight,
        0.75 * 1.15 * 0.5_f64.powf(1.0 / 120.0),
        0.01,
    );
    approx(
        active[1].final_weight,
        0.30 * 0.5_f64.powf(2.0 / 120.0),
        0.01,
    );

    let out = recommend(&input);
    assert_eq!(
        out.hero,
        Some(Hero {
            id: TitleId::tmdb(Kind::Series, 1411),
            from: HeroFrom::Continue,
        })
    );
    let cont = out
        .rows
        .iter()
        .find(|row| row.key == RowKey::ContinueWatching)
        .unwrap();
    assert_eq!(
        cont.titles,
        [
            TitleId::tmdb(Kind::Series, 1411),
            TitleId::tmdb(Kind::Movie, 4159)
        ]
    );
}

// --- Watchlist ---------------------------------------------------------------

#[test]
fn s6_watchlist_four_sections_and_finished_titles_omitted() {
    let mut input = base_input();
    input.config.scoring.jitter_amplitude = 0.0;
    // Seed 1 finished (also saved -> must disappear from all 4 watchlist sections!).
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 1), movie_facts(1));
    input.movies.push(watch_movie(1, 0.0, 110, 1, true));
    // Saved & started movie 2 (active) -> list_started.
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 2), movie_facts(2));
    input.movies.push(watch_movie(2, 0.35, 110, 5, false));
    // Unsaved & stale movie 3 (35 days idle) -> list_started (older than movie 2).
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 3), movie_facts(3));
    input.movies.push(watch_movie(3, 0.35, 110, 35, false));
    // Saved movies 10 (in seed recs -> higher score) & 11 (not in recs -> lower score).
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 10), movie_facts(10));
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 11), movie_facts(11));
    // Saved series 20 (out, unstarted) -> list_series.
    input
        .titles
        .insert(TitleId::tmdb(Kind::Series, 20), series_facts(20, &[8]));
    // Saved series 21 (all aired eps watched) -> finished -> disappears from watchlist!
    input
        .titles
        .insert(TitleId::tmdb(Kind::Series, 21), series_facts(21, &[2]));
    input.episodes.push(watch_ep(21, 1, 1, 0.0, 45, 2, true));
    input.episodes.push(watch_ep(21, 1, 2, 0.0, 45, 1, true));
    // Saved upcoming 30 (2027-06-01) and 31 (2027-02-01) -> list_soon sorted by date asc (31 before 30).
    let mut soon30 = movie_facts(30);
    soon30.released = Some("2027-06-01".to_owned());
    soon30.home_release = Some("2027-06-01".to_owned());
    let mut soon31 = movie_facts(31);
    soon31.released = Some("2027-02-01".to_owned());
    soon31.home_release = Some("2027-02-01".to_owned());
    input.titles.insert(soon30.id.clone(), soon30);
    input.titles.insert(soon31.id.clone(), soon31);

    input.saved = [1, 2, 10, 11, 30, 31]
        .into_iter()
        .map(|num| SavedItem {
            title: TitleId::tmdb(Kind::Movie, num),
            saved_at_ms: None,
        })
        .chain([20, 21].into_iter().map(|num| SavedItem {
            title: TitleId::tmdb(Kind::Series, num),
            saved_at_ms: None,
        }))
        .collect();
    input.seed_lists.insert(
        TitleId::tmdb(Kind::Movie, 1),
        vec![SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 10),
            rank: 1,
            from_similar: false,
        }],
    );

    let out = recommend(&input);
    let keys: Vec<RowKey> = out.saved_sections.iter().map(|sec| sec.key).collect();
    assert_eq!(
        keys,
        [
            RowKey::ListStarted,
            RowKey::ListMovies,
            RowKey::ListSeries,
            RowKey::ListSoon
        ]
    );
    assert_eq!(
        out.saved_sections[0].titles,
        [TitleId::tmdb(Kind::Movie, 2), TitleId::tmdb(Kind::Movie, 3)]
    );
    assert_eq!(
        out.saved_sections[1].titles,
        [
            TitleId::tmdb(Kind::Movie, 10),
            TitleId::tmdb(Kind::Movie, 11)
        ]
    );
    assert_eq!(
        out.saved_sections[2].titles,
        [TitleId::tmdb(Kind::Series, 20)]
    );
    assert_eq!(
        out.saved_sections[3].titles,
        [
            TitleId::tmdb(Kind::Movie, 31),
            TitleId::tmdb(Kind::Movie, 30)
        ]
    );
}

// --- New Profile / Cold Start & Few Seeds ------------------------------------

#[test]
fn s7_cold_start_zero_seeds_uses_popular_hero_wr_7_and_quality_popularity_order() {
    let mut input = base_input();
    input.config.scoring.jitter_amplitude = 0.0;
    // Popular pool: movie 1 has WR < 7.0, movie 2 has WR >= 7.0 -> movie 2 is cold-start hero!
    for num in 1..=16 {
        let mut facts = movie_facts(num);
        facts.vote_average = if num == 1 { 6.5 } else { 7.8 };
        facts.vote_count = 3000;
        input.popular_pool.push(facts.id.clone());
        input.titles.insert(facts.id.clone(), facts);
    }
    for num in 100..115 {
        let mut film = movie_facts(num);
        film.vote_average = 7.0 + (num - 100) as f64 * 0.1;
        film.vote_count = 2000;
        input.movie_fillers.push(film.id.clone());
        input.titles.insert(film.id.clone(), film);
    }
    for num in 200..215 {
        let mut show = series_facts(num, &[8]);
        show.vote_average = 7.0 + (num - 200) as f64 * 0.1;
        show.vote_count = 2000;
        input.series_fillers.push(show.id.clone());
        input.titles.insert(show.id.clone(), show);
    }

    let out = recommend(&input);
    assert!(out.rows.iter().all(|row| row.key != RowKey::ForYou));
    assert!(
        out.rows
            .iter()
            .all(|row| row.key != RowKey::BecauseYouWatched)
    );
    assert_eq!(
        out.hero,
        Some(Hero {
            id: TitleId::tmdb(Kind::Movie, 2),
            from: HeroFrom::Pick,
        })
    );
    let film = out
        .rows
        .iter()
        .find(|row| row.key == RowKey::MovieTonight)
        .unwrap();
    // Highest WR first!
    assert_eq!(film.titles[0], TitleId::tmdb(Kind::Movie, 114));
}

#[test]
fn s7_few_seeds_1_to_3_for_you_interleaves_personal_and_general_pool() {
    let mut input = base_input();
    input.config.scoring.jitter_amplitude = 0.0;
    // 2 active seeds (1..=3 range -> 50% personal, 50% general, in turns).
    for seed in 1..=2 {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, seed), movie_facts(seed));
        input.movies.push(watch_movie(seed, 0.0, 110, 0, true));
    }
    let mut recs = Vec::new();
    for num in 10..25 {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, num), movie_facts(num));
        recs.push(SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, num),
            rank: 1,
            from_similar: false,
        });
    }
    input.seed_lists.insert(TitleId::tmdb(Kind::Movie, 1), recs);
    for num in 100..120 {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, num), movie_facts(num));
        input.popular_pool.push(TitleId::tmdb(Kind::Movie, num));
    }

    let out = recommend(&input);
    let for_you = out
        .rows
        .iter()
        .find(|row| row.key == RowKey::ForYou)
        .unwrap();
    assert_eq!(for_you.titles.len(), 20);
    // Alternating turns: even slots personal (10..25), odd slots general (100..120).
    for (idx, id) in for_you.titles.iter().enumerate() {
        let (_, num) = id.tmdb_ref().unwrap();
        if idx % 2 == 0 {
            assert!(
                (10..25).contains(&num),
                "slot {idx} should be personal, got {id}"
            );
        } else {
            assert!(
                (100..120).contains(&num),
                "slot {idx} should be general, got {id}"
            );
        }
    }
}

// --- Barely Started Affects NOTHING ------------------------------------------

#[test]
fn barely_started_movie_at_2_percent_affects_nothing_in_home_saved_and_history() {
    let mut without = base_input();
    for seed in 1..=4 {
        without
            .titles
            .insert(TitleId::tmdb(Kind::Movie, seed), movie_facts(seed));
        without
            .movies
            .push(watch_movie(seed, 0.0, 110, seed.cast_signed(), true));
    }
    // Movie 50 is saved AND in seed 1's recommendations AND in popular pool.
    let mut recs = Vec::new();
    for num in 50..80 {
        without
            .titles
            .insert(TitleId::tmdb(Kind::Movie, num), movie_facts(num));
        recs.push(SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, num),
            rank: usize::try_from(num - 49).unwrap(),
            from_similar: false,
        });
        without.popular_pool.push(TitleId::tmdb(Kind::Movie, num));
        without.movie_fillers.push(TitleId::tmdb(Kind::Movie, num));
    }
    without
        .seed_lists
        .insert(TitleId::tmdb(Kind::Movie, 1), recs);
    without.saved.push(SavedItem {
        title: TitleId::tmdb(Kind::Movie, 50),
        saved_at_ms: None,
    });

    let mut with_2pct = without.clone();
    // Add movie 50 at 2% (3 min of 150 min) AND movie 51 at 2% (not saved).
    with_2pct.movies.push(watch_movie(50, 0.02, 150, 0, false));
    with_2pct.movies.push(watch_movie(51, 0.02, 150, 0, false));

    let out_without = recommend(&without);
    let out_with = recommend(&with_2pct);
    assert_eq!(out_without.hero, out_with.hero);
    assert_eq!(out_without.featured, out_with.featured);
    assert_eq!(out_without.rows, out_with.rows);
    assert_eq!(out_without.continue_items, out_with.continue_items);
    assert_eq!(out_without.saved_sections, out_with.saved_sections);
    assert_eq!(out_without.started_places, out_with.started_places);
    assert_eq!(out_without.picks, out_with.picks);
    assert_eq!(out_without.active_seeds, out_with.active_seeds);

    assert_eq!(history(&without), history(&with_2pct));
}

#[test]
fn first_pass_candidates_respects_150_details_limit() {
    let mut input = base_input();
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 1), movie_facts(1));
    input.movies.push(watch_movie(1, 0.0, 110, 0, true));
    let mut list = Vec::new();
    for num in 10..300 {
        let mut facts = movie_facts(num);
        facts.has_release_info = false;
        facts.has_country_provider = None;
        input.titles.insert(facts.id.clone(), facts);
        list.push(SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, num),
            rank: usize::try_from((num - 10) % 40 + 1).unwrap(),
            from_similar: false,
        });
    }
    input.seed_lists.insert(TitleId::tmdb(Kind::Movie, 1), list);

    let chosen = first_pass_candidates(&input);
    assert!(chosen.len() <= input.config.candidates.details_fetch_limit);
    assert_eq!(chosen.len(), 150);
}

#[test]
fn dislike_excludes_suggestions_and_seeds_while_keeping_continue_watching_and_saved() {
    let mut input = base_input();
    // Watched movie-1 (genre: horror — unique!) and movie-2 (genre: comedy), plus series-10 (halfway).
    let mut movie1 = movie_facts(1);
    movie1.genres = vec!["horror".to_owned()];
    input.titles.insert(movie1.id.clone(), movie1);
    let mut movie2 = movie_facts(2);
    movie2.genres = vec!["comedy".to_owned()];
    input.titles.insert(movie2.id.clone(), movie2);
    let series10 = series_facts(10, &[8]);
    input.titles.insert(series10.id.clone(), series10);
    // Halfway movie-3 in Continue Watching + saved movie-4 + unwatched candidate movie-20.
    for num in [3_u64, 4, 20] {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, num), movie_facts(num));
    }
    let mut recs_movie1 = Vec::new();
    let mut recs_movie2 = Vec::new();
    for num in 20..=45_u64 {
        let id = TitleId::tmdb(Kind::Movie, num);
        input.titles.insert(id.clone(), movie_facts(num));
        let rank = usize::try_from(num - 19).unwrap_or(1);
        recs_movie1.push(SeedListEntry {
            id: id.clone(),
            rank,
            from_similar: false,
        });
        recs_movie2.push(SeedListEntry {
            id: id.clone(),
            rank,
            from_similar: false,
        });
        input.popular_pool.push(id.clone());
        input.movie_fillers.push(id);
    }
    input
        .seed_lists
        .insert(TitleId::tmdb(Kind::Movie, 1), recs_movie1);
    input
        .seed_lists
        .insert(TitleId::tmdb(Kind::Movie, 2), recs_movie2);

    input.movies.push(watch_movie(1, 1.0, 110, 1, true));
    input.movies.push(watch_movie(2, 1.0, 110, 2, true));
    input.movies.push(watch_movie(3, 0.5, 110, 0, false));
    for ep_num in 1..=4 {
        input
            .episodes
            .push(watch_ep(10, 1, ep_num, 0.0, 45, 1, true));
    }
    input.saved.push(SavedItem {
        title: TitleId::tmdb(Kind::Movie, 4),
        saved_at_ms: Some(days_ago(5)),
    });
    // Barely-started movie-5 (2%) which we will also dislike.
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 5), movie_facts(5));
    input.movies.push(watch_movie(5, 0.02, 150, 0, false));

    // Dislike: watched movie-1, halfway movie-3, saved movie-4, barely-started movie-5, candidate movie-20, series-10.
    let dislike_at = days_ago(0);
    for id in [
        TitleId::tmdb(Kind::Movie, 1),
        TitleId::tmdb(Kind::Movie, 3),
        TitleId::tmdb(Kind::Movie, 4),
        TitleId::tmdb(Kind::Movie, 5),
        TitleId::tmdb(Kind::Movie, 20),
        TitleId::tmdb(Kind::Series, 10),
    ] {
        input.disliked.insert(id, dislike_at);
    }

    let (active_seeds, ignored) = compute_seeds(&input);
    // Disliked movie-1 and series-10 must NOT be seeds; only movie-2 remains.
    assert_eq!(active_seeds.len(), 1);
    assert_eq!(
        active_seeds.first().map(|seed| &seed.id),
        Some(&TitleId::tmdb(Kind::Movie, 2))
    );
    assert!(
        ignored
            .iter()
            .any(|item| item.id == TitleId::tmdb(Kind::Movie, 1) && item.reason == "disliked")
    );
    assert!(
        ignored
            .iter()
            .any(|item| item.id == TitleId::tmdb(Kind::Series, 10) && item.reason == "disliked")
    );

    // Disliked movie-1's unique genre (horror = TMDB 27) must NOT feed top filler genres.
    let top_movie_genres = genres::top_tmdb_genre_ids(&active_seeds, &input.titles, Kind::Movie, 3);
    assert!(
        !top_movie_genres.contains(&27),
        "disliked seed's genre leaked into fillers: {top_movie_genres:?}"
    );

    // First pass excludes disliked candidates.
    let first_pass = first_pass_candidates(&input);
    assert!(!first_pass.contains(&TitleId::tmdb(Kind::Movie, 20)));

    let out = recommend(&input);
    // Disliked halfway movie-3 and series-10 STAY in Continue Watching and can supply the CW hero.
    assert!(
        out.continue_items
            .iter()
            .any(|item| item.id == TitleId::tmdb(Kind::Movie, 3)),
        "disliked halfway movie-3 must stay in continue_items"
    );
    assert!(
        out.continue_items
            .iter()
            .any(|item| item.id == TitleId::tmdb(Kind::Series, 10)),
        "disliked halfway series-10 must stay in continue_items"
    );
    assert!(
        out.hero
            .as_ref()
            .is_some_and(|hero| hero.from == HeroFrom::Continue),
        "disliked CW title may still supply the CW hero"
    );
    // Disliked titles never appear in featured or as a HeroFrom::Pick.
    for id in &out.featured {
        assert!(!input.disliked.contains_key(id));
    }
    if let Some(hero) = &out.hero
        && hero.from == HeroFrom::Pick
    {
        assert!(!input.disliked.contains_key(&hero.id));
    }
    // Every suggestion row (everything except `continue`) stays completely clean of disliked titles.
    for row in &out.rows {
        assert!(
            row.because
                .as_ref()
                .is_none_or(|seed| !input.disliked.contains_key(&seed.id)),
            "disliked seed produced a because row: {row:?}"
        );
        if row.key == RowKey::ContinueWatching {
            assert!(row.titles.contains(&TitleId::tmdb(Kind::Movie, 3)));
            continue;
        }
        for id in &row.titles {
            assert!(
                !input.disliked.contains_key(id),
                "disliked {id} appeared in suggestion row {}",
                row.id
            );
        }
    }
    // Disliked saved movie-4 stays in its normal saved section (`list_movies`).
    assert!(
        out.saved_sections
            .iter()
            .find(|sec| sec.id == "list_movies")
            .is_some_and(|sec| sec.titles.contains(&TitleId::tmdb(Kind::Movie, 4))),
        "disliked saved movie-4 must stay in list_movies"
    );
    for id in &out.picks {
        assert!(!input.disliked.contains_key(id));
    }

    // `/api/why`: Continue watching reports disliked movie-3 normally in `placed`, NOT "disliked".
    let cw_why = out
        .why
        .rows
        .iter()
        .find(|row| row.id == "continue")
        .unwrap();
    assert!(
        cw_why
            .placed
            .iter()
            .any(|item| item.id == TitleId::tmdb(Kind::Movie, 3))
    );
    assert!(
        !cw_why
            .rejected
            .iter()
            .any(|rej| rej.id == TitleId::tmdb(Kind::Movie, 3) && rej.reason == "disliked")
    );

    // Without CW items, a disliked title is never chosen as a Pick hero.
    let mut no_cw = input.clone();
    no_cw
        .movies
        .retain(|mov| mov.title != TitleId::tmdb(Kind::Movie, 3));
    no_cw.episodes.clear();
    let out_no_cw = recommend(&no_cw);
    if let Some(hero) = &out_no_cw.hero {
        assert_eq!(hero.from, HeroFrom::Pick);
        assert!(!no_cw.disliked.contains_key(&hero.id));
    }

    // `/api/why` reports "disliked" for candidate movie-20.
    let for_you_has_disliked = out
        .why
        .rows
        .iter()
        .find(|row| row.id == "for_you")
        .is_some_and(|row| {
            row.rejected
                .iter()
                .any(|rej| rej.id == TitleId::tmdb(Kind::Movie, 20) && rej.reason == "disliked")
        });
    assert!(for_you_has_disliked);

    // Disliking movie-1 must NOT penalize movie-21 (same genres/recs from movie-2).
    let mut without_dislike_m1 = input.clone();
    without_dislike_m1
        .disliked
        .remove(&TitleId::tmdb(Kind::Movie, 1));
    without_dislike_m1
        .movies
        .retain(|mov| mov.title != TitleId::tmdb(Kind::Movie, 1));
    let out_clean = recommend(&without_dislike_m1);
    let score_of = |output: &recommender::Output, num: u64| {
        output
            .why
            .rows
            .iter()
            .find(|row| row.id == "for_you")
            .and_then(|row| {
                row.placed
                    .iter()
                    .find(|item| item.id == TitleId::tmdb(Kind::Movie, num))
            })
            .map(|item| item.score)
    };
    assert_eq!(score_of(&out, 21), score_of(&out_clean, 21));

    // History includes watched+disliked (with watch state) AND never-watched/barely-started disliked.
    let hist = history(&input);
    let hist_m1 = hist
        .iter()
        .find(|entry| entry.id == TitleId::tmdb(Kind::Movie, 1));
    assert!(hist_m1.is_some_and(|entry| {
        entry.is_watched && entry.is_disliked && entry.watched_at == days_ago(1)
    }));

    let hist_m2 = hist
        .iter()
        .find(|entry| entry.id == TitleId::tmdb(Kind::Movie, 2));
    assert!(hist_m2.is_some_and(|entry| entry.is_watched && !entry.is_disliked));

    let hist_m20 = hist
        .iter()
        .find(|entry| entry.id == TitleId::tmdb(Kind::Movie, 20));
    assert!(hist_m20.is_some_and(|entry| {
        !entry.is_watched
            && entry.is_disliked
            && entry.watched_at == dislike_at
            && entry.at.is_none()
            && entry.episodes.is_none()
    }));

    let hist_m5 = hist
        .iter()
        .find(|entry| entry.id == TitleId::tmdb(Kind::Movie, 5));
    assert!(hist_m5.is_some_and(|entry| {
        !entry.is_watched
            && entry.is_disliked
            && entry.watched_at == dislike_at
            && entry.at.is_none()
    }));
}

#[test]
fn few_seeds_dislikes_fall_back_to_fillers_instead_of_emptying_for_you() {
    let mut input = base_input();
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 1), movie_facts(1));
    input.movies.push(watch_movie(1, 1.0, 110, 1, true));

    // 10 personal recommendations for movie-1 (10..=19), 15 popular (20..=34), 20 fillers (40..=59).
    let mut recs = Vec::new();
    for num in 10..=19_u64 {
        let id = TitleId::tmdb(Kind::Movie, num);
        input.titles.insert(id.clone(), movie_facts(num));
        recs.push(SeedListEntry {
            id,
            rank: usize::try_from(num - 9).unwrap_or(1),
            from_similar: false,
        });
    }
    input.seed_lists.insert(TitleId::tmdb(Kind::Movie, 1), recs);
    for num in 20..=34_u64 {
        let id = TitleId::tmdb(Kind::Movie, num);
        input.titles.insert(id.clone(), movie_facts(num));
        input.popular_pool.push(id);
    }
    for num in 40..=59_u64 {
        let id = TitleId::tmdb(Kind::Movie, num);
        input.titles.insert(id.clone(), movie_facts(num));
        input.movie_fillers.push(id);
    }

    // Dislike 6 of the 10 personal candidates (leaving 4 >= 4 personal) + 11 popular (leaving 4 popular)
    // -> 4 personal + 4 popular fill the row (>= row_gate_min_titles = 8) with zero disliked titles.
    let now = today_ms();
    for num in (10..=15_u64).chain(20..=30_u64) {
        input.disliked.insert(TitleId::tmdb(Kind::Movie, num), now);
    }

    let out = recommend(&input);
    let for_you = out.rows.iter().find(|row| row.key == RowKey::ForYou);
    assert!(
        for_you.is_some_and(|row| {
            row.titles.len() == 8 && row.titles.iter().all(|id| !input.disliked.contains_key(id))
        }),
        "for_you must stay populated when >= 4 personal items remain"
    );

    // Dislike 2 more popular titles (leaving 4 personal + 2 popular = 6 < 8) -> Discover fillers rescue the general half.
    for num in 31..=32_u64 {
        input.disliked.insert(TitleId::tmdb(Kind::Movie, num), now);
    }
    let out_rescued = recommend(&input);
    let rescued = out_rescued
        .rows
        .iter()
        .find(|row| row.key == RowKey::ForYou);
    assert!(
        rescued.is_some_and(|row| {
            row.titles.len() == input.config.rows.row_gate_min_titles
                && row.titles.iter().all(|id| !input.disliked.contains_key(id))
        }),
        "Discover fillers must rescue for_you when >= 4 personal items remain and popular is drained"
    );

    // Dislike 1 more personal item (leaving only 3 < 4 personal) -> for_you is skipped silently.
    input.disliked.insert(TitleId::tmdb(Kind::Movie, 16), now);
    let out_skipped = recommend(&input);
    assert!(
        out_skipped.rows.iter().all(|row| row.key != RowKey::ForYou),
        "for_you must be skipped silently when fewer than 4 personal titles >= 0.35 remain"
    );
}

#[test]
fn performance_200_dislikes_builds_within_same_budget() {
    let mut base = base_input();
    for num in 1..=6_u64 {
        base.titles
            .insert(TitleId::tmdb(Kind::Movie, num), movie_facts(num));
        base.movies.push(watch_movie(
            num,
            1.0,
            110,
            i64::try_from(num).unwrap_or(1),
            true,
        ));
    }
    for num in 10..=350_u64 {
        let id = TitleId::tmdb(Kind::Movie, num);
        base.titles.insert(id.clone(), movie_facts(num));
        base.popular_pool.push(id.clone());
        base.movie_fillers.push(id);
    }
    for num in 1010..=1120_u64 {
        let id = TitleId::tmdb(Kind::Series, num);
        base.titles.insert(id.clone(), series_facts(num, &[8, 8]));
        base.series_fillers.push(id);
    }
    for seed in 1..=6_u64 {
        let recs: Vec<SeedListEntry> = (0..40_u64)
            .map(|idx| SeedListEntry {
                id: TitleId::tmdb(Kind::Movie, 10 + ((seed * 37 + idx * 7) % 340)),
                rank: usize::try_from(idx + 1).unwrap_or(1),
                from_similar: false,
            })
            .collect();
        base.seed_lists
            .insert(TitleId::tmdb(Kind::Movie, seed), recs);
    }

    let mut with_200 = base.clone();
    let now = today_ms();
    for num in 10..210_u64 {
        with_200.disliked.insert(
            TitleId::tmdb(Kind::Movie, num),
            now - i64::try_from(num).unwrap_or(0),
        );
    }

    let start_base = std::time::Instant::now();
    for _ in 0..20 {
        let out = recommend(&base);
        assert!(!out.rows.is_empty());
    }
    let dur_0 = start_base.elapsed();

    let start_disliked = std::time::Instant::now();
    for _ in 0..20 {
        let out = recommend(&with_200);
        assert!(!out.rows.is_empty());
        for row in &out.rows {
            for id in &row.titles {
                assert!(!with_200.disliked.contains_key(id));
            }
        }
    }
    let dur_200 = start_disliked.elapsed();
    let ms_0 = dur_0.as_secs_f64() * 1000.0 / 20.0;
    let ms_200 = dur_200.as_secs_f64() * 1000.0 / 20.0;
    eprintln!("RECOMMENDER_BENCH: recommend() 0_dislikes={ms_0:.3}ms 200_dislikes={ms_200:.3}ms");
    assert!(
        dur_200 < std::time::Duration::from_secs(2),
        "20 pages with 200 dislikes took {dur_200:?} (baseline 0 dislikes: {dur_0:?})"
    );
}

#[test]
fn extended_rows_preserve_exact_home_prefix_cap_at_120_and_obey_caps() {
    let mut input = base_input();
    input.config.scoring.jitter_amplitude = 0.0;
    // 6 finished movie seeds so the 40% seed share cap is active and for_you reaches 120 extended.
    for seed in 1..=6_u64 {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, seed), movie_facts(seed));
        input.movies.push(watch_movie(
            seed,
            1.0,
            110,
            i64::try_from(seed).unwrap_or(1),
            true,
        ));
    }
    // 14 active CW movies (exceeds home continue_watching.max_items = 10).
    for num in 2000..2014_u64 {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, num), movie_facts(num));
        input.movies.push(watch_movie(
            num,
            0.40,
            110,
            i64::try_from(num - 2000).unwrap_or(0),
            false,
        ));
    }
    // 264 candidate movies (including 12 in collection 777) distributed across the 6 seeds.
    for seed in 1..=6_u64 {
        let mut list = Vec::new();
        for offset in 0..44_u64 {
            let num = seed * 100 + offset;
            let mut facts = movie_facts(num);
            facts.minutes = Some(100);
            facts.vote_average = 7.4 + (offset % 10) as f64 * 0.1;
            if offset < 2 {
                facts.collection = Some(777);
            }
            let id = facts.id.clone();
            input.titles.insert(id.clone(), facts);
            list.push(SeedListEntry {
                id: id.clone(),
                rank: usize::try_from(offset + 1).unwrap_or(1),
                from_similar: false,
            });
            input.popular_pool.push(id.clone());
            input.movie_fillers.push(id);
        }
        input
            .seed_lists
            .insert(TitleId::tmdb(Kind::Movie, seed), list);
    }
    // Extra popular movies so popular reaches 120 easily even after deduping home rows.
    for num in 3000..3180_u64 {
        let id = TitleId::tmdb(Kind::Movie, num);
        input.titles.insert(id.clone(), movie_facts(num));
        input.popular_pool.push(id.clone());
        input.movie_fillers.push(id);
    }
    // 140 series fillers so series_to_start extends to 120.
    for num in 4000..4140_u64 {
        let id = TitleId::tmdb(Kind::Series, num);
        input.titles.insert(id.clone(), series_facts(num, &[8, 8]));
        input.series_fillers.push(id);
    }

    let out = recommend(&input);
    assert_eq!(out, recommend(&input));

    let placed_by_other_rows = |row_id: &str| -> BTreeSet<TitleId> {
        out.rows
            .iter()
            .filter(|row| row.key != RowKey::ContinueWatching && row.id != row_id)
            .flat_map(|row| row.titles.iter().cloned())
            .collect()
    };

    for row in &out.rows {
        let ext = out
            .extended_rows
            .get(&row.id)
            .unwrap_or_else(|| panic!("missing extended row for {}", row.id));
        assert!(
            ext.starts_with(&row.titles),
            "extended row {} does not start with home prefix",
            row.id
        );
        assert!(
            ext.len() <= ROW_EXTENDED_MAX,
            "extended row {} exceeded 120 ({})",
            row.id,
            ext.len()
        );
        let unique: BTreeSet<&TitleId> = ext.iter().collect();
        assert_eq!(unique.len(), ext.len(), "duplicates in extended {}", row.id);

        if row.key == RowKey::ContinueWatching {
            assert_eq!(row.titles.len(), 10);
            assert_eq!(ext.len(), 14);
            continue;
        }
        let others = placed_by_other_rows(&row.id);
        for id in ext {
            assert!(
                !others.contains(id),
                "extended row {} repeated home title {id}",
                row.id
            );
        }
        // Collection cap (<= 1 per row) holds across the full extended row.
        let mut col_counts: BTreeMap<u64, usize> = BTreeMap::new();
        for id in ext {
            if let Some(col) = input.titles.get(id).and_then(|facts| facts.collection) {
                *col_counts.entry(col).or_default() += 1;
            }
        }
        for (col, count) in col_counts {
            assert!(
                count <= input.config.rows.max_per_collection_per_row,
                "extended row {} had {count} titles from collection {col}",
                row.id
            );
        }
    }

    // Verify large rows actually extend well past their home size (up to 120).
    assert_eq!(out.extended_rows["for_you"].len(), ROW_EXTENDED_MAX);
    assert_eq!(out.extended_rows["popular"].len(), ROW_EXTENDED_MAX);
    assert_eq!(out.extended_rows["film_tonight"].len(), ROW_EXTENDED_MAX);
    assert_eq!(out.extended_rows["series_to_start"].len(), ROW_EXTENDED_MAX);
    // A because row with 44 single-seed candidates naturally stops well short of 120.
    let because = out
        .rows
        .iter()
        .find(|row| row.key == RowKey::BecauseYouWatched)
        .unwrap();
    let ext_because = &out.extended_rows[&because.id];
    assert!(ext_because.len() > because.titles.len());
    assert!(ext_because.len() < 45);
}

// --- Edge-Case & Regression Tests --------------------------------------------

#[test]
fn r14_movie_rewatch_excludes_95pct_first_watch_earlier_partial_and_next_day_credits() {
    let mut input = base_input();
    for num in 1..=6 {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, num), movie_facts(num));
    }
    // 1. First viewing stops at 95% (played=true, playCount=1) -> NO rewatch, NOT in CW.
    let mut mov1 = watch_movie(1, 0.95, 100, 0, true);
    mov1.play_count = 1;
    input.movies.push(mov1);

    // 2. Partial watch 2d ago (30%), finished today -> NO rewatch, NOT in CW.
    input.movies.push(watch_movie(2, 0.30, 100, 2, false));
    input.movies.push(watch_movie(2, 0.0, 100, 0, true));

    // 3. Watched 85% yesterday, finished the last minutes today (95%) -> NO rewatch, NOT in CW.
    input.movies.push(watch_movie(3, 0.85, 100, 1, false));
    let mut mov3_end = watch_movie(3, 0.95, 100, 0, true);
    mov3_end.play_count = 1;
    input.movies.push(mov3_end);

    // 4. Finished 5d ago, started again today and watched 25% (before end part) -> REWATCH (x1.3) & CW.
    input.movies.push(watch_movie(4, 0.0, 100, 5, true));
    input.movies.push(watch_movie(4, 0.25, 100, 0, false));

    // 5. Single merged Jellyfin row: played=true + real start at 25% (< end part) -> REWATCH (x1.3) & CW.
    let mut mov5 = watch_movie(5, 0.25, 100, 0, true);
    mov5.play_count = 1;
    input.movies.push(mov5);

    // 6. Finished 5d ago, later clicked for 2% (barely started) -> NO rewatch, NOT in CW.
    input.movies.push(watch_movie(6, 0.0, 100, 5, true));
    input.movies.push(watch_movie(6, 0.02, 100, 0, false));

    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 1)),
        1.0,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 2)),
        1.0,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 3)),
        1.0,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 4)),
        1.3,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 5)),
        1.3,
        1e-3,
    );
    let decay_5 = 0.5_f64.powf(5.0 / 120.0);
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Movie, 6)),
        decay_5,
        1e-3,
    );

    let out = recommend(&input);
    let cw_ids: BTreeSet<TitleId> = out
        .continue_items
        .iter()
        .map(|item| item.id.clone())
        .collect();
    assert!(!cw_ids.contains(&TitleId::tmdb(Kind::Movie, 1)));
    assert!(!cw_ids.contains(&TitleId::tmdb(Kind::Movie, 2)));
    assert!(!cw_ids.contains(&TitleId::tmdb(Kind::Movie, 3)));
    assert!(cw_ids.contains(&TitleId::tmdb(Kind::Movie, 4)));
    assert!(cw_ids.contains(&TitleId::tmdb(Kind::Movie, 5)));
    assert!(!cw_ids.contains(&TitleId::tmdb(Kind::Movie, 6)));
}

#[test]
fn r21_series_binge_requires_two_episodes_on_each_of_two_days_within_7_days() {
    let mut input = base_input();
    for num in 1..=4 {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Series, num), series_facts(num, &[10]));
    }
    // 1. 1 ep Monday (day-6) + 1 ep Sunday (day-0) -> NO binge (0.20, not 0.23).
    input.episodes.push(watch_ep(1, 1, 1, 0.0, 45, 6, true));
    input.episodes.push(watch_ep(1, 1, 2, 0.0, 45, 0, true));

    // 2. 2 eps day-2 + 1 ep day-0 -> NO binge (0.50, not 0.575).
    input.episodes.push(watch_ep(2, 1, 1, 0.0, 45, 2, true));
    input.episodes.push(watch_ep(2, 1, 2, 0.0, 45, 2, true));
    input.episodes.push(watch_ep(2, 1, 3, 0.0, 45, 0, true));

    // 3. 2 eps day-7 + 2 eps day-0 (8-day span > 7 days) -> NO binge (0.50).
    input.episodes.push(watch_ep(3, 1, 1, 0.0, 45, 7, true));
    input.episodes.push(watch_ep(3, 1, 2, 0.0, 45, 7, true));
    input.episodes.push(watch_ep(3, 1, 3, 0.0, 45, 0, true));
    input.episodes.push(watch_ep(3, 1, 4, 0.0, 45, 0, true));

    // 4. 2 eps day-6 + 2 eps day-0 (within 7 days, >= 2 on EACH of 2 days) -> BINGE (0.50 * 1.15).
    input.episodes.push(watch_ep(4, 1, 1, 0.0, 45, 6, true));
    input.episodes.push(watch_ep(4, 1, 2, 0.0, 45, 6, true));
    input.episodes.push(watch_ep(4, 1, 3, 0.0, 45, 0, true));
    input.episodes.push(watch_ep(4, 1, 4, 0.0, 45, 0, true));

    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Series, 1)),
        0.20,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Series, 2)),
        0.50,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Series, 3)),
        0.50,
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Series, 4)),
        0.50 * 1.15,
        1e-3,
    );
}

#[test]
fn r22_finished_two_part_miniseries_is_never_abandoned_after_60_days() {
    let mut input = base_input();
    // Miniseries of 2 parts, both seen 61 days ago -> full season (0.90 * decay), NOT abandoned!
    input
        .titles
        .insert(TitleId::tmdb(Kind::Series, 1), series_facts(1, &[2]));
    input.episodes.push(watch_ep(1, 1, 1, 0.0, 45, 61, true));
    input.episodes.push(watch_ep(1, 1, 2, 0.0, 45, 61, true));

    // Unfinished 10-part series with 2 eps seen 61 days ago -> abandoned (0.0).
    input
        .titles
        .insert(TitleId::tmdb(Kind::Series, 2), series_facts(2, &[10]));
    input.episodes.push(watch_ep(2, 1, 1, 0.0, 45, 61, true));
    input.episodes.push(watch_ep(2, 1, 2, 0.0, 45, 61, true));

    // Miniseries of 2 parts seen 400 days ago -> floored at 0.25 (table weight 0.90 >= 0.75).
    input
        .titles
        .insert(TitleId::tmdb(Kind::Series, 3), series_facts(3, &[2]));
    input.episodes.push(watch_ep(3, 1, 1, 0.0, 45, 400, true));
    input.episodes.push(watch_ep(3, 1, 2, 0.0, 45, 400, true));

    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Series, 1)),
        0.90 * 0.5_f64.powf(61.0 / 120.0),
        1e-3,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Series, 2)),
        0.0,
        1e-9,
    );
    approx(
        seed_weight_of(&input, &TitleId::tmdb(Kind::Series, 3)),
        0.25,
        1e-6,
    );
}

#[test]
fn r32_collection_uncached_part_2_stops_search_and_undated_parts_sort_last() {
    let mut input = base_input();
    input.config.scoring.jitter_amplitude = 0.0;

    // Collection 500: [101, 102, 103]. User watched 101; 102 is NOT in `input.titles`; 103 IS cached.
    let mut part1 = movie_facts(101);
    part1.collection = Some(500);
    part1.released = Some("2020-01-01".to_owned());
    let mut part3 = movie_facts(103);
    part3.collection = Some(500);
    part3.released = Some("2024-01-01".to_owned());
    input.titles.insert(part1.id.clone(), part1);
    input.titles.insert(part3.id.clone(), part3);
    input.collections.insert(
        500,
        vec![
            TitleId::tmdb(Kind::Movie, 101),
            TitleId::tmdb(Kind::Movie, 102),
            TitleId::tmdb(Kind::Movie, 103),
        ],
    );
    input.movies.push(watch_movie(101, 0.0, 110, 0, true));

    // Inferred collection 600 (no explicit `input.collections` entry): 201 (watched), 202 (dated),
    // 203 (undated -> must sort LAST, not before 201/202!).
    let mut coll1 = movie_facts(201);
    coll1.collection = Some(600);
    coll1.released = Some("2019-01-01".to_owned());
    let mut coll2 = movie_facts(202);
    coll2.collection = Some(600);
    coll2.released = Some("2022-01-01".to_owned());
    let mut coll3 = movie_facts(203);
    coll3.collection = Some(600);
    coll3.released = None;
    coll3.home_release = None;
    input.titles.insert(coll1.id.clone(), coll1);
    input.titles.insert(coll2.id.clone(), coll2);
    input.titles.insert(coll3.id.clone(), coll3);
    input.movies.push(watch_movie(201, 0.0, 110, 0, true));

    let mut recs = vec![
        SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 103),
            rank: 1,
            from_similar: false,
        },
        SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 202),
            rank: 1,
            from_similar: false,
        },
        SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 203),
            rank: 2,
            from_similar: false,
        },
    ];
    for num in 300..315 {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, num), movie_facts(num));
        recs.push(SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, num),
            rank: 3,
            from_similar: false,
        });
    }
    input
        .seed_lists
        .insert(TitleId::tmdb(Kind::Movie, 101), recs);

    let out = recommend(&input);
    let for_you = out
        .rows
        .iter()
        .find(|row| row.key == RowKey::ForYou)
        .unwrap();
    // Part 3 (103) must NEVER be offered because uncached Part 2 (102) stops the search.
    assert!(
        !for_you.titles.contains(&TitleId::tmdb(Kind::Movie, 103)),
        "part 3 must not be offered when part 2 is missing from cache: {:?}",
        for_you.titles
    );
    // In collection 600, undated 203 sorts last, so dated 202 IS the next part!
    assert!(
        for_you.titles.contains(&TitleId::tmdb(Kind::Movie, 202)),
        "dated part 202 must be next when undated 203 sorts last: {:?}",
        for_you.titles
    );
}

#[test]
fn r40_non_finite_and_negative_numbers_treated_as_missing_and_c_ignores_outside_titles() {
    let mut base = base_input();
    base.config.scoring.jitter_amplitude = 0.0;
    base.titles
        .insert(TitleId::tmdb(Kind::Movie, 1), movie_facts(1));
    base.movies.push(watch_movie(1, 0.0, 110, 0, true));

    let mut recs = Vec::new();
    for num in 10..22 {
        let mut mov = movie_facts(num);
        mov.vote_average = 7.6;
        mov.vote_count = 300;
        base.titles.insert(mov.id.clone(), mov);
        recs.push(SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, num),
            rank: usize::try_from(num - 9).unwrap(),
            from_similar: false,
        });
    }
    base.seed_lists.insert(TitleId::tmdb(Kind::Movie, 1), recs);

    // 1. Outside title (only in `input.titles`, not a seed or candidate pool) must NOT shift C.
    let out_clean = recommend(&base);
    let mut with_outside = base.clone();
    let mut outside = movie_facts(999);
    outside.vote_average = 1.0;
    outside.vote_count = 5000;
    with_outside.titles.insert(outside.id.clone(), outside);
    let out_outside = recommend(&with_outside);
    assert_eq!(out_clean.why.quality_mean_c, out_outside.why.quality_mean_c);
    assert_eq!(out_clean.why.rows, out_outside.why.rows);

    // 2. Non-finite / negative TMDB numbers on candidates must never produce NaN/Inf scores or
    //    jump to slot #1 or Hero.
    let mut dirty = base.clone();
    dirty
        .titles
        .get_mut(&TitleId::tmdb(Kind::Movie, 21))
        .unwrap()
        .vote_average = f64::NAN;
    dirty
        .titles
        .get_mut(&TitleId::tmdb(Kind::Movie, 20))
        .unwrap()
        .vote_average = f64::INFINITY;
    dirty
        .titles
        .get_mut(&TitleId::tmdb(Kind::Movie, 19))
        .unwrap()
        .vote_average = -5.0;
    dirty
        .titles
        .get_mut(&TitleId::tmdb(Kind::Movie, 18))
        .unwrap()
        .popularity = f64::INFINITY;
    dirty
        .titles
        .get_mut(&TitleId::tmdb(Kind::Movie, 17))
        .unwrap()
        .popularity = f64::NAN;
    dirty
        .titles
        .get_mut(&TitleId::tmdb(Kind::Movie, 16))
        .unwrap()
        .popularity = -10.0;

    let out_dirty = recommend(&dirty);
    assert!(out_dirty.why.quality_mean_c.is_finite());
    approx(out_dirty.why.quality_mean_c, 7.6, 1e-6);
    let for_you = out_dirty
        .why
        .rows
        .iter()
        .find(|row| row.key == RowKey::ForYou)
        .unwrap();
    for placed in &for_you.placed {
        assert!(
            placed.score.is_finite(),
            "non-finite score on {}",
            placed.id
        );
        assert!(
            placed.weighted_rating.is_finite(),
            "non-finite WR on {}",
            placed.id
        );
        assert!(placed.popularity.is_finite());
    }
    assert_ne!(
        for_you.placed[0].id,
        TitleId::tmdb(Kind::Movie, 21),
        "NaN movie must not jump to slot #1"
    );
}

#[test]
fn r43_cinema_only_multiplier_and_theatrical_window_never_stack() {
    let run_case = |cinema_mult: f64, theatrical_mult: f64| -> (f64, f64) {
        let mut input = base_input();
        input.config.scoring.jitter_amplitude = 0.0;
        input.config.availability.cinema_only = CinemaOnly::Multiplier(cinema_mult);
        input.config.availability.theatrical_window_multiplier = theatrical_mult;
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, 1), movie_facts(1));
        input.movies.push(watch_movie(1, 0.0, 110, 0, true));

        // Movie 10: baseline out-at-home film from 2026-06-01 (fresh, outside 60d window).
        let mut base_film = movie_facts(10);
        base_film.released = Some("2026-06-01".to_owned());
        base_film.home_release = Some("2026-06-01".to_owned());
        base_film.popularity = 50.0;
        // Movie 11: released 10 days ago (inside 60d window) AND cinema-only (not out at home).
        let mut cinema_film = movie_facts(11);
        cinema_film.released = Some("2026-12-19".to_owned());
        cinema_film.home_release = None;
        cinema_film.popularity = 50.0;

        input.titles.insert(base_film.id.clone(), base_film);
        input.titles.insert(cinema_film.id.clone(), cinema_film);
        let mut recs = vec![
            SeedListEntry {
                id: TitleId::tmdb(Kind::Movie, 10),
                rank: 1,
                from_similar: false,
            },
            SeedListEntry {
                id: TitleId::tmdb(Kind::Movie, 11),
                rank: 1,
                from_similar: false,
            },
        ];
        for num in 20..32 {
            let mut mov = movie_facts(num);
            mov.popularity = 50.0;
            input.titles.insert(mov.id.clone(), mov);
            recs.push(SeedListEntry {
                id: TitleId::tmdb(Kind::Movie, num),
                rank: 2,
                from_similar: false,
            });
        }
        input.seed_lists.insert(TitleId::tmdb(Kind::Movie, 1), recs);
        let out = recommend(&input);
        let for_you = out
            .why
            .rows
            .iter()
            .find(|row| row.key == RowKey::ForYou)
            .unwrap();
        let score10 = for_you
            .placed
            .iter()
            .find(|placed| placed.id == TitleId::tmdb(Kind::Movie, 10))
            .unwrap()
            .score;
        let score11 = for_you
            .placed
            .iter()
            .find(|placed| placed.id == TitleId::tmdb(Kind::Movie, 11))
            .map(|placed| placed.score)
            .or_else(|| {
                for_you
                    .rejected
                    .iter()
                    .find(|rej| rej.id == TitleId::tmdb(Kind::Movie, 11))
                    .map(|rej| rej.score)
            })
            .unwrap();
        (score10, score11)
    };

    // Equal multipliers 0.50 & 0.50 -> single 0.50x (NOT 0.25x).
    let (score10, score11) = run_case(0.50, 0.50);
    approx(score11 / score10, 0.50, 1e-4);

    // Lower cinema_only (0.40 vs 0.50) -> single 0.40x.
    let (score10, score11) = run_case(0.40, 0.50);
    approx(score11 / score10, 0.40, 1e-4);

    // Lower theatrical_window (0.70 vs 0.50) -> single 0.50x.
    let (score10, score11) = run_case(0.70, 0.50);
    approx(score11 / score10, 0.50, 1e-4);
}

#[test]
fn r52_r77_forty_percent_seed_cap_also_counts_fillers_recommended_by_same_seed() {
    let mut input = base_input();
    input.config.scoring.jitter_amplitude = 0.0;
    // 4 active seeds watched 70d ago (so no because rows consume candidates).
    for seed in 1..=4_u64 {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, seed), movie_facts(seed));
        input.movies.push(watch_movie(seed, 0.0, 110, 70, true));
    }
    // 20 long movies (> 120m) so For you takes them, leaving short movies for film_tonight.
    for idx in 0..20_u64 {
        let num = 500 + idx;
        let mut film = movie_facts(num);
        film.minutes = Some(150);
        film.vote_average = 8.8;
        input.titles.insert(film.id.clone(), film);
        let owner = (idx % 4) + 1;
        input
            .seed_lists
            .entry(TitleId::tmdb(Kind::Movie, owner))
            .or_default()
            .push(SeedListEntry {
                id: TitleId::tmdb(Kind::Movie, num),
                rank: 1,
                from_similar: false,
            });
    }
    // Seed 1 recommends 15 short movies (100..115) AND all 15 also appear in `movie_fillers`!
    // Some of them have low rank (rank 35, below 0.35 personal gate) so they enter ONLY as fillers.
    for num in 100..115_u64 {
        let mut film = movie_facts(num);
        film.minutes = Some(100);
        film.vote_average = if num < 110 { 8.4 } else { 6.9 };
        input.titles.insert(film.id.clone(), film);
        input
            .seed_lists
            .entry(TitleId::tmdb(Kind::Movie, 1))
            .or_default()
            .push(SeedListEntry {
                id: TitleId::tmdb(Kind::Movie, num),
                rank: if num < 110 { 1 } else { 35 },
                from_similar: false,
            });
        input.movie_fillers.push(TitleId::tmdb(Kind::Movie, num));
    }
    // Seeds 2..=4 each contribute 3 short movies so film_tonight can reach >= 8 titles.
    for seed in 2..=4_u64 {
        for off in 0..3_u64 {
            let num = seed * 100 + off;
            let mut film = movie_facts(num);
            film.minutes = Some(100);
            film.vote_average = 7.4;
            input.titles.insert(film.id.clone(), film);
            input
                .seed_lists
                .entry(TitleId::tmdb(Kind::Movie, seed))
                .or_default()
                .push(SeedListEntry {
                    id: TitleId::tmdb(Kind::Movie, num),
                    rank: 2,
                    from_similar: false,
                });
        }
    }

    let out = recommend(&input);
    let tonight = out
        .rows
        .iter()
        .find(|row| row.key == RowKey::MovieTonight)
        .unwrap();
    let from_seed_1 = tonight
        .titles
        .iter()
        .filter(|id| matches!(id.tmdb_ref(), Some((Kind::Movie, 100..=114))))
        .count();
    assert!(
        (from_seed_1 as f64) <= (tonight.titles.len() as f64) * 0.40 + 1e-9,
        "seed 1 exceeded 40% cap via fillers: {from_seed_1}/{} ({:?})",
        tonight.titles.len(),
        tonight.titles
    );
    let tonight_why = out
        .why
        .rows
        .iter()
        .find(|row| row.key == RowKey::MovieTonight)
        .unwrap();
    assert!(
        tonight_why
            .placed
            .iter()
            .all(|placed| tonight_why.rejected.iter().all(|rej| rej.id != placed.id)),
        "no title may appear in both placed and rejected"
    );
}

#[test]
fn r53_director_cap_limits_first_6_slots_allows_unknown_and_keeps_8_titles() {
    let mut input = base_input();
    input.config.scoring.jitter_amplitude = 0.0;
    for seed in 1..=4_u64 {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, seed), movie_facts(seed));
        input.movies.push(watch_movie(seed, 0.0, 110, 70, true));
    }

    // Exactly 8 movie candidates: top 3 by Clara Velt, next 5 by distinct directors.
    // Row must NOT lose its 8 titles: Velt #1 sits in slot 0, the 5 others fill slots 1..=5,
    // and Velt #2 and #3 follow at slots 6 and 7 (after place 6).
    let mut recs = Vec::new();
    for idx in 0..8_u64 {
        let num = 100 + idx;
        let mut mov = movie_facts(num);
        mov.vote_average = 8.8 - idx as f64 * 0.05;
        mov.popularity = 80.0 - idx as f64;
        mov.directors = if idx < 3 {
            vec!["Clara Velt".to_owned()]
        } else {
            vec![format!("Other Director {idx}")]
        };
        input.titles.insert(mov.id.clone(), mov);
        recs.push(SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, num),
            rank: 1,
            from_similar: false,
        });
    }
    // Distribute across seeds so 40% seed cap does not interfere.
    for (idx, entry) in recs.into_iter().enumerate() {
        let owner = u64::try_from((idx % 4) + 1).unwrap();
        input
            .seed_lists
            .entry(TitleId::tmdb(Kind::Movie, owner))
            .or_default()
            .push(entry);
    }

    // Also test series creator cap in series_to_start: 3 by Bram Koster + 5 unknown creators.
    for idx in 0..8_u64 {
        let num = 200 + idx;
        let mut show = series_facts(num, &[2]);
        show.vote_average = 8.8 - idx as f64 * 0.05;
        show.popularity = 80.0 - idx as f64;
        show.directors = if idx < 3 {
            vec!["Bram Koster".to_owned()]
        } else {
            Vec::new() // unknown creator limits nothing!
        };
        input.titles.insert(show.id.clone(), show);
        input.series_fillers.push(TitleId::tmdb(Kind::Series, num));
    }

    let out = recommend(&input);
    let for_you = out
        .rows
        .iter()
        .find(|row| row.key == RowKey::ForYou)
        .unwrap();
    assert_eq!(for_you.titles.len(), 8, "row must keep all 8 titles");
    let velt_in_first_6 = for_you
        .titles
        .iter()
        .take(6)
        .filter(|id| {
            input
                .titles
                .get(*id)
                .is_some_and(|facts| facts.directors.iter().any(|dir| dir == "Clara Velt"))
        })
        .count();
    assert_eq!(velt_in_first_6, 1, "at most 1 Velt film in first 6 slots");
    let velt_after_6 = for_you
        .titles
        .iter()
        .skip(6)
        .filter(|id| {
            input
                .titles
                .get(*id)
                .is_some_and(|facts| facts.directors.iter().any(|dir| dir == "Clara Velt"))
        })
        .count();
    assert_eq!(
        velt_after_6, 2,
        "remaining Velt films must follow after place 6"
    );

    let series_row = out
        .rows
        .iter()
        .find(|row| row.key == RowKey::SeriesToStart)
        .unwrap();
    assert_eq!(series_row.titles.len(), 8);
    let koster_in_first_6 = series_row
        .titles
        .iter()
        .take(6)
        .filter(|id| {
            input
                .titles
                .get(*id)
                .is_some_and(|facts| facts.directors.iter().any(|dir| dir == "Bram Koster"))
        })
        .count();
    assert_eq!(
        koster_in_first_6, 1,
        "at most 1 title by same creator in first 6 slots; unknown creators fill slots 1..5"
    );
}

#[test]
fn r54_r68_score_gate_applies_before_short_series_boost_and_few_seeds_needs_4_personal() {
    // Short-series boost must NOT lift a < 0.35 series past the 0.35 gate.
    let mut input = base_input();
    input.config.scoring.jitter_amplitude = 0.0;
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 1), movie_facts(1));
    // Seed weight ~0.35 (finished movie watched ~180 days ago -> ~0.353).
    input.movies.push(watch_movie(1, 0.0, 110, 180, true));

    let mut recs = Vec::new();
    for num in 10..20_u64 {
        let mut show = series_facts(num, &[2]); // <= 3 seasons -> eligible for 1.10 boost
        show.released = Some("2020-01-01".to_owned()); // F = 0
        show.vote_average = 6.2; // low Q so base score sits in (0.318, 0.35)
        show.vote_count = 1500;
        show.popularity = 10.0;
        input.titles.insert(show.id.clone(), show);
        recs.push(SeedListEntry {
            id: TitleId::tmdb(Kind::Series, num),
            rank: 15, // rank_factor = 0.60
            from_similar: false,
        });
    }
    input.seed_lists.insert(TitleId::tmdb(Kind::Movie, 1), recs);
    let out = recommend(&input);
    // Raw score sits in [0.32, 0.35) so x1.10 must not lift it past the 0.35 gate.
    assert!(
        out.rows.iter().all(|row| row.key != RowKey::SeriesToStart),
        "short_series_boost must not push < 0.35 series past the 0.35 gate"
    );

    // With 1..=3 seeds, For you requires >= 4 personal titles >= 0.35.
    let mut few = base_input();
    few.config.scoring.jitter_amplitude = 0.0;
    few.titles
        .insert(TitleId::tmdb(Kind::Movie, 1), movie_facts(1));
    few.movies.push(watch_movie(1, 0.0, 110, 0, true));
    for num in 50..70_u64 {
        let mov = movie_facts(num);
        few.popular_pool.push(mov.id.clone());
        few.titles.insert(mov.id.clone(), mov);
    }
    // Only 3 personal titles >= 0.35 -> For you MUST be skipped silently.
    let mut three_recs = Vec::new();
    for num in 10..13_u64 {
        few.titles
            .insert(TitleId::tmdb(Kind::Movie, num), movie_facts(num));
        three_recs.push(SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, num),
            rank: 1,
            from_similar: false,
        });
    }
    few.seed_lists
        .insert(TitleId::tmdb(Kind::Movie, 1), three_recs);
    let out_3 = recommend(&few);
    assert!(
        out_3.rows.iter().all(|row| row.key != RowKey::ForYou),
        "For you must be skipped with only 3 personal titles"
    );

    // Add 4th personal title >= 0.35 -> For you now appears!
    few.titles
        .insert(TitleId::tmdb(Kind::Movie, 13), movie_facts(13));
    few.seed_lists
        .get_mut(&TitleId::tmdb(Kind::Movie, 1))
        .unwrap()
        .push(SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, 13),
            rank: 1,
            from_similar: false,
        });
    let out_4 = recommend(&few);
    assert!(
        out_4.rows.iter().any(|row| row.key == RowKey::ForYou),
        "For you must appear with 4 personal titles >= 0.35"
    );
}

#[test]
fn r59_hero_rule_1_uses_last_touch_even_when_new_season_aired() {
    let mut input = base_input();
    let mut show = series_facts(20, &[2, 1]);
    show.aired_episodes
        .iter_mut()
        .find(|episode| episode.season == 2 && episode.episode == 1)
        .unwrap()
        .air_date = Some("2026-12-28".to_owned());
    input.titles.insert(show.id.clone(), show);
    input.episodes.push(watch_ep(20, 1, 1, 0.0, 45, 200, true));
    input.episodes.push(watch_ep(20, 1, 2, 0.0, 45, 200, true));

    // Also include a popular movie so Pick hero can take over.
    let mut pop = movie_facts(50);
    pop.vote_average = 8.0;
    input.popular_pool.push(pop.id.clone());
    input.titles.insert(pop.id.clone(), pop);

    let out = recommend(&input);
    // Still shows up in Continue Watching because of new S2E1!
    assert_eq!(
        out.continue_items.first().map(|item| &item.id),
        Some(&TitleId::tmdb(Kind::Series, 20))
    );
    // But Hero rule 1 looks at `last_touch_ms` (200d ago > 2d), so it does NOT take Hero!
    assert_eq!(
        out.hero,
        Some(Hero {
            id: TitleId::tmdb(Kind::Movie, 50),
            from: HeroFrom::Pick,
        })
    );
    assert!(
        out.why.hero.rejected.iter().any(
            |rej| rej.id == TitleId::tmdb(Kind::Series, 20) && rej.reason == "cw_stale_over_2d"
        )
    );
}

#[test]
fn r63_hero_falls_back_through_for_you_popular_wr68_and_first_popular_backdrop() {
    let mut input = base_input();
    input.config.scoring.jitter_amplitude = 0.0;
    for seed in 1..=4_u64 {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, seed), movie_facts(seed));
        input.movies.push(watch_movie(seed, 0.0, 110, 70, true));
    }
    // For you has 10 movies, ALL without backdrop -> cannot supply Pick hero.
    for idx in 0..10_u64 {
        let num = 100 + idx;
        let mut mov = movie_facts(num);
        mov.has_backdrop = false;
        input.titles.insert(mov.id.clone(), mov);
        let owner = (idx % 4) + 1;
        input
            .seed_lists
            .entry(TitleId::tmdb(Kind::Movie, owner))
            .or_default()
            .push(SeedListEntry {
                id: TitleId::tmdb(Kind::Movie, num),
                rank: 1,
                from_similar: false,
            });
    }
    // Popular has:
    // - 200: wide picture, WR < 6.8 (6.2)
    // - 201: wide picture, WR >= 6.8 (7.8), shown as hero yesterday (cooldown!)
    // - 202: wide picture, WR >= 6.8 (7.8), NOT recent hero -> wins step 3!
    for (num, avg) in [(200_u64, 6.2), (201, 7.8), (202, 7.8)] {
        let mut mov = movie_facts(num);
        mov.vote_average = avg;
        mov.vote_count = 3000;
        mov.has_backdrop = true;
        input.popular_pool.push(mov.id.clone());
        input.titles.insert(mov.id.clone(), mov);
    }
    input.recent_heroes.push(HeroShown {
        title: TitleId::tmdb(Kind::Movie, 201),
        day: "2026-12-28".to_owned(),
    });

    let out1 = recommend(&input);
    assert_eq!(
        out1.hero,
        Some(Hero {
            id: TitleId::tmdb(Kind::Movie, 202),
            from: HeroFrom::Pick,
        }),
        "must fall back from For you to best Popular with WR >= 6.8 and not recent hero"
    );

    // Now also put 202 on 7d hero cooldown -> NO Popular title satisfies WR >= 6.8 & !recent,
    // so step 4 picks the FIRST title of Popular with a wide picture (200)!
    input.recent_heroes.push(HeroShown {
        title: TitleId::tmdb(Kind::Movie, 202),
        day: "2026-12-27".to_owned(),
    });
    let out2 = recommend(&input);
    assert_eq!(
        out2.hero,
        Some(Hero {
            id: TitleId::tmdb(Kind::Movie, 200),
            from: HeroFrom::Pick,
        }),
        "must fall back to first title of Popular with a wide picture"
    );
}

#[test]
fn r66_second_because_row_requires_at_least_10_active_seeds() {
    let make = |seed_count: u64| -> usize {
        let mut input = base_input();
        input.config.scoring.jitter_amplitude = 0.0;
        for seed in 1..=seed_count {
            input
                .titles
                .insert(TitleId::tmdb(Kind::Movie, seed), movie_facts(seed));
            input
                .movies
                .push(watch_movie(seed, 0.0, 110, seed.cast_signed(), true));
            let mut recs = Vec::new();
            for off in 0..24_u64 {
                let num = seed * 100 + off;
                input
                    .titles
                    .insert(TitleId::tmdb(Kind::Movie, num), movie_facts(num));
                recs.push(SeedListEntry {
                    id: TitleId::tmdb(Kind::Movie, num),
                    rank: 1,
                    from_similar: false,
                });
            }
            input
                .seed_lists
                .insert(TitleId::tmdb(Kind::Movie, seed), recs);
        }
        let out = recommend(&input);
        out.rows
            .iter()
            .filter(|row| row.key == RowKey::BecauseYouWatched)
            .count()
    };

    assert_eq!(make(3), 1, "3 seeds must yield at most 1 because row");
    assert_eq!(make(4), 2, "4 seeds may yield 2 because rows");
    assert_eq!(make(7), 2, "7 seeds must yield at most 2 because rows");
    assert_eq!(make(8), 3, "8 seeds may yield 3 because rows");
}

#[test]
fn r70_r80_saved_started_series_without_episode_list_stands_in_started() {
    let mut input = base_input();
    // Saved series whose episode list (`aired_episodes` and `seasons`) is not known yet.
    let mut show = series_facts(50, &[]);
    show.seasons.clear();
    show.aired_episodes.clear();
    input.titles.insert(show.id.clone(), show);
    input.saved.push(SavedItem {
        title: TitleId::tmdb(Kind::Series, 50),
        saved_at_ms: Some(days_ago(10)),
    });
    // Viewer completed S1E1 (a real start!).
    input.episodes.push(watch_ep(50, 1, 1, 0.0, 45, 2, true));

    let out = recommend(&input);
    let started = out
        .saved_sections
        .iter()
        .find(|sec| sec.key == RowKey::ListStarted)
        .expect("started saved series without episode list must appear in Started");
    assert!(started.titles.contains(&TitleId::tmdb(Kind::Series, 50)));
    assert!(
        out.saved_sections
            .iter()
            .find(|sec| sec.key == RowKey::ListSeries)
            .is_none_or(|sec| !sec.titles.contains(&TitleId::tmdb(Kind::Series, 50)))
    );
}

#[test]
fn r71_cold_start_puts_popular_first_sorts_by_q_then_popularity_and_popular_wr7_hero() {
    let mut input = base_input();
    input.config.scoring.jitter_amplitude = 0.0;

    // Popular pool overlaps with short high-rated movies so old order would steal Popular's top hero.
    for num in 1..=16_u64 {
        let mut mov = movie_facts(num);
        mov.minutes = Some(100);
        mov.vote_average = if num == 1 { 6.5 } else { 8.0 };
        mov.vote_count = 3000;
        input.popular_pool.push(mov.id.clone());
        input.titles.insert(mov.id.clone(), mov);
    }
    // Movie fillers for film_tonight: both 100 and 101 saturate Q = 1.0 (WR >= 8.0),
    // but 100 has higher WR (8.5) & low popularity (20), while 101 has WR 8.2 & high popularity (95).
    // Ordering by Q then popularity must put 101 BEFORE 100!
    let mut hi_wr_low_pop = movie_facts(100);
    hi_wr_low_pop.vote_average = 8.5;
    hi_wr_low_pop.vote_count = 3000;
    hi_wr_low_pop.popularity = 20.0;
    let mut sat_q_hi_pop = movie_facts(101);
    sat_q_hi_pop.vote_average = 8.2;
    sat_q_hi_pop.vote_count = 3000;
    sat_q_hi_pop.popularity = 95.0;
    input.movie_general_fillers.push(hi_wr_low_pop.id.clone());
    input.movie_general_fillers.push(sat_q_hi_pop.id.clone());
    input.titles.insert(hi_wr_low_pop.id.clone(), hi_wr_low_pop);
    input.titles.insert(sat_q_hi_pop.id.clone(), sat_q_hi_pop);
    for num in 102..117_u64 {
        let mut mov = movie_facts(num);
        mov.vote_average = 7.4;
        mov.vote_count = 2000;
        mov.popularity = 40.0;
        input.movie_general_fillers.push(mov.id.clone());
        input.titles.insert(mov.id.clone(), mov);
    }
    for num in 200..215_u64 {
        let mut show = series_facts(num, &[2]);
        show.vote_average = 7.5;
        show.vote_count = 2000;
        input.series_general_fillers.push(show.id.clone());
        input.titles.insert(show.id.clone(), show);
    }

    let out = recommend(&input);
    let row_keys: Vec<RowKey> = out.rows.iter().map(|row| row.key).collect();
    assert_eq!(
        row_keys,
        [
            RowKey::MovieTonight,
            RowKey::SeriesToStart,
            RowKey::StreamingInCountry,
        ]
    );
    // Hero is top of Popular with WR >= 7 -> movie-2 (since movie-1 has WR 6.5 < 7).
    assert_eq!(
        out.hero,
        Some(Hero {
            id: TitleId::tmdb(Kind::Movie, 2),
            from: HeroFrom::Pick,
        })
    );
    let tonight = out
        .rows
        .iter()
        .find(|row| row.key == RowKey::MovieTonight)
        .unwrap();
    assert_eq!(
        tonight.titles[0],
        TitleId::tmdb(Kind::Movie, 101),
        "Q=1.0 tie must break by popularity (101 before 100), got {:?}",
        &tonight.titles[..2]
    );
}

#[test]
fn r73_few_seeds_general_half_enforces_vote_count_and_seed_collection_filters() {
    let mut input = base_input();
    input.config.scoring.jitter_amplitude = 0.0;
    // 1 active seed: part 1 of collection 777.
    let mut seed1 = movie_facts(1);
    seed1.collection = Some(777);
    seed1.released = Some("2020-01-01".to_owned());
    input.titles.insert(seed1.id.clone(), seed1);
    input.movies.push(watch_movie(1, 0.0, 110, 0, true));

    let mut part2 = movie_facts(2);
    part2.collection = Some(777);
    part2.released = Some("2022-01-01".to_owned());
    let mut part3 = movie_facts(3);
    part3.collection = Some(777);
    part3.released = Some("2024-01-01".to_owned());
    input.titles.insert(part2.id.clone(), part2);
    input.titles.insert(part3.id.clone(), part3);
    input.collections.insert(
        777,
        vec![
            TitleId::tmdb(Kind::Movie, 1),
            TitleId::tmdb(Kind::Movie, 2),
            TitleId::tmdb(Kind::Movie, 3),
        ],
    );

    // 6 valid personal recs for seed 1.
    let mut recs = Vec::new();
    for num in 10..16_u64 {
        input
            .titles
            .insert(TitleId::tmdb(Kind::Movie, num), movie_facts(num));
        recs.push(SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, num),
            rank: 1,
            from_similar: false,
        });
    }
    input.seed_lists.insert(TitleId::tmdb(Kind::Movie, 1), recs);

    // Popular pool contains a low-vote movie (50), collection part 3 (3), plus valid movies (60..70).
    let mut low_vote = movie_facts(50);
    low_vote.vote_count = 5; // < 20
    input.titles.insert(low_vote.id.clone(), low_vote);
    input.popular_pool.push(TitleId::tmdb(Kind::Movie, 50));
    input.popular_pool.push(TitleId::tmdb(Kind::Movie, 3));
    for num in 60..70_u64 {
        let mov = movie_facts(num);
        input.popular_pool.push(mov.id.clone());
        input.titles.insert(mov.id.clone(), mov);
    }

    let out = recommend(&input);
    let for_you = out
        .rows
        .iter()
        .find(|row| row.key == RowKey::ForYou)
        .unwrap();
    assert!(!for_you.titles.contains(&TitleId::tmdb(Kind::Movie, 50)));
    assert!(!for_you.titles.contains(&TitleId::tmdb(Kind::Movie, 3)));
}

#[test]
fn r81_top_genre_discover_fillers_always_precede_general_pool_fillers() {
    let mut input = base_input();
    input.config.scoring.jitter_amplitude = 0.0;
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 1), movie_facts(1));
    input.movies.push(watch_movie(1, 0.0, 110, 0, true));

    // 4 top-genre Discover movie fillers with modest rating (7.0).
    for num in 100..104_u64 {
        let mut mov = movie_facts(num);
        mov.vote_average = 7.0;
        mov.popularity = 20.0;
        input.movie_fillers.push(mov.id.clone());
        input.titles.insert(mov.id.clone(), mov);
    }
    // 10 general-pool movie fillers with much higher rating (8.9) & popularity (99).
    for num in 200..210_u64 {
        let mut mov = movie_facts(num);
        mov.vote_average = 8.9;
        mov.popularity = 99.0;
        input.movie_general_fillers.push(mov.id.clone());
        input.titles.insert(mov.id.clone(), mov);
    }

    let out = recommend(&input);
    let tonight = out
        .rows
        .iter()
        .find(|row| row.key == RowKey::MovieTonight)
        .unwrap();
    // All 4 top-genre fillers MUST appear in slots 0..4 before ANY general filler!
    let first_four: BTreeSet<TitleId> = tonight.titles.iter().take(4).cloned().collect();
    let expected_genre: BTreeSet<TitleId> = (100..104_u64)
        .map(|num| TitleId::tmdb(Kind::Movie, num))
        .collect();
    assert_eq!(
        first_four, expected_genre,
        "all top-genre fillers must precede general-pool fillers: {:?}",
        tonight.titles
    );
    // Remaining slots draw from general pool only after top-genre fillers are exhausted.
    assert!(tonight.titles.len() >= 8);
    assert!(
        tonight
            .titles
            .iter()
            .skip(4)
            .all(|id| matches!(id.tmdb_ref(), Some((Kind::Movie, 200..=209))))
    );
}

#[test]
fn r84_r88_r95_r96_r97_all_new_config_keys_work_and_unknown_keys_fail() {
    let cfg = RecommenderConfig::from_toml_overlay(
        r"
[candidates]
details_fetch_pool_reserve_max = 10
discover_filler_min_votes = 900
[availability]
home_release_fallback_months = 6
[rows]
max_per_director_in_first_slots = 2
director_cap_slots = 4
because_second_row_min_seeds = 5
[continue_watching]
order_binge_min_days = 3
order_binge_window_days = 10
[logging]
failed_play_retention_days = 180
why_rejected_max = 3
",
    )
    .unwrap();
    assert_eq!(cfg.candidates.details_fetch_pool_reserve_max, 10);
    assert_eq!(cfg.candidates.discover_filler_min_votes, 900);
    assert_eq!(cfg.availability.home_release_fallback_months, 6);
    assert_eq!(cfg.rows.max_per_director_in_first_slots, 2);
    assert_eq!(cfg.rows.director_cap_slots, 4);
    assert_eq!(cfg.rows.because_second_row_min_seeds, 5);
    assert_eq!(cfg.continue_watching.order_binge_min_days, 3);
    assert_eq!(cfg.continue_watching.order_binge_window_days, 10);
    assert_eq!(cfg.logging.failed_play_retention_days, 180);
    assert_eq!(cfg.logging.why_rejected_max, 3);

    // Unknown keys still fail.
    assert!(RecommenderConfig::from_toml_overlay("[logging]\nunknown_knob = 1\n").is_err());

    // home_release_fallback_months = 6 makes a 7-month-old cinema movie count as out at home.
    let mut mov = movie_facts(99);
    mov.released = Some("2026-05-01".to_owned());
    mov.home_release = None;
    let today = Date::parse(TODAY).unwrap();
    assert!(!mov.is_out_at_home(today, 12));
    assert!(mov.is_out_at_home(today, 6));

    // why_rejected_max = 3 caps rejected entries per row at 3.
    let mut input = base_input();
    input.config = cfg;
    input
        .titles
        .insert(TitleId::tmdb(Kind::Movie, 1), movie_facts(1));
    input.movies.push(watch_movie(1, 0.0, 110, 0, true));
    let mut recs = Vec::new();
    for num in 10..30_u64 {
        let mut mov = movie_facts(num);
        if num >= 20 {
            mov.adult = true; // 10 rejected candidates
        }
        input.titles.insert(mov.id.clone(), mov);
        recs.push(SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, num),
            rank: 1,
            from_similar: false,
        });
    }
    input.seed_lists.insert(TitleId::tmdb(Kind::Movie, 1), recs);
    let out = recommend(&input);
    let for_you = out
        .why
        .rows
        .iter()
        .find(|row| row.key == RowKey::ForYou)
        .unwrap();
    assert_eq!(for_you.rejected.len(), 3);
}

#[test]
fn r86_two_percent_uncached_movie_leaves_entire_output_and_why_byte_for_byte_identical() {
    let mut without = base_input();
    without.config.scoring.jitter_amplitude = 0.0;
    for seed in 1..=4_u64 {
        without
            .titles
            .insert(TitleId::tmdb(Kind::Movie, seed), movie_facts(seed));
        without
            .movies
            .push(watch_movie(seed, 0.0, 110, seed.cast_signed(), true));
    }
    let mut recs = Vec::new();
    for num in 50..80_u64 {
        let mut mov = movie_facts(num);
        mov.vote_average = 7.6;
        mov.vote_count = 300;
        without.titles.insert(mov.id.clone(), mov);
        recs.push(SeedListEntry {
            id: TitleId::tmdb(Kind::Movie, num),
            rank: usize::try_from(num - 49).unwrap(),
            from_similar: false,
        });
        without.popular_pool.push(TitleId::tmdb(Kind::Movie, num));
    }
    without
        .seed_lists
        .insert(TitleId::tmdb(Kind::Movie, 1), recs);

    // Add a brand-new outside movie (never cached before) with extreme rating 1.5, watched for 2%.
    let mut with_2pct = without.clone();
    let mut unseen = movie_facts(9999);
    unseen.vote_average = 1.5;
    unseen.vote_count = 5000;
    unseen.minutes = Some(150);
    with_2pct.titles.insert(unseen.id.clone(), unseen);
    with_2pct
        .movies
        .push(watch_movie(9999, 0.02, 150, 0, false));

    let out_without = recommend(&without);
    let out_with = recommend(&with_2pct);
    assert_eq!(
        serde_json::to_vec(&out_without).unwrap(),
        serde_json::to_vec(&out_with).unwrap(),
        "entire Output (including C, scores, and why) must be byte-for-byte identical"
    );
    assert_eq!(history(&without), history(&with_2pct));
}

#[test]
fn r92_series_release_checks_only_first_air_date_and_ignores_status() {
    let today = Date::parse(TODAY).unwrap();

    // First air date is today, status is Planned / In Production / Rumored -> STILL released!
    for status in ["Planned", "In Production", "Rumored"] {
        let mut show = series_facts(1, &[4]);
        show.released = Some(TODAY.to_owned());
        show.home_release = None;
        show.status = Some(status.to_owned());
        assert!(
            show.is_released(today),
            "series with first_air_date <= today and status '{status}' must be released"
        );
        assert!(show.is_out_at_home(today, 12));
    }

    // First air date is tomorrow, even if status is Returning Series and home_release is earlier -> NOT released!
    let mut future = series_facts(2, &[4]);
    future.released = Some("2026-12-30".to_owned());
    future.home_release = Some("2026-01-01".to_owned());
    future.status = Some("Returning Series".to_owned());
    assert!(!future.is_released(today));
    assert!(!future.is_out_at_home(today, 12));
}
