//! Home page assembly (caps, fillers, row gates), hero selection, watchlist sections, and `/api/why`.
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::config::CinemaOnly;
use crate::genres::{liked_genres, untried_genres};
use crate::score::{
    FailedStatus, ScoredCandidate, ScoringContext, daily_unit, personal_rejection_reason,
    popular_rejection_reason, quality_score, score_all, shelf_daily_jitter, shelf_rejection_reason,
    top10_rejection_reason, weighted_rating,
};
use crate::seeds::WatchSummary;
use crate::types::{
    BecauseSeed, DAY_MS, Date, Hero, HeroFrom, HeroWhy, Input, Kind, ModifierWhy, Output,
    OutputRow, PlacedWhy, ROW_EXTENDED_MAX, RejectedWhy, RowKey, RowWhy, SavedSectionWhy,
    SavedTitleWhy, Shelf, SkippedRowWhy, TitleId, WhyReport, clean_non_neg,
};

enum ExtendedPool {
    Linear {
        picked_items: Vec<RowItem>,
        candidates: Vec<RowItem>,
        apply_seed_cap: bool,
        skip_page_placed: bool,
    },
    FewSeeds {
        personal: VecDeque<RowItem>,
        general: VecDeque<RowItem>,
        personal_count: usize,
        general_count: usize,
    },
}

struct PageState {
    placed_on_page: BTreeSet<TitleId>,
    page_collections: BTreeMap<u64, usize>,
    rows: Vec<OutputRow>,
    row_pools: BTreeMap<String, ExtendedPool>,
    row_whys: Vec<RowWhy>,
    skipped_rows: Vec<SkippedRowWhy>,
}

impl PageState {
    fn new() -> Self {
        Self {
            placed_on_page: BTreeSet::new(),
            page_collections: BTreeMap::new(),
            rows: Vec::new(),
            row_pools: BTreeMap::new(),
            row_whys: Vec::new(),
            skipped_rows: Vec::new(),
        }
    }

    fn non_continue_rows(&self) -> usize {
        self.rows
            .iter()
            .filter(|row| row.key != RowKey::ContinueWatching)
            .count()
    }

    fn can_add_row(&self, input: &Input) -> bool {
        self.non_continue_rows() < input.config.rows.max_rows_after_continue
    }

    fn commit_row(
        &mut self,
        row: OutputRow,
        placed_why: Vec<PlacedWhy>,
        mut rejected: Vec<RejectedWhy>,
        input: &Input,
    ) {
        for id in &row.titles {
            self.placed_on_page.insert(id.clone());
            if let Some(col_id) = input.titles.get(id).and_then(|facts| facts.collection) {
                *self.page_collections.entry(col_id).or_default() += 1;
            }
        }
        trim_rejected(&mut rejected, input.config.logging.why_rejected_max);
        self.row_whys.push(RowWhy {
            id: row.id.clone(),
            key: row.key,
            placed: placed_why,
            rejected,
        });
        self.rows.push(row);
    }

    /// Commits a list row (`top10`) without removing its titles or collections from other rows.
    fn commit_non_deduping_row(
        &mut self,
        row: OutputRow,
        placed_why: Vec<PlacedWhy>,
        mut rejected: Vec<RejectedWhy>,
        input: &Input,
    ) {
        trim_rejected(&mut rejected, input.config.logging.why_rejected_max);
        self.row_whys.push(RowWhy {
            id: row.id.clone(),
            key: row.key,
            placed: placed_why,
            rejected,
        });
        self.rows.push(row);
    }
}

fn title_name(input: &Input, id: &TitleId) -> String {
    input
        .titles
        .get(id)
        .map_or_else(|| id.as_str().to_owned(), |facts| facts.name.clone())
}

fn trim_rejected(rejected: &mut Vec<RejectedWhy>, max: usize) {
    rejected.sort_by(|one, other| {
        other
            .score
            .total_cmp(&one.score)
            .then_with(|| one.id.cmp(&other.id))
    });
    rejected.truncate(max);
}

/// Normalized director/creator names for a title (empty when unknown -> limits nothing).
fn normalized_directors(input: &Input, id: &TitleId) -> Vec<String> {
    let Some(facts) = input.titles.get(id) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for raw in &facts.directors {
        let key = raw.trim().to_ascii_lowercase();
        if !key.is_empty() && !out.contains(&key) {
            out.push(key);
        }
    }
    out
}

fn exceeds_director_cap(
    dirs: &[String],
    dir_counts: &BTreeMap<String, usize>,
    max_per_dir: usize,
) -> bool {
    dirs.iter()
        .any(|dir| dir_counts.get(dir).copied().unwrap_or(0) >= max_per_dir)
}

fn record_directors(dirs: &[String], dir_counts: &mut BTreeMap<String, usize>) {
    for dir in dirs {
        *dir_counts.entry(dir.clone()).or_default() += 1;
    }
}

/// After removing items from a row (e.g. seed share cap), an item from after `director_cap_slots`
/// may shift left into the leading window. Swap it with the earliest later item that fits.
fn repair_leading_director_cap(picked: &mut Vec<RowItem>, input: &Input) {
    let cap_slots = input.config.rows.director_cap_slots;
    let max_per_dir = input.config.rows.max_per_director_in_first_slots;
    let mut dir_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut idx = 0_usize;
    while idx < picked.len() && idx < cap_slots {
        let Some(current) = picked.get(idx) else {
            break;
        };
        let dirs = normalized_directors(input, &current.id);
        if !dirs.is_empty() && exceeds_director_cap(&dirs, &dir_counts, max_per_dir) {
            let replacement = (cap_slots..picked.len()).find(|&later| {
                picked.get(later).is_some_and(|candidate| {
                    let later_dirs = normalized_directors(input, &candidate.id);
                    later_dirs.is_empty()
                        || !exceeds_director_cap(&later_dirs, &dir_counts, max_per_dir)
                })
            });
            if let Some(later) = replacement {
                picked.swap(idx, later);
                if let Some(swapped) = picked.get(idx) {
                    let new_dirs = normalized_directors(input, &swapped.id);
                    record_directors(&new_dirs, &mut dir_counts);
                }
                idx += 1;
            } else {
                picked.remove(idx);
            }
        } else {
            record_directors(&dirs, &mut dir_counts);
            idx += 1;
        }
    }
}

#[derive(Clone)]
struct RowItem {
    id: TitleId,
    is_filler: bool,
    row_score: f64,
    top_seed: Option<TitleId>,
    extra_mult: Option<ModifierWhy>,
}

/// Checks page dedupe and collection caps (1/row, 2/page) against tentative row state.
fn check_placement_caps(
    id: &TitleId,
    row_seen: &BTreeSet<TitleId>,
    row_collections: &BTreeMap<u64, usize>,
    state: &PageState,
    input: &Input,
) -> Option<&'static str> {
    if row_seen.contains(id) || state.placed_on_page.contains(id) {
        return Some("already_on_page");
    }
    if let Some(col_id) = input.titles.get(id).and_then(|facts| facts.collection) {
        let in_row = row_collections.get(&col_id).copied().unwrap_or(0);
        if in_row >= input.config.rows.max_per_collection_per_row {
            return Some("collection_row_cap");
        }
        let on_page = state.page_collections.get(&col_id).copied().unwrap_or(0) + in_row;
        if on_page >= input.config.rows.max_per_collection_per_page {
            return Some("collection_page_cap");
        }
    }
    None
}

/// Exact integer floor of `count * share` (with tiny epsilon for exact decimals like 0.40 * 15 = 6).
fn max_allowed_for_seed(row_len: usize, max_share: f64) -> usize {
    let raw = ((row_len as f64) * max_share + 1e-9).floor();
    let mut cap = 0_usize;
    while ((cap + 1) as f64) <= raw && cap < row_len {
        cap += 1;
    }
    cap
}

/// Enforces `count(seed) / final_len <= max_seed_share` even when a row ends up shorter than `max_size`.
/// Also counts fillers recommended by that same seed.
fn enforce_final_seed_share(
    picked: &mut Vec<RowItem>,
    overflow: &[RowItem],
    max_share: f64,
    state: &PageState,
    input: &Input,
    rejected: &mut Vec<RejectedWhy>,
) {
    let cap_slots = input.config.rows.director_cap_slots;
    let max_per_dir = input.config.rows.max_per_director_in_first_slots;
    loop {
        let len = picked.len();
        if len == 0 {
            break;
        }
        let cap = max_allowed_for_seed(len, max_share);
        let mut counts: BTreeMap<&TitleId, usize> = BTreeMap::new();
        for item in picked.iter() {
            if let Some(seed) = &item.top_seed {
                *counts.entry(seed).or_default() += 1;
            }
        }
        let offender = counts
            .into_iter()
            .find(|(_, count)| *count > cap)
            .map(|(seed, _)| seed.clone());
        let Some(offender_seed) = offender else {
            break;
        };
        // Drop the lowest-ranked item of the offending seed.
        if let Some(pos) = picked
            .iter()
            .rposition(|item| item.top_seed.as_ref() == Some(&offender_seed))
        {
            let removed = picked.remove(pos);
            rejected.push(RejectedWhy {
                id: removed.id.clone(),
                name: title_name(input, &removed.id),
                score: removed.row_score,
                reason: "seed_share_cap".to_owned(),
            });
            // Try replacing with an eligible non-offending overflow item so row length stays high.
            let row_seen: BTreeSet<TitleId> = picked.iter().map(|item| item.id.clone()).collect();
            let mut row_cols: BTreeMap<u64, usize> = BTreeMap::new();
            let mut seed_counts: BTreeMap<TitleId, usize> = BTreeMap::new();
            let mut leading_dirs: BTreeMap<String, usize> = BTreeMap::new();
            for (idx, item) in picked.iter().enumerate() {
                if let Some(col_id) = input
                    .titles
                    .get(&item.id)
                    .and_then(|facts| facts.collection)
                {
                    *row_cols.entry(col_id).or_default() += 1;
                }
                if let Some(seed) = &item.top_seed {
                    *seed_counts.entry(seed.clone()).or_default() += 1;
                }
                if idx < cap_slots {
                    let dirs = normalized_directors(input, &item.id);
                    record_directors(&dirs, &mut leading_dirs);
                }
            }
            let cap_if_added = max_allowed_for_seed(picked.len() + 1, max_share);
            for cand in overflow {
                if check_placement_caps(&cand.id, &row_seen, &row_cols, state, input).is_some() {
                    continue;
                }
                if let Some(seed) = &cand.top_seed
                    && seed_counts.get(seed).copied().unwrap_or(0) >= cap_if_added
                {
                    continue;
                }
                if picked.len() < cap_slots {
                    let dirs = normalized_directors(input, &cand.id);
                    if !dirs.is_empty() && exceeds_director_cap(&dirs, &leading_dirs, max_per_dir) {
                        continue;
                    }
                }
                picked.push(cand.clone());
                break;
            }
        } else {
            break;
        }
    }
    repair_leading_director_cap(picked, input);
}

fn greedy_fill(
    candidates: Vec<RowItem>,
    max_size: usize,
    apply_seed_cap: bool,
    state: &PageState,
    input: &Input,
    rejected: &mut Vec<RejectedWhy>,
) -> Vec<RowItem> {
    let seed_cap_max = max_allowed_for_seed(max_size, input.config.rows.max_seed_share);
    let cap_slots = input.config.rows.director_cap_slots;
    let max_per_dir = input.config.rows.max_per_director_in_first_slots;

    let mut remaining: VecDeque<RowItem> = candidates.into();
    let mut deferred_directors: Vec<RowItem> = Vec::new();
    let mut picked = Vec::new();
    let mut overflow = Vec::new();
    let mut row_seen = BTreeSet::new();
    let mut row_cols: BTreeMap<u64, usize> = BTreeMap::new();
    let mut seed_counts: BTreeMap<TitleId, usize> = BTreeMap::new();
    let mut dir_counts: BTreeMap<String, usize> = BTreeMap::new();

    while picked.len() < max_size {
        // Once the leading director-cap window is full, deferred same-director titles re-enter in
        // their original priority order so the row does not lose titles.
        if picked.len() >= cap_slots && !deferred_directors.is_empty() {
            for item in deferred_directors.drain(..).rev() {
                remaining.push_front(item);
            }
        }
        let Some(cand) = remaining.pop_front() else {
            break;
        };
        if let Some(reason) = check_placement_caps(&cand.id, &row_seen, &row_cols, state, input) {
            rejected.push(RejectedWhy {
                id: cand.id.clone(),
                name: title_name(input, &cand.id),
                score: cand.row_score,
                reason: reason.to_owned(),
            });
            continue;
        }
        if apply_seed_cap
            && let Some(seed) = &cand.top_seed
            && seed_counts.get(seed).copied().unwrap_or(0) >= seed_cap_max
        {
            rejected.push(RejectedWhy {
                id: cand.id.clone(),
                name: title_name(input, &cand.id),
                score: cand.row_score,
                reason: "seed_share_cap".to_owned(),
            });
            continue;
        }
        let dirs = if picked.len() < cap_slots {
            normalized_directors(input, &cand.id)
        } else {
            Vec::new()
        };
        if !dirs.is_empty() && exceeds_director_cap(&dirs, &dir_counts, max_per_dir) {
            deferred_directors.push(cand);
            continue;
        }
        row_seen.insert(cand.id.clone());
        if let Some(col_id) = input
            .titles
            .get(&cand.id)
            .and_then(|facts| facts.collection)
        {
            *row_cols.entry(col_id).or_default() += 1;
        }
        if let Some(seed) = &cand.top_seed {
            *seed_counts.entry(seed.clone()).or_default() += 1;
        }
        if !dirs.is_empty() {
            record_directors(&dirs, &mut dir_counts);
        }
        picked.push(cand);
    }

    if picked.len() >= cap_slots {
        overflow.extend(deferred_directors);
        overflow.extend(remaining);
    } else {
        for cand in deferred_directors {
            rejected.push(RejectedWhy {
                id: cand.id.clone(),
                name: title_name(input, &cand.id),
                score: cand.row_score,
                reason: "director_cap".to_owned(),
            });
        }
        overflow.extend(remaining);
    }

    if apply_seed_cap {
        enforce_final_seed_share(
            &mut picked,
            &overflow,
            input.config.rows.max_seed_share,
            state,
            input,
            rejected,
        );
    }
    picked
}

