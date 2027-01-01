//! TMDB: facts and artwork about titles. Its terms ask for attribution, no use longer than six months
//! (we keep 90 days) and no use for machine learning.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::{BufRead, BufReader, Read},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{
    config::{Config, Secret},
    diary::{Diary, OutwardKind},
    error::{SourceError, SourceResult},
    fetch::{Condition, Fetcher, Limits, Request, encoded, locked},
    find::clean_collection_name,
    genre,
    log::note,
    title::{
        Art, Episode, Kind, Logo, Season, SeasonSize, Show, Title, TitleId, TitleText, is_language,
        shorten,
    },
};

const JSON_BYTES_MAX: u64 = 8 * 1024 * 1024;
const IMAGE_BYTES_MAX: u64 = 8 * 1024 * 1024;
/// Maximum compressed and unpacked size of TMDB's daily collection export.
pub const COLLECTION_EXPORT_BYTES_MAX: u64 = 20 * 1024 * 1024;
pub const ENGLISH: &str = "en";
const CAST_MAX: usize = 10;
const SYNOPSIS_CHARS_MAX: usize = 1200;
pub const EPISODE_CHARS_MAX: usize = 400;
const KEY_CHARS_MAX: usize = 2048;
/// TMDB takes at most 20 extra parts in one request.
const SEASONS_PER_REQUEST: usize = 20;

pub struct Tmdb {
    api: Fetcher,
    images: Fetcher,
    exports: Fetcher,
    api_url: String,
    image_url: String,
    exports_url: String,
    /// Set for Couch itself. Then no household is ever asked for a key.
    has_own_key: bool,
    key: Mutex<HeldKey>,
    waiting_users: AtomicUsize,
}

/// What Couch signs in with at TMDB. It is only ever in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TmdbKey {
    /// An API Read Access Token, which goes in a header.
    Token(Secret),
    /// A short (v3) API key. TMDB only takes that in the address, so `read_background` adds it there at the very
    /// last, and no other code ever sees an address that has it.
    Short(Secret),
}

impl TmdbKey {
    /// From an API Read Access Token. `None` when it cannot be one.
    pub fn token(text: &str) -> Option<Self> {
        let text = text.trim();
        let is_usable = (1..=KEY_CHARS_MAX).contains(&text.len())
            && text.bytes().all(|byte| byte.is_ascii_graphic());
        is_usable.then(|| Self::Token(Secret::new(text)))
    }

    /// From what stands in the box for the short key. Some put the long token there.
    pub fn short(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.starts_with("eyJ") {
            return Self::token(text);
        }
        let is_usable = (1..=KEY_CHARS_MAX).contains(&text.len())
            && text.bytes().all(|byte| byte.is_ascii_alphanumeric());
        is_usable.then(|| Self::Short(Secret::new(text)))
    }

    pub fn expose(&self) -> &str {
        match self {
            Self::Token(secret) | Self::Short(secret) => secret.expose(),
        }
    }
}

/// Why Couch cannot ask TMDB anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyTrouble {
    Missing,
    /// Not every household's settings in AIOStreams could be read since Couch started.
    Unread,
    /// Several households, and not one key they all have.
    Differs,
    Refused,
}

impl KeyTrouble {
    /// For the log and `/api/health`: what somebody can do about it.
    pub const fn advice(self) -> &'static str {
        match self {
            Self::Missing => {
                "TMDB: there is no key. Add one to your AIOStreams configuration, or set TMDB_READ_TOKEN for Couch"
            }
            Self::Unread => {
                "TMDB: AIOStreams has not shown the settings of every household yet, so there is no key. Couch keeps asking; TMDB_READ_TOKEN does without"
            }
            Self::Differs => {
                "TMDB: the households do not all have the same key in AIOStreams, and Couch never uses the key of one for another. Set TMDB_READ_TOKEN for Couch"
            }
            Self::Refused => {
                "TMDB refuses the key. Put a working one in your AIOStreams configuration, or in TMDB_READ_TOKEN when Couch has its own"
            }
        }
    }
}

struct HeldKey {
    key: Option<TmdbKey>,
    trouble: Option<KeyTrouble>,
}

/// Keeps `waiting_users` raised while an interactive request waits on TMDB.
pub struct UserWaitGuard<'tmdb> {
    tmdb: &'tmdb Tmdb,
}

impl Drop for UserWaitGuard<'_> {
    fn drop(&mut self) {
        self.tmdb.waiting_users.fetch_sub(1, Ordering::Relaxed);
    }
}

/// One title hit returned by TMDB `/search/multi` (with its names and vote count for ranking).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchMultiTitle {
    pub id: TitleId,
    pub kind: Kind,
    pub name: String,
    pub original_name: Option<String>,
    pub year: Option<u16>,
    pub votes: u32,
    pub popularity: f64,
    pub genre_ids: Vec<u16>,
    pub original_language: Option<String>,
}

/// One `(collection_id, clean_name)` entry from TMDB's daily collection export.
pub type ExportCollectionEntry = (u64, String);

/// Collection display name (without trailing `"Collection"`) and its chronological parts.
pub type NamedCollection = (String, Vec<WordDiscoverHit>);

/// One discover item collected for the local `names` index.
#[derive(Debug, Clone, PartialEq)]
pub struct DiscoverNameItem {
    pub id: TitleId,
    pub kind: Kind,
    pub name: String,
    pub original_name: Option<String>,
    pub year: Option<u16>,
    pub votes: u32,
    pub popularity: f64,
    pub genre_ids: Vec<u16>,
    pub original_language: Option<String>,
}

/// One page of discover results for the `names` index.
#[derive(Debug, Clone)]
pub struct DiscoverPage {
    pub items: Vec<DiscoverNameItem>,
    pub total_pages: Option<u32>,
    pub raw_count: usize,
}

/// One popular person from `/person/popular`.
#[derive(Debug, Clone, PartialEq)]
pub struct PopularPerson {
    pub id: u64,
    pub name: String,
    pub popularity: f64,
    pub known_for_votes: u32,
}

/// One page of `/person/popular`.
#[derive(Debug, Clone)]
pub struct PeoplePage {
    pub people: Vec<PopularPerson>,
    pub total_pages: Option<u32>,
    pub raw_count: usize,
}

/// One title hit used for word rows (discover, collection, or person credits).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WordDiscoverHit {
    pub id: TitleId,
    pub kind: Kind,
    pub released: Option<String>,
    pub genre_ids: Vec<u16>,
    pub original_language: Option<String>,
    pub origin_country: Vec<String>,
    pub vote_average: f64,
    pub vote_count: u32,
    pub popularity: f64,
}

/// Cast and crew credits from `/person/{id}/combined_credits`.
#[derive(Debug, Clone, Default)]
pub struct PersonCredits {
    pub cast: Vec<PersonCastCredit>,
    pub crew: Vec<PersonCrewCredit>,
}

#[derive(Debug, Clone)]
pub struct PersonCastCredit {
    pub hit: WordDiscoverHit,
    pub character: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PersonCrewCredit {
    pub hit: WordDiscoverHit,
    pub job: Option<String>,
    pub department: Option<String>,
}

/// Everything about one title from a single answer: all languages come along, so none is fetched later.
pub struct Fetched {
    pub title: Title,
    /// By language, only what differs in it.
    pub texts: BTreeMap<String, TitleText>,
}

/// What an id from another site stands for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Found {
    pub id: TitleId,
    pub genres: Vec<String>,
}

/// Summary facts carried on every TMDB list item (recommendations, similar, discover, trending,
/// collections), so first-pass candidate scoring works without detail calls.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TmdbHit {
    pub id: TitleId,
    pub kind: Kind,
    pub name: String,
    pub released: Option<String>,
    pub genres: Vec<String>,
    pub vote_average: f64,
    pub vote_count: u32,
    pub popularity: f64,
    pub adult: bool,
    pub has_poster: bool,
    pub has_backdrop: bool,
}

/// One TMDB `/search/movie` or `/search/tv` hit for exact-name chart matching.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub id: TitleId,
    pub kind: Kind,
    pub name: String,
    pub original_name: Option<String>,
    pub released: Option<String>,
    pub popularity: f64,
}

/// Full details together with optional page-1 recommendations fetched in a single TMDB call.
pub struct FetchedWithRecommendations {
    pub title: Fetched,
    pub recommendations: Option<Vec<TmdbHit>>,
}

/// Which list to ask for.
#[derive(Debug, Clone, Copy)]
pub enum Discover<'ask> {
    /// Popular now, among what streaming services in this country have, out since the given day.
    Streaming {
        country: &'ask str,
        since: &'ask str,
    },
    /// Well rated by many, of one genre.
    Genre { key: &'ask str },
}

