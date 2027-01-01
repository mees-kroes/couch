//! What a profile likes, by counting. No learning, no model: how often a genre or a person comes back
//! in what was liked, and how often a title comes back in the lists of similar titles.
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::title::{Kind, Title, TitleId};

/// So much of a movie or an episode counts as watched.
const WATCHED_AT: f64 = 0.8;
/// Beyond this only the last words of the credits are left: whoever plays it again wants the beginning.
pub const LEFT_AT_MAX: f64 = 0.95;
/// A series counts from this many episodes.
const EPISODES_MIN: usize = 3;
/// Someone who stopped at the third episode: full weight for so many days, then less and less until none.
const FADE_FROM_DAYS: f64 = 14.0;
const FADE_TO_DAYS: f64 = 60.0;
const DAY_MS: f64 = 86_400_000.0;
const PEOPLE_MAX: usize = 40;

const GENRE_WEIGHT: f64 = 1.0;
const PEOPLE_WEIGHT: f64 = 0.5;

/// What AIOStreams says about one profile. A copy: that server owns it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Watch {
    /// Titles are ours, see `TitleId`. For Continue watching, latest first.
    pub started: Vec<Started>,
    pub seen: Vec<Seen>,
    pub saved: Vec<TitleId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Started {
    pub title: TitleId,
    /// 0 for a movie.
    pub season: u32,
    pub episode: u32,
    pub episode_name: String,
    pub at: f64,
    pub minutes: Option<u32>,
    pub last_ms: i64,
    #[serde(default)]
    pub position_ms: u64,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub is_played: bool,
    #[serde(default)]
    pub play_count: u32,
    #[serde(default)]
    pub is_new: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    pub title: TitleId,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub is_finished: bool,
    pub at: f64,
    pub last_ms: i64,
    #[serde(default)]
    pub play_count: u32,
    #[serde(default)]
    pub position_ms: u64,
    #[serde(default)]
    pub duration_ms: u64,
}

impl Seen {
    pub fn counts(&self) -> bool {
        self.is_finished || self.at >= WATCHED_AT
    }
}

impl Watch {
    /// Everything that was ever started. None of it is recommended.
    pub fn touched(&self) -> HashSet<TitleId> {
        let started = self.started.iter().map(|started| &started.title);
        started
            .chain(self.seen.iter().map(|seen| &seen.title))
            .cloned()
            .collect()
    }

    pub fn place_in(&self, title: &TitleId) -> Option<&Started> {
        self.started.iter().find(|started| started.title == *title)
    }

    /// Where they were in exactly this film or episode, as a part of the whole, however little they saw of it.
    /// `None` starts at the beginning: never begun, or watched to the end. An episode is over from
    /// `episode_over`, because from there on it carries its tick.
    pub fn left_at(
        &self,
        title: &TitleId,
        season: Option<u32>,
        episode: Option<u32>,
        episode_over: f64,
    ) -> Option<f64> {
        let part = |position_ms: u64, duration_ms: u64, at: f64| {
            if position_ms > 0 && duration_ms > 0 {
                position_ms as f64 / duration_ms as f64
            } else {
                at
            }
        };
        let seen = self
            .seen
            .iter()
            .filter(|seen| seen.title == *title && seen.season == season && seen.episode == episode)
            .map(|seen| {
                let at = part(seen.position_ms, seen.duration_ms, seen.at);
                (seen.last_ms, true, at, seen.is_finished)
            });
        let started = self
            .started
            .iter()
            .filter(|started| {
                started.title == *title
                    && started.season == season.unwrap_or(0)
                    && started.episode == episode.unwrap_or(0)
            })
            .map(|started| {
                let at = part(started.position_ms, started.duration_ms, started.at);
                (started.last_ms, false, at, started.is_played)
            });
        // Of the same moment, the history wins: it knows how long the file was, the other only how long it should be.
        let (_, _, at, is_finished) = seen
            .chain(started)
            .max_by_key(|(last_ms, is_history, ..)| (*last_ms, *is_history))?;
        let over = if is_finished {
            WATCHED_AT
        } else if episode.is_some() {
            episode_over
        } else {
            LEFT_AT_MAX
        };
        (at > 0.0 && at + 1e-9 < over).then_some(at)
    }

