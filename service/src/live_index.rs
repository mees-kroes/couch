//! In-memory Live TV index per household (`Arc`, swapped atomically on refresh, built once at start).
//!
//! Every page request (`GET /api/live`), playback (`POST /api/live/{id}/play`), `has_live_tv`,
//! saving, watching, `channel_names`, live picture lookup, and search read only this index.
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::{
    config::GuideClock,
    diary::ingest::clean_display_text,
    find::normalize_text,
    lineup::{APART, Channel, KINDS as LINEUP_KINDS, REST, official_home},
    live::{
        ChannelSearch, KINDS as LEGACY_KINDS, LIVE_SEARCH_MAX, LiveGuide, MergedChannel,
        NAME_CHARS_MAX, Programme, ProgrammeCard, ProgrammeText, canonical_name, logo_file,
        now_and_next_indices, now_and_next_refs,
    },
    tv_guides::{
        LivePictureTarget, OfficialChannelsSnapshot, OfficialEventsSnapshot, TvGuides,
        TvGuidesConfig,
    },
};

/// Maximum number of channels requested from AIOStreams' `/LiveTv/Programs` per household.
pub const AIO_GUIDE_CHANNELS_MAX: usize = 300;
/// Maximum own-country channels returned to legacy `GET /api/live` callers without `list`.
pub const LEGACY_CHANNELS_MAX: usize = 600;
/// Default page window size for `GET /api/live?list=...`.
pub const LIVE_WINDOW_DEFAULT: usize = 60;
/// Maximum page window size for `GET /api/live?list=...`.
pub const LIVE_WINDOW_MAX: usize = 120;
const SYNOPSIS_MIN_CHARS: usize = 4;
const FLAG_OWN_COUNTRY: u8 = 1;
const FLAG_HAS_OFFICIAL: u8 = 2;
const FLAG_HAS_AIO: u8 = 4;
const FLAG_HAS_ABOUT: u8 = 8;

/// What is persisted (gzipped JSON) in the `live_lineup` table per household.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredLiveLineup {
    pub rules: u32,
    #[serde(default)]
    pub clock: GuideClock,
    #[serde(default)]
    pub config_hash: String,
    #[serde(default)]
    pub official_hash: String,
    pub channels: Vec<Channel>,
    #[serde(default)]
    pub aio_programs: HashMap<String, Vec<Programme>>,
    pub channels_at: i64,
    pub guide_at: i64,
}

impl StoredLiveLineup {
    /// Converts a previous-version `live_tv` row so an upgraded service serves channels right away
    /// while the first background refresh builds the new `live_lineup`.
    pub fn from_legacy(guide: LiveGuide) -> Self {
        let channels = guide
            .channels
            .into_iter()
            .map(|channel| Channel {
                id: channel.id,
                list: channel.country.unwrap_or_else(|| REST.to_owned()),
                number: None,
                name: channel.name,
                kind: channel.kind,
                official: None,
                is_adult: false,
                about: None,
                starts_at: None,
                ends_at: None,
                logo: None,
                sources: channel.sources,
            })
            .collect();
        Self {
            rules: guide.rules,
            clock: guide.clock,
            config_hash: String::new(),
            official_hash: String::new(),
            channels,
            aio_programs: guide.programs,
            channels_at: guide.channels_at,
            guide_at: guide.guide_at,
        }
    }
}

/// One channel inside the household's in-memory index.
#[derive(Debug, Clone)]
pub struct IndexedChannel {
    pub id: String,
    pub list: String,
    pub number: Option<u32>,
    pub name: String,
    pub kind: &'static str,
    pub official: Option<String>,
    pub is_adult: bool,
    pub about: Option<String>,
    pub starts_at: Option<i64>,
    pub logo: Option<String>,
    pub picture: Option<LivePictureTarget>,
    pub sources: Vec<String>,
    has_aio_programs: bool,
}

/// Compact per-channel search metadata stored sequentially beside `search_text` so full-household
/// search scans one cache-friendly array without touching full channel records unless needed.
#[derive(Debug, Clone, Copy)]
struct SearchRow {
    list_idx: u16,
    kind_idx: u8,
    flags: u8,
    compact_start: u32,
    compact_end: u32,
    norm_start: u32,
    norm_end: u32,
    about_start: u32,
    about_end: u32,
}

#[derive(Clone, Copy)]
enum ListOfficialEvents<'snap> {
    NotConfigured,
    Configured(Option<&'snap HashMap<String, crate::tv_guides::OfficialChannelPrograms>>),
}

impl IndexedChannel {
    /// The country whose guide and pictures this channel uses, and its id there.
    fn official_home(&self) -> Option<(&str, &str)> {
        self.official
            .as_deref()
            .map(|official| official_home(&self.list, official))
    }
}

pub type KindIndices = (&'static str, Vec<usize>);
type ListKindBuckets = HashMap<&'static str, Vec<usize>>;

struct ManualCountryEntries {
    numbers: HashSet<u32>,
    names: HashSet<String>,
}

struct MineSelection {
    saved: Vec<String>,
    saved_set: HashSet<String>,
    indices: Vec<usize>,
}

struct SavedAndWatched {
    saved: Vec<String>,
    saved_set: HashSet<String>,
    most_watched: Vec<String>,
}

/// Pre-indexed lines for one country list (or `ZZ`).
#[derive(Debug, Clone)]
pub struct ListIndex {
    pub list: String,
    pub total_channels: usize,
    pub all_indices: Vec<usize>,
    pub by_kind: Vec<KindIndices>,
    by_number_all: HashMap<u32, usize>,
    by_number_radio: HashMap<u32, usize>,
    by_number_nonstop: HashMap<u32, usize>,
}

impl ListIndex {
    fn kind_indices(&self, kind: &str) -> &[usize] {
        self.by_kind
            .iter()
            .find(|(name, _)| *name == kind)
            .map_or(&[][..], |(_, indices)| indices.as_slice())
    }

    fn line_for_kind(&self, kind: &str) -> &[usize] {
        if kind == "all" {
            &self.all_indices
        } else {
            self.kind_indices(kind)
        }
    }

    /// Default kind for `kind=all`: `"all"` when ordinary channels exist, else the first kind
    /// present in the list (`events` only when nothing else is there).
    fn default_kind(&self) -> &'static str {
        if !self.all_indices.is_empty() {
            return "all";
        }
        self.by_kind
            .iter()
            .find(|(name, _)| *name != "events")
            .or_else(|| self.by_kind.first())
            .map_or("all", |(name, _)| *name)
    }
}

