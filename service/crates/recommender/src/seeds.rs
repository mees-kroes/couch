//! Watch-history definitions, seed weights, Continue watching classification, and history evaluation.
use std::collections::{BTreeMap, BTreeSet};

use crate::config::RecommenderConfig;
use crate::types::{
    ContinueItem, DAY_MS, Date, EpisodeAir, HistoryEntry, IgnoredWhy, Input, Kind, LastEpisode,
    MINUTE_MS, ModifierWhy, SeedResult, TitleFacts, TitleId, WatchEpisode, WatchMovie,
    clean_non_neg,
};

#[derive(Default)]
pub(crate) struct WatchSummary {
    pub active_seeds: Vec<SeedResult>,
    /// All qualifying seeds before the `max_seeds` (15) cap.
    pub all_qualifying_seeds: Vec<SeedResult>,
    /// Distinct known titles (finished, really started, seen elsewhere, or disliked).
    pub known_title_count: usize,
    /// Genres seen across all finished, really started, or seen-elsewhere titles.
    pub watched_genres: BTreeSet<String>,
    pub ignored_history: Vec<IgnoredWhy>,
    pub finished_titles: BTreeSet<TitleId>,
    pub real_started_titles: BTreeSet<TitleId>,
    /// Last real-start activity timestamp for every really-started movie or series (including
    /// series whose episode list is not known yet, so saved ones still land in Started).
    pub real_started_last_ms: BTreeMap<TitleId, i64>,
    /// Active Continue Watching items shown on home (ordered, capped at `max_items`).
    pub continue_items: Vec<ContinueItem>,
    /// All active Continue Watching items in order (uncapped, for `/api/row/continue`).
    pub all_continue_items: Vec<ContinueItem>,
    /// Titles that left Continue Watching by the idle rule (30d movie / 60d series), not dismissed.
    pub stale_continue_items: Vec<ContinueItem>,
    /// Resolved place for every non-finished title with a real start (for CW & Started cards).
    pub started_places: BTreeMap<TitleId, ContinueItem>,
}

struct ElsewhereEntry {
    seen_at_ms: i64,
    episodes: Option<u32>,
}

pub(crate) fn effective_progress(
    position_ms: u64,
    duration_ms: u64,
    at: f64,
    minutes: Option<u32>,
) -> f64 {
    let at = clean_non_neg(at);
    let runtime_ms = if duration_ms > 0 {
        Some(duration_ms)
    } else {
        minutes
            .filter(|&mins| mins > 0)
            .map(|mins| u64::from(mins) * MINUTE_MS)
    };
    let from_pos = match (position_ms > 0, runtime_ms) {
        (true, Some(runtime)) if runtime > 0 => {
            (position_ms as f64 / runtime as f64).clamp(0.0, 1.0)
        }
        _ => 0.0,
    };
    at.clamp(0.0, 1.0).max(from_pos)
}

pub(crate) fn is_real_start(
    position_ms: u64,
    duration_ms: u64,
    at: f64,
    minutes: Option<u32>,
    is_finished: bool,
    cfg: &RecommenderConfig,
) -> bool {
    if is_finished {
        return true;
    }
    let at = clean_non_neg(at);
    let min_ms = f64::from(cfg.real_start.min_minutes) * (MINUTE_MS as f64);
    let runtime_ms = if duration_ms > 0 {
        Some(duration_ms)
    } else {
        minutes
            .filter(|&mins| mins > 0)
            .map(|mins| u64::from(mins) * MINUTE_MS)
    };
    match runtime_ms {
        Some(runtime) if runtime > 0 => {
            let runtime_f = runtime as f64;
            let threshold_ms = min_ms.min(cfg.real_start.min_fraction * runtime_f);
            let watched_ms = if position_ms > 0 {
                (position_ms as f64).max(at.clamp(0.0, 1.0) * runtime_f)
            } else {
                at.clamp(0.0, 1.0) * runtime_f
            };
            watched_ms + 1e-6 >= threshold_ms
        }
        _ => {
            if position_ms > 0 {
                (position_ms as f64) + 1e-6 >= min_ms
            } else {
                at + 1e-9 >= cfg.real_start.min_fraction
            }
        }
    }
}

fn movie_finished_fraction(minutes: Option<u32>, duration_ms: u64, cfg: &RecommenderConfig) -> f64 {
    let short_ms = u64::from(cfg.completion.short_movie_max_minutes) * MINUTE_MS;
    let runtime_ms = minutes
        .filter(|&mins| mins > 0)
        .map(|mins| u64::from(mins) * MINUTE_MS)
        .or_else(|| (duration_ms > 0).then_some(duration_ms));
    if runtime_ms.is_some_and(|runtime| runtime < short_ms) {
        cfg.completion.short_movie_finished_fraction
    } else {
        cfg.completion.movie_finished_fraction
    }
}

pub(crate) fn is_movie_finished(
    movie: &WatchMovie,
    minutes: Option<u32>,
    cfg: &RecommenderConfig,
) -> bool {
    if movie.is_finished {
        return true;
    }
    let threshold = movie_finished_fraction(minutes, movie.duration_ms, cfg);
    let progress = effective_progress(movie.position_ms, movie.duration_ms, movie.at, minutes);
    progress + 1e-9 >= threshold
}

struct MergedMovie {
    ever_finished: bool,
    rewatched: bool,
    has_real_start: bool,
    furthest_progress: f64,
    active_resume_at: Option<f64>,
    last_real_ms: i64,
}

