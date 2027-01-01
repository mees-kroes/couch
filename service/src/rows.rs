//! Which rows the main page has and what is in them, best first. No input or output in here.
//! A row has a key and values, which the app turns into words in the viewer's language.
//! A row holds more titles than fit: `pages.rs` leaves out what was watched since or is higher on the page.
use std::collections::{HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use crate::{
    taste::{LikeList, Taste},
    title::{Kind, Rating, Title, TitleId},
    tmdb::ENGLISH,
};

/// Titles held per row, about three times what is shown.
const HELD: usize = 60;
const EVENING_MINUTES: u32 = 135;
/// "Right now" reaches back this many years, the current one included.
const RECENT_YEARS: i32 = 2;
const RECENT_VOTES_MIN: u32 = 5000;
/// Ratings may move a title as much as half a list of similar titles.
const RATING_WEIGHT: f64 = 0.5;
/// In "Because you like <genre>", appearing in similar lists counts for at most half a point.
const GENRE_SIMILAR_MAX: f64 = 0.5;
/// IMDb votes on a logarithmic scale: 0 at or below 2,000, 1 at or above 1,000,000.
const FAME_VOTES_MIN: f64 = 2_000.0;
const FAME_VOTES_MAX: f64 = 1_000_000.0;
/// How well known a title is counts as much as one more similar list.
const FAME_WEIGHT: f64 = 1.0;
const BEST_NOW_FAME_WEIGHT: f64 = 0.5;
/// Titles in a language the viewer never watched and did not list for audio come later.
const LANGUAGE_PENALTY: f64 = 0.8;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RowPlan {
    pub id: String,
    pub name: RowName,
    pub titles: Vec<TitleId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "key", content = "values", rename_all = "snake_case")]
pub enum RowName {
    ContinueWatching,
    ForYou,
    MoviesForYou,
    SeriesForYou,
    SeriesToStart,
    GreatsForYou,
    ThinkYouLike,
    /// With the liked title. The page adds its name in the right language.
    BecauseYouWatched {
        id: TitleId,
        title: String,
    },
    BecauseYouSaved {
        id: TitleId,
        title: String,
    },
    BecauseYouLikeGenre {
        genre: String,
    },
    PopularMovies,
    PopularSeries,
    Greats,
    HighlyRatedGenre {
        genre: String,
    },
    /// Popular now, and on a streaming service in this country.
    StreamingInCountry {
        country: String,
    },
    NewAtHome,
    Genre {
        genre: String,
    },
    FromCountry {
        country: String,
    },
    ShortFilms,
    ShortSeries,
    TrueStory,
    Classics,
    WhichLiked,
    TopInCountry {
        list: String,
        country: String,
    },
    BestNow,
    MovieTonight,
    Saved,
    ListStarted,
    ListMovies,
    ListSeries,
    ListSoon,
    PopularNow,
    SearchResults,
}

impl RowName {
    /// The title that the name of the row speaks of.
    pub fn about(&self) -> Option<&TitleId> {
        match self {
            Self::BecauseYouWatched { id, .. } | Self::BecauseYouSaved { id, .. } => Some(id),
            _ => None,
        }
    }

    pub fn say(&mut self, name: &str) {
        if let Self::BecauseYouWatched { title, .. } | Self::BecauseYouSaved { title, .. } = self {
            name.clone_into(title);
        }
    }
}

/// A great title and its genres. Known before its other details are.
#[derive(Debug, Clone, PartialEq)]
pub struct Great {
    pub id: TitleId,
    pub genres: Vec<String>,
    pub rating: Rating,
}

/// A genre, with titles of it.
pub type GenreList = (String, Vec<TitleId>);

pub struct Ingredients<'pool> {
    pub taste: &'pool Taste,
    /// What this profile started or watched. No row holds any of it.
    pub touched: &'pool HashSet<TitleId>,
    /// The lists of similar titles, by liked title, latest first.
    pub similar: &'pool [LikeList],
    pub counts: &'pool HashMap<TitleId, f64>,
    /// From the popular and trending lists, most popular first.
    pub popular: &'pool [TitleId],
    pub streaming: &'pool [TitleId],
    pub country: &'pool str,
    /// Best first.
    pub greats: &'pool [Great],
    /// Well rated titles of a genre, best first.
    pub by_genre: &'pool [GenreList],
    /// Everything in any list. Titles without details in here are left out.
    pub titles: &'pool HashMap<TitleId, Title>,
    pub ratings: &'pool HashMap<TitleId, Rating>,
    /// Original languages this profile watched or listed under audio (lower-case ISO codes).
    pub known_languages: &'pool HashSet<String>,
    /// `2026-12-29`
    pub today: &'pool str,
    pub day_number: i64,
}

fn fame_of(votes: u32) -> f64 {
    let votes = f64::from(votes);
    if votes <= FAME_VOTES_MIN {
        return 0.0;
    }
    if votes >= FAME_VOTES_MAX {
        return 1.0;
    }
    ((votes / FAME_VOTES_MIN).ln() / (FAME_VOTES_MAX / FAME_VOTES_MIN).ln()).clamp(0.0, 1.0)
}

