//! Channel name cleaning, label learning, accent folding, capitalization, and source ranking.
use std::collections::{HashMap, HashSet};

pub(super) const NAME_CHARS_MAX: usize = 120;
const LABEL_MAX_CHARS: usize = 12;
const LABEL_MIN_COUNT: usize = 8;
const MAX_LABELS_STRIPPED: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DropReason {
    EmptyOrSigns,
    Heading,
    NoEventSlot,
}

#[derive(Debug, Clone)]
pub(super) struct CleanedName {
    pub(super) display: String,
    pub(super) had_label: bool,
    pub(super) had_raised: bool,
}

/// Removes invisible directional/BOM/variation characters and turns NBSP into a regular space.
pub(super) fn strip_invisible(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for letter in text.chars() {
        if is_invisible(letter) {
            continue;
        }
        if letter == '\u{00A0}' {
            out.push(' ');
            continue;
        }
        if out.is_empty() && is_combining_mark(letter) {
            continue;
        }
        out.push(letter);
    }
    out
}

fn is_invisible(letter: char) -> bool {
    matches!(
        letter,
        '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FE0E}'
            | '\u{FE0F}'
            | '\u{FEFF}'
    )
}

fn is_combining_mark(letter: char) -> bool {
    matches!(
        letter,
        '\u{0300}'..='\u{036F}'
            | '\u{064B}'..='\u{065F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{FE20}'..='\u{FE2F}'
    )
}

/// Maps raised, superscript, subscript, or small-capital letters to ordinary ASCII characters.
pub(super) fn raised_to_ascii(letter: char) -> Option<char> {
    let mapped = match letter {
        '⁰' | '₀' => '0',
        '¹' | '₁' => '1',
        '²' | '₂' => '2',
        '³' | '₃' => '3',
        '⁴' | '₄' => '4',
        '⁵' | '₅' => '5',
        '⁶' | '₆' => '6',
        '⁷' | '₇' => '7',
        '⁸' | '₈' => '8',
        '⁹' | '₉' => '9',
        '⁺' | '₊' => '+',
        '⁻' | '₋' => '-',
        '⁼' | '₌' => '=',
        '⁽' | '₍' => '(',
        '⁾' | '₎' => ')',
        'ᴬ' | 'ᴀ' => 'A',
        'ᴮ' | 'ʙ' => 'B',
        'ᴄ' => 'C',
        'ᴰ' | 'ᴅ' => 'D',
        'ᴱ' | 'ᴇ' => 'E',
        'ꜰ' => 'F',
        'ᴳ' | 'ɢ' => 'G',
        'ᴴ' | 'ʜ' => 'H',
        'ᴵ' | 'ɪ' => 'I',
        'ᴶ' | 'ᴊ' => 'J',
        'ᴷ' | 'ᴋ' => 'K',
        'ᴸ' | 'ʟ' => 'L',
        'ᴹ' | 'ᴍ' => 'M',
        'ᴺ' | 'ɴ' => 'N',
        'ᴼ' | 'ᴏ' => 'O',
        'ᴾ' | 'ᴘ' => 'P',
        'ꞯ' => 'Q',
        'ᴿ' | 'ʀ' => 'R',
        'ꜱ' => 'S',
        'ᵀ' | 'ᴛ' => 'T',
        'ᵁ' | 'ᴜ' => 'U',
        'ⱽ' | 'ᴠ' => 'V',
        'ᵂ' | 'ᴡ' => 'W',
        'ʏ' => 'Y',
        'ᴢ' => 'Z',
        'ᵃ' | 'ₐ' => 'a',
        'ᵇ' => 'b',
        'ᶜ' => 'c',
        'ᵈ' => 'd',
        'ᵉ' | 'ₑ' => 'e',
        'ᶠ' => 'f',
        'ᵍ' => 'g',
        'ʰ' | 'ₕ' => 'h',
        'ⁱ' | 'ᶦ' => 'i',
        'ʲ' => 'j',
        'ᵏ' | 'ₖ' => 'k',
        'ˡ' | 'ₗ' => 'l',
        'ᵐ' | 'ₘ' => 'm',
        'ⁿ' | 'ₙ' => 'n',
        'ᵒ' | 'ₒ' => 'o',
        'ᵖ' | 'ₚ' => 'p',
        'ʳ' => 'r',
        'ˢ' | 'ₛ' => 's',
        'ᵗ' | 'ₜ' => 't',
        'ᵘ' => 'u',
        'ᵛ' => 'v',
        'ʷ' => 'w',
        'ˣ' | 'ₓ' => 'x',
        'ʸ' => 'y',
        'ᶻ' => 'z',
        _ => return None,
    };
    Some(mapped)
}

pub(super) fn has_raised_chars(text: &str) -> bool {
    text.chars().any(|letter| raised_to_ascii(letter).is_some())
}

pub(super) fn fold_raised_to_ascii(text: &str) -> String {
    text.chars()
        .map(|letter| raised_to_ascii(letter).unwrap_or(letter))
        .collect()
}

/// Folds common Latin accented letters to ASCII equivalents and removes combining marks.
pub(super) fn fold_accents(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for letter in text.chars() {
        if is_combining_mark(letter) {
            continue;
        }
        if letter.is_ascii() {
            out.push(letter);
            continue;
        }
        match fold_latin_char(letter) {
            Some(replacement) => out.push_str(replacement),
            None => out.push(letter),
        }
    }
    out
}

