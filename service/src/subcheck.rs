//! Sanity-checks outside `WebVTT` subtitles before a player sees them:
//! 1. Does the script (and for sure Latin languages, the most common short words) match the claimed language?
//! 2. Does the last cue fall between 60% and 102% of the film or episode's length?
//!
//! When there is not enough text or length information to judge, the subtitle is allowed through.

use subtitle_timing::Cue;

const MIN_LETTERS_FOR_SCRIPT: usize = 80;
const MIN_WORDS_FOR_LATIN: usize = 60;
const MIN_CUES_FOR_LENGTH: usize = 20;
const MIN_DURATION_MS: u64 = 5 * 60_000;
const MIN_LENGTH_PERCENT: u64 = 60;
const MAX_LENGTH_PERCENT: u64 = 102;
const MIN_SCRIPT_PERCENT: usize = 55;
/// A message in place of a subtitle has at most this many lines.
const MESSAGE_CUES_MAX: usize = 3;
/// Nobody says one line for this long.
const MESSAGE_CUE_SECONDS: f64 = 300.0;
const MESSAGE_WORDS: [&str; 1] = ["error getting sub"];

type LangWords = (&'static str, &'static [&'static str]);

/// High-frequency short function words for Latin-script languages where we can judge with confidence.
const LATIN_WORDS: [LangWords; 10] = [
    (
        "en",
        &[
            "the", "you", "that", "this", "with", "have", "not", "what", "they", "from", "your",
            "are", "was", "for", "but", "all", "she", "can", "here", "just", "know", "don", "we",
            "my",
        ],
    ),
    (
        "nl",
        &[
            "het", "een", "dat", "niet", "van", "met", "voor", "zijn", "maar", "ook", "naar",
            "wat", "wij", "jij", "mijn", "hebben", "deze", "nog", "dan", "als", "hij", "haar",
            "waar", "ben",
        ],
    ),
    (
        "de",
        &[
            "ich", "nicht", "und", "das", "die", "der", "ist", "sie", "ein", "eine", "wir", "mit",
            "auf", "für", "haben", "aber", "was", "sind", "wie", "auch", "noch", "nur", "dich",
            "mich",
        ],
    ),
    (
        "fr",
        &[
            "les", "des", "une", "est", "que", "pas", "vous", "pour", "dans", "qui", "mais", "sur",
            "avec", "tout", "plus", "nous", "elle", "sont", "bien", "être", "comme", "fait", "moi",
            "quoi",
        ],
    ),
    (
        "es",
        &[
            "que", "los", "las", "por", "con", "para", "una", "pero", "como", "está", "todo",
            "más", "bien", "aquí", "esto", "estoy", "tengo", "puede", "donde", "qué", "eres",
            "eso", "muy", "cuando",
        ],
    ),
    (
        "it",
        &[
            "che", "non", "per", "una", "sono", "con", "come", "tutto", "questo", "questa", "bene",
            "cosa", "sei", "qui", "anche", "fatto", "mio", "mia", "suo", "gli", "degli", "della",
            "perché", "ciao",
        ],
    ),
    (
        "pt",
        &[
            "que", "não", "para", "com", "uma", "por", "mais", "como", "mas", "isso", "está",
            "muito", "você", "aqui", "bem", "tudo", "seu", "sua", "ele", "ela", "fazer", "quando",
            "onde", "estou",
        ],
    ),
    (
        "pl",
        &[
            "nie", "się", "jest", "tak", "jak", "ale", "czy", "tylko", "tego", "mnie", "tobie",
            "jesteś", "tutaj", "gdzie", "kiedy", "wszystko", "bardzo", "może", "będzie", "przez",
            "teraz", "dobrze", "coś", "mam",
        ],
    ),
    (
        "sv",
        &[
            "det", "att", "inte", "och", "jag", "som", "för", "med", "han", "hon", "har", "var",
            "vad", "här", "kan", "ska", "bara", "eller", "men", "dig", "mig", "också", "kommer",
            "finns",
        ],
    ),
    (
        "tr",
        &[
            "bir", "ben", "sen", "bu", "için", "değil", "ama", "çok", "var", "yok", "gibi", "daha",
            "sonra", "şimdi", "burada", "neden", "nasıl", "bana", "sana", "evet", "hayır",
            "olarak", "kadar", "şey",
        ],
    ),
];

/// Whether this is a message and no subtitle. A source that could not get the words sends one line
/// that stands for hours ("error getting sub, Sub ID:8288975"), or nothing at all.
pub fn is_message_only(vtt: &str) -> bool {
    let cues = extract_vtt_cues(vtt);
    if cues.len() > MESSAGE_CUES_MAX {
        return false;
    }
    let said = vtt.to_lowercase();
    cues.is_empty()
        || cues
            .iter()
            .any(|cue| cue.end - cue.start >= MESSAGE_CUE_SECONDS)
        || MESSAGE_WORDS.iter().any(|words| said.contains(words))
}

/// Which subtitle the source could not get: `8288975` in "error getting sub, Sub ID:8288975".
pub fn number_in_message(vtt: &str) -> Option<String> {
    let (_, after) = vtt.split_once("Sub ID:")?;
    let digits: String = after
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    (1..=15).contains(&digits.len()).then_some(digits)
}

/// An `.srt` file as `WebVTT`, its words untouched. `None` when there is not one line in it.
pub fn srt_to_vtt(srt: &str) -> Option<String> {
    let clean = srt
        .strip_prefix('\u{feff}')
        .unwrap_or(srt)
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut out = String::with_capacity(clean.len().saturating_add(64));
    out.push_str("WEBVTT\n");
    let mut lines = clean.split('\n').map(str::trim).peekable();
    let mut in_cue = false;
    let mut has_cues = false;
    while let Some(line) = lines.next() {
        if let Some((start_ms, end_ms, _)) = parse_timing_line(line) {
            in_cue = end_ms > start_ms;
            if in_cue {
                has_cues = true;
                out.push('\n');
                out.push_str(&format_vtt_timestamp(start_ms));
                out.push_str(" --> ");
                out.push_str(&format_vtt_timestamp(end_ms));
                out.push('\n');
            }
            continue;
        }
        let is_number = !line.is_empty() && line.bytes().all(|byte| byte.is_ascii_digit());
        let is_counted = is_number
            && lines
                .peek()
                .is_some_and(|next| parse_timing_line(next).is_some());
        if line.is_empty() || is_counted {
            in_cue = false;
        } else if in_cue {
            out.push_str(line);
            out.push('\n');
        }
    }
    has_cues.then_some(out)
}

/// Returns `true` if the outside subtitle looks right for `expected_lang` and `duration_ms`,
/// or if there is not enough text to judge. Returns `false` when it clearly does not match.
pub fn check_vtt(
    vtt: &str,
    expected_lang: Option<&str>,
    duration_ms: Option<u64>,
    is_forced: bool,
) -> bool {
    let parsed = parse_vtt(vtt);

    if let (Some(duration), Some(last_ms)) = (duration_ms, parsed.last_end_ms)
        && duration >= MIN_DURATION_MS
        && parsed.cue_count >= MIN_CUES_FOR_LENGTH
    {
        let max_ms = duration.saturating_mul(MAX_LENGTH_PERCENT) / 100;
        if last_ms > max_ms {
            return false;
        }
        if !is_forced {
            let min_ms = duration.saturating_mul(MIN_LENGTH_PERCENT) / 100;
            if last_ms < min_ms {
                return false;
            }
        }
    }

    let Some(lang) = expected_lang else {
        return true;
    };
    if parsed.scripts.total >= MIN_LETTERS_FOR_SCRIPT && !script_matches(lang, &parsed.scripts) {
        return false;
    }
    if parsed.words.len() >= MIN_WORDS_FOR_LATIN && !latin_words_match(lang, &parsed.words) {
        return false;
    }
    true
}

#[derive(Default)]
struct ScriptCounts {
    total: usize,
    latin: usize,
    hebrew: usize,
    arabic: usize,
    cyrillic: usize,
    greek: usize,
    devanagari: usize,
    thai: usize,
    hangul: usize,
    kana: usize,
    han: usize,
    armenian: usize,
    georgian: usize,
}

impl ScriptCounts {
    fn add(&mut self, letter: char) {
        let code = u32::from(letter);
        let bucket = match code {
            0x0041..=0x005A | 0x0061..=0x007A | 0x00C0..=0x024F | 0x1E00..=0x1EFF => {
                &mut self.latin
            }
            0x0590..=0x05FF => &mut self.hebrew,
            0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF => &mut self.arabic,
            0x0400..=0x052F => &mut self.cyrillic,
            0x0370..=0x03FF | 0x1F00..=0x1FFF => &mut self.greek,
            0x0900..=0x097F => &mut self.devanagari,
            0x0E00..=0x0E7F => &mut self.thai,
            0xAC00..=0xD7AF | 0x1100..=0x11FF | 0x3130..=0x318F => &mut self.hangul,
            0x3040..=0x30FF => &mut self.kana,
            0x4E00..=0x9FFF | 0x3400..=0x4DBF => &mut self.han,
            0x0530..=0x058F => &mut self.armenian,
            0x10A0..=0x10FF => &mut self.georgian,
            _ => return,
        };
        *bucket += 1;
        self.total += 1;
    }
}

fn script_matches(lang: &str, counts: &ScriptCounts) -> bool {
    let matching = match lang {
        "he" => counts.hebrew,
        "ar" | "fa" | "ur" => counts.arabic,
        "ru" | "uk" | "bg" | "mk" => counts.cyrillic,
        "sr" => counts.cyrillic.saturating_add(counts.latin),
        "el" => counts.greek,
        "hi" => counts.devanagari,
        "th" => counts.thai,
        "ko" => counts.hangul,
        "ja" => counts.kana.saturating_add(counts.han),
        "zh" => counts.han,
        "hy" => counts.armenian,
        "ka" => counts.georgian,
        "en" | "nl" | "de" | "fr" | "es" | "it" | "pt" | "sv" | "no" | "da" | "fi" | "pl"
        | "cs" | "sk" | "hu" | "ro" | "tr" | "hr" | "sl" | "et" | "lv" | "lt" | "id" | "ms"
        | "vi" | "ca" | "eu" | "gl" | "af" | "is" | "ga" | "cy" | "sq" | "bs" | "tl" | "sw"
        | "la" => counts.latin,
        // Unknown or multi-script language: do not guess.
        _ => return true,
    };
    matching.saturating_mul(100) >= counts.total.saturating_mul(MIN_SCRIPT_PERCENT)
}

fn latin_words_match(expected_lang: &str, words: &[String]) -> bool {
    let Some((_, expected_list)) = LATIN_WORDS.iter().find(|(code, _)| *code == expected_lang)
    else {
        return true;
    };
    let total = words.len() as f64;
    let score = |list: &[&str]| -> f64 {
        let hits = words
            .iter()
            .filter(|word| list.contains(&word.as_str()))
            .count();
        hits as f64 / total
    };
    let expected_rate = score(expected_list);
    if expected_rate >= 0.08 {
        return true;
    }
    if expected_rate < 0.02 {
        return false;
    }
    let best_other = LATIN_WORDS
        .iter()
        .filter(|(code, _)| *code != expected_lang)
        .map(|(_, list)| score(list))
        .fold(0.0_f64, f64::max);
    !(best_other >= 0.15 && best_other >= expected_rate * 2.5)
}

struct ParsedVtt {
    cue_count: usize,
    last_end_ms: Option<u64>,
    scripts: ScriptCounts,
    words: Vec<String>,
}

fn parse_vtt(raw: &str) -> ParsedVtt {
    let cleaned = raw
        .strip_prefix('\u{feff}')
        .unwrap_or(raw)
        .replace("\r\n", "\n");
    let mut cue_count = 0_usize;
    let mut last_end_ms: Option<u64> = None;
    let mut scripts = ScriptCounts::default();
    let mut words = Vec::new();

    for block in cleaned.split("\n\n") {
        let lines: Vec<&str> = block
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        let Some(&first) = lines.first() else {
            continue;
        };
        if first.starts_with("WEBVTT")
            || first.starts_with("NOTE")
            || first.starts_with("STYLE")
            || first.starts_with("REGION")
        {
            continue;
        }
        let Some(arrow_pos) = lines.iter().position(|line| line.contains("-->")) else {
            continue;
        };
        let Some(timing) = lines.get(arrow_pos) else {
            continue;
        };
        let Some((start_part, end_part)) = timing.split_once("-->") else {
            continue;
        };
        let Some(start_ms) = parse_timestamp(start_part) else {
            continue;
        };
        let end_token = end_part.split_whitespace().next().unwrap_or("");
        let Some(end_ms) = parse_timestamp(end_token) else {
            continue;
        };
        if end_ms < start_ms {
            continue;
        }
        let text_lines = lines.get(arrow_pos + 1..).unwrap_or(&[]);
        let mut had_text = false;
        for line in text_lines {
            let plain = strip_markup(line);
            if !plain.trim().is_empty() {
                had_text = true;
                collect_text(&plain, &mut scripts, &mut words);
            }
        }
        if had_text {
            cue_count += 1;
            last_end_ms = Some(last_end_ms.map_or(end_ms, |held| held.max(end_ms)));
        }
    }

    ParsedVtt {
        cue_count,
        last_end_ms,
        scripts,
        words,
    }
}

fn parse_timestamp(raw: &str) -> Option<u64> {
    let token = raw.trim();
    let parts: Vec<&str> = token.split(':').collect();
    let (hours, minutes, sec_part) = match parts.as_slice() {
        [hours, minutes, sec_part] => (
            hours.parse::<u64>().ok()?,
            minutes.parse::<u64>().ok()?,
            *sec_part,
        ),
        [minutes, sec_part] => (0, minutes.parse::<u64>().ok()?, *sec_part),
        _ => return None,
    };
    let (secs, millis) = match sec_part.split_once(['.', ',']) {
        Some((sec_str, frac_str)) => {
            let secs = sec_str.parse::<u64>().ok()?;
            let digits: String = frac_str.chars().take(3).collect();
            if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let padded = format!("{digits:0<3}");
            (secs, padded.parse::<u64>().ok()?)
        }
        None => (sec_part.parse::<u64>().ok()?, 0),
    };
    if minutes >= 60 || secs >= 60 {
        return None;
    }
    hours
        .checked_mul(3_600_000)?
        .checked_add(minutes.checked_mul(60_000)?)?
        .checked_add(secs.checked_mul(1000)?)?
        .checked_add(millis)
}

/// Extracts all valid cue intervals from a `WebVTT` file, skipping `WEBVTT`, `NOTE`, `STYLE`,
/// and `REGION` blocks.
pub fn extract_vtt_cues(raw: &str) -> Vec<Cue> {
    let mut cues = Vec::new();
    let cleaned = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut skipping_block = false;
    let mut at_block_start = true;
    for raw_line in cleaned.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() {
            skipping_block = false;
            at_block_start = true;
            continue;
        }
        if at_block_start {
            at_block_start = false;
            if is_metadata_block_start(trimmed) {
                skipping_block = true;
                continue;
            }
        }
        if skipping_block {
            continue;
        }
        if let Some((start_ms, end_ms, _)) = parse_timing_line(trimmed)
            && end_ms > start_ms
        {
            cues.push(Cue::new(start_ms as f64 / 1000.0, end_ms as f64 / 1000.0));
        }
    }
    cues
}

/// Rewrites the cue timing lines of a `WebVTT` file using `new_cues` (which must correspond
/// 1-to-1 with [`extract_vtt_cues`]), preserving headers, notes, styles, cue IDs, cue settings,
/// and cue text verbatim.
pub fn rewrite_vtt_cues(raw: &str, new_cues: &[Cue]) -> String {
    let (bom, cleaned) = match raw.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", raw),
    };
    let mut out = String::with_capacity(raw.len().saturating_add(64));
    out.push_str(bom);
    let mut cue_idx = 0_usize;
    let mut skipping_block = false;
    let mut at_block_start = true;
    let mut first = true;

    for raw_line in cleaned.split('\n') {
        if !first {
            out.push('\n');
        }
        first = false;
        let (line, line_cr) = match raw_line.strip_suffix('\r') {
            Some(stripped) => (stripped, "\r"),
            None => (raw_line, ""),
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            skipping_block = false;
            at_block_start = true;
            out.push_str(line);
            out.push_str(line_cr);
            continue;
        }
        if at_block_start {
            at_block_start = false;
            if is_metadata_block_start(trimmed) {
                skipping_block = true;
                out.push_str(line);
                out.push_str(line_cr);
                continue;
            }
        }
        if !skipping_block
            && let Some((start_ms, end_ms, trailing_settings)) = parse_timing_line(trimmed)
            && end_ms > start_ms
        {
            if let Some(moved) = new_cues.get(cue_idx) {
                let moved_start = secs_to_ms_u64(moved.start);
                let moved_end = secs_to_ms_u64(moved.end).max(moved_start);
                out.push_str(&format_vtt_timestamp(moved_start));
                out.push_str(" --> ");
                out.push_str(&format_vtt_timestamp(moved_end));
                if !trailing_settings.is_empty() {
                    out.push(' ');
                    out.push_str(trailing_settings);
                }
                out.push_str(line_cr);
                cue_idx += 1;
                continue;
            }
            cue_idx += 1;
        }
        out.push_str(line);
        out.push_str(line_cr);
    }
    out
}

