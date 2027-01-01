//! Service-level checks for Live TV lineup, official guides, held numbers, text cleaning, and search.
use super::*;
use couch::live::ChannelSearch;

#[test]
#[ignore = "run in --release to measure 12,000-channel 3-letter search latency"]
fn benchmark_twelve_thousand_channels_search_latency() {
    let now_ms = 1_798_515_000_000_i64;
    let countries = ["NL", "BE", "DE", "GB", "FR", "ES", "IT", "US", "TR", "ZZ"];
    let mut channels = Vec::with_capacity(12_000);
    let mut official_programs: HashMap<String, couch::tv_guides::CountryPrograms> = HashMap::new();

    for idx in 0..12_000_u32 {
        let list = countries[usize::try_from(idx).unwrap() % countries.len()];
        let kind = LINEUP_KINDS[usize::try_from(idx).unwrap() % LINEUP_KINDS.len()];
        let off_id = if idx < 1700 {
            Some(format!("{list}_{idx:04}"))
        } else {
            None
        };
        let mut channel = make_channel(
            &format!("ch-{idx:016x}"),
            list,
            if kind == "events" {
                None
            } else {
                Some(idx / 10 + 1)
            },
            &format!("{list} Broadcast Channel {idx}"),
            kind,
            off_id.as_deref(),
            false,
        );
        channel.logo = Some((format!("c100000000000000{idx:016x}"), format!("tag-{idx}")));
        channel.sources.push(format!("a200000000000000{idx:016x}"));
        if kind == "events" {
            channel.about = Some("Championship Round 12".to_owned());
            channel.starts_at = Some(now_ms + 3_600_000);
        }
        if let Some(official) = off_id {
            let mut progs = Vec::with_capacity(12);
            for slot in -2_i64..10 {
                progs.push(Programme {
                    name: format!("Show {idx} Slot {slot}"),
                    episode: Some(format!("Episode {}", (slot + 5))),
                    synopsis: None,
                    start_ms: now_ms + slot * 1_800_000,
                    end_ms: now_ms + (slot + 1) * 1_800_000,
                });
            }
            official_programs
                .entry(list.to_owned())
                .or_default()
                .insert(official, progs);
        }
        channels.push(channel);
    }

    let mut aio_programs = HashMap::new();
    for idx in 1700..2000_u32 {
        let mut progs = Vec::with_capacity(8);
        for slot in -1_i64..7 {
            progs.push(Programme {
                name: format!("AIO Show {idx} Slot {slot}"),
                episode: None,
                synopsis: Some("Short fallback overview text.".to_owned()),
                start_ms: now_ms + slot * 1_800_000,
                end_ms: now_ms + (slot + 1) * 1_800_000,
            });
        }
        aio_programs.insert(format!("ch-{idx:016x}"), progs);
    }

    let stored = StoredLiveLineup {
        rules: LIVE_RULES,
        clock: GuideClock::Utc,
        config_hash: "bench".to_owned(),
        official_hash: "bench".to_owned(),
        channels,
        aio_programs,
        channels_at: now_ms,
        guide_at: now_ms,
    };
    let index = HouseholdLiveIndex::build_with_resolver("home", "NL", stored, |_, _| (false, None));
    let events =
        OfficialEventsSnapshot::from_programs(official_programs, HashMap::new(), HashMap::new());
    let mut cfg = TvGuidesConfig::default();
    for country in countries {
        cfg.countries.insert(
            country.to_owned(),
            CountryGuideConfig {
                events: Some("https://b.example/events/{start}".to_owned()),
                hosts: vec!["b.example".to_owned()],
                ..CountryGuideConfig::default()
            },
        );
    }

    let with_progs = index
        .channels
        .iter()
        .filter(|chan| !index.programs_for(chan, &events, &cfg).is_empty())
        .count();
    assert!(
        with_progs >= 1500,
        "only {with_progs} channels with programmes"
    );

    for raw_query in ["xyz", "sho", "epi", "nlb"] {
        let query = ChannelSearch::new(raw_query).unwrap();
        let warm = index.search(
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
        let iterations = 100_u32;
        let mut best = Duration::MAX;
        let mut worst = Duration::ZERO;
        let started_all = Instant::now();
        for _ in 0..iterations {
            let started = Instant::now();
            let page = index.search(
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
            let elapsed = started.elapsed();
            best = best.min(elapsed);
            worst = worst.max(elapsed);
            assert_eq!(page.channels.len(), warm.channels.len());
        }
        let avg_ms = started_all.elapsed().as_secs_f64() * 1000.0 / f64::from(iterations);
        let best_ms = best.as_secs_f64() * 1000.0;
        let worst_ms = worst.as_secs_f64() * 1000.0;
        let ids: Vec<&str> = warm.channels.iter().map(|chan| chan.id.as_str()).collect();
        eprintln!(
            "SEARCH BENCH (12,000 ch, {with_progs} with progs) q={raw_query:?}: avg={avg_ms:.3} ms (best={best_ms:.3} ms, worst={worst_ms:.3} ms) hits={} ids={ids:?}",
            warm.channels.len()
        );
    }
}

#[test]
fn settings_changes_prune_stale_guides_and_refetch_without_if_none_match() {
    let mock = MockTvServer::start();
    let hosts = vec![
        "guide-a.example".to_owned(),
        "guide-b.example".to_owned(),
        "pic.example".to_owned(),
    ];
    let mut countries = BTreeMap::new();
    countries.insert(
        "IT".to_owned(),
        CountryGuideConfig {
            known: BTreeMap::from([("SV01".to_owned(), "Rai 1".to_owned())]),
            picture: Some("http://pic.example/pic/{id}".to_owned()),
            events: Some("http://guide-b.example/events/{start}".to_owned()),
            hosts: hosts.clone(),
            ..CountryGuideConfig::default()
        },
    );
    countries.insert(
        "NL".to_owned(),
        CountryGuideConfig {
            channels: Some("http://guide-a.example/v2/channels".to_owned()),
            events: Some("http://guide-b.example/events/{start}".to_owned()),
            hosts,
            ..CountryGuideConfig::default()
        },
    );
    let mut couch = Couch::start_custom(|config, _, _| {
        config.tv_guides = TvGuidesConfig {
            countries,
            prefixes: BTreeMap::new(),
        };
    });
    attach_mock_routes(&couch, mock.addr);
    let home = couch.connect("home");
    let token = home.header;
    let now = couch.refresher.library.store.clock_ms();
    let from = now.div_euclid(1000) - 600;

    *mock.state.channels_body.lock().unwrap() = serde_json::to_vec(&json!([
        { "id": "NL_1", "name": "Beacon 1", "logicalChannelNumber": 1 }
    ]))
    .unwrap();
    serve_guide(
        &mock,
        now,
        "\"same-etag\"",
        &json!([
            { "channelId": "SV01", "events": [{ "title": "Rai Uno Show", "startTime": from, "endTime": from + 7200 }] },
            { "channelId": "SV02", "events": [{ "title": "Rai Due Show", "startTime": from, "endTime": from + 7200 }] },
            { "channelId": "NL_1", "events": [{ "title": "Beacon Bulletin", "startTime": from, "endTime": from + 7200 }] }
        ]),
    );
    *couch.upstream.override_live_channels.lock().unwrap() = Some(vec![
        provider_channel(1, "IT| GENERAL", "IT: Rai 1 HD"),
        provider_channel(2, "IT| GENERAL", "IT: Rai 2 HD"),
        provider_channel(3, "NL| GENERAL", "NL: Beacon 1 HD"),
    ]);

    assert!(couch.refresher.library.refresh_tv_guides());
    assert!(
        couch
            .refresher
            .library
            .refresh_live_tv(&Aio::owner("home"))
            .unwrap()
    );
    let before = couch.refresher.library.tv_guides.events_snapshot();
    assert_eq!(before.programs_for("IT", "SV01")[0].name, "Rai Uno Show");
    assert!(before.programs_for("IT", "SV02").is_empty());
    assert_eq!(before.programs_for("NL", "NL_1")[0].name, "Beacon Bulletin");

    // 1. Add SV02 to IT.known and restart while NL keeps its settings and upstream keeps the same ETag!
    couch
        .config
        .tv_guides
        .countries
        .get_mut("IT")
        .unwrap()
        .known
        .insert("SV02".to_owned(), "Rai 2".to_owned());
    couch.restart();
    attach_mock_routes(&couch, mock.addr);

    // Immediately after restart: NL kept everything; IT's old filtered block was pruned!
    let after_start = couch.refresher.library.tv_guides.events_snapshot();
    assert_eq!(
        after_start.programs_for("NL", "NL_1")[0].name,
        "Beacon Bulletin"
    );
    assert!(after_start.programs_for("IT", "SV01").is_empty());

    // Refresh now: NL does NOT hit upstream (fresh), while IT fetches WITHOUT If-None-Match and gets SV02!
    mock.state.channels_hits.store(0, Ordering::SeqCst);
    mock.state.events_asked.lock().unwrap().clear();
    couch.refresher.library.refresh_tv_guides();
    assert_eq!(
        mock.state.channels_hits.load(Ordering::SeqCst),
        0,
        "unchanged NL channels must not refetch"
    );
    let asked = mock.state.events_asked.lock().unwrap().clone();
    assert!(!asked.is_empty(), "IT must refetch after known changed");
    assert!(
        asked.iter().all(|(_, inm)| inm.is_none()),
        "IT must not send old If-None-Match after known changed: {asked:?}"
    );
    let after_refetch = couch.refresher.library.tv_guides.events_snapshot();
    assert_eq!(
        after_refetch.programs_for("IT", "SV02")[0].name,
        "Rai Due Show"
    );

    // 2. Replace IT.known with SV03 (which has NO programmes in the upstream block) and restart:
    // old SV01/SV02 rows must be gone and must not act as "earlier" to reject the empty reply.
    let it_cfg = couch.config.tv_guides.countries.get_mut("IT").unwrap();
    it_cfg.known.clear();
    it_cfg.known.insert("SV03".to_owned(), "Rai 3".to_owned());
    // Also remove `channels` from NL (keeping NL in countries with `numbers` only).
    let nl_cfg = couch.config.tv_guides.countries.get_mut("NL").unwrap();
    nl_cfg.channels = None;
    nl_cfg.numbers.insert("Beacon 1".to_owned(), 1);
    couch.restart();
    attach_mock_routes(&couch, mock.addr);

    assert!(
        couch
            .refresher
            .library
            .store
            .official_channels("NL")
            .unwrap()
            .is_none(),
        "removing channels from NL must delete stored tv_official_channels row"
    );
    assert!(
        couch
            .refresher
            .library
            .tv_guides
            .channels_snapshot()
            .get("NL", "NL_1")
            .is_none()
    );
    assert!(
        couch
            .refresher
            .library
            .tv_guides
            .events_snapshot()
            .programs_for("IT", "SV01")
            .is_empty()
    );
    // Refresh saves IT's empty block (not blocked by old SV01/SV02 as "earlier").
    couch.refresher.library.refresh_tv_guides();
    let active_blocks = active_event_blocks(couch.refresher.library.store.clock_ms(), 6);
    assert!(
        couch
            .refresher
            .library
            .store
            .official_events_block("IT", active_blocks[0])
            .unwrap()
            .is_some(),
        "empty block for new known id must be saved without being rejected by removed ids"
    );

    let device = couch.device(&token);
    let page = device.page("/api/live?profile=home&list=NL");
    assert_eq!(page["list"], "NL");
}

#[test]
fn old_official_programmes_do_not_crowd_out_now_and_next_over_http() {
    let mock = MockTvServer::start();
    let hosts = vec!["guide-a.example".to_owned(), "guide-b.example".to_owned()];
    let mut countries = BTreeMap::new();
    countries.insert(
        "NL".to_owned(),
        CountryGuideConfig {
            channels: Some("http://guide-a.example/v2/channels".to_owned()),
            events: Some("http://guide-b.example/events/{start}".to_owned()),
            event_hours: 24,
            hosts,
            ..CountryGuideConfig::default()
        },
    );
    let couch = Couch::start_custom(|config, _, _| {
        config.tv_guides = TvGuidesConfig {
            countries,
            prefixes: BTreeMap::new(),
        };
    });
    attach_mock_routes(&couch, mock.addr);
    let home = couch.connect("home");
    let now_ms = couch.refresher.library.store.clock_ms();
    let now_sec = now_ms.div_euclid(1000);

    *mock.state.channels_body.lock().unwrap() = serde_json::to_vec(&json!([
        { "id": "NL_KIDS", "name": "Kids Short", "logicalChannelNumber": 1 }
    ]))
    .unwrap();
    // 230 short 10-minute shows that ended more than an hour ago, followed by Now and Next.
    let mut raw_events = Vec::new();
    let first_start = now_sec - 4_000 - 230 * 600;
    for idx in 0..230_i64 {
        raw_events.push(json!({
            "title": format!("Old Cartoon {idx}"),
            "startTime": first_start + idx * 600,
            "endTime": first_start + (idx + 1) * 600
        }));
    }
    raw_events.push(json!({
        "title": "Live Now Cartoon",
        "startTime": now_sec - 300,
        "endTime": now_sec + 300
    }));
    raw_events.push(json!({
        "title": "Coming Next Cartoon",
        "startTime": now_sec + 300,
        "endTime": now_sec + 900
    }));
    let body = serde_json::to_vec(&json!({
        "entries": [{ "channelId": "NL_KIDS", "events": raw_events }]
    }))
    .unwrap();
    {
        let mut blocks = mock.state.events_by_stamp.lock().unwrap();
        for start in active_event_blocks(now_ms, 24) {
            blocks.insert(
                format_block_start(start).unwrap(),
                MockEventBlock {
                    etag: "\"day-1\"".to_owned(),
                    body: body.clone(),
                },
            );
        }
    }
    *couch.upstream.override_live_channels.lock().unwrap() =
        Some(vec![provider_channel(1, "NL| KIDS", "NL: Kids Short HD")]);

    assert!(couch.refresher.library.refresh_tv_guides());
    assert!(
        couch
            .refresher
            .library
            .refresh_live_tv(&Aio::owner("home"))
            .unwrap()
    );

    let page = home.page("/api/live?profile=home&list=NL");
    assert_eq!(page["channels"][0]["now"]["name"], "Live Now Cartoon");
    assert_eq!(page["channels"][0]["next"]["name"], "Coming Next Cartoon");
}

#[test]
fn halved_official_channel_list_is_rejected_until_three_days_pass() {
    let mock = MockTvServer::start();
    let mut countries = BTreeMap::new();
    countries.insert(
        "NL".to_owned(),
        CountryGuideConfig {
            channels: Some("http://guide-a.example/v2/channels".to_owned()),
            hosts: vec!["guide-a.example".to_owned()],
            ..CountryGuideConfig::default()
        },
    );
    let couch = Couch::start_custom(|config, _, _| {
        config.tv_guides = TvGuidesConfig {
            countries,
            prefixes: BTreeMap::new(),
        };
    });
    attach_mock_routes(&couch, mock.addr);
    let library = &couch.refresher.library;
    library.tv_guides.set_test_retry_wait(Duration::ZERO);
    let make_official_list = |count: u32| -> Vec<u8> {
        let entries: Vec<Value> = (1..=count)
            .map(|num| {
                json!({
                    "id": format!("NL_{num}"),
                    "name": format!("Channel {num}"),
                    "logicalChannelNumber": num
                })
            })
            .collect();
        serde_json::to_vec(&entries).unwrap()
    };

    // Initial full list: 10 official channels.
    *mock.state.channels_body.lock().unwrap() = make_official_list(10);
    *mock.state.channels_etag.lock().unwrap() = "\"full-10\"".to_owned();
    assert!(library.refresh_tv_guides());
    assert_eq!(
        library.tv_guides.channels_snapshot().by_country["NL"].len(),
        10
    );

    // 13 hours later: list drops to 4 (< half of 10) -> rejected like an empty list!
    library.store.advance_test_clock(Duration::from_hours(13));
    *mock.state.channels_body.lock().unwrap() = make_official_list(4);
    *mock.state.channels_etag.lock().unwrap() = "\"halved-4\"".to_owned();
    let hits_before = mock.state.channels_hits.load(Ordering::SeqCst);
    assert!(!library.refresh_tv_guides());
    assert!(mock.state.channels_hits.load(Ordering::SeqCst) > hits_before);
    assert_eq!(
        library.tv_guides.channels_snapshot().by_country["NL"].len(),
        10,
        "halved list within 3 days must keep earlier 10 channels"
    );

    // 30 more hours later (43h total < 72h): still rejected.
    library.store.advance_test_clock(Duration::from_hours(30));
    assert!(!library.refresh_tv_guides());
    assert_eq!(
        library.tv_guides.channels_snapshot().by_country["NL"].len(),
        10
    );

    // 30 more hours later (73h total >= 72h): 3 days passed, new 4-channel list is taken!
    library.store.advance_test_clock(Duration::from_hours(30));
    assert!(library.refresh_tv_guides());
    assert_eq!(
        library.tv_guides.channels_snapshot().by_country["NL"].len(),
        4
    );
}

#[test]
fn backward_clock_jump_makes_channels_events_and_backoff_due() {
    let mock = MockTvServer::start();
    let hosts = vec!["guide-a.example".to_owned(), "guide-b.example".to_owned()];
    let mut countries = BTreeMap::new();
    countries.insert(
        "NL".to_owned(),
        CountryGuideConfig {
            channels: Some("http://guide-a.example/v2/channels".to_owned()),
            events: Some("http://guide-b.example/events/{start}".to_owned()),
            hosts,
            ..CountryGuideConfig::default()
        },
    );
    let couch = Couch::start_custom(|config, _, _| {
        config.tv_guides = TvGuidesConfig {
            countries,
            prefixes: BTreeMap::new(),
        };
    });
    attach_mock_routes(&couch, mock.addr);
    let library = &couch.refresher.library;
    // Keep default 5-minute backoff active to verify clock step back clears backoff too.
    let base_ms = library.store.clock_ms();
    // Pick a time inside the current 6h block so +10 minutes stays in the exact same block.
    let block_secs = active_event_blocks(base_ms, 6)[0];
    let earlier_ms = block_secs * 1000 + 600_000;
    let future_ms = earlier_ms + 600_000;

    *mock.state.channels_body.lock().unwrap() = serde_json::to_vec(&json!([
        { "id": "NL_1", "name": "Beacon 1", "logicalChannelNumber": 1 }
    ]))
    .unwrap();
    serve_guide(
        &mock,
        future_ms,
        "\"ev-v1\"",
        &json!([{
            "channelId": "NL_1",
            "events": [{ "title": "Show", "startTime": block_secs, "endTime": block_secs + 7200 }]
        }]),
    );

    // Fetch while clock is ahead (`future_ms`).
    assert!(
        library
            .tv_guides
            .refresh_due(&library.store, future_ms, || false)
    );
    let ch_hits = mock.state.channels_hits.load(Ordering::SeqCst);
    let ev_hits = mock.state.events_hits.load(Ordering::SeqCst);

    // Clock steps back to `earlier_ms` (< stored checked_at): both channels and events count as due!
    library
        .tv_guides
        .refresh_due(&library.store, earlier_ms, || false);
    assert!(
        mock.state.channels_hits.load(Ordering::SeqCst) > ch_hits,
        "channels must be due when stored checked_at lies in the future"
    );
    assert!(
        mock.state.events_hits.load(Ordering::SeqCst) > ev_hits,
        "events must be due when stored checked_at lies in the future"
    );

    // Trigger failure at `future_ms + 13h`, then step clock back 10s (still within 5m forward backoff).
    let fail_ms = future_ms + 13 * 3_600_000;
    mock.state.channels_status.store(503, Ordering::SeqCst);
    library
        .tv_guides
        .refresh_due(&library.store, fail_ms, || false);
    let hits_after_fail = mock.state.channels_hits.load(Ordering::SeqCst);
    // Normal forward time (+10s) stays in backoff.
    mock.state.channels_status.store(200, Ordering::SeqCst);
    *mock.state.channels_etag.lock().unwrap() = "\"ch-v2\"".to_owned();
    library
        .tv_guides
        .refresh_due(&library.store, fail_ms + 10_000, || false);
    assert_eq!(
        mock.state.channels_hits.load(Ordering::SeqCst),
        hits_after_fail,
        "forward 10s must remain in backoff"
    );
    // Backward clock jump (-10s before failure moment) is immediately due!
    library
        .tv_guides
        .refresh_due(&library.store, fail_ms - 10_000, || false);
    assert!(
        mock.state.channels_hits.load(Ordering::SeqCst) > hits_after_fail,
        "backward clock jump must treat backoff as due"
    );
}

#[test]
fn held_numbers_are_scoped_per_list_across_refresh_and_restart() {
    let mut couch = Couch::start();
    let home = couch.connect("home");
    let token = home.header.clone();
    let owner = Aio::owner("home");

    *couch.upstream.override_live_channels.lock().unwrap() = Some(vec![
        provider_channel(1, "DE| GENERAL", "DE: German One"),
        provider_channel(2, "DE| GENERAL", "DE: German Two"),
        provider_channel(3, "NL| GENERAL", "NL: Dutch One"),
    ]);
    assert!(couch.refresher.library.refresh_live_tv(&owner).unwrap());

    let nums_for = |device: &crate::common::Device<'_>, list: &str| -> HashMap<String, u64> {
        device.page(&format!("/api/live?profile=home&list={list}"))["channels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|chan| {
                (
                    chan["name"].as_str().unwrap().to_owned(),
                    chan["number"].as_u64().unwrap(),
                )
            })
            .collect()
    };
    assert_eq!(nums_for(&home, "DE")["German Two"], 2);
    assert_eq!(nums_for(&home, "NL")["Dutch One"], 1);

    // DE #2 (German Two) disappears; NL gets a new channel (Dutch Two) and DE gets German Three.
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_hours(7));
    *couch.upstream.override_live_channels.lock().unwrap() = Some(vec![
        provider_channel(1, "DE| GENERAL", "DE: German One"),
        provider_channel(4, "DE| GENERAL", "DE: German Three"),
        provider_channel(3, "NL| GENERAL", "NL: Dutch One"),
        provider_channel(5, "NL| GENERAL", "NL: Dutch Two"),
    ]);
    assert!(couch.refresher.library.refresh_live_tv(&owner).unwrap());

    let de_nums = nums_for(&home, "DE");
    let nl_nums = nums_for(&home, "NL");
    assert_eq!(
        de_nums["German Three"], 3,
        "DE must skip held #2 for missing German Two"
    );
    assert_eq!(
        nl_nums["Dutch Two"], 2,
        "NL must NOT be blocked by DE's held #2"
    );

    // Restart and bring German Two back -> reclaims #2 in DE while NL keeps #2 for Dutch Two!
    couch.restart();
    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_hours(14));
    *couch.upstream.override_live_channels.lock().unwrap() = Some(vec![
        provider_channel(1, "DE| GENERAL", "DE: German One"),
        provider_channel(2, "DE| GENERAL", "DE: German Two"),
        provider_channel(4, "DE| GENERAL", "DE: German Three"),
        provider_channel(3, "NL| GENERAL", "NL: Dutch One"),
        provider_channel(5, "NL| GENERAL", "NL: Dutch Two"),
    ]);
    assert!(couch.refresher.library.refresh_live_tv(&owner).unwrap());
    let device = couch.device(&token);
    assert_eq!(nums_for(&device, "DE")["German Two"], 2);
    assert_eq!(nums_for(&device, "NL")["Dutch Two"], 2);
}