fn fold_latin_char(letter: char) -> Option<&'static str> {
    let folded = match letter {
        'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'Ā' | 'Ă' | 'Ą' => "A",
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'Æ' => "AE",
        'æ' => "ae",
        'Ç' | 'Ć' | 'Ĉ' | 'Ċ' | 'Č' => "C",
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
        'Ð' | 'Ď' | 'Đ' => "D",
        'ð' | 'ď' | 'đ' => "d",
        'È' | 'É' | 'Ê' | 'Ë' | 'Ē' | 'Ĕ' | 'Ė' | 'Ę' | 'Ě' => "E",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'Ĝ' | 'Ğ' | 'Ġ' | 'Ģ' => "G",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
        'Ĥ' | 'Ħ' => "H",
        'ĥ' | 'ħ' => "h",
        'Ì' | 'Í' | 'Î' | 'Ï' | 'Ĩ' | 'Ī' | 'Ĭ' | 'Į' | 'İ' => "I",
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
        'Ĵ' => "J",
        'ĵ' => "j",
        'Ķ' => "K",
        'ķ' => "k",
        'Ĺ' | 'Ļ' | 'Ľ' | 'Ŀ' | 'Ł' => "L",
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => "l",
        'Ñ' | 'Ń' | 'Ņ' | 'Ň' => "N",
        'ñ' | 'ń' | 'ņ' | 'ň' => "n",
        'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'Ō' | 'Ŏ' | 'Ő' => "O",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
        'Œ' => "OE",
        'œ' => "oe",
        'Ŕ' | 'Ŗ' | 'Ř' => "R",
        'ŕ' | 'ŗ' | 'ř' => "r",
        'Ś' | 'Ŝ' | 'Ş' | 'Š' => "S",
        'ś' | 'ŝ' | 'ş' | 'š' => "s",
        'ß' => "ss",
        'Ţ' | 'Ť' | 'Ŧ' => "T",
        'ţ' | 'ť' | 'ŧ' => "t",
        'Þ' => "TH",
        'þ' => "th",
        'Ù' | 'Ú' | 'Û' | 'Ü' | 'Ũ' | 'Ū' | 'Ŭ' | 'Ů' | 'Ű' | 'Ų' => "U",
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'Ŵ' => "W",
        'ŵ' => "w",
        'Ý' | 'Ŷ' | 'Ÿ' => "Y",
        'ý' | 'ÿ' | 'ŷ' => "y",
        'Ź' | 'Ż' | 'Ž' => "Z",
        'ź' | 'ż' | 'ž' => "z",
        _ => return None,
    };
    Some(folded)
}

/// Rich merge key: accents folded, `&` -> `and`, `+` -> `plus`, alphanumeric lowercase,
/// and alphabetic runs ending in `sports` normalized to `sport`.
pub(super) fn merge_key(name: &str) -> String {
    let folded = fold_accents(name);
    let mut out = String::with_capacity(folded.len() + 8);
    let mut word = String::new();
    let flush_word = |buf: &mut String, dest: &mut String| {
        if buf.is_empty() {
            return;
        }
        if let Some(stem) = buf.strip_suffix("sports") {
            dest.push_str(stem);
            dest.push_str("sport");
        } else {
            dest.push_str(buf);
        }
        buf.clear();
    };
    for letter in folded.chars() {
        if letter == '&' {
            flush_word(&mut word, &mut out);
            out.push_str("and");
        } else if letter == '+' {
            flush_word(&mut word, &mut out);
            out.push_str("plus");
        } else if letter.is_alphabetic() {
            for lower in letter.to_lowercase() {
                word.push(lower);
            }
        } else if letter.is_numeric() {
            flush_word(&mut word, &mut out);
            out.push(letter);
        } else {
            flush_word(&mut word, &mut out);
        }
    }
    flush_word(&mut word, &mut out);
    out
}

/// Detects lines that should be dropped outright (rule 2): empty/signs-only, headings, empty event slots.
pub(super) fn check_drop(stripped_name: &str) -> Option<DropReason> {
    let trimmed = stripped_name.trim();
    if trimmed.is_empty() || !trimmed.chars().any(char::is_alphanumeric) {
        return Some(DropReason::EmptyOrSigns);
    }
    if is_heading(trimmed) {
        return Some(DropReason::Heading);
    }
    if is_no_event_slot(trimmed) {
        return Some(DropReason::NoEventSlot);
    }
    None
}

fn is_heading(trimmed: &str) -> bool {
    for banner in ["##", "==", "**", "__", "---", "━━", "──", "══", "••"] {
        if trimmed.starts_with(banner) || trimmed.ends_with(banner) {
            return true;
        }
    }
    false
}

fn is_no_event_slot(trimmed: &str) -> bool {
    let lower = trimmed.to_ascii_lowercase();
    for phrase in [
        "no event",
        "no stream",
        "no match",
        "geen event",
        "not streaming",
        "no game",
    ] {
        if contains_word_phrase(&lower, phrase) {
            return true;
        }
    }
    false
}

