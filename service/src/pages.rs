//! Finished pages: everything one screen needs, in one answer, in the language of the profile.
//! Every function here starts with a profile that `web.rs` has already checked against the device.
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::{
    aio::Profile,
    chart::CardChart,
    config::Household,
    error::{PageError, PageResult, SourceError, StoreResult},
    fetch::{Condition, locked},
    find::{
        self, ExtraTitle, ParseWordError, SEARCH_ROW_MAX, Sentence, SortOrder, WordChip, WordId,
    },
    gate::Limiter,
    genre,
    keep::ShownEntry,
    length::{Length, Place, lengths, time_left},
    library::{
        Library, LibraryError, RowBuild, Rows, couch_id, day_of, order_word_hits, rec_id,
        search_name, word_cache_key,
    },
    live::{ChannelSearch, is_channel_id, is_country_code, is_kind},
    live_index::{LIVE_WINDOW_DEFAULT, LIVE_WINDOW_MAX, LiveWindow, parse_list_kind},
    log::note,
    refresh::{Refresher, STALE_MS},
    rows::{RowName, RowPlan, diversify},
    settings::{COUNTDOWN_SECONDS, Settings, TitleChoice},
    store::{Store, now_ms},
    taste::{Started, Watch},
    title::{ArtKind, Episode, Kind, Logo, Show, Title, TitleId, shorten},
    tmdb::{ENGLISH, Language},
};

const ROW_PAGE_SIZE: usize = 24;
pub const ROW_MAX_ITEMS: usize = recommender::ROW_EXTENDED_MAX;
const SIMILAR: usize = 18;
const CARD_GENRES: usize = 3;
/// About four lines on a TV.
const CARD_SYNOPSIS: usize = 320;
const HISTORY_PAGE_SIZE: usize = 60;
const SHOWN_MAX_PER_REQUEST: usize = 100;
const MOST_WATCHED_CHANNELS_MAX: usize = 12;
const LIVE_STALE_MS: i64 = 60 * 60_000;
pub const QUERY_MAX: usize = 100;
/// New (uncached) search queries allowed per minute per household.
const SEARCH_PER_MINUTE: u32 = 30;
/// Candidates fetched per word row before filtering out cinema-only/upcoming titles.
const WORD_CANDIDATES_LOAD: usize = 48;
/// How long `quick=1` remembers earlier row order so polling never reshuffles shown titles.
const SEARCH_ORDER_TTL: Duration = Duration::from_secs(60);
const SEARCH_ORDER_MAX: usize = 256;
/// How long a failed background search fetch suppresses repeating it on `quick=1` polls.
const SEARCH_FAIL_TTL: Duration = Duration::from_secs(30);
const SEARCH_FAIL_MAX: usize = 512;
/// How long a page waits for details that are not in the cache.
const DETAILS_PATIENCE: Duration = Duration::from_secs(8);
const NOT_READY_RETRY: Duration = Duration::from_secs(2);
const MORE_PATIENCE: Duration = Duration::from_secs(4);
/// AIOStreams needs seconds to find similar titles, and the rest of the page is worth showing before that.
const SIMILAR_PATIENCE: Duration = Duration::from_millis(1200);
/// Titles whose look-up found no versions at all stay off the home screen for a week.
const NOTHING_HIDE_MS: i64 = 7 * 86_400_000;

/// Names of files. The app puts `images` of `ProfilesPage` and the size it needs in front.
#[derive(Debug, Serialize)]
pub struct CardArt {
    pub kind: ArtKind,
    pub card: Option<String>,
    /// To lay over the card when the kind is `logo`, and over the large picture always.
    pub logo: Option<Logo>,
    pub hero: Option<String>,
    /// The large picture is an upright poster.
    pub is_tall: bool,
}

#[derive(Debug, Serialize)]
pub struct CardPlace {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub still: Option<String>,
    /// From 0 to 1.
    pub at: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minutes_left: Option<u32>,
    /// True when a series returned to Continue watching because new episodes aired.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_new: bool,
}

#[derive(Debug, Serialize)]
pub struct Card {
    pub kind: Kind,
    pub name: String,
    pub year: Option<String>,
    pub last_year: Option<String>,
    pub genres: Vec<String>,
    pub length: Vec<Length>,
    /// Half of IMDb's score. Null when too few people voted.
    pub rating: Option<f64>,
    pub synopsis: String,
    pub trailer: Option<String>,
    pub art: CardArt,
    /// True when the title can be watched at home today.
    pub is_out: bool,
    /// Known future release date (`YYYY-MM-DD`) when `is_out` is false.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub out_on: Option<String>,
    /// Only of what this profile is in the middle of.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<CardPlace>,
    /// True when this profile marked the title "not for me". Omitted when false.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_disliked: bool,
    /// Weekly country chart rank or TMDB weekly trending badge. Omitted when in neither.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chart: Option<CardChart>,
    /// Whether this profile ticked the title in `which_liked`. Only on the cards of that row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_watched: Option<bool>,
}

/// One item in a paged row answer (`GET /api/row/{key}`): the card shape from home plus its `id`.
#[derive(Debug, Serialize)]
pub struct RowCard {
    pub id: TitleId,
    #[serde(flatten)]
    pub card: Card,
}

#[derive(Debug, Serialize)]
pub struct RowPage {
    pub titles: Vec<RowCard>,
    pub is_end: bool,
}

type Cards = BTreeMap<TitleId, Card>;

#[derive(Debug, Serialize)]
pub struct Person {
    pub id: String,
    pub name: String,
    /// Has a PIN at AIOStreams, which this service does not go around.
    pub is_locked: bool,
    /// Hidden at AIOStreams: not on "Who's watching?". Never true for everybody.
    pub is_hidden: bool,
    pub settings: Settings,
}

#[derive(Debug, Serialize)]
pub struct ProfilesPage {
    pub household: String,
    /// What comes before `{size}/{file}` for every picture.
    pub images: String,
    pub has_live_tv: bool,
    pub profiles: Vec<Person>,
}

#[derive(Debug, Serialize)]
pub struct HomePage {
    pub profile: String,
    pub language: String,
    pub has_live_tv: bool,
    /// False while the first quick home page is shown and the remaining rows are still being built.
    pub has_all_rows: bool,
    /// When this profile's history was last read, in milliseconds since 1970.
    pub read_at: i64,
    /// AIOStreams did not answer for a while, so this may miss what was watched since.
    pub is_old: bool,
    /// Single hero pick (Continue Watching within 2d, or top For you / Popular pick).
    pub hero: Option<recommender::Hero>,
    /// Legacy field for older apps: `[hero.id]` when `hero.from == "pick"`, else empty.
    pub featured: Vec<TitleId>,
    pub rows: Vec<RowPlan>,
    pub titles: Cards,
}

