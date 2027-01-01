//! The names we know: popular films, series, people and film series kept in `couch.db` and memory.
//! Built incrementally in the background, renewed every 30 days without replacing the active copy
//! until the new one is complete, and topped up daily with popular titles.
use std::{
    collections::{BTreeMap, HashSet},
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{
    error::{SourceError, StoreResult},
    fetch::locked,
    find::{CollectionEntry, IndexData, NormName, PersonEntry, TitleEntry, series_votes},
    log::note,
    store::{Store, StoredNamePerson, StoredNameTitle},
    title::{Kind, TitleId},
    tmdb::{DiscoverNameItem, ENGLISH, Tmdb},
};

const NAMES_STATE_FACT: &str = "names_state";

const MOVIE_VOTE_PAGES: u32 = 300;
const SERIES_VOTE_PAGES: u32 = 150;
const LOCAL_MOVIE_PAGES: u32 = 40;
const LOCAL_SERIES_PAGES: u32 = 25;
const PEOPLE_PAGES: u32 = 100;
const DAILY_POPULAR_PAGES: u32 = 5;
const EXPORT_FALLBACK_DAYS: i64 = 4;

pub const DAY_MS: i64 = 86_400_000;
pub const RENEW_MS: i64 = 30 * DAY_MS;
/// Background filling runs at most 4 requests a second.
pub const FILL_SPACING: Duration = Duration::from_millis(250);
/// Details (pictures) of the 600 best known titles are fetched ahead, one a second.
pub const PREFETCH_TOP_MAX: usize = 600;
pub const PREFETCH_SPACING: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct NamesState {
    active_gen: i64,
    active_at_ms: i64,
    building: Option<BuildCursor>,
    daily: Option<DailyCursor>,
    daily_pop_at_ms: i64,
    export_at_ms: i64,
    export_tried_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BuildCursor {
    generation: i64,
    languages: Vec<String>,
    lang_idx: usize,
    pass: BuildPass,
    page: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum BuildPass {
    Movies,
    Series,
    LocalMovies,
    LocalSeries,
    People,
    Collections,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DailyCursor {
    languages: Vec<String>,
    lang_idx: usize,
    is_series: bool,
    page: u32,
}

/// Main spoken language for `COUCH_COUNTRY` (`NL` -> `"nl"`), used for the local-language discover pass.
pub fn country_main_language(country: &str) -> Option<&'static str> {
    match country {
        "NL" | "BE" => Some("nl"),
        "DE" | "AT" | "CH" => Some("de"),
        "FR" => Some("fr"),
        "ES" | "MX" | "AR" | "CO" => Some("es"),
        "IT" => Some("it"),
        "PT" | "BR" => Some("pt"),
        "DK" => Some("da"),
        "SE" => Some("sv"),
        "NO" => Some("no"),
        "FI" => Some("fi"),
        "IS" => Some("is"),
        "PL" => Some("pl"),
        "TR" => Some("tr"),
        "JP" => Some("ja"),
        "KR" => Some("ko"),
        "CN" | "TW" | "HK" => Some("zh"),
        "GR" => Some("el"),
        "CZ" => Some("cs"),
        "HU" => Some("hu"),
        "RO" => Some("ro"),
        "UA" => Some("uk"),
        "RU" => Some("ru"),
        "IN" => Some("hi"),
        _ => None,
    }
}

/// In-memory index + resumable background builder backed by `couch.db`.
pub struct Names {
    country: String,
    index: RwLock<Arc<IndexData>>,
    step_lock: Mutex<()>,
}

impl Names {
    pub fn open(store: &Store, country: &str) -> Self {
        let index = match load_active_index(store) {
            Ok(loaded) => loaded,
            Err(error) => {
                note(&format!("names load: {error}"));
                IndexData::default()
            }
        };
        Self {
            country: country.to_owned(),
            index: RwLock::new(Arc::new(index)),
            step_lock: Mutex::new(()),
        }
    }

    pub fn snapshot(&self) -> Arc<IndexData> {
        self.index
            .read()
            .map(|guard| Arc::clone(&guard))
            .unwrap_or_else(|poisoned| Arc::clone(&poisoned.into_inner()))
    }

    /// Reloads the active generation and collections from SQLite into memory.
    pub fn reload(&self, store: &Store) -> StoreResult<()> {
        let fresh = Arc::new(load_active_index(store)?);
        let mut guard = self
            .index
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = fresh;
        Ok(())
    }

    /// Records the true part count of a collection once `/collection/{id}` has been fetched,
    /// so single-film collections drop out of word suggestions.
    pub fn note_collection_parts(
        &self,
        store: &Store,
        collection_id: u64,
        name: Option<&str>,
        part_count: usize,
    ) -> StoreResult<()> {
        let count = u16::try_from(part_count).unwrap_or(u16::MAX);
        store.set_name_collection_parts(collection_id, name, count)?;
        self.reload(store)
    }

    /// Active generation number (0 while the very first build is not complete yet).
    pub fn active_gen(&self, store: &Store) -> StoreResult<i64> {
        Ok(read_state(store)?.active_gen)
    }

    /// Returns the top `PREFETCH_TOP_MAX` (600) best-known title IDs in the active index.
    pub fn top_known_ids(&self) -> Vec<TitleId> {
        type RankedTitle = (u32, f64, Kind, u64);
        let snap = self.snapshot();
        let mut ranked: Vec<RankedTitle> = snap
            .titles
            .iter()
            .map(|entry| (entry.votes, entry.popularity, entry.kind, entry.tmdb_id))
            .collect();
        ranked.sort_by(|left, right| {
            right
                .0
                .cmp(&left.0)
                .then_with(|| right.1.total_cmp(&left.1))
                .then_with(|| left.3.cmp(&right.3))
        });
        ranked
            .into_iter()
            .take(PREFETCH_TOP_MAX)
            .map(|(_, _, kind, id)| TitleId::tmdb(kind, id))
            .collect()
    }

    /// Runs up to `max_requests` background steps of building, 30-day renewal, daily popularity
    /// top-up, or collection export refresh. Yields immediately when `should_stop()` or a user
    /// waits on TMDB. Returns the number of requests executed.
    pub fn step(
        &self,
        store: &Store,
        tmdb: &Tmdb,
        profile_languages: &[String],
        max_requests: usize,
        spacing: Duration,
        should_stop: impl Fn() -> bool,
    ) -> StoreResult<usize> {
        let _guard = locked(&self.step_lock);
        if max_requests == 0 || should_stop() || tmdb.has_waiting_caller() {
            return Ok(0);
        }
        let now = store.clock_ms();
        let mut state = read_state(store)?;

        // Start an initial build or a 30-day renewal while keeping `active_gen` untouched.
        if state.building.is_none()
            && (state.active_gen == 0 || now.saturating_sub(state.active_at_ms) >= RENEW_MS)
        {
            let languages = collect_languages(profile_languages);
            state.building = Some(BuildCursor {
                generation: state.active_gen + 1,
                languages,
                lang_idx: 0,
                pass: BuildPass::Movies,
                page: 1,
            });
            save_state(store, &state)?;
        }

        let mut done = 0_usize;
        if state.building.is_some() {
            while done < max_requests {
                if should_stop() || tmdb.has_waiting_caller() {
                    break;
                }
                let Some(cursor) = state.building.clone() else {
                    break;
                };
                match self.run_build_step(store, tmdb, &mut state, cursor, now)? {
                    StepOutcome::DidRequest => {
                        done += 1;
                        if done < max_requests && !spacing.is_zero() && !should_stop() {
                            std::thread::sleep(spacing);
                        }
                    }
                    StepOutcome::SkippedPass => {}
                    StepOutcome::Finished => {
                        done += 1;
                        break;
                    }
                    StepOutcome::Blocked => break,
                }
            }
            return Ok(done);
        }

        // Daily collection export refresh (when not mid-build).
        if done < max_requests
            && !should_stop()
            && !tmdb.has_waiting_caller()
            && now.saturating_sub(state.export_at_ms) >= DAY_MS
            && now.saturating_sub(state.export_tried_at_ms) >= DAY_MS
        {
            state.export_tried_at_ms = now;
            if fetch_and_save_collections(store, tmdb, now)? {
                state.export_at_ms = now;
                self.reload(store)?;
            }
            save_state(store, &state)?;
            done += 1;
        }

        // Daily first 5 pages of `popularity.desc` for films and series.
        if state.active_gen > 0
            && state.daily.is_none()
            && now.saturating_sub(state.daily_pop_at_ms) >= DAY_MS
        {
            state.daily = Some(DailyCursor {
                languages: collect_languages(profile_languages),
                lang_idx: 0,
                is_series: false,
                page: 1,
            });
            save_state(store, &state)?;
        }

        while done < max_requests && state.daily.is_some() {
            if should_stop() || tmdb.has_waiting_caller() {
                break;
            }
            let Some(daily) = state.daily.clone() else {
                break;
            };
            let lang = daily
                .languages
                .get(daily.lang_idx)
                .map_or(ENGLISH, String::as_str);
            let kind = if daily.is_series {
                Kind::Series
            } else {
                Kind::Movie
            };
            let query = format!("sort_by=popularity.desc&language={lang}");
            match tmdb.discover_names_page(kind, &query, daily.page) {
                Ok(page) => {
                    let stored: Vec<StoredNameTitle> = page
                        .items
                        .into_iter()
                        .map(|item| discover_to_stored(item, lang))
                        .collect();
                    store.upsert_name_titles(state.active_gen, &stored)?;
                    let ended = page.raw_count < 20
                        || page.total_pages.is_some_and(|max| daily.page >= max)
                        || daily.page >= DAILY_POPULAR_PAGES;
                    if ended {
                        if !daily.is_series {
                            state.daily = Some(DailyCursor {
                                is_series: true,
                                page: 1,
                                ..daily
                            });
                        } else if daily.lang_idx + 1 < daily.languages.len() {
                            state.daily = Some(DailyCursor {
                                lang_idx: daily.lang_idx + 1,
                                is_series: false,
                                page: 1,
                                ..daily
                            });
                        } else {
                            state.daily = None;
                            state.daily_pop_at_ms = now;
                            self.reload(store)?;
                        }
                    } else {
                        state.daily = Some(DailyCursor {
                            page: daily.page + 1,
                            ..daily
                        });
                    }
                    save_state(store, &state)?;
                    done += 1;
                    if done < max_requests && !spacing.is_zero() && !should_stop() {
                        std::thread::sleep(spacing);
                    }
                }
                Err(error) => {
                    if error != SourceError::Paused {
                        note(&format!("names daily: {error}"));
                    }
                    break;
                }
            }
        }

        Ok(done)
    }

    fn run_build_step(
        &self,
        store: &Store,
        tmdb: &Tmdb,
        state: &mut NamesState,
        mut cursor: BuildCursor,
        now: i64,
    ) -> StoreResult<StepOutcome> {
        let local_lang = country_main_language(&self.country);
        let lang = cursor
            .languages
            .get(cursor.lang_idx)
            .map_or(ENGLISH, String::as_str)
            .to_owned();

        match cursor.pass {
            BuildPass::Movies => {
                let query = format!("sort_by=vote_count.desc&language={lang}");
                let page = match tmdb.discover_names_page(Kind::Movie, &query, cursor.page) {
                    Ok(page) => page,
                    Err(error) => {
                        log_names_err("movies", &error);
                        return Ok(StepOutcome::Blocked);
                    }
                };
                let stored: Vec<StoredNameTitle> = page
                    .items
                    .into_iter()
                    .map(|item| discover_to_stored(item, &lang))
                    .collect();
                store.upsert_name_titles(cursor.generation, &stored)?;
                if page_ended(
                    page.raw_count,
                    page.total_pages,
                    cursor.page,
                    MOVIE_VOTE_PAGES,
                ) {
                    cursor.pass = BuildPass::Series;
                    cursor.page = 1;
                } else {
                    cursor.page += 1;
                }
                state.building = Some(cursor);
                save_state(store, state)?;
                Ok(StepOutcome::DidRequest)
            }
            BuildPass::Series => {
                let query = format!("sort_by=vote_count.desc&language={lang}");
                let page = match tmdb.discover_names_page(Kind::Series, &query, cursor.page) {
                    Ok(page) => page,
                    Err(error) => {
                        log_names_err("series", &error);
                        return Ok(StepOutcome::Blocked);
                    }
                };
                let stored: Vec<StoredNameTitle> = page
                    .items
                    .into_iter()
                    .map(|item| discover_to_stored(item, &lang))
                    .collect();
                store.upsert_name_titles(cursor.generation, &stored)?;
                if page_ended(
                    page.raw_count,
                    page.total_pages,
                    cursor.page,
                    SERIES_VOTE_PAGES,
                ) {
                    cursor.pass = BuildPass::LocalMovies;
                    cursor.page = 1;
                } else {
                    cursor.page += 1;
                }
                state.building = Some(cursor);
                save_state(store, state)?;
                Ok(StepOutcome::DidRequest)
            }
            BuildPass::LocalMovies => {
                let Some(orig_lang) = local_lang else {
                    advance_after_local_language(&mut cursor);
                    state.building = Some(cursor);
                    save_state(store, state)?;
                    return Ok(StepOutcome::SkippedPass);
                };
                let query = format!(
                    "sort_by=vote_count.desc&with_original_language={orig_lang}&language={lang}"
                );
                let page = match tmdb.discover_names_page(Kind::Movie, &query, cursor.page) {
                    Ok(page) => page,
                    Err(error) => {
                        log_names_err("local movies", &error);
                        return Ok(StepOutcome::Blocked);
                    }
                };
                let stored: Vec<StoredNameTitle> = page
                    .items
                    .into_iter()
                    .map(|item| discover_to_stored(item, &lang))
                    .collect();
                store.upsert_name_titles(cursor.generation, &stored)?;
                if page_ended(
                    page.raw_count,
                    page.total_pages,
                    cursor.page,
                    LOCAL_MOVIE_PAGES,
                ) {
                    cursor.pass = BuildPass::LocalSeries;
                    cursor.page = 1;
                } else {
                    cursor.page += 1;
                }
                state.building = Some(cursor);
                save_state(store, state)?;
                Ok(StepOutcome::DidRequest)
            }
            BuildPass::LocalSeries => {
                let Some(orig_lang) = local_lang else {
                    advance_after_local_language(&mut cursor);
                    state.building = Some(cursor);
                    save_state(store, state)?;
                    return Ok(StepOutcome::SkippedPass);
                };
                let query = format!(
                    "sort_by=vote_count.desc&with_original_language={orig_lang}&language={lang}"
                );
                let page = match tmdb.discover_names_page(Kind::Series, &query, cursor.page) {
                    Ok(page) => page,
                    Err(error) => {
                        log_names_err("local series", &error);
                        return Ok(StepOutcome::Blocked);
                    }
                };
                let stored: Vec<StoredNameTitle> = page
                    .items
                    .into_iter()
                    .map(|item| discover_to_stored(item, &lang))
                    .collect();
                store.upsert_name_titles(cursor.generation, &stored)?;
                if page_ended(
                    page.raw_count,
                    page.total_pages,
                    cursor.page,
                    LOCAL_SERIES_PAGES,
                ) {
                    advance_after_local_language(&mut cursor);
                } else {
                    cursor.page += 1;
                }
                state.building = Some(cursor);
                save_state(store, state)?;
                Ok(StepOutcome::DidRequest)
            }
            BuildPass::People => {
                let page = match tmdb.popular_people_page(cursor.page) {
                    Ok(page) => page,
                    Err(error) => {
                        log_names_err("people", &error);
                        return Ok(StepOutcome::Blocked);
                    }
                };
                let stored: Vec<StoredNamePerson> = page
                    .people
                    .into_iter()
                    .map(|person| StoredNamePerson {
                        id: person.id,
                        name: person.name,
                        popularity: person.popularity,
                        known_for_votes: person.known_for_votes,
                    })
                    .collect();
                store.upsert_name_people(cursor.generation, &stored)?;
                if page_ended(page.raw_count, page.total_pages, cursor.page, PEOPLE_PAGES) {
                    cursor.pass = BuildPass::Collections;
                    cursor.page = 1;
                } else {
                    cursor.page += 1;
                }
                state.building = Some(cursor);
                save_state(store, state)?;
                Ok(StepOutcome::DidRequest)
            }
            BuildPass::Collections => {
                state.export_tried_at_ms = now;
                if fetch_and_save_collections(store, tmdb, now)? {
                    state.export_at_ms = now;
                }
                // Promote completed generation atomically: old names stayed live until right here.
                let finished_gen = cursor.generation;
                state.active_gen = finished_gen;
                state.active_at_ms = now;
                state.daily_pop_at_ms = now;
                state.building = None;
                save_state(store, state)?;
                store.prune_old_name_gens(finished_gen)?;
                self.reload(store)?;
                Ok(StepOutcome::Finished)
            }
        }
    }
}

enum StepOutcome {
    DidRequest,
    SkippedPass,
    Finished,
    Blocked,
}

fn advance_after_local_language(cursor: &mut BuildCursor) {
    if cursor.lang_idx + 1 < cursor.languages.len() {
        cursor.lang_idx += 1;
        cursor.pass = BuildPass::Movies;
        cursor.page = 1;
    } else {
        cursor.pass = BuildPass::People;
        cursor.page = 1;
    }
}

fn page_ended(raw_count: usize, total_pages: Option<u32>, page: u32, limit: u32) -> bool {
    raw_count < 20 || total_pages.is_some_and(|max| page >= max) || page >= limit
}

fn log_names_err(what: &str, error: &SourceError) {
    if *error != SourceError::Paused {
        note(&format!("names {what}: {error}"));
    }
}

fn collect_languages(profile_languages: &[String]) -> Vec<String> {
    let mut out = vec![ENGLISH.to_owned()];
    let mut seen = HashSet::from([ENGLISH.to_owned()]);
    for lang in profile_languages {
        if !lang.is_empty() && seen.insert(lang.clone()) {
            out.push(lang.clone());
        }
    }
    out
}

fn discover_to_stored(item: DiscoverNameItem, language: &str) -> StoredNameTitle {
    let mut names = BTreeMap::new();
    if !item.name.trim().is_empty() {
        names.insert(language.to_owned(), item.name);
    }
    if let Some(orig) = item.original_name
        && !orig.trim().is_empty()
    {
        names.insert("orig".to_owned(), orig);
    }
    StoredNameTitle {
        id: item.id,
        kind: item.kind,
        year: item.year,
        votes: item.votes,
        popularity: item.popularity,
        genre_ids: item.genre_ids,
        original_language: item.original_language,
        names,
    }
}

/// Tries yesterday's collection export, or up to 3 days older (days 1..=4).
/// Keeps existing collections untouched when all tries are missing, broken, or > 20 MB.
pub fn fetch_and_save_collections(store: &Store, tmdb: &Tmdb, now_ms: i64) -> StoreResult<bool> {
    for days_ago in 1..=EXPORT_FALLBACK_DAYS {
        let Some(tag) = export_date_tag(now_ms - days_ago * DAY_MS) else {
            continue;
        };
        match tmdb.collection_export(&tag) {
            Ok(entries) if !entries.is_empty() => {
                store.replace_name_collections(&entries)?;
                return Ok(true);
            }
            Ok(_) | Err(SourceError::NotFound) => {}
            Err(error) => {
                note(&format!("collection export ({tag}): {error}"));
                return Ok(false);
            }
        }
    }
    Ok(false)
}

pub fn export_date_tag(ms: i64) -> Option<String> {
    let iso = Timestamp::from_millisecond(ms).ok()?.to_string();
    let day = iso.split('T').next()?;
    let mut parts = day.split('-');
    let (Some(year), Some(month), Some(day_num)) = (parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    Some(format!("{month}_{day_num}_{year}"))
}

fn read_state(store: &Store) -> StoreResult<NamesState> {
    Ok(store
        .fact(NAMES_STATE_FACT)?
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default())
}

fn save_state(store: &Store, state: &NamesState) -> StoreResult<()> {
    store.save_fact(NAMES_STATE_FACT, &serde_json::to_string(state)?)
}

fn load_active_index(store: &Store) -> StoreResult<IndexData> {
    let state = read_state(store)?;
    let mut titles = Vec::new();
    let mut people = Vec::new();
    if state.active_gen > 0 {
        for stored in store.load_name_titles(state.active_gen)? {
            let Some((kind, tmdb_id)) = stored.id.tmdb_ref() else {
                continue;
            };
            let mut norm_names = Vec::new();
            let mut seen = HashSet::new();
            for text in stored.names.values() {
                let norm = NormName::new(text);
                if !norm.text.is_empty() && seen.insert(norm.text.to_string()) {
                    norm_names.push(norm);
                }
            }
            if norm_names.is_empty() {
                continue;
            }
            let orig_lang = stored.original_language.as_deref().and_then(|code| {
                let bytes = code.as_bytes();
                match bytes {
                    [first, second]
                        if first.is_ascii_lowercase() && second.is_ascii_lowercase() =>
                    {
                        Some([*first, *second])
                    }
                    _ => None,
                }
            });
            titles.push(TitleEntry {
                kind,
                tmdb_id,
                year: stored.year,
                votes: stored.votes,
                popularity: stored.popularity,
                genre_ids: stored.genre_ids.into_boxed_slice(),
                original_language: orig_lang,
                names: norm_names.into_boxed_slice(),
            });
        }
        for stored in store.load_name_people(state.active_gen)? {
            let norm = NormName::new(&stored.name);
            if norm.text.is_empty() {
                continue;
            }
            people.push(PersonEntry {
                id: stored.id,
                name: stored.name.into_boxed_str(),
                norm,
                popularity: stored.popularity,
                known_for_votes: stored.known_for_votes,
            });
        }
    }

    let fame_map = store.collection_fame_votes()?;
    let mut film_names: Vec<(&str, u32)> = titles
        .iter()
        .filter(|entry| entry.kind == Kind::Movie)
        .flat_map(|entry| entry.names.iter().map(|name| (&*name.text, entry.votes)))
        .collect();
    film_names.sort_unstable();
    let mut collections = Vec::new();
    for stored in store.load_name_collections()? {
        let norm = NormName::new(&stored.name);
        if norm.text.is_empty() {
            continue;
        }
        let known = fame_map.get(&stored.id).copied().unwrap_or(0);
        let fame_votes = known.max(series_votes(&film_names, &norm.text));
        collections.push(CollectionEntry {
            id: stored.id,
            name: stored.name.into_boxed_str(),
            norm,
            part_count: stored.part_count,
            fame_votes,
        });
    }

    Ok(IndexData {
        titles,
        people,
        collections,
    })
}
