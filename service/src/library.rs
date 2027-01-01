//! Fetches what the pages need and keeps it in the cache: titles, episodes, lists, and what each profile
//! watched. Every step can fail without harm, because the last good copy stays.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{
    aio::{Aio, HistoryRow, HouseholdKey, Item, Profile},
    chart::{CardChart, Chart},
    config::{Config, GuideClock, Household},
    direct_words::DirectWords,
    error::{SourceError, StoreError, StoreResult},
    fetch::{in_parallel, locked},
    find::{Catalog, MIN_PERSON_VOTES, SortOrder, WordId},
    genre,
    intros::Intros,
    keep::Keep,
    live::{self, LiveGuide, Programme},
    live_index::{HouseholdLiveIndex, StoredLiveLineup},
    log::note,
    names::Names,
    ratings::Ratings,
    rows::{Great, RowName, RowPlan},
    settings::Settings,
    store::{Dated, LIVE_NUMBER_HOLD_DAYS, LiveLogoEntry, Store, now_ms},
    taste::{Seen, Started, Watch},
    title::{
        Art, Episode, EpisodeText, Kind, Rating, Season, Show, TICKS_PER_MINUTE, Title, TitleId,
        is_item_id, shorten,
    },
    tmdb::{
        Discover, ENGLISH, EPISODE_CHARS_MAX, Found, KeyTrouble, Language, SearchMultiTitle, Tmdb,
        TmdbHit, TmdbKey, WordDiscoverHit,
    },
    tv_guides::TvGuides,
};

const HOUR_MS: i64 = 3_600_000;
pub const DAY_MS: i64 = 24 * HOUR_MS;
const LINK_MS: i64 = 60 * DAY_MS;
const SHOW_MS: i64 = 12 * HOUR_MS;
const SIMILAR_MS: i64 = 14 * DAY_MS;
const GENRE_LIST_MS: i64 = 7 * DAY_MS;
const WORD_LIST_MS: i64 = 7 * DAY_MS;
const PERSON_LIST_MS: i64 = 30 * DAY_MS;
const STREAMING_MS: i64 = 12 * HOUR_MS;
const CATALOGUES_MS: i64 = 6 * HOUR_MS;
const SEARCH_MS: i64 = DAY_MS;
const WORD_DISCOVER_PAGES: u32 = 2;
const WORD_MOVIE_VOTES_MIN: u32 = 50;
const WORD_SERIES_VOTES_MIN: u32 = 10;
const WORD_CHANNEL_COUNTRY_VOTES_MIN: u32 = 5;
const GENRE_TALK_ID: u16 = 10767;
const GENRE_NEWS_ID: u16 = 10763;
const LIVE_CHANNELS_MS: i64 = 6 * HOUR_MS;
const LIVE_CHANNELS_EVENTS_MS: i64 = 2 * HOUR_MS;
const LIVE_CHANNELS_EMPTY_MS: i64 = 30 * 60_000;
const LIVE_EMPTY_GRACE_MS: i64 = HOUR_MS;
const LIVE_GUIDE_MS: i64 = 15 * 60_000;
const LIVE_GUIDE_BACK_MS: i64 = 15 * 60_000;
const LIVE_GUIDE_AHEAD_MS: i64 = 4 * HOUR_MS;
const LIVE_GUIDE_MOST_WATCHED_MAX: usize = 20;
const LIVE_GUIDE_SOURCES_MAX: usize = 600;

const TMDB_THREADS: usize = 8;
const AIO_THREADS: usize = 2;
/// On a fresh cache, cap how many titles the quick first home page loads before returning.
const QUICK_SEEN_TITLES: usize = 24;
const QUICK_CANDIDATES_MAX: usize = 48;
const QUICK_SEEDS_MAX: usize = 5;
const WATCH_SHOWS_MAX: usize = 40;
/// How often what was watched is read again because somebody marked something in the middle of it.
const WATCH_READS_MAX: usize = 3;
const GREAT_VOTES_MIN: u32 = 100_000;
const GREATS_READ: u32 = 400;
const SEARCH_SHOWN: usize = 36;
const LANGUAGES: &str = "languages";
const NAME_CHARS_MAX: usize = 200;
/// A series that nobody went on with for a year is not in progress any more.
const NEXT_MS: i64 = 365 * DAY_MS;
const NEXT_MAX: usize = 30;

pub const WATCH: &str = "watch";
pub const TASTE: &str = "taste";
pub const ROWS: &str = "rows";
pub const ROW_BUILDS: &str = "row_builds";

/// How many recent extended row builds to keep per profile so scrolling survives background rebuilds.
const ROW_BUILDS_MAX: usize = 4;

/// Raised when row planning rules change so older stored rows renew in the background.
pub const ROWS_RULES: u32 = 8;

/// Full extended row id lists (up to `ROW_EXTENDED_MAX` per row) of one recommender build.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RowBuild {
    pub id: i64,
    pub rows: BTreeMap<String, Vec<TitleId>>,
}

/// Recent row builds kept next to `ROWS`, plus which build was last served on `/api/home`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RowBuilds {
    #[serde(default)]
    pub served_build: Option<i64>,
    #[serde(default)]
    pub builds: Vec<RowBuild>,
}

/// The rows and recommender decisions of one profile, as last made.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Rows {
    /// False for the first, quick version.
    pub is_complete: bool,
    /// Rules version that made these rows (`0` for rows stored before this field existed).
    #[serde(default)]
    pub rules: u32,
    /// Build identifier matching an entry in `ROW_BUILDS` (`0` for rows stored before this field existed).
    #[serde(default)]
    pub build_id: i64,
    /// UTC calendar day (`YYYY-MM-DD`, same day as daily jitter) for which these rows were built.
    #[serde(default)]
    pub built_day: String,
    /// Latest play timestamp (`watch` or `play_log`) included when these rows were built.
    #[serde(default)]
    pub last_play_ms: i64,
    #[serde(default)]
    pub hero: Option<recommender::Hero>,
    #[serde(default)]
    pub featured: Vec<TitleId>,
    pub rows: Vec<RowPlan>,
    #[serde(default)]
    pub saved_sections: Vec<RowPlan>,
    #[serde(default)]
    pub picks: Vec<TitleId>,
    #[serde(default)]
    pub continue_items: Vec<recommender::ContinueItem>,
    /// Where somebody is in everything they started or watch again: what a card says.
    #[serde(default)]
    pub started_places: BTreeMap<TitleId, recommender::ContinueItem>,
    #[serde(default)]
    pub why: Option<recommender::WhyReport>,
}

impl Rows {
    /// True only when rows are complete and were built with the current rules.
    pub fn is_current(&self) -> bool {
        self.is_complete && self.rules == ROWS_RULES
    }

    /// The UTC day for which these rows were built, falling back for older stored DB entries.
    pub fn built_day_or(&self, stored_at_ms: i64) -> String {
        if !self.built_day.is_empty() {
            self.built_day.clone()
        } else if let Some(why) = &self.why
            && !why.date.is_empty()
        {
            why.date.clone()
        } else {
            day_of(stored_at_ms)
        }
    }
}

/// Upstream or our own file.
#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error(transparent)]
    Source(#[from] SourceError),
    #[error(transparent)]
    Store(#[from] StoreError),
}

pub type LibraryResult<T> = Result<T, LibraryError>;

/// Cached list of hits for a word or sentence of words.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedWordList {
    pub hits: Vec<WordDiscoverHit>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub is_collection: bool,
    #[serde(default)]
    pub is_person: bool,
}

type LiveIndexMap = HashMap<String, Arc<HouseholdLiveIndex>>;
type LiveGateMap = HashMap<String, Arc<LiveHouseholdGate>>;
type ChannelNumberEntry = (String, crate::lineup::HeldNumber);
struct LogosAndNumbers {
    logos: Vec<LiveLogoEntry>,
    numbers: Vec<ChannelNumberEntry>,
}

struct SelectedGuideChannel {
    id: String,
    name: String,
    sources: Vec<String>,
}

#[derive(Default)]
struct LiveHouseholdGate {
    /// Serializes stored lineup reads/writes, index builds, and `live_indexes` swaps for one household.
    lock: Mutex<()>,
    channels_gen: AtomicU64,
    guide_gen: AtomicU64,
}

pub struct Library {
    pub store: Store,
    pub keep: Arc<Keep>,
    pub aio: Aio,
    pub tmdb: Tmdb,
    pub ratings: Ratings,
    pub intros: Intros,
    pub direct_words: DirectWords,
    pub chart: Chart,
    pub names: Names,
    pub households: Vec<Household>,
    pub country: String,
    pub default_language: String,
    pub guide_clock: GuideClock,
    pub recommender: recommender::RecommenderConfig,
    /// Shared per-country official TV lists, guides, and live picture configuration.
    pub tv_guides: Arc<TvGuides>,
    /// Per-household in-memory Live TV index (`Arc`, swapped as a whole on refresh, built once at start).
    live_indexes: Mutex<LiveIndexMap>,
    /// Per-household serialization lock and generations so a slow task never overwrites a newer lineup.
    live_gates: Mutex<LiveGateMap>,
    /// First clock moment a household holding channels received an empty or disabled Live TV reply.
    live_empty_since: Mutex<HashMap<String, i64>>,
    /// In-memory timestamp of the last 15-minute programme check when no AIO channels needed polling.
    live_guide_checked_at: Mutex<HashMap<String, i64>>,
    /// Leaf lock around local SQLite `ROWS` assembly + save so a background build never overwrites a newer watch update.
    rows_save_lock: Mutex<()>,
    /// What each household had as a key for TMDB when its settings could last be read.
    tmdb_keys: Mutex<HashMap<String, HouseholdKey>>,
    has_trailers: AtomicBool,
}

/// The one key that every household has, or why there is none.
fn shared_key(found: &[HouseholdKey]) -> Result<TmdbKey, KeyTrouble> {
    if found.contains(&HouseholdKey::Unread) {
        return Err(KeyTrouble::Unread);
    }
    match found {
        [HouseholdKey::Key(first), rest @ ..] => {
            if rest
                .iter()
                .all(|other| matches!(other, HouseholdKey::Key(key) if key == first))
            {
                Ok(first.clone())
            } else {
                Err(KeyTrouble::Differs)
            }
        }
        _ if found.iter().any(|one| matches!(one, HouseholdKey::Key(_))) => {
            Err(KeyTrouble::Differs)
        }
        _ => Err(KeyTrouble::Missing),
    }
}

/// `2026-12-29`, in UTC as TMDB's dates are.
pub fn day_of(at_ms: i64) -> String {
    let at = Timestamp::from_millisecond(at_ms).unwrap_or(Timestamp::UNIX_EPOCH);
    at.to_string().chars().take(10).collect()
}

fn ms_of(text: Option<&str>) -> i64 {
    text.and_then(|text| text.parse::<Timestamp>().ok())
        .map_or(0, Timestamp::as_millisecond)
}

fn whole_ms(at: Option<f64>) -> i64 {
    // Beyond the range of an i64 the cast stops at its end.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "times in milliseconds are whole"
    )]
    let ms = at.unwrap_or(0.0) as i64;
    ms
}

fn is_fresh<Body>(held: Option<&Dated<Body>>, age_max_ms: i64) -> bool {
    held.is_some_and(|held| now_ms() - held.at_ms < age_max_ms)
}

/// One of each list in turn, without doubles.
pub fn interleaved(lists: &[Vec<TitleId>]) -> Vec<TitleId> {
    let longest = lists.iter().map(Vec::len).max().unwrap_or(0);
    let mut held = HashSet::new();
    let mut mixed = Vec::new();
    for place in 0..longest {
        for list in lists {
            if let Some(id) = list.get(place)
                && held.insert(id.clone())
            {
                mixed.push(id.clone());
            }
        }
    }
    mixed
}

fn gone_name(id: &TitleId) -> String {
    format!("gone:{}", id.as_str())
}

fn genre_name(key: &str) -> String {
    format!("genre:{key}")
}

fn similar_name(household: &str, id: &TitleId) -> String {
    format!("similar:{household}:{}", id.as_str())
}

struct RefreshedInfo {
    ids: Vec<TitleId>,
    had_error: bool,
}

impl Library {
    pub fn new(config: &Config, store: Store, keep: Arc<Keep>) -> Self {
        let names = Names::open(&store, &config.country);
        let tv_guides = Arc::new(TvGuides::new(config.tv_guides.clone(), &store));
        let official_channels = tv_guides.channels_snapshot();
        let mut live_indexes = HashMap::new();
        for household in &config.households {
            let stored = store
                .live_lineup::<StoredLiveLineup>(&household.label)
                .ok()
                .flatten()
                .map(|dated| dated.body)
                .or_else(|| {
                    store
                        .live_tv::<live::LiveGuide>(&household.label)
                        .ok()
                        .flatten()
                        .map(|dated| StoredLiveLineup::from_legacy(dated.body))
                });
            if let Some(body) = stored {
                let index = HouseholdLiveIndex::build(
                    &household.label,
                    &config.country,
                    body,
                    &tv_guides,
                    &official_channels,
                );
                live_indexes.insert(household.label.clone(), Arc::new(index));
            }
        }
        Self {
            store,
            aio: Aio::new(config, Arc::clone(&keep), Aio::limits()),
            keep,
            tmdb: Tmdb::new(config),
            ratings: Ratings::new(config),
            intros: Intros::new(config),
            direct_words: DirectWords::new(config),
            chart: Chart::new(config),
            names,
            households: config.households.clone(),
            country: config.country.clone(),
            default_language: config.language.clone(),
            guide_clock: config.guide_clock,
            recommender: config.recommender.clone(),
            tv_guides,
            live_indexes: Mutex::new(live_indexes),
            live_gates: Mutex::new(HashMap::new()),
            live_empty_since: Mutex::new(HashMap::new()),
            live_guide_checked_at: Mutex::new(HashMap::new()),
            rows_save_lock: Mutex::new(()),
            tmdb_keys: Mutex::new(HashMap::new()),
            has_trailers: AtomicBool::new(true),
        }
    }

    /// Off: no title comes with a trailer, so nobody's device ever asks YouTube for one.
    pub fn show_trailers(&self, is_on: bool) {
        self.has_trailers.store(is_on, Ordering::Relaxed);
    }

    pub fn has_trailers(&self) -> bool {
        self.has_trailers.load(Ordering::Relaxed)
    }

    /// Languages used across all configured profiles (plus default language and English).
    pub fn profile_languages(&self) -> Vec<String> {
        let mut langs = vec![ENGLISH.to_owned()];
        let mut seen = HashSet::from([ENGLISH.to_owned()]);
        if seen.insert(self.default_language.clone()) {
            langs.push(self.default_language.clone());
        }
        if let Ok(profiles) = self.store.profiles::<Profile>() {
            for profile in profiles {
                if let Ok(settings) = Settings::of(&self.keep, &profile.id, &self.default_language)
                    && seen.insert(settings.language.clone())
                {
                    langs.push(settings.language);
                }
            }
        }
        langs
    }

    /// Advances background filling of the local `names` index by up to `max_requests` requests.
    pub fn step_names(
        &self,
        max_requests: usize,
        spacing: std::time::Duration,
        should_stop: impl Fn() -> bool,
    ) -> StoreResult<usize> {
        let languages = self.profile_languages();
        self.names.step(
            &self.store,
            &self.tmdb,
            &languages,
            max_requests,
            spacing,
            should_stop,
        )
    }

    /// Prefetches full details for up to `max_titles` missing titles among the 600 best-known names.
    pub fn step_prefetch_names(
        &self,
        max_titles: usize,
        spacing: std::time::Duration,
        should_stop: impl Fn() -> bool,
    ) -> StoreResult<usize> {
        if max_titles == 0 || should_stop() || self.tmdb.has_waiting_caller() {
            return Ok(0);
        }
        let top = self.names.top_known_ids();
        if top.is_empty() {
            return Ok(0);
        }
        let missing = self.store.missing_title_ids(&top)?;
        let mut fetched = 0_usize;
        for id in missing {
            if fetched >= max_titles || should_stop() || self.tmdb.has_waiting_caller() {
                break;
            }
            if self.is_gone(&id)? {
                continue;
            }
            match self.load_title(&id) {
                Ok(()) => {
                    fetched += 1;
                    if fetched < max_titles && !spacing.is_zero() && !should_stop() {
                        std::thread::sleep(spacing);
                    }
                }
                Err(LibraryError::Source(SourceError::NotFound)) => {}
                Err(LibraryError::Source(_)) => break,
                Err(LibraryError::Store(error)) => return Err(error),
            }
        }
        Ok(fetched)
    }

    /// Refreshes the weekly country chart if due. True when a new chart week was stored.
    pub fn refresh_chart(&self) -> StoreResult<bool> {
        let now = now_ms();
        let today = recommender::Date::from_unix_ms(now);
        self.chart.refresh(&self.store, &self.tmdb, now, today)
    }

    /// Chart badges for all title cards: weekly country chart rank, else TMDB's top 20 trending
    /// of this week. Reads strictly from SQLite (zero network calls).
    pub fn chart_badges(&self) -> StoreResult<HashMap<TitleId, CardChart>> {
        let mut badges = self
            .chart
            .stored(&self.store)?
            .map(|data| data.badges())
            .unwrap_or_default();
        let limit = self.recommender.chart.week_badge_limit;
        for hit in self.trending_week_hits(false)?.into_iter().take(limit) {
            badges.entry(hit.id).or_insert_with(CardChart::week);
        }
        Ok(badges)
    }

    fn tmdb_cache_min_ms(&self) -> i64 {
        i64::from(self.recommender.candidates.tmdb_cache_min_days) * DAY_MS
    }

    fn tmdb_cache_max_ms(&self) -> i64 {
        i64::from(self.recommender.candidates.tmdb_cache_max_days) * DAY_MS
    }

    // Titles ------------------------------------------------------------------

    /// Fetches the title unless there is a fresh copy.
    pub fn load_title(&self, id: &TitleId) -> LibraryResult<()> {
        let read_at = self.store.title_read_at(id)?;
        if read_at.is_some_and(|at| now_ms() - at < self.tmdb_cache_max_ms()) {
            return Ok(());
        }
        self.fetch_and_save_title(id)
    }

    /// As `load_title`, and also refreshes a single pre-existing cached title on demand when it
    /// was made in `language` and has not yet been backfilled with its `original_name`.
    pub fn load_title_for_language(&self, id: &TitleId, language: &str) -> LibraryResult<()> {
        self.load_title(id)?;
        if self.store.title_needs_original_name(id, language)? {
            self.fetch_and_save_title(id)?;
        }
        Ok(())
    }