fn merge_movies(input: &Input) -> BTreeMap<TitleId, MergedMovie> {
    let cfg = &input.config;
    let mut grouped: BTreeMap<TitleId, Vec<&WatchMovie>> = BTreeMap::new();
    for entry in &input.movies {
        grouped.entry(entry.title.clone()).or_default().push(entry);
    }
    let mut merged = BTreeMap::new();
    for (id, rows) in grouped {
        let minutes = input.titles.get(&id).and_then(|facts| facts.minutes);
        let mut ever_finished = false;
        let mut earliest_finished_ms: Option<i64> = None;
        let mut latest_finished_ms: Option<i64> = None;
        let mut max_play_count = 0_u32;
        let mut has_real_start = false;
        let mut furthest_progress = 0.0_f64;
        let mut last_real_ms = 0_i64;

        // Pass 1: determine whether the movie was ever finished and when.
        for row in &rows {
            max_play_count = max_play_count.max(row.play_count);
            let finished_here = is_movie_finished(row, minutes, cfg);
            let progress = effective_progress(row.position_ms, row.duration_ms, row.at, minutes);
            let pos_is_real = is_real_start(
                row.position_ms,
                row.duration_ms,
                row.at,
                minutes,
                false,
                cfg,
            );
            if finished_here {
                ever_finished = true;
                if row.last_ms > 0 {
                    earliest_finished_ms =
                        Some(earliest_finished_ms.map_or(row.last_ms, |ms| ms.min(row.last_ms)));
                    latest_finished_ms =
                        Some(latest_finished_ms.map_or(row.last_ms, |ms| ms.max(row.last_ms)));
                }
            }
            if finished_here || pos_is_real {
                has_real_start = true;
                last_real_ms = last_real_ms.max(row.last_ms);
                furthest_progress =
                    furthest_progress.max(if finished_here { 1.0 } else { progress });
            }
        }

        // Pass 2: detect genuine rewatches (a later real start before the end part) and active resumes.
        // A first viewing stopping at 95%, an earlier partial watch finished later, or watching the
        // remaining end credits the next day must never count as a rewatch or active resume.
        let mut resume_candidate: Option<(i64, f64)> = None;
        let mut has_later_real_start_before_end = false;
        for row in &rows {
            let fin_frac = movie_finished_fraction(minutes, row.duration_ms, cfg);
            let progress = effective_progress(row.position_ms, row.duration_ms, row.at, minutes);
            let pos_is_real = is_real_start(
                row.position_ms,
                row.duration_ms,
                row.at,
                minutes,
                false,
                cfg,
            );
            if !(pos_is_real && progress + 1e-9 < fin_frac) {
                continue;
            }
            if ever_finished {
                // Single Jellyfin row with played=true + mid-movie position (< fin_frac), OR a separate
                // in-progress record strictly newer than the first finished watch.
                let is_rewatch_start = row.is_finished
                    || earliest_finished_ms.is_some_and(|fin_ms| row.last_ms > fin_ms);
                if is_rewatch_start {
                    has_later_real_start_before_end = true;
                }
                let is_active_after_finish = (row.is_finished
                    && latest_finished_ms.is_none_or(|fin_ms| row.last_ms >= fin_ms))
                    || latest_finished_ms.is_some_and(|fin_ms| row.last_ms > fin_ms);
                if is_active_after_finish
                    && resume_candidate.is_none_or(|(prev_ms, _)| row.last_ms >= prev_ms)
                {
                    resume_candidate = Some((row.last_ms, progress));
                }
            } else if resume_candidate.is_none_or(|(prev_ms, _)| row.last_ms >= prev_ms) {
                resume_candidate = Some((row.last_ms, progress));
            }
        }

        let rewatched = ever_finished && (max_play_count >= 2 || has_later_real_start_before_end);
        merged.insert(
            id,
            MergedMovie {
                ever_finished,
                rewatched,
                has_real_start,
                furthest_progress,
                active_resume_at: resume_candidate.map(|(_, at)| at),
                last_real_ms,
            },
        );
    }
    merged
}

#[derive(Clone)]
struct MergedEpisode {
    season: u32,
    episode: u32,
    completed: bool,
    has_real_start: bool,
    progress: f64,
    last_ms: i64,
}

struct SeriesAnalysis {
    episodes: Vec<MergedEpisode>,
    completed_count: u32,
    has_real_start: bool,
    has_full_season: bool,
    has_second_season: bool,
    has_binge: bool,
    all_aired_watched: bool,
    last_real_ms: i64,
    latest_real_ep: Option<MergedEpisode>,
    highest_completed_ep: Option<(u32, u32)>,
}

