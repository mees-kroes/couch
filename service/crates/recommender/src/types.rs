//! Pure data types for the v1 recommender. No I/O, no clock, no external services.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::config::RecommenderConfig;

pub const DAY_MS: i64 = 86_400_000;
pub const MINUTE_MS: u64 = 60_000;

/// Treats non-finite or negative numbers from TMDB as missing (`0.0`).
pub(crate) fn clean_non_neg(val: f64) -> f64 {
    if val.is_finite() && val >= 0.0 {
        val
    } else {
        0.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Movie,
    Series,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::Series => "series",
        }
    }
}

/// Full title identifier: `movie-<id>`, `series-<id>`, or `aio-<hex>`.
/// Always carries both kind and id for TMDB titles so movies and series never collide.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TitleId(String);

impl TitleId {
    pub fn tmdb(kind: Kind, tmdb_id: u64) -> Self {
        Self(format!("{}-{tmdb_id}", kind.word()))
    }

    pub fn raw(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn tmdb_ref(&self) -> Option<(Kind, u64)> {
        let (prefix, rest) = self.0.split_once('-')?;
        let kind = match prefix {
            "movie" => Kind::Movie,
            "series" => Kind::Series,
            _ => return None,
        };
        let number = rest.parse().ok()?;
        Some((kind, number))
    }

    pub fn is_tmdb(&self) -> bool {
        self.tmdb_ref().is_some()
    }
}

impl std::fmt::Display for TitleId {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(&self.0)
    }
}

/// Gregorian calendar date (`YYYY-MM-DD`) using Howard Hinnant's civil-day formulas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    pub year: i32,
    pub month: u8,
    pub day: u8,
}