impl Tmdb {
    pub fn new(config: &Config) -> Self {
        let max_rps = u64::from(
            config
                .recommender
                .candidates
                .tmdb_max_requests_per_second
                .max(1),
        );
        let spacing_ms = 1000_u64.div_ceil(max_rps);
        let limits = Limits {
            at_once: 8,
            spacing: Duration::from_millis(spacing_ms),
            timeout: Duration::from_secs(12),
            tries: 3,
            retry_wait: Duration::from_millis(500),
        };
        let own_key = Some(&config.tmdb_token)
            .filter(|token| !token.expose().is_empty())
            .map(|token| TmdbKey::Token(token.clone()));
        Self {
            api: Fetcher::for_url(&config.tmdb_url, limits),
            images: Fetcher::for_url(
                &config.tmdb_image_url,
                Limits {
                    spacing: Duration::from_millis(5),
                    timeout: Duration::from_secs(20),
                    ..limits
                },
            ),
            exports: Fetcher::for_url(
                &config.tmdb_exports_url,
                Limits {
                    at_once: 1,
                    spacing: Duration::ZERO,
                    timeout: Duration::from_secs(60),
                    tries: 1,
                    retry_wait: Duration::from_secs(2),
                },
            ),
            api_url: config.tmdb_url.clone(),
            image_url: config.tmdb_image_url.clone(),
            exports_url: config.tmdb_exports_url.clone(),
            has_own_key: own_key.is_some(),
            key: Mutex::new(HeldKey {
                trouble: own_key.is_none().then_some(KeyTrouble::Unread),
                key: own_key,
            }),
            waiting_users: AtomicUsize::new(0),
        }
    }

    pub const fn has_own_key(&self) -> bool {
        self.has_own_key
    }

    pub fn key_trouble(&self) -> Option<KeyTrouble> {
        locked(&self.key).trouble
    }

    /// Takes over the key from AIOStreams, or why there is none. True when it is another usable key than before.
    /// Does nothing when Couch has a key of its own.
    pub fn set_key(&self, found: Result<TmdbKey, KeyTrouble>) -> bool {
        if self.has_own_key {
            return false;
        }
        let mut held = locked(&self.key);
        match found {
            // The same one again. TMDB may have refused it, and that still holds.
            Ok(key) if held.key.as_ref() == Some(&key) => false,
            Ok(key) => {
                *held = HeldKey {
                    key: Some(key),
                    trouble: None,
                };
                true
            }
            Err(trouble) => {
                let is_news = held.trouble != Some(trouble) || held.key.is_some();
                *held = HeldKey {
                    key: None,
                    trouble: Some(trouble),
                };
                drop(held);
                if is_news {
                    note(trouble.advice());
                }
                false
            }
        }
    }

    /// What TMDB said about `key`. It may have been replaced in the meantime.
    fn judge_key(&self, key: &TmdbKey, is_refused: bool) {
        let mut held = locked(&self.key);
        if held.key.as_ref() != Some(key) {
            return;
        }
        let was_refused = held.trouble == Some(KeyTrouble::Refused);
        held.trouble = is_refused.then_some(KeyTrouble::Refused);
        drop(held);
        if is_refused && !was_refused {
            note(KeyTrouble::Refused.advice());
        }
    }

