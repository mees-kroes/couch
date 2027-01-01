//! Timed event parsing, timezone conversion, and window filtering (rule 8).
use super::{
    clean::{
        NAME_CHARS_MAX, fix_caps, fold_raised_to_ascii, has_raised_chars, merge_key,
        trim_end_signs, truncate_chars,
    },
    zones::{
        HOUR_MS, TimeZoneSpec, Zone, closest_year_to_utc_ms, parse_tz_abbrev, wall_to_utc_ms,
        zone_for_list,
    },
};

const SIX_HOURS_MS: i64 = 6 * HOUR_MS;
const FOURTEEN_DAYS_MS: i64 = 14 * 24 * HOUR_MS;

#[derive(Debug, Clone)]
pub(super) struct ParsedEvent {
    pub(super) name: String,
    pub(super) about: Option<String>,
    pub(super) starts_at: i64,
    pub(super) ends_at: Option<i64>,
}

#[derive(Debug, Clone)]
pub(super) enum EventOutcome {
    Parsed(ParsedEvent),
    Ended,
    NoDateOrTime,
    TooOld,
    TooFarAhead,
}

/// Parses one raw event line (already stripped of invisible marks) and applies the time window.
pub(super) fn parse_event(stripped: &str, list: &str, now_ms: i64) -> EventOutcome {
    let trimmed = stripped.trim();
    if is_marked_ended(trimmed) {
        return EventOutcome::Ended;
    }

    let raw_parsed = parse_start_stop(trimmed)
        .or_else(|| parse_double_slash_uk(trimmed, now_ms))
        .or_else(|| parse_pipe_numeric_date(trimmed))
        .or_else(|| parse_pipe_wday_date(trimmed, list, now_ms))
        .or_else(|| parse_at_month_day(trimmed, list, now_ms))
        .or_else(|| parse_trailing_iso_paren(trimmed, list))
        .or_else(|| parse_trailing_dot_md_paren(trimmed, list, now_ms));

    let Some(event) = raw_parsed else {
        return EventOutcome::NoDateOrTime;
    };

    if event.name.is_empty() {
        return EventOutcome::NoDateOrTime;
    }

    if let Some(end_ms) = event.ends_at {
        if end_ms <= now_ms {
            return EventOutcome::Ended;
        }
        if event.starts_at > now_ms.saturating_add(FOURTEEN_DAYS_MS) {
            return EventOutcome::TooFarAhead;
        }
    } else {
        if event.starts_at < now_ms.saturating_sub(SIX_HOURS_MS) {
            return EventOutcome::TooOld;
        }
        if event.starts_at > now_ms.saturating_add(FOURTEEN_DAYS_MS) {
            return EventOutcome::TooFarAhead;
        }
    }

    EventOutcome::Parsed(event)
}

fn is_marked_ended(trimmed: &str) -> bool {
    if let Some((first, _)) = trimmed.split_once('|') {
        let state = first.trim().to_ascii_lowercase();
        if matches!(state.as_str(), "end" | "ended" | "finished") {
            return true;
        }
    }
    let lower = trimmed.to_ascii_lowercase();
    for marker in ["ended", "finished"] {
        if lower == marker
            || lower
                .strip_prefix(marker)
                .and_then(|rest| rest.chars().next())
                .is_some_and(|letter| !letter.is_alphanumeric())
        {
            return true;
        }
    }
    false
}

/// Format 1: `Something 01 : Title | Day 17 - Afternoon start:2026-12-30 12:30:00 stop:2026-12-30 17:30:00` (UTC).
fn parse_start_stop(text: &str) -> Option<ParsedEvent> {
    let lower = text.to_ascii_lowercase();
    let start_pos = lower.find("start:")?;
    let before = text.get(..start_pos)?;
    let after_start = text.get(start_pos + "start:".len()..)?.trim_start();
    let (starts_at, rest_after_start) =
        parse_iso_datetime_prefix(after_start, TimeZoneSpec::Zone(Zone::Utc))?;

    let ends_at = {
        let rest_lower = rest_after_start.to_ascii_lowercase();
        if let Some(stop_pos) = rest_lower.find("stop:") {
            let after_stop = rest_after_start
                .get(stop_pos + "stop:".len()..)?
                .trim_start();
            parse_iso_datetime_prefix(after_stop, TimeZoneSpec::Zone(Zone::Utc))
                .map(|(end_ms, _)| end_ms)
        } else {
            None
        }
    };

    let body = clean_trailing_dashes(before);
    let body = strip_leading_event_slot(body);
    let (name, about) = split_title_and_about_pipes_or_colon(body);
    Some(ParsedEvent {
        name,
        about,
        starts_at,
        ends_at,
    })
}