impl Date {
    pub fn parse(text: &str) -> Option<Self> {
        let trimmed = text.trim();
        let bytes = trimmed.as_bytes();
        if bytes.len() < 10 || bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
            return None;
        }
        let year: i32 = trimmed.get(0..4)?.parse().ok()?;
        let month: u8 = trimmed.get(5..7)?.parse().ok()?;
        let day: u8 = trimmed.get(8..10)?.parse().ok()?;
        if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
            return None;
        }
        Some(Self { year, month, day })
    }

    /// Days since 1970-01-01.
    pub fn epoch_days(self) -> i64 {
        let year = i64::from(self.year) - i64::from(self.month <= 2);
        let era = year.div_euclid(400);
        let yoe = year - era * 400;
        let month_adj = if self.month > 2 {
            i64::from(self.month) - 3
        } else {
            i64::from(self.month) + 9
        };
        let doy = (153 * month_adj + 2) / 5 + i64::from(self.day) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    pub fn from_epoch_days(days: i64) -> Self {
        let shifted = days + 719_468;
        let era = shifted.div_euclid(146_097);
        let doe = shifted - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
        let mut year = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let month_part = (5 * doy + 2) / 153;
        let day = doy - (153 * month_part + 2) / 5 + 1;
        let month = if month_part < 10 {
            month_part + 3
        } else {
            month_part - 9
        };
        if month <= 2 {
            year += 1;
        }
        let year_i32 = i32::try_from(year).unwrap_or(1970);
        let month_u8 = u8::try_from(month).unwrap_or(1);
        let day_u8 = u8::try_from(day).unwrap_or(1);
        Self {
            year: year_i32,
            month: month_u8,
            day: day_u8,
        }
    }

    pub fn from_unix_ms(ms: i64) -> Self {
        Self::from_epoch_days(ms.div_euclid(DAY_MS))
    }

    pub fn to_unix_ms(self) -> i64 {
        self.epoch_days().saturating_mul(DAY_MS)
    }

    pub fn days_since(self, earlier: Self) -> i64 {
        self.epoch_days() - earlier.epoch_days()
    }

    pub fn subtract_days(self, days: i64) -> Self {
        Self::from_epoch_days(self.epoch_days() - days)
    }

    pub fn subtract_months(self, months: u32) -> Self {
        let total = i64::from(self.year) * 12 + i64::from(self.month - 1) - i64::from(months);
        let year = i32::try_from(total.div_euclid(12)).unwrap_or(1970);
        let month = u8::try_from(total.rem_euclid(12) + 1).unwrap_or(1);
        let day = self.day.min(days_in_month(year, month));
        Self { year, month, day }
    }

    pub fn to_iso(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeasonInfo {
    pub number: u32,
    /// Episodes that have aired up to `today`.
    pub aired_episodes: u32,
    /// Total planned episodes in this season (equals `aired_episodes` if not known separately).
    pub total_episodes: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpisodeAir {
    pub season: u32,
    pub episode: u32,
    pub air_date: Option<String>,
    pub minutes: Option<u32>,
}

/// Facts about a single title, gathered from TMDB (or the local title store).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TitleFacts {
    pub id: TitleId,
    pub kind: Kind,
    pub name: String,
    /// Primary release date (`YYYY-MM-DD`) for a movie, or first air date for a series.
    pub released: Option<String>,
    /// Earliest digital/physical/TV home release date for a movie, or first episode air date for a series.
    pub home_release: Option<String>,
    /// True once release dates / collection details were read for a movie.
    pub has_release_info: bool,
    /// TMDB status string (e.g. `"Released"`, `"Planned"`, `"Returning Series"`, `"Ended"`).
    pub status: Option<String>,
    pub minutes: Option<u32>,
    pub collection: Option<u64>,
    /// Canonical genre keys (mapped separately for movie vs TV TMDB ids).
    pub genres: Vec<String>,
    /// Movie directors or series creators (empty when unknown).
    #[serde(default)]
    pub directors: Vec<String>,
    pub vote_average: f64,
    pub vote_count: u32,
    pub popularity: f64,
    pub adult: bool,
    pub has_poster: bool,
    pub has_backdrop: bool,
    /// `Some(true)` if the profile's country has a flatrate/free/ads provider, `Some(false)` if
    /// providers were checked and none exist, `None` if providers have not been fetched yet.
    pub has_country_provider: Option<bool>,
    /// Regular seasons (`number >= 1`) that have started.
    pub seasons: Vec<SeasonInfo>,
    /// Ordered regular aired episodes when loaded, used for next-episode and `is_new` detection.
    pub aired_episodes: Vec<EpisodeAir>,
}

impl TitleFacts {
    /// Whether this title has been released: movie status Released & primary date <= today;
    /// series first air date <= today (status decides nothing for series).
    pub fn is_released(&self, today: Date) -> bool {
        match self.kind {
            Kind::Movie => {
                if let Some(status) = self.status.as_deref()
                    && !status.is_empty()
                    && !status.eq_ignore_ascii_case("Released")
                {
                    return false;
                }
                self.released
                    .as_deref()
                    .and_then(Date::parse)
                    .is_some_and(|date| date <= today)
            }
            Kind::Series => self
                .released
                .as_deref()
                .and_then(Date::parse)
                .is_some_and(|date| date <= today),
        }
    }

    /// Whether this title can be watched at home today (matching Couch's home release rule).
    pub fn is_out_at_home(&self, today: Date, fallback_months: u32) -> bool {
        if !self.is_released(today) {
            return false;
        }
        match self.kind {
            Kind::Series => true,
            Kind::Movie => {
                if !self.has_release_info || !self.id.is_tmdb() {
                    return true;
                }
                if self
                    .home_release
                    .as_deref()
                    .and_then(Date::parse)
                    .is_some_and(|date| date <= today)
                {
                    return true;
                }
                let fallback_cutoff = today.subtract_months(fallback_months);
                self.released
                    .as_deref()
                    .and_then(Date::parse)
                    .is_some_and(|date| date < fallback_cutoff)
            }
        }
    }

    /// The earliest known future date (`YYYY-MM-DD`) when this title comes out, if not out yet.
    pub fn upcoming_date(&self, today: Date) -> Option<Date> {
        let future = |raw: Option<&str>| raw.and_then(Date::parse).filter(|date| *date > today);
        match self.kind {
            Kind::Series => future(self.released.as_deref()),
            Kind::Movie => {
                future(self.home_release.as_deref()).or_else(|| future(self.released.as_deref()))
            }
        }
    }
}

/// Maximum titles kept per extended row for `GET /api/row/{key}` paging.
pub const ROW_EXTENDED_MAX: usize = 120;

/// One movie watch record (merged from history and resume).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WatchMovie {
    pub title: TitleId,
    pub is_finished: bool,
    pub play_count: u32,
    pub position_ms: u64,
    pub duration_ms: u64,
    /// Progress fraction `0.0..=1.0`.
    pub at: f64,
    pub last_ms: i64,
}

/// One episode watch record (merged from history and resume).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WatchEpisode {
    pub title: TitleId,
    pub season: u32,
    pub episode: u32,
    pub is_finished: bool,
    pub play_count: u32,
    pub position_ms: u64,
    pub duration_ms: u64,
    /// Progress fraction `0.0..=1.0`.
    pub at: f64,
    pub last_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedItem {
    pub title: TitleId,
    pub saved_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedPlay {
    pub title: TitleId,
    pub count: u32,
    pub last_failed_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeroShown {
    pub title: TitleId,
    /// `YYYY-MM-DD`
    pub day: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeedListEntry {
    pub id: TitleId,
    /// 1-based rank in TMDB's list (1..=40).
    pub rank: usize,
    /// True when this item came from `/similar` fallback rather than `/recommendations`.
    pub from_similar: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenElsewhere {
    pub title: TitleId,
    pub seen_at_ms: i64,
    pub episodes: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskingShown {
    pub title: TitleId,
    /// `YYYY-MM-DD`
    pub day: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shelf {
    pub id: String,
    pub key: RowKey,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, String>,
    pub titles: Vec<TitleId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChartList {
    pub list: String,
    pub country: String,
    pub titles: Vec<TitleId>,
}

/// Complete, pure input to `recommend()`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Input {
    pub profile_id: String,
    pub country: String,
    /// `YYYY-MM-DD` (UTC)
    pub today: String,
    pub now_ms: i64,
    pub config: RecommenderConfig,
    pub movies: Vec<WatchMovie>,
    pub episodes: Vec<WatchEpisode>,
    /// Titles marked as watched elsewhere ("I saw this somewhere else and liked it").
    #[serde(default)]
    pub seen_elsewhere: Vec<SeenElsewhere>,
    pub saved: Vec<SavedItem>,
    pub dismissed_continue: BTreeMap<TitleId, i64>,
    /// Disliked titles (`title_id -> disliked_at_ms`), excluded from all suggestions and seeds while
    /// staying in Continue watching, Saved, Search, title page, and history.
    #[serde(default)]
    pub disliked: BTreeMap<TitleId, i64>,
    pub failed_plays: Vec<FailedPlay>,
    /// Heroes shown strictly before `today` (within cooldown window).
    pub recent_heroes: Vec<HeroShown>,
    pub titles: BTreeMap<TitleId, TitleFacts>,
    /// TMDB `/recommendations` (plus `/similar` fallback) per seed.
    pub seed_lists: BTreeMap<TitleId, Vec<SeedListEntry>>,
    /// TMDB `/collection/{id}` parts in chronological release order.
    pub collections: BTreeMap<u64, Vec<TitleId>>,
    /// Non-personal pool (trending/week + country streaming discover), in pool order.
    pub popular_pool: Vec<TitleId>,
    /// TMDB Discover movie fillers using the profile's top movie genres.
    pub movie_fillers: Vec<TitleId>,
    /// TMDB Discover series fillers using the profile's top TV genres.
    pub series_fillers: Vec<TitleId>,
    /// General (non-genre-filtered) movie filler fallback, used only after `movie_fillers` is
    /// exhausted or when the profile has no top movie genres.
    #[serde(default)]
    pub movie_general_fillers: Vec<TitleId>,
    /// General (non-genre-filtered) series filler fallback, used only after `series_fillers` is
    /// exhausted or when the profile has no top series genres.
    #[serde(default)]
    pub series_general_fillers: Vec<TitleId>,
    /// Non-seed TMDB Discover shelves (`new`, `genre`, `from_country`, `short_films`,
    /// `short_series`, `true_story`, `classics`).
    #[serde(default)]
    pub shelves: Vec<Shelf>,
    /// Most-voted global movies & series pool for `which_liked`.
    #[serde(default)]
    pub asking_pool: Vec<TitleId>,
    /// Most-voted movies & series from the profile's country (in its main language) for `which_liked`.
    #[serde(default)]
    pub asking_country_pool: Vec<TitleId>,
    /// Prior days on which titles were shown in `which_liked`.
    #[serde(default)]
    pub asking_shown: Vec<AskingShown>,
    /// When set (same-day rebuild after a tick), keep the existing `which_liked` cards intact so
    /// the ticked card stays visible until the next day or a full rebuild.
    #[serde(default)]
    pub keep_which_liked: Option<Vec<TitleId>>,
    /// Weekly country chart list (e.g. Netflix Top 10, films and series interleaved).
    #[serde(default)]
    pub chart_list: Option<ChartList>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HeroFrom {
    Continue,
    Pick,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hero {
    pub id: TitleId,
    pub from: HeroFrom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowKey {
    ContinueWatching,
    ForYou,
    BecauseYouWatched,
    MovieTonight,
    SeriesToStart,
    StreamingInCountry,
    NewAtHome,
    Genre,
    FromCountry,
    ShortFilms,
    ShortSeries,
    TrueStory,
    Classics,
    WhichLiked,
    TopInCountry,
    ListStarted,
    ListMovies,
    ListSeries,
    ListSoon,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputRow {
    pub id: String,
    pub key: RowKey,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub because: Option<BecauseSeed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, String>,
    pub titles: Vec<TitleId>,
}

/// Genre shelves chosen for a profile: liked genres and untried genres.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShelfGenres {
    pub liked: Vec<String>,
    pub untried: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BecauseSeed {
    pub id: TitleId,
    pub title: String,
}

/// Active or stale Continue Watching entry with resolved resume/next-episode state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContinueItem {
    pub id: TitleId,
    /// `0` for movies.
    pub season: u32,
    /// `0` for movies.
    pub episode: u32,
    /// Progress `0.0..=1.0` (`0.0` for next episode).
    pub at: f64,
    pub is_next_episode: bool,
    /// True when a series returned to Continue Watching because new episodes came out.
    pub is_new: bool,
    /// Timestamp used for idle time & ordering (air date when `is_new`, else last watch).
    pub effective_ms: i64,
    /// Actual last user watch activity timestamp.
    pub last_touch_ms: i64,
    pub idle_days: f64,
    pub cw_score: f64,
    pub recency_part: f64,
    pub sweet_spot_part: f64,
    pub binge_part: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeedResult {
    pub id: TitleId,
    pub name: String,
    pub kind: Kind,
    pub is_saved_only: bool,
    pub table_weight: f64,
    pub final_weight: f64,
    pub last_ms: i64,
    pub days_since_watch: f64,
    pub detail: String,
    pub modifiers: Vec<ModifierWhy>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModifierWhy {
    pub name: String,
    pub factor: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IgnoredWhy {
    pub id: TitleId,
    pub name: String,
    pub reason: String,
    pub table_weight: f64,
    pub final_weight: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeedSourceWhy {
    pub seed_id: TitleId,
    pub seed_name: String,
    pub rank: usize,
    pub source: String,
    pub contribution: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlacedWhy {
    pub id: TitleId,
    pub name: String,
    pub is_filler: bool,
    pub score: f64,
    #[serde(rename = "s")]
    pub support: f64,
    #[serde(rename = "q")]
    pub quality: f64,
    #[serde(rename = "wr")]
    pub weighted_rating: f64,
    #[serde(rename = "f")]
    pub freshness: f64,
    #[serde(rename = "p")]
    pub popularity: f64,
    pub multipliers: Vec<ModifierWhy>,
    pub jitter: f64,
    pub sources: Vec<SeedSourceWhy>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RejectedWhy {
    pub id: TitleId,
    pub name: String,
    pub score: f64,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RowWhy {
    pub id: String,
    pub key: RowKey,
    pub placed: Vec<PlacedWhy>,
    pub rejected: Vec<RejectedWhy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedRowWhy {
    pub id: String,
    pub key: RowKey,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeroWhy {
    pub chosen: Option<Hero>,
    pub name: Option<String>,
    pub rule: String,
    pub rejected: Vec<RejectedWhy>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedSectionWhy {
    pub id: String,
    pub key: RowKey,
    pub titles: Vec<SavedTitleWhy>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedTitleWhy {
    pub id: TitleId,
    pub name: String,
    pub score: f64,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WhyReport {
    pub profile: String,
    pub date: String,
    pub active_seed_count: usize,
    pub quality_mean_c: f64,
    pub config: RecommenderConfig,
    pub seeds: Vec<SeedResult>,
    pub ignored_history: Vec<IgnoredWhy>,
    pub hero: HeroWhy,
    pub rows: Vec<RowWhy>,
    pub skipped_rows: Vec<SkippedRowWhy>,
    pub saved_sections: Vec<SavedSectionWhy>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Output {
    pub hero: Option<Hero>,
    /// Legacy field for older apps: hero id when hero is a pick, else empty.
    pub featured: Vec<TitleId>,
    pub rows: Vec<OutputRow>,
    /// Full ordered id lists (up to `ROW_EXTENDED_MAX`) per home row id for `GET /api/row/{key}`.
    /// Every entry begins with the exact `titles` slice of its matching row in `rows`.
    #[serde(default)]
    pub extended_rows: BTreeMap<String, Vec<TitleId>>,
    pub continue_items: Vec<ContinueItem>,
    pub saved_sections: Vec<OutputRow>,
    /// Resolved real-start place info for titles in `continue` and `list_started`.
    pub started_places: BTreeMap<TitleId, ContinueItem>,
    pub picks: Vec<TitleId>,
    pub active_seeds: Vec<SeedResult>,
    pub why: WhyReport,
}

/// One entry in `GET /api/history`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: TitleId,
    pub watched_at: i64,
    pub is_watched: bool,
    pub is_disliked: bool,
    pub at: Option<f64>,
    pub episodes: Option<u32>,
    pub last: Option<LastEpisode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastEpisode {
    pub season: u32,
    pub episode: u32,
}