fn is_metadata_block_start(trimmed: &str) -> bool {
    trimmed.starts_with("WEBVTT")
        || trimmed == "NOTE"
        || trimmed.starts_with("NOTE ")
        || trimmed.starts_with("NOTE\t")
        || trimmed == "STYLE"
        || trimmed.starts_with("STYLE ")
        || trimmed == "REGION"
        || trimmed.starts_with("REGION ")
}

type ParsedTimingLine<'line> = (u64, u64, &'line str);

fn parse_timing_line(trimmed: &str) -> Option<ParsedTimingLine<'_>> {
    let (start_part, rest) = trimmed.split_once("-->")?;
    let start_ms = parse_timestamp(start_part)?;
    let rest_trimmed = rest.trim_start();
    let end_len = rest_trimmed
        .find(char::is_whitespace)
        .unwrap_or(rest_trimmed.len());
    let end_token = rest_trimmed.get(..end_len)?;
    let end_ms = parse_timestamp(end_token)?;
    let settings = rest_trimmed.get(end_len..).unwrap_or("").trim();
    Some((start_ms, end_ms, settings))
}

fn format_vtt_timestamp(total_ms: u64) -> String {
    let ms = total_ms % 1000;
    let total_secs = total_ms / 1000;
    let secs = total_secs % 60;
    let total_mins = total_secs / 60;
    let mins = total_mins % 60;
    let hours = total_mins / 60;
    format!("{hours:02}:{mins:02}:{secs:02}.{ms:03}")
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped finite non-negative milliseconds fit safely in u64"
)]
fn secs_to_ms_u64(secs: f64) -> u64 {
    if !secs.is_finite() || secs <= 0.0 {
        return 0;
    }
    let ms = (secs * 1000.0).round();
    if ms >= 360_000_000.0 {
        360_000_000
    } else {
        ms as u64
    }
}

