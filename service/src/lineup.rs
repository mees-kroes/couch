//! Live TV: from the raw names a provider sends to the channels a person sees.
//! Pure: no clock, no network, no database. Whoever calls it hands over everything it needs.
use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::{
    aio::LiveChannelItem,
    live::{parse_channel_number, short_hex},
};

mod classify;
mod clean;
mod events;
mod zones;

#[cfg(test)]
mod tests;

use self::{
    classify::{
        kind_from_groups, kind_from_name, kind_from_official, normalize_list_code,
        normalized_prefixes, resolve_list, says_radio,
    },
    clean::{
        DropReason, SourceFlags, SourceRank, check_drop, clean_channel_name, clean_official_name,
        learn_labels, merge_key, source_rank, strip_invisible,
    },
    events::{EventOutcome, parse_event},
};

const MAX_SOURCES: usize = 8;
const SMALL_LIST_MIN_CHANNELS: usize = 15;
/// Up to this many lists every list stays, however short: somebody with five countries loses none of them.
const MANY_LISTS: usize = 10;
/// Highest allowed channel number across settings, official lists, held numbers, and automatic numbering.
pub const CHANNEL_NUMBER_MAX: u32 = 99_999;

/// True when `number` lies within the valid channel number range (`1..=99_999`).
pub const fn is_valid_channel_number(number: u32) -> bool {
    number >= 1 && number <= CHANNEL_NUMBER_MAX
}

fn valid_channel_number(number: Option<u32>) -> Option<u32> {
    number.filter(|&num| is_valid_channel_number(num))
}

/// The list of everything that belongs to no country of its own.
pub const REST: &str = "ZZ";

/// Kinds in the order a person sees them. The last three are only shown under their own kind.
pub const KINDS: [&str; 12] = [
    "general",
    "sport",
    "movies",
    "kids",
    "news",
    "documentary",
    "music",
    "regional",
    "other",
    "radio",
    "events",
    "nonstop",
];

/// Kinds that are left out of a whole list ("all").
pub const APART: [&str; 3] = ["radio", "events", "nonstop"];

/// One channel of a country's own list, for example that of a cable company.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfficialChannel {
    pub id: String,
    pub name: String,
    pub number: Option<u32>,
    pub genres: Vec<String>,
    pub is_adult: bool,
    pub is_hidden: bool,
}

/// What is known about one country before a provider's list is read.
#[derive(Debug, Clone, Default)]
pub struct CountryRules {
    pub official: Vec<OfficialChannel>,
    /// Other names of an official channel, by its id. A name may carry the list it stands in at the provider (`IT:Rai 1`).
    pub aliases: HashMap<String, Vec<String>>,
    /// Numbers set by hand, by channel name. They go before the official ones.
    pub numbers: Vec<(String, u32)>,
}

#[derive(Debug, Clone, Default)]
pub struct LineupRules {
    /// By list (`NL`, `GB`).
    pub countries: HashMap<String, CountryRules>,
    /// Two-letter words of the provider that are no country (`8K`, `CS`), with the list they belong in.
    pub prefixes: HashMap<String, String>,
}

/// One channel as a person sees it, with everything that can play it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    /// `ch-` and 16 hex digits; stays the same as long as the provider keeps the name.
    pub id: String,
    pub list: String,
    /// `None` for events, or when no number up to 99 999 was free.
    pub number: Option<u32>,
    pub name: String,
    pub kind: String,
    /// The id in the country's own list, when it is one of those; `NL:<id>` when only that country knows it
    /// (see [`official_home`]).
    pub official: Option<String>,
    pub is_adult: bool,
    /// Events only: what it belongs to (a league, a round).
    pub about: Option<String>,
    /// Events only.
    pub starts_at: Option<i64>,
    pub ends_at: Option<i64>,
    /// AIOStreams item id and tag of the logo.
    pub logo: Option<LogoTag>,
    /// AIOStreams item ids, best first.
    pub sources: Vec<String>,
}

/// Whose guide and pictures a channel uses, and its id there: those of its own list, or of the country that
/// borrows it when its own has none (`NL:<id>`).
pub fn official_home<'name>(list: &'name str, official: &'name str) -> (&'name str, &'name str) {
    match official.split_once(':') {
        Some((country, id))
            if country.len() == 2
                && country.bytes().all(|byte| byte.is_ascii_uppercase())
                && !id.is_empty() =>
        {
            (country, id)
        }
        _ => (list, official),
    }
}

/// What the names of one channel have in common, however a country writes it (`NICKELODEON HD`, `Nickelodeon`).
pub fn name_key(name: &str) -> String {
    merge_key(&clean_official_name(name))
}

/// A channel number kept between refreshes, scoped to the list it belonged to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldNumber {
    pub list: String,
    pub number: u32,
}

/// Every channel of every list: per list the numbered ones by number, then the events by their start.
/// `held` are the numbers given out before, by channel id: nobody's channel changes its number.
pub fn lineup(
    raw: &[LiveChannelItem],
    rules: &LineupRules,
    held: &HashMap<String, HeldNumber>,
    now_ms: i64,
) -> Vec<Channel> {
    lineup_internal(raw, rules, held, now_ms).0
}

#[derive(Debug, Default, Clone)]
struct DropStats {
    empty_or_signs: usize,
    headings: usize,
    no_event_slots: usize,
    empty_after_clean: usize,
    events_ended: usize,
    events_no_date: usize,
    events_too_old: usize,
    events_too_far: usize,
}

struct RegularBucket {
    list: String,
    key: String,
    candidates: Vec<SourceCandidate>,
}

