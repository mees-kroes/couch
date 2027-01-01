use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::PathBuf,
    time::Instant,
};

use jiff::Timestamp;
use serde::Deserialize;

use super::{
    CHANNEL_NUMBER_MAX, Channel, CountryRules, HeldNumber, LineupRules, OfficialChannel, REST,
    channel_id,
    classify::says_radio,
    clean::{clean_official_name, fix_caps, merge_key},
    lineup, lineup_internal,
    zones::{TimeZoneSpec, Zone, wall_to_utc_ms},
};
use crate::aio::LiveChannelItem;

fn ts_ms(iso: &str) -> i64 {
    iso.parse::<Timestamp>().unwrap().as_millisecond()
}

fn raw_item(item_id: &str, group: &str, name: &str) -> LiveChannelItem {
    let genres = if group.is_empty() {
        Vec::new()
    } else {
        vec![group.to_owned()]
    };
    LiveChannelItem {
        id: item_id.to_owned(),
        name: name.to_owned(),
        genres,
        channel_number: None,
        number: None,
        image_tags: HashMap::new(),
        current_program: None,
    }
}

fn raw_item_with_logo(item_id: &str, group: &str, name: &str, tag: &str) -> LiveChannelItem {
    let mut item = raw_item(item_id, group, name);
    item.image_tags.insert("Primary".to_owned(), tag.to_owned());
    item
}

fn official_item(
    off_id: &str,
    name: &str,
    number: Option<u32>,
    genres: &[&str],
    is_adult: bool,
    is_hidden: bool,
) -> OfficialChannel {
    OfficialChannel {
        id: off_id.to_owned(),
        name: name.to_owned(),
        number,
        genres: genres.iter().map(|genre| (*genre).to_owned()).collect(),
        is_adult,
        is_hidden,
    }
}

#[test]
fn empty_list_returns_empty() {
    let result = lineup(
        &[],
        &LineupRules::default(),
        &HashMap::new(),
        ts_ms("2026-12-30T12:00:00Z"),
    );
    assert!(result.is_empty());
}

#[test]
fn drops_headings_signs_only_and_no_event_slots() {
    let items = vec![
        raw_item("id-01", "NL| GENERAL", "##### NEWS #####"),
        raw_item("id-02", "NL| GENERAL", "=== SPORT ==="),
        raw_item("id-03", "NL| GENERAL", "◉ ● • ★ ⚽ ▎ ---"),
        raw_item("id-04", "NL| GENERAL", "   \u{200E}\u{FEFF}   "),
        raw_item("id-05", "NL| PPV", "NO EVENT STREAMING NOW | NL: PPV 1"),
        raw_item("id-06", "NL| PPV", "- No Stream Available -"),
        raw_item("id-07", "NL| PPV", "No Match Today"),
        raw_item("id-08", "NL| PPV", "Geen Event"),
        raw_item("id-09", "NL| PPV", "Not Streaming"),
        raw_item("id-10", "NL| PPV", "No Game Scheduled"),
        raw_item("id-11", "NL| GENERAL", "NL: Real Channel HD"),
    ];
    let (channels, stats) = lineup_internal(
        &items,
        &LineupRules::default(),
        &HashMap::new(),
        ts_ms("2026-12-30T12:00:00Z"),
    );
    assert_eq!(channels.len(), 1);
    assert_eq!(channels[0].name, "Real Channel");
    assert_eq!(stats.headings, 2);
    assert_eq!(stats.empty_or_signs, 2);
    assert_eq!(stats.no_event_slots, 6);
}

#[test]
fn learned_label_vs_infrequent_label_and_stacked_labels() {
    let mut items = Vec::new();
    // 8 channels start with `GOLD:` -> learned and stripped.
    for idx in 1..=8 {
        items.push(raw_item(
            &format!("gold-{idx}"),
            "NL| GENERAL",
            &format!("GOLD: Channel {idx}"),
        ));
    }
    // Only 7 channels start with `RARE:` -> NOT learned, stays in the name.
    for idx in 1..=7 {
        items.push(raw_item(
            &format!("rare-{idx}"),
            "NL| GENERAL",
            &format!("RARE: Show {idx}"),
        ));
    }
    // Stacked labels up to three (`NL: GOLD: Channel 1`).
    items.push(raw_item("stack-1", "NL| GENERAL", "NL: GOLD: Channel 1 HD"));
    // `NEXT:`, `END:`, `LIVE:` are never learned even with >= 8 occurrences.
    for idx in 1..=9 {
        items.push(raw_item(
            &format!("live-{idx}"),
            "NL| GENERAL",
            &format!("LIVE: Concert {idx}"),
        ));
    }

    let channels = lineup(
        &items,
        &LineupRules::default(),
        &HashMap::new(),
        ts_ms("2026-12-30T12:00:00Z"),
    );
    let names: HashSet<&str> = channels.iter().map(|chan| chan.name.as_str()).collect();
    assert!(names.contains("Channel 1"));
    assert!(names.contains("Channel 8"));
    assert!(!names.contains("GOLD: Channel 1"));
    assert!(names.contains("RARE: Show 1"));
    assert!(names.contains("LIVE: Concert 1"));
    // `stack-1` merged with `gold-1` into Channel 1.
    let chan1 = channels
        .iter()
        .find(|chan| chan.name == "Channel 1")
        .unwrap();
    assert_eq!(chan1.sources.len(), 2);
}

#[test]
fn raised_letters_stripped_and_raised_letters_alone_preserved_as_ascii() {
    let items = vec![
        raw_item("id-1", "NL| GENERAL", "NL: ◉ NPO 1 ᴿᴬᵂ ⁶⁰ᶠᵖˢ ⱽᴵᴾ ◉"),
        raw_item("id-2", "NL| GENERAL", "NL: ᴴᴮᴼ"),
        raw_item("id-3", "NL| GENERAL", "ᴿᵀᴸ ⁴"),
        raw_item(
            "id-4",
            "NL| GENERAL",
            "▎ ★ \u{200E}Alpha\u{202A} TV\u{FE0F}\u{FEFF} ⚽",
        ),
        raw_item(
            "id-5",
            "NL| GENERAL",
            "NL: Beta HEVC Channel LQ RAW HD [50FPS] (UHD)",
        ),
    ];
    let channels = lineup(
        &items,
        &LineupRules::default(),
        &HashMap::new(),
        ts_ms("2026-12-30T12:00:00Z"),
    );
    let names: Vec<&str> = channels.iter().map(|chan| chan.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["NPO 1", "HBO", "RTL 4", "Alpha TV", "Beta Channel"]
    );
}

#[test]
fn country_word_without_colon_stays_whole() {
    let items = vec![
        raw_item("id-1", "AL| LAJME", "AL: AL JAZEERA HD"),
        raw_item("id-2", "AL| LAJME", "AL JAZEERA"),
        raw_item("id-3", "AL| GENERAL", "AL: DE KLEINE ZEEMEERMIN ᴿᴬᵂ"),
        raw_item("id-4", "AL| GENERAL", "AL: TOP CHANNEL FHD"),
        raw_item("id-5", "AL| GENERAL", "AL: NPO 1"),
    ];
    let channels = lineup(
        &items,
        &LineupRules::default(),
        &HashMap::new(),
        ts_ms("2026-12-30T12:00:00Z"),
    );
    let by_name: HashMap<&str, &Channel> = channels
        .iter()
        .map(|chan| (chan.name.as_str(), chan))
        .collect();
    assert!(by_name.contains_key("Al Jazeera"));
    // Both `AL: AL JAZEERA HD` and `AL JAZEERA` merged, with hand-picked `AL JAZEERA` first!
    assert_eq!(by_name["Al Jazeera"].sources, vec!["id-2", "id-1"]);
    assert!(by_name.contains_key("De Kleine Zeemeermin"));
    assert!(by_name.contains_key("Top Channel"));
    assert!(by_name.contains_key("NPO 1"));
}

#[test]
fn capitalization_rules_for_all_caps_and_mixed_case() {
    assert_eq!(fix_caps("TOP CHANNEL"), "Top Channel");
    assert_eq!(fix_caps("NPO 1"), "NPO 1");
    assert_eq!(fix_caps("ESPN 1"), "ESPN 1");
    assert_eq!(fix_caps("DAZN PRO LEAGUE"), "DAZN Pro League");
    assert_eq!(fix_caps("UEFA CHAMPIONS LEAGUE"), "UEFA Champions League");
    assert_eq!(fix_caps("FIFA WORLD CUP"), "FIFA World Cup");
    assert_eq!(fix_caps("NASA TV"), "NASA TV");
    assert_eq!(fix_caps("ABBA GOLD"), "ABBA Gold");
    assert_eq!(fix_caps("CNBC EUROPE"), "CNBC Europe");
    assert_eq!(fix_caps("TV5MONDE"), "TV5MONDE");
    assert_eq!(fix_caps("3FM"), "3FM");
    assert_eq!(fix_caps("AL JAZEERA"), "Al Jazeera");
    assert_eq!(fix_caps("DE KLEINE ZEEMEERMIN"), "De Kleine Zeemeermin");
    assert_eq!(fix_caps("SKY SPORTS NEWS"), "Sky Sports News");
    assert_eq!(fix_caps("NBC 5 (KXYZ) RIVERTOWN"), "NBC 5 (KXYZ) Rivertown");
    assert_eq!(fix_caps("NBC (WXYZ) OAKLAND, ME"), "NBC (WXYZ) Oakland, ME");
    assert_eq!(fix_caps("3RD ROCK"), "3rd Rock");
    assert_eq!(fix_caps("TEAM A VS TEAM B"), "Team A vs Team B");
    // "TV" and "FM" at the end of a word stay capitals; a short word stays whole.
    assert_eq!(fix_caps("OOGTV"), "OogTV");
    assert_eq!(fix_caps("DELTAFM"), "DeltaFM");
    assert_eq!(fix_caps("CITV"), "CITV");
    assert_eq!(fix_caps("SPARKTV: LIGHT & LOVE"), "SparkTV: Light & Love");
    assert_eq!(fix_caps("SHORT (HARBOURTV)"), "Short (HarbourTV)");
    assert_eq!(fix_caps("RTV"), "RTV");
    // Already has small letters -> untouched.
    assert_eq!(fix_caps("vtm"), "vtm");
    assert_eq!(fix_caps("MTV 80s"), "MTV 80s");
    assert_eq!(fix_caps("beIN SPORTS 1"), "beIN SPORTS 1");
}