/// Format 2: `League 4 | A vs B // UK Mon 28 Dec 3:00pm // ET Mon 28 Dec 10:00am` (UK zone).
fn parse_double_slash_uk(text: &str, now_ms: i64) -> Option<ParsedEvent> {
    let (left, right_all) = text.split_once("//")?;
    let mut starts_at = None;
    for part in right_all.split("//") {
        let trimmed = part.trim();
        let after_uk = strip_ascii_prefix_word(trimmed, "uk");
        if let Some(date_text) = after_uk
            && let Some(utc_ms) =
                parse_wday_day_month_time(date_text, TimeZoneSpec::Zone(Zone::Britain), now_ms)
        {
            starts_at = Some(utc_ms);
            break;
        }
    }
    let starts_at = starts_at?;
    let (name, about) = extract_double_slash_title(left.trim());
    Some(ParsedEvent {
        name,
        about,
        starts_at,
        ends_at: None,
    })
}

fn extract_double_slash_title(left: &str) -> (String, Option<String>) {
    let parts: Vec<&str> = left
        .split('|')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() >= 2 {
        let mut idx = 0;
        let mut kept: Vec<String> = Vec::new();
        while let Some(&seg) = parts.get(idx) {
            if idx == 0 && is_numbered_slot(seg) {
                idx += 1;
                continue;
            }
            if idx == 0
                && parts
                    .get(1)
                    .is_some_and(|next| strip_event_number_prefix(next).is_some())
            {
                // E.g. `Super League Plus | Event 4 Team A v Team B | Round 5`
                idx += 1;
                continue;
            }
            let cleaned_seg = strip_event_number_prefix(seg).unwrap_or(seg);
            if !cleaned_seg.is_empty() {
                kept.push(cleaned_seg.to_owned());
            }
            idx += 1;
        }
        if let Some(first) = kept.first() {
            let name = finalize_event_text(first);
            let about = if kept.len() > 1 {
                let joined = kept.get(1..).unwrap_or(&[]).join(" - ");
                finalize_event_opt(&joined)
            } else {
                None
            };
            return (name, about);
        }
    }
    let stripped = strip_leading_event_slot(left);
    split_title_and_about_pipes_or_colon(stripped)
}

struct FoundDate {
    index: usize,
    year: i16,
    month: i8,
    day: i8,
    zone: Zone,
}

/// Formats 3 & 4:
/// - `Next | A vs. B | all | 30-12-2026 | 20:20 (GMT) | 8K EXCLUSIVE | NL: SOCCER PPV 14` (DD-MM-YYYY -> EU)
/// - `Next | A vs. B | League | 2026-12-30 | 13:00 (GMT) | 8K EXCLUSIVE | GB: DAZN PPV 2` (YYYY-MM-DD -> UTC)
fn parse_pipe_numeric_date(text: &str) -> Option<ParsedEvent> {
    if !text.contains('|') {
        return None;
    }
    let segments: Vec<&str> = text.split('|').map(str::trim).collect();
    let mut found_date: Option<FoundDate> = None;
    for (idx, seg) in segments.iter().enumerate() {
        if let Some((year, month, day)) = parse_dmy_exact(seg) {
            found_date = Some(FoundDate {
                index: idx,
                year,
                month,
                day,
                zone: Zone::Europe,
            });
            break;
        }
        if let Some((year, month, day)) = parse_ymd_exact(seg) {
            found_date = Some(FoundDate {
                index: idx,
                year,
                month,
                day,
                zone: Zone::Utc,
            });
            break;
        }
    }
    let found = found_date?;
    let time_seg = segments.get(found.index + 1)?;
    let parsed_time = parse_time_with_optional_paren_tz(time_seg)?;

    // For DD-MM-YYYY, `(GMT)` means Central European Time (`Zone::Europe`).
    // For YYYY-MM-DD, `(GMT)` means UTC (`Zone::Utc`).
    let spec = match parsed_time.tz_word {
        Some(tz_word) if !tz_word.eq_ignore_ascii_case("gmt") => {
            parse_tz_abbrev(tz_word).unwrap_or(TimeZoneSpec::Zone(found.zone))
        }
        _ => TimeZoneSpec::Zone(found.zone),
    };
    let starts_at = wall_to_utc_ms(
        found.year,
        found.month,
        found.day,
        parsed_time.hour,
        parsed_time.minute,
        parsed_time.second,
        spec,
    )?;
    let content_segments = segments.get(..found.index).unwrap_or(&[]);
    let (name, about) = extract_pipe_content(content_segments);
    Some(ParsedEvent {
        name,
        about,
        starts_at,
        ends_at: None,
    })
}

/// Format 5: `NEXT | THE LEAGUE A - B | Wed 30 Dec 20:20 CET (NL) | 8K EXCLUSIVE | NL: VIAPLAY PPV 4`
fn parse_pipe_wday_date(text: &str, list: &str, now_ms: i64) -> Option<ParsedEvent> {
    if !text.contains('|') {
        return None;
    }
    let segments: Vec<&str> = text.split('|').map(str::trim).collect();
    let default_spec = TimeZoneSpec::Zone(zone_for_list(list));
    let mut found: Option<(usize, i64)> = None;
    for (idx, seg) in segments.iter().enumerate() {
        if let Some(utc_ms) = parse_wday_day_month_time(seg, default_spec, now_ms) {
            found = Some((idx, utc_ms));
            break;
        }
    }
    let (date_idx, starts_at) = found?;
    let content_segments = segments.get(..date_idx).unwrap_or(&[]);
    let (name, about) = extract_pipe_content(content_segments);
    Some(ParsedEvent {
        name,
        about,
        starts_at,
        ends_at: None,
    })
}