    pub fn enter_user_wait(&self) -> UserWaitGuard<'_> {
        self.waiting_users.fetch_add(1, Ordering::Relaxed);
        UserWaitGuard { tmdb: self }
    }

    pub fn has_waiting_caller(&self) -> bool {
        self.waiting_users.load(Ordering::Relaxed) > 0
    }

    pub fn exports_url(&self) -> &str {
        &self.exports_url
    }

    pub fn condition(&self) -> Condition {
        self.api.condition()
    }

    pub fn last_error(&self) -> Option<SourceError> {
        self.api.last_error()
    }

    pub fn attach_diary(&self, diary: Arc<Diary>) {
        self.api.attach_diary(Arc::clone(&diary), OutwardKind::Tmdb);
        self.images.attach_diary(diary, OutwardKind::Pictures);
    }

    fn read<Answer: DeserializeOwned>(&self, path: &str) -> SourceResult<Answer> {
        let _wait = self.enter_user_wait();
        self.read_background(path)
    }

    /// Same as `read`, without signalling an interactive user wait (used by background `names` filling).
    fn read_background<Answer: DeserializeOwned>(&self, path: &str) -> SourceResult<Answer> {
        let key = locked(&self.key).key.clone().ok_or(SourceError::NoKey)?;
        let (url, name, value) = match &key {
            TmdbKey::Token(token) => (
                format!("{}{path}", self.api_url),
                "authorization",
                format!("Bearer {}", token.expose()),
            ),
            TmdbKey::Short(short) => {
                let joint = if path.contains('?') { '&' } else { '?' };
                (
                    format!("{}{path}{joint}api_key={}", self.api_url, short.expose()),
                    "accept",
                    "application/json".to_owned(),
                )
            }
        };
        let request = Request::Get {
            url: &url,
            header: (name, &value),
            user_agent: None,
        };
        let reply = self.api.send(&request, JSON_BYTES_MAX)?;
        self.judge_key(&key, reply.status == 401);
        if reply.status == 401 {
            return Err(SourceError::SignInRefused);
        }
        serde_json::from_slice(&reply.body).map_err(|_| self.api.report_nonsense())
    }

    /// `size` is one of TMDB's own, `file` one that `is_image_file` accepts.
    pub fn image(&self, size: &str, file: &str) -> SourceResult<Vec<u8>> {
        let url = format!("{}/{size}/{file}", self.image_url);
        let request = Request::Get {
            url: &url,
            header: ("accept", "image/*"),
            user_agent: None,
        };
        Ok(self.images.send(&request, IMAGE_BYTES_MAX)?.body)
    }

    pub fn title(&self, kind: Kind, tmdb_id: u64, today: &str) -> SourceResult<Fetched> {
        let (path, extra) = match kind {
            Kind::Movie => ("movie", ",release_dates,watch/providers"),
            Kind::Series => ("tv", ",season/1,watch/providers,keywords"),
        };
        let details: Details = self.read(&format!(
            "/{path}/{tmdb_id}?append_to_response=credits,videos,images,external_ids,translations{extra}"
        ))?;
        if details.adult {
            return Err(SourceError::NotFound);
        }
        Ok(details.into_fetched(kind, tmdb_id, today))
    }

    /// Fetches full details together with page 1 of `/recommendations` in a single TMDB call
    /// (9 `append_to_response` parts for TV, well under TMDB's 20-part limit).
    pub fn title_with_recommendations(
        &self,
        kind: Kind,
        tmdb_id: u64,
        today: &str,
    ) -> SourceResult<FetchedWithRecommendations> {
        let (path, extra) = match kind {
            Kind::Movie => ("movie", ",release_dates,watch/providers,recommendations"),
            Kind::Series => ("tv", ",season/1,watch/providers,keywords,recommendations"),
        };
        let mut details: Details = self.read(&format!(
            "/{path}/{tmdb_id}?append_to_response=credits,videos,images,external_ids,translations{extra}"
        ))?;
        if details.adult {
            return Err(SourceError::NotFound);
        }
        let recommendations = details.recommendations.take().map(|page| {
            page.results
                .into_iter()
                .filter_map(|hit| hit.into_hit(Some(kind)))
                .collect()
        });
        Ok(FetchedWithRecommendations {
            title: details.into_fetched(kind, tmdb_id, today),
            recommendations,
        })
    }

    /// The episodes that are out, with their words in one language.
    pub fn show(
        &self,
        tmdb_id: u64,
        seasons: &[SeasonSize],
        language: &str,
        today: &str,
    ) -> SourceResult<Show> {
        let mut show = Show::default();
        for some in seasons.chunks(SEASONS_PER_REQUEST) {
            let parts = some
                .iter()
                .map(|season| format!("season/{}", season.number))
                .collect::<Vec<_>>();
            let answer: HashMap<String, serde_json::Value> = self.read(&format!(
                "/tv/{tmdb_id}?language={}&append_to_response={}",
                encoded(language),
                parts.join(",")
            ))?;
            for season in some {
                let Some(part) = answer.get(&format!("season/{}", season.number)) else {
                    continue;
                };
                let part =
                    RawSeasonPart::deserialize(part).map_err(|_| self.api.report_nonsense())?;
                let is_out = |episode: &RawEpisode| is_out(episode.air_date.as_deref(), today);
                let episodes: Vec<Episode> = part
                    .episodes
                    .into_iter()
                    .filter(is_out)
                    .map(RawEpisode::into_episode)
                    .collect();
                if !episodes.is_empty() {
                    show.seasons.push(Season {
                        number: season.number,
                        episodes,
                    });
                }
            }
        }
        show.seasons.sort_by_key(|season| season.number);
        Ok(show)
    }

    /// Every language TMDB knows.
    pub fn languages(&self) -> SourceResult<Vec<Language>> {
        let mut all: Vec<Language> = self.read("/configuration/languages")?;
        all.retain(|language| is_language(&language.code));
        Ok(all)
    }

    /// `source` is `imdb_id` or `tvdb_id`. None when TMDB does not have it as a movie or series.
    pub fn find(&self, source: &str, external_id: &str) -> SourceResult<Option<Found>> {
        let answer: RawFind = self.read(&format!(
            "/find/{}?external_source={source}",
            encoded(external_id)
        ))?;
        let movie = answer
            .movie_results
            .into_iter()
            .next()
            .map(|raw| (Kind::Movie, raw));
        let series = || {
            answer
                .tv_results
                .into_iter()
                .next()
                .map(|raw| (Kind::Series, raw))
        };
        Ok(movie.or_else(series).map(|(kind, raw)| Found {
            id: TitleId::tmdb(kind, raw.id),
            genres: genre::keys_for(kind, raw.genre_ids),
        }))
    }

    /// Movies and series whose name fits, and those of people whose name fits. Best first.
    pub fn search(&self, text: &str, language: &str) -> SourceResult<Vec<TitleId>> {
        Ok(self
            .search_multi_hits(text, language)?
            .into_iter()
            .map(|hit| hit.id)
            .collect())
    }

    /// Rich `/search/multi` hits keeping names, year, votes, popularity, and genres for ranking.
    pub fn search_multi_hits(
        &self,
        text: &str,
        language: &str,
    ) -> SourceResult<Vec<SearchMultiTitle>> {
        let answer: RawPage = self.read(&format!(
            "/search/multi?include_adult=false&language={}&query={}",
            encoded(language),
            encoded(text)
        ))?;
        let mut found = Vec::new();
        for hit in answer.results {
            if hit.adult {
                continue;
            }
            if hit.media_type.as_deref() == Some("person") {
                for known_item in hit.known_for {
                    if let Some(entry) = known_item.into_search_multi(None) {
                        found.push(entry);
                    }
                }
            } else if let Some(entry) = hit.into_search_multi(None) {
                found.push(entry);
            }
        }
        Ok(found)
    }

    /// Background discover page for the `names` index (does not mark a user as waiting).
    pub fn discover_names_page(
        &self,
        kind: Kind,
        query: &str,
        page: u32,
    ) -> SourceResult<DiscoverPage> {
        let path = match kind {
            Kind::Movie => "movie",
            Kind::Series => "tv",
        };
        let answer: RawPage = self.read_background(&format!(
            "/discover/{path}?include_adult=false&{query}&page={page}"
        ))?;
        let raw_count = answer.results.len();
        let total_pages = answer.total_pages.filter(|&pages| pages > 0);
        let items = answer
            .results
            .into_iter()
            .filter_map(|hit| hit.into_discover_name(kind))
            .collect();
        Ok(DiscoverPage {
            items,
            total_pages,
            raw_count,
        })
    }

    /// Background `/person/popular` page for the `names` index, excluding adult profiles.
    pub fn popular_people_page(&self, page: u32) -> SourceResult<PeoplePage> {
        let answer: RawPeoplePage =
            self.read_background(&format!("/person/popular?language=en&page={page}"))?;
        let raw_count = answer.results.len();
        let total_pages = answer.total_pages.filter(|&pages| pages > 0);
        let people = answer
            .results
            .into_iter()
            .filter(|person| !person.adult && !person.name.trim().is_empty())
            .map(|person| {
                let known_for_votes = person
                    .known_for
                    .iter()
                    .filter(|item| !item.adult)
                    .map(|item| item.vote_count)
                    .max()
                    .unwrap_or(0);
                PopularPerson {
                    id: person.id,
                    name: person.name,
                    popularity: clean_non_neg_f64(person.popularity),
                    known_for_votes,
                }
            })
            .collect();
        Ok(PeoplePage {
            people,
            total_pages,
            raw_count,
        })
    }

    /// Downloads and parses one TMDB daily collection export (`collection_ids_MM_DD_YYYY.json.gz`),
    /// capping both compressed and unpacked size at 20 MB. Never sends the TMDB bearer token.
    pub fn collection_export(&self, mm_dd_yyyy: &str) -> SourceResult<Vec<ExportCollectionEntry>> {
        let url = format!(
            "{}/collection_ids_{mm_dd_yyyy}.json.gz",
            self.exports_url.trim_end_matches('/')
        );
        let request = Request::Get {
            url: &url,
            header: ("accept", "application/gzip"),
            user_agent: None,
        };
        let reply = self.exports.send(&request, COLLECTION_EXPORT_BYTES_MAX)?;
        parse_collection_export_gz(&reply.body).ok_or(SourceError::Nonsense)
    }

    /// Reads up to `pages` pages of `/discover/{movie|tv}` for word rows.
    pub fn discover_word_hits(
        &self,
        kind: Kind,
        query: &str,
        pages: u32,
    ) -> SourceResult<Vec<WordDiscoverHit>> {
        let path = match kind {
            Kind::Movie => "movie",
            Kind::Series => "tv",
        };
        let total = pages.max(1);
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for page in 1..=total {
            let answer: RawPage = match self.read(&format!(
                "/discover/{path}?include_adult=false&{query}&page={page}"
            )) {
                Ok(answer) => answer,
                Err(_) if page > 1 => break,
                Err(error) => return Err(error),
            };
            let count = answer.results.len();
            for hit in answer.results {
                if let Some(entry) = hit.into_word_hit(Some(kind))
                    && seen.insert(entry.id.clone())
                {
                    out.push(entry);
                }
            }
            if count < 20 {
                break;
            }
        }
        Ok(out)
    }

    /// Combined movie + TV credits for one person (`/person/{id}/combined_credits`).
    pub fn person_credits(&self, person_id: u64) -> SourceResult<PersonCredits> {
        let raw: RawCombinedCredits =
            self.read(&format!("/person/{person_id}/combined_credits"))?;
        let cast = raw
            .cast
            .into_iter()
            .filter_map(|item| {
                let character = known(item.character);
                let hit = item.hit.into_word_hit(None)?;
                Some(PersonCastCredit { hit, character })
            })
            .collect();
        let crew = raw
            .crew
            .into_iter()
            .filter_map(|item| {
                let job = known(item.job);
                let department = known(item.department);
                let hit = item.hit.into_word_hit(None)?;
                Some(PersonCrewCredit {
                    hit,
                    job,
                    department,
                })
            })
            .collect();
        Ok(PersonCredits { cast, crew })
    }

    /// Person display name (`/person/{id}`), rejecting adult profiles as `NotFound`.
    pub fn person_name(&self, person_id: u64) -> SourceResult<String> {
        let raw: RawPersonDetails = self.read(&format!("/person/{person_id}"))?;
        if raw.adult || raw.name.trim().is_empty() {
            return Err(SourceError::NotFound);
        }
        Ok(raw.name)
    }

    /// Collection display name (without trailing `"Collection"`) and chronological parts (`/collection/{id}`).
    pub fn collection_named(&self, collection_id: u64) -> SourceResult<NamedCollection> {
        let answer: RawCollectionDetails = self.read(&format!("/collection/{collection_id}"))?;
        let title = clean_collection_name(&answer.name);
        let mut hits: Vec<WordDiscoverHit> = answer
            .parts
            .into_iter()
            .filter_map(|hit| hit.into_word_hit(Some(Kind::Movie)))
            .collect();
        hits.sort_by(|one, other| {
            let date_a = one.released.as_deref().filter(|day| !day.is_empty());
            let date_b = other.released.as_deref().filter(|day| !day.is_empty());
            match (date_a, date_b) {
                (Some(day_a), Some(day_b)) => day_a.cmp(day_b),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            }
            .then_with(|| one.id.cmp(&other.id))
        });
        Ok((title, hits))
    }

    pub fn discover(&self, kind: Kind, wanted: Discover<'_>) -> SourceResult<Vec<TitleId>> {
        let (path, released) = match kind {
            Kind::Movie => ("movie", "primary_release_date"),
            Kind::Series => ("tv", "first_air_date"),
        };
        let filter = match wanted {
            Discover::Streaming { country, since } => format!(
                "sort_by=popularity.desc&watch_region={country}&with_watch_monetization_types=flatrate|free|ads&{released}.gte={since}&vote_count.gte=20"
            ),
            Discover::Genre { key } => {
                let Some(genre_id) = genre::id_of(kind, key) else {
                    return Ok(Vec::new());
                };
                format!("sort_by=vote_average.desc&vote_count.gte=1500&with_genres={genre_id}")
            }
        };
        let answer: RawPage =
            self.read(&format!("/discover/{path}?include_adult=false&{filter}"))?;
        Ok(answer
            .results
            .iter()
            .filter_map(|hit| hit.title_id(Some(kind)))
            .collect())
    }

    pub fn recommendations(
        &self,
        kind: Kind,
        tmdb_id: u64,
        page: u32,
    ) -> SourceResult<Vec<TmdbHit>> {
        let path = match kind {
            Kind::Movie => "movie",
            Kind::Series => "tv",
        };
        let answer: RawPage =
            self.read(&format!("/{path}/{tmdb_id}/recommendations?page={page}"))?;
        Ok(answer
            .results
            .into_iter()
            .filter_map(|hit| hit.into_hit(Some(kind)))
            .collect())
    }

    pub fn similar(&self, kind: Kind, tmdb_id: u64, page: u32) -> SourceResult<Vec<TmdbHit>> {
        let path = match kind {
            Kind::Movie => "movie",
            Kind::Series => "tv",
        };
        let answer: RawPage = self.read(&format!("/{path}/{tmdb_id}/similar?page={page}"))?;
        Ok(answer
            .results
            .into_iter()
            .filter_map(|hit| hit.into_hit(Some(kind)))
            .collect())
    }

    /// Chronological parts of a TMDB movie collection (`/collection/{id}`).
    /// Parts without a release date always come last.
    pub fn collection(&self, collection_id: u64) -> SourceResult<Vec<TmdbHit>> {
        let answer: RawCollectionDetails = self.read(&format!("/collection/{collection_id}"))?;
        let mut hits: Vec<TmdbHit> = answer
            .parts
            .into_iter()
            .filter_map(|hit| hit.into_hit(Some(Kind::Movie)))
            .collect();
        hits.sort_by(|one, other| {
            let date_a = one.released.as_deref().filter(|day| !day.is_empty());
            let date_b = other.released.as_deref().filter(|day| !day.is_empty());
            match (date_a, date_b) {
                (Some(day_a), Some(day_b)) => day_a.cmp(day_b),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            }
            .then_with(|| one.id.cmp(&other.id))
        });
        Ok(hits)
    }

    pub fn trending_week(&self) -> SourceResult<Vec<TmdbHit>> {
        let answer: RawPage = self.read("/trending/all/week")?;
        Ok(answer
            .results
            .into_iter()
            .filter_map(|hit| hit.into_hit(None))
            .collect())
    }

    /// Runs `/discover/movie` or `/discover/tv` with the given query string, returning list hits.
    pub fn discover_hits(&self, kind: Kind, query: &str) -> SourceResult<Vec<TmdbHit>> {
        let path = match kind {
            Kind::Movie => "movie",
            Kind::Series => "tv",
        };
        let answer: RawPage =
            self.read(&format!("/discover/{path}?include_adult=false&{query}"))?;
        Ok(answer
            .results
            .into_iter()
            .filter_map(|hit| hit.into_hit(Some(kind)))
            .collect())
    }

    /// Reads up to `pages` pages of `/discover/movie` or `/discover/tv`, stopping early on short
    /// pages and deduplicating by title id.
    pub fn discover_hits_pages(
        &self,
        kind: Kind,
        query: &str,
        pages: u32,
    ) -> SourceResult<Vec<TmdbHit>> {
        let total = pages.max(1);
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for page in 1..=total {
            let page_query = format!("{query}&page={page}");
            let hits = match self.discover_hits(kind, &page_query) {
                Ok(hits) => hits,
                Err(_) if page > 1 => break,
                Err(error) => return Err(error),
            };
            let count = hits.len();
            for hit in hits {
                if seen.insert(hit.id.clone()) {
                    out.push(hit);
                }
            }
            if count < 20 {
                break;
            }
        }
        Ok(out)
    }

    /// Searches `/search/movie` or `/search/tv` for exact-name chart matching.
    pub fn search_kind(&self, kind: Kind, query: &str) -> SourceResult<Vec<SearchHit>> {
        let path = match kind {
            Kind::Movie => "movie",
            Kind::Series => "tv",
        };
        let answer: RawPage = self.read(&format!(
            "/search/{path}?include_adult=false&query={}",
            encoded(query)
        ))?;
        Ok(answer
            .results
            .into_iter()
            .filter(|hit| !hit.adult)
            .map(|hit| SearchHit {
                id: TitleId::tmdb(kind, hit.id),
                kind,
                name: hit.name,
                original_name: known(hit.original_name),
                released: known(hit.release_date),
                popularity: clean_non_neg_f64(hit.popularity),
            })
            .collect())
    }

    /// Reads a series' latest air date (`last_air_date` or newest season `air_date`) to check
    /// whether an older series has a recent new season.
    pub fn series_last_air_date(&self, tmdb_id: u64) -> SourceResult<Option<String>> {
        let raw: RawSeriesDates = self.read(&format!("/tv/{tmdb_id}"))?;
        let mut latest = iso_day(raw.last_air_date.as_deref());
        for season in raw.seasons {
            if season.season_number == 0 {
                continue;
            }
            if let Some(day) = iso_day(season.air_date.as_deref())
                && latest.as_ref().is_none_or(|prev| day > *prev)
            {
                latest = Some(day);
            }
        }
        Ok(latest)
    }
}