#[derive(Debug, Serialize)]
pub struct HistoryPage {
    pub items: Vec<recommender::HistoryEntry>,
    pub next: Option<String>,
    pub titles: Cards,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShownItem {
    pub row: String,
    pub at: u32,
    pub id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShownRequest {
    pub visit: String,
    pub shown: Vec<ShownItem>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DislikeRequest {
    #[serde(rename = "on")]
    pub is_on: bool,
}

#[derive(Debug, Serialize)]
pub struct ElsewhereBefore {
    pub watched: bool,
    pub elsewhere: bool,
}

#[derive(Debug, Serialize)]
pub struct ElsewhereWatchedAnswer {
    pub id: TitleId,
    pub is_watched: bool,
    pub before: ElsewhereBefore,
}

pub use crate::live_index::{LegacyChannelCard as ChannelCard, LiveAnswer, LiveListPage, LivePage};

/// Query parameters for `GET /api/live`.
#[derive(Debug, Default)]
pub struct LiveQuery<'req> {
    pub list: Option<&'req str>,
    pub country: Option<&'req str>,
    pub kind: Option<&'req str>,
    pub q: Option<&'req str>,
    pub from: Option<&'req str>,
    pub count: Option<&'req str>,
    pub at: Option<&'req str>,
    pub number: Option<&'req str>,
    /// This device does not show Live TV: it gets the page of a household without channels.
    pub is_off: bool,
}

#[derive(Debug, Serialize)]
pub struct RowsPage {
    pub rows: Vec<RowPlan>,
    pub titles: Cards,
}

#[derive(Debug, Serialize)]
pub struct GenreTile {
    pub genre: &'static str,
    /// The title that lends its picture.
    pub face: TitleId,
}

#[derive(Debug, Clone, Serialize)]
pub struct GenreValue {
    pub genre: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "key", rename_all = "snake_case")]
pub enum SearchRowName {
    PopularNow,
    HighlyRatedGenre { values: GenreValue },
    SearchResults,
    SearchWord { words: Vec<WordChip> },
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchRow {
    pub id: String,
    pub name: SearchRowName,
    pub titles: Vec<TitleId>,
}

#[derive(Debug, Serialize)]
pub struct SearchPage {
    pub is_complete: bool,
    pub words: Vec<WordChip>,
    pub rows: Vec<SearchRow>,
    /// Only when nothing was asked.
    pub genres: Vec<GenreTile>,
    pub titles: Cards,
}

#[derive(Debug, Serialize)]
pub struct PickPage {
    /// In the order to show them.
    pub picks: Vec<TitleId>,
    pub titles: Cards,
}

#[derive(Debug, Serialize)]
pub struct EpisodeCard {
    pub season: u32,
    pub episode: u32,
    pub name: String,
    pub synopsis: String,
    pub minutes: Option<u32>,
    pub still: Option<String>,
    pub is_watched: bool,
    /// From 0 to 1.
    pub at: f64,
}

#[derive(Debug, Serialize)]
pub struct SeasonCard {
    pub season: u32,
    pub episodes: usize,
    pub watched: usize,
}

/// What the Play button starts.
#[derive(Debug, PartialEq, Serialize)]
pub struct Play {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<u32>,
    pub at: f64,
}

#[derive(Debug, Serialize)]
pub struct TitlePage {
    pub id: TitleId,
    pub title: Card,
    pub cast: Vec<String>,
    pub is_saved: bool,
    pub is_watched: bool,
    pub is_disliked: bool,
    pub play: Play,
    pub seasons: Vec<SeasonCard>,
    /// Of one season: the one asked for, or else the one that Play is in.
    pub episodes: Vec<EpisodeCard>,
    /// False while similar titles are still being looked for. Asking again in a few seconds gives them.
    pub is_similar_ready: bool,
    pub similar: Vec<TitleId>,
    pub titles: Cards,
}

#[derive(Debug, Serialize)]
pub struct NextPage {
    /// Null after the last episode that is out.
    pub next: Option<EpisodeCard>,
    pub countdown_seconds: u32,
    /// So many episodes start by themselves before "still watching?". 0 never asks.
    pub ask_after: u8,
}

#[derive(Debug, Serialize)]
pub struct SourceHealth {
    pub is_ok: bool,
    pub condition: &'static str,
    /// The last thing that went wrong, also when all is well again.
    pub last_error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ProfileHealth {
    pub id: String,
    pub read_minutes_ago: Option<i64>,
    pub has_all_rows: bool,
}

#[derive(Debug, Serialize)]
pub struct HealthPage {
    pub is_ok: bool,
    /// Pages come from copies that are older than they should be.
    pub is_old: bool,
    pub aiostreams: SourceHealth,
    pub tmdb: SourceHealth,
    pub ratings_hours_old: Option<u64>,
    pub titles: u32,
    pub profiles: Vec<ProfileHealth>,
    /// Newer capabilities supported by this service so apps can hide controls absent on older servers.
    pub can: Vec<&'static str>,
    /// Only there, and false, without `COUCH_TRAILERS=on`: then an app has no use for its setting about them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trailers: Option<bool>,
}

type SearchOrderMemory = HashMap<(String, String), (Instant, HashMap<String, Vec<TitleId>>)>;
type SearchFailureMemory = Arc<Mutex<HashMap<String, Instant>>>;

pub struct Pages {
    pub refresher: Arc<Refresher>,
    search_by_household: Limiter<String>,
    search_order: Mutex<SearchOrderMemory>,
    search_failed: SearchFailureMemory,
}

impl Pages {
    pub fn new(refresher: Arc<Refresher>) -> Self {
        Self {
            refresher,
            search_by_household: Limiter::new(SEARCH_PER_MINUTE),
            search_order: Mutex::new(HashMap::new()),
            search_failed: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

/// What a page is made with: one profile, and what it watched.
struct View {
    household: String,
    language: String,
    watch: Watch,
    disliked: HashMap<String, i64>,
    chart_badges: HashMap<TitleId, CardChart>,
    read_at: i64,
}

fn card_art(title: &Title) -> CardArt {
    let art = &title.art;
    CardArt {
        kind: art.kind(),
        card: art.card_file().map(ToOwned::to_owned),
        logo: art.logo.clone(),
        hero: art.hero_file().map(ToOwned::to_owned),
        is_tall: art.clean.is_none() && art.titled.is_none() && art.poster.is_some(),
    }
}

impl Pages {
    // Bits ----------------------------------------------------------------------

    fn view(&self, profile: &Profile) -> PageResult<View> {
        self.refresher.visit(profile)?;
        self.view_local(profile)
    }

    fn view_local(&self, profile: &Profile) -> PageResult<View> {
        let watch = self
            .refresher
            .library
            .watch(&profile.id)?
            .ok_or(PageError::NotReady)?;
        let disliked = self.refresher.library.keep.disliked(&profile.id)?;
        let chart_badges = self.refresher.library.chart_badges()?;
        Ok(View {
            household: profile.household.clone(),
            language: self.refresher.settings(&profile.id)?.language,
            watch: watch.body,
            disliked,
            chart_badges,
            read_at: watch.at_ms,
        })
    }

    fn home_fallback_months(&self) -> u32 {
        self.refresher
            .library
            .recommender
            .availability
            .home_release_fallback_months
    }

    /// Reads stored recommender rows for `profile`, building locally (zero network calls) only when
    /// no rows exist yet (or no v1 explanation exists when `preserve_legacy` is false).
    /// When `preserve_legacy` is true, non-empty rows from an older rules version are served as-is
    /// (`has_all_rows: false`) until the background refresher upgrades them.
    fn fresh_rows(&self, profile: &Profile, preserve_legacy: bool) -> PageResult<Rows> {
        let library = &self.refresher.library;
        let held = library.rows(&profile.id)?;
        if preserve_legacy
            && let Some(dated) = &held
            && dated.body.rules < crate::library::ROWS_RULES
            && !dated.body.rows.is_empty()
        {
            return Ok(dated.body.clone());
        }
        let needs_local = held.as_ref().is_none_or(|dated| dated.body.why.is_none());
        if needs_local {
            library.rebuild_rows_local(profile)?;
        }
        library
            .rows(&profile.id)?
            .map(|dated| dated.body)
            .ok_or(PageError::NotReady)
    }

    fn titles<'id>(
        &self,
        view: &View,
        ids: impl IntoIterator<Item = &'id TitleId>,
    ) -> StoreResult<HashMap<TitleId, Title>> {
        self.refresher
            .library
            .store
            .titles_for(&view.household, ids, &view.language)
    }

    fn card_with_place(
        &self,
        view: &View,
        title: &Title,
        today: &str,
        rec_place: Option<&recommender::ContinueItem>,
        allow_raw_place: bool,
    ) -> StoreResult<Card> {
        let library = &self.refresher.library;
        let raw_started = allow_raw_place
            .then(|| view.watch.place_in(&title.id))
            .flatten();
        let needs_show = rec_place.is_some_and(|item| item.episode > 0)
            || raw_started.is_some_and(|started| started.episode > 0);
        let show = if needs_show {
            library.show(&view.household, &title.id, &view.language)?
        } else {
            None
        };
        let (length_place, card_place_val) = if let Some(item) = rec_place {
            let episode = (item.episode > 0)
                .then(|| {
                    show.as_ref()
                        .and_then(|show| show.episode(item.season, item.episode))
                })
                .flatten();
            let minutes = if item.episode > 0 {
                episode.and_then(|entry| entry.minutes).or(title.minutes)
            } else {
                title.minutes
            };
            let is_episode = item.episode > 0;
            let place = Place {
                season: item.season,
                episode: item.episode,
                // The recommender only counts a real start. Who saw less still wants to go on from there.
                at: view
                    .watch
                    .left_at(
                        &title.id,
                        is_episode.then_some(item.season),
                        is_episode.then_some(item.episode),
                        library.recommender.completion.episode_completed_fraction,
                    )
                    .unwrap_or(item.at),
                minutes,
            };
            let card_place_item = card_place_from_continue(item, &place, show.as_ref());
            (Some(place), Some(card_place_item))
        } else if let Some(started) = raw_started {
            let place = place_of(started, show.as_ref());
            let card_place_item = card_place(started, &place, show.as_ref());
            (Some(place), Some(card_place_item))
        } else {
            (None, None)
        };
        let rating = match &title.imdb_id {
            Some(imdb_id) => library
                .store
                .rating(imdb_id)?
                .and_then(crate::title::Rating::out_of_five),
            None => None,
        };
        Ok(Card {
            kind: title.kind,
            name: title.name.clone(),
            year: title.year.clone(),
            last_year: title.last_year.clone(),
            genres: title.genres.iter().take(CARD_GENRES).cloned().collect(),
            length: lengths(title, show.as_ref(), length_place.as_ref()),
            rating,
            synopsis: shorten(&title.synopsis, CARD_SYNOPSIS),
            trailer: title.trailer.clone().filter(|_| library.has_trailers()),
            art: card_art(title),
            is_out: title.is_out_with_fallback(today, self.home_fallback_months()),
            out_on: title.out_on_with_fallback(today, self.home_fallback_months()),
            place: card_place_val,
            is_disliked: view.disliked.contains_key(title.id.as_str()),
            chart: view.chart_badges.get(&title.id).cloned(),
            is_watched: None,
        })
    }

    /// Cards for everything the rows and lists name. Uses ONLY recommender-approved real starts for
    /// `place`, so barely-started titles never leak into home, saved, pick, history, or search.
    fn cards<'id>(
        &self,
        view: &View,
        titles: &HashMap<TitleId, Title>,
        ids: impl IntoIterator<Item = &'id TitleId>,
        started_places: &BTreeMap<TitleId, recommender::ContinueItem>,
        today: &str,
    ) -> StoreResult<Cards> {
        let mut cards = Cards::new();
        for id in ids {
            if let Some(title) = titles.get(id)
                && !cards.contains_key(id)
            {
                let card =
                    self.card_with_place(view, title, today, started_places.get(id), false)?;
                cards.insert(id.clone(), card);
            }
        }
        Ok(cards)
    }

    // Pages ---------------------------------------------------------------------

    pub fn profiles(&self, household: &str, images: String) -> PageResult<ProfilesPage> {
        let mut people = Vec::new();
        for profile in self.refresher.profiles(household)? {
            let settings = self.refresher.settings(&profile.id)?;
            people.push(Person {
                // Until AIOStreams told who is hidden: the account that only holds the others together.
                is_hidden: profile.is_hidden.unwrap_or(profile.source_name.is_empty()),
                id: profile.id,
                name: profile.name,
                is_locked: profile.is_locked,
                settings,
            });
        }
        // Someone has to be left to choose. A household of one is hidden at AIOStreams as well.
        if !people
            .iter()
            .any(|person| !person.is_hidden && !person.is_locked)
        {
            for person in &mut people {
                person.is_hidden = false;
            }
        }
        if people.is_empty() {
            return Err(PageError::NotReady);
        }
        Ok(ProfilesPage {
            household: household.to_owned(),
            images,
            has_live_tv: self.refresher.library.has_live_tv(household)?,
            profiles: people,
        })
    }

    pub fn home(&self, profile: &Profile) -> PageResult<HomePage> {
        let library = &self.refresher.library;
        let now = now_ms();
        library
            .store
            .note_profile_used(&profile.id, library.store.clock_ms())?;
        let today = day_of(now);
        // On another UTC day than the last build (#27b), rebuild locally with zero network before
        // answering so the viewer sees today's order at once, and run the network part behind it.
        let day_rollover = library.watch(&profile.id)?.is_some()
            && library.rows(&profile.id)?.is_some_and(|held| {
                held.body.is_current() && held.body.built_day_or(held.at_ms) != today
            });
        let view = if day_rollover {
            self.refresher.note_visited(&profile.id);
            library.rebuild_rows_local(profile)?;
            self.view_local(profile)?
        } else {
            self.view(profile)?
        };
        let stored = self.fresh_rows(profile, true)?;
        let is_complete = stored.is_current();
        library.mark_served_build(&profile.id, stored.build_id)?;
        if day_rollover {
            self.refresher.refresh_day_rollover(profile, &today);
        }

        let finished_movies = finished_movies_of(&view.watch);
        let nothing = nothing_hidden(&library.store, &profile.household)?;
        let extended = matching_row_build(library, &profile.id, stored.build_id)?;

        let hero_id = stored.hero.as_ref().and_then(|hero| couch_id(&hero.id));
        let named = stored.rows.iter().filter_map(|row| row.name.about());
        let mut titles = self.titles(
            &view,
            stored
                .rows
                .iter()
                .flat_map(|row| &row.titles)
                .chain(named)
                .chain(hero_id.iter()),
        )?;

        let filter = HomeFilter {
            library,
            household: &view.household,
            language: &view.language,
            extended: extended.as_ref(),
            leaves_out: LeavesOut {
                disliked: &view.disliked,
                finished_movies: &finished_movies,
                nothing: &nothing,
            },
        };
        let (mut rows, hero) = filter.apply(stored.rows, stored.hero, &mut titles)?;
        for row in &mut rows {
            speak(row, &titles);
        }
        let featured: Vec<TitleId> = match &hero {
            Some(chosen) if chosen.from == recommender::HeroFrom::Pick => {
                couch_id(&chosen.id).into_iter().collect()
            }
            _ => Vec::new(),
        };
        if let Some(chosen) = &hero
            && chosen.from == recommender::HeroFrom::Pick
        {
            self.refresher.library.keep.record_hero(
                &profile.id,
                chosen.id.as_str(),
                &today,
                now,
            )?;
        }

        let card_ids = rows
            .iter()
            .flat_map(|row| row.titles.iter())
            .chain(featured.iter());
        let mut cards = self.cards(&view, &titles, card_ids, &stored.started_places, &today)?;
        for row in rows.iter().filter(|row| row.name == RowName::WhichLiked) {
            for id in &row.titles {
                if let Some(card) = cards.get_mut(id) {
                    card.is_watched = Some(self.is_seen_elsewhere(profile, id)?);
                }
            }
        }

        Ok(HomePage {
            profile: profile.id.clone(),
            language: view.language,
            has_live_tv: self.refresher.library.has_live_tv(&profile.household)?,
            has_all_rows: is_complete,
            read_at: view.read_at,
            is_old: now - view.read_at > STALE_MS,
            hero,
            featured,
            rows,
            titles: cards,
        })
    }

    /// Returns the next page (at most 24 titles, capped at 120 total) of one row in the exact order
    /// shown on `/api/home` (or `/api/search?genre=...` / `/api/saved`). Uses cached row builds so
    /// scrolling survives background home rebuilds without making TMDB calls when the pool is cached.
    pub fn row(
        &self,
        profile: &Profile,
        key: &str,
        after: usize,
        seen: &[TitleId],
    ) -> PageResult<RowPage> {
        if !is_valid_row_key(key) {
            return Err(PageError::BadRequest);
        }
        let view = self.view(profile)?;
        if after >= ROW_MAX_ITEMS {
            return Ok(RowPage {
                titles: Vec::new(),
                is_end: true,
            });
        }
        let library = &self.refresher.library;
        let today = day_of(now_ms());
        let seen_set: HashSet<&TitleId> = seen.iter().collect();

        if matches!(
            key,
            "list_started" | "list_movies" | "list_series" | "list_soon"
        ) {
            let stored = self.fresh_rows(profile, false)?;
            let raw: Vec<TitleId> = stored
                .saved_sections
                .into_iter()
                .find(|sec| sec.id == key)
                .map(|sec| sec.titles)
                .unwrap_or_default();
            let titles = self.titles(&view, &raw)?;
            let eligible: Vec<TitleId> = raw
                .into_iter()
                .filter(|id| titles.contains_key(id))
                .collect();
            let from_match = seen.is_empty() || prefix_contains_seen(&eligible, after, seen);
            let (page_ids, is_end) = select_row_page(&eligible, from_match, after, &seen_set);
            return Ok(RowPage {
                titles: self.row_cards(&view, &titles, page_ids, &stored.started_places, &today)?,
                is_end,
            });
        }

        if let Some(seed_id) = key.strip_prefix("because-")
            && view.disliked.contains_key(seed_id)
        {
            return Ok(RowPage {
                titles: Vec::new(),
                is_end: true,
            });
        }

        let stored = self.fresh_rows(profile, true)?;
        let mut builds = library.row_builds(&profile.id)?;
        if builds.as_ref().is_none_or(|held| held.builds.is_empty()) && stored.why.is_some() {
            library.rebuild_rows_local(profile)?;
            builds = library.row_builds(&profile.id)?;
        }

        let finished_movies = finished_movies_of(&view.watch);
        let nothing = nothing_hidden(&library.store, &profile.household)?;
        let leaves_out = LeavesOut {
            disliked: &view.disliked,
            finished_movies: &finished_movies,
            nothing: &nothing,
        };
        let is_live_eligible = |id: &TitleId| leaves_out.allows(key, id);

        let (raw_list, from_matching_build): (Vec<TitleId>, bool) = if let Some(held) = &builds
            && !held.builds.is_empty()
        {
            let served = held
                .served_build
                .and_then(|id| held.builds.iter().find(|build| build.id == id));
            let latest = held.builds.last();
            if seen.is_empty() {
                let chosen = served.or(latest);
                (
                    chosen
                        .and_then(|build| build.rows.get(key))
                        .cloned()
                        .unwrap_or_default(),
                    served.is_some(),
                )
            } else {
                let build_matches = |build: &crate::library::RowBuild| {
                    build.rows.get(key).is_some_and(|ids| {
                        let filtered: Vec<TitleId> = ids
                            .iter()
                            .filter(|id| is_live_eligible(id))
                            .cloned()
                            .collect();
                        prefix_contains_seen(&filtered, after, seen)
                    })
                };
                if let Some(build) = served.filter(|build| build_matches(build)) {
                    (build.rows.get(key).cloned().unwrap_or_default(), true)
                } else if let Some(build) =
                    held.builds.iter().rev().find(|build| build_matches(build))
                {
                    (build.rows.get(key).cloned().unwrap_or_default(), true)
                } else {
                    (
                        latest
                            .and_then(|build| build.rows.get(key))
                            .cloned()
                            .unwrap_or_default(),
                        false,
                    )
                }
            }
        } else {
            let legacy = stored
                .rows
                .iter()
                .find(|row| row.id == key)
                .map(|row| row.titles.clone())
                .unwrap_or_default();
            (legacy, true)
        };

        // For `genre-<g>`, serve the home shelf from ROW_BUILDS when present and matching `seen`;
        // otherwise fall back to Search's `/api/search?genre=<g>` browse pool.
        if let Some(rest) = key.strip_prefix("genre-")
            && (raw_list.is_empty() || (!seen.is_empty() && !from_matching_build))
        {
            let genre_key = genre::known(rest).ok_or(PageError::BadRequest)?;
            let mut raw = library.of_genre_held(genre_key)?;
            if raw.is_empty() {
                raw = self.of_genre(&profile.household, genre_key)?;
            }
            let titles = self.titles(&view, &raw)?;
            let fallback_months = self.home_fallback_months();
            let out_ids: Vec<TitleId> = raw
                .into_iter()
                .filter(|id| {
                    !view.disliked.contains_key(id.as_str())
                        && titles.get(id).is_some_and(|title| {
                            title.is_out_with_fallback(&today, fallback_months)
                        })
                })
                .collect();
            let full = diversify(out_ids, &titles);
            let from_match = seen.is_empty() || prefix_contains_seen(&full, after, seen);
            let (page_ids, is_end) = select_row_page(&full, from_match, after, &seen_set);
            return Ok(RowPage {
                titles: self.row_cards(&view, &titles, page_ids, &stored.started_places, &today)?,
                is_end,
            });
        }

        let titles = self.titles(&view, &raw_list)?;
        let eligible: Vec<TitleId> = raw_list
            .into_iter()
            .filter(|id| titles.contains_key(id) && is_live_eligible(id))
            .collect();
        let (page_ids, is_end) = select_row_page(&eligible, from_matching_build, after, &seen_set);
        let cards = self.row_cards(&view, &titles, page_ids, &stored.started_places, &today)?;
        Ok(RowPage {
            titles: cards,
            is_end,
        })
    }

    fn row_cards(
        &self,
        view: &View,
        titles: &HashMap<TitleId, Title>,
        ids: Vec<TitleId>,
        started_places: &BTreeMap<TitleId, recommender::ContinueItem>,
        today: &str,
    ) -> StoreResult<Vec<RowCard>> {
        let mut cards = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(title) = titles.get(&id) {
                let card =
                    self.card_with_place(view, title, today, started_places.get(&id), false)?;
                cards.push(RowCard { id, card });
            }
        }
        Ok(cards)
    }