fn strip_markup(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_angle = false;
    let mut in_brace = false;
    for letter in line.chars() {
        match letter {
            '<' if !in_brace => in_angle = true,
            '>' if in_angle => {
                in_angle = false;
                out.push(' ');
            }
            '{' if !in_angle => in_brace = true,
            '}' if in_brace => {
                in_brace = false;
                out.push(' ');
            }
            _ if !in_angle && !in_brace => out.push(letter),
            _ => {}
        }
    }
    out
}

fn collect_text(plain: &str, scripts: &mut ScriptCounts, words: &mut Vec<String>) {
    let mut current = String::new();
    for letter in plain.chars() {
        if letter.is_alphabetic() {
            scripts.add(letter);
            for lower in letter.to_lowercase() {
                current.push(lower);
            }
        } else if !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;

    fn make_vtt(lines: &[&str], last_sec: u64) -> String {
        let mut out = String::from("WEBVTT\n\n");
        let count = lines.len().max(1) as u64;
        for (idx, line) in lines.iter().enumerate() {
            let start = if idx + 1 == lines.len() {
                last_sec.saturating_sub(2)
            } else {
                (idx as u64) * (last_sec / count).max(1)
            };
            let end = if idx + 1 == lines.len() {
                last_sec
            } else {
                start + 2
            };
            let fmt = |sec: u64| {
                format!(
                    "{:02}:{:02}:{:02}.000",
                    sec / 3600,
                    (sec % 3600) / 60,
                    sec % 60
                )
            };
            write!(out, "{} --> {}\n{line}\n\n", fmt(start), fmt(end)).unwrap();
        }
        out
    }

    #[test]
    fn hebrew_mislabeled_as_english_is_rejected_while_matching_scripts_pass() {
        let hebrew_lines = vec![
            "שלום חברים מה שלומכם היום אנחנו הולכים לראות סרט נהדר בבית";
            25
        ];
        let hebrew_vtt = make_vtt(&hebrew_lines, 5400);
        assert!(!check_vtt(&hebrew_vtt, Some("en"), Some(6_000_000), false));
        assert!(check_vtt(&hebrew_vtt, Some("he"), Some(6_000_000), false));

        let russian_lines = vec![
            "Привет друзья мы сегодня идём домой смотреть хороший фильм вместе";
            25
        ];
        let russian_vtt = make_vtt(&russian_lines, 5400);
        assert!(!check_vtt(&russian_vtt, Some("en"), Some(6_000_000), false));
        assert!(check_vtt(&russian_vtt, Some("ru"), Some(6_000_000), false));
    }

    #[test]
    fn latin_languages_are_distinguished_by_common_short_words() {
        let english =
            vec!["I know that you are not here with them, but what can we do for your friend?"; 25];
        let dutch = vec![
            "Ik weet dat jij niet met haar naar het huis bent gegaan, maar wij hebben nog tijd voor een boek.";
            25
        ];
        let german = vec![
            "Ich weiß nicht, ob wir das mit der Zeit noch für dich machen können, aber es ist gut.";
            25
        ];
        let french = vec![
            "Vous êtes ici avec nous pour tout ce que les gens ont fait dans une maison.";
            25
        ];
        let en_vtt = make_vtt(&english, 5400);
        let nl_vtt = make_vtt(&dutch, 5400);
        let de_vtt = make_vtt(&german, 5400);
        let fr_vtt = make_vtt(&french, 5400);

        assert!(check_vtt(&en_vtt, Some("en"), Some(6_000_000), false));
        assert!(!check_vtt(&en_vtt, Some("nl"), Some(6_000_000), false));
        assert!(check_vtt(&nl_vtt, Some("nl"), Some(6_000_000), false));
        assert!(!check_vtt(&nl_vtt, Some("en"), Some(6_000_000), false));
        assert!(check_vtt(&de_vtt, Some("de"), Some(6_000_000), false));
        assert!(!check_vtt(&de_vtt, Some("nl"), Some(6_000_000), false));
        assert!(check_vtt(&fr_vtt, Some("fr"), Some(6_000_000), false));
        assert!(!check_vtt(&fr_vtt, Some("en"), Some(6_000_000), false));

        // Languages outside the sure Latin list still pass the Latin script check.
        assert!(check_vtt(&en_vtt, Some("fi"), Some(6_000_000), false));
    }

    #[test]
    fn length_must_fall_between_60_and_102_percent_except_when_forced_or_short() {
        let english = vec![
            "<i>What are you doing here with that bag? I know we have not seen them for days.</i>";
            25
        ];
        let dur = 6_000_000; // 100 minutes = 6000s
        assert!(check_vtt(
            &make_vtt(&english, 3600),
            Some("en"),
            Some(dur),
            false
        )); // 60%
        assert!(check_vtt(
            &make_vtt(&english, 5400),
            Some("en"),
            Some(dur),
            false
        )); // 90%
        assert!(check_vtt(
            &make_vtt(&english, 6120),
            Some("en"),
            Some(dur),
            false
        )); // 102%
        assert!(!check_vtt(
            &make_vtt(&english, 2400),
            Some("en"),
            Some(dur),
            false
        )); // 40%
        assert!(!check_vtt(
            &make_vtt(&english, 6600),
            Some("en"),
            Some(dur),
            false
        )); // 110%
        // Forced tracks are allowed to end early, still rejected if past 102%.
        assert!(check_vtt(
            &make_vtt(&english, 1500),
            Some("en"),
            Some(dur),
            true
        ));
        assert!(!check_vtt(
            &make_vtt(&english, 6600),
            Some("en"),
            Some(dur),
            true
        ));
        // Not enough text to judge -> let through.
        let tiny = make_vtt(&["שלום", "Привет", "Hello"], 100);
        assert!(check_vtt(&tiny, Some("en"), Some(dur), false));
    }

    #[test]
    fn a_message_in_place_of_a_subtitle_is_seen() {
        // What an add-on really sent for two Dutch subtitles of one film.
        let sent = "WEBVTT\n\nheader\n00:00:01.000 --> 02:00:00.000\n&gt;&gt;OpenSubtitles v3+ v0.0.4&lt;&lt;\nerror getting sub, Sub ID:8288975\n";
        assert!(is_message_only(sent));
        let short = "WEBVTT\n\n00:00:01.000 --> 00:00:09.000\nError getting sub\n";
        assert!(is_message_only(short));
        let other = "WEBVTT\n\n00:00:00.000 --> 01:00:00.000\nPlease log in to see this subtitle\n";
        assert!(is_message_only(other));
        assert!(is_message_only("WEBVTT\n\n"));
        // A sign or two that are read out for a few seconds, and a film that talks about errors.
        let signs = "WEBVTT\n\n00:10:01.000 --> 00:10:04.000\nBERLIJN\n";
        assert!(!is_message_only(signs));
        let film = "WEBVTT\n\n".to_owned()
            + &"00:01:00.000 --> 00:01:02.000\nerror getting sub\n\n".repeat(8);
        assert!(!is_message_only(&film));
    }

    #[test]
    fn the_number_of_a_failed_subtitle_and_an_srt_file_become_words() {
        let sent = "00:00:01.000 --> 02:00:00.000\nerror getting sub, Sub ID:8288975\n";
        assert_eq!(number_in_message(sent).as_deref(), Some("8288975"));
        assert!(number_in_message("error getting sub, Sub ID:../../x").is_none());
        assert!(number_in_message("error getting sub, Sub ID:1234567890123456").is_none());
        assert!(number_in_message("something else").is_none());

        let srt = "\u{feff}1\r\n00:00:23,000 --> 00:00:24,500\r\n<i>Je bent er, Thom.</i>\r\n- 1984\r\n\r\n2\r\n00:00:25,000 --> 00:00:26,999 X1:40\r\nKijk & zie\r\n3\r\n00:01:00,000 --> 00:01:02,000\r\n2001\r\n";
        assert_eq!(
            srt_to_vtt(srt).unwrap(),
            "WEBVTT\n\n00:00:23.000 --> 00:00:24.500\n<i>Je bent er, Thom.</i>\n- 1984\n\n00:00:25.000 --> 00:00:26.999\nKijk & zie\n\n00:01:00.000 --> 00:01:02.000\n2001\n"
        );
        assert_eq!(extract_vtt_cues(&srt_to_vtt(srt).unwrap()).len(), 3);
        assert!(srt_to_vtt("<html>nothing here</html>").is_none());
        assert!(srt_to_vtt("").is_none());
    }

    #[test]
    fn extract_and_rewrite_vtt_preserves_headers_settings_and_notes() {
        let raw = "\u{feff}WEBVTT\r\n\r\nNOTE\r\n00:00:01.000 --> 00:00:02.000 not a cue\r\n\r\nSTYLE\r\n::cue { color: white; }\r\n\r\n1\r\n00:00:10.500 --> 00:00:12.750 align:start position:10%\r\n<i>First line</i>\r\n\r\n01:02.000 --> 01:05.250\r\nSecond line\r\n";
        let cues = extract_vtt_cues(raw);
        assert_eq!(cues.len(), 2);
        assert!((cues[0].start - 10.5).abs() < 1e-6);
        assert!((cues[0].end - 12.75).abs() < 1e-6);
        assert!((cues[1].start - 62.0).abs() < 1e-6);
        assert!((cues[1].end - 65.25).abs() < 1e-6);

        let moved = vec![Cue::new(15.5, 17.75), Cue::new(67.0, 70.25)];
        let rewritten = rewrite_vtt_cues(raw, &moved);
        assert!(rewritten.starts_with("\u{feff}WEBVTT\r\n"));
        assert!(rewritten.contains("NOTE\r\n00:00:01.000 --> 00:00:02.000 not a cue\r\n"));
        assert!(rewritten.contains("STYLE\r\n::cue { color: white; }\r\n"));
        assert!(
            rewritten.contains("1\r\n00:00:15.500 --> 00:00:17.750 align:start position:10%\r\n")
        );
        assert!(rewritten.contains("<i>First line</i>\r\n"));
        assert!(rewritten.contains("00:01:07.000 --> 00:01:10.250\r\nSecond line\r\n"));
    }

    #[test]
    fn extreme_timestamp_does_not_panic() {
        let huge_vtt = "WEBVTT\n\n9999999999999:00:01.000 --> 9999999999999:00:02.000\nHi\n";
        assert!(extract_vtt_cues(huge_vtt).is_empty());
        assert!(check_vtt(huge_vtt, Some("en"), Some(3_600_000), false));

        let huge_srt = "1\n9999999999999:00:01,000 --> 9999999999999:00:02,000\nHi\n";
        assert!(extract_vtt_cues(huge_srt).is_empty());
        assert!(check_vtt(huge_srt, Some("en"), Some(3_600_000), false));

        let max_u64 = format!(
            "WEBVTT\n\n{}:59:59.999 --> {}:59:59.999\nMax\n",
            u64::MAX,
            u64::MAX
        );
        assert!(extract_vtt_cues(&max_u64).is_empty());
    }

    #[test]
    fn seeded_fuzz_vtt_and_srt_never_panic() {
        let mut state: u64 = 0x517C_C1B7_2722_0A95;
        let mut next = || -> u64 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let alphabet: &[u8] = b"0123456789:.,-> \r\n\tWEBVTTNOTE\xef\xbb\xbf<i></i>abcdef\xff\x00";
        for case in 0..200 {
            let len = usize::try_from(next() % 1024).unwrap_or(0);
            let mut raw_bytes = Vec::with_capacity(len + 16);
            if case % 2 == 0 {
                raw_bytes.extend_from_slice(b"WEBVTT\n\n");
            }
            for _ in 0..len {
                let idx = usize::try_from(next() % u64::try_from(alphabet.len()).unwrap_or(1))
                    .unwrap_or(0);
                raw_bytes.push(alphabet[idx]);
            }
            let text = String::from_utf8_lossy(&raw_bytes);
            let cues = extract_vtt_cues(&text);
            let _ = check_vtt(&text, Some("en"), Some(5_400_000), case % 3 == 0);
            let rewritten = rewrite_vtt_cues(&text, &cues);
            assert!(rewritten.len() <= text.len().saturating_add(cues.len() * 64 + 128));
        }
    }
}