fn is_out(day: Option<&str>, today: &str) -> bool {
    day.is_some_and(|day| !day.is_empty() && day <= today)
}

/// `/abc123.jpg` as TMDB writes it, to `abc123.jpg`. Anything else is not used, such as SVG logos.
fn image_file(path: Option<String>) -> Option<String> {
    let path = path?;
    let file = path.strip_prefix('/')?;
    is_image_file(file).then(|| file.to_owned())
}

pub fn is_png(file: &str) -> bool {
    file.split_once('.')
        .is_some_and(|(_, extension)| extension == "png")
}

pub fn is_image_file(file: &str) -> bool {
    let Some((stem, "jpg" | "png")) = file.split_once('.') else {
        return false;
    };
    (8..=64).contains(&stem.len()) && stem.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

#[derive(Deserialize)]
struct RawFind {
    movie_results: Vec<RawHit>,
    tv_results: Vec<RawHit>,
}

#[derive(Deserialize)]
struct RawPage {
    results: Vec<RawHit>,
    #[serde(default)]
    total_pages: Option<u32>,
}

#[derive(Deserialize)]
struct RawPeoplePage {
    #[serde(default)]
    results: Vec<RawPerson>,
    #[serde(default)]
    total_pages: Option<u32>,
}

#[derive(Deserialize)]
struct RawPerson {
    id: u64,
    #[serde(default)]
    name: String,
    #[serde(default)]
    adult: bool,
    #[serde(default, deserialize_with = "deser_non_neg_f64")]
    popularity: f64,
    #[serde(default)]
    known_for: Vec<RawHit>,
}

#[derive(Deserialize)]
struct RawPersonDetails {
    #[serde(default)]
    name: String,
    #[serde(default)]
    adult: bool,
}

#[derive(Deserialize)]
struct RawCombinedCredits {
    #[serde(default)]
    cast: Vec<RawCastCredit>,
    #[serde(default)]
    crew: Vec<RawCrewCredit>,
}

#[derive(Deserialize)]
struct RawCastCredit {
    #[serde(flatten)]
    hit: RawHit,
    character: Option<String>,
}

#[derive(Deserialize)]
struct RawCrewCredit {
    #[serde(flatten)]
    hit: RawHit,
    job: Option<String>,
    department: Option<String>,
}

#[derive(Deserialize)]
struct RawExportCollection {
    id: u64,
    name: String,
    #[serde(default)]
    adult: bool,
}

#[derive(Deserialize)]
struct RawCollectionDetails {
    #[serde(default)]
    name: String,
    #[serde(default)]
    parts: Vec<RawHit>,
}

/// Parses a gzipped newline-delimited TMDB collection export, rejecting corrupt streams or
/// unpacked output larger than `COLLECTION_EXPORT_BYTES_MAX` (20 MB).
pub fn parse_collection_export_gz(bytes: &[u8]) -> Option<Vec<ExportCollectionEntry>> {
    let decoder = GzDecoder::new(bytes);
    let mut limited = decoder.take(COLLECTION_EXPORT_BYTES_MAX + 1);
    let mut unpacked = Vec::new();
    limited.read_to_end(&mut unpacked).ok()?;
    if (unpacked.len() as u64) > COLLECTION_EXPORT_BYTES_MAX {
        return None;
    }
    let mut entries = Vec::new();
    let mut seen = BTreeSet::new();
    for line in BufReader::new(unpacked.as_slice()).lines() {
        let line = line.ok()?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(raw) = serde_json::from_str::<RawExportCollection>(trimmed) else {
            continue;
        };
        if raw.adult || raw.id == 0 {
            continue;
        }
        let clean = clean_collection_name(&raw.name);
        if !clean.is_empty() && seen.insert(raw.id) {
            entries.push((raw.id, clean));
        }
    }
    (!entries.is_empty()).then_some(entries)
}

/// Treats non-finite or negative numbers from TMDB as missing (`0.0`).
fn clean_non_neg_f64(val: f64) -> f64 {
    if val.is_finite() && val >= 0.0 {
        val
    } else {
        0.0
    }
}

fn deser_non_neg_f64<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    let raw = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(raw
        .and_then(|val| val.as_f64())
        .map_or(0.0, clean_non_neg_f64))
}

fn deser_non_neg_u32<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let raw = Option::<serde_json::Value>::deserialize(deserializer)?;
    let Some(val) = raw else {
        return Ok(0);
    };
    if let Some(num) = val.as_u64() {
        return Ok(u32::try_from(num).unwrap_or(u32::MAX));
    }
    if let Some(num) = val.as_i64() {
        return Ok(u32::try_from(num).unwrap_or(0));
    }
    if let Some(num) = val.as_f64()
        && num.is_finite()
        && num >= 0.0
    {
        return Ok(format!("{:.0}", num.min(f64::from(u32::MAX)))
            .parse()
            .unwrap_or(0));
    }
    Ok(0)
}

fn deser_opt_pos_u32<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u32>, D::Error> {
    let val = deser_non_neg_u32(deserializer)?;
    Ok((val > 0).then_some(val))
}

#[derive(Deserialize)]
struct RawHit {
    id: u64,
    media_type: Option<String>,
    #[serde(alias = "title", default)]
    name: String,
    #[serde(alias = "original_title")]
    original_name: Option<String>,
    original_language: Option<String>,
    #[serde(default)]
    origin_country: Vec<String>,
    #[serde(alias = "first_air_date")]
    release_date: Option<String>,
    #[serde(default)]
    genre_ids: Vec<u32>,
    #[serde(default, deserialize_with = "deser_non_neg_f64")]
    vote_average: f64,
    #[serde(default, deserialize_with = "deser_non_neg_u32")]
    vote_count: u32,
    #[serde(default, deserialize_with = "deser_non_neg_f64")]
    popularity: f64,
    poster_path: Option<String>,
    backdrop_path: Option<String>,
    #[serde(default)]
    adult: bool,
    #[serde(default)]
    known_for: Vec<RawHit>,
}

impl RawHit {
    fn resolved_kind(&self, kind: Option<Kind>) -> Option<Kind> {
        match (kind, self.media_type.as_deref()) {
            (Some(kind), _) => Some(kind),
            (None, Some("movie")) => Some(Kind::Movie),
            (None, Some("tv")) => Some(Kind::Series),
            (None, _) => None,
        }
    }

    fn title_id(&self, kind: Option<Kind>) -> Option<TitleId> {
        if self.adult {
            return None;
        }
        Some(TitleId::tmdb(self.resolved_kind(kind)?, self.id))
    }