fn extract_pipe_content(segments: &[&str]) -> (String, Option<String>) {
    let mut kept: Vec<&str> = Vec::new();
    for (idx, &seg) in segments.iter().enumerate() {
        if seg.is_empty() {
            continue;
        }
        let lower = seg.to_ascii_lowercase();
        if idx == 0
            && matches!(
                lower.as_str(),
                "next" | "live" | "end" | "ended" | "finished"
            )
        {
            continue;
        }
        if lower == "all" || lower.contains("exclusive") {
            continue;
        }
        kept.push(seg);
    }
    let Some(&first_raw) = kept.first() else {
        return (String::new(), None);
    };
    let first = strip_leading_event_slot(first_raw);
    if kept.len() > 1 {
        let name = finalize_event_text(first);
        let joined = kept.get(1..).unwrap_or(&[]).join(" - ");
        let about = finalize_event_opt(&joined);
        (name, about)
    } else {
        split_broadcaster_or_league_colon(first, false)
    }
}

/// Format 6: `A vs B @ Dec 30 8:20 PM :Viaplay NL  04` (time of list's country).
fn parse_at_month_day(text: &str, list: &str, now_ms: i64) -> Option<ParsedEvent> {
    let default_spec = TimeZoneSpec::Zone(zone_for_list(list));
    let mut scan_offset = 0;
    while let Some(rel_pos) = text.get(scan_offset..)?.find('@') {
        let at_pos = scan_offset + rel_pos;
        let after_at = text.get(at_pos + 1..)?.trim_start();
        if let Some((starts_at, remainder)) =
            parse_month_day_time_prefix(after_at, default_spec, now_ms)
        {
            let before_at = text.get(..at_pos)?.trim();
            let after_about = extract_after_at_about(remainder);
            let (name, prefix_about) =
                split_broadcaster_or_league_colon(before_at, after_about.is_some());
            let about = after_about.or(prefix_about);
            return Some(ParsedEvent {
                name,
                about,
                starts_at,
                ends_at: None,
            });
        }
        scan_offset = at_pos + 1;
    }
    None
}

fn extract_after_at_about(remainder: &str) -> Option<String> {
    let trimmed = remainder.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Strip trailing `:Slot` (e.g. `:Viaplay NL  04`, `:Tennis  01`).
    let without_slot = if let Some(slot_pos) = find_trailing_slot_colon(trimmed) {
        trimmed.get(..slot_pos).unwrap_or("")
    } else {
        trimmed
    };
    let cleaned = without_slot.trim().trim_matches(|letter: char| {
        matches!(letter, '-' | '–' | '—' | '|' | ':' | '•') || letter.is_whitespace()
    });
    finalize_event_opt(cleaned)
}

fn find_trailing_slot_colon(text: &str) -> Option<usize> {
    // Leading `:` (e.g. `:Viaplay NL 04`) or whitespace followed by `:` (e.g. `- UTS :Tennis 01`).
    if text.starts_with(':') {
        return Some(0);
    }
    text.rfind(" :").map(|pos| pos + 1)
}

/// Format 7:
/// - `US (ESPN+ 185) | ESPN+: A vs. B (A vs. B) (2026-12-31 13:01:05)` (New York)
/// - `AU (STAN 05) | A v B  Some League Matchday 18 (2026-12-31 06:20:50)` (Sydney)
fn parse_trailing_iso_paren(text: &str, list: &str) -> Option<ParsedEvent> {
    let trimmed = text.trim_end();
    let without_close = trimmed.strip_suffix(')')?;
    let open_pos = without_close.rfind('(')?;
    let inside = without_close.get(open_pos + 1..)?.trim();
    let before_paren = without_close.get(..open_pos)?.trim_end();

    // Determine timezone from prefix before `|` (if any), else list's country.
    let (prefix_opt, body_raw) = if let Some((pref, body)) = before_paren.split_once('|') {
        if looks_like_paren_slot_prefix(pref) {
            (Some(pref.trim()), body)
        } else {
            (None, before_paren)
        }
    } else {
        (None, before_paren)
    };

    let zone = zone_from_slot_prefix(prefix_opt, list);
    let (starts_at, trailing) = parse_iso_datetime_prefix(inside, TimeZoneSpec::Zone(zone))?;
    if !trailing.trim().is_empty() {
        return None;
    }

    let (name, about) = clean_paren_iso_body(body_raw);
    Some(ParsedEvent {
        name,
        about,
        starts_at,
        ends_at: None,
    })
}

fn looks_like_paren_slot_prefix(prefix: &str) -> bool {
    let trimmed = prefix.trim();
    trimmed.contains('(') || is_numbered_slot(trimmed)
}

