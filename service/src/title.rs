//! What a title is. Shared by everyone, so nothing in here says who watched what.
//! A `Title` holds what has no language, and words and artwork in English or else the original language.
//! `TitleText` holds the same words and artwork in one other language, and is laid over it.
use serde::{Deserialize, Serialize};

pub const TICKS_PER_MINUTE: i64 = 600_000_000;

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

/// `movie-603`, `series-1396`, or `aio-<32 hex>` for a title that TMDB does not know.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TitleId(String);

impl TitleId {
    pub fn tmdb(kind: Kind, tmdb_id: u64) -> Self {
        Self(format!("{}-{tmdb_id}", kind.word()))
    }

    /// `item_id` must have passed `is_item_id`.
    pub fn source_only(item_id: &str) -> Self {
        Self(format!("aio-{item_id}"))
    }

    /// Accepts exactly the forms above. This is the check on ids that clients send.
    pub fn parse(text: &str) -> Option<Self> {
        let (prefix, rest) = text.split_once('-')?;
        let is_valid = match prefix {
            "movie" | "series" => {
                !rest.is_empty()
                    && rest.len() <= 10
                    && !rest.starts_with('0')
                    && rest.bytes().all(|byte| byte.is_ascii_digit())
            }
            "aio" => is_item_id(rest),
            _ => false,
        };
        is_valid.then(|| Self(text.to_owned()))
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
        Some((kind, rest.parse().ok()?))
    }

    /// The id AIOStreams gives a title it knows by its TMDB number: fixed marks around that number.
    /// See `packages/core/src/jellyfin/ids.ts` upstream.
    pub fn packed_item_id(&self) -> Option<String> {
        match self.tmdb_ref() {
            Some((Kind::Movie, number)) => Some(format!("a11201{number:012x}ffffffff000000")),
            Some((Kind::Series, number)) => Some(format!("a12202{number:012x}ffffffff000000")),
            None => self.0.strip_prefix("aio-").map(ToOwned::to_owned),
        }
    }

    /// The id AIOStreams gives a season of a TMDB series.
    pub fn packed_season_id(&self, season: u32) -> Option<String> {
        let (Kind::Series, number) = self.tmdb_ref()? else {
            return None;
        };
        let season = u16::try_from(season).ok()?;
        if season == u16::MAX {
            return None;
        }
        Some(format!("a13202{number:012x}{season:04x}ffff000000"))
    }

    /// The id AIOStreams gives an episode of a TMDB series.
    pub fn packed_episode_id(&self, season: u32, episode: u32) -> Option<String> {
        let (Kind::Series, number) = self.tmdb_ref()? else {
            return None;
        };
        let (season, episode) = (u16::try_from(season).ok()?, u16::try_from(episode).ok()?);
        if season == u16::MAX || episode == u16::MAX {
            return None;
        }
        Some(format!(
            "a14202{number:012x}{season:04x}{episode:04x}000000"
        ))
    }

    /// The other way round. None for an id that is packed in any other way.
    pub fn from_packed(item_id: &str) -> Option<Self> {
        let number = u64::from_str_radix(item_id.get(6..18)?, 16).ok()?;
        [Kind::Movie, Kind::Series]
            .map(|kind| Self::tmdb(kind, number))
            .into_iter()
            .find(|id| id.packed_item_id().as_deref() == Some(item_id))
    }
}

/// The id AIOStreams gives a film, or one episode, by its number at IMDb. Most places where it looks for versions, and all
/// that have subtitles, only know those numbers: asked by the TMDB number a series has hardly any versions and no words.
pub fn imdb_item_id(imdb_id: &str, episode: Option<(u32, u32)>) -> Option<String> {
    let digits = imdb_id.strip_prefix("tt")?;
    // It writes them with seven digits or more, and never with more noughts than that takes.
    let is_plain = (7..=12).contains(&digits.len())
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && (digits.len() == 7 || !digits.starts_with('0'));
    if !is_plain {
        return None;
    }
    let number: u64 = digits.parse().ok()?;
    let Some((season, episode)) = episode else {
        return Some(format!("a11101{number:012x}ffffffff000000"));
    };
    let (season, episode) = (u16::try_from(season).ok()?, u16::try_from(episode).ok()?);
    if season == u16::MAX || episode == u16::MAX {
        return None;
    }
    Some(format!(
        "a14102{number:012x}{season:04x}{episode:04x}000000"
    ))
}