    fn into_hit(self, kind: Option<Kind>) -> Option<TmdbHit> {
        if self.adult {
            return None;
        }
        let kind = self.resolved_kind(kind)?;
        let id = TitleId::tmdb(kind, self.id);
        let has_poster = self
            .poster_path
            .as_deref()
            .is_some_and(|path| !path.trim().is_empty());
        let has_backdrop = self
            .backdrop_path
            .as_deref()
            .is_some_and(|path| !path.trim().is_empty());
        Some(TmdbHit {
            id,
            kind,
            name: self.name,
            released: known(self.release_date),
            genres: genre::keys_for(kind, self.genre_ids),
            vote_average: clean_non_neg_f64(self.vote_average),
            vote_count: self.vote_count,
            popularity: clean_non_neg_f64(self.popularity),
            adult: self.adult,
            has_poster,
            has_backdrop,
        })
    }

    fn into_search_multi(self, kind: Option<Kind>) -> Option<SearchMultiTitle> {
        if self.adult {
            return None;
        }
        let kind = self.resolved_kind(kind)?;
        let year = parse_year(self.release_date.as_deref());
        let genre_ids = self
            .genre_ids
            .into_iter()
            .filter_map(|num| u16::try_from(num).ok())
            .collect();
        Some(SearchMultiTitle {
            id: TitleId::tmdb(kind, self.id),
            kind,
            name: self.name,
            original_name: known(self.original_name),
            year,
            votes: self.vote_count,
            popularity: clean_non_neg_f64(self.popularity),
            genre_ids,
            original_language: known(self.original_language),
        })
    }

    fn into_discover_name(self, kind: Kind) -> Option<DiscoverNameItem> {
        if self.adult {
            return None;
        }
        let year = parse_year(self.release_date.as_deref());
        let genre_ids = self
            .genre_ids
            .into_iter()
            .filter_map(|num| u16::try_from(num).ok())
            .collect();
        Some(DiscoverNameItem {
            id: TitleId::tmdb(kind, self.id),
            kind,
            name: self.name,
            original_name: known(self.original_name),
            year,
            votes: self.vote_count,
            popularity: clean_non_neg_f64(self.popularity),
            genre_ids,
            original_language: known(self.original_language),
        })
    }

    fn into_word_hit(self, kind: Option<Kind>) -> Option<WordDiscoverHit> {
        if self.adult {
            return None;
        }
        let kind = self.resolved_kind(kind)?;
        let genre_ids = self
            .genre_ids
            .into_iter()
            .filter_map(|num| u16::try_from(num).ok())
            .collect();
        Some(WordDiscoverHit {
            id: TitleId::tmdb(kind, self.id),
            kind,
            released: known(self.release_date),
            genre_ids,
            original_language: known(self.original_language),
            origin_country: self.origin_country,
            vote_average: clean_non_neg_f64(self.vote_average),
            vote_count: self.vote_count,
            popularity: clean_non_neg_f64(self.popularity),
        })
    }
}

fn parse_year(date: Option<&str>) -> Option<u16> {
    date?.get(0..4)?.parse().ok()
}

#[derive(Deserialize)]
struct Details {
    #[serde(default)]
    adult: bool,
    #[serde(alias = "title")]
    name: String,
    original_language: Option<String>,
    #[serde(alias = "original_title")]
    original_name: Option<String>,
    imdb_id: Option<String>,
    #[serde(alias = "first_air_date")]
    release_date: Option<String>,
    last_air_date: Option<String>,
    status: Option<String>,
    #[serde(default, deserialize_with = "deser_opt_pos_u32")]
    runtime: Option<u32>,
    overview: Option<String>,
    #[serde(default)]
    genres: Vec<RawGenre>,
    #[serde(default, deserialize_with = "deser_non_neg_f64")]
    popularity: f64,
    #[serde(default, deserialize_with = "deser_non_neg_f64")]
    vote_average: f64,
    #[serde(default, deserialize_with = "deser_non_neg_u32")]
    vote_count: u32,
    poster_path: Option<String>,
    #[serde(default)]
    created_by: Vec<Named>,
    #[serde(default)]
    seasons: Vec<RawSeason>,
    #[serde(rename = "season/1")]
    first_season: Option<RawSeasonPart>,
    credits: Option<RawCredits>,
    videos: Option<RawVideos>,
    images: Option<RawImages>,
    external_ids: Option<RawExternalIds>,
    translations: Option<RawTranslations>,
    belongs_to_collection: Option<RawCollection>,
    release_dates: Option<RawReleaseDates>,
    #[serde(rename = "watch/providers")]
    watch_providers: Option<RawWatchProviders>,
    #[serde(default)]
    keywords: Option<RawKeywords>,
    #[serde(default)]
    recommendations: Option<RawPage>,
}

#[derive(Deserialize)]
struct RawSeriesDates {
    last_air_date: Option<String>,
    #[serde(default)]
    seasons: Vec<RawSeason>,
}

#[derive(Deserialize)]
struct RawKeywords {
    #[serde(default)]
    results: Vec<Named>,
    #[serde(default)]
    keywords: Vec<Named>,
}

#[derive(Deserialize)]
struct RawWatchProviders {
    #[serde(default)]
    results: BTreeMap<String, RawCountryProviders>,
}

#[derive(Deserialize)]
struct RawCountryProviders {
    #[serde(default)]
    flatrate: Vec<serde_json::Value>,
    #[serde(default)]
    free: Vec<serde_json::Value>,
    #[serde(default)]
    ads: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct RawCollection {
    id: u64,
}

#[derive(Deserialize)]
struct RawReleaseDates {
    #[serde(default)]
    results: Vec<RawCountryReleases>,
}

#[derive(Deserialize)]
struct RawCountryReleases {
    #[serde(default)]
    release_dates: Vec<RawReleaseDate>,
}

#[derive(Deserialize)]
struct RawReleaseDate {
    #[serde(rename = "type")]
    kind: u8,
    release_date: Option<String>,
}

#[derive(Deserialize)]
struct RawGenre {
    id: u32,
}

#[derive(Deserialize)]
struct RawTranslations {
    #[serde(default)]
    translations: Vec<RawTranslation>,
}

#[derive(Deserialize)]
struct RawTranslation {
    iso_639_1: String,
    #[serde(default)]
    iso_3166_1: String,
    data: RawWords,
}

#[derive(Deserialize)]
struct RawWords {
    #[serde(alias = "title")]
    name: Option<String>,
    overview: Option<String>,
}

/// One of the languages someone can choose.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Language {
    #[serde(alias = "iso_639_1")]
    pub code: String,
    pub english_name: String,
    /// In the language itself. TMDB leaves it empty for some.
    pub name: String,
}

#[derive(Deserialize)]
struct Named {
    name: String,
}

#[derive(Deserialize)]
struct RawSeason {
    #[serde(default, deserialize_with = "deser_non_neg_u32")]
    season_number: u32,
    #[serde(default, deserialize_with = "deser_non_neg_u32")]
    episode_count: u32,
    air_date: Option<String>,
}

#[derive(Deserialize)]
struct RawSeasonPart {
    #[serde(default)]
    episodes: Vec<RawEpisode>,
}

#[derive(Deserialize)]
struct RawEpisode {
    #[serde(default, deserialize_with = "deser_non_neg_u32")]
    episode_number: u32,
    #[serde(default)]
    name: String,
    overview: Option<String>,
    #[serde(default, deserialize_with = "deser_opt_pos_u32")]
    runtime: Option<u32>,
    air_date: Option<String>,
    still_path: Option<String>,
}

#[derive(Deserialize)]
struct RawCredits {
    #[serde(default)]
    cast: Vec<Named>,
    #[serde(default)]
    crew: Vec<RawCrew>,
}

#[derive(Deserialize)]
struct RawCrew {
    #[serde(default)]
    job: String,
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct RawVideos {
    #[serde(default)]
    results: Vec<RawVideo>,
}

#[derive(Deserialize)]
struct RawVideo {
    key: String,
    site: String,
    #[serde(rename = "type")]
    video_type: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    official: bool,
    #[serde(default)]
    size: u32,
    #[serde(default)]
    published_at: String,
}

#[derive(Deserialize)]
struct RawImages {
    #[serde(default)]
    backdrops: Vec<RawImage>,
    #[serde(default)]
    logos: Vec<RawImage>,
    #[serde(default)]
    posters: Vec<RawImage>,
}

#[derive(Deserialize)]
struct RawImage {
    file_path: String,
    iso_639_1: Option<String>,
    #[serde(default, deserialize_with = "deser_non_neg_u32")]
    width: u32,
    #[serde(default, deserialize_with = "deser_non_neg_u32")]
    height: u32,
    #[serde(default, deserialize_with = "deser_non_neg_f64")]
    vote_average: f64,
    #[serde(default, deserialize_with = "deser_non_neg_u32")]
    vote_count: u32,
}

#[derive(Deserialize)]
struct RawExternalIds {
    imdb_id: Option<String>,
}

fn clean_name(raw: &str) -> String {
    crate::diary::ingest::clean_display_text(raw)
        .trim()
        .to_owned()
}

fn known_name(raw: Option<String>) -> Option<String> {
    known(raw)
        .map(|text| clean_name(&text))
        .filter(|text| !text.is_empty())
}

impl RawEpisode {
    fn into_episode(self) -> Episode {
        Episode {
            number: self.episode_number,
            name: clean_name(&self.name),
            minutes: self.runtime.filter(|minutes| *minutes > 0),
            synopsis: shorten(self.overview.as_deref().unwrap_or(""), EPISODE_CHARS_MAX),
            still: image_file(self.still_path),
            air_date: iso_day(self.air_date.as_deref()),
        }
    }
}

impl RawImage {
    fn ratio(&self) -> f64 {
        f64::from(self.width) / f64::from(self.height.max(1))
    }

