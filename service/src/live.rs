//! Live TV: cleaning channel names, grouping by country and kind, merging duplicates with fallbacks,
//! tracking what is on now and next, and searching across channels and programmes.
use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use ring::digest;
use serde::{Deserialize, Serialize};

use crate::{
    aio::{LiveChannelItem, LiveProgramItem},
    config::GuideClock,
    find::normalize_text,
    store::LiveLogoEntry,
    title::shorten,
};

const HOUR_MS: i64 = 3_600_000;
pub(crate) const NAME_CHARS_MAX: usize = 120;
const SYNOPSIS_CHARS_MAX: usize = 320;
const PROGRAMS_PER_CHANNEL_MAX: usize = 200;

pub const KINDS: [&str; 9] = [
    "general",
    "sport",
    "news",
    "movies",
    "kids",
    "documentary",
    "music",
    "regional",
    "other",
];

/// Two-letter prefixes recognized as countries in channel names and group labels.
const COUNTRIES: [&str; 46] = [
    "AE", "AR", "AT", "AU", "BE", "BG", "BR", "CA", "CH", "CN", "CZ", "DE", "DK", "EG", "ES", "FI",
    "FR", "GB", "GR", "HR", "HU", "IE", "IL", "IN", "IT", "JP", "KR", "LU", "MA", "MX", "NL", "NO",
    "NZ", "PL", "PT", "RO", "RS", "SE", "SG", "SK", "TR", "UA", "UK", "US", "ZA", "INT",
];

/// Raised when Live TV channel parsing, merging, or ordering rules change so older stored lineups
/// renew in the background instead of waiting six hours.
pub const LIVE_RULES: u32 = 3;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LiveGuide {
    /// Rules version that made this channel lineup (`0` for lineups stored before this field existed).
    #[serde(default)]
    pub rules: u32,
    /// Guide clock setting used to interpret the stored programme times (`utc` for older stores).
    #[serde(default)]
    pub clock: GuideClock,
    pub channels: Vec<MergedChannel>,
    /// Programmes per merged channel id, sorted by `start_ms`.
    pub programs: HashMap<String, Vec<Programme>>,
    pub channels_at: i64,
    pub guide_at: i64,
}