/// Matches `phrase` inside `lower` only when preceded by start-of-string or a non-alphanumeric char.
pub(super) fn contains_word_phrase(lower: &str, phrase: &str) -> bool {
    let mut rest = lower;
    let mut prev_alnum = false;
    while let Some(pos) = rest.find(phrase) {
        let before = rest.get(..pos).unwrap_or("");
        let boundary_before = before
            .chars()
            .next_back()
            .map_or(!prev_alnum, |letter| !letter.is_alphanumeric());
        let after = rest.get(pos + phrase.len()..).unwrap_or("");
        let boundary_after = after
            .chars()
            .next()
            .is_none_or(|letter| !letter.is_alphanumeric());
        if boundary_before && boundary_after {
            return true;
        }
        let char_len = rest
            .get(pos..)
            .and_then(|tail| tail.chars().next())
            .map_or(1, char::len_utf8);
        let step = pos + char_len;
        prev_alnum = rest
            .get(..step)
            .and_then(|chunk| chunk.chars().next_back())
            .is_some_and(char::is_alphanumeric);
        let Some(next_rest) = rest.get(step..) else {
            break;
        };
        rest = next_rest;
    }
    false
}

fn is_never_label(upper: &str) -> bool {
    matches!(upper, "NEXT" | "END" | "ENDED" | "LIVE" | "FINISHED")
}

/// Two ASCII capitals (`NL`, `FR`, `AL`, ...), `UK` in any case, or a configured provider prefix.
pub(super) fn is_country_label(word: &str, prefixes: &HashMap<String, String>) -> bool {
    let trimmed = word.trim();
    if trimmed.len() == 2 && trimmed.bytes().all(|byte| byte.is_ascii_uppercase()) {
        return true;
    }
    if trimmed.eq_ignore_ascii_case("uk") {
        return true;
    }
    prefixes.contains_key(&trimmed.to_ascii_uppercase())
}

/// Extracts `(raw_word, rest)` if `text` starts with a valid single-word label (`<= 12` chars) before `:` or `|`.
fn split_front_label(text: &str) -> Option<(&str, &str)> {
    // `UK; Baby TV` is a slip of the pen for `UK: Baby TV`; anywhere else a semicolon belongs to the name.
    let slip = matches!(text.as_bytes(), [first, second, b';', ..]
        if first.is_ascii_uppercase() && second.is_ascii_uppercase())
    .then_some(2);
    let sep_pos = slip.or_else(|| text.find([':', '|']))?;
    let before = text.get(..sep_pos)?.trim();
    let after = text.get(sep_pos + 1..)?.trim();
    if before.is_empty() || after.is_empty() {
        return None;
    }
    if before.chars().count() > LABEL_MAX_CHARS {
        return None;
    }
    if before.chars().any(char::is_whitespace) || !before.chars().any(char::is_alphanumeric) {
        return None;
    }
    Some((before, after))
}