    fn is_wide(&self) -> bool {
        (1.7..1.85).contains(&self.ratio()) && self.width >= 1280
    }
}

/// The one with the most votes in one language. `None` stands for no words.
fn best_image<'list>(
    list: &'list [RawImage],
    language: Option<&str>,
    is_usable: impl Fn(&RawImage) -> bool,
) -> Option<&'list RawImage> {
    let mut best: Option<&RawImage> = None;
    for picture in list {
        let fits = picture.iso_639_1.as_deref() == language
            && picture
                .file_path
                .strip_prefix('/')
                .is_some_and(is_image_file)
            && is_usable(picture);
        if !fits {
            continue;
        }
        let is_better = best.is_none_or(|held| {
            (picture.vote_count, picture.vote_average) > (held.vote_count, held.vote_average)
        });
        if is_better {
            best = Some(picture);
        }
    }
    best
}

fn file_of(picture: Option<&RawImage>) -> Option<String> {
    image_file(picture.map(|picture| picture.file_path.clone()))
}

fn is_logo(picture: &RawImage) -> bool {
    // PNG only: an SVG may hold a script.
    is_png(&picture.file_path) && picture.height > 0 && picture.width > 0
}

/// Words and artwork, for each language that has any.
fn texts(
    images: Option<&RawImages>,
    translations: Option<RawTranslations>,
    original_language: Option<&str>,
    original_name: Option<&str>,
) -> BTreeMap<String, TitleText> {
    let mut found: BTreeMap<String, TitleText> = BTreeMap::new();
    let mut translations = translations.map(|raw| raw.translations).unwrap_or_default();
    // Dutch from the Netherlands before Dutch from Belgium.
    translations.sort_by_key(|raw| !raw.iso_3166_1.eq_ignore_ascii_case(&raw.iso_639_1));
    for raw in translations {
        if !is_language(&raw.iso_639_1) {
            continue;
        }
        let is_own_region = original_language == Some(raw.iso_639_1.as_str())
            && raw.iso_3166_1.eq_ignore_ascii_case(&raw.iso_639_1);
        let text = found.entry(raw.iso_639_1).or_default();
        text.name = text.name.take().or_else(|| known_name(raw.data.name));
        // TMDB leaves `data.title` blank on the original-language region entry because it matches
        // `original_title`/`original_name`; fill it before another region (e.g. nl-BE) overrides it.
        if is_own_region
            && text.name.is_none()
            && let Some(orig) = original_name
        {
            text.name = Some(orig.to_owned());
        }
        text.synopsis = text
            .synopsis
            .take()
            .or_else(|| known(raw.data.overview).map(|words| shorten(&words, SYNOPSIS_CHARS_MAX)));
    }
    // For any original language (including those whose country code differs, like ja-JP or sv-SE),
    // use `original_title`/`original_name` when TMDB gave no translated name in that language.
    if let (Some(lang), Some(orig)) = (original_language, original_name)
        && is_language(lang)
    {
        let text = found.entry(lang.to_owned()).or_default();
        if text.name.is_none() {
            text.name = Some(orig.to_owned());
        }
    }
    let Some(images) = images else {
        found.retain(|_, text| *text != TitleText::default());
        return found;
    };
    let pictures = images
        .backdrops
        .iter()
        .chain(&images.logos)
        .chain(&images.posters);
    let languages: BTreeSet<&str> = pictures
        .filter_map(|picture| picture.iso_639_1.as_deref())
        .filter(|code| is_language(code))
        .collect();
    for language in languages {
        let text = found.entry(language.to_owned()).or_default();
        text.titled = file_of(best_image(
            &images.backdrops,
            Some(language),
            RawImage::is_wide,
        ));
        text.poster = file_of(best_image(&images.posters, Some(language), |_| true));
        text.logo = best_image(&images.logos, Some(language), is_logo).and_then(|picture| {
            Some(Logo {
                file: file_of(Some(picture))?,
                ratio: (picture.ratio() * 1000.0).round() / 1000.0,
            })
        });
    }
    found.retain(|_, text| *text != TitleText::default());
    found
}

/// The same choice as the prototype makes.
fn trailer(videos: Option<RawVideos>) -> Option<String> {
    const UNWANTED: [&str; 8] = [
        "teaser",
        "imax",
        "recap",
        "tickets",
        "sing",
        "behind",
        "red band",
        "sign language",
    ];
    let mut best: Option<(i32, String, String)> = None;
    for video in videos?.results {
        let is_key = video.key.len() == 11
            && video
                .key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
        if !(video.site == "YouTube" && video.video_type == "Trailer" && video.official && is_key) {
            continue;
        }
        let name = video.name.to_lowercase();
        let mut score = 0;
        if name.contains("official trailer") {
            score += 2;
        }
        if video.size >= 1080 {
            score += 1;
        }
        if UNWANTED.iter().any(|word| name.contains(word)) {
            score -= 3;
        }
        let is_better = best.as_ref().is_none_or(|(held, published, _)| {
            score > *held || (score == *held && video.published_at < *published)
        });
        if is_better {
            best = Some((score, video.published_at, video.key));
        }
    }
    best.map(|(_, _, key)| key)
}