struct RestBucket {
    key: String,
    channels: Vec<WorkingChannel>,
}

type EventKey = (String, String, i64);
/// The provider's channel that has a logo, and the tag of that logo.
pub type LogoTag = (String, String);

#[derive(Debug, Clone)]
struct SourceCandidate {
    item_id: String,
    clean_name: String,
    group_kind: &'static str,
    rank: SourceRank,
    order: usize,
    logo_tag: Option<String>,
    is_hand_picked: bool,
}

#[derive(Debug, Clone)]
struct WorkingChannel {
    list: String,
    merge_key: String,
    id: String,
    /// The provider's own name of it, which its id is made from: no official list and no number changes that.
    own_name: String,
    /// The merge keys of every name it answers to: its own, its official one and the aliases of that.
    answers_to: Vec<String>,
    name: String,
    kind: &'static str,
    official: Option<String>,
    official_number: Option<u32>,
    is_adult: bool,
    logo: Option<LogoTag>,
    sources: Vec<String>,
    first_order: usize,
    number: Option<u32>,
    candidates: Vec<SourceCandidate>,
}

#[derive(Debug, Clone)]
struct EventSource {
    item_id: String,
    name: String,
    about: Option<String>,
    ends_at: Option<i64>,
    rank: SourceRank,
    order: usize,
    logo_tag: Option<String>,
}

#[derive(Debug, Clone)]
struct WorkingEvent {
    list: String,
    merge_key: String,
    starts_at: i64,
    candidates: Vec<EventSource>,
}

struct PreparedItem<'raw> {
    order: usize,
    item: &'raw LiveChannelItem,
    stripped: String,
    list: String,
    group_kind: &'static str,
}