/// AIOStreams ids are 32 lowercase hex characters.
pub fn is_item_id(text: &str) -> bool {
    text.len() == 32
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Title {
    pub id: TitleId,
    pub kind: Kind,
    pub name: String,
    /// Original-language name (`original_title` / `original_name` at TMDB).
    #[serde(default)]
    pub original_name: Option<String>,
    /// True once details were read with `original_name` and own-language name fallback.
    #[serde(default)]
    pub has_original_name: bool,
    pub imdb_id: Option<String>,
    pub year: Option<String>,
    /// Only for a series that has ended, in another year than it began.
    pub last_year: Option<String>,
    /// `2024-03-01`
    pub released: Option<String>,
    /// Earliest home release date (`YYYY-MM-DD`): TMDB digital/physical/TV release (types 4, 5, 6)
    /// for a movie, or first episode air date for a series.
    #[serde(default)]
    pub home_release: Option<String>,
    /// TMDB film collection id (movies only).
    #[serde(default)]
    pub collection: Option<u64>,
    /// True once details were read with release dates and collection info.
    #[serde(default)]
    pub has_release_info: bool,
    /// True once details were read with TMDB keywords (used to split TV genre 10765).
    #[serde(default)]
    pub has_genre_keywords: bool,
    pub minutes: Option<u32>,
    pub genres: Vec<String>,
    pub synopsis: String,
    pub cast: Vec<String>,
    /// Movie directors or series creators (empty when unknown).
    #[serde(default)]
    pub directors: Vec<String>,
    pub popularity: f64,
    /// TMDB vote average (0..=10); used for recommender quality (screen stars remain IMDb's).
    #[serde(default)]
    pub vote_average: f64,
    /// TMDB vote count; used for recommender quality and vote floors.
    #[serde(default)]
    pub vote_count: u32,
    /// TMDB status (e.g. `"Released"`, `"Returning Series"`, `"Ended"`).
    #[serde(default)]
    pub status: Option<String>,
    /// True once TMDB `watch/providers` was read for this title.
    #[serde(default)]
    pub has_providers_info: bool,
    /// Uppercase 2-letter country codes where TMDB lists at least one `flatrate`, `free`, or `ads` provider.
    #[serde(default)]
    pub provider_countries: Vec<String>,
    /// A YouTube key.
    pub trailer: Option<String>,
    /// The language it was made in.
    pub language: Option<String>,
    /// Of a series: the seasons that have started, without specials.
    pub seasons: Vec<SeasonSize>,
    pub art: Art,
}

impl Title {
    pub fn episode_count(&self) -> u32 {
        self.seasons.iter().map(|season| season.episodes).sum()
    }

    /// Lays the words and artwork of one language over these. What that language lacks stays as it is.
    pub fn speak(&mut self, text: TitleText) {
        if let Some(name) = text.name.filter(|word| !word.trim().is_empty()) {
            self.name = name;
        }
        if let Some(synopsis) = text.synopsis.filter(|word| !word.trim().is_empty()) {
            self.synopsis = synopsis;
        }
        self.art.titled = text.titled.or(self.art.titled.take());
        self.art.poster = text.poster.or(self.art.poster.take());
        self.art.logo = text.logo.or(self.art.logo.take());
    }

    /// Whether this title can be watched at home today (default 12-month home release fallback).
    pub fn is_out(&self, today: &str) -> bool {
        self.is_out_with_fallback(today, 12)
    }

    /// Whether this title can be watched at home today.
    /// A movie counts as out when TMDB lists a digital/physical/TV release up to today, or when it came
    /// out more than `fallback_months` ago. A series counts as out once its first air date is today or earlier.
    pub fn is_out_with_fallback(&self, today: &str, fallback_months: u32) -> bool {
        match self.kind {
            Kind::Series => self
                .released
                .as_deref()
                .is_some_and(|day| !day.is_empty() && day <= today),
            Kind::Movie => {
                if !self.has_release_info || self.id.tmdb_ref().is_none() {
                    return self
                        .released
                        .as_deref()
                        .is_some_and(|day| !day.is_empty() && day <= today);
                }
                if self
                    .home_release
                    .as_deref()
                    .is_some_and(|day| !day.is_empty() && day <= today)
                {
                    return true;
                }
                self.released
                    .as_deref()
                    .is_some_and(|day| is_older_than_months(day, today, fallback_months))
            }
        }
    }

    /// The known future date (`YYYY-MM-DD`) when this title comes out, if it is not out at home yet.
    pub fn out_on(&self, today: &str) -> Option<String> {
        self.out_on_with_fallback(today, 12)
    }

    pub fn out_on_with_fallback(&self, today: &str, fallback_months: u32) -> Option<String> {
        if self.is_out_with_fallback(today, fallback_months) {
            return None;
        }
        let future = |day: Option<&str>| {
            day.filter(|day| !day.is_empty() && *day > today)
                .map(ToOwned::to_owned)
        };
        match self.kind {
            Kind::Series => future(self.released.as_deref()),
            Kind::Movie => {
                future(self.home_release.as_deref()).or_else(|| future(self.released.as_deref()))
            }
        }
    }
}

fn is_older_than_months(day: &str, today: &str, months: u32) -> bool {
    let (Some(released), Some(now)) = (
        recommender::Date::parse(day),
        recommender::Date::parse(today),
    ) else {
        return false;
    };
    released < now.subtract_months(months)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeasonSize {
    pub number: u32,
    pub episodes: u32,
    /// Total planned episodes in this season (including unaired); None on legacy cached rows.
    #[serde(default)]
    pub total_episodes: Option<u32>,
}

/// A title in one language.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TitleText {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub synopsis: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub titled: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logo: Option<Logo>,
}

/// A two-letter code, as TMDB lists them.
pub fn is_language(code: &str) -> bool {
    code.len() == 2 && code.bytes().all(|byte| byte.is_ascii_lowercase())
}

/// File names at TMDB, chosen once and then the same for everyone.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Art {
    /// A wide picture that carries the title.
    pub titled: Option<String>,
    /// A wide picture without words.
    pub clean: Option<String>,
    pub poster: Option<String>,
    pub logo: Option<Logo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Logo {
    pub file: String,
    /// Width divided by height.
    pub ratio: f64,
}

/// What a card shows. Every step has a next best one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ArtKind {
    /// A wide picture with the title in it.
    Titled,
    /// A clean wide picture, with the logo to lay over it.
    Logo,
    /// The same, with the title as text. Also when there is no picture at all.
    Text,
    /// Only an upright poster.
    Poster,
}