fn analyze_series(
    facts: Option<&TitleFacts>,
    raw_eps: &[&WatchEpisode],
    cfg: &RecommenderConfig,
) -> SeriesAnalysis {
    // Merge records per (season, episode), ignoring specials (season 0) for taste/CW/completion.
    let mut by_key: BTreeMap<(u32, u32), MergedEpisode> = BTreeMap::new();
    for row in raw_eps {
        if row.season == 0 || row.episode == 0 {
            continue;
        }
        let ep_minutes = facts.and_then(|info| {
            info.aired_episodes
                .iter()
                .find(|item| item.season == row.season && item.episode == row.episode)
                .and_then(|item| item.minutes)
                .or(info.minutes)
        });
        let progress = effective_progress(row.position_ms, row.duration_ms, row.at, ep_minutes);
        let real = is_real_start(
            row.position_ms,
            row.duration_ms,
            row.at,
            ep_minutes,
            row.is_finished,
            cfg,
        );
        let done = row.is_finished || progress + 1e-9 >= cfg.completion.episode_completed_fraction;
        let entry = by_key
            .entry((row.season, row.episode))
            .or_insert(MergedEpisode {
                season: row.season,
                episode: row.episode,
                completed: false,
                has_real_start: false,
                progress: 0.0,
                last_ms: 0,
            });
        entry.completed |= done;
        entry.has_real_start |= real;
        if real || done {
            entry.last_ms = entry.last_ms.max(row.last_ms);
        }
        if !done && real && progress > entry.progress {
            entry.progress = progress;
        }
    }

    // An episode with a real start is also completed if a later episode had a real start.
    let highest_real_key = by_key
        .values()
        .filter(|item| item.has_real_start || item.completed)
        .map(|item| (item.season, item.episode))
        .max();
    if let Some(max_key) = highest_real_key {
        for item in by_key.values_mut() {
            if item.has_real_start && !item.completed && (item.season, item.episode) < max_key {
                item.completed = true;
            }
        }
    }

    let episodes: Vec<MergedEpisode> = by_key.into_values().collect();
    let real_eps: Vec<&MergedEpisode> = episodes
        .iter()
        .filter(|item| item.has_real_start || item.completed)
        .collect();
    let completed_eps: Vec<&MergedEpisode> =
        episodes.iter().filter(|item| item.completed).collect();
    let completed_set: BTreeSet<(u32, u32)> = completed_eps
        .iter()
        .map(|item| (item.season, item.episode))
        .collect();
    let completed_count = u32::try_from(completed_set.len()).unwrap_or(u32::MAX);
    let has_real_start = !real_eps.is_empty();
    let last_real_ms = real_eps.iter().map(|item| item.last_ms).max().unwrap_or(0);

    // Started a second season: real start in a season strictly later than a season with a completed episode.
    let earliest_completed_season = completed_eps.iter().map(|item| item.season).min();
    let has_second_season = earliest_completed_season
        .is_some_and(|first_s| real_eps.iter().any(|item| item.season > first_s));

    let all_aired_watched = is_all_aired_watched(facts, &completed_set);

    // Full season completed: at least band1_min episodes completed and an entire season is finished
    // (or all aired episodes of a series without season metadata are finished).
    let has_full_season = completed_count >= cfg.seeds.series_episodes_band1_min
        && facts.is_some_and(|info| {
            if info.seasons.is_empty() {
                return all_aired_watched;
            }
            info.seasons.iter().any(|sec| {
                let needed = sec.total_episodes.max(sec.aired_episodes);
                if sec.number == 0 || needed < cfg.seeds.series_episodes_band1_min {
                    return false;
                }
                let in_season = completed_set
                    .iter()
                    .filter(|(season, _)| *season == sec.number)
                    .count();
                u32::try_from(in_season).unwrap_or(0) >= needed
            })
        });
    let has_binge = has_series_binge(&completed_eps, cfg);

    let latest_real_ep = real_eps
        .iter()
        .max_by_key(|item| (item.last_ms, item.season, item.episode))
        .copied()
        .cloned();
    let highest_completed_ep = completed_set.iter().next_back().copied();

    SeriesAnalysis {
        episodes,
        completed_count,
        has_real_start,
        has_full_season,
        has_second_season,
        has_binge,
        all_aired_watched,
        last_real_ms,
        latest_real_ep,
        highest_completed_ep,
    }
}

fn is_all_aired_watched(facts: Option<&TitleFacts>, completed: &BTreeSet<(u32, u32)>) -> bool {
    let Some(info) = facts else {
        return false;
    };
    if !info.aired_episodes.is_empty() {
        let regular: Vec<&EpisodeAir> = info
            .aired_episodes
            .iter()
            .filter(|item| item.season > 0 && item.episode > 0)
            .collect();
        return !regular.is_empty()
            && regular
                .iter()
                .all(|item| completed.contains(&(item.season, item.episode)));
    }
    let total_aired: u32 = info
        .seasons
        .iter()
        .filter(|sec| sec.number > 0)
        .map(|sec| sec.aired_episodes)
        .sum();
    if total_aired == 0 {
        return false;
    }
    info.seasons
        .iter()
        .filter(|sec| sec.number > 0)
        .all(|sec| (1..=sec.aired_episodes).all(|num| completed.contains(&(sec.number, num))))
}

/// Binge bonus: >= N completed episodes on EACH of >= M distinct calendar days within W days.
fn has_series_binge(completed: &[&MergedEpisode], cfg: &RecommenderConfig) -> bool {
    let mut per_day: BTreeMap<i64, usize> = BTreeMap::new();
    for item in completed {
        if item.last_ms > 0 {
            *per_day.entry(item.last_ms.div_euclid(DAY_MS)).or_default() += 1;
        }
    }
    let min_eps = usize::try_from(cfg.seeds.series_binge_min_episodes).unwrap_or(2);
    let min_days = usize::try_from(cfg.seeds.series_binge_min_days).unwrap_or(2);
    let window = i64::from(cfg.seeds.series_binge_window_days.saturating_sub(1));

    let binge_days: Vec<i64> = per_day
        .into_iter()
        .filter_map(|(day, count)| (count >= min_eps).then_some(day))
        .collect();
    for (start_idx, &start_day) in binge_days.iter().enumerate() {
        let end_day = start_day + window;
        let in_window = binge_days
            .iter()
            .skip(start_idx)
            .take_while(|&&day| day <= end_day)
            .count();
        if in_window >= min_days {
            return true;
        }
    }
    false
}

struct NextAired {
    season: u32,
    episode: u32,
    air_date: Option<String>,
}