    /// Pick for me: draws from the recommender's scored picks.
    pub fn pick(&self, profile: &Profile) -> PageResult<PickPage> {
        let view = self.view(profile)?;
        let today = day_of(now_ms());
        let stored = self.fresh_rows(profile, false)?;
        let titles = self.titles(&view, &stored.picks)?;
        let picks: Vec<TitleId> = stored
            .picks
            .into_iter()
            .filter(|id| titles.contains_key(id) && !view.disliked.contains_key(id.as_str()))
            .collect();
        let cards = self.cards(&view, &titles, &picks, &stored.started_places, &today)?;
        Ok(PickPage {
            picks,
            titles: cards,
        })
    }

    /// Watchlist sections: Started (`list_started`), Films (`list_movies`), Series (`list_series`),
    /// Coming soon (`list_soon`). Finished titles disappear from screen while staying saved upstream;
    /// disliked titles stay in their normal section with `is_disliked: true`.
    pub fn saved(&self, profile: &Profile) -> PageResult<RowsPage> {
        let view = self.view(profile)?;
        let today = day_of(now_ms());
        let stored = self.fresh_rows(profile, false)?;
        let titles = self.titles(
            &view,
            stored.saved_sections.iter().flat_map(|row| &row.titles),
        )?;
        let mut rows = stored.saved_sections;
        for row in &mut rows {
            row.titles.retain(|id| titles.contains_key(id));
        }
        rows.retain(|row| !row.titles.is_empty());
        let cards = self.cards(
            &view,
            &titles,
            rows.iter().flat_map(|row| &row.titles),
            &stored.started_places,
            &today,
        )?;
        Ok(RowsPage {
            rows,
            titles: cards,
        })
    }

    /// Marks or unmarks a title as disliked ("not for me") for `profile`.
    /// Stored only in `keep.db`; rebuilds rows locally right away so the next answer reflects it.
    pub fn set_dislike(&self, profile: &Profile, id: &TitleId, is_on: bool) -> PageResult<bool> {
        let library = &self.refresher.library;
        library
            .keep
            .set_disliked(&profile.household, &profile.id, id.as_str(), is_on)?;
        if library.watch(&profile.id)?.is_some() {
            library.rebuild_rows_local(profile)?;
            self.refresher.rebuild_rows_soon(profile);
        }
        // Only fetch unknown title details within the household search budget; the dislike stays saved either way.
        if is_on
            && id.tmdb_ref().is_some()
            && library.store.title_read_at(id)?.is_none()
            && !library.is_gone(id).unwrap_or(false)
            && self
                .search_by_household
                .allows(profile.household.clone(), Instant::now())
        {
            let worker = Arc::clone(library);
            let id = id.clone();
            let household = profile.household.clone();
            self.refresher.tasks.run_for(
                Some(&household),
                &format!("title:dislike:{}", id.as_str()),
                Duration::ZERO,
                move || {
                    say("a disliked title", worker.load_title(&id));
                },
            );
        }
        Ok(is_on)
    }

    /// Marks or unmarks `id` as "seen elsewhere and liked" (`keep.db` only, never sent to AIOStreams).
    /// Answers immediately, rebuilds other rows locally while keeping today's `which_liked` cards.
    pub fn set_watched_elsewhere(
        &self,
        profile: &Profile,
        id: &TitleId,
        watched: bool,
    ) -> PageResult<ElsewhereWatchedAnswer> {
        let library = &self.refresher.library;
        let was_elsewhere = library.keep.is_seen_elsewhere(&profile.id, id.as_str())?;
        if watched {
            library.keep.set_seen_elsewhere(
                &profile.household,
                &profile.id,
                id.as_str(),
                now_ms(),
                None,
            )?;
        } else {
            library
                .keep
                .remove_seen_elsewhere(&profile.id, id.as_str())?;
        }
        if library.watch(&profile.id)?.is_some() {
            library.rebuild_rows_local(profile)?;
            self.refresher.rebuild_rows_after_elsewhere(profile);
        }
        Ok(ElsewhereWatchedAnswer {
            id: id.clone(),
            is_watched: watched,
            before: ElsewhereBefore {
                watched: was_elsewhere,
                elsewhere: true,
            },
        })
    }

    pub fn is_seen_elsewhere(&self, profile: &Profile, id: &TitleId) -> StoreResult<bool> {
        self.refresher
            .library
            .keep
            .is_seen_elsewhere(&profile.id, id.as_str())
    }

    pub fn clear_seen_elsewhere_local(&self, profile: &Profile, id: &TitleId) -> StoreResult<bool> {
        let library = &self.refresher.library;
        let removed = library
            .keep
            .remove_seen_elsewhere(&profile.id, id.as_str())?;
        if removed && library.watch(&profile.id)?.is_some() {
            library.rebuild_rows_local(profile)?;
        }
        Ok(removed)
    }

    /// True when AIOStreams watch cache has any watched or started record for `id`.
    pub fn has_aio_watch_for(&self, profile: &Profile, id: &TitleId) -> StoreResult<bool> {
        let Some(held) = self.refresher.library.watch(&profile.id)? else {
            return Ok(false);
        };
        Ok(held.body.seen.iter().any(|seen| seen.title == *id)
            || held.body.started.iter().any(|started| started.title == *id))
    }

    /// Full explanation of how this profile's current home & watchlist page was built.
    pub fn why(&self, profile: &Profile) -> PageResult<recommender::WhyReport> {
        let view = self.view(profile)?;
        let stored = self.fresh_rows(profile, false)?;
        let mut report = stored.why.ok_or(PageError::NotReady)?;
        // Localize every title name into the profile's chosen language so a person can read it.
        let mut ids: Vec<TitleId> = Vec::new();
        let mut push_id = |raw: &recommender::TitleId| {
            if let Some(id) = couch_id(raw) {
                ids.push(id);
            }
        };
        for seed in &report.seeds {
            push_id(&seed.id);
        }
        for ignored in &report.ignored_history {
            push_id(&ignored.id);
        }
        if let Some(hero) = &report.hero.chosen {
            push_id(&hero.id);
        }
        for rej in &report.hero.rejected {
            push_id(&rej.id);
        }
        for row in &report.rows {
            for placed in &row.placed {
                push_id(&placed.id);
                for src in &placed.sources {
                    push_id(&src.seed_id);
                }
            }
            for rej in &row.rejected {
                push_id(&rej.id);
            }
        }
        for sec in &report.saved_sections {
            for item in &sec.titles {
                push_id(&item.id);
            }
        }
        let titles = self.titles(&view, &ids)?;
        let lookup = |raw: &recommender::TitleId| -> Option<String> {
            let id = couch_id(raw)?;
            titles.get(&id).map(|title| title.name.clone())
        };
        for seed in &mut report.seeds {
            if let Some(name) = lookup(&seed.id) {
                seed.name = name;
            }
        }
        for ignored in &mut report.ignored_history {
            if let Some(name) = lookup(&ignored.id) {
                ignored.name = name;
            }
        }
        if let Some(hero) = &report.hero.chosen
            && let Some(name) = lookup(&hero.id)
        {
            report.hero.name = Some(name);
        }
        for rej in &mut report.hero.rejected {
            if let Some(name) = lookup(&rej.id) {
                rej.name = name;
            }
        }
        for row in &mut report.rows {
            for placed in &mut row.placed {
                if let Some(name) = lookup(&placed.id) {
                    placed.name = name;
                }
                for src in &mut placed.sources {
                    if let Some(name) = lookup(&src.seed_id) {
                        src.seed_name = name;
                    }
                }
            }
            for rej in &mut row.rejected {
                if let Some(name) = lookup(&rej.id) {
                    rej.name = name;
                }
            }
        }
        for sec in &mut report.saved_sections {
            for item in &mut sec.titles {
                if let Some(name) = lookup(&item.id) {
                    item.name = name;
                }
            }
        }
        Ok(report)
    }

    /// Watch history that counts for this person (finished or really started), latest first, 60 per page.
    pub fn history(&self, profile: &Profile, from: Option<&str>) -> PageResult<HistoryPage> {
        let view = self.view(profile)?;
        let today = day_of(now_ms());
        let cursor = match from.filter(|text| !text.is_empty()) {
            Some(raw) => Some(parse_history_cursor(raw).ok_or(PageError::BadRequest)?),
            None => None,
        };
        let library = &self.refresher.library;
        let stored = self.fresh_rows(profile, false)?;
        let input = library.build_recommender_input_local(profile)?;
        let mut all = recommender::history(&input);
        if let Some((cursor_ms, cursor_id)) = cursor {
            all.retain(|entry| {
                entry.watched_at < cursor_ms
                    || (entry.watched_at == cursor_ms && entry.id.as_str() > cursor_id.as_str())
            });
        }
        let has_more = all.len() > HISTORY_PAGE_SIZE;
        all.truncate(HISTORY_PAGE_SIZE);
        let next = if has_more {
            all.last()
                .map(|last| format!("{},{}", last.watched_at, last.id.as_str()))
        } else {
            None
        };
        let ids: Vec<TitleId> = all.iter().filter_map(|entry| couch_id(&entry.id)).collect();
        let titles = self.titles(&view, &ids)?;
        let cards = self.cards(&view, &titles, &ids, &stored.started_places, &today)?;
        Ok(HistoryPage {
            items: all,
            next,
            titles: cards,
        })
    }

