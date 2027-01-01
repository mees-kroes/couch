//! What the app says about length and progress, the same as the page does (`costLine` in `site/js/library.js`).
//! As keys with numbers, so the app says it in the viewer's language.
use serde::Serialize;

use crate::title::{Kind, Show, Title};

/// Where a profile is in a title. `at` runs from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub season: u32,
    pub episode: u32,
    pub at: f64,
    pub minutes: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "key", rename_all = "snake_case")]
pub enum Length {
    /// "2h 46m"
    Duration { minutes: u32 },
    /// "42 min left"
    TimeLeft { minutes: u32 },
    /// "55m an episode"
    PerEpisode { minutes: u32 },
    /// "3 seasons"
    Seasons { count: usize },
    /// "8 episodes"
    Episodes { count: u32 },
    /// "5 episodes left", of this season, with the one that plays next
    EpisodesLeft { count: usize },
    /// "last episode of the season"
    LastEpisode,
}

pub fn time_left(place: &Place) -> Option<u32> {
    let left = (f64::from(place.minutes?) * (1.0 - place.at))
        .round()
        .clamp(1.0, 100_000.0);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to what fits on the line above"
    )]
    let whole = left as u32;
    Some(whole)
}

/// First what pressing Play costs now, then how much there is in total. A movie has no total.
/// What is not known is left out.
pub fn lengths(title: &Title, show: Option<&Show>, place: Option<&Place>) -> Vec<Length> {
    match (title.kind, place) {
        (Kind::Movie, None) => title
            .minutes
            .map(|minutes| Length::Duration { minutes })
            .into_iter()
            .collect(),
        (Kind::Movie, Some(place)) => time_left(place)
            .map(|minutes| Length::TimeLeft { minutes })
            .into_iter()
            .collect(),
        (Kind::Series, None) => {
            let mut parts: Vec<Length> = title
                .minutes
                .map(|minutes| Length::PerEpisode { minutes })
                .into_iter()
                .collect();
            match title.seasons.as_slice() {
                [] => {}
                [only] => parts.push(Length::Episodes {
                    count: only.episodes,
                }),
                many => parts.push(Length::Seasons { count: many.len() }),
            }
            parts
        }
        (Kind::Series, Some(place)) => {
            let mut parts: Vec<Length> = place
                .minutes
                .map(|minutes| Length::Duration { minutes })
                .into_iter()
                .collect();
            let Some(season) = show.and_then(|show| show.season(place.season)) else {
                return parts;
            };
            // The episode that Continue plays is one of the episodes left.
            let count = season
                .episodes
                .iter()
                .filter(|episode| episode.number >= place.episode)
                .count();
            parts.push(if count > 1 {
                Length::EpisodesLeft { count }
            } else {
                Length::LastEpisode
            });
            parts
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        taste::tests::{movie, series},
        title::{Episode, Season, SeasonSize},
    };

    fn show(count: u32) -> Show {
        let episode = |number| Episode {
            number,
            name: String::new(),
            minutes: Some(50),
            synopsis: String::new(),
            still: None,
            air_date: None,
        };
        Show {
            seasons: vec![Season {
                number: 1,
                episodes: (1..=count).map(episode).collect(),
            }],
        }
    }

    #[test]
    fn length_before_watching() {
        let film = movie(1, &[], &[]);
        assert_eq!(
            lengths(&film, None, None),
            [Length::Duration { minutes: 100 }]
        );
        let mut show = series(1, &[], 6);
        assert_eq!(
            lengths(&show, None, None),
            [
                Length::PerEpisode { minutes: 100 },
                Length::Episodes { count: 6 }
            ]
        );
        show.minutes = None;
        show.seasons.push(SeasonSize {
            number: 2,
            episodes: 3,
            total_episodes: Some(3),
        });
        assert_eq!(lengths(&show, None, None), [Length::Seasons { count: 2 }]);
    }

    #[test]
    fn length_while_watching() {
        let place = |episode, at, minutes| Place {
            season: 1,
            episode,
            at,
            minutes: Some(minutes),
        };
        let series = series(1, &[], 8);
        assert_eq!(
            lengths(&series, Some(&show(8)), Some(&place(3, 0.4, 50))),
            [
                Length::Duration { minutes: 50 },
                Length::EpisodesLeft { count: 6 }
            ]
        );
        assert_eq!(
            lengths(&series, Some(&show(8)), Some(&place(8, 0.0, 50))),
            [Length::Duration { minutes: 50 }, Length::LastEpisode]
        );
        assert_eq!(
            lengths(&movie(1, &[], &[]), None, Some(&place(0, 0.25, 120))),
            [Length::TimeLeft { minutes: 90 }]
        );
        assert_eq!(time_left(&place(0, 0.999, 120)), Some(1));
        assert_eq!(
            serde_json::to_string(&Length::EpisodesLeft { count: 2 }).unwrap(),
            r#"{"key":"episodes_left","count":2}"#
        );
    }

    #[test]
    fn next_episode_goes_on_in_the_next_season() {
        let mut show = show(2);
        show.seasons.push(Season {
            number: 2,
            episodes: show.seasons[0].episodes.clone(),
        });
        let next = |season, number| {
            show.after(season, number)
                .map(|(season, episode)| (season, episode.number))
        };
        assert_eq!(next(1, 1), Some((1, 2)));
        assert_eq!(next(1, 2), Some((2, 1)));
        assert_eq!(next(2, 2), None);
    }
}
