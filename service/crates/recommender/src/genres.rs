//! Separate movie and TV TMDB genre maps.
//! TMDB uses different numeric genre IDs for TV (10759, 10762..=10768) than for movies.
use std::collections::{BTreeMap, BTreeSet};

use crate::types::{Date, Kind, SeedResult, TitleFacts, TitleId};

/// Broad genre keys allowed for genre shelves (horror is only added for people who watched horror).
pub const BROAD_GENRES: &[&str] = &[
    "action",
    "adventure",
    "animation",
    "comedy",
    "crime",
    "documentary",
    "drama",
    "family",
    "fantasy",
    "history",
    "music",
    "mystery",
    "romance",
    "sci-fi",
    "thriller",
    "war",
    "western",
];

/// Fallback liked genres for someone without any counting titles.
pub const DEFAULT_LIKED_GENRES: &[&str] = &["comedy", "crime"];

/// Mapping of one TMDB numeric genre id to canonical genre keys.
pub type GenreMapping = (u32, &'static [&'static str]);

/// TMDB movie genre id -> canonical genre key(s).
pub const MOVIE_GENRES: &[GenreMapping] = &[
    (28, &["action"]),
    (12, &["adventure"]),
    (16, &["animation"]),
    (35, &["comedy"]),
    (80, &["crime"]),
    (99, &["documentary"]),
    (18, &["drama"]),
    (10751, &["family"]),
    (14, &["fantasy"]),
    (36, &["history"]),
    (27, &["horror"]),
    (10402, &["music"]),
    (9648, &["mystery"]),
    (10749, &["romance"]),
    (878, &["sci-fi"]),
    (10770, &["tv-movie"]),
    (53, &["thriller"]),
    (10752, &["war"]),
    (37, &["western"]),
];

/// TMDB TV genre id -> canonical genre key(s).
pub const TV_GENRES: &[GenreMapping] = &[
    (10759, &["action", "adventure"]),
    (16, &["animation"]),
    (35, &["comedy"]),
    (80, &["crime"]),
    (99, &["documentary"]),
    (18, &["drama"]),
    (10751, &["family"]),
    (10762, &["kids"]),
    (9648, &["mystery"]),
    (10763, &["news"]),
    (10764, &["reality"]),
    (10765, &["sci-fi", "fantasy"]),
    (10766, &["soap"]),
    (10767, &["talk"]),
    (10768, &["war"]),
    (37, &["western"]),
];

/// Maps TMDB genre IDs to canonical keys using ONLY the map for `kind`.
pub fn keys_for(kind: Kind, ids: impl IntoIterator<Item = u32>) -> Vec<String> {
    let table = match kind {
        Kind::Movie => MOVIE_GENRES,
        Kind::Series => TV_GENRES,
    };
    let mut found = Vec::new();
    for id in ids {
        if let Some((_, keys)) = table.iter().find(|(entry_id, _)| *entry_id == id) {
            for key in *keys {
                if !found.iter().any(|held: &String| held == key) {
                    found.push((*key).to_owned());
                }
            }
        }
    }
    found
}

/// Maps a canonical genre key to the TMDB numeric genre ID for `kind`.
pub fn tmdb_id_for(kind: Kind, key: &str) -> Option<u32> {
    let table = match kind {
        Kind::Movie => MOVIE_GENRES,
        Kind::Series => TV_GENRES,
    };
    table
        .iter()
        .find(|(_, keys)| keys.contains(&key))
        .map(|(id, _)| *id)
}

/// Top TMDB genre IDs for `kind`, weighted by active seed weights, deduplicated and capped at `limit`.
pub fn top_tmdb_genre_ids(
    seeds: &[SeedResult],
    titles: &BTreeMap<TitleId, TitleFacts>,
    kind: Kind,
    limit: usize,
) -> Vec<u32> {
    let mut weights: BTreeMap<u32, f64> = BTreeMap::new();
    for seed in seeds {
        let Some(title) = titles.get(&seed.id) else {
            continue;
        };
        let mut seen_ids = Vec::new();
        for genre in &title.genres {
            if let Some(tmdb_id) = tmdb_id_for(kind, genre)
                && !seen_ids.contains(&tmdb_id)
            {
                seen_ids.push(tmdb_id);
                *weights.entry(tmdb_id).or_insert(0.0) += seed.final_weight;
            }
        }
    }
    let mut ranked: Vec<(u32, f64)> = weights.into_iter().collect();
    ranked.sort_by(|one, other| other.1.total_cmp(&one.1).then_with(|| one.0.cmp(&other.0)));
    ranked.into_iter().take(limit).map(|(id, _)| id).collect()
}