fn to_placed_whys(picked: &[RowItem], input: &Input, ctx: &ScoringContext) -> Vec<PlacedWhy> {
    picked
        .iter()
        .map(|item| {
            let name = title_name(input, &item.id);
            match ctx.scored.get(&item.id) {
                Some(scored) => scored.to_placed_why(
                    name,
                    item.is_filler,
                    item.row_score,
                    item.extra_mult.clone(),
                ),
                None => PlacedWhy {
                    id: item.id.clone(),
                    name,
                    is_filler: item.is_filler,
                    score: item.row_score,
                    support: 0.0,
                    quality: 0.0,
                    weighted_rating: 0.0,
                    freshness: 0.0,
                    popularity: 0.0,
                    multipliers: item.extra_mult.clone().into_iter().collect(),
                    jitter: 1.0,
                    sources: Vec::new(),
                },
            }
        })
        .collect()
}

fn build_for_you(
    input: &Input,
    summary: &WatchSummary,
    ctx: &ScoringContext,
    state: &mut PageState,
) {
    let rows_cfg = &input.config.rows;
    let active_seeds = summary.active_seeds.len();
    if active_seeds == 0 {
        state.skipped_rows.push(SkippedRowWhy {
            id: "for_you".to_owned(),
            key: RowKey::ForYou,
            reason: "no_seeds".to_owned(),
        });
        return;
    }

    let mut rejected = Vec::new();
    let mut personal: Vec<RowItem> = Vec::new();
    for scored in ctx.scored.values() {
        if scored.sources.is_empty() {
            continue;
        }
        if let Some(reason) = personal_rejection_reason(&scored.id, input, summary, ctx, true) {
            rejected.push(RejectedWhy {
                id: scored.id.clone(),
                name: title_name(input, &scored.id),
                score: scored.score,
                reason: reason.to_owned(),
            });
            continue;
        }
        if scored.score + 1e-9 < rows_cfg.row_gate_min_score {
            rejected.push(RejectedWhy {
                id: scored.id.clone(),
                name: title_name(input, &scored.id),
                score: scored.score,
                reason: "below_score_gate".to_owned(),
            });
            continue;
        }
        personal.push(RowItem {
            id: scored.id.clone(),
            is_filler: false,
            row_score: scored.score,
            top_seed: scored.top_seed.clone(),
            extra_mult: None,
        });
    }
    personal.sort_by(|one, other| {
        other
            .row_score
            .total_cmp(&one.row_score)
            .then_with(|| one.id.cmp(&other.id))
    });

    if active_seeds <= rows_cfg.few_seeds_max {
        // Few-seeds mode (1..=3): interleave personal & general pool at `few_seeds_personal_share`.
        // The general half follows the exact same hard filters (votes, poster, released, seed collections).
        // The personal half must supply at least ceil(row_gate_min_titles * few_seeds_personal_share)
        // titles (>= 4 at default 8 * 0.50); otherwise "For you" is skipped silently.
        let mut general_seen: BTreeSet<TitleId> = BTreeSet::new();
        let mut general: VecDeque<RowItem> = VecDeque::new();
        for id in &input.popular_pool {
            if !general_seen.insert(id.clone()) {
                continue;
            }
            if let Some(reason) = personal_rejection_reason(id, input, summary, ctx, true) {
                rejected.push(RejectedWhy {
                    id: id.clone(),
                    name: title_name(input, id),
                    score: ctx.scored.get(id).map_or(0.0, |scored| scored.score),
                    reason: reason.to_owned(),
                });
                continue;
            }
            general.push_back(RowItem {
                id: id.clone(),
                is_filler: true,
                row_score: ctx.scored.get(id).map_or(0.0, |scored| scored.score),
                top_seed: ctx
                    .scored
                    .get(id)
                    .and_then(|scored| scored.top_seed.clone()),
                extra_mult: None,
            });
        }
        let mut personal_q: VecDeque<RowItem> = personal.into();
        let mut personal_deferred: Vec<RowItem> = Vec::new();
        let mut general_deferred: Vec<RowItem> = Vec::new();
        let mut picked = Vec::new();
        let mut row_seen = BTreeSet::new();
        let mut row_cols: BTreeMap<u64, usize> = BTreeMap::new();
        let mut dir_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut personal_count = 0_usize;
        let mut general_count = 0_usize;
        let general_max = rows_cfg.for_you_size
            - max_allowed_for_seed(rows_cfg.for_you_size, rows_cfg.few_seeds_personal_share);
        let cap_slots = rows_cfg.director_cap_slots;
        let max_per_dir = rows_cfg.max_per_director_in_first_slots;

        let take_next = |queue: &mut VecDeque<RowItem>,
                         deferred: &mut Vec<RowItem>,
                         picked_len: usize,
                         row_seen: &mut BTreeSet<TitleId>,
                         row_cols: &mut BTreeMap<u64, usize>,
                         dir_counts: &mut BTreeMap<String, usize>,
                         rejected: &mut Vec<RejectedWhy>|
         -> Option<RowItem> {
            while let Some(cand) = queue.pop_front() {
                if let Some(reason) =
                    check_placement_caps(&cand.id, row_seen, row_cols, state, input)
                {
                    rejected.push(RejectedWhy {
                        id: cand.id.clone(),
                        name: title_name(input, &cand.id),
                        score: cand.row_score,
                        reason: reason.to_owned(),
                    });
                    continue;
                }
                let dirs = if picked_len < cap_slots {
                    normalized_directors(input, &cand.id)
                } else {
                    Vec::new()
                };
                if !dirs.is_empty() && exceeds_director_cap(&dirs, dir_counts, max_per_dir) {
                    deferred.push(cand);
                    continue;
                }
                row_seen.insert(cand.id.clone());
                if let Some(col_id) = input
                    .titles
                    .get(&cand.id)
                    .and_then(|facts| facts.collection)
                {
                    *row_cols.entry(col_id).or_default() += 1;
                }
                if !dirs.is_empty() {
                    record_directors(&dirs, dir_counts);
                }
                return Some(cand);
            }
            None
        };

        while picked.len() < rows_cfg.for_you_size {
            if picked.len() >= cap_slots {
                for item in personal_deferred.drain(..).rev() {
                    personal_q.push_front(item);
                }
                for item in general_deferred.drain(..).rev() {
                    general.push_front(item);
                }
            }
            let slot_idx = picked.len();
            let want_personal = (personal_count as f64)
                < ((slot_idx + 1) as f64) * rows_cfg.few_seeds_personal_share - 1e-9;
            let chosen = if want_personal {
                take_next(
                    &mut personal_q,
                    &mut personal_deferred,
                    slot_idx,
                    &mut row_seen,
                    &mut row_cols,
                    &mut dir_counts,
                    &mut rejected,
                )
                .inspect(|_| personal_count += 1)
                .or_else(|| {
                    take_next(
                        &mut general,
                        &mut general_deferred,
                        slot_idx,
                        &mut row_seen,
                        &mut row_cols,
                        &mut dir_counts,
                        &mut rejected,
                    )
                    .inspect(|_| general_count += 1)
                })
            } else if general_count < general_max {
                take_next(
                    &mut general,
                    &mut general_deferred,
                    slot_idx,
                    &mut row_seen,
                    &mut row_cols,
                    &mut dir_counts,
                    &mut rejected,
                )
                .inspect(|_| general_count += 1)
                .or_else(|| {
                    take_next(
                        &mut personal_q,
                        &mut personal_deferred,
                        slot_idx,
                        &mut row_seen,
                        &mut row_cols,
                        &mut dir_counts,
                        &mut rejected,
                    )
                    .inspect(|_| personal_count += 1)
                })
            } else {
                take_next(
                    &mut personal_q,
                    &mut personal_deferred,
                    slot_idx,
                    &mut row_seen,
                    &mut row_cols,
                    &mut dir_counts,
                    &mut rejected,
                )
                .inspect(|_| personal_count += 1)
                .or_else(|| {
                    take_next(
                        &mut general,
                        &mut general_deferred,
                        slot_idx,
                        &mut row_seen,
                        &mut row_cols,
                        &mut dir_counts,
                        &mut rejected,
                    )
                    .inspect(|_| general_count += 1)
                })
            };
            match chosen {
                Some(item) => picked.push(item),
                None => break,
            }
        }
        if picked.len() >= cap_slots {
            for item in personal_deferred.drain(..).rev() {
                personal_q.push_front(item);
            }
            for item in general_deferred.drain(..).rev() {
                general.push_front(item);
            }
        }

        let min_personal = {
            let raw = ((rows_cfg.row_gate_min_titles as f64) * rows_cfg.few_seeds_personal_share
                - 1e-9)
                .ceil();
            let mut need = 1_usize;
            while (need as f64) < raw && need < rows_cfg.row_gate_min_titles {
                need += 1;
            }
            need
        };

        if personal_count >= min_personal && picked.len() < rows_cfg.row_gate_min_titles {
            // Rescue general half using top-genre fillers first, then general fillers, under the same hard filters.
            let mut rescue: VecDeque<RowItem> = VecDeque::new();
            let mut rescue_deferred: Vec<RowItem> = Vec::new();
            let tiers = [
                (
                    input.movie_fillers.as_slice(),
                    input.series_fillers.as_slice(),
                ),
                (
                    input.movie_general_fillers.as_slice(),
                    input.series_general_fillers.as_slice(),
                ),
            ];
            for (movies, series) in tiers {
                let max_filler_len = movies.len().max(series.len());
                for idx in 0..max_filler_len {
                    for id in [movies.get(idx), series.get(idx)].into_iter().flatten() {
                        if !general_seen.insert(id.clone()) {
                            continue;
                        }
                        if let Some(reason) =
                            personal_rejection_reason(id, input, summary, ctx, true)
                        {
                            rejected.push(RejectedWhy {
                                id: id.clone(),
                                name: title_name(input, id),
                                score: ctx.scored.get(id).map_or(0.0, |scored| scored.score),
                                reason: reason.to_owned(),
                            });
                            continue;
                        }
                        rescue.push_back(RowItem {
                            id: id.clone(),
                            is_filler: true,
                            row_score: ctx.scored.get(id).map_or(0.0, |scored| scored.score),
                            top_seed: ctx
                                .scored
                                .get(id)
                                .and_then(|scored| scored.top_seed.clone()),
                            extra_mult: None,
                        });
                    }
                }
            }
            while picked.len() < rows_cfg.row_gate_min_titles {
                if picked.len() >= cap_slots {
                    for item in rescue_deferred.drain(..).rev() {
                        rescue.push_front(item);
                    }
                }
                match take_next(
                    &mut rescue,
                    &mut rescue_deferred,
                    picked.len(),
                    &mut row_seen,
                    &mut row_cols,
                    &mut dir_counts,
                    &mut rejected,
                ) {
                    Some(item) => {
                        general_count += 1;
                        picked.push(item);
                    }
                    None => break,
                }
            }
            general.extend(rescue_deferred);
            general.extend(rescue);
        }

        if personal_count < min_personal || picked.len() < rows_cfg.row_gate_min_titles {
            state.skipped_rows.push(SkippedRowWhy {
                id: "for_you".to_owned(),
                key: RowKey::ForYou,
                reason: if personal_count < min_personal {
                    format!("below_personal_row_gate ({personal_count} < {min_personal})")
                } else {
                    format!(
                        "below_row_gate ({} < {})",
                        picked.len(),
                        rows_cfg.row_gate_min_titles
                    )
                },
            });
            return;
        }
        let placed_why = to_placed_whys(&picked, input, ctx);
        let row = OutputRow {
            id: "for_you".to_owned(),
            key: RowKey::ForYou,
            because: None,
            country: None,
            values: BTreeMap::new(),
            titles: picked.into_iter().map(|item| item.id).collect(),
        };
        state.row_pools.insert(
            "for_you".to_owned(),
            ExtendedPool::FewSeeds {
                personal: personal_q,
                general,
                personal_count,
                general_count,
            },
        );
        state.commit_row(row, placed_why, rejected, input);
        return;
    }

    // 4+ seeds: full personal row with 40% per-seed cap.
    let apply_seed_cap = active_seeds >= rows_cfg.seed_share_cap_min_active_seeds;
    let pool_candidates = personal.clone();
    let picked = greedy_fill(
        personal,
        rows_cfg.for_you_size,
        apply_seed_cap,
        state,
        input,
        &mut rejected,
    );
    if picked.len() < rows_cfg.row_gate_min_titles {
        state.skipped_rows.push(SkippedRowWhy {
            id: "for_you".to_owned(),
            key: RowKey::ForYou,
            reason: format!(
                "below_row_gate ({} < {})",
                picked.len(),
                rows_cfg.row_gate_min_titles
            ),
        });
        return;
    }
    let placed_why = to_placed_whys(&picked, input, ctx);
    let titles: Vec<TitleId> = picked.iter().map(|item| item.id.clone()).collect();
    state.row_pools.insert(
        "for_you".to_owned(),
        ExtendedPool::Linear {
            picked_items: picked,
            candidates: pool_candidates,
            apply_seed_cap,
            skip_page_placed: true,
        },
    );
    let row = OutputRow {
        id: "for_you".to_owned(),
        key: RowKey::ForYou,
        because: None,
        country: None,
        values: BTreeMap::new(),
        titles,
    };
    state.commit_row(row, placed_why, rejected, input);
}