#[test]
fn a_name_that_says_radio_is_a_station_and_television_is_not() {
    for name in [
        "BBC Radio 1",
        "NPO 3FM",
        "DeltaFM",
        "REGIO90FM",
        "Harbour 101 FM",
        "Radio538",
    ] {
        assert!(says_radio(name), "{name} is a radio station");
    }
    for name in [
        "RFM TV",
        "Radio Kiss TV",
        "Radiology Today",
        "Harbour One",
        "iHeartradio Beats",
    ] {
        assert!(!says_radio(name), "{name} is not a radio station");
    }
}

#[test]
fn a_semicolon_after_a_country_word_is_a_slip_of_the_pen() {
    let channels = lineup(
        &[
            raw_item("one", "UK| KIDS", "UK: Baby Harbour HD"),
            raw_item("two", "UK| KIDS", "UK; Baby Harbour HEVC 4K"),
            raw_item("three", "UK| KIDS", "Song; Dance"),
        ],
        &LineupRules::default(),
        &HashMap::new(),
        ts_ms("2026-12-30T12:00:00Z"),
    );
    let names: Vec<&str> = channels.iter().map(|chan| chan.name.as_str()).collect();
    assert_eq!(names, vec!["Baby Harbour", "Song; Dance"]);
    assert_eq!(channels[0].sources.len(), 2);
}

#[test]
fn merges_three_groups_three_qualities_and_ranks_hand_picked_first_capped_at_eight() {
    let mut items = vec![
        raw_item("src-sd", "UK| GENERAL", "UK: Sky Sports 1 SD"),
        raw_item_with_logo("src-hd", "UK| SPORT HD", "UK: SKY SPORT 1 HD", "logo-hd"),
        raw_item("src-4k", "UK| SPORT 4K", "UK: Sky Sports 1 4K [50FPS]"),
        raw_item("src-bkp", "UK| SPORT", "UK: Sky Sports 1 4K Backup"),
        raw_item("src-hand", "UK| GENERAL", "Sky Sports 1"),
    ];
    // Add 6 more RAW sources to verify the 8-source cap.
    for idx in 1..=6 {
        items.push(raw_item(
            &format!("src-extra-{idx}"),
            "UK| SPORT",
            "UK: Sky Sports 1 ᴿᴬᵂ",
        ));
    }
    let channels = lineup(
        &items,
        &LineupRules::default(),
        &HashMap::new(),
        ts_ms("2026-12-30T12:00:00Z"),
    );
    assert_eq!(channels.len(), 1);
    let chan = &channels[0];
    assert_eq!(chan.list, "GB");
    assert_eq!(chan.kind, "sport");
    assert_eq!(chan.name, "Sky Sports 1");
    assert_eq!(chan.logo, Some(("src-hd".to_owned(), "logo-hd".to_owned())));
    assert_eq!(chan.sources.len(), 8);
    // Hand-picked first, then 4K 50FPS, then RAW extras (in provider order), never SD Backup ahead of them.
    assert_eq!(chan.sources[0], "src-hand");
    assert_eq!(chan.sources[1], "src-4k");
    assert_eq!(chan.sources[2], "src-extra-1");
}

#[test]
fn prefixes_group_routes_country_colon_and_small_lists_fold_into_zz() {
    let mut rules = LineupRules::default();
    rules.prefixes.insert("8K".to_owned(), REST.to_owned());
    rules.prefixes.insert("4K".to_owned(), REST.to_owned());

    // 16 channels in FR (via 8K group with `FR:` colon) -> stays `FR`.
    // 5 channels in DE (via DE group, no `rules.countries`) -> folds into `ZZ`.
    // 2 channels in 8K without country colon -> `ZZ`.
    let mut items = Vec::new();
    for idx in 1..=16 {
        items.push(raw_item(
            &format!("fr-{idx}"),
            "8K| SPORT ON AIR",
            &format!("FR: Sport Channel {idx}"),
        ));
    }
    for idx in 1..=5 {
        items.push(raw_item(
            &format!("de-{idx}"),
            "DE| GENERAL",
            &format!("DE: Kanal {idx}"),
        ));
    }
    items.push(raw_item("zz-1", "8K| SPORT ON AIR", "PPV: Main Feed"));
    items.push(raw_item("zz-2", "4K| MIX", "Global Cinema"));
    let now = ts_ms("2026-12-30T12:00:00Z");
    let count =
        |channels: &[Channel], list: &str| channels.iter().filter(|chan| chan.list == list).count();

    // With only a few lists nobody loses a short one.
    let few = lineup(&items, &rules, &HashMap::new(), now);
    assert_eq!(count(&few, "FR"), 16);
    assert_eq!(count(&few, "DE"), 5);
    assert_eq!(count(&few, "ZZ"), 2);

    // With eleven lists the short ones come together.
    for code in ["ES", "PT", "SE", "DK", "NO", "FI", "PL", "GR"] {
        for idx in 1..=15 {
            items.push(raw_item(
                &format!("{code}-{idx}"),
                &format!("{code}| GENERAL"),
                &format!("{code}: Canal {idx}"),
            ));
        }
    }
    let many = lineup(&items, &rules, &HashMap::new(), now);
    assert_eq!(count(&many, "FR"), 16);
    assert_eq!(count(&many, "ES"), 15);
    assert_eq!(count(&many, "DE"), 0);
    assert_eq!(count(&many, "ZZ"), 7);
}

#[test]
fn single_list_of_five_channels_stays_its_own_list() {
    let items: Vec<LiveChannelItem> = (1..=5)
        .map(|idx| {
            raw_item(
                &format!("be-{idx}"),
                "BE| GENERAL",
                &format!("BE: Channel {idx}"),
            )
        })
        .collect();
    let channels = lineup(
        &items,
        &LineupRules::default(),
        &HashMap::new(),
        ts_ms("2026-12-30T12:00:00Z"),
    );
    assert_eq!(channels.len(), 5);
    assert!(channels.iter().all(|chan| chan.list == "BE"));
    let numbers: Vec<Option<u32>> = channels.iter().map(|chan| chan.number).collect();
    assert_eq!(numbers, vec![Some(1), Some(2), Some(3), Some(4), Some(5)]);
}

#[test]
fn official_channel_matching_including_cross_list_alias_hidden_split_and_adult() {
    let items = vec![
        raw_item("nl-npo", "NL| ALGEMEEN", "NL: NPO 1 4K"),
        raw_item("nl-ver", "NL| ALGEMEEN", "NL: VERONICA ᴿᴬᵂ"),
        raw_item("nl-espn", "NL| SPORT", "NL: ESPN HD"),
        raw_item("nl-espn2", "NL| SPORT", "NL: ESPN 2 HD"),
        raw_item("nl-adult", "NL| ALGEMEEN", "NL: Night Star HD"),
        raw_item_with_logo("it-rai", "IT| GENERALE", "IT: Rai 1 4K", "rai-logo"),
    ];
    let mut nl_rules = CountryRules {
        official: vec![
            official_item("off-npo", "NPO 1 HD", Some(1), &["Algemeen"], false, false),
            official_item(
                "off-ver",
                "Veronica / Disney Jr.",
                Some(8),
                &["Algemeen"],
                false,
                false,
            ),
            official_item("off-espn-main", "ESPN", Some(18), &["Sport"], false, false),
            official_item("off-espn-hid", "ESPN", Some(421), &["Sport"], false, true),
            official_item(
                "off-espn2-hid",
                "ESPN 2",
                Some(422),
                &["Sport"],
                false,
                true,
            ),
            official_item("off-rai", "Rai 1 HD", Some(74), &["Algemeen"], false, false),
            official_item(
                "off-adult",
                "Night Star",
                Some(791),
                &["Lifestyle"],
                true,
                false,
            ),
        ],
        ..Default::default()
    };
    nl_rules
        .aliases
        .insert("off-rai".to_owned(), vec!["IT:Rai 1".to_owned()]);

    let mut rules = LineupRules::default();
    rules.countries.insert("NL".to_owned(), nl_rules);

    let channels = lineup(
        &items,
        &rules,
        &HashMap::new(),
        ts_ms("2026-12-30T12:00:00Z"),
    );

    let nl_chans: Vec<&Channel> = channels.iter().filter(|chan| chan.list == "NL").collect();
    assert_eq!(nl_chans.len(), 6);
    assert_eq!(nl_chans[0].name, "NPO 1");
    assert_eq!(nl_chans[0].number, Some(1));
    assert_eq!(nl_chans[1].name, "Veronica / Disney Jr.");
    assert_eq!(nl_chans[1].number, Some(8));
    // Non-hidden #18 beats hidden #421 for ESPN.
    assert_eq!(nl_chans[2].name, "ESPN");
    assert_eq!(nl_chans[2].number, Some(18));
    assert_eq!(nl_chans[2].official.as_deref(), Some("off-espn-main"));
    // Cross-list alias `IT:Rai 1` appears in NL at #74 borrowing IT's sources and logo.
    assert_eq!(nl_chans[3].name, "Rai 1");
    assert_eq!(nl_chans[3].number, Some(74));
    assert_eq!(nl_chans[3].official.as_deref(), Some("off-rai"));
    assert_eq!(nl_chans[3].sources, vec!["it-rai"]);
    assert_eq!(
        nl_chans[3].logo,
        Some(("it-rai".to_owned(), "rai-logo".to_owned()))
    );
    // Hidden #422 matches ESPN 2 because no non-hidden official channel fit.
    assert_eq!(nl_chans[4].name, "ESPN 2");
    assert_eq!(nl_chans[4].number, Some(422));
    // Adult channel gets kind `other` even though official genre was `Lifestyle`.
    assert_eq!(nl_chans[5].name, "Night Star");
    assert_eq!(nl_chans[5].number, Some(791));
    assert!(nl_chans[5].is_adult);
    assert_eq!(nl_chans[5].kind, "other");

    // Italy keeps its own Rai 1, with its own number, and takes the guide and the picture of the Dutch list.
    let own_rai = channels
        .iter()
        .find(|chan| chan.list == "IT" && chan.name == "Rai 1")
        .unwrap();
    assert_eq!(own_rai.number, Some(1));
    assert_eq!(own_rai.official.as_deref(), Some("NL:off-rai"));
    assert_ne!(own_rai.id, nl_chans[3].id);
}