fn normalized_language(language: Option<&str>) -> Option<String> {
    let code = language?.trim().to_ascii_lowercase();
    (!code.is_empty() && code != "xx").then_some(code)
}

impl Ingredients<'_> {
    fn stars(&self, id: &TitleId) -> f64 {
        self.ratings
            .get(id)
            .filter(|rating| rating.votes >= RECENT_VOTES_MIN)
            .map_or(0.5, |rating| f64::from(rating.tenths) / 100.0)
    }

    fn fame(&self, id: &TitleId) -> f64 {
        self.ratings
            .get(id)
            .map_or(0.0, |rating| fame_of(rating.votes))
    }

    fn language_penalty(&self, title: &Title) -> f64 {
        let Some(code) = normalized_language(title.language.as_deref()) else {
            return 0.0;
        };
        if code == ENGLISH || self.known_languages.contains(&code) {
            0.0
        } else {
            LANGUAGE_PENALTY
        }
    }

    fn score_with(&self, title: &Title, count: f64) -> f64 {
        count
            + self.taste.fit(title)
            + RATING_WEIGHT * self.stars(&title.id)
            + FAME_WEIGHT * self.fame(&title.id)
            - self.language_penalty(title)
    }

    fn score(&self, title: &Title) -> f64 {
        let count = self.counts.get(&title.id).copied().unwrap_or(0.0);
        self.score_with(title, count)
    }

    fn genre_score(&self, title: &Title) -> f64 {
        let count = self
            .counts
            .get(&title.id)
            .copied()
            .unwrap_or(0.0)
            .min(GENRE_SIMILAR_MAX);
        self.score_with(title, count)
    }

    /// Those that are out and fit, with the highest value first.
    fn best(&self, fits: impl Fn(&Title) -> bool, value: impl Fn(&Title) -> f64) -> Vec<TitleId> {
        let mut list: Vec<(&TitleId, f64)> = self
            .titles
            .values()
            .filter(|title| {
                title.is_out(self.today) && !self.touched.contains(&title.id) && fits(title)
            })
            .map(|title| (&title.id, value(title)))
            .collect();
        list.sort_by(|one, other| other.1.total_cmp(&one.1).then_with(|| one.0.cmp(other.0)));
        list.into_iter()
            .take(HELD * 2)
            .map(|(id, _)| id.clone())
            .collect()
    }
}

fn row(id: impl Into<String>, name: RowName, titles: Vec<TitleId>) -> RowPlan {
    RowPlan {
        id: id.into(),
        name,
        titles,
    }
}

/// What is in several similar lists first, then what is popular and fits the genres.
fn for_you(from: &Ingredients<'_>, kind: Kind) -> Vec<TitleId> {
    let mut list = from.best(
        |title| title.kind == kind && from.counts.contains_key(&title.id),
        |title| from.score(title),
    );
    let popular: HashSet<&TitleId> = from.popular.iter().collect();
    let more = from.best(
        |title| {
            title.kind == kind
                && popular.contains(&title.id)
                && !from.counts.contains_key(&title.id)
        },
        |title| from.score(title),
    );
    list.extend(more);
    list.truncate(HELD * 2);
    list
}

fn popular(from: &Ingredients<'_>, kind: Kind) -> Vec<TitleId> {
    let is_kind = |id: &&TitleId| from.titles.get(id).is_some_and(|title| title.kind == kind);
    from.popular
        .iter()
        .filter(is_kind)
        .take(HELD * 2)
        .cloned()
        .collect()
}

fn greats(from: &Ingredients<'_>) -> Vec<TitleId> {
    let mut list: Vec<(&Great, f64)> = from
        .greats
        .iter()
        .filter_map(|great| {
            let title = from.titles.get(&great.id)?;
            if !title.is_out(from.today) || from.touched.contains(&great.id) {
                return None;
            }
            let genres: Vec<&str> = great.genres.iter().map(String::as_str).collect();
            let mut value = f64::from(great.rating.tenths) / 100.0;
            if !from.taste.is_empty() {
                value += 0.2 * from.taste.genre_fit(&genres);
            }
            value -= from.language_penalty(title);
            Some((great, value))
        })
        .collect();
    list.sort_by(|one, other| other.1.total_cmp(&one.1));
    list.into_iter()
        .take(HELD * 2)
        .map(|(great, _)| great.id.clone())
        .collect()
}

/// The best of all time, those of the genres someone likes first.
pub fn greats_by_taste(greats: &[Great], taste: &Taste) -> Vec<TitleId> {
    let value = |great: &Great| {
        let genres: Vec<&str> = great.genres.iter().map(String::as_str).collect();
        f64::from(great.rating.tenths) / 100.0 + 0.2 * taste.genre_fit(&genres)
    };
    let mut list: Vec<(&Great, f64)> = greats.iter().map(|great| (great, value(great))).collect();
    // The sort is stable, so without a taste the order stays the one of the list itself.
    if !taste.is_empty() {
        list.sort_by(|one, other| other.1.total_cmp(&one.1));
    }
    list.into_iter()
        .map(|(great, _)| great.id.clone())
        .collect()
}

