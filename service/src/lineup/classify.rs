//! List assignment (rule 1) and kind classification (rule 5).
use std::collections::HashMap;

use super::{
    OfficialChannel, REST,
    clean::{
        contains_word_phrase, fold_accents, fold_raised_to_ascii, strip_invisible, trim_end_signs,
    },
};

/// Normalizes `rules.prefixes` to uppercase keys and normalized list targets (`UK` -> `GB`).
pub(super) fn normalized_prefixes(prefixes: &HashMap<String, String>) -> HashMap<String, String> {
    let mut out = HashMap::with_capacity(prefixes.len());
    for (key, target) in prefixes {
        let norm_key = key.trim().to_ascii_uppercase();
        let norm_target = normalize_list_code(target);
        if !norm_key.is_empty() && !norm_target.is_empty() {
            out.insert(norm_key, norm_target);
        }
    }
    out
}

pub(super) fn normalize_list_code(raw: &str) -> String {
    let upper = raw.trim().to_ascii_uppercase();
    if upper == "UK" {
        "GB".to_owned()
    } else {
        upper
    }
}

fn is_two_ascii_upper(text: &str) -> bool {
    text.len() == 2 && text.bytes().all(|byte| byte.is_ascii_uppercase())
}

/// Resolves the list code (`NL`, `GB`, ..., or `ZZ`) from `genres` and `stripped_name` (rule 1).
pub(super) fn resolve_list(
    genres: &[String],
    stripped_name: &str,
    prefixes: &HashMap<String, String>,
) -> String {
    // Find the first genre with `|` (provider group format `NL| SPORT HD/4K`).
    for genre in genres {
        let clean_genre = strip_invisible(genre);
        if let Some((before, _after)) = clean_genre.split_once('|') {
            let word = before.trim().to_ascii_uppercase();
            if let Some(mapped) = prefixes.get(&word) {
                if let Some(from_name) = country_from_colon_prefix(stripped_name, prefixes) {
                    return from_name;
                }
                return mapped.clone();
            }
            if word == "UK" {
                return "GB".to_owned();
            }
            if is_two_ascii_upper(&word) {
                return word;
            }
        }
    }
    // Group gave nothing: fall back to the channel name itself (`NL| NPO 1`, `UK: BBC ONE`).
    if let Some(from_name) = list_from_name(stripped_name, prefixes) {
        return from_name;
    }
    REST.to_owned()
}

/// Inside a `prefixes` group (`8K`, `4K`), checks whether `name` begins with `CC:` (a country word and a colon).
fn country_from_colon_prefix(
    stripped_name: &str,
    prefixes: &HashMap<String, String>,
) -> Option<String> {
    let trimmed = trim_end_signs(stripped_name);
    let (before, after) = trimmed.split_once(':')?;
    if after.trim().is_empty() {
        return None;
    }
    let word = before.trim();
    if word.chars().any(char::is_whitespace) {
        return None;
    }
    let upper = word.to_ascii_uppercase();
    if upper == "UK" {
        return Some("GB".to_owned());
    }
    if let Some(mapped) = prefixes.get(&upper) {
        return (mapped != REST).then(|| mapped.clone());
    }
    if is_two_ascii_upper(&upper) && upper != REST {
        return Some(upper);
    }
    None
}

fn list_from_name(stripped_name: &str, prefixes: &HashMap<String, String>) -> Option<String> {
    let trimmed = trim_end_signs(stripped_name);
    let colon_pos = trimmed.find(':');
    let pipe_pos = trimmed.find('|');
    let sep_pos = match (colon_pos, pipe_pos) {
        (Some(col), Some(pip)) => col.min(pip),
        (Some(col), None) => col,
        (None, Some(pip)) => pip,
        (None, None) => return None,
    };
    let before = trimmed.get(..sep_pos)?.trim();
    let after = trimmed.get(sep_pos + 1..)?.trim();
    if before.is_empty() || after.is_empty() || before.chars().any(char::is_whitespace) {
        return None;
    }
    let upper = before.to_ascii_uppercase();
    if let Some(mapped) = prefixes.get(&upper) {
        if let Some(inner) = country_from_colon_prefix(after, prefixes) {
            return Some(inner);
        }
        return Some(mapped.clone());
    }
    if upper == "UK" {
        return Some("GB".to_owned());
    }
    if is_two_ascii_upper(&upper) {
        return Some(upper);
    }
    None
}

