//! Pure, deterministic v1 recommender for Couch.
//! No I/O, no clock, no external services, no AIOStreams knowledge.
pub mod config;
pub mod genres;
mod page;
mod score;
mod seeds;
mod toml;
pub mod types;

pub use config::{CinemaOnly, DEFAULT_TOML, RecommenderConfig};
pub use types::*;

/// Evaluates all watch/saved history and returns `(active_seeds, ignored_history)`.
pub fn compute_seeds(input: &Input) -> (Vec<SeedResult>, Vec<IgnoredWhy>) {
    let summary = seeds::summarize_watch(input);
    (summary.active_seeds, summary.ignored_history)
}

/// First-pass ranking on lightweight TMDB list entries (no full details yet).
/// Returns at most `input.config.candidates.details_fetch_limit` candidate ids to fetch details for.
pub fn first_pass_candidates(input: &Input) -> Vec<TitleId> {
    let summary = seeds::summarize_watch(input);
    score::first_pass_candidates(input, &summary)
}

/// Candidate ids from shelves, `which_liked` pools, and the chart that need full TMDB details.
pub fn shelf_details_candidates(input: &Input) -> Vec<TitleId> {
    let summary = seeds::summarize_watch(input);
    score::shelf_details_candidates(input, &summary)
}

/// Liked and untried broad genre keys selected for a profile's genre shelves on `input.today`.
pub fn shelf_genres(input: &Input) -> ShelfGenres {
    let summary = seeds::summarize_watch(input);
    let today = Date::parse(&input.today).unwrap_or_else(|| Date::from_unix_ms(input.now_ms));
    let cfg = &input.config.shelves;
    let liked = genres::liked_genres(
        &summary.all_qualifying_seeds,
        &summary.watched_genres,
        &input.titles,
        cfg.liked_genre_count,
    );
    let untried = genres::untried_genres(
        &input.profile_id,
        today,
        &summary.watched_genres,
        &liked,
        cfg.untried_genre_count,
        cfg.untried_genre_rotate_days,
    );
    ShelfGenres { liked, untried }
}

/// Builds the full home page, watchlist sections, picks, and debug `why` report.
pub fn recommend(input: &Input) -> Output {
    let summary = seeds::summarize_watch(input);
    page::assemble(input, summary)
}

/// Builds the profile's watch history (finished or really started, latest first).
pub fn history(input: &Input) -> Vec<HistoryEntry> {
    seeds::build_history(input)
}

/// True when a watch position counts as a real start (`>= min(10 min, 40% of runtime)` or finished).
pub fn is_real_start(
    position_ms: u64,
    duration_ms: u64,
    at: f64,
    minutes: Option<u32>,
    is_finished: bool,
    cfg: &RecommenderConfig,
) -> bool {
    seeds::is_real_start(position_ms, duration_ms, at, minutes, is_finished, cfg)
}

/// True when a movie counts as finished (`played`, or `>= 90%`, or `>= 95%` when runtime < 60m).
pub fn is_movie_finished(
    movie: &WatchMovie,
    minutes: Option<u32>,
    cfg: &RecommenderConfig,
) -> bool {
    seeds::is_movie_finished(movie, minutes, cfg)
}