fn of_genre(from: &Ingredients<'_>, name: &str, listed: &[TitleId]) -> Vec<TitleId> {
    let listed: HashSet<&TitleId> = listed.iter().collect();
    from.best(
        |title| {
            title.genres.iter().any(|genre| genre == name)
                && (listed.contains(&title.id) || from.counts.contains_key(&title.id))
        },
        |title| from.genre_score(title),
    )
}

fn best_now(from: &Ingredients<'_>) -> Vec<TitleId> {
    let this_year: i32 = from
        .today
        .get(..4)
        .and_then(|year| year.parse().ok())
        .unwrap_or(0);
    let is_recent = |title: &Title| {
        let last = title.last_year.as_ref().or(title.year.as_ref());
        last.and_then(|year| year.parse::<i32>().ok())
            .is_some_and(|year| year > this_year - RECENT_YEARS)
    };
    let has_votes = |title: &Title| {
        from.ratings
            .get(&title.id)
            .is_some_and(|rating| rating.votes >= RECENT_VOTES_MIN)
    };
    from.best(
        |title| is_recent(title) && has_votes(title),
        |title| {
            from.stars(&title.id) + BEST_NOW_FAME_WEIGHT * from.fame(&title.id)
                - from.language_penalty(title)
        },
    )
}

/// Source order from 1 (first) to 0 (last), plus how well known, plus stars, minus unfamiliar-language loss.
fn because(from: &Ingredients<'_>, list: &[TitleId]) -> Vec<TitleId> {
    struct Ranked<'id> {
        id: &'id TitleId,
        place: usize,
        value: f64,
    }
    let last = list.len().saturating_sub(1) as f64;
    let mut seen = HashSet::new();
    let mut scored: Vec<Ranked<'_>> = list
        .iter()
        .enumerate()
        .filter_map(|(place, id)| {
            if !seen.insert(id) {
                return None;
            }
            let title = from.titles.get(id)?;
            if !title.is_out(from.today) || from.touched.contains(id) {
                return None;
            }
            let order = if last > 0.0 {
                1.0 - place as f64 / last
            } else {
                1.0
            };
            let value =
                order + FAME_WEIGHT * from.fame(id) + from.stars(id) - from.language_penalty(title);
            Some(Ranked { id, place, value })
        })
        .collect();
    scored.sort_by(|one, other| {
        other
            .value
            .total_cmp(&one.value)
            .then_with(|| one.place.cmp(&other.place))
    });
    scored.into_iter().map(|entry| entry.id.clone()).collect()
}

/// Short enough for an evening. Another third of the best ones every day.
fn tonight(from: &Ingredients<'_>) -> Vec<TitleId> {
    let fits = |title: &Title| {
        title.kind == Kind::Movie
            && title
                .minutes
                .is_some_and(|minutes| (60..=EVENING_MINUTES).contains(&minutes))
    };
    let mut turns: [Vec<TitleId>; 3] = Default::default();
    for (place, id) in from
        .best(fits, |title| from.score(title))
        .into_iter()
        .enumerate()
    {
        if let Some(turn) = turns.get_mut(place % 3) {
            turn.push(id);
        }
    }
    turns.rotate_left(usize::try_from(from.day_number.rem_euclid(3)).unwrap_or(0));
    turns.into_iter().flatten().collect()
}

/// Appends from `candidates` up to `limit` total items, keeping at most two titles from any TMDB
/// collection and never placing two of the same collection next to each other.
pub fn extend_with_variety(
    kept: &mut Vec<TitleId>,
    candidates: &[TitleId],
    limit: usize,
    titles: &HashMap<TitleId, Title>,
) {
    if kept.len() >= limit {
        return;
    }
    let mut counts: HashMap<u64, usize> = HashMap::new();
    let mut last_collection: Option<u64> = None;
    for id in kept.iter() {
        let collection = titles.get(id).and_then(|title| title.collection);
        if let Some(col) = collection {
            *counts.entry(col).or_default() += 1;
        }
        last_collection = collection;
    }
    let mut deferred: VecDeque<(TitleId, u64)> = VecDeque::new();
    let flush_deferred = |kept: &mut Vec<TitleId>,
                          deferred: &mut VecDeque<(TitleId, u64)>,
                          counts: &mut HashMap<u64, usize>,
                          last_collection: &mut Option<u64>| {
        while kept.len() < limit
            && let Some(pos) = deferred
                .iter()
                .position(|(_, col)| Some(*col) != *last_collection)
        {
            let Some((id, col)) = deferred.remove(pos) else {
                break;
            };
            *counts.entry(col).or_default() += 1;
            kept.push(id);
            *last_collection = Some(col);
        }
    };
    for id in candidates {
        if kept.len() >= limit {
            break;
        }
        if kept.contains(id) || deferred.iter().any(|(held, _)| held == id) {
            continue;
        }
        let collection = titles.get(id).and_then(|title| title.collection);
        match collection {
            None => {
                kept.push(id.clone());
                last_collection = None;
                flush_deferred(kept, &mut deferred, &mut counts, &mut last_collection);
            }
            Some(col) => {
                let emitted = counts.get(&col).copied().unwrap_or(0);
                let pending = deferred.iter().filter(|(_, held)| *held == col).count();
                if emitted + pending >= 2 {
                    continue;
                }
                if last_collection == Some(col) {
                    deferred.push_back((id.clone(), col));
                } else {
                    *counts.entry(col).or_default() += 1;
                    kept.push(id.clone());
                    last_collection = Some(col);
                    flush_deferred(kept, &mut deferred, &mut counts, &mut last_collection);
                }
            }
        }
    }
}