    /// Latest timestamp of an actual play in history or resume (ignoring synthetic `NextUp` rows).
    pub fn latest_play_ms(&self) -> i64 {
        let seen_max = self
            .seen
            .iter()
            .map(|entry| entry.last_ms)
            .max()
            .unwrap_or(0);
        let started_max = self
            .started
            .iter()
            .filter(|entry| entry.position_ms > 0 || entry.at > 0.0 || entry.is_played)
            .map(|entry| entry.last_ms)
            .max()
            .unwrap_or(0);
        seen_max.max(started_max)
    }
}

/// A liked title, with the titles that are like it.
pub type LikeList = (Like, Vec<TitleId>);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Like {
    pub title: TitleId,
    /// From just above 0 to 1.
    pub weight: f64,
    pub last_ms: i64,
}

/// Latest first.
pub fn likes(watch: &Watch, titles: &HashMap<TitleId, Title>, now_ms: i64) -> Vec<Like> {
    #[derive(Default)]
    struct Count {
        episodes: HashSet<(u32, u32)>,
        is_whole: bool,
        last_ms: i64,
    }
    let mut counts: HashMap<&TitleId, Count> = HashMap::new();
    for seen in &watch.seen {
        if !seen.counts() {
            continue;
        }
        let count = counts.entry(&seen.title).or_default();
        count.last_ms = count.last_ms.max(seen.last_ms);
        match (seen.season, seen.episode) {
            (Some(season), Some(episode)) => {
                count.episodes.insert((season, episode));
            }
            _ => count.is_whole = true,
        }
    }
    let mut found = Vec::new();
    for (id, count) in counts {
        let has_more = titles.get(id).is_none_or(|title| title.episode_count() > 3);
        let weight = if count.is_whole {
            1.0
        } else {
            series_weight(count.episodes.len(), has_more, now_ms - count.last_ms)
        };
        if weight > 0.0 {
            found.push(Like {
                title: id.clone(),
                weight,
                last_ms: count.last_ms,
            });
        }
    }
    found.sort_by(|one, other| {
        other
            .last_ms
            .cmp(&one.last_ms)
            .then_with(|| one.title.cmp(&other.title))
    });
    found
}

fn series_weight(episode_count: usize, has_more: bool, idle_ms: i64) -> f64 {
    if episode_count < EPISODES_MIN {
        return 0.0;
    }
    if episode_count > EPISODES_MIN || !has_more {
        return 1.0;
    }
    let idle_days = idle_ms as f64 / DAY_MS;
    ((FADE_TO_DAYS - idle_days) / (FADE_TO_DAYS - FADE_FROM_DAYS)).clamp(0.0, 1.0)
}

/// Genres and people from 0 to 1, where 1 is the one that comes back most. Best first.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Taste {
    pub likes: Vec<Like>,
    pub genres: Vec<(String, f64)>,
    pub people: Vec<(String, f64)>,
}