fn zone_from_slot_prefix(prefix: Option<&str>, list: &str) -> Zone {
    let Some(pref) = prefix else {
        return zone_for_list(list);
    };
    let upper = pref.to_ascii_uppercase();
    if upper.starts_with("AU ") || upper.starts_with("(AU)") {
        return Zone::Sydney;
    }
    if upper.starts_with("US ") || upper.starts_with("(US)") {
        return Zone::UsEast;
    }
    if upper.starts_with("UK ")
        || upper.starts_with("(UK)")
        || upper.starts_with("GB ")
        || upper.starts_with("(GB)")
    {
        return Zone::Britain;
    }
    zone_for_list(list)
}

fn clean_paren_iso_body(body_raw: &str) -> (String, Option<String>) {
    let mut body = body_raw
        .trim()
        .trim_start_matches(|letter: char| {
            matches!(letter, '•' | '-' | '|') || letter.is_whitespace()
        })
        .trim_end();

    // Strip trailing bracket that only repeats the title (`ESPN+: A vs. B (A vs. B)`).
    body = strip_repeating_trailing_bracket(body);

    // Strip redundant inline `Dec 30 3:35AM ET` at the end of US sports event titles.
    body = strip_trailing_inline_datetime(body);

    // STAN format separates match and league/round with double space (`A v B  Premier League Matchday 18`).
    let mut about: Option<String> = None;
    if let Some((left, right)) = body.split_once("  ") {
        let left_trim = strip_trailing_bullet_date(left.trim());
        let right_trim = right.trim();
        if !left_trim.is_empty() && !right_trim.is_empty() {
            body = left_trim;
            about = finalize_event_opt(right_trim);
        }
    }

    let (name, colon_about) = split_broadcaster_or_league_colon(body, about.is_some());
    (name, about.or(colon_about))
}

fn strip_repeating_trailing_bracket(body: &str) -> &str {
    let trimmed = body.trim_end();
    let Some(without_close) = trimmed.strip_suffix(')') else {
        return trimmed;
    };
    // Find matching '(' for the final ')' (handles nested parens like `(Team A vs B (ESP))`).
    let mut depth: usize = 1;
    let mut open_pos = None;
    for (byte_idx, letter) in without_close.char_indices().rev() {
        if letter == ')' {
            depth += 1;
        } else if letter == '(' {
            depth -= 1;
            if depth == 0 {
                open_pos = Some(byte_idx);
                break;
            }
        }
    }
    let Some(pos) = open_pos else {
        return trimmed;
    };
    let before = without_close.get(..pos).unwrap_or("").trim_end();
    let inside = without_close.get(pos + 1..).unwrap_or("").trim();
    if before.is_empty() || inside.is_empty() {
        return trimmed;
    }
    let before_key = merge_key(before);
    let inside_key = merge_key(inside);
    if inside_key.len() < 4 {
        return trimmed;
    }
    // Also compare against the part after `Category:` in `before`.
    let title_part = before
        .split_once(':')
        .map_or(before, |(_, after)| after.trim());
    let title_key = merge_key(title_part);
    let repeats = before_key.contains(&inside_key)
        || (!title_key.is_empty() && title_key.len() >= 4 && inside_key.starts_with(&title_key));
    if repeats { before } else { trimmed }
}

/// Strips redundant trailing `Dec 30 3:35AM ET` from ESPN+ event titles.
fn strip_trailing_inline_datetime(body: &str) -> &str {
    let tokens: Vec<&str> = body.split_whitespace().collect();
    if tokens.len() < 4 {
        return body;
    }
    let last_idx = tokens.len() - 1;
    let has_tz = tokens
        .get(last_idx)
        .is_some_and(|tok| parse_tz_abbrev(tok).is_some());
    // Look for `Mon DD H:MM[AM|PM] [TZ]` or `Mon DD H:MM AM|PM [TZ]` at the end.
    let end_without_tz = if has_tz { last_idx } else { tokens.len() };
    let mut time_start = end_without_tz;
    if time_start >= 1
        && tokens
            .get(time_start - 1)
            .is_some_and(|tok| tok.eq_ignore_ascii_case("am") || tok.eq_ignore_ascii_case("pm"))
    {
        time_start -= 1;
    }
    if time_start < 3 {
        return body;
    }
    let time_tok = tokens.get(time_start - 1).copied().unwrap_or("");
    let day_tok = tokens.get(time_start - 2).copied().unwrap_or("");
    let mon_tok = tokens.get(time_start - 3).copied().unwrap_or("");
    if parse_month_abbrev(mon_tok).is_some()
        && parse_day_number(day_tok).is_some()
        && parse_clock_token(time_tok).is_some()
    {
        let keep_count = time_start - 3;
        if keep_count > 0 {
            // Find the byte end of the `keep_count`-th whitespace-separated token in `body`.
            let mut count = 0;
            let mut in_word = false;
            for (byte_idx, letter) in body.char_indices() {
                if letter.is_whitespace() {
                    if in_word {
                        count += 1;
                        in_word = false;
                        if count == keep_count {
                            return body.get(..byte_idx).unwrap_or(body).trim_end();
                        }
                    }
                } else {
                    in_word = true;
                }
            }
        }
    }
    body
}