/// Next aired regular episode after `(season, episode)`.
fn next_aired_episode(
    facts: Option<&TitleFacts>,
    after_season: u32,
    after_episode: u32,
) -> Option<NextAired> {
    let info = facts?;
    if !info.aired_episodes.is_empty() {
        let mut candidates: Vec<&EpisodeAir> = info
            .aired_episodes
            .iter()
            .filter(|item| {
                item.season > 0
                    && item.episode > 0
                    && (item.season, item.episode) > (after_season, after_episode)
            })
            .collect();
        candidates.sort_by_key(|item| (item.season, item.episode));
        return candidates.first().map(|item| NextAired {
            season: item.season,
            episode: item.episode,
            air_date: item.air_date.clone(),
        });
    }
    let mut seasons: Vec<_> = info.seasons.iter().filter(|sec| sec.number > 0).collect();
    seasons.sort_by_key(|sec| sec.number);
    for sec in seasons {
        if sec.number < after_season || sec.aired_episodes == 0 {
            continue;
        }
        if sec.number == after_season {
            if after_episode < sec.aired_episodes {
                return Some(NextAired {
                    season: sec.number,
                    episode: after_episode + 1,
                    air_date: None,
                });
            }
        } else {
            return Some(NextAired {
                season: sec.number,
                episode: 1,
                air_date: None,
            });
        }
    }
    None
}

fn title_name(input: &Input, id: &TitleId) -> String {
    input
        .titles
        .get(id)
        .map_or_else(|| id.as_str().to_owned(), |facts| facts.name.clone())
}

fn cw_score(
    idle_days: f64,
    at: f64,
    is_next_episode: bool,
    is_binge_7d: bool,
    cfg: &RecommenderConfig,
) -> (f64, f64, f64, f64) {
    let cont = &cfg.continue_watching;
    let recency = 0.5_f64.powf(idle_days / cont.order_recency_half_life_days);
    let sweet_spot = if is_next_episode
        || (cont.order_sweet_spot_min..=cont.order_sweet_spot_max).contains(&at)
    {
        1.0
    } else {
        cont.order_sweet_spot_other
    };
    let binge = if is_binge_7d { 1.0 } else { 0.0 };
    let total = cont.order_weight_recency * recency
        + cont.order_weight_sweet_spot * sweet_spot
        + cont.order_weight_binge * binge;
    (total, recency, sweet_spot, binge)
}