/// Learns a provider's own label prefixes appearing before `:` or `|` at least 8 times across the whole list.
pub(super) fn learn_labels(
    stripped_names: &[&str],
    prefixes: &HashMap<String, String>,
) -> HashSet<String> {
    let mut learned: HashSet<String> = HashSet::new();
    for _round in 0..MAX_LABELS_STRIPPED {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for raw in stripped_names {
            let mut rest = trim_end_signs(raw.trim());
            for _step in 0..MAX_LABELS_STRIPPED {
                let Some((word, after)) = split_front_label(rest) else {
                    break;
                };
                let upper = word.to_ascii_uppercase();
                if is_never_label(&upper) {
                    break;
                }
                if learned.contains(&upper) || is_country_label(word, prefixes) {
                    rest = trim_end_signs(after);
                    continue;
                }
                *counts.entry(upper).or_insert(0) += 1;
                break;
            }
        }
        let mut added = false;
        for (word, count) in counts {
            if count >= LABEL_MIN_COUNT && !is_never_label(&word) && learned.insert(word) {
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    learned
}

pub(super) fn is_end_sign(letter: char) -> bool {
    letter.is_whitespace()
        || matches!(
            letter,
            '◉' | '●'
                | '○'
                | '•'
                | '‣'
                | '◦'
                | '★'
                | '☆'
                | '✪'
                | '⚽'
                | '▎'
                | '▍'
                | '▌'
                | '▋'
                | '▊'
                | '▉'
                | '█'
                | '▏'
                | '│'
                | '┃'
                | '║'
                | '►'
                | '▸'
                | '▶'
                | '◄'
                | '◂'
                | '◀'
                | '◆'
                | '◇'
                | '■'
                | '□'
                | '▪'
                | '▫'
                | '❖'
                | '✦'
                | '✧'
                | '⚡'
                | '🔥'
                | '📺'
                | '🎬'
                | '🔴'
                | '🟢'
                | '🔵'
                | '⚪'
                | '⚫'
                | '🟡'
                | '🟣'
                | '🟠'
                | '✓'
                | '✔'
                | '✕'
                | '✖'
                | '✗'
                | '✘'
                | '»'
                | '«'
                | '›'
                | '‹'
                | '–'
                | '—'
                | '|'
                | ':'
                | ';'
                | ','
        )
}

pub(super) fn trim_end_signs(text: &str) -> &str {
    text.trim_matches(is_end_sign)
}

fn trim_dangling_connectors(text: &str) -> &str {
    text.trim_matches(|letter: char| is_end_sign(letter) || matches!(letter, '&' | '-' | '/' | '*'))
}

/// Applies Rule 3 cleaning to a non-event channel name (already stripped of invisible marks).
pub(super) fn clean_channel_name(
    stripped: &str,
    learned: &HashSet<String>,
    prefixes: &HashMap<String, String>,
) -> CleanedName {
    let had_raised = has_raised_chars(stripped);
    let mut rest = trim_end_signs(stripped);
    let mut had_label = false;

    for _step in 0..MAX_LABELS_STRIPPED {
        let Some((word, after)) = split_front_label(rest) else {
            break;
        };
        let upper = word.to_ascii_uppercase();
        if is_never_label(&upper) {
            break;
        }
        if learned.contains(&upper) || is_country_label(word, prefixes) {
            had_label = true;
            rest = trim_end_signs(after);
        } else {
            break;
        }
    }

    // Remove every whitespace-separated word containing raised/small letters.
    // If nothing would remain, turn the raised/small letters into ordinary letters instead.
    let without_raised: Vec<&str> = rest
        .split_whitespace()
        .filter(|word| !has_raised_chars(word))
        .collect();
    let owned_step = if without_raised.is_empty() && has_raised_chars(rest) {
        fold_raised_to_ascii(rest)
    } else {
        without_raised.join(" ")
    };

    let after_brackets = strip_tag_brackets(&owned_step);
    let trimmed = trim_dangling_connectors(&after_brackets);

    // Split on whitespace, keeping internal punctuation intact, and clean middle/trailing tech tokens.
    let mut words: Vec<String> = trimmed.split_whitespace().map(ToOwned::to_owned).collect();

    // Strip trailing decorative/connector tokens or quality tokens.
    strip_trailing_tech(&mut words);

    // Strip `HEVC`, `LQ`, `RAW` also in the middle (never emptying the whole name).
    if words.len() > 1 {
        let kept: Vec<String> = words
            .iter()
            .filter(|word| !is_middle_tech_token(trim_end_signs(word)))
            .cloned()
            .collect();
        if !kept.is_empty() {
            words = kept;
        }
    }

    // Re-strip any newly exposed trailing tech tokens or dangling connectors (e.g. `HD` exposed after removing `HEVC`),
    // as well as a tech token sitting immediately before a trailing bracketed annotation (`FOX 2 HD [San Francisco]`).
    strip_trailing_tech(&mut words);
    strip_tech_before_trailing_bracket(&mut words);

    // Normalize asymmetric slash spacing like `VERONICA /DISNEY` -> `VERONICA / DISNEY`
    // without touching tight slashes like `24/7` or `A/B`.
    let mut normalized_words: Vec<String> = Vec::with_capacity(words.len() + 2);
    for (idx, word) in words.into_iter().enumerate() {
        if idx > 0
            && let Some(after_slash) = word.strip_prefix('/')
            && !after_slash.is_empty()
        {
            normalized_words.push("/".to_owned());
            normalized_words.push(after_slash.to_owned());
            continue;
        }
        if let Some(before_slash) = word.strip_suffix('/')
            && !before_slash.is_empty()
        {
            normalized_words.push(before_slash.to_owned());
            normalized_words.push("/".to_owned());
            continue;
        }
        normalized_words.push(word);
    }

    let joined = trim_dangling_connectors(&normalized_words.join(" ")).to_owned();
    let display = if joined.is_empty() {
        let fallback = trim_end_signs(rest);
        let fallback = if fallback.is_empty() {
            trim_end_signs(stripped)
        } else {
            fallback
        };
        let collapsed: String = fallback.split_whitespace().collect::<Vec<_>>().join(" ");
        truncate_chars(&fix_caps(&collapsed), NAME_CHARS_MAX)
    } else {
        truncate_chars(&fix_caps(&joined), NAME_CHARS_MAX)
    };

    CleanedName {
        display,
        had_label,
        had_raised,
    }
}

pub(super) fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars()
        .take(max_chars)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

fn strip_trailing_tech(words: &mut Vec<String>) {
    loop {
        while words.len() > 1
            && words
                .last()
                .is_some_and(|word| trim_dangling_connectors(word).is_empty())
        {
            words.pop();
        }
        if words.len() > 1
            && words
                .last()
                .is_some_and(|word| is_tech_token(trim_end_signs(word)))
        {
            words.pop();
            if words.len() > 1
                && words
                    .last()
                    .is_some_and(|prev| prev.eq_ignore_ascii_case("full"))
            {
                words.pop();
            }
            continue;
        }
        break;
    }
}

/// Strips a quality word sitting immediately before a trailing bracketed annotation,
/// e.g. `FOX 2 HD [San Francisco]` -> `FOX 2 [San Francisco]`.
fn strip_tech_before_trailing_bracket(words: &mut Vec<String>) {
    let Some(last) = words.last() else {
        return;
    };
    let close_char = if last.ends_with(']') {
        ']'
    } else if last.ends_with(')') {
        ')'
    } else {
        return;
    };
    let open_char = if close_char == ']' { '[' } else { '(' };
    let mut bracket_start = None;
    for (idx, word) in words.iter().enumerate().rev() {
        if word.starts_with(open_char) {
            bracket_start = Some(idx);
            break;
        }
    }
    let Some(mut start_idx) = bracket_start else {
        return;
    };
    while start_idx >= 2
        && words
            .get(start_idx - 1)
            .is_some_and(|word| is_tech_token(trim_end_signs(word)))
    {
        words.remove(start_idx - 1);
        start_idx -= 1;
        if start_idx >= 2
            && words
                .get(start_idx - 1)
                .is_some_and(|prev| prev.eq_ignore_ascii_case("full"))
        {
            words.remove(start_idx - 1);
            start_idx -= 1;
        }
    }
}

pub(super) fn strip_tag_brackets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let Some(pos) = rest.find(['[', '(']) else {
            out.push_str(rest);
            break;
        };
        let before = rest.get(..pos).unwrap_or("");
        let from_open = rest.get(pos..).unwrap_or("");
        out.push_str(before);
        let close = if from_open.starts_with('[') { ']' } else { ')' };
        let after_open = from_open.get(1..).unwrap_or("");
        let Some((inside, after_close)) = after_open.split_once(close) else {
            out.push_str(from_open);
            break;
        };
        let is_tag_group = inside
            .split(|letter: char| {
                letter.is_whitespace() || matches!(letter, '/' | '-' | '|' | ',' | '@')
            })
            .filter(|part| !part.is_empty())
            .all(is_bracket_tech_token);
        if is_tag_group {
            out.push(' ');
        } else {
            if let Some(open_char) = from_open.chars().next() {
                out.push(open_char);
            }
            out.push_str(inside);
            out.push(close);
        }
        rest = after_close;
    }
    out
}

fn is_middle_tech_token(token: &str) -> bool {
    token.eq_ignore_ascii_case("hevc")
        || token.eq_ignore_ascii_case("lq")
        || token.eq_ignore_ascii_case("raw")
}

fn is_bracket_tech_token(token: &str) -> bool {
    is_tech_token(token)
        || token.eq_ignore_ascii_case("audio")
        || token.eq_ignore_ascii_case("double")
        || token.eq_ignore_ascii_case("full")
}

pub(super) fn is_tech_token(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "4k" | "8k"
            | "uhd"
            | "fhd"
            | "fullhd"
            | "hd"
            | "sd"
            | "hevc"
            | "h265"
            | "h.265"
            | "h264"
            | "h.264"
            | "3840p"
            | "2160p"
            | "1080p"
            | "720p"
            | "576p"
            | "50fps"
            | "60fps"
            | "30fps"
            | "25fps"
            | "fps"
            | "raw"
            | "vip"
            | "backup"
            | "bkp"
            | "bk"
            | "bk1"
            | "bk2"
            | "bk3"
            | "alt"
            | "feed"
            | "low"
            | "lq"
            | "hq"
            | "multi"
            | "hdr"
            | "hdr10"
            | "sdr"
    ) {
        return true;
    }
    if lower.contains('/') {
        let mut parts = lower.split('/').filter(|part| !part.is_empty());
        if let Some(first) = parts.next() {
            return is_tech_token(first) && parts.all(is_tech_token);
        }
    }
    false
}