/// Classifies a channel's kind from its provider groups (rule 5).
pub(super) fn kind_from_groups(genres: &[String], list: &str) -> &'static str {
    for genre in genres {
        let kind = kind_from_group(genre, list);
        if kind != "general" {
            return kind;
        }
    }
    "general"
}

fn kind_from_group(genre: &str, list: &str) -> &'static str {
    let clean = strip_invisible(genre);
    let body = clean
        .split_once('|')
        .map_or(clean.as_str(), |(_, after)| after);
    let folded = fold_accents(&fold_raised_to_ascii(body)).to_ascii_lowercase();

    // `24/7` comes before `ppv` so `US| 24/7 PPV` is nonstop, not timed events.
    if folded.contains("24/7") {
        return "nonstop";
    }
    if contains_word_phrase(&folded, "ppv")
        || folded.contains("event")
        || contains_word_phrase(&folded, "replay")
        || folded.contains("game pass")
    {
        return "events";
    }
    if contains_word_phrase(&folded, "radio") {
        return "radio";
    }
    if folded.contains("on demand")
        || folded.contains("original")
        || folded.contains("reality show")
        || folded.contains("series raw")
        || folded.contains("cinema tv shows")
        || folded.contains("sky store")
        || folded.contains("iplayer")
        || folded.contains("netflix on air")
    {
        return "nonstop";
    }
    if folded.contains("sport")
        || contains_word_phrase(&folded, "dazn")
        || folded.contains("formula 1")
        || folded.contains("motogp")
        || folded.contains("serie a")
        || folded.contains("champions league")
        || contains_word_phrase(&folded, "uefa")
    {
        return "sport";
    }
    if contains_word_phrase(&folded, "news")
        || contains_word_phrase(&folded, "nieuws")
        || contains_word_phrase(&folded, "lajme")
        || folded.contains("nachrichten")
        || folded.contains("notizie")
    {
        return "news";
    }
    if folded.contains("movie")
        || folded.contains("film")
        || folded.contains("cinema")
        || contains_word_phrase(&folded, "cine")
        || folded.contains("bioscoop")
    {
        return "movies";
    }
    if contains_word_phrase(&folded, "kids")
        || folded.contains("kinderen")
        || folded.contains("bambini")
        || folded.contains("femije")
        || folded.contains("cartoon")
        || folded.contains("jeugd")
        || folded.contains("children")
    {
        return "kids";
    }
    if folded.contains("docu")
        || folded.contains("dokumentar")
        || contains_word_phrase(&folded, "docs")
    {
        return "documentary";
    }
    if folded.contains("music")
        || folded.contains("muziek")
        || folded.contains("muzike")
        || folded.contains("musica")
    {
        return "music";
    }
    if folded.contains("regional")
        || folded.contains("regionali")
        || folded.contains("regionaal")
        || folded.contains("omrop")
        || folded.contains("lokaal")
        || contains_word_phrase(&folded, "local")
    {
        return "regional";
    }
    if list == "US" && is_us_local_group(&folded) {
        return "regional";
    }
    "general"
}

fn is_us_local_group(folded_lower: &str) -> bool {
    for word in [
        "abc",
        "nbc",
        "cbs",
        "fox",
        "cw",
        "telemundo",
        "univision",
        "unimas",
        "city",
        "miami",
        "new york",
        "los angeles",
        "chicago",
        "boston",
        "dallas",
        "houston",
        "atlanta",
        "seattle",
        "denver",
        "phoenix",
        "detroit",
        "philadelphia",
        "orlando",
        "tampa",
        "san francisco",
        "las vegas",
    ] {
        if contains_word_phrase(folded_lower, word) {
            return true;
        }
    }
    false
}