#[test]
fn two_names_of_one_official_channel_become_one_and_keep_the_id_of_the_first() {
    let mut items = vec![
        // Picked by hand, as the list was before everything came free.
        raw_item("hand-ver", "NL| ALGEMEEN", "Veronica"),
        raw_item("hand-npo", "NL| ALGEMEEN", "NPO 1"),
    ];
    let mut nl_rules = CountryRules {
        official: vec![
            official_item("off-npo", "NPO 1 HD", Some(1), &["Algemeen"], false, false),
            official_item(
                "off-ver",
                "Veronica / Disney Jr.",
                Some(8),
                &["Algemeen"],
                false,
                false,
            ),
        ],
        ..Default::default()
    };
    nl_rules.aliases.insert(
        "off-ver".to_owned(),
        vec!["Veronica".to_owned(), "Veronica Disney XD".to_owned()],
    );
    let mut rules = LineupRules::default();
    rules.countries.insert("NL".to_owned(), nl_rules);
    let now = ts_ms("2026-12-30T12:00:00Z");
    let before = lineup(&items, &rules, &HashMap::new(), now);

    items.push(raw_item(
        "raw-ver",
        "NL| ALGEMEEN",
        "NL: VERONICA DISNEY XD HD",
    ));
    // On all day, and not the channel that shares its place with Veronica.
    items.push(raw_item("raw-jr", "NL| KIDS", "NL: DISNEY JR HD"));
    let after = lineup(&items, &rules, &HashMap::new(), now);
    let names: Vec<String> = after
        .iter()
        .map(|chan| format!("{} {}", chan.number.unwrap_or_default(), chan.name))
        .collect();
    assert_eq!(
        names,
        vec!["1 NPO 1", "8 Veronica / Disney Jr.", "100 Disney Jr"]
    );
    assert_eq!(after[1].sources, vec!["hand-ver", "raw-ver"]);
    assert_eq!(after[1].id, channel_id("NL", "Veronica"));
    for old in &before {
        assert!(after.iter().any(|chan| chan.id == old.id), "{}", old.name);
    }

    // Without the official list, for example when it cannot be read, the same channel has the same id.
    let alone = lineup(&items, &LineupRules::default(), &HashMap::new(), now);
    assert!(alone.iter().any(|chan| chan.id == after[1].id));
}

#[test]
fn a_number_set_by_hand_finds_a_channel_by_any_of_its_names_and_names_it() {
    let items = vec![
        raw_item("raw-bbc", "UK| GENERAL", "UK: BBC 1 HD"),
        raw_item("raw-bbc-raw", "UK| GENERAL", "UK: BBC ONE LONDON HD"),
        raw_item("raw-dave", "UK| GENERAL", "UK: DAVE HD"),
    ];
    let mut gb_rules = CountryRules {
        official: vec![
            official_item("2248", "BBC ONE London HD", None, &["News"], false, false),
            official_item("1571", "U&Dave HD", None, &["Lifestyle"], false, false),
        ],
        numbers: vec![("BBC One".to_owned(), 1), ("Dave".to_owned(), 9)],
        ..Default::default()
    };
    gb_rules.aliases.insert(
        "2248".to_owned(),
        vec!["BBC One".to_owned(), "BBC 1".to_owned()],
    );
    gb_rules
        .aliases
        .insert("1571".to_owned(), vec!["Dave".to_owned()]);
    let mut rules = LineupRules::default();
    rules.countries.insert("GB".to_owned(), gb_rules);

    let channels = lineup(
        &items,
        &rules,
        &HashMap::new(),
        ts_ms("2026-12-30T12:00:00Z"),
    );
    let seen: Vec<String> = channels
        .iter()
        .map(|chan| {
            let official = chan.official.as_deref().unwrap_or_default();
            format!(
                "{} {} {official}",
                chan.number.unwrap_or_default(),
                chan.name
            )
        })
        .collect();
    assert_eq!(seen, vec!["1 BBC One 2248", "9 Dave 1571"]);
    assert_eq!(channels[0].sources.len(), 2);
}

#[test]
fn hand_number_beats_official_number_with_same_slot() {
    let items = vec![
        raw_item("id-fav", "NL| GENERAL", "NL: Family Pick HD"),
        raw_item("id-npo", "NL| GENERAL", "NL: NPO 1 HD"),
        raw_item("id-two", "NL| GENERAL", "NL: NPO 2 HD"),
    ];
    let nl_rules = CountryRules {
        official: vec![
            official_item("off-1", "NPO 1", Some(1), &["Algemeen"], false, false),
            official_item("off-2", "NPO 2", Some(2), &["Algemeen"], false, false),
        ],
        numbers: vec![("Family Pick".to_owned(), 1)],
        ..Default::default()
    };
    let mut rules = LineupRules::default();
    rules.countries.insert("NL".to_owned(), nl_rules);

    let channels = lineup(
        &items,
        &rules,
        &HashMap::new(),
        ts_ms("2026-12-30T12:00:00Z"),
    );
    // Hand number 1 goes to Family Pick; NPO 2 gets 2; NPO 1 cannot take 1 so gets next hundred (100).
    let summary: Vec<_> = channels
        .iter()
        .map(|chan| (chan.name.as_str(), chan.number))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("Family Pick", Some(1)),
            ("NPO 2", Some(2)),
            ("NPO 1", Some(100)),
        ]
    );
}

#[test]
fn held_numbers_survive_channel_leaving_and_returning() {
    let now = ts_ms("2026-12-30T12:00:00Z");
    let nl_rules = CountryRules {
        official: vec![official_item(
            "off-1",
            "NPO 1",
            Some(1),
            &["Algemeen"],
            false,
            false,
        )],
        ..Default::default()
    };
    let mut rules = LineupRules::default();
    rules.countries.insert("NL".to_owned(), nl_rules);

    // Day 1: NPO 1 (#1), Alpha (#100), Beta (#101).
    let day1 = vec![
        raw_item("npo", "NL| GENERAL", "NL: NPO 1"),
        raw_item("alpha", "NL| GENERAL", "NL: Alpha TV"),
        raw_item("beta", "NL| GENERAL", "NL: Beta TV"),
    ];
    let out1 = lineup(&day1, &rules, &HashMap::new(), now);
    let mut held: HashMap<String, HeldNumber> = out1
        .iter()
        .filter_map(|chan| {
            chan.number.map(|number| {
                (
                    chan.id.clone(),
                    HeldNumber {
                        list: chan.list.clone(),
                        number,
                    },
                )
            })
        })
        .collect();
    assert_eq!(held[&channel_id("NL", "Alpha TV")].number, 100);
    assert_eq!(held[&channel_id("NL", "Beta TV")].number, 101);

    // Day 2: Alpha TV disappears and Gamma TV arrives.
    // Gamma TV MUST skip #100 (held for missing Alpha TV) and take #102!
    let day2 = vec![
        raw_item("npo", "NL| GENERAL", "NL: NPO 1"),
        raw_item("beta", "NL| GENERAL", "NL: Beta TV"),
        raw_item("gamma", "NL| GENERAL", "NL: Gamma TV"),
    ];
    let out2 = lineup(&day2, &rules, &held, now);
    let map2: HashMap<&str, Option<u32>> = out2
        .iter()
        .map(|chan| (chan.name.as_str(), chan.number))
        .collect();
    assert_eq!(map2["NPO 1"], Some(1));
    assert_eq!(map2["Beta TV"], Some(101));
    assert_eq!(map2["Gamma TV"], Some(102));
    for chan in &out2 {
        if let Some(number) = chan.number {
            held.insert(
                chan.id.clone(),
                HeldNumber {
                    list: chan.list.clone(),
                    number,
                },
            );
        }
    }

    // Day 3: Alpha TV comes back -> gets its original #100 back!
    let day3 = vec![
        raw_item("npo", "NL| GENERAL", "NL: NPO 1"),
        raw_item("alpha", "NL| GENERAL", "NL: Alpha TV"),
        raw_item("beta", "NL| GENERAL", "NL: Beta TV"),
        raw_item("gamma", "NL| GENERAL", "NL: Gamma TV"),
    ];
    let out3 = lineup(&day3, &rules, &held, now);
    let map3: HashMap<&str, Option<u32>> = out3
        .iter()
        .map(|chan| (chan.name.as_str(), chan.number))
        .collect();
    assert_eq!(map3["NPO 1"], Some(1));
    assert_eq!(map3["Alpha TV"], Some(100));
    assert_eq!(map3["Beta TV"], Some(101));
    assert_eq!(map3["Gamma TV"], Some(102));
}

#[test]
fn the_providers_own_numbers_decide_the_order_and_without_them_its_order_does() {
    let numbered = |item_id: &str, name: &str, number: Option<&str>| {
        let mut item = raw_item(item_id, "AL| GENERAL", name);
        item.channel_number = number.map(ToOwned::to_owned);
        item
    };
    let raw = [
        numbered("last", "AL: Delta", None),
        numbered("third", "AL: Gamma", Some("20")),
        numbered("first", "AL: Alpha", Some("2")),
        numbered("second", "AL: Beta", Some("12.1")),
        numbered("very-last", "AL: Epsilon", Some("no number")),
    ];
    let channels = lineup(&raw, &LineupRules::default(), &HashMap::new(), 0);
    let order: Vec<String> = channels
        .iter()
        .map(|channel| format!("{} {}", channel.number.unwrap(), channel.name))
        .collect();
    assert_eq!(
        order,
        ["1 Alpha", "2 Beta", "3 Gamma", "4 Delta", "5 Epsilon"]
    );
}

#[test]
fn numbering_places_radio_and_nonstop_last() {
    let items = vec![
        raw_item("r1", "NL| RADIO LIVE", "NL: Hit Radio"),
        raw_item("ns1", "NL| 24/7", "NL: Movie Loop"),
        raw_item("sp1", "NL| SPORT", "NL: Sport One"),
        raw_item("gen1", "NL| ALGEMEEN", "NL: Main One"),
    ];
    let channels = lineup(
        &items,
        &LineupRules::default(),
        &HashMap::new(),
        ts_ms("2026-12-30T12:00:00Z"),
    );
    let ordered: Vec<_> = channels
        .iter()
        .map(|chan| (chan.name.as_str(), chan.kind.as_str(), chan.number))
        .collect();
    assert_eq!(
        ordered,
        vec![
            ("Main One", "general", Some(1)),
            ("Sport One", "sport", Some(2)),
            ("Hit Radio", "radio", Some(3)),
            ("Movie Loop", "nonstop", Some(4)),
        ]
    );
}