impl Taste {
    pub fn new(likes: Vec<Like>, titles: &HashMap<TitleId, Title>) -> Self {
        let mut genres: HashMap<&str, f64> = HashMap::new();
        let mut people: HashMap<&str, (f64, u32)> = HashMap::new();
        for like in &likes {
            let Some(title) = titles.get(&like.title) else {
                continue;
            };
            for name in &title.genres {
                *genres.entry(name).or_default() += like.weight;
            }
            for person in &title.cast {
                let count = people.entry(person).or_default();
                count.0 += like.weight;
                count.1 += 1;
            }
        }
        // Someone in a single liked title says nothing yet.
        let people = people
            .into_iter()
            .filter(|(_, (_, times))| *times > 1)
            .map(|(name, (sum, _))| (name, sum));
        let mut people = ranked(people);
        people.truncate(PEOPLE_MAX);
        Self {
            genres: ranked(genres.into_iter()),
            people,
            likes,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.likes.is_empty()
    }

    /// From 0 to 1.5: how much of the genres and people of this title were liked before.
    pub fn fit(&self, title: &Title) -> f64 {
        let genres: Vec<&str> = title.genres.iter().map(String::as_str).collect();
        let genre_fit = self.genre_fit(&genres);
        let people_fit: f64 = self
            .people
            .iter()
            .filter(|(name, _)| title.cast.contains(name))
            .map(|(_, weight)| weight)
            .sum();
        GENRE_WEIGHT * genre_fit + PEOPLE_WEIGHT * people_fit.min(1.0)
    }

    pub fn genre_fit(&self, genres: &[&str]) -> f64 {
        if genres.is_empty() {
            return 0.0;
        }
        let sum: f64 = self
            .genres
            .iter()
            .filter(|(name, _)| genres.contains(&name.as_str()))
            .map(|(_, weight)| weight)
            .sum();
        sum / genres.len() as f64
    }
}

fn ranked<'name>(sums: impl Iterator<Item = (&'name str, f64)>) -> Vec<(String, f64)> {
    let mut list: Vec<(String, f64)> = sums.map(|(name, sum)| (name.to_owned(), sum)).collect();
    list.sort_by(|one, other| other.1.total_cmp(&one.1).then_with(|| one.0.cmp(&other.0)));
    let most = list.first().map_or(1.0, |(_, sum)| *sum);
    for (_, sum) in &mut list {
        *sum = (*sum / most * 1000.0).round() / 1000.0;
    }
    list
}

/// How often each title comes back in the lists of titles similar to what was liked. The weight of a list is
/// that of the liked title it belongs to.
pub fn appearances(similar: &[LikeList], excluded: &HashSet<TitleId>) -> HashMap<TitleId, f64> {
    let mut counts = HashMap::new();
    for (like, list) in similar {
        let once: HashSet<&TitleId> = list.iter().collect();
        for id in once {
            if !excluded.contains(id) {
                *counts.entry(id.clone()).or_default() += like.weight;
            }
        }
    }
    counts
}

