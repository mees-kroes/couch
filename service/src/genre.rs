//! Genres as short keys, which the app translates. TMDB has other genres for series than for movies, and joins some.
use crate::title::Kind;

/// Key, id for movies, id for series.
type Genre = (&'static str, Option<u32>, Option<u32>);

const GENRES: [Genre; 24] = [
    ("action", Some(28), Some(10759)),
    ("adventure", Some(12), Some(10759)),
    ("animation", Some(16), Some(16)),
    ("comedy", Some(35), Some(35)),
    ("crime", Some(80), Some(80)),
    ("documentary", Some(99), Some(99)),
    ("drama", Some(18), Some(18)),
    ("family", Some(10751), Some(10751)),
    ("fantasy", Some(14), Some(10765)),
    ("history", Some(36), None),
    ("horror", Some(27), None),
    ("kids", None, Some(10762)),
    ("music", Some(10402), None),
    ("mystery", Some(9648), Some(9648)),
    ("news", None, Some(10763)),
    ("reality", None, Some(10764)),
    ("romance", Some(10749), None),
    ("sci-fi", Some(878), Some(10765)),
    ("soap", None, Some(10766)),
    ("talk", None, Some(10767)),
    ("thriller", Some(53), None),
    ("tv-movie", Some(10770), None),
    ("war", Some(10752), Some(10768)),
    ("western", Some(37), Some(37)),
];

/// The tiles to browse by on the search page.
pub const TILES: [&str; 9] = [
    "sci-fi",
    "crime",
    "adventure",
    "drama",
    "comedy",
    "mystery",
    "animation",
    "family",
    "action",
];

/// For someone whose taste is not known yet.
pub const FIRST: [&str; 3] = ["comedy", "crime", "adventure"];

const FANTASY_KEYWORDS: [&str; 23] = [
    "fantasy",
    "fantasy world",
    "dark fantasy",
    "high fantasy",
    "urban fantasy",
    "epic fantasy",
    "sword and sorcery",
    "magic",
    "dragon",
    "witch",
    "witchcraft",
    "wizard",
    "sorcerer",
    "mythology",
    "fairy tale",
    "elves",
    "vampire",
    "werewolf",
    "demon",
    "ghost",
    "supernatural",
    "kingdom",
    "knight",
];

const SCIFI_KEYWORDS: [&str; 31] = [
    "science fiction",
    "space",
    "space opera",
    "space travel",
    "space exploration",
    "spaceship",
    "spacecraft",
    "alien",
    "alien invasion",
    "extraterrestrial",
    "robot",
    "android",
    "artificial intelligence (a.i.)",
    "time travel",
    "time machine",
    "dystopia",
    "dystopian",
    "future",
    "distant future",
    "near future",
    "post-apocalyptic",
    "post-apocalyptic future",
    "cyberpunk",
    "clone",
    "cloning",
    "genetic engineering",
    "virtual reality",
    "parallel universe",
    "parallel world",
    "multiverse",
    "alternate timeline",
];

/// Counts as science fiction only when there is no fantasy keyword.
const WEAK_SCIFI_KEYWORDS: [&str; 5] = [
    "superhero",
    "super power",
    "mutant",
    "experiment",
    "steampunk",
];

/// Maps TMDB genre IDs using strictly the movie OR TV genre map for `kind`.
pub fn keys_for(kind: Kind, ids: impl IntoIterator<Item = u32>) -> Vec<String> {
    let rec_kind = match kind {
        Kind::Movie => recommender::Kind::Movie,
        Kind::Series => recommender::Kind::Series,
    };
    recommender::genres::keys_for(rec_kind, ids)
}

/// Maps TMDB genre IDs and splits TV's joined "Sci-Fi & Fantasy" (10765) using TMDB keywords.
pub fn keys_for_with_keywords<'word>(
    kind: Kind,
    ids: impl IntoIterator<Item = u32>,
    keywords: impl IntoIterator<Item = &'word str>,
) -> Vec<String> {
    let id_list: Vec<u32> = ids.into_iter().collect();
    let mut found = keys_for(kind, id_list.iter().copied());
    if kind != Kind::Series || !id_list.contains(&10765) {
        return found;
    }
    let mut has_fantasy = false;
    let mut has_scifi = false;
    let mut has_weak_scifi = false;
    for raw in keywords {
        let word = raw.trim().to_ascii_lowercase();
        if FANTASY_KEYWORDS.contains(&word.as_str()) {
            has_fantasy = true;
        }
        if SCIFI_KEYWORDS.contains(&word.as_str()) {
            has_scifi = true;
        }
        if WEAK_SCIFI_KEYWORDS.contains(&word.as_str()) {
            has_weak_scifi = true;
        }
    }
    let effective_scifi = has_scifi || (!has_fantasy && has_weak_scifi);
    match (has_fantasy, effective_scifi) {
        (true, false) => found.retain(|key| key != "sci-fi"),
        (false, true) => found.retain(|key| key != "fantasy"),
        (true, true) | (false, false) => {}
    }
    found
}