#[test]
fn dst_rules_on_both_sides_of_every_zone_change() {
    // EU (2026: Mar 29 01:00 UTC spring; Oct 25 01:00 UTC autumn)
    assert_eq!(
        wall_to_utc_ms(2026, 3, 29, 1, 30, 0, TimeZoneSpec::Zone(Zone::Europe)),
        Some(ts_ms("2026-03-29T00:30:00Z"))
    );
    assert_eq!(
        wall_to_utc_ms(2026, 3, 29, 3, 30, 0, TimeZoneSpec::Zone(Zone::Europe)),
        Some(ts_ms("2026-03-29T01:30:00Z"))
    );
    assert_eq!(
        wall_to_utc_ms(2026, 10, 25, 1, 30, 0, TimeZoneSpec::Zone(Zone::Europe)),
        Some(ts_ms("2026-10-24T23:30:00Z"))
    );
    assert_eq!(
        wall_to_utc_ms(2026, 10, 25, 3, 30, 0, TimeZoneSpec::Zone(Zone::Europe)),
        Some(ts_ms("2026-10-25T02:30:00Z"))
    );

    // UK (2026: Mar 29 01:00 UTC spring; Oct 25 01:00 UTC autumn)
    assert_eq!(
        wall_to_utc_ms(2026, 3, 29, 0, 30, 0, TimeZoneSpec::Zone(Zone::Britain)),
        Some(ts_ms("2026-03-29T00:30:00Z"))
    );
    assert_eq!(
        wall_to_utc_ms(2026, 3, 29, 2, 30, 0, TimeZoneSpec::Zone(Zone::Britain)),
        Some(ts_ms("2026-03-29T01:30:00Z"))
    );
    assert_eq!(
        wall_to_utc_ms(2026, 10, 25, 0, 30, 0, TimeZoneSpec::Zone(Zone::Britain)),
        Some(ts_ms("2026-10-24T23:30:00Z"))
    );
    assert_eq!(
        wall_to_utc_ms(2026, 10, 25, 2, 30, 0, TimeZoneSpec::Zone(Zone::Britain)),
        Some(ts_ms("2026-10-25T02:30:00Z"))
    );

    // US Eastern (2026: 2nd Sun Mar = Mar 8; 1st Sun Nov = Nov 1)
    assert_eq!(
        wall_to_utc_ms(2026, 3, 8, 1, 30, 0, TimeZoneSpec::Zone(Zone::UsEast)),
        Some(ts_ms("2026-03-08T06:30:00Z"))
    );
    assert_eq!(
        wall_to_utc_ms(2026, 3, 8, 3, 30, 0, TimeZoneSpec::Zone(Zone::UsEast)),
        Some(ts_ms("2026-03-08T07:30:00Z"))
    );
    assert_eq!(
        wall_to_utc_ms(2026, 11, 1, 0, 30, 0, TimeZoneSpec::Zone(Zone::UsEast)),
        Some(ts_ms("2026-11-01T04:30:00Z"))
    );
    assert_eq!(
        wall_to_utc_ms(2026, 11, 1, 2, 30, 0, TimeZoneSpec::Zone(Zone::UsEast)),
        Some(ts_ms("2026-11-01T07:30:00Z"))
    );

    // Sydney (2026: 1st Sun Apr = Apr 5 ends AEDT +11 -> AEST +10; 1st Sun Oct = Oct 4 starts AEDT +11)
    assert_eq!(
        wall_to_utc_ms(2026, 4, 5, 1, 30, 0, TimeZoneSpec::Zone(Zone::Sydney)),
        Some(ts_ms("2026-04-04T14:30:00Z"))
    );
    assert_eq!(
        wall_to_utc_ms(2026, 4, 5, 3, 30, 0, TimeZoneSpec::Zone(Zone::Sydney)),
        Some(ts_ms("2026-04-04T17:30:00Z"))
    );
    assert_eq!(
        wall_to_utc_ms(2026, 10, 4, 1, 30, 0, TimeZoneSpec::Zone(Zone::Sydney)),
        Some(ts_ms("2026-10-03T15:30:00Z"))
    );
    assert_eq!(
        wall_to_utc_ms(2026, 10, 4, 3, 30, 0, TimeZoneSpec::Zone(Zone::Sydney)),
        Some(ts_ms("2026-10-03T16:30:00Z"))
    );
}

#[test]
fn parses_all_event_formats_winter_and_summer_and_filters_window() {
    // Winter: 2026-12-30 12:00 UTC
    let winter_now = ts_ms("2026-12-30T12:00:00Z");
    let winter_items = vec![
        // 1. DD-MM-YYYY + (GMT) means EU/CET (+1 in winter) -> 19:20 UTC
        raw_item(
            "ev-dmy",
            "NL| SOCCER PPV",
            "Next | Alpha vs. Beta | all | 30-12-2026 | 20:20 (GMT) | 8K EXCLUSIVE | NL: SOCCER PPV 14",
        ),
        // 2. YYYY-MM-DD + (GMT) means real UTC -> 13:00 UTC, with league about
        raw_item(
            "ev-ymd",
            "UK| DAZN PPV",
            "Next | Gamma vs. Delta | Premier Cup | 2026-12-30 | 13:00 (GMT) | 8K EXCLUSIVE | GB: DAZN PPV 2",
        ),
        // 3. Wday DD Mon HH:MM CET (NL) -> 19:20 UTC
        raw_item(
            "ev-wday",
            "NL| VIAPLAY PPV",
            "NEXT | CUP EPSILON - ZETA | Wed 30 Dec 20:20 CET (NL) | 8K EXCLUSIVE | NL: VIAPLAY PPV 4",
        ),
        // 4. `@ Mon DD H:MM PM :Slot` in NL -> CET (+1) -> 19:20 UTC, merges with ev-dmy!
        raw_item(
            "ev-at",
            "NL| VIAPLAY PPV",
            "Alpha vs Beta @ Dec 30 8:20 PM :Viaplay NL  04",
        ),
        // 5a. US (ESPN+) -> New York EST (-5) -> 2026-12-31 18:01:05 UTC, duplicate bracket stripped
        raw_item(
            "ev-espn",
            "US| ESPN+ PPV",
            "US (ESPN+ 185) | ESPN+: North vs. South (North vs. South) (2026-12-31 13:01:05)",
        ),
        // 5b. AU (STAN) -> Sydney AEDT (+11 in Dec) -> 2026-12-30 19:20:50 UTC, double-space about
        raw_item(
            "ev-stan",
            "US| STAN PPV",
            "AU (STAN 05) | East v West  Top League Matchday 18 (2026-12-31 06:20:50)",
        ),
        // 6. start/stop UTC -> 12:30..17:30 UTC (with end: still running!)
        raw_item(
            "ev-startstop",
            "UK| BOARD PPV",
            "Board 01 : Grand Darts | Day 17 - Afternoon start:2026-12-30 12:30:00 stop:2026-12-30 17:30:00",
        ),
        // 7. // UK ... // ET ... -> UK GMT (+0 in Dec) -> 15:00 UTC
        raw_item(
            "ev-uk-et",
            "UK| LEAGUE PPV",
            "League 4 | Red vs Blue // UK Wed 30 Dec 3:00pm // ET Wed 30 Dec 10:00am",
        ),
        // Filtered out: Ended, Finished, 2098 empty slot, >6h old, no date
        raw_item(
            "drop-end",
            "NL| SOCCER PPV",
            "End | Old vs Match | all | 30-12-2026 | 20:00 (GMT) | 8K EXCLUSIVE | NL: SOCCER PPV 1",
        ),
        raw_item(
            "drop-fin",
            "UK| MAX PPV",
            "Finished | Done Match | Wed 30 Dec 15:00 UTC (UK) | 8K EXCLUSIVE | UK: MAX PPV 1",
        ),
        raw_item(
            "drop-2098",
            "US| CUP PPV",
            "(Fruit) (Cup) 003 |  (2098-12-31 08:00:01)",
        ),
        raw_item(
            "drop-old",
            "UK| DAZN PPV",
            "Next | Too Old | Cup | 2026-12-30 | 05:00 (GMT) | 8K EXCLUSIVE | GB: DAZN PPV 9",
        ),
        raw_item(
            "drop-nodate",
            "UK| EPL PPV",
            "EPL 02: 19:30 Rovers vs Wanderers",
        ),
        // Event with start > 6h ago BUT end still in the future -> KEPT ("with an end: that counts")
        raw_item(
            "keep-long",
            "UK| BOARD PPV",
            "Board 02 : All Day Golf start:2026-12-30 04:00:00 stop:2026-12-30 14:00:00",
        ),
        // Event that started 2h ago and already ended 10m ago -> DROPPED
        raw_item(
            "drop-stopped",
            "UK| BOARD PPV",
            "Board 03 : Morning Match start:2026-12-30 10:00:00 stop:2026-12-30 11:50:00",
        ),
    ];

    let mut rules = LineupRules::default();
    rules
        .countries
        .insert("NL".to_owned(), CountryRules::default());
    rules
        .countries
        .insert("GB".to_owned(), CountryRules::default());
    rules
        .countries
        .insert("US".to_owned(), CountryRules::default());

    let events = lineup(&winter_items, &rules, &HashMap::new(), winter_now);
    let by_name: HashMap<&str, &Channel> = events
        .iter()
        .map(|event| (event.name.as_str(), event))
        .collect();

    // ev-dmy and ev-at merged into ONE NL event with 2 sources and `id = channel_id("NL", name + start)`.
    let alpha = by_name["Alpha vs. Beta"];
    assert_eq!(alpha.list, "NL");
    assert_eq!(alpha.kind, "events");
    assert_eq!(alpha.number, None);
    assert_eq!(alpha.about, None);
    assert_eq!(alpha.starts_at, Some(ts_ms("2026-12-30T19:20:00Z")));
    assert_eq!(alpha.sources.len(), 2);
    assert_eq!(
        alpha.id,
        channel_id(
            "NL",
            &format!("{} {}", alpha.name, alpha.starts_at.unwrap())
        )
    );

    let gamma = by_name["Gamma vs. Delta"];
    assert_eq!(gamma.list, "GB");
    assert_eq!(gamma.about.as_deref(), Some("Premier Cup"));
    assert_eq!(gamma.starts_at, Some(ts_ms("2026-12-30T13:00:00Z")));

    let eps = by_name["Cup Epsilon - Zeta"];
    assert_eq!(eps.starts_at, Some(ts_ms("2026-12-30T19:20:00Z")));

    let north = by_name["North vs. South"];
    assert_eq!(north.list, "US");
    assert_eq!(north.about, None);
    assert_eq!(north.starts_at, Some(ts_ms("2026-12-31T18:01:05Z")));

    let east = by_name["East v West"];
    assert_eq!(east.about.as_deref(), Some("Top League Matchday 18"));
    assert_eq!(east.starts_at, Some(ts_ms("2026-12-30T19:20:50Z")));

    let darts = by_name["Grand Darts"];
    assert_eq!(darts.about.as_deref(), Some("Day 17 - Afternoon"));
    assert_eq!(darts.starts_at, Some(ts_ms("2026-12-30T12:30:00Z")));
    assert_eq!(darts.ends_at, Some(ts_ms("2026-12-30T17:30:00Z")));

    let red = by_name["Red vs Blue"];
    assert_eq!(red.starts_at, Some(ts_ms("2026-12-30T15:00:00Z")));

    assert!(by_name.contains_key("All Day Golf"));
    assert!(!by_name.contains_key("Morning Match"));
    assert!(!by_name.contains_key("Old vs Match"));
    assert!(!by_name.contains_key("Done Match"));
    assert!(!by_name.contains_key("Too Old"));
    assert_eq!(events.len(), 8);

    // Summer: 2026-07-15 12:00 UTC (EU CEST +2, UK BST +1, US EDT -4, Sydney AEST +10)
    let summer_now = ts_ms("2026-07-15T12:00:00Z");
    let summer_items = vec![
        raw_item(
            "sum-eu",
            "NL| SOCCER PPV",
            "Next | Summer EU | all | 15-07-2026 | 20:00 (GMT) | 8K EXCLUSIVE | NL: SOCCER PPV 1",
        ),
        raw_item(
            "sum-uk",
            "UK| LEAGUE PPV",
            "League 1 | Summer UK // UK Wed 15 Jul 4:00pm // ET Wed 15 Jul 11:00am",
        ),
        raw_item(
            "sum-us",
            "US| ESPN+ PPV",
            "US (ESPN+ 01) | ESPN+: Summer US (Summer US) (2026-07-15 14:00:00)",
        ),
        raw_item(
            "sum-au",
            "US| STAN PPV",
            "AU (STAN 01) | Summer AU  Winter League (2026-07-16 01:00:00)",
        ),
        raw_item(
            "sum-cest",
            "NL| VIAPLAY PPV",
            "NEXT | SUMMER MATCH CEST | Wed 15 Jul 21:00 CEST (NL) | 8K EXCLUSIVE | NL: VIAPLAY PPV 1",
        ),
        raw_item(
            "sum-edt",
            "US| ESPN+ PPV",
            "NEXT | SUMMER MATCH EDT | Wed 15 Jul 16:00 EDT (US) | 8K EXCLUSIVE | US: ESPN+ PPV 1",
        ),
        raw_item(
            "sum-bst",
            "UK| MAX PPV",
            "NEXT | SUMMER MATCH BST | Wed 15 Jul 17:00 BST (UK) | 8K EXCLUSIVE | UK: MAX PPV 1",
        ),
    ];
    let summer_events = lineup(&summer_items, &rules, &HashMap::new(), summer_now);
    let sum_map: HashMap<&str, Option<i64>> = summer_events
        .iter()
        .map(|event| (event.name.as_str(), event.starts_at))
        .collect();
    assert_eq!(sum_map["Summer EU"], Some(ts_ms("2026-07-15T18:00:00Z")));
    assert_eq!(sum_map["Summer UK"], Some(ts_ms("2026-07-15T15:00:00Z")));
    assert_eq!(sum_map["Summer US"], Some(ts_ms("2026-07-15T18:00:00Z")));
    assert_eq!(sum_map["Summer AU"], Some(ts_ms("2026-07-15T15:00:00Z")));
    assert_eq!(
        sum_map["Summer Match Cest"],
        Some(ts_ms("2026-07-15T19:00:00Z"))
    );
    assert_eq!(
        sum_map["Summer Match EDT"],
        Some(ts_ms("2026-07-15T20:00:00Z"))
    );
    assert_eq!(
        sum_map["Summer Match BST"],
        Some(ts_ms("2026-07-15T16:00:00Z"))
    );
}