    /// Records titles visibly shown on screen, once per `(profile, title, day)`, kept 90 days.
    pub fn record_shown(&self, profile: &Profile, request: &ShownRequest) -> PageResult<()> {
        let library = &self.refresher.library;
        if !is_visit_id(&request.visit) || request.shown.len() > SHOWN_MAX_PER_REQUEST {
            return Err(PageError::BadRequest);
        }
        let mut entries = Vec::with_capacity(request.shown.len());
        for item in &request.shown {
            if !is_row_id(&item.row) || TitleId::parse(&item.id).is_none() {
                return Err(PageError::BadRequest);
            }
            entries.push(ShownEntry {
                row: &item.row,
                at: item.at,
                title_id: &item.id,
            });
        }
        let now = now_ms();
        let today = day_of(now);
        library
            .keep
            .record_shown(&profile.id, &today, &request.visit, &entries, now)?;
        Ok(())
    }

    /// Local-only view for `quick=1` search: never waits for AIOStreams or TMDB.
    fn view_for_quick_search(&self, profile: &Profile) -> StoreResult<View> {
        let library = &self.refresher.library;
        let held = library.watch(&profile.id)?;
        let (watch, read_at) =
            held.map_or_else(|| (Watch::default(), 0), |dated| (dated.body, dated.at_ms));
        let disliked = library.keep.disliked(&profile.id)?;
        let chart_badges = library.chart_badges()?;
        Ok(View {
            household: profile.household.clone(),
            language: self.refresher.settings(&profile.id)?.language,
            watch,
            disliked,
            chart_badges,
            read_at,
        })
    }

    fn is_recently_failed(&self, key: &str) -> bool {
        let now = Instant::now();
        let mut failed = locked(&self.search_failed);
        if let Some(&at) = failed.get(key) {
            if now.saturating_duration_since(at) < SEARCH_FAIL_TTL {
                return true;
            }
            failed.remove(key);
        }
        false
    }

    fn remember_search_order(&self, profile_id: &str, question: &str, rows: &[SearchRow]) {
        let now = Instant::now();
        let mut cache = locked(&self.search_order);
        if cache.len() >= SEARCH_ORDER_MAX {
            cache.retain(|_, (at, _)| now.saturating_duration_since(*at) < SEARCH_ORDER_TTL);
            if cache.len() >= SEARCH_ORDER_MAX
                && let Some(oldest) = cache
                    .iter()
                    .min_by_key(|(_, (at, _))| *at)
                    .map(|(key, _)| key.clone())
            {
                cache.remove(&oldest);
            }
        }
        let map: HashMap<String, Vec<TitleId>> = rows
            .iter()
            .map(|row| (row.id.clone(), row.titles.clone()))
            .collect();
        cache.insert((profile_id.to_owned(), question.to_owned()), (now, map));
    }

    fn previous_search_order(
        &self,
        profile_id: &str,
        question: &str,
    ) -> HashMap<String, Vec<TitleId>> {
        let now = Instant::now();
        let mut cache = locked(&self.search_order);
        let key = (profile_id.to_owned(), question.to_owned());
        if let Some((at, map)) = cache.get(&key) {
            if now.saturating_duration_since(*at) < SEARCH_ORDER_TTL {
                return map.clone();
            }
            cache.remove(&key);
        }
        HashMap::new()
    }

    /// Titles by name, word or genre. With none: what is popular now, and genres to choose from.
    pub fn search(
        &self,
        profile: &Profile,
        query: Option<&str>,
        word: Option<&str>,
        genre: Option<&str>,
        quick: bool,
    ) -> PageResult<SearchPage> {
        if word.is_some() && (query.is_some() || genre.is_some()) {
            return Err(PageError::BadRequest);
        }
        if let Some(raw_word) = word {
            return self.search_word(profile, raw_word, quick);
        }
        let raw_query = query.unwrap_or("");
        if raw_query.chars().any(char::is_control) || raw_query.len() > QUERY_MAX * 4 {
            return Err(PageError::BadRequest);
        }
        let cleaned_query = raw_query.split_whitespace().collect::<Vec<_>>().join(" ");
        if cleaned_query.chars().count() > QUERY_MAX {
            return Err(PageError::BadRequest);
        }

        if let Some(asked) = genre {
            return self.search_genre_legacy(profile, asked);
        }
        if cleaned_query.is_empty() {
            return self.search_browse_legacy(profile);
        }
        self.search_text(profile, &cleaned_query, quick)
    }

    fn search_genre_legacy(&self, profile: &Profile, asked: &str) -> PageResult<SearchPage> {
        let view = self.view(profile)?;
        let library = &self.refresher.library;
        let key = genre::known(asked).ok_or(PageError::BadRequest)?;
        let ids = self.of_genre(&profile.household, key)?;
        let today = day_of(now_ms());
        let titles = self.titles(&view, &ids)?;
        let fallback_months = self.home_fallback_months();
        let out_ids: Vec<TitleId> = ids
            .into_iter()
            .filter(|id| {
                !view.disliked.contains_key(id.as_str())
                    && titles
                        .get(id)
                        .is_some_and(|title| title.is_out_with_fallback(&today, fallback_months))
            })
            .collect();
        let mut shown = diversify(out_ids, &titles);
        shown.truncate(SEARCH_ROW_MAX);
        let rows = vec![SearchRow {
            id: format!("genre-{key}"),
            name: SearchRowName::HighlyRatedGenre {
                values: GenreValue {
                    genre: key.to_owned(),
                },
            },
            titles: shown,
        }];
        let started_places = library
            .rows(&profile.id)?
            .map(|dated| dated.body.started_places)
            .unwrap_or_default();
        let cards = self.cards(
            &view,
            &titles,
            rows.iter().flat_map(|row| &row.titles),
            &started_places,
            &today,
        )?;
        Ok(SearchPage {
            is_complete: true,
            words: Vec::new(),
            rows,
            genres: Vec::new(),
            titles: cards,
        })
    }

    fn search_browse_legacy(&self, profile: &Profile) -> PageResult<SearchPage> {
        let view = self.view(profile)?;
        let library = &self.refresher.library;
        let today = day_of(now_ms());
        let popular = library.popular(&profile.household)?;
        let popular_titles = self.titles(&view, &popular)?;
        let fallback_months = self.home_fallback_months();
        let out_popular: Vec<TitleId> = popular
            .into_iter()
            .filter(|id| {
                !view.disliked.contains_key(id.as_str())
                    && popular_titles
                        .get(id)
                        .is_some_and(|title| title.is_out_with_fallback(&today, fallback_months))
            })
            .collect();
        let genres = genre_tiles(&popular_titles, &out_popular);
        let faces: Vec<TitleId> = genres.iter().map(|tile| tile.face.clone()).collect();
        let mut shown = diversify(out_popular, &popular_titles);
        shown.truncate(SEARCH_ROW_MAX);
        let rows = vec![SearchRow {
            id: "popular".to_owned(),
            name: SearchRowName::PopularNow,
            titles: shown,
        }];
        let started_places = library
            .rows(&profile.id)?
            .map(|dated| dated.body.started_places)
            .unwrap_or_default();
        let cards = self.cards(
            &view,
            &popular_titles,
            rows.iter().flat_map(|row| &row.titles).chain(&faces),
            &started_places,
            &today,
        )?;
        Ok(SearchPage {
            is_complete: true,
            words: Vec::new(),
            rows,
            genres,
            titles: cards,
        })
    }

    fn search_word(
        &self,
        profile: &Profile,
        raw_word: &str,
        quick: bool,
    ) -> PageResult<SearchPage> {
        let word_ids = find::parse_word_query(raw_word).map_err(|err| match err {
            ParseWordError::Malformed => PageError::BadRequest,
            ParseWordError::Unknown => PageError::UnknownWord,
        })?;
        let library = &self.refresher.library;
        for word_id in &word_ids {
            if matches!(word_id, WordId::Films(_) | WordId::Person(_))
                && library.is_word_gone(word_id)?
            {
                return Err(PageError::UnknownWord);
            }
        }
        let view = if quick {
            self.view_for_quick_search(profile)?
        } else {
            self.view(profile)?
        };
        let deadline = Instant::now() + DETAILS_PATIENCE;
        let mut pending = false;

        let word_key = word_cache_key(&word_ids);
        if !library.has_fresh_word_list(&word_ids)? {
            let started_ok =
                self.fetch_word_in_task(&view.household, &word_key, &word_ids, quick, deadline);
            if !started_ok {
                pending = true;
            }
        }
        for word_id in &word_ids {
            if matches!(word_id, WordId::Films(_) | WordId::Person(_))
                && library.is_word_gone(word_id)?
            {
                return Err(PageError::UnknownWord);
            }
        }

        let cached = library.word_list_held(&word_ids)?.map(|dated| dated.body);
        let index = library.names.snapshot();
        let mut chips = Vec::with_capacity(word_ids.len());
        for word_id in &word_ids {
            let fallback_name = (word_ids.len() == 1)
                .then(|| cached.as_ref().and_then(|list| list.label.as_deref()))
                .flatten();
            if let Some(chip) = find::chip_for(word_id, &view.language, &index, fallback_name) {
                chips.push(chip);
            }
        }

        let candidates: Vec<TitleId> = cached
            .as_ref()
            .map(|list| order_word_hits(list, None, SortOrder::Default))
            .unwrap_or_default()
            .into_iter()
            .take(WORD_CANDIDATES_LOAD)
            .collect();

        if self.ensure_search_details(&view.household, &word_key, &candidates, quick, deadline)? {
            pending = true;
        }

        let today = day_of(now_ms());
        let fallback_months = self.home_fallback_months();
        let titles = self.titles(&view, &candidates)?;
        let out_ids: Vec<TitleId> = candidates
            .into_iter()
            .filter(|id| {
                titles
                    .get(id)
                    .is_some_and(|title| title.is_out_with_fallback(&today, fallback_months))
            })
            .collect();

        let question_key = format!("w:{raw_word}");
        let row_id = format!(
            "word-{}",
            word_ids
                .iter()
                .map(WordId::id_string)
                .collect::<Vec<_>>()
                .join("+")
        );
        let prev = if quick {
            self.previous_search_order(&profile.id, &question_key)
        } else {
            HashMap::new()
        };
        let ordered = apply_previous_order(out_ids, prev.get(&row_id), SEARCH_ROW_MAX);
        let mut rows = Vec::new();
        if !ordered.is_empty() && !chips.is_empty() {
            rows.push(SearchRow {
                id: row_id,
                name: SearchRowName::SearchWord { words: chips },
                titles: ordered,
            });
        }
        if quick {
            self.remember_search_order(&profile.id, &question_key, &rows);
        }
        let started_places = library
            .rows(&profile.id)?
            .map(|dated| dated.body.started_places)
            .unwrap_or_default();
        let cards = self.cards(
            &view,
            &titles,
            rows.iter().flat_map(|row| &row.titles),
            &started_places,
            &today,
        )?;
        Ok(SearchPage {
            is_complete: !pending,
            words: Vec::new(),
            rows,
            genres: Vec::new(),
            titles: cards,
        })
    }