fn lineup_internal(
    raw: &[LiveChannelItem],
    rules: &LineupRules,
    held: &HashMap<String, HeldNumber>,
    now_ms: i64,
) -> (Vec<Channel>, DropStats) {
    let mut stats = DropStats::default();
    if raw.is_empty() {
        return (Vec::new(), stats);
    }

    let prefixes = normalized_prefixes(&rules.prefixes);
    let mut countries: BTreeMap<String, &CountryRules> = BTreeMap::new();
    for (code, country_rules) in &rules.countries {
        let norm = normalize_list_code(code);
        if !norm.is_empty() {
            countries.insert(norm, country_rules);
        }
    }

    // Pass 1: strip invisible marks, filter headings & empty slots, resolve list and group kind.
    let mut prepared: Vec<PreparedItem<'_>> = Vec::with_capacity(raw.len());
    for (item, order) in raw.iter().zip(provider_order(raw)) {
        let stripped = strip_invisible(&item.name);
        if let Some(reason) = check_drop(&stripped) {
            match reason {
                DropReason::EmptyOrSigns => stats.empty_or_signs += 1,
                DropReason::Heading => stats.headings += 1,
                DropReason::NoEventSlot => stats.no_event_slots += 1,
            }
            continue;
        }
        let list = resolve_list(&item.genres, &stripped, &prefixes);
        let group_kind = kind_from_groups(&item.genres, &list);
        prepared.push(PreparedItem {
            order,
            item,
            stripped,
            list,
            group_kind,
        });
    }

    // Pass 2: learn the provider's own labels across all non-event lines.
    let non_event_names: Vec<&str> = prepared
        .iter()
        .filter(|prep| prep.group_kind != "events")
        .map(|prep| prep.stripped.as_str())
        .collect();
    let learned = learn_labels(&non_event_names, &prefixes);

    // Pass 3: clean and merge regular channels and events separately.
    let mut regular_groups: Vec<RegularBucket> = Vec::new();
    let mut regular_index: HashMap<(String, String), usize> = HashMap::new();
    let mut event_groups: Vec<WorkingEvent> = Vec::new();
    let mut event_index: HashMap<EventKey, usize> = HashMap::new();

    for prep in prepared {
        let logo_tag = prep
            .item
            .image_tags
            .get("Primary")
            .filter(|tag| !tag.is_empty())
            .cloned();
        let has_guide = prep.item.current_program.is_some();

        if prep.group_kind == "events" {
            match parse_event(&prep.stripped, &prep.list, now_ms) {
                EventOutcome::Parsed(parsed) => {
                    let key = merge_key(&parsed.name);
                    if key.is_empty() {
                        stats.events_no_date += 1;
                        continue;
                    }
                    let rank = source_rank(
                        &prep.item.name,
                        &prep.item.genres,
                        SourceFlags {
                            had_label: true,
                            had_raised: clean::has_raised_chars(&prep.stripped),
                            has_guide,
                            has_logo: logo_tag.is_some(),
                        },
                    );
                    let source = EventSource {
                        item_id: prep.item.id.clone(),
                        name: parsed.name,
                        about: parsed.about,
                        ends_at: parsed.ends_at,
                        rank,
                        order: prep.order,
                        logo_tag,
                    };
                    let map_key = (prep.list.clone(), key.clone(), parsed.starts_at);
                    if let Some(&idx) = event_index.get(&map_key) {
                        if let Some(group) = event_groups.get_mut(idx) {
                            group.candidates.push(source);
                        }
                    } else {
                        let idx = event_groups.len();
                        event_index.insert(map_key, idx);
                        event_groups.push(WorkingEvent {
                            list: prep.list,
                            merge_key: key,
                            starts_at: parsed.starts_at,
                            candidates: vec![source],
                        });
                    }
                }
                EventOutcome::Ended => stats.events_ended += 1,
                EventOutcome::NoDateOrTime => stats.events_no_date += 1,
                EventOutcome::TooOld => stats.events_too_old += 1,
                EventOutcome::TooFarAhead => stats.events_too_far += 1,
            }
            continue;
        }

        let cleaned = clean_channel_name(&prep.stripped, &learned, &prefixes);
        let key = merge_key(&cleaned.display);
        if cleaned.display.is_empty() || key.is_empty() {
            stats.empty_after_clean += 1;
            continue;
        }
        let rank = source_rank(
            &prep.item.name,
            &prep.item.genres,
            SourceFlags {
                had_label: cleaned.had_label,
                had_raised: cleaned.had_raised,
                has_guide,
                has_logo: logo_tag.is_some(),
            },
        );
        let candidate = SourceCandidate {
            item_id: prep.item.id.clone(),
            clean_name: cleaned.display,
            group_kind: prep.group_kind,
            rank,
            order: prep.order,
            logo_tag,
            is_hand_picked: !cleaned.had_label && !cleaned.had_raised,
        };
        let map_key = (prep.list.clone(), key.clone());
        if let Some(&idx) = regular_index.get(&map_key) {
            if let Some(group) = regular_groups.get_mut(idx) {
                group.candidates.push(candidate);
            }
        } else {
            let idx = regular_groups.len();
            regular_index.insert(map_key, idx);
            regular_groups.push(RegularBucket {
                list: prep.list,
                key,
                candidates: vec![candidate],
            });
        }
    }

    let mut working_regular: Vec<WorkingChannel> = regular_groups
        .into_iter()
        .map(|bucket| build_working_channel(bucket.list, bucket.key, bucket.candidates))
        .collect();

    // Pass 4: match official channels (rule 6) before small-list folding so cross-list aliases
    // (`IT:Rai 1`) find small lists too.
    apply_official_channels(&mut working_regular, &countries);

    // Rule 5 fallback: channels that are still `general` and have no official match check their name.
    // A name that says radio counts in every list of odds and ends (`UK| BBC IPLAYER`), official or not.
    for channel in &mut working_regular {
        apply_name_kind_fallback(channel);
    }

    // Pass 5: fold small lists (< 15 channels, excluding events & radio) without `rules.countries`
    // into `ZZ`, except when it is the only list there is (rule 1).
    fold_small_lists(&mut working_regular, &mut event_groups, &countries);

    // Pass 6: assign stable unique ids (`channel_id(list, name)`, disambiguating only on collision).
    assign_regular_ids(&mut working_regular);

    // Pass 7: assign channel numbers per list (rule 7).
    assign_numbers(&mut working_regular, &countries, held);

    // Pass 8: finalize channels and events and sort into output order.
    let mut sortable: Vec<(usize, Channel)> =
        Vec::with_capacity(working_regular.len() + event_groups.len());

    for channel in working_regular {
        if channel.sources.is_empty() || channel.name.trim().is_empty() {
            continue;
        }
        sortable.push((
            channel.first_order,
            Channel {
                id: channel.id,
                list: channel.list,
                number: channel.number,
                name: channel.name,
                kind: channel.kind.to_owned(),
                official: channel.official,
                is_adult: channel.is_adult,
                about: None,
                starts_at: None,
                ends_at: None,
                logo: channel.logo,
                sources: channel.sources,
            },
        ));
    }

    let mut seen_event_ids: HashSet<String> = HashSet::new();
    for event in event_groups {
        let (first_order, mut channel) = finalize_event_channel(event);
        if !seen_event_ids.insert(channel.id.clone()) {
            let mut suffix: usize = 2;
            loop {
                let candidate_id = channel_id(
                    &channel.list,
                    &format!(
                        "{} {} {suffix}",
                        channel.name,
                        channel.starts_at.unwrap_or(0)
                    ),
                );
                if seen_event_ids.insert(candidate_id.clone()) {
                    channel.id = candidate_id;
                    break;
                }
                suffix += 1;
            }
        }
        sortable.push((first_order, channel));
    }

    sortable.sort_by(|(order_one, one), (order_two, other)| {
        one.list
            .cmp(&other.list)
            .then_with(|| one.number.is_none().cmp(&other.number.is_none()))
            .then_with(|| one.number.cmp(&other.number))
            .then_with(|| one.starts_at.cmp(&other.starts_at))
            .then_with(|| order_one.cmp(order_two))
            .then_with(|| one.name.cmp(&other.name))
            .then_with(|| one.id.cmp(&other.id))
    });

    let channels = sortable.into_iter().map(|(_, channel)| channel).collect();
    (channels, stats)
}

/// The place of every line at the provider: by its own channel numbers, and as they came when it gives none.
fn provider_order(raw: &[LiveChannelItem]) -> Vec<usize> {
    let mut lines: Vec<(u64, u64, usize)> = raw
        .iter()
        .enumerate()
        .map(|(line, item)| {
            let (major, minor) = parse_channel_number(item).unwrap_or((u64::MAX, u64::MAX));
            (major, minor, line)
        })
        .collect();
    lines.sort_unstable();
    let mut places = vec![0; raw.len()];
    for (place, (_, _, line)) in lines.into_iter().enumerate() {
        if let Some(slot) = places.get_mut(line) {
            *slot = place;
        }
    }
    places
}