fn build_next_because_row(
    cursor: &mut usize,
    input: &Input,
    summary: &WatchSummary,
    ctx: &ScoringContext,
    state: &mut PageState,
) -> bool {
    if !state.can_add_row(input) {
        return false;
    }
    let rows_cfg = &input.config.rows;
    while let Some(seed) = summary.active_seeds.get(*cursor) {
        *cursor += 1;
        if seed.is_saved_only
            || seed.final_weight + 1e-9 < rows_cfg.because_min_seed_weight
            || seed.days_since_watch > f64::from(rows_cfg.because_max_age_days)
        {
            continue;
        }
        let row_id = format!("because-{}", seed.id.as_str());
        let mut rejected = Vec::new();
        let mut candidates: Vec<(&ScoredCandidate, RowItem)> = Vec::new();
        for scored in ctx.scored.values() {
            if scored.top_seed.as_ref() != Some(&seed.id) {
                continue;
            }
            if let Some(reason) = personal_rejection_reason(&scored.id, input, summary, ctx, true) {
                rejected.push(RejectedWhy {
                    id: scored.id.clone(),
                    name: title_name(input, &scored.id),
                    score: scored.score,
                    reason: reason.to_owned(),
                });
                continue;
            }
            if scored.score + 1e-9 < rows_cfg.row_gate_min_score {
                rejected.push(RejectedWhy {
                    id: scored.id.clone(),
                    name: title_name(input, &scored.id),
                    score: scored.score,
                    reason: "below_score_gate".to_owned(),
                });
                continue;
            }
            candidates.push((
                scored,
                RowItem {
                    id: scored.id.clone(),
                    is_filler: false,
                    row_score: scored.score,
                    top_seed: Some(seed.id.clone()),
                    extra_mult: None,
                },
            ));
        }
        candidates.sort_by(|one, other| {
            other
                .0
                .score
                .total_cmp(&one.0.score)
                .then_with(|| one.0.top_seed_rank.cmp(&other.0.top_seed_rank))
                .then_with(|| one.0.id.cmp(&other.0.id))
        });
        let items: Vec<RowItem> = candidates.into_iter().map(|(_, item)| item).collect();
        let pool_candidates = items.clone();
        // Single-seed row: NO 40% seed cap.
        let picked = greedy_fill(
            items,
            rows_cfg.because_size,
            false,
            state,
            input,
            &mut rejected,
        );
        if picked.len() < rows_cfg.row_gate_min_titles {
            state.skipped_rows.push(SkippedRowWhy {
                id: row_id,
                key: RowKey::BecauseYouWatched,
                reason: format!(
                    "below_row_gate ({} < {})",
                    picked.len(),
                    rows_cfg.row_gate_min_titles
                ),
            });
            continue;
        }
        let placed_why = to_placed_whys(&picked, input, ctx);
        let titles: Vec<TitleId> = picked.iter().map(|item| item.id.clone()).collect();
        state.row_pools.insert(
            row_id.clone(),
            ExtendedPool::Linear {
                picked_items: picked,
                candidates: pool_candidates,
                apply_seed_cap: false,
                skip_page_placed: true,
            },
        );
        let row = OutputRow {
            id: row_id,
            key: RowKey::BecauseYouWatched,
            because: Some(BecauseSeed {
                id: seed.id.clone(),
                title: seed.name.clone(),
            }),
            country: None,
            values: BTreeMap::new(),
            titles,
        };
        state.commit_row(row, placed_why, rejected, input);
        return true;
    }
    false
}

struct ColdPoolEntry<'a> {
    id: &'a TitleId,
    quality: f64,
    popularity: f64,
    rating: f64,
}

fn film_tonight_extra_reject(id: &TitleId, rating: f64, input: &Input) -> Option<&'static str> {
    let facts = input.titles.get(id)?;
    if facts.kind != Kind::Movie {
        return Some("not_movie");
    }
    if !facts
        .minutes
        .is_some_and(|mins| mins > 0 && mins <= input.config.rows.film_tonight_max_minutes)
    {
        return Some("runtime_over_120");
    }
    if rating + 1e-9 < input.config.rows.film_tonight_min_wr {
        return Some("wr_below_6.8");
    }
    None
}

fn build_film_tonight(
    input: &Input,
    summary: &WatchSummary,
    ctx: &ScoringContext,
    state: &mut PageState,
) {
    let rows_cfg = &input.config.rows;
    let active_seeds = summary.active_seeds.len();
    let mut rejected = Vec::new();

    let (picked, pool_candidates, apply_seed_cap) = if active_seeds == 0 {
        let mut seen = BTreeSet::new();
        let mut pool: Vec<ColdPoolEntry<'_>> = Vec::new();
        for id in input
            .movie_fillers
            .iter()
            .chain(&input.movie_general_fillers)
            .chain(&input.popular_pool)
        {
            if !seen.insert(id.clone()) {
                continue;
            }
            if let Some(reason) = personal_rejection_reason(id, input, summary, ctx, false) {
                rejected.push(RejectedWhy {
                    id: id.clone(),
                    name: title_name(input, id),
                    score: 0.0,
                    reason: reason.to_owned(),
                });
                continue;
            }
            let Some(facts) = input.titles.get(id) else {
                continue;
            };
            let rating = ctx.scored.get(id).map_or_else(
                || weighted_rating(facts, ctx.quality_mean_c, &input.config),
                |scored| scored.weighted_rating,
            );
            if let Some(reason) = film_tonight_extra_reject(id, rating, input) {
                if facts.kind == Kind::Movie {
                    rejected.push(RejectedWhy {
                        id: id.clone(),
                        name: facts.name.clone(),
                        score: 0.0,
                        reason: reason.to_owned(),
                    });
                }
                continue;
            }
            let quality = ctx.scored.get(id).map_or_else(
                || quality_score(rating, &input.config),
                |scored| scored.quality_q,
            );
            pool.push(ColdPoolEntry {
                id,
                quality,
                popularity: clean_non_neg(facts.popularity),
                rating,
            });
        }
        // Without any seed: by Q, then popularity (with WR + id tie-break when Q and popularity tie).
        pool.sort_by(|one, other| {
            other
                .quality
                .total_cmp(&one.quality)
                .then_with(|| other.popularity.total_cmp(&one.popularity))
                .then_with(|| other.rating.total_cmp(&one.rating))
                .then_with(|| one.id.cmp(other.id))
        });
        let items: Vec<RowItem> = pool
            .into_iter()
            .map(|entry| RowItem {
                id: entry.id.clone(),
                is_filler: true,
                row_score: ctx.scored.get(entry.id).map_or(0.0, |scored| scored.score),
                top_seed: None,
                extra_mult: None,
            })
            .collect();
        let pool_candidates = items.clone();
        let picked = greedy_fill(
            items,
            rows_cfg.film_tonight_size,
            false,
            state,
            input,
            &mut rejected,
        );
        (picked, pool_candidates, false)
    } else {
        let mut personal: Vec<RowItem> = Vec::new();
        for scored in ctx.scored.values() {
            if scored.sources.is_empty() {
                continue;
            }
            let Some(facts) = input.titles.get(&scored.id) else {
                continue;
            };
            if facts.kind != Kind::Movie {
                continue;
            }
            if let Some(reason) = personal_rejection_reason(&scored.id, input, summary, ctx, true)
                .or_else(|| film_tonight_extra_reject(&scored.id, scored.weighted_rating, input))
            {
                rejected.push(RejectedWhy {
                    id: scored.id.clone(),
                    name: facts.name.clone(),
                    score: scored.score,
                    reason: reason.to_owned(),
                });
                continue;
            }
            if scored.score + 1e-9 < rows_cfg.row_gate_min_score {
                rejected.push(RejectedWhy {
                    id: scored.id.clone(),
                    name: facts.name.clone(),
                    score: scored.score,
                    reason: "below_score_gate".to_owned(),
                });
                continue;
            }
            personal.push(RowItem {
                id: scored.id.clone(),
                is_filler: false,
                row_score: scored.score,
                top_seed: scored.top_seed.clone(),
                extra_mult: None,
            });
        }
        personal.sort_by(|one, other| {
            other
                .row_score
                .total_cmp(&one.row_score)
                .then_with(|| one.id.cmp(&other.id))
        });

        let mut seen_ids: BTreeSet<TitleId> = personal.iter().map(|item| item.id.clone()).collect();
        let mut collect_fillers = |ids: &[TitleId]| -> Vec<RowItem> {
            let mut tier = Vec::new();
            for id in ids {
                if !seen_ids.insert(id.clone()) {
                    continue;
                }
                let Some(facts) = input.titles.get(id) else {
                    continue;
                };
                if facts.kind != Kind::Movie {
                    continue;
                }
                if let Some(reason) = personal_rejection_reason(id, input, summary, ctx, true) {
                    rejected.push(RejectedWhy {
                        id: id.clone(),
                        name: facts.name.clone(),
                        score: ctx.scored.get(id).map_or(0.0, |scored| scored.score),
                        reason: reason.to_owned(),
                    });
                    continue;
                }
                let rating = ctx.scored.get(id).map_or_else(
                    || weighted_rating(facts, ctx.quality_mean_c, &input.config),
                    |scored| scored.weighted_rating,
                );
                if let Some(reason) = film_tonight_extra_reject(id, rating, input) {
                    rejected.push(RejectedWhy {
                        id: id.clone(),
                        name: facts.name.clone(),
                        score: ctx.scored.get(id).map_or(0.0, |scored| scored.score),
                        reason: reason.to_owned(),
                    });
                    continue;
                }
                tier.push(RowItem {
                    id: id.clone(),
                    is_filler: true,
                    row_score: ctx.scored.get(id).map_or(0.0, |scored| scored.score),
                    // Keep top_seed so the 40% seed cap also counts fillers recommended by that seed.
                    top_seed: ctx
                        .scored
                        .get(id)
                        .and_then(|scored| scored.top_seed.clone()),
                    extra_mult: None,
                });
            }
            tier.sort_by(|one, other| {
                other
                    .row_score
                    .total_cmp(&one.row_score)
                    .then_with(|| one.id.cmp(&other.id))
            });
            tier
        };

        // Top-genre Discover fillers come strictly before general-pool fallback fillers.
        let genre_fillers = collect_fillers(&input.movie_fillers);
        let mut general_ids: Vec<TitleId> = input.movie_general_fillers.clone();
        general_ids.extend(input.popular_pool.iter().cloned());
        let general_fillers = collect_fillers(&general_ids);

        let mut combined = personal;
        combined.extend(genre_fillers);
        combined.extend(general_fillers);
        let pool_candidates = combined.clone();
        let apply_seed_cap = active_seeds >= rows_cfg.seed_share_cap_min_active_seeds;
        let picked = greedy_fill(
            combined,
            rows_cfg.film_tonight_size,
            apply_seed_cap,
            state,
            input,
            &mut rejected,
        );
        (picked, pool_candidates, apply_seed_cap)
    };

    if picked.len() < rows_cfg.row_gate_min_titles {
        state.skipped_rows.push(SkippedRowWhy {
            id: "film_tonight".to_owned(),
            key: RowKey::MovieTonight,
            reason: format!(
                "below_row_gate ({} < {})",
                picked.len(),
                rows_cfg.row_gate_min_titles
            ),
        });
        return;
    }
    let placed_why = to_placed_whys(&picked, input, ctx);
    let titles: Vec<TitleId> = picked.iter().map(|item| item.id.clone()).collect();
    state.row_pools.insert(
        "film_tonight".to_owned(),
        ExtendedPool::Linear {
            picked_items: picked,
            candidates: pool_candidates,
            apply_seed_cap,
            skip_page_placed: true,
        },
    );
    let row = OutputRow {
        id: "film_tonight".to_owned(),
        key: RowKey::MovieTonight,
        because: None,
        country: None,
        values: BTreeMap::new(),
        titles,
    };
    state.commit_row(row, placed_why, rejected, input);
}