pub(crate) fn summarize_watch(input: &Input) -> WatchSummary {
    let cfg = &input.config;
    let today = Date::parse(&input.today).unwrap_or_else(|| Date::from_unix_ms(input.now_ms));
    let today_day = today.epoch_days();

    let mut summary = WatchSummary::default();
    let mut candidate_seeds: Vec<SeedResult> = Vec::new();
    let mut watched_seed_ids: BTreeSet<TitleId> = BTreeSet::new();

    // 1. Movies ---------------------------------------------------------------
    let movies = merge_movies(input);
    for (id, mov) in movies {
        let name = title_name(input, &id);
        let is_disliked = input.disliked.contains_key(&id);
        if !mov.has_real_start {
            // A barely-started film changes nothing at all, including `/api/why`, unless explicitly disliked.
            if is_disliked {
                summary.ignored_history.push(IgnoredWhy {
                    id,
                    name,
                    reason: "disliked".to_owned(),
                    table_weight: 0.0,
                    final_weight: 0.0,
                });
            }
            continue;
        }
        summary.real_started_titles.insert(id.clone());
        summary
            .real_started_last_ms
            .insert(id.clone(), mov.last_real_ms);
        if mov.ever_finished {
            summary.finished_titles.insert(id.clone());
        }

        // Continue Watching & Started placement for unfinished movies (or active rewatch).
        if let Some(resume_at) = mov.active_resume_at {
            let idle_days = ((input.now_ms - mov.last_real_ms) as f64 / DAY_MS as f64).max(0.0);
            let (total, rec_part, sweet_part, binge_part) =
                cw_score(idle_days, resume_at, false, false, cfg);
            let item = ContinueItem {
                id: id.clone(),
                season: 0,
                episode: 0,
                at: resume_at,
                is_next_episode: false,
                is_new: false,
                effective_ms: mov.last_real_ms,
                last_touch_ms: mov.last_real_ms,
                idle_days,
                cw_score: total,
                recency_part: rec_part,
                sweet_spot_part: sweet_part,
                binge_part,
            };
            let is_dismissed = input
                .dismissed_continue
                .get(&id)
                .is_some_and(|&at| mov.last_real_ms <= at);
            if !mov.ever_finished {
                summary.started_places.insert(id.clone(), item.clone());
            }
            if !is_dismissed {
                if idle_days <= f64::from(cfg.continue_watching.movie_idle_days) {
                    summary.continue_items.push(item);
                } else if !mov.ever_finished {
                    summary.stale_continue_items.push(item);
                }
            }
        }

        if is_disliked {
            summary.ignored_history.push(IgnoredWhy {
                id,
                name,
                reason: "disliked".to_owned(),
                table_weight: 0.0,
                final_weight: 0.0,
            });
            continue;
        }

        if !id.is_tmdb() {
            summary.ignored_history.push(IgnoredWhy {
                id,
                name,
                reason: "not_tmdb".to_owned(),
                table_weight: 0.0,
                final_weight: 0.0,
            });
            continue;
        }

        let days = ((input.now_ms - mov.last_real_ms) as f64 / DAY_MS as f64).max(0.0);
        let abandoned = days > f64::from(cfg.seeds.movie_abandon_days);
        let seeds = &cfg.seeds;
        let (table_weight, band_label) =
            if mov.ever_finished || mov.furthest_progress + 1e-9 >= seeds.movie_high_progress_max {
                (seeds.movie_weight_full, ">=80% / finished")
            } else if mov.furthest_progress + 1e-9 >= seeds.movie_mid_progress_max {
                if abandoned {
                    (seeds.movie_weight_high_abandoned, "50-80% abandoned")
                } else {
                    (seeds.movie_weight_high_active, "50-80% active")
                }
            } else if mov.furthest_progress + 1e-9 >= seeds.movie_low_progress_max {
                if abandoned {
                    (seeds.movie_weight_mid_abandoned, "25-50% abandoned")
                } else {
                    (seeds.movie_weight_mid_active, "25-50% active")
                }
            } else if abandoned {
                (seeds.movie_weight_low_abandoned, "real_start-25% abandoned")
            } else {
                (seeds.movie_weight_low_active, "real_start-25% active")
            };

        if table_weight <= 0.0 {
            summary.ignored_history.push(IgnoredWhy {
                id,
                name,
                reason: "abandoned_movie".to_owned(),
                table_weight,
                final_weight: 0.0,
            });
            continue;
        }

        let mut modifiers = Vec::new();
        let mut weight = table_weight;
        if mov.rewatched {
            weight = (weight * seeds.movie_rewatch_multiplier).min(seeds.movie_rewatch_cap);
            modifiers.push(ModifierWhy {
                name: "rewatch".to_owned(),
                factor: seeds.movie_rewatch_multiplier,
                note: Some(format!("cap {:.2}", seeds.movie_rewatch_cap)),
            });
        }
        let decay = 0.5_f64.powf(days / seeds.recency_half_life_days);
        weight *= decay;
        modifiers.push(ModifierWhy {
            name: "recency".to_owned(),
            factor: decay,
            note: Some(format!("{days:.1}d")),
        });
        if mov.ever_finished && weight < seeds.recency_floor_weight {
            weight = seeds.recency_floor_weight;
            modifiers.push(ModifierWhy {
                name: "recency_floor".to_owned(),
                factor: 1.0,
                note: Some(format!("floored to {:.2}", seeds.recency_floor_weight)),
            });
        }

        watched_seed_ids.insert(id.clone());
        if weight + 1e-9 < seeds.min_weight {
            summary.ignored_history.push(IgnoredWhy {
                id,
                name,
                reason: "below_min_weight".to_owned(),
                table_weight,
                final_weight: weight,
            });
        } else {
            candidate_seeds.push(SeedResult {
                id,
                name,
                kind: Kind::Movie,
                is_saved_only: false,
                table_weight,
                final_weight: weight,
                last_ms: mov.last_real_ms,
                days_since_watch: days,
                detail: format!("movie {band_label}"),
                modifiers,
            });
        }
    }

    // 2. Series ---------------------------------------------------------------
    let mut series_groups: BTreeMap<TitleId, Vec<&WatchEpisode>> = BTreeMap::new();
    for item in &input.episodes {
        series_groups
            .entry(item.title.clone())
            .or_default()
            .push(item);
    }
    for (id, raw_eps) in series_groups {
        let facts = input.titles.get(&id);
        let name = title_name(input, &id);
        let is_disliked = input.disliked.contains_key(&id);
        let analysis = analyze_series(facts, &raw_eps, cfg);
        if !analysis.has_real_start {
            if is_disliked {
                summary.ignored_history.push(IgnoredWhy {
                    id,
                    name,
                    reason: "disliked".to_owned(),
                    table_weight: 0.0,
                    final_weight: 0.0,
                });
            }
            continue;
        }
        summary.real_started_titles.insert(id.clone());
        summary
            .real_started_last_ms
            .insert(id.clone(), analysis.last_real_ms);
        if analysis.all_aired_watched {
            summary.finished_titles.insert(id.clone());
        } else if let Some(latest) = &analysis.latest_real_ep {
            // Determine Continue Watching target: resume latest episode OR next aired episode.
            let cw_target = if !latest.completed {
                Some((
                    latest.season,
                    latest.episode,
                    latest.progress,
                    false,
                    false,
                    latest.last_ms,
                ))
            } else {
                let (after_s, after_e) = analysis
                    .highest_completed_ep
                    .unwrap_or((latest.season, latest.episode));
                next_aired_episode(facts, after_s, after_e).map(|next| {
                    let last_day = Date::from_unix_ms(analysis.last_real_ms);
                    let air = next.air_date.as_deref().and_then(Date::parse);
                    let is_new = air.is_some_and(|air_d| air_d <= today && air_d > last_day);
                    let effective_ms = if is_new {
                        air.map_or(analysis.last_real_ms, |air_d| {
                            analysis.last_real_ms.max(air_d.to_unix_ms())
                        })
                    } else {
                        analysis.last_real_ms
                    };
                    (next.season, next.episode, 0.0, true, is_new, effective_ms)
                })
            };

            if let Some((season, episode, at, is_next_episode, is_new, effective_ms)) = cw_target {
                let idle_days = ((input.now_ms - effective_ms) as f64 / DAY_MS as f64).max(0.0);
                // CW binge: series watched on >= M distinct calendar days in the last W days.
                let window_back = i64::from(
                    cfg.continue_watching
                        .order_binge_window_days
                        .saturating_sub(1),
                );
                let min_binge_days =
                    usize::try_from(cfg.continue_watching.order_binge_min_days).unwrap_or(2);
                let recent_days: BTreeSet<i64> = analysis
                    .episodes
                    .iter()
                    .filter(|item| (item.has_real_start || item.completed) && item.last_ms > 0)
                    .map(|item| item.last_ms.div_euclid(DAY_MS))
                    .filter(|&day| day >= today_day - window_back && day <= today_day)
                    .collect();
                let is_binge_7d = recent_days.len() >= min_binge_days;
                let (total, rec_part, sweet_part, binge_part) =
                    cw_score(idle_days, at, is_next_episode, is_binge_7d, cfg);
                let item = ContinueItem {
                    id: id.clone(),
                    season,
                    episode,
                    at,
                    is_next_episode,
                    is_new,
                    effective_ms,
                    last_touch_ms: analysis.last_real_ms,
                    idle_days,
                    cw_score: total,
                    recency_part: rec_part,
                    sweet_spot_part: sweet_part,
                    binge_part,
                };
                summary.started_places.insert(id.clone(), item.clone());
                let is_dismissed = input
                    .dismissed_continue
                    .get(&id)
                    .is_some_and(|&at_ms| analysis.last_real_ms <= at_ms);
                if !is_dismissed {
                    if idle_days <= f64::from(cfg.continue_watching.series_idle_days) {
                        summary.continue_items.push(item);
                    } else {
                        summary.stale_continue_items.push(item);
                    }
                }
            }
        }

        if is_disliked {
            summary.ignored_history.push(IgnoredWhy {
                id,
                name,
                reason: "disliked".to_owned(),
                table_weight: 0.0,
                final_weight: 0.0,
            });
            continue;
        }

        if !id.is_tmdb() {
            summary.ignored_history.push(IgnoredWhy {
                id,
                name,
                reason: "not_tmdb".to_owned(),
                table_weight: 0.0,
                final_weight: 0.0,
            });
            continue;
        }

        let seeds = &cfg.seeds;
        let days = ((input.now_ms - analysis.last_real_ms) as f64 / DAY_MS as f64).max(0.0);
        // Finished series (all aired episodes watched, e.g. a 2-part miniseries) are never abandoned.
        let abandoned = !analysis.all_aired_watched
            && days > f64::from(seeds.series_abandon_days)
            && analysis.completed_count <= seeds.series_abandon_max_episodes;
        let (table_weight, detail) = if abandoned {
            (
                0.0,
                format!("series {} eps abandoned", analysis.completed_count),
            )
        } else if analysis.has_second_season {
            (
                seeds.series_weight_second_season,
                format!("series {} eps (started s2+)", analysis.completed_count),
            )
        } else if analysis.completed_count >= seeds.series_episodes_band4_min
            || analysis.has_full_season
        {
            (
                seeds.series_weight_band4,
                format!("series {} eps (9+ / full season)", analysis.completed_count),
            )
        } else if analysis.completed_count >= seeds.series_episodes_band3_min {
            (
                seeds.series_weight_band3,
                format!("series {} eps", analysis.completed_count),
            )
        } else if analysis.completed_count >= seeds.series_episodes_band2_min {
            (
                seeds.series_weight_band2,
                format!("series {} eps", analysis.completed_count),
            )
        } else if analysis.completed_count >= seeds.series_episodes_band1_min {
            (
                seeds.series_weight_band1,
                format!("series {} eps", analysis.completed_count),
            )
        } else {
            (
                seeds.series_weight_pilot,
                format!("series {} eps (pilot only)", analysis.completed_count),
            )
        };

        if table_weight <= 0.0 {
            summary.ignored_history.push(IgnoredWhy {
                id,
                name,
                reason: if abandoned {
                    "abandoned_series".to_owned()
                } else {
                    "pilot_only".to_owned()
                },
                table_weight,
                final_weight: 0.0,
            });
            continue;
        }

        let mut modifiers = Vec::new();
        let mut weight = table_weight;
        if analysis.has_binge {
            weight = (weight * seeds.series_binge_multiplier).min(seeds.series_binge_cap);
            modifiers.push(ModifierWhy {
                name: "binge".to_owned(),
                factor: seeds.series_binge_multiplier,
                note: Some(format!("cap {:.2}", seeds.series_binge_cap)),
            });
        }
        let decay = 0.5_f64.powf(days / seeds.recency_half_life_days);
        weight *= decay;
        modifiers.push(ModifierWhy {
            name: "recency".to_owned(),
            factor: decay,
            note: Some(format!("{days:.1}d")),
        });
        if table_weight + 1e-9 >= seeds.recency_floor_series_min_table_weight
            && weight < seeds.recency_floor_weight
        {
            weight = seeds.recency_floor_weight;
            modifiers.push(ModifierWhy {
                name: "recency_floor".to_owned(),
                factor: 1.0,
                note: Some(format!("floored to {:.2}", seeds.recency_floor_weight)),
            });
        }

        watched_seed_ids.insert(id.clone());
        if weight + 1e-9 < seeds.min_weight {
            summary.ignored_history.push(IgnoredWhy {
                id,
                name,
                reason: "below_min_weight".to_owned(),
                table_weight,
                final_weight: weight,
            });
        } else {
            candidate_seeds.push(SeedResult {
                id,
                name,
                kind: Kind::Series,
                is_saved_only: false,
                table_weight,
                final_weight: weight,
                last_ms: analysis.last_real_ms,
                days_since_watch: days,
                detail,
                modifiers,
            });
        }
    }

    // 2b. Seen elsewhere ("I saw this somewhere else and liked it") -----------
    // Counts as a watched seed and is never suggested again, but never enters Continue Watching,
    // real_started_titles, or watch history.
    let mut elsewhere_by_id: BTreeMap<TitleId, ElsewhereEntry> = BTreeMap::new();
    for item in &input.seen_elsewhere {
        elsewhere_by_id
            .entry(item.title.clone())
            .and_modify(|prev| {
                if item.seen_at_ms >= prev.seen_at_ms {
                    prev.seen_at_ms = item.seen_at_ms;
                    prev.episodes = item.episodes;
                }
            })
            .or_insert(ElsewhereEntry {
                seen_at_ms: item.seen_at_ms,
                episodes: item.episodes,
            });
    }
    for (id, entry) in elsewhere_by_id {
        let ElsewhereEntry {
            seen_at_ms,
            episodes,
        } = entry;
        let name = title_name(input, &id);
        let already_finished = summary.finished_titles.contains(&id);
        summary.finished_titles.insert(id.clone());

        if input.disliked.contains_key(&id) {
            if !watched_seed_ids.contains(&id)
                && !summary.ignored_history.iter().any(|item| item.id == id)
            {
                summary.ignored_history.push(IgnoredWhy {
                    id,
                    name,
                    reason: "disliked".to_owned(),
                    table_weight: 0.0,
                    final_weight: 0.0,
                });
            }
            continue;
        }
        if already_finished && watched_seed_ids.contains(&id) {
            continue;
        }
        if !id.is_tmdb() {
            summary.ignored_history.push(IgnoredWhy {
                id,
                name,
                reason: "not_tmdb".to_owned(),
                table_weight: 0.0,
                final_weight: 0.0,
            });
            continue;
        }

        let kind = input
            .titles
            .get(&id)
            .map(|facts| facts.kind)
            .or_else(|| id.tmdb_ref().map(|(kind, _)| kind))
            .unwrap_or(Kind::Movie);
        let seeds = &cfg.seeds;
        let (table_weight, detail) = match kind {
            Kind::Movie => (seeds.movie_weight_full, "seen elsewhere (movie)".to_owned()),
            Kind::Series => match episodes {
                None => (
                    seeds.series_weight_second_season,
                    "seen elsewhere (series)".to_owned(),
                ),
                Some(count) if count >= seeds.series_episodes_band4_min => (
                    seeds.series_weight_band4,
                    format!("seen elsewhere ({count} eps)"),
                ),
                Some(count) if count >= seeds.series_episodes_band3_min => (
                    seeds.series_weight_band3,
                    format!("seen elsewhere ({count} eps)"),
                ),
                Some(count) if count >= seeds.series_episodes_band2_min => (
                    seeds.series_weight_band2,
                    format!("seen elsewhere ({count} eps)"),
                ),
                Some(count) if count >= seeds.series_episodes_band1_min => (
                    seeds.series_weight_band1,
                    format!("seen elsewhere ({count} eps)"),
                ),
                Some(count) => (
                    seeds.series_weight_pilot,
                    format!("seen elsewhere ({count} eps, pilot only)"),
                ),
            },
        };

        if table_weight <= 0.0 {
            if !watched_seed_ids.contains(&id) {
                summary.ignored_history.push(IgnoredWhy {
                    id,
                    name,
                    reason: "pilot_only".to_owned(),
                    table_weight,
                    final_weight: 0.0,
                });
            }
            continue;
        }

        let days = ((input.now_ms - seen_at_ms) as f64 / DAY_MS as f64).max(0.0);
        let decay = 0.5_f64.powf(days / seeds.recency_half_life_days);
        let mut weight = table_weight * decay;
        let mut modifiers = vec![ModifierWhy {
            name: "recency".to_owned(),
            factor: decay,
            note: Some(format!("{days:.1}d")),
        }];
        let qualifies_floor = match kind {
            Kind::Movie => true,
            Kind::Series => table_weight + 1e-9 >= seeds.recency_floor_series_min_table_weight,
        };
        if qualifies_floor && weight < seeds.recency_floor_weight {
            weight = seeds.recency_floor_weight;
            modifiers.push(ModifierWhy {
                name: "recency_floor".to_owned(),
                factor: 1.0,
                note: Some(format!("floored to {:.2}", seeds.recency_floor_weight)),
            });
        }

        if let Some(existing) = candidate_seeds.iter_mut().find(|seed| seed.id == id) {
            if weight > existing.final_weight {
                existing.table_weight = table_weight;
                existing.final_weight = weight;
                existing.last_ms = seen_at_ms;
                existing.days_since_watch = days;
                existing.detail = detail;
                existing.modifiers = modifiers;
            }
            continue;
        }

        watched_seed_ids.insert(id.clone());
        if weight + 1e-9 < seeds.min_weight {
            summary.ignored_history.push(IgnoredWhy {
                id,
                name,
                reason: "below_min_weight".to_owned(),
                table_weight,
                final_weight: weight,
            });
        } else {
            candidate_seeds.push(SeedResult {
                id,
                name,
                kind,
                is_saved_only: false,
                table_weight,
                final_weight: weight,
                last_ms: seen_at_ms,
                days_since_watch: days,
                detail,
                modifiers,
            });
        }
    }

    // 3. Optional saved-only seeds (when config.seeds.saved_seed_weight > 0) --
    if cfg.seeds.saved_seed_weight > 0.0 {
        let mut seen_saved = BTreeSet::new();
        for item in &input.saved {
            if !seen_saved.insert(item.title.clone())
                || watched_seed_ids.contains(&item.title)
                || summary.finished_titles.contains(&item.title)
                || summary.real_started_titles.contains(&item.title)
                || !item.title.is_tmdb()
            {
                continue;
            }
            if input.disliked.contains_key(&item.title) {
                summary.ignored_history.push(IgnoredWhy {
                    id: item.title.clone(),
                    name: title_name(input, &item.title),
                    reason: "disliked".to_owned(),
                    table_weight: 0.0,
                    final_weight: 0.0,
                });
                continue;
            }
            let days = item.saved_at_ms.map_or(0.0, |ms| {
                ((input.now_ms - ms) as f64 / DAY_MS as f64).max(0.0)
            });
            let factor = (1.0 - days / cfg.seeds.saved_seed_decay_days).clamp(0.0, 1.0);
            let weight = cfg.seeds.saved_seed_weight * factor;
            let name = title_name(input, &item.title);
            let kind = input
                .titles
                .get(&item.title)
                .map(|facts| facts.kind)
                .or_else(|| item.title.tmdb_ref().map(|(kind, _)| kind))
                .unwrap_or(Kind::Movie);
            if weight + 1e-9 < cfg.seeds.min_weight {
                summary.ignored_history.push(IgnoredWhy {
                    id: item.title.clone(),
                    name,
                    reason: "saved_below_min_weight".to_owned(),
                    table_weight: cfg.seeds.saved_seed_weight,
                    final_weight: weight,
                });
            } else {
                candidate_seeds.push(SeedResult {
                    id: item.title.clone(),
                    name,
                    kind,
                    is_saved_only: true,
                    table_weight: cfg.seeds.saved_seed_weight,
                    final_weight: weight,
                    last_ms: item.saved_at_ms.unwrap_or(input.now_ms),
                    days_since_watch: days,
                    detail: "watchlist add".to_owned(),
                    modifiers: vec![ModifierWhy {
                        name: "saved_linear_decay".to_owned(),
                        factor,
                        note: Some(format!("{days:.1}d")),
                    }],
                });
            }
        }
    }

    // Top `max_seeds` by final_weight desc, then recency desc, then TitleId asc.
    candidate_seeds.sort_by(|one, other| {
        other
            .final_weight
            .total_cmp(&one.final_weight)
            .then_with(|| other.last_ms.cmp(&one.last_ms))
            .then_with(|| one.id.cmp(&other.id))
    });
    summary.all_qualifying_seeds.clone_from(&candidate_seeds);

    let mut known = BTreeSet::new();
    for id in summary
        .finished_titles
        .iter()
        .chain(&summary.real_started_titles)
    {
        known.insert(id.clone());
        if let Some(facts) = input.titles.get(id) {
            for genre in &facts.genres {
                summary.watched_genres.insert(genre.clone());
            }
        }
    }
    for id in input.disliked.keys() {
        known.insert(id.clone());
    }
    summary.known_title_count = known.len();

    if candidate_seeds.len() > cfg.seeds.max_seeds {
        for dropped in candidate_seeds.drain(cfg.seeds.max_seeds..) {
            summary.ignored_history.push(IgnoredWhy {
                id: dropped.id,
                name: dropped.name,
                reason: "outside_top_15".to_owned(),
                table_weight: dropped.table_weight,
                final_weight: dropped.final_weight,
            });
        }
    }
    summary.active_seeds = candidate_seeds;

    // Sort Continue Watching by cw_score desc, effective_ms desc, id asc; keep full order for paging.
    summary.continue_items.sort_by(|one, other| {
        other
            .cw_score
            .total_cmp(&one.cw_score)
            .then_with(|| other.effective_ms.cmp(&one.effective_ms))
            .then_with(|| one.id.cmp(&other.id))
    });
    summary
        .all_continue_items
        .clone_from(&summary.continue_items);
    summary
        .continue_items
        .truncate(cfg.continue_watching.max_items);

    summary.stale_continue_items.sort_by(|one, other| {
        other
            .effective_ms
            .cmp(&one.effective_ms)
            .then_with(|| one.id.cmp(&other.id))
    });
    summary
        .ignored_history
        .sort_by(|one, other| one.id.cmp(&other.id));

    summary
}