fn build_working_channel(
    list: String,
    key: String,
    mut candidates: Vec<SourceCandidate>,
) -> WorkingChannel {
    let first_order = candidates
        .iter()
        .map(|cand| cand.order)
        .min()
        .unwrap_or(usize::MAX);
    candidates.sort_by(|one, other| {
        other
            .rank
            .cmp(&one.rank)
            .then_with(|| one.order.cmp(&other.order))
    });

    let display_name = choose_display_name(&candidates);
    let kind = candidates
        .iter()
        .find(|cand| cand.group_kind != "general")
        .map_or("general", |cand| cand.group_kind);

    let (sources, logo) = sources_and_logo(&candidates);

    WorkingChannel {
        list,
        answers_to: vec![key.clone()],
        merge_key: key,
        id: String::new(),
        own_name: display_name.clone(),
        name: display_name,
        kind,
        official: None,
        official_number: None,
        is_adult: false,
        logo,
        sources,
        first_order,
        number: None,
        candidates,
    }
}

fn sources_and_logo(sorted_candidates: &[SourceCandidate]) -> (Vec<String>, Option<LogoTag>) {
    let mut sources: Vec<String> = Vec::with_capacity(sorted_candidates.len().min(MAX_SOURCES));
    let mut logo: Option<LogoTag> = None;
    for cand in sorted_candidates {
        if logo.is_none()
            && let Some(tag) = &cand.logo_tag
        {
            logo = Some((cand.item_id.clone(), tag.clone()));
        }
        if sources.len() < MAX_SOURCES && !sources.contains(&cand.item_id) {
            sources.push(cand.item_id.clone());
        }
    }
    (sources, logo)
}

fn choose_display_name(sorted_candidates: &[SourceCandidate]) -> String {
    if let Some(best) = sorted_candidates.first()
        && best.is_hand_picked
    {
        return best.clean_name.clone();
    }
    sorted_candidates
        .iter()
        .find(|cand| cand.clean_name.contains(' ') && !cand.clean_name.ends_with('.'))
        .or_else(|| {
            sorted_candidates
                .iter()
                .find(|cand| cand.clean_name.contains(' '))
        })
        .or_else(|| {
            sorted_candidates
                .iter()
                .find(|cand| !cand.clean_name.ends_with('.'))
        })
        .or_else(|| sorted_candidates.first())
        .map(|cand| cand.clean_name.clone())
        .unwrap_or_default()
}

/// The names one official channel goes by at the provider, as merge keys.
struct OfficialNames<'rules> {
    official: &'rules OfficialChannel,
    clean_name: String,
    /// Its own name first, then same-country aliases: names that certainly mean this channel.
    certain: Vec<String>,
    /// Halves of a shared channel (`Veronica / Disney Jr.`), tried only when no certain name matched.
    halves: Vec<String>,
    /// Aliases that stand in the list of another country.
    elsewhere: Vec<(String, String)>,
}

fn official_names<'rules>(
    country_code: &str,
    official: &'rules OfficialChannel,
    aliases: Option<&Vec<String>>,
) -> Option<OfficialNames<'rules>> {
    if official.id.is_empty() || official.id.contains(':') {
        return None;
    }
    let clean_name = clean_official_name(&official.name);
    let own_key = merge_key(&clean_name);
    if clean_name.is_empty() || own_key.is_empty() {
        return None;
    }
    let mut certain: Vec<String> = vec![own_key];
    let mut elsewhere: Vec<(String, String)> = Vec::new();
    for alias in aliases.into_iter().flatten() {
        let (list, name) = split_alias_list(alias)
            .map_or((None, alias.as_str()), |(list, name)| (Some(list), name));
        let alias_key = merge_key(&clean_official_name(name));
        if alias_key.is_empty() {
            continue;
        }
        match list {
            Some(other) if other != country_code => elsewhere.push((other, alias_key)),
            _ => {
                if !certain.contains(&alias_key) {
                    certain.push(alias_key);
                }
            }
        }
    }
    let mut halves: Vec<String> = Vec::new();
    if clean_name.contains(" / ") {
        for half in clean_name.split(" / ") {
            let half_key = merge_key(&clean_official_name(half));
            if !half_key.is_empty() && !certain.contains(&half_key) && !halves.contains(&half_key) {
                halves.push(half_key);
            }
        }
    }
    Some(OfficialNames {
        official,
        clean_name,
        certain,
        halves,
        elsewhere,
    })
}