/// Strips trailing `• 31 Dec` in STAN Goal Rush titles.
fn strip_trailing_bullet_date(text: &str) -> &str {
    let Some((before, after)) = text.rsplit_once('•') else {
        return text;
    };
    let parts: Vec<&str> = after.split_whitespace().collect();
    if parts.len() == 2
        && let (Some(&first), Some(&second)) = (parts.first(), parts.get(1))
        && ((parse_day_number(first).is_some() && parse_month_abbrev(second).is_some())
            || (parse_month_abbrev(first).is_some() && parse_day_number(second).is_some()))
    {
        return before.trim_end();
    }
    text
}

/// Bonus Format 8: `PPV EVENT 01: Big Race at Rivertown (12.29 3:30 AM ET)`.
fn parse_trailing_dot_md_paren(text: &str, list: &str, now_ms: i64) -> Option<ParsedEvent> {
    let trimmed = text.trim_end();
    let without_close = trimmed.strip_suffix(')')?;
    let open_pos = without_close.rfind('(')?;
    let inside = without_close.get(open_pos + 1..)?.trim();
    let before_paren = without_close.get(..open_pos)?.trim_end();

    let mut parts = inside.split_whitespace();
    let md_tok = parts.next()?;
    let (mon_str, day_str) = md_tok.split_once('.')?;
    let month: i8 = mon_str.parse().ok()?;
    let day: i8 = day_str.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let time_tok = parts.next()?;
    let clock = parse_clock_token(time_tok)?;
    let mut meridiem = clock.meridiem;
    let mut spec = TimeZoneSpec::Zone(zone_for_list(list));
    for extra in parts {
        if extra.eq_ignore_ascii_case("am") {
            meridiem = Some(Meridiem::Morning);
        } else if extra.eq_ignore_ascii_case("pm") {
            meridiem = Some(Meridiem::Evening);
        } else {
            spec = parse_tz_abbrev(extra)?;
        }
    }
    let hour = apply_meridiem(clock.hour, meridiem)?;
    let starts_at =
        closest_year_to_utc_ms(now_ms, month, day, hour, clock.minute, clock.second, spec)?;
    let body = strip_leading_event_slot(before_paren);
    let (name, about) = split_broadcaster_or_league_colon(body, false);
    Some(ParsedEvent {
        name,
        about,
        starts_at,
        ends_at: None,
    })
}

fn split_title_and_about_pipes_or_colon(body: &str) -> (String, Option<String>) {
    if let Some((first, rest)) = body.split_once('|') {
        let name = finalize_event_text(first);
        let about = finalize_event_opt(rest);
        return (name, about);
    }
    split_broadcaster_or_league_colon(body, false)
}

fn split_broadcaster_or_league_colon(
    body: &str,
    already_has_about: bool,
) -> (String, Option<String>) {
    let trimmed = body.trim();
    if let Some((prefix, rest)) = trimmed.split_once(':') {
        let pref_trim = prefix.trim();
        let rest_trim = rest.trim();
        if !pref_trim.is_empty() && !rest_trim.is_empty() {
            if is_broadcaster_prefix(pref_trim) {
                return (finalize_event_text(rest_trim), None);
            }
            if !already_has_about && pref_trim.chars().count() <= 45 {
                return (
                    finalize_event_text(rest_trim),
                    finalize_event_opt(pref_trim),
                );
            }
        }
    }
    (finalize_event_text(trimmed), None)
}

fn is_broadcaster_prefix(prefix: &str) -> bool {
    let lower = prefix.to_ascii_lowercase();
    if lower.starts_with("flo") && !lower.contains(' ') {
        return true;
    }
    matches!(
        lower.as_str(),
        "espn+"
            | "espn"
            | "peacock"
            | "stan"
            | "dazn"
            | "viaplay"
            | "max"
            | "paramount+"
            | "apple tv+"
            | "prime video"
            | "disney+"
            | "fubo"
    )
}

fn strip_leading_event_slot(text: &str) -> &str {
    let mut cur = text.trim();
    // Handle `league: 1 name: ...`
    let lower = cur.to_ascii_lowercase();
    if let Some(name_pos) = lower.find("name:")
        && name_pos <= 24
        && let Some(after) = cur.get(name_pos + "name:".len()..)
    {
        return after.trim();
    }
    // Strip leading numbered slot before `:` or `|` (e.g. `Something 01 :`, `PDC Event 01 :`, `UFC event 00 |`, `NBA 02:`).
    let colon_pos = cur.find(':');
    let pipe_pos = cur.find('|');
    let sep_pos = match (colon_pos, pipe_pos) {
        (Some(col), Some(pip)) => Some(col.min(pip)),
        (Some(col), None) => Some(col),
        (None, Some(pip)) => Some(pip),
        (None, None) => None,
    };
    if let Some(pos) = sep_pos
        && let (Some(before), Some(after)) = (cur.get(..pos), cur.get(pos + 1..))
    {
        let before_trim = before.trim();
        let after_trim = after.trim();
        if !after_trim.is_empty() && is_numbered_slot(before_trim) {
            cur = after_trim;
        }
    }
    cur
}