/// Converts ALL-CAPS names into ordinary title case; names that already contain lowercase stay untouched.
pub(super) fn fix_caps(text: &str) -> String {
    if text.chars().any(char::is_lowercase) {
        return text.to_owned();
    }
    if !text.chars().any(char::is_uppercase) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut is_first = true;
    let mut after_comma = false;
    for token in text.split_whitespace() {
        if !is_first {
            out.push(' ');
        }
        out.push_str(&fix_caps_token(token, is_first, after_comma));
        after_comma = token.ends_with(',');
        is_first = false;
    }
    out
}

fn fix_caps_token(token: &str, is_first: bool, after_comma: bool) -> String {
    // Keep 4-letter US TV callsigns in parentheses uppercase (`(WXYZ)`, `(KABC)`),
    // except the direction `(WEST)`.
    if let Some(inside) = token
        .strip_prefix('(')
        .and_then(|rest| rest.strip_suffix(')'))
        && inside.len() == 4
        && inside.bytes().all(|byte| byte.is_ascii_uppercase())
        && (inside.starts_with('W') || inside.starts_with('K'))
        && inside != "WEST"
    {
        return token.to_owned();
    }
    // Keep 2-letter state/region abbreviations after a comma uppercase (`Bangor, ME`, `Portland, OR`).
    if after_comma {
        let core = token.trim_matches(|letter: char| !letter.is_alphanumeric());
        if core.len() == 2 && core.bytes().all(|byte| byte.is_ascii_uppercase()) {
            return token.to_owned();
        }
    }
    // Handle hyphenated and slash-separated compounds (`MIAMI-FORT`, `KFTR-DT`, `ACTION/ADVENTURE`).
    if token.contains('-') || token.contains('/') {
        let mut out = String::with_capacity(token.len());
        let mut start_buf = String::new();
        let mut part_first = is_first;
        for letter in token.chars() {
            if matches!(letter, '-' | '/') {
                if !start_buf.is_empty() {
                    out.push_str(&fix_caps_word(&start_buf, part_first));
                    start_buf.clear();
                    part_first = false;
                }
                out.push(letter);
            } else {
                start_buf.push(letter);
            }
        }
        if !start_buf.is_empty() {
            out.push_str(&fix_caps_word(&start_buf, part_first));
        }
        return out;
    }
    fix_caps_word(token, is_first)
}