/// Keeps at most two titles from any TMDB collection, never next to each other.
pub fn diversify(ids: Vec<TitleId>, titles: &HashMap<TitleId, Title>) -> Vec<TitleId> {
    let mut kept = Vec::with_capacity(ids.len());
    extend_with_variety(&mut kept, &ids, usize::MAX, titles);
    kept
}

/// All rows below Continue watching, in order.
pub fn plan(from: &Ingredients<'_>) -> Vec<RowPlan> {
    let mut rows = all_rows(from);
    for row in &mut rows {
        row.titles.retain(|id| {
            !from.touched.contains(id)
                && from
                    .titles
                    .get(id)
                    .is_some_and(|title| title.is_out(from.today))
        });
        row.titles = diversify(std::mem::take(&mut row.titles), from.titles);
        row.titles.truncate(HELD);
    }
    rows
}

fn all_rows(from: &Ingredients<'_>) -> Vec<RowPlan> {
    let streaming = || {
        row(
            "streaming",
            RowName::StreamingInCountry {
                country: from.country.to_owned(),
            },
            from.streaming.to_vec(),
        )
    };
    let best = || row("best", RowName::BestNow, best_now(from));
    let evening = || row("tonight", RowName::MovieTonight, tonight(from));

    if from.taste.is_empty() {
        // Nothing is known about this person, so no row says that it does.
        let mut rows = vec![
            row("movies", RowName::PopularMovies, popular(from, Kind::Movie)),
            row(
                "series",
                RowName::PopularSeries,
                popular(from, Kind::Series),
            ),
            row("greats", RowName::Greats, greats(from)),
            streaming(),
            best(),
            evening(),
        ];
        for (genre, titles) in from.by_genre {
            let name = RowName::HighlyRatedGenre {
                genre: genre.clone(),
            };
            rows.push(row(format!("genre-{genre}"), name, titles.clone()));
        }
        return rows;
    }

    let mut because_rows = from.similar.iter().filter_map(|(like, list)| {
        let title = from.titles.get(&like.title)?;
        let name = RowName::BecauseYouWatched {
            id: title.id.clone(),
            title: title.name.clone(),
        };
        Some(row(
            format!("because-{}", title.id.as_str()),
            name,
            because(from, list),
        ))
    });
    let mut genres = from.by_genre.iter().map(|(genre, listed)| {
        let name = RowName::BecauseYouLikeGenre {
            genre: genre.clone(),
        };
        row(
            format!("genre-{genre}"),
            name,
            of_genre(from, genre, listed),
        )
    });
    let like = from.best(
        |title| from.counts.contains_key(&title.id),
        |title| from.score(title),
    );
    let mut rows = vec![
        row("movies", RowName::MoviesForYou, for_you(from, Kind::Movie)),
        row("series", RowName::SeriesForYou, for_you(from, Kind::Series)),
        row("greats", RowName::GreatsForYou, greats(from)),
        row("like", RowName::ThinkYouLike, like),
    ];
    rows.extend(because_rows.next());
    rows.extend(genres.next());
    rows.push(streaming());
    rows.extend(because_rows.next());
    rows.push(evening());
    rows.extend(genres.next());
    rows.push(best());
    rows.extend(because_rows.next());
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::taste::{
        Like, appearances,
        tests::{movie, series},
    };

    fn id(number: u64) -> TitleId {
        TitleId::tmdb(Kind::Movie, number)
    }

    #[test]
    fn without_history_no_row_claims_to_know_you() {
        let titles: HashMap<_, _> = [movie(1, &["drama"], &[]), series(2, &["drama"], 5)]
            .map(|title| (title.id.clone(), title))
            .into();
        let popular = [id(1), TitleId::tmdb(Kind::Series, 2)];
        let rows = plan(&Ingredients {
            taste: &Taste::default(),
            touched: &HashSet::new(),
            similar: &[],
            counts: &HashMap::new(),
            popular: &popular,
            streaming: &[],
            country: "NL",
            greats: &[],
            by_genre: &[("drama".to_owned(), vec![id(1)])],
            titles: &titles,
            ratings: &HashMap::new(),
            known_languages: &HashSet::new(),
            today: "2026-12-29",
            day_number: 0,
        });
        for row in &rows {
            let name = serde_json::to_string(&row.name).unwrap();
            assert!(!name.contains("you"), "{name}");
        }
        assert_eq!(rows[0].titles, [id(1)]);
        assert_eq!(rows[1].titles, [TitleId::tmdb(Kind::Series, 2)]);
    }

    #[test]
    fn what_is_in_most_lists_comes_first() {
        let liked = movie(1, &["crime"], &[]);
        let titles: HashMap<_, _> = [
            liked,
            movie(2, &["crime"], &[]),
            movie(5, &["horror"], &[]),
            movie(6, &["horror"], &[]),
            movie(7, &["crime"], &[]),
        ]
        .map(|title| (title.id.clone(), title))
        .into();
        let like = |number| Like {
            title: id(number),
            weight: 1.0,
            last_ms: 0,
        };
        let similar = [
            (like(1), vec![id(5), id(6), id(7)]),
            (like(2), vec![id(6), id(7)]),
            (like(3), vec![id(6)]),
        ];
        let touched = HashSet::from([id(1), id(2)]);
        let counts = appearances(&similar, &touched);
        let taste = Taste::new(vec![like(1), like(2)], &titles);
        let from = Ingredients {
            taste: &taste,
            touched: &touched,
            similar: &similar,
            counts: &counts,
            popular: &[],
            streaming: &[],
            country: "NL",
            greats: &[],
            by_genre: &[("crime".to_owned(), Vec::new())],
            titles: &titles,
            ratings: &HashMap::new(),
            known_languages: &HashSet::new(),
            today: "2026-12-29",
            day_number: 0,
        };
        let rows = plan(&from);
        // Three lists, two lists and a liked genre, one list.
        assert_eq!(rows[0].titles, [id(6), id(7), id(5)]);
        let genre_row = rows
            .iter()
            .find(|row| {
                row.name
                    == RowName::BecauseYouLikeGenre {
                        genre: "crime".into(),
                    }
            })
            .unwrap();
        assert_eq!(genre_row.titles, [id(7)]);
        assert!(rows.iter().any(|row| matches!(&row.name, RowName::BecauseYouWatched { title, .. } if title == "Movie 1")));
        assert!(
            rows.iter()
                .all(|row| !row.titles.iter().any(|id| touched.contains(id)))
        );
    }

    #[test]
    fn greats_lean_towards_liked_genres() {
        let great = |number, genre: &str, tenths| Great {
            id: id(number),
            genres: vec![genre.to_owned()],
            rating: Rating {
                tenths,
                votes: 500_000,
            },
        };
        let list = [great(1, "drama", 92), great(2, "crime", 85)];
        assert_eq!(greats_by_taste(&list, &Taste::default()), [id(1), id(2)]);
        let liked = movie(9, &["crime"], &[]);
        let titles = HashMap::from([(liked.id.clone(), liked.clone())]);
        let taste = Taste::new(
            vec![Like {
                title: liked.id,
                weight: 1.0,
                last_ms: 0,
            }],
            &titles,
        );
        assert_eq!(greats_by_taste(&list, &taste), [id(2), id(1)]);
    }

    #[test]
    fn the_evening_changes_every_day() {
        let titles: HashMap<_, _> = (1..=30)
            .map(|number| movie(number, &["drama"], &[]))
            .map(|title| (title.id.clone(), title))
            .collect();
        let of_day = |day_number| {
            tonight(&Ingredients {
                taste: &Taste::default(),
                touched: &HashSet::new(),
                similar: &[],
                counts: &HashMap::new(),
                popular: &[],
                streaming: &[],
                country: "NL",
                greats: &[],
                by_genre: &[],
                titles: &titles,
                ratings: &HashMap::new(),
                known_languages: &HashSet::new(),
                today: "2026-12-29",
                day_number,
            })
        };
        assert_ne!(of_day(0), of_day(1));
        assert_eq!(of_day(0), of_day(3));
        assert_eq!(of_day(0).len(), 30);
    }

    #[test]
    fn diversify_caps_collections_at_two_and_never_places_them_adjacent() {
        let mut titles = HashMap::new();
        for number in 1..=5 {
            let mut film = movie(number, &["action"], &[]);
            film.collection = Some(777);
            titles.insert(film.id.clone(), film);
        }
        for number in 10..=13 {
            let film = movie(number, &["drama"], &[]);
            titles.insert(film.id.clone(), film);
        }
        let list = vec![id(1), id(2), id(3), id(4), id(5), id(10), id(11), id(12)];
        assert_eq!(
            diversify(list, &titles),
            [id(1), id(10), id(2), id(11), id(12)]
        );
        // When only titles from one collection exist, only the best one fits (never adjacent).
        assert_eq!(diversify(vec![id(1), id(2), id(3)], &titles), [id(1)]);
    }

    #[test]
    fn plan_excludes_titles_not_out_at_home_from_every_row() {
        let out = movie(1, &["drama"], &[]);
        let mut cinema = movie(2, &["drama"], &[]);
        cinema.released = Some("2026-11-20".into());
        cinema.home_release = None;
        let mut future_show = series(3, &["drama"], 0);
        future_show.released = Some("2027-03-12".into());
        future_show.home_release = Some("2027-03-12".into());
        let titles: HashMap<_, _> = [out, cinema, future_show]
            .map(|title| (title.id.clone(), title))
            .into();
        let rows = plan(&Ingredients {
            taste: &Taste::default(),
            touched: &HashSet::new(),
            similar: &[],
            counts: &HashMap::new(),
            popular: &[id(2), id(1), TitleId::tmdb(Kind::Series, 3)],
            streaming: &[id(2), id(1)],
            country: "NL",
            greats: &[Great {
                id: id(2),
                genres: vec!["drama".into()],
                rating: Rating {
                    tenths: 90,
                    votes: 500_000,
                },
            }],
            by_genre: &[("drama".to_owned(), vec![id(2), id(1)])],
            titles: &titles,
            ratings: &HashMap::new(),
            known_languages: &HashSet::new(),
            today: "2026-12-29",
            day_number: 0,
        });
        for row in &rows {
            assert!(!row.titles.contains(&id(2)), "{row:?}");
            assert!(
                !row.titles.contains(&TitleId::tmdb(Kind::Series, 3)),
                "{row:?}"
            );
        }
        assert_eq!(rows[0].titles, [id(1)]);
    }

    #[test]
    fn fame_lifts_well_known_titles_in_score_and_best_now() {
        assert_eq!(fame_of(0), 0.0);
        assert_eq!(fame_of(2_000), 0.0);
        assert_eq!(fame_of(1_000_000), 1.0);
        assert_eq!(fame_of(2_500_000), 1.0);
        // Geometric mean of 2,000 and 1,000,000 sits at 0.5 on the logarithmic scale.
        assert!((fame_of(44_721) - 0.5).abs() < 0.001);

        let recent = |number| {
            let mut film = movie(number, &["crime"], &[]);
            film.year = Some("2026".into());
            film.released = Some("2026-01-10".into());
            film.home_release = Some("2026-01-10".into());
            film
        };
        let liked_one = movie(1, &["crime"], &[]);
        let liked_two = movie(2, &["crime"], &[]);
        let titles: HashMap<_, _> = [
            liked_one,
            liked_two,
            recent(10),
            recent(11),
            recent(12),
            recent(13),
            recent(20),
            recent(21),
            recent(22),
            recent(23),
        ]
        .map(|title| (title.id.clone(), title))
        .into();
        let ratings = HashMap::from([
            // Movies for you candidates:
            // 10: obscure (<= 2k votes), 11: unrated, 12: well-known (2 lists), 13: very famous (1 list).
            (
                id(10),
                Rating {
                    tenths: 75,
                    votes: 1_500,
                },
            ),
            (
                id(12),
                Rating {
                    tenths: 75,
                    votes: 800_000,
                },
            ),
            (
                id(13),
                Rating {
                    tenths: 82,
                    votes: 1_000_000,
                },
            ),
            // Best now candidates (all >= 5,000 votes and recent 2026):
            (
                id(20),
                Rating {
                    tenths: 82,
                    votes: 6_000,
                },
            ),
            (
                id(21),
                Rating {
                    tenths: 78,
                    votes: 400_000,
                },
            ),
            (
                id(22),
                Rating {
                    tenths: 84,
                    votes: 250_000,
                },
            ),
            (
                id(23),
                Rating {
                    tenths: 65,
                    votes: 1_200_000,
                },
            ),
        ]);
        let like = |number| Like {
            title: id(number),
            weight: 1.0,
            last_ms: 0,
        };
        let similar = [
            (like(1), vec![id(10), id(11), id(12), id(13)]),
            (like(2), vec![id(10), id(11), id(12)]),
        ];
        let touched = HashSet::from([id(1), id(2)]);
        let counts = appearances(&similar, &touched);
        let taste = Taste::new(vec![like(1), like(2)], &titles);
        let rows = plan(&Ingredients {
            taste: &taste,
            touched: &touched,
            similar: &similar,
            counts: &counts,
            popular: &[],
            streaming: &[],
            country: "NL",
            greats: &[],
            by_genre: &[],
            titles: &titles,
            ratings: &ratings,
            known_languages: &HashSet::new(),
            today: "2026-12-29",
            day_number: 0,
        });
        let for_you_row = rows
            .iter()
            .find(|row| row.name == RowName::MoviesForYou)
            .unwrap();
        // Well-known 2-list film first; very famous 1-list film overtakes obscure/unrated 2-list films.
        assert_eq!(for_you_row.titles, [id(12), id(13), id(10), id(11)]);

        let best_row = rows
            .iter()
            .find(|row| row.name == RowName::BestNow)
            .unwrap();
        let best_sample: Vec<TitleId> = best_row
            .titles
            .iter()
            .filter(|title| [id(20), id(21), id(22), id(23)].contains(title))
            .cloned()
            .collect();
        // 22 (0.84 + 0.388 = 1.228) > 21 (0.78 + 0.427 = 1.207) > 23 (0.65 + 0.5 = 1.15) > 20 (0.82 + 0.088 = 0.908).
        assert_eq!(best_sample, [id(22), id(21), id(23), id(20)]);
    }

    #[test]
    fn unfamiliar_original_language_loses_0_8_without_disappearing() {
        let recent_lang = |number, language: Option<&str>| {
            let mut film = movie(number, &["drama"], &[]);
            film.year = Some("2026".into());
            film.released = Some("2026-01-10".into());
            film.home_release = Some("2026-01-10".into());
            film.language = language.map(ToOwned::to_owned);
            film
        };
        let liked = movie(1, &["drama"], &[]);
        let titles: HashMap<_, _> = [
            liked,
            recent_lang(30, Some("en")),
            recent_lang(31, Some("ja")),
            recent_lang(32, Some("fr")),
            recent_lang(33, None),
            recent_lang(34, Some("xx")),
        ]
        .map(|title| (title.id.clone(), title))
        .into();
        let ratings = HashMap::from([
            (
                id(30),
                Rating {
                    tenths: 75,
                    votes: 200_000,
                },
            ),
            (
                id(31),
                Rating {
                    tenths: 88,
                    votes: 200_000,
                },
            ),
            (
                id(32),
                Rating {
                    tenths: 76,
                    votes: 200_000,
                },
            ),
            (
                id(33),
                Rating {
                    tenths: 77,
                    votes: 200_000,
                },
            ),
            (
                id(34),
                Rating {
                    tenths: 76,
                    votes: 200_000,
                },
            ),
        ]);
        let like = Like {
            title: id(1),
            weight: 1.0,
            last_ms: 0,
        };
        let similar = [(like.clone(), vec![id(30), id(31), id(32), id(33), id(34)])];
        let touched = HashSet::from([id(1)]);
        let counts = appearances(&similar, &touched);
        let taste = Taste::new(vec![like], &titles);
        let greats_list = [
            Great {
                id: id(31),
                genres: vec!["drama".into()],
                rating: ratings[&id(31)],
            },
            Great {
                id: id(30),
                genres: vec!["drama".into()],
                rating: ratings[&id(30)],
            },
        ];

        let only_french = HashSet::from(["fr".to_owned()]);
        let rows = plan(&Ingredients {
            taste: &taste,
            touched: &touched,
            similar: &similar,
            counts: &counts,
            popular: &[],
            streaming: &[],
            country: "NL",
            greats: &greats_list,
            by_genre: &[],
            titles: &titles,
            ratings: &ratings,
            known_languages: &only_french,
            today: "2026-12-29",
            day_number: 0,
        });
        // English, French (known), None and "xx" (unknown) take no loss; Japanese loses 0.8 and comes last without disappearing.
        let expected = [id(33), id(32), id(34), id(30), id(31)];
        let best_row = rows
            .iter()
            .find(|row| row.name == RowName::BestNow)
            .unwrap();
        assert_eq!(best_row.titles, expected);
        let movies_row = rows
            .iter()
            .find(|row| row.name == RowName::MoviesForYou)
            .unwrap();
        assert_eq!(movies_row.titles, expected);
        let greats_row = rows
            .iter()
            .find(|row| row.name == RowName::GreatsForYou)
            .unwrap();
        assert_eq!(greats_row.titles, [id(30), id(31)]);

        // Once Japanese is watched or in audio languages, no loss applies and the highest-rated film leads.
        let with_japanese = HashSet::from(["fr".to_owned(), "ja".to_owned()]);
        let rows_with_ja = plan(&Ingredients {
            taste: &taste,
            touched: &touched,
            similar: &similar,
            counts: &counts,
            popular: &[],
            streaming: &[],
            country: "NL",
            greats: &greats_list,
            by_genre: &[],
            titles: &titles,
            ratings: &ratings,
            known_languages: &with_japanese,
            today: "2026-12-29",
            day_number: 0,
        });
        let best_with_ja = rows_with_ja
            .iter()
            .find(|row| row.name == RowName::BestNow)
            .unwrap();
        assert_eq!(best_with_ja.titles[0], id(31));
        let movies_with_ja = rows_with_ja
            .iter()
            .find(|row| row.name == RowName::MoviesForYou)
            .unwrap();
        assert_eq!(movies_with_ja.titles[0], id(31));
    }

    #[test]
    fn because_you_watched_combines_source_order_fame_stars_and_language() {
        let mut unfamiliar = movie(41, &["crime"], &[]);
        unfamiliar.language = Some("ja".into());
        let titles: HashMap<_, _> = [
            movie(1, &["crime"], &[]),
            movie(2, &["crime"], &[]),
            movie(40, &["crime"], &[]),
            unfamiliar,
            movie(42, &["crime"], &[]),
            movie(43, &["crime"], &[]),
            movie(44, &["crime"], &[]),
            movie(50, &["crime"], &[]),
            movie(51, &["crime"], &[]),
            movie(52, &["crime"], &[]),
        ]
        .map(|title| (title.id.clone(), title))
        .into();
        let ratings = HashMap::from([
            // pos 0 (order 1.0): obscure (<= 2k votes) -> 1.0 + 0.0 + 0.5 = 1.50
            (
                id(40),
                Rating {
                    tenths: 60,
                    votes: 1_500,
                },
            ),
            // pos 1 (order 0.75): unfamiliar language -> 0.75 + 0.741 + 0.80 - 0.80 = 1.491
            (
                id(41),
                Rating {
                    tenths: 80,
                    votes: 200_000,
                },
            ),
            // pos 2 (order 0.50): well-known, high stars -> 0.50 + 0.888 + 0.82 = 2.208
            (
                id(42),
                Rating {
                    tenths: 82,
                    votes: 500_000,
                },
            ),
            // pos 3 (order 0.25): same rating/votes as 42, lower source order -> 0.25 + 0.888 + 0.82 = 1.958
            (
                id(43),
                Rating {
                    tenths: 82,
                    votes: 500_000,
                },
            ),
            // pos 4 (order 0.00): famous 8.5 overtakes obscure #1 -> 0.00 + 1.0 + 0.85 = 1.850
            (
                id(44),
                Rating {
                    tenths: 85,
                    votes: 1_000_000,
                },
            ),
        ]);
        let like = |number| Like {
            title: id(number),
            weight: 1.0,
            last_ms: 0,
        };
        let similar = [
            (like(1), vec![id(40), id(41), id(42), id(43), id(44)]),
            (like(2), vec![id(50), id(51), id(52)]),
        ];
        let touched = HashSet::from([id(1), id(2)]);
        let counts = appearances(&similar, &touched);
        let taste = Taste::new(vec![like(1), like(2)], &titles);
        let rows = plan(&Ingredients {
            taste: &taste,
            touched: &touched,
            similar: &similar,
            counts: &counts,
            popular: &[],
            streaming: &[],
            country: "NL",
            greats: &[],
            by_genre: &[],
            titles: &titles,
            ratings: &ratings,
            known_languages: &HashSet::new(),
            today: "2026-12-29",
            day_number: 0,
        });
        let first = rows
            .iter()
            .find(|row| matches!(&row.name, RowName::BecauseYouWatched { id: about, .. } if *about == id(1)))
            .unwrap();
        assert_eq!(first.titles, [id(42), id(43), id(44), id(40), id(41)]);
        // Unrated English titles fall back to source order (1.0 -> 0.5 -> 0.0).
        let second = rows
            .iter()
            .find(|row| matches!(&row.name, RowName::BecauseYouWatched { id: about, .. } if *about == id(2)))
            .unwrap();
        assert_eq!(second.titles, [id(50), id(51), id(52)]);
    }

    #[test]
    fn of_genre_caps_similar_lists_at_half_a_point() {
        let mut unfamiliar = movie(13, &["action"], &[]);
        unfamiliar.language = Some("ja".into());
        let titles: HashMap<_, _> = [
            movie(1, &["action"], &[]),
            movie(2, &["action"], &[]),
            movie(3, &["action"], &[]),
            movie(10, &["action"], &[]),
            movie(11, &["action"], &[]),
            movie(12, &["action"], &[]),
            unfamiliar,
        ]
        .map(|title| (title.id.clone(), title))
        .into();
        let ratings = HashMap::from([
            // Obscure 1982-like title in 3 similar lists with few votes -> capped at 0.5 list points.
            (
                id(10),
                Rating {
                    tenths: 70,
                    votes: 1_500,
                },
            ),
            // Famous genre classic from TMDB discover only (0 similar lists), high votes & rating.
            (
                id(11),
                Rating {
                    tenths: 85,
                    votes: 1_500_000,
                },
            ),
            // Famous genre classic also in 1 similar list -> gets the capped +0.5 personal boost.
            (
                id(12),
                Rating {
                    tenths: 85,
                    votes: 1_500_000,
                },
            ),
            // Famous foreign-language title in 3 similar lists -> still capped at 0.5 and loses 0.8.
            (
                id(13),
                Rating {
                    tenths: 85,
                    votes: 1_500_000,
                },
            ),
        ]);
        let like = |number| Like {
            title: id(number),
            weight: 1.0,
            last_ms: 0,
        };
        let similar = [
            (like(1), vec![id(10), id(12), id(13)]),
            (like(2), vec![id(10), id(13)]),
            (like(3), vec![id(10), id(13)]),
        ];
        let touched = HashSet::from([id(1), id(2), id(3)]);
        let counts = appearances(&similar, &touched);
        let taste = Taste::new(vec![like(1), like(2), like(3)], &titles);
        let rows = plan(&Ingredients {
            taste: &taste,
            touched: &touched,
            similar: &similar,
            counts: &counts,
            popular: &[],
            streaming: &[],
            country: "NL",
            greats: &[],
            by_genre: &[("action".to_owned(), vec![id(11), id(12)])],
            titles: &titles,
            ratings: &ratings,
            known_languages: &HashSet::new(),
            today: "2026-12-29",
            day_number: 0,
        });
        let genre_row = rows
            .iter()
            .find(|row| {
                row.name
                    == RowName::BecauseYouLikeGenre {
                        genre: "action".into(),
                    }
            })
            .unwrap();
        // Famous + similar (12) > famous discover classic (11) > unfamiliar language (13) > obscure 3-list film (10).
        assert_eq!(genre_row.titles, [id(12), id(11), id(13), id(10)]);

        // Outside of_genre, MoviesForYou still uses the uncapped similar-list count.
        let movies_row = rows
            .iter()
            .find(|row| row.name == RowName::MoviesForYou)
            .unwrap();
        assert_eq!(movies_row.titles[0], id(13));
        assert!(
            movies_row
                .titles
                .iter()
                .position(|title| *title == id(10))
                .unwrap()
                < movies_row
                    .titles
                    .iter()
                    .position(|title| *title == id(12))
                    .unwrap()
        );
    }
}