fn short_series_modifier(id: &TitleId, input: &Input) -> (f64, Option<ModifierWhy>) {
    let rows_cfg = &input.config.rows;
    let is_short = input.titles.get(id).is_some_and(|facts| {
        let count = facts.seasons.iter().filter(|sec| sec.number > 0).count();
        count > 0 && count <= rows_cfg.short_series_max_seasons
    });
    if is_short && rows_cfg.short_series_boost > 1.0 {
        (
            rows_cfg.short_series_boost,
            Some(ModifierWhy {
                name: "short_series_boost".to_owned(),
                factor: rows_cfg.short_series_boost,
                note: Some(format!("<= {} seasons", rows_cfg.short_series_max_seasons)),
            }),
        )
    } else {
        (1.0, None)
    }
}

fn build_series_to_start(
    input: &Input,
    summary: &WatchSummary,
    ctx: &ScoringContext,
    state: &mut PageState,
) {
    let rows_cfg = &input.config.rows;
    let active_seeds = summary.active_seeds.len();
    let mut rejected = Vec::new();

    let (picked, pool_candidates, apply_seed_cap) = if active_seeds == 0 {
        let mut seen = BTreeSet::new();
        let mut pool: Vec<ColdPoolEntry<'_>> = Vec::new();
        for id in input
            .series_fillers
            .iter()
            .chain(&input.series_general_fillers)
            .chain(&input.popular_pool)
        {
            if !seen.insert(id.clone()) {
                continue;
            }
            let Some(facts) = input.titles.get(id) else {
                continue;
            };
            if facts.kind != Kind::Series {
                continue;
            }
            if let Some(reason) = personal_rejection_reason(id, input, summary, ctx, false) {
                rejected.push(RejectedWhy {
                    id: id.clone(),
                    name: facts.name.clone(),
                    score: 0.0,
                    reason: reason.to_owned(),
                });
                continue;
            }
            let rating = ctx.scored.get(id).map_or_else(
                || weighted_rating(facts, ctx.quality_mean_c, &input.config),
                |scored| scored.weighted_rating,
            );
            let quality = ctx.scored.get(id).map_or_else(
                || quality_score(rating, &input.config),
                |scored| scored.quality_q,
            );
            pool.push(ColdPoolEntry {
                id,
                quality,
                popularity: clean_non_neg(facts.popularity),
                rating,
            });
        }
        // Without any seed: by Q, then popularity (with WR + id tie-break when Q and popularity tie).
        pool.sort_by(|one, other| {
            other
                .quality
                .total_cmp(&one.quality)
                .then_with(|| other.popularity.total_cmp(&one.popularity))
                .then_with(|| other.rating.total_cmp(&one.rating))
                .then_with(|| one.id.cmp(other.id))
        });
        let items: Vec<RowItem> = pool
            .into_iter()
            .map(|entry| RowItem {
                id: entry.id.clone(),
                is_filler: true,
                row_score: ctx.scored.get(entry.id).map_or(0.0, |scored| scored.score),
                top_seed: None,
                extra_mult: None,
            })
            .collect();
        let pool_candidates = items.clone();
        let picked = greedy_fill(
            items,
            rows_cfg.series_to_start_size,
            false,
            state,
            input,
            &mut rejected,
        );
        (picked, pool_candidates, false)
    } else {
        let mut personal: Vec<RowItem> = Vec::new();
        for scored in ctx.scored.values() {
            if scored.sources.is_empty() {
                continue;
            }
            let Some(facts) = input.titles.get(&scored.id) else {
                continue;
            };
            if facts.kind != Kind::Series {
                continue;
            }
            if let Some(reason) = personal_rejection_reason(&scored.id, input, summary, ctx, true) {
                rejected.push(RejectedWhy {
                    id: scored.id.clone(),
                    name: facts.name.clone(),
                    score: scored.score,
                    reason: reason.to_owned(),
                });
                continue;
            }
            // Check the 0.35 score gate BEFORE applying the short-series boost.
            if scored.score + 1e-9 < rows_cfg.row_gate_min_score {
                rejected.push(RejectedWhy {
                    id: scored.id.clone(),
                    name: facts.name.clone(),
                    score: scored.score,
                    reason: "below_score_gate".to_owned(),
                });
                continue;
            }
            let (boost, extra_mult) = short_series_modifier(&scored.id, input);
            let row_score = scored.score * boost;
            personal.push(RowItem {
                id: scored.id.clone(),
                is_filler: false,
                row_score,
                top_seed: scored.top_seed.clone(),
                extra_mult,
            });
        }
        personal.sort_by(|one, other| {
            other
                .row_score
                .total_cmp(&one.row_score)
                .then_with(|| one.id.cmp(&other.id))
        });

        let mut seen_ids: BTreeSet<TitleId> = personal.iter().map(|item| item.id.clone()).collect();
        let mut collect_fillers = |ids: &[TitleId]| -> Vec<RowItem> {
            let mut tier = Vec::new();
            for id in ids {
                if !seen_ids.insert(id.clone()) {
                    continue;
                }
                let Some(facts) = input.titles.get(id) else {
                    continue;
                };
                if facts.kind != Kind::Series {
                    continue;
                }
                if let Some(reason) = personal_rejection_reason(id, input, summary, ctx, true) {
                    rejected.push(RejectedWhy {
                        id: id.clone(),
                        name: facts.name.clone(),
                        score: ctx.scored.get(id).map_or(0.0, |scored| scored.score),
                        reason: reason.to_owned(),
                    });
                    continue;
                }
                let (boost, extra_mult) = short_series_modifier(id, input);
                let row_score = ctx.scored.get(id).map_or(0.0, |scored| scored.score) * boost;
                tier.push(RowItem {
                    id: id.clone(),
                    is_filler: true,
                    row_score,
                    // Keep top_seed so the 40% seed cap also counts fillers recommended by that seed.
                    top_seed: ctx
                        .scored
                        .get(id)
                        .and_then(|scored| scored.top_seed.clone()),
                    extra_mult,
                });
            }
            tier.sort_by(|one, other| {
                other
                    .row_score
                    .total_cmp(&one.row_score)
                    .then_with(|| one.id.cmp(&other.id))
            });
            tier
        };

        // Top-genre Discover fillers come strictly before general-pool fallback fillers.
        let genre_fillers = collect_fillers(&input.series_fillers);
        let mut general_ids: Vec<TitleId> = input.series_general_fillers.clone();
        general_ids.extend(input.popular_pool.iter().cloned());
        let general_fillers = collect_fillers(&general_ids);

        let mut combined = personal;
        combined.extend(genre_fillers);
        combined.extend(general_fillers);
        let pool_candidates = combined.clone();
        let apply_seed_cap = active_seeds >= rows_cfg.seed_share_cap_min_active_seeds;
        let picked = greedy_fill(
            combined,
            rows_cfg.series_to_start_size,
            apply_seed_cap,
            state,
            input,
            &mut rejected,
        );
        (picked, pool_candidates, apply_seed_cap)
    };

    if picked.len() < rows_cfg.row_gate_min_titles {
        state.skipped_rows.push(SkippedRowWhy {
            id: "series_to_start".to_owned(),
            key: RowKey::SeriesToStart,
            reason: format!(
                "below_row_gate ({} < {})",
                picked.len(),
                rows_cfg.row_gate_min_titles
            ),
        });
        return;
    }
    let placed_why = to_placed_whys(&picked, input, ctx);
    let titles: Vec<TitleId> = picked.iter().map(|item| item.id.clone()).collect();
    state.row_pools.insert(
        "series_to_start".to_owned(),
        ExtendedPool::Linear {
            picked_items: picked,
            candidates: pool_candidates,
            apply_seed_cap,
            skip_page_placed: true,
        },
    );
    let row = OutputRow {
        id: "series_to_start".to_owned(),
        key: RowKey::SeriesToStart,
        because: None,
        country: None,
        values: BTreeMap::new(),
        titles,
    };
    state.commit_row(row, placed_why, rejected, input);
}

fn build_popular(
    input: &Input,
    summary: &WatchSummary,
    ctx: &ScoringContext,
    state: &mut PageState,
) {
    let rows_cfg = &input.config.rows;
    let mut rejected = Vec::new();
    let mut candidates = Vec::new();
    let mut seen = BTreeSet::new();
    for id in &input.popular_pool {
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Some(reason) = popular_rejection_reason(id, input, summary, ctx) {
            rejected.push(RejectedWhy {
                id: id.clone(),
                name: title_name(input, id),
                score: ctx.scored.get(id).map_or(0.0, |scored| scored.score),
                reason: reason.to_owned(),
            });
            continue;
        }
        candidates.push(RowItem {
            id: id.clone(),
            is_filler: false,
            row_score: ctx.scored.get(id).map_or(0.0, |scored| scored.score),
            top_seed: None,
            extra_mult: None,
        });
    }
    let pool_candidates = candidates.clone();
    let picked = greedy_fill(
        candidates,
        rows_cfg.popular_size,
        false,
        state,
        input,
        &mut rejected,
    );
    if picked.is_empty() {
        state.skipped_rows.push(SkippedRowWhy {
            id: "popular".to_owned(),
            key: RowKey::StreamingInCountry,
            reason: "empty".to_owned(),
        });
        return;
    }
    let placed_why = to_placed_whys(&picked, input, ctx);
    let titles: Vec<TitleId> = picked.iter().map(|item| item.id.clone()).collect();
    state.row_pools.insert(
        "popular".to_owned(),
        ExtendedPool::Linear {
            picked_items: picked,
            candidates: pool_candidates,
            apply_seed_cap: false,
            skip_page_placed: true,
        },
    );
    let row = OutputRow {
        id: "popular".to_owned(),
        key: RowKey::StreamingInCountry,
        because: None,
        country: Some(input.country.clone()),
        values: BTreeMap::new(),
        titles,
    };
    state.commit_row(row, placed_why, rejected, input);
}

fn is_animation(input: &Input, id: &TitleId) -> bool {
    input
        .titles
        .get(id)
        .is_some_and(|facts| facts.genres.iter().any(|genre| genre == "animation"))
}

/// Fills `short_films` while guaranteeing zero animation titles in the first half of the row.
fn greedy_fill_short_films(
    candidates: Vec<RowItem>,
    max_size: usize,
    state: &PageState,
    input: &Input,
    rejected: &mut Vec<RejectedWhy>,
) -> Vec<RowItem> {
    let first_half = max_size.div_ceil(2);
    let cap_slots = input.config.rows.director_cap_slots;
    let max_per_dir = input.config.rows.max_per_director_in_first_slots;

    let mut remaining: VecDeque<RowItem> = candidates.into();
    let mut deferred_directors: Vec<RowItem> = Vec::new();
    let mut deferred_animation: Vec<RowItem> = Vec::new();
    let mut picked = Vec::new();
    let mut row_seen = BTreeSet::new();
    let mut row_cols: BTreeMap<u64, usize> = BTreeMap::new();
    let mut dir_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut animation_released = false;
    let mut effective_max = max_size;

    while picked.len() < effective_max {
        if picked.len() >= cap_slots && !deferred_directors.is_empty() {
            for item in deferred_directors.drain(..).rev() {
                remaining.push_front(item);
            }
        }
        if !animation_released && picked.len() >= first_half {
            animation_released = true;
            if !deferred_animation.is_empty() {
                let mut merged: Vec<RowItem> = remaining.drain(..).collect();
                merged.append(&mut deferred_animation);
                merged.sort_by(|one, other| {
                    other
                        .row_score
                        .total_cmp(&one.row_score)
                        .then_with(|| one.id.cmp(&other.id))
                });
                remaining = merged.into();
            }
        }
        let Some(cand) = remaining.pop_front() else {
            // Non-animation ran out before `first_half`: allow at most `picked.len()` animation
            // titles after them so animation never enters the first half of the final row.
            if !animation_released && !deferred_animation.is_empty() && !picked.is_empty() {
                animation_released = true;
                effective_max = max_size.min(picked.len() * 2);
                remaining.extend(deferred_animation.drain(..));
                continue;
            }
            break;
        };
        if let Some(reason) = check_placement_caps(&cand.id, &row_seen, &row_cols, state, input) {
            rejected.push(RejectedWhy {
                id: cand.id.clone(),
                name: title_name(input, &cand.id),
                score: cand.row_score,
                reason: reason.to_owned(),
            });
            continue;
        }
        if !animation_released && is_animation(input, &cand.id) {
            deferred_animation.push(cand);
            continue;
        }
        let dirs = if picked.len() < cap_slots {
            normalized_directors(input, &cand.id)
        } else {
            Vec::new()
        };
        if !dirs.is_empty() && exceeds_director_cap(&dirs, &dir_counts, max_per_dir) {
            deferred_directors.push(cand);
            continue;
        }
        row_seen.insert(cand.id.clone());
        if let Some(col_id) = input
            .titles
            .get(&cand.id)
            .and_then(|facts| facts.collection)
        {
            *row_cols.entry(col_id).or_default() += 1;
        }
        if !dirs.is_empty() {
            record_directors(&dirs, &mut dir_counts);
        }
        picked.push(cand);
    }

    for cand in deferred_directors {
        if picked.len() < cap_slots {
            rejected.push(RejectedWhy {
                id: cand.id.clone(),
                name: title_name(input, &cand.id),
                score: cand.row_score,
                reason: "director_cap".to_owned(),
            });
        }
    }
    picked
}