fn apply_official_channels(
    working: &mut Vec<WorkingChannel>,
    countries: &BTreeMap<String, &CountryRules>,
) {
    if countries.is_empty() {
        return;
    }

    // Index existing merged channels by `(list, merge_key)`.
    let mut by_list_key: HashMap<(String, String), usize> = HashMap::with_capacity(working.len());
    for (idx, channel) in working.iter().enumerate() {
        by_list_key
            .entry((channel.list.clone(), channel.merge_key.clone()))
            .or_insert(idx);
    }

    // Two channels of the provider that are the same official one become one: the other goes into the first.
    let mut went_into: HashMap<usize, usize> = HashMap::new();
    let mut missing: Vec<(&str, OfficialNames<'_>)> = Vec::new();

    for (country_code, country_rules) in countries {
        let mut sorted_official: Vec<(usize, &OfficialChannel)> =
            country_rules.official.iter().enumerate().collect();
        sorted_official.sort_by(|(idx_one, one), (idx_two, other)| {
            let one_num = valid_channel_number(one.number);
            let other_num = valid_channel_number(other.number);
            one.is_hidden
                .cmp(&other.is_hidden)
                .then_with(|| one_num.is_none().cmp(&other_num.is_none()))
                .then_with(|| one_num.cmp(&other_num))
                .then_with(|| idx_one.cmp(idx_two))
        });

        let mut claimed: HashSet<usize> = HashSet::new();
        for (_, official) in sorted_official {
            let Some(names) = official_names(
                country_code,
                official,
                country_rules.aliases.get(&official.id),
            ) else {
                continue;
            };
            let mut found: Vec<usize> = Vec::new();
            for key in &names.certain {
                if let Some(&idx) = by_list_key.get(&(country_code.clone(), key.clone()))
                    && !claimed.contains(&idx)
                    && !found.contains(&idx)
                {
                    found.push(idx);
                }
            }
            // A half of a shared name only counts when no certain name matched, and stands alone.
            if found.is_empty() {
                for key in &names.halves {
                    if let Some(&idx) = by_list_key.get(&(country_code.clone(), key.clone()))
                        && !claimed.contains(&idx)
                    {
                        found.push(idx);
                        break;
                    }
                }
            }
            // A name somebody picked by hand goes before the ones that only the whole list has: its id stays as it was.
            let is_picked = |idx: &usize| {
                working
                    .get(*idx)
                    .is_some_and(|chan| chan.candidates.iter().any(|cand| cand.is_hand_picked))
            };
            let Some(main) = found
                .iter()
                .copied()
                .find(is_picked)
                .or_else(|| found.first().copied())
            else {
                missing.push((country_code, names));
                continue;
            };
            claimed.extend(found.iter().copied());
            let mut extra: Vec<SourceCandidate> = Vec::new();
            for &other in found.iter().filter(|&&idx| idx != main) {
                went_into.insert(other, main);
                if let Some(channel) = working.get_mut(other) {
                    extra.append(&mut channel.candidates);
                }
            }
            if let Some(channel) = working.get_mut(main) {
                take_official(channel, &names, extra);
            }
        }
    }

    // What a country has only in the list of another one (`IT:Rai 1`) is copied, not moved: it belongs to both.
    let mut borrowed: Vec<WorkingChannel> = Vec::new();
    let mut lent: HashSet<(&str, usize)> = HashSet::new();
    for (country_code, names) in &missing {
        let donor_idx = names.elsewhere.iter().find_map(|(other_list, key)| {
            let idx = *by_list_key.get(&(other_list.clone(), key.clone()))?;
            let idx = went_into.get(&idx).copied().unwrap_or(idx);
            (!lent.contains(&(*country_code, idx))).then_some(idx)
        });
        let Some(idx) = donor_idx else {
            continue;
        };
        let Some(donor) = working.get_mut(idx) else {
            continue;
        };
        lent.insert((country_code, idx));
        // Its own country has no guide and no picture for it: then those of this one do.
        if donor.official.is_none() {
            donor.official = Some(format!("{country_code}:{}", names.official.id));
        }
        borrowed.push(WorkingChannel {
            list: (*country_code).to_owned(),
            merge_key: names.certain.first().cloned().unwrap_or_default(),
            id: String::new(),
            own_name: names.clean_name.clone(),
            answers_to: names.certain.clone(),
            name: names.clean_name.clone(),
            kind: kind_from_official(names.official).unwrap_or(donor.kind),
            official: Some(names.official.id.clone()),
            official_number: valid_channel_number(names.official.number),
            is_adult: names.official.is_adult,
            logo: donor.logo.clone(),
            sources: donor.sources.clone(),
            first_order: donor.first_order,
            number: None,
            candidates: Vec::new(),
        });
    }

    let mut at: usize = 0;
    working.retain(|_| {
        let stays = !went_into.contains_key(&at);
        at += 1;
        stays
    });
    working.extend(borrowed);
}

fn take_official(
    channel: &mut WorkingChannel,
    names: &OfficialNames<'_>,
    extra: Vec<SourceCandidate>,
) {
    if !extra.is_empty() {
        channel.candidates.extend(extra);
        channel.candidates.sort_by(|one, other| {
            other
                .rank
                .cmp(&one.rank)
                .then_with(|| one.order.cmp(&other.order))
        });
        let (sources, logo) = sources_and_logo(&channel.candidates);
        channel.sources = sources;
        channel.logo = logo;
        channel.first_order = channel
            .candidates
            .iter()
            .map(|cand| cand.order)
            .min()
            .unwrap_or(channel.first_order);
    }
    for key in &names.certain {
        if !channel.answers_to.contains(key) {
            channel.answers_to.push(key.clone());
        }
    }
    channel.name.clone_from(&names.clean_name);
    channel.official = Some(names.official.id.clone());
    channel.official_number = valid_channel_number(names.official.number);
    channel.is_adult = names.official.is_adult;
    if let Some(kind) = kind_from_official(names.official) {
        channel.kind = kind;
    }
}

fn apply_name_kind_fallback(channel: &mut WorkingChannel) {
    if matches!(channel.kind, "general" | "nonstop") && says_radio(&channel.name) {
        channel.kind = "radio";
    } else if channel.kind == "general"
        && channel.official.is_none()
        && let Some(name_kind) = kind_from_name(&channel.name)
    {
        channel.kind = name_kind;
    }
}

fn split_alias_list(alias: &str) -> Option<(String, &str)> {
    let trimmed = alias.trim();
    let (prefix, rest) = trimmed.split_once(':')?;
    let pref_trim = prefix.trim();
    if pref_trim.len() == 2 && pref_trim.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        let rest_trim = rest.trim();
        if !rest_trim.is_empty() {
            return Some((normalize_list_code(pref_trim), rest_trim));
        }
    }
    None
}