    fn search_text(&self, profile: &Profile, query: &str, quick: bool) -> PageResult<SearchPage> {
        let library = &self.refresher.library;
        let view = if quick {
            self.view_for_quick_search(profile)?
        } else {
            self.view(profile)?
        };
        let deadline = Instant::now() + DETAILS_PATIENCE;
        let mut pending = false;

        // 1. Trigger TMDB /search/multi if not cached and fresh.
        let tmdb_search_key = search_name(query, &view.language);
        if !library.has_fresh_search(query, &view.language)? {
            let allowed = self
                .search_by_household
                .allows(view.household.clone(), Instant::now());
            if !allowed {
                if !quick {
                    return Err(PageError::TooManyRequests(Duration::from_secs(2)));
                }
                // On quick=1 typing fast, never refuse the user; answer from local memory + store.
            } else if !self.fetch_search_in_task(
                &view.household,
                &tmdb_search_key,
                query,
                &view.language,
                quick,
                deadline,
            ) {
                pending = true;
            }
        }

        // 2. Collect local index + household titles + cached TMDB /search/multi hits.
        let index = library.names.snapshot();
        let mut extras: Vec<ExtraTitle> = Vec::new();
        let tmdb_hits = library.search_hits_held(query, &view.language)?;
        if let Some(hits) = tmdb_hits {
            for (pos, hit) in hits.into_iter().enumerate() {
                let mut names = Vec::new();
                if !hit.name.is_empty() {
                    names.push(hit.name);
                }
                if let Some(orig) = hit.original_name {
                    names.push(orig);
                }
                extras.push(ExtraTitle {
                    id: hit.id,
                    year: hit.year,
                    votes: hit.votes,
                    names,
                    tmdb_order: Some(pos),
                });
            }
        }
        // Always include household-private (`aio-*`) titles. Until the names are in for the first
        // time every title this Couch knows counts, also beside an answer of TMDB: that one
        // does not forgive a spelling mistake.
        let local_store_titles = if index.titles.is_empty() {
            library
                .store
                .all_titles_for(&view.household, &view.language)?
        } else {
            library.store.household_only_titles(&view.household)?
        };
        for title in local_store_titles {
            let mut names = vec![title.name];
            if let Some(orig) = title.original_name {
                names.push(orig);
            }
            let year = title.year.as_deref().and_then(|val| val.parse().ok());
            extras.push(ExtraTitle {
                id: title.id,
                year,
                votes: title.vote_count,
                names,
                tmdb_order: None,
            });
        }

        // 3. Evaluate pure matching, words, sentence, and row plan.
        let evaluated = find::evaluate(query, &view.language, &index, &extras);
        let plan = evaluated.plan;

        // 4. Fetch word row list if planned.
        let word_ids_opt: Option<&Sentence> = plan
            .include_word_row
            .then_some(plan.primary_word.as_ref())
            .flatten();
        let word_candidates: Vec<TitleId> = if let Some(sent) = word_ids_opt {
            let word_key = word_cache_key(&sent.words);
            if !library.has_fresh_word_list(&sent.words)?
                && !self.fetch_word_in_task(
                    &view.household,
                    &word_key,
                    &sent.words,
                    quick,
                    deadline,
                )
            {
                pending = true;
            }
            library
                .word_list_held(&sent.words)?
                .map(|dated| order_word_hits(&dated.body, sent.kind, sent.order))
                .unwrap_or_default()
                .into_iter()
                .take(WORD_CANDIDATES_LOAD)
                .collect()
        } else {
            Vec::new()
        };

        let result_candidates: Vec<TitleId> = evaluated
            .titles
            .into_iter()
            .take(SEARCH_ROW_MAX)
            .map(|hit| hit.id)
            .collect();

        // 5. Ensure full details exist for visible candidates.
        let mut needed_ids = Vec::with_capacity(result_candidates.len() + word_candidates.len());
        needed_ids.extend(result_candidates.iter().cloned());
        needed_ids.extend(word_candidates.iter().cloned());
        if self.ensure_search_details(
            &view.household,
            &tmdb_search_key,
            &needed_ids,
            quick,
            deadline,
        )? {
            pending = true;
        }

        let today = day_of(now_ms());
        let fallback_months = self.home_fallback_months();
        let titles = self.titles(&view, &needed_ids)?;

        let word_ready: Vec<TitleId> = word_candidates
            .into_iter()
            .filter(|id| {
                titles
                    .get(id)
                    .is_some_and(|title| title.is_out_with_fallback(&today, fallback_months))
            })
            .collect();
        let results_ready: Vec<TitleId> = result_candidates
            .into_iter()
            .filter(|id| titles.contains_key(id))
            .collect();

        let question_key = format!("q:{}", query.to_lowercase());
        let prev = if quick {
            self.previous_search_order(&profile.id, &question_key)
        } else {
            HashMap::new()
        };

        let mut rows = Vec::new();
        let mut seen_across_rows: HashSet<TitleId> = HashSet::new();

        let push_word_row = |rows: &mut Vec<SearchRow>, seen: &mut HashSet<TitleId>| {
            if let Some(sent) = word_ids_opt {
                let row_id = sent.row_id();
                let available: Vec<TitleId> = word_ready
                    .iter()
                    .filter(|id| !seen.contains(*id))
                    .cloned()
                    .collect();
                let ordered = apply_previous_order(available, prev.get(&row_id), SEARCH_ROW_MAX);
                if !ordered.is_empty() {
                    seen.extend(ordered.iter().cloned());
                    rows.push(SearchRow {
                        id: row_id,
                        name: SearchRowName::SearchWord {
                            words: sent.chips.clone(),
                        },
                        titles: ordered,
                    });
                }
            }
        };

        let push_results_row = |rows: &mut Vec<SearchRow>, seen: &mut HashSet<TitleId>| {
            let row_id = "results".to_owned();
            let available: Vec<TitleId> = results_ready
                .iter()
                .filter(|id| !seen.contains(*id))
                .cloned()
                .collect();
            let ordered = apply_previous_order(available, prev.get(&row_id), SEARCH_ROW_MAX);
            if !ordered.is_empty() {
                seen.extend(ordered.iter().cloned());
                rows.push(SearchRow {
                    id: row_id,
                    name: SearchRowName::SearchResults,
                    titles: ordered,
                });
            }
        };

        if plan.word_first {
            push_word_row(&mut rows, &mut seen_across_rows);
            push_results_row(&mut rows, &mut seen_across_rows);
        } else {
            push_results_row(&mut rows, &mut seen_across_rows);
            push_word_row(&mut rows, &mut seen_across_rows);
        }

        if quick {
            self.remember_search_order(&profile.id, &question_key, &rows);
        }

        let started_places = library
            .rows(&profile.id)?
            .map(|dated| dated.body.started_places)
            .unwrap_or_default();
        let cards = self.cards(
            &view,
            &titles,
            rows.iter().flat_map(|row| &row.titles),
            &started_places,
            &today,
        )?;
        Ok(SearchPage {
            is_complete: !pending,
            words: plan.words,
            rows,
            genres: Vec::new(),
            titles: cards,
        })
    }

    /// Starts (or joins) TMDB `/search/multi` fetch. Returns true when complete (or suppressed after error).
    fn fetch_search_in_task(
        &self,
        household: &str,
        task_key: &str,
        query: &str,
        language: &str,
        quick: bool,
        deadline: Instant,
    ) -> bool {
        if self.refresher.library.tmdb.condition() == Condition::Paused
            || (quick && self.is_recently_failed(task_key))
        {
            return true;
        }
        let patience = if quick {
            Duration::ZERO
        } else {
            deadline.saturating_duration_since(Instant::now())
        };
        let library = Arc::clone(&self.refresher.library);
        let failed = Arc::clone(&self.search_failed);
        let (text, lang, key_owned) = (query.to_owned(), language.to_owned(), task_key.to_owned());
        self.refresher
            .tasks
            .run_for(Some(household), task_key, patience, move || {
                match library.load_search(&text, &lang) {
                    Ok(()) => {
                        locked(&failed).remove(&key_owned);
                    }
                    Err(error) => {
                        record_failed(&failed, &key_owned);
                        say("a search", Err::<(), _>(error));
                    }
                }
            })
    }

    /// Starts (or joins) a word-list fetch + details load. Returns true when complete (or suppressed).
    fn fetch_word_in_task(
        &self,
        household: &str,
        task_key: &str,
        words: &[WordId],
        quick: bool,
        deadline: Instant,
    ) -> bool {
        if self.refresher.library.tmdb.condition() == Condition::Paused
            || (quick && self.is_recently_failed(task_key))
        {
            return true;
        }
        let patience = if quick {
            Duration::ZERO
        } else {
            deadline.saturating_duration_since(Instant::now())
        };
        let library = Arc::clone(&self.refresher.library);
        let failed = Arc::clone(&self.search_failed);
        let (word_list, key_owned) = (words.to_vec(), task_key.to_owned());
        self.refresher
            .tasks
            .run_for(Some(household), task_key, patience, move || {
                match library.load_word_list(&word_list) {
                    Ok(cached) => {
                        locked(&failed).remove(&key_owned);
                        let ids: Vec<TitleId> = cached
                            .hits
                            .into_iter()
                            .take(WORD_CANDIDATES_LOAD)
                            .map(|hit| hit.id)
                            .collect();
                        say(
                            "search word details",
                            library.load_titles(&ids).map_err(LibraryError::from),
                        );
                    }
                    Err(error) => {
                        record_failed(&failed, &key_owned);
                        say("a search word", Err::<(), _>(error));
                    }
                }
            })
    }

    /// Ensures missing details for `candidates` are loaded (or started in background for `quick=1`).
    /// Returns true if details are still pending.
    fn ensure_search_details(
        &self,
        household: &str,
        scope_key: &str,
        candidates: &[TitleId],
        quick: bool,
        deadline: Instant,
    ) -> StoreResult<bool> {
        let library = &self.refresher.library;
        let mut missing = Vec::new();
        for id in library.store.missing_title_ids(candidates)? {
            if !library.is_gone(&id)? {
                missing.push(id);
            }
        }
        if missing.is_empty() {
            return Ok(false);
        }
        let task_key = format!("search-details:{scope_key}");
        if library.tmdb.condition() == Condition::Paused
            || (quick && self.is_recently_failed(&task_key))
        {
            return Ok(false);
        }
        let patience = if quick {
            Duration::ZERO
        } else {
            deadline.saturating_duration_since(Instant::now())
        };
        let lib = Arc::clone(library);
        let failed = Arc::clone(&self.search_failed);
        let key_owned = task_key.clone();
        let finished =
            self.refresher
                .tasks
                .run_for(Some(household), &task_key, patience, move || {
                    match lib.load_titles(&missing) {
                        Ok(0) => {
                            locked(&failed).remove(&key_owned);
                        }
                        Ok(_) | Err(_) => {
                            record_failed(&failed, &key_owned);
                        }
                    }
                });
        Ok(!finished)
    }

    fn of_genre(&self, household: &str, key: &'static str) -> PageResult<Vec<TitleId>> {
        let library = Arc::clone(&self.refresher.library);
        self.refresher.tasks.run_for(
            Some(household),
            &format!("genre:{key}"),
            MORE_PATIENCE,
            move || {
                let loaded = library
                    .of_genre(key)
                    .and_then(|ids| Ok(library.load_titles(&ids)?));
                say("a genre", loaded);
            },
        );
        Ok(self.refresher.library.of_genre_held(key)?)
    }

    /// Titles like this one, with their details. False when they take longer than that.
    fn load_similar(&self, profile: &Profile, id: &TitleId, patience: Duration) -> bool {
        let library = Arc::clone(&self.refresher.library);
        let household = profile.household.clone();
        let (profile, id) = (profile.clone(), id.clone());
        self.refresher.tasks.run_for(
            Some(&household),
            &format!("similar:{household}:{}", id.as_str()),
            patience,
            move || {
                let loaded = library.similar(&profile, &id).and_then(|ids| {
                    let shown: Vec<TitleId> = ids.into_iter().take(SIMILAR * 2).collect();
                    Ok(library.load_titles(&shown)?)
                });
                say("similar titles", loaded);
            },
        )
    }

    /// Waits for a title and its episodes when they are not in the cache.
    /// Returns false if no task slot was available or waiting timed out.
    fn load_details(&self, profile: &Profile, view: &View, id: &TitleId) -> bool {
        let library = Arc::clone(&self.refresher.library);
        if id.tmdb_ref().is_none()
            && library
                .store
                .title_for(&profile.household, id, ENGLISH)
                .ok()
                .flatten()
                .is_none()
        {
            return true;
        }
        if id.tmdb_ref().is_some() && library.is_gone(id).unwrap_or(false) {
            return true;
        }
        let household = profile.household.clone();
        let (profile, id, language) = (profile.clone(), id.clone(), view.language.clone());
        let task_key = if id.tmdb_ref().is_some() {
            format!("title:{language}:{}", id.as_str())
        } else {
            format!("title:{household}:{language}:{}", id.as_str())
        };
        self.refresher
            .tasks
            .run_for(Some(&household), &task_key, DETAILS_PATIENCE, move || {
                let is_series = !matches!(id.tmdb_ref(), Some((Kind::Movie, _)));
                let loaded = if id.tmdb_ref().is_some() {
                    library
                        .load_title_for_language(&id, &language)
                        .and_then(|()| {
                            if is_series {
                                library.load_show(&profile, &id, &language)
                            } else {
                                Ok(())
                            }
                        })
                } else {
                    library.load_show(&profile, &id, &language)
                };
                say("a title", loaded);
            })
    }