fn build_shelf(
    shelf: &Shelf,
    input: &Input,
    summary: &WatchSummary,
    ctx: &ScoringContext,
    state: &mut PageState,
) {
    if !state.can_add_row(input) {
        state.skipped_rows.push(SkippedRowWhy {
            id: shelf.id.clone(),
            key: shelf.key,
            reason: "max_rows_after_continue".to_owned(),
        });
        return;
    }
    if shelf.key == RowKey::Genre
        && shelf.values.get("genre").map(String::as_str) == Some("horror")
        && !summary.watched_genres.contains("horror")
    {
        state.skipped_rows.push(SkippedRowWhy {
            id: shelf.id.clone(),
            key: shelf.key,
            reason: "horror_not_watched".to_owned(),
        });
        return;
    }

    let shelf_cfg = &input.config.shelves;
    let rows_cfg = &input.config.rows;
    let mut rejected = Vec::new();
    let mut seen = BTreeSet::new();
    let mut candidates: Vec<(RowItem, f64)> = Vec::new();

    for id in &shelf.titles {
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Some(reason) = shelf_rejection_reason(shelf, id, input, summary, ctx) {
            rejected.push(RejectedWhy {
                id: id.clone(),
                name: title_name(input, id),
                score: ctx.scored.get(id).map_or(0.0, |scored| scored.score),
                reason: reason.to_owned(),
            });
            continue;
        }
        let (quality_q, popularity_p, support_s, avail_factor) =
            ctx.scored.get(id).map_or((0.0, 0.0, 0.0, 1.0), |scored| {
                let avail: f64 = scored
                    .multipliers
                    .iter()
                    .map(|modifier| modifier.factor)
                    .product();
                (
                    scored.quality_q,
                    scored.popularity_p,
                    scored.support_s,
                    avail,
                )
            });
        let base = shelf_cfg.weight_quality * quality_q
            + shelf_cfg.weight_popularity * popularity_p
            + shelf_cfg.weight_support * support_s;
        let jitter = shelf_daily_jitter(
            &input.profile_id,
            &input.today,
            &shelf.id,
            id,
            shelf_cfg.jitter_amplitude,
        );
        let row_score = base * avail_factor * jitter;
        candidates.push((
            RowItem {
                id: id.clone(),
                is_filler: false,
                row_score,
                top_seed: None,
                extra_mult: None,
            },
            jitter,
        ));
    }

    candidates.sort_by(|one, other| {
        other
            .0
            .row_score
            .total_cmp(&one.0.row_score)
            .then_with(|| one.0.id.cmp(&other.0.id))
    });
    let jitters: BTreeMap<TitleId, f64> = candidates
        .iter()
        .map(|(item, jitter)| (item.id.clone(), *jitter))
        .collect();
    let items: Vec<RowItem> = candidates.into_iter().map(|(item, _)| item).collect();
    let pool_candidates = items.clone();

    let picked = if shelf.key == RowKey::ShortFilms {
        greedy_fill_short_films(items, shelf_cfg.size, state, input, &mut rejected)
    } else {
        greedy_fill(items, shelf_cfg.size, false, state, input, &mut rejected)
    };

    if picked.len() < rows_cfg.row_gate_min_titles {
        state.skipped_rows.push(SkippedRowWhy {
            id: shelf.id.clone(),
            key: shelf.key,
            reason: format!(
                "below_row_gate ({} < {})",
                picked.len(),
                rows_cfg.row_gate_min_titles
            ),
        });
        return;
    }

    let mut placed_why = to_placed_whys(&picked, input, ctx);
    for placed in &mut placed_why {
        if let Some(&jitter) = jitters.get(&placed.id) {
            placed.jitter = jitter;
        }
    }
    let titles: Vec<TitleId> = picked.iter().map(|item| item.id.clone()).collect();
    state.row_pools.insert(
        shelf.id.clone(),
        ExtendedPool::Linear {
            picked_items: picked,
            candidates: pool_candidates,
            apply_seed_cap: false,
            skip_page_placed: true,
        },
    );
    let row = OutputRow {
        id: shelf.id.clone(),
        key: shelf.key,
        because: None,
        country: shelf.values.get("country").cloned(),
        values: shelf.values.clone(),
        titles,
    };
    state.commit_row(row, placed_why, rejected, input);
}

/// Checks if a sorted list of distinct shown days has an active cooldown streak of at least
/// `max_days` ending within `cooldown_days` of `today`.
fn is_in_shown_cooldown(days: &[Date], today: Date, max_days: usize, cooldown_days: u32) -> bool {
    if max_days == 0 || days.is_empty() {
        return false;
    }
    let cool = i64::from(cooldown_days);
    let mut streak_start = 0_usize;
    for idx in 1..days.len() {
        if let (Some(&prev), Some(&curr)) = (days.get(idx - 1), days.get(idx))
            && curr.days_since(prev) >= cool
        {
            streak_start = idx;
        }
    }
    let streak_len = days.len() - streak_start;
    if streak_len < max_days {
        return false;
    }
    days.last()
        .is_some_and(|&last| today.days_since(last) < cool)
}

fn asking_row_in_cooldown(input: &Input, today: Date) -> bool {
    let cfg = &input.config.asking;
    let latest_tick_day = input
        .seen_elsewhere
        .iter()
        .map(|item| Date::from_unix_ms(item.seen_at_ms))
        .max();
    let mut shown_days: Vec<Date> = input
        .asking_shown
        .iter()
        .filter_map(|entry| Date::parse(&entry.day))
        .filter(|&day| day < today && latest_tick_day.is_none_or(|tick| day > tick))
        .collect();
    shown_days.sort();
    shown_days.dedup();
    is_in_shown_cooldown(
        &shown_days,
        today,
        cfg.row_shown_max_days,
        cfg.row_cooldown_days,
    )
}

fn asking_cooled_titles(input: &Input, today: Date) -> BTreeSet<TitleId> {
    let cfg = &input.config.asking;
    let mut by_title: BTreeMap<TitleId, Vec<Date>> = BTreeMap::new();
    for entry in &input.asking_shown {
        if let Some(day) = Date::parse(&entry.day)
            && day < today
        {
            by_title.entry(entry.title.clone()).or_default().push(day);
        }
    }
    let mut cooled = BTreeSet::new();
    for (title, mut days) in by_title {
        days.sort();
        days.dedup();
        if is_in_shown_cooldown(
            &days,
            today,
            cfg.title_shown_max_days,
            cfg.title_cooldown_days,
        ) {
            cooled.insert(title);
        }
    }
    cooled
}

struct AskingCandidate {
    id: TitleId,
    score: f64,
    from_country: bool,
}

fn next_country_slot(picked_so_far: usize, target: usize, size: usize) -> usize {
    if target == 0 {
        return usize::MAX;
    }
    ((picked_so_far * 2 + 1) * size) / (target * 2)
}

fn build_which_liked(
    input: &Input,
    summary: &WatchSummary,
    ctx: &ScoringContext,
    state: &mut PageState,
) {
    if !state.can_add_row(input) {
        state.skipped_rows.push(SkippedRowWhy {
            id: "which_liked".to_owned(),
            key: RowKey::WhichLiked,
            reason: "max_rows_after_continue".to_owned(),
        });
        return;
    }

    // Same-day tick preservation: keep the exact cards so a ticked card stays visible until the
    // next day or a full rebuild.
    if let Some(kept) = &input.keep_which_liked {
        let kept_items: Vec<RowItem> = kept
            .iter()
            .filter(|id| !input.disliked.contains_key(*id))
            .map(|id| RowItem {
                id: id.clone(),
                is_filler: false,
                row_score: 1.0,
                top_seed: None,
                extra_mult: None,
            })
            .collect();
        if !kept_items.is_empty() {
            let placed_why = to_placed_whys(&kept_items, input, ctx);
            let titles: Vec<TitleId> = kept_items.iter().map(|item| item.id.clone()).collect();
            let row = OutputRow {
                id: "which_liked".to_owned(),
                key: RowKey::WhichLiked,
                because: None,
                country: None,
                values: BTreeMap::new(),
                titles,
            };
            state.commit_row(row, placed_why, Vec::new(), input);
            return;
        }
    }

    let cfg = &input.config.asking;
    if summary.known_title_count >= cfg.max_known_titles {
        state.skipped_rows.push(SkippedRowWhy {
            id: "which_liked".to_owned(),
            key: RowKey::WhichLiked,
            reason: format!(
                "enough_known_titles ({} >= {})",
                summary.known_title_count, cfg.max_known_titles
            ),
        });
        return;
    }
    if asking_row_in_cooldown(input, ctx.today) {
        state.skipped_rows.push(SkippedRowWhy {
            id: "which_liked".to_owned(),
            key: RowKey::WhichLiked,
            reason: "asking_row_cooldown".to_owned(),
        });
        return;
    }

    let cooled = asking_cooled_titles(input, ctx.today);
    let mut rejected = Vec::new();
    let mut rejected_ids = BTreeSet::new();

    let mut country_movies: Vec<AskingCandidate> = Vec::new();
    let mut country_series: Vec<AskingCandidate> = Vec::new();
    let mut global_movies: Vec<AskingCandidate> = Vec::new();
    let mut global_series: Vec<AskingCandidate> = Vec::new();

    let mut ingest = |pool: &[TitleId],
                      from_country: bool,
                      movies_out: &mut Vec<AskingCandidate>,
                      series_out: &mut Vec<AskingCandidate>| {
        // Deduplicate within each pool separately: a title that is both globally famous and from
        // country C can fill a country slot OR a global slot (`row_seen` prevents duplicates).
        let mut seen_in_pool = BTreeSet::new();
        let denom = pool.len().max(1) as f64;
        for (idx, id) in pool.iter().enumerate() {
            if !seen_in_pool.insert(id.clone()) {
                continue;
            }
            if let Some(reason) = popular_rejection_reason(id, input, summary, ctx) {
                if rejected_ids.insert(id.clone()) {
                    rejected.push(RejectedWhy {
                        id: id.clone(),
                        name: title_name(input, id),
                        score: 0.0,
                        reason: reason.to_owned(),
                    });
                }
                continue;
            }
            if cooled.contains(id) {
                if rejected_ids.insert(id.clone()) {
                    rejected.push(RejectedWhy {
                        id: id.clone(),
                        name: title_name(input, id),
                        score: 0.0,
                        reason: "asking_title_cooldown".to_owned(),
                    });
                }
                continue;
            }
            let Some(facts) = input.titles.get(id) else {
                continue;
            };
            let fame_rank = 1.0 - (idx as f64 / denom);
            let daily = daily_unit(&input.profile_id, &input.today, "which_liked", id);
            let score = 0.20 * fame_rank + 0.80 * daily;
            let cand = AskingCandidate {
                id: id.clone(),
                score,
                from_country,
            };
            match facts.kind {
                Kind::Movie => movies_out.push(cand),
                Kind::Series => series_out.push(cand),
            }
        }
    };

    ingest(
        &input.asking_country_pool,
        true,
        &mut country_movies,
        &mut country_series,
    );
    ingest(
        &input.asking_pool,
        false,
        &mut global_movies,
        &mut global_series,
    );

    let sort_pool = |list: &mut Vec<AskingCandidate>| {
        list.sort_by(|one, other| {
            other
                .score
                .total_cmp(&one.score)
                .then_with(|| one.id.cmp(&other.id))
        });
    };
    sort_pool(&mut country_movies);
    sort_pool(&mut country_series);
    sort_pool(&mut global_movies);
    sort_pool(&mut global_series);

    let mut country_m: VecDeque<AskingCandidate> = country_movies.into();
    let mut country_s: VecDeque<AskingCandidate> = country_series.into();
    let mut global_m: VecDeque<AskingCandidate> = global_movies.into();
    let mut global_s: VecDeque<AskingCandidate> = global_series.into();

    let mut picked: Vec<RowItem> = Vec::new();
    let mut row_seen: BTreeSet<TitleId> = BTreeSet::new();
    let mut row_cols: BTreeMap<u64, usize> = BTreeMap::new();
    let mut genre_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut decade_counts: BTreeMap<i32, usize> = BTreeMap::new();
    let mut dir_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut country_picked = 0_usize;

    let try_pop = |queue: &mut VecDeque<AskingCandidate>,
                   row_seen: &mut BTreeSet<TitleId>,
                   row_cols: &mut BTreeMap<u64, usize>,
                   genre_counts: &mut BTreeMap<String, usize>,
                   decade_counts: &mut BTreeMap<i32, usize>,
                   dir_counts: &mut BTreeMap<String, usize>,
                   rejected: &mut Vec<RejectedWhy>|
     -> Option<AskingCandidate> {
        while let Some(cand) = queue.pop_front() {
            if let Some(reason) = check_placement_caps(&cand.id, row_seen, row_cols, state, input) {
                rejected.push(RejectedWhy {
                    id: cand.id.clone(),
                    name: title_name(input, &cand.id),
                    score: cand.score,
                    reason: reason.to_owned(),
                });
                continue;
            }
            let Some(facts) = input.titles.get(&cand.id) else {
                continue;
            };
            if let Some(col_id) = facts.collection
                && row_cols.get(&col_id).copied().unwrap_or(0) >= cfg.max_per_collection
            {
                rejected.push(RejectedWhy {
                    id: cand.id.clone(),
                    name: facts.name.clone(),
                    score: cand.score,
                    reason: "asking_collection_cap".to_owned(),
                });
                continue;
            }
            if let Some(main_genre) = facts.genres.first()
                && genre_counts.get(main_genre).copied().unwrap_or(0) >= cfg.max_per_main_genre
            {
                rejected.push(RejectedWhy {
                    id: cand.id.clone(),
                    name: facts.name.clone(),
                    score: cand.score,
                    reason: "asking_genre_cap".to_owned(),
                });
                continue;
            }
            let decade = facts
                .released
                .as_deref()
                .and_then(Date::parse)
                .map(|date| date.year.div_euclid(10));
            if let Some(dec) = decade
                && decade_counts.get(&dec).copied().unwrap_or(0) >= cfg.max_per_decade
            {
                rejected.push(RejectedWhy {
                    id: cand.id.clone(),
                    name: facts.name.clone(),
                    score: cand.score,
                    reason: "asking_decade_cap".to_owned(),
                });
                continue;
            }
            let dirs = normalized_directors(input, &cand.id);
            if !dirs.is_empty() && exceeds_director_cap(&dirs, dir_counts, cfg.max_per_director) {
                rejected.push(RejectedWhy {
                    id: cand.id.clone(),
                    name: facts.name.clone(),
                    score: cand.score,
                    reason: "asking_director_cap".to_owned(),
                });
                continue;
            }

            row_seen.insert(cand.id.clone());
            if let Some(col_id) = facts.collection {
                *row_cols.entry(col_id).or_default() += 1;
            }
            if let Some(main_genre) = facts.genres.first() {
                *genre_counts.entry(main_genre.clone()).or_default() += 1;
            }
            if let Some(dec) = decade {
                *decade_counts.entry(dec).or_default() += 1;
            }
            if !dirs.is_empty() {
                record_directors(&dirs, dir_counts);
            }
            return Some(cand);
        }
        None
    };

    let size = cfg.size;
    let country_target = cfg.country_count.min(size);
    while picked.len() < size {
        let slot = picked.len();
        let want_movie = slot.is_multiple_of(2);
        let remaining_slots = size - slot;
        let remaining_country = country_target.saturating_sub(country_picked);
        let scheduled = next_country_slot(country_picked, country_target, size);
        let prefer_country =
            remaining_country > 0 && (slot >= scheduled || remaining_slots <= remaining_country);
        let force_country = remaining_country > 0 && remaining_slots <= remaining_country;

        // Order queues to preserve movie/series alternation while hitting the country quota.
        let mut chosen = None;
        let order: [(bool, bool); 4] = match (want_movie, prefer_country, force_country) {
            (true, true, true) => [(true, true), (true, false), (false, true), (false, false)],
            (false, true, true) => [(true, false), (true, true), (false, false), (false, true)],
            (true, true, false) => [(true, true), (false, true), (true, false), (false, false)],
            (false, true, false) => [(true, false), (false, false), (true, true), (false, true)],
            (true, false, _) => [(false, true), (true, true), (false, false), (true, false)],
            (false, false, _) => [(false, false), (true, false), (false, true), (true, true)],
        };
        for (is_country, is_movie) in order {
            if is_country && remaining_country == 0 {
                continue;
            }
            let queue = match (is_country, is_movie) {
                (true, true) => &mut country_m,
                (true, false) => &mut country_s,
                (false, true) => &mut global_m,
                (false, false) => &mut global_s,
            };
            if let Some(cand) = try_pop(
                queue,
                &mut row_seen,
                &mut row_cols,
                &mut genre_counts,
                &mut decade_counts,
                &mut dir_counts,
                &mut rejected,
            ) {
                chosen = Some(cand);
                break;
            }
        }
        let Some(cand) = chosen else {
            break;
        };
        if cand.from_country {
            country_picked += 1;
        }
        picked.push(RowItem {
            id: cand.id,
            is_filler: false,
            row_score: cand.score,
            top_seed: None,
            extra_mult: cand.from_country.then(|| ModifierWhy {
                name: "from_country".to_owned(),
                factor: 1.0,
                note: Some(input.country.clone()),
            }),
        });
    }

    if picked.len() < cfg.min_titles {
        state.skipped_rows.push(SkippedRowWhy {
            id: "which_liked".to_owned(),
            key: RowKey::WhichLiked,
            reason: format!("below_asking_gate ({} < {})", picked.len(), cfg.min_titles),
        });
        return;
    }

    let placed_why = to_placed_whys(&picked, input, ctx);
    let titles: Vec<TitleId> = picked.iter().map(|item| item.id.clone()).collect();
    let row = OutputRow {
        id: "which_liked".to_owned(),
        key: RowKey::WhichLiked,
        because: None,
        country: None,
        values: BTreeMap::new(),
        titles,
    };
    state.commit_row(row, placed_why, rejected, input);
}