#[test]
fn nonstop_number_and_lists_without_ordinary_channels_work_over_http() {
    let couch = Couch::start();
    let home = couch.connect("home");
    let now = couch.refresher.library.store.clock_ms();

    let mut ev_xx = make_channel(
        "ch-0000000000002001",
        "XX",
        None,
        "XX Event Match",
        "events",
        None,
        false,
    );
    ev_xx.starts_at = Some(now + 3_600_000);
    let mut ev_yy = make_channel(
        "ch-0000000000003001",
        "YY",
        None,
        "YY Event Only",
        "events",
        None,
        false,
    );
    ev_yy.starts_at = Some(now + 3_600_000);

    let channels = vec![
        make_channel(
            "ch-0000000000000001",
            "NL",
            Some(1),
            "Dutch One",
            "general",
            None,
            false,
        ),
        make_channel(
            "ch-0000000000000901",
            "NL",
            Some(901),
            "Nonstop SciFi",
            "nonstop",
            None,
            false,
        ),
        ev_xx,
        make_channel(
            "ch-0000000000002002",
            "XX",
            Some(7),
            "XX Nonstop",
            "nonstop",
            None,
            false,
        ),
        ev_yy,
    ];
    couch
        .refresher
        .library
        .set_test_live_lineup(
            "home",
            StoredLiveLineup {
                rules: LIVE_RULES,
                clock: GuideClock::Utc,
                config_hash: String::new(),
                official_hash: String::new(),
                channels,
                aio_programs: HashMap::new(),
                channels_at: now,
                guide_at: now,
            },
        )
        .unwrap();

    // number= finds nonstop channel with kind: "nonstop".
    let by_num = home.page("/api/live?profile=home&list=NL&number=901");
    assert_eq!(by_num["kind"], "nonstop");
    assert_eq!(by_num["found"]["id"], "ch-0000000000000901");
    assert_eq!(by_num["channels"][0]["name"], "Nonstop SciFi");

    // List with events + nonstop (no ordinary): default and explicit kind=all answer with nonstop.
    for path in [
        "/api/live?profile=home&list=XX",
        "/api/live?profile=home&list=XX&kind=all",
    ] {
        let page = home.page(path);
        assert_eq!(page["kind"], "nonstop", "{path}");
        assert_eq!(page["channels"][0]["name"], "XX Nonstop", "{path}");
    }

    // List with events only: kind=all answers with events.
    let yy_page = home.page("/api/live?profile=home&list=YY");
    assert_eq!(yy_page["kind"], "events");
    assert_eq!(yy_page["channels"][0]["name"], "YY Event Only");
}