fn is_numbered_slot(text: &str) -> bool {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() || words.len() > 5 {
        return false;
    }
    let last = words.last().copied().unwrap_or("");
    let ends_with_digits =
        !last.is_empty() && last.len() <= 3 && last.bytes().all(|byte| byte.is_ascii_digit());
    let has_word_plus_digits = last
        .bytes()
        .last()
        .is_some_and(|byte| byte.is_ascii_digit())
        && (words.len() >= 2
            || last.to_ascii_lowercase().starts_with("psf")
            || last.to_ascii_lowercase().starts_with("epl"));
    ends_with_digits || has_word_plus_digits
}

fn strip_event_number_prefix(text: &str) -> Option<&str> {
    let lower = text.to_ascii_lowercase();
    let rest = lower.strip_prefix("event ")?;
    let rest_trim = rest.trim_start();
    let digits_len = rest_trim.bytes().take_while(u8::is_ascii_digit).count();
    if digits_len == 0 {
        return None;
    }
    let original_offset = text.len() - rest_trim.len() + digits_len;
    let after = text
        .get(original_offset..)?
        .trim_start_matches([' ', ':', '-', '|']);
    (!after.is_empty()).then_some(after)
}

fn clean_trailing_dashes(text: &str) -> &str {
    text.trim()
        .trim_end_matches(|letter: char| {
            matches!(letter, '-' | '–' | '—' | ':' | '|' | '•') || letter.is_whitespace()
        })
        .trim()
}

fn finalize_event_text(raw: &str) -> String {
    let mut cleaned = if has_raised_chars(raw) {
        let kept: Vec<&str> = raw
            .split_whitespace()
            .filter(|word| !has_raised_chars(word))
            .collect();
        if kept.is_empty() {
            fold_raised_to_ascii(raw)
        } else {
            kept.join(" ")
        }
    } else {
        raw.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    cleaned = trim_end_signs(&cleaned).to_owned();
    truncate_chars(&fix_caps(&cleaned), NAME_CHARS_MAX)
}

fn finalize_event_opt(raw: &str) -> Option<String> {
    let text = finalize_event_text(raw);
    (!text.is_empty()).then_some(text)
}

// Date and time primitives ----------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Meridiem {
    Morning,
    Evening,
}

#[derive(Debug, Clone, Copy)]
struct ClockParts {
    hour: i8,
    minute: i8,
    second: i8,
    meridiem: Option<Meridiem>,
}

#[derive(Debug, Clone, Copy)]
struct TimeWithTz<'text> {
    hour: i8,
    minute: i8,
    second: i8,
    tz_word: Option<&'text str>,
}

fn apply_meridiem(hour: i8, meridiem: Option<Meridiem>) -> Option<i8> {
    match meridiem {
        None => (0..=23).contains(&hour).then_some(hour),
        Some(Meridiem::Morning) => {
            if hour == 12 {
                Some(0)
            } else if (0..=11).contains(&hour) {
                Some(hour)
            } else {
                None
            }
        }
        Some(Meridiem::Evening) => {
            if (1..=11).contains(&hour) {
                Some(hour + 12)
            } else if (12..=23).contains(&hour) {
                // Handles feeds that write 24h hours with a redundant `PM` (e.g. `13:57 PM`).
                Some(hour)
            } else {
                None
            }
        }
    }
}

fn parse_month_abbrev(token: &str) -> Option<i8> {
    let clean = token.trim_end_matches('.');
    let month = match clean.to_ascii_lowercase().as_str() {
        "jan" | "january" => 1,
        "feb" | "february" => 2,
        "mar" | "march" => 3,
        "apr" | "april" => 4,
        "may" => 5,
        "jun" | "june" => 6,
        "jul" | "july" => 7,
        "aug" | "august" => 8,
        "sep" | "sept" | "september" => 9,
        "oct" | "october" => 10,
        "nov" | "november" => 11,
        "dec" | "december" => 12,
        _ => return None,
    };
    Some(month)
}

fn is_weekday_abbrev(token: &str) -> bool {
    matches!(
        token
            .trim_end_matches([',', '.'])
            .to_ascii_lowercase()
            .as_str(),
        "mon"
            | "monday"
            | "tue"
            | "tues"
            | "tuesday"
            | "wed"
            | "wednesday"
            | "thu"
            | "thur"
            | "thurs"
            | "thursday"
            | "fri"
            | "friday"
            | "sat"
            | "saturday"
            | "sun"
            | "sunday"
    )
}