impl Art {
    pub fn kind(&self) -> ArtKind {
        if self.titled.is_some() {
            return ArtKind::Titled;
        }
        match (&self.clean, &self.logo, &self.poster) {
            (Some(_), Some(_), _) => ArtKind::Logo,
            (None, _, Some(_)) => ArtKind::Poster,
            _ => ArtKind::Text,
        }
    }

    pub fn card_file(&self) -> Option<&str> {
        match self.kind() {
            ArtKind::Titled => self.titled.as_deref(),
            ArtKind::Logo | ArtKind::Text => self.clean.as_deref(),
            ArtKind::Poster => self.poster.as_deref(),
        }
    }

    /// Behind the large title: without words when there is such a picture.
    pub fn hero_file(&self) -> Option<&str> {
        self.clean
            .as_deref()
            .or(self.titled.as_deref())
            .or(self.poster.as_deref())
    }
}

/// The episodes of a series that are out. Shared by everyone. Words as in `Title`: English or the original.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Show {
    pub seasons: Vec<Season>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Season {
    pub number: u32,
    pub episodes: Vec<Episode>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Episode {
    pub number: u32,
    pub name: String,
    pub minutes: Option<u32>,
    pub synopsis: String,
    pub still: Option<String>,
    /// ISO date (`YYYY-MM-DD`) when this episode aired, if known.
    #[serde(default)]
    pub air_date: Option<String>,
}

impl Show {
    pub fn season(&self, number: u32) -> Option<&Season> {
        self.seasons.iter().find(|season| season.number == number)
    }

    pub fn episode(&self, season: u32, number: u32) -> Option<&Episode> {
        self.season(season)?
            .episodes
            .iter()
            .find(|episode| episode.number == number)
    }

    /// The first one after this, also in a later season. Specials are never next.
    pub fn after(&self, season: u32, number: u32) -> Option<(u32, &Episode)> {
        for next in &self.seasons {
            if next.number == 0 || next.number < season {
                continue;
            }
            for episode in &next.episodes {
                if next.number > season || episode.number > number {
                    return Some((next.number, episode));
                }
            }
        }
        None
    }

    pub fn speak(&mut self, texts: Vec<EpisodeText>) {
        for text in texts {
            let Some(season) = self
                .seasons
                .iter_mut()
                .find(|season| season.number == text.season)
            else {
                continue;
            };
            let Some(episode) = season
                .episodes
                .iter_mut()
                .find(|episode| episode.number == text.number)
            else {
                continue;
            };
            if let Some(name) = text.name {
                episode.name = name;
            }
            if let Some(synopsis) = text.synopsis {
                episode.synopsis = synopsis;
            }
        }
    }
}

/// An episode in one other language.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EpisodeText {
    pub season: u32,
    pub number: u32,
    pub name: Option<String>,
    pub synopsis: Option<String>,
}