fn fix_caps_word(word: &str, is_first: bool) -> String {
    // Extract core letters/digits for acronym heuristics (ignoring surrounding punctuation).
    let trimmed = word.trim_matches(|letter: char| !letter.is_alphanumeric());
    if trimmed.is_empty() {
        return word.to_owned();
    }
    // Lowercase `vs` / `vs.` in matchups when not the very first word (`Mumbai vs Chennai`).
    if !is_first && trimmed == "VS" {
        return word.to_ascii_lowercase();
    }
    // Lowercase English ordinals like `1ST`, `2ND`, `3RD`, `4TH`, `20TH`.
    if is_all_caps_ordinal(trimmed) {
        return word.to_ascii_lowercase();
    }
    // Any word with a digit stays as-is (`NPO1`, `TV5MONDE`, `3FM`, `5STAR`, `24KITCHEN`).
    if trimmed.chars().any(char::is_numeric) {
        return word.to_owned();
    }
    if let Some(kept) = keep_capital_tail(word, trimmed) {
        return kept;
    }
    let folded_upper = fold_accents(trimmed).to_ascii_uppercase();
    // Single letters (`A`, `E`, `Z`) stay uppercase.
    let letter_count = trimmed
        .chars()
        .filter(|letter| letter.is_alphabetic())
        .count();
    if letter_count <= 1 {
        return word.to_owned();
    }
    // Explicit keep-uppercase acronyms (4+ letters with vowels, etc.).
    if is_keep_upper_acronym(&folded_upper) {
        return word.to_owned();
    }
    // Ordinary short words (2-3 letters) that should be title-cased rather than kept shouting.
    if is_ordinary_short_word(&folded_upper) {
        return title_case_word(word);
    }
    // Words of at most 3 letters stay uppercase (`NPO`, `RTL`, `BBC`, `ITV`, `CBS`, `HBO`, ...).
    if letter_count <= 3 {
        return word.to_owned();
    }
    // Words without A/E/I/O/U stay uppercase (`CNBC`, `MSNBC`, `RTSH`, `WLNY`, `NYPD`, `HGTV`).
    if !has_vowel(&folded_upper) {
        return word.to_owned();
    }
    title_case_word(word)
}

/// `OOGTV` and `DELTAFM` carry "TV" or "FM" in their name, so those two letters stay capitals
/// (`OogTV`, `DeltaFM`); a short one (`CITV`, `KATV`) stays capitals as a whole.
fn keep_capital_tail(word: &str, core: &str) -> Option<String> {
    let stem = core
        .strip_suffix("TV")
        .or_else(|| core.strip_suffix("FM"))?;
    let stem_letters = stem.chars().filter(|letter| letter.is_alphabetic()).count();
    if stem_letters == 0 {
        return None;
    }
    if stem_letters <= 2 {
        return Some(word.to_owned());
    }
    let tail_at = word.find(core)? + stem.len();
    let head = title_case_word(word.get(..tail_at)?);
    Some(format!("{head}{}", word.get(tail_at..)?))
}

fn has_vowel(upper_ascii: &str) -> bool {
    upper_ascii
        .bytes()
        .any(|byte| matches!(byte, b'A' | b'E' | b'I' | b'O' | b'U'))
}

fn is_all_caps_ordinal(trimmed: &str) -> bool {
    for suffix in ["ST", "ND", "RD", "TH"] {
        if let Some(digits) = trimmed.strip_suffix(suffix)
            && !digits.is_empty()
            && digits.bytes().all(|byte| byte.is_ascii_digit())
        {
            return true;
        }
    }
    false
}

fn is_keep_upper_acronym(upper: &str) -> bool {
    matches!(
        upper,
        "ESPN"
            | "DAZN"
            | "UEFA"
            | "FIFA"
            | "NASA"
            | "ABBA"
            | "NCAA"
            | "WNBA"
            | "LPGA"
            | "NASCAR"
            | "IMSA"
            | "FIBA"
            | "FINA"
            | "IIHF"
            | "ITTF"
            | "SPFL"
            | "NIFL"
            | "AVRO"
            | "TROS"
            | "VPRO"
            | "BNNVARA"
            | "INSP"
            | "CSPAN"
            | "EWTN"
            | "TUDN"
            | "SABC"
            | "EPIX"
            | "STARZ"
            | "AT&T"
            | "NEWSMAX"
            | "WABC"
            | "KABC"
            | "WCBS"
            | "KCBS"
            | "WNBC"
            | "KNBC"
            | "WPIX"
            | "KPIX"
            | "KRON"
            | "KTLA"
            | "KCAL"
            | "WUSA"
            | "WETA"
            | "WNET"
            | "KQED"
            | "KERA"
            | "KUHT"
            | "KOAA"
            | "WMAQ"
            | "KXAS"
            | "WCAU"
            | "WBAL"
            | "WJAR"
            | "KCRA"
            | "WAFB"
            | "WBOC"
            | "NECN"
            | "KOMU"
            | "KMEX"
            | "WAMI"
            | "WUNI"
            | "KLUZ"
            | "KUKC"
            | "KDCU"
            | "KVOS"
            | "KEVA"
            | "KUNW"
            | "KOKH"
            | "WGBA"
            | "WLEX"
            | "WFOR"
            | "KFOR"
            | "KLRA"
            | "WUVG"
            | "WUVP"
            | "WUVC"
            | "WUVN"
            | "WUTH"
            | "KUTH"
            | "KUOK"
            | "KELV"
            | "WFUT"
            | "WFPA"
            | "KAET"
    )
}