#[test]
fn event_without_year_works_across_new_year_both_directions() {
    let mut rules = LineupRules::default();
    rules
        .countries
        .insert("NL".to_owned(), CountryRules::default());

    // Now = 2026-12-30, event = Jan 2 -> resolves to 2027-01-02!
    let dec_items = vec![raw_item(
        "ny-fwd",
        "NL| VIAPLAY PPV",
        "New Year Match @ Jan 2 8:00 PM :Viaplay NL 01",
    )];
    let dec_out = lineup(
        &dec_items,
        &rules,
        &HashMap::new(),
        ts_ms("2026-12-30T12:00:00Z"),
    );
    assert_eq!(dec_out.len(), 1);
    assert_eq!(dec_out[0].starts_at, Some(ts_ms("2027-01-02T19:00:00Z")));

    // Now = 2027-01-01 01:00 UTC, event = Dec 31 23:00 CET (22:00 UTC, 3h ago) -> resolves to 2026-12-31!
    let jan_items = vec![raw_item(
        "ny-back",
        "NL| VIAPLAY PPV",
        "Midnight Gala @ Dec 31 11:00 PM :Viaplay NL 01",
    )];
    let jan_out = lineup(
        &jan_items,
        &rules,
        &HashMap::new(),
        ts_ms("2027-01-01T01:00:00Z"),
    );
    assert_eq!(jan_out.len(), 1);
    assert_eq!(jan_out[0].starts_at, Some(ts_ms("2026-12-31T22:00:00Z")));
}

#[test]
fn handles_300_letter_multibyte_name_without_panicking() {
    let long_name = format!("NL: {} HD", "É".repeat(300));
    let items = vec![raw_item("long-1", "NL| GENERAL", &long_name)];
    let channels = lineup(
        &items,
        &LineupRules::default(),
        &HashMap::new(),
        ts_ms("2026-12-30T12:00:00Z"),
    );
    assert_eq!(channels.len(), 1);
    assert!(channels[0].name.chars().count() <= 120);
    assert!(!channels[0].name.is_empty());
}

#[test]
fn channel_id_matches_legacy_and_plus_siblings_get_unique_ids() {
    assert_eq!(channel_id("ZZ", "NPO 1"), channel_id("", "NPO 1"));
    assert_eq!(channel_id("NL", "NPO 1"), channel_id("NL", "NPO1"));
    assert_eq!(merge_key("A & B"), merge_key("A and B"));
    assert_eq!(merge_key("Canal+"), merge_key("Canal Plus"));
    assert_eq!(merge_key("Omrop Fryslân"), merge_key("Omrop Fryslan"));
    assert_eq!(merge_key("Sky Sports 1"), merge_key("Sky Sport 1"));
    assert_eq!(clean_official_name("vtm HD"), "vtm");
    assert_eq!(clean_official_name("4SevenHD"), "4Seven");

    let items = vec![
        raw_item("id-1", "UK| DOCUMENTARY", "UK: Discovery HD"),
        raw_item("id-2", "UK| DOCUMENTARY", "UK: Discovery+ HD"),
    ];
    let channels = lineup(
        &items,
        &LineupRules::default(),
        &HashMap::new(),
        ts_ms("2026-12-30T12:00:00Z"),
    );
    assert_eq!(channels.len(), 2);
    assert_ne!(channels[0].id, channels[1].id);
    let disc = channels
        .iter()
        .find(|chan| chan.name == "Discovery")
        .unwrap();
    assert_eq!(disc.id, channel_id("GB", "Discovery"));
}

