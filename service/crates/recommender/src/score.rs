//! Collection filtering, candidate scoring, availability, daily jitter, and hard filters.
use std::collections::{BTreeMap, BTreeSet};

use crate::config::{CinemaOnly, RecommenderConfig};
use crate::seeds::WatchSummary;
use crate::types::{
    DAY_MS, Date, Input, Kind, ModifierWhy, PlacedWhy, RowKey, SeedSourceWhy, Shelf, TitleFacts,
    TitleId, clean_non_neg,
};

#[derive(Debug, Clone)]
pub(crate) struct ScoredCandidate {
    pub id: TitleId,
    pub score: f64,
    pub support_s: f64,
    pub quality_q: f64,
    pub weighted_rating: f64,
    pub freshness_f: f64,
    pub popularity_p: f64,
    pub jitter: f64,
    pub multipliers: Vec<ModifierWhy>,
    pub sources: Vec<SeedSourceWhy>,
    /// Strongest contributing seed (tie-broken by seed weight desc, seed id asc).
    pub top_seed: Option<TitleId>,
    pub top_seed_rank: usize,
}

impl ScoredCandidate {
    pub(crate) fn to_placed_why(
        &self,
        name: String,
        is_filler: bool,
        row_score: f64,
        extra_mult: Option<ModifierWhy>,
    ) -> PlacedWhy {
        let mut multipliers = self.multipliers.clone();
        if let Some(extra) = extra_mult {
            multipliers.push(extra);
        }
        PlacedWhy {
            id: self.id.clone(),
            name,
            is_filler,
            score: row_score,
            support: self.support_s,
            quality: self.quality_q,
            weighted_rating: self.weighted_rating,
            freshness: self.freshness_f,
            popularity: self.popularity_p,
            multipliers,
            jitter: self.jitter,
            sources: self.sources.clone(),
        }
    }
}