    fn fetch_and_save_title(&self, id: &TitleId) -> LibraryResult<()> {
        let Some((kind, tmdb_id)) = id.tmdb_ref() else {
            return Err(SourceError::NotFound.into());
        };
        let gone = gone_name(id);
        if self.is_gone(id)? {
            return Err(SourceError::NotFound.into());
        }
        match self.tmdb.title(kind, tmdb_id, &day_of(now_ms())) {
            Ok(fetched) => Ok(self.store.save_title(&fetched)?),
            Err(SourceError::NotFound) => {
                self.store.save_outside_link(&gone, &true)?;
                Err(SourceError::NotFound.into())
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Fetches details and page-1 recommendations together in a single TMDB call and caches both.
    fn fetch_and_save_title_with_recommendations(
        &self,
        id: &TitleId,
    ) -> LibraryResult<Option<Vec<TmdbHit>>> {
        let Some((kind, tmdb_id)) = id.tmdb_ref() else {
            return Err(SourceError::NotFound.into());
        };
        let gone = gone_name(id);
        if self.is_gone(id)? {
            return Err(SourceError::NotFound.into());
        }
        match self
            .tmdb
            .title_with_recommendations(kind, tmdb_id, &day_of(now_ms()))
        {
            Ok(fetched) => {
                self.store.save_title(&fetched.title)?;
                if let Some(hits) = &fetched.recommendations {
                    let key = format!("tmdb:rec:{}:p1", id.as_str());
                    self.store.save_outside_link(&key, hits)?;
                }
                Ok(fetched.recommendations)
            }
            Err(SourceError::NotFound) => {
                self.store.save_outside_link(&gone, &true)?;
                Err(SourceError::NotFound.into())
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Fetches a seed/watched title together with its page-1 recommendations when details are
    /// missing or older than `tmdb_cache_max_days`. Fresh cached details make zero TMDB calls.
    fn load_title_with_recommendations(&self, id: &TitleId) -> LibraryResult<()> {
        let read_at = self.store.title_read_at(id)?;
        if read_at.is_some_and(|at| now_ms() - at < self.tmdb_cache_max_ms()) {
            return Ok(());
        }
        drop(self.fetch_and_save_title_with_recommendations(id)?);
        Ok(())
    }

    fn load_titles_with_recommendations(&self, ids: &[TitleId]) -> StoreResult<usize> {
        let mut failed = 0;
        for outcome in in_parallel(ids, TMDB_THREADS, |id| {
            self.load_title_with_recommendations(id)
        }) {
            match outcome {
                Ok(()) | Err(LibraryError::Source(SourceError::NotFound)) => {}
                Err(LibraryError::Source(_)) => failed += 1,
                Err(LibraryError::Store(error)) => return Err(error),
            }
        }
        Ok(failed)
    }

    /// TMDB said, less than a day ago, that it has no such title.
    pub fn is_gone(&self, id: &TitleId) -> StoreResult<bool> {
        Ok(is_fresh(
            self.store.outside_link::<bool>(&gone_name(id))?.as_ref(),
            DAY_MS,
        ))
    }

    /// Re-reads up to `limit` older saved TMDB titles lacking release-date/collection info, one by one.
    /// Returns the ids that were freshly updated in this batch.
    pub fn backfill_titles(&self, limit: usize) -> LibraryResult<Vec<TitleId>> {
        let candidates = self.store.titles_needing_release_info(limit)?;
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        let today = day_of(now_ms());
        let mut updated = Vec::new();
        for id in candidates {
            if self.is_gone(&id)? {
                continue;
            }
            let Some((kind, tmdb_id)) = id.tmdb_ref() else {
                continue;
            };
            match self.tmdb.title(kind, tmdb_id, &today) {
                Ok(fetched) => {
                    self.store.save_title(&fetched)?;
                    updated.push(id);
                }
                Err(SourceError::NotFound) => {
                    self.store.save_outside_link(&gone_name(&id), &true)?;
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(updated)
    }

    /// Re-reads TMDB details for cached titles that lack release-date/collection info.
    /// When `with_recommendations` is true (watched seed candidates), page-1 recommendations come
    /// along in the same TMDB call so Stage 2 makes no extra call.
    fn refresh_missing_info(
        &self,
        ids: &[TitleId],
        with_recommendations: bool,
    ) -> StoreResult<RefreshedInfo> {
        let today = day_of(now_ms());
        let mut refreshed = Vec::new();
        let mut had_error = false;
        for outcome in in_parallel(ids, TMDB_THREADS, |id| -> LibraryResult<Option<TitleId>> {
            let Some((kind, tmdb_id)) = id.tmdb_ref() else {
                return Ok(None);
            };
            if self.is_gone(id)? {
                return Ok(None);
            }
            let outcome = if with_recommendations {
                self.fetch_and_save_title_with_recommendations(id)
                    .map(|_| ())
            } else {
                match self.tmdb.title(kind, tmdb_id, &today) {
                    Ok(fetched) => Ok(self.store.save_title(&fetched)?),
                    Err(SourceError::NotFound) => {
                        self.store.save_outside_link(&gone_name(id), &true)?;
                        Err(SourceError::NotFound.into())
                    }
                    Err(error) => Err(error.into()),
                }
            };
            match outcome {
                Ok(()) => Ok(Some(id.clone())),
                Err(LibraryError::Source(SourceError::NotFound)) => Ok(None),
                Err(error) => Err(error),
            }
        }) {
            match outcome {
                Ok(Some(id)) => refreshed.push(id),
                Ok(None) => {}
                Err(LibraryError::Source(_)) => had_error = true,
                Err(LibraryError::Store(error)) => return Err(error),
            }
        }
        Ok(RefreshedInfo {
            ids: refreshed,
            had_error,
        })
    }

    /// As `load_title` for many. Returns how many could not be fetched, unknown ones not counted.
    pub fn load_titles(&self, ids: &[TitleId]) -> StoreResult<usize> {
        let mut failed = 0;
        for outcome in in_parallel(ids, TMDB_THREADS, |id| self.load_title(id)) {
            match outcome {
                Ok(()) | Err(LibraryError::Source(SourceError::NotFound)) => {}
                Err(LibraryError::Source(_)) => failed += 1,
                Err(LibraryError::Store(error)) => return Err(error),
            }
        }
        Ok(failed)
    }

    pub fn ratings_of(
        &self,
        titles: &HashMap<TitleId, Title>,
    ) -> StoreResult<HashMap<TitleId, Rating>> {
        let mut found = HashMap::new();
        for title in titles.values() {
            let Some(imdb_id) = &title.imdb_id else {
                continue;
            };
            if let Some(rating) = self.store.rating(imdb_id)? {
                found.insert(title.id.clone(), rating);
            }
        }
        Ok(found)
    }

    /// The TMDB title behind an id of another site.
    fn found_outside(&self, source: &str, outside_id: &str) -> LibraryResult<Option<Found>> {
        let key = format!("{source}:{outside_id}");
        let held: Option<Dated<Option<Found>>> = self.store.outside_link(&key)?;
        if let Some(held) = held
            && now_ms() - held.at_ms < LINK_MS
        {
            return Ok(held.body);
        }
        let found = self.tmdb.find(source, outside_id)?;
        self.store.save_outside_link(&key, &found)?;
        Ok(found)
    }

    /// Our id for a movie or series of AIOStreams. A title that TMDB does not know stays scoped to `household`.
    fn title_of(&self, household: &str, item: &Item) -> LibraryResult<Option<TitleId>> {
        let Some(kind) = item.kind().filter(|_| is_item_id(&item.id)) else {
            return Ok(None);
        };
        let by_tmdb = item
            .provider("Tmdb")
            .and_then(|text| text.parse().ok())
            .map(|number| TitleId::tmdb(kind, number))
            .or_else(|| TitleId::from_packed(&item.id));
        let id = match by_tmdb {
            Some(id) => id,
            None => match self.title_by_other_ids(household, item)? {
                Some(id) => id,
                None => self.keep_unknown(household, item, kind)?,
            },
        };
        if self.store.title_of_item(household, &item.id)?.as_ref() != Some(&id) {
            self.store.save_item_link(household, &item.id, &id)?;
        }
        Ok(Some(id))
    }

    fn title_by_other_ids(&self, household: &str, item: &Item) -> LibraryResult<Option<TitleId>> {
        if let Some(held) = self.store.title_of_item(household, &item.id)? {
            return Ok(Some(held));
        }
        for (site, source) in [("Imdb", "imdb_id"), ("Tvdb", "tvdb_id")] {
            if let Some(outside_id) = item.provider(site)
                && let Some(found) = self.found_outside(source, &outside_id)?
            {
                return Ok(Some(found.id));
            }
        }
        Ok(None)
    }

    fn keep_unknown(&self, household: &str, item: &Item, kind: Kind) -> StoreResult<TitleId> {
        let id = TitleId::source_only(&item.id);
        let title = Title {
            id: id.clone(),
            kind,
            name: crate::diary::ingest::clean_display_text(&item.name)
                .trim()
                .chars()
                .take(NAME_CHARS_MAX)
                .collect(),
            original_name: None,
            has_original_name: true,
            imdb_id: item.provider("Imdb"),
            year: item.production_year.map(|year| year.to_string()),
            last_year: None,
            released: item
                .premiere_date
                .as_ref()
                .map(|day| day.chars().take(10).collect()),
            home_release: None,
            collection: None,
            has_release_info: true,
            has_genre_keywords: true,
            minutes: item.minutes(),
            genres: Vec::new(),
            synopsis: shorten(item.overview.as_deref().unwrap_or(""), 1200),
            cast: Vec::new(),
            directors: Vec::new(),
            popularity: 0.0,
            vote_average: 0.0,
            vote_count: 0,
            status: Some("Released".to_owned()),
            has_providers_info: false,
            provider_countries: Vec::new(),
            trailer: None,
            language: None,
            seasons: Vec::new(),
            art: Art::default(),
        };
        self.store.save_household_title(household, &title)?;
        Ok(id)
    }

    /// Our ids for a list, in order. Items that cannot be looked up now are left out.
    fn titles_of(&self, household: &str, items: &[Item]) -> StoreResult<Vec<TitleId>> {
        let mut ids = Vec::new();
        for outcome in in_parallel(items, TMDB_THREADS, |item| self.title_of(household, item)) {
            match outcome {
                Ok(Some(id)) if !ids.contains(&id) => ids.push(id),
                Ok(_) | Err(LibraryError::Source(_)) => {}
                Err(LibraryError::Store(error)) => return Err(error),
            }
        }
        Ok(ids)
    }

    // Episodes ----------------------------------------------------------------

    /// Fetches the episodes of a series, and their words in this language, unless they are there.
    pub fn load_show(&self, profile: &Profile, id: &TitleId, language: &str) -> LibraryResult<()> {
        let held = self.store.show_for(&profile.household, id)?;
        let has_fresh_show = is_fresh(held.as_ref(), SHOW_MS);
        let has_words = id.tmdb_ref().is_none()
            || language == ENGLISH
            || self.store.show_text(id, language)?.is_some();
        if has_fresh_show && has_words {
            return Ok(());
        }
        let Some((Kind::Series, tmdb_id)) = id.tmdb_ref() else {
            let Some(item_id) = id.packed_item_id().filter(|_| id.tmdb_ref().is_none()) else {
                return Err(SourceError::NotFound.into());
            };
            let show = show_of_items(&self.aio.episodes(profile, &item_id)?);
            return Ok(self
                .store
                .save_household_show(&profile.household, id, &show)?);
        };
        let Some(title) = self.store.title(id, ENGLISH)? else {
            return Err(SourceError::NotFound.into());
        };
        let today = day_of(now_ms());
        let show = if has_fresh_show {
            held.map(|held| held.body).unwrap_or_default()
        } else {
            let show = self.tmdb.show(tmdb_id, &title.seasons, ENGLISH, &today)?;
            self.store.save_show(id, &show)?;
            show
        };
        if language != ENGLISH {
            let spoken = self.tmdb.show(tmdb_id, &title.seasons, language, &today)?;
            self.store
                .save_show_text(id, language, &episode_texts(&show, spoken))?;
        }
        Ok(())
    }

    /// The episodes as they are in the cache, scoped to `household` for non-TMDB series.
    pub fn show(&self, household: &str, id: &TitleId, language: &str) -> StoreResult<Option<Show>> {
        let Some(mut show) = self.store.show_for(household, id)?.map(|held| held.body) else {
            return Ok(None);
        };
        if id.tmdb_ref().is_some() && language != ENGLISH {
            show.speak(self.store.show_text(id, language)?.unwrap_or_default());
        }
        Ok(Some(show))
    }

    // Lists -------------------------------------------------------------------

    /// Titles like this one, from AIOStreams, scoped to this profile's household.
    pub fn similar(&self, profile: &Profile, id: &TitleId) -> LibraryResult<Vec<TitleId>> {
        let name = similar_name(&profile.household, id);
        let held = self.store.list(&name)?;
        if is_fresh(held.as_ref(), SIMILAR_MS) {
            return Ok(held.map(|held| held.body).unwrap_or_default());
        }
        let known = self.store.item_of_title(&profile.household, id)?;
        let Some(item_id) = known.or_else(|| id.packed_item_id()) else {
            return Ok(Vec::new());
        };
        match self.aio.similar(profile, &item_id) {
            Ok(items) => {
                let mut ids = self.titles_of(&profile.household, &items)?;
                ids.retain(|other| other != id);
                self.store.save_list(&name, &ids)?;
                Ok(ids)
            }
            Err(error) => held.map(|held| held.body).ok_or_else(|| error.into()),
        }
    }

    /// The same, as far as it was read before for this household.
    pub fn similar_held(&self, household: &str, id: &TitleId) -> StoreResult<Vec<TitleId>> {
        Ok(self
            .store
            .list(&similar_name(household, id))?
            .map(|held| held.body)
            .unwrap_or_default())
    }

    /// The popular lists first and at once, then the rest. True when anything was read.
    pub fn refresh_catalogues(&self, owner: &Profile, is_first_part: bool) -> LibraryResult<bool> {
        let part = if is_first_part { "first" } else { "rest" };
        let fact = format!("catalogues:{}:{part}", owner.household);
        let read_at: i64 = self
            .store
            .fact(&fact)?
            .and_then(|text| text.parse().ok())
            .unwrap_or(0);
        if now_ms() - read_at < CATALOGUES_MS {
            return Ok(false);
        }
        let views = self.aio.catalogues(owner)?;
        let is_leading = |view: &Item| {
            let path = view.path.as_deref().unwrap_or("");
            matches!(path.rsplit('.').next(), Some("top" | "trending"))
        };
        let has_leading = views.iter().any(is_leading);
        let mut wanted = Vec::new();
        for (place, view) in views.iter().enumerate() {
            let is_first = if has_leading {
                is_leading(view)
            } else {
                place < 4
            };
            if is_first == is_first_part {
                wanted.push((
                    format!("catalogue:{}:{part}:{place:02}", owner.household),
                    view.id.clone(),
                ));
            }
        }
        let read = in_parallel(
            &wanted,
            AIO_THREADS,
            |(name, view_id)| -> LibraryResult<()> {
                let ids = self.titles_of(&owner.household, &self.aio.catalogue(owner, view_id)?)?;
                if !ids.is_empty() {
                    self.store.save_list(name, &ids)?;
                }
                Ok(())
            },
        );
        for outcome in read {
            outcome?;
        }
        let names: Vec<String> = wanted.into_iter().map(|(name, _)| name).collect();
        self.store
            .forget_lists_except(&format!("catalogue:{}:{part}:", owner.household), &names)?;
        self.store.save_fact(&fact, &now_ms().to_string())?;
        Ok(true)
    }

    pub fn popular(&self, household: &str) -> StoreResult<Vec<TitleId>> {
        Ok(interleaved(
            &self.store.lists(&format!("catalogue:{household}:first:"))?,
        ))
    }

    /// A list that TMDB makes, of both kinds in turn.
    fn discovered(
        &self,
        name: &str,
        wanted: Discover<'_>,
        age_max_ms: i64,
    ) -> LibraryResult<Vec<TitleId>> {
        let held = self.store.list(name)?;
        if is_fresh(held.as_ref(), age_max_ms) {
            return Ok(held.map(|held| held.body).unwrap_or_default());
        }
        let both = self.tmdb.discover(Kind::Movie, wanted).and_then(|movies| {
            let series = self.tmdb.discover(Kind::Series, wanted)?;
            Ok(interleaved(&[movies, series]))
        });
        match both {
            Ok(ids) => {
                self.store.save_list(name, &ids)?;
                Ok(ids)
            }
            Err(error) => held.map(|held| held.body).ok_or_else(|| error.into()),
        }
    }

    pub fn streaming(&self) -> LibraryResult<Vec<TitleId>> {
        let since = day_of(now_ms() - 540 * DAY_MS);
        let wanted = Discover::Streaming {
            country: &self.country,
            since: &since,
        };
        self.discovered(&format!("streaming:{}", self.country), wanted, STREAMING_MS)
    }

    /// `key` is one of our own genres.
    pub fn of_genre(&self, key: &str) -> LibraryResult<Vec<TitleId>> {
        self.discovered(&genre_name(key), Discover::Genre { key }, GENRE_LIST_MS)
    }

    pub fn of_genre_held(&self, key: &str) -> StoreResult<Vec<TitleId>> {
        Ok(self
            .store
            .list(&genre_name(key))?
            .map(|held| held.body)
            .unwrap_or_default())
    }

    /// The best of all time, by IMDb's ratings. TMDB tells which are movies and series, and their genres.
    pub fn greats(&self) -> LibraryResult<Vec<Great>> {
        let best = self.store.best_rated(GREAT_VOTES_MIN, GREATS_READ)?;
        let found = in_parallel(&best, TMDB_THREADS, |(imdb_id, _)| {
            self.found_outside("imdb_id", imdb_id)
        });
        let mut greats = Vec::new();
        for ((_, rating), found) in best.into_iter().zip(found) {
            match found {
                Ok(Some(found)) => greats.push(Great {
                    id: found.id,
                    genres: found.genres,
                    rating,
                }),
                // An episode has ratings too, and is no title of its own.
                Ok(None) | Err(LibraryError::Source(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(greats)
    }

    /// Every language someone can choose. Dutch and English until TMDB has answered.
    pub fn languages(&self) -> StoreResult<Vec<Language>> {
        let held: Option<Dated<Vec<Language>>> = self.store.outside_link(LANGUAGES)?;
        Ok(held.map_or_else(
            || {
                [("nl", "Dutch", "Nederlands"), ("en", "English", "English")]
                    .map(|(code, english_name, name)| Language {
                        code: code.to_owned(),
                        english_name: english_name.to_owned(),
                        name: name.to_owned(),
                    })
                    .into()
            },
            |held| held.body,
        ))
    }

    pub fn refresh_languages(&self) -> LibraryResult<()> {
        if is_fresh(
            self.store
                .outside_link::<Vec<Language>>(LANGUAGES)?
                .as_ref(),
            self.tmdb_cache_max_ms(),
        ) {
            return Ok(());
        }
        let mut languages = self.tmdb.languages()?;
        // Those that are tested first, then by name.
        let place = |language: &Language| {
            ["nl", "en"]
                .iter()
                .position(|code| *code == language.code)
                .unwrap_or(2)
        };
        languages.sort_by(|one, other| {
            place(one)
                .cmp(&place(other))
                .then_with(|| one.english_name.cmp(&other.english_name))
        });
        Ok(self.store.save_outside_link(LANGUAGES, &languages)?)
    }

    /// Whether this search query is already cached and fresh (costs no TMDB call).
    pub fn has_fresh_search(&self, text: &str, language: &str) -> StoreResult<bool> {
        let hits_key = search_hits_name(text, language);
        if is_fresh(
            self.store
                .outside_link::<Vec<SearchMultiTitle>>(&hits_key)?
                .as_ref(),
            SEARCH_MS,
        ) {
            return Ok(true);
        }
        let name = search_name(text, language);
        Ok(is_fresh(self.store.list(&name)?.as_ref(), SEARCH_MS))
    }

    /// Cached rich `/search/multi` hits for this text and language, if already fetched.
    pub fn search_hits_held(
        &self,
        text: &str,
        language: &str,
    ) -> StoreResult<Option<Vec<SearchMultiTitle>>> {
        let hits_key = search_hits_name(text, language);
        if let Some(held) = self
            .store
            .outside_link::<Vec<SearchMultiTitle>>(&hits_key)?
        {
            return Ok(Some(held.body));
        }
        let name = search_name(text, language);
        if let Some(held) = self.store.list(&name)? {
            let synthetic = held
                .body
                .into_iter()
                .filter_map(|id| {
                    let (kind, _) = id.tmdb_ref()?;
                    Some(SearchMultiTitle {
                        id,
                        kind,
                        name: String::new(),
                        original_name: None,
                        year: None,
                        votes: 0,
                        popularity: 0.0,
                        genre_ids: Vec::new(),
                        original_language: None,
                    })
                })
                .collect();
            return Ok(Some(synthetic));
        }
        Ok(None)
    }

    /// What someone typed. Kept for a day, so typing the same again costs nothing.
    pub fn load_search(&self, text: &str, language: &str) -> LibraryResult<()> {
        let hits_key = search_hits_name(text, language);
        let name = search_name(text, language);
        if is_fresh(
            self.store
                .outside_link::<Vec<SearchMultiTitle>>(&hits_key)?
                .as_ref(),
            SEARCH_MS,
        ) {
            return Ok(());
        }
        let mut hits = self.tmdb.search_multi_hits(text, language)?;
        let mut held = HashSet::new();
        hits.retain(|hit| held.insert(hit.id.clone()));
        hits.truncate(SEARCH_SHOWN);
        let ids: Vec<TitleId> = hits.iter().map(|hit| hit.id.clone()).collect();
        self.load_titles(&ids)?;
        self.store.save_outside_link(&hits_key, &hits)?;
        Ok(self.store.save_list(&name, &ids)?)
    }

    /// Whether a dynamic word (`person-{id}` or `films-{id}`) was confirmed missing by TMDB.
    pub fn is_word_gone(&self, word: &WordId) -> StoreResult<bool> {
        let key = format!("gone:{}", word.id_string());
        Ok(is_fresh(
            self.store.outside_link::<bool>(&key)?.as_ref(),
            LINK_MS,
        ))
    }

    fn mark_word_gone(&self, word: &WordId) -> StoreResult<()> {
        let key = format!("gone:{}", word.id_string());
        self.store.save_outside_link(&key, &true)
    }

    pub fn word_list_held(&self, words: &[WordId]) -> StoreResult<Option<Dated<CachedWordList>>> {
        let key = word_cache_key(words);
        self.store.outside_link(&key)
    }

    pub fn has_fresh_word_list(&self, words: &[WordId]) -> StoreResult<bool> {
        let ttl = word_ttl_ms(words);
        Ok(is_fresh(self.word_list_held(words)?.as_ref(), ttl))
    }

    /// Fetches and caches the titles for one word or a sentence of words.
    pub fn load_word_list(&self, words: &[WordId]) -> LibraryResult<CachedWordList> {
        let key = word_cache_key(words);
        let ttl = word_ttl_ms(words);
        if let Some(held) = self.store.outside_link::<CachedWordList>(&key)?
            && now_ms() - held.at_ms < ttl
        {
            return Ok(held.body);
        }
        let cached = self.fetch_word_list_uncached(words)?;
        self.store.save_outside_link(&key, &cached)?;
        Ok(cached)
    }

    fn fetch_word_list_uncached(&self, words: &[WordId]) -> LibraryResult<CachedWordList> {
        let catalog = Catalog::global();
        let mut makers = Vec::new();
        let mut genres: Vec<&'static str> = Vec::new();
        let mut themes = Vec::new();
        let mut froms = Vec::new();
        let mut people: Vec<u64> = Vec::new();
        let mut collections: Vec<u64> = Vec::new();

        for word in words {
            match word {
                WordId::Maker(slug) => {
                    if let Some(def) = catalog.maker(slug) {
                        makers.push(def);
                    }
                }
                WordId::Genre(genre_key) => genres.push(*genre_key),
                WordId::Theme(theme_key) => {
                    if let Some(def) = catalog.theme(theme_key) {
                        themes.push(def);
                    }
                }
                WordId::From(code) => {
                    if let Some(def) = catalog.from_origin(code) {
                        froms.push(def);
                    }
                }
                WordId::Person(pid) => people.push(*pid),
                WordId::Films(cid) => collections.push(*cid),
            }
        }

        // 1. Film series (/collection/{id}), chronological order.
        if let Some(&col_id) = collections.first() {
            let (col_name, mut hits) = match self.tmdb.collection_named(col_id) {
                Ok(found) => found,
                Err(SourceError::NotFound) => {
                    self.mark_word_gone(&WordId::Films(col_id))?;
                    return Err(SourceError::NotFound.into());
                }
                Err(error) => return Err(error.into()),
            };
            let label = (!col_name.is_empty()).then_some(col_name);
            self.names
                .note_collection_parts(&self.store, col_id, label.as_deref(), hits.len())?;
            filter_hits_by_genres_and_from(&mut hits, &genres, &froms);
            return Ok(CachedWordList {
                hits,
                label,
                is_collection: true,
                is_person: false,
            });
        }

        let allow_talk = genres.contains(&"talk");
        let allow_news = genres.contains(&"news");

        // 2. Single person (/person/{id}/combined_credits), best known first by votes, no self appearances.
        if people.len() == 1
            && makers.is_empty()
            && genres.is_empty()
            && themes.is_empty()
            && froms.is_empty()
            && let Some(&person_id) = people.first()
        {
            let credits = match self.tmdb.person_credits(person_id) {
                Ok(credits) => credits,
                Err(SourceError::NotFound) => {
                    self.mark_word_gone(&WordId::Person(person_id))?;
                    return Err(SourceError::NotFound.into());
                }
                Err(error) => return Err(error.into()),
            };
            let label = if let Some(known) = self.names.snapshot().person_name(person_id) {
                Some(known.to_owned())
            } else {
                match self.tmdb.person_name(person_id) {
                    Ok(name) => Some(name),
                    Err(SourceError::NotFound) => {
                        self.mark_word_gone(&WordId::Person(person_id))?;
                        return Err(SourceError::NotFound.into());
                    }
                    Err(_) => None,
                }
            };
            let mut hits = filter_person_credits(credits, false, false);
            let has_notable = hits.iter().any(|hit| hit.vote_count >= MIN_PERSON_VOTES);
            if !has_notable {
                hits.clear();
            }
            hits.sort_by(|left, right| {
                right
                    .vote_count
                    .cmp(&left.vote_count)
                    .then_with(|| right.popularity.total_cmp(&left.popularity))
                    .then_with(|| left.id.cmp(&right.id))
            });
            return Ok(CachedWordList {
                hits,
                label,
                is_collection: false,
                is_person: true,
            });
        }

        // 3. Discover-based words (optionally combined with people).
        let is_channel_or_country =
            !froms.is_empty() || makers.iter().any(|maker| !maker.channels.is_empty());
        let movie_votes = if is_channel_or_country {
            WORD_CHANNEL_COUNTRY_VOTES_MIN
        } else {
            WORD_MOVIE_VOTES_MIN
        };
        let series_votes = if is_channel_or_country {
            WORD_CHANNEL_COUNTRY_VOTES_MIN
        } else {
            WORD_SERIES_VOTES_MIN
        };

        let mut merged: HashMap<TitleId, WordDiscoverHit> = HashMap::new();
        let mut any_query_ran = false;
        let mut last_error: Option<SourceError> = None;

        // Movies via /discover/movie (supports with_people too!).
        let movie_genre_ids: Option<Vec<u32>> = genres
            .iter()
            .map(|key| genre::id_of(Kind::Movie, key))
            .collect();
        let makers_allow_movies = makers.iter().all(|maker| !maker.films.is_empty());
        if let Some(m_genres) = movie_genre_ids
            && makers_allow_movies
        {
            let mut parts = vec![format!("vote_count.gte={movie_votes}")];
            if !m_genres.is_empty() {
                parts.push(format!("with_genres={}", join_u32(&m_genres, ",")));
            }
            if !makers.is_empty() {
                let groups: Vec<String> = makers
                    .iter()
                    .map(|maker| join_u32(&maker.films, "|"))
                    .collect();
                parts.push(format!("with_companies={}", groups.join(",")));
            }
            if !themes.is_empty() {
                let groups: Vec<String> = themes
                    .iter()
                    .filter(|theme| !theme.keywords.is_empty())
                    .map(|theme| join_u32(&theme.keywords, "|"))
                    .collect();
                if !groups.is_empty() {
                    parts.push(format!("with_keywords={}", groups.join(",")));
                }
            }
            append_from_params(&mut parts, &froms);
            if !people.is_empty() {
                let ids: Vec<String> = people.iter().map(u64::to_string).collect();
                parts.push(format!("with_people={}", ids.join(",")));
            }
            let base = parts.join("&");
            any_query_ran = true;
            for sort in ["popularity.desc", "vote_count.desc"] {
                match self.tmdb.discover_word_hits(
                    Kind::Movie,
                    &format!("sort_by={sort}&{base}"),
                    WORD_DISCOVER_PAGES,
                ) {
                    Ok(hits) => {
                        for hit in hits {
                            merged.entry(hit.id.clone()).or_insert(hit);
                        }
                    }
                    Err(error) => last_error = Some(error),
                }
            }
        }

        // Series: when people are present, filter their combined_credits by the rest;
        // otherwise use /discover/tv.
        let series_genre_ids: Option<Vec<u32>> = genres
            .iter()
            .map(|key| genre::id_of(Kind::Series, key))
            .collect();
        let makers_allow_series = makers
            .iter()
            .all(|maker| !maker.series.is_empty() || !maker.channels.is_empty());
        if let Some(s_genres) = series_genre_ids
            && makers_allow_series
        {
            if !people.is_empty() {
                any_query_ran = true;
                match self.series_for_people_filtered(
                    &people,
                    &s_genres,
                    &froms,
                    &makers,
                    &themes,
                    allow_talk,
                    allow_news,
                    series_votes,
                ) {
                    Ok(hits) => {
                        for hit in hits {
                            merged.entry(hit.id.clone()).or_insert(hit);
                        }
                    }
                    Err(LibraryError::Source(error)) => last_error = Some(error),
                    Err(LibraryError::Store(error)) => return Err(LibraryError::Store(error)),
                }
            } else {
                let queries = build_tv_discover_queries(
                    &s_genres,
                    &makers,
                    &themes,
                    &froms,
                    allow_talk,
                    allow_news,
                    series_votes,
                );
                for base in queries {
                    any_query_ran = true;
                    for sort in ["popularity.desc", "vote_count.desc"] {
                        match self.tmdb.discover_word_hits(
                            Kind::Series,
                            &format!("sort_by={sort}&{base}"),
                            WORD_DISCOVER_PAGES,
                        ) {
                            Ok(hits) => {
                                for hit in hits {
                                    merged.entry(hit.id.clone()).or_insert(hit);
                                }
                            }
                            Err(error) => last_error = Some(error),
                        }
                    }
                }
            }
        }

        if merged.is_empty()
            && any_query_ran
            && let Some(error) = last_error
        {
            return Err(error.into());
        }

        let mut hits: Vec<WordDiscoverHit> = merged.into_values().collect();
        hits.sort_by(|left, right| {
            word_rank_score(right)
                .total_cmp(&word_rank_score(left))
                .then_with(|| left.id.cmp(&right.id))
        });
        Ok(CachedWordList {
            hits,
            label: None,
            is_collection: false,
            is_person: false,
        })
    }

    fn series_for_people_filtered(
        &self,
        people: &[u64],
        series_genres: &[u32],
        froms: &[&crate::find::FromDef],
        makers: &[&crate::find::MakerDef],
        themes: &[&crate::find::ThemeDef],
        allow_talk: bool,
        allow_news: bool,
        series_votes: u32,
    ) -> LibraryResult<Vec<WordDiscoverHit>> {
        let mut intersection: Option<HashMap<TitleId, WordDiscoverHit>> = None;
        for &person_id in people {
            let credits = match self.tmdb.person_credits(person_id) {
                Ok(credits) => credits,
                Err(SourceError::NotFound) => {
                    self.mark_word_gone(&WordId::Person(person_id))?;
                    return Err(SourceError::NotFound.into());
                }
                Err(error) => return Err(error.into()),
            };
            let tv_hits: HashMap<TitleId, WordDiscoverHit> =
                filter_person_credits(credits, allow_talk, allow_news)
                    .into_iter()
                    .filter(|hit| hit.kind == Kind::Series)
                    .map(|hit| (hit.id.clone(), hit))
                    .collect();
            intersection = Some(match intersection {
                None => tv_hits,
                Some(prev) => prev
                    .into_iter()
                    .filter(|(id, _)| tv_hits.contains_key(id))
                    .collect(),
            });
        }
        let mut hits: Vec<WordDiscoverHit> = intersection
            .unwrap_or_default()
            .into_values()
            .filter(|hit| {
                series_genres
                    .iter()
                    .all(|&gid| u16::try_from(gid).is_ok_and(|g16| hit.genre_ids.contains(&g16)))
                    && matches_froms(hit, froms)
            })
            .collect();

        // If makers or themes were also requested alongside a person for series, intersect with Discover TV.
        if !makers.is_empty() || !themes.is_empty() {
            let mut allowed_ids = HashSet::new();
            let queries = build_tv_discover_queries(
                series_genres,
                makers,
                themes,
                froms,
                allow_talk,
                allow_news,
                series_votes,
            );
            for base in queries {
                for sort in ["popularity.desc", "vote_count.desc"] {
                    if let Ok(found) = self.tmdb.discover_word_hits(
                        Kind::Series,
                        &format!("sort_by={sort}&{base}"),
                        WORD_DISCOVER_PAGES,
                    ) {
                        allowed_ids.extend(found.into_iter().map(|hit| hit.id));
                    }
                }
            }
            hits.retain(|hit| allowed_ids.contains(&hit.id));
        }
        Ok(hits)
    }

    // Profiles ----------------------------------------------------------------

    pub fn refresh_profiles(&self, household: &str) -> LibraryResult<()> {
        let mut profiles = self.aio.profiles(household)?;
        let hidden = self.aio.hidden_people(household);
        let held = self.profiles_of(household)?;
        for profile in &mut profiles {
            profile.is_hidden = match &hidden {
                Some(names) => Some(names.contains(&profile.source_name)),
                // Could not be read this time: as it was.
                None => held
                    .iter()
                    .find(|known| known.id == profile.id)
                    .and_then(|known| known.is_hidden),
            };
        }
        let bodies: Vec<(String, Profile)> = profiles
            .into_iter()
            .map(|profile| (profile.id.clone(), profile))
            .collect();
        let removed = self.store.save_profiles(household, &bodies)?;
        for id in removed {
            self.keep.forget_disliked_for_profile(&id)?;
            self.keep.forget_seen_elsewhere_for_profile(&id)?;
        }
        Ok(())
    }

    /// Looks in AIOStreams for the key to ask TMDB with, unless Couch has its own. Everything from TMDB is kept once
    /// for all households and mostly read in the background, for nobody in particular. So with several households
    /// Couch only uses a key that every one of them has: never that of one for another.
    /// True when there is another usable key than before.
    pub fn refresh_tmdb_key(&self) -> StoreResult<bool> {
        if self.tmdb.has_own_key() {
            return Ok(false);
        }
        let mut found = Vec::new();
        // Without a password nobody of a household can do anything here yet.
        for label in self.labels_with_password()? {
            let now = self.aio.tmdb_key(label);
            let mut told = locked(&self.tmdb_keys);
            if now != HouseholdKey::Unread {
                told.insert(label.to_owned(), now);
            }
            // Could not be read this time: as it was.
            found.push(told.get(label).cloned().unwrap_or(HouseholdKey::Unread));
        }
        Ok(self.tmdb.set_key(shared_key(&found)))
    }

    pub fn profiles(&self) -> StoreResult<Vec<Profile>> {
        self.store.profiles()
    }

    pub fn profiles_of(&self, household: &str) -> StoreResult<Vec<Profile>> {
        let mut profiles = self.profiles()?;
        profiles.retain(|profile| profile.household == household);
        Ok(profiles)
    }

    pub fn has_password(&self, household: &Household) -> StoreResult<bool> {
        Ok(household.password.is_some() || self.keep.password(&household.label)?.is_some())
    }

    pub fn labels_with_password(&self) -> StoreResult<Vec<&str>> {
        let mut labels = Vec::new();
        for household in &self.households {
            if self.has_password(household)? {
                labels.push(household.label.as_str());
            }
        }
        Ok(labels)
    }

    pub fn watch(&self, profile_id: &str) -> StoreResult<Option<Dated<Watch>>> {
        self.store.part(profile_id, WATCH)
    }

    /// Reads all that AIOStreams knows of a profile. All of it or none: a half copy could recommend something
    /// that was watched. True when it differs from the copy we had.
    ///
    /// Reading takes seconds. Whatever somebody marked or saved meanwhile is newer than what was read, so then it
    /// is read again. With somebody who goes on pressing the own copy stays; the next look catches up.
    pub fn refresh_watch(&self, profile: &Profile, language: &str) -> LibraryResult<bool> {
        for _ in 0..WATCH_READS_MAX {
            if let Some(is_new) = self.read_watch(profile, language)? {
                return Ok(is_new);
            }
        }
        Ok(false)
    }

    /// `None` when the own copy changed while AIOStreams was being read: nothing is saved then.
    fn read_watch(&self, profile: &Profile, language: &str) -> LibraryResult<Option<bool>> {
        let made_before = self.watch(&profile.id)?.map(|held| held.at_ms);
        let history = self.aio.history(profile)?;
        let resume = self.aio.resume(profile)?;
        let next_up = self.aio.next_up(profile)?;
        let saved = self.aio.favourites(profile)?;

        let ids = self.links_of(profile, &history, &resume, &next_up)?;
        let link = |item: &Item| {
            let key = if item.item_type == "Episode" {
                item.series_id.as_ref()?
            } else {
                &item.id
            };
            ids.get(key).cloned()
        };
        let mut started: Vec<Started> = Vec::new();
        let places = resume.iter().chain(&next_up);
        for item in places.filter(|item| !item.is_place_in_notice()) {
            let Some(title) = link(item) else {
                continue;
            };
            // Of a series only the latest, whichever list it is in.
            let entry = started_from(item, title);
            match started.iter_mut().find(|held| held.title == entry.title) {
                Some(held) if held.last_ms < entry.last_ms => *held = entry,
                Some(_) => {}
                None => started.push(entry),
            }
        }
        started.sort_by_key(|entry| std::cmp::Reverse(entry.last_ms));
        let seen = history
            .iter()
            .filter(|row| !row.is_of_notice())
            .filter_map(|row| Some(seen_from(row, link(&row.item)?)))
            .collect();
        let mut watch = Watch {
            started,
            seen,
            saved: self.titles_of(&profile.household, &saved)?,
        };
        let saved_strings: Vec<String> = watch
            .saved
            .iter()
            .map(|id| id.as_str().to_owned())
            .collect();
        self.keep
            .sync_saved_since(&profile.id, &saved_strings, now_ms())?;

        let dismissed = self.keep.dismissed_continue(&profile.id)?;
        let mut finished = last_finished(&watch, now_ms());
        finished.retain(|seen| {
            dismissed
                .get(seen.title.as_str())
                .is_none_or(|at| seen.last_ms > *at)
        });
        let mut recent_seen: Vec<&Seen> = watch.seen.iter().collect();
        recent_seen.sort_by_key(|seen| std::cmp::Reverse(seen.last_ms));
        let mut watched_immediate: Vec<TitleId> = Vec::new();
        for id in watch
            .started
            .iter()
            .map(|entry| &entry.title)
            .chain(finished.iter().map(|seen| &seen.title))
            .chain(
                recent_seen
                    .iter()
                    .map(|seen| &seen.title)
                    .take(QUICK_SEEN_TITLES),
            )
        {
            if !watched_immediate.contains(id) {
                watched_immediate.push(id.clone());
            }
        }
        let mut saved_only_immediate: Vec<TitleId> = Vec::new();
        for id in &watch.saved {
            if !watched_immediate.contains(id) && !saved_only_immediate.contains(id) {
                saved_only_immediate.push(id.clone());
            }
        }
        // Watched titles may be seeds: fetch page-1 recommendations in the same TMDB details call
        // whenever details are missing or stale (#29).
        self.load_titles_with_recommendations(&watched_immediate)?;
        self.load_titles(&saved_only_immediate)?;
        let mut shows: Vec<TitleId> = Vec::new();
        let series_ids = watch
            .started
            .iter()
            .filter(|entry| entry.episode > 0)
            .map(|entry| &entry.title)
            .chain(finished.iter().map(|seen| &seen.title))
            .chain(
                recent_seen
                    .iter()
                    .filter(|seen| seen.episode.is_some())
                    .map(|seen| &seen.title),
            )
            .chain(
                watch
                    .saved
                    .iter()
                    .filter(|id| matches!(id.tmdb_ref(), Some((Kind::Series, _)))),
            );
        for id in series_ids {
            if !shows.contains(id) {
                shows.push(id.clone());
                if shows.len() >= WATCH_SHOWS_MAX {
                    break;
                }
            }
        }
        for outcome in in_parallel(&shows, TMDB_THREADS, |id| {
            self.load_show(profile, id, language)
        }) {
            // Without episodes the card says less, and that is all.
            if let Err(LibraryError::Store(error)) = outcome {
                return Err(error.into());
            }
        }
        for seen in finished {
            watch.started.extend(
                self.store
                    .show_for(&profile.household, &seen.title)?
                    .and_then(|show| next_after(&seen, &show.body)),
            );
        }
        watch
            .started
            .sort_by_key(|entry| std::cmp::Reverse(entry.last_ms));
        let is_new = self
            .watch(&profile.id)?
            .is_none_or(|held| held.body != watch);
        let is_saved = self
            .store
            .save_part_if_same(&profile.id, WATCH, &watch, made_before)?;
        Ok(is_saved.then_some(is_new))
    }

    /// The words of what someone is watching, in the language they chose.
    pub fn load_words(&self, profile: &Profile, language: &str) -> LibraryResult<()> {
        let watch = self
            .watch(&profile.id)?
            .map(|held| held.body)
            .unwrap_or_default();
        let shows: Vec<TitleId> = watch
            .started
            .into_iter()
            .filter(|entry| entry.episode > 0)
            .map(|entry| entry.title)
            .collect();
        for outcome in in_parallel(&shows, TMDB_THREADS, |id| {
            self.load_show(profile, id, language)
        }) {
            outcome?;
        }
        Ok(())
    }

    /// Our ids for everything in these lists, by AIOStreams' id of the movie or series.
    fn links_of(
        &self,
        profile: &Profile,
        history: &[HistoryRow],
        resume: &[Item],
        next_up: &[Item],
    ) -> LibraryResult<HashMap<String, TitleId>> {
        let mut links = HashMap::new();
        let mut unknown: Vec<String> = Vec::new();
        for item in history
            .iter()
            .map(|row| &row.item)
            .chain(resume)
            .chain(next_up)
        {
            let key = match (item.item_type.as_str(), &item.series_id) {
                ("Episode", Some(series_id)) => series_id,
                ("Movie" | "Series", _) => &item.id,
                _ => continue,
            };
            if links.contains_key(key) || unknown.contains(key) {
                continue;
            }
            match TitleId::from_packed(key)
                .map(Ok)
                .or_else(|| {
                    self.store
                        .title_of_item(&profile.household, key)
                        .transpose()
                })
                .transpose()?
            {
                Some(id) => {
                    links.insert(key.clone(), id);
                }
                None => unknown.push(key.clone()),
            }
        }
        for item in self.aio.details(profile, &unknown)? {
            if let Some(id) = self.title_of(&profile.household, &item)? {
                links.insert(item.id, id);
            }
        }
        Ok(links)
    }

    // Recommender TMDB lists & pools (cached 7..=30 days) ---------------------

    fn cached_hits(
        &self,
        key: &str,
        max_age_ms: i64,
        fetch_if_stale: bool,
        fetch: impl FnOnce() -> crate::error::SourceResult<Vec<TmdbHit>>,
    ) -> StoreResult<Vec<TmdbHit>> {
        let held: Option<Dated<Vec<TmdbHit>>> = self.store.outside_link(key)?;
        if is_fresh(held.as_ref(), max_age_ms) || !fetch_if_stale {
            return Ok(held.map(|entry| entry.body).unwrap_or_default());
        }
        match fetch() {
            Ok(hits) => {
                self.store.save_outside_link(key, &hits)?;
                Ok(hits)
            }
            Err(_) => Ok(held.map(|entry| entry.body).unwrap_or_default()),
        }
    }

    fn seed_recommendations(
        &self,
        id: &TitleId,
        page: u32,
        fetch: bool,
    ) -> StoreResult<Vec<TmdbHit>> {
        let Some((kind, tmdb_id)) = id.tmdb_ref() else {
            return Ok(Vec::new());
        };
        let key = format!("tmdb:rec:{}:p{page}", id.as_str());
        if page == 1 && fetch {
            let held: Option<Dated<Vec<TmdbHit>>> = self.store.outside_link(&key)?;
            if is_fresh(held.as_ref(), self.tmdb_cache_min_ms()) {
                return Ok(held.map(|entry| entry.body).unwrap_or_default());
            }
            // When seed details are missing or older than `tmdb_cache_max_days`, fetch details and
            // page-1 recommendations in ONE combined call. When fresh details exist, keep the
            // separate `/recommendations?page=1` call.
            let details_fresh = self
                .store
                .title_read_at(id)?
                .is_some_and(|at| now_ms() - at < self.tmdb_cache_max_ms());
            if !details_fresh && !self.is_gone(id)? {
                match self.fetch_and_save_title_with_recommendations(id) {
                    Ok(Some(hits)) => return Ok(hits),
                    Ok(None) => {}
                    Err(LibraryError::Source(_)) => {
                        return Ok(held.map(|entry| entry.body).unwrap_or_default());
                    }
                    Err(LibraryError::Store(error)) => return Err(error),
                }
            }
        }
        self.cached_hits(&key, self.tmdb_cache_min_ms(), fetch, || {
            self.tmdb.recommendations(kind, tmdb_id, page)
        })
    }

    fn seed_similar(&self, id: &TitleId, fetch: bool) -> StoreResult<Vec<TmdbHit>> {
        let Some((kind, tmdb_id)) = id.tmdb_ref() else {
            return Ok(Vec::new());
        };
        let key = format!("tmdb:sim:{}:p1", id.as_str());
        self.cached_hits(&key, self.tmdb_cache_min_ms(), fetch, || {
            self.tmdb.similar(kind, tmdb_id, 1)
        })
    }

    fn collection_parts(&self, collection_id: u64, fetch: bool) -> StoreResult<Vec<TmdbHit>> {
        let key = format!("tmdb:col:{collection_id}");
        self.cached_hits(&key, self.tmdb_cache_max_ms(), fetch, || {
            self.tmdb.collection(collection_id)
        })
    }

    fn trending_week_hits(&self, fetch: bool) -> StoreResult<Vec<TmdbHit>> {
        self.cached_hits(
            "tmdb:trending:week",
            self.tmdb_cache_min_ms(),
            fetch,
            || self.tmdb.trending_week(),
        )
    }

    fn discover_streaming_hits(&self, kind: Kind, fetch: bool) -> StoreResult<Vec<TmdbHit>> {
        let min_votes = match kind {
            Kind::Movie => self.recommender.filters.min_vote_count_movie,
            Kind::Series => self.recommender.filters.min_vote_count_series,
        };
        let key = format!("tmdb:discover:streaming:{}:{}", self.country, kind.word());
        let query = format!(
            "sort_by=popularity.desc&watch_region={}&with_watch_monetization_types=flatrate|free|ads&vote_count.gte={min_votes}",
            self.country
        );
        self.cached_hits(&key, self.tmdb_cache_min_ms(), fetch, || {
            self.tmdb.discover_hits(kind, &query)
        })
    }

    fn discover_filler_hits(
        &self,
        kind: Kind,
        genre_ids: &[u32],
        fetch: bool,
    ) -> StoreResult<Vec<TmdbHit>> {
        let min_votes = self.recommender.candidates.discover_filler_min_votes;
        let genre_part = if genre_ids.is_empty() {
            "all".to_owned()
        } else {
            genre_ids
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("|")
        };
        let key = format!(
            "tmdb:discover:filler:{}:{genre_part}:{min_votes}",
            kind.word()
        );
        let mut query_parts = vec![format!(
            "sort_by=vote_average.desc&vote_count.gte={min_votes}"
        )];
        if kind == Kind::Movie {
            query_parts.push(format!(
                "with_runtime.lte={}",
                self.recommender.rows.film_tonight_max_minutes
            ));
        }
        if !genre_ids.is_empty() {
            query_parts.push(format!("with_genres={genre_part}"));
        }
        let query = query_parts.join("&");
        self.cached_hits(&key, self.tmdb_cache_min_ms(), fetch, || {
            self.tmdb.discover_hits(kind, &query)
        })
    }

    fn discover_shelf_hits(
        &self,
        cache_key: &str,
        age_ms: i64,
        kind: Kind,
        query: &str,
        pages: u32,
        fetch: bool,
    ) -> StoreResult<Vec<TmdbHit>> {
        self.cached_hits(cache_key, age_ms, fetch, || {
            self.tmdb.discover_hits_pages(kind, query, pages)
        })
    }

    fn populate_shelves_and_pools(
        &self,
        input: &mut recommender::Input,
        today: recommender::Date,
        fetch: bool,
        hit_map: &mut HashMap<TitleId, TmdbHit>,
    ) -> StoreResult<()> {
        let cfg = &self.recommender.shelves;
        let pages = cfg.discover_pages;
        let cache_ms = self.tmdb_cache_min_ms();
        let country = &self.country;
        let lang = main_language_of_country(country);
        let today_iso = today.to_iso();

        let mut push_hits = |hits: Vec<TmdbHit>| -> Vec<TitleId> {
            let mut ids = Vec::with_capacity(hits.len());
            for hit in hits {
                ids.push(hit.id.clone());
                hit_map.entry(hit.id.clone()).or_insert(hit);
            }
            ids
        };

        // 1. `new` (new_at_home): cached 1 day because dates are relative to today.
        let new_m_since = today.subtract_days(i64::from(cfg.new_movie_days)).to_iso();
        let new_s_since = today.subtract_days(i64::from(cfg.new_series_days)).to_iso();
        let new_m = push_hits(self.discover_shelf_hits(
            &format!("tmdb:shelf:new:{country}:movie"),
            DAY_MS,
            Kind::Movie,
            &format!(
                "sort_by=popularity.desc&watch_region={country}&with_watch_monetization_types=flatrate|free|ads|rent|buy&primary_release_date.gte={new_m_since}&primary_release_date.lte={today_iso}&vote_count.gte={}",
                cfg.new_movie_min_votes
            ),
            pages,
            fetch,
        )?);
        let new_s = push_hits(self.discover_shelf_hits(
            &format!("tmdb:shelf:new:{country}:series"),
            DAY_MS,
            Kind::Series,
            &format!(
                "sort_by=popularity.desc&first_air_date.gte={new_s_since}&first_air_date.lte={today_iso}&vote_count.gte={}",
                cfg.new_series_min_votes
            ),
            pages,
            fetch,
        )?);
        input.shelves.push(recommender::Shelf {
            id: "new".to_owned(),
            key: recommender::RowKey::NewAtHome,
            values: BTreeMap::new(),
            titles: interleaved(&[new_m, new_s]).iter().map(rec_id).collect(),
        });

        // 2. Genre shelves (2 liked + 2 untried for this profile).
        let chosen = recommender::shelf_genres(input);
        let mut genre_keys: Vec<String> = Vec::new();
        for key in chosen.liked.into_iter().chain(chosen.untried) {
            if !genre_keys.contains(&key) {
                genre_keys.push(key);
            }
        }
        for key in genre_keys {
            let m_ids = if let Some(gid) = genre::id_of(Kind::Movie, &key) {
                push_hits(self.discover_shelf_hits(
                    &format!("tmdb:shelf:genre:{key}:movie"),
                    cache_ms,
                    Kind::Movie,
                    &format!(
                        "sort_by=popularity.desc&with_genres={gid}&vote_count.gte={}&vote_average.gte={:.1}",
                        cfg.genre_movie_min_votes, cfg.genre_movie_min_average
                    ),
                    pages,
                    fetch,
                )?)
            } else {
                Vec::new()
            };
            let s_ids = if let Some(gid) = genre::id_of(Kind::Series, &key) {
                let min_votes = if matches!(key.as_str(), "documentary" | "reality" | "kids") {
                    cfg.genre_niche_series_min_votes
                } else {
                    cfg.genre_series_min_votes
                };
                push_hits(self.discover_shelf_hits(
                    &format!("tmdb:shelf:genre:{key}:series"),
                    cache_ms,
                    Kind::Series,
                    &format!(
                        "sort_by=popularity.desc&with_genres={gid}&vote_count.gte={min_votes}&vote_average.gte={:.1}",
                        cfg.genre_series_min_average
                    ),
                    pages,
                    fetch,
                )?)
            } else {
                Vec::new()
            };
            let mut values = BTreeMap::new();
            values.insert("genre".to_owned(), key.clone());
            input.shelves.push(recommender::Shelf {
                id: format!("genre-{key}"),
                key: recommender::RowKey::Genre,
                values,
                titles: interleaved(&[m_ids, s_ids]).iter().map(rec_id).collect(),
            });
        }

        // 3. `from_country`
        let c_m = push_hits(self.discover_shelf_hits(
            &format!("tmdb:shelf:country:{country}:{lang}:movie"),
            cache_ms,
            Kind::Movie,
            &format!(
                "sort_by=popularity.desc&with_origin_country={country}&with_original_language={lang}&vote_count.gte={}",
                cfg.country_movie_min_votes
            ),
            pages,
            fetch,
        )?);
        let c_s = push_hits(self.discover_shelf_hits(
            &format!("tmdb:shelf:country:{country}:{lang}:series"),
            cache_ms,
            Kind::Series,
            &format!(
                "sort_by=popularity.desc&with_origin_country={country}&with_original_language={lang}&vote_count.gte={}",
                cfg.country_series_min_votes
            ),
            pages,
            fetch,
        )?);
        let mut country_values = BTreeMap::new();
        country_values.insert("country".to_owned(), country.clone());
        input.shelves.push(recommender::Shelf {
            id: "from_country".to_owned(),
            key: recommender::RowKey::FromCountry,
            values: country_values,
            titles: interleaved(&[c_m, c_s]).iter().map(rec_id).collect(),
        });

        // 4. `short_films`
        let short_m = push_hits(self.discover_shelf_hits(
            "tmdb:shelf:short_films:movie",
            cache_ms,
            Kind::Movie,
            &format!(
                "sort_by=popularity.desc&with_runtime.gte={}&with_runtime.lte={}&vote_count.gte={}&vote_average.gte={:.1}",
                cfg.short_films_min_minutes,
                cfg.short_films_max_minutes,
                cfg.short_films_min_votes,
                cfg.short_films_min_average
            ),
            pages,
            fetch,
        )?);
        input.shelves.push(recommender::Shelf {
            id: "short_films".to_owned(),
            key: recommender::RowKey::ShortFilms,
            values: BTreeMap::new(),
            titles: short_m.iter().map(rec_id).collect(),
        });

        // 5. `short_series` (mini series, with_type=2)
        let short_s = push_hits(self.discover_shelf_hits(
            "tmdb:shelf:short_series:series",
            cache_ms,
            Kind::Series,
            &format!(
                "sort_by=popularity.desc&with_type=2&vote_count.gte={}",
                cfg.short_series_min_votes
            ),
            pages,
            fetch,
        )?);
        input.shelves.push(recommender::Shelf {
            id: "short_series".to_owned(),
            key: recommender::RowKey::ShortSeries,
            values: BTreeMap::new(),
            titles: short_s.iter().map(rec_id).collect(),
        });

        // 6. `true_story` (keyword 9672)
        let true_m = push_hits(self.discover_shelf_hits(
            "tmdb:shelf:true_story:movie",
            cache_ms,
            Kind::Movie,
            &format!(
                "sort_by=popularity.desc&with_keywords=9672&vote_count.gte={}&vote_average.gte={:.1}",
                cfg.true_story_movie_min_votes, cfg.true_story_movie_min_average
            ),
            pages,
            fetch,
        )?);
        let true_s = push_hits(self.discover_shelf_hits(
            "tmdb:shelf:true_story:series",
            cache_ms,
            Kind::Series,
            &format!(
                "sort_by=popularity.desc&with_keywords=9672&vote_count.gte={}",
                cfg.true_story_series_min_votes
            ),
            pages,
            fetch,
        )?);
        input.shelves.push(recommender::Shelf {
            id: "true_story".to_owned(),
            key: recommender::RowKey::TrueStory,
            values: BTreeMap::new(),
            titles: interleaved(&[true_m, true_s]).iter().map(rec_id).collect(),
        });

        // 7. `classics` (> 20 years old)
        let classics_before = today
            .subtract_months(cfg.classics_min_age_years.saturating_mul(12))
            .to_iso();
        let classic_m = push_hits(self.discover_shelf_hits(
            "tmdb:shelf:classics:movie",
            cache_ms,
            Kind::Movie,
            &format!(
                "sort_by=popularity.desc&primary_release_date.lte={classics_before}&vote_count.gte={}&vote_average.gte={:.1}",
                cfg.classics_min_votes, cfg.classics_min_average
            ),
            pages,
            fetch,
        )?);
        input.shelves.push(recommender::Shelf {
            id: "classics".to_owned(),
            key: recommender::RowKey::Classics,
            values: BTreeMap::new(),
            titles: classic_m.iter().map(rec_id).collect(),
        });

        // 8. `which_liked` pools (most voted globally + country C in its main language).
        let ask_cfg = &self.recommender.asking;
        let ask_m = push_hits(self.discover_shelf_hits(
            "tmdb:asking:global:movie",
            cache_ms,
            Kind::Movie,
            "sort_by=vote_count.desc",
            ask_cfg.discover_pages,
            fetch,
        )?);
        let ask_s = push_hits(self.discover_shelf_hits(
            "tmdb:asking:global:series",
            cache_ms,
            Kind::Series,
            "sort_by=vote_count.desc",
            ask_cfg.discover_pages,
            fetch,
        )?);
        input.asking_pool = interleaved(&[ask_m, ask_s]).iter().map(rec_id).collect();

        let ask_cm = push_hits(self.discover_shelf_hits(
            &format!("tmdb:asking:country:{country}:{lang}:movie"),
            cache_ms,
            Kind::Movie,
            &format!(
                "sort_by=vote_count.desc&with_origin_country={country}&with_original_language={lang}"
            ),
            ask_cfg.country_discover_pages,
            fetch,
        )?);
        let ask_cs = push_hits(self.discover_shelf_hits(
            &format!("tmdb:asking:country:{country}:{lang}:series"),
            cache_ms,
            Kind::Series,
            &format!(
                "sort_by=vote_count.desc&with_origin_country={country}&with_original_language={lang}"
            ),
            ask_cfg.country_discover_pages,
            fetch,
        )?);
        input.asking_country_pool = interleaved(&[ask_cm, ask_cs]).iter().map(rec_id).collect();

        // 9. Weekly country chart (stored in SQLite, refreshed in background).
        if let Some(chart) = self.chart.stored(&self.store)? {
            input.chart_list = Some(recommender::ChartList {
                list: chart.list.clone(),
                country: chart.country.clone(),
                titles: chart.interleaved_ids().iter().map(rec_id).collect(),
            });
        }
        Ok(())
    }

    // Rows --------------------------------------------------------------------

    /// Builds a `recommender::Input` purely from SQLite (zero network calls). Used for instant local
    /// rebuilds after mutations (`PUT /api/watched`, `PUT /api/saved`, failed play) and `GET /api/history`.
    pub fn build_recommender_input_local(
        &self,
        profile: &Profile,
    ) -> StoreResult<recommender::Input> {
        let watch = self
            .watch(&profile.id)?
            .map(|held| held.body)
            .unwrap_or_default();
        let now = now_ms();
        let today = day_of(now);
        let mut input = self.base_recommender_input(profile, &watch, now, &today)?;

        // Load all watched + seen_elsewhere + saved titles & shows from cache so seeds/history are exact.
        let mut needed: Vec<TitleId> = watch.touched().into_iter().collect();
        for item in &input.seen_elsewhere {
            if let Some(id) = couch_id(&item.title)
                && !needed.contains(&id)
            {
                needed.push(id);
            }
        }
        for id in &watch.saved {
            if !needed.contains(id) {
                needed.push(id.clone());
            }
        }
        self.populate_cached_titles(&profile.household, &needed, &mut input.titles, true)?;
        let (active_seeds, _) = recommender::compute_seeds(&input);

        // Read cached TMDB lists & pools only (never calls TMDB).
        let mut extra_ids: BTreeSet<TitleId> = BTreeSet::new();
        for seed in &active_seeds {
            let Some(seed_id) = couch_id(&seed.id) else {
                continue;
            };
            let mut entries = Vec::new();
            let page1 = self.seed_recommendations(&seed_id, 1, false)?;
            for (idx, hit) in page1.iter().enumerate() {
                extra_ids.insert(hit.id.clone());
                entries.push(recommender::SeedListEntry {
                    id: rec_id(&hit.id),
                    rank: idx + 1,
                    from_similar: false,
                });
            }
            if seed.final_weight + 1e-9 >= self.recommender.candidates.seed_page2_min_weight {
                let page2 = self.seed_recommendations(&seed_id, 2, false)?;
                for (idx, hit) in page2.iter().enumerate() {
                    extra_ids.insert(hit.id.clone());
                    entries.push(recommender::SeedListEntry {
                        id: rec_id(&hit.id),
                        rank: 20 + idx + 1,
                        from_similar: false,
                    });
                }
            }
            if entries.len() < self.recommender.candidates.similar_fallback_threshold {
                let sim = self.seed_similar(&seed_id, false)?;
                for (idx, hit) in sim.iter().enumerate() {
                    extra_ids.insert(hit.id.clone());
                    entries.push(recommender::SeedListEntry {
                        id: rec_id(&hit.id),
                        rank: idx + 1,
                        from_similar: true,
                    });
                }
            }
            if !entries.is_empty() {
                input.seed_lists.insert(seed.id.clone(), entries);
            }
            if let Some(col_id) = input
                .titles
                .get(&seed.id)
                .and_then(|facts| facts.collection)
            {
                let parts = self.collection_parts(col_id, false)?;
                if !parts.is_empty() {
                    for hit in &parts {
                        extra_ids.insert(hit.id.clone());
                    }
                    input.collections.insert(
                        col_id,
                        parts.into_iter().map(|hit| rec_id(&hit.id)).collect(),
                    );
                }
            }
        }

        let trending = self.trending_week_hits(false)?;
        let stream_m = self.discover_streaming_hits(Kind::Movie, false)?;
        let stream_s = self.discover_streaming_hits(Kind::Series, false)?;
        let popular_ids = interleaved(&[
            trending.iter().map(|hit| hit.id.clone()).collect(),
            stream_m.iter().map(|hit| hit.id.clone()).collect(),
            stream_s.iter().map(|hit| hit.id.clone()).collect(),
        ]);
        for id in &popular_ids {
            extra_ids.insert(id.clone());
        }
        input.popular_pool = popular_ids.iter().map(rec_id).collect();

        let movie_genres = recommender::genres::top_tmdb_genre_ids(
            &active_seeds,
            &input.titles,
            recommender::Kind::Movie,
            self.recommender.candidates.discover_filler_top_genres,
        );
        let series_genres = recommender::genres::top_tmdb_genre_ids(
            &active_seeds,
            &input.titles,
            recommender::Kind::Series,
            self.recommender.candidates.discover_filler_top_genres,
        );
        let m_fill_genre = if movie_genres.is_empty() {
            Vec::new()
        } else {
            self.discover_filler_hits(Kind::Movie, &movie_genres, false)?
        };
        let m_fill_all = self.discover_filler_hits(Kind::Movie, &[], false)?;
        let s_fill_genre = if series_genres.is_empty() {
            Vec::new()
        } else {
            self.discover_filler_hits(Kind::Series, &series_genres, false)?
        };
        let s_fill_all = self.discover_filler_hits(Kind::Series, &[], false)?;
        for hit in m_fill_genre
            .iter()
            .chain(&m_fill_all)
            .chain(&s_fill_genre)
            .chain(&s_fill_all)
        {
            extra_ids.insert(hit.id.clone());
        }
        input.movie_fillers = m_fill_genre.iter().map(|hit| rec_id(&hit.id)).collect();
        input.movie_general_fillers = m_fill_all.iter().map(|hit| rec_id(&hit.id)).collect();
        input.series_fillers = s_fill_genre.iter().map(|hit| rec_id(&hit.id)).collect();
        input.series_general_fillers = s_fill_all.iter().map(|hit| rec_id(&hit.id)).collect();

        let today_date = recommender::Date::from_unix_ms(now);
        let mut shelf_hits = HashMap::new();
        self.populate_shelves_and_pools(&mut input, today_date, false, &mut shelf_hits)?;
        for id in shelf_hits.into_keys() {
            extra_ids.insert(id);
        }
        if let Some(chart) = &input.chart_list {
            for id in &chart.titles {
                if let Some(cid) = couch_id(id) {
                    extra_ids.insert(cid);
                }
            }
        }

        let extra_vec: Vec<TitleId> = extra_ids
            .into_iter()
            .filter(|id| !input.titles.contains_key(&rec_id(id)))
            .collect();
        // Unwatched candidates only need `Title` (including `seasons`), never per-episode `Show` rows.
        self.populate_cached_titles(&profile.household, &extra_vec, &mut input.titles, false)?;
        Ok(input)
    }

    /// Recomputes and stores this profile's rows immediately from cached SQLite data (zero network calls).
    pub fn rebuild_rows_local(&self, profile: &Profile) -> StoreResult<()> {
        let _rows_guard = locked(&self.rows_save_lock);
        let prior = self.rows(&profile.id)?;
        let watch = self
            .watch(&profile.id)?
            .map(|held| held.body)
            .unwrap_or_default();
        let mut input = self.build_recommender_input_local(profile)?;
        if let Some(prior_dated) = &prior
            && prior_dated.body.built_day_or(prior_dated.at_ms) == input.today
            && let Some(kept) = prior_which_liked(&prior_dated.body)
        {
            input.keep_which_liked = Some(kept);
        }
        let output = recommender::recommend(&input);
        let is_complete = prior.as_ref().is_some_and(|rows| rows.body.is_complete);
        let rules = prior.map_or(0, |rows| rows.body.rules);
        self.save_rows_and_build(
            &profile.id,
            output,
            is_complete,
            rules,
            watch.latest_play_ms(),
        )
    }

    fn save_rows_and_build(
        &self,
        profile_id: &str,
        output: recommender::Output,
        is_complete: bool,
        rules: u32,
        watch_play_ms: i64,
    ) -> StoreResult<()> {
        let mut held = self.row_builds(profile_id)?.unwrap_or_default();
        let last_id = held.builds.iter().map(|build| build.id).max().unwrap_or(0);
        let build_id = now_ms().max(last_id + 1);
        let log_play_ms = self.keep.last_play_at(profile_id)?.unwrap_or(0);
        let last_play_ms = watch_play_ms.max(log_play_ms);
        let extended: BTreeMap<String, Vec<TitleId>> = output
            .extended_rows
            .iter()
            .map(|(row_id, ids)| {
                let mapped: Vec<TitleId> = ids
                    .iter()
                    .filter_map(couch_id)
                    .take(recommender::ROW_EXTENDED_MAX)
                    .collect();
                (row_id.clone(), mapped)
            })
            .collect();
        let rows = rows_from_output(output, is_complete, rules, build_id, last_play_ms);
        held.builds.push(RowBuild {
            id: build_id,
            rows: extended,
        });
        trim_row_builds(&mut held, ROW_BUILDS_MAX);
        self.store
            .save_two_parts(profile_id, ROW_BUILDS, &held, ROWS, &rows)?;
        Ok(())
    }

    /// Clears a title's dislike automatically when playback crosses the "really started" border
    /// (10 minutes or 40% of runtime, whichever comes first). Returns true when a dislike was cleared.
    pub fn clear_dislike_if_real_start(
        &self,
        profile: &Profile,
        title_id: &TitleId,
        position_ms: u64,
        duration_ms: Option<u64>,
    ) -> StoreResult<bool> {
        if !self.keep.is_disliked(&profile.id, title_id.as_str())? {
            return Ok(false);
        }
        let runtime_ms = duration_ms.unwrap_or(0);
        let fallback_minutes = if runtime_ms > 0 {
            None
        } else {
            self.store
                .title_for(&profile.household, title_id, ENGLISH)?
                .and_then(|title| title.minutes)
        };
        if !recommender::is_real_start(
            position_ms,
            runtime_ms,
            0.0,
            fallback_minutes,
            false,
            &self.recommender,
        ) {
            return Ok(false);
        }
        let removed =
            self.keep
                .set_disliked(&profile.household, &profile.id, title_id.as_str(), false)?;
        if removed {
            self.rebuild_rows_local(profile)?;
        }
        Ok(removed)
    }

    /// Runs the v1 recommender pipeline for `profile`:
    /// 1. Compute top-15 seeds from watch history + saved state.
    /// 2. Fetch TMDB lists (`/recommendations`, `/similar` fallback, `/collection`, `/trending/all/week`,
    ///    `/discover` pools & fillers) using raw list entries for first-pass scoring.
    /// 3. Fetch full TMDB details for at most `details_fetch_limit` (150) top candidates, then assemble the page.
    pub fn build_rows(&self, profile: &Profile, is_complete: bool) -> LibraryResult<()> {
        self.build_rows_internal(profile, is_complete, false)
    }

    /// Rebuilds rows after a `seen_elsewhere` tick, keeping today's `which_liked` cards intact so
    /// the ticked card stays visible until the next day or a full rebuild.
    pub fn build_rows_after_elsewhere(&self, profile: &Profile) -> LibraryResult<()> {
        self.build_rows_internal(profile, true, true)
    }

    fn build_rows_internal(
        &self,
        profile: &Profile,
        is_complete: bool,
        preserve_asking: bool,
    ) -> LibraryResult<()> {
        let watch = self
            .watch(&profile.id)?
            .map(|held| held.body)
            .unwrap_or_default();
        let now = now_ms();
        let today = day_of(now);
        let today_date = recommender::Date::from_unix_ms(now);
        let mut touched = watch.touched();
        for row in self.keep.seen_elsewhere(&profile.id)? {
            if let Some(id) = TitleId::parse(&row.title_id) {
                touched.insert(id);
            }
        }
        let watched_base: Vec<TitleId> = touched.iter().cloned().collect();
        let saved_only_base: Vec<TitleId> = watch
            .saved
            .iter()
            .filter(|id| !touched.contains(*id))
            .cloned()
            .collect();
        let mut base_ids: Vec<TitleId> = watched_base.clone();
        base_ids.extend(saved_only_base.iter().cloned());
        if is_complete {
            // Watched seed candidates fetch details + page-1 recommendations in one TMDB call
            // when missing or stale (#29).
            self.load_titles_with_recommendations(&watched_base)?;
            self.load_titles(&saved_only_base)?;
        }

        let mut input = self.base_recommender_input(profile, &watch, now, &today)?;
        self.populate_cached_titles(&profile.household, &base_ids, &mut input.titles, true)?;
        let mut had_missing_error = false;

        // Refresh legacy watched titles lacking release_dates/collection info so seed collections work.
        if is_complete {
            let missing_watched: Vec<TitleId> = watched_base
                .iter()
                .filter(|id| {
                    id.tmdb_ref().is_some()
                        && input.titles.get(&rec_id(id)).is_some_and(|facts| {
                            !facts.has_release_info || facts.has_country_provider.is_none()
                        })
                })
                .cloned()
                .collect();
            let missing_saved: Vec<TitleId> = saved_only_base
                .iter()
                .filter(|id| {
                    id.tmdb_ref().is_some()
                        && input.titles.get(&rec_id(id)).is_some_and(|facts| {
                            !facts.has_release_info || facts.has_country_provider.is_none()
                        })
                })
                .cloned()
                .collect();
            if !missing_watched.is_empty() {
                let refreshed = self.refresh_missing_info(&missing_watched, true)?;
                had_missing_error |= refreshed.had_error;
                if !refreshed.ids.is_empty() {
                    self.populate_cached_titles(
                        &profile.household,
                        &refreshed.ids,
                        &mut input.titles,
                        true,
                    )?;
                }
            }
            if !missing_saved.is_empty() {
                let refreshed = self.refresh_missing_info(&missing_saved, false)?;
                had_missing_error |= refreshed.had_error;
                if !refreshed.ids.is_empty() {
                    self.populate_cached_titles(
                        &profile.household,
                        &refreshed.ids,
                        &mut input.titles,
                        true,
                    )?;
                }
            }
        }

        // Stage 1: seeds.
        let (active_seeds, _) = recommender::compute_seeds(&input);
        let seeds_to_fetch: Vec<recommender::SeedResult> = if is_complete {
            active_seeds.clone()
        } else {
            active_seeds.iter().take(QUICK_SEEDS_MAX).cloned().collect()
        };

        // Stage 2: fetch TMDB lists & pools in parallel, keeping raw `TmdbHit`s for first pass.
        let mut hit_map: HashMap<TitleId, TmdbHit> = HashMap::new();
        let seed_outputs = in_parallel(
            &seeds_to_fetch,
            TMDB_THREADS,
            |seed| -> StoreResult<SeedFetchOutput> {
                let Some(seed_id) = couch_id(&seed.id) else {
                    return Ok(SeedFetchOutput {
                        seed_id: seed.id.clone(),
                        entries: Vec::new(),
                        hits: Vec::new(),
                        collection_id: None,
                        collection_hits: Vec::new(),
                    });
                };
                let mut hits = Vec::new();
                let mut entries = Vec::new();
                let page1 = self.seed_recommendations(&seed_id, 1, true)?;
                for (idx, hit) in page1.into_iter().enumerate() {
                    entries.push(recommender::SeedListEntry {
                        id: rec_id(&hit.id),
                        rank: idx + 1,
                        from_similar: false,
                    });
                    hits.push(hit);
                }
                if is_complete
                    && seed.final_weight + 1e-9 >= self.recommender.candidates.seed_page2_min_weight
                {
                    let page2 = self.seed_recommendations(&seed_id, 2, true)?;
                    for (idx, hit) in page2.into_iter().enumerate() {
                        entries.push(recommender::SeedListEntry {
                            id: rec_id(&hit.id),
                            rank: 20 + idx + 1,
                            from_similar: false,
                        });
                        hits.push(hit);
                    }
                }
                if entries.len() < self.recommender.candidates.similar_fallback_threshold {
                    let sim = self.seed_similar(&seed_id, true)?;
                    for (idx, hit) in sim.into_iter().enumerate() {
                        entries.push(recommender::SeedListEntry {
                            id: rec_id(&hit.id),
                            rank: idx + 1,
                            from_similar: true,
                        });
                        hits.push(hit);
                    }
                }
                let (collection_id, collection_hits) = if let Some(col_id) = input
                    .titles
                    .get(&seed.id)
                    .and_then(|facts| facts.collection)
                {
                    let parts = self.collection_parts(col_id, true)?;
                    if parts.is_empty() {
                        (None, Vec::new())
                    } else {
                        (Some(col_id), parts)
                    }
                } else {
                    (None, Vec::new())
                };
                Ok(SeedFetchOutput {
                    seed_id: seed.id.clone(),
                    entries,
                    hits,
                    collection_id,
                    collection_hits,
                })
            },
        );
        for outcome in seed_outputs {
            let output = outcome?;
            for hit in output.hits {
                hit_map.entry(hit.id.clone()).or_insert(hit);
            }
            if !output.entries.is_empty() {
                input.seed_lists.insert(output.seed_id, output.entries);
            }
            if let Some(col_id) = output.collection_id {
                let ids = output
                    .collection_hits
                    .iter()
                    .map(|hit| rec_id(&hit.id))
                    .collect();
                for hit in output.collection_hits {
                    hit_map.entry(hit.id.clone()).or_insert(hit);
                }
                input.collections.insert(col_id, ids);
            }
        }

        // Non-personal pools (trending/week + Discover streaming flatrate|free|ads).
        let trending = self.trending_week_hits(true)?;
        let stream_m = self.discover_streaming_hits(Kind::Movie, true)?;
        let stream_s = self.discover_streaming_hits(Kind::Series, true)?;
        let mut popular_ids = interleaved(&[
            trending.iter().map(|hit| hit.id.clone()).collect(),
            stream_m.iter().map(|hit| hit.id.clone()).collect(),
            stream_s.iter().map(|hit| hit.id.clone()).collect(),
        ]);
        // Fallback to household catalogues only if TMDB pools returned nothing at all.
        if popular_ids.is_empty() {
            popular_ids = self.popular(&profile.household)?;
        }
        for hit in trending.into_iter().chain(stream_m).chain(stream_s) {
            hit_map.entry(hit.id.clone()).or_insert(hit);
        }
        input.popular_pool = popular_ids.iter().map(rec_id).collect();

        // Discover fillers for film_tonight and series_to_start.
        let movie_genres = recommender::genres::top_tmdb_genre_ids(
            &active_seeds,
            &input.titles,
            recommender::Kind::Movie,
            self.recommender.candidates.discover_filler_top_genres,
        );
        let series_genres = recommender::genres::top_tmdb_genre_ids(
            &active_seeds,
            &input.titles,
            recommender::Kind::Series,
            self.recommender.candidates.discover_filler_top_genres,
        );
        let m_fill_genre = if !movie_genres.is_empty() {
            self.discover_filler_hits(Kind::Movie, &movie_genres, is_complete)?
        } else {
            Vec::new()
        };
        let m_fill_all = self.discover_filler_hits(Kind::Movie, &[], is_complete)?;
        let s_fill_genre = if !series_genres.is_empty() {
            self.discover_filler_hits(Kind::Series, &series_genres, is_complete)?
        } else {
            Vec::new()
        };
        let s_fill_all = self.discover_filler_hits(Kind::Series, &[], is_complete)?;
        input.movie_fillers = m_fill_genre.iter().map(|hit| rec_id(&hit.id)).collect();
        input.movie_general_fillers = m_fill_all.iter().map(|hit| rec_id(&hit.id)).collect();
        input.series_fillers = s_fill_genre.iter().map(|hit| rec_id(&hit.id)).collect();
        input.series_general_fillers = s_fill_all.iter().map(|hit| rec_id(&hit.id)).collect();
        for hit in m_fill_genre
            .into_iter()
            .chain(m_fill_all)
            .chain(s_fill_genre)
            .chain(s_fill_all)
        {
            hit_map.entry(hit.id.clone()).or_insert(hit);
        }

        // Shelves, asking pools, and weekly country chart (quick first page reads cache only).
        self.populate_shelves_and_pools(&mut input, today_date, is_complete, &mut hit_map)?;

        // Populate first-pass facts: cached full titles when present, else raw `TmdbHit`s (zero detail calls).
        // Legacy pre-v1 cached titles lack vote/provider fields, so overlay fresh hit metrics for first-pass ranking.
        let mut all_hit_ids: Vec<TitleId> = hit_map
            .keys()
            .filter(|id| !input.titles.contains_key(&rec_id(id)))
            .cloned()
            .collect();
        if let Some(chart) = &input.chart_list {
            for id in &chart.titles {
                if let Some(cid) = couch_id(id)
                    && !input.titles.contains_key(id)
                    && !all_hit_ids.contains(&cid)
                {
                    all_hit_ids.push(cid);
                }
            }
        }
        self.populate_cached_titles(&profile.household, &all_hit_ids, &mut input.titles, false)?;
        let mut first_pass_input = input.clone();
        for (id, hit) in &hit_map {
            let key = rec_id(id);
            match first_pass_input.titles.get_mut(&key) {
                Some(facts) if facts.has_country_provider.is_none() => {
                    if hit.vote_count > 0 {
                        facts.vote_average = clean_non_neg(hit.vote_average);
                        facts.vote_count = hit.vote_count;
                    }
                    let hit_pop = clean_non_neg(hit.popularity);
                    if hit_pop > facts.popularity {
                        facts.popularity = hit_pop;
                    }
                    if hit.has_poster {
                        facts.has_poster = true;
                    }
                    if hit.has_backdrop {
                        facts.has_backdrop = true;
                    }
                }
                Some(_) => {}
                None => {
                    first_pass_input.titles.insert(key, facts_from_hit(hit));
                }
            }
        }

        // Stage 3: first-pass top <= 150 personal candidates plus shelf/asking/chart candidates ->
        // fetch full TMDB details within the existing rate limit.
        let mut to_fetch: Vec<TitleId> = recommender::first_pass_candidates(&first_pass_input)
            .into_iter()
            .filter_map(|id| couch_id(&id))
            .collect();
        if !is_complete {
            to_fetch.truncate(QUICK_CANDIDATES_MAX);
        } else {
            let mut seen_fetch: HashSet<TitleId> = to_fetch.iter().cloned().collect();
            for id in recommender::shelf_details_candidates(&first_pass_input) {
                if let Some(cid) = couch_id(&id)
                    && seen_fetch.insert(cid.clone())
                {
                    to_fetch.push(cid);
                }
            }
        }
        let failed = self.load_titles(&to_fetch)?;
        if failed > 0 {
            had_missing_error = true;
            note(&format!(
                "rows of {}: {failed} titles could not be read",
                profile.id
            ));
        }
        self.populate_cached_titles(&profile.household, &to_fetch, &mut input.titles, false)?;

        // Refresh any legacy candidate titles in this set missing release_dates/collection info.
        if is_complete {
            let need_info: Vec<TitleId> = to_fetch
                .iter()
                .filter(|id| {
                    id.tmdb_ref().is_some()
                        && input.titles.get(&rec_id(id)).is_some_and(|facts| {
                            !facts.has_release_info || facts.has_country_provider.is_none()
                        })
                })
                .cloned()
                .collect();
            if !need_info.is_empty() {
                let refreshed = self.refresh_missing_info(&need_info, false)?;
                had_missing_error |= refreshed.had_error;
                if !refreshed.ids.is_empty() {
                    self.populate_cached_titles(
                        &profile.household,
                        &refreshed.ids,
                        &mut input.titles,
                        false,
                    )?;
                }
            }
        }

        // Re-read current watch state, dislikes and `seen_elsewhere` under `rows_save_lock` right
        // before final assembly so an in-flight background build never overwrites a concurrent
        // `PUT /api/watched`, `POST /api/places`, or toggle made while TMDB fetches were running.
        let _rows_guard = locked(&self.rows_save_lock);
        let latest_watch = self
            .watch(&profile.id)?
            .map(|held| held.body)
            .unwrap_or_default();
        let fresh = self.base_recommender_input(profile, &latest_watch, now, &today)?;
        input.movies = fresh.movies;
        input.episodes = fresh.episodes;
        input.saved = fresh.saved;
        input.dismissed_continue = fresh.dismissed_continue;
        input.disliked = fresh.disliked;
        input.failed_plays = fresh.failed_plays;
        input.seen_elsewhere = fresh.seen_elsewhere;
        let extra_watch_ids: Vec<TitleId> = latest_watch
            .touched()
            .into_iter()
            .chain(latest_watch.saved.iter().cloned())
            .filter(|id| !input.titles.contains_key(&rec_id(id)))
            .collect();
        if !extra_watch_ids.is_empty() {
            self.populate_cached_titles(
                &profile.household,
                &extra_watch_ids,
                &mut input.titles,
                true,
            )?;
        }
        if preserve_asking
            && let Some(prior_dated) = self.rows(&profile.id)?
            && prior_dated.body.built_day_or(prior_dated.at_ms) == today
            && let Some(kept) = prior_which_liked(&prior_dated.body)
        {
            input.keep_which_liked = Some(kept);
        }

        // Final deterministic recommender pass using ONLY titles with full cached details in store.
        let output = recommender::recommend(&input);
        let rules = if had_missing_error { 0 } else { ROWS_RULES };
        Ok(self.save_rows_and_build(
            &profile.id,
            output,
            is_complete,
            rules,
            latest_watch.latest_play_ms(),
        )?)
    }

    fn base_recommender_input(
        &self,
        profile: &Profile,
        watch: &Watch,
        now: i64,
        today: &str,
    ) -> StoreResult<recommender::Input> {
        let mut movies = Vec::new();
        let mut episodes = Vec::new();
        for seen in &watch.seen {
            match (seen.season, seen.episode) {
                (Some(season), Some(episode)) => episodes.push(recommender::WatchEpisode {
                    title: rec_id(&seen.title),
                    season,
                    episode,
                    is_finished: seen.is_finished,
                    play_count: seen.play_count,
                    position_ms: seen.position_ms,
                    duration_ms: seen.duration_ms,
                    at: seen.at,
                    last_ms: seen.last_ms,
                }),
                _ => movies.push(recommender::WatchMovie {
                    title: rec_id(&seen.title),
                    is_finished: seen.is_finished,
                    play_count: seen.play_count,
                    position_ms: seen.position_ms,
                    duration_ms: seen.duration_ms,
                    at: seen.at,
                    last_ms: seen.last_ms,
                }),
            }
        }
        for started in &watch.started {
            // Skip synthetic NextUp rows (at == 0, position == 0, not played): the recommender computes
            // next aired episodes directly from completed episodes + Show air dates.
            if started.position_ms == 0 && started.at <= 0.0 && !started.is_played {
                continue;
            }
            if started.season == 0 && started.episode == 0 {
                movies.push(recommender::WatchMovie {
                    title: rec_id(&started.title),
                    is_finished: started.is_played,
                    play_count: started.play_count,
                    position_ms: started.position_ms,
                    duration_ms: started.duration_ms,
                    at: started.at,
                    last_ms: started.last_ms,
                });
            } else {
                episodes.push(recommender::WatchEpisode {
                    title: rec_id(&started.title),
                    season: started.season,
                    episode: started.episode,
                    is_finished: started.is_played,
                    play_count: started.play_count,
                    position_ms: started.position_ms,
                    duration_ms: started.duration_ms,
                    at: started.at,
                    last_ms: started.last_ms,
                });
            }
        }

        let saved_since = self.keep.saved_since(&profile.id)?;
        let saved: Vec<recommender::SavedItem> = watch
            .saved
            .iter()
            .map(|id| recommender::SavedItem {
                title: rec_id(id),
                saved_at_ms: saved_since.get(id.as_str()).copied(),
            })
            .collect();

        let dismissed_continue: BTreeMap<recommender::TitleId, i64> = self
            .keep
            .dismissed_continue(&profile.id)?
            .into_iter()
            .map(|(id, at)| (recommender::TitleId::raw(id), at))
            .collect();

        let disliked: BTreeMap<recommender::TitleId, i64> = self
            .keep
            .disliked(&profile.id)?
            .into_iter()
            .map(|(id, at)| (recommender::TitleId::raw(id), at))
            .collect();

        let failed_plays: Vec<recommender::FailedPlay> = self
            .keep
            .failed_plays(&profile.id)?
            .into_iter()
            .map(|row| recommender::FailedPlay {
                title: recommender::TitleId::raw(row.title_id),
                count: row.count,
                last_failed_ms: row.last_failed_at,
            })
            .collect();

        let cooldown = i64::from(self.recommender.hero.repeat_cooldown_days) + 1;
        let cutoff_day = recommender::Date::from_unix_ms(now)
            .subtract_days(cooldown)
            .to_iso();
        let recent_heroes: Vec<recommender::HeroShown> = self
            .keep
            .recent_heroes(&profile.id, &cutoff_day)?
            .into_iter()
            .map(|row| recommender::HeroShown {
                title: recommender::TitleId::raw(row.title_id),
                day: row.day,
            })
            .collect();

        let seen_elsewhere: Vec<recommender::SeenElsewhere> = self
            .keep
            .seen_elsewhere(&profile.id)?
            .into_iter()
            .map(|row| recommender::SeenElsewhere {
                title: recommender::TitleId::raw(row.title_id),
                seen_at_ms: row.seen_at,
                episodes: row.episodes,
            })
            .collect();

        let asking_shown: Vec<recommender::AskingShown> = self
            .keep
            .shown_in_row(&profile.id, "which_liked")?
            .into_iter()
            .map(|row| recommender::AskingShown {
                title: recommender::TitleId::raw(row.title_id),
                day: row.day,
            })
            .collect();

        Ok(recommender::Input {
            profile_id: profile.id.clone(),
            country: self.country.clone(),
            today: today.to_owned(),
            now_ms: now,
            config: self.recommender.clone(),
            movies,
            episodes,
            seen_elsewhere,
            saved,
            dismissed_continue,
            disliked,
            failed_plays,
            recent_heroes,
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
            asking_shown,
            keep_which_liked: None,
            chart_list: None,
        })
    }

    fn populate_cached_titles(
        &self,
        household: &str,
        ids: &[TitleId],
        out: &mut BTreeMap<recommender::TitleId, recommender::TitleFacts>,
        load_shows: bool,
    ) -> StoreResult<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut need_shows: Vec<(TitleId, recommender::TitleId)> = Vec::new();
        self.store.visit_title_bodies(household, ids, |id, raw| {
            let slim: SlimTitle = serde_json::from_str(raw)?;
            let key = rec_id(&slim.id);
            let keep_show = !load_shows
                && slim.kind == Kind::Series
                && out
                    .get(&key)
                    .is_some_and(|prev| !prev.aired_episodes.is_empty());
            if (load_shows || keep_show) && slim.kind == Kind::Series {
                need_shows.push((id.clone(), key.clone()));
            }
            out.insert(key, facts_from_slim_title(slim, &self.country));
            Ok(())
        })?;
        for (id, key) in need_shows {
            if let Some(show) = self.store.show_for(household, &id)?.map(|dated| dated.body)
                && let Some(facts) = out.get_mut(&key)
            {
                facts.aired_episodes = aired_episodes_from_show(&show);
            }
        }
        Ok(())
    }

    pub fn rows(&self, profile_id: &str) -> StoreResult<Option<Dated<Rows>>> {
        self.store.part(profile_id, ROWS)
    }

    pub fn row_builds(&self, profile_id: &str) -> StoreResult<Option<RowBuilds>> {
        Ok(self
            .store
            .part::<RowBuilds>(profile_id, ROW_BUILDS)?
            .map(|dated| dated.body))
    }

    /// Pins `build_id` as the build last served to `/api/home` so background rebuilds do not evict it.
    pub fn mark_served_build(&self, profile_id: &str, build_id: i64) -> StoreResult<()> {
        if build_id <= 0 {
            return Ok(());
        }
        let mut held = self.row_builds(profile_id)?.unwrap_or_default();
        if held.served_build == Some(build_id) {
            return Ok(());
        }
        if held.builds.iter().any(|build| build.id == build_id) {
            held.served_build = Some(build_id);
            self.store.save_part(profile_id, ROW_BUILDS, &held)?;
        }
        Ok(())
    }

    // Live TV -----------------------------------------------------------------

    /// Current in-memory Live TV index for `household` (zero disk or SQLite work).
    pub fn live_index(&self, household: &str) -> Option<Arc<HouseholdLiveIndex>> {
        locked(&self.live_indexes).get(household).map(Arc::clone)
    }

    /// Legacy view synthesized purely from the in-memory index (zero SQLite read).
    pub fn live_tv(&self, household: &str) -> StoreResult<Option<Dated<LiveGuide>>> {
        let Some(index) = self.live_index(household) else {
            return Ok(None);
        };
        let events = self.tv_guides.events_snapshot();
        let at_ms = index.channels_at.max(index.guide_at);
        Ok(Some(Dated {
            body: index.to_legacy_guide(&events, &self.tv_guides.config),
            at_ms,
        }))
    }

    /// By id, strictly from the in-memory index.
    pub fn channel_names(&self, household: &str) -> StoreResult<HashMap<String, String>> {
        Ok(self
            .live_index(household)
            .map_or_else(HashMap::new, |index| index.channel_names()))
    }

    /// Strictly from the in-memory index.
    pub fn has_live_tv(&self, household: &str) -> StoreResult<bool> {
        Ok(self
            .live_index(household)
            .is_some_and(|index| index.has_channels()))
    }

    /// True when the household's live TV lineup is missing or outdated due to rules, clock,
    /// `COUCH_TV_GUIDES` settings, or official channel list changes.
    pub fn live_tv_needs_immediate_refresh(&self, household: &str) -> bool {
        let Some(index) = self.live_index(household) else {
            return true;
        };
        index.rules != live::LIVE_RULES
            || index.clock != self.guide_clock
            || index.config_hash != self.tv_guides.config_hash()
            || index.official_hash != self.tv_guides.official_hash()
    }

    fn live_gate(&self, household: &str) -> Arc<LiveHouseholdGate> {
        let mut gates = locked(&self.live_gates);
        Arc::clone(
            gates
                .entry(household.to_owned())
                .or_insert_with(|| Arc::new(LiveHouseholdGate::default())),
        )
    }

    /// Refreshes shared official per-country channel lists and event guides in the background.
    fn rebuild_live_indexes(&self) {
        for household in &self.households {
            let gate = self.live_gate(&household.label);
            let _guard = locked(&gate.lock);
            let official_channels = self.tv_guides.channels_snapshot();
            if let Ok(Some(dated)) = self.store.live_lineup::<StoredLiveLineup>(&household.label) {
                let rebuilt = HouseholdLiveIndex::build(
                    &household.label,
                    &self.country,
                    dated.body,
                    &self.tv_guides,
                    &official_channels,
                );
                locked(&self.live_indexes).insert(household.label.clone(), Arc::new(rebuilt));
            }
        }
    }

    pub fn refresh_tv_guides(&self) -> bool {
        self.refresh_tv_guides_until(|| false)
    }

    pub fn refresh_tv_guides_until(&self, is_stopping: impl Fn() -> bool) -> bool {
        let channels_changed =
            self.tv_guides
                .refresh_due(&self.store, self.store.clock_ms(), is_stopping);
        if channels_changed {
            self.rebuild_live_indexes();
        }
        channels_changed
    }

    #[doc(hidden)]
    pub fn set_test_tv_routes(&self, routes: crate::fetch::TestMediaRoutes) {
        self.tv_guides.set_test_routes(routes);
        self.rebuild_live_indexes();
    }

    #[doc(hidden)]
    pub fn set_test_live_lineup(
        &self,
        household: &str,
        lineup: StoredLiveLineup,
    ) -> StoreResult<()> {
        let gate = self.live_gate(household);
        let _guard = locked(&gate.lock);
        let now = lineup.channels_at.max(self.store.clock_ms());
        let LogosAndNumbers { logos, numbers } = logos_and_numbers(household, &lineup.channels);
        let cutoff_ms = now.saturating_sub(LIVE_NUMBER_HOLD_DAYS * DAY_MS);
        self.store
            .save_live_lineup(household, &lineup, &logos, &numbers, cutoff_ms, now)?;
        let official_channels = self.tv_guides.channels_snapshot();
        let index = HouseholdLiveIndex::build(
            household,
            &self.country,
            lineup,
            &self.tv_guides,
            &official_channels,
        );
        locked(&self.live_indexes).insert(household.to_owned(), Arc::new(index));
        locked(&self.live_empty_since).remove(household);
        locked(&self.live_guide_checked_at).remove(household);
        gate.channels_gen.fetch_add(1, Ordering::Release);
        gate.guide_gen.fetch_add(1, Ordering::Release);
        Ok(())
    }

    fn finish_empty_live_channels(
        &self,
        household: &str,
        gate: &LiveHouseholdGate,
        start_channels_gen: u64,
        held: Option<&Arc<HouseholdLiveIndex>>,
        config_hash: &str,
        official_hash: &str,
        now: i64,
    ) -> StoreResult<bool> {
        let has_channels = held.is_some_and(|idx| idx.has_channels());
        if has_channels {
            let mut empty_since = locked(&self.live_empty_since);
            match empty_since.get(household).copied() {
                Some(first_at) if now >= first_at => {
                    if now.saturating_sub(first_at) < LIVE_EMPTY_GRACE_MS {
                        return Ok(false);
                    }
                    empty_since.remove(household);
                }
                _ => {
                    // Hold channels for an hour from the first disabled/empty answer so a brief
                    // upstream reset does not clear Live TV.
                    empty_since.insert(household.to_owned(), now);
                    return Ok(false);
                }
            }
        } else {
            locked(&self.live_empty_since).remove(household);
        }
        let cutoff_ms = now.saturating_sub(LIVE_NUMBER_HOLD_DAYS * DAY_MS);
        let empty = StoredLiveLineup {
            rules: live::LIVE_RULES,
            clock: self.guide_clock,
            config_hash: config_hash.to_owned(),
            official_hash: official_hash.to_owned(),
            channels: Vec::new(),
            aio_programs: HashMap::new(),
            channels_at: now,
            guide_at: now,
        };
        let _guard = locked(&gate.lock);
        if gate.channels_gen.load(Ordering::Acquire) != start_channels_gen {
            return Ok(false);
        }
        self.store
            .save_live_lineup(household, &empty, &[], &[], cutoff_ms, now)?;
        let official_channels = self.tv_guides.channels_snapshot();
        let index = HouseholdLiveIndex::build(
            household,
            &self.country,
            empty,
            &self.tv_guides,
            &official_channels,
        );
        locked(&self.live_indexes).insert(household.to_owned(), Arc::new(index));
        locked(&self.live_guide_checked_at).remove(household);
        gate.channels_gen.fetch_add(1, Ordering::Release);
        gate.guide_gen.fetch_add(1, Ordering::Release);
        Ok(true)
    }

    /// Reads the household's Live TV channels (every 6h, 2h with events, 30m when empty, or
    /// immediately when rules/settings/official lists change) and AIOStreams fallback guide (every
    /// 15m, max 300 channels / 600 sources) in the background. Never called from a page request.
    /// True when anything was saved.
    pub fn refresh_live_tv(&self, owner: &Profile) -> LibraryResult<bool> {
        let now = self.store.clock_ms();
        let gate = self.live_gate(&owner.household);
        let start_channels_gen = gate.channels_gen.load(Ordering::Acquire);
        let start_guide_gen = gate.guide_gen.load(Ordering::Acquire);
        let held = self.live_index(&owner.household);
        let config_hash = self.tv_guides.config_hash().to_owned();
        let official_hash = self.tv_guides.official_hash();
        let has_pending_empty = locked(&self.live_empty_since).contains_key(&owner.household);
        let channels_every = match held.as_ref() {
            Some(idx) if !idx.has_channels() => LIVE_CHANNELS_EMPTY_MS,
            Some(idx) if idx.has_events => LIVE_CHANNELS_EVENTS_MS,
            _ => LIVE_CHANNELS_MS,
        };
        let need_channels = has_pending_empty
            || held.as_ref().is_none_or(|idx| {
                idx.rules != live::LIVE_RULES
                    || idx.config_hash != config_hash
                    || idx.official_hash != official_hash
                    || is_due_ms(now, idx.channels_at, channels_every)
            });
        let guide_checked_at = locked(&self.live_guide_checked_at)
            .get(&owner.household)
            .copied();
        let need_guide = held.as_ref().is_some_and(|idx| {
            idx.has_channels()
                && (idx.clock != self.guide_clock
                    || is_due_ms(now, guide_checked_at.unwrap_or(idx.guide_at), LIVE_GUIDE_MS))
        });
        if !need_channels && !need_guide {
            return Ok(false);
        }

        let iso = |at_ms: i64| {
            Timestamp::from_millisecond(at_ms)
                .unwrap_or(Timestamp::UNIX_EPOCH)
                .to_string()
        };
        let (from_ms, to_ms) = live::guide_window(
            self.guide_clock,
            now - LIVE_GUIDE_BACK_MS,
            now + LIVE_GUIDE_AHEAD_MS,
        );
        let from_iso = iso(from_ms);
        let to_iso = iso(to_ms);

        if need_channels {
            if !self.aio.live_tv_enabled(owner)? {
                return Ok(self.finish_empty_live_channels(
                    &owner.household,
                    &gate,
                    start_channels_gen,
                    held.as_ref(),
                    &config_hash,
                    &official_hash,
                    now,
                )?);
            }

            let raw_channels = self.aio.live_channels(owner)?;
            if raw_channels.is_empty() {
                return Ok(self.finish_empty_live_channels(
                    &owner.household,
                    &gate,
                    start_channels_gen,
                    held.as_ref(),
                    &config_hash,
                    &official_hash,
                    now,
                )?);
            }

            let cutoff_ms = now.saturating_sub(LIVE_NUMBER_HOLD_DAYS * DAY_MS);
            let held_numbers = self
                .store
                .live_channel_numbers(&owner.household, cutoff_ms)?;
            let without_numbers = self.tv_guides.countries_without_numbers();
            let rules = self.tv_guides.lineup_rules();
            let channels = crate::lineup::lineup(&raw_channels, &rules, &held_numbers, now);
            drop(raw_channels);
            drop(held_numbers);
            drop(rules);

            // Keep a compact compressed copy of `channels` so it moves into the provisional index
            // without duplicating the full channel list in memory.
            let channels_gz = compress_channels(&channels)?;
            let (selected_targets, source_ids) = {
                let official_channels = self.tv_guides.channels_snapshot();
                let provisional = StoredLiveLineup {
                    rules: live::LIVE_RULES,
                    clock: self.guide_clock,
                    config_hash: config_hash.clone(),
                    official_hash: official_hash.clone(),
                    channels,
                    aio_programs: HashMap::new(),
                    channels_at: now,
                    guide_at: now,
                };
                let provisional_index = HouseholdLiveIndex::build(
                    &owner.household,
                    &self.country,
                    provisional,
                    &self.tv_guides,
                    &official_channels,
                );
                let priority_ids = self.live_priority_channel_ids(&owner.household)?;
                let selected = provisional_index
                    .select_aio_guide_channels(&priority_ids, &self.tv_guides.config);
                let source_ids = collect_source_ids(&selected);
                let targets: Vec<SelectedGuideChannel> = selected
                    .into_iter()
                    .map(|channel| SelectedGuideChannel {
                        id: channel.id.clone(),
                        name: channel.name.clone(),
                        sources: channel.sources.clone(),
                    })
                    .collect();
                (targets, source_ids)
            };

            let mut aio_programs = HashMap::new();
            if !source_ids.is_empty() {
                match self
                    .aio
                    .live_programs(owner, &source_ids, &from_iso, &to_iso)
                {
                    Ok(raw_programs) => {
                        let by_item = parse_aio_programs(&raw_programs, self.guide_clock);
                        for target in &selected_targets {
                            let merged =
                                live::merge_programs(&target.name, &target.sources, &by_item);
                            if !merged.is_empty() {
                                aio_programs.insert(target.id.clone(), merged);
                            } else if let Some(prev) = held.as_ref()
                                && let Some(old_list) = prev.aio_programs.get(&target.id)
                            {
                                let kept: Vec<Programme> = old_list
                                    .iter()
                                    .filter(|prog| prog.end_ms > now)
                                    .cloned()
                                    .collect();
                                if !kept.is_empty() {
                                    aio_programs.insert(target.id.clone(), kept);
                                }
                            }
                        }
                        drop(by_item);
                        drop(raw_programs);
                    }
                    Err(_) => {
                        if let Some(prev) = held.as_ref() {
                            for target in &selected_targets {
                                if let Some(old_list) = prev.aio_programs.get(&target.id) {
                                    let kept: Vec<Programme> = old_list
                                        .iter()
                                        .filter(|prog| prog.end_ms > now)
                                        .cloned()
                                        .collect();
                                    if !kept.is_empty() {
                                        aio_programs.insert(target.id.clone(), kept);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            drop(selected_targets);
            drop(source_ids);
            drop(held);

            let _guard = locked(&gate.lock);
            if gate.channels_gen.load(Ordering::Acquire) != start_channels_gen {
                return Ok(false);
            }
            let channels = decompress_channels(&channels_gz)?;
            drop(channels_gz);
            let LogosAndNumbers { logos, mut numbers } =
                logos_and_numbers(&owner.household, &channels);
            // A number is for good, so none is given out for good before the official one is known.
            numbers.retain(|(_, held)| !without_numbers.contains(&held.list));
            let stored = StoredLiveLineup {
                rules: live::LIVE_RULES,
                clock: self.guide_clock,
                config_hash,
                official_hash,
                channels,
                aio_programs,
                channels_at: now,
                guide_at: now,
            };
            self.store.save_live_lineup(
                &owner.household,
                &stored,
                &logos,
                &numbers,
                cutoff_ms,
                now,
            )?;
            drop(logos);
            drop(numbers);
            let official_channels = self.tv_guides.channels_snapshot();
            let final_index = HouseholdLiveIndex::build(
                &owner.household,
                &self.country,
                stored,
                &self.tv_guides,
                &official_channels,
            );
            locked(&self.live_indexes).insert(owner.household.clone(), Arc::new(final_index));
            locked(&self.live_empty_since).remove(&owner.household);
            locked(&self.live_guide_checked_at).remove(&owner.household);
            gate.channels_gen.fetch_add(1, Ordering::Release);
            gate.guide_gen.fetch_add(1, Ordering::Release);
            return Ok(true);
        }

        let Some(index) = held else {
            return Ok(false);
        };
        let priority_ids = self.live_priority_channel_ids(&owner.household)?;
        let (selected_targets, source_ids) = {
            let selected = index.select_aio_guide_channels(&priority_ids, &self.tv_guides.config);
            let source_ids = collect_source_ids(&selected);
            let targets: Vec<SelectedGuideChannel> = selected
                .into_iter()
                .map(|channel| SelectedGuideChannel {
                    id: channel.id.clone(),
                    name: channel.name.clone(),
                    sources: channel.sources.clone(),
                })
                .collect();
            (targets, source_ids)
        };
        let clock_matches = index.clock == self.guide_clock;
        drop(index);

        if source_ids.is_empty() && clock_matches {
            locked(&self.live_guide_checked_at).insert(owner.household.clone(), now);
            return Ok(false);
        }

        let mut fetched_programs: HashMap<String, Vec<Programme>> = HashMap::new();
        if !source_ids.is_empty() {
            let raw_programs = self
                .aio
                .live_programs(owner, &source_ids, &from_iso, &to_iso)?;
            let by_item = parse_aio_programs(&raw_programs, self.guide_clock);
            for target in &selected_targets {
                let fresh = live::merge_programs(&target.name, &target.sources, &by_item);
                if !fresh.is_empty() {
                    fetched_programs.insert(target.id.clone(), fresh);
                }
            }
            drop(by_item);
            drop(raw_programs);
        }
        drop(source_ids);

        let _guard = locked(&gate.lock);
        if gate.channels_gen.load(Ordering::Acquire) != start_channels_gen
            || gate.guide_gen.load(Ordering::Acquire) != start_guide_gen
        {
            return Ok(false);
        }
        let Some(mut stored) = self
            .store
            .live_lineup::<StoredLiveLineup>(&owner.household)?
            .map(|dated| dated.body)
        else {
            return Ok(false);
        };
        let mut next_programs = HashMap::with_capacity(selected_targets.len());
        for target in selected_targets {
            if let Some(fresh) = fetched_programs.remove(&target.id) {
                next_programs.insert(target.id, fresh);
            } else if let Some(mut old_list) = stored.aio_programs.remove(&target.id) {
                old_list.retain(|prog| prog.end_ms > now);
                if !old_list.is_empty() {
                    next_programs.insert(target.id, old_list);
                }
            }
        }
        stored.aio_programs = next_programs;
        stored.clock = self.guide_clock;
        stored.guide_at = now;
        self.store
            .save_live_lineup_body(&owner.household, &stored, now)?;
        let official_channels = self.tv_guides.channels_snapshot();
        let final_index = HouseholdLiveIndex::build(
            &owner.household,
            &self.country,
            stored,
            &self.tv_guides,
            &official_channels,
        );
        locked(&self.live_indexes).insert(owner.household.clone(), Arc::new(final_index));
        locked(&self.live_guide_checked_at).remove(&owner.household);
        gate.guide_gen.fetch_add(1, Ordering::Release);
        Ok(true)
    }

    fn live_priority_channel_ids(&self, household: &str) -> StoreResult<Vec<String>> {
        let mut ids = Vec::new();
        let mut seen = HashSet::new();
        let profiles: Vec<Profile> = self
            .profiles_of(household)?
            .into_iter()
            .filter(|profile| !profile.is_locked)
            .collect();
        for profile in &profiles {
            for channel_id in self.keep.saved_channels(&profile.id)? {
                if seen.insert(channel_id.clone()) {
                    ids.push(channel_id);
                }
            }
        }
        for profile in &profiles {
            for channel_id in self
                .keep
                .most_watched_channels(&profile.id, LIVE_GUIDE_MOST_WATCHED_MAX)?
            {
                if seen.insert(channel_id.clone()) {
                    ids.push(channel_id);
                }
            }
        }
        Ok(ids)
    }
}

fn logos_and_numbers(household: &str, channels: &[crate::lineup::Channel]) -> LogosAndNumbers {
    let mut logos = Vec::new();
    let mut seen_logos = HashSet::new();
    let mut numbers = Vec::new();
    for channel in channels {
        if let Some((item_id, tag)) = &channel.logo
            && !item_id.is_empty()
            && !tag.is_empty()
        {
            let file = live::logo_file(household, item_id, tag);
            if seen_logos.insert(file.clone()) {
                logos.push((file, item_id.clone(), tag.clone()));
            }
        }
        if let Some(number) = channel.number
            && crate::lineup::is_valid_channel_number(number)
        {
            numbers.push((
                channel.id.clone(),
                crate::lineup::HeldNumber {
                    list: channel.list.clone(),
                    number,
                },
            ));
        }
    }
    LogosAndNumbers { logos, numbers }
}

/// True when `interval_ms` has passed since `past_ms`, or when `past_ms` lies in the future
/// because the system clock jumped backward.
fn is_due_ms(now: i64, past_ms: i64, interval_ms: i64) -> bool {
    !(0..interval_ms).contains(&now.saturating_sub(past_ms))
}

fn compress_channels(channels: &[crate::lineup::Channel]) -> StoreResult<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    serde_json::to_writer(&mut encoder, channels)?;
    Ok(encoder.finish()?)
}

fn decompress_channels(bytes: &[u8]) -> StoreResult<Vec<crate::lineup::Channel>> {
    let decoder = GzDecoder::new(bytes);
    Ok(serde_json::from_reader(decoder)?)
}

/// Collects up to `LIVE_GUIDE_SOURCES_MAX` unique source ids, taking every channel's primary
/// source first, then second sources, and so on.
fn collect_source_ids(channels: &[&crate::live_index::IndexedChannel]) -> Vec<String> {
    let max_sources = channels
        .iter()
        .map(|channel| channel.sources.len())
        .max()
        .unwrap_or(0);
    let mut ids = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for rank in 0..max_sources {
        for channel in channels {
            if let Some(source) = channel.sources.get(rank)
                && seen.insert(source.as_str())
            {
                ids.push(source.clone());
                if ids.len() >= LIVE_GUIDE_SOURCES_MAX {
                    return ids;
                }
            }
        }
    }
    ids
}

fn parse_aio_programs<'raw>(
    raw_programs: &'raw [crate::aio::LiveProgramItem],
    clock: GuideClock,
) -> HashMap<&'raw str, Vec<Programme>> {
    let mut by_item: HashMap<&'raw str, Vec<Programme>> = HashMap::new();
    for raw in raw_programs {
        if let Some(program) = live::parse_program(raw, clock) {
            by_item
                .entry(raw.channel_id.as_str())
                .or_default()
                .push(program);
        }
    }
    for list in by_item.values_mut() {
        live::tidy_programs(list);
    }
    by_item
}

struct SeedFetchOutput {
    seed_id: recommender::TitleId,
    entries: Vec<recommender::SeedListEntry>,
    hits: Vec<TmdbHit>,
    collection_id: Option<u64>,
    collection_hits: Vec<TmdbHit>,
}

pub fn search_name(text: &str, language: &str) -> String {
    format!("search:{language}:{}", text.to_lowercase())
}

pub fn search_hits_name(text: &str, language: &str) -> String {
    format!("search_hits:{language}:{}", text.to_lowercase())
}

pub fn word_cache_key(words: &[WordId]) -> String {
    let mut ids: Vec<String> = words.iter().map(WordId::id_string).collect();
    ids.sort();
    format!("word:{}", ids.join("+"))
}

fn word_ttl_ms(words: &[WordId]) -> i64 {
    if matches!(words, [WordId::Person(_)]) {
        PERSON_LIST_MS
    } else {
        WORD_LIST_MS
    }
}

fn word_rank_score(hit: &WordDiscoverHit) -> f64 {
    (hit.popularity * f64::from(hit.vote_count)).sqrt()
}

/// Applies optional sentence `kind` and `order` modifiers to a cached word list.
pub fn order_word_hits(
    cached: &CachedWordList,
    kind: Option<Kind>,
    order: SortOrder,
) -> Vec<TitleId> {
    let mut hits: Vec<&WordDiscoverHit> = cached
        .hits
        .iter()
        .filter(|hit| kind.is_none_or(|wanted| hit.kind == wanted))
        .collect();
    match order {
        SortOrder::Default => {
            // Collections stay chronological; single person stays vote_count desc; discover stays sqrt(pop*votes).
        }
        SortOrder::Newest => {
            hits.sort_by(|left, right| {
                let day_a = left.released.as_deref().filter(|day| !day.is_empty());
                let day_b = right.released.as_deref().filter(|day| !day.is_empty());
                match (day_a, day_b) {
                    (Some(a_day), Some(b_day)) => b_day.cmp(a_day),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                }
                .then_with(|| word_rank_score(right).total_cmp(&word_rank_score(left)))
                .then_with(|| left.id.cmp(&right.id))
            });
        }
        SortOrder::Best => {
            hits.sort_by(|left, right| {
                right
                    .vote_average
                    .total_cmp(&left.vote_average)
                    .then_with(|| right.vote_count.cmp(&left.vote_count))
                    .then_with(|| left.id.cmp(&right.id))
            });
        }
    }
    hits.into_iter().map(|hit| hit.id.clone()).collect()
}

fn join_u32(ids: &[u32], sep: &str) -> String {
    ids.iter().map(u32::to_string).collect::<Vec<_>>().join(sep)
}

fn append_from_params(parts: &mut Vec<String>, froms: &[&crate::find::FromDef]) {
    let mut langs = Vec::new();
    let mut countries = Vec::new();
    for origin in froms {
        if let Some(lang) = &origin.language {
            langs.push(lang.as_str());
        }
        if let Some(country) = &origin.country {
            countries.push(country.as_str());
        }
    }
    if !langs.is_empty() {
        parts.push(format!("with_original_language={}", langs.join("|")));
    }
    if !countries.is_empty() {
        parts.push(format!("with_origin_country={}", countries.join("|")));
    }
}

fn matches_froms(hit: &WordDiscoverHit, froms: &[&crate::find::FromDef]) -> bool {
    for origin in froms {
        if let Some(lang) = &origin.language
            && hit.original_language.as_deref() != Some(lang.as_str())
        {
            return false;
        }
        if let Some(country) = &origin.country
            && !hit
                .origin_country
                .iter()
                .any(|entry| entry.eq_ignore_ascii_case(country))
        {
            return false;
        }
    }
    true
}

fn filter_hits_by_genres_and_from(
    hits: &mut Vec<WordDiscoverHit>,
    genres: &[&'static str],
    froms: &[&crate::find::FromDef],
) {
    if genres.is_empty() && froms.is_empty() {
        return;
    }
    hits.retain(|hit| {
        let genre_ok = genres.iter().all(|key| {
            genre::id_of(hit.kind, key)
                .and_then(|gid| u16::try_from(gid).ok())
                .is_some_and(|g16| hit.genre_ids.contains(&g16))
        });
        genre_ok && matches_froms(hit, froms)
    });
}

fn build_tv_discover_queries(
    series_genres: &[u32],
    makers: &[&crate::find::MakerDef],
    themes: &[&crate::find::ThemeDef],
    froms: &[&crate::find::FromDef],
    allow_talk: bool,
    allow_news: bool,
    series_votes: u32,
) -> Vec<String> {
    let mut common = vec![format!("vote_count.gte={series_votes}")];
    if !series_genres.is_empty() {
        common.push(format!("with_genres={}", join_u32(series_genres, ",")));
    }
    let mut excluded = Vec::new();
    if !allow_talk {
        excluded.push(u32::from(GENRE_TALK_ID));
    }
    if !allow_news {
        excluded.push(u32::from(GENRE_NEWS_ID));
    }
    if !excluded.is_empty() {
        common.push(format!("without_genres={}", join_u32(&excluded, ",")));
    }
    if !themes.is_empty() {
        let groups: Vec<String> = themes
            .iter()
            .filter(|theme| !theme.keywords.is_empty())
            .map(|theme| join_u32(&theme.keywords, "|"))
            .collect();
        if !groups.is_empty() {
            common.push(format!("with_keywords={}", groups.join(",")));
        }
    }
    append_from_params(&mut common, froms);

    if makers.is_empty() {
        return vec![common.join("&")];
    }

    // A maker like Disney has both `series` companies and `channels` (networks).
    // TMDB ANDs `with_companies` with `with_networks`, so query each side separately to union them.
    let mut company_groups = Vec::new();
    let mut network_groups = Vec::new();
    let mut all_have_series = true;
    let mut all_have_channels = true;
    for maker in makers {
        if maker.series.is_empty() {
            all_have_series = false;
        } else {
            company_groups.push(join_u32(&maker.series, "|"));
        }
        if maker.channels.is_empty() {
            all_have_channels = false;
        } else {
            network_groups.push(join_u32(&maker.channels, "|"));
        }
    }
    let mut queries = Vec::new();
    if all_have_series && !company_groups.is_empty() {
        let mut parts = common.clone();
        parts.push(format!("with_companies={}", company_groups.join(",")));
        queries.push(parts.join("&"));
    }
    if all_have_channels && !network_groups.is_empty() {
        let mut parts = common.clone();
        parts.push(format!("with_networks={}", network_groups.join(",")));
        queries.push(parts.join("&"));
    }
    if queries.is_empty() {
        let mut parts = common;
        if !company_groups.is_empty() {
            parts.push(format!("with_companies={}", company_groups.join(",")));
        }
        if !network_groups.is_empty() {
            parts.push(format!("with_networks={}", network_groups.join(",")));
        }
        queries.push(parts.join("&"));
    }
    queries
}

fn is_self_appearance(character: Option<&str>) -> bool {
    let Some(raw) = character else {
        return false;
    };
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    for word in ["self", "himself", "herself", "themselves"] {
        if lower == word
            || lower.starts_with(&format!("{word} "))
            || lower.starts_with(&format!("{word}-"))
            || lower.starts_with(&format!("{word}("))
            || lower.starts_with(&format!("{word} ("))
        {
            return true;
        }
    }
    false
}

fn is_director_or_creator(job: Option<&str>, department: Option<&str>) -> bool {
    if let Some(job_str) = job {
        let lower = job_str.trim().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "director" | "series director" | "creator" | "showrunner"
        ) {
            return true;
        }
    }
    department.is_some_and(|dept| dept.trim().eq_ignore_ascii_case("creator"))
}

fn filter_person_credits(
    credits: crate::tmdb::PersonCredits,
    allow_talk: bool,
    allow_news: bool,
) -> Vec<WordDiscoverHit> {
    let mut by_id: HashMap<TitleId, WordDiscoverHit> = HashMap::new();
    let keep_genre = |hit: &WordDiscoverHit| {
        if hit.kind != Kind::Series {
            return true;
        }
        (allow_talk || !hit.genre_ids.contains(&GENRE_TALK_ID))
            && (allow_news || !hit.genre_ids.contains(&GENRE_NEWS_ID))
    };
    for credit in credits.cast {
        if is_self_appearance(credit.character.as_deref()) || !keep_genre(&credit.hit) {
            continue;
        }
        by_id.entry(credit.hit.id.clone()).or_insert(credit.hit);
    }
    for credit in credits.crew {
        if !is_director_or_creator(credit.job.as_deref(), credit.department.as_deref())
            || !keep_genre(&credit.hit)
        {
            continue;
        }
        by_id.entry(credit.hit.id.clone()).or_insert(credit.hit);
    }
    by_id.into_values().collect()
}

pub(crate) fn rec_kind(kind: Kind) -> recommender::Kind {
    match kind {
        Kind::Movie => recommender::Kind::Movie,
        Kind::Series => recommender::Kind::Series,
    }
}

pub(crate) fn rec_id(id: &TitleId) -> recommender::TitleId {
    recommender::TitleId::raw(id.as_str())
}

pub(crate) fn couch_id(id: &recommender::TitleId) -> Option<TitleId> {
    TitleId::parse(id.as_str())
}

fn clean_non_neg(val: f64) -> f64 {
    if val.is_finite() && val >= 0.0 {
        val
    } else {
        0.0
    }
}

#[derive(Deserialize)]
struct SlimArt {
    #[serde(default)]
    titled: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    clean: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    poster: Option<serde::de::IgnoredAny>,
}

/// Subset of `Title` needed to build `recommender::TitleFacts` without allocating synopsis, cast,
/// artwork URLs, trailers, or IMDb metadata on local rebuilds.
#[derive(Deserialize)]
struct SlimTitle {
    id: TitleId,
    kind: Kind,
    name: String,
    released: Option<String>,
    #[serde(default)]
    home_release: Option<String>,
    #[serde(default)]
    collection: Option<u64>,
    #[serde(default)]
    has_release_info: bool,
    minutes: Option<u32>,
    genres: Vec<String>,
    #[serde(default)]
    directors: Vec<String>,
    popularity: f64,
    #[serde(default)]
    vote_average: f64,
    #[serde(default)]
    vote_count: u32,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    has_providers_info: bool,
    #[serde(default)]
    provider_countries: Vec<String>,
    seasons: Vec<crate::title::SeasonSize>,
    art: SlimArt,
}

fn aired_episodes_from_show(show: &Show) -> Vec<recommender::EpisodeAir> {
    show.seasons
        .iter()
        .filter(|sec| sec.number > 0)
        .flat_map(|sec| {
            sec.episodes
                .iter()
                .map(move |episode| recommender::EpisodeAir {
                    season: sec.number,
                    episode: episode.number,
                    air_date: episode.air_date.clone(),
                    minutes: episode.minutes,
                })
        })
        .collect()
}

fn facts_from_slim_title(title: SlimTitle, country: &str) -> recommender::TitleFacts {
    let seasons = title
        .seasons
        .into_iter()
        .map(|sec| recommender::SeasonInfo {
            number: sec.number,
            aired_episodes: sec.episodes,
            total_episodes: sec.total_episodes.unwrap_or(sec.episodes),
        })
        .collect();
    let has_country_provider = title.has_providers_info.then(|| {
        title
            .provider_countries
            .iter()
            .any(|code| code.eq_ignore_ascii_case(country))
    });
    recommender::TitleFacts {
        id: rec_id(&title.id),
        kind: rec_kind(title.kind),
        name: title.name,
        released: title.released,
        home_release: title.home_release,
        has_release_info: title.has_release_info,
        status: title.status,
        minutes: title.minutes,
        collection: title.collection,
        genres: title.genres,
        directors: title.directors,
        vote_average: clean_non_neg(title.vote_average),
        vote_count: title.vote_count,
        popularity: clean_non_neg(title.popularity),
        adult: false,
        has_poster: title.art.poster.is_some(),
        has_backdrop: title.art.clean.is_some() || title.art.titled.is_some(),
        has_country_provider,
        seasons,
        aired_episodes: Vec::new(),
    }
}

fn facts_from_hit(hit: &TmdbHit) -> recommender::TitleFacts {
    recommender::TitleFacts {
        id: rec_id(&hit.id),
        kind: rec_kind(hit.kind),
        name: hit.name.clone(),
        released: hit.released.clone(),
        home_release: None,
        has_release_info: false,
        status: None,
        minutes: None,
        collection: None,
        genres: hit.genres.clone(),
        directors: Vec::new(),
        vote_average: clean_non_neg(hit.vote_average),
        vote_count: hit.vote_count,
        popularity: clean_non_neg(hit.popularity),
        adult: hit.adult,
        has_poster: hit.has_poster,
        has_backdrop: hit.has_backdrop,
        has_country_provider: None,
        seasons: Vec::new(),
        aired_episodes: Vec::new(),
    }
}

fn row_plan_from_output(row: recommender::OutputRow) -> RowPlan {
    let name = match row.key {
        recommender::RowKey::ContinueWatching => RowName::ContinueWatching,
        recommender::RowKey::ForYou => RowName::ForYou,
        recommender::RowKey::BecauseYouWatched => {
            let (id, title) = row.because.map_or_else(
                || (TitleId::tmdb(Kind::Movie, 1), String::new()),
                |seed| {
                    (
                        couch_id(&seed.id).unwrap_or_else(|| TitleId::tmdb(Kind::Movie, 1)),
                        seed.title,
                    )
                },
            );
            RowName::BecauseYouWatched { id, title }
        }
        recommender::RowKey::MovieTonight => RowName::MovieTonight,
        recommender::RowKey::SeriesToStart => RowName::SeriesToStart,
        recommender::RowKey::StreamingInCountry => RowName::StreamingInCountry {
            country: row.country.unwrap_or_default(),
        },
        recommender::RowKey::NewAtHome => RowName::NewAtHome,
        recommender::RowKey::Genre => RowName::Genre {
            genre: row.values.get("genre").cloned().unwrap_or_default(),
        },
        recommender::RowKey::FromCountry => RowName::FromCountry {
            country: row
                .values
                .get("country")
                .or(row.country.as_ref())
                .cloned()
                .unwrap_or_default(),
        },
        recommender::RowKey::ShortFilms => RowName::ShortFilms,
        recommender::RowKey::ShortSeries => RowName::ShortSeries,
        recommender::RowKey::TrueStory => RowName::TrueStory,
        recommender::RowKey::Classics => RowName::Classics,
        recommender::RowKey::WhichLiked => RowName::WhichLiked,
        recommender::RowKey::TopInCountry => RowName::TopInCountry {
            list: row
                .values
                .get("list")
                .cloned()
                .unwrap_or_else(|| "netflix".to_owned()),
            country: row
                .values
                .get("country")
                .or(row.country.as_ref())
                .cloned()
                .unwrap_or_default(),
        },
        recommender::RowKey::ListStarted => RowName::ListStarted,
        recommender::RowKey::ListMovies => RowName::ListMovies,
        recommender::RowKey::ListSeries => RowName::ListSeries,
        recommender::RowKey::ListSoon => RowName::ListSoon,
    };
    RowPlan {
        id: row.id,
        name,
        titles: row.titles.iter().filter_map(couch_id).collect(),
    }
}

fn prior_which_liked(prior: &Rows) -> Option<Vec<recommender::TitleId>> {
    prior
        .rows
        .iter()
        .find(|row| row.id == "which_liked" && !row.titles.is_empty())
        .map(|row| row.titles.iter().map(rec_id).collect())
}

/// Main spoken language (ISO 639-1) of a country code (ISO 3166-1 alpha-2).
pub fn main_language_of_country(country: &str) -> &'static str {
    match country.to_ascii_uppercase().as_str() {
        "NL" | "BE" | "SR" => "nl",
        "DE" | "AT" | "CH" | "LI" => "de",
        "FR" | "MC" | "LU" => "fr",
        "ES" | "MX" | "AR" | "CO" | "CL" | "PE" | "UY" | "VE" | "EC" | "BO" | "PY" | "CR"
        | "PA" | "DO" | "GT" | "HN" | "SV" | "NI" | "CU" => "es",
        "IT" | "SM" => "it",
        "PT" | "BR" | "AO" | "MZ" => "pt",
        "SE" => "sv",
        "NO" => "no",
        "DK" => "da",
        "FI" => "fi",
        "IS" => "is",
        "PL" => "pl",
        "CZ" => "cs",
        "SK" => "sk",
        "HU" => "hu",
        "RO" | "MD" => "ro",
        "BG" => "bg",
        "HR" => "hr",
        "RS" => "sr",
        "SI" => "sl",
        "GR" | "CY" => "el",
        "TR" => "tr",
        "UA" => "uk",
        "RU" => "ru",
        "EE" => "et",
        "LV" => "lv",
        "LT" => "lt",
        "JP" => "ja",
        "KR" => "ko",
        "CN" | "TW" | "HK" | "SG" => "zh",
        "IN" => "hi",
        "ID" => "id",
        "TH" => "th",
        "VN" => "vi",
        "PH" => "tl",
        "MY" => "ms",
        "IL" => "he",
        "SA" | "EG" | "AE" | "MA" | "TN" | "DZ" | "JO" | "LB" => "ar",
        "IR" => "fa",
        _ => "en",
    }
}

fn trim_row_builds(held: &mut RowBuilds, max: usize) {
    let pinned = held.served_build;
    while held.builds.len() > max {
        if let Some(pos) = held
            .builds
            .iter()
            .position(|build| Some(build.id) != pinned)
        {
            held.builds.remove(pos);
        } else {
            break;
        }
    }
}

fn rows_from_output(
    output: recommender::Output,
    is_complete: bool,
    rules: u32,
    build_id: i64,
    last_play_ms: i64,
) -> Rows {
    let built_day = output.why.date.clone();
    // A film that somebody watches again is not "started" to the recommender, but it is in Continue watching:
    // then its card says where they are, like any other.
    let started_places = output
        .started_places
        .into_iter()
        .chain(
            output
                .continue_items
                .iter()
                .map(|item| (item.id.clone(), item.clone())),
        )
        .filter_map(|(id, item)| Some((couch_id(&id)?, item)))
        .collect();
    Rows {
        is_complete,
        rules,
        build_id,
        built_day,
        last_play_ms,
        hero: output.hero,
        featured: output.featured.iter().filter_map(couch_id).collect(),
        rows: output.rows.into_iter().map(row_plan_from_output).collect(),
        saved_sections: output
            .saved_sections
            .into_iter()
            .map(row_plan_from_output)
            .collect(),
        picks: output.picks.iter().filter_map(couch_id).collect(),
        continue_items: output.continue_items,
        started_places,
        why: Some(output.why),
    }
}

fn non_neg_u64(val: f64) -> u64 {
    if !val.is_finite() || val <= 0.0 {
        return 0;
    }
    format!("{:.0}", val.min(9_007_199_254_740_991.0))
        .parse()
        .unwrap_or(0)
}

fn started_from(item: &Item, title: TitleId) -> Started {
    let user = item.user_data.as_ref();
    let position_ms = user
        .and_then(|user| u64::try_from((user.playback_position_ticks / 10_000).max(0)).ok())
        .unwrap_or(0);
    let duration_ms = item
        .run_time_ticks
        .and_then(|ticks| u64::try_from((ticks / 10_000).max(0)).ok())
        .unwrap_or(0);
    let at = user
        .and_then(|user| user.played_percentage)
        .map(|pct| pct / 100.0)
        .unwrap_or_else(|| {
            if duration_ms > 0 {
                position_ms as f64 / duration_ms as f64
            } else {
                0.0
            }
        });
    let played_ms = ms_of(user.and_then(|user| user.last_played_date.as_deref()));
    let show_ms = ms_of(
        item.aiostreams
            .as_ref()
            .and_then(|extension| extension.show_watched_at.as_deref()),
    );
    let is_episode = item.item_type == "Episode";
    Started {
        title,
        season: item.parent_index_number.filter(|_| is_episode).unwrap_or(0),
        episode: item.index_number.filter(|_| is_episode).unwrap_or(0),
        episode_name: if is_episode {
            item.name.chars().take(NAME_CHARS_MAX).collect()
        } else {
            String::new()
        },
        at: (at.clamp(0.0, 1.0) * 1000.0).round() / 1000.0,
        minutes: item.minutes(),
        last_ms: played_ms.max(show_ms),
        position_ms,
        duration_ms,
        is_played: user.is_some_and(|user| user.played),
        play_count: user.map_or(0, |user| user.play_count),
        is_new: false,
    }
}

fn seen_from(row: &HistoryRow, title: TitleId) -> Seen {
    let is_episode = row.item.item_type == "Episode";
    let (position_ms, duration_ms) = if row.is_place_in_notice() {
        (0.0, 0.0)
    } else {
        (row.position_ms, row.duration_ms)
    };
    let at = if duration_ms > 0.0 {
        (position_ms / duration_ms).clamp(0.0, 1.0)
    } else {
        0.0
    };
    Seen {
        title,
        season: row.item.parent_index_number.filter(|_| is_episode),
        episode: row.item.index_number.filter(|_| is_episode),
        is_finished: row.played,
        at: (at * 1000.0).round() / 1000.0,
        last_ms: whole_ms(row.last_played_at.or(row.sort_at)),
        play_count: row.play_count,
        position_ms: non_neg_u64(position_ms),
        duration_ms: non_neg_u64(duration_ms),
    }
}

/// The last episode of each series that is not in progress, if it was watched to the end. AIOStreams' own list of
/// next episodes leaves out many of them.
fn last_finished(watch: &Watch, now: i64) -> Vec<Seen> {
    let mut last: HashMap<&TitleId, &Seen> = HashMap::new();
    let order = |seen: &Seen| (seen.last_ms, seen.season, seen.episode);
    for seen in watch
        .seen
        .iter()
        .filter(|seen| seen.episode.is_some() && now - seen.last_ms < NEXT_MS)
    {
        let held = last.entry(&seen.title).or_insert(seen);
        if order(seen) > order(held) {
            *held = seen;
        }
    }
    let mut found: Vec<Seen> = last
        .into_values()
        .filter(|seen| seen.counts() && watch.place_in(&seen.title).is_none())
        .cloned()
        .collect();
    found.sort_by_key(|seen| std::cmp::Reverse(seen.last_ms));
    found.truncate(NEXT_MAX);
    found
}

fn next_after(seen: &Seen, show: &Show) -> Option<Started> {
    let (season, next) = show.after(seen.season?, seen.episode?)?;
    Some(Started {
        title: seen.title.clone(),
        season,
        episode: next.number,
        episode_name: next.name.clone(),
        at: 0.0,
        minutes: next.minutes,
        last_ms: seen.last_ms,
        position_ms: 0,
        duration_ms: 0,
        is_played: false,
        play_count: 0,
        is_new: false,
    })
}

/// For a series that only AIOStreams knows.
fn show_of_items(items: &[Item]) -> Show {
    let mut show = Show::default();
    let now = now_ms();
    for item in items {
        let (Some(season), Some(number)) = (item.parent_index_number, item.index_number) else {
            continue;
        };
        if season == 0 || ms_of(item.premiere_date.as_deref()) > now {
            continue;
        }
        let episode = Episode {
            number,
            name: item.name.chars().take(NAME_CHARS_MAX).collect(),
            minutes: item
                .run_time_ticks
                .and_then(|ticks| u32::try_from(ticks / TICKS_PER_MINUTE).ok()),
            synopsis: shorten(item.overview.as_deref().unwrap_or(""), EPISODE_CHARS_MAX),
            still: None,
            air_date: item
                .premiere_date
                .as_deref()
                .and_then(|day| day.get(..10))
                .map(ToOwned::to_owned),
        };
        match show.seasons.iter_mut().find(|held| held.number == season) {
            Some(held) => held.episodes.push(episode),
            None => show.seasons.push(Season {
                number: season,
                episodes: vec![episode],
            }),
        }
    }
    show.seasons.sort_by_key(|season| season.number);
    show
}

/// What another language adds. Where TMDB has no translation it says "Aflevering 3", which is worse than the
/// English name, so a name ending in the number only counts when there is a synopsis too.
fn episode_texts(show: &Show, spoken: Show) -> Vec<EpisodeText> {
    let mut texts = Vec::new();
    for season in spoken.seasons {
        for episode in season.episodes {
            let Some(plain) = show.episode(season.number, episode.number) else {
                continue;
            };
            let is_filler =
                episode.synopsis.is_empty() && episode.name.ends_with(&episode.number.to_string());
            let name = Some(episode.name)
                .filter(|name| !name.is_empty() && !is_filler && *name != plain.name);
            let synopsis = Some(episode.synopsis).filter(|words| !words.is_empty());
            if name.is_some() || synopsis.is_some() {
                texts.push(EpisodeText {
                    season: season.number,
                    number: episode.number,
                    name,
                    synopsis,
                });
            }
        }
    }
    texts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_take_turns_without_doubles() {
        let id = |number| TitleId::tmdb(Kind::Movie, number);
        assert_eq!(
            interleaved(&[vec![id(1), id(2), id(3)], vec![id(2), id(4)]]),
            [id(1), id(2), id(4), id(3)]
        );
        assert!(interleaved(&[]).is_empty());
    }

    #[test]
    fn a_filler_name_does_not_replace_the_english_one() {
        let show = |name: &str, synopsis: &str| Show {
            seasons: vec![Season {
                number: 1,
                episodes: vec![Episode {
                    number: 3,
                    name: name.into(),
                    minutes: None,
                    synopsis: synopsis.into(),
                    still: None,
                    air_date: None,
                }],
            }],
        };
        assert!(episode_texts(&show("Pilot", "Text."), show("Aflevering 3", "")).is_empty());
        let texts = episode_texts(&show("Pilot", "Text."), show("Proefaflevering", "Tekst."));
        assert_eq!(
            (texts[0].name.as_deref(), texts[0].synopsis.as_deref()),
            (Some("Proefaflevering"), Some("Tekst."))
        );
    }

    #[test]
    fn a_finished_episode_leads_to_the_next_one() {
        let show = crate::taste::tests::series(1, &[], 3);
        let seen =
            |episode, at, last_ms| crate::taste::tests::seen(&show, Some(episode), at, last_ms);
        let watched = |seen| Watch {
            seen,
            ..Watch::default()
        };
        // The same moment for two episodes, as after an import.
        let last = last_finished(&watched(vec![seen(2, 1.0, 5), seen(1, 1.0, 5)]), 10);
        assert_eq!(
            last.iter().map(|seen| seen.episode).collect::<Vec<_>>(),
            [Some(2)]
        );
        assert!(last_finished(&watched(vec![seen(1, 1.0, 5), seen(2, 0.3, 6)]), 10).is_empty());
        assert!(last_finished(&watched(vec![seen(1, 1.0, 5)]), NEXT_MS + 10).is_empty());
        let episode = |number| Episode {
            number,
            name: String::new(),
            minutes: None,
            synopsis: String::new(),
            still: None,
            air_date: None,
        };
        let episodes = Show {
            seasons: vec![Season {
                number: 1,
                episodes: vec![episode(1), episode(2), episode(3)],
            }],
        };
        assert_eq!(
            next_after(&last[0], &episodes).map(|next| (next.season, next.episode, next.at)),
            Some((1, 3, 0.0))
        );
        assert!(next_after(&seen(3, 1.0, 5), &episodes).is_none());
    }

    #[test]
    fn days() {
        assert_eq!(day_of(1_798_507_689_901), "2026-12-29");
    }

    #[test]
    fn row_builds_keep_served_build_pinned_across_rebuilds() {
        let mut held = RowBuilds {
            served_build: Some(1),
            builds: (1..=6)
                .map(|id| RowBuild {
                    id,
                    rows: BTreeMap::new(),
                })
                .collect(),
        };
        trim_row_builds(&mut held, ROW_BUILDS_MAX);
        let ids: Vec<i64> = held.builds.iter().map(|build| build.id).collect();
        assert_eq!(ids, [1, 4, 5, 6]);
    }

    #[test]
    fn old_rows_and_title_json_without_new_fields_deserialize_cleanly() {
        // Simulates a stored `Rows` JSON from an older database before `built_day`, `last_play_ms`,
        // and the new config keys existed.
        let old_rows = r#"{
            "is_complete": true,
            "rules": 6,
            "build_id": 123,
            "rows": [],
            "why": {
                "profile": "home",
                "date": "2026-12-28",
                "active_seed_count": 0,
                "quality_mean_c": 6.6,
                "config": {
                    "real_start": { "min_minutes": 10, "min_fraction": 0.4 },
                    "completion": { "episode_completed_fraction": 0.85, "movie_finished_fraction": 0.9, "short_movie_max_minutes": 60, "short_movie_finished_fraction": 0.95 },
                    "seeds": {
                        "movie_abandon_days": 14, "movie_low_progress_max": 0.25, "movie_mid_progress_max": 0.5, "movie_high_progress_max": 0.8,
                        "movie_weight_low_active": 0.1, "movie_weight_low_abandoned": 0.0, "movie_weight_mid_active": 0.3, "movie_weight_mid_abandoned": 0.0,
                        "movie_weight_high_active": 0.6, "movie_weight_high_abandoned": 0.4, "movie_weight_full": 1.0,
                        "movie_rewatch_multiplier": 1.3, "movie_rewatch_cap": 1.3,
                        "series_episodes_band1_min": 2, "series_episodes_band2_min": 3, "series_episodes_band3_min": 5, "series_episodes_band4_min": 9,
                        "series_weight_pilot": 0.0, "series_weight_band1": 0.2, "series_weight_band2": 0.5, "series_weight_band3": 0.75, "series_weight_band4": 0.9, "series_weight_second_season": 1.0,
                        "series_binge_min_episodes": 2, "series_binge_min_days": 2, "series_binge_window_days": 7, "series_binge_multiplier": 1.15, "series_binge_cap": 1.15,
                        "series_abandon_days": 60, "series_abandon_max_episodes": 2,
                        "recency_half_life_days": 120.0, "recency_floor_weight": 0.25, "recency_floor_series_min_table_weight": 0.75,
                        "saved_seed_weight": 0.0, "saved_seed_decay_days": 60.0, "min_weight": 0.2, "max_seeds": 15
                    },
                    "candidates": {
                        "seed_page2_min_weight": 0.75, "similar_fallback_threshold": 10, "similar_fallback_multiplier": 0.5,
                        "collection_next_min_seed_weight": 0.6, "details_fetch_limit": 150,
                        "tmdb_cache_min_days": 7, "tmdb_cache_max_days": 30, "tmdb_max_requests_per_second": 30, "discover_filler_top_genres": 3
                    },
                    "scoring": {
                        "weight_support": 0.55, "weight_quality": 0.3, "weight_freshness": 0.1, "weight_popularity": 0.05,
                        "rank_band1_max": 5, "rank_band2_max": 10, "rank_band3_max": 20, "rank_band4_max": 40,
                        "rank_factor_1_to_5": 1.0, "rank_factor_6_to_10": 0.8, "rank_factor_11_to_20": 0.6, "rank_factor_21_to_40": 0.4,
                        "overlap_bonus_per_extra_seed": 0.25, "overlap_bonus_cap": 1.75, "support_saturation_k": 0.5,
                        "quality_m_movie": 250.0, "quality_m_series": 150.0, "quality_default_c": 6.6, "quality_wr_min": 5.5, "quality_wr_span": 2.5,
                        "freshness_recent_months": 12, "freshness_mid_months": 36, "freshness_recent_score": 1.0, "freshness_mid_score": 0.5,
                        "jitter_amplitude": 0.05
                    },
                    "availability": {
                        "cinema_only": "hide", "theatrical_window_days": 60, "theatrical_window_multiplier": 0.5,
                        "no_country_provider_multiplier": 0.8, "failed_play_one_hide_days": 30,
                        "failed_play_one_after_multiplier": 0.6, "failed_play_two_hide_days": 180
                    },
                    "filters": { "min_vote_count_movie": 20, "min_vote_count_series": 10 },
                    "rows": {
                        "max_per_collection_per_row": 1, "max_per_collection_per_page": 2, "max_seed_share": 0.4,
                        "seed_share_cap_min_active_seeds": 4, "row_gate_min_titles": 8, "row_gate_min_score": 0.35,
                        "few_seeds_max": 3, "few_seeds_personal_share": 0.5, "for_you_size": 20, "because_max_rows": 2,
                        "because_min_seed_weight": 0.5, "because_max_age_days": 60, "because_size": 15,
                        "film_tonight_size": 15, "film_tonight_max_minutes": 120, "film_tonight_min_wr": 6.8,
                        "series_to_start_size": 15, "short_series_max_seasons": 3, "short_series_boost": 1.1,
                        "popular_size": 15, "picks_size": 40, "cold_start_hero_min_wr": 7.0
                    },
                    "continue_watching": {
                        "max_items": 10, "movie_idle_days": 30, "series_idle_days": 60,
                        "order_weight_recency": 0.6, "order_recency_half_life_days": 3.0, "order_weight_sweet_spot": 0.3,
                        "order_sweet_spot_min": 0.2, "order_sweet_spot_max": 0.85, "order_sweet_spot_other": 0.5, "order_weight_binge": 0.1
                    },
                    "hero": { "continue_max_days": 2, "continue_min_progress": 0.15, "pick_min_wr": 6.8, "repeat_cooldown_days": 7 },
                    "logging": { "shown_retention_days": 90 }
                },
                "seeds": [],
                "ignored_history": [],
                "hero": { "chosen": null, "name": null, "rule": "none", "rejected": [] },
                "rows": [],
                "skipped_rows": [],
                "saved_sections": []
            }
        }"#;
        let rows: Rows = serde_json::from_str(old_rows).unwrap();
        assert_eq!(rows.rules, 6);
        assert!(!rows.is_current());
        assert_eq!(rows.built_day_or(0), "2026-12-28");
        assert_eq!(rows.last_play_ms, 0);
        let cfg = &rows.why.unwrap().config;
        assert_eq!(cfg.logging.failed_play_retention_days, 365);
        assert_eq!(cfg.logging.why_rejected_max, 25);
        assert_eq!(cfg.rows.because_second_row_min_seeds, 10);
        assert_eq!(cfg.rows.director_cap_slots, 6);
        assert_eq!(cfg.availability.home_release_fallback_months, 12);
        assert_eq!(cfg.candidates.details_fetch_pool_reserve_max, 75);
    }
}
