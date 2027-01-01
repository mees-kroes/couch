//! Pure search matching: normalising, fuzzy scoring, word lookup, sentence parsing and row planning.
//! No store, no network, no clock.
use std::{
    collections::{HashMap, HashSet},
    sync::OnceLock,
};

use serde::{Deserialize, Serialize};

use crate::{
    genre,
    title::{Kind, TitleId},
};

/// Base fit scores (0 to 1) before mistake penalties.
pub const FIT_WHOLE: f64 = 1.00;
pub const FIT_WHOLE_ARTICLE: f64 = 0.98;
pub const FIT_BEGINS: f64 = 0.90;
pub const FIT_IN_ORDER: f64 = 0.78;
pub const FIT_OTHER_ORDER: f64 = 0.70;
pub const MISTAKE_PENALTY: f64 = 0.07;
pub const FIT_MIN: f64 = 0.55;

/// Ordering weights combining fit and popularity (votes).
pub const FIT_WEIGHT: f64 = 0.72;
pub const FAME_WEIGHT: f64 = 0.28;
pub const FAME_VOTES_CAP: f64 = 40_000.0;

/// Row-ordering and word-chip thresholds.
pub const STRONG_TITLE_FIT: f64 = 0.98;
pub const STRONG_TITLE_VOTES: u32 = 1_000;
pub const SECOND_ROW_RESULTS_BELOW: usize = 9;
pub const WORDS_MAX: usize = 6;
pub const SEARCH_ROW_MAX: usize = 36;

/// Input validation limits.
pub const WORD_QUERY_MAX_LEN: usize = 100;
pub const WORD_QUERY_MAX_PARTS: usize = 6;
pub const MIN_WORD_CHARS: usize = 2;
pub const MIN_COLLECTION_TITLES: u16 = 2;
pub const MIN_PERSON_VOTES: u32 = 50;
/// TMDB keeps some ten thousand film series, most of them of films nobody here ever heard of.
pub const MIN_COLLECTION_VOTES: u32 = 50;
/// From this many votes on a title spelled right counts as known, and ends the guessing.
pub const KNOWN_TITLE_VOTES: u32 = 50;
const SHORT_QUERY_CHARS: usize = 2;
const YEAR_MIN: u16 = 1880;
const YEAR_MAX: u16 = 2100;
const FUZZY_JOINED_MIN_CHARS: usize = 7;
const FUZZY_JOINED_MIN_LAST_WORD: usize = 3;
const FULL_YEAR_NAME_FIT: f64 = 0.90;
const MAX_WORD_CHARS_STACK: usize = 64;

const ARTICLES: [&str; 6] = ["the", "a", "an", "de", "het", "een"];

const SMALL_WORDS: [&str; 53] = [
    // Dutch
    "met", "van", "over", "uit", "de", "het", "een", "voor", "goede", "leuke", "mooie", "alle",
    "iets", "wat", "ik", "wil", "graag", "kijken", "zien", "laat", "me", "mij", "eens", "zoek",
    "zoeken", "naar", "vind", "geef", "speel", "start", "doe", "maar", "in", "op", // English
    "with", "by", "about", "from", "the", "a", "an", "for", "good", "some", "all", "i", "want",
    "to", "watch", "see", "find", "search", "play",
];
const ENGLISH_PLEASE: &str = "please";
const ENGLISH_SHOW: &str = "show";
const ENGLISH_ME: &str = "me";

const MOVIE_KIND_WORDS: [&str; 4] = ["film", "films", "movie", "movies"];
const SERIES_KIND_WORDS: [&str; 5] = ["serie", "series", "show", "shows", "tv"];
const NEWEST_WORDS: [&str; 6] = ["nieuw", "nieuwe", "nieuwste", "new", "newest", "latest"];
const BEST_WORDS: [&str; 2] = ["beste", "best"];

const MAKERS_JSON: &str = include_str!("../data/makers.json");
const WORDS_JSON: &str = include_str!("../data/words.json");

static CATALOG: OnceLock<Catalog> = OnceLock::new();

/// Built-in makers, themes, countries/languages, and genres.
pub struct Catalog {
    pub makers: Vec<MakerDef>,
    pub themes: Vec<ThemeDef>,
    pub froms: Vec<FromDef>,
    pub genres: Vec<GenreDef>,
    maker_by_slug: HashMap<String, usize>,
    theme_by_key: HashMap<String, usize>,
    from_by_code: HashMap<String, usize>,
    genre_by_key: HashMap<&'static str, usize>,
}

pub struct MakerDef {
    pub slug: String,
    pub id: String,
    pub name: String,
    pub films: Vec<u32>,
    pub series: Vec<u32>,
    pub channels: Vec<u32>,
    pub phrases: Vec<NormName>,
}

pub struct ThemeDef {
    pub key: String,
    pub id: String,
    pub name_nl: String,
    pub name_en: String,
    pub keywords: Vec<u32>,
    pub phrases: TwoLanguages,
}

pub struct FromDef {
    pub code: String,
    pub id: String,
    pub language: Option<String>,
    pub country: Option<String>,
    pub name_nl: String,
    pub name_en: String,
    pub phrases: TwoLanguages,
}

/// What people type for a theme or an origin, in Dutch and in English.
pub struct TwoLanguages {
    dutch: Vec<NormName>,
    english: Vec<NormName>,
}

impl TwoLanguages {
    fn new(dutch: &[&String], english: &[&String]) -> Self {
        let list = |texts: &[&String]| {
            let (mut phrases, mut seen) = (Vec::new(), HashSet::new());
            for text in texts {
                push_unique_norm(&mut phrases, &mut seen, text);
            }
            phrases
        };
        Self {
            dutch: list(dutch),
            english: list(english),
        }
    }

    /// Somebody's own language may still be half typed. A word of the other language counts once it
    /// stands there whole: "mar" is no reason to offer "Vechtsport" because of "martial arts".
    fn fit(
        &self,
        parsed: &ParsedQuery,
        is_nl: bool,
        whole_only: bool,
        allow_article_strip: bool,
    ) -> Option<Fit> {
        let (own, other) = if is_nl {
            (&self.dutch, &self.english)
        } else {
            (&self.english, &self.dutch)
        };
        let best = best_word_fit(parsed, own, whole_only, allow_article_strip);
        best_word_fit(parsed, other, true, allow_article_strip)
            .filter(|fit| is_better_fit(*fit, best))
            .or(best)
    }
}

pub struct GenreDef {
    pub key: &'static str,
    pub id: String,
    pub phrases: Vec<NormName>,
    pub by_language: HashMap<String, NormName>,
}

#[derive(Deserialize)]
struct RawMaker {
    name: String,
    #[serde(default)]
    also: Vec<String>,
    #[serde(default)]
    films: Vec<u32>,
    #[serde(default)]
    series: Vec<u32>,
    #[serde(default)]
    channels: Vec<u32>,
}

#[derive(Deserialize)]
struct RawWordsFile {
    #[serde(default)]
    themes: Vec<RawTheme>,
    #[serde(default)]
    from: Vec<RawFrom>,
    #[serde(default)]
    genres: HashMap<String, RawWordLangs>,
    #[serde(default)]
    genre_names: HashMap<String, HashMap<String, String>>,
}

#[derive(Deserialize)]
struct RawLangName {
    #[serde(rename = "nl")]
    dutch: String,
    #[serde(rename = "en")]
    english: String,
}

#[derive(Deserialize, Default)]
struct RawWordLangs {
    #[serde(default, rename = "nl")]
    dutch: Vec<String>,
    #[serde(default, rename = "en")]
    english: Vec<String>,
}

#[derive(Deserialize)]
struct RawTheme {
    key: String,
    name: RawLangName,
    #[serde(default)]
    words: RawWordLangs,
    #[serde(default)]
    keywords: Vec<u32>,
}

#[derive(Deserialize)]
struct RawFrom {
    language: Option<String>,
    country: Option<String>,
    name: RawLangName,
    #[serde(default)]
    words: RawWordLangs,
}

impl Catalog {
    pub fn global() -> &'static Self {
        CATALOG.get_or_init(Self::load)
    }

    fn load() -> Self {
        let raw_makers: Vec<RawMaker> =
            serde_json::from_str(MAKERS_JSON).unwrap_or_else(|_| Vec::new());
        let raw_words: RawWordsFile =
            serde_json::from_str(WORDS_JSON).unwrap_or_else(|_| RawWordsFile {
                themes: Vec::new(),
                from: Vec::new(),
                genres: HashMap::new(),
                genre_names: HashMap::new(),
            });

        let mut makers = Vec::with_capacity(raw_makers.len());
        let mut maker_by_slug = HashMap::with_capacity(raw_makers.len());
        for raw in raw_makers {
            let slug = slug_of(&raw.name);
            let id = format!("maker-{slug}");
            let mut phrases = Vec::new();
            let mut seen = HashSet::new();
            for text in std::iter::once(&raw.name).chain(&raw.also) {
                push_unique_norm(&mut phrases, &mut seen, text);
            }
            let idx = makers.len();
            maker_by_slug.insert(slug.clone(), idx);
            makers.push(MakerDef {
                slug,
                id,
                name: raw.name,
                films: raw.films,
                series: raw.series,
                channels: raw.channels,
                phrases,
            });
        }

        let mut themes = Vec::with_capacity(raw_words.themes.len());
        let mut theme_by_key = HashMap::with_capacity(raw_words.themes.len());
        for raw in raw_words.themes {
            let id = format!("theme-{}", raw.key);
            let phrases = both_languages(&raw.name, &raw.words);
            let idx = themes.len();
            theme_by_key.insert(raw.key.clone(), idx);
            themes.push(ThemeDef {
                key: raw.key,
                id,
                name_nl: raw.name.dutch,
                name_en: raw.name.english,
                keywords: raw.keywords,
                phrases,
            });
        }

        let mut froms = Vec::with_capacity(raw_words.from.len());
        let mut from_by_code = HashMap::with_capacity(raw_words.from.len());
        for raw in raw_words.from {
            let Some(code_raw) = raw.language.as_deref().or(raw.country.as_deref()) else {
                continue;
            };
            let code = code_raw.to_ascii_lowercase();
            let id = format!("from-{code}");
            let phrases = both_languages(&raw.name, &raw.words);
            let idx = froms.len();
            from_by_code.insert(code.clone(), idx);
            froms.push(FromDef {
                code,
                id,
                language: raw.language,
                country: raw.country,
                name_nl: raw.name.dutch,
                name_en: raw.name.english,
                phrases,
            });
        }

        let all_keys = genre::all_keys();
        let mut genres = Vec::with_capacity(all_keys.len());
        let mut genre_by_key = HashMap::with_capacity(all_keys.len());
        for key in all_keys {
            let id = format!("genre-{key}");
            let mut phrases = Vec::new();
            let mut seen = HashSet::new();
            push_unique_norm(&mut phrases, &mut seen, key);
            if let Some(extra) = raw_words.genres.get(key) {
                for text in extra.dutch.iter().chain(&extra.english) {
                    push_unique_norm(&mut phrases, &mut seen, text);
                }
            }
            let mut by_language = HashMap::new();
            if let Some(names_map) = raw_words.genre_names.get(key) {
                for (lang, label) in names_map {
                    if lang == "nl" || lang == "en" {
                        push_unique_norm(&mut phrases, &mut seen, label);
                    }
                    let norm = NormName::new(label);
                    if !norm.text.is_empty() {
                        by_language.insert(lang.clone(), norm);
                    }
                }
            }
            let idx = genres.len();
            genre_by_key.insert(key, idx);
            genres.push(GenreDef {
                key,
                id,
                phrases,
                by_language,
            });
        }

        Self {
            makers,
            themes,
            froms,
            genres,
            maker_by_slug,
            theme_by_key,
            from_by_code,
            genre_by_key,
        }
    }

    pub fn maker(&self, slug: &str) -> Option<&MakerDef> {
        self.maker_by_slug
            .get(slug)
            .and_then(|&idx| self.makers.get(idx))
    }

    pub fn theme(&self, key: &str) -> Option<&ThemeDef> {
        self.theme_by_key
            .get(key)
            .and_then(|&idx| self.themes.get(idx))
    }

    pub fn from_origin(&self, code: &str) -> Option<&FromDef> {
        self.from_by_code
            .get(code)
            .and_then(|&idx| self.froms.get(idx))
    }

    pub fn genre(&self, key: &str) -> Option<&GenreDef> {
        self.genre_by_key
            .get(key)
            .and_then(|&idx| self.genres.get(idx))
    }
}

fn both_languages(name: &RawLangName, words: &RawWordLangs) -> TwoLanguages {
    let dutch: Vec<&String> = std::iter::once(&name.dutch).chain(&words.dutch).collect();
    let english: Vec<&String> = std::iter::once(&name.english)
        .chain(&words.english)
        .collect();
    TwoLanguages::new(&dutch, &english)
}

fn push_unique_norm(out: &mut Vec<NormName>, seen: &mut HashSet<String>, raw: &str) {
    let norm = NormName::new(raw);
    if !norm.text.is_empty() && seen.insert(norm.text.to_string()) {
        out.push(norm);
    }
}