    pub fn title(
        &self,
        profile: &Profile,
        id: &TitleId,
        season: Option<u32>,
    ) -> PageResult<TitlePage> {
        let view = self.view(profile)?;
        let library = &self.refresher.library;
        let finished = self.load_details(profile, &view, id);
        let title = library
            .store
            .title_for(&profile.household, id, &view.language)?
            .ok_or(self.why_unknown(id, finished)?)?;
        let is_similar_ready = self.load_similar(profile, id, SIMILAR_PATIENCE);
        let show = library
            .show(&profile.household, id, &view.language)?
            .unwrap_or_default();

        let ep_done_frac = library.recommender.completion.episode_completed_fraction;
        let play = play_of(&title, &view.watch, &show);
        let season = season.or(play.season).unwrap_or(1);
        let watched = watched_episodes(&view.watch, id, ep_done_frac);
        let mut seasons = Vec::new();
        for held in &show.seasons {
            let count = held
                .episodes
                .iter()
                .filter(|episode| watched.contains(&(held.number, episode.number)))
                .count();
            seasons.push(SeasonCard {
                season: held.number,
                episodes: held.episodes.len(),
                watched: count,
            });
        }
        let episodes = show
            .season(season)
            .map(|held| held.episodes.as_slice())
            .unwrap_or_default();
        let episodes = episodes
            .iter()
            .map(|episode| episode_card(&view.watch, id, season, episode, ep_done_frac))
            .collect();

        // More like it, excluding titles they actually watched or really started (never a 2%
        // barely-started click, #86), only out at home, with collection variety.
        // Disliked titles are excluded unless nothing non-disliked is left.
        let today = day_of(now_ms());
        let fallback_months = self.home_fallback_months();
        let list = library.similar_held(&profile.household, id)?;
        let others = self.titles(&view, &list)?;
        let mut known = known_titles(&view.watch, &others, &library.recommender);
        for row in library.keep.seen_elsewhere(&profile.id)? {
            if let Some(seen_id) = TitleId::parse(&row.title_id) {
                known.insert(seen_id);
            }
        }
        let out_similar: Vec<TitleId> = list
            .into_iter()
            .filter(|other| {
                others
                    .get(other)
                    .is_some_and(|title| title.is_out_with_fallback(&today, fallback_months))
                    && !known.contains(other)
            })
            .collect();
        let liked_similar: Vec<TitleId> = out_similar
            .iter()
            .filter(|other| !view.disliked.contains_key(other.as_str()))
            .cloned()
            .collect();
        let pool_similar = if liked_similar.is_empty() {
            out_similar
        } else {
            liked_similar
        };
        let mut similar = diversify(pool_similar, &others);
        similar.truncate(SIMILAR);

        let started_places = library
            .rows(&profile.id)?
            .map(|dated| dated.body.started_places)
            .unwrap_or_default();
        // Title's own page still knows the place even when barely started.
        let mut card = self.card_with_place(&view, &title, &today, started_places.get(id), true)?;
        card.synopsis.clone_from(&title.synopsis);
        card.genres.clone_from(&title.genres);
        let regular_seasons: Vec<&SeasonCard> =
            seasons.iter().filter(|sec| sec.season > 0).collect();
        let all_seen = !regular_seasons.is_empty()
            && regular_seasons
                .iter()
                .all(|sec| sec.watched == sec.episodes);
        let is_elsewhere = library.keep.is_seen_elsewhere(&profile.id, id.as_str())?;
        let is_watched = is_elsewhere
            || match title.kind {
                Kind::Movie => {
                    is_movie_watched_in(&view.watch, id, title.minutes, &library.recommender)
                }
                Kind::Series => all_seen,
            };
        Ok(TitlePage {
            id: id.clone(),
            title: card,
            cast: title.cast,
            is_saved: view.watch.saved.contains(id),
            is_watched,
            is_disliked: view.disliked.contains_key(id.as_str()),
            play,
            seasons,
            episodes,
            is_similar_ready,
            titles: self.cards(&view, &others, &similar, &started_places, &today)?,
            similar,
        })
    }

    /// Only answers 404 `unknown_title` when this is an unknown non-TMDB id or TMDB itself
    /// confirmed 404 (`is_gone`); otherwise 503 `not_ready` with `Retry-After: 2`.
    fn why_unknown(&self, id: &TitleId, finished: bool) -> StoreResult<PageError> {
        if id.tmdb_ref().is_none() {
            return Ok(PageError::UnknownTitle);
        }
        if self.refresher.library.is_gone(id)? {
            return Ok(PageError::UnknownTitle);
        }
        let _ = finished;
        Ok(PageError::NotReadyAfter(NOT_READY_RETRY))
    }

    pub fn next(
        &self,
        profile: &Profile,
        id: &TitleId,
        season: u32,
        episode: u32,
    ) -> PageResult<NextPage> {
        let view = self.view(profile)?;
        let finished = self.load_details(profile, &view, id);
        let library = &self.refresher.library;
        library
            .store
            .title_for(&profile.household, id, ENGLISH)?
            .ok_or(self.why_unknown(id, finished)?)?;
        let show = library
            .show(&profile.household, id, &view.language)?
            .unwrap_or_default();
        let ep_done_frac = library.recommender.completion.episode_completed_fraction;
        let next = show
            .after(season, episode)
            .map(|(season, next)| episode_card(&view.watch, id, season, next, ep_done_frac));
        let settings = self.refresher.settings(&profile.id)?;
        Ok(NextPage {
            next,
            countdown_seconds: COUNTDOWN_SECONDS,
            ask_after: settings.ask_after,
        })
    }

    pub fn settings(&self, profile: &Profile) -> PageResult<Settings> {
        Ok(self.refresher.settings(&profile.id)?)
    }

    pub fn save_settings(&self, profile: &Profile, settings: &Settings) -> PageResult<()> {
        let library = &self.refresher.library;
        if !settings.is_valid(&library.languages()?) {
            return Err(PageError::BadRequest);
        }
        let had = self.refresher.settings(&profile.id)?;
        library.keep.save_settings(&profile.id, settings)?;
        if had.language != settings.language {
            self.refresher.speak(profile);
        }
        if had.audio != settings.audio {
            self.refresher.rebuild_rows_soon(profile);
        }
        Ok(())
    }

    pub fn title_choice(&self, profile: &Profile, id: &TitleId) -> PageResult<TitleChoice> {
        Ok(TitleChoice::of(
            &self.refresher.library.keep,
            &profile.id,
            id,
        )?)
    }

    pub fn save_title_choice(
        &self,
        profile: &Profile,
        id: &TitleId,
        choice: &TitleChoice,
    ) -> PageResult<()> {
        let library = &self.refresher.library;
        if !choice.is_valid(&library.languages()?) {
            return Err(PageError::BadRequest);
        }
        if choice.is_empty() {
            library.keep.forget_title_choice(&profile.id, id.as_str())?;
        } else {
            if library
                .store
                .title_for(&profile.household, id, ENGLISH)?
                .is_none()
            {
                return Err(PageError::UnknownTitle);
            }
            library
                .keep
                .save_title_choice(&profile.id, id.as_str(), choice)?;
        }
        Ok(())
    }

    pub fn languages(&self) -> PageResult<Vec<Language>> {
        Ok(self.refresher.library.languages()?)
    }

    /// Live TV channels and guide for this household, strictly from the in-memory index.
    pub fn live(&self, profile: &Profile, asked: &LiveQuery<'_>) -> PageResult<LiveAnswer> {
        let window_count = usize::from(asked.from.is_some())
            + usize::from(asked.at.is_some())
            + usize::from(asked.number.is_some());
        if window_count > 1 {
            return Err(PageError::BadRequest);
        }
        let count = match asked.count {
            Some(raw) => {
                let parsed: usize = raw.trim().parse().map_err(|_| PageError::BadRequest)?;
                if !(1..=LIVE_WINDOW_MAX).contains(&parsed) {
                    return Err(PageError::BadRequest);
                }
                parsed
            }
            None => LIVE_WINDOW_DEFAULT,
        };
        let window = if let Some(raw_from) = asked.from {
            let start: usize = raw_from.trim().parse().map_err(|_| PageError::BadRequest)?;
            LiveWindow::From(start)
        } else if let Some(raw_at) = asked.at {
            let trimmed = raw_at.trim();
            if !is_channel_id(trimmed) {
                return Err(PageError::BadRequest);
            }
            LiveWindow::Channel(trimmed.to_owned())
        } else if let Some(raw_num) = asked.number {
            let num: u32 = raw_num.trim().parse().map_err(|_| PageError::BadRequest)?;
            LiveWindow::Number(num)
        } else {
            LiveWindow::From(0)
        };

        let list = match asked.list {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed == "mine" || is_country_code(trimmed) {
                    Some(trimmed.to_owned())
                } else {
                    return Err(PageError::BadRequest);
                }
            }
            None => None,
        };
        let country = match asked.country.map(str::trim).filter(|text| !text.is_empty()) {
            Some(code) => {
                let upper = code.to_ascii_uppercase();
                if !is_country_code(&upper) {
                    return Err(PageError::BadRequest);
                }
                Some(upper)
            }
            None => None,
        };
        let search = match asked.q {
            Some(text) => {
                if text.chars().any(char::is_control) || text.len() > QUERY_MAX * 4 {
                    return Err(PageError::BadRequest);
                }
                let tidy = text.split_whitespace().collect::<Vec<_>>().join(" ");
                if tidy.chars().count() > QUERY_MAX {
                    return Err(PageError::BadRequest);
                }
                ChannelSearch::new(&tidy)
            }
            None => None,
        };

        let list_kind = if list.is_some() {
            match asked.kind.map(str::trim).filter(|text| !text.is_empty()) {
                Some(raw) => {
                    let lower = raw.to_ascii_lowercase();
                    parse_list_kind(&lower).ok_or(PageError::BadRequest)?
                }
                None => "all",
            }
        } else {
            "all"
        };
        let legacy_kind = if list.is_none() {
            match asked.kind.map(str::trim).filter(|text| !text.is_empty()) {
                Some(raw) => {
                    let lower = raw.to_ascii_lowercase();
                    let ok = if search.is_some() {
                        parse_list_kind(&lower).is_some_and(|kind| kind != "all")
                    } else {
                        is_kind(&lower)
                    };
                    if !ok {
                        return Err(PageError::BadRequest);
                    }
                    Some(lower)
                }
                None => None,
            }
        } else {
            None
        };

        let library = &self.refresher.library;
        let index = library
            .live_index(&profile.household)
            .filter(|_| !asked.is_off);
        let Some(index) = index else {
            if list.is_some() && search.is_none() {
                return Ok(LiveAnswer::List(LiveListPage {
                    clock: library.store.clock_ms(),
                    read_at: 0,
                    is_old: false,
                    list: library.country.clone(),
                    kind: "all",
                    lists: Vec::new(),
                    kinds: Vec::new(),
                    saved: Vec::new(),
                    total: 0,
                    from: 0,
                    found: None,
                    channels: Vec::new(),
                }));
            }
            return Ok(LiveAnswer::Legacy(LivePage {
                read_at: 0,
                is_old: false,
                countries: Vec::new(),
                kinds: Vec::new(),
                saved: Vec::new(),
                most_watched: Vec::new(),
                channels: Vec::new(),
            }));
        };

        let now = library.store.clock_ms();
        let saved_raw = library.keep.saved_channels(&profile.id)?;
        let most_watched_raw = library
            .keep
            .most_watched_channels(&profile.id, MOST_WATCHED_CHANNELS_MAX)?;
        let official_events = library.tv_guides.events_snapshot();
        let tv_guides = &library.tv_guides.config;

        if let Some(typed) = &search {
            let page = index.search(
                typed,
                country.as_deref(),
                legacy_kind.as_deref(),
                &saved_raw,
                &most_watched_raw,
                &official_events,
                tv_guides,
                now,
                LIVE_STALE_MS,
            );
            return Ok(LiveAnswer::Legacy(page));
        }

        if let Some(requested_list) = &list {
            let page = index.query_list(
                requested_list,
                list_kind,
                &window,
                count,
                &saved_raw,
                &most_watched_raw,
                &official_events,
                tv_guides,
                now,
                LIVE_STALE_MS,
            );
            return Ok(LiveAnswer::List(page));
        }

        let page = index.query_legacy(
            country.as_deref(),
            legacy_kind.as_deref(),
            &saved_raw,
            &most_watched_raw,
            &official_events,
            tv_guides,
            now,
            LIVE_STALE_MS,
        );
        Ok(LiveAnswer::Legacy(page))
    }

    /// Saves or unsaves a Live TV channel for this profile in `keep.db`.
    pub fn set_channel_saved(
        &self,
        profile: &Profile,
        channel_id: &str,
        saved: bool,
    ) -> PageResult<bool> {
        if !is_channel_id(channel_id) {
            return Err(PageError::UnknownChannel);
        }
        let library = &self.refresher.library;
        let has_channel = library
            .live_index(&profile.household)
            .is_some_and(|index| index.contains(channel_id));
        if !has_channel {
            return Err(PageError::UnknownChannel);
        }
        if saved {
            library.keep.save_channel(&profile.id, channel_id)?;
        } else {
            library.keep.unsave_channel(&profile.id, channel_id)?;
        }
        Ok(saved)
    }

    /// Names of the Live TV channels of a household, by id.
    pub fn channel_names(&self, household: &str) -> StoreResult<HashMap<String, String>> {
        self.refresher.library.channel_names(household)
    }

    /// Counts a Live TV channel toward `most_watched` once the app reports a minute of playback.
    pub fn record_channel_watched(&self, profile: &Profile, channel_id: &str) -> PageResult<()> {
        if !is_channel_id(channel_id) {
            return Err(PageError::UnknownChannel);
        }
        let library = &self.refresher.library;
        let has_channel = library
            .live_index(&profile.household)
            .is_some_and(|index| index.contains(channel_id));
        if !has_channel {
            return Err(PageError::UnknownChannel);
        }
        library.keep.record_channel_watch(&profile.id, channel_id)?;
        Ok(())
    }