fn fold_small_lists(
    working_regular: &mut Vec<WorkingChannel>,
    event_groups: &mut Vec<WorkingEvent>,
    countries: &BTreeMap<String, &CountryRules>,
) {
    let mut distinct_lists: HashSet<String> = HashSet::new();
    for channel in working_regular.iter() {
        distinct_lists.insert(channel.list.clone());
    }
    for event in event_groups.iter() {
        distinct_lists.insert(event.list.clone());
    }
    if distinct_lists.len() <= MANY_LISTS {
        return;
    }

    let mut counts: HashMap<String, usize> = HashMap::new();
    for channel in working_regular.iter() {
        if channel.kind != "radio" {
            *counts.entry(channel.list.clone()).or_insert(0) += 1;
        }
    }

    let mut small_lists: HashSet<String> = HashSet::new();
    for list in &distinct_lists {
        if list == REST || countries.contains_key(list) {
            continue;
        }
        let count = counts.get(list).copied().unwrap_or(0);
        if count < SMALL_LIST_MIN_CHANNELS {
            small_lists.insert(list.clone());
        }
    }
    if small_lists.is_empty() {
        return;
    }

    // Move regular channels from small lists into `ZZ`, merging collisions by `merge_key`.
    let mut kept: Vec<WorkingChannel> = Vec::with_capacity(working_regular.len());
    let mut rest_groups: Vec<RestBucket> = Vec::new();
    let mut rest_index: HashMap<String, usize> = HashMap::new();

    for channel in working_regular.drain(..) {
        if channel.list == REST || small_lists.contains(&channel.list) {
            if let Some(&idx) = rest_index.get(&channel.merge_key) {
                if let Some(group) = rest_groups.get_mut(idx) {
                    group.channels.push(channel);
                }
            } else {
                let idx = rest_groups.len();
                rest_index.insert(channel.merge_key.clone(), idx);
                rest_groups.push(RestBucket {
                    key: channel.merge_key.clone(),
                    channels: vec![channel],
                });
            }
        } else {
            kept.push(channel);
        }
    }

    for bucket in rest_groups {
        if let Some(merged) = merge_rest_bucket(bucket) {
            kept.push(merged);
        }
    }
    *working_regular = kept;

    // Move events from small lists into `ZZ`, merging collisions by `(merge_key, starts_at)`.
    let mut kept_events: Vec<WorkingEvent> = Vec::with_capacity(event_groups.len());
    let mut rest_event_index: HashMap<(String, i64), usize> = HashMap::new();
    let mut rest_events: Vec<WorkingEvent> = Vec::new();

    for mut event in event_groups.drain(..) {
        if event.list == REST || small_lists.contains(&event.list) {
            let ev_key = (event.merge_key.clone(), event.starts_at);
            if let Some(&idx) = rest_event_index.get(&ev_key) {
                if let Some(held_ev) = rest_events.get_mut(idx) {
                    held_ev.candidates.extend(event.candidates);
                }
            } else {
                let idx = rest_events.len();
                rest_event_index.insert(ev_key, idx);
                REST.clone_into(&mut event.list);
                rest_events.push(event);
            }
        } else {
            kept_events.push(event);
        }
    }
    kept_events.extend(rest_events);
    *event_groups = kept_events;
}

fn merge_rest_bucket(mut bucket: RestBucket) -> Option<WorkingChannel> {
    if bucket.channels.len() == 1 {
        let mut single = bucket.channels.pop()?;
        REST.clone_into(&mut single.list);
        apply_name_kind_fallback(&mut single);
        return (!single.sources.is_empty() && !single.name.trim().is_empty()).then_some(single);
    }

    let official_pos = bucket
        .channels
        .iter()
        .position(|chan| chan.official.is_some());
    let is_adult = bucket.channels.iter().any(|chan| chan.is_adult);
    let first_order = bucket
        .channels
        .iter()
        .map(|chan| chan.first_order)
        .min()
        .unwrap_or(usize::MAX);

    let mut all_candidates: Vec<SourceCandidate> = Vec::new();
    for chan in &mut bucket.channels {
        all_candidates.append(&mut chan.candidates);
    }
    all_candidates.sort_by(|one, other| {
        other
            .rank
            .cmp(&one.rank)
            .then_with(|| one.order.cmp(&other.order))
    });
    let (mut sources, mut logo) = sources_and_logo(&all_candidates);

    let mut answers_to: Vec<String> = Vec::new();
    let mut add_answers = |chan: &WorkingChannel| {
        for key in &chan.answers_to {
            if !key.is_empty() && !answers_to.contains(key) {
                answers_to.push(key.clone());
            }
        }
    };
    let mut add_media = |chan: &WorkingChannel| {
        if logo.is_none()
            && let Some(tag) = &chan.logo
        {
            logo = Some(tag.clone());
        }
        for src in &chan.sources {
            if sources.len() < MAX_SOURCES && !sources.contains(src) {
                sources.push(src.clone());
            }
        }
    };

    if let Some(winner) = official_pos.and_then(|pos| bucket.channels.get(pos)) {
        add_answers(winner);
        add_media(winner);
    }
    for (pos, chan) in bucket.channels.iter().enumerate() {
        if Some(pos) == official_pos {
            continue;
        }
        add_answers(chan);
        add_media(chan);
    }
    if !bucket.key.is_empty() && !answers_to.contains(&bucket.key) {
        answers_to.push(bucket.key.clone());
    }

    let (name, own_name, official, official_number, kind) =
        if let Some(winner) = official_pos.and_then(|pos| bucket.channels.get(pos)) {
            let kind = if is_adult { "other" } else { winner.kind };
            (
                winner.name.clone(),
                winner.own_name.clone(),
                winner.official.clone(),
                winner.official_number,
                kind,
            )
        } else {
            let display = {
                let chosen = choose_display_name(&all_candidates);
                if chosen.is_empty() {
                    bucket
                        .channels
                        .iter()
                        .find(|chan| !chan.name.trim().is_empty())
                        .map(|chan| chan.name.clone())
                        .unwrap_or_default()
                } else {
                    chosen
                }
            };
            let kind = if is_adult {
                "other"
            } else {
                all_candidates
                    .iter()
                    .find(|cand| cand.group_kind != "general")
                    .map(|cand| cand.group_kind)
                    .or_else(|| {
                        bucket
                            .channels
                            .iter()
                            .find(|chan| chan.kind != "general")
                            .map(|chan| chan.kind)
                    })
                    .unwrap_or("general")
            };
            (display.clone(), display, None, None, kind)
        };

    let mut merged = WorkingChannel {
        list: REST.to_owned(),
        merge_key: bucket.key,
        id: String::new(),
        own_name,
        answers_to,
        name,
        kind,
        official,
        official_number,
        is_adult,
        logo,
        sources,
        first_order,
        number: None,
        candidates: all_candidates,
    };
    apply_name_kind_fallback(&mut merged);
    (!merged.sources.is_empty() && !merged.name.trim().is_empty()).then_some(merged)
}