fn build_top10(input: &Input, ctx: &ScoringContext, state: &mut PageState) {
    let Some(chart) = &input.chart_list else {
        return;
    };
    if !state.can_add_row(input) {
        state.skipped_rows.push(SkippedRowWhy {
            id: "top10".to_owned(),
            key: RowKey::TopInCountry,
            reason: "max_rows_after_continue".to_owned(),
        });
        return;
    }
    let mut rejected = Vec::new();
    let mut seen = BTreeSet::new();
    let mut picked = Vec::new();
    for (idx, id) in chart.titles.iter().enumerate() {
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Some(reason) = top10_rejection_reason(id, input, ctx) {
            rejected.push(RejectedWhy {
                id: id.clone(),
                name: title_name(input, id),
                score: 0.0,
                reason: reason.to_owned(),
            });
            continue;
        }
        picked.push(RowItem {
            id: id.clone(),
            is_filler: false,
            row_score: 1.0 / ((idx + 1) as f64),
            top_seed: None,
            extra_mult: None,
        });
    }
    if picked.len() < input.config.chart.min_titles {
        state.skipped_rows.push(SkippedRowWhy {
            id: "top10".to_owned(),
            key: RowKey::TopInCountry,
            reason: format!(
                "below_chart_gate ({} < {})",
                picked.len(),
                input.config.chart.min_titles
            ),
        });
        return;
    }
    let placed_why = to_placed_whys(&picked, input, ctx);
    let titles: Vec<TitleId> = picked.into_iter().map(|item| item.id).collect();
    let mut values = BTreeMap::new();
    values.insert("list".to_owned(), chart.list.clone());
    values.insert("country".to_owned(), chart.country.clone());
    let row = OutputRow {
        id: "top10".to_owned(),
        key: RowKey::TopInCountry,
        because: None,
        country: Some(chart.country.clone()),
        values,
        titles,
    };
    state.commit_non_deduping_row(row, placed_why, rejected, input);
}

type HeroChoice = (Option<Hero>, HeroWhy);

fn failed_within_30_days(id: &TitleId, input: &Input, ctx: &ScoringContext) -> bool {
    if matches!(ctx.failed_map.get(id), Some(FailedStatus::Hidden(_))) {
        return true;
    }
    let window = f64::from(input.config.availability.failed_play_one_hide_days);
    input.failed_plays.iter().any(|failed| {
        &failed.title == id
            && failed.count > 0
            && ((input.now_ms - failed.last_failed_ms) as f64 / DAY_MS as f64) < window
    })
}

fn choose_hero(
    input: &Input,
    summary: &WatchSummary,
    ctx: &ScoringContext,
    rows: &[OutputRow],
) -> HeroChoice {
    let hero_cfg = &input.config.hero;
    let mut rejected = Vec::new();

    // 1. Top Continue Watching item last touched <= 2 days ago and (>= 15% progress or next episode).
    // Even when a new season just aired (`is_new`), Hero rule 1 checks `last_touch_ms`, not air date.
    if let Some(top_cw) = summary.continue_items.first() {
        let touch_idle_days =
            ((input.now_ms - top_cw.last_touch_ms) as f64 / DAY_MS as f64).max(0.0);
        let recent_ok =
            top_cw.last_touch_ms > 0 && touch_idle_days <= f64::from(hero_cfg.continue_max_days);
        let progress_ok =
            top_cw.is_next_episode || top_cw.at + 1e-9 >= hero_cfg.continue_min_progress;
        let not_failed = !failed_within_30_days(&top_cw.id, input, ctx);
        if recent_ok && progress_ok && not_failed {
            let hero = Hero {
                id: top_cw.id.clone(),
                from: HeroFrom::Continue,
            };
            return (
                Some(hero.clone()),
                HeroWhy {
                    chosen: Some(hero),
                    name: Some(title_name(input, &top_cw.id)),
                    rule: "top_continue_touched_within_2d".to_owned(),
                    rejected,
                },
            );
        }
        let reason = if !not_failed {
            "failed_play_30d"
        } else if !recent_ok {
            "cw_stale_over_2d"
        } else {
            "cw_progress_below_15pct"
        };
        rejected.push(RejectedWhy {
            id: top_cw.id.clone(),
            name: title_name(input, &top_cw.id),
            score: top_cw.cw_score,
            reason: reason.to_owned(),
        });
    }

    // 2+. Pick Hero chain:
    //   - Rule 2: top of "For you" with backdrop, WR >= pick_min_wr (6.8), not hero in last 7 days
    //   - Rule 3: top of "Popular" with backdrop, WR >= cold_start_hero_min_wr (7.0 when 0 seeds)
    //             or pick_min_wr (6.8), not hero in last 7 days
    //   - Rule 4: first title of "Popular" with a wide picture (backdrop)
    //   - Rule 5: fallback to any other non-CW row with a wide picture so a hero always exists
    let recent_heroes: BTreeSet<TitleId> = input
        .recent_heroes
        .iter()
        .filter(|entry| {
            Date::parse(&entry.day).is_some_and(|day| {
                let diff = ctx.today.days_since(day);
                diff > 0 && diff <= i64::from(hero_cfg.repeat_cooldown_days)
            })
        })
        .map(|entry| entry.title.clone())
        .collect();

    let mut try_candidates = |titles: &[TitleId],
                              min_wr: Option<f64>,
                              check_recent: bool,
                              record_rejections: bool,
                              rule_label: &str|
     -> Option<HeroChoice> {
        for id in titles {
            if input.disliked.contains_key(id) {
                if record_rejections {
                    rejected.push(RejectedWhy {
                        id: id.clone(),
                        name: title_name(input, id),
                        score: ctx.scored.get(id).map_or(0.0, |scored| scored.score),
                        reason: "disliked".to_owned(),
                    });
                }
                continue;
            }
            let Some(facts) = input.titles.get(id) else {
                continue;
            };
            let score = ctx.scored.get(id).map_or(0.0, |scored| scored.score);
            let rating = ctx.scored.get(id).map_or_else(
                || weighted_rating(facts, ctx.quality_mean_c, &input.config),
                |scored| scored.weighted_rating,
            );
            if failed_within_30_days(id, input, ctx) {
                if record_rejections {
                    rejected.push(RejectedWhy {
                        id: id.clone(),
                        name: facts.name.clone(),
                        score,
                        reason: "failed_play_30d".to_owned(),
                    });
                }
                continue;
            }
            if !facts.has_backdrop {
                if record_rejections {
                    rejected.push(RejectedWhy {
                        id: id.clone(),
                        name: facts.name.clone(),
                        score,
                        reason: "no_backdrop".to_owned(),
                    });
                }
                continue;
            }
            if let Some(wr_floor) = min_wr
                && rating + 1e-9 < wr_floor
            {
                if record_rejections {
                    rejected.push(RejectedWhy {
                        id: id.clone(),
                        name: facts.name.clone(),
                        score,
                        reason: format!("wr_below_{wr_floor:.1}"),
                    });
                }
                continue;
            }
            if check_recent && recent_heroes.contains(id) {
                if record_rejections {
                    rejected.push(RejectedWhy {
                        id: id.clone(),
                        name: facts.name.clone(),
                        score,
                        reason: "recent_hero_7d".to_owned(),
                    });
                }
                continue;
            }
            let hero = Hero {
                id: id.clone(),
                from: HeroFrom::Pick,
            };
            return Some((
                Some(hero.clone()),
                HeroWhy {
                    chosen: Some(hero),
                    name: Some(facts.name.clone()),
                    rule: rule_label.to_owned(),
                    rejected: std::mem::take(&mut rejected),
                },
            ));
        }
        None
    };

    if let Some(for_you) = rows.iter().find(|row| row.key == RowKey::ForYou)
        && let Some(found) = try_candidates(
            &for_you.titles,
            Some(hero_cfg.pick_min_wr),
            true,
            true,
            "top_for_you_pick",
        )
    {
        return found;
    }

    if let Some(popular) = rows
        .iter()
        .find(|row| row.key == RowKey::StreamingInCountry)
    {
        if summary.active_seeds.is_empty()
            && let Some(found) = try_candidates(
                &popular.titles,
                Some(input.config.rows.cold_start_hero_min_wr),
                true,
                true,
                "cold_start_popular_pick",
            )
        {
            return found;
        }
        if let Some(found) = try_candidates(
            &popular.titles,
            Some(hero_cfg.pick_min_wr),
            true,
            !summary.active_seeds.is_empty(),
            "popular_pick",
        ) {
            return found;
        }
        if let Some(found) = try_candidates(
            &popular.titles,
            None,
            false,
            false,
            "popular_first_backdrop",
        ) {
            return found;
        }
    }

    // Fallback across any other non-CW row (strict first, then any wide picture), skipping
    // asking rows and already-watched/started titles (e.g. from `top10`).
    let other_titles: Vec<TitleId> = rows
        .iter()
        .filter(|row| !matches!(row.key, RowKey::ContinueWatching | RowKey::WhichLiked))
        .flat_map(|row| row.titles.iter())
        .filter(|id| {
            !summary.finished_titles.contains(*id) && !summary.real_started_titles.contains(*id)
        })
        .cloned()
        .collect();
    if let Some(found) = try_candidates(
        &other_titles,
        Some(hero_cfg.pick_min_wr),
        true,
        false,
        "fallback_row_pick",
    ) {
        return found;
    }
    if let Some(found) = try_candidates(
        &other_titles,
        None,
        false,
        false,
        "fallback_row_first_backdrop",
    ) {
        return found;
    }

    (
        None,
        HeroWhy {
            chosen: None,
            name: None,
            rule: "none_eligible".to_owned(),
            rejected,
        },
    )
}