    /// `household` is that of the device that asks: nobody sees how others are doing.
    pub fn health(&self, household: &str, diary_enabled: bool) -> PageResult<HealthPage> {
        let library = &self.refresher.library;
        let mut profiles = Vec::new();
        let mut is_old = false;
        for profile in library
            .profiles_of(household)?
            .into_iter()
            .filter(|profile| !profile.is_locked)
        {
            let read_ms_ago = library
                .watch(&profile.id)?
                .map(|held| now_ms() - held.at_ms);
            is_old |= read_ms_ago.is_none_or(|ago| ago > STALE_MS);
            profiles.push(ProfileHealth {
                has_all_rows: library
                    .rows(&profile.id)?
                    .is_some_and(|rows| rows.body.is_current()),
                read_minutes_ago: read_ms_ago.map(|ago| ago / 60_000),
                id: profile.id,
            });
        }
        let aiostreams = source_health(library.aio.condition(), library.aio.last_error());
        let mut tmdb = source_health(library.tmdb.condition(), library.tmdb.last_error());
        if let Some(trouble) = library.tmdb.key_trouble() {
            tmdb = SourceHealth {
                is_ok: false,
                condition: "failing",
                last_error: Some(trouble.advice().to_owned()),
            };
        }
        let mut can = vec![
            "watched",
            "history",
            "shown",
            "why",
            "dislike",
            "row",
            "fetching",
            "play_check",
            "reject_once",
            "chart",
            "elsewhere",
            "place",
            "find",
            "keep",
            "lists",
            "tracks",
        ];
        if diary_enabled {
            can.push("diary");
        }
        Ok(HealthPage {
            is_ok: aiostreams.is_ok && tmdb.is_ok && !is_old && !profiles.is_empty(),
            is_old,
            aiostreams,
            tmdb,
            ratings_hours_old: library.ratings.age_hours(),
            titles: library.store.title_count()?,
            profiles,
            can,
            trailers: (!library.has_trailers()).then_some(false),
        })
    }

    pub fn has_household(&self, label: &str) -> bool {
        self.refresher
            .library
            .households
            .iter()
            .any(|household: &Household| household.label == label)
    }

    /// Whether a device that calls itself `user_agent` may show the Live TV of this household.
    pub fn shows_live_on(&self, label: &str, user_agent: &str) -> bool {
        self.refresher.library.aio.shows_live_on(label, user_agent)
    }
}

fn source_health(condition: Condition, last_error: Option<SourceError>) -> SourceHealth {
    let condition_word = match condition {
        Condition::Fine => "fine",
        Condition::Failing => "failing",
        Condition::Paused => "paused",
    };
    SourceHealth {
        is_ok: condition == Condition::Fine,
        condition: condition_word,
        last_error: last_error.map(|error| error.to_string()),
    }
}

fn say<Done>(what: &str, outcome: Result<Done, LibraryError>) {
    match outcome {
        Ok(_)
        | Err(LibraryError::Source(
            SourceError::NotFound | SourceError::Paused | SourceError::NoKey,
        )) => {}
        Err(error) => note(&format!("{what}: {error}")),
    }
}

/// Puts the name of the title it speaks of in the name of the row.
fn speak(row: &mut RowPlan, titles: &HashMap<TitleId, Title>) {
    let name = row
        .name
        .about()
        .and_then(|id| titles.get(id))
        .map(|title| title.name.clone());
    if let Some(name) = name {
        row.name.say(&name);
    }
}

fn record_failed(failed: &Mutex<HashMap<String, Instant>>, key: &str) {
    let now = Instant::now();
    let mut map = locked(failed);
    if map.len() >= SEARCH_FAIL_MAX {
        map.retain(|_, at| now.saturating_duration_since(*at) < SEARCH_FAIL_TTL);
        if map.len() >= SEARCH_FAIL_MAX
            && let Some(oldest) = map
                .iter()
                .min_by_key(|(_, at)| *at)
                .map(|(entry, _)| entry.clone())
        {
            map.remove(&oldest);
        }
    }
    map.insert(key.to_owned(), now);
}

/// Keeps titles that appeared in an earlier `quick=1` answer in their original order and places
/// newly arrived titles behind them, capped at `limit`.
fn apply_previous_order(
    fresh: Vec<TitleId>,
    previous: Option<&Vec<TitleId>>,
    limit: usize,
) -> Vec<TitleId> {
    let Some(prev) = previous else {
        let mut out = fresh;
        out.truncate(limit);
        return out;
    };
    let available: HashSet<&TitleId> = fresh.iter().collect();
    let mut ordered = Vec::with_capacity(fresh.len().min(limit));
    let mut placed: HashSet<TitleId> = HashSet::new();
    for id in prev {
        if ordered.len() >= limit {
            break;
        }
        if available.contains(id) && placed.insert(id.clone()) {
            ordered.push(id.clone());
        }
    }
    for id in fresh {
        if ordered.len() >= limit {
            break;
        }
        if placed.insert(id.clone()) {
            ordered.push(id);
        }
    }
    ordered
}

fn place_of(started: &Started, show: Option<&Show>) -> Place {
    let episode = show.and_then(|show| show.episode(started.season, started.episode));
    Place {
        season: started.season,
        episode: started.episode,
        at: started.at,
        minutes: started
            .minutes
            .or_else(|| episode.and_then(|episode| episode.minutes)),
    }
}

fn is_visit_id(text: &str) -> bool {
    (16..=32).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn is_row_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn is_valid_row_key(key: &str) -> bool {
    if matches!(
        key,
        "continue"
            | "for_you"
            | "film_tonight"
            | "series_to_start"
            | "popular"
            | "new"
            | "from_country"
            | "short_films"
            | "short_series"
            | "true_story"
            | "classics"
            | "which_liked"
            | "top10"
            | "list_started"
            | "list_movies"
            | "list_series"
            | "list_soon"
            | "movies"
            | "series"
            | "greats"
            | "like"
            | "streaming"
            | "tonight"
            | "best"
    ) {
        return true;
    }
    if let Some(rest) = key.strip_prefix("because-") {
        return TitleId::parse(rest).is_some();
    }
    if let Some(rest) = key.strip_prefix("genre-") {
        return genre::known(rest).is_some();
    }
    false
}

fn prefix_contains_seen(eligible: &[TitleId], after: usize, seen: &[TitleId]) -> bool {
    let prefix_len = after.max(seen.len());
    if prefix_len > eligible.len() {
        return false;
    }
    let prefix = eligible.get(..prefix_len).unwrap_or(eligible);
    seen.iter().all(|id| prefix.contains(id))
}

fn select_row_page(
    eligible: &[TitleId],
    from_matching_build: bool,
    after: usize,
    seen_set: &HashSet<&TitleId>,
) -> (Vec<TitleId>, bool) {
    let capped_len = eligible.len().min(ROW_MAX_ITEMS);
    let capped = eligible.get(..capped_len).unwrap_or(eligible);
    let budget = ROW_PAGE_SIZE.min(ROW_MAX_ITEMS.saturating_sub(after));
    if budget == 0 {
        return (Vec::new(), true);
    }
    let remaining: Vec<TitleId> = if from_matching_build || seen_set.is_empty() {
        capped
            .iter()
            .skip(after)
            .filter(|id| !seen_set.contains(id))
            .cloned()
            .collect()
    } else {
        capped
            .iter()
            .filter(|id| !seen_set.contains(id))
            .cloned()
            .collect()
    };
    let has_more = remaining.len() > budget;
    let page_ids: Vec<TitleId> = remaining.into_iter().take(budget).collect();
    let reached_max = after.saturating_add(page_ids.len()) >= ROW_MAX_ITEMS;
    let is_end = reached_max || !has_more;
    (page_ids, is_end)
}

fn parse_history_cursor(raw: &str) -> Option<(i64, TitleId)> {
    let (ms_str, id_str) = raw.split_once(',')?;
    let ms: i64 = ms_str.parse().ok()?;
    let id = TitleId::parse(id_str)?;
    Some((ms, id))
}

fn is_movie_watched_in(
    watch: &Watch,
    id: &TitleId,
    minutes: Option<u32>,
    cfg: &recommender::RecommenderConfig,
) -> bool {
    let from_seen = watch.seen.iter().any(|seen| {
        seen.title == *id
            && seen.season.is_none()
            && recommender::is_movie_finished(
                &recommender::WatchMovie {
                    title: rec_id(id),
                    is_finished: seen.is_finished,
                    play_count: seen.play_count,
                    position_ms: seen.position_ms,
                    duration_ms: seen.duration_ms,
                    at: seen.at,
                    last_ms: seen.last_ms,
                },
                minutes,
                cfg,
            )
    });
    let from_started = watch.started.iter().any(|started| {
        started.title == *id
            && started.episode == 0
            && recommender::is_movie_finished(
                &recommender::WatchMovie {
                    title: rec_id(id),
                    is_finished: started.is_played,
                    play_count: started.play_count,
                    position_ms: started.position_ms,
                    duration_ms: started.duration_ms,
                    at: started.at,
                    last_ms: started.last_ms,
                },
                minutes,
                cfg,
            )
    });
    from_seen || from_started
}

/// Titles the person has actually finished or really started (>= min(10 min, 40%)).
/// Barely-started accidental clicks (e.g. 2%) are omitted so they never perturb `similar`.
fn known_titles(
    watch: &Watch,
    titles: &HashMap<TitleId, Title>,
    cfg: &recommender::RecommenderConfig,
) -> HashSet<TitleId> {
    let mut known = HashSet::new();
    for seen in &watch.seen {
        if seen.season == Some(0) || seen.episode == Some(0) {
            continue;
        }
        let minutes = titles.get(&seen.title).and_then(|title| title.minutes);
        if recommender::is_real_start(
            seen.position_ms,
            seen.duration_ms,
            seen.at,
            minutes,
            seen.is_finished,
            cfg,
        ) {
            known.insert(seen.title.clone());
        }
    }
    for started in &watch.started {
        if started.position_ms == 0 && started.at <= 0.0 && !started.is_played {
            continue;
        }
        if (started.season == 0) != (started.episode == 0) {
            continue;
        }
        let minutes = titles
            .get(&started.title)
            .and_then(|title| title.minutes)
            .or(started.minutes);
        if recommender::is_real_start(
            started.position_ms,
            started.duration_ms,
            started.at,
            minutes,
            started.is_played,
            cfg,
        ) {
            known.insert(started.title.clone());
        }
    }
    known
}

fn card_place_from_continue(
    item: &recommender::ContinueItem,
    place: &Place,
    show: Option<&Show>,
) -> CardPlace {
    let is_episode = item.episode > 0;
    let episode = is_episode
        .then(|| show.and_then(|show| show.episode(item.season, item.episode)))
        .flatten();
    let name = episode.map(|entry| entry.name.clone()).unwrap_or_default();
    CardPlace {
        season: is_episode.then_some(item.season),
        episode: is_episode.then_some(item.episode),
        episode_name: (is_episode && !name.is_empty()).then_some(name),
        still: episode.and_then(|entry| entry.still.clone()),
        at: (place.at.clamp(0.0, 1.0) * 1000.0).round() / 1000.0,
        minutes_left: time_left(place),
        is_new: item.is_new,
    }
}

fn card_place(started: &Started, place: &Place, show: Option<&Show>) -> CardPlace {
    let is_episode = started.episode > 0;
    let episode = is_episode
        .then(|| show.and_then(|show| show.episode(started.season, started.episode)))
        .flatten();
    let name = episode
        .map(|episode| episode.name.clone())
        .unwrap_or_else(|| started.episode_name.clone());
    CardPlace {
        season: is_episode.then_some(started.season),
        episode: is_episode.then_some(started.episode),
        episode_name: (is_episode && !name.is_empty()).then_some(name),
        still: episode.and_then(|episode| episode.still.clone()),
        at: started.at,
        minutes_left: time_left(place),
        is_new: started.is_new,
    }
}

/// Each genre lends its picture from another title.
fn genre_tiles(titles: &HashMap<TitleId, Title>, order: &[TitleId]) -> Vec<GenreTile> {
    let mut used = HashSet::new();
    let mut tiles = Vec::new();
    for genre in genre::TILES {
        let fits = |id: &&TitleId| {
            let title = titles.get(id);
            title.is_some_and(|title| {
                title.art.clean.is_some() && title.genres.iter().any(|held| held == genre)
            })
        };
        if let Some(face) = order.iter().filter(|id| !used.contains(*id)).find(fits) {
            used.insert(face.clone());
            tiles.push(GenreTile {
                genre,
                face: face.clone(),
            });
        }
    }
    tiles
}

fn watched_episodes(watch: &Watch, id: &TitleId, done_frac: f64) -> HashSet<(u32, u32)> {
    let seen = watch
        .seen
        .iter()
        .filter(|seen| seen.title == *id && (seen.is_finished || seen.at + 1e-9 >= done_frac));
    seen.filter_map(|seen| seen.season.zip(seen.episode))
        .collect()
}

fn episode_card(
    watch: &Watch,
    id: &TitleId,
    season: u32,
    episode: &Episode,
    done_frac: f64,
) -> EpisodeCard {
    let is_this = |held: Option<u32>, other: Option<u32>| {
        held == Some(season) && other == Some(episode.number)
    };
    let seen: Vec<_> = watch
        .seen
        .iter()
        .filter(|seen| seen.title == *id && is_this(seen.season, seen.episode))
        .collect();
    let is_watched = seen
        .iter()
        .any(|seen| seen.is_finished || seen.at + 1e-9 >= done_frac);
    let at = watch
        .left_at(id, Some(season), Some(episode.number), done_frac)
        .map_or(0.0, |at| (at * 1000.0).round() / 1000.0);
    EpisodeCard {
        season,
        episode: episode.number,
        name: episode.name.clone(),
        synopsis: episode.synopsis.clone(),
        minutes: episode.minutes,
        still: episode.still.clone(),
        is_watched,
        at: if is_watched && at == 0.0 { 1.0 } else { at },
    }
}

/// Where they were, or else the first episode there is.
fn play_of(title: &Title, watch: &Watch, show: &Show) -> Play {
    let started = watch.place_in(&title.id);
    if title.kind == Kind::Movie {
        return Play {
            season: None,
            episode: None,
            at: started.map_or(0.0, |started| started.at),
        };
    }
    if let Some(started) = started.filter(|started| started.episode > 0) {
        return Play {
            season: Some(started.season),
            episode: Some(started.episode),
            at: started.at,
        };
    }
    let first = show
        .seasons
        .iter()
        .find_map(|season| Some((season.number, season.episodes.first()?.number)));
    let (season, episode) = first.unwrap_or((1, 1));
    Play {
        season: Some(season),
        episode: Some(episode),
        at: 0.0,
    }
}

fn finished_movies_of(watch: &Watch) -> HashSet<&TitleId> {
    watch
        .seen
        .iter()
        .filter(|seen| seen.season.is_none() && seen.episode.is_none() && seen.is_finished)
        .map(|seen| &seen.title)
        .collect()
}

fn nothing_hidden(store: &Store, household: &str) -> StoreResult<HashSet<TitleId>> {
    store.nothing_titles(household, store.clock_ms() - NOTHING_HIDE_MS)
}

/// What a home row leaves out. Continue watching holds all that somebody started. The chart and the row that asks what
/// somebody liked also hold films they saw, and asking about a film needs no version of it.
struct LeavesOut<'a> {
    disliked: &'a HashMap<String, i64>,
    finished_movies: &'a HashSet<&'a TitleId>,
    nothing: &'a HashSet<TitleId>,
}

impl LeavesOut<'_> {
    fn allows(&self, row: &str, id: &TitleId) -> bool {
        let is_asking = row == "which_liked";
        row == "continue"
            || (!self.disliked.contains_key(id.as_str())
                && (is_asking || row == "top10" || !self.finished_movies.contains(id))
                && (is_asking || !self.nothing.contains(id)))
    }
}

fn matching_row_build(
    library: &Library,
    profile_id: &str,
    build_id: i64,
) -> StoreResult<Option<RowBuild>> {
    Ok(library.row_builds(profile_id)?.and_then(|held| {
        held.builds
            .iter()
            .find(|build| build.id == build_id)
            .or_else(|| held.builds.last())
            .cloned()
    }))
}

struct HomeFilter<'a> {
    library: &'a Library,
    household: &'a str,
    language: &'a str,
    extended: Option<&'a RowBuild>,
    leaves_out: LeavesOut<'a>,
}