pub fn slug_of(raw: &str) -> String {
    let folded = normalize_text(raw);
    let mut out = String::with_capacity(folded.len());
    let mut prev_dash = true;
    for letter in folded.chars() {
        if letter.is_ascii_alphanumeric() {
            out.push(letter);
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// Pre-normalised name kept in memory for fast allocation-free matching.
#[derive(Debug, Clone)]
pub struct NormName {
    /// Space-separated normalised lowercase words.
    pub text: Box<str>,
    /// Joined without spaces (no leading article, non-leading Roman II..XIII turned into digits).
    pub joined: Box<str>,
    /// Bitmask of ASCII letters `'a'..='z'` appearing anywhere in `text`.
    pub mask: u32,
}

impl NormName {
    pub fn new(raw: &str) -> Self {
        let text = normalize_text(raw);
        let words: Vec<&str> = text.split(' ').filter(|part| !part.is_empty()).collect();
        let after_art = strip_leading_article(&words).unwrap_or(&words);
        let joined = join_words(after_art);
        let mask = ascii_letter_mask(&text);
        Self {
            text: text.into_boxed_str(),
            joined: joined.into_boxed_str(),
            mask,
        }
    }

    /// Approximate heap bytes owned by this name.
    pub fn heap_bytes(&self) -> usize {
        self.text.len() + self.joined.len()
    }
}

/// Compact in-memory title record for fast search.
#[derive(Debug, Clone)]
pub struct TitleEntry {
    pub kind: Kind,
    pub tmdb_id: u64,
    pub year: Option<u16>,
    pub votes: u32,
    pub popularity: f64,
    pub genre_ids: Box<[u16]>,
    pub original_language: Option<[u8; 2]>,
    pub names: Box<[NormName]>,
}

impl TitleEntry {
    pub fn title_id(&self) -> TitleId {
        TitleId::tmdb(self.kind, self.tmdb_id)
    }

    pub fn heap_bytes(&self) -> usize {
        self.genre_ids.len() * std::mem::size_of::<u16>()
            + self.names.len() * std::mem::size_of::<NormName>()
            + self.names.iter().map(NormName::heap_bytes).sum::<usize>()
    }
}

/// Compact in-memory person record.
#[derive(Debug, Clone)]
pub struct PersonEntry {
    pub id: u64,
    pub name: Box<str>,
    pub norm: NormName,
    pub popularity: f64,
    pub known_for_votes: u32,
}

impl PersonEntry {
    pub fn heap_bytes(&self) -> usize {
        self.name.len() + self.norm.heap_bytes()
    }
}

/// Compact in-memory film series (TMDB collection) record.
#[derive(Debug, Clone)]
pub struct CollectionEntry {
    pub id: u64,
    pub name: Box<str>,
    pub norm: NormName,
    /// `None` when not yet checked against `/collection/{id}`; `Some(n)` once known.
    pub part_count: Option<u16>,
    /// Highest known vote count among titles in this collection (for ordering within collections).
    pub fame_votes: u32,
}

impl CollectionEntry {
    pub fn heap_bytes(&self) -> usize {
        self.name.len() + self.norm.heap_bytes()
    }
}

/// Snapshot of everything held in memory for instant search.
#[derive(Debug, Default)]
pub struct IndexData {
    pub titles: Vec<TitleEntry>,
    pub people: Vec<PersonEntry>,
    pub collections: Vec<CollectionEntry>,
}

impl IndexData {
    pub fn is_empty(&self) -> bool {
        self.titles.is_empty() && self.people.is_empty() && self.collections.is_empty()
    }

    pub fn person_name(&self, id: u64) -> Option<&str> {
        self.people
            .iter()
            .find(|person| person.id == id)
            .map(|person| person.name.as_ref())
    }

    pub fn collection_name(&self, id: u64) -> Option<&str> {
        self.collections
            .iter()
            .find(|col| col.id == id)
            .map(|col| col.name.as_ref())
    }

    /// Approximate total RAM usage in bytes (struct storage + heap allocations).
    pub fn approx_memory_bytes(&self) -> usize {
        let title_stack = self.titles.capacity() * std::mem::size_of::<TitleEntry>();
        let title_heap: usize = self.titles.iter().map(TitleEntry::heap_bytes).sum();
        let person_stack = self.people.capacity() * std::mem::size_of::<PersonEntry>();
        let person_heap: usize = self.people.iter().map(PersonEntry::heap_bytes).sum();
        let col_stack = self.collections.capacity() * std::mem::size_of::<CollectionEntry>();
        let col_heap: usize = self
            .collections
            .iter()
            .map(CollectionEntry::heap_bytes)
            .sum();
        title_stack + title_heap + person_stack + person_heap + col_stack + col_heap
    }
}

/// Extra title candidate coming from `/search/multi` or household-local cache.
#[derive(Debug, Clone)]
pub struct ExtraTitle {
    pub id: TitleId,
    pub year: Option<u16>,
    pub votes: u32,
    pub names: Vec<String>,
    /// Original rank order from TMDB `/search/multi` when this title should stay even if its name
    /// did not directly match the typed text (e.g. alias or person `known_for`).
    pub tmdb_order: Option<usize>,
}

/// One scored title match.
#[derive(Debug, Clone, PartialEq)]
pub struct TitleMatch {
    pub id: TitleId,
    pub fit: f64,
    pub score: f64,
    pub votes: u32,
    pub mistakes: usize,
    pub year_matched: bool,
    pub tmdb_fallback: Option<usize>,
}

/// Kind of word chip, in tie-break order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WordKind {
    Maker = 0,
    Genre = 1,
    Theme = 2,
    From = 3,
    Films = 4,
    Person = 5,
}

/// Parsed word identifier from `word=...` or internal lookup.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum WordId {
    Maker(String),
    Genre(&'static str),
    Theme(String),
    From(String),
    Films(u64),
    Person(u64),
}

impl WordId {
    pub fn id_string(&self) -> String {
        match self {
            Self::Maker(slug) => format!("maker-{slug}"),
            Self::Genre(key) => format!("genre-{key}"),
            Self::Theme(key) => format!("theme-{key}"),
            Self::From(code) => format!("from-{code}"),
            Self::Films(num) => format!("films-{num}"),
            Self::Person(num) => format!("person-{num}"),
        }
    }

    pub const fn kind(&self) -> WordKind {
        match self {
            Self::Maker(_) => WordKind::Maker,
            Self::Genre(_) => WordKind::Genre,
            Self::Theme(_) => WordKind::Theme,
            Self::From(_) => WordKind::From,
            Self::Films(_) => WordKind::Films,
            Self::Person(_) => WordKind::Person,
        }
    }
}

/// Result of parsing a client-supplied `word=` parameter.
#[derive(Debug, PartialEq, Eq)]
pub enum ParseWordError {
    Malformed,
    Unknown,
}

/// Validates and parses `word=ID` (or `+`-joined ids). Malformed syntax returns `Malformed` (400);
/// valid syntax referencing a static maker/genre/theme/from that does not exist returns `Unknown` (404).
pub fn parse_word_query(raw: &str) -> Result<Vec<WordId>, ParseWordError> {
    if raw.is_empty()
        || raw.len() > WORD_QUERY_MAX_LEN
        || raw.bytes().any(|byte| byte <= b' ' || byte == 0x7f)
    {
        return Err(ParseWordError::Malformed);
    }
    let catalog = Catalog::global();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for part in raw.split('+') {
        if part.is_empty() || out.len() >= WORD_QUERY_MAX_PARTS {
            return Err(ParseWordError::Malformed);
        }
        let word = parse_single_word_id(part, catalog)?;
        if !seen.insert(word.clone()) {
            return Err(ParseWordError::Malformed);
        }
        out.push(word);
    }
    if out.is_empty() {
        return Err(ParseWordError::Malformed);
    }
    Ok(out)
}

fn parse_single_word_id(part: &str, catalog: &Catalog) -> Result<WordId, ParseWordError> {
    let (prefix, rest) = part.split_once('-').ok_or(ParseWordError::Malformed)?;
    if rest.is_empty() {
        return Err(ParseWordError::Malformed);
    }
    match prefix {
        "maker" => {
            if !is_slug(rest) {
                return Err(ParseWordError::Malformed);
            }
            if catalog.maker(rest).is_some() {
                Ok(WordId::Maker(rest.to_owned()))
            } else {
                Err(ParseWordError::Unknown)
            }
        }
        "genre" => {
            if !is_slug(rest) {
                return Err(ParseWordError::Malformed);
            }
            if let Some(key) = genre::known(rest) {
                Ok(WordId::Genre(key))
            } else {
                Err(ParseWordError::Unknown)
            }
        }
        "theme" => {
            if !is_slug(rest) {
                return Err(ParseWordError::Malformed);
            }
            if catalog.theme(rest).is_some() {
                Ok(WordId::Theme(rest.to_owned()))
            } else {
                Err(ParseWordError::Unknown)
            }
        }
        "from" => {
            if rest.len() != 2 || !rest.bytes().all(|byte| byte.is_ascii_lowercase()) {
                return Err(ParseWordError::Malformed);
            }
            if catalog.from_origin(rest).is_some() {
                Ok(WordId::From(rest.to_owned()))
            } else {
                Err(ParseWordError::Unknown)
            }
        }
        "films" => {
            let num = parse_positive_u64(rest).ok_or(ParseWordError::Malformed)?;
            Ok(WordId::Films(num))
        }
        "person" => {
            let num = parse_positive_u64(rest).ok_or(ParseWordError::Malformed)?;
            Ok(WordId::Person(num))
        }
        _ => Err(ParseWordError::Malformed),
    }
}

fn is_slug(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 48
        && !text.starts_with('-')
        && !text.ends_with('-')
        && !text.contains("--")
        && text
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn parse_positive_u64(text: &str) -> Option<u64> {
    if text.is_empty()
        || text.len() > 10
        || text.starts_with('0')
        || !text.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    text.parse().ok()
}

/// Wire shape of a word chip (both in top-level `words` and in `search_word` row `name.words`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WordChip {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub genre: Option<String>,
}

impl WordChip {
    pub fn named(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: Some(name.into()),
            genre: None,
        }
    }

    pub fn genre(key: &str) -> Self {
        Self {
            id: format!("genre-{key}"),
            name: None,
            genre: Some(key.to_owned()),
        }
    }
}

/// Builds the wire `WordChip` for `word_id` in the profile's language (Dutch or English).
pub fn chip_for(
    word_id: &WordId,
    language: &str,
    index: &IndexData,
    fallback_name: Option<&str>,
) -> Option<WordChip> {
    let catalog = Catalog::global();
    let is_nl = language == "nl";
    match word_id {
        WordId::Maker(slug) => {
            let def = catalog.maker(slug)?;
            Some(WordChip::named(&def.id, &def.name))
        }
        WordId::Genre(key) => Some(WordChip::genre(key)),
        WordId::Theme(key) => {
            let def = catalog.theme(key)?;
            let label = if is_nl { &def.name_nl } else { &def.name_en };
            Some(WordChip::named(&def.id, label))
        }
        WordId::From(code) => {
            let def = catalog.from_origin(code)?;
            let label = if is_nl { &def.name_nl } else { &def.name_en };
            Some(WordChip::named(&def.id, label))
        }
        WordId::Films(num) => {
            let label = index.collection_name(*num).or(fallback_name)?;
            Some(WordChip::named(format!("films-{num}"), label))
        }
        WordId::Person(num) => {
            let label = index.person_name(*num).or(fallback_name)?;
            Some(WordChip::named(format!("person-{num}"), label))
        }
    }
}

/// Ordering modifier parsed from a sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortOrder {
    #[default]
    Default,
    Newest,
    Best,
}

/// A matched word suggestion.
#[derive(Debug, Clone, PartialEq)]
pub struct WordMatch {
    pub id: WordId,
    pub chip: WordChip,
    pub is_whole: bool,
    pub fit: f64,
    pub mistakes: usize,
    fame: f64,
}

/// An understood sentence of one or more known words plus optional kind/order modifiers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sentence {
    pub words: Vec<WordId>,
    pub chips: Vec<WordChip>,
    pub kind: Option<Kind>,
    pub order: SortOrder,
}

impl Sentence {
    pub fn row_id(&self) -> String {
        let joined = self
            .words
            .iter()
            .map(WordId::id_string)
            .collect::<Vec<_>>()
            .join("+");
        format!("word-{joined}")
    }
}

/// Pure row plan: strong title beats word row; otherwise whole word or sentence comes first,
/// and a second word row is added when fewer than 9 title results match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchPlan {
    pub words: Vec<WordChip>,
    pub primary_word: Option<Sentence>,
    pub word_first: bool,
    pub include_word_row: bool,
}

/// Complete local evaluation of a typed query against memory + extra titles.
#[derive(Debug, Clone)]
pub struct LocalSearch {
    pub titles: Vec<TitleMatch>,
    pub words: Vec<WordMatch>,
    pub sentence: Option<Sentence>,
    pub plan: SearchPlan,
}

/// Evaluates `query` against `index` and any `extras` (TMDB `/search/multi` + household titles).
pub fn evaluate(
    query: &str,
    language: &str,
    index: &IndexData,
    extras: &[ExtraTitle],
) -> LocalSearch {
    let mut titles = rank_titles(query, index, extras);
    let words = match_words(query, language, index);
    // A whole word spelled right gets no guessed titles beside it: "kerst" is not "eerste".
    if words.iter().any(|word| word.is_whole && word.mistakes == 0) {
        titles.retain(|hit| hit.mistakes == 0);
    }
    let sentence = parse_sentence(query, language, index);
    let plan = plan_rows(&titles, &words, sentence.as_ref());
    LocalSearch {
        titles,
        words,
        sentence,
        plan,
    }
}

