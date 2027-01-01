//! Automated sanity checks across many seeded synthetic households (zero new dependencies).
//! Verifies every v1 invariant across cold-start, few-seed, mature, heavy-franchise, barely-started,
//! stale-CW, newly-aired, failed-play, cinema-only and colliding movie/series-id households.
use std::collections::{BTreeMap, BTreeSet};

use recommender::{
    DAY_MS, Date, EpisodeAir, FailedPlay, HeroFrom, HeroShown, Input, Kind, MINUTE_MS,
    ROW_EXTENDED_MAX, RecommenderConfig, RowKey, SavedItem, SeasonInfo, SeedListEntry, TitleFacts,
    TitleId, WatchEpisode, WatchMovie, history, is_real_start, recommend,
};

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mix = self.0;
        mix = (mix ^ (mix >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mix = (mix ^ (mix >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        mix ^ (mix >> 31)
    }

    fn range(&mut self, max: u64) -> u64 {
        if max == 0 { 0 } else { self.next_u64() % max }
    }

    fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / ((1_u64 << 53) as f64)
    }
}

fn synthetic_household(seed_val: u64) -> Input {
    let mut rng = Rng(seed_val ^ 0x517C_C1B7_2722_0A95);
    let cfg = RecommenderConfig::from_builtin().unwrap_or_else(|err| {
        assert_eq!(err, "");
        RecommenderConfig::default()
    });
    let day_offset = i64::try_from(rng.range(20)).unwrap_or(0);
    let base_date = Date::parse("2026-12-10").unwrap_or(Date {
        year: 2026,
        month: 12,
        day: 10,
    });
    let today = Date::from_epoch_days(base_date.epoch_days() + day_offset);
    let now_ms = today.to_unix_ms() + 14 * 3_600_000;

    let mut titles: BTreeMap<TitleId, TitleFacts> = BTreeMap::new();
    let mut collections: BTreeMap<u64, Vec<TitleId>> = BTreeMap::new();
    let all_genres = [
        "action",
        "adventure",
        "comedy",
        "crime",
        "drama",
        "sci-fi",
        "thriller",
    ];
    let pick_genre = |idx: u64| -> String {
        all_genres
            .get(usize::try_from(idx % 7).unwrap_or(0))
            .copied()
            .unwrap_or("drama")
            .to_owned()
    };

    // 120 movies (including 6 franchises of 5 films each, cinema-only, future, adult, low-vote, no-poster).
    for num in 1..=120_u64 {
        let id = TitleId::tmdb(Kind::Movie, num);
        let col = if num <= 30 {
            Some(((num - 1) / 5) + 1)
        } else {
            None
        };
        let year = 2015 + (num % 12);
        let released = if num == 118 {
            "2027-05-01".to_owned()
        } else if num == 117 {
            "2026-12-01".to_owned()
        } else {
            format!("{year:04}-{:02}-15", (num % 12) + 1)
        };
        let home_release = if num == 117 || num == 118 {
            None
        } else {
            Some(released.clone())
        };
        let facts = TitleFacts {
            id: id.clone(),
            kind: Kind::Movie,
            name: format!("Movie {num}"),
            released: Some(released),
            home_release,
            has_release_info: true,
            status: Some(
                if num == 119 {
                    "In Production"
                } else {
                    "Released"
                }
                .to_owned(),
            ),
            minutes: Some(if num.is_multiple_of(7) {
                145
            } else {
                90 + u32::try_from(num % 30).unwrap_or(0)
            }),
            collection: col,
            genres: vec![pick_genre(num), pick_genre(num + 2)],
            directors: if num.is_multiple_of(3) {
                Vec::new()
            } else {
                vec![format!("Director {}", num % 12)]
            },
            vote_average: 5.8 + (num % 30) as f64 * 0.1,
            vote_count: if num == 116 {
                10
            } else {
                150 + u32::try_from(num * 30).unwrap_or(0)
            },
            popularity: 10.0 + rng.unit() * 100.0,
            adult: num == 120,
            has_poster: num != 115,
            has_backdrop: !num.is_multiple_of(5),
            has_country_provider: Some(!num.is_multiple_of(3)),
            seasons: Vec::new(),
            aired_episodes: Vec::new(),
        };
        if let Some(col_id) = col {
            collections.entry(col_id).or_default().push(id.clone());
        }
        titles.insert(id, facts);
    }

    // 80 series (deliberately reusing numbers 1..=80 so movie-N and series-N collide if keyed by number!).
    for num in 1..=80_u64 {
        let id = TitleId::tmdb(Kind::Series, num);
        let num_seasons = u32::try_from((num % 5) + 1).unwrap_or(1);
        let mut seasons = Vec::new();
        let mut aired = Vec::new();
        for season in 1..=num_seasons {
            seasons.push(SeasonInfo {
                number: season,
                aired_episodes: 6,
                total_episodes: 6,
            });
            for episode in 1..=6 {
                let air = if num.is_multiple_of(11) && season == num_seasons && episode == 6 {
                    today.subtract_days(3).to_iso()
                } else {
                    "2023-05-01".to_owned()
                };
                aired.push(EpisodeAir {
                    season,
                    episode,
                    air_date: Some(air),
                    minutes: Some(45),
                });
            }
        }
        let facts = TitleFacts {
            id: id.clone(),
            kind: Kind::Series,
            name: format!("Series {num}"),
            released: Some(
                if num == 80 {
                    "2027-04-01"
                } else {
                    "2023-05-01"
                }
                .to_owned(),
            ),
            home_release: Some(
                if num == 80 {
                    "2027-04-01"
                } else {
                    "2023-05-01"
                }
                .to_owned(),
            ),
            has_release_info: true,
            status: Some("Returning Series".to_owned()),
            minutes: Some(45),
            collection: None,
            genres: vec![pick_genre(num)],
            directors: if num.is_multiple_of(4) {
                Vec::new()
            } else {
                vec![format!("Creator {}", num % 10)]
            },
            vote_average: 6.2 + (num % 26) as f64 * 0.1,
            vote_count: if num == 79 {
                5
            } else {
                100 + u32::try_from(num * 25).unwrap_or(0)
            },
            popularity: 10.0 + rng.unit() * 100.0,
            adult: false,
            has_poster: num != 78,
            has_backdrop: !num.is_multiple_of(4),
            has_country_provider: Some(!num.is_multiple_of(4)),
            seasons,
            aired_episodes: aired,
        };
        titles.insert(id, facts);
    }

    // One non-TMDB aio-... title.
    let aio_id = TitleId::raw("aio-0123456789abcdef0123456789abcdef");
    titles.insert(
        aio_id.clone(),
        TitleFacts {
            id: aio_id.clone(),
            kind: Kind::Movie,
            name: "Private Recording".to_owned(),
            released: Some("2025-01-01".to_owned()),
            home_release: Some("2025-01-01".to_owned()),
            has_release_info: true,
            status: Some("Released".to_owned()),
            minutes: Some(90),
            collection: None,
            genres: Vec::new(),
            directors: Vec::new(),
            vote_average: 0.0,
            vote_count: 0,
            popularity: 0.0,
            adult: false,
            has_poster: false,
            has_backdrop: false,
            has_country_provider: None,
            seasons: Vec::new(),
            aired_episodes: Vec::new(),
        },
    );

    // Choose household archetype: 0 seeds, 1..3 seeds, 4..9 seeds, or 10..18 seeds.
    let target_watched_movies = match seed_val % 4 {
        0 => 0,
        1 => 1 + rng.range(2),
        2 => 4 + rng.range(5),
        _ => 10 + rng.range(8),
    };
    let mut movies = Vec::new();
    let mut used_movies = BTreeSet::new();
    for _ in 0..target_watched_movies {
        let num = 1 + rng.range(90);
        if !used_movies.insert(num) {
            continue;
        }
        let mode = rng.range(5);
        let days = i64::try_from(rng.range(180)).unwrap_or(0);
        let (position_ms, at, finished) = match mode {
            0 => (2 * MINUTE_MS, 0.02, false),  // barely started!
            1 => (35 * MINUTE_MS, 0.35, false), // in progress or stale
            2 => (65 * MINUTE_MS, 0.65, false), // mid-high
            _ => (0, 0.0, true),                // finished
        };
        let duration_ms = 100 * MINUTE_MS;
        movies.push(WatchMovie {
            title: TitleId::tmdb(Kind::Movie, num),
            is_finished: finished,
            play_count: if finished {
                1 + u32::try_from(rng.range(2)).unwrap_or(0)
            } else {
                0
            },
            position_ms,
            duration_ms,
            at,
            last_ms: now_ms - days * DAY_MS,
        });
    }
    // Always inject a barely-started movie into half the households.
    if seed_val % 2 == 1 {
        let num = 95;
        movies.push(WatchMovie {
            title: TitleId::tmdb(Kind::Movie, num),
            is_finished: false,
            play_count: 0,
            position_ms: 2 * MINUTE_MS,
            duration_ms: 120 * MINUTE_MS,
            at: 2.0 / 120.0,
            last_ms: now_ms,
        });
    }
    if seed_val.is_multiple_of(5) {
        movies.push(WatchMovie {
            title: aio_id,
            is_finished: false,
            play_count: 0,
            position_ms: 40 * MINUTE_MS,
            duration_ms: 90 * MINUTE_MS,
            at: 40.0 / 90.0,
            last_ms: now_ms - 2 * DAY_MS,
        });
    }

    let target_watched_series = match seed_val % 4 {
        0 => 0,
        1 => rng.range(2),
        _ => 2 + rng.range(6),
    };
    let mut episodes = Vec::new();
    let mut used_series = BTreeSet::new();
    for _ in 0..target_watched_series {
        let num = 1 + rng.range(50);
        if !used_series.insert(num) {
            continue;
        }
        let ep_count = u32::try_from(1 + rng.range(10)).unwrap_or(1);
        let base_days = i64::try_from(rng.range(100)).unwrap_or(0);
        for idx in 0..ep_count {
            let season = 1 + idx / 6;
            let episode = 1 + idx % 6;
            let day = (base_days - i64::from(idx / 2)).max(0);
            episodes.push(WatchEpisode {
                title: TitleId::tmdb(Kind::Series, num),
                season,
                episode,
                is_finished: true,
                play_count: 1,
                position_ms: 0,
                duration_ms: 45 * MINUTE_MS,
                at: 0.0,
                last_ms: now_ms - day * DAY_MS,
            });
        }
    }

    // Build TMDB recommendation lists for every title in `titles` (simulating TMDB graph).
    let mut seed_lists: BTreeMap<TitleId, Vec<SeedListEntry>> = BTreeMap::new();
    let tmdb_ids: Vec<TitleId> = titles.keys().filter(|id| id.is_tmdb()).cloned().collect();
    let fallback_id = TitleId::tmdb(Kind::Movie, 1);
    for id in &tmdb_ids {
        let mut list = Vec::new();
        let mut seen = BTreeSet::new();
        seen.insert(id.clone());
        let len = 18 + usize::try_from(rng.range(20)).unwrap_or(0);
        for rank in 1..=len {
            let pick = tmdb_ids
                .get(usize::try_from(rng.range(tmdb_ids.len() as u64)).unwrap_or(0))
                .unwrap_or(&fallback_id);
            if seen.insert(pick.clone()) {
                list.push(SeedListEntry {
                    id: pick.clone(),
                    rank,
                    from_similar: false,
                });
            }
        }
        seed_lists.insert(id.clone(), list);
    }

    let saved: Vec<SavedItem> = (0..rng.range(12))
        .map(|_| {
            let pick = tmdb_ids
                .get(usize::try_from(rng.range(tmdb_ids.len() as u64)).unwrap_or(0))
                .unwrap_or(&fallback_id);
            SavedItem {
                title: pick.clone(),
                saved_at_ms: Some(now_ms - i64::try_from(rng.range(90)).unwrap_or(0) * DAY_MS),
            }
        })
        .collect();

    let failed_plays: Vec<FailedPlay> = (0..rng.range(4))
        .map(|_| {
            let pick = tmdb_ids
                .get(usize::try_from(rng.range(tmdb_ids.len() as u64)).unwrap_or(0))
                .unwrap_or(&fallback_id);
            FailedPlay {
                title: pick.clone(),
                count: u32::try_from(1 + rng.range(2)).unwrap_or(1),
                last_failed_ms: now_ms - i64::try_from(rng.range(60)).unwrap_or(0) * DAY_MS,
            }
        })
        .collect();

    let recent_heroes: Vec<HeroShown> = (1..=3)
        .map(|day_idx| HeroShown {
            title: tmdb_ids
                .get(usize::try_from(rng.range(tmdb_ids.len() as u64)).unwrap_or(0))
                .unwrap_or(&fallback_id)
                .clone(),
            day: today.subtract_days(day_idx).to_iso(),
        })
        .collect();

    let popular_pool: Vec<TitleId> = (35..=114)
        .map(|num| TitleId::tmdb(Kind::Movie, num))
        .chain((30..=75).map(|num| TitleId::tmdb(Kind::Series, num)))
        .collect();
    let movie_fillers: Vec<TitleId> = (31..=114)
        .map(|num| TitleId::tmdb(Kind::Movie, num))
        .collect();
    let series_fillers: Vec<TitleId> = (20..=77)
        .map(|num| TitleId::tmdb(Kind::Series, num))
        .collect();

    let mut disliked: BTreeMap<TitleId, i64> = BTreeMap::new();
    let target_dislikes = usize::try_from(rng.range(10)).unwrap_or(0);
    for idx in 0..target_dislikes {
        let num = 1 + rng.range(110);
        if num == 95 {
            continue;
        }
        let id = if idx % 3 == 0 && num <= 75 {
            TitleId::tmdb(Kind::Series, num)
        } else {
            TitleId::tmdb(Kind::Movie, num)
        };
        disliked.insert(id, now_ms - i64::try_from(idx + 1).unwrap_or(1) * DAY_MS);
    }

    Input {
        profile_id: format!("household-{seed_val}"),
        country: "NL".to_owned(),
        today: today.to_iso(),
        now_ms,
        config: cfg,
        movies,
        episodes,
        seen_elsewhere: Vec::new(),
        saved,
        dismissed_continue: BTreeMap::new(),
        disliked,
        failed_plays,
        recent_heroes,
        titles,
        seed_lists,
        collections,
        popular_pool,
        movie_fillers,
        series_fillers,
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

#[test]
fn s9_sanity_checks_hold_across_60_made_up_households() {
    for seed in 1..=60_u64 {
        let input = synthetic_household(seed);
        let today = Date::parse(&input.today).unwrap();
        let out = recommend(&input);

        // Determinism: identical input produces identical output.
        assert_eq!(out, recommend(&input), "seed {seed}: non-deterministic");

        // Identify all barely-started titles (movies with watch records, none reaching real start).
        let mut barely_started: BTreeSet<TitleId> = BTreeSet::new();
        for mov in &input.movies {
            let mins = input.titles.get(&mov.title).and_then(|info| info.minutes);
            if !is_real_start(
                mov.position_ms,
                mov.duration_ms,
                mov.at,
                mins,
                mov.is_finished,
                &input.config,
            ) {
                barely_started.insert(mov.title.clone());
            }
        }
        // Remove any title that ALSO had a real start elsewhere.
        for mov in &input.movies {
            let mins = input.titles.get(&mov.title).and_then(|info| info.minutes);
            if is_real_start(
                mov.position_ms,
                mov.duration_ms,
                mov.at,
                mins,
                mov.is_finished,
                &input.config,
            ) {
                barely_started.remove(&mov.title);
            }
        }

        // 1. Nothing barely started in hero, Continue watching, or history; nothing disliked in Pick hero, featured, suggestion rows, or picks.
        if let Some(hero) = &out.hero {
            if hero.from == HeroFrom::Pick {
                assert!(
                    !input.disliked.contains_key(&hero.id),
                    "seed {seed}: disliked title {} in Pick hero",
                    hero.id
                );
            }
            assert!(
                !barely_started.contains(&hero.id) || hero.from == HeroFrom::Pick,
                "seed {seed}: barely started title {} in CW hero",
                hero.id
            );
            // If hero is from Continue, it must be the top CW item.
            if hero.from == HeroFrom::Continue {
                assert_eq!(
                    out.continue_items.first().map(|item| &item.id),
                    Some(&hero.id)
                );
                assert!(out.featured.is_empty());
            } else {
                assert_eq!(out.featured.as_slice(), std::slice::from_ref(&hero.id));
            }
        }
        for id in &out.featured {
            assert!(
                !input.disliked.contains_key(id),
                "seed {seed}: disliked {id} in featured"
            );
        }
        for cont in &out.continue_items {
            assert!(
                !barely_started.contains(&cont.id),
                "seed {seed}: barely started in CW"
            );
            let max_idle = match input.titles.get(&cont.id).map(|facts| facts.kind) {
                Some(Kind::Series) => input.config.continue_watching.series_idle_days,
                _ => input.config.continue_watching.movie_idle_days,
            };
            assert!(
                cont.idle_days <= f64::from(max_idle) + 1e-9,
                "seed {seed}: CW item {} idle {:.2}d exceeds {max_idle}d",
                cont.id,
                cont.idle_days
            );
            let effective_idle =
                ((input.now_ms - cont.effective_ms) as f64 / DAY_MS as f64).max(0.0);
            assert!(
                effective_idle <= f64::from(max_idle) + 1e-9,
                "seed {seed}: CW item {} effective idle {:.2}d exceeds {max_idle}d",
                cont.id,
                effective_idle
            );
        }
        // #63 / #76: whenever any non-CW row contains a title with a wide picture (and not
        // failed in the last 30d or disliked), there must always be a hero.
        let any_non_cw_wide = out
            .rows
            .iter()
            .filter(|row| row.key != RowKey::ContinueWatching)
            .flat_map(|row| &row.titles)
            .any(|id| {
                !input.disliked.contains_key(id)
                    && input.titles.get(id).is_some_and(|facts| facts.has_backdrop)
                    && !input.failed_plays.iter().any(|failed| {
                        &failed.title == id
                            && failed.count > 0
                            && ((input.now_ms - failed.last_failed_ms) as f64 / DAY_MS as f64)
                                < f64::from(input.config.availability.failed_play_one_hide_days)
                    })
            });
        if any_non_cw_wide {
            assert!(
                out.hero.is_some(),
                "seed {seed}: expected a hero when a row has a title with a wide picture"
            );
        }
        for id in &out.picks {
            assert!(
                !input.disliked.contains_key(id),
                "seed {seed}: disliked {id} in picks"
            );
        }
        for hist in history(&input) {
            assert!(
                !barely_started.contains(&hist.id) || input.disliked.contains_key(&hist.id),
                "seed {seed}: barely started in history"
            );
        }

        // 2. No title twice on a page except in Continue watching.
        let mut seen_non_cw: BTreeSet<TitleId> = BTreeSet::new();
        let mut page_collections: BTreeMap<u64, usize> = BTreeMap::new();
        let active_seed_count = out.active_seeds.len();

        for (row_idx, row) in out.rows.iter().enumerate() {
            assert!(!row.titles.is_empty(), "seed {seed}: empty row {}", row.id);
            assert!(
                row.because
                    .as_ref()
                    .is_none_or(|because| !input.disliked.contains_key(&because.id)),
                "seed {seed}: disliked seed in because row {}",
                row.id
            );
            let ext = out
                .extended_rows
                .get(&row.id)
                .unwrap_or_else(|| panic!("seed {seed}: missing extended row {}", row.id));
            assert!(
                ext.starts_with(&row.titles),
                "seed {seed}: extended row {} prefix mismatch",
                row.id
            );
            assert!(
                ext.len() <= ROW_EXTENDED_MAX,
                "seed {seed}: extended row {} too long ({})",
                row.id,
                ext.len()
            );
            let ext_unique: BTreeSet<&TitleId> = ext.iter().collect();
            assert_eq!(
                ext_unique.len(),
                ext.len(),
                "seed {seed}: duplicate in extended row {}",
                row.id
            );
            if row.key == RowKey::ContinueWatching {
                assert_eq!(row_idx, 0, "seed {seed}: CW must be directly under hero");
                assert!(row.titles.len() <= input.config.continue_watching.max_items);
                continue;
            }
            for title_id in ext {
                assert!(
                    !input.disliked.contains_key(title_id),
                    "seed {seed}: disliked {title_id} in suggestion row {}",
                    row.id
                );
            }

            let mut row_collections: BTreeMap<u64, usize> = BTreeMap::new();
            let row_why = out.why.rows.iter().find(|why| why.id == row.id).unwrap();
            assert_eq!(row_why.placed.len(), row.titles.len());

            // 3. No personal row under its gate.
            if matches!(
                row.key,
                RowKey::ForYou
                    | RowKey::BecauseYouWatched
                    | RowKey::MovieTonight
                    | RowKey::SeriesToStart
            ) {
                assert!(
                    row.titles.len() >= input.config.rows.row_gate_min_titles,
                    "seed {seed}: row {} has {} < gate",
                    row.id,
                    row.titles.len()
                );
            }

            let mut top_seed_counts: BTreeMap<TitleId, usize> = BTreeMap::new();
            for (title_id, placed) in row.titles.iter().zip(&row_why.placed) {
                assert!(
                    seen_non_cw.insert(title_id.clone()),
                    "seed {seed}: duplicate title {title_id} on page in {}",
                    row.id
                );
                assert!(
                    title_id.is_tmdb(),
                    "seed {seed}: non-TMDB title {title_id} recommended"
                );

                let facts = input.titles.get(title_id).unwrap();
                // 4. Nothing not out in any personal row (and popular with cinema_only=hide).
                assert!(
                    facts.is_out_at_home(
                        today,
                        input.config.availability.home_release_fallback_months
                    ),
                    "seed {seed}: unreleased/cinema-only {title_id} in {}",
                    row.id
                );
                assert!(!facts.adult, "seed {seed}: adult {title_id} in {}", row.id);
                assert!(
                    facts.has_poster,
                    "seed {seed}: no-poster {title_id} in {}",
                    row.id
                );

                // 5. At most 1 of a collection per row and 2 per page.
                if let Some(col_id) = facts.collection {
                    *row_collections.entry(col_id).or_default() += 1;
                    *page_collections.entry(col_id).or_default() += 1;
                }

                // Track top seed for 40% share check on multi-seed rows (including fillers!).
                if let Some(top_src) = placed.sources.first() {
                    *top_seed_counts.entry(top_src.seed_id.clone()).or_default() += 1;
                }
            }

            // #53: At most `max_per_director_in_first_slots` titles per known director/creator
            // in the first `director_cap_slots` places of every non-CW row.
            let mut dir_counts: BTreeMap<String, usize> = BTreeMap::new();
            for title_id in row.titles.iter().take(input.config.rows.director_cap_slots) {
                if let Some(facts) = input.titles.get(title_id) {
                    let mut seen_on_title = BTreeSet::new();
                    for raw in &facts.directors {
                        let key = raw.trim().to_ascii_lowercase();
                        if !key.is_empty() && seen_on_title.insert(key.clone()) {
                            let count = dir_counts.entry(key.clone()).or_default();
                            *count += 1;
                            assert!(
                                *count <= input.config.rows.max_per_director_in_first_slots,
                                "seed {seed}: director '{key}' appeared {count} times in first {} slots of {}",
                                input.config.rows.director_cap_slots,
                                row.id
                            );
                        }
                    }
                }
            }

            for (col_id, count) in row_collections {
                assert!(
                    count <= input.config.rows.max_per_collection_per_row,
                    "seed {seed}: row {} had {count} titles in collection {col_id}",
                    row.id
                );
            }

            // 6. No seed over 40% in multi-seed rows with 4 or more active seeds.
            if active_seed_count >= input.config.rows.seed_share_cap_min_active_seeds
                && matches!(
                    row.key,
                    RowKey::ForYou | RowKey::MovieTonight | RowKey::SeriesToStart
                )
            {
                let total = row.titles.len();
                for (seed_id, count) in top_seed_counts {
                    let share = count as f64 / total as f64;
                    assert!(
                        share <= input.config.rows.max_seed_share + 1e-9,
                        "seed {seed}: row {} ({total} items) has {count} ({:.1}%) from {seed_id}",
                        row.id,
                        share * 100.0
                    );
                }
            }
        }

        for (col_id, count) in page_collections {
            assert!(
                count <= input.config.rows.max_per_collection_per_page,
                "seed {seed}: page had {count} titles in collection {col_id}"
            );
        }
    }
}