/// Common 2-3 letter words across English, Dutch, Italian, Albanian, French, Spanish, German
/// that should become Title Case (`Top`, `Sky`, `The`, `One`, `Al`, `De`, `Rai`, ...), not shout.
fn is_ordinary_short_word(upper: &str) -> bool {
    matches!(
        upper,
        "ACT"
            | "AGE"
            | "AIR"
            | "AL"
            | "ALL"
            | "AN"
            | "AND"
            | "ANY"
            | "APE"
            | "ARE"
            | "ART"
            | "AS"
            | "AT"
            | "AUF"
            | "AUS"
            | "AUX"
            | "AWE"
            | "AXE"
            | "AAN"
            | "BAD"
            | "BAG"
            | "BAN"
            | "BAR"
            | "BAT"
            | "BAY"
            | "BE"
            | "BED"
            | "BEE"
            | "BEI"
            | "BIG"
            | "BIJ"
            | "BIN"
            | "BIS"
            | "BIT"
            | "BOG"
            | "BOS"
            | "BOW"
            | "BOX"
            | "BOY"
            | "BUG"
            | "BUN"
            | "BUS"
            | "BUT"
            | "BUY"
            | "BY"
            | "BYE"
            | "CAN"
            | "CAP"
            | "CAR"
            | "CAT"
            | "CHE"
            | "CHI"
            | "COD"
            | "COG"
            | "CON"
            | "COP"
            | "COW"
            | "COY"
            | "CRY"
            | "CUB"
            | "CUE"
            | "CUP"
            | "CUT"
            | "DA"
            | "DAD"
            | "DAG"
            | "DAL"
            | "DAM"
            | "DAS"
            | "DAY"
            | "DE"
            | "DEL"
            | "DEN"
            | "DER"
            | "DES"
            | "DHE"
            | "DI"
            | "DIE"
            | "DIG"
            | "DIP"
            | "DO"
            | "DOG"
            | "DOT"
            | "DR"
            | "DRY"
            | "DU"
            | "DUE"
            | "DYE"
            | "EAR"
            | "EAT"
            | "EBB"
            | "EEL"
            | "EEN"
            | "EGG"
            | "EGO"
            | "EL"
            | "ELF"
            | "ELK"
            | "ELM"
            | "EMU"
            | "EN"
            | "END"
            | "ENE"
            | "ERA"
            | "ERR"
            | "ET"
            | "EVE"
            | "EWE"
            | "EYE"
            | "FAN"
            | "FAR"
            | "FAT"
            | "FEE"
            | "FEW"
            | "FIG"
            | "FIN"
            | "FIT"
            | "FIX"
            | "FLY"
            | "FOE"
            | "FOG"
            | "FOR"
            | "FRA"
            | "FRY"
            | "FUN"
            | "FUR"
            | "GAP"
            | "GAS"
            | "GAY"
            | "GEO"
            | "GET"
            | "GIG"
            | "GIN"
            | "GLI"
            | "GO"
            | "GOD"
            | "GOL"
            | "GOT"
            | "GUN"
            | "GUT"
            | "GUY"
            | "GYM"
            | "HAD"
            | "HAM"
            | "HAS"
            | "HAT"
            | "HAY"
            | "HE"
            | "HEN"
            | "HER"
            | "HET"
            | "HEY"
            | "HIM"
            | "HIP"
            | "HIS"
            | "HIT"
            | "HOE"
            | "HOG"
            | "HOP"
            | "HOT"
            | "HOW"
            | "HUB"
            | "HUG"
            | "HUT"
            | "ICE"
            | "ICY"
            | "IF"
            | "IL"
            | "ILL"
            | "IMP"
            | "IN"
            | "INK"
            | "INN"
            | "IS"
            | "IT"
            | "ITS"
            | "IVY"
            | "JAM"
            | "JAW"
            | "JAY"
            | "JET"
            | "JIG"
            | "JOB"
            | "JOG"
            | "JOY"
            | "JR"
            | "JUG"
            | "KEY"
            | "KID"
            | "KIN"
            | "KIT"
            | "KOP"
            | "LA"
            | "LAB"
            | "LAD"
            | "LAP"
            | "LAS"
            | "LAW"
            | "LAY"
            | "LE"
            | "LES"
            | "LET"
            | "LIE"
            | "LIP"
            | "LIT"
            | "LO"
            | "LOG"
            | "LOS"
            | "LOT"
            | "LOW"
            | "MAD"
            | "MAN"
            | "MAP"
            | "MAS"
            | "MAT"
            | "MAX"
            | "MAY"
            | "ME"
            | "MEN"
            | "MET"
            | "MIT"
            | "MIX"
            | "MOM"
            | "MOP"
            | "MOW"
            | "MR"
            | "MS"
            | "MUG"
            | "MY"
            | "NAP"
            | "NAT"
            | "NAY"
            | "NEE"
            | "NEL"
            | "NET"
            | "NEW"
            | "NJE"
            | "NO"
            | "NOD"
            | "NON"
            | "NOT"
            | "NOW"
            | "NUN"
            | "NUT"
            | "OAK"
            | "OAR"
            | "OAT"
            | "ODE"
            | "OF"
            | "OFF"
            | "OFT"
            | "OIL"
            | "OLD"
            | "ON"
            | "ONE"
            | "ONS"
            | "OR"
            | "ORB"
            | "ORE"
            | "ORO"
            | "OUD"
            | "OUR"
            | "OUT"
            | "OWE"
            | "OWL"
            | "PAN"
            | "PAR"
            | "PAW"
            | "PAY"
            | "PEA"
            | "PEN"
            | "PER"
            | "PET"
            | "PEW"
            | "PIE"
            | "PIG"
            | "PIN"
            | "PIT"
            | "PIU"
            | "PLY"
            | "POD"
            | "POP"
            | "POR"
            | "POT"
            | "PRO"
            | "PRY"
            | "PSE"
            | "PUB"
            | "PUN"
            | "PUP"
            | "PUT"
            | "QUI"
            | "RAI"
            | "RAM"
            | "RAN"
            | "RAP"
            | "RAT"
            | "RAW"
            | "RAY"
            | "RED"
            | "RIG"
            | "RIP"
            | "ROE"
            | "ROT"
            | "ROW"
            | "RUE"
            | "RUG"
            | "RUN"
            | "RUT"
            | "RYE"
            | "SAD"
            | "SAN"
            | "SAW"
            | "SAY"
            | "SEA"
            | "SEE"
            | "SEI"
            | "SET"
            | "SEW"
            | "SHE"
            | "SHY"
            | "SIN"
            | "SIP"
            | "SIR"
            | "SIT"
            | "SIX"
            | "SKI"
            | "SKY"
            | "SLY"
            | "SO"
            | "SON"
            | "SOW"
            | "SOY"
            | "SPY"
            | "SR"
            | "ST"
            | "STY"
            | "SUE"
            | "SUL"
            | "SUM"
            | "SUN"
            | "SUR"
            | "TAG"
            | "TAN"
            | "TAP"
            | "TAX"
            | "TEA"
            | "TEN"
            | "THE"
            | "THY"
            | "TIE"
            | "TIN"
            | "TIP"
            | "TO"
            | "TOM"
            | "TOO"
            | "TOP"
            | "TOT"
            | "TOW"
            | "TOY"
            | "TRA"
            | "TRE"
            | "TRY"
            | "TUG"
            | "TWO"
            | "UIT"
            | "UN"
            | "UNA"
            | "UND"
            | "UNO"
            | "UP"
            | "URK"
            | "URN"
            | "USE"
            | "VAN"
            | "VET"
            | "VIA"
            | "VIE"
            | "VON"
            | "VOR"
            | "VOW"
            | "WAR"
            | "WAS"
            | "WAT"
            | "WAX"
            | "WAY"
            | "WE"
            | "WEB"
            | "WEE"
            | "WEL"
            | "WET"
            | "WHO"
            | "WHY"
            | "WIE"
            | "WIG"
            | "WIN"
            | "WIT"
            | "WOE"
            | "WOO"
            | "WOW"
            | "YAK"
            | "YEA"
            | "YES"
            | "YET"
            | "YEW"
            | "YOU"
            | "ZAP"
            | "ZEE"
            | "ZEN"
            | "ZIP"
            | "ZON"
            | "ZOO"
            | "ZUM"
            | "ZUR"
    )
}