/// Chooses row order and which word row to fetch: a strong title match leads, otherwise a
/// whole word or understood sentence leads, and fewer than 9 title matches add a second word row.
pub fn plan_rows(
    titles: &[TitleMatch],
    words: &[WordMatch],
    sentence: Option<&Sentence>,
) -> SearchPlan {
    let strong_title = titles
        .first()
        .is_some_and(|hit| hit.fit >= STRONG_TITLE_FIT && hit.votes >= STRONG_TITLE_VOTES);

    let understood = sentence.cloned().or_else(|| {
        words
            .first()
            .filter(|word| word.is_whole)
            .map(|word| Sentence {
                words: vec![word.id.clone()],
                chips: vec![word.chip.clone()],
                kind: None,
                order: SortOrder::Default,
            })
    });

    let mut chips: Vec<WordChip> = words.iter().map(|word| word.chip.clone()).collect();
    if chips.is_empty()
        && let Some(sent) = &understood
    {
        chips.clone_from(&sent.chips);
    }
    chips.truncate(WORDS_MAX);

    if strong_title {
        // Strong title comes first; optional word row comes second if understood or < 9 results.
        let fallback_word = understood.or_else(|| {
            (titles.len() < SECOND_ROW_RESULTS_BELOW)
                .then(|| words.first())
                .flatten()
                .map(|word| Sentence {
                    words: vec![word.id.clone()],
                    chips: vec![word.chip.clone()],
                    kind: None,
                    order: SortOrder::Default,
                })
        });
        let include = fallback_word.is_some();
        SearchPlan {
            words: chips,
            primary_word: fallback_word,
            word_first: false,
            include_word_row: include,
        }
    } else if let Some(sent) = understood {
        // Whole word or understood sentence comes first, then results.
        SearchPlan {
            words: chips,
            primary_word: Some(sent),
            word_first: true,
            include_word_row: true,
        }
    } else {
        // Results first; if fewer than 9 results and a word matched, first word as second row.
        let second = (titles.len() < SECOND_ROW_RESULTS_BELOW)
            .then(|| words.first())
            .flatten()
            .map(|word| Sentence {
                words: vec![word.id.clone()],
                chips: vec![word.chip.clone()],
                kind: None,
                order: SortOrder::Default,
            });
        let include = second.is_some();
        SearchPlan {
            words: chips,
            primary_word: second,
            word_first: false,
            include_word_row: include,
        }
    }
}

/// Strips trailing `"Collection"` (case-insensitive) from TMDB collection export names.
pub fn clean_collection_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some((head, tail)) = trimmed.rsplit_once(char::is_whitespace)
        && tail.eq_ignore_ascii_case("collection")
        && !head.trim().is_empty()
    {
        return head.trim().to_owned();
    }
    trimmed.to_owned()
}

// Normalisation ---------------------------------------------------------------

/// Normalises text like `chart.rs`: lowercase, no accents, punctuation becomes a single space,
/// `&` becomes a separate token.
pub fn normalize_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut need_space = false;
    for letter in raw.chars() {
        if ('\u{0300}'..='\u{036f}').contains(&letter) {
            continue;
        }
        if letter == '&' {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push('&');
            need_space = true;
            continue;
        }
        if let Some(folded) = fold_latin(letter) {
            if need_space && !out.is_empty() {
                out.push(' ');
            }
            need_space = false;
            out.push_str(folded);
            continue;
        }
        let mut pushed_alnum = false;
        for lower in letter.to_lowercase() {
            if lower.is_alphanumeric() {
                if need_space && !out.is_empty() {
                    out.push(' ');
                }
                need_space = false;
                out.push(lower);
                pushed_alnum = true;
            }
        }
        if !pushed_alnum && !out.is_empty() {
            need_space = true;
        }
    }
    out
}

fn fold_latin(letter: char) -> Option<&'static str> {
    match letter {
        'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'Ā' | 'ā' | 'Ă'
        | 'ă' | 'Ą' | 'ą' => Some("a"),
        'Æ' | 'æ' => Some("ae"),
        'Ç' | 'ç' | 'Ć' | 'ć' | 'Ĉ' | 'ĉ' | 'Ċ' | 'ċ' | 'Č' | 'č' => Some("c"),
        'Ð' | 'ð' | 'Ď' | 'ď' | 'Đ' | 'đ' => Some("d"),
        'È' | 'É' | 'Ê' | 'Ë' | 'è' | 'é' | 'ê' | 'ë' | 'Ē' | 'ē' | 'Ĕ' | 'ĕ' | 'Ė' | 'ė' | 'Ę'
        | 'ę' | 'Ě' | 'ě' => Some("e"),
        'Ĝ' | 'ĝ' | 'Ğ' | 'ğ' | 'Ġ' | 'ġ' | 'Ģ' | 'ģ' => Some("g"),
        'Ĥ' | 'ĥ' | 'Ħ' | 'ħ' => Some("h"),
        'Ì' | 'Í' | 'Î' | 'Ï' | 'ì' | 'í' | 'î' | 'ï' | 'Ĩ' | 'ĩ' | 'Ī' | 'ī' | 'Ĭ' | 'ĭ' | 'Į'
        | 'į' | 'İ' | 'ı' => Some("i"),
        'Ĵ' | 'ĵ' => Some("j"),
        'Ķ' | 'ķ' => Some("k"),
        'Ĺ' | 'ĺ' | 'Ļ' | 'ļ' | 'Ľ' | 'ľ' | 'Ŀ' | 'ŀ' | 'Ł' | 'ł' => Some("l"),
        'Ñ' | 'ñ' | 'Ń' | 'ń' | 'Ņ' | 'ņ' | 'Ň' | 'ň' => Some("n"),
        'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'Ō' | 'ō' | 'Ŏ'
        | 'ŏ' | 'Ő' | 'ő' => Some("o"),
        'Œ' | 'œ' => Some("oe"),
        'Ŕ' | 'ŕ' | 'Ŗ' | 'ŗ' | 'Ř' | 'ř' => Some("r"),
        'Ś' | 'ś' | 'Ŝ' | 'ŝ' | 'Ş' | 'ş' | 'Š' | 'š' | 'Ș' | 'ș' => Some("s"),
        'ß' | 'ẞ' => Some("ss"),
        'Ţ' | 'ţ' | 'Ť' | 'ť' | 'Ŧ' | 'ŧ' | 'Ț' | 'ț' => Some("t"),
        'Þ' | 'þ' => Some("th"),
        'Ù' | 'Ú' | 'Û' | 'Ü' | 'ù' | 'ú' | 'û' | 'ü' | 'Ũ' | 'ũ' | 'Ū' | 'ū' | 'Ŭ' | 'ŭ' | 'Ů'
        | 'ů' | 'Ű' | 'ű' | 'Ų' | 'ų' => Some("u"),
        'Ŵ' | 'ŵ' => Some("w"),
        'Ý' | 'ý' | 'ÿ' | 'Ŷ' | 'ŷ' | 'Ÿ' => Some("y"),
        'Ź' | 'ź' | 'Ż' | 'ż' | 'Ž' | 'ž' => Some("z"),
        _ => None,
    }
}

fn roman_to_digit(word: &str) -> Option<&'static str> {
    match word {
        "ii" => Some("2"),
        "iii" => Some("3"),
        "iv" => Some("4"),
        "v" => Some("5"),
        "vi" => Some("6"),
        "vii" => Some("7"),
        "viii" => Some("8"),
        "ix" => Some("9"),
        "x" => Some("10"),
        "xi" => Some("11"),
        "xii" => Some("12"),
        "xiii" => Some("13"),
        _ => None,
    }
}

fn is_conjunction(word: &str) -> bool {
    matches!(word, "&" | "and" | "en")
}

fn is_article(word: &str) -> bool {
    ARTICLES.contains(&word)
}

fn strip_leading_article<'a>(words: &'a [&'a str]) -> Option<&'a [&'a str]> {
    let first = *words.first()?;
    (words.len() > 1 && is_article(first)).then(|| words.get(1..).unwrap_or(&[]))
}

fn join_words(words: &[&str]) -> String {
    let mut out = String::new();
    for (idx, word) in words.iter().enumerate() {
        if is_conjunction(word) {
            out.push_str("and");
        } else if idx > 0
            && let Some(digit) = roman_to_digit(word)
        {
            out.push_str(digit);
        } else {
            out.push_str(word);
        }
    }
    out
}

fn ascii_letter_mask(text: &str) -> u32 {
    let mut mask = 0_u32;
    for byte in text.bytes() {
        if byte.is_ascii_lowercase() {
            mask |= 1_u32 << (byte - b'a');
        }
    }
    mask
}

fn ascii_letter_mask_prefix(text: &str, max_chars: usize) -> u32 {
    let mut mask = 0_u32;
    for letter in text.chars().take(max_chars) {
        if letter.is_ascii_lowercase() {
            mask |= 1_u32 << (letter as u8 - b'a');
        }
    }
    mask
}

fn is_special_token(word: &str) -> bool {
    is_conjunction(word)
        || roman_to_digit(word).is_some()
        || matches!(
            word,
            "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "10" | "11" | "12" | "13"
        )
}

pub const fn max_mistakes(char_len: usize) -> usize {
    match char_len {
        0..=3 => 0,
        4..=6 => 1,
        _ => 2,
    }
}

// Damerau-Levenshtein ---------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WordDist {
    mistakes: usize,
    is_whole_word: bool,
}

fn words_equal_special(query_word: &str, name_word: &str) -> bool {
    if query_word == name_word {
        return true;
    }
    if is_conjunction(query_word) && is_conjunction(name_word) {
        return true;
    }
    let left = roman_to_digit(query_word).unwrap_or(query_word);
    let right = roman_to_digit(name_word).unwrap_or(name_word);
    left == right
}

/// Damerau-Levenshtein (optimal string alignment: adjacent swap = 1) between `typed` and `target`,
/// capped at `max_err`. When `allow_prefix` is true, also considers any prefix of `target`.
fn word_distance(typed: &str, target: &str, allow_prefix: bool) -> Option<WordDist> {
    if words_equal_special(typed, target) {
        return Some(WordDist {
            mistakes: 0,
            is_whole_word: true,
        });
    }
    if allow_prefix && target.starts_with(typed) {
        return Some(WordDist {
            mistakes: 0,
            is_whole_word: false,
        });
    }
    let typed_len = typed.chars().count();
    let max_err = max_mistakes(typed_len);
    if max_err == 0 {
        return None;
    }
    let target_len = target.chars().count();
    if allow_prefix {
        if target_len + max_err < typed_len {
            return None;
        }
    } else if typed_len.abs_diff(target_len) > max_err {
        return None;
    }
    // Fast per-word letter-mask reject before building the DP table.
    let typed_mask = ascii_letter_mask(typed);
    let target_mask = if allow_prefix {
        ascii_letter_mask_prefix(target, typed_len + max_err)
    } else {
        ascii_letter_mask(target)
    };
    if (typed_mask & !target_mask).count_ones() as usize > max_err {
        return None;
    }
    if typed_len > MAX_WORD_CHARS_STACK || target_len > MAX_WORD_CHARS_STACK {
        return word_distance_alloc(typed, target, max_err, allow_prefix);
    }

    let mut left = ['\0'; MAX_WORD_CHARS_STACK];
    let mut right = ['\0'; MAX_WORD_CHARS_STACK];
    for (dst, letter) in left.iter_mut().zip(typed.chars()) {
        *dst = letter;
    }
    let cols_max = if allow_prefix {
        target_len.min(typed_len + max_err)
    } else {
        target_len
    };
    for (dst, letter) in right.iter_mut().zip(target.chars().take(cols_max)) {
        *dst = letter;
    }

    let mut prev2 = [0_u8; MAX_WORD_CHARS_STACK + 1];
    let mut prev1 = [0_u8; MAX_WORD_CHARS_STACK + 1];
    let mut curr = [0_u8; MAX_WORD_CHARS_STACK + 1];

    for (col, slot) in prev1.iter_mut().take(cols_max + 1).enumerate() {
        *slot = u8::try_from(col).unwrap_or(u8::MAX);
    }

    for row in 1..=typed_len {
        let &left_cur = left.get(row - 1)?;
        if let Some(first) = curr.first_mut() {
            *first = u8::try_from(row).unwrap_or(u8::MAX);
        }
        let mut row_min = u8::MAX;
        for col in 1..=cols_max {
            let Some(&right_cur) = right.get(col - 1) else {
                break;
            };
            let cost = u8::from(left_cur != right_cur);
            let del = prev1.get(col).copied().unwrap_or(u8::MAX).saturating_add(1);
            let ins = curr
                .get(col - 1)
                .copied()
                .unwrap_or(u8::MAX)
                .saturating_add(1);
            let sub = prev1
                .get(col - 1)
                .copied()
                .unwrap_or(u8::MAX)
                .saturating_add(cost);
            let mut best = del.min(ins).min(sub);
            if row > 1
                && col > 1
                && left.get(row - 2).copied() == Some(right_cur)
                && right.get(col - 2).copied() == Some(left_cur)
            {
                let swap = prev2
                    .get(col - 2)
                    .copied()
                    .unwrap_or(u8::MAX)
                    .saturating_add(1);
                best = best.min(swap);
            }
            if let Some(cell) = curr.get_mut(col) {
                *cell = best;
            }
            row_min = row_min.min(best);
        }
        if usize::from(row_min) > max_err {
            return None;
        }
        prev2 = prev1;
        prev1 = curr;
    }

    let whole = (cols_max == target_len)
        .then(|| prev1.get(target_len).copied().map(usize::from))
        .flatten()
        .filter(|&dist| dist <= max_err);

    if !allow_prefix {
        return whole.map(|mistakes| WordDist {
            mistakes,
            is_whole_word: true,
        });
    }

    let mut best_prefix = usize::MAX;
    for col in 1..cols_max.min(target_len) {
        if let Some(&val) = prev1.get(col) {
            best_prefix = best_prefix.min(usize::from(val));
        }
    }
    if cols_max < target_len
        && let Some(&val) = prev1.get(cols_max)
    {
        best_prefix = best_prefix.min(usize::from(val));
    }

    match (whole, (best_prefix <= max_err).then_some(best_prefix)) {
        (Some(whole_err), Some(pref_err)) => {
            // Prefer whole-word match when it scores at least as well (whole base 1.00 vs prefix 0.90).
            if whole_err <= pref_err + 1 {
                Some(WordDist {
                    mistakes: whole_err,
                    is_whole_word: true,
                })
            } else {
                Some(WordDist {
                    mistakes: pref_err,
                    is_whole_word: false,
                })
            }
        }
        (Some(whole_err), None) => Some(WordDist {
            mistakes: whole_err,
            is_whole_word: true,
        }),
        (None, Some(pref_err)) => Some(WordDist {
            mistakes: pref_err,
            is_whole_word: false,
        }),
        (None, None) => None,
    }
}