pub(crate) enum FailedStatus {
    Hidden(&'static str),
    Multiplier(f64),
}

pub(crate) type SeedCollectionRule = Result<Option<TitleId>, &'static str>;
pub(crate) type SeedCollectionMap = BTreeMap<u64, SeedCollectionRule>;

pub(crate) struct ScoringContext {
    pub today: Date,
    pub quality_mean_c: f64,
    pub scored: BTreeMap<TitleId, ScoredCandidate>,
    /// For any collection touched by an active seed: `Ok(Some(next_id))` when seed >= 0.6,
    /// `Ok(None)` when no unwatched next part exists, or `Err(reason)` when seed < 0.6.
    pub seed_collections: SeedCollectionMap,
    pub failed_map: BTreeMap<TitleId, FailedStatus>,
}

pub(crate) fn compute_quality_mean_c(ids: &BTreeSet<TitleId>, input: &Input) -> f64 {
    let mut sum = 0.0;
    let mut count = 0_u64;
    for id in ids {
        let Some(facts) = input.titles.get(id) else {
            continue;
        };
        if facts.vote_count > 0 && facts.vote_average.is_finite() && facts.vote_average > 0.0 {
            sum += facts.vote_average;
            count += 1;
        }
    }
    if count == 0 {
        input.config.scoring.quality_default_c
    } else {
        sum / (count as f64)
    }
}

pub(crate) fn weighted_rating(facts: &TitleFacts, mean_c: f64, cfg: &RecommenderConfig) -> f64 {
    if !facts.vote_average.is_finite() || facts.vote_average <= 0.0 {
        return mean_c;
    }
    let prior_m = match facts.kind {
        Kind::Movie => cfg.scoring.quality_m_movie,
        Kind::Series => cfg.scoring.quality_m_series,
    };
    let votes = f64::from(facts.vote_count);
    let denom = votes + prior_m;
    if denom <= 0.0 {
        return mean_c;
    }
    (votes / denom) * facts.vote_average + (prior_m / denom) * mean_c
}

pub(crate) fn quality_score(rating: f64, cfg: &RecommenderConfig) -> f64 {
    ((rating - cfg.scoring.quality_wr_min) / cfg.scoring.quality_wr_span).clamp(0.0, 1.0)
}

fn freshness_score(facts: &TitleFacts, today: Date, cfg: &RecommenderConfig) -> f64 {
    let Some(released) = facts.released.as_deref().and_then(Date::parse) else {
        return 0.0;
    };
    if released > today {
        return 0.0;
    }
    let recent_cutoff = today.subtract_months(cfg.scoring.freshness_recent_months);
    if released >= recent_cutoff {
        return cfg.scoring.freshness_recent_score;
    }
    let mid_cutoff = today.subtract_months(cfg.scoring.freshness_mid_months);
    if released >= mid_cutoff {
        return cfg.scoring.freshness_mid_score;
    }
    0.0
}

fn rank_factor(rank: usize, cfg: &RecommenderConfig) -> f64 {
    let scoring = &cfg.scoring;
    if rank == 0 {
        0.0
    } else if rank <= scoring.rank_band1_max {
        scoring.rank_factor_1_to_5
    } else if rank <= scoring.rank_band2_max {
        scoring.rank_factor_6_to_10
    } else if rank <= scoring.rank_band3_max {
        scoring.rank_factor_11_to_20
    } else if rank <= scoring.rank_band4_max {
        scoring.rank_factor_21_to_40
    } else {
        0.0
    }
}

/// Deterministic hash unit value in `[0.0, 1.0)` for `(profile_id, today, salt, title_id)`.
pub(crate) fn daily_unit(profile_id: &str, today: &str, salt: &str, title_id: &TitleId) -> f64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for chunk in [
        profile_id.as_bytes(),
        b"\0",
        today.as_bytes(),
        b"\0",
        salt.as_bytes(),
        b"\0",
        title_id.as_str().as_bytes(),
    ] {
        for &byte in chunk {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    // SplitMix64 avalanche finalizer for uniform bits across all 64 bits.
    hash = (hash ^ (hash >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    hash = (hash ^ (hash >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    hash ^= hash >> 31;
    (hash >> 11) as f64 / ((1_u64 << 53) as f64)
}

/// Deterministic daily jitter factor `1 + amplitude * noise` with noise in `[-1, 1)` for a shelf.
pub(crate) fn shelf_daily_jitter(
    profile_id: &str,
    today: &str,
    shelf_id: &str,
    title_id: &TitleId,
    amplitude: f64,
) -> f64 {
    if amplitude <= 0.0 {
        return 1.0;
    }
    let unit = daily_unit(profile_id, today, shelf_id, title_id);
    let noise = unit * 2.0 - 1.0;
    1.0 + amplitude * noise
}

/// Deterministic daily jitter factor `1 + amplitude * noise` with noise in `[-1, 1)`.
fn daily_jitter(profile_id: &str, today: &str, title_id: &TitleId, amplitude: f64) -> f64 {
    if amplitude <= 0.0 {
        return 1.0;
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for chunk in [
        profile_id.as_bytes(),
        b"\0",
        today.as_bytes(),
        b"\0",
        title_id.as_str().as_bytes(),
    ] {
        for &byte in chunk {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    // SplitMix64 avalanche finalizer for uniform bits across all 64 bits.
    hash = (hash ^ (hash >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    hash = (hash ^ (hash >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    hash ^= hash >> 31;
    let unit = (hash >> 11) as f64 / ((1_u64 << 53) as f64);
    let noise = unit * 2.0 - 1.0;
    1.0 + amplitude * noise
}

fn popularity_percentiles(
    pool_ids: &BTreeSet<TitleId>,
    titles: &BTreeMap<TitleId, TitleFacts>,
) -> BTreeMap<TitleId, f64> {
    let mut values: Vec<(f64, &TitleId)> = pool_ids
        .iter()
        .map(|id| {
            let pop = titles
                .get(id)
                .map_or(0.0, |facts| clean_non_neg(facts.popularity));
            (pop, id)
        })
        .collect();
    let total = values.len();
    if total == 0 {
        return BTreeMap::new();
    }
    if total == 1 {
        let mut out = BTreeMap::new();
        if let Some((_, id)) = values.first() {
            out.insert((*id).clone(), 0.5);
        }
        return out;
    }
    values.sort_by(|one, other| one.0.total_cmp(&other.0).then_with(|| one.1.cmp(other.1)));
    let mut out = BTreeMap::new();
    let denom = (total - 1) as f64;
    let mut idx = 0_usize;
    while idx < total {
        let pop = values.get(idx).map_or(0.0, |(val, _)| *val);
        let mut end = idx + 1;
        while end < total
            && values
                .get(end)
                .is_some_and(|(val, _)| val.total_cmp(&pop).is_eq())
        {
            end += 1;
        }
        let equal_count = end - idx;
        let mid_rank = (idx as f64) + 0.5 * ((equal_count - 1) as f64);
        let pct = (mid_rank / denom).clamp(0.0, 1.0);
        for item in values.iter().take(end).skip(idx) {
            out.insert(item.1.clone(), pct);
        }
        idx = end;
    }
    out
}

fn build_failed_map(input: &Input) -> BTreeMap<TitleId, FailedStatus> {
    let avail = &input.config.availability;
    let mut map = BTreeMap::new();
    for failed in &input.failed_plays {
        if failed.count == 0 {
            continue;
        }
        let days = ((input.now_ms - failed.last_failed_ms) as f64 / DAY_MS as f64).max(0.0);
        let status = if failed.count >= 2 && days < f64::from(avail.failed_play_two_hide_days) {
            FailedStatus::Hidden("hidden_failed_play_2")
        } else if failed.count == 1 && days < f64::from(avail.failed_play_one_hide_days) {
            FailedStatus::Hidden("hidden_failed_play_1")
        } else {
            FailedStatus::Multiplier(avail.failed_play_one_after_multiplier)
        };
        map.insert(failed.title.clone(), status);
    }
    map
}

fn build_seed_collections(input: &Input, summary: &WatchSummary, today: Date) -> SeedCollectionMap {
    let cfg = &input.config;
    let mut max_seed_weight: BTreeMap<u64, f64> = BTreeMap::new();
    let mut seed_ids = BTreeSet::new();
    for seed in &summary.active_seeds {
        seed_ids.insert(seed.id.clone());
        if let Some(col_id) = input
            .titles
            .get(&seed.id)
            .and_then(|facts| facts.collection)
        {
            let held = max_seed_weight.entry(col_id).or_insert(0.0);
            if seed.final_weight > *held {
                *held = seed.final_weight;
            }
        }
    }

    let mut rules = BTreeMap::new();
    for (col_id, best_weight) in max_seed_weight {
        if best_weight + 1e-9 < cfg.candidates.collection_next_min_seed_weight {
            rules.insert(col_id, Err("collection_seed_too_weak"));
            continue;
        }
        // Chronological parts of this collection (undated parts always come last).
        let parts: Vec<TitleId> = if let Some(explicit) = input.collections.get(&col_id) {
            explicit.clone()
        } else {
            let mut inferred: Vec<&TitleFacts> = input
                .titles
                .values()
                .filter(|facts| facts.collection == Some(col_id))
                .collect();
            inferred.sort_by(|one, other| {
                match (
                    one.released.as_deref().and_then(Date::parse),
                    other.released.as_deref().and_then(Date::parse),
                ) {
                    (Some(day_a), Some(day_b)) => day_a.cmp(&day_b),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                }
                .then_with(|| one.id.cmp(&other.id))
            });
            inferred.into_iter().map(|facts| facts.id.clone()).collect()
        };

        let last_watched_idx = parts
            .iter()
            .enumerate()
            .filter(|(_, id)| {
                summary.finished_titles.contains(*id)
                    || summary.real_started_titles.contains(*id)
                    || seed_ids.contains(*id)
            })
            .map(|(idx, _)| idx)
            .max();
        let search_from = last_watched_idx.map_or(0, |idx| idx + 1);
        // The very first unwatched part stops the search: an unknown/uncached or unreleased part 2
        // counts as unwatched so part 3 is never offered in its place.
        let first_unwatched = parts.iter().skip(search_from).find(|id| {
            !summary.finished_titles.contains(*id) && !summary.real_started_titles.contains(*id)
        });
        let fallback_months = cfg.availability.home_release_fallback_months;
        let next = first_unwatched.and_then(|id| {
            let facts = input.titles.get(id)?;
            let available = facts.is_released(today)
                && (facts.is_out_at_home(today, fallback_months)
                    || !matches!(cfg.availability.cinema_only, CinemaOnly::Hide));
            available.then(|| id.clone())
        });
        rules.insert(col_id, Ok(next));
    }
    rules
}

struct BestSeedEntry {
    rank: usize,
    from_similar: bool,
    contrib: f64,
}

type CandidateSources = BTreeMap<TitleId, Vec<(SeedSourceWhy, f64)>>;

pub(crate) fn score_all(input: &Input, summary: &WatchSummary) -> ScoringContext {
    let cfg = &input.config;
    let today = Date::parse(&input.today).unwrap_or_else(|| Date::from_unix_ms(input.now_ms));
    let failed_map = build_failed_map(input);
    let seed_collections = build_seed_collections(input, summary, today);

    // Collect every candidate ID across seed lists, pools, and fillers.
    let mut pool_ids = BTreeSet::new();
    let mut c_mean_ids = BTreeSet::new();
    let mut by_candidate: CandidateSources = BTreeMap::new();
    for seed in &summary.active_seeds {
        c_mean_ids.insert(seed.id.clone());
        let Some(entries) = input.seed_lists.get(&seed.id) else {
            continue;
        };
        // Deduplicate per seed, keeping the strongest contribution if a candidate appears twice.
        let mut best_for_seed: BTreeMap<TitleId, BestSeedEntry> = BTreeMap::new();
        for entry in entries {
            let rank_mult = rank_factor(entry.rank, cfg);
            if rank_mult <= 0.0 {
                continue;
            }
            let src_mult = if entry.from_similar {
                cfg.candidates.similar_fallback_multiplier
            } else {
                1.0
            };
            let contrib = seed.final_weight * rank_mult * src_mult;
            let replace = best_for_seed
                .get(&entry.id)
                .is_none_or(|prev| contrib > prev.contrib);
            if replace {
                best_for_seed.insert(
                    entry.id.clone(),
                    BestSeedEntry {
                        rank: entry.rank,
                        from_similar: entry.from_similar,
                        contrib,
                    },
                );
            }
        }
        for (cand_id, best) in best_for_seed {
            pool_ids.insert(cand_id.clone());
            c_mean_ids.insert(cand_id.clone());
            by_candidate.entry(cand_id).or_default().push((
                SeedSourceWhy {
                    seed_id: seed.id.clone(),
                    seed_name: seed.name.clone(),
                    rank: best.rank,
                    source: if best.from_similar {
                        "similar".to_owned()
                    } else {
                        "recommendations".to_owned()
                    },
                    contribution: best.contrib,
                },
                seed.final_weight,
            ));
        }
    }
    for id in input
        .popular_pool
        .iter()
        .chain(&input.movie_fillers)
        .chain(&input.movie_general_fillers)
        .chain(&input.series_fillers)
        .chain(&input.series_general_fillers)
    {
        pool_ids.insert(id.clone());
        c_mean_ids.insert(id.clone());
    }
    // Saved titles are scored so saved sections can rank them, but never enter C unless they are
    // also a seed or in a candidate pool.
    for item in &input.saved {
        pool_ids.insert(item.title.clone());
    }
    let core_c_empty = c_mean_ids.is_empty();
    for shelf in &input.shelves {
        for id in &shelf.titles {
            pool_ids.insert(id.clone());
            if core_c_empty {
                c_mean_ids.insert(id.clone());
            }
        }
    }
    for id in input
        .asking_pool
        .iter()
        .chain(&input.asking_country_pool)
        .chain(
            input
                .chart_list
                .iter()
                .flat_map(|chart| chart.titles.iter()),
        )
    {
        pool_ids.insert(id.clone());
    }

    // C is averaged strictly over active seeds and candidate pools, never over titles only cached
    // because someone barely clicked them.
    let quality_mean_c = compute_quality_mean_c(&c_mean_ids, input);

    let percentiles = popularity_percentiles(&pool_ids, &input.titles);
    let mut scored = BTreeMap::new();

    for id in pool_ids {
        let Some(facts) = input.titles.get(&id) else {
            continue;
        };
        let mut raw_sources = by_candidate.remove(&id).unwrap_or_default();
        raw_sources.sort_by(|one, other| {
            other
                .0
                .contribution
                .total_cmp(&one.0.contribution)
                .then_with(|| other.1.total_cmp(&one.1))
                .then_with(|| one.0.seed_id.cmp(&other.0.seed_id))
        });
        let sources: Vec<SeedSourceWhy> = raw_sources.into_iter().map(|(src, _)| src).collect();
        let top_seed = sources.first().map(|src| src.seed_id.clone());
        let top_seed_rank = sources.first().map_or(usize::MAX, |src| src.rank);

        let seed_count = sources.len();
        let raw_support: f64 = sources.iter().map(|src| src.contribution).sum();
        let overlap_mult = if seed_count <= 1 {
            1.0
        } else {
            (1.0 + cfg.scoring.overlap_bonus_per_extra_seed * ((seed_count - 1) as f64))
                .min(cfg.scoring.overlap_bonus_cap)
        };
        let support = raw_support * overlap_mult;
        let support_s = if support <= 0.0 {
            0.0
        } else {
            support / (support + cfg.scoring.support_saturation_k)
        };

        let rating = weighted_rating(facts, quality_mean_c, cfg);
        let quality_q = quality_score(rating, cfg);
        let freshness_f = freshness_score(facts, today, cfg);
        let popularity_p = percentiles.get(&id).copied().unwrap_or(0.0);

        let base = cfg.scoring.weight_support * support_s
            + cfg.scoring.weight_quality * quality_q
            + cfg.scoring.weight_freshness * freshness_f
            + cfg.scoring.weight_popularity * popularity_p;

        let mut multipliers = Vec::new();
        let mut avail = 1.0;

        // Cinema-only multiplier (when configured as a multiplier) and the 60-day theatrical window
        // never stack: the lower of the two counts once.
        let fallback_months = cfg.availability.home_release_fallback_months;
        let cinema_mult = if facts.kind == Kind::Movie
            && facts.is_released(today)
            && !facts.is_out_at_home(today, fallback_months)
            && let CinemaOnly::Multiplier(mult) = cfg.availability.cinema_only
        {
            Some(mult)
        } else {
            None
        };
        let theatrical_mult = if facts.kind == Kind::Movie
            && let Some(released) = facts.released.as_deref().and_then(Date::parse)
        {
            let age_days = today.days_since(released);
            if age_days >= 0 && age_days < i64::from(cfg.availability.theatrical_window_days) {
                Some((cfg.availability.theatrical_window_multiplier, age_days))
            } else {
                None
            }
        } else {
            None
        };
        match (cinema_mult, theatrical_mult) {
            (Some(c_mult), Some((t_mult, age_days))) => {
                if c_mult <= t_mult {
                    avail *= c_mult;
                    multipliers.push(ModifierWhy {
                        name: "cinema_only".to_owned(),
                        factor: c_mult,
                        note: Some(format!("lower than {age_days}d theatrical_window")),
                    });
                } else {
                    avail *= t_mult;
                    multipliers.push(ModifierWhy {
                        name: "theatrical_window".to_owned(),
                        factor: t_mult,
                        note: Some(format!("{age_days}d since release")),
                    });
                }
            }
            (Some(c_mult), None) => {
                avail *= c_mult;
                multipliers.push(ModifierWhy {
                    name: "cinema_only".to_owned(),
                    factor: c_mult,
                    note: None,
                });
            }
            (None, Some((t_mult, age_days))) => {
                avail *= t_mult;
                multipliers.push(ModifierWhy {
                    name: "theatrical_window".to_owned(),
                    factor: t_mult,
                    note: Some(format!("{age_days}d since release")),
                });
            }
            (None, None) => {}
        }

        // No country flatrate/free/ads provider -> x0.8.
        if facts.has_country_provider == Some(false) {
            let mult = cfg.availability.no_country_provider_multiplier;
            avail *= mult;
            multipliers.push(ModifierWhy {
                name: "no_country_provider".to_owned(),
                factor: mult,
                note: Some(input.country.clone()),
            });
        }

        // Failed play post-hide cooldown -> x0.6.
        if let Some(FailedStatus::Multiplier(mult)) = failed_map.get(&id) {
            avail *= *mult;
            multipliers.push(ModifierWhy {
                name: "failed_play_cooldown".to_owned(),
                factor: *mult,
                note: None,
            });
        }

        let jitter = daily_jitter(
            &input.profile_id,
            &input.today,
            &id,
            cfg.scoring.jitter_amplitude,
        );
        let score = base * avail * jitter;

        scored.insert(
            id.clone(),
            ScoredCandidate {
                id,
                score,
                support_s,
                quality_q,
                weighted_rating: rating,
                freshness_f,
                popularity_p,
                jitter,
                multipliers,
                sources,
                top_seed,
                top_seed_rank,
            },
        );
    }

    ScoringContext {
        today,
        quality_mean_c,
        scored,
        seed_collections,
        failed_map,
    }
}

/// Hard-filter check for personal rows (collection order, home availability, and exclusion rules).
pub(crate) fn personal_rejection_reason(
    id: &TitleId,
    input: &Input,
    summary: &WatchSummary,
    ctx: &ScoringContext,
    check_seed_collection: bool,
) -> Option<&'static str> {
    if input.disliked.contains_key(id) {
        return Some("disliked");
    }
    if !id.is_tmdb() {
        return Some("not_tmdb");
    }
    let Some(facts) = input.titles.get(id) else {
        return Some("missing_facts");
    };
    if summary.finished_titles.contains(id) {
        return Some("already_watched");
    }
    if summary.real_started_titles.contains(id) {
        return Some("in_progress");
    }
    if facts.adult {
        return Some("adult");
    }
    if !facts.has_poster {
        return Some("no_poster");
    }
    if !facts.is_released(ctx.today) {
        return Some("not_out");
    }
    if matches!(input.config.availability.cinema_only, CinemaOnly::Hide)
        && !facts.is_out_at_home(
            ctx.today,
            input.config.availability.home_release_fallback_months,
        )
    {
        return Some("cinema_only");
    }
    let min_votes = match facts.kind {
        Kind::Movie => input.config.filters.min_vote_count_movie,
        Kind::Series => input.config.filters.min_vote_count_series,
    };
    if facts.vote_count < min_votes {
        return Some("low_vote_count");
    }
    if let Some(FailedStatus::Hidden(reason)) = ctx.failed_map.get(id) {
        return Some(reason);
    }
    if check_seed_collection
        && let Some(col_id) = facts.collection
        && let Some(rule) = ctx.seed_collections.get(&col_id)
    {
        match rule {
            Err(reason) => return Some(reason),
            Ok(Some(allowed)) if allowed != id => return Some("collection_not_next"),
            Ok(None) => return Some("collection_not_next"),
            Ok(Some(_)) => {}
        }
    }
    None
}

/// Hard-filter check for non-personal `popular` row.
pub(crate) fn popular_rejection_reason(
    id: &TitleId,
    input: &Input,
    summary: &WatchSummary,
    ctx: &ScoringContext,
) -> Option<&'static str> {
    if input.disliked.contains_key(id) {
        return Some("disliked");
    }
    if !id.is_tmdb() {
        return Some("not_tmdb");
    }
    let Some(facts) = input.titles.get(id) else {
        return Some("missing_facts");
    };
    if summary.finished_titles.contains(id) {
        return Some("already_watched");
    }
    if summary.real_started_titles.contains(id) {
        return Some("in_progress");
    }
    if facts.adult {
        return Some("adult");
    }
    if !facts.has_poster {
        return Some("no_poster");
    }
    if !facts.is_released(ctx.today) {
        return Some("not_out");
    }
    if matches!(input.config.availability.cinema_only, CinemaOnly::Hide)
        && !facts.is_out_at_home(
            ctx.today,
            input.config.availability.home_release_fallback_months,
        )
    {
        return Some("cinema_only");
    }
    if let Some(FailedStatus::Hidden(reason)) = ctx.failed_map.get(id) {
        return Some(reason);
    }
    None
}

/// Hard-filter check for a TMDB Discover shelf: common filters plus per-shelf criteria.
pub(crate) fn shelf_rejection_reason(
    shelf: &Shelf,
    id: &TitleId,
    input: &Input,
    summary: &WatchSummary,
    ctx: &ScoringContext,
) -> Option<&'static str> {
    if let Some(reason) = popular_rejection_reason(id, input, summary, ctx) {
        return Some(reason);
    }
    let facts = input.titles.get(id)?;
    let cfg = &input.config.shelves;
    match shelf.key {
        RowKey::NewAtHome => {
            let released = facts.released.as_deref().and_then(Date::parse)?;
            let age_days = ctx.today.days_since(released);
            match facts.kind {
                Kind::Movie => {
                    if age_days < 0 || age_days > i64::from(cfg.new_movie_days) {
                        return Some("too_old_for_new");
                    }
                    if facts.vote_count < cfg.new_movie_min_votes {
                        return Some("low_vote_count");
                    }
                }
                Kind::Series => {
                    if age_days < 0 || age_days > i64::from(cfg.new_series_days) {
                        return Some("too_old_for_new");
                    }
                    if facts.vote_count < cfg.new_series_min_votes {
                        return Some("low_vote_count");
                    }
                }
            }
        }
        RowKey::Genre => {
            let genre = shelf.values.get("genre").map(String::as_str);
            if let Some(wanted) = genre
                && !facts.genres.is_empty()
                && !facts.genres.iter().any(|key| key == wanted)
            {
                return Some("wrong_genre");
            }
            match facts.kind {
                Kind::Movie => {
                    if facts.vote_count < cfg.genre_movie_min_votes {
                        return Some("low_vote_count");
                    }
                    if facts.vote_average + 1e-9 < cfg.genre_movie_min_average {
                        return Some("low_vote_average");
                    }
                }
                Kind::Series => {
                    let min_votes = if matches!(genre, Some("documentary" | "reality" | "kids")) {
                        cfg.genre_niche_series_min_votes
                    } else {
                        cfg.genre_series_min_votes
                    };
                    if facts.vote_count < min_votes {
                        return Some("low_vote_count");
                    }
                    if facts.vote_average + 1e-9 < cfg.genre_series_min_average {
                        return Some("low_vote_average");
                    }
                }
            }
        }
        RowKey::FromCountry => {
            let min_votes = match facts.kind {
                Kind::Movie => cfg.country_movie_min_votes,
                Kind::Series => cfg.country_series_min_votes,
            };
            if facts.vote_count < min_votes {
                return Some("low_vote_count");
            }
        }
        RowKey::ShortFilms => {
            if facts.kind != Kind::Movie {
                return Some("not_movie");
            }
            if facts.vote_count < cfg.short_films_min_votes {
                return Some("low_vote_count");
            }
            if facts.vote_average + 1e-9 < cfg.short_films_min_average {
                return Some("low_vote_average");
            }
            if let Some(minutes) = facts.minutes
                && !(cfg.short_films_min_minutes..=cfg.short_films_max_minutes).contains(&minutes)
            {
                return Some("runtime_out_of_range");
            }
        }
        RowKey::ShortSeries => {
            if facts.kind != Kind::Series {
                return Some("not_series");
            }
            if facts.vote_count < cfg.short_series_min_votes {
                return Some("low_vote_count");
            }
        }
        RowKey::TrueStory => match facts.kind {
            Kind::Movie => {
                if facts.vote_count < cfg.true_story_movie_min_votes {
                    return Some("low_vote_count");
                }
                if facts.vote_average + 1e-9 < cfg.true_story_movie_min_average {
                    return Some("low_vote_average");
                }
            }
            Kind::Series => {
                if facts.vote_count < cfg.true_story_series_min_votes {
                    return Some("low_vote_count");
                }
            }
        },
        RowKey::Classics => {
            if facts.kind != Kind::Movie {
                return Some("not_movie");
            }
            if facts.vote_count < cfg.classics_min_votes {
                return Some("low_vote_count");
            }
            if facts.vote_average + 1e-9 < cfg.classics_min_average {
                return Some("low_vote_average");
            }
            let cutoff = ctx.today.subtract_months(cfg.classics_min_age_years * 12);
            let released = facts.released.as_deref().and_then(Date::parse)?;
            if released > cutoff {
                return Some("too_recent_for_classics");
            }
        }
        _ => {}
    }
    None
}

/// Hard-filter check for `top10`: list semantics (watched stays, disliked & not-out-at-home out).
pub(crate) fn top10_rejection_reason(
    id: &TitleId,
    input: &Input,
    ctx: &ScoringContext,
) -> Option<&'static str> {
    if input.disliked.contains_key(id) {
        return Some("disliked");
    }
    if !id.is_tmdb() {
        return Some("not_tmdb");
    }
    let Some(facts) = input.titles.get(id) else {
        return Some("missing_facts");
    };
    if facts.adult {
        return Some("adult");
    }
    if !facts.has_poster {
        return Some("no_poster");
    }
    if !facts.is_released(ctx.today) {
        return Some("not_out");
    }
    if matches!(input.config.availability.cinema_only, CinemaOnly::Hide)
        && !facts.is_out_at_home(
            ctx.today,
            input.config.availability.home_release_fallback_months,
        )
    {
        return Some("cinema_only");
    }
    None
}

/// Candidate ids from shelves, `which_liked` pools, and the chart that should have full TMDB
/// details (release dates, runtime, collection, directors, keywords) fetched in the background.
pub(crate) fn shelf_details_candidates(input: &Input, summary: &WatchSummary) -> Vec<TitleId> {
    let is_eligible = |id: &TitleId| -> bool {
        id.is_tmdb()
            && !input.disliked.contains_key(id)
            && !summary.finished_titles.contains(id)
            && !summary.real_started_titles.contains(id)
            && input
                .titles
                .get(id)
                .is_none_or(|facts| !facts.adult && facts.has_poster)
    };

    let mut out = Vec::new();
    let mut seen = BTreeSet::new();

    if let Some(chart) = &input.chart_list {
        for id in &chart.titles {
            if id.is_tmdb() && !input.disliked.contains_key(id) && seen.insert(id.clone()) {
                out.push(id.clone());
            }
        }
    }

    if summary.known_title_count < input.config.asking.max_known_titles {
        let mut asking_added = 0_usize;
        let asking_limit = input.config.asking.details_limit;
        for id in input.asking_country_pool.iter().chain(&input.asking_pool) {
            if asking_added >= asking_limit {
                break;
            }
            if is_eligible(id) {
                if seen.insert(id.clone()) {
                    out.push(id.clone());
                }
                asking_added += 1;
            }
        }
    }

    let per_shelf = input.config.shelves.details_per_shelf;
    for shelf in &input.shelves {
        let mut added = 0_usize;
        for id in &shelf.titles {
            if added >= per_shelf {
                break;
            }
            if is_eligible(id) {
                if seen.insert(id.clone()) {
                    out.push(id.clone());
                }
                added += 1;
            }
        }
    }
    out
}

/// First-pass ranking (no full details yet): returns at most `details_fetch_limit` (150) top
/// candidate ids for background detail fetching, reserving space for popular and filler pools
/// so non-seed rows never starve on heavy 15-seed profiles.
pub(crate) fn first_pass_candidates(input: &Input, summary: &WatchSummary) -> Vec<TitleId> {
    let limit = input.config.candidates.details_fetch_limit;
    let ctx = score_all(input, summary);
    let is_eligible = |id: &TitleId| -> bool {
        id.is_tmdb()
            && !input.disliked.contains_key(id)
            && !summary.finished_titles.contains(id)
            && !summary.real_started_titles.contains(id)
            && input
                .titles
                .get(id)
                .is_some_and(|facts| !facts.adult && facts.has_poster)
    };

    let mut chosen = Vec::with_capacity(limit);
    let mut picked = BTreeSet::new();

    // Reserve top popular & filler pool slots so non-seed rows have details.
    let pool_budget = input
        .config
        .candidates
        .details_fetch_pool_reserve_max
        .min(limit);
    let mut pool_list: Vec<&TitleId> = Vec::new();
    for id in input
        .popular_pool
        .iter()
        .filter(|id| is_eligible(id))
        .take(input.config.rows.popular_size)
        .chain(
            input
                .movie_fillers
                .iter()
                .chain(&input.movie_general_fillers)
                .filter(|id| is_eligible(id))
                .take(input.config.rows.film_tonight_size),
        )
        .chain(
            input
                .series_fillers
                .iter()
                .chain(&input.series_general_fillers)
                .filter(|id| is_eligible(id))
                .take(input.config.rows.series_to_start_size),
        )
    {
        if pool_list.len() >= pool_budget {
            break;
        }
        pool_list.push(id);
    }

    let mut ranked: Vec<(&TitleId, f64)> = ctx
        .scored
        .values()
        .filter(|cand| is_eligible(&cand.id))
        .map(|cand| (&cand.id, cand.score))
        .collect();
    ranked.sort_by(|one, other| other.1.total_cmp(&one.1).then_with(|| one.0.cmp(other.0)));

    let personal_budget = limit.saturating_sub(pool_list.len());
    for (id, _) in &ranked {
        if chosen.len() >= personal_budget {
            break;
        }
        if picked.insert((*id).clone()) {
            chosen.push((*id).clone());
        }
    }
    for id in pool_list {
        if chosen.len() >= limit {
            break;
        }
        if picked.insert(id.clone()) {
            chosen.push(id.clone());
        }
    }
    for (id, _) in ranked {
        if chosen.len() >= limit {
            break;
        }
        if picked.insert(id.clone()) {
            chosen.push(id.clone());
        }
    }
    chosen
}