struct RankedSaved {
    id: TitleId,
    score: f64,
    rating: f64,
    popularity: f64,
}

struct SoonSaved {
    id: TitleId,
    date: Option<Date>,
}

struct PickPoolEntry<'a> {
    id: &'a TitleId,
    score: f64,
    rating: f64,
    popularity: f64,
}

fn build_saved_sections(
    input: &Input,
    summary: &WatchSummary,
    ctx: &ScoringContext,
) -> (Vec<OutputRow>, Vec<SavedSectionWhy>) {
    let mut started_map: BTreeMap<TitleId, (i64, String)> = BTreeMap::new();
    let mut movies_list: Vec<RankedSaved> = Vec::new();
    let mut series_list: Vec<RankedSaved> = Vec::new();
    let mut soon_list: Vec<SoonSaved> = Vec::new();

    // 1. Saved titles (finished titles disappear from screen, staying saved upstream).
    let mut seen_saved = BTreeSet::new();
    for item in &input.saved {
        if !seen_saved.insert(item.title.clone()) {
            continue;
        }
        if summary.finished_titles.contains(&item.title) {
            continue;
        }
        let Some(facts) = input.titles.get(&item.title) else {
            continue;
        };
        if let Some(place) = summary.started_places.get(&item.title) {
            started_map.insert(
                item.title.clone(),
                (place.effective_ms, "saved_started".to_owned()),
            );
            continue;
        }
        // A saved series (or movie) somebody really started belongs in Started even before its
        // episode list is known.
        if let Some(&last_ms) = summary.real_started_last_ms.get(&item.title) {
            started_map.insert(item.title.clone(), (last_ms, "saved_started".to_owned()));
            continue;
        }
        let available = match input.config.availability.cinema_only {
            CinemaOnly::Hide => facts.is_out_at_home(
                ctx.today,
                input.config.availability.home_release_fallback_months,
            ),
            CinemaOnly::Multiplier(_) => facts.is_released(ctx.today),
        };
        if !available {
            soon_list.push(SoonSaved {
                id: item.title.clone(),
                date: facts.upcoming_date(ctx.today),
            });
            continue;
        }
        let score = ctx
            .scored
            .get(&item.title)
            .map_or(0.0, |scored| scored.score);
        let rating = ctx.scored.get(&item.title).map_or_else(
            || weighted_rating(facts, ctx.quality_mean_c, &input.config),
            |scored| scored.weighted_rating,
        );
        let entry = RankedSaved {
            id: item.title.clone(),
            score,
            rating,
            popularity: clean_non_neg(facts.popularity),
        };
        match facts.kind {
            Kind::Movie => movies_list.push(entry),
            Kind::Series => series_list.push(entry),
        }
    }

    // 2. Stale Continue Watching titles (left CW by 30d/60d idle rule), saved or not -> Started.
    for stale in &summary.stale_continue_items {
        if summary.finished_titles.contains(&stale.id) {
            continue;
        }
        started_map
            .entry(stale.id.clone())
            .and_modify(|(ms, reason)| {
                if stale.effective_ms > *ms {
                    *ms = stale.effective_ms;
                }
                "saved_and_stale_cw".clone_into(reason);
            })
            .or_insert_with(|| (stale.effective_ms, "stale_cw".to_owned()));
    }

    let mut started_sorted: Vec<(TitleId, i64, String)> = started_map
        .into_iter()
        .map(|(id, (ms, reason))| (id, ms, reason))
        .collect();
    started_sorted.sort_by(|one, other| other.1.cmp(&one.1).then_with(|| one.0.cmp(&other.0)));

    let sort_by_score = |list: &mut Vec<RankedSaved>| {
        list.sort_by(|one, other| {
            other
                .score
                .total_cmp(&one.score)
                .then_with(|| other.rating.total_cmp(&one.rating))
                .then_with(|| other.popularity.total_cmp(&one.popularity))
                .then_with(|| one.id.cmp(&other.id))
        });
    };
    sort_by_score(&mut movies_list);
    sort_by_score(&mut series_list);

    soon_list.sort_by(|one, other| match (one.date, other.date) {
        (Some(day_a), Some(day_b)) => day_a.cmp(&day_b).then_with(|| one.id.cmp(&other.id)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => one.id.cmp(&other.id),
    });

    let mut sections = Vec::new();
    let mut section_whys = Vec::new();

    if !started_sorted.is_empty() {
        section_whys.push(SavedSectionWhy {
            id: "list_started".to_owned(),
            key: RowKey::ListStarted,
            titles: started_sorted
                .iter()
                .map(|(id, _, reason)| SavedTitleWhy {
                    id: id.clone(),
                    name: title_name(input, id),
                    score: 0.0,
                    reason: reason.clone(),
                })
                .collect(),
        });
        sections.push(OutputRow {
            id: "list_started".to_owned(),
            key: RowKey::ListStarted,
            because: None,
            country: None,
            values: BTreeMap::new(),
            titles: started_sorted.into_iter().map(|(id, _, _)| id).collect(),
        });
    }
    if !movies_list.is_empty() {
        section_whys.push(SavedSectionWhy {
            id: "list_movies".to_owned(),
            key: RowKey::ListMovies,
            titles: movies_list
                .iter()
                .map(|entry| SavedTitleWhy {
                    id: entry.id.clone(),
                    name: title_name(input, &entry.id),
                    score: entry.score,
                    reason: "personal_score".to_owned(),
                })
                .collect(),
        });
        sections.push(OutputRow {
            id: "list_movies".to_owned(),
            key: RowKey::ListMovies,
            because: None,
            country: None,
            values: BTreeMap::new(),
            titles: movies_list.into_iter().map(|entry| entry.id).collect(),
        });
    }
    if !series_list.is_empty() {
        section_whys.push(SavedSectionWhy {
            id: "list_series".to_owned(),
            key: RowKey::ListSeries,
            titles: series_list
                .iter()
                .map(|entry| SavedTitleWhy {
                    id: entry.id.clone(),
                    name: title_name(input, &entry.id),
                    score: entry.score,
                    reason: "personal_score".to_owned(),
                })
                .collect(),
        });
        sections.push(OutputRow {
            id: "list_series".to_owned(),
            key: RowKey::ListSeries,
            because: None,
            country: None,
            values: BTreeMap::new(),
            titles: series_list.into_iter().map(|entry| entry.id).collect(),
        });
    }
    if !soon_list.is_empty() {
        section_whys.push(SavedSectionWhy {
            id: "list_soon".to_owned(),
            key: RowKey::ListSoon,
            titles: soon_list
                .iter()
                .map(|entry| SavedTitleWhy {
                    id: entry.id.clone(),
                    name: title_name(input, &entry.id),
                    score: 0.0,
                    reason: entry
                        .date
                        .map_or_else(|| "no_date".to_owned(), Date::to_iso),
                })
                .collect(),
        });
        sections.push(OutputRow {
            id: "list_soon".to_owned(),
            key: RowKey::ListSoon,
            because: None,
            country: None,
            values: BTreeMap::new(),
            titles: soon_list.into_iter().map(|entry| entry.id).collect(),
        });
    }

    (sections, section_whys)
}

fn build_picks(input: &Input, summary: &WatchSummary, ctx: &ScoringContext) -> Vec<TitleId> {
    let limit = input.config.rows.picks_size;
    let mut pool: Vec<PickPoolEntry<'_>> = ctx
        .scored
        .values()
        .filter(|scored| personal_rejection_reason(&scored.id, input, summary, ctx, true).is_none())
        .filter_map(|scored| {
            let facts = input.titles.get(&scored.id)?;
            Some(PickPoolEntry {
                id: &scored.id,
                score: scored.score,
                rating: scored.weighted_rating,
                popularity: clean_non_neg(facts.popularity),
            })
        })
        .collect();
    if summary.active_seeds.is_empty() {
        pool.sort_by(|one, other| {
            other
                .rating
                .total_cmp(&one.rating)
                .then_with(|| other.popularity.total_cmp(&one.popularity))
                .then_with(|| one.id.cmp(other.id))
        });
    } else {
        pool.sort_by(|one, other| {
            other
                .score
                .total_cmp(&one.score)
                .then_with(|| one.id.cmp(other.id))
        });
    }
    let mut picks = Vec::new();
    let mut cols: BTreeMap<u64, usize> = BTreeMap::new();
    let mut last_col: Option<u64> = None;
    for entry in pool {
        if picks.len() >= limit {
            break;
        }
        let col = input
            .titles
            .get(entry.id)
            .and_then(|facts| facts.collection);
        if let Some(col_id) = col {
            if last_col == Some(col_id)
                || cols.get(&col_id).copied().unwrap_or(0)
                    >= input.config.rows.max_per_collection_per_page
            {
                continue;
            }
            *cols.entry(col_id).or_default() += 1;
        }
        last_col = col;
        picks.push(entry.id.clone());
    }
    picks
}

pub(crate) fn assemble(input: &Input, summary: WatchSummary) -> Output {
    let ctx = score_all(input, &summary);
    let mut state = PageState::new();

    // Row 0: Continue Watching (always directly under hero when non-empty; exempt from page dedupe).
    if !summary.continue_items.is_empty() {
        let cw_placed: Vec<PlacedWhy> = summary
            .continue_items
            .iter()
            .map(|item| PlacedWhy {
                id: item.id.clone(),
                name: title_name(input, &item.id),
                is_filler: false,
                score: item.cw_score,
                support: item.recency_part,
                quality: item.sweet_spot_part,
                weighted_rating: 0.0,
                freshness: item.binge_part,
                popularity: 0.0,
                multipliers: if item.is_new {
                    vec![ModifierWhy {
                        name: "new_episodes".to_owned(),
                        factor: 1.0,
                        note: Some(format!("idle {:.1}d from air date", item.idle_days)),
                    }]
                } else {
                    Vec::new()
                },
                jitter: 1.0,
                sources: Vec::new(),
            })
            .collect();
        let cw_rejected: Vec<RejectedWhy> = summary
            .stale_continue_items
            .iter()
            .map(|item| RejectedWhy {
                id: item.id.clone(),
                name: title_name(input, &item.id),
                score: item.cw_score,
                reason: "cw_idle_moved_to_started".to_owned(),
            })
            .collect();
        state.row_whys.push(RowWhy {
            id: "continue".to_owned(),
            key: RowKey::ContinueWatching,
            placed: cw_placed,
            rejected: cw_rejected,
        });
        state.rows.push(OutputRow {
            id: "continue".to_owned(),
            key: RowKey::ContinueWatching,
            because: None,
            country: None,
            values: BTreeMap::new(),
            titles: summary
                .continue_items
                .iter()
                .map(|item| item.id.clone())
                .collect(),
        });
        let cw_items: Vec<RowItem> = summary
            .all_continue_items
            .iter()
            .map(|item| RowItem {
                id: item.id.clone(),
                is_filler: false,
                row_score: item.cw_score,
                top_seed: None,
                extra_mult: None,
            })
            .collect();
        state.row_pools.insert(
            "continue".to_owned(),
            ExtendedPool::Linear {
                picked_items: cw_items
                    .iter()
                    .take(summary.continue_items.len())
                    .cloned()
                    .collect(),
                candidates: cw_items,
                apply_seed_cap: false,
                skip_page_placed: false,
            },
        );
    }

    // Remaining home rows in exact display order (capped at `max_rows_after_continue` = 18):
    // for_you, which_liked (<5 seeds), 1st because, top10, film_tonight, series_to_start,
    // 2nd because (>=4 seeds), popular, 1st liked genre, new, which_liked (>=5 seeds),
    // 1st untried genre, from_country, short_films, 3rd because (>=8 seeds), 2nd liked genre,
    // true_story, 2nd untried genre, short_series, classics.
    let qualifying_count = summary.all_qualifying_seeds.len();
    let rows_cfg = &input.config.rows;
    let shelves_cfg = &input.config.shelves;
    let early_asking = qualifying_count < input.config.asking.early_max_seeds;
    let max_because = if qualifying_count >= rows_cfg.because_third_row_min_seeds {
        rows_cfg.because_max_rows.min(3)
    } else if qualifying_count >= rows_cfg.because_second_row_min_seeds {
        rows_cfg.because_max_rows.min(2)
    } else {
        rows_cfg.because_max_rows.min(1)
    };
    let liked = liked_genres(
        &summary.all_qualifying_seeds,
        &summary.watched_genres,
        &input.titles,
        shelves_cfg.liked_genre_count,
    );
    let untried = untried_genres(
        &input.profile_id,
        ctx.today,
        &summary.watched_genres,
        &liked,
        shelves_cfg.untried_genre_count,
        shelves_cfg.untried_genre_rotate_days,
    );

    let find_shelf_by_key =
        |key: RowKey| -> Option<&Shelf> { input.shelves.iter().find(|shelf| shelf.key == key) };
    let find_genre_shelf = |genre: &str| -> Option<&Shelf> {
        input.shelves.iter().find(|shelf| {
            shelf.key == RowKey::Genre
                && shelf.values.get("genre").map(String::as_str) == Some(genre)
        })
    };

    let mut because_cursor = 0_usize;
    let mut because_placed = 0_usize;

    // 1. for_you
    if state.can_add_row(input) {
        build_for_you(input, &summary, &ctx, &mut state);
    }
    // 2. which_liked (while fewer than 5 counting titles)
    if early_asking {
        build_which_liked(input, &summary, &ctx, &mut state);
    }
    // 3. first because-...
    if because_placed < max_because
        && build_next_because_row(&mut because_cursor, input, &summary, &ctx, &mut state)
    {
        because_placed += 1;
    }
    // 4. top10
    build_top10(input, &ctx, &mut state);
    // 5. film_tonight
    if state.can_add_row(input) {
        build_film_tonight(input, &summary, &ctx, &mut state);
    }
    // 6. series_to_start
    if state.can_add_row(input) {
        build_series_to_start(input, &summary, &ctx, &mut state);
    }
    // 7. second because-...
    if because_placed < max_because
        && build_next_because_row(&mut because_cursor, input, &summary, &ctx, &mut state)
    {
        because_placed += 1;
    }
    // 8. popular
    if state.can_add_row(input) {
        build_popular(input, &summary, &ctx, &mut state);
    }
    // 9. first liked genre
    if let Some(genre) = liked.first()
        && let Some(shelf) = find_genre_shelf(genre)
    {
        build_shelf(shelf, input, &summary, &ctx, &mut state);
    }
    // 10. new
    if let Some(shelf) = find_shelf_by_key(RowKey::NewAtHome) {
        build_shelf(shelf, input, &summary, &ctx, &mut state);
    }
    // 11. which_liked (when >= 5 counting titles)
    if !early_asking {
        build_which_liked(input, &summary, &ctx, &mut state);
    }
    // 12. first untried genre
    if let Some(genre) = untried.first()
        && let Some(shelf) = find_genre_shelf(genre)
    {
        build_shelf(shelf, input, &summary, &ctx, &mut state);
    }
    // 13. from_country
    if let Some(shelf) = find_shelf_by_key(RowKey::FromCountry) {
        build_shelf(shelf, input, &summary, &ctx, &mut state);
    }
    // 14. short_films
    if let Some(shelf) = find_shelf_by_key(RowKey::ShortFilms) {
        build_shelf(shelf, input, &summary, &ctx, &mut state);
    }
    // 15. third because-...
    if because_placed < max_because {
        build_next_because_row(&mut because_cursor, input, &summary, &ctx, &mut state);
    }
    // 16. second liked genre
    if let Some(genre) = liked.get(1)
        && let Some(shelf) = find_genre_shelf(genre)
    {
        build_shelf(shelf, input, &summary, &ctx, &mut state);
    }
    // 17. true_story
    if let Some(shelf) = find_shelf_by_key(RowKey::TrueStory) {
        build_shelf(shelf, input, &summary, &ctx, &mut state);
    }
    // 18. second untried genre
    if let Some(genre) = untried.get(1)
        && let Some(shelf) = find_genre_shelf(genre)
    {
        build_shelf(shelf, input, &summary, &ctx, &mut state);
    }
    // 19. short_series
    if let Some(shelf) = find_shelf_by_key(RowKey::ShortSeries) {
        build_shelf(shelf, input, &summary, &ctx, &mut state);
    }
    // 20. classics
    if let Some(shelf) = find_shelf_by_key(RowKey::Classics) {
        build_shelf(shelf, input, &summary, &ctx, &mut state);
    }

    // Record why any passed horror shelf was not shown to a non-horror watcher.
    if !summary.watched_genres.contains("horror") {
        for shelf in &input.shelves {
            if shelf.key == RowKey::Genre
                && shelf.values.get("genre").map(String::as_str) == Some("horror")
                && !state.skipped_rows.iter().any(|row| row.id == shelf.id)
            {
                state.skipped_rows.push(SkippedRowWhy {
                    id: shelf.id.clone(),
                    key: shelf.key,
                    reason: "horror_not_watched".to_owned(),
                });
            }
        }
    }

    let extended_rows = build_extended_rows(&state, input);

    let (hero, hero_why) = choose_hero(input, &summary, &ctx, &state.rows);
    let featured = match &hero {
        Some(chosen) if chosen.from == HeroFrom::Pick => vec![chosen.id.clone()],
        _ => Vec::new(),
    };
    let (saved_sections, saved_section_whys) = build_saved_sections(input, &summary, &ctx);
    let picks = build_picks(input, &summary, &ctx);

    let why = WhyReport {
        profile: input.profile_id.clone(),
        date: input.today.clone(),
        active_seed_count: summary.active_seeds.len(),
        quality_mean_c: ctx.quality_mean_c,
        config: input.config.clone(),
        seeds: summary.active_seeds.clone(),
        ignored_history: summary.ignored_history,
        hero: hero_why,
        rows: state.row_whys,
        skipped_rows: state.skipped_rows,
        saved_sections: saved_section_whys,
    };

    Output {
        hero,
        featured,
        rows: state.rows,
        extended_rows,
        continue_items: summary.continue_items,
        saved_sections,
        started_places: summary.started_places,
        picks,
        active_seeds: summary.active_seeds,
        why,
    }
}

/// Extends every committed home row up to `ROW_EXTENDED_MAX` (120) without ever changing the
/// home row prefix `0..row.titles.len()`.
fn build_extended_rows(state: &PageState, input: &Input) -> BTreeMap<String, Vec<TitleId>> {
    let rows_cfg = &input.config.rows;
    let mut out = BTreeMap::new();
    for row in &state.rows {
        let mut extended = row.titles.clone();
        let mut row_seen: BTreeSet<TitleId> = extended.iter().cloned().collect();
        let mut init_row_cols: BTreeMap<u64, usize> = BTreeMap::new();
        for id in &extended {
            if let Some(col_id) = input.titles.get(id).and_then(|facts| facts.collection) {
                *init_row_cols.entry(col_id).or_default() += 1;
            }
        }
        let mut row_cols = init_row_cols.clone();

        let fits_caps = |id: &TitleId,
                         row_seen: &BTreeSet<TitleId>,
                         row_cols: &BTreeMap<u64, usize>,
                         skip_page_placed: bool|
         -> bool {
            if row_seen.contains(id) {
                return false;
            }
            if skip_page_placed && state.placed_on_page.contains(id) {
                return false;
            }
            if let Some(col_id) = input.titles.get(id).and_then(|facts| facts.collection) {
                let in_row = row_cols.get(&col_id).copied().unwrap_or(0);
                if in_row >= rows_cfg.max_per_collection_per_row {
                    return false;
                }
                let on_other_rows = state
                    .page_collections
                    .get(&col_id)
                    .copied()
                    .unwrap_or(0)
                    .saturating_sub(init_row_cols.get(&col_id).copied().unwrap_or(0));
                if on_other_rows + in_row >= rows_cfg.max_per_collection_per_page {
                    return false;
                }
            }
            true
        };

        match state.row_pools.get(&row.id) {
            Some(ExtendedPool::Linear {
                picked_items,
                candidates,
                apply_seed_cap,
                skip_page_placed,
            }) => {
                let cap_slots = rows_cfg.director_cap_slots;
                let max_per_dir = rows_cfg.max_per_director_in_first_slots;
                let mut seed_counts: BTreeMap<TitleId, usize> = BTreeMap::new();
                let mut dir_counts: BTreeMap<String, usize> = BTreeMap::new();
                for (idx, item) in picked_items.iter().enumerate() {
                    if let Some(seed) = &item.top_seed {
                        *seed_counts.entry(seed.clone()).or_default() += 1;
                    }
                    if idx < cap_slots {
                        let dirs = normalized_directors(input, &item.id);
                        record_directors(&dirs, &mut dir_counts);
                    }
                }
                let mut remaining: Vec<&RowItem> = candidates
                    .iter()
                    .filter(|cand| fits_caps(&cand.id, &row_seen, &row_cols, *skip_page_placed))
                    .collect();
                while extended.len() < ROW_EXTENDED_MAX {
                    let cap = max_allowed_for_seed(extended.len() + 1, rows_cfg.max_seed_share);
                    let mut chosen_pos = None;
                    for (idx, cand) in remaining.iter().enumerate() {
                        if !fits_caps(&cand.id, &row_seen, &row_cols, *skip_page_placed) {
                            continue;
                        }
                        if *apply_seed_cap
                            && let Some(seed) = &cand.top_seed
                            && seed_counts.get(seed).copied().unwrap_or(0) >= cap
                        {
                            continue;
                        }
                        if extended.len() < cap_slots {
                            let dirs = normalized_directors(input, &cand.id);
                            if !dirs.is_empty()
                                && exceeds_director_cap(&dirs, &dir_counts, max_per_dir)
                            {
                                continue;
                            }
                        }
                        chosen_pos = Some(idx);
                        break;
                    }
                    let Some(pos) = chosen_pos else {
                        break;
                    };
                    let cand = remaining.remove(pos);
                    row_seen.insert(cand.id.clone());
                    if let Some(col_id) = input
                        .titles
                        .get(&cand.id)
                        .and_then(|facts| facts.collection)
                    {
                        *row_cols.entry(col_id).or_default() += 1;
                    }
                    if let Some(seed) = &cand.top_seed {
                        *seed_counts.entry(seed.clone()).or_default() += 1;
                    }
                    if extended.len() < cap_slots {
                        let dirs = normalized_directors(input, &cand.id);
                        record_directors(&dirs, &mut dir_counts);
                    }
                    extended.push(cand.id.clone());
                }
            }
            Some(ExtendedPool::FewSeeds {
                personal,
                general,
                personal_count,
                general_count,
            }) => {
                let mut personal_q = personal.clone();
                let mut general_q = general.clone();
                let mut p_count = *personal_count;
                let mut g_count = *general_count;
                let general_max = ROW_EXTENDED_MAX
                    - max_allowed_for_seed(ROW_EXTENDED_MAX, rows_cfg.few_seeds_personal_share);
                let take_next = |queue: &mut VecDeque<RowItem>,
                                 row_seen: &mut BTreeSet<TitleId>,
                                 row_cols: &mut BTreeMap<u64, usize>|
                 -> Option<TitleId> {
                    while let Some(cand) = queue.pop_front() {
                        if !fits_caps(&cand.id, row_seen, row_cols, true) {
                            continue;
                        }
                        row_seen.insert(cand.id.clone());
                        if let Some(col_id) = input
                            .titles
                            .get(&cand.id)
                            .and_then(|facts| facts.collection)
                        {
                            *row_cols.entry(col_id).or_default() += 1;
                        }
                        return Some(cand.id);
                    }
                    None
                };
                while extended.len() < ROW_EXTENDED_MAX {
                    let slot_idx = extended.len();
                    let want_personal = (p_count as f64)
                        < ((slot_idx + 1) as f64) * rows_cfg.few_seeds_personal_share - 1e-9;
                    let chosen = if want_personal {
                        take_next(&mut personal_q, &mut row_seen, &mut row_cols)
                            .inspect(|_| p_count += 1)
                            .or_else(|| {
                                take_next(&mut general_q, &mut row_seen, &mut row_cols)
                                    .inspect(|_| g_count += 1)
                            })
                    } else if g_count < general_max {
                        take_next(&mut general_q, &mut row_seen, &mut row_cols)
                            .inspect(|_| g_count += 1)
                            .or_else(|| {
                                take_next(&mut personal_q, &mut row_seen, &mut row_cols)
                                    .inspect(|_| p_count += 1)
                            })
                    } else {
                        take_next(&mut personal_q, &mut row_seen, &mut row_cols)
                            .inspect(|_| p_count += 1)
                            .or_else(|| {
                                take_next(&mut general_q, &mut row_seen, &mut row_cols)
                                    .inspect(|_| g_count += 1)
                            })
                    };
                    match chosen {
                        Some(id) => extended.push(id),
                        None => break,
                    }
                }
            }
            None => {}
        }
        extended.truncate(ROW_EXTENDED_MAX);
        out.insert(row.id.clone(), extended);
    }
    out
}