fn word_distance_alloc(
    typed: &str,
    target: &str,
    max_err: usize,
    allow_prefix: bool,
) -> Option<WordDist> {
    let left: Vec<char> = typed.chars().collect();
    let cols_max = if allow_prefix {
        target.chars().count().min(left.len() + max_err)
    } else {
        target.chars().count()
    };
    let right: Vec<char> = target.chars().take(cols_max).collect();
    let target_len = target.chars().count();
    let mut prev2 = vec![0_usize; cols_max + 1];
    let mut prev1: Vec<usize> = (0..=cols_max).collect();
    let mut curr = vec![0_usize; cols_max + 1];

    for row in 1..=left.len() {
        let &left_cur = left.get(row - 1)?;
        if let Some(first) = curr.first_mut() {
            *first = row;
        }
        let mut row_min = usize::MAX;
        for col in 1..=cols_max {
            let Some(&right_cur) = right.get(col - 1) else {
                break;
            };
            let cost = usize::from(left_cur != right_cur);
            let del = prev1
                .get(col)
                .copied()
                .unwrap_or(usize::MAX)
                .saturating_add(1);
            let ins = curr
                .get(col - 1)
                .copied()
                .unwrap_or(usize::MAX)
                .saturating_add(1);
            let sub = prev1
                .get(col - 1)
                .copied()
                .unwrap_or(usize::MAX)
                .saturating_add(cost);
            let mut best = del.min(ins).min(sub);
            if row > 1
                && col > 1
                && left.get(row - 2).copied() == Some(right_cur)
                && right.get(col - 2).copied() == Some(left_cur)
            {
                let swap = prev2
                    .get(col - 2)
                    .copied()
                    .unwrap_or(usize::MAX)
                    .saturating_add(1);
                best = best.min(swap);
            }
            if let Some(cell) = curr.get_mut(col) {
                *cell = best;
            }
            row_min = row_min.min(best);
        }
        if row_min > max_err {
            return None;
        }
        std::mem::swap(&mut prev2, &mut prev1);
        std::mem::swap(&mut prev1, &mut curr);
    }

    let whole = (cols_max == target_len)
        .then(|| prev1.get(target_len).copied())
        .flatten()
        .filter(|&dist| dist <= max_err);

    if !allow_prefix {
        return whole.map(|mistakes| WordDist {
            mistakes,
            is_whole_word: true,
        });
    }
    let best_prefix = prev1
        .iter()
        .skip(1)
        .take(cols_max.min(target_len.saturating_sub(1)))
        .copied()
        .min()
        .unwrap_or(usize::MAX);
    match (whole, (best_prefix <= max_err).then_some(best_prefix)) {
        (Some(whole_err), Some(pref_err)) if whole_err <= pref_err + 1 => Some(WordDist {
            mistakes: whole_err,
            is_whole_word: true,
        }),
        (_, Some(pref_err)) => Some(WordDist {
            mistakes: pref_err,
            is_whole_word: false,
        }),
        (Some(whole_err), None) => Some(WordDist {
            mistakes: whole_err,
            is_whole_word: true,
        }),
        (None, None) => None,
    }
}

// Name fitting ----------------------------------------------------------------

/// How well known a film series is, going by its name alone: the votes of the best known film that is
/// called like it or begins with it ("Toy Story" and "Toy Story 3"). `names` has to be sorted.
pub fn series_votes(names: &[(&str, u32)], series: &str) -> u32 {
    let from = names.partition_point(|(name, _)| *name < series);
    names
        .get(from..)
        .unwrap_or(&[])
        .iter()
        .map_while(|(name, votes)| name.strip_prefix(series).map(|rest| (rest, *votes)))
        .filter(|(rest, _)| rest.is_empty() || rest.starts_with(' '))
        .map(|(_, votes)| votes)
        .max()
        .unwrap_or(0)
}

/// Result of comparing a typed query to one normalised name.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fit {
    pub score: f64,
    pub is_whole: bool,
    pub mistakes: usize,
}

/// Pre-parsed query used across thousands of names without re-allocating.
struct ParsedQuery {
    words: Vec<String>,
    word_masks: Vec<(u32, usize)>,
    joined_full: String,
    joined_no_art: String,
    joined_mask: u32,
    joined_max_err: usize,
    typed_chars: usize,
    allow_fuzzy_joined: bool,
    allow_prefix: bool,
}