#[test]
fn kind_classification_covers_us_local_and_name_fallbacks() {
    let items = vec![
        raw_item("us-1", "US| ABC HD/RAW", "US: ABC 7 Rivertown"),
        raw_item("us-2", "US| MIAMI HD", "US: Local Bayview"),
        raw_item("us-3", "US| TV ᶜᶦᵗʸ ᴿᴬᵂ", "TV: A3 Rivertown 02 WXYZ"),
        raw_item("us-4", "US| FOX HD", "US: FOX 2 HD [RIVERDALE]"),
        raw_item("nl-1", "NL| ALGEMEEN", "NL: Cloud Radio 101 FM"),
        raw_item("nl-2", "NL| ALGEMEEN", "NL: Stingray Classic"),
        raw_item("nl-3", "NL| ALGEMEEN", "NL: Omroep Noord"),
        raw_item("nl-4", "NL| ALGEMEEN", "NL: MTV"),
    ];
    // Official MTV has genre Entertainment -> must stay `general`, NOT fall back to `music` from name!
    let nl_rules = CountryRules {
        official: vec![official_item(
            "off-mtv",
            "MTV",
            Some(23),
            &["Entertainment"],
            false,
            false,
        )],
        ..Default::default()
    };
    let mut rules = LineupRules::default();
    rules.countries.insert("NL".to_owned(), nl_rules);
    rules
        .countries
        .insert("US".to_owned(), CountryRules::default());

    let channels = lineup(
        &items,
        &rules,
        &HashMap::new(),
        ts_ms("2026-12-30T12:00:00Z"),
    );
    let kinds: HashMap<&str, &str> = channels
        .iter()
        .map(|chan| (chan.name.as_str(), chan.kind.as_str()))
        .collect();
    assert_eq!(kinds["ABC 7 Rivertown"], "regional");
    assert_eq!(kinds["Local Bayview"], "regional");
    assert_eq!(kinds["A3 Rivertown 02 WXYZ"], "regional");
    assert_eq!(kinds["FOX 2 [Riverdale]"], "regional");
    assert_eq!(kinds["Cloud Radio 101 FM"], "radio");
    assert_eq!(kinds["Stingray Classic"], "music");
    assert_eq!(kinds["Omroep Noord"], "regional");
    assert_eq!(kinds["MTV"], "general");
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TrialOfficialRow {
    id: String,
    name: String,
    logical_channel_number: Option<u32>,
    #[serde(default)]
    genre: Vec<String>,
    #[serde(default)]
    is_adult: bool,
    #[serde(default)]
    is_hidden: bool,
}

fn load_trial_official(path: &PathBuf) -> Vec<OfficialChannel> {
    let bytes = fs::read(path).expect("read official json");
    let rows: Vec<TrialOfficialRow> = serde_json::from_slice(&bytes).expect("parse official json");
    rows.into_iter()
        .map(|row| OfficialChannel {
            id: row.id,
            name: row.name,
            number: row.logical_channel_number,
            genres: row.genre,
            is_adult: row.is_adult,
            is_hidden: row.is_hidden,
        })
        .collect()
}

/// Writes every channel to `lineup.tsv` in the trial folder, made with the settings in `COUCH_TV_SETTINGS`.
#[test]
#[ignore = "needs a real list"]
fn trial_with_settings() {
    let folder = PathBuf::from(std::env::var("COUCH_TV_TRIAL").expect("set COUCH_TV_TRIAL"));
    let settings = std::env::var("COUCH_TV_SETTINGS").expect("set COUCH_TV_SETTINGS");
    let settings: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(settings).unwrap()).unwrap();
    let mut rules = LineupRules::default();
    for (word, list) in settings["prefixes"].as_object().unwrap() {
        rules
            .prefixes
            .insert(word.clone(), list.as_str().unwrap().to_owned());
    }
    for (code, country) in settings["countries"].as_object().unwrap() {
        let file = folder.join(format!("{}-channels.json", code.to_lowercase()));
        let mut official = if file.exists() {
            load_trial_official(&file)
        } else {
            Vec::new()
        };
        if country["official_numbers"] == serde_json::Value::Bool(false) {
            for channel in &mut official {
                channel.number = None;
            }
        }
        let aliases = country["aliases"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(id, names)| (id.clone(), serde_json::from_value(names.clone()).unwrap()))
            .collect();
        let numbers = country["numbers"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, number)| {
                (
                    name.clone(),
                    serde_json::from_value(number.clone()).unwrap(),
                )
            })
            .collect();
        rules.countries.insert(
            code.clone(),
            CountryRules {
                official,
                aliases,
                numbers,
            },
        );
    }

    let mut raw: Vec<LiveChannelItem> = Vec::new();
    if let Ok(picked) = fs::read_to_string(folder.join("picked.tsv")) {
        for (idx, line) in picked.lines().enumerate() {
            let (group, name) = line.split_once('\t').unwrap();
            raw.push(raw_item(&format!("hand-{idx:04}"), group, name));
        }
    }
    let only_picked = std::env::var("COUCH_TV_ONLY_PICKED").is_ok();
    if !only_picked {
        let tsv = fs::read_to_string(folder.join("names.tsv")).unwrap();
        for (idx, line) in tsv.lines().enumerate() {
            let (group, name) = line.split_once('\t').unwrap_or((line, ""));
            raw.push(raw_item(&format!("trial-{idx:06}"), group, name));
        }
    }

    let now = std::env::var("COUCH_TV_NOW").unwrap_or_else(|_| "2026-12-30T12:00:00Z".to_owned());
    let channels = lineup(&raw, &rules, &HashMap::new(), ts_ms(&now));
    let mut lines = String::new();
    for chan in &channels {
        let first = chan
            .sources
            .first()
            .and_then(|id| raw.iter().find(|item| &item.id == id));
        let words = [
            chan.list.clone(),
            chan.number.map_or_else(String::new, |num| num.to_string()),
            chan.kind.clone(),
            chan.name.clone(),
            chan.official.clone().unwrap_or_default(),
            chan.sources.len().to_string(),
            chan.id.clone(),
            chan.starts_at
                .and_then(|at| Timestamp::from_millisecond(at).ok())
                .map_or_else(String::new, |at| at.to_string()),
            chan.about.clone().unwrap_or_default(),
            first.map_or_else(String::new, |item| {
                format!("{} :: {}", item.genres.join("/"), item.name)
            }),
        ];
        lines.push_str(&words.join("\t"));
        lines.push('\n');
    }
    let name = if only_picked {
        "lineup-picked.tsv"
    } else {
        "lineup.tsv"
    };
    fs::write(folder.join(name), lines).unwrap();
}

#[test]
#[ignore = "needs a real list"]
fn trial_real_provider_list() {
    let folder = PathBuf::from(
        std::env::var("COUCH_TV_TRIAL").expect("set COUCH_TV_TRIAL to the trial folder"),
    );
    let tsv = fs::read_to_string(folder.join("names.tsv")).expect("read names.tsv");
    let mut raw: Vec<LiveChannelItem> = Vec::new();
    for (idx, line) in tsv.lines().enumerate() {
        let mut parts = line.split('\t');
        let group = parts.next().unwrap_or("");
        let name = parts.next().unwrap_or("");
        raw.push(raw_item(&format!("trial-{idx:06}"), group, name));
    }

    let mut rules = LineupRules::default();
    rules.prefixes.insert("8K".to_owned(), REST.to_owned());
    rules.prefixes.insert("4K".to_owned(), REST.to_owned());
    rules.prefixes.insert("CS".to_owned(), REST.to_owned());

    let mut official_totals: BTreeMap<&str, usize> = BTreeMap::new();
    for (code, file_name) in [
        ("NL", "nl-channels.json"),
        ("BE", "be-channels.json"),
        ("GB", "gb-channels.json"),
    ] {
        let official = load_trial_official(&folder.join(file_name));
        let non_hidden = official.iter().filter(|off| !off.is_hidden).count();
        official_totals.insert(code, non_hidden);
        rules.countries.insert(
            code.to_owned(),
            CountryRules {
                official,
                aliases: HashMap::new(),
                numbers: Vec::new(),
            },
        );
    }

    let now_ms = ts_ms("2026-12-30T12:00:00Z");
    let started = Instant::now();
    let (channels, stats) = lineup_internal(&raw, &rules, &HashMap::new(), now_ms);
    let elapsed = started.elapsed();

    let total_dropped = stats.empty_or_signs
        + stats.headings
        + stats.no_event_slots
        + stats.empty_after_clean
        + stats.events_ended
        + stats.events_no_date
        + stats.events_too_old
        + stats.events_too_far;

    println!(
        "=== TRIAL SUMMARY ({} raw lines -> {} channels in {:?}) ===",
        raw.len(),
        channels.len(),
        elapsed
    );
    println!("Left out total: {total_dropped}");
    println!("  empty/signs-only:   {}", stats.empty_or_signs);
    println!("  headings:           {}", stats.headings);
    println!("  no-event slots:     {}", stats.no_event_slots);
    println!("  empty after clean:  {}", stats.empty_after_clean);
    println!("  events ended:       {}", stats.events_ended);
    println!("  events no day/time: {}", stats.events_no_date);
    println!("  events >6h old:     {}", stats.events_too_old);
    println!("  events >14d ahead:  {}", stats.events_too_far);

    let mut by_list_kind: BTreeMap<&str, BTreeMap<&str, usize>> = BTreeMap::new();
    for chan in &channels {
        *by_list_kind
            .entry(chan.list.as_str())
            .or_default()
            .entry(chan.kind.as_str())
            .or_insert(0) += 1;
    }
    println!("\n=== CHANNELS PER LIST AND KIND ===");
    for (list, kinds) in &by_list_kind {
        let sum: usize = kinds.values().sum();
        let detail: Vec<String> = kinds
            .iter()
            .map(|(kind, cnt)| format!("{kind}:{cnt}"))
            .collect();
        println!("  {list} ({sum}): {}", detail.join(", "));
    }

    println!("\n=== OFFICIAL CHANNELS MATCHED ===");
    for code in ["NL", "GB", "BE"] {
        let matched = channels
            .iter()
            .filter(|chan| chan.list == code && chan.official.is_some())
            .count();
        let total_all = rules
            .countries
            .get(code)
            .map_or(0, |country_rules| country_rules.official.len());
        let total_visible = official_totals.get(code).copied().unwrap_or(0);
        println!(
            "  {code}: {matched} matched (of {total_visible} visible / {total_all} total official)"
        );
    }

    for code in ["NL", "GB", "BE"] {
        println!("\n=== FIRST 40 OF {code} ===");
        for chan in channels.iter().filter(|chan| chan.list == code).take(40) {
            let num_str = chan
                .number
                .map_or_else(|| "EV".to_owned(), |num| format!("{num:4}"));
            let off_mark = if chan.official.is_some() { "*" } else { " " };
            println!(
                "  {num_str}{off_mark} [{:11}] {:36} (sources={})",
                chan.kind,
                chan.name,
                chan.sources.len()
            );
        }
    }

    println!("\n=== SAMPLE EVENTS (NL, GB, BE, US — up to 10 each) ===");
    for code in ["NL", "GB", "BE", "US"] {
        for event in channels
            .iter()
            .filter(|chan| chan.kind == "events" && chan.list == code)
            .take(10)
        {
            let start_str = event
                .starts_at
                .and_then(|stamp| Timestamp::from_millisecond(stamp).ok())
                .map_or_else(|| "?".to_owned(), |stamp| stamp.to_string());
            println!(
                "  [{}] {} | {} | about={:?} (sources={})",
                event.list,
                start_str,
                event.name,
                event.about,
                event.sources.len()
            );
        }
    }

    // Quality audit: print any non-event names with potentially awkward artifacts so we can inspect them.
    let weird: Vec<&Channel> = channels
        .iter()
        .filter(|chan| chan.kind != "events")
        .filter(|chan| {
            chan.name.contains('|')
                || chan.name.contains('◉')
                || chan.name.contains('⚽')
                || chan.name.contains("##")
                || chan.name.ends_with(" HD")
                || chan.name.ends_with(" 4K")
                || chan.name.ends_with(" RAW")
                || chan.name.ends_with(" LQ")
                || chan.name.ends_with(" HEVC")
                || chan.name.contains("  ")
        })
        .collect();
    println!(
        "\n=== AUDIT: {} non-event names with pipe/symbol/quality/double-space ===",
        weird.len()
    );
    for chan in weird.iter().take(40) {
        println!("  [{} {:11}] {:?}", chan.list, chan.kind, chan.name);
    }

    // 100 pseudo-random non-event channel names (deterministic LCG).
    let non_events: Vec<&Channel> = channels
        .iter()
        .filter(|chan| chan.kind != "events")
        .collect();
    println!("\n=== 100 RANDOM CHANNEL NAMES ===");
    let mut state: u64 = 0x5EED_CAFE_BABE_1234;
    let mut picked: HashSet<usize> = HashSet::new();
    let count = non_events.len().min(100);
    while picked.len() < count {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        let idx = usize::try_from(state >> 33).unwrap_or(0) % non_events.len();
        if picked.insert(idx) {
            let chan = non_events[idx];
            println!(
                "  [{} #{:4} {:11}] {} (sources={})",
                chan.list,
                chan.number.unwrap_or(0),
                chan.kind,
                chan.name,
                chan.sources.len()
            );
        }
    }

    // Verify all channel ids are unique!
    let unique_ids: HashSet<&str> = channels.iter().map(|chan| chan.id.as_str()).collect();
    assert_eq!(
        unique_ids.len(),
        channels.len(),
        "every channel must have a unique id"
    );
}