impl LiveGuide {
    pub fn is_current(&self, clock: GuideClock) -> bool {
        self.rules == LIVE_RULES && self.clock == clock
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedChannel {
    pub id: String,
    pub name: String,
    pub country: Option<String>,
    pub kind: String,
    /// Logo file name for `/img/{key}/channel/{file}`.
    pub logo: Option<String>,
    /// AIOStreams channel item ids, best first. Index 0 is primary; 1.. are fallbacks.
    pub sources: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Programme {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synopsis: Option<String>,
    pub start_ms: i64,
    pub end_ms: i64,
}

/// Pre-normalized search fields for one `Programme`, built once when a guide snapshot is assembled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgrammeText {
    pub name_norm: String,
    pub episode_norm: Option<String>,
    pub synopsis_norm: Option<String>,
}

impl ProgrammeText {
    pub fn from_programme(program: &Programme) -> Self {
        Self {
            name_norm: normalize_text(&program.name),
            episode_norm: program.episode.as_deref().map(normalize_text),
            synopsis_norm: program.synopsis.as_deref().map(normalize_text),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProgrammeCard {
    pub name: String,
    pub episode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub synopsis: Option<String>,
    pub start_at: i64,
    pub end_at: i64,
}

impl From<&Programme> for ProgrammeCard {
    fn from(program: &Programme) -> Self {
        Self {
            name: program.name.clone(),
            episode: program.episode.clone(),
            synopsis: program.synopsis.clone(),
            start_at: program.start_ms,
            end_at: program.end_ms,
        }
    }
}

/// Checks `ch-` followed by 16 lower-case hex digits.
pub fn is_channel_id(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("ch-") else {
        return false;
    };
    rest.len() == 16
        && rest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub fn is_country_code(text: &str) -> bool {
    text.len() == 2 && text.bytes().all(|byte| byte.is_ascii_uppercase())
}

pub fn is_kind(text: &str) -> bool {
    KINDS.contains(&text)
}

/// A household's Live TV lineup and chosen logo entries `(file, item_id, tag)`.
pub type BuiltGuide = (LiveGuide, Vec<LiveLogoEntry>);

pub fn build_guide(
    household: &str,
    raw_channels: &[LiveChannelItem],
    raw_programs: &[LiveProgramItem],
    now: i64,
    clock: GuideClock,
) -> BuiltGuide {
    type GroupKey = (Option<String>, String);

    struct Candidate<'raw> {
        item: &'raw LiveChannelItem,
        clean_name: String,
        kind: &'static str,
        rank: (u8, u8, u8, u8, u8),
        channel_number: Option<(u64, u64)>,
        order: usize,
        logo_tag: Option<String>,
    }

    struct Group<'raw> {
        country: Option<String>,
        canonical: String,
        candidates: Vec<Candidate<'raw>>,
    }

    let mut programs_by_item: HashMap<&str, Vec<Programme>> = HashMap::new();
    for raw in raw_programs {
        if let Some(program) = parse_program(raw, clock) {
            programs_by_item
                .entry(raw.channel_id.as_str())
                .or_default()
                .push(program);
        }
    }
    for channel in raw_channels {
        if let Some(current) = &channel.current_program
            && let Some(program) = parse_program(current, clock)
        {
            programs_by_item
                .entry(channel.id.as_str())
                .or_default()
                .push(program);
        }
    }
    for list in programs_by_item.values_mut() {
        tidy_programs(list);
    }

    let mut groups: Vec<Group<'_>> = Vec::new();
    let mut by_key: HashMap<GroupKey, usize> = HashMap::new();

    for (order, item) in raw_channels.iter().enumerate() {
        let (country, clean_name) = parse_country_and_clean(&item.name, &item.genres);
        if clean_name.is_empty() {
            continue;
        }
        let canonical = canonical_name(&clean_name);
        if canonical.is_empty() {
            continue;
        }
        let kind = classify_kind(&item.name, &item.genres);
        let has_guide = programs_by_item
            .get(item.id.as_str())
            .is_some_and(|list| !list.is_empty());
        let logo_tag = item
            .image_tags
            .get("Primary")
            .filter(|tag| !tag.is_empty())
            .cloned();
        let rank = source_rank(&item.name, &item.genres, has_guide, logo_tag.is_some());
        let candidate = Candidate {
            item,
            clean_name,
            kind,
            rank,
            channel_number: parse_channel_number(item),
            order,
            logo_tag,
        };
        let key = (country.clone(), canonical.clone());
        if let Some(&index) = by_key.get(&key) {
            if let Some(group) = groups.get_mut(index) {
                group.candidates.push(candidate);
            }
        } else {
            let index = groups.len();
            by_key.insert(key, index);
            groups.push(Group {
                country,
                canonical,
                candidates: vec![candidate],
            });
        }
    }

    let mut ordered_channels = Vec::with_capacity(groups.len());
    let mut programs = HashMap::new();
    let mut logos = Vec::new();
    let mut seen_logos = HashSet::new();

    for mut group in groups {
        let provider_number = group
            .candidates
            .iter()
            .filter_map(|candidate| candidate.channel_number)
            .min();
        let first_order = group
            .candidates
            .iter()
            .map(|candidate| candidate.order)
            .min()
            .unwrap_or(usize::MAX);
        group.candidates.sort_by(|one, other| {
            other
                .rank
                .cmp(&one.rank)
                .then_with(|| one.order.cmp(&other.order))
        });
        let display_name = group
            .candidates
            .iter()
            .find(|candidate| candidate.clean_name.contains(' '))
            .or_else(|| group.candidates.first())
            .map(|candidate| candidate.clean_name.clone())
            .unwrap_or_default();
        let kind = group
            .candidates
            .iter()
            .find(|candidate| !matches!(candidate.kind, "general" | "other"))
            .or_else(|| group.candidates.first())
            .map_or("general", |candidate| candidate.kind)
            .to_owned();
        let id = channel_id(group.country.as_deref(), &group.canonical);

        let mut sources = Vec::new();
        let mut chosen_logo = None;
        for candidate in &group.candidates {
            if !sources.contains(&candidate.item.id) {
                sources.push(candidate.item.id.clone());
            }
            if chosen_logo.is_none()
                && let Some(tag) = &candidate.logo_tag
            {
                let file = logo_file(household, &candidate.item.id, tag);
                if seen_logos.insert(file.clone()) {
                    logos.push((file.clone(), candidate.item.id.clone(), tag.clone()));
                }
                chosen_logo = Some(file);
            }
        }

        let merged_programs = merge_programs(&display_name, &sources, &programs_by_item);
        if !merged_programs.is_empty() {
            programs.insert(id.clone(), merged_programs);
        }

        ordered_channels.push((
            provider_number,
            first_order,
            MergedChannel {
                id,
                name: crate::diary::ingest::clean_display_text(&display_name)
                    .trim()
                    .to_owned(),
                country: group.country,
                kind,
                logo: chosen_logo,
                sources,
            },
        ));
    }

    ordered_channels.sort_by(|one, other| {
        one.0
            .is_none()
            .cmp(&other.0.is_none())
            .then_with(|| one.0.cmp(&other.0))
            .then_with(|| one.1.cmp(&other.1))
    });
    let channels = ordered_channels
        .into_iter()
        .map(|(_, _, channel)| channel)
        .collect();

    let guide = LiveGuide {
        rules: LIVE_RULES,
        clock,
        channels,
        programs,
        channels_at: now,
        guide_at: now,
    };
    (guide, logos)
}

/// Refreshes programmes on an existing channel lineup without replacing the channels or logos.
pub fn update_programs(
    guide: &mut LiveGuide,
    raw_programs: &[LiveProgramItem],
    now: i64,
    clock: GuideClock,
) {
    let mut programs_by_item: HashMap<&str, Vec<Programme>> = HashMap::new();
    for raw in raw_programs {
        if let Some(program) = parse_program(raw, clock) {
            programs_by_item
                .entry(raw.channel_id.as_str())
                .or_default()
                .push(program);
        }
    }
    for list in programs_by_item.values_mut() {
        tidy_programs(list);
    }
    for channel in &guide.channels {
        let fresh = merge_programs(&channel.name, &channel.sources, &programs_by_item);
        if !fresh.is_empty() {
            guide.programs.insert(channel.id.clone(), fresh);
        } else if let Some(held) = guide.programs.get_mut(&channel.id) {
            held.retain(|program| program.end_ms > now);
        }
    }
    guide.clock = clock;
    guide.guide_at = now;
}

/// Indices of the programme airing at `now` and the next one after it (assuming `programs` is sorted by `start_ms`).
pub fn now_and_next_indices(programs: &[Programme], now: i64) -> (Option<usize>, Option<usize>) {
    let split = programs.partition_point(|program| program.start_ms <= now);
    let current = split.checked_sub(1).filter(|&idx| {
        programs
            .get(idx)
            .is_some_and(|program| program.start_ms <= now && now < program.end_ms)
    });
    let current_ref = current.and_then(|idx| programs.get(idx));
    let after_ms = current_ref.map_or(now, |program| program.end_ms);
    let next = programs.get(split..).and_then(|tail| {
        tail.iter()
            .position(|program| {
                program.start_ms >= after_ms
                    && current_ref.is_none_or(|running| program.start_ms != running.start_ms)
            })
            .map(|offset| split + offset)
    });
    (current, next)
}

/// The programme airing at `now`, and the next one after it (assuming `programs` is sorted by `start_ms`).
pub fn now_and_next_refs(
    programs: &[Programme],
    now: i64,
) -> (Option<&Programme>, Option<&Programme>) {
    let (current, next) = now_and_next_indices(programs, now);
    (
        current.and_then(|idx| programs.get(idx)),
        next.and_then(|idx| programs.get(idx)),
    )
}

/// The programme airing at `now`, and the next one after it.
pub fn now_and_next(
    programs: &[Programme],
    now: i64,
) -> (Option<ProgrammeCard>, Option<ProgrammeCard>) {
    let (current, next) = now_and_next_refs(programs, now);
    (
        current.map(ProgrammeCard::from),
        next.map(ProgrammeCard::from),
    )
}

/// The most channels a search shows: four lines of three on a TV.
pub const LIVE_SEARCH_MAX: usize = 12;
/// A description only counts for words of this length: "nos" stands in half of them.
const SYNOPSIS_MIN_CHARS: usize = 4;

/// What somebody types, looked up among the channels: a name first, then what is on.
#[derive(Debug, Clone)]
pub struct ChannelSearch {
    words: Vec<String>,
    joined: String,
}

impl ChannelSearch {
    /// `None` when nothing is typed. Nothing but signs is a search that finds nothing.
    pub fn new(raw: &str) -> Option<Self> {
        if raw.trim().is_empty() {
            return None;
        }
        let words: Vec<String> = normalize_text(raw).split(' ').map(str::to_owned).collect();
        let joined = words.concat();
        Some(Self { words, joined })
    }

    /// How well a channel fits (0 is best). Words count from their beginning, so "n" is not every
    /// channel with an n in it, and "npo1" is NPO 1.
    pub fn rank(
        &self,
        channel: &MergedChannel,
        now: Option<&ProgrammeCard>,
        next: Option<&ProgrammeCard>,
    ) -> Option<u8> {
        if self.joined.is_empty() {
            return None;
        }
        let name = normalize_text(&channel.name);
        if name.replace(' ', "").starts_with(&self.joined) {
            return Some(0);
        }
        if self.begins_words(&name) {
            return Some(1);
        }
        if now.is_some_and(|card| self.begins_words(&normalize_text(&card.name))) {
            return Some(2);
        }
        if next.is_some_and(|card| self.begins_words(&normalize_text(&card.name))) {
            return Some(3);
        }
        let synopsis = now.and_then(|card| card.synopsis.as_deref())?;
        (self.joined.chars().count() >= SYNOPSIS_MIN_CHARS
            && self.has_whole_words(&normalize_text(synopsis)))
        .then_some(4)
    }

    pub(crate) fn begins_words(&self, text: &str) -> bool {
        self.words
            .iter()
            .all(|typed| text.split(' ').any(|word| word.starts_with(typed)))
    }

    pub(crate) fn has_whole_words(&self, text: &str) -> bool {
        self.words
            .iter()
            .all(|typed| text.split(' ').any(|word| word == typed))
    }

    pub(crate) fn joined(&self) -> &str {
        &self.joined
    }
}

/// Distinct countries in the lineup, putting the household's preferred country first.
pub fn countries_of(channels: &[MergedChannel], preferred: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for channel in channels {
        if let Some(country) = &channel.country
            && !found.contains(country)
        {
            found.push(country.clone());
        }
    }
    found.sort_by(|one, other| {
        let one_pref = one != preferred;
        let other_pref = other != preferred;
        one_pref.cmp(&other_pref).then_with(|| one.cmp(other))
    });
    found
}

/// Distinct kinds present in the lineup, in display order.
pub fn kinds_of(channels: &[MergedChannel]) -> Vec<String> {
    let present: HashSet<&str> = channels
        .iter()
        .map(|channel| channel.kind.as_str())
        .collect();
    KINDS
        .into_iter()
        .filter(|kind| present.contains(kind))
        .map(ToOwned::to_owned)
        .collect()
}

// Cleaning, classification and merging helpers --------------------------------

fn channel_id(country: Option<&str>, canonical: &str) -> String {
    let input = format!("{}|{canonical}", country.unwrap_or(""));
    format!("ch-{}", short_hex(&input, 8))
}

pub(crate) fn logo_file(household: &str, item_id: &str, tag: &str) -> String {
    let input = format!("live-logo|{household}|{item_id}|{tag}");
    format!("live{}.png", short_hex(&input, 12))
}

pub(crate) fn short_hex(input: &str, bytes_count: usize) -> String {
    let sum = digest::digest(&digest::SHA256, input.as_bytes());
    let slice = sum.as_ref().get(..bytes_count).unwrap_or(sum.as_ref());
    slice
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 15])
        .filter_map(|half| char::from_digit(u32::from(half), 16))
        .collect()
}

/// Shifts a real-UTC `[from_ms, to_ms]` query window into the provider's clock so `now` and `next`
/// stay complete when the feed marks Central European wall-clock times as UTC.
pub fn guide_window(clock: GuideClock, from_ms: i64, to_ms: i64) -> (i64, i64) {
    match clock {
        GuideClock::Utc => (from_ms, to_ms),
        GuideClock::Cet => {
            let from_off = cet_offset_utc_ms(from_ms);
            let to_off = cet_offset_utc_ms(to_ms);
            (from_ms + from_off.min(to_off), to_ms + from_off.max(to_off))
        }
    }
}

/// Last Sunday of `month` (March or October, both 31 days) in `year` at 01:00:00 UTC.
fn last_sunday_01_utc_ms(year: i16, month: i8) -> Option<i64> {
    let end = jiff::civil::Date::new(year, month, 31).ok()?;
    let back = end.weekday().to_sunday_zero_offset();
    let sunday = end.checked_sub(jiff::ToSpan::days(i64::from(back))).ok()?;
    jiff::tz::TimeZone::UTC
        .to_timestamp(sunday.at(1, 0, 0, 0))
        .ok()
        .map(Timestamp::as_millisecond)
}

/// Central European offset (+1h CET / +2h CEST) at a real UTC instant, by the EU rule:
/// last Sunday of March 01:00 UTC until last Sunday of October 01:00 UTC.
fn cet_offset_utc_ms(utc_ms: i64) -> i64 {
    let Ok(timestamp) = Timestamp::from_millisecond(utc_ms) else {
        return HOUR_MS;
    };
    let year = jiff::tz::TimeZone::UTC.to_datetime(timestamp).year();
    let (Some(spring), Some(autumn)) = (
        last_sunday_01_utc_ms(year, 3),
        last_sunday_01_utc_ms(year, 10),
    ) else {
        return HOUR_MS;
    };
    if utc_ms >= spring && utc_ms < autumn {
        2 * HOUR_MS
    } else {
        HOUR_MS
    }
}

/// Central European offset to subtract from a wall-clock time stamped as UTC (`Z`).
/// At 01:00 UTC in March wall time jumps 02:00 -> 03:00; at 01:00 UTC in October it repeats
/// 02:00..03:00 (interpreted as the first/CEST occurrence so times remain monotonic).
fn cet_offset_wall_ms(wall_ms: i64) -> i64 {
    let Ok(timestamp) = Timestamp::from_millisecond(wall_ms) else {
        return HOUR_MS;
    };
    let year = jiff::tz::TimeZone::UTC.to_datetime(timestamp).year();
    let (Some(spring), Some(autumn)) = (
        last_sunday_01_utc_ms(year, 3),
        last_sunday_01_utc_ms(year, 10),
    ) else {
        return HOUR_MS;
    };
    if wall_ms >= spring + 2 * HOUR_MS && wall_ms < autumn + 2 * HOUR_MS {
        2 * HOUR_MS
    } else {
        HOUR_MS
    }
}

fn parse_program_ms(text: &str, clock: GuideClock) -> Option<i64> {
    let raw_ms = text.parse::<Timestamp>().ok()?.as_millisecond();
    match clock {
        GuideClock::Utc => Some(raw_ms),
        GuideClock::Cet => Some(raw_ms - cet_offset_wall_ms(raw_ms)),
    }
}

/// What guides write when they do not know what is on; no name says the same with less.
const EMPTY_NAMES: [&str; 14] = [
    "-",
    "n/a",
    "tba",
    "tbd",
    "unknown",
    "unknown show",
    "to be announced",
    "no information",
    "no information available",
    "no programme information",
    "no program information",
    "geen informatie",
    "geen informatie beschikbaar",
    "geen programma-informatie",
];

/// The name of a programme without the count some guides put before it (`S0E39 - 6 Motrat`);
/// `None` for the ones that say nothing.
fn programme_name(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    let name = without_episode_count(trimmed).unwrap_or(trimmed);
    let says_something =
        !name.is_empty() && !EMPTY_NAMES.contains(&name.to_lowercase().trim_end_matches('.'));
    says_something.then_some(name)
}

fn without_episode_count(text: &str) -> Option<&str> {
    let after_digits = |part: &'_ str| -> Option<usize> {
        let count = part.bytes().take_while(u8::is_ascii_digit).count();
        (1..=4).contains(&count).then_some(count)
    };
    let season = text.strip_prefix(['S', 's'])?;
    let season_end = after_digits(season)?;
    let episode = season
        .get(season_end..)?
        .trim_start()
        .strip_prefix(['E', 'e'])?;
    let episode_end = after_digits(episode)?;
    let rest = episode.get(episode_end..)?.trim_start();
    let name = rest.strip_prefix(['-', ':', '\u{2013}', '|'])?.trim_start();
    (!name.is_empty()).then_some(name)
}

pub(crate) fn parse_program(raw: &LiveProgramItem, clock: GuideClock) -> Option<Programme> {
    let start_ms = raw
        .start_date
        .as_deref()
        .and_then(|text| parse_program_ms(text, clock))?;
    let end_ms = raw
        .end_date
        .as_deref()
        .and_then(|text| parse_program_ms(text, clock))?;
    if end_ms <= start_ms {
        return None;
    }
    let clean = crate::diary::ingest::clean_display_text(&raw.name);
    let name: String = programme_name(&clean)?
        .chars()
        .take(NAME_CHARS_MAX)
        .collect();
    let synopsis = raw
        .overview
        .as_deref()
        .map(|text| {
            let cleaned = crate::diary::ingest::clean_display_text(text);
            let shortened = shorten(&cleaned, SYNOPSIS_CHARS_MAX);
            crate::title::cut_at_space(&shortened, SYNOPSIS_CHARS_MAX)
        })
        .filter(|text| !text.is_empty());
    Some(Programme {
        name,
        episode: None,
        synopsis,
        start_ms,
        end_ms,
    })
}

pub(crate) fn tidy_programs(list: &mut Vec<Programme>) {
    list.sort_by(|one, other| {
        one.start_ms
            .cmp(&other.start_ms)
            .then_with(|| one.episode.is_none().cmp(&other.episode.is_none()))
            .then_with(|| other.end_ms.cmp(&one.end_ms))
    });
    let mut kept: Vec<Programme> = Vec::with_capacity(list.len().min(PROGRAMS_PER_CHANNEL_MAX));
    for program in list.drain(..) {
        if let Some(last) = kept.last_mut() {
            if program.start_ms <= last.start_ms {
                continue;
            }
            if last.end_ms > program.start_ms {
                last.end_ms = program.start_ms;
            }
        }
        kept.push(program);
        if kept.len() >= PROGRAMS_PER_CHANNEL_MAX {
            break;
        }
    }
    *list = kept;
}

/// What is on a channel, from whichever of its sources knows most. A programme that is only called
/// like the channel itself (`RTSH 1` on RTSH 1) says nothing and is left out.
pub(crate) fn merge_programs(
    channel_name: &str,
    sources: &[String],
    programs_by_item: &HashMap<&str, Vec<Programme>>,
) -> Vec<Programme> {
    let mut best: Option<&Vec<Programme>> = None;
    for source in sources {
        if let Some(list) = programs_by_item.get(source.as_str())
            && !list.is_empty()
            && best.is_none_or(|held| list.len() > held.len())
        {
            best = Some(list);
        }
    }
    let mut merged = best.cloned().unwrap_or_default();
    merged.retain(|program| !crate::lineup::is_same_name(&program.name, channel_name));
    merged
}

pub(crate) fn parse_channel_number(item: &LiveChannelItem) -> Option<(u64, u64)> {
    let raw = item
        .channel_number
        .as_deref()
        .or(item.number.as_deref())?
        .trim();
    if raw.is_empty() {
        return None;
    }
    if let Some((major, minor)) = raw.split_once('.') {
        Some((major.parse().ok()?, minor.parse().ok()?))
    } else {
        Some((raw.parse().ok()?, 0))
    }
}

/// Any two ASCII letters before `|` count as a country code (`UK` becomes `GB`), even for
/// countries outside the known prefix table.
fn country_before_pipe(raw: &str) -> Option<String> {
    let upper = raw.trim().to_ascii_uppercase();
    if is_country_code(&upper) {
        return Some(if upper == "UK" {
            "GB".to_owned()
        } else {
            upper
        });
    }
    None
}

fn normalize_country(raw: &str) -> Option<String> {
    let upper = raw.trim().to_ascii_uppercase();
    if !COUNTRIES.contains(&upper.as_str()) {
        return None;
    }
    match upper.as_str() {
        "UK" => Some("GB".to_owned()),
        "INT" => None,
        _ => Some(upper),
    }
}

/// Extracts a leading country prefix like `AL|`, `NL|`, `UK:`, `[NL]`, `(DE)`, `NL -`, or `NL ` from text.
fn strip_leading_country(text: &str) -> (Option<String>, &str) {
    let trimmed = text.trim();
    if let Some(rest) = trimmed
        .strip_prefix('[')
        .or_else(|| trimmed.strip_prefix('('))
    {
        let close = if trimmed.starts_with('[') { ']' } else { ')' };
        if let Some((inside, after)) = rest.split_once(close)
            && let Some(country) = normalize_country(inside)
        {
            let after = after.trim_start_matches([' ', '|', ':', '-', '/']);
            return (Some(country), after);
        }
    }
    if let Some((before, after)) = trimmed.split_once('|')
        && let Some(country) = country_before_pipe(before)
    {
        return (
            Some(country),
            after.trim_start_matches([' ', '|', ':', '-']),
        );
    }
    if let Some((before, after)) = trimmed.split_once(':')
        && let Some(country) = normalize_country(before)
    {
        return (
            Some(country),
            after.trim_start_matches([' ', '|', ':', '-']),
        );
    }
    if let Some((before, after)) = trimmed.split_once(" - ")
        && let Some(country) = normalize_country(before)
    {
        return (Some(country), after.trim());
    }
    if let Some((first, after)) = trimmed.split_once(char::is_whitespace)
        && first.len() == 2
        && let Some(country) = normalize_country(first)
    {
        let after = after.trim_start_matches([' ', '|', ':', '-']);
        if !after.is_empty() {
            return (Some(country), after);
        }
    }
    (None, trimmed)
}

fn parse_country_and_clean(raw_name: &str, genres: &[String]) -> (Option<String>, String) {
    let mut country = None;
    for genre in genres {
        let (found, _) = strip_leading_country(genre);
        if found.is_some() {
            country = found;
            break;
        }
        if let Some(exact) = normalize_country(genre) {
            country = Some(exact);
            break;
        }
    }
    let (name_country, without_prefix) = strip_leading_country(raw_name);
    if country.is_none() {
        country = name_country;
    }
    let cleaned = clean_channel_name(without_prefix, country.as_deref());
    let final_name = if cleaned.is_empty() {
        raw_name
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(NAME_CHARS_MAX)
            .collect()
    } else {
        cleaned
    };
    (country, final_name)
}

fn clean_channel_name(text: &str, country: Option<&str>) -> String {
    let stripped = strip_tag_brackets(text);
    let mut words: Vec<&str> = stripped
        .split(|letter: char| letter.is_whitespace() || matches!(letter, '|' | '•' | '*'))
        .map(|word| word.trim_matches(|letter: char| matches!(letter, '-' | ':' | '/' | ',')))
        .filter(|word| !word.is_empty())
        .collect();

    // Strip leading country tags that may have appeared after a separator (e.g. `NL | NL NPO 1`).
    while words.len() > 1
        && words.first().is_some_and(|word| {
            word.len() == 2
                && (normalize_country(word).is_some()
                    || country.is_some_and(|code| {
                        word.eq_ignore_ascii_case(code)
                            || (code == "GB" && word.eq_ignore_ascii_case("UK"))
                    }))
        })
    {
        words.remove(0);
    }

    // Strip trailing technical quality and feed markers.
    while words.len() > 1 {
        let Some(&last) = words.last() else {
            break;
        };
        if is_tech_token(last) {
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

    words.join(" ").chars().take(NAME_CHARS_MAX).collect()
}

fn strip_tag_brackets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let next = rest.find(['[', '(']);
        let Some(pos) = next else {
            out.push_str(rest);
            break;
        };
        let (before, from_open) = rest.split_at(pos);
        out.push_str(before);
        let close = if from_open.starts_with('[') { ']' } else { ')' };
        let after_open = from_open.get(1..).unwrap_or("");
        let Some((inside, after_close)) = after_open.split_once(close) else {
            out.push_str(from_open);
            break;
        };
        let is_tag_group = inside
            .split(|letter: char| letter.is_whitespace() || matches!(letter, '/' | '-' | '|' | ','))
            .filter(|part| !part.is_empty())
            .all(|part| is_tech_token(part) || normalize_country(part).is_some());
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

fn is_tech_token(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "4k" | "uhd"
            | "fhd"
            | "fullhd"
            | "hd"
            | "sd"
            | "hevc"
            | "h265"
            | "h.265"
            | "h264"
            | "h.264"
            | "2160p"
            | "1080p"
            | "720p"
            | "576p"
            | "50fps"
            | "60fps"
            | "25fps"
            | "raw"
            | "vip"
            | "backup"
            | "bkp"
            | "alt"
            | "feed"
            | "low"
            | "lq"
            | "hq"
            | "multi"
            | "hdr"
            | "sdr"
            | "8k"
    ) {
        return true;
    }
    // Compound quality labels like `HD/4K`, `FHD/HD`.
    if lower.contains('/') {
        let parts: Vec<&str> = lower.split('/').filter(|part| !part.is_empty()).collect();
        return !parts.is_empty() && parts.into_iter().all(is_tech_token);
    }
    false
}

pub(crate) fn canonical_name(clean: &str) -> String {
    clean
        .chars()
        .filter(|letter| letter.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn classify_kind(raw_name: &str, genres: &[String]) -> &'static str {
    for genre in genres {
        let (_, stripped) = strip_leading_country(genre);
        if let Some(kind) = kind_from_text(stripped) {
            return kind;
        }
    }
    if let Some(kind) = kind_from_text(raw_name) {
        return kind;
    }
    let has_only_general_or_tech = genres.is_empty()
        || genres.iter().all(|genre| {
            let (_, stripped) = strip_leading_country(genre);
            stripped
                .split(|letter: char| {
                    letter.is_whitespace() || matches!(letter, '|' | '-' | ':' | '/')
                })
                .filter(|word| !word.is_empty())
                .all(|word| {
                    is_tech_token(word)
                        || normalize_country(word).is_some()
                        || matches!(
                            word.to_ascii_lowercase().as_str(),
                            "general"
                                | "algemeen"
                                | "entertainment"
                                | "basis"
                                | "main"
                                | "national"
                                | "nationaal"
                                | "public"
                                | "publiek"
                                | "tv"
                                | "live"
                                | "nederland"
                                | "belgie"
                                | "belgium"
                                | "netherlands"
                                | "all"
                                | "channels"
                                | "zenders"
                        )
                })
        });
    if has_only_general_or_tech {
        "general"
    } else {
        "other"
    }
}

fn kind_from_text(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    let padded = format!(" {lower} ");
    let has_any = |words: &[&str]| words.iter().any(|word| padded.contains(word));
    if has_any(&[
        "sport",
        "voetbal",
        "football",
        "soccer",
        " f1 ",
        "formula 1",
        "racing",
        "espn",
        "ziggo sport",
        "eurosport",
        "viaplay",
        "dazn",
        "bein",
        "golf",
        "tennis",
        "nba",
        "nfl",
        "ufc",
    ]) {
        return Some("sport");
    }
    if has_any(&[
        "news",
        "nieuws",
        "nachrichten",
        "euronews",
        "cnn",
        "cnbc",
        "bloomberg",
        "al jazeera",
        "rtl z",
        " info ",
    ]) {
        return Some("news");
    }
    if has_any(&[
        "movie",
        "film",
        "cinema",
        "bioscoop",
        "hbo",
        "paramount",
        "tcm",
    ]) {
        return Some("movies");
    }
    if has_any(&[
        "kids",
        "kind",
        "children",
        "jeugd",
        "cartoon",
        "disney",
        "nick",
        "boomerang",
        "baby",
        "zapp",
        "ketnet",
        "cbbc",
        "cbeebies",
    ]) {
        return Some("kids");
    }
    if has_any(&[
        "docu",
        "discovery",
        "nat geo",
        "national geographic",
        "history",
        "animal planet",
        "science",
        "nature",
        "bbc earth",
        "love nature",
    ]) {
        return Some("documentary");
    }
    if has_any(&[
        "music", "muziek", "mtv", "vh1", "mezzo", "stingray", "slam", "538", "concert",
    ]) {
        return Some("music");
    }
    if has_any(&[
        "regional",
        "regionaal",
        "lokaal",
        "local",
        "omroep",
        "at5",
        "rtv",
        " l1 ",
    ]) {
        return Some("regional");
    }
    None
}

fn source_rank(
    raw_name: &str,
    genres: &[String],
    has_guide: bool,
    has_logo: bool,
) -> (u8, u8, u8, u8, u8) {
    let combined = format!(
        "{} {}",
        raw_name.to_ascii_lowercase(),
        genres.join(" ").to_ascii_lowercase()
    );
    let words: Vec<&str> = combined
        .split(|letter: char| !letter.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let has = |target: &str| words.contains(&target);
    let not_backup =
        u8::from(!(has("backup") || has("bkp") || has("alt") || has("low") || has("lq")));
    let quality = if has("4k") || has("uhd") || has("2160p") {
        4
    } else if has("raw") || has("fhd") || has("1080p") {
        3
    } else if has("hd") || has("720p") {
        2
    } else {
        u8::from(!has("sd"))
    };
    let fps = u8::from(has("50fps") || has("60fps"));
    (
        not_backup,
        quality,
        fps,
        u8::from(has_guide),
        u8::from(has_logo),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_channel(id: &str, name: &str, genres: &[&str], logo: Option<&str>) -> LiveChannelItem {
        let mut image_tags = HashMap::new();
        if let Some(tag) = logo {
            image_tags.insert("Primary".to_owned(), tag.to_owned());
        }
        LiveChannelItem {
            id: id.to_owned(),
            name: name.to_owned(),
            genres: genres.iter().map(|genre| (*genre).to_owned()).collect(),
            channel_number: None,
            number: None,
            image_tags,
            current_program: None,
        }
    }

    fn raw_program(channel_id: &str, name: &str, start: &str, end: &str) -> LiveProgramItem {
        LiveProgramItem {
            channel_id: channel_id.to_owned(),
            name: name.to_owned(),
            overview: Some("Details.".to_owned()),
            start_date: Some(start.to_owned()),
            end_date: Some(end.to_owned()),
        }
    }

    #[test]
    fn a_programme_loses_the_count_before_its_name_and_empty_names_are_no_programme() {
        for (raw, wanted) in [
            ("S0E39 - 6 Motrat", Some("6 Motrat")),
            ("s6 e0: Big Brother", Some("Big Brother")),
            ("S01E02", Some("S01E02")),
            ("S1E2 -", Some("S1E2 -")),
            ("SE7EN", Some("SE7EN")),
            ("S.W.A.T. - Season", Some("S.W.A.T. - Season")),
            ("S12345E1 - Long", Some("S12345E1 - Long")),
            ("Expedition Unknown", Some("Expedition Unknown")),
            (" Unknown show ", None),
            ("No information available.", None),
            ("S1E1 - Unknown show", None),
            ("TBA", None),
            ("-", None),
            ("  ", None),
        ] {
            assert_eq!(programme_name(raw), wanted, "{raw}");
        }
        let raw = raw_program(
            "a",
            "S0E39 - 6 Motrat",
            "2026-12-29T18:00:00Z",
            "2026-12-29T20:00:00Z",
        );
        assert_eq!(
            parse_program(&raw, GuideClock::Utc).unwrap().name,
            "6 Motrat"
        );
        let empty = raw_program(
            "a",
            "Unknown show",
            "2026-12-29T18:00:00Z",
            "2026-12-29T20:00:00Z",
        );
        assert!(parse_program(&empty, GuideClock::Utc).is_none());
    }

    #[test]
    fn cleans_names_extracts_country_and_kind_and_merges_duplicates() {
        let channels = vec![
            raw_channel(
                "00000000000000000000000000000001",
                "NL| ESPN 1 SD Backup",
                &["NL| SPORT HD/4K"],
                None,
            ),
            raw_channel(
                "00000000000000000000000000000002",
                "NL| ESPN 1 4K [50FPS]",
                &["NL| SPORT HD/4K"],
                Some("tag-espn"),
            ),
            raw_channel(
                "00000000000000000000000000000003",
                "NL| ESPN1 FHD HEVC",
                &["NL| ALGEMEEN"],
                None,
            ),
            raw_channel(
                "00000000000000000000000000000004",
                "UK: BBC News HD",
                &["UK| NEWS"],
                Some("tag-bbc"),
            ),
        ];
        let programs = vec![
            raw_program(
                "00000000000000000000000000000001",
                "Eredivisie Live",
                "2026-12-29T18:00:00Z",
                "2026-12-29T20:00:00Z",
            ),
            raw_program(
                "00000000000000000000000000000001",
                "Nabeschouwing",
                "2026-12-29T20:00:00Z",
                "2026-12-29T21:00:00Z",
            ),
        ];
        let now = "2026-12-29T19:00:00Z"
            .parse::<Timestamp>()
            .unwrap()
            .as_millisecond();
        let (guide, logos) = build_guide("home", &channels, &programs, now, GuideClock::Utc);
        assert_eq!(guide.channels.len(), 2);
        assert_eq!(logos.len(), 2);

        let espn = &guide.channels[0];
        assert_eq!(espn.name, "ESPN 1");
        assert_eq!(espn.country.as_deref(), Some("NL"));
        assert_eq!(espn.kind, "sport");
        assert!(is_channel_id(&espn.id));
        assert!(espn.logo.as_deref().is_some_and(crate::tmdb::is_image_file));
        // Ranked best first: 4K 50FPS -> FHD -> SD Backup.
        assert_eq!(
            espn.sources,
            [
                "00000000000000000000000000000002",
                "00000000000000000000000000000003",
                "00000000000000000000000000000001",
            ]
        );

        // Guide inherited from the fallback source that had it.
        let (current, next) = now_and_next(&guide.programs[&espn.id], now);
        assert_eq!(current.as_ref().unwrap().name, "Eredivisie Live");
        assert_eq!(next.as_ref().unwrap().name, "Nabeschouwing");
        let rank = |typed: &str| {
            ChannelSearch::new(typed)
                .and_then(|search| search.rank(espn, current.as_ref(), next.as_ref()))
        };
        assert_eq!(rank("espn"), Some(0));
        assert_eq!(rank("ESPN1"), Some(0), "nobody types the space");
        assert_eq!(rank("eredivisie"), Some(2));
        assert_eq!(rank("live erediv"), Some(2));
        assert_eq!(rank("nabeschouwing"), Some(3));
        assert_eq!(rank("journaal"), None);
        assert_eq!(rank("visie"), None, "the middle of a word is no beginning");
        assert_eq!(rank(" - "), None);
        assert!(ChannelSearch::new("  ").is_none());

        let bbc = &guide.channels[1];
        assert_eq!(bbc.name, "BBC News");
        assert_eq!(bbc.country.as_deref(), Some("GB"));
        assert_eq!(bbc.kind, "news");
        assert_eq!(countries_of(&guide.channels, "NL"), ["NL", "GB"]);
        assert_eq!(kinds_of(&guide.channels), ["sport", "news"]);
    }

    #[test]
    fn extracts_unknown_two_letter_pipe_countries_and_keeps_channel_number_order() {
        let numbered = |id: &str, name: &str, genres: &[&str], number: Option<&str>| {
            let mut item = raw_channel(id, name, genres, None);
            item.channel_number = number.map(ToOwned::to_owned);
            item
        };
        let channels = vec![
            numbered(
                "00000000000000000000000000000010",
                "NL| NPO 3 HD",
                &["NL| ALGEMEEN"],
                Some("10"),
            ),
            numbered(
                "00000000000000000000000000000011",
                "AL| Top Channel FHD",
                &["AL| ALBANIA GENERAL"],
                Some("2"),
            ),
            numbered(
                "00000000000000000000000000000012",
                "NL| NPO 1 HD",
                &["NL| ALGEMEEN"],
                Some("1"),
            ),
            numbered(
                "00000000000000000000000000000013",
                "NL| NPO 1 4K",
                &["NL| ALGEMEEN"],
                Some("101"),
            ),
            numbered(
                "00000000000000000000000000000014",
                "BA| BHT 1 HD",
                &["BA| BOSNIA"],
                Some("25"),
            ),
            numbered(
                "00000000000000000000000000000015",
                "UK| Sky Sports HD",
                &["UK| SPORT"],
                Some("5"),
            ),
        ];
        let (guide, _) = build_guide("home", &channels, &[], 1000, GuideClock::Utc);
        let summary: Vec<_> = guide
            .channels
            .iter()
            .map(|channel| (channel.name.as_str(), channel.country.as_deref()))
            .collect();
        // Ordered strictly by lowest ChannelNumber (1, 2, 5, 10, 25), with AL and BA recognized and UK -> GB.
        assert_eq!(
            summary,
            [
                ("NPO 1", Some("NL")),
                ("Top Channel", Some("AL")),
                ("Sky Sports", Some("GB")),
                ("NPO 3", Some("NL")),
                ("BHT 1", Some("BA")),
            ]
        );
        // NPO 1 merged 4K before HD for playback, yet kept channel number 1 for ordering.
        assert_eq!(
            guide.channels[0].sources,
            [
                "00000000000000000000000000000013",
                "00000000000000000000000000000012",
            ]
        );
    }

    fn ms(iso: &str) -> i64 {
        iso.parse::<Timestamp>().unwrap().as_millisecond()
    }

    #[test]
    fn guide_clock_utc_leaves_times_and_window_untouched() {
        for (start, end) in [
            ("2026-12-29T08:00:00.000Z", "2026-12-29T09:00:00.000Z"),
            ("2026-07-15T08:00:00.000Z", "2026-07-15T09:00:00.000Z"),
            ("2026-03-29T01:30:00.000Z", "2026-03-29T03:30:00.000Z"),
            ("2026-10-25T02:00:00.000Z", "2026-10-25T03:00:00.000Z"),
        ] {
            let parsed =
                parse_program(&raw_program("c1", "Show", start, end), GuideClock::Utc).unwrap();
            assert_eq!(parsed.start_ms, ms(start), "{start}");
            assert_eq!(parsed.end_ms, ms(end), "{end}");
            assert_eq!(
                guide_window(GuideClock::Utc, ms(start), ms(end)),
                (ms(start), ms(end))
            );
        }
    }

    #[test]
    fn guide_clock_cet_adjusts_winter_summer_and_both_dst_nights() {
        let check_program = |raw_start: &str, raw_end: &str, want_start: &str, want_end: &str| {
            let parsed = parse_program(
                &raw_program("c1", "Show", raw_start, raw_end),
                GuideClock::Cet,
            )
            .unwrap();
            assert_eq!(
                parsed.start_ms,
                ms(want_start),
                "start {raw_start} -> expected {want_start}"
            );
            assert_eq!(
                parsed.end_ms,
                ms(want_end),
                "end {raw_end} -> expected {want_end}"
            );
        };

        // Winter (CET = UTC+1): 08:00 Amsterdam arrives as 08:00Z, real UTC is 07:00Z.
        check_program(
            "2026-12-29T08:00:00.000Z",
            "2026-12-29T09:00:00.000Z",
            "2026-12-29T07:00:00Z",
            "2026-12-29T08:00:00Z",
        );
        check_program(
            "2027-01-01T00:30:00.000Z",
            "2027-01-01T01:30:00.000Z",
            "2026-12-31T23:30:00Z",
            "2027-01-01T00:30:00Z",
        );

        // Summer (CEST = UTC+2): 08:00 Amsterdam arrives as 08:00Z, real UTC is 06:00Z.
        check_program(
            "2026-07-15T08:00:00.000Z",
            "2026-07-15T09:00:00.000Z",
            "2026-07-15T06:00:00Z",
            "2026-07-15T07:00:00Z",
        );

        // Spring transition night (2026-03-29: last Sunday of March, 01:00 UTC: 02:00 CET -> 03:00 CEST).
        check_program(
            "2026-03-29T01:00:00.000Z",
            "2026-03-29T01:59:00.000Z",
            "2026-03-29T00:00:00Z",
            "2026-03-29T00:59:00Z",
        );
        // A one-hour programme straddling the spring jump (01:30 CET to 03:30 CEST = 00:30Z to 01:30Z).
        check_program(
            "2026-03-29T01:30:00.000Z",
            "2026-03-29T03:30:00.000Z",
            "2026-03-29T00:30:00Z",
            "2026-03-29T01:30:00Z",
        );
        check_program(
            "2026-03-29T03:00:00.000Z",
            "2026-03-29T04:00:00.000Z",
            "2026-03-29T01:00:00Z",
            "2026-03-29T02:00:00Z",
        );
        // Year where March 31 itself is Sunday (2024-03-31).
        check_program(
            "2024-03-31T01:30:00.000Z",
            "2024-03-31T03:00:00.000Z",
            "2024-03-31T00:30:00Z",
            "2024-03-31T01:00:00Z",
        );

        // Autumn transition night (2026-10-25: last Sunday of October, 01:00 UTC: 03:00 CEST -> 02:00 CET).
        check_program(
            "2026-10-25T01:00:00.000Z",
            "2026-10-25T01:59:00.000Z",
            "2026-10-24T23:00:00Z",
            "2026-10-24T23:59:00Z",
        );
        check_program(
            "2026-10-25T02:00:00.000Z",
            "2026-10-25T02:59:00.000Z",
            "2026-10-25T00:00:00Z",
            "2026-10-25T00:59:00Z",
        );
        check_program(
            "2026-10-25T02:30:00.000Z",
            "2026-10-25T03:30:00.000Z",
            "2026-10-25T00:30:00Z",
            "2026-10-25T02:30:00Z",
        );
        check_program(
            "2026-10-25T03:00:00.000Z",
            "2026-10-25T04:00:00.000Z",
            "2026-10-25T02:00:00Z",
            "2026-10-25T03:00:00Z",
        );
        // Year where October 31 itself is Sunday (2027-10-31).
        check_program(
            "2027-10-31T01:30:00.000Z",
            "2027-10-31T03:00:00.000Z",
            "2027-10-30T23:30:00Z",
            "2027-10-31T02:00:00Z",
        );

        // Query windows asked from the provider:
        // Winter: +1h on both ends.
        assert_eq!(
            guide_window(
                GuideClock::Cet,
                ms("2026-12-29T06:45:00Z"),
                ms("2026-12-29T11:00:00Z")
            ),
            (ms("2026-12-29T07:45:00Z"), ms("2026-12-29T12:00:00Z"))
        );
        // Summer: +2h on both ends.
        assert_eq!(
            guide_window(
                GuideClock::Cet,
                ms("2026-07-15T05:45:00Z"),
                ms("2026-07-15T10:00:00Z")
            ),
            (ms("2026-07-15T07:45:00Z"), ms("2026-07-15T12:00:00Z"))
        );
        // Spring straddle: +1h start, +2h end.
        assert_eq!(
            guide_window(
                GuideClock::Cet,
                ms("2026-03-29T00:15:00Z"),
                ms("2026-03-29T04:30:00Z")
            ),
            (ms("2026-03-29T01:15:00Z"), ms("2026-03-29T06:30:00Z"))
        );
        // Autumn straddle: min offset (+1h) at start so repeated 02:00..02:59 programmes are never missed.
        assert_eq!(
            guide_window(
                GuideClock::Cet,
                ms("2026-10-25T00:40:00Z"),
                ms("2026-10-25T04:55:00Z")
            ),
            (ms("2026-10-25T01:40:00Z"), ms("2026-10-25T06:55:00Z"))
        );
    }

    #[test]
    fn programme_overview_strips_unsafe_chars_and_never_exceeds_maximum() {
        let mut dirty = raw_program(
            "c1",
            "Evening News",
            "2026-12-29T18:00:00Z",
            "2026-12-29T19:00:00Z",
        );
        dirty.overview =
            Some("Safe \u{202E}reversed\u{2066} \x1b[31mtext\u{0007} here.".to_owned());
        let parsed = parse_program(&dirty, GuideClock::Utc).unwrap();
        let synopsis = parsed.synopsis.unwrap();
        assert!(!synopsis.contains('\u{202E}'), "{synopsis:?}");
        assert!(!synopsis.contains('\u{2066}'), "{synopsis:?}");
        assert!(!synopsis.contains('\x1b'), "{synopsis:?}");
        assert!(!synopsis.contains('\u{0007}'), "{synopsis:?}");
        assert!(
            synopsis.contains("Safe reversed [31mtext here."),
            "{synopsis:?}"
        );

        // Single endless sentence with no period break.
        let mut endless = raw_program(
            "c1",
            "Long Documentary",
            "2026-12-29T18:00:00Z",
            "2026-12-29T19:00:00Z",
        );
        endless.overview = Some("segment ".repeat(200));
        let parsed_endless = parse_program(&endless, GuideClock::Utc).unwrap();
        let syn_endless = parsed_endless.synopsis.unwrap();
        assert!(
            syn_endless.chars().count() <= SYNOPSIS_CHARS_MAX,
            "single sentence exceeded max: {}",
            syn_endless.chars().count()
        );
        assert!(syn_endless.ends_with('…'), "{syn_endless:?}");
        assert!(
            !syn_endless.ends_with(" …"),
            "must cut cleanly at space: {syn_endless:?}"
        );

        // Overlong first sentence followed by a second sentence is still capped.
        let mut two_long = raw_program(
            "c1",
            "Two Sentences",
            "2026-12-29T18:00:00Z",
            "2026-12-29T19:00:00Z",
        );
        two_long.overview = Some(format!("{}. Second sentence.", "clause ".repeat(120)));
        let parsed_two = parse_program(&two_long, GuideClock::Utc).unwrap();
        let syn_two = parsed_two.synopsis.unwrap();
        assert!(syn_two.chars().count() <= SYNOPSIS_CHARS_MAX);
        assert!(syn_two.ends_with('…'), "{syn_two:?}");
    }
}