/// Maps an official channel's adult flag and genres to our kind (rule 5).
/// Returns `None` when the official channel has no genres and is not adult.
pub(super) fn kind_from_official(official: &OfficialChannel) -> Option<&'static str> {
    if official.is_adult {
        return Some("other");
    }
    if official.genres.is_empty() {
        return None;
    }
    let mut saw_any = false;
    for genre in &official.genres {
        let lower = fold_accents(genre).to_ascii_lowercase();
        let trimmed = lower.trim();
        if trimmed.is_empty() {
            continue;
        }
        saw_any = true;
        let mapped = map_official_genre(trimmed);
        if mapped != "general" {
            return Some(mapped);
        }
    }
    saw_any.then_some("general")
}

fn map_official_genre(lower: &str) -> &'static str {
    if lower.contains("sport") {
        return "sport";
    }
    if lower.contains("film") || lower.contains("movie") || lower.contains("cinema") {
        return "movies";
    }
    if lower.contains("kids")
        || lower.contains("kind")
        || lower.contains("jeugd")
        || lower.contains("children")
    {
        return "kids";
    }
    if lower.contains("nieuws") || lower.contains("news") {
        return "news";
    }
    if lower.contains("docu") {
        return "documentary";
    }
    if lower.contains("muziek") || lower.contains("music") {
        return "music";
    }
    if lower.contains("regionaal")
        || lower.contains("regional")
        || lower.contains("lokaal")
        || lower.contains("local")
    {
        return "regional";
    }
    if lower.contains("radio") {
        return "radio";
    }
    // `Algemeen`, `Entertainment`, `Lifestyle`, `Cultuur`, `General`, `International`, `Shopping` -> general.
    "general"
}

/// Fallback kind from the cleaned channel name when still `general` and no official match (rule 5).
pub(super) fn kind_from_name(clean_name: &str) -> Option<&'static str> {
    if says_radio(clean_name) {
        return Some("radio");
    }
    let lower = fold_accents(clean_name).to_ascii_lowercase();
    if contains_word_phrase(&lower, "stingray")
        || contains_word_phrase(&lower, "mtv")
        || contains_word_phrase(&lower, "hits")
        || contains_word_phrase(&lower, "music")
    {
        return Some("music");
    }
    if contains_word_phrase(&lower, "rtv")
        || contains_word_phrase(&lower, "omroep")
        || contains_word_phrase(&lower, "omrop")
        || contains_word_phrase(&lower, "regio")
        || has_prefix_word(&lower, "rtv")
        || has_prefix_word(&lower, "regio")
    {
        return Some("regional");
    }
    None
}

/// A radio station by its own name: `BBC Radio 1`, `NPO 3FM`, `DeltaFM`. Not `RFM TV`, which is television.
pub(super) fn says_radio(clean_name: &str) -> bool {
    let lower = fold_accents(clean_name).to_ascii_lowercase();
    if contains_word_phrase(&lower, "tv") {
        return false;
    }
    lower
        .split(|letter: char| !letter.is_alphanumeric())
        .any(|word| {
            word == "radio"
                || word.strip_suffix("fm").is_some_and(|stem| {
                    stem.is_empty()
                        || stem.chars().count() > 1
                        || stem.chars().all(|letter| letter.is_ascii_digit())
                })
        })
        || has_prefix_word(&lower, "radio")
}

/// Matches a token like `rtv80` or `regio8` (prefix followed by digits).
fn has_prefix_word(lower: &str, prefix: &str) -> bool {
    lower
        .split(|letter: char| !letter.is_alphanumeric())
        .any(|word| {
            word.strip_prefix(prefix).is_some_and(|rest| {
                !rest.is_empty() && rest.chars().all(|chr| chr.is_ascii_digit())
            })
        })
}