#[test]
fn channel_numbers_are_bounded_and_overflow_leaves_extras_unnumbered() {
    let now = ts_ms("2026-12-30T12:00:00Z");

    // Official numbers outside 1..=99_999 (including u32::MAX) do not count and never loop forever.
    let items = vec![
        raw_item("one", "NL| GENERAL", "NL: Extreme One"),
        raw_item("two", "NL| GENERAL", "NL: Normal Two"),
        raw_item("three", "NL| GENERAL", "NL: Normal Three"),
    ];
    let mut rules = LineupRules::default();
    rules.countries.insert(
        "NL".to_owned(),
        CountryRules {
            official: vec![
                official_item("off-max", "Extreme One", Some(u32::MAX), &[], false, false),
                official_item("off-zero", "Normal Two", Some(0), &[], false, false),
            ],
            numbers: vec![("Normal Three".to_owned(), CHANNEL_NUMBER_MAX + 1)],
            ..Default::default()
        },
    );
    let mut bad_held = HashMap::new();
    bad_held.insert(
        channel_id("NL", "Normal Two"),
        HeldNumber {
            list: "NL".to_owned(),
            number: CHANNEL_NUMBER_MAX + 5,
        },
    );
    let out = lineup(&items, &rules, &bad_held, now);
    let nums: Vec<Option<u32>> = out.iter().map(|chan| chan.number).collect();
    assert_eq!(nums, vec![Some(1), Some(2), Some(3)]);

    // Valid fixed number near the top (99_950): next hundred exceeds 99_999, so extras get None.
    let top_items = vec![
        raw_item("top-1", "NL| GENERAL", "NL: Top Channel"),
        raw_item("top-2", "NL| GENERAL", "NL: Extra One"),
        raw_item("top-3", "NL| GENERAL", "NL: Extra Two"),
    ];
    let mut top_rules = LineupRules::default();
    top_rules.countries.insert(
        "NL".to_owned(),
        CountryRules {
            official: vec![official_item(
                "off-top",
                "Top Channel",
                Some(99_950),
                &[],
                false,
                false,
            )],
            ..Default::default()
        },
    );
    let top_out = lineup(&top_items, &top_rules, &HashMap::new(), now);
    let by_name: HashMap<&str, Option<u32>> = top_out
        .iter()
        .map(|chan| (chan.name.as_str(), chan.number))
        .collect();
    assert_eq!(by_name["Top Channel"], Some(99_950));
    assert_eq!(by_name["Extra One"], None);
    assert_eq!(by_name["Extra Two"], None);

    // Fixed number 99_899 -> next hundred is 99_900; 100 extras fill 99_900..=99_999, 101st gets None.
    let mut edge_items = vec![raw_item("anchor", "NL| GENERAL", "NL: Anchor")];
    for idx in 1..=101_u32 {
        edge_items.push(raw_item(
            &format!("ext-{idx}"),
            "NL| GENERAL",
            &format!("NL: Channel {idx:03}"),
        ));
    }
    let mut edge_rules = LineupRules::default();
    edge_rules.countries.insert(
        "NL".to_owned(),
        CountryRules {
            numbers: vec![("Anchor".to_owned(), 99_899)],
            ..Default::default()
        },
    );
    let edge_out = lineup(&edge_items, &edge_rules, &HashMap::new(), now);
    let numbered_count = edge_out.iter().filter(|chan| chan.number.is_some()).count();
    let unnumbered_count = edge_out.iter().filter(|chan| chan.number.is_none()).count();
    assert_eq!(numbered_count, 101);
    assert_eq!(unnumbered_count, 1);
    assert_eq!(
        edge_out.iter().filter_map(|chan| chan.number).max(),
        Some(CHANNEL_NUMBER_MAX)
    );
}

#[test]
fn folded_small_lists_keep_learned_fields_radio_and_official_merge_winner() {
    let now = ts_ms("2026-12-30T12:00:00Z");
    let mut items = Vec::new();
    // Create 10 large lists so small lists (< 15 non-radio) fold into ZZ.
    for code in ["FR", "ES", "PT", "SE", "DK", "NO", "FI", "PL", "GR", "HR"] {
        for idx in 1..=15 {
            items.push(raw_item(
                &format!("{code}-{idx}"),
                &format!("{code}| GENERAL"),
                &format!("{code}: Canal {idx}"),
            ));
        }
    }
    // Small list IT (3 channels) with Rai 1 (borrowed by NL) and a nonstop channel that says radio.
    items.push(raw_item_with_logo(
        "it-rai",
        "IT| GENERALE",
        "IT: Rai 1 HD",
        "rai-tag",
    ));
    items.push(raw_item("it-radio", "IT| 24/7", "IT: Studio 101 FM"));
    items.push(raw_item("it-other", "IT| GENERALE", "IT: Italia Due"));
    // Another small list AT also has Rai 1 (no official id) -> merges with IT's Rai 1 in ZZ.
    items.push(raw_item("at-rai", "AT| GENERAL", "AT: Rai 1 SD"));
    // Two small lists sharing a channel where both get borrowed official ids, one adult.
    items.push(raw_item_with_logo(
        "ch-late",
        "CH| GENERAL",
        "CH: Late Night",
        "ch-logo",
    ));
    items.push(raw_item("lu-late", "LU| GENERAL", "LU: Late Night"));
    // Donor for a channel borrowed directly into ZZ (candidates will be empty on the borrowed copy).
    items.push(raw_item_with_logo(
        "fr-zz-donor",
        "FR| GENERAL",
        "FR: World News",
        "wn-logo",
    ));

    let mut nl_rules = CountryRules {
        official: vec![
            official_item("off-rai", "Rai 1", Some(74), &["Algemeen"], false, false),
            official_item(
                "off-late1",
                "Late Night",
                Some(75),
                &["Algemeen"],
                false,
                false,
            ),
        ],
        ..Default::default()
    };
    nl_rules
        .aliases
        .insert("off-rai".to_owned(), vec!["IT:Rai 1".to_owned()]);
    nl_rules
        .aliases
        .insert("off-late1".to_owned(), vec!["CH:Late Night".to_owned()]);

    let mut be_rules = CountryRules {
        official: vec![official_item(
            "off-late2",
            "Late Night Adult",
            Some(99),
            &["Adult"],
            true,
            false,
        )],
        ..Default::default()
    };
    be_rules
        .aliases
        .insert("off-late2".to_owned(), vec!["LU:Late Night".to_owned()]);

    let mut zz_rules = CountryRules {
        official: vec![official_item(
            "off-wn",
            "World News",
            Some(12),
            &["News"],
            false,
            false,
        )],
        ..Default::default()
    };
    zz_rules
        .aliases
        .insert("off-wn".to_owned(), vec!["FR:World News".to_owned()]);

    let mut rules = LineupRules::default();
    rules.countries.insert("NL".to_owned(), nl_rules);
    rules.countries.insert("BE".to_owned(), be_rules);
    rules.countries.insert(REST.to_owned(), zz_rules);

    let out = lineup(&items, &rules, &HashMap::new(), now);
    // No channel without sources or name may come out.
    assert!(
        out.iter()
            .all(|chan| !chan.sources.is_empty() && !chan.name.trim().is_empty())
    );

    let zz_chans: HashMap<&str, &Channel> = out
        .iter()
        .filter(|chan| chan.list == REST)
        .map(|chan| (chan.name.as_str(), chan))
        .collect();

    // IT + AT Rai 1 merged in ZZ keeping IT's borrowed official id, logo, and both sources.
    let rai = zz_chans["Rai 1"];
    assert_eq!(rai.official.as_deref(), Some("NL:off-rai"));
    assert_eq!(rai.logo, Some(("it-rai".to_owned(), "rai-tag".to_owned())));
    assert!(rai.sources.contains(&"it-rai".to_owned()));
    assert!(rai.sources.contains(&"at-rai".to_owned()));

    // Nonstop channel saying FM stays radio in ZZ.
    assert_eq!(zz_chans["Studio 101 FM"].kind, "radio");

    // Borrowed channel directly into ZZ keeps its sources, logo, official id, name, and number.
    let world_news = zz_chans["World News"];
    assert_eq!(world_news.official.as_deref(), Some("off-wn"));
    assert_eq!(world_news.number, Some(12));
    assert_eq!(world_news.sources, vec!["fr-zz-donor"]);
    assert_eq!(
        world_news.logo,
        Some(("fr-zz-donor".to_owned(), "wn-logo".to_owned()))
    );

    // Merged CH + LU Late Night: CH came first with an official id, so it wins official id and name.
    assert_eq!(
        zz_chans["Late Night"].official.as_deref(),
        Some("NL:off-late1")
    );
}

#[test]
fn folded_zz_merge_keeps_adult_if_either_is_adult() {
    let now = ts_ms("2026-12-30T12:00:00Z");
    let mut items = Vec::new();
    for code in ["FR", "ES", "PT", "SE", "DK", "NO", "FI", "PL", "GR", "HR"] {
        for idx in 1..=15 {
            items.push(raw_item(
                &format!("{code}-{idx}"),
                &format!("{code}| GENERAL"),
                &format!("{code}: Canal {idx}"),
            ));
        }
    }
    // Channel in ZZ matched to an official adult channel, and same merge_key in small list IT (non-adult).
    items.push(raw_item("zz-adult", "8K| MIX", "Midnight"));
    items.push(raw_item("it-plain", "IT| GENERAL", "IT: Midnight"));
    let mut rules = LineupRules::default();
    rules.prefixes.insert("8K".to_owned(), REST.to_owned());
    rules.countries.insert(
        REST.to_owned(),
        CountryRules {
            official: vec![official_item(
                "zz-off-adult",
                "Midnight Club",
                Some(50),
                &["Lifestyle"],
                true,
                false,
            )],
            aliases: HashMap::from([("zz-off-adult".to_owned(), vec!["Midnight".to_owned()])]),
            ..Default::default()
        },
    );
    let out = lineup(&items, &rules, &HashMap::new(), now);
    let midnight = out
        .iter()
        .find(|chan| chan.list == REST && chan.sources.contains(&"zz-adult".to_owned()))
        .unwrap();
    assert!(midnight.is_adult);
    assert_eq!(midnight.official.as_deref(), Some("zz-off-adult"));
    assert_eq!(midnight.name, "Midnight Club");
    assert_eq!(midnight.kind, "other");
    assert!(midnight.sources.contains(&"it-plain".to_owned()));
}