/// IMDb's score in tenths, so 84 is 8.4 out of 10.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rating {
    pub tenths: u32,
    pub votes: u32,
}

/// With IMDb's id.
pub type Rated = (String, Rating);

/// Fewer votes than this say too little to show.
pub const VOTES_MIN: u32 = 1000;

impl Rating {
    /// Out of 5, with one decimal. Halves go up.
    pub fn out_of_five(self) -> Option<f64> {
        if self.votes < VOTES_MIN {
            return None;
        }
        Some(f64::from(self.tenths.div_ceil(2)) / 10.0)
    }
}

/// Whole sentences only, so a card never ends in the middle of a thought.
pub fn shorten(text: &str, chars_max: usize) -> String {
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= chars_max {
        return clean;
    }
    let mut kept = String::new();
    for sentence in clean.split_inclusive(". ") {
        let is_full = (kept.chars().count() + sentence.trim_end().chars().count()) > chars_max;
        if is_full && !kept.is_empty() {
            break;
        }
        kept.push_str(sentence);
    }
    kept.trim_end().to_owned()
}

/// Cuts already whitespace-collapsed text at the last space so the result plus `…` is at most
/// `chars_max` characters long.
pub(crate) fn cut_at_space(clean: &str, chars_max: usize) -> String {
    if clean.chars().count() <= chars_max {
        return clean.to_owned();
    }
    if chars_max == 0 {
        return String::new();
    }
    let body_max = chars_max - 1;
    let split_at = clean
        .char_indices()
        .nth(body_max)
        .map_or(clean.len(), |(byte_idx, _)| byte_idx);
    let head = clean.get(..split_at).unwrap_or("");
    let next_is_space = clean
        .get(split_at..)
        .and_then(|rest| rest.chars().next())
        .is_some_and(|letter| letter == ' ');
    let kept = if next_is_space {
        head
    } else if let Some(space_idx) = head.rfind(' ') {
        head.get(..space_idx).unwrap_or(head)
    } else {
        head
    };
    let mut out = kept.trim_end().to_owned();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_id_forms_pass() {
        for good in [
            "movie-603",
            "series-1396",
            "aio-a112010000000f504cffffffff000000",
        ] {
            assert_eq!(TitleId::parse(good).unwrap().as_str(), good);
        }
        for bad in [
            "",
            "movie-",
            "movie-0603",
            "movie-99999999999",
            "movie-6 3",
            "movie-603/../x",
            "tv-1",
            "aio-A112010000000f504cffffffff000000",
            "aio-..",
            "movie-６03",
        ] {
            assert!(TitleId::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn packed_ids_are_the_ones_the_real_server_gave() {
        assert_eq!(
            TitleId::tmdb(Kind::Movie, 1_003_596)
                .packed_item_id()
                .unwrap(),
            "a112010000000f504cffffffff000000"
        );
        assert_eq!(
            TitleId::tmdb(Kind::Series, 224_377)
                .packed_item_id()
                .unwrap(),
            "a12202000000036c79ffffffff000000"
        );
        assert_eq!(
            TitleId::tmdb(Kind::Series, 1396)
                .packed_episode_id(2, 5)
                .unwrap(),
            "a1420200000000057400020005000000"
        );
        assert!(
            TitleId::tmdb(Kind::Movie, 1)
                .packed_episode_id(1, 1)
                .is_none()
        );
    }

    #[test]
    fn a_film_and_an_episode_can_be_asked_for_by_their_imdb_number() {
        assert_eq!(
            imdb_item_id("tt0094226", None).unwrap(),
            "a11101000000017012ffffffff000000"
        );
        assert_eq!(
            imdb_item_id("tt27497448", Some((1, 6))).unwrap(),
            "a14102000001a393e800010006000000"
        );
        for bad in [
            "",
            "tt",
            "tt123",
            "0094226",
            "tt00094226",
            "tt009422x",
            "nm0094226",
            "tt1234567890123",
            "tt009422６",
        ] {
            assert_eq!(imdb_item_id(bad, None), None, "{bad}");
        }
        assert_eq!(imdb_item_id("tt0094226", Some((65_535, 1))), None);
        assert_eq!(imdb_item_id("tt0094226", Some((1, 70_000))), None);
    }

    #[test]
    fn packed_ids_can_be_read_back() {
        for id in [
            TitleId::tmdb(Kind::Movie, 1_003_596),
            TitleId::tmdb(Kind::Series, 224_377),
        ] {
            assert_eq!(
                TitleId::from_packed(&id.packed_item_id().unwrap()),
                Some(id)
            );
        }
        for other in [
            "b112010000000f504cffffffff000000",
            "a112010000000f504cffffffff000001",
            "é",
            "",
        ] {
            assert_eq!(TitleId::from_packed(other), None);
        }
    }

    #[test]
    fn art_falls_back_step_by_step() {
        let file = |name: &str| Some(name.to_owned());
        let logo = Some(Logo {
            file: "logo.png".into(),
            ratio: 2.0,
        });
        let mut art = Art {
            titled: file("t"),
            clean: file("c"),
            poster: file("p"),
            logo,
        };
        assert_eq!((art.kind(), art.card_file()), (ArtKind::Titled, Some("t")));
        assert_eq!(art.hero_file(), Some("c"));
        art.titled = None;
        assert_eq!((art.kind(), art.card_file()), (ArtKind::Logo, Some("c")));
        art.logo = None;
        assert_eq!((art.kind(), art.card_file()), (ArtKind::Text, Some("c")));
        art.clean = None;
        assert_eq!((art.kind(), art.card_file()), (ArtKind::Poster, Some("p")));
        assert_eq!(art.hero_file(), Some("p"));
        art.poster = None;
        assert_eq!((art.kind(), art.card_file()), (ArtKind::Text, None));
    }

    #[test]
    fn ratings_are_half_of_imdb_with_one_decimal() {
        let five = |tenths, votes| Rating { tenths, votes }.out_of_five();
        assert_eq!(five(84, 5000), Some(4.2));
        assert_eq!(five(85, 5000), Some(4.3));
        assert_eq!(five(100, 5000), Some(5.0));
        assert_eq!(five(84, 999), None);
    }

    #[test]
    fn synopses_end_after_a_sentence() {
        assert_eq!(shorten("One. Two  three.", 100), "One. Two three.");
        assert_eq!(
            shorten("One is here. Two is there. Three.", 27),
            "One is here. Two is there."
        );
        assert_eq!(
            shorten("A long first sentence stays whole. Second.", 10),
            "A long first sentence stays whole."
        );
    }

    #[test]
    fn text_is_cut_at_the_last_space_with_an_ellipsis() {
        assert_eq!(cut_at_space("alpha beta gamma delta", 11), "alpha beta…");
        assert_eq!(cut_at_space("alpha beta gamma delta", 10), "alpha…");
        assert_eq!(cut_at_space("ééé ééé ééé", 8), "ééé ééé…");
        assert_eq!(cut_at_space("short", 80), "short");
        assert_eq!(cut_at_space("anything", 0), "");
        assert_eq!(
            cut_at_space(&"x".repeat(50), 10),
            format!("{}…", "x".repeat(9))
        );
        // A film card still gets its whole first sentence, however long.
        assert_eq!(
            shorten("One endless thought about a film", 10),
            "One endless thought about a film"
        );
    }

    #[test]
    fn home_release_rules_distinguish_cinema_future_and_home_titles() {
        let today = "2026-12-29";
        let make = |kind, released: Option<&str>, home_release: Option<&str>| Title {
            id: TitleId::tmdb(kind, 1),
            kind,
            name: "Example".into(),
            original_name: None,
            has_original_name: true,
            imdb_id: None,
            year: released.and_then(|day| day.get(..4)).map(ToOwned::to_owned),
            last_year: None,
            released: released.map(ToOwned::to_owned),
            home_release: home_release.map(ToOwned::to_owned),
            collection: None,
            has_release_info: true,
            has_genre_keywords: true,
            minutes: Some(100),
            genres: Vec::new(),
            synopsis: String::new(),
            cast: Vec::new(),
            directors: Vec::new(),
            popularity: 1.0,
            vote_average: 7.5,
            vote_count: 500,
            status: Some("Released".into()),
            has_providers_info: true,
            provider_countries: vec!["NL".into()],
            trailer: None,
            language: Some("en".into()),
            seasons: Vec::new(),
            art: Art::default(),
        };

        // Recent film only in cinemas: not out at home, no future home date known.
        let cinema_only = make(Kind::Movie, Some("2026-11-20"), None);
        assert!(!cinema_only.is_out(today));
        assert_eq!(cinema_only.out_on(today), None);

        // In cinemas now, digital release known for next year.
        let known_digital = make(Kind::Movie, Some("2026-11-20"), Some("2027-03-12"));
        assert!(!known_digital.is_out(today));
        assert_eq!(known_digital.out_on(today).as_deref(), Some("2027-03-12"));

        // Future movie without digital date yet: shows theatrical date as out_on.
        let future_film = make(Kind::Movie, Some("2027-05-01"), None);
        assert!(!future_film.is_out(today));
        assert_eq!(future_film.out_on(today).as_deref(), Some("2027-05-01"));

        // Home release today or earlier -> out.
        let digital_today = make(Kind::Movie, Some("2026-10-01"), Some("2026-12-29"));
        assert!(digital_today.is_out(today));
        assert_eq!(digital_today.out_on(today), None);

        // Released more than a year ago without TMDB home release dates -> out;
        // released exactly one year ago -> not more than a year ago.
        let older_than_year = make(Kind::Movie, Some("2025-12-28"), None);
        assert!(older_than_year.is_out(today));
        let exactly_a_year = make(Kind::Movie, Some("2025-12-29"), None);
        assert!(!exactly_a_year.is_out(today));

        // Series counts as out once its first episode aired.
        let future_series = make(Kind::Series, Some("2027-03-12"), Some("2027-03-12"));
        assert!(!future_series.is_out(today));
        assert_eq!(future_series.out_on(today).as_deref(), Some("2027-03-12"));
        let aired_series = make(Kind::Series, Some("2026-12-29"), Some("2026-12-29"));
        assert!(aired_series.is_out(today));
        assert_eq!(aired_series.out_on(today), None);

        // Older saved title (before Round 4) falls back to primary release date until backfilled.
        let mut legacy = make(Kind::Movie, Some("2026-06-01"), None);
        legacy.has_release_info = false;
        assert!(legacy.is_out(today));

        // #92: Series out check uses only first air date (`released`), ignoring `home_release` and `status`.
        let mut future_series_early_home =
            make(Kind::Series, Some("2027-01-10"), Some("2026-01-01"));
        future_series_early_home.status = Some("Returning Series".into());
        assert!(!future_series_early_home.is_out(today));
        assert_eq!(
            future_series_early_home.out_on(today).as_deref(),
            Some("2027-01-10")
        );
        let mut aired_planned_series = make(Kind::Series, Some("2026-12-29"), None);
        aired_planned_series.status = Some("Planned".into());
        assert!(aired_planned_series.is_out(today));
    }
}