fn assign_regular_ids(working: &mut [WorkingChannel]) {
    // Plain canonical names claim `channel_id(list, name)` before `+` siblings (`Discovery` before
    // `Discovery+`), then provider order; official lists never change channel ids.
    let mut indices: Vec<usize> = (0..working.len()).collect();
    indices.sort_by(|&idx_one, &idx_two| {
        let key_one = working.get(idx_one).map(|chan| {
            let has_extra_mark = canonical(&chan.own_name) != chan.merge_key;
            (chan.list.as_str(), has_extra_mark, chan.first_order)
        });
        let key_two = working.get(idx_two).map(|chan| {
            let has_extra_mark = canonical(&chan.own_name) != chan.merge_key;
            (chan.list.as_str(), has_extra_mark, chan.first_order)
        });
        key_one.cmp(&key_two)
    });

    let mut seen: HashSet<String> = HashSet::with_capacity(working.len());
    for idx in indices {
        let Some(channel) = working.get_mut(idx) else {
            continue;
        };
        let base_id = channel_id(&channel.list, &channel.own_name);
        if seen.insert(base_id.clone()) {
            channel.id = base_id;
            continue;
        }
        let alt_id = channel_id(&channel.list, &channel.merge_key);
        if seen.insert(alt_id.clone()) {
            channel.id = alt_id;
            continue;
        }
        let mut suffix: usize = 2;
        loop {
            let fallback_id = channel_id(&channel.list, &format!("{}-{suffix}", channel.merge_key));
            if seen.insert(fallback_id.clone()) {
                channel.id = fallback_id;
                break;
            }
            suffix += 1;
        }
    }
}

fn kind_rank(kind: &str) -> usize {
    KINDS
        .iter()
        .position(|&entry| entry == kind)
        .unwrap_or(KINDS.len())
}