#[test]
fn official_list_never_swaps_discovery_and_discovery_plus_ids() {
    let now = ts_ms("2026-12-30T12:00:00Z");
    // Put Discovery+ first in provider order so only plain-name priority decides.
    let items = vec![
        raw_item("plus", "UK| DOCUMENTARY", "UK: Discovery+ HD"),
        raw_item("plain", "UK| DOCUMENTARY", "UK: Discovery HD"),
    ];
    let without_official = lineup(&items, &LineupRules::default(), &HashMap::new(), now);
    let id_of = |channels: &[Channel], target: &str| {
        channels
            .iter()
            .find(|chan| chan.name == target)
            .unwrap()
            .id
            .clone()
    };
    let plain_before = id_of(&without_official, "Discovery");
    let plus_before = id_of(&without_official, "Discovery+");
    assert_eq!(plain_before, channel_id("GB", "Discovery"));
    assert_ne!(plain_before, plus_before);

    // Now an official list matches ONLY Discovery+.
    let mut rules = LineupRules::default();
    rules.countries.insert(
        "GB".to_owned(),
        CountryRules {
            official: vec![official_item(
                "off-disc-plus",
                "Discovery+",
                Some(20),
                &["Documentary"],
                false,
                false,
            )],
            ..Default::default()
        },
    );
    let with_official = lineup(&items, &rules, &HashMap::new(), now);
    assert_eq!(id_of(&with_official, "Discovery"), plain_before);
    assert_eq!(id_of(&with_official, "Discovery+"), plus_before);
}

#[test]
fn shared_official_channel_prefers_certain_aliases_over_halves_and_never_mixes() {
    let now = ts_ms("2026-12-30T12:00:00Z");
    let items = vec![
        raw_item("jr", "NL| KIDS", "NL: Disney Jr. HD"),
        raw_item("ver-tv", "NL| ALGEMEEN", "NL: Veronica TV HD"),
    ];
    let mut nl_rules = CountryRules {
        official: vec![official_item(
            "off-ver",
            "Veronica / Disney Jr.",
            Some(8),
            &["Algemeen"],
            false,
            false,
        )],
        ..Default::default()
    };
    nl_rules
        .aliases
        .insert("off-ver".to_owned(), vec!["Veronica TV".to_owned()]);
    let mut rules = LineupRules::default();
    rules.countries.insert("NL".to_owned(), nl_rules);

    let out = lineup(&items, &rules, &HashMap::new(), now);
    assert_eq!(
        out.len(),
        2,
        "standalone Disney Jr. must not merge: {out:?}"
    );
    let veronica = out
        .iter()
        .find(|chan| chan.official.as_deref() == Some("off-ver"))
        .unwrap();
    let disney = out.iter().find(|chan| chan.official.is_none()).unwrap();
    assert_eq!(veronica.sources, vec!["ver-tv"]);
    assert_eq!(disney.sources, vec!["jr"]);
    assert_eq!(disney.name, "Disney Jr.");

    // When no certain name exists at the provider, only the first matching half counts, alone.
    let half_items = vec![
        raw_item("ver-only", "NL| ALGEMEEN", "NL: Veronica HD"),
        raw_item("jr-only", "NL| KIDS", "NL: Disney Jr. HD"),
    ];
    let mut half_rules = LineupRules::default();
    half_rules.countries.insert(
        "NL".to_owned(),
        CountryRules {
            official: vec![official_item(
                "off-ver",
                "Veronica / Disney Jr.",
                Some(8),
                &["Algemeen"],
                false,
                false,
            )],
            ..Default::default()
        },
    );
    let half_out = lineup(&half_items, &half_rules, &HashMap::new(), now);
    assert_eq!(
        half_out.len(),
        2,
        "halves must not merge together: {half_out:?}"
    );
    let matched = half_out
        .iter()
        .find(|chan| chan.official.as_deref() == Some("off-ver"))
        .unwrap();
    assert_eq!(matched.sources, vec!["ver-only"]);
}

#[test]
fn bracketed_country_does_not_overwrite_explicit_timezone_in_events() {
    let mut rules = LineupRules::default();
    rules
        .countries
        .insert("GB".to_owned(), CountryRules::default());
    rules
        .countries
        .insert("NL".to_owned(), CountryRules::default());

    let winter_now = ts_ms("2026-12-30T12:00:00Z");
    let winter_items = vec![
        raw_item(
            "w1",
            "UK| MAX PPV",
            "NEXT | WINTER CET UK | Wed 30 Dec 20:20 CET (UK) | 8K EXCLUSIVE | UK: MAX PPV 1",
        ),
        raw_item(
            "w2",
            "UK| MAX PPV",
            "NEXT | WINTER ONLY UK | Wed 30 Dec 20:20 (UK) | 8K EXCLUSIVE | UK: MAX PPV 2",
        ),
        raw_item(
            "w3",
            "UK| DAZN PPV",
            "Next | Pipe Numeric CET UK | Cup | 2026-12-30 | 20:20 CET (UK) | 8K EXCLUSIVE | GB: DAZN PPV 1",
        ),
        raw_item(
            "w4",
            "UK| DAZN PPV",
            "Next | Pipe Numeric CET NL | Cup | 2026-12-30 | 20:20 CET (NL) | 8K EXCLUSIVE | GB: DAZN PPV 2",
        ),
    ];
    let winter_out = lineup(&winter_items, &rules, &HashMap::new(), winter_now);
    let winter_map: HashMap<&str, Option<i64>> = winter_out
        .iter()
        .map(|chan| (chan.name.as_str(), chan.starts_at))
        .collect();
    assert_eq!(
        winter_map["Winter CET UK"],
        Some(ts_ms("2026-12-30T19:20:00Z"))
    );
    assert_eq!(
        winter_map["Winter Only UK"],
        Some(ts_ms("2026-12-30T20:20:00Z"))
    );
    assert_eq!(
        winter_map["Pipe Numeric CET UK"],
        Some(ts_ms("2026-12-30T19:20:00Z"))
    );
    assert_eq!(
        winter_map["Pipe Numeric CET NL"],
        Some(ts_ms("2026-12-30T19:20:00Z"))
    );

    let summer_now = ts_ms("2026-07-15T12:00:00Z");
    let summer_items = vec![
        raw_item(
            "s1",
            "UK| MAX PPV",
            "NEXT | SUMMER UTC UK | Wed 15 Jul 17:00 UTC (UK) | 8K EXCLUSIVE | UK: MAX PPV 1",
        ),
        raw_item(
            "s2",
            "UK| MAX PPV",
            "NEXT | SUMMER ONLY UK | Wed 15 Jul 17:00 (UK) | 8K EXCLUSIVE | UK: MAX PPV 2",
        ),
        raw_item(
            "s3",
            "UK| DAZN PPV",
            "Next | Pipe Numeric GMT UK | Cup | 2026-07-15 | 17:00 GMT (UK) | 8K EXCLUSIVE | GB: DAZN PPV 1",
        ),
        raw_item(
            "s4",
            "UK| DAZN PPV",
            "Next | Pipe Numeric Only UK | Cup | 2026-07-15 | 17:00 (UK) | 8K EXCLUSIVE | GB: DAZN PPV 2",
        ),
    ];
    let summer_out = lineup(&summer_items, &rules, &HashMap::new(), summer_now);
    let summer_map: HashMap<&str, Option<i64>> = summer_out
        .iter()
        .map(|chan| (chan.name.as_str(), chan.starts_at))
        .collect();
    assert_eq!(
        summer_map["Summer UTC UK"],
        Some(ts_ms("2026-07-15T17:00:00Z"))
    );
    assert_eq!(
        summer_map["Summer Only UK"],
        Some(ts_ms("2026-07-15T16:00:00Z"))
    );
    assert_eq!(
        summer_map["Pipe Numeric GMT UK"],
        Some(ts_ms("2026-07-15T17:00:00Z"))
    );
    assert_eq!(
        summer_map["Pipe Numeric Only UK"],
        Some(ts_ms("2026-07-15T16:00:00Z"))
    );
}

#[test]
fn held_number_of_missing_channel_only_reserves_its_own_list() {
    let now = ts_ms("2026-12-30T12:00:00Z");
    let mut rules = LineupRules::default();
    rules.countries.insert(
        "DE".to_owned(),
        CountryRules {
            official: vec![official_item("de-1", "ARD", Some(1), &[], false, false)],
            ..Default::default()
        },
    );
    rules.countries.insert(
        "NL".to_owned(),
        CountryRules {
            official: vec![official_item("nl-1", "NPO 1", Some(1), &[], false, false)],
            ..Default::default()
        },
    );

    // Missing channel in DE held number 100.
    let mut held = HashMap::new();
    held.insert(
        channel_id("DE", "Gone German"),
        HeldNumber {
            list: "DE".to_owned(),
            number: 100,
        },
    );

    let items = vec![
        raw_item("de-ard", "DE| GENERAL", "DE: ARD"),
        raw_item("de-new", "DE| GENERAL", "DE: New German"),
        raw_item("nl-npo", "NL| GENERAL", "NL: NPO 1"),
        raw_item("nl-new", "NL| GENERAL", "NL: New Dutch"),
    ];
    let out = lineup(&items, &rules, &held, now);
    let num_of = |list: &str, name: &str| {
        out.iter()
            .find(|chan| chan.list == list && chan.name == name)
            .unwrap()
            .number
    };
    assert_eq!(num_of("DE", "New German"), Some(101), "DE skips held 100");
    assert_eq!(
        num_of("NL", "New Dutch"),
        Some(100),
        "NL is not blocked by DE"
    );
}

#[test]
fn official_channel_ids_with_colon_are_ignored() {
    let now = ts_ms("2026-12-30T12:00:00Z");
    let items = vec![
        raw_item("one", "NL| GENERAL", "NL: Colon Channel"),
        raw_item("two", "NL| GENERAL", "NL: Clean Channel"),
    ];
    let mut rules = LineupRules::default();
    rules.countries.insert(
        "NL".to_owned(),
        CountryRules {
            official: vec![
                official_item("DE:42", "Colon Channel", Some(42), &[], false, false),
                official_item("NL_43", "Clean Channel", Some(43), &[], false, false),
            ],
            ..Default::default()
        },
    );
    let out = lineup(&items, &rules, &HashMap::new(), now);
    let colon = out
        .iter()
        .find(|chan| chan.name == "Colon Channel")
        .unwrap();
    let clean = out
        .iter()
        .find(|chan| chan.name == "Clean Channel")
        .unwrap();
    assert_eq!(colon.official, None);
    assert_eq!(clean.official.as_deref(), Some("NL_43"));
}