#[test]
fn extreme_numbers_colon_ids_zz_borrowed_and_dirty_aio_synopsis_over_http() {
    let mock = MockTvServer::start();
    let hosts = vec![
        "guide-a.example".to_owned(),
        "guide-b.example".to_owned(),
        "pic.example".to_owned(),
    ];
    let mut countries = BTreeMap::new();
    countries.insert(
        "NL".to_owned(),
        CountryGuideConfig {
            channels: Some("http://guide-a.example/v2/channels".to_owned()),
            events: Some("http://guide-b.example/events/{start}".to_owned()),
            hosts,
            aliases: BTreeMap::from([("NL_RAI".to_owned(), vec!["IT:Rai 1".to_owned()])]),
            ..CountryGuideConfig::default()
        },
    );
    let couch = Couch::start_custom(|config, _, _| {
        config.tv_guides = TvGuidesConfig {
            countries,
            prefixes: BTreeMap::new(),
        };
    });
    attach_mock_routes(&couch, mock.addr);
    let home = couch.connect("home");
    let now = couch.refresher.library.store.clock_ms();
    let from = now.div_euclid(1000) - 600;

    *mock.state.channels_body.lock().unwrap() = serde_json::to_vec(&json!([
        { "id": "DE:42", "name": "Hijack Ch", "logicalChannelNumber": 1, "imageStream": { "full": "http://pic.example/pic/hijack" } },
        { "id": "NL_MAX", "name": "Extreme Ch", "logicalChannelNumber": 4_294_967_295_u64 },
        { "id": "NL_TOP", "name": "Top Ch", "logicalChannelNumber": 99999 },
        { "id": "NL_RAI", "name": "Rai 1", "logicalChannelNumber": 74, "imageStream": { "full": "http://pic.example/pic/rai" } }
    ]))
    .unwrap();
    serve_guide(
        &mock,
        now,
        "\"g1\"",
        &json!([
            { "channelId": "DE:42", "events": [{ "title": "Colon Show", "startTime": from, "endTime": from + 7200 }] },
            { "channelId": "NL_RAI", "events": [{ "title": "TG1 Sera", "startTime": from, "endTime": from + 7200 }] }
        ]),
    );

    // Build >10 large lists so small IT folds into ZZ alongside borrowed Rai 1.
    let mut raw_channels = Vec::new();
    let mut next_idx: u32 = 1;
    for code in ["FR", "ES", "PT", "SE", "DK", "NO", "FI", "PL", "GR", "HR"] {
        for num in 1..=15 {
            raw_channels.push(provider_channel(
                next_idx,
                &format!("{code}| GENERAL"),
                &format!("{code}: Canal {num}"),
            ));
            next_idx += 1;
        }
    }
    raw_channels.push(provider_channel(next_idx, "IT| GENERALE", "IT: Rai 1 HD"));
    next_idx += 1;
    raw_channels.push(provider_channel(next_idx, "NL| GENERAL", "NL: Top Ch"));
    next_idx += 1;
    raw_channels.push(provider_channel(next_idx, "NL| GENERAL", "NL: Extreme Ch"));
    next_idx += 1;
    let hijack_idx = next_idx;
    raw_channels.push(provider_channel(hijack_idx, "NL| GENERAL", "NL: Hijack Ch"));
    next_idx += 1;
    let aio_idx = next_idx;
    raw_channels.push(provider_channel(aio_idx, "DE| GENERAL", "DE: AIO Synopsis"));

    // AIOStreams fallback programme with BiDi override, ESC control, and 1,000-char single sentence.
    let aio_item_id = format!("c300000000000000000000000000{aio_idx:04x}");
    let start_iso = jiff::Timestamp::from_millisecond(now - 600_000)
        .unwrap()
        .to_string();
    let end_iso = jiff::Timestamp::from_millisecond(now + 3_600_000)
        .unwrap()
        .to_string();
    *couch.upstream.live_programs_override.lock().unwrap() = Some(vec![json!({
        "ChannelId": aio_item_id,
        "Name": "Dirty Guide Show",
        "Overview": format!("\u{202E}\x1b[31m{}tail", "endless ".repeat(140)),
        "StartDate": start_iso,
        "EndDate": end_iso
    })]);
    *couch.upstream.override_live_channels.lock().unwrap() = Some(raw_channels);

    assert!(couch.refresher.library.refresh_tv_guides());
    assert!(
        couch
            .refresher
            .library
            .refresh_live_tv(&Aio::owner("home"))
            .unwrap()
    );

    // NL: Top Ch = 99_999, Extreme Ch = null (u32::MAX ignored, past 99_999), Hijack Ch has no official picture/guide.
    let nl_page = home.page("/api/live?profile=home&list=NL");
    let nl_chans = nl_page["channels"].as_array().unwrap();
    let find_nl = |name: &str| {
        nl_chans
            .iter()
            .find(|chan| chan["name"] == name)
            .cloned()
            .unwrap()
    };
    assert_eq!(find_nl("Top Ch")["number"], 99_999);
    assert!(find_nl("Extreme Ch")["number"].is_null());
    assert_eq!(find_nl("Hijack Ch")["picture"], false);
    assert!(find_nl("Hijack Ch")["now"].is_null());

    // ZZ: folded IT Rai 1 kept its borrowed NL official id -> has live picture and NL guide!
    let zz_page = home.page("/api/live?profile=home&list=ZZ");
    let zz_rai = zz_page["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|chan| chan["name"] == "Rai 1")
        .unwrap();
    assert_eq!(zz_rai["picture"], true);
    assert_eq!(zz_rai["now"]["name"], "TG1 Sera");

    // AIOStreams synopsis: cleaned and hard-capped at 320 chars ending in ellipsis.
    let search = home.page("/api/live?profile=home&q=AIO%20Synopsis");
    let syn = search["channels"][0]["now"]["synopsis"].as_str().unwrap();
    assert!(!syn.contains('\u{202E}'), "{syn:?}");
    assert!(!syn.contains('\x1b'), "{syn:?}");
    assert!(syn.chars().count() <= 320, "len={}", syn.chars().count());
    assert!(syn.ends_with('…'), "{syn:?}");
}