/// Most frequent first.
pub fn most_frequent(counts: &HashMap<TitleId, f64>, kind: Kind, limit: usize) -> Vec<TitleId> {
    let mut list: Vec<(&TitleId, f64)> = counts
        .iter()
        .filter(|(id, _)| id.tmdb_ref().is_some_and(|(found, _)| found == kind))
        .map(|(id, count)| (id, *count))
        .collect();
    list.sort_by(|one, other| other.1.total_cmp(&one.1).then_with(|| one.0.cmp(other.0)));
    list.into_iter()
        .take(limit)
        .map(|(id, _)| id.clone())
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::title::{Art, SeasonSize};

    const DAY: i64 = 86_400_000;

    pub(crate) fn movie(number: u64, genres: &[&str], cast: &[&str]) -> Title {
        Title {
            id: TitleId::tmdb(Kind::Movie, number),
            kind: Kind::Movie,
            name: format!("Movie {number}"),
            original_name: None,
            has_original_name: true,
            imdb_id: Some(format!("tt{number}")),
            year: Some("2020".into()),
            last_year: None,
            released: Some("2020-01-01".into()),
            home_release: Some("2020-01-01".into()),
            collection: None,
            has_release_info: true,
            has_genre_keywords: true,
            minutes: Some(100),
            genres: genres.iter().map(|name| (*name).to_owned()).collect(),
            synopsis: "A real synopsis.".into(),
            cast: cast.iter().map(|name| (*name).to_owned()).collect(),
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
        }
    }

    pub(crate) fn series(number: u64, genres: &[&str], episodes: u32) -> Title {
        Title {
            id: TitleId::tmdb(Kind::Series, number),
            kind: Kind::Series,
            name: format!("Series {number}"),
            seasons: vec![SeasonSize {
                number: 1,
                episodes,
                total_episodes: Some(episodes),
            }],
            ..movie(number, genres, &[])
        }
    }

    pub(crate) fn seen(title: &Title, episode: Option<u32>, at: f64, last_ms: i64) -> Seen {
        Seen {
            title: title.id.clone(),
            season: episode.map(|_| 1),
            episode,
            is_finished: false,
            at,
            last_ms,
            play_count: 0,
            position_ms: 0,
            duration_ms: 0,
        }
    }

    fn map(titles: &[Title]) -> HashMap<TitleId, Title> {
        titles
            .iter()
            .map(|title| (title.id.clone(), title.clone()))
            .collect()
    }

    fn weights(seen: Vec<Seen>, titles: &[Title], now: i64) -> Vec<f64> {
        let watch = Watch {
            seen,
            ..Watch::default()
        };
        likes(&watch, &map(titles), now)
            .iter()
            .map(|like| like.weight)
            .collect()
    }

    #[test]
    fn a_movie_is_liked_at_80_percent() {
        let film = movie(1, &["drama"], &[]);
        assert!(
            weights(
                vec![seen(&film, None, 0.79, 0)],
                std::slice::from_ref(&film),
                0
            )
            .is_empty()
        );
        assert_eq!(
            weights(
                vec![seen(&film, None, 0.8, 0)],
                std::slice::from_ref(&film),
                0
            ),
            [1.0]
        );
    }

    #[test]
    fn a_series_is_liked_from_the_third_episode_and_fades_without_a_fourth() {
        let show = series(1, &["drama"], 10);
        let episodes = |count: u32| {
            (1..=count)
                .map(|number| seen(&show, Some(number), 0.9, 0))
                .collect::<Vec<_>>()
        };
        let at_day = |count, day| weights(episodes(count), std::slice::from_ref(&show), day * DAY);
        assert!(at_day(2, 0).is_empty());
        assert_eq!(at_day(3, 0), [1.0]);
        assert_eq!(at_day(3, 14), [1.0]);
        assert_eq!(at_day(3, 37), [0.5]);
        assert!(at_day(3, 60).is_empty());
        assert_eq!(at_day(4, 600), [1.0]);
        // The same episode twice is one episode.
        let again = vec![
            seen(&show, Some(1), 0.9, 0),
            seen(&show, Some(1), 0.9, 1),
            seen(&show, Some(2), 0.9, 2),
        ];
        assert!(weights(again, std::slice::from_ref(&show), 0).is_empty());
    }

    #[test]
    fn a_series_of_three_episodes_does_not_fade() {
        let short = series(1, &["drama"], 3);
        let all = (1..=3)
            .map(|number| seen(&short, Some(number), 1.0, 0))
            .collect();
        assert_eq!(weights(all, std::slice::from_ref(&short), 600 * DAY), [1.0]);
    }

    #[test]
    fn taste_counts_genres_and_people_that_come_back() {
        let titles = [
            movie(1, &["crime", "drama"], &["Ann", "Bob"]),
            movie(2, &["crime"], &["Ann"]),
            movie(3, &["sci-fi", "fantasy"], &["Cas"]),
        ];
        let liked = titles
            .iter()
            .map(|title| Like {
                title: title.id.clone(),
                weight: 1.0,
                last_ms: 0,
            })
            .collect();
        let taste = Taste::new(liked, &map(&titles));
        assert_eq!(taste.genres.first(), Some(&("crime".to_owned(), 1.0)));
        assert!(taste.genres.iter().any(|(name, _)| name == "fantasy"));
        assert_eq!(taste.people, [("Ann".to_owned(), 1.0)]);
        assert!(
            taste.fit(&movie(9, &["crime"], &["Ann"])) > taste.fit(&movie(9, &["crime"], &["Bob"]))
        );
        assert!(taste.fit(&movie(9, &["crime"], &[])) > taste.fit(&movie(9, &["horror"], &[])));
    }

    #[test]
    fn titles_are_counted_over_lists_and_never_when_excluded() {
        let id = |number| TitleId::tmdb(Kind::Movie, number);
        let like = |number, weight| Like {
            title: id(number),
            weight,
            last_ms: 0,
        };
        let similar = [
            (like(1, 1.0), vec![id(5), id(6), id(5)]),
            (like(2, 0.5), vec![id(6), id(1)]),
        ];
        let counts = appearances(&similar, &HashSet::from([id(1), id(2)]));
        assert_eq!(counts.get(&id(6)), Some(&1.5));
        assert_eq!(counts.get(&id(5)), Some(&1.0));
        assert_eq!(counts.get(&id(1)), None);
        assert_eq!(most_frequent(&counts, Kind::Movie, 9), [id(6), id(5)]);
        assert!(most_frequent(&counts, Kind::Series, 9).is_empty());
    }
}