fn parse_day_number(token: &str) -> Option<i8> {
    let trimmed = token.trim_end_matches(',');
    let stripped = trimmed
        .strip_suffix("st")
        .or_else(|| trimmed.strip_suffix("nd"))
        .or_else(|| trimmed.strip_suffix("rd"))
        .or_else(|| trimmed.strip_suffix("th"))
        .or_else(|| trimmed.strip_suffix("ST"))
        .or_else(|| trimmed.strip_suffix("ND"))
        .or_else(|| trimmed.strip_suffix("RD"))
        .or_else(|| trimmed.strip_suffix("TH"))
        .unwrap_or(trimmed);
    if stripped.is_empty()
        || stripped.len() > 2
        || !stripped.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let day: i8 = stripped.parse().ok()?;
    (1..=31).contains(&day).then_some(day)
}

/// Parses `H:MM`, `HH:MM:SS`, `H:MMam`, `H:MMpm`, `H:MM:SSpm`.
fn parse_clock_token(token: &str) -> Option<ClockParts> {
    let clean = token.trim_end_matches([',', '.']);
    let lower = clean.to_ascii_lowercase();
    let (core, meridiem) = if let Some(stem) = lower.strip_suffix("am") {
        (stem, Some(Meridiem::Morning))
    } else if let Some(stem) = lower.strip_suffix("pm") {
        (stem, Some(Meridiem::Evening))
    } else {
        (lower.as_str(), None)
    };
    let mut parts = core.split(':');
    let hour_str = parts.next()?;
    let min_str = parts.next()?;
    let sec_str = parts.next();
    if parts.next().is_some() {
        return None;
    }
    if hour_str.is_empty()
        || hour_str.len() > 2
        || min_str.len() != 2
        || !hour_str.bytes().all(|byte| byte.is_ascii_digit())
        || !min_str.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let hour: i8 = hour_str.parse().ok()?;
    let minute: i8 = min_str.parse().ok()?;
    if !(0..=59).contains(&minute) {
        return None;
    }
    let second: i8 = if let Some(sec_text) = sec_str {
        if sec_text.len() != 2 || !sec_text.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let sec_val: i8 = sec_text.parse().ok()?;
        if !(0..=59).contains(&sec_val) {
            return None;
        }
        sec_val
    } else {
        0
    };
    Some(ClockParts {
        hour,
        minute,
        second,
        meridiem,
    })
}

fn parse_dmy_exact(text: &str) -> Option<(i16, i8, i8)> {
    let mut parts = text.split('-');
    let day_str = parts.next()?;
    let mon_str = parts.next()?;
    let year_str = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if day_str.len() != 2 || mon_str.len() != 2 || year_str.len() != 4 {
        return None;
    }
    let day: i8 = day_str.parse().ok()?;
    let month: i8 = mon_str.parse().ok()?;
    let year: i16 = year_str.parse().ok()?;
    ((1..=12).contains(&month) && (1..=31).contains(&day)).then_some((year, month, day))
}

fn parse_ymd_exact(text: &str) -> Option<(i16, i8, i8)> {
    let mut parts = text.split('-');
    let year_str = parts.next()?;
    let mon_str = parts.next()?;
    let day_str = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if year_str.len() != 4 || mon_str.len() != 2 || day_str.len() != 2 {
        return None;
    }
    let year: i16 = year_str.parse().ok()?;
    let month: i8 = mon_str.parse().ok()?;
    let day: i8 = day_str.parse().ok()?;
    ((1..=12).contains(&month) && (1..=31).contains(&day)).then_some((year, month, day))
}

/// Parses `YYYY-MM-DD HH:MM[:SS]` at the start of `text`, returning `(utc_ms, remainder)`.
fn parse_iso_datetime_prefix(text: &str, spec: TimeZoneSpec) -> Option<(i64, &str)> {
    let date_token = text.split_whitespace().next()?;
    let (year, month, day) = parse_ymd_exact(date_token)?;
    let after_date = text.get(date_token.len()..)?.trim_start();
    let time_token = after_date.split_whitespace().next()?;
    let clock = parse_clock_token(time_token)?;
    let hour = apply_meridiem(clock.hour, clock.meridiem)?;
    let utc_ms = wall_to_utc_ms(year, month, day, hour, clock.minute, clock.second, spec)?;
    let remainder = after_date.get(time_token.len()..).unwrap_or("");
    Some((utc_ms, remainder))
}

/// Parses `20:20 (GMT)` or `13:00 (CET)` or `20:20 CET (UK)` or `20:20`.
fn parse_time_with_optional_paren_tz(text: &str) -> Option<TimeWithTz<'_>> {
    let mut parts = text.split_whitespace();
    let time_tok = parts.next()?;
    let clock = parse_clock_token(time_tok)?;
    let mut meridiem = clock.meridiem;
    let mut bare_tz = None;
    let mut paren_tz = None;
    for tok in parts {
        if tok.eq_ignore_ascii_case("am") {
            meridiem = Some(Meridiem::Morning);
        } else if tok.eq_ignore_ascii_case("pm") {
            meridiem = Some(Meridiem::Evening);
        } else if let Some(inside) = tok
            .strip_prefix('(')
            .and_then(|rest| rest.strip_suffix(')'))
        {
            // A bracketed zone or country tag only counts when no unbracketed zone was given.
            if paren_tz.is_none() && parse_tz_abbrev(inside).is_some() {
                paren_tz = Some(inside);
            }
        } else if parse_tz_abbrev(tok).is_some() {
            bare_tz = Some(tok);
        }
    }
    let hour = apply_meridiem(clock.hour, meridiem)?;
    Some(TimeWithTz {
        hour,
        minute: clock.minute,
        second: clock.second,
        tz_word: bare_tz.or(paren_tz),
    })
}