type FilteredHome = (Vec<RowPlan>, Option<recommender::Hero>);
pub(crate) type EpisodeTarget = (Option<u32>, Option<u32>);

impl HomeFilter<'_> {
    /// Filters stored home rows and hero for disliked, finished, and `nothing` titles, refilling
    /// shortened non-continue rows from `extended` (`extended_rows`) so rows do not get shorter.
    fn apply(
        &self,
        mut rows: Vec<RowPlan>,
        hero: Option<recommender::Hero>,
        titles: &mut HashMap<TitleId, Title>,
    ) -> StoreResult<FilteredHome> {
        rows.retain(|row| {
            row.name
                .about()
                .is_none_or(|seed| !self.leaves_out.disliked.contains_key(seed.as_str()))
        });
        let mut target_lens = Vec::with_capacity(rows.len());
        let mut refill_ids: Vec<TitleId> = Vec::new();
        for row in &mut rows {
            let is_continue = row.name == RowName::ContinueWatching;
            let wanted = row.titles.len();
            row.titles
                .retain(|id| titles.contains_key(id) && self.leaves_out.allows(&row.id, id));
            if !is_continue
                && row.titles.len() < wanted
                && let Some(pool) = self.extended.and_then(|build| build.rows.get(&row.id))
            {
                for id in pool {
                    if !titles.contains_key(id) && self.leaves_out.allows(&row.id, id) {
                        refill_ids.push(id.clone());
                    }
                }
            }
            target_lens.push(wanted);
        }
        if !refill_ids.is_empty() {
            let loaded =
                self.library
                    .store
                    .titles_for(self.household, &refill_ids, self.language)?;
            titles.extend(loaded);
        }
        for (row, wanted) in rows.iter_mut().zip(target_lens) {
            if row.name == RowName::ContinueWatching || row.titles.len() >= wanted {
                continue;
            }
            if let Some(pool) = self.extended.and_then(|build| build.rows.get(&row.id)) {
                for id in pool {
                    if row.titles.len() >= wanted {
                        break;
                    }
                    if !row.titles.contains(id)
                        && titles.contains_key(id)
                        && self.leaves_out.allows(&row.id, id)
                    {
                        row.titles.push(id.clone());
                    }
                }
            }
        }
        rows.retain(|row| !row.titles.is_empty());
        let hero = hero.filter(|hero| {
            (hero.from == recommender::HeroFrom::Continue
                || !self.leaves_out.disliked.contains_key(hero.id.as_str()))
                && couch_id(&hero.id).is_some_and(|id| {
                    titles.contains_key(&id)
                        && !self.leaves_out.nothing.contains(&id)
                        && (hero.from == recommender::HeroFrom::Continue
                            || !self.leaves_out.finished_movies.contains(&id))
                })
        });
        Ok((rows, hero))
    }
}

/// Stored home snapshot for background look-ahead; strictly local reads, no network calls.
pub(crate) struct AheadHome {
    pub hero: Option<TitleId>,
    pub rows: Vec<RowPlan>,
    pub saved: Vec<TitleId>,
    pub watch: Watch,
    pub started_places: BTreeMap<TitleId, recommender::ContinueItem>,
}

pub(crate) fn ahead_home(
    library: &Library,
    profile: &Profile,
    language: &str,
) -> StoreResult<Option<AheadHome>> {
    let Some(watch) = library.watch(&profile.id)?.map(|held| held.body) else {
        return Ok(None);
    };
    let Some(stored) = library.rows(&profile.id)?.map(|held| held.body) else {
        return Ok(Some(AheadHome {
            hero: None,
            rows: Vec::new(),
            saved: watch.saved.clone(),
            watch,
            started_places: BTreeMap::new(),
        }));
    };
    let disliked = library.keep.disliked(&profile.id)?;
    let finished_movies = finished_movies_of(&watch);
    let nothing = nothing_hidden(&library.store, &profile.household)?;
    let extended = matching_row_build(library, &profile.id, stored.build_id)?;

    let hero_id = stored.hero.as_ref().and_then(|hero| couch_id(&hero.id));
    let mut titles = library.store.titles_for(
        &profile.household,
        stored
            .rows
            .iter()
            .flat_map(|row| &row.titles)
            .chain(hero_id.iter()),
        language,
    )?;
    let filter = HomeFilter {
        library,
        household: &profile.household,
        language,
        extended: extended.as_ref(),
        leaves_out: LeavesOut {
            disliked: &disliked,
            finished_movies: &finished_movies,
            nothing: &nothing,
        },
    };
    let (rows, hero) = filter.apply(stored.rows, stored.hero, &mut titles)?;
    let saved: Vec<TitleId> = if stored.saved_sections.is_empty() {
        watch.saved.clone()
    } else {
        stored
            .saved_sections
            .iter()
            .filter(|section| section.id != "list_soon")
            .flat_map(|section| section.titles.iter().cloned())
            .collect()
    };
    Ok(Some(AheadHome {
        hero: hero.and_then(|chosen| couch_id(&chosen.id)),
        rows,
        saved,
        watch,
        started_places: stored.started_places,
    }))
}

/// Resolves the `(season, episode)` that Play starts for `id`, strictly from stored data.
/// Returns `None` when the title is not yet in the local cache.
pub(crate) fn play_target_for(
    library: &Library,
    household: &str,
    language: &str,
    id: &TitleId,
    watch: &Watch,
    started_places: &BTreeMap<TitleId, recommender::ContinueItem>,
) -> StoreResult<Option<EpisodeTarget>> {
    let Some(title) = library.store.title_for(household, id, language)? else {
        return Ok(None);
    };
    if title.kind == Kind::Movie {
        return Ok(Some((None, None)));
    }
    if let Some(item) = started_places.get(id).filter(|item| item.episode > 0) {
        return Ok(Some((Some(item.season), Some(item.episode))));
    }
    let show = library.show(household, id, language)?.unwrap_or_default();
    let play = play_of(&title, watch, &show);
    Ok(Some((play.season, play.episode)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        taste::tests::{movie, seen, series},
        title::{Art, Season},
    };

    fn episodes(count: u32) -> Show {
        let episode = |number| Episode {
            number,
            name: format!("E{number}"),
            minutes: Some(50),
            synopsis: String::new(),
            still: Some(format!("still0001{number:02}.jpg")),
            air_date: None,
        };
        Show {
            seasons: vec![Season {
                number: 1,
                episodes: (1..=count).map(episode).collect(),
            }],
        }
    }

    fn started(title: &Title, episode: u32, at: f64) -> Started {
        Started {
            title: title.id.clone(),
            season: u32::from(episode > 0),
            episode,
            episode_name: "As AIOStreams says".into(),
            at,
            minutes: None,
            last_ms: 1,
            position_ms: 0,
            duration_ms: 0,
            is_played: false,
            play_count: 0,
            is_new: false,
        }
    }

    #[test]
    fn play_goes_on_where_they_were() {
        let show = series(1, &[], 5);
        let mut watch = Watch::default();
        assert_eq!(
            play_of(&show, &watch, &episodes(5)),
            Play {
                season: Some(1),
                episode: Some(1),
                at: 0.0
            }
        );
        watch.started.push(started(&show, 3, 0.4));
        assert_eq!(
            play_of(&show, &watch, &episodes(5)),
            Play {
                season: Some(1),
                episode: Some(3),
                at: 0.4
            }
        );
        let film = movie(2, &[], &[]);
        assert_eq!(
            play_of(&film, &watch, &Show::default()),
            Play {
                season: None,
                episode: None,
                at: 0.0
            }
        );
    }

    #[test]
    fn an_episode_knows_whether_it_was_watched() {
        let show = series(1, &[], 5);
        let watch = Watch {
            seen: vec![seen(&show, Some(1), 0.9, 1)],
            started: vec![started(&show, 2, 0.4)],
            saved: Vec::new(),
        };
        let all = episodes(5);
        let cards: Vec<_> = all.seasons[0]
            .episodes
            .iter()
            .map(|episode| episode_card(&watch, &show.id, 1, episode, 0.85))
            .collect();
        assert_eq!(
            cards
                .iter()
                .map(|card| (card.is_watched, card.at))
                .take(3)
                .collect::<Vec<_>>(),
            [(true, 1.0), (false, 0.4), (false, 0.0)]
        );
        let place = card_place(
            &watch.started[0],
            &place_of(&watch.started[0], Some(&all)),
            Some(&all),
        );
        assert_eq!(
            (place.episode_name.as_deref(), place.still.as_deref()),
            (Some("E2"), Some("still000102.jpg"))
        );
    }

    #[test]
    fn tiles_borrow_different_pictures() {
        let mut titles = HashMap::new();
        let mut order = Vec::new();
        for number in 1..=2 {
            let mut title = movie(number, &["crime", "drama"], &[]);
            title.art = Art {
                clean: Some("picture1.jpg".into()),
                ..Art::default()
            };
            order.push(title.id.clone());
            titles.insert(title.id.clone(), title);
        }
        let tiles = genre_tiles(&titles, &order);
        assert_eq!(
            tiles
                .iter()
                .map(|tile| (tile.genre, &tile.face))
                .collect::<Vec<_>>(),
            [("crime", &order[0]), ("drama", &order[1])]
        );
    }
}