pub fn keys(ids: impl IntoIterator<Item = u32>) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for id in ids {
        for (key, movie, series) in GENRES {
            let is_new = !found.iter().any(|held| held == key);
            if is_new && (movie == Some(id) || series == Some(id)) {
                found.push(key.to_owned());
            }
        }
    }
    found
}

/// Every Couch genre key, in stable order.
pub fn all_keys() -> [&'static str; 24] {
    GENRES.map(|(key, _, _)| key)
}

/// Checks a key that a client sent, and gives our own copy of it.
pub fn known(key: &str) -> Option<&'static str> {
    GENRES
        .iter()
        .map(|(known, _, _)| *known)
        .find(|known| *known == key)
}

pub fn id_of(kind: Kind, key: &str) -> Option<u32> {
    let (_, movie, series) = GENRES.iter().find(|(known, _, _)| *known == key)?;
    match kind {
        Kind::Movie => *movie,
        Kind::Series => *series,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joined_genres_become_both() {
        assert_eq!(keys([10765, 18, 14]), ["fantasy", "sci-fi", "drama"]);
        assert_eq!(keys([1]), Vec::<String>::new());
    }

    #[test]
    fn every_tile_can_be_looked_up() {
        for key in TILES.iter().chain(&FIRST) {
            assert!(id_of(Kind::Movie, key).is_some(), "{key}");
        }
        assert_eq!(known("sci-fi"), Some("sci-fi"));
        assert_eq!(known("sci-fi&x=1"), None);
    }

    #[test]
    fn tv_scifi_fantasy_splits_by_keywords() {
        // Knights and kingdoms -> fantasy only, not sci-fi.
        assert_eq!(
            keys_for_with_keywords(Kind::Series, [10765, 18], ["knight", "kingdom"]),
            ["fantasy", "drama"]
        );
        // Space and robots -> sci-fi only.
        assert_eq!(
            keys_for_with_keywords(Kind::Series, [10765], ["Space Opera", "robot"]),
            ["sci-fi"]
        );
        // Weak sci-fi counts when there is no fantasy word.
        assert_eq!(
            keys_for_with_keywords(Kind::Series, [10765], ["superhero", "steampunk"]),
            ["sci-fi"]
        );
        // Weak sci-fi does NOT count when a fantasy word is present.
        assert_eq!(
            keys_for_with_keywords(Kind::Series, [10765], ["magic", "steampunk"]),
            ["fantasy"]
        );
        // Both strong fantasy and strong sci-fi -> keep both.
        assert_eq!(
            keys_for_with_keywords(Kind::Series, [10765], ["dragon", "time travel"]),
            ["sci-fi", "fantasy"]
        );
        // Neither -> keep both.
        assert_eq!(
            keys_for_with_keywords(Kind::Series, [10765], ["based on novel"]),
            ["sci-fi", "fantasy"]
        );
        assert_eq!(
            keys_for_with_keywords(Kind::Series, [10765], std::iter::empty::<&str>()),
            ["sci-fi", "fantasy"]
        );
        // Movies are never split by TV 10765 logic.
        assert_eq!(
            keys_for_with_keywords(Kind::Movie, [878, 14], ["knight"]),
            ["sci-fi", "fantasy"]
        );
        // Exact match only: partial substring like "starship" or "knighthood" does not match.
        assert_eq!(
            keys_for_with_keywords(Kind::Series, [10765], ["knighthood"]),
            ["sci-fi", "fantasy"]
        );
        // Exact A.I. keyword works.
        assert_eq!(
            keys_for_with_keywords(Kind::Series, [10765], ["artificial intelligence (a.i.)"]),
            ["sci-fi"]
        );
    }
}