/// Builds watch history for `GET /api/history`: finished, really started, or disliked, latest first.
pub(crate) fn build_history(input: &Input) -> Vec<HistoryEntry> {
    let cfg = &input.config;
    let mut entries = Vec::new();
    let mut included = BTreeSet::new();

    for (id, mov) in merge_movies(input) {
        if !mov.has_real_start {
            continue;
        }
        let at = if mov.ever_finished {
            None
        } else {
            mov.active_resume_at.or(Some(mov.furthest_progress))
        };
        let is_disliked = input.disliked.contains_key(&id);
        included.insert(id.clone());
        entries.push(HistoryEntry {
            id,
            watched_at: mov.last_real_ms,
            is_watched: mov.ever_finished,
            is_disliked,
            at,
            episodes: None,
            last: None,
        });
    }

    let mut series_groups: BTreeMap<TitleId, Vec<&WatchEpisode>> = BTreeMap::new();
    for item in &input.episodes {
        series_groups
            .entry(item.title.clone())
            .or_default()
            .push(item);
    }
    for (id, raw_eps) in series_groups {
        let facts = input.titles.get(&id);
        let analysis = analyze_series(facts, &raw_eps, cfg);
        if !analysis.has_real_start {
            continue;
        }
        let last = analysis.latest_real_ep.map(|item| LastEpisode {
            season: item.season,
            episode: item.episode,
        });
        let is_disliked = input.disliked.contains_key(&id);
        included.insert(id.clone());
        entries.push(HistoryEntry {
            id,
            watched_at: analysis.last_real_ms,
            is_watched: analysis.all_aired_watched,
            is_disliked,
            at: None,
            episodes: Some(analysis.completed_count),
            last,
        });
    }

    // Disliked titles that were never watched (or only barely started) appear at the dislike time
    // so the viewer can find and undo them.
    for (id, &disliked_at) in &input.disliked {
        if included.contains(id) {
            continue;
        }
        entries.push(HistoryEntry {
            id: id.clone(),
            watched_at: disliked_at,
            is_watched: false,
            is_disliked: true,
            at: None,
            episodes: None,
            last: None,
        });
    }

    entries.sort_by(|one, other| {
        other
            .watched_at
            .cmp(&one.watched_at)
            .then_with(|| one.id.cmp(&other.id))
    });
    entries
}