fn known(text: Option<String>) -> Option<String> {
    let trimmed = text?.trim().to_owned();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn known_language(text: Option<String>) -> Option<String> {
    let code = text?.trim().to_ascii_lowercase();
    (!code.is_empty() && code != "xx").then_some(code)
}

fn iso_day(raw: Option<&str>) -> Option<String> {
    let day = raw?.trim().get(..10)?;
    day.parse::<jiff::civil::Date>().ok()?;
    Some(day.to_owned())
}

/// Earliest digital (4), physical (5) or TV (6) release date across all countries.
fn earliest_home_release(release_dates: Option<RawReleaseDates>) -> Option<String> {
    release_dates?
        .results
        .into_iter()
        .flat_map(|country| country.release_dates)
        .filter(|entry| matches!(entry.kind, 4..=6))
        .filter_map(|entry| iso_day(entry.release_date.as_deref()))
        .min()
}

impl Details {
    fn into_fetched(self, kind: Kind, tmdb_id: u64, today: &str) -> Fetched {
        let released = known(self.release_date);
        let year = released
            .as_deref()
            .and_then(|day| day.get(..4))
            .map(ToOwned::to_owned);
        let has_ended =
            kind == Kind::Series && matches!(self.status.as_deref(), Some("Ended" | "Canceled"));
        let last_year = known(self.last_air_date)
            .and_then(|day| day.get(..4).map(ToOwned::to_owned))
            .filter(|last| has_ended && year.as_ref() != Some(last));

        let mut seasons = Vec::new();
        for season in &self.seasons {
            if season.season_number == 0
                || season.episode_count == 0
                || !is_out(season.air_date.as_deref(), today)
            {
                continue;
            }
            seasons.push(SeasonSize {
                number: season.season_number,
                episodes: season.episode_count,
                total_episodes: Some(season.episode_count),
            });
        }
        let first_episodes = self
            .first_season
            .map(|season| season.episodes)
            .unwrap_or_default();
        // The list of seasons counts episodes that are still to come.
        let out_count = first_episodes
            .iter()
            .filter(|episode| is_out(episode.air_date.as_deref(), today))
            .count();
        if let (Some(first), Ok(count @ 1..)) = (
            seasons.iter_mut().find(|season| season.number == 1),
            u32::try_from(out_count),
        ) {
            first.episodes = count;
        }
        let minutes = match kind {
            Kind::Movie => self.runtime,
            Kind::Series => first_episodes.first().and_then(|episode| episode.runtime),
        };

        let imdb_id =
            known(self.external_ids.and_then(|ids| ids.imdb_id)).or_else(|| known(self.imdb_id));
        let language = known_language(self.original_language);
        let original_name = known_name(self.original_name);
        let mut texts = texts(
            self.images.as_ref(),
            self.translations,
            language.as_deref(),
            original_name.as_deref(),
        );
        // What the answer itself says is in English, or in the original language where there is no English.
        let spoken = language
            .as_deref()
            .and_then(|code| texts.get(code).cloned());
        let home_release = match kind {
            Kind::Movie => earliest_home_release(self.release_dates),
            Kind::Series => first_episodes
                .iter()
                .filter(|episode| episode.episode_number > 0)
                .filter_map(|episode| iso_day(episode.air_date.as_deref()))
                .min(),
        };
        let collection = match kind {
            Kind::Movie => self.belongs_to_collection.map(|item| item.id),
            Kind::Series => None,
        };
        let has_providers_info = self.watch_providers.is_some();
        let provider_countries: Vec<String> = self
            .watch_providers
            .map(|providers| {
                providers
                    .results
                    .into_iter()
                    .filter(|(_, country)| {
                        !country.flatrate.is_empty()
                            || !country.free.is_empty()
                            || !country.ads.is_empty()
                    })
                    .map(|(code, _)| code.to_ascii_uppercase())
                    .collect()
            })
            .unwrap_or_default();
        let (cast_raw, crew_raw) = self.credits.map_or((Vec::new(), Vec::new()), |credits| {
            (credits.cast, credits.crew)
        });
        let mut directors: Vec<String> = Vec::new();
        let mut seen_directors: BTreeSet<String> = BTreeSet::new();
        let raw_directors: Vec<String> = match kind {
            Kind::Movie => crew_raw
                .into_iter()
                .filter(|member| member.job.eq_ignore_ascii_case("Director"))
                .map(|member| member.name)
                .collect(),
            Kind::Series => self
                .created_by
                .into_iter()
                .map(|person| person.name)
                .collect(),
        };
        for raw in raw_directors {
            let cleaned = clean_name(&raw);
            let key = cleaned.to_ascii_lowercase();
            if !cleaned.is_empty() && seen_directors.insert(key) {
                directors.push(cleaned);
            }
        }
        let keyword_names: Vec<String> = self
            .keywords
            .map(|raw| {
                raw.results
                    .into_iter()
                    .chain(raw.keywords)
                    .map(|item| item.name)
                    .collect()
            })
            .unwrap_or_default();
        let genres = genre::keys_for_with_keywords(
            kind,
            self.genres.into_iter().map(|genre| genre.id),
            keyword_names.iter().map(String::as_str),
        );
        let mut title = Title {
            id: TitleId::tmdb(kind, tmdb_id),
            kind,
            name: original_name.clone().unwrap_or_default(),
            original_name,
            has_original_name: true,
            imdb_id,
            year,
            last_year,
            released,
            home_release,
            collection,
            has_release_info: true,
            has_genre_keywords: true,
            minutes: minutes.filter(|minutes| *minutes > 0),
            genres,
            synopsis: String::new(),
            cast: cast_raw
                .into_iter()
                .take(CAST_MAX)
                .map(|person| clean_name(&person.name))
                .filter(|name| !name.is_empty())
                .collect(),
            directors,
            popularity: clean_non_neg_f64(self.popularity),
            vote_average: clean_non_neg_f64(self.vote_average),
            vote_count: self.vote_count,
            status: known(self.status),
            has_providers_info,
            provider_countries,
            trailer: trailer(self.videos),
            language,
            seasons,
            art: Art {
                titled: None,
                clean: self.images.as_ref().and_then(|images| {
                    file_of(best_image(&images.backdrops, None, RawImage::is_wide))
                }),
                poster: image_file(self.poster_path),
                logo: None,
            },
        };
        title.speak(spoken.unwrap_or_default());
        let english = texts.remove(ENGLISH).unwrap_or_default();
        title.speak(TitleText {
            name: known_name(Some(self.name)).or(english.name),
            synopsis: known(self.overview)
                .map(|words| shorten(&words, SYNOPSIS_CHARS_MAX))
                .or(english.synopsis),
            ..english
        });
        Fetched { title, texts }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn picture(file: &str, language: Option<&str>, votes: u32, width: u32) -> serde_json::Value {
        json!({ "file_path": file, "iso_639_1": language, "width": width, "height": width * 9 / 16, "vote_count": votes, "vote_average": 5.0 })
    }

    fn fetched(original: &str) -> Fetched {
        let details: Details = serde_json::from_value(json!({
            "title": "English name", "original_title": "Nom", "original_language": original, "overview": "In English.",
            "release_date": "2020-01-01", "poster_path": "/posterposter.jpg",
            "images": {
                "backdrops": [
                    picture("/plainplain1.jpg", None, 90, 3840),
                    picture("/dutchdutch1.jpg", Some("nl"), 90, 3840),
                    picture("/englishfew1.jpg", Some("en"), 1, 1920),
                    picture("/englishmany.jpg", Some("en"), 5, 1920),
                    picture("/englishtiny.jpg", Some("en"), 50, 640),
                    picture("/frenchonly1.jpg", Some("fr"), 50, 1920),
                ],
                "logos": [
                    picture("/logologo11.svg", Some("en"), 9, 800), picture("/logologo22.png", Some("en"), 1, 800),
                    picture("/logologo33.png", Some("fr"), 1, 800),
                ],
                "posters": [picture("/dutchposter.jpg", Some("nl"), 1, 500)],
            },
            "translations": { "translations": [
                { "iso_639_1": "nl", "iso_3166_1": "BE", "data": { "title": "Belgische naam", "overview": "Belgisch." } },
                { "iso_639_1": "nl", "iso_3166_1": "NL", "data": { "title": "", "overview": "In het Nederlands." } },
                { "iso_639_1": "fr", "iso_3166_1": "FR", "data": { "title": "", "overview": "En français." } },
                { "iso_639_1": "de", "iso_3166_1": "DE", "data": { "title": "", "overview": "" } },
            ] },
        }))
        .unwrap();
        details.into_fetched(Kind::Movie, 1, "2026-01-01")
    }

    #[test]
    fn a_title_speaks_the_language_asked_for() {
        let Fetched {
            title: english,
            texts,
        } = fetched("fr");
        assert_eq!(
            (english.name.as_str(), english.synopsis.as_str()),
            ("English name", "In English.")
        );
        assert_eq!(english.art.titled.as_deref(), Some("englishmany.jpg"));
        assert_eq!(english.art.clean.as_deref(), Some("plainplain1.jpg"));
        assert_eq!(english.art.logo.as_ref().unwrap().file, "logologo22.png");
        assert_eq!(english.art.poster.as_deref(), Some("posterposter.jpg"));

        let mut dutch = english;
        dutch.speak(texts["nl"].clone());
        assert_eq!(
            (dutch.name.as_str(), dutch.synopsis.as_str()),
            ("Belgische naam", "In het Nederlands.")
        );
        assert_eq!(dutch.art.titled.as_deref(), Some("dutchdutch1.jpg"));
        assert_eq!(dutch.art.poster.as_deref(), Some("dutchposter.jpg"));
        // No Dutch logo, so the English one.
        assert_eq!(dutch.art.logo.unwrap().file, "logologo22.png");
        assert!(!texts.contains_key("de"));
    }

    #[test]
    fn without_english_the_original_speaks() {
        let details: Details = serde_json::from_value(json!({
            "name": "", "original_name": "Nom", "original_language": "fr", "overview": "",
            "images": { "backdrops": [picture("/frenchonly1.jpg", Some("fr"), 50, 1920)] },
            "translations": { "translations": [{ "iso_639_1": "fr", "iso_3166_1": "FR", "data": { "name": "", "overview": "En français." } }] },
        }))
        .unwrap();
        let title = details.into_fetched(Kind::Series, 1, "2026-01-01").title;
        assert_eq!(
            (title.name.as_str(), title.synopsis.as_str()),
            ("Nom", "En français.")
        );
        assert_eq!(title.art.titled.as_deref(), Some("frenchonly1.jpg"));
    }

    #[test]
    fn odd_file_names_are_not_used() {
        for bad in [
            "../../etc/passwd",
            "abcdefgh.svg",
            "abcdefgh.jpg.php",
            "a/bcdefghi.jpg",
            "short.jpg",
            "",
        ] {
            assert!(!is_image_file(bad), "{bad}");
        }
        assert!(is_image_file("tXNt66khUBZcusc22INKCeGRr4l.jpg"));
    }

    #[test]
    fn a_series_counts_only_what_is_out() {
        let details: Details = serde_json::from_value(json!({
            "name": "A Show", "first_air_date": "2026-01-02", "last_air_date": "2026-01-09", "status": "Returning Series",
            "genres": [{ "id": 10765, "name": "Sci-Fi & Fantasy" }],
            "seasons": [
                { "season_number": 0, "episode_count": 4, "air_date": "2026-01-01" },
                { "season_number": 1, "episode_count": 8, "air_date": "2026-01-02" },
                { "season_number": 2, "episode_count": 8, "air_date": "2027-01-02" },
            ],
            "season/1": { "episodes": [
                { "episode_number": 1, "runtime": 55, "air_date": "2026-01-02" },
                { "episode_number": 2, "runtime": 50, "air_date": "2026-01-09" },
                { "episode_number": 3, "runtime": 50, "air_date": "2026-01-16" },
            ] },
        }))
        .unwrap();
        let title = details.into_fetched(Kind::Series, 5, "2026-01-10").title;
        assert_eq!(
            title.seasons,
            [SeasonSize {
                number: 1,
                episodes: 2,
                total_episodes: Some(8),
            }]
        );
        assert_eq!((title.minutes, title.last_year), (Some(55), None));
    }

    #[test]
    fn the_official_trailer_wins() {
        let videos = json!({ "results": [
            { "key": "aaaaaaaaaaa", "site": "YouTube", "type": "Trailer", "name": "Teaser", "official": true, "size": 1080, "published_at": "1" },
            { "key": "bbbbbbbbbbb", "site": "YouTube", "type": "Trailer", "name": "Official Trailer", "official": true, "size": 1080, "published_at": "2" },
            { "key": "\"><script>1", "site": "YouTube", "type": "Trailer", "name": "Official Trailer", "official": true, "size": 2160, "published_at": "0" },
        ] });
        assert_eq!(
            trailer(serde_json::from_value(videos).unwrap()).as_deref(),
            Some("bbbbbbbbbbb")
        );
    }

    #[test]
    fn reads_home_release_dates_and_collection_from_details() {
        let details: Details = serde_json::from_value(json!({
            "title": "Agent 7",
            "release_date": "2026-11-15",
            "belongs_to_collection": { "id": 4242, "name": "Agent Saga" },
            "release_dates": { "results": [
                { "iso_3166_1": "US", "release_dates": [
                    { "type": 1, "release_date": "2026-11-01T00:00:00.000Z" },
                    { "type": 3, "release_date": "2026-11-15T00:00:00.000Z" },
                    { "type": 5, "release_date": "2027-04-01T00:00:00.000Z" }
                ] },
                { "iso_3166_1": "NL", "release_dates": [
                    { "type": 4, "release_date": "2027-03-12T00:00:00.000Z" }
                ] }
            ] }
        }))
        .unwrap();
        let title = details.into_fetched(Kind::Movie, 99, "2026-12-29").title;
        assert_eq!(title.collection, Some(4242));
        assert_eq!(title.home_release.as_deref(), Some("2027-03-12"));
        assert!(title.has_release_info);
        assert!(!title.is_out("2026-12-29"));
        assert_eq!(title.out_on("2026-12-29").as_deref(), Some("2027-03-12"));
        assert!(title.is_out("2027-03-12"));
    }

    #[test]
    fn tmdb_names_strip_terminal_escapes_bidi_and_zero_width() {
        let details: Details = serde_json::from_value(json!({
            "title": "Film \x1b[31m\x1b]2;spoof\x07\u{202e}\u{200b}",
            "original_title": "Orig \u{009b}31m\u{2028}Name",
            "credits": { "cast": [ { "name": "Actor \u{2066}One\u{2069}\x07" } ] },
            "translations": { "translations": [
                { "iso_639_1": "nl", "iso_3166_1": "NL", "data": { "title": "NL \x1b[32mTitel\u{202e}" } }
            ] }
        }))
        .unwrap();
        let fetched = details.into_fetched(Kind::Movie, 77, "2026-12-29");
        for text in [
            fetched.title.name.as_str(),
            fetched.title.cast[0].as_str(),
            fetched.texts["nl"].name.as_deref().unwrap(),
        ] {
            for bad in [
                '\x1b', '\x07', '\u{009b}', '\u{2028}', '\u{202e}', '\u{2066}', '\u{200b}',
            ] {
                assert!(
                    !text.contains(bad),
                    "leaked U+{:04X} in {text:?}",
                    u32::from(bad)
                );
            }
        }
    }

    #[test]
    fn own_language_uses_original_name_when_translation_missing_and_keeps_non_empty_translations() {
        // Dutch film with NO nl translation at all -> nl gets original_title, en keeps English title.
        let dutch_missing: Details = serde_json::from_value(json!({
            "title": "Soldier of Orange",
            "original_title": "Soldaat van Oranje",
            "original_language": "nl",
            "overview": "In English.",
            "translations": { "translations": [] },
        }))
        .unwrap();
        let fetched = dutch_missing.into_fetched(Kind::Movie, 730, "2026-01-01");
        assert!(fetched.title.has_original_name);
        assert_eq!(
            fetched.title.original_name.as_deref(),
            Some("Soldaat van Oranje")
        );
        assert_eq!(fetched.title.name, "Soldier of Orange");
        assert_eq!(fetched.title.synopsis, "In English.");
        let mut dutch = fetched.title.clone();
        dutch.speak(fetched.texts["nl"].clone());
        assert_eq!(dutch.name, "Soldaat van Oranje");
        assert_eq!(dutch.synopsis, "In English.");

        // Dutch film with nl-NL blank title + Dutch overview AND nl-BE title -> nl-NL gets original_title + Dutch overview.
        let dutch_blank: Details = serde_json::from_value(json!({
            "title": "Soldier of Orange",
            "original_title": "Soldaat van Oranje",
            "original_language": "nl",
            "overview": "In English.",
            "translations": { "translations": [
                { "iso_639_1": "nl", "iso_3166_1": "BE", "data": { "title": "Vlaamse versie", "overview": "Vlaams." } },
                { "iso_639_1": "nl", "iso_3166_1": "NL", "data": { "title": "   ", "overview": "Nederlandse beschrijving." } },
            ] },
        }))
        .unwrap();
        let fetched = dutch_blank.into_fetched(Kind::Movie, 731, "2026-01-01");
        let mut dutch = fetched.title.clone();
        dutch.speak(fetched.texts["nl"].clone());
        assert_eq!(dutch.name, "Soldaat van Oranje");
        assert_eq!(dutch.synopsis, "Nederlandse beschrijving.");

        // Japanese series (country code JP != language ja) with empty translated name & explicit overview.
        let japanese: Details = serde_json::from_value(json!({
            "name": "Autumn Harbour",
            "original_name": "秋の港",
            "original_language": "ja",
            "overview": "English summary.",
            "translations": { "translations": [
                { "iso_639_1": "ja", "iso_3166_1": "JP", "data": { "name": "", "overview": "日本語のあらすじ。" } },
            ] },
        }))
        .unwrap();
        let fetched = japanese.into_fetched(Kind::Series, 1730, "2026-01-01");
        assert_eq!(fetched.title.name, "Autumn Harbour");
        let mut japanese_title = fetched.title.clone();
        japanese_title.speak(fetched.texts["ja"].clone());
        assert_eq!(japanese_title.name, "秋の港");
        assert_eq!(japanese_title.synopsis, "日本語のあらすじ。");

        // Explicit non-empty translated name & description are never overwritten by original_title.
        let translated: Details = serde_json::from_value(json!({
            "title": "English Title",
            "original_title": "Original French",
            "original_language": "fr",
            "overview": "English summary.",
            "translations": { "translations": [
                { "iso_639_1": "fr", "iso_3166_1": "FR", "data": { "title": "Titre traduit", "overview": "Description traduite." } },
            ] },
        }))
        .unwrap();
        let fetched = translated.into_fetched(Kind::Movie, 732, "2026-01-01");
        let mut french_title = fetched.title.clone();
        french_title.speak(fetched.texts["fr"].clone());
        assert_eq!(french_title.name, "Titre traduit");
        assert_eq!(french_title.synopsis, "Description traduite.");
    }

    #[test]
    fn r40_tmdb_negative_numbers_are_treated_as_missing() {
        let details: Details = serde_json::from_value(json!({
            "title": "Negative Metrics",
            "release_date": "2024-01-01",
            "runtime": -120,
            "popularity": -42.5,
            "vote_average": -7.5,
            "vote_count": -100,
        }))
        .unwrap();
        let fetched = details.into_fetched(Kind::Movie, 901, "2026-12-29");
        assert_eq!(fetched.title.minutes, None);
        assert_eq!(fetched.title.popularity, 0.0);
        assert_eq!(fetched.title.vote_average, 0.0);
        assert_eq!(fetched.title.vote_count, 0);

        let hit: RawHit = serde_json::from_value(json!({
            "id": 902,
            "title": "Hit",
            "popularity": -10.0,
            "vote_average": -3.2,
            "vote_count": -5,
        }))
        .unwrap();
        let parsed = hit.into_hit(Some(Kind::Movie)).unwrap();
        assert_eq!(parsed.popularity, 0.0);
        assert_eq!(parsed.vote_average, 0.0);
        assert_eq!(parsed.vote_count, 0);
    }

    #[test]
    fn r53_movie_directors_and_tv_creators_are_extracted_from_tmdb() {
        let movie_details: Details = serde_json::from_value(json!({
            "title": "Directed Film",
            "release_date": "2024-01-01",
            "credits": {
                "cast": [{ "name": "Actor A" }],
                "crew": [
                    { "job": "Writer", "name": "Writer W" },
                    { "job": "Director", "name": "Christopher Nolan" },
                    { "job": "director", "name": "Christopher Nolan" }
                ]
            }
        }))
        .unwrap();
        let movie = movie_details.into_fetched(Kind::Movie, 903, "2026-12-29");
        assert_eq!(movie.title.directors, ["Christopher Nolan"]);

        let tv_details: Details = serde_json::from_value(json!({
            "name": "Created Show",
            "first_air_date": "2024-01-01",
            "created_by": [
                { "name": "Vince Gilligan" },
                { "name": "Peter Gould" }
            ]
        }))
        .unwrap();
        let show = tv_details.into_fetched(Kind::Series, 904, "2026-12-29");
        assert_eq!(show.title.directors, ["Vince Gilligan", "Peter Gould"]);
    }

    #[test]
    fn r32_collection_parts_without_date_sort_last() {
        let raw: RawCollectionDetails = serde_json::from_value(json!({
            "parts": [
                { "id": 103, "title": "Part 3 (TBD)", "release_date": null },
                { "id": 102, "title": "Part 2", "release_date": "2023-05-01" },
                { "id": 101, "title": "Part 1", "release_date": "2020-05-01" },
                { "id": 104, "title": "Part 4 (Blank)", "release_date": "" }
            ]
        }))
        .unwrap();
        let mut hits: Vec<TmdbHit> = raw
            .parts
            .into_iter()
            .filter_map(|hit| hit.into_hit(Some(Kind::Movie)))
            .collect();
        hits.sort_by(|one, other| {
            let date_a = one.released.as_deref().filter(|day| !day.is_empty());
            let date_b = other.released.as_deref().filter(|day| !day.is_empty());
            match (date_a, date_b) {
                (Some(day_a), Some(day_b)) => day_a.cmp(day_b),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            }
            .then_with(|| one.id.cmp(&other.id))
        });
        let ids: Vec<&str> = hits.iter().map(|hit| hit.id.as_str()).collect();
        assert_eq!(ids, ["movie-101", "movie-102", "movie-103", "movie-104"]);
    }
}