/// Window selection for `GET /api/live?list=...`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveWindow {
    From(usize),
    Channel(String),
    Number(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListSummary {
    pub list: String,
    pub channels: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KindSummary {
    pub kind: &'static str,
    pub channels: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FoundChannel {
    pub id: String,
    pub index: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LiveProgrammeCard {
    pub name: String,
    pub episode: Option<String>,
    pub start_at: i64,
    pub end_at: i64,
}

impl From<&Programme> for LiveProgrammeCard {
    fn from(program: &Programme) -> Self {
        Self {
            name: program.name.clone(),
            episode: program.episode.clone(),
            start_at: program.start_ms,
            end_at: program.end_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LiveChannelCard {
    pub id: String,
    pub number: Option<u32>,
    pub name: String,
    pub country: Option<String>,
    pub kind: &'static str,
    pub logo: Option<String>,
    pub picture: bool,
    pub sources: usize,
    pub is_saved: bool,
    pub now: Option<LiveProgrammeCard>,
    pub next: Option<LiveProgrammeCard>,
    pub starts_at: Option<i64>,
    pub about: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LiveListPage {
    /// What time it is here: a television's own clock can be an hour wrong, and what is on now
    /// depends on it.
    pub clock: i64,
    pub read_at: i64,
    pub is_old: bool,
    pub list: String,
    pub kind: &'static str,
    pub lists: Vec<ListSummary>,
    pub kinds: Vec<KindSummary>,
    pub saved: Vec<String>,
    pub total: usize,
    pub from: usize,
    pub found: Option<FoundChannel>,
    pub channels: Vec<LiveChannelCard>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LegacyChannelCard {
    pub id: String,
    pub number: Option<u32>,
    pub name: String,
    pub country: Option<String>,
    pub kind: String,
    pub logo: Option<String>,
    pub picture: bool,
    /// Number of merged streams behind this channel (`0..sources`).
    pub sources: usize,
    pub is_saved: bool,
    pub now: Option<ProgrammeCard>,
    pub next: Option<ProgrammeCard>,
    pub starts_at: Option<i64>,
    pub about: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LivePage {
    pub read_at: i64,
    pub is_old: bool,
    pub countries: Vec<String>,
    pub kinds: Vec<String>,
    pub saved: Vec<String>,
    pub most_watched: Vec<String>,
    pub channels: Vec<LegacyChannelCard>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum LiveAnswer {
    List(LiveListPage),
    Legacy(LivePage),
}

impl LiveAnswer {
    pub fn channel_count(&self) -> usize {
        match self {
            Self::List(page) => page.channels.len(),
            Self::Legacy(page) => page.channels.len(),
        }
    }
}

/// Immutable in-memory index of one household's Live TV channels and fallback programmes.
#[derive(Debug, Clone)]
pub struct HouseholdLiveIndex {
    pub rules: u32,
    pub clock: GuideClock,
    pub config_hash: String,
    pub official_hash: String,
    pub channels_at: i64,
    pub guide_at: i64,
    pub has_events: bool,
    pub own_country: String,
    pub channels: Vec<IndexedChannel>,
    by_id: HashMap<String, usize>,
    pub lists: Vec<ListIndex>,
    list_pos: HashMap<String, usize>,
    pub aio_programs: HashMap<String, Vec<Programme>>,
    aio_program_text: HashMap<String, Vec<ProgrammeText>>,
    search_text: String,
    search_rows: Vec<SearchRow>,
}

impl HouseholdLiveIndex {
    /// Builds an in-memory index from a persisted lineup and current official channel metadata.
    pub fn build(
        household: &str,
        own_country: &str,
        stored: StoredLiveLineup,
        tv_guides: &TvGuides,
        official_channels: &OfficialChannelsSnapshot,
    ) -> Self {
        let resolver = |country: &str, official_id: &str| {
            let record = official_channels.get(country, official_id);
            let official_adult = record.is_some_and(|entry| entry.is_adult);
            let picture = tv_guides.picture_target_from(official_channels, country, official_id);
            (official_adult, picture)
        };
        let mut index = Self::build_with_resolver(household, own_country, stored, resolver);
        index.wear_official_logos(official_channels);
        index
    }

    /// A provider's logos are often old, cut off or somebody else's. The official one goes before them.
    fn wear_official_logos(&mut self, official_channels: &OfficialChannelsSnapshot) {
        for channel in self.channels.iter_mut().filter(|channel| !channel.is_adult) {
            let official = channel
                .official
                .as_deref()
                .map(|official| official_home(&channel.list, official));
            // A match, a radio station or a series that repeats all day only shares its name by accident.
            let name = (!APART.contains(&channel.kind)).then_some(channel.name.as_str());
            if let Some(file) = official_channels.logo_file(official, name, &self.own_country) {
                channel.logo = Some(file);
            }
        }
    }

    /// Builds an index directly from hand-made `Channel`s and an explicit picture resolver (for tests and benchmarks).
    pub fn build_with_resolver(
        household: &str,
        own_country: &str,
        stored: StoredLiveLineup,
        mut resolve_official: impl FnMut(&str, &str) -> (bool, Option<LivePictureTarget>),
    ) -> Self {
        let mut channels = Vec::with_capacity(stored.channels.len());
        let mut search_rows = Vec::with_capacity(stored.channels.len());
        let mut search_text = String::with_capacity(stored.channels.len().saturating_mul(48));
        let mut by_id = HashMap::with_capacity(stored.channels.len());
        let mut has_events = false;

        let mut per_list_all: HashMap<String, Vec<usize>> = HashMap::new();
        let mut per_list_total: HashMap<String, usize> = HashMap::new();
        let mut per_list_kind: HashMap<String, ListKindBuckets> = HashMap::new();

        for raw in stored.channels {
            if by_id.contains_key(&raw.id) {
                continue;
            }
            let kind = canonical_kind(&raw.kind);
            if kind == "events" {
                has_events = true;
            }
            let (official_adult, picture) = match &raw.official {
                Some(official) => {
                    let (country, official_id) = official_home(&raw.list, official);
                    resolve_official(country, official_id)
                }
                None => (false, None),
            };
            let is_adult = raw.is_adult || official_adult;
            let picture = if is_adult { None } else { picture };

            let clean_name: String = clean_display_text(&raw.name)
                .trim()
                .chars()
                .take(NAME_CHARS_MAX)
                .collect();
            let name_norm = normalize_text(&clean_name);
            let name_compact = name_norm.replace(' ', "");
            let about = if kind == "events" {
                raw.about
                    .as_deref()
                    .map(|text| {
                        clean_display_text(text)
                            .trim()
                            .chars()
                            .take(NAME_CHARS_MAX)
                            .collect::<String>()
                    })
                    .filter(|text| !text.is_empty())
            } else {
                None
            };
            let about_norm = about.as_deref().map(normalize_text);
            let starts_at = if kind == "events" {
                raw.starts_at
            } else {
                None
            };
            let number = if kind == "events" { None } else { raw.number };
            let logo = raw
                .logo
                .as_ref()
                .filter(|(item_id, tag)| !item_id.is_empty() && !tag.is_empty())
                .map(|(item_id, tag)| logo_file(household, item_id, tag));

            let idx = channels.len();
            by_id.insert(raw.id.clone(), idx);

            *per_list_total.entry(raw.list.clone()).or_insert(0) += 1;
            if !APART.contains(&kind) {
                per_list_all.entry(raw.list.clone()).or_default().push(idx);
            }
            per_list_kind
                .entry(raw.list.clone())
                .or_default()
                .entry(kind)
                .or_default()
                .push(idx);

            let has_aio_programs = stored
                .aio_programs
                .get(&raw.id)
                .is_some_and(|list| !list.is_empty());
            let (compact_start, compact_end) = push_search_text(&mut search_text, &name_compact);
            let (norm_start, norm_end) = push_search_text(&mut search_text, &name_norm);
            let (about_start, about_end) = about_norm
                .as_deref()
                .map_or((0, 0), |text| push_search_text(&mut search_text, text));
            let mut flags: u8 = 0;
            if raw.list == own_country {
                flags |= FLAG_OWN_COUNTRY;
            }
            if !is_adult && kind != "events" && raw.official.is_some() {
                flags |= FLAG_HAS_OFFICIAL;
            }
            if !is_adult && kind != "events" && has_aio_programs {
                flags |= FLAG_HAS_AIO;
            }
            if about_norm.is_some() {
                flags |= FLAG_HAS_ABOUT;
            }
            let kind_idx = LINEUP_KINDS
                .iter()
                .position(|&known| known == kind)
                .and_then(|pos| u8::try_from(pos).ok())
                .unwrap_or(u8::MAX);
            search_rows.push(SearchRow {
                list_idx: u16::MAX,
                kind_idx,
                flags,
                compact_start,
                compact_end,
                norm_start,
                norm_end,
                about_start,
                about_end,
            });

            channels.push(IndexedChannel {
                id: raw.id,
                list: raw.list,
                number,
                name: clean_name,
                kind,
                official: raw.official,
                is_adult,
                about,
                starts_at,
                logo,
                picture,
                sources: raw.sources,
                has_aio_programs,
            });
        }

        let mut list_names: Vec<(String, usize)> = per_list_total.into_iter().collect();
        list_names.sort_by(|one, other| {
            let one_rank = list_sort_rank(&one.0, own_country);
            let other_rank = list_sort_rank(&other.0, own_country);
            one_rank
                .cmp(&other_rank)
                .then_with(|| other.1.cmp(&one.1))
                .then_with(|| one.0.cmp(&other.0))
        });

        let mut lists = Vec::with_capacity(list_names.len());
        let mut list_pos = HashMap::with_capacity(list_names.len());
        for (list_name, total_channels) in list_names {
            let all_indices = per_list_all.remove(&list_name).unwrap_or_default();
            let mut kind_map = per_list_kind.remove(&list_name).unwrap_or_default();
            let mut by_kind = Vec::new();
            for kind_name in LINEUP_KINDS {
                if let Some(indices) = kind_map.remove(kind_name)
                    && !indices.is_empty()
                {
                    by_kind.push((kind_name, indices));
                }
            }
            let mut by_number_all = HashMap::with_capacity(all_indices.len());
            for (pos, &ch_idx) in all_indices.iter().enumerate() {
                if let Some(num) = channels.get(ch_idx).and_then(|channel| channel.number) {
                    by_number_all.entry(num).or_insert(pos);
                }
            }
            let mut by_number_radio = HashMap::new();
            if let Some((_, radio_indices)) = by_kind.iter().find(|(name, _)| *name == "radio") {
                by_number_radio.reserve(radio_indices.len());
                for (pos, &ch_idx) in radio_indices.iter().enumerate() {
                    if let Some(num) = channels.get(ch_idx).and_then(|channel| channel.number) {
                        by_number_radio.entry(num).or_insert(pos);
                    }
                }
            }
            let mut by_number_nonstop = HashMap::new();
            if let Some((_, nonstop_indices)) = by_kind.iter().find(|(name, _)| *name == "nonstop")
            {
                by_number_nonstop.reserve(nonstop_indices.len());
                for (pos, &ch_idx) in nonstop_indices.iter().enumerate() {
                    if let Some(num) = channels.get(ch_idx).and_then(|channel| channel.number) {
                        by_number_nonstop.entry(num).or_insert(pos);
                    }
                }
            }
            let pos = lists.len();
            list_pos.insert(list_name.clone(), pos);
            lists.push(ListIndex {
                list: list_name,
                total_channels,
                all_indices,
                by_kind,
                by_number_all,
                by_number_radio,
                by_number_nonstop,
            });
        }

        for (channel, row) in channels.iter().zip(search_rows.iter_mut()) {
            if let Some(&pos) = list_pos.get(&channel.list)
                && let Ok(list_idx) = u16::try_from(pos)
            {
                row.list_idx = list_idx;
            }
        }

        let aio_program_text = stored
            .aio_programs
            .iter()
            .map(|(channel_id, list)| {
                let text = list.iter().map(ProgrammeText::from_programme).collect();
                (channel_id.clone(), text)
            })
            .collect();

        Self {
            rules: stored.rules,
            clock: stored.clock,
            config_hash: stored.config_hash,
            official_hash: stored.official_hash,
            channels_at: stored.channels_at,
            guide_at: stored.guide_at,
            has_events,
            own_country: own_country.to_owned(),
            channels,
            by_id,
            lists,
            list_pos,
            aio_programs: stored.aio_programs,
            aio_program_text,
            search_text,
            search_rows,
        }
    }

    pub fn has_channels(&self) -> bool {
        !self.channels.is_empty()
    }

    pub fn channel(&self, channel_id: &str) -> Option<&IndexedChannel> {
        let &idx = self.by_id.get(channel_id)?;
        self.channels.get(idx)
    }

    pub fn contains(&self, channel_id: &str) -> bool {
        self.by_id.contains_key(channel_id)
    }

    pub fn channel_names(&self) -> HashMap<String, String> {
        self.channels
            .iter()
            .map(|channel| (channel.id.clone(), channel.name.clone()))
            .collect()
    }

    /// Resolves the programme slice for `channel`: official country guide when configured and
    /// matched by `official`, otherwise AIOStreams fallback programmes. Adult channels and events
    /// never have programmes.
    pub fn programs_for<'idx>(
        &'idx self,
        channel: &IndexedChannel,
        official_events: &'idx OfficialEventsSnapshot,
        tv_guides: &TvGuidesConfig,
    ) -> &'idx [Programme] {
        if channel.is_adult || channel.kind == "events" {
            return &[];
        }
        if let Some((country, official_id)) = channel.official_home()
            && tv_guides.has_official_events(country)
        {
            return official_events.programs_for(country, official_id);
        }
        if !channel.has_aio_programs {
            return &[];
        }
        self.aio_programs
            .get(&channel.id)
            .map_or(&[][..], Vec::as_slice)
    }

    /// Selects up to `AIO_GUIDE_CHANNELS_MAX` (300) non-adult, non-event channels that do not use
    /// an official guide, prioritized:
    /// 1. saved and most watched across the household,
    /// 2. channels with a number set by hand in `COUCH_TV_GUIDES`,
    /// 3. channels in the household's own country by number,
    /// 4. any remaining channels if fewer than 300 were selected.
    pub fn select_aio_guide_channels(
        &self,
        saved_and_watched: &[String],
        tv_guides: &TvGuidesConfig,
    ) -> Vec<&IndexedChannel> {
        let is_eligible = |channel: &IndexedChannel| -> bool {
            let has_official = channel
                .official_home()
                .is_some_and(|(country, _)| tv_guides.has_official_events(country));
            !channel.is_adult
                && channel.kind != "events"
                && !channel.sources.is_empty()
                && !has_official
        };

        let mut picked: Vec<usize> = Vec::with_capacity(AIO_GUIDE_CHANNELS_MAX);
        let mut seen: HashSet<usize> = HashSet::with_capacity(AIO_GUIDE_CHANNELS_MAX);

        // Tier 1: saved and most watched.
        for channel_id in saved_and_watched {
            if picked.len() >= AIO_GUIDE_CHANNELS_MAX {
                break;
            }
            if let Some(&idx) = self.by_id.get(channel_id)
                && let Some(channel) = self.channels.get(idx)
                && is_eligible(channel)
                && seen.insert(idx)
            {
                picked.push(idx);
            }
        }

        if picked.len() < AIO_GUIDE_CHANNELS_MAX {
            // Tier 2: channels with a number set by hand.
            let manual_by_country: HashMap<&str, ManualCountryEntries> = tv_guides
                .countries
                .iter()
                .filter(|(_, cfg)| !cfg.numbers.is_empty())
                .map(|(country, cfg)| {
                    let numbers: HashSet<u32> = cfg.numbers.values().copied().collect();
                    let names: HashSet<String> = cfg
                        .numbers
                        .keys()
                        .map(|name| canonical_name(name))
                        .collect();
                    (country.as_str(), ManualCountryEntries { numbers, names })
                })
                .collect();

            if !manual_by_country.is_empty() {
                let mut manual: Vec<usize> = self
                    .channels
                    .iter()
                    .enumerate()
                    .filter(|(idx, channel)| {
                        !seen.contains(idx)
                            && is_eligible(channel)
                            && manual_by_country
                                .get(channel.list.as_str())
                                .is_some_and(|entries| {
                                    channel.number.is_some_and(|num| {
                                        entries.numbers.contains(&num) && channel.kind != "radio"
                                    }) || entries.names.contains(&canonical_name(&channel.name))
                                })
                    })
                    .map(|(idx, _)| idx)
                    .collect();
                manual.sort_by(|&one_idx, &other_idx| {
                    let key = |idx: usize| {
                        self.channels.get(idx).map(|channel| {
                            (
                                channel.list != self.own_country,
                                channel.number.unwrap_or(u32::MAX),
                                channel.id.as_str(),
                            )
                        })
                    };
                    key(one_idx).cmp(&key(other_idx))
                });
                for idx in manual {
                    if picked.len() >= AIO_GUIDE_CHANNELS_MAX {
                        break;
                    }
                    if seen.insert(idx) {
                        picked.push(idx);
                    }
                }
            }
        }

        if picked.len() < AIO_GUIDE_CHANNELS_MAX {
            // Tier 3: household's own country by number.
            let mut own: Vec<usize> = self
                .channels
                .iter()
                .enumerate()
                .filter(|(idx, channel)| {
                    !seen.contains(idx) && channel.list == self.own_country && is_eligible(channel)
                })
                .map(|(idx, _)| idx)
                .collect();
            own.sort_by(|&one_idx, &other_idx| {
                let key = |idx: usize| {
                    self.channels.get(idx).map(|channel| {
                        (
                            APART.contains(&channel.kind),
                            channel.number.unwrap_or(u32::MAX),
                            channel.id.as_str(),
                        )
                    })
                };
                key(one_idx).cmp(&key(other_idx))
            });
            for idx in own {
                if picked.len() >= AIO_GUIDE_CHANNELS_MAX {
                    break;
                }
                if seen.insert(idx) {
                    picked.push(idx);
                }
            }
        }

        if picked.len() < AIO_GUIDE_CHANNELS_MAX {
            // Tier 4: remaining countries if fewer than 300 were found.
            let mut rest: Vec<usize> = self
                .channels
                .iter()
                .enumerate()
                .filter(|(idx, channel)| !seen.contains(idx) && is_eligible(channel))
                .map(|(idx, _)| idx)
                .collect();
            rest.sort_by(|&one_idx, &other_idx| {
                let key = |idx: usize| {
                    self.channels.get(idx).map(|channel| {
                        (
                            channel.list.as_str(),
                            APART.contains(&channel.kind),
                            channel.number.unwrap_or(u32::MAX),
                            channel.id.as_str(),
                        )
                    })
                };
                key(one_idx).cmp(&key(other_idx))
            });
            for idx in rest {
                if picked.len() >= AIO_GUIDE_CHANNELS_MAX {
                    break;
                }
                if seen.insert(idx) {
                    picked.push(idx);
                }
            }
        }

        picked
            .into_iter()
            .filter_map(|idx| self.channels.get(idx))
            .collect()
    }

    /// Answers `GET /api/live?list=...` purely from memory.
    pub fn query_list(
        &self,
        requested_list: &str,
        requested_kind: &'static str,
        window: &LiveWindow,
        count: usize,
        saved_raw: &[String],
        most_watched_raw: &[String],
        official_events: &OfficialEventsSnapshot,
        tv_guides: &TvGuidesConfig,
        now_ms: i64,
        stale_ms: i64,
    ) -> LiveListPage {
        let MineSelection {
            saved,
            saved_set,
            indices: mine_indices,
        } = self.build_mine(saved_raw, most_watched_raw);
        let mut lists =
            Vec::with_capacity(self.lists.len() + usize::from(!mine_indices.is_empty()));
        if !mine_indices.is_empty() {
            lists.push(ListSummary {
                list: "mine".to_owned(),
                channels: mine_indices.len(),
            });
        }
        for list_idx in &self.lists {
            lists.push(ListSummary {
                list: list_idx.list.clone(),
                channels: list_idx.total_channels,
            });
        }

        if self.lists.is_empty() {
            return LiveListPage {
                clock: now_ms,
                read_at: 0,
                is_old: false,
                list: self.own_country.clone(),
                kind: "all",
                lists: Vec::new(),
                kinds: Vec::new(),
                saved: Vec::new(),
                total: 0,
                from: 0,
                found: None,
                channels: Vec::new(),
            };
        }

        let use_mine = requested_list == "mine" && !mine_indices.is_empty();
        if use_mine {
            let line = mine_indices.as_slice();
            let (from, found) = self.window_on_line(line, window, count);
            let slice = slice_window(line, from, count);
            let cards = slice
                .iter()
                .filter_map(|&idx| self.channels.get(idx))
                .map(|channel| {
                    self.make_live_card(channel, &saved_set, official_events, tv_guides, now_ms)
                })
                .collect();
            let read_at = self.read_at(official_events);
            let is_old = self.is_old_general(official_events, now_ms, stale_ms);
            return LiveListPage {
                clock: now_ms,
                read_at,
                is_old,
                list: "mine".to_owned(),
                kind: "all",
                lists,
                kinds: Vec::new(),
                saved,
                total: line.len(),
                from,
                found,
                channels: cards,
            };
        }

        let list_idx = self
            .list_pos
            .get(requested_list)
            .and_then(|&pos| self.lists.get(pos))
            .or_else(|| {
                self.list_pos
                    .get(&self.own_country)
                    .and_then(|&pos| self.lists.get(pos))
            })
            .or_else(|| self.lists.first());

        let Some(list_idx) = list_idx else {
            return LiveListPage {
                clock: now_ms,
                read_at: 0,
                is_old: false,
                list: self.own_country.clone(),
                kind: "all",
                lists,
                kinds: Vec::new(),
                saved,
                total: 0,
                from: 0,
                found: None,
                channels: Vec::new(),
            };
        };

        let mut kinds = Vec::with_capacity(list_idx.by_kind.len() + 1);
        if !list_idx.all_indices.is_empty() {
            kinds.push(KindSummary {
                kind: "all",
                channels: list_idx.all_indices.len(),
            });
        }
        for &(kind_name, ref indices) in &list_idx.by_kind {
            kinds.push(KindSummary {
                kind: kind_name,
                channels: indices.len(),
            });
        }

        let (resolved_kind, line, from, found) = match window {
            LiveWindow::Number(num) => {
                if let Some(&pos) = list_idx.by_number_all.get(num) {
                    let line = list_idx.all_indices.as_slice();
                    let found_id = line
                        .get(pos)
                        .and_then(|&idx| self.channels.get(idx))
                        .map(|channel| channel.id.clone());
                    let from = centered_from(pos, line.len(), count);
                    (
                        "all",
                        line,
                        from,
                        found_id.map(|id| FoundChannel { id, index: pos }),
                    )
                } else if let Some(&pos) = list_idx.by_number_radio.get(num) {
                    let line = list_idx.kind_indices("radio");
                    let found_id = line
                        .get(pos)
                        .and_then(|&idx| self.channels.get(idx))
                        .map(|channel| channel.id.clone());
                    let from = centered_from(pos, line.len(), count);
                    (
                        "radio",
                        line,
                        from,
                        found_id.map(|id| FoundChannel { id, index: pos }),
                    )
                } else if let Some(&pos) = list_idx.by_number_nonstop.get(num) {
                    let line = list_idx.kind_indices("nonstop");
                    let found_id = line
                        .get(pos)
                        .and_then(|&idx| self.channels.get(idx))
                        .map(|channel| channel.id.clone());
                    let from = centered_from(pos, line.len(), count);
                    (
                        "nonstop",
                        line,
                        from,
                        found_id.map(|id| FoundChannel { id, index: pos }),
                    )
                } else {
                    let fallback = list_idx.default_kind();
                    (fallback, list_idx.line_for_kind(fallback), 0, None)
                }
            }
            LiveWindow::From(_) | LiveWindow::Channel(_) => {
                let effective_kind = if requested_kind == "all" {
                    list_idx.default_kind()
                } else {
                    requested_kind
                };
                let line = list_idx.line_for_kind(effective_kind);
                let (from, found) = self.window_on_line(line, window, count);
                (effective_kind, line, from, found)
            }
        };

        let slice = slice_window(line, from, count);
        let cards = slice
            .iter()
            .filter_map(|&idx| self.channels.get(idx))
            .map(|channel| {
                self.make_live_card(channel, &saved_set, official_events, tv_guides, now_ms)
            })
            .collect();

        let read_at = self.read_at(official_events);
        let is_old =
            self.is_old_for_list(&list_idx.list, official_events, tv_guides, now_ms, stale_ms);

        LiveListPage {
            clock: now_ms,
            read_at,
            is_old,
            list: list_idx.list.clone(),
            kind: resolved_kind,
            lists,
            kinds,
            saved,
            total: line.len(),
            from,
            found,
            channels: cards,
        }
    }

    /// Answers `GET /api/live` without `list` (older pages): saved + most watched + at most 600
    /// of the own country (or requested `country`), only the 9 legacy kinds (no `radio`, `events`,
    /// `nonstop`).
    pub fn query_legacy(
        &self,
        country_filter: Option<&str>,
        kind_filter: Option<&str>,
        saved_raw: &[String],
        most_watched_raw: &[String],
        official_events: &OfficialEventsSnapshot,
        tv_guides: &TvGuidesConfig,
        now_ms: i64,
        stale_ms: i64,
    ) -> LivePage {
        let SavedAndWatched {
            saved,
            saved_set,
            most_watched,
        } = self.filter_saved_and_watched(saved_raw, most_watched_raw);
        let countries = self.legacy_countries();
        let kinds = self.legacy_kinds();

        let mut selected: Vec<usize> = Vec::new();
        let mut seen: HashSet<usize> = HashSet::new();

        let matches_legacy = |channel: &IndexedChannel| -> bool {
            !APART.contains(&channel.kind)
                && LEGACY_KINDS.contains(&channel.kind)
                && kind_filter.is_none_or(|wanted| channel.kind == wanted)
        };

        if let Some(wanted_country) = country_filter {
            if let Some(&pos) = self.list_pos.get(wanted_country)
                && let Some(list_idx) = self.lists.get(pos)
            {
                for &idx in &list_idx.all_indices {
                    if selected.len() >= LEGACY_CHANNELS_MAX {
                        break;
                    }
                    if let Some(channel) = self.channels.get(idx)
                        && matches_legacy(channel)
                        && seen.insert(idx)
                    {
                        selected.push(idx);
                    }
                }
            }
        } else {
            // Saved first, then most watched, then up to 600 of the own country (or first available list).
            for id in saved.iter().chain(most_watched.iter()) {
                if let Some(&idx) = self.by_id.get(id)
                    && let Some(channel) = self.channels.get(idx)
                    && matches_legacy(channel)
                    && seen.insert(idx)
                {
                    selected.push(idx);
                }
            }
            let own_list = self
                .list_pos
                .get(&self.own_country)
                .and_then(|&pos| self.lists.get(pos))
                .filter(|list_idx| !list_idx.all_indices.is_empty())
                .or_else(|| {
                    self.lists
                        .iter()
                        .find(|list_idx| !list_idx.all_indices.is_empty())
                });
            if let Some(list_idx) = own_list {
                let mut added_own = 0;
                for &idx in &list_idx.all_indices {
                    if added_own >= LEGACY_CHANNELS_MAX {
                        break;
                    }
                    if let Some(channel) = self.channels.get(idx)
                        && matches_legacy(channel)
                        && seen.insert(idx)
                    {
                        selected.push(idx);
                        added_own += 1;
                    }
                }
            }
        }

        let channels = selected
            .into_iter()
            .filter_map(|idx| self.channels.get(idx))
            .map(|channel| {
                self.make_legacy_card(channel, &saved_set, official_events, tv_guides, now_ms)
            })
            .collect();

        LivePage {
            read_at: self.read_at(official_events),
            is_old: self.is_old_general(official_events, now_ms, stale_ms),
            countries,
            kinds,
            saved,
            most_watched,
            channels,
        }
    }

    /// Searches across every channel in the household (including `radio`, `events`, `nonstop`, and
    /// `about`), returning at most 12 best matches with the own country first on ties.
    pub fn search(
        &self,
        search: &ChannelSearch,
        country_filter: Option<&str>,
        kind_filter: Option<&str>,
        saved_raw: &[String],
        most_watched_raw: &[String],
        official_events: &OfficialEventsSnapshot,
        tv_guides: &TvGuidesConfig,
        now_ms: i64,
        stale_ms: i64,
    ) -> LivePage {
        let SavedAndWatched {
            saved,
            saved_set,
            most_watched,
        } = self.filter_saved_and_watched(saved_raw, most_watched_raw);
        let countries = self.legacy_countries();
        let kinds = self.legacy_kinds();

        let mut hits: Vec<(u8, bool, usize)> = Vec::new();
        let joined = search.joined();
        if !joined.is_empty() {
            let wanted_list_idx = match country_filter {
                Some(wanted) => {
                    let Some(&pos) = self.list_pos.get(wanted) else {
                        return LivePage {
                            read_at: self.read_at(official_events),
                            is_old: self.is_old_general(official_events, now_ms, stale_ms),
                            countries,
                            kinds,
                            saved,
                            most_watched,
                            channels: Vec::new(),
                        };
                    };
                    u16::try_from(pos).ok()
                }
                None => None,
            };
            let wanted_kind_idx = match kind_filter {
                Some(wanted) => {
                    let Some(pos) = LINEUP_KINDS.iter().position(|&known| known == wanted) else {
                        return LivePage {
                            read_at: self.read_at(official_events),
                            is_old: self.is_old_general(official_events, now_ms, stale_ms),
                            countries,
                            kinds,
                            saved,
                            most_watched,
                            channels: Vec::new(),
                        };
                    };
                    u8::try_from(pos).ok()
                }
                None => None,
            };
            let official_by_list: Vec<ListOfficialEvents<'_>> = self
                .lists
                .iter()
                .map(|list_idx| {
                    if tv_guides.has_official_events(&list_idx.list) {
                        ListOfficialEvents::Configured(official_events.programs.get(&list_idx.list))
                    } else {
                        ListOfficialEvents::NotConfigured
                    }
                })
                .collect();
            let allow_synopsis = joined.chars().count() >= SYNOPSIS_MIN_CHARS;
            for (idx, row) in self.search_rows.iter().enumerate() {
                if let Some(wanted) = wanted_list_idx
                    && row.list_idx != wanted
                {
                    continue;
                }
                if let Some(wanted) = wanted_kind_idx
                    && row.kind_idx != wanted
                {
                    continue;
                }
                if let Some(rank) = self.rank_row(
                    idx,
                    row,
                    search,
                    allow_synopsis,
                    &official_by_list,
                    official_events,
                    tv_guides,
                    now_ms,
                ) {
                    hits.push((rank, (row.flags & FLAG_OWN_COUNTRY) == 0, idx));
                }
            }
            hits.sort_unstable();
            hits.truncate(LIVE_SEARCH_MAX);
        }

        let channels = hits
            .into_iter()
            .filter_map(|(_, _, idx)| self.channels.get(idx))
            .map(|channel| {
                self.make_legacy_card(channel, &saved_set, official_events, tv_guides, now_ms)
            })
            .collect();

        LivePage {
            read_at: self.read_at(official_events),
            is_old: self.is_old_general(official_events, now_ms, stale_ms),
            countries,
            kinds,
            saved,
            most_watched,
            channels,
        }
    }

    /// Synthesizes a legacy `LiveGuide` view from memory (zero SQLite read).
    pub fn to_legacy_guide(
        &self,
        official_events: &OfficialEventsSnapshot,
        tv_guides: &TvGuidesConfig,
    ) -> LiveGuide {
        let mut channels = Vec::with_capacity(self.channels.len());
        let mut programs = HashMap::new();
        for channel in &self.channels {
            channels.push(MergedChannel {
                id: channel.id.clone(),
                name: channel.name.clone(),
                country: card_country(&channel.list),
                kind: channel.kind.to_owned(),
                logo: channel.logo.clone(),
                sources: channel.sources.clone(),
            });
            let list = self.programs_for(channel, official_events, tv_guides);
            if !list.is_empty() {
                programs.insert(channel.id.clone(), list.to_vec());
            }
        }
        LiveGuide {
            rules: self.rules,
            clock: self.clock,
            channels,
            programs,
            channels_at: self.channels_at,
            guide_at: self.guide_at,
        }
    }

    fn search_slice(&self, start: u32, end: u32) -> &str {
        let from = usize::try_from(start).unwrap_or(0);
        let to = usize::try_from(end).unwrap_or(from);
        self.search_text.get(from..to).unwrap_or("")
    }

    fn rank_row(
        &self,
        idx: usize,
        row: &SearchRow,
        search: &ChannelSearch,
        allow_synopsis: bool,
        official_by_list: &[ListOfficialEvents<'_>],
        official_events: &OfficialEventsSnapshot,
        tv_guides: &TvGuidesConfig,
        now_ms: i64,
    ) -> Option<u8> {
        if self
            .search_slice(row.compact_start, row.compact_end)
            .starts_with(search.joined())
        {
            return Some(0);
        }
        if search.begins_words(self.search_slice(row.norm_start, row.norm_end)) {
            return Some(1);
        }
        if (row.flags & FLAG_HAS_ABOUT) != 0
            && search.begins_words(self.search_slice(row.about_start, row.about_end))
        {
            return Some(2);
        }
        if (row.flags & (FLAG_HAS_OFFICIAL | FLAG_HAS_AIO)) == 0 {
            return None;
        }
        let channel = self.channels.get(idx)?;
        let (programs, texts) =
            self.programs_and_text_fast(channel, row, official_by_list, official_events, tv_guides);
        if programs.is_empty() {
            return None;
        }
        let (current_idx, next_idx) = now_and_next_indices(programs, now_ms);
        let current = current_idx.and_then(|pos| texts.get(pos));
        let next = next_idx.and_then(|pos| texts.get(pos));
        if current.is_some_and(|prog| {
            search.begins_words(&prog.name_norm)
                || prog
                    .episode_norm
                    .as_deref()
                    .is_some_and(|episode| search.begins_words(episode))
        }) {
            return Some(2);
        }
        if next.is_some_and(|prog| {
            search.begins_words(&prog.name_norm)
                || prog
                    .episode_norm
                    .as_deref()
                    .is_some_and(|episode| search.begins_words(episode))
        }) {
            return Some(3);
        }
        if allow_synopsis
            && current
                .and_then(|prog| prog.synopsis_norm.as_deref())
                .is_some_and(|synopsis| search.has_whole_words(synopsis))
        {
            return Some(4);
        }
        None
    }

    fn programs_and_text_fast<'idx>(
        &'idx self,
        channel: &IndexedChannel,
        row: &SearchRow,
        official_by_list: &[ListOfficialEvents<'idx>],
        official_events: &'idx OfficialEventsSnapshot,
        tv_guides: &TvGuidesConfig,
    ) -> (&'idx [Programme], &'idx [ProgrammeText]) {
        if (row.flags & FLAG_HAS_OFFICIAL) != 0
            && let Some(official) = channel.official.as_deref()
        {
            if !official.contains(':')
                && let Some(&list_events) = official_by_list.get(usize::from(row.list_idx))
            {
                match list_events {
                    ListOfficialEvents::Configured(Some(by_id)) => {
                        return by_id.get(official).map_or((&[][..], &[][..]), |entry| {
                            (entry.items.as_slice(), entry.text.as_slice())
                        });
                    }
                    ListOfficialEvents::Configured(None) => return (&[], &[]),
                    ListOfficialEvents::NotConfigured => {}
                }
            } else {
                let (country, official_id) = official_home(&channel.list, official);
                if tv_guides.has_official_events(country) {
                    return official_events.programs_and_text_for(country, official_id);
                }
            }
        }
        if (row.flags & FLAG_HAS_AIO) == 0 {
            return (&[], &[]);
        }
        let programs = self
            .aio_programs
            .get(&channel.id)
            .map_or(&[][..], Vec::as_slice);
        let text = self
            .aio_program_text
            .get(&channel.id)
            .map_or(&[][..], Vec::as_slice);
        (programs, text)
    }

    fn build_mine(&self, saved_raw: &[String], most_watched_raw: &[String]) -> MineSelection {
        let mut saved = Vec::new();
        let mut saved_set = HashSet::new();
        let mut indices = Vec::new();
        let mut seen_mine = HashSet::new();

        for id in saved_raw {
            if let Some(&idx) = self.by_id.get(id) {
                saved.push(id.clone());
                saved_set.insert(id.clone());
                if seen_mine.insert(idx) {
                    indices.push(idx);
                }
            }
        }
        for id in most_watched_raw {
            if let Some(&idx) = self.by_id.get(id)
                && seen_mine.insert(idx)
            {
                indices.push(idx);
            }
        }
        MineSelection {
            saved,
            saved_set,
            indices,
        }
    }

    fn filter_saved_and_watched(
        &self,
        saved_raw: &[String],
        most_watched_raw: &[String],
    ) -> SavedAndWatched {
        let saved: Vec<String> = saved_raw
            .iter()
            .filter(|id| self.by_id.contains_key(*id))
            .cloned()
            .collect();
        let saved_set: HashSet<String> = saved.iter().cloned().collect();
        let most_watched: Vec<String> = most_watched_raw
            .iter()
            .filter(|id| self.by_id.contains_key(*id))
            .cloned()
            .collect();
        SavedAndWatched {
            saved,
            saved_set,
            most_watched,
        }
    }

    fn window_on_line(
        &self,
        line: &[usize],
        window: &LiveWindow,
        count: usize,
    ) -> (usize, Option<FoundChannel>) {
        match window {
            LiveWindow::From(start) => (*start, None),
            LiveWindow::Channel(target_id) => {
                let pos = self
                    .by_id
                    .get(target_id)
                    .and_then(|&target_idx| line.iter().position(|&idx| idx == target_idx));
                match pos {
                    Some(index) => (
                        centered_from(index, line.len(), count),
                        Some(FoundChannel {
                            id: target_id.clone(),
                            index,
                        }),
                    ),
                    None => (0, None),
                }
            }
            LiveWindow::Number(num) => {
                let pos = line.iter().position(|&idx| {
                    self.channels
                        .get(idx)
                        .is_some_and(|channel| channel.number == Some(*num))
                });
                match pos {
                    Some(index) => {
                        let id = line
                            .get(index)
                            .and_then(|&idx| self.channels.get(idx))
                            .map(|channel| channel.id.clone());
                        (
                            centered_from(index, line.len(), count),
                            id.map(|id| FoundChannel { id, index }),
                        )
                    }
                    None => (0, None),
                }
            }
        }
    }

    fn make_live_card(
        &self,
        channel: &IndexedChannel,
        saved_set: &HashSet<String>,
        official_events: &OfficialEventsSnapshot,
        tv_guides: &TvGuidesConfig,
        now_ms: i64,
    ) -> LiveChannelCard {
        let programs = self.programs_for(channel, official_events, tv_guides);
        let (current, next) = now_and_next_refs(programs, now_ms);
        LiveChannelCard {
            id: channel.id.clone(),
            number: channel.number,
            name: channel.name.clone(),
            country: card_country(&channel.list),
            kind: channel.kind,
            logo: channel.logo.clone(),
            picture: channel.picture.is_some(),
            sources: channel.sources.len(),
            is_saved: saved_set.contains(&channel.id),
            now: current.map(LiveProgrammeCard::from),
            next: next.map(LiveProgrammeCard::from),
            starts_at: channel.starts_at,
            about: channel.about.clone(),
        }
    }

    fn make_legacy_card(
        &self,
        channel: &IndexedChannel,
        saved_set: &HashSet<String>,
        official_events: &OfficialEventsSnapshot,
        tv_guides: &TvGuidesConfig,
        now_ms: i64,
    ) -> LegacyChannelCard {
        let programs = self.programs_for(channel, official_events, tv_guides);
        let (current, next) = now_and_next_refs(programs, now_ms);
        LegacyChannelCard {
            id: channel.id.clone(),
            number: channel.number,
            name: channel.name.clone(),
            country: card_country(&channel.list),
            kind: channel.kind.to_owned(),
            logo: channel.logo.clone(),
            picture: channel.picture.is_some(),
            sources: channel.sources.len(),
            is_saved: saved_set.contains(&channel.id),
            now: current.map(ProgrammeCard::from),
            next: next.map(ProgrammeCard::from),
            starts_at: channel.starts_at,
            about: channel.about.clone(),
        }
    }

    fn legacy_countries(&self) -> Vec<String> {
        let mut found: Vec<String> = self
            .lists
            .iter()
            .filter(|list_idx| list_idx.list != REST && !list_idx.all_indices.is_empty())
            .map(|list_idx| list_idx.list.clone())
            .collect();
        found.sort_by(|one, other| {
            let one_other = one != &self.own_country;
            let other_other = other != &self.own_country;
            one_other.cmp(&other_other).then_with(|| one.cmp(other))
        });
        found
    }

    fn legacy_kinds(&self) -> Vec<String> {
        let mut present: HashSet<&str> = HashSet::new();
        for list_idx in &self.lists {
            for &(kind_name, _) in &list_idx.by_kind {
                if !APART.contains(&kind_name) {
                    present.insert(kind_name);
                }
            }
        }
        LEGACY_KINDS
            .into_iter()
            .filter(|kind| present.contains(kind))
            .map(ToOwned::to_owned)
            .collect()
    }

    fn read_at(&self, official_events: &OfficialEventsSnapshot) -> i64 {
        self.channels_at
            .max(self.guide_at)
            .max(official_events.latest_read_at())
            .max(official_events.latest_checked_at())
    }

    fn is_old_general(
        &self,
        official_events: &OfficialEventsSnapshot,
        now_ms: i64,
        stale_ms: i64,
    ) -> bool {
        if self.channels.is_empty() {
            return false;
        }
        let latest = self.guide_at.max(official_events.latest_checked_at());
        now_ms.saturating_sub(latest) > stale_ms
    }

    fn is_old_for_list(
        &self,
        list: &str,
        official_events: &OfficialEventsSnapshot,
        tv_guides: &TvGuidesConfig,
        now_ms: i64,
        stale_ms: i64,
    ) -> bool {
        if self.channels.is_empty() {
            return false;
        }
        if tv_guides.has_official_events(list) {
            let checked = official_events.checked_at.get(list).copied().unwrap_or(0);
            now_ms.saturating_sub(checked) > stale_ms
        } else {
            now_ms.saturating_sub(self.guide_at) > stale_ms
        }
    }
}

fn push_search_text(buf: &mut String, text: &str) -> (u32, u32) {
    let start = u32::try_from(buf.len()).unwrap_or(u32::MAX);
    buf.push_str(text);
    let end = u32::try_from(buf.len()).unwrap_or(u32::MAX);
    (start, end)
}

fn canonical_kind(raw: &str) -> &'static str {
    LINEUP_KINDS
        .into_iter()
        .find(|&known| known == raw)
        .unwrap_or("other")
}

/// Validates a `kind` query value for `GET /api/live?list=...` (`"all"` or any of `lineup::KINDS`).
pub fn parse_list_kind(raw: &str) -> Option<&'static str> {
    if raw == "all" {
        return Some("all");
    }
    LINEUP_KINDS.into_iter().find(|&known| known == raw)
}

fn list_sort_rank(list: &str, own_country: &str) -> u8 {
    if list == own_country {
        0
    } else if list == REST {
        2
    } else {
        1
    }
}

fn card_country(list: &str) -> Option<String> {
    (list != REST).then(|| list.to_owned())
}

fn centered_from(pos: usize, total: usize, count: usize) -> usize {
    let max_from = total.saturating_sub(count);
    pos.saturating_sub(count / 2).min(max_from)
}

fn slice_window(line: &[usize], from: usize, count: usize) -> &[usize] {
    let end = line.len().min(from.saturating_add(count));
    line.get(from..end).unwrap_or(&[])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::LIVE_RULES;

    fn make_channel(id: &str, list: &str, number: Option<u32>, name: &str, kind: &str) -> Channel {
        Channel {
            id: id.to_owned(),
            list: list.to_owned(),
            number,
            name: name.to_owned(),
            kind: kind.to_owned(),
            official: None,
            is_adult: false,
            about: None,
            starts_at: None,
            ends_at: None,
            logo: None,
            sources: vec![format!("src-{id}")],
        }
    }

    #[test]
    fn windows_at_both_ends_and_radio_number_lookup_work() {
        let mut channels = Vec::new();
        for num in 1..=100_u32 {
            channels.push(make_channel(
                &format!("ch-{num:016x}"),
                "NL",
                Some(num),
                &format!("Channel {num}"),
                "general",
            ));
        }
        channels.push(make_channel(
            "ch-0000000000000801",
            "NL",
            Some(801),
            "Radio One",
            "radio",
        ));
        let mut event = make_channel(
            "ch-0000000000000901",
            "NL",
            None,
            "Team A - Team B",
            "events",
        );
        event.about = Some("Premier Cup".to_owned());
        event.starts_at = Some(2_000_000);
        channels.push(event);

        let stored = StoredLiveLineup {
            rules: LIVE_RULES,
            clock: GuideClock::Utc,
            config_hash: String::new(),
            official_hash: String::new(),
            channels,
            aio_programs: HashMap::new(),
            channels_at: 1000,
            guide_at: 1000,
        };
        let index =
            HouseholdLiveIndex::build_with_resolver("home", "NL", stored, |_, _| (false, None));
        let empty_events = OfficialEventsSnapshot::default();
        let cfg = TvGuidesConfig::default();

        // Near start: `at` index 2 keeps `from = 0`.
        let start_page = index.query_list(
            "NL",
            "all",
            &LiveWindow::Channel("ch-0000000000000003".to_owned()),
            20,
            &[],
            &[],
            &empty_events,
            &cfg,
            1000,
            3_600_000,
        );
        assert_eq!(start_page.from, 0);
        assert_eq!(start_page.channels.len(), 20);
        assert_eq!(
            start_page.found,
            Some(FoundChannel {
                id: "ch-0000000000000003".to_owned(),
                index: 2
            })
        );

        // Near end: `at` index 98 clamps `from` to 80 (`100 - 20`).
        let end_page = index.query_list(
            "NL",
            "all",
            &LiveWindow::Channel("ch-0000000000000063".to_owned()),
            20,
            &[],
            &[],
            &empty_events,
            &cfg,
            1000,
            3_600_000,
        );
        assert_eq!(end_page.from, 80);
        assert_eq!(end_page.channels.len(), 20);
        assert_eq!(end_page.found.as_ref().unwrap().index, 98);

        // Radio channel found via `number=801` switches response `kind` to `"radio"`.
        let radio = index.query_list(
            "NL",
            "all",
            &LiveWindow::Number(801),
            20,
            &[],
            &[],
            &empty_events,
            &cfg,
            1000,
            3_600_000,
        );
        assert_eq!(radio.kind, "radio");
        assert_eq!(radio.channels.len(), 1);
        assert_eq!(radio.channels[0].name, "Radio One");
        assert_eq!(radio.found.as_ref().unwrap().index, 0);

        // `lists` shows total (102), `kinds[0]` (`all`) excludes radio & events (100).
        assert_eq!(radio.lists[0].channels, 102);
        assert_eq!(radio.kinds[0].kind, "all");
        assert_eq!(radio.kinds[0].channels, 100);
    }

    #[test]
    fn nonstop_number_lookup_and_lists_without_ordinary_channels() {
        let mut event_one = make_channel("ch-0000000000001001", "XX", None, "Match One", "events");
        event_one.starts_at = Some(2_000_000);
        let mut event_two = make_channel("ch-0000000000001002", "YY", None, "Match Two", "events");
        event_two.starts_at = Some(2_000_000);

        let channels = vec![
            // NL has ordinary (#1), radio (#801), and nonstop (#901).
            make_channel("ch-0000000000000001", "NL", Some(1), "Main One", "general"),
            make_channel("ch-0000000000000801", "NL", Some(801), "Radio One", "radio"),
            make_channel(
                "ch-0000000000000901",
                "NL",
                Some(901),
                "Loop Comedy",
                "nonstop",
            ),
            // XX has events + nonstop (no ordinary, no radio): kind=all must pick nonstop, not events.
            event_one,
            make_channel(
                "ch-0000000000001003",
                "XX",
                Some(5),
                "Always Movies",
                "nonstop",
            ),
            // YY has events only: kind=all picks events.
            event_two,
            // RR has radio + events + nonstop: kind=all picks radio.
            make_channel("ch-0000000000002001", "RR", Some(1), "FM One", "radio"),
            make_channel("ch-0000000000002002", "RR", Some(2), "Loop Two", "nonstop"),
        ];
        let stored = StoredLiveLineup {
            rules: LIVE_RULES,
            clock: GuideClock::Utc,
            config_hash: String::new(),
            official_hash: String::new(),
            channels,
            aio_programs: HashMap::new(),
            channels_at: 1000,
            guide_at: 1000,
        };
        let index =
            HouseholdLiveIndex::build_with_resolver("home", "NL", stored, |_, _| (false, None));
        let empty_events = OfficialEventsSnapshot::default();
        let cfg = TvGuidesConfig::default();

        // Typing a nonstop channel number finds it with kind="nonstop".
        let nonstop = index.query_list(
            "NL",
            "all",
            &LiveWindow::Number(901),
            20,
            &[],
            &[],
            &empty_events,
            &cfg,
            1000,
            3_600_000,
        );
        assert_eq!(nonstop.kind, "nonstop");
        assert_eq!(nonstop.channels.len(), 1);
        assert_eq!(nonstop.channels[0].name, "Loop Comedy");
        assert_eq!(nonstop.found.as_ref().unwrap().id, "ch-0000000000000901");

        // XX (events + nonstop, no ordinary): kind=all answers with nonstop, not events.
        let xx_page = index.query_list(
            "XX",
            "all",
            &LiveWindow::From(0),
            20,
            &[],
            &[],
            &empty_events,
            &cfg,
            1000,
            3_600_000,
        );
        assert_eq!(xx_page.kind, "nonstop");
        assert_eq!(xx_page.channels.len(), 1);
        assert_eq!(xx_page.channels[0].name, "Always Movies");

        // YY (events only): kind=all answers with events.
        let yy_page = index.query_list(
            "YY",
            "all",
            &LiveWindow::From(0),
            20,
            &[],
            &[],
            &empty_events,
            &cfg,
            1000,
            3_600_000,
        );
        assert_eq!(yy_page.kind, "events");
        assert_eq!(yy_page.channels.len(), 1);
        assert_eq!(yy_page.channels[0].name, "Match Two");

        // RR (radio + nonstop): kind=all answers with radio.
        let rr_page = index.query_list(
            "RR",
            "all",
            &LiveWindow::From(0),
            20,
            &[],
            &[],
            &empty_events,
            &cfg,
            1000,
            3_600_000,
        );
        assert_eq!(rr_page.kind, "radio");
        assert_eq!(rr_page.channels[0].name, "FM One");
    }

    #[test]
    fn search_ranks_channels_about_official_and_aio_programmes_in_exact_order() {
        let now_ms = 1_798_515_000_000_i64;
        let mut off_nl = make_channel("ch-0000000000000001", "NL", Some(1), "NPO 1", "general");
        off_nl.official = Some("NL_1".to_owned());
        let mut off_be = make_channel("ch-0000000000000002", "BE", Some(1), "Een", "general");
        off_be.official = Some("BE_1".to_owned());
        let aio_nl = make_channel("ch-0000000000000003", "NL", Some(2), "Local TV", "general");
        let mut ev_nl = make_channel("ch-0000000000000004", "NL", None, "Big Match", "events");
        ev_nl.about = Some("Alpine Cup".to_owned());
        ev_nl.starts_at = Some(now_ms + 3_600_000);

        let mut aio_programs = HashMap::new();
        aio_programs.insert(
            "ch-0000000000000003".to_owned(),
            vec![
                Programme {
                    name: "Evening Chat".to_owned(),
                    episode: None,
                    synopsis: Some("Discussing alpine weather patterns tonight.".to_owned()),
                    start_ms: now_ms - 600_000,
                    end_ms: now_ms + 600_000,
                },
                Programme {
                    name: "Alpine Late".to_owned(),
                    episode: None,
                    synopsis: None,
                    start_ms: now_ms + 600_000,
                    end_ms: now_ms + 1_800_000,
                },
            ],
        );

        let stored = StoredLiveLineup {
            rules: LIVE_RULES,
            clock: GuideClock::Utc,
            config_hash: String::new(),
            official_hash: String::new(),
            channels: vec![off_be, off_nl, aio_nl, ev_nl],
            aio_programs,
            channels_at: now_ms,
            guide_at: now_ms,
        };
        let index =
            HouseholdLiveIndex::build_with_resolver("home", "NL", stored, |_, _| (false, None));

        let mut official_by_country = HashMap::new();
        official_by_country.insert(
            "NL".to_owned(),
            HashMap::from([(
                "NL_1".to_owned(),
                vec![
                    Programme {
                        name: "Studio Sport".to_owned(),
                        episode: Some("Alpine Ski Final".to_owned()),
                        synopsis: None,
                        start_ms: now_ms - 600_000,
                        end_ms: now_ms + 600_000,
                    },
                    Programme {
                        name: "Journaal".to_owned(),
                        episode: None,
                        synopsis: None,
                        start_ms: now_ms + 600_000,
                        end_ms: now_ms + 1_800_000,
                    },
                ],
            )]),
        );
        official_by_country.insert(
            "BE".to_owned(),
            HashMap::from([(
                "BE_1".to_owned(),
                vec![Programme {
                    name: "Alpine Adventures".to_owned(),
                    episode: None,
                    synopsis: None,
                    start_ms: now_ms - 600_000,
                    end_ms: now_ms + 600_000,
                }],
            )]),
        );
        let events = OfficialEventsSnapshot::from_programs(
            official_by_country,
            HashMap::new(),
            HashMap::new(),
        );
        let mut cfg = TvGuidesConfig::default();
        for code in ["NL", "BE"] {
            cfg.countries.insert(
                code.to_owned(),
                crate::tv_guides::CountryGuideConfig {
                    events: Some("https://a.example/e/{start}".to_owned()),
                    hosts: vec!["a.example".to_owned()],
                    ..crate::tv_guides::CountryGuideConfig::default()
                },
            );
        }

        // Query "alp" (3 letters): matches NL official episode (rank 2, own country), NL event about (rank 2, own country),
        // BE official now name (rank 2, other country), AIO next name (rank 3, own country).
        let query = ChannelSearch::new("alp").unwrap();
        let res = index.search(
            &query,
            None,
            None,
            &[],
            &[],
            &events,
            &cfg,
            now_ms,
            3_600_000,
        );
        let ids: Vec<&str> = res.channels.iter().map(|chan| chan.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "ch-0000000000000001",
                "ch-0000000000000004",
                "ch-0000000000000002",
                "ch-0000000000000003",
            ]
        );

        // Query "patterns" (whole word in AIO synopsis, >= 4 chars): rank 4 hit on Local TV.
        let syn_query = ChannelSearch::new("patterns").unwrap();
        let syn_res = index.search(
            &syn_query,
            None,
            None,
            &[],
            &[],
            &events,
            &cfg,
            now_ms,
            3_600_000,
        );
        assert_eq!(syn_res.channels.len(), 1);
        assert_eq!(syn_res.channels[0].id, "ch-0000000000000003");
    }
}