fn title_case_word(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    let mut saw_alpha = false;
    for letter in word.chars() {
        if letter.is_alphabetic() {
            if !saw_alpha {
                for upper in letter.to_uppercase() {
                    out.push(upper);
                }
                saw_alpha = true;
            } else {
                for lower in letter.to_lowercase() {
                    out.push(lower);
                }
            }
        } else {
            out.push(letter);
        }
    }
    out
}

/// Strips trailing `HD`/`UHD` from an official channel name (including glued `4SevenHD`).
pub(super) fn clean_official_name(name: &str) -> String {
    let mut cur = name.trim();
    loop {
        let mut changed = false;
        for suffix in [" UHD", " HD", " uhd", " hd", " Uhd", " Hd"] {
            if let Some(stem) = cur.strip_suffix(suffix) {
                let stem_trimmed = stem.trim_end();
                if !stem_trimmed.is_empty() {
                    cur = stem_trimmed;
                    changed = true;
                    break;
                }
            }
        }
        if changed {
            continue;
        }
        // Handle glued uppercase `UHD` / `HD` preceded by a lowercase letter or digit (e.g. `4SevenHD`).
        for suffix in ["UHD", "HD"] {
            if let Some(stem) = cur.strip_suffix(suffix)
                && let Some(prev) = stem.chars().next_back()
                && (prev.is_lowercase() || prev.is_ascii_digit())
            {
                cur = stem;
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }
    cur.to_owned()
}

pub(super) type SourceRank = (u8, u8, u8, u8, u8, u8);

#[derive(Debug, Clone, Copy)]
pub(super) struct SourceFlags {
    pub(super) had_label: bool,
    pub(super) had_raised: bool,
    pub(super) has_guide: bool,
    pub(super) has_logo: bool,
}

/// Higher tuple = better source. Hand-picked lines (no label and no raised letters) always come first.
pub(super) fn source_rank(raw_name: &str, genres: &[String], flags: SourceFlags) -> SourceRank {
    let hand_picked = u8::from(!flags.had_label && !flags.had_raised);
    let folded_name = fold_raised_to_ascii(raw_name).to_ascii_lowercase();
    let folded_genres = fold_raised_to_ascii(&genres.join(" ")).to_ascii_lowercase();
    let combined = format!("{folded_name} {folded_genres}");
    let words: Vec<&str> = combined
        .split(|letter: char| !letter.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let has = |target: &str| words.contains(&target);
    let not_backup = u8::from(
        !(has("backup")
            || has("bkp")
            || has("bk")
            || has("bk1")
            || has("bk2")
            || has("bk3")
            || has("alt")
            || has("low")
            || has("lq")),
    );
    let quality = if has("8k") || has("4k") || has("uhd") || has("2160p") || has("3840p") {
        4
    } else if has("raw") || has("fhd") || has("1080p") {
        3
    } else if has("hd") || has("720p") {
        2
    } else {
        u8::from(!has("sd"))
    };
    let fps = u8::from(has("50fps") || has("60fps") || (has("fps") && (has("50") || has("60"))));
    (
        hand_picked,
        not_backup,
        quality,
        fps,
        u8::from(flags.has_guide),
        u8::from(flags.has_logo),
    )
}