impl ParsedQuery {
    fn new(raw: &str, allow_prefix: bool) -> Option<Self> {
        let text = normalize_text(raw);
        let words: Vec<String> = text
            .split(' ')
            .filter(|part| !part.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        if words.is_empty() {
            return None;
        }
        let refs: Vec<&str> = words.iter().map(String::as_str).collect();
        let after_art = strip_leading_article(&refs).unwrap_or(&refs);
        let joined_full = join_words(&refs);
        let joined_no_art = join_words(after_art);
        let typed_chars: usize = words.iter().map(|word| word.chars().count()).sum();
        let word_masks: Vec<(u32, usize)> = words
            .iter()
            .map(|word| {
                if is_special_token(word) {
                    (0, 0)
                } else {
                    (ascii_letter_mask(word), max_mistakes(word.chars().count()))
                }
            })
            .collect();
        let joined_mask = if words.iter().any(|word| is_special_token(word)) {
            0
        } else {
            ascii_letter_mask(&joined_no_art)
        };
        let joined_chars = joined_no_art.chars().count();
        let joined_max_err = max_mistakes(joined_chars);
        let last_len = words.last().map_or(0, |word| word.chars().count());
        let allow_fuzzy_joined = joined_max_err > 0
            && (words.len() == 1
                || (joined_chars >= FUZZY_JOINED_MIN_CHARS
                    && last_len >= FUZZY_JOINED_MIN_LAST_WORD));
        Some(Self {
            words,
            word_masks,
            joined_full,
            joined_no_art,
            joined_mask,
            joined_max_err,
            typed_chars,
            allow_fuzzy_joined,
            allow_prefix,
        })
    }

    fn could_match(&self, name_mask: u32) -> bool {
        let words_possible = self
            .word_masks
            .iter()
            .all(|&(w_mask, err)| (w_mask & !name_mask).count_ones() as usize <= err);
        if words_possible {
            return true;
        }
        if self.allow_fuzzy_joined {
            let miss = (self.joined_mask & !name_mask).count_ones() as usize;
            return miss <= self.joined_max_err;
        }
        false
    }
}

/// Computes how well `query` fits `name` (0.55..=1.00), or `None` below threshold.
pub fn fit_name(query: &str, name: &str) -> Option<Fit> {
    let parsed = ParsedQuery::new(query, true)?;
    let norm = NormName::new(name);
    fit_parsed(&parsed, &norm, false, true)
}

fn fit_parsed(
    query: &ParsedQuery,
    name: &NormName,
    from_any_word_short: bool,
    allow_article_strip: bool,
) -> Option<Fit> {
    if name.text.is_empty() || !query.could_match(name.mask) {
        return None;
    }

    let mut q_buf = [""; 16];
    let mut q_len = 0_usize;
    for word in &query.words {
        if let Some(slot) = q_buf.get_mut(q_len) {
            *slot = word.as_str();
            q_len += 1;
        }
    }
    let q_words = q_buf.get(..q_len).unwrap_or(&[]);

    let mut n_buf = [""; 24];
    let mut n_len = 0_usize;
    for word in name.text.split(' ') {
        if !word.is_empty()
            && let Some(slot) = n_buf.get_mut(n_len)
        {
            *slot = word;
            n_len += 1;
        }
    }
    let n_words = n_buf.get(..n_len).unwrap_or(&[]);
    if q_words.is_empty() || n_words.is_empty() {
        return None;
    }

    let short_only_prefix = query.typed_chars <= SHORT_QUERY_CHARS && !from_any_word_short;
    let q_no_art = allow_article_strip
        .then(|| strip_leading_article(q_words))
        .flatten();
    let n_no_art = allow_article_strip
        .then(|| strip_leading_article(n_words))
        .flatten();

    let mut best: Option<Fit> = None;

    if let Some(fit) = match_word_slices(
        q_words,
        n_words,
        FIT_WHOLE,
        short_only_prefix,
        query.allow_prefix,
    ) {
        keep_better_fit(&mut best, fit);
    }
    // Stripped-article variants can only improve whole/begins-with (never later-word/any-order).
    if let Some(stripped) = n_no_art
        && let Some(fit) = match_word_slices(
            q_words,
            stripped,
            FIT_WHOLE_ARTICLE,
            true,
            query.allow_prefix,
        )
    {
        keep_better_fit(&mut best, fit);
    }
    if let Some(stripped) = q_no_art {
        if let Some(fit) = match_word_slices(
            stripped,
            n_words,
            FIT_WHOLE_ARTICLE,
            short_only_prefix,
            query.allow_prefix,
        ) {
            keep_better_fit(&mut best, fit);
        }
        if let Some(name_stripped) = n_no_art
            && let Some(fit) = match_word_slices(
                stripped,
                name_stripped,
                FIT_WHOLE_ARTICLE,
                true,
                query.allow_prefix,
            )
        {
            keep_better_fit(&mut best, fit);
        }
    }

    // Joined matching: "spiderman" == "Spider-Man", "starwars" == "Star Wars", "soldaat fan oranje".
    if allow_article_strip || n_words.len() >= 2 || query.words.len() == 1 {
        let article_diff = q_no_art.is_some() != n_no_art.is_some();
        let joined_whole_base = if article_diff {
            FIT_WHOLE_ARTICLE
        } else {
            FIT_WHOLE
        };
        if let Some(fit) = match_joined(
            query,
            name,
            n_words,
            joined_whole_base,
            short_only_prefix,
            allow_article_strip,
        ) {
            keep_better_fit(&mut best, fit);
        }
    }

    best
}

fn is_better_fit(candidate: Fit, current: Option<Fit>) -> bool {
    let Some(cur) = current else {
        return true;
    };
    if (candidate.score - cur.score).abs() > 1e-9 {
        return candidate.score > cur.score;
    }
    if candidate.is_whole != cur.is_whole {
        return candidate.is_whole;
    }
    candidate.mistakes < cur.mistakes
}

fn score_of(base: f64, mistakes: usize) -> f64 {
    (base - MISTAKE_PENALTY * (mistakes as f64)).clamp(0.0, 1.0)
}

fn keep_better_fit(best: &mut Option<Fit>, candidate: Fit) {
    if candidate.score >= FIT_MIN && is_better_fit(candidate, *best) {
        *best = Some(candidate);
    }
}

fn match_word_slices(
    q_words: &[&str],
    n_words: &[&str],
    whole_base: f64,
    short_only_prefix: bool,
    allow_prefix: bool,
) -> Option<Fit> {
    let q_len = q_words.len();
    let n_len = n_words.len();
    if q_len == 0 || n_len == 0 {
        return None;
    }

    let mut best: Option<Fit> = None;

    // 1. Whole name or begins-with from word 0.
    if q_len <= n_len {
        let mut total_err = 0_usize;
        let mut ok = true;
        let mut last_whole = true;
        for idx in 0..q_len {
            let is_last = idx + 1 == q_len;
            let (Some(&q_word), Some(&n_word)) = (q_words.get(idx), n_words.get(idx)) else {
                ok = false;
                break;
            };
            let Some(dist) = word_distance(q_word, n_word, is_last && allow_prefix) else {
                ok = false;
                break;
            };
            total_err += dist.mistakes;
            if is_last {
                last_whole = dist.is_whole_word;
            }
        }
        if ok {
            let is_whole = q_len == n_len && last_whole;
            let base = if is_whole { whole_base } else { FIT_BEGINS };
            keep_better_fit(
                &mut best,
                Fit {
                    score: score_of(base, total_err),
                    is_whole,
                    mistakes: total_err,
                },
            );
        }
    }

    if short_only_prefix || q_len > n_len {
        return best;
    }

    // 2. All typed words in order from a later word on (or non-contiguous in order).
    if let Some(err) = match_in_order(q_words, n_words, allow_prefix) {
        keep_better_fit(
            &mut best,
            Fit {
                score: score_of(FIT_IN_ORDER, err),
                is_whole: false,
                mistakes: err,
            },
        );
    }

    // 3. All typed words in another order (distinct target words).
    if q_len >= 2
        && best.is_none_or(|cur| cur.score < FIT_OTHER_ORDER)
        && let Some(err) = match_any_order(q_words, n_words, allow_prefix)
    {
        keep_better_fit(
            &mut best,
            Fit {
                score: score_of(FIT_OTHER_ORDER, err),
                is_whole: false,
                mistakes: err,
            },
        );
    }

    best
}

fn match_in_order(q_words: &[&str], n_words: &[&str], allow_prefix: bool) -> Option<usize> {
    let q_len = q_words.len();
    let n_len = n_words.len();
    if q_len > n_len {
        return None;
    }
    in_order_min(q_words, n_words, 0, 0, allow_prefix, 0, usize::MAX)
}

fn in_order_min(
    q_words: &[&str],
    n_words: &[&str],
    q_idx: usize,
    n_idx: usize,
    allow_prefix: bool,
    acc: usize,
    limit: usize,
) -> Option<usize> {
    if acc >= limit {
        return None;
    }
    let Some(&q_word) = q_words.get(q_idx) else {
        return Some(acc);
    };
    let rem_q = q_words.len() - q_idx;
    if n_idx + rem_q > n_words.len() {
        return None;
    }
    let is_last = rem_q == 1;
    let mut best = limit;
    let max_n = n_words.len() - rem_q;
    for pos in n_idx..=max_n {
        let Some(&n_word) = n_words.get(pos) else {
            break;
        };
        let Some(dist) = word_distance(q_word, n_word, is_last && allow_prefix) else {
            continue;
        };
        if let Some(found) = in_order_min(
            q_words,
            n_words,
            q_idx + 1,
            pos + 1,
            allow_prefix,
            acc + dist.mistakes,
            best,
        ) {
            best = best.min(found);
        }
    }
    (best < limit).then_some(best)
}

type AnyOrderTable = [[(usize, usize); 8]; 8];

fn match_any_order(q_words: &[&str], n_words: &[&str], allow_prefix: bool) -> Option<usize> {
    if q_words.len() > n_words.len() || q_words.len() > 8 || n_words.len() > 32 {
        return None;
    }
    let mut counts = [0_usize; 8];
    let mut table: AnyOrderTable = [[(0_usize, 0_usize); 8]; 8];
    for (q_idx, &q_word) in q_words.iter().enumerate() {
        let is_last = q_idx + 1 == q_words.len();
        let row = table.get_mut(q_idx)?;
        let mut len = 0_usize;
        for (n_idx, &n_word) in n_words.iter().enumerate() {
            if let Some(dist) = word_distance(q_word, n_word, is_last && allow_prefix)
                && let Some(slot) = row.get_mut(len)
            {
                *slot = (n_idx, dist.mistakes);
                len += 1;
                if len == row.len() {
                    break;
                }
            }
        }
        if len == 0 {
            return None;
        }
        if let Some(slice) = row.get_mut(..len) {
            slice.sort_by_key(|&(_, err)| err);
        }
        if let Some(count_slot) = counts.get_mut(q_idx) {
            *count_slot = len;
        }
    }
    any_order_min(&table, &counts, q_words.len(), 0, 0_u32, 0, usize::MAX)
}

fn any_order_min(
    table: &AnyOrderTable,
    counts: &[usize; 8],
    q_len: usize,
    depth: usize,
    used_mask: u32,
    acc: usize,
    limit: usize,
) -> Option<usize> {
    if acc >= limit {
        return None;
    }
    if depth >= q_len {
        return Some(acc);
    }
    let len = counts.get(depth).copied().unwrap_or(0);
    let choices = table.get(depth)?.get(..len)?;
    let mut best = limit;
    for &(n_idx, err) in choices {
        let bit = 1_u32 << n_idx;
        if used_mask & bit != 0 {
            continue;
        }
        if let Some(found) = any_order_min(
            table,
            counts,
            q_len,
            depth + 1,
            used_mask | bit,
            acc + err,
            best,
        ) {
            best = best.min(found);
        }
    }
    (best < limit).then_some(best)
}

fn match_joined(
    query: &ParsedQuery,
    name: &NormName,
    n_words: &[&str],
    whole_base: f64,
    short_only_prefix: bool,
    allow_article_strip: bool,
) -> Option<Fit> {
    let q_joined = if allow_article_strip {
        query.joined_no_art.as_str()
    } else {
        query.joined_full.as_str()
    };
    let n_joined = name.joined.as_ref();
    if q_joined.is_empty() || n_joined.is_empty() {
        return None;
    }
    let mut best: Option<Fit> = None;

    // Exact joined match or exact joined prefix (zero mistakes).
    if q_joined == n_joined || query.joined_full == n_joined {
        keep_better_fit(
            &mut best,
            Fit {
                score: whole_base,
                is_whole: true,
                mistakes: 0,
            },
        );
    } else if query.allow_prefix
        && (n_joined.starts_with(q_joined) || n_joined.starts_with(query.joined_full.as_str()))
    {
        keep_better_fit(
            &mut best,
            Fit {
                score: FIT_BEGINS,
                is_whole: false,
                mistakes: 0,
            },
        );
    }

    // Joined match from a later word on (e.g. "spiderman" in "The Amazing Spider-Man").
    if !short_only_prefix && query.words.len() == 1 && n_words.len() >= 2 && best.is_none() {
        for start in 1..n_words.len() {
            let mut joined = String::new();
            for &word in n_words.get(start..).unwrap_or(&[]) {
                joined.push_str(word);
                if joined == q_joined || (query.allow_prefix && joined.starts_with(q_joined)) {
                    keep_better_fit(
                        &mut best,
                        Fit {
                            score: FIT_IN_ORDER,
                            is_whole: false,
                            mistakes: 0,
                        },
                    );
                    break;
                }
                if joined.len() > q_joined.len() + 2 {
                    break;
                }
            }
        }
    }

    // Fuzzy joined match (e.g. "spidermn" -> "Spider-Man", "soldaat fan oranje" -> "Soldaat van Oranje").
    if query.allow_fuzzy_joined {
        let q_len = q_joined.chars().count();
        let max_err = query.joined_max_err;
        // Fast prefix letter-mask filter before running DP on long joined titles.
        let prefix_len = if query.allow_prefix {
            q_len + max_err
        } else {
            usize::MAX
        };
        let mut target_prefix_mask = 0_u32;
        for letter in n_joined.chars().take(prefix_len) {
            if letter.is_ascii_lowercase() {
                target_prefix_mask |= 1_u32 << (letter as u8 - b'a');
            }
        }
        let miss = (query.joined_mask & !target_prefix_mask).count_ones() as usize;
        if miss <= max_err
            && let Some(dist) = word_distance(q_joined, n_joined, query.allow_prefix)
        {
            let base = if dist.is_whole_word {
                whole_base
            } else {
                FIT_BEGINS
            };
            keep_better_fit(
                &mut best,
                Fit {
                    score: score_of(base, dist.mistakes),
                    is_whole: dist.is_whole_word,
                    mistakes: dist.mistakes,
                },
            );
        }
    }

    best
}

// Title ranking ---------------------------------------------------------------

fn fame_score(votes: u32) -> f64 {
    ((1.0 + f64::from(votes)).ln() / (1.0 + FAME_VOTES_CAP).ln()).min(1.0)
}

pub fn combined_score(fit: f64, votes: u32) -> f64 {
    FIT_WEIGHT * fit + FAME_WEIGHT * fame_score(votes)
}

fn split_trailing_year(raw: &str) -> Option<(String, u16)> {
    let text = normalize_text(raw);
    let words: Vec<&str> = text.split(' ').filter(|part| !part.is_empty()).collect();
    if words.len() < 2 {
        return None;
    }
    let last = *words.last()?;
    if last.len() != 4 || !last.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let year: u16 = last.parse().ok()?;
    if !(YEAR_MIN..=YEAR_MAX).contains(&year) {
        return None;
    }
    let head = words.get(..words.len() - 1)?.join(" ");
    Some((head, year))
}

fn strip_leading_small_words(raw: &str) -> Option<String> {
    let text = normalize_text(raw);
    let words: Vec<&str> = text.split(' ').filter(|part| !part.is_empty()).collect();
    let mut pos = 0;
    let mut dropped_non_article = false;
    while let Some(&word) = words.get(pos) {
        let is_small = is_small_word(word)
            || (word == ENGLISH_SHOW && words.get(pos + 1).copied() == Some(ENGLISH_ME));
        if !is_small {
            break;
        }
        if !is_article(word) {
            dropped_non_article = true;
        }
        pos += 1;
    }
    if pos == 0 || !dropped_non_article || pos >= words.len() {
        return None;
    }
    Some(words.get(pos..).unwrap_or(&[]).join(" "))
}

/// Scores and orders all matching titles from `index` and `extras`.
pub fn rank_titles(query: &str, index: &IndexData, extras: &[ExtraTitle]) -> Vec<TitleMatch> {
    let Some(full_parsed) = ParsedQuery::new(query, true) else {
        return Vec::new();
    };
    let stripped_parsed =
        strip_leading_small_words(query).and_then(|rest| ParsedQuery::new(&rest, true));
    let trailing_year = split_trailing_year(query)
        .and_then(|(base, year)| ParsedQuery::new(&base, true).map(|parsed| (parsed, year)));

    // Build pre-normalised names for extras once (usually <= 30 items).
    let extra_norms: Vec<Vec<NormName>> = extras
        .iter()
        .map(|extra| {
            extra
                .names
                .iter()
                .map(|name| NormName::new(name))
                .filter(|norm| !norm.text.is_empty())
                .collect()
        })
        .collect();

    // Check if the trailing year is actually part of a title name (e.g. "blade runner 2049").
    let year_in_some_name = if trailing_year.is_some() {
        let in_index = index.titles.iter().any(|entry| {
            entry
                .names
                .iter()
                .filter_map(|name| fit_parsed(&full_parsed, name, false, true))
                .any(|fit| fit.score >= FULL_YEAR_NAME_FIT)
        });
        let in_extras = extra_norms.iter().any(|norms| {
            norms
                .iter()
                .filter_map(|name| fit_parsed(&full_parsed, name, false, true))
                .any(|fit| fit.score >= FULL_YEAR_NAME_FIT)
        });
        in_index || in_extras
    } else {
        false
    };

    let (active_query, lift_year) = match &trailing_year {
        Some((base_parsed, year)) if !year_in_some_name => (base_parsed, Some(*year)),
        _ => (&full_parsed, None),
    };

    let mut by_id: HashMap<TitleId, TitleMatch> = HashMap::new();

    for entry in &index.titles {
        let fit = best_fit_over_names(active_query, stripped_parsed.as_ref(), &entry.names);
        let Some(fit) = fit else {
            continue;
        };
        let id = entry.title_id();
        let hit = TitleMatch {
            id,
            fit: fit.score,
            score: combined_score(fit.score, entry.votes),
            votes: entry.votes,
            mistakes: fit.mistakes,
            year_matched: lift_year.is_some_and(|year| entry.year == Some(year)),
            tmdb_fallback: None,
        };
        merge_title_match(&mut by_id, hit);
    }

    for (extra, norms) in extras.iter().zip(&extra_norms) {
        let fit = best_fit_over_names(active_query, stripped_parsed.as_ref(), norms);
        if let Some(fit) = fit {
            let hit = TitleMatch {
                id: extra.id.clone(),
                fit: fit.score,
                score: combined_score(fit.score, extra.votes),
                votes: extra.votes,
                mistakes: fit.mistakes,
                year_matched: lift_year.is_some_and(|year| extra.year == Some(year)),
                tmdb_fallback: None,
            };
            merge_title_match(&mut by_id, hit);
        } else if let Some(order) = extra.tmdb_order {
            by_id.entry(extra.id.clone()).or_insert(TitleMatch {
                id: extra.id.clone(),
                fit: 0.0,
                score: 0.0,
                votes: extra.votes,
                mistakes: 0,
                year_matched: false,
                tmdb_fallback: Some(order),
            });
        }
    }

    // A known title that is called exactly what was typed goes before all that only looks like it, however famous:
    // "de tweeling" is that film, and not No Hard Feelings.
    let is_the_one = |hit: &TitleMatch| {
        hit.mistakes == 0 && hit.fit >= FIT_WHOLE_ARTICLE && hit.votes >= KNOWN_TITLE_VOTES
    };
    let mut results: Vec<TitleMatch> = by_id.into_values().collect();
    results.sort_by(|left, right| {
        left.tmdb_fallback
            .is_some()
            .cmp(&right.tmdb_fallback.is_some())
            .then_with(|| right.year_matched.cmp(&left.year_matched))
            .then_with(|| is_the_one(right).cmp(&is_the_one(left)))
            .then_with(|| right.score.total_cmp(&left.score))
            .then_with(|| left.tmdb_fallback.cmp(&right.tmdb_fallback))
            .then_with(|| right.votes.cmp(&left.votes))
            .then_with(|| left.id.cmp(&right.id))
    });
    // Enough known titles spelled right need no guesses beside them: "marv" is on its way to Marvel
    // and not to The Martian. Titles nobody knows do not count: "interstelar" stays a mistake.
    let spelled_right = |hit: &TitleMatch| hit.tmdb_fallback.is_none() && hit.mistakes == 0;
    let known = results
        .iter()
        .filter(|hit| spelled_right(hit) && hit.votes >= KNOWN_TITLE_VOTES)
        .count();
    if known >= SECOND_ROW_RESULTS_BELOW {
        results.retain(spelled_right);
    }
    // What TMDB finds without any likeness in the name (an older title, a side role of somebody)
    // only helps when there is little else.
    let alike = results.partition_point(|hit| hit.tmdb_fallback.is_none());
    if alike >= SECOND_ROW_RESULTS_BELOW {
        results.truncate(alike);
    }
    results
}

fn best_fit_over_names(
    primary: &ParsedQuery,
    stripped: Option<&ParsedQuery>,
    names: &[NormName],
) -> Option<Fit> {
    let mut best: Option<Fit> = None;
    for name in names {
        if let Some(fit) = fit_parsed(primary, name, false, true)
            && is_better_fit(fit, best)
        {
            best = Some(fit);
        }
        if let Some(alt) = stripped
            && let Some(fit) = fit_parsed(alt, name, false, true)
            && is_better_fit(fit, best)
        {
            best = Some(fit);
        }
    }
    best
}

fn merge_title_match(by_id: &mut HashMap<TitleId, TitleMatch>, candidate: TitleMatch) {
    match by_id.get_mut(&candidate.id) {
        Some(existing) => {
            if existing.tmdb_fallback.is_some() && candidate.tmdb_fallback.is_none() {
                *existing = candidate;
                return;
            }
            let votes = existing.votes.max(candidate.votes);
            let fit = existing.fit.max(candidate.fit);
            if candidate.fit >= existing.fit {
                existing.mistakes = candidate.mistakes;
            }
            existing.votes = votes;
            existing.fit = fit;
            existing.score = combined_score(fit, votes);
            existing.year_matched |= candidate.year_matched;
        }
        None => {
            by_id.insert(candidate.id.clone(), candidate);
        }
    }
}

// Word lookup -----------------------------------------------------------------

/// Matches up to 6 words (makers, genres, themes, origins, film series, people) for `query`.
pub fn match_words(query: &str, language: &str, index: &IndexData) -> Vec<WordMatch> {
    let Some(parsed) = ParsedQuery::new(query, true) else {
        return Vec::new();
    };
    if parsed.typed_chars < MIN_WORD_CHARS {
        return Vec::new();
    }
    match_words_parsed(&parsed, language, index, false, true)
}

fn match_words_parsed(
    parsed: &ParsedQuery,
    language: &str,
    index: &IndexData,
    whole_only: bool,
    allow_article_strip: bool,
) -> Vec<WordMatch> {
    let catalog = Catalog::global();
    let is_nl = language == "nl";
    let mut matches = Vec::new();

    // 1. Makers
    let maker_total = catalog.makers.len().max(1) as f64;
    for (idx, maker) in catalog.makers.iter().enumerate() {
        if let Some(fit) = best_word_fit(parsed, &maker.phrases, whole_only, allow_article_strip) {
            matches.push(WordMatch {
                id: WordId::Maker(maker.slug.clone()),
                chip: WordChip::named(&maker.id, &maker.name),
                is_whole: fit.is_whole,
                fit: fit.score,
                mistakes: fit.mistakes,
                fame: maker_total - (idx as f64),
            });
        }
    }

    // 2. Genres (Dutch, English, and profile language)
    let genre_total = catalog.genres.len().max(1) as f64;
    for (idx, genre_def) in catalog.genres.iter().enumerate() {
        let mut best = best_word_fit(parsed, &genre_def.phrases, whole_only, allow_article_strip);
        if let Some(local_norm) = genre_def.by_language.get(language)
            && let Some(fit) = fit_word_phrase(parsed, local_norm, whole_only, allow_article_strip)
            && is_better_fit(fit, best)
        {
            best = Some(fit);
        }
        if let Some(fit) = best {
            matches.push(WordMatch {
                id: WordId::Genre(genre_def.key),
                chip: WordChip::genre(genre_def.key),
                is_whole: fit.is_whole,
                fit: fit.score,
                mistakes: fit.mistakes,
                fame: genre_total - (idx as f64),
            });
        }
    }

    // 3. Themes
    let theme_total = catalog.themes.len().max(1) as f64;
    for (idx, theme) in catalog.themes.iter().enumerate() {
        if let Some(fit) = theme
            .phrases
            .fit(parsed, is_nl, whole_only, allow_article_strip)
        {
            let label = if is_nl {
                &theme.name_nl
            } else {
                &theme.name_en
            };
            matches.push(WordMatch {
                id: WordId::Theme(theme.key.clone()),
                chip: WordChip::named(&theme.id, label),
                is_whole: fit.is_whole,
                fit: fit.score,
                mistakes: fit.mistakes,
                fame: theme_total - (idx as f64),
            });
        }
    }

    // 4. From (country / language)
    let from_total = catalog.froms.len().max(1) as f64;
    for (idx, origin) in catalog.froms.iter().enumerate() {
        if let Some(fit) = origin
            .phrases
            .fit(parsed, is_nl, whole_only, allow_article_strip)
        {
            let label = if is_nl {
                &origin.name_nl
            } else {
                &origin.name_en
            };
            matches.push(WordMatch {
                id: WordId::From(origin.code.clone()),
                chip: WordChip::named(&origin.id, label),
                is_whole: fit.is_whole,
                fit: fit.score,
                mistakes: fit.mistakes,
                fame: from_total - (idx as f64),
            });
        }
    }

    // 5. Film series (collections with >= 2 titles, at least one of them known)
    for col in &index.collections {
        if col.fame_votes < MIN_COLLECTION_VOTES
            || col
                .part_count
                .is_some_and(|count| count < MIN_COLLECTION_TITLES)
        {
            continue;
        }
        if let Some(fit) = fit_word_phrase(parsed, &col.norm, whole_only, allow_article_strip) {
            // Best known first: known title votes, else earlier TMDB collection ids first.
            let id_tie = 1.0 / (1.0 + (col.id as f64));
            let fame = f64::from(col.fame_votes) + id_tie;
            matches.push(WordMatch {
                id: WordId::Films(col.id),
                chip: WordChip::named(format!("films-{}", col.id), col.name.as_ref()),
                is_whole: fit.is_whole,
                fit: fit.score,
                mistakes: fit.mistakes,
                fame,
            });
        }
    }

    // 6. People (acted/directed/created something with >= 50 votes)
    for person in &index.people {
        if person.known_for_votes < MIN_PERSON_VOTES {
            continue;
        }
        if let Some(fit) = fit_word_phrase(parsed, &person.norm, whole_only, allow_article_strip) {
            matches.push(WordMatch {
                id: WordId::Person(person.id),
                chip: WordChip::named(format!("person-{}", person.id), person.name.as_ref()),
                is_whole: fit.is_whole,
                fit: fit.score,
                mistakes: fit.mistakes,
                fame: person.popularity + f64::from(person.known_for_votes) * 1e-6,
            });
        }
    }

    // What is spelled right gets no guesses beside it: "kerst" is Christmas and never also
    // "eerste wereldoorlog". A name that merely begins like it does not end the guessing.
    if matches
        .iter()
        .any(|hit| hit.mistakes == 0 && (hit.is_whole || !matches!(hit.id, WordId::Person(_))))
    {
        matches.retain(|hit| hit.mistakes == 0);
    }
    matches.sort_by(|left, right| {
        right
            .is_whole
            .cmp(&left.is_whole)
            .then_with(|| left.mistakes.cmp(&right.mistakes))
            .then_with(|| left.id.kind().cmp(&right.id.kind()))
            .then_with(|| right.fame.total_cmp(&left.fame))
            .then_with(|| left.chip.id.cmp(&right.chip.id))
    });
    matches.truncate(WORDS_MAX);
    matches
}

fn best_word_fit(
    parsed: &ParsedQuery,
    phrases: &[NormName],
    whole_only: bool,
    allow_article_strip: bool,
) -> Option<Fit> {
    let mut best: Option<Fit> = None;
    for phrase in phrases {
        if let Some(fit) = fit_word_phrase(parsed, phrase, whole_only, allow_article_strip)
            && is_better_fit(fit, best)
        {
            best = Some(fit);
        }
    }
    best
}

fn fit_word_phrase(
    parsed: &ParsedQuery,
    phrase: &NormName,
    whole_only: bool,
    allow_article_strip: bool,
) -> Option<Fit> {
    let fit = fit_parsed(parsed, phrase, false, allow_article_strip)?;
    if whole_only && !fit.is_whole {
        return None;
    }
    Some(fit)
}

// Sentence parsing ------------------------------------------------------------

fn is_small_word(word: &str) -> bool {
    SMALL_WORDS.contains(&word) || word == ENGLISH_PLEASE
}

fn kind_modifier(word: &str) -> Option<Kind> {
    if MOVIE_KIND_WORDS.contains(&word) {
        Some(Kind::Movie)
    } else if SERIES_KIND_WORDS.contains(&word) {
        Some(Kind::Series)
    } else {
        None
    }
}

fn order_modifier(word: &str) -> Option<SortOrder> {
    if NEWEST_WORDS.contains(&word) {
        Some(SortOrder::Newest)
    } else if BEST_WORDS.contains(&word) {
        Some(SortOrder::Best)
    } else {
        None
    }
}

/// Parses a sentence left-to-right taking the longest known words, skipping small words and
/// extracting optional kind (`film`/`serie`) and order (`nieuwste`/`beste`) modifiers.
/// Returns `None` unless every part of the sentence is understood and at least one word is present.
pub fn parse_sentence(query: &str, language: &str, index: &IndexData) -> Option<Sentence> {
    let text = normalize_text(query);
    let tokens: Vec<&str> = text.split(' ').filter(|part| !part.is_empty()).collect();
    if tokens.is_empty() {
        return None;
    }
    let total_chars: usize = tokens.iter().map(|tok| tok.chars().count()).sum();
    if total_chars < MIN_WORD_CHARS {
        return None;
    }

    let mut pos = 0_usize;
    let mut words: Vec<WordId> = Vec::new();
    let mut chips: Vec<WordChip> = Vec::new();
    let mut seen_ids: HashSet<WordId> = HashSet::new();
    let mut kind: Option<Kind> = None;
    let mut kind_conflict = false;
    let mut order = SortOrder::Default;

    while pos < tokens.len() {
        let max_span = (tokens.len() - pos).min(5);
        let mut matched_multi = None;

        // Try multi-token spans longest-first without stripping leading articles, so e.g.
        // "de nieuwste" never drops "de" to fuzzy-match "nieuws" instead of order=Newest.
        for span in (2..=max_span).rev() {
            let chunk = tokens.get(pos..pos + span)?.join(" ");
            if let Some(found) = lookup_whole_word(&chunk, language, index, false) {
                matched_multi = Some((span, found));
                break;
            }
        }
        if let Some((span, found)) = matched_multi {
            if seen_ids.insert(found.id.clone()) && words.len() < WORDS_MAX {
                words.push(found.id);
                chips.push(found.chip);
            }
            pos += span;
            continue;
        }

        let token = *tokens.get(pos)?;

        // In multi-word sentences, check small words / kind / order before single-token makers
        // so e.g. Dutch article "een" never turns into Belgian channel VRT ("een").
        if tokens.len() > 1 {
            if token == ENGLISH_SHOW && tokens.get(pos + 1).copied() == Some(ENGLISH_ME) {
                pos += 1;
                continue;
            }
            if let Some(tok_kind) = kind_modifier(token) {
                match kind {
                    None => kind = Some(tok_kind),
                    Some(prev) if prev != tok_kind => kind_conflict = true,
                    Some(_) => {}
                }
                pos += 1;
                continue;
            }
            if let Some(tok_order) = order_modifier(token) {
                if order == SortOrder::Default {
                    order = tok_order;
                }
                pos += 1;
                continue;
            }
            if is_small_word(token) {
                pos += 1;
                continue;
            }
        }

        if let Some(found) = lookup_whole_word(token, language, index, true) {
            if seen_ids.insert(found.id.clone()) && words.len() < WORDS_MAX {
                words.push(found.id);
                chips.push(found.chip);
            }
            pos += 1;
            continue;
        }

        return None;
    }

    if words.is_empty() {
        return None;
    }

    Some(Sentence {
        words,
        chips,
        kind: if kind_conflict { None } else { kind },
        order,
    })
}

fn lookup_whole_word(
    chunk: &str,
    language: &str,
    index: &IndexData,
    allow_article_strip: bool,
) -> Option<WordMatch> {
    let parsed = ParsedQuery::new(chunk, false)?;
    if parsed.typed_chars < MIN_WORD_CHARS {
        return None;
    }
    match_words_parsed(&parsed, language, index, true, allow_article_strip)
        .into_iter()
        .next()
}

// Tests -----------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    fn title_entry(
        kind: Kind,
        tmdb_id: u64,
        names: &[&str],
        year: Option<u16>,
        votes: u32,
    ) -> TitleEntry {
        TitleEntry {
            kind,
            tmdb_id,
            year,
            votes,
            popularity: 10.0,
            genre_ids: Box::new([]),
            original_language: Some(*b"en"),
            names: names.iter().map(|name| NormName::new(name)).collect(),
        }
    }

    fn person_entry(id: u64, name: &str, popularity: f64, known_for_votes: u32) -> PersonEntry {
        PersonEntry {
            id,
            name: name.into(),
            norm: NormName::new(name),
            popularity,
            known_for_votes,
        }
    }

    fn collection_entry(
        id: u64,
        raw_name: &str,
        part_count: Option<u16>,
        fame_votes: u32,
    ) -> CollectionEntry {
        let clean = clean_collection_name(raw_name);
        let norm = NormName::new(&clean);
        CollectionEntry {
            id,
            name: clean.into_boxed_str(),
            norm,
            part_count,
            fame_votes,
        }
    }

    fn sample_index() -> IndexData {
        IndexData {
            titles: vec![
                title_entry(Kind::Movie, 14_160, &["Up"], Some(2009), 20_000),
                title_entry(Kind::Movie, 346_364, &["It"], Some(2017), 16_000),
                title_entry(Kind::Movie, 920, &["Cars"], Some(2006), 13_000),
                title_entry(Kind::Series, 1668, &["Friends"], Some(1994), 8_000),
                title_entry(Kind::Movie, 1924, &["Superman"], Some(1978), 4_000),
                title_entry(Kind::Movie, 38_365, &["Grown Ups"], Some(2010), 6_000),
                title_entry(Kind::Movie, 22_947, &["Up in the Air"], Some(2009), 4_000),
                title_entry(Kind::Movie, 841, &["Dune"], Some(1984), 3_000),
                title_entry(Kind::Movie, 438_631, &["Dune"], Some(2021), 13_000),
                title_entry(Kind::Movie, 693_134, &["Dune: Part Two"], Some(2024), 6_000),
                title_entry(Kind::Movie, 78, &["Blade Runner"], Some(1982), 14_000),
                title_entry(
                    Kind::Movie,
                    335_984,
                    &["Blade Runner 2049"],
                    Some(2017),
                    13_500,
                ),
                title_entry(
                    Kind::Movie,
                    671,
                    &["Harry Potter and the Philosopher's Stone"],
                    Some(2001),
                    27_000,
                ),
                title_entry(Kind::Series, 1396, &["Breaking Bad"], Some(2008), 14_000),
                title_entry(
                    Kind::Movie,
                    12_090,
                    &["Soldaat van Oranje", "Soldier of Orange"],
                    Some(1977),
                    500,
                ),
                title_entry(Kind::Movie, 557, &["Spider-Man"], Some(2002), 19_000),
                title_entry(
                    Kind::Movie,
                    1930,
                    &["The Amazing Spider-Man"],
                    Some(2012),
                    17_000,
                ),
                title_entry(Kind::Movie, 11, &["Star Wars"], Some(1977), 20_000),
                title_entry(Kind::Movie, 1367, &["Rocky II"], Some(1979), 4_200),
                title_entry(Kind::Movie, 603, &["The Matrix"], Some(1999), 25_000),
                title_entry(
                    Kind::Movie,
                    299_537,
                    &["Captain Marvel"],
                    Some(2019),
                    15_000,
                ),
                title_entry(Kind::Movie, 50_001, &["Cat"], Some(2015), 2_000),
                title_entry(Kind::Movie, 50_002, &["Car"], Some(2015), 2_000),
                title_entry(Kind::Movie, 50_003, &["Ik wil naar huis"], Some(2020), 400),
                title_entry(Kind::Movie, 50_004, &["Fast & Furious"], Some(2009), 7_000),
                title_entry(
                    Kind::Movie,
                    50_005,
                    &["Belle en het Beest"],
                    Some(1991),
                    9_000,
                ),
            ],
            people: vec![
                person_entry(31, "Tom Hanks", 85.0, 26_000),
                person_entry(2524, "Tom Hardy", 72.0, 20_000),
                person_entry(1_136_406, "Tom Holland", 90.0, 19_000),
                person_entry(525, "Christopher Nolan", 60.0, 36_000),
                person_entry(99_999, "Obscure Extra", 50.0, 12),
            ],
            collections: vec![
                collection_entry(645, "James Bond Collection", Some(25), 18_000),
                collection_entry(1241, "Harry Potter Collection", Some(8), 27_000),
                collection_entry(88_888, "Single Film Collection", Some(1), 500),
                collection_entry(324_458, "The Mark Collection", None, 0),
            ],
        }
    }

    #[test]
    fn normalising_articles_accents_roman_and_ampersand() {
        assert_eq!(normalize_text("Amélie!"), "amelie");
        assert_eq!(normalize_text("Spider-Man"), "spider man");
        assert_eq!(normalize_text("Fast & Furious"), "fast & furious");

        let exact = fit_name("The Matrix", "The Matrix").unwrap();
        assert!((exact.score - 1.00).abs() < 1e-9);
        assert!(exact.is_whole);

        let no_art = fit_name("matrix", "The Matrix").unwrap();
        assert!((no_art.score - 0.98).abs() < 1e-9);
        assert!(no_art.is_whole);

        let roman = fit_name("rocky 2", "Rocky II").unwrap();
        assert!((roman.score - 1.00).abs() < 1e-9);
        let roman13 = fit_name("friday the 13", "Friday the XIII").unwrap();
        assert!((roman13.score - 1.00).abs() < 1e-9);

        let amp = fit_name("fast and furious", "Fast & Furious").unwrap();
        assert!((amp.score - 1.00).abs() < 1e-9);
        let dutch_en = fit_name("belle & het beest", "Belle en het Beest").unwrap();
        assert!((dutch_en.score - 1.00).abs() < 1e-9);

        let joined1 = fit_name("spiderman", "Spider-Man").unwrap();
        assert!((joined1.score - 1.00).abs() < 1e-9);
        let joined2 = fit_name("starwars", "Star Wars").unwrap();
        assert!((joined2.score - 1.00).abs() < 1e-9);
    }

    #[test]
    fn mistakes_and_no_false_friends() {
        let index = sample_index();
        // "cat" (3 letters) must NOT find "Car".
        let cat = rank_titles("cat", &index, &[]);
        assert_eq!(
            cat.iter().map(|hit| hit.id.as_str()).collect::<Vec<_>>(),
            vec!["movie-50001"]
        );

        // "up" (2 letters) finds "Up" and "Up in the Air", NOT "Superman" or "Grown Ups".
        let up_hits = rank_titles("up", &index, &[]);
        let up_ids: Vec<&str> = up_hits.iter().map(|hit| hit.id.as_str()).collect();
        assert!(up_ids.contains(&"movie-14160"));
        assert!(up_ids.contains(&"movie-22947"));
        assert!(!up_ids.contains(&"movie-1924"), "up must not find Superman");
        assert!(
            !up_ids.contains(&"movie-38365"),
            "up must not find Grown Ups"
        );

        // Transposition (adjacent swap) counts as 1 mistake, not 2.
        let swap = fit_name("amrvle", "Marvel");
        // 2 swaps: a/m + e/l -> 2 mistakes on 6-letter word (> max 1) => None
        assert!(swap.is_none());
        let one_swap = fit_name("mravle", "Marvel");
        assert!(one_swap.is_none());
        let adj_swap = fit_name("amrvel", "Marvel").unwrap();
        assert_eq!(adj_swap.mistakes, 1);
        assert!((adj_swap.score - 0.93).abs() < 1e-9);

        // 7+ letters allows 2 mistakes ("brkaing" = delete 'e' + swap 'a'/'k' -> 2).
        let two_err = fit_name("brekaing", "Breaking").unwrap();
        assert_eq!(two_err.mistakes, 1);
        let two_err2 = fit_name("brkaing", "Breaking").unwrap();
        assert_eq!(two_err2.mistakes, 2);
        assert!((two_err2.score - 0.86).abs() < 1e-9);

        // Fuzzy typo matching across English and Dutch titles.
        let potter = rank_titles("harry poter", &index, &[]);
        assert_eq!(potter.first().map(|hit| hit.id.as_str()), Some("movie-671"));

        let breaking = rank_titles("breking bad", &index, &[]);
        assert_eq!(
            breaking.first().map(|hit| hit.id.as_str()),
            Some("series-1396")
        );

        let soldaat = rank_titles("soldaat fan oranje", &index, &[]);
        assert_eq!(
            soldaat.first().map(|hit| hit.id.as_str()),
            Some("movie-12090")
        );

        let spider = rank_titles("spiderman", &index, &[]);
        assert_eq!(spider.first().map(|hit| hit.id.as_str()), Some("movie-557"));
        assert!(spider.iter().any(|hit| hit.id.as_str() == "movie-1930"));

        let rocky = rank_titles("rocky 2", &index, &[]);
        assert_eq!(rocky.first().map(|hit| hit.id.as_str()), Some("movie-1367"));
    }

    #[test]
    fn enough_titles_spelled_right_end_the_guessing() {
        let with_heroes = |count: u64, votes: u32| {
            let mut index = sample_index();
            index.titles = (0..count)
                .map(|step| {
                    title_entry(
                        Kind::Movie,
                        90_000 + step,
                        &[&format!("Marvel Story {step}")],
                        Some(2010),
                        votes,
                    )
                })
                .collect();
            index.titles.push(title_entry(
                Kind::Movie,
                286_217,
                &["The Martian"],
                Some(2015),
                20_000,
            ));
            index
        };
        let guessed = |typed: &str, index: &IndexData| {
            rank_titles(typed, index, &[])
                .iter()
                .any(|hit| hit.id.as_str() == "movie-286217")
        };
        // Nine known ones: "marv" is the beginning of Marvel, and nobody means The Martian.
        assert!(!guessed("marv", &with_heroes(9, 400)));
        // With fewer of them a guess helps, and titles nobody knows end nothing.
        assert!(guessed("marv", &with_heroes(8, 400)));
        assert!(guessed("marv", &with_heroes(12, 3)));
        // Spelled right it is simply there.
        assert!(guessed("mart", &with_heroes(9, 400)));
    }

    #[test]
    fn a_title_called_exactly_that_goes_before_famous_ones_that_look_like_it() {
        let mut index = sample_index();
        index.titles.extend([
            title_entry(Kind::Movie, 81, &["De Tweeling"], Some(2002), 120),
            title_entry(Kind::Movie, 82, &["De Dolle Tweeling"], Some(2010), 60),
            title_entry(Kind::Movie, 83, &["No Hard Feelings"], Some(2023), 9_000),
            title_entry(Kind::Movie, 84, &["Gladiator"], Some(2000), 19_000),
            title_entry(Kind::Movie, 85, &["Gladiater"], Some(2009), 4),
        ]);
        let first = |typed: &str| {
            rank_titles(typed, &index, &[])
                .first()
                .map(|hit| hit.id.as_str().to_owned())
        };
        assert_eq!(first("de tweeling").as_deref(), Some("movie-81"));
        assert_eq!(first("tweeling").as_deref(), Some("movie-81"));
        // A title nobody knows, spelled like somebody's mistake, stays behind the one they mean.
        assert_eq!(first("gladiater").as_deref(), Some("movie-84"));
    }

    #[test]
    fn a_whole_word_gets_no_guessed_titles_beside_it() {
        let mut index = sample_index();
        index.titles.extend([
            title_entry(Kind::Movie, 91, &["De Eerste Keer"], Some(2016), 5_000),
            title_entry(Kind::Movie, 92, &["Kerst met Shrek"], Some(2007), 400),
        ]);
        let found = |typed: &str| -> Vec<String> {
            evaluate(typed, "nl", &index, &[])
                .titles
                .iter()
                .map(|hit| hit.id.as_str().to_owned())
                .collect()
        };
        assert_eq!(found("kerst"), ["movie-92"]);
        assert!(found("eerst").contains(&"movie-91".to_owned()));
        assert!(found("kirst").contains(&"movie-92".to_owned()));
    }

    #[test]
    fn year_lifting_and_year_in_title() {
        let index = sample_index();
        // Without year: Dune (2021, 13000 votes) beats Dune (1984, 3000 votes).
        let dune = rank_titles("dune", &index, &[]);
        assert_eq!(
            dune.first().map(|hit| hit.id.as_str()),
            Some("movie-438631")
        );

        // With year: "dune 1984" lifts Dune (1984) to #1!
        let dune84 = rank_titles("dune 1984", &index, &[]);
        assert_eq!(dune84.first().map(|hit| hit.id.as_str()), Some("movie-841"));
        assert!(dune84.first().is_some_and(|hit| hit.year_matched));

        // Year part of name: "blade runner 2049" matches Blade Runner 2049 directly!
        let blade = rank_titles("blade runner 2049", &index, &[]);
        assert_eq!(
            blade.first().map(|hit| hit.id.as_str()),
            Some("movie-335984")
        );
    }

    #[test]
    fn every_section4_example_works() {
        let index = sample_index();

        // "marvel" -> maker-marvel word first (5b)
        let marvel = evaluate("marvel", "nl", &index, &[]);
        assert!(marvel.plan.word_first);
        assert_eq!(
            marvel.plan.primary_word.as_ref().map(Sentence::row_id),
            Some("word-maker-marvel".to_owned())
        );

        // "marvl" -> fuzzy whole match on maker-marvel (5b)
        let marvl = evaluate("marvl", "nl", &index, &[]);
        assert!(marvl.plan.word_first);
        assert_eq!(
            marvl.plan.primary_word.as_ref().map(Sentence::row_id),
            Some("word-maker-marvel".to_owned())
        );

        // "marvel series" -> maker-marvel + Kind::Series
        let marvel_series = parse_sentence("marvel series", "en", &index).unwrap();
        assert_eq!(
            marvel_series.words,
            vec![WordId::Maker("marvel".to_owned())]
        );
        assert_eq!(marvel_series.kind, Some(Kind::Series));

        // "films van disney" -> maker-disney + Kind::Movie
        let disney = parse_sentence("films van disney", "nl", &index).unwrap();
        assert_eq!(disney.words, vec![WordId::Maker("disney".to_owned())]);
        assert_eq!(disney.kind, Some(Kind::Movie));

        // "komedie met tom hanks" -> [genre-comedy, person-31]
        let kth = parse_sentence("komedie met tom hanks", "nl", &index).unwrap();
        assert_eq!(kth.words, vec![WordId::Genre("comedy"), WordId::Person(31)]);
        assert_eq!(kth.row_id(), "word-genre-comedy+person-31");

        // "nederlandse films" -> from-nl + Kind::Movie
        let dutch = parse_sentence("nederlandse films", "nl", &index).unwrap();
        assert_eq!(dutch.words, vec![WordId::From("nl".to_owned())]);
        assert_eq!(dutch.kind, Some(Kind::Movie));

        // "deense serie" -> from-da + Kind::Series
        let danish = parse_sentence("deense serie", "nl", &index).unwrap();
        assert_eq!(danish.words, vec![WordId::From("da".to_owned())]);
        assert_eq!(danish.kind, Some(Kind::Series));

        // "ik wil een leuke kerstfilm zien" -> theme-christmas (NOT VRT for "een"!)
        let kerst = parse_sentence("ik wil een leuke kerstfilm zien", "nl", &index).unwrap();
        assert_eq!(kerst.words, vec![WordId::Theme("christmas".to_owned())]);

        // "enge films" -> genre-horror + Kind::Movie
        let eng = parse_sentence("enge films", "nl", &index).unwrap();
        assert_eq!(eng.words, vec![WordId::Genre("horror")]);
        assert_eq!(eng.kind, Some(Kind::Movie));

        // "de nieuwste film van christopher nolan" -> person-525 + Movie + Newest
        let dir = parse_sentence("de nieuwste film van christopher nolan", "nl", &index).unwrap();
        assert_eq!(dir.words, vec![WordId::Person(525)]);
        assert_eq!(dir.kind, Some(Kind::Movie));
        assert_eq!(dir.order, SortOrder::Newest);

        // "echt gebeurd" -> theme-true-story
        let true_story = parse_sentence("echt gebeurd", "nl", &index).unwrap();
        assert_eq!(
            true_story.words,
            vec![WordId::Theme("true-story".to_owned())]
        );

        // "james bond" -> films-645
        let bond = evaluate("james bond", "nl", &index, &[]);
        assert!(bond.plan.word_first);
        assert_eq!(
            bond.plan.primary_word.as_ref().map(Sentence::row_id),
            Some("word-films-645".to_owned())
        );

        // "tom h" -> several people to pick (Tom Holland, Tom Hanks, Tom Hardy)
        let tom = match_words("tom h", "nl", &index);
        let tom_ids: Vec<&str> = tom.iter().map(|word| word.chip.id.as_str()).collect();
        assert!(tom_ids.contains(&"person-31"), "{tom_ids:?}");
        assert!(tom_ids.contains(&"person-2524"), "{tom_ids:?}");
        assert!(tom_ids.contains(&"person-1136406"), "{tom_ids:?}");

        // "hanks" finds Tom Hanks (each word may begin the match)
        let hanks = match_words("hanks", "nl", &index);
        assert_eq!(
            hanks.first().map(|word| word.chip.id.as_str()),
            Some("person-31")
        );

        // A word that is spelled right gets no guesses beside it: "kerst" is only Christmas and not
        // also "eerste wereldoorlog". Somebody whose name begins like it does not end the guessing.
        let ids_of = |typed: &str, index: &IndexData| -> Vec<String> {
            let found = match_words(typed, "nl", index);
            found.into_iter().map(|word| word.chip.id).collect()
        };
        assert_eq!(ids_of("kerst", &index), vec!["theme-christmas".to_owned()]);
        assert!(ids_of("eerst", &index).contains(&"theme-ww1".to_owned()));
        assert_eq!(
            ids_of("marvle", &index).first().map(String::as_str),
            Some("maker-marvel")
        );
        let mut with_namesake = sample_index();
        with_namesake
            .people
            .push(person_entry(7, "Marvle Jones", 1.0, 900));
        assert!(ids_of("marvle", &with_namesake).contains(&"maker-marvel".to_owned()));

        // What TMDB adds without any likeness in the name only comes along when there is little else.
        let unlike = |amount: u64| -> Vec<ExtraTitle> {
            let named = (0..amount).map(|number| ExtraTitle {
                id: TitleId::tmdb(Kind::Movie, 70_000 + number),
                year: None,
                votes: 10,
                names: vec![format!("Zeppelin {number}")],
                tmdb_order: Some(usize::try_from(number).unwrap()),
            });
            let stray = std::iter::once(ExtraTitle {
                id: TitleId::tmdb(Kind::Movie, 79_999),
                year: None,
                votes: 9_000,
                names: vec!["Something Else".to_owned()],
                tmdb_order: Some(99),
            });
            named.chain(stray).collect()
        };
        assert_eq!(rank_titles("zeppelin", &index, &unlike(3)).len(), 4);
        assert_eq!(rank_titles("zeppelin", &index, &unlike(9)).len(), 9);

        // Half a word only counts in somebody's own language, a whole one in both.
        let has = |typed: &str, language: &str, id: &str| {
            let found = match_words(typed, language, &index);
            found.iter().any(|word| word.chip.id == id)
        };
        assert!(!has("marti", "nl", "theme-martial-arts"));
        assert!(has("marti", "en", "theme-martial-arts"));
        assert!(has("martial arts", "nl", "theme-martial-arts"));
        assert!(has("vechts", "nl", "theme-martial-arts"));

        // A series nobody knows is never offered; how well known one is follows from its name.
        assert!(match_words("the mark", "en", &index).is_empty());
        let mut names = vec![
            ("toy story", 18_000),
            ("toy story 3", 14_000),
            ("toy soldiers", 300),
            ("toy storyteller", 90_000),
        ];
        names.sort_unstable();
        assert_eq!(series_votes(&names, "toy story"), 18_000);
        assert_eq!(series_votes(&names, "toy"), 90_000);
        assert_eq!(series_votes(&names, "zorro"), 0);

        // Single-title collection & low-vote person are excluded!
        assert!(match_words("single film", "en", &index).is_empty());
        assert!(match_words("obscure extra", "en", &index).is_empty());

        // Film starting with small words is still found by full text!
        let film = evaluate("ik wil naar huis", "nl", &index, &[]);
        assert_eq!(
            film.titles.first().map(|hit| hit.id.as_str()),
            Some("movie-50003")
        );

        // Leading small words stripped also finds a film ("zoek dune").
        let zoek = evaluate("zoek dune", "nl", &index, &[]);
        assert_eq!(
            zoek.titles.first().map(|hit| hit.id.as_str()),
            Some("movie-438631")
        );

        // "show me disney" skips "show me" instead of setting Kind::Series.
        let show_me = parse_sentence("show me disney", "en", &index).unwrap();
        assert_eq!(show_me.words, vec![WordId::Maker("disney".to_owned())]);
        assert_eq!(show_me.kind, None);
    }

    #[test]
    fn section5_rules_a_b_c() {
        let index = sample_index();

        // 5a: Strong exact title (>= 0.98 fit and >= 1000 votes) -> results first!
        for query in ["up", "it", "cars", "friends"] {
            let res = evaluate(query, "en", &index, &[]);
            assert!(!res.plan.word_first, "5a failed for {query}");
            assert!(!res.titles.is_empty(), "expected title match for {query}");
        }

        // 5b: Whole word or sentence without strong title -> word row first!
        let res_b = evaluate("marvel", "nl", &index, &[]);
        assert!(res_b.plan.word_first);
        assert!(res_b.plan.include_word_row);
        assert!(!res_b.titles.is_empty()); // Captain Marvel still appears in results second!

        // 5c: Partial query with < 9 results and a matching word -> results first, word second!
        let res_c = evaluate("marv", "nl", &index, &[]);
        assert!(!res_c.plan.word_first);
        assert!(res_c.plan.include_word_row);
        assert_eq!(
            res_c.plan.primary_word.as_ref().map(Sentence::row_id),
            Some("word-maker-marvel".to_owned())
        );

        // 5c with >= 9 title results -> no second word row.
        let mut big = sample_index();
        for idx in 1..=12_u64 {
            big.titles.push(title_entry(
                Kind::Movie,
                80_000 + idx,
                &[&format!("Marvelous Adventure {idx}")],
                Some(2020),
                100,
            ));
        }
        let res_many = evaluate("marv", "nl", &big, &[]);
        assert!(!res_many.plan.word_first);
        assert!(!res_many.plan.include_word_row);
    }

    #[test]
    fn word_id_validation_distinguishes_malformed_from_unknown() {
        assert_eq!(
            parse_word_query("maker-marvel"),
            Ok(vec![WordId::Maker("marvel".to_owned())])
        );
        assert_eq!(
            parse_word_query("genre-comedy+person-31"),
            Ok(vec![WordId::Genre("comedy"), WordId::Person(31)])
        );
        assert_eq!(parse_word_query("maker-nope"), Err(ParseWordError::Unknown));
        assert_eq!(parse_word_query("genre-nope"), Err(ParseWordError::Unknown));
        assert_eq!(parse_word_query("theme-nope"), Err(ParseWordError::Unknown));
        assert_eq!(parse_word_query("from-zz"), Err(ParseWordError::Unknown));

        for bad in [
            "",
            "badprefix-1",
            "maker-UPPER",
            "maker-a..b",
            "person-0",
            "person-abc",
            "films-0",
            "from-123",
            "from-nld",
            "maker-marvel+maker-marvel",
            "maker-marvel+",
        ] {
            assert_eq!(
                parse_word_query(bad),
                Err(ParseWordError::Malformed),
                "{bad}"
            );
        }
    }

    #[test]
    fn genre_lookup_uses_profile_language() {
        let index = sample_index();
        // German "Abenteuer" finds adventure when profile language is "de".
        let german = match_words("abenteuer", "de", &index);
        assert_eq!(
            german.first().map(|word| word.chip.id.as_str()),
            Some("genre-adventure")
        );
        assert_eq!(
            german.first().and_then(|word| word.chip.genre.as_deref()),
            Some("adventure")
        );
        assert!(
            german
                .first()
                .and_then(|word| word.chip.name.as_deref())
                .is_none()
        );
    }

    #[test]
    fn data_files_have_no_duplicates_and_valid_entries() {
        let raw_makers: Vec<RawMaker> = serde_json::from_str(MAKERS_JSON).unwrap();
        assert!(!raw_makers.is_empty());
        let mut maker_slugs = HashSet::new();
        for maker in &raw_makers {
            let slug = slug_of(&maker.name);
            assert!(!slug.is_empty(), "empty slug for {}", maker.name);
            assert!(
                maker_slugs.insert(slug),
                "duplicate maker slug: {}",
                maker.name
            );
            for (kind_name, ids) in [
                ("films", &maker.films),
                ("series", &maker.series),
                ("channels", &maker.channels),
            ] {
                let mut seen = HashSet::new();
                for &num in ids {
                    assert!(
                        seen.insert(num),
                        "duplicate id {num} in maker {} ({kind_name})",
                        maker.name
                    );
                }
            }
        }

        let raw_words: RawWordsFile = serde_json::from_str(WORDS_JSON).unwrap();
        assert!(!raw_words.themes.is_empty());
        assert!(!raw_words.from.is_empty());
        for key in raw_words.genres.keys().chain(raw_words.genre_names.keys()) {
            assert!(
                genre::known(key).is_some(),
                "unknown genre key in words.json: {key}"
            );
        }
        for key in genre::all_keys() {
            assert!(
                raw_words.genre_names.contains_key(key),
                "missing genre_names for {key}"
            );
        }
        for lang in ["nl", "en"] {
            let mut seen_words: HashMap<String, String> = HashMap::new();
            let mut check = |word: &str, owner: String| {
                let norm = normalize_text(word);
                if let Some(prev) = seen_words.insert(norm.clone(), owner.clone()) {
                    assert_eq!(
                        prev, owner,
                        "duplicate word '{word}' ({norm}) in {lang}: {prev} vs {owner}"
                    );
                }
            };
            for theme in &raw_words.themes {
                let list = if lang == "nl" {
                    &theme.words.dutch
                } else {
                    &theme.words.english
                };
                for word in list {
                    check(word, format!("theme:{}", theme.key));
                }
            }
            for origin in &raw_words.from {
                let code = origin
                    .language
                    .as_deref()
                    .or(origin.country.as_deref())
                    .unwrap();
                let list = if lang == "nl" {
                    &origin.words.dutch
                } else {
                    &origin.words.english
                };
                for word in list {
                    check(word, format!("from:{code}"));
                }
            }
            for (g_key, g_words) in &raw_words.genres {
                let list = if lang == "nl" {
                    &g_words.dutch
                } else {
                    &g_words.english
                };
                for word in list {
                    check(word, format!("genre:{g_key}"));
                }
            }
        }
    }

    #[test]
    fn memory_budget_and_timing_over_15000_titles_and_2000_people() {
        const WORDS_A: [&str; 12] = [
            "Shadow", "Midnight", "Golden", "Silent", "Crimson", "Broken", "Winter", "Secret",
            "Last", "Hidden", "Bright", "Iron",
        ];
        const WORDS_B: [&str; 12] = [
            "Harbor", "Bridge", "Garden", "River", "Tower", "Island", "Valley", "Forest", "Signal",
            "Crown", "Mirror", "Horizon",
        ];
        let mut index = IndexData::default();
        for num in 1..=15_000_u64 {
            let first = WORDS_A
                .get(usize::try_from(num % 12).unwrap_or(0))
                .copied()
                .unwrap_or("Shadow");
            let second = WORDS_B
                .get(usize::try_from((num / 12) % 12).unwrap_or(0))
                .copied()
                .unwrap_or("Harbor");
            let title = format!("The {first} {second} {num}");
            let alt = format!("De {first} {second} {num}");
            index.titles.push(TitleEntry {
                kind: if num % 3 == 0 {
                    Kind::Series
                } else {
                    Kind::Movie
                },
                tmdb_id: num,
                year: Some(1970 + u16::try_from(num % 56).unwrap_or(0)),
                votes: u32::try_from((num * 17) % 35_000).unwrap_or(100),
                popularity: 15.0,
                genre_ids: Box::new([28, 12]),
                original_language: Some(*b"en"),
                names: Box::new([NormName::new(&title), NormName::new(&alt)]),
            });
        }
        index.titles.push(title_entry(
            Kind::Movie,
            999_001,
            &["Soldaat van Oranje", "Soldier of Orange"],
            Some(1977),
            6_000,
        ));
        for num in 1..=2_000_u64 {
            let first = WORDS_A
                .get(usize::try_from(num % 12).unwrap_or(0))
                .copied()
                .unwrap_or("Alex");
            let name = format!("{first} Person {num}");
            index.people.push(person_entry(num, &name, 10.0, 1_000));
        }

        let mem = index.approx_memory_bytes();
        eprintln!(
            "find index memory (15k titles, 2k people): {:.2} MB",
            (mem as f64) / (1024.0 * 1024.0)
        );
        assert!(
            mem <= 12 * 1024 * 1024,
            "index exceeded 12 MB budget: {mem} bytes"
        );

        let started = Instant::now();
        let outcome = evaluate("soldaat fan oranje", "nl", &index, &[]);
        let elapsed = started.elapsed();
        eprintln!(
            "find query over 15,000 titles + 2,000 people took {:.2} ms (top={:?})",
            elapsed.as_secs_f64() * 1000.0,
            outcome.titles.first().map(|hit| hit.id.as_str())
        );
        assert_eq!(
            outcome.titles.first().map(|hit| hit.id.as_str()),
            Some("movie-999001")
        );
    }
}