/// Parses `[Wday] DD Mon HH:MM[:SS] [AM|PM] [TZ] [(CC)]` (or `[Wday] Mon DD HH:MM...`).
fn parse_wday_day_month_time(text: &str, default_spec: TimeZoneSpec, now_ms: i64) -> Option<i64> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let mut idx = 0;
    if tokens.get(idx).is_some_and(|tok| is_weekday_abbrev(tok)) {
        idx += 1;
    }
    let first = *tokens.get(idx)?;
    let second = *tokens.get(idx + 1)?;
    let (month, day) = if let (Some(day_val), Some(mon_val)) =
        (parse_day_number(first), parse_month_abbrev(second))
    {
        (mon_val, day_val)
    } else if let (Some(mon_val), Some(day_val)) =
        (parse_month_abbrev(first), parse_day_number(second))
    {
        (mon_val, day_val)
    } else {
        return None;
    };
    idx += 2;
    let time_tok = *tokens.get(idx)?;
    let clock = parse_clock_token(time_tok)?;
    let mut meridiem = clock.meridiem;
    idx += 1;
    let mut bare_spec: Option<TimeZoneSpec> = None;
    let mut paren_spec: Option<TimeZoneSpec> = None;
    while let Some(&extra) = tokens.get(idx) {
        if extra.eq_ignore_ascii_case("am") {
            meridiem = Some(Meridiem::Morning);
        } else if extra.eq_ignore_ascii_case("pm") {
            meridiem = Some(Meridiem::Evening);
        } else if let Some(inside) = extra
            .strip_prefix('(')
            .and_then(|rest| rest.strip_suffix(')'))
        {
            // A country or zone between brackets only sets the zone when no bare zone was given.
            if paren_spec.is_none()
                && let Some(parsed_tz) = parse_tz_abbrev(inside)
            {
                paren_spec = Some(parsed_tz);
            }
        } else {
            bare_spec = Some(parse_tz_abbrev(extra)?);
        }
        idx += 1;
    }
    let spec = bare_spec.or(paren_spec).unwrap_or(default_spec);
    let hour = apply_meridiem(clock.hour, meridiem)?;
    closest_year_to_utc_ms(now_ms, month, day, hour, clock.minute, clock.second, spec)
}

/// Parses `Mon DD H:MM [AM|PM] [TZ]` at the start of `text`, returning `(utc_ms, remainder)`.
fn parse_month_day_time_prefix(
    text: &str,
    default_spec: TimeZoneSpec,
    now_ms: i64,
) -> Option<(i64, &str)> {
    let (mon_tok, rest1) = split_first_word(text)?;
    let month = parse_month_abbrev(mon_tok)?;
    let (day_tok, rest2) = split_first_word(rest1)?;
    let day = parse_day_number(day_tok)?;
    let (time_tok, mut rest) = split_first_word(rest2)?;
    let clock = parse_clock_token(time_tok)?;
    let mut meridiem = clock.meridiem;
    if meridiem.is_none()
        && let Some((next_tok, next_rest)) = split_first_word(rest)
    {
        if next_tok.eq_ignore_ascii_case("am") {
            meridiem = Some(Meridiem::Morning);
            rest = next_rest;
        } else if next_tok.eq_ignore_ascii_case("pm") {
            meridiem = Some(Meridiem::Evening);
            rest = next_rest;
        }
    }
    let mut spec = default_spec;
    if let Some((next_tok, next_rest)) = split_first_word(rest)
        && let Some(parsed_tz) = parse_tz_abbrev(next_tok)
    {
        spec = parsed_tz;
        rest = next_rest;
    }
    let hour = apply_meridiem(clock.hour, meridiem)?;
    let utc_ms =
        closest_year_to_utc_ms(now_ms, month, day, hour, clock.minute, clock.second, spec)?;
    Some((utc_ms, rest))
}

fn split_first_word(text: &str) -> Option<(&str, &str)> {
    let trimmed = text.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(pos) = trimmed.find(char::is_whitespace) {
        let word = trimmed.get(..pos)?;
        let rest = trimmed.get(pos..)?;
        Some((word, rest))
    } else {
        Some((trimmed, ""))
    }
}

fn strip_ascii_prefix_word<'text>(text: &'text str, word: &str) -> Option<&'text str> {
    let (first, rest) = split_first_word(text)?;
    first
        .eq_ignore_ascii_case(word)
        .then_some(rest.trim_start())
}