/// True when `key` is one of the 17 broad genres allowed for general genre shelves.
pub fn is_broad_genre(key: &str) -> bool {
    BROAD_GENRES.contains(&key)
}

/// Top liked genres from the profile's counting seeds.
/// Only broad genres are considered, plus `"horror"` if the person watched horror.
/// Falls back to `["comedy", "crime"]` when there are no counting titles (or no eligible genres).
pub fn liked_genres(
    seeds: &[SeedResult],
    watched_genres: &BTreeSet<String>,
    titles: &BTreeMap<TitleId, TitleFacts>,
    limit: usize,
) -> Vec<String> {
    if limit == 0 {
        return Vec::new();
    }
    let watched_horror = watched_genres.contains("horror");
    let mut weights: BTreeMap<&str, f64> = BTreeMap::new();
    for seed in seeds {
        let Some(facts) = titles.get(&seed.id) else {
            continue;
        };
        let mut seen_in_title = BTreeSet::new();
        for genre in &facts.genres {
            let key = genre.as_str();
            let allowed = is_broad_genre(key) || (key == "horror" && watched_horror);
            if allowed && seen_in_title.insert(key) {
                *weights.entry(key).or_insert(0.0) += seed.final_weight;
            }
        }
    }
    if weights.is_empty() {
        return DEFAULT_LIKED_GENRES
            .iter()
            .take(limit)
            .map(|key| (*key).to_owned())
            .collect();
    }
    let mut ranked: Vec<(&str, f64)> = weights.into_iter().collect();
    ranked.sort_by(|one, other| other.1.total_cmp(&one.1).then_with(|| one.0.cmp(other.0)));
    ranked
        .into_iter()
        .take(limit)
        .map(|(key, _)| key.to_owned())
        .collect()
}

/// Untried broad genres the person has never watched (and not already in `liked`).
/// Cycles deterministically per person every `rotate_days` days so consecutive periods pick a
/// different pair while the same person on the same day always gets the same pair.
pub fn untried_genres(
    profile_id: &str,
    today: Date,
    watched_genres: &BTreeSet<String>,
    liked: &[String],
    limit: usize,
    rotate_days: u32,
) -> Vec<String> {
    if limit == 0 {
        return Vec::new();
    }
    let mut pool: Vec<&str> = BROAD_GENRES
        .iter()
        .copied()
        .filter(|key| !watched_genres.contains(*key) && !liked.iter().any(|chosen| chosen == key))
        .collect();
    if pool.is_empty() {
        return Vec::new();
    }
    pool.sort_by_key(|key| stable_genre_hash(profile_id, key));

    let step = i64::from(rotate_days.max(1));
    let period = today.epoch_days().div_euclid(step);
    let len_i64 = i64::try_from(pool.len()).unwrap_or(1);
    let limit_i64 = i64::try_from(limit).unwrap_or(1);
    let start = usize::try_from((period.wrapping_mul(limit_i64)).rem_euclid(len_i64)).unwrap_or(0);

    let take = limit.min(pool.len());
    let mut out = Vec::with_capacity(take);
    for offset in 0..take {
        let idx = (start + offset) % pool.len();
        if let Some(&key) = pool.get(idx) {
            out.push(key.to_owned());
        }
    }
    out
}

fn stable_genre_hash(profile_id: &str, genre: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for chunk in [profile_id.as_bytes(), b"\0untried\0", genre.as_bytes()] {
        for &byte in chunk {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash = (hash ^ (hash >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    hash = (hash ^ (hash >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    hash ^ (hash >> 31)
}