fn assign_numbers(
    working: &mut [WorkingChannel],
    countries: &BTreeMap<String, &CountryRules>,
    held: &HashMap<String, HeldNumber>,
) {
    let present_ids: HashSet<&str> = working.iter().map(|chan| chan.id.as_str()).collect();
    let mut reserved_missing_by_list: HashMap<&str, HashSet<u32>> = HashMap::new();
    for (held_id, entry) in held {
        if !present_ids.contains(held_id.as_str()) && is_valid_channel_number(entry.number) {
            reserved_missing_by_list
                .entry(entry.list.as_str())
                .or_default()
                .insert(entry.number);
        }
    }

    let mut indices_by_list: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (idx, channel) in working.iter().enumerate() {
        indices_by_list
            .entry(channel.list.clone())
            .or_default()
            .push(idx);
    }

    let empty_reserved: HashSet<u32> = HashSet::new();
    for (list, list_indices) in indices_by_list {
        let mut taken: HashSet<u32> = HashSet::new();
        let mut highest_fixed: Option<u32> = None;

        // Tier 1: hand-set `rules.numbers` (by name, same merge key).
        if let Some(country_rules) = countries.get(&list) {
            for (rule_name, num) in &country_rules.numbers {
                let num = *num;
                if !is_valid_channel_number(num) || taken.contains(&num) {
                    continue;
                }
                let wanted = [
                    merge_key(rule_name),
                    merge_key(&clean_official_name(rule_name)),
                ];
                let matched = list_indices.iter().copied().find(|&idx| {
                    working.get(idx).is_some_and(|chan| {
                        chan.number.is_none()
                            && wanted
                                .iter()
                                .any(|key| !key.is_empty() && chan.answers_to.contains(key))
                    })
                });
                if let Some(idx) = matched
                    && let Some(channel) = working.get_mut(idx)
                {
                    // Whoever numbers a channel by hand also says what it is called.
                    channel.name.clone_from(rule_name);
                    channel.number = Some(num);
                    taken.insert(num);
                    highest_fixed = Some(highest_fixed.map_or(num, |cur| cur.max(num)));
                }
            }
        }

        // Tier 2: official channel numbers.
        let mut official_indices: Vec<usize> = list_indices
            .iter()
            .copied()
            .filter(|&idx| {
                working.get(idx).is_some_and(|chan| {
                    chan.number.is_none() && valid_channel_number(chan.official_number).is_some()
                })
            })
            .collect();
        official_indices.sort_by(|&idx_one, &idx_two| {
            let key_of = |idx: usize| {
                working.get(idx).map(|chan| {
                    (
                        valid_channel_number(chan.official_number).unwrap_or(u32::MAX),
                        chan.first_order,
                    )
                })
            };
            key_of(idx_one).cmp(&key_of(idx_two))
        });
        for idx in official_indices {
            if let Some(channel) = working.get_mut(idx)
                && let Some(num) = valid_channel_number(channel.official_number)
                && !taken.contains(&num)
            {
                channel.number = Some(num);
                taken.insert(num);
                highest_fixed = Some(highest_fixed.map_or(num, |cur| cur.max(num)));
            }
        }

        // Tier 3: `held` numbers for present channels in this list when still free.
        let mut held_indices: Vec<usize> = list_indices
            .iter()
            .copied()
            .filter(|&idx| {
                working.get(idx).is_some_and(|chan| {
                    chan.number.is_none()
                        && held.get(&chan.id).is_some_and(|entry| {
                            entry.list == list && is_valid_channel_number(entry.number)
                        })
                })
            })
            .collect();
        held_indices.sort_by(|&idx_one, &idx_two| {
            let key_of = |idx: usize| {
                working
                    .get(idx)
                    .map(|chan| (kind_rank(chan.kind), chan.first_order))
            };
            key_of(idx_one).cmp(&key_of(idx_two))
        });
        for idx in held_indices {
            if let Some(channel) = working.get_mut(idx)
                && let Some(entry) = held.get(&channel.id)
                && entry.list == list
                && is_valid_channel_number(entry.number)
                && !taken.contains(&entry.number)
            {
                channel.number = Some(entry.number);
                taken.insert(entry.number);
            }
        }

        // Tier 4: new numbers from the next hundred above highest fixed (none: from 1),
        // ordered by `KINDS` (radio and nonstop last) and then provider order,
        // skipping taken numbers and numbers held for missing channels of this list.
        // Channels past `CHANNEL_NUMBER_MAX` stay without a number.
        let reserved_missing = reserved_missing_by_list
            .get(list.as_str())
            .unwrap_or(&empty_reserved);
        let mut next_num: Option<u32> = match highest_fixed {
            Some(high) => (high / 100)
                .checked_add(1)
                .and_then(|hundred| hundred.checked_mul(100))
                .filter(|&num| num <= CHANNEL_NUMBER_MAX),
            None => Some(1),
        };
        let mut remaining_indices: Vec<usize> = list_indices
            .iter()
            .copied()
            .filter(|&idx| working.get(idx).is_some_and(|chan| chan.number.is_none()))
            .collect();
        remaining_indices.sort_by(|&idx_one, &idx_two| {
            let key_of = |idx: usize| {
                working
                    .get(idx)
                    .map(|chan| (kind_rank(chan.kind), chan.first_order))
            };
            key_of(idx_one).cmp(&key_of(idx_two))
        });
        for idx in remaining_indices {
            while let Some(num) = next_num {
                if !taken.contains(&num) && !reserved_missing.contains(&num) {
                    break;
                }
                next_num = (num < CHANNEL_NUMBER_MAX).then_some(num + 1);
            }
            let Some(num) = next_num else {
                break;
            };
            if let Some(channel) = working.get_mut(idx) {
                channel.number = Some(num);
                taken.insert(num);
            }
            next_num = (num < CHANNEL_NUMBER_MAX).then_some(num + 1);
        }
    }
}

fn finalize_event_channel(mut event: WorkingEvent) -> (usize, Channel) {
    let first_order = event
        .candidates
        .iter()
        .map(|cand| cand.order)
        .min()
        .unwrap_or(usize::MAX);
    event.candidates.sort_by(|one, other| {
        other
            .rank
            .cmp(&one.rank)
            .then_with(|| one.order.cmp(&other.order))
    });

    let name = event
        .candidates
        .first()
        .map(|cand| cand.name.clone())
        .unwrap_or_default();
    let about = event.candidates.iter().find_map(|cand| cand.about.clone());
    let ends_at = event.candidates.iter().find_map(|cand| cand.ends_at);
    let mut sources: Vec<String> = Vec::with_capacity(event.candidates.len().min(MAX_SOURCES));
    let mut logo: Option<LogoTag> = None;
    for cand in &event.candidates {
        if logo.is_none()
            && let Some(tag) = &cand.logo_tag
        {
            logo = Some((cand.item_id.clone(), tag.clone()));
        }
        if sources.len() < MAX_SOURCES && !sources.contains(&cand.item_id) {
            sources.push(cand.item_id.clone());
        }
    }
    let id = channel_id(&event.list, &format!("{name} {}", event.starts_at));
    (
        first_order,
        Channel {
            id,
            list: event.list,
            number: None,
            name,
            kind: "events".to_owned(),
            official: None,
            is_adult: false,
            about,
            starts_at: Some(event.starts_at),
            ends_at,
            logo,
            sources,
        },
    )
}

/// The name without anything a provider may write another way tomorrow: letters and digits only, small.
fn canonical(name: &str) -> String {
    name.chars()
        .filter(|letter| letter.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether two names are the same one written another way.
pub(crate) fn is_same_name(one: &str, other: &str) -> bool {
    let key = merge_key(one);
    !key.is_empty() && key == merge_key(other)
}

pub fn channel_id(list: &str, name: &str) -> String {
    let country = if list == REST { "" } else { list };
    let input = format!("{country}|{}", canonical(name));
    format!("ch-{}", short_hex(&input, 8))
}
