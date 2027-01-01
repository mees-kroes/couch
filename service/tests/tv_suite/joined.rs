//! Service-level checks for what only shows once lists, numbers, pictures and refreshes work together.
use super::*;

/// One country with an official list of its own, on the pretend server.
fn with_dutch_list(mock: &MockTvServer) -> Couch {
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
    couch
        .refresher
        .library
        .tv_guides
        .set_test_retry_wait(Duration::ZERO);
    *mock.state.channels_body.lock().unwrap() = serde_json::to_vec(&json!([
        {"id": "NL_1", "name": "Beacon One", "logicalChannelNumber": 1},
        {"id": "NL_4", "name": "Harbour Four", "logicalChannelNumber": 4},
    ]))
    .unwrap();
    *couch.upstream.override_live_channels.lock().unwrap() = Some(vec![
        provider_channel(1, "NL| GENERAL", "NL: Lighthouse Extra"),
        provider_channel(2, "NL| GENERAL", "NL: Harbour Four"),
        provider_channel(3, "NL| GENERAL", "NL: Beacon One"),
        provider_channel(4, "DE| GENERAL", "DE: German One"),
    ]);
    couch
}

fn numbers_of(device: &crate::common::Device<'_>, list: &str) -> HashMap<String, u64> {
    device.page(&format!("/api/live?profile=home&list={list}"))["channels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|channel| {
            (
                channel["name"].as_str().unwrap().to_owned(),
                channel["number"].as_u64().unwrap(),
            )
        })
        .collect()
}

#[test]
fn no_number_is_given_for_good_before_the_official_list_was_read() {
    let mock = MockTvServer::start();
    let couch = with_dutch_list(&mock);
    let home = couch.connect("home");
    let library = &couch.refresher.library;
    let owner = Aio::owner("home");

    // The official list is away at the very first start: the channels come all the same.
    mock.state.channels_status.store(503, Ordering::SeqCst);
    assert!(!library.refresh_tv_guides());
    assert!(library.refresh_live_tv(&owner).unwrap());
    assert_eq!(numbers_of(&home, "NL")["Lighthouse Extra"], 1);
    let held = library.store.live_channel_numbers("home", 0).unwrap();
    assert!(
        held.values().all(|entry| entry.list != "NL"),
        "numbers of a country whose list was never read are only for now: {held:?}"
    );
    assert!(
        held.values().any(|entry| entry.list == "DE"),
        "a country without an official list keeps its numbers from the start"
    );

    // The list arrives: everybody gets the number that belongs there, and keeps it.
    mock.state.channels_status.store(200, Ordering::SeqCst);
    assert!(library.refresh_tv_guides());
    assert!(library.live_tv_needs_immediate_refresh("home"));
    assert!(library.refresh_live_tv(&owner).unwrap());
    let numbers = numbers_of(&home, "NL");
    assert_eq!(numbers["Beacon One"], 1);
    assert_eq!(numbers["Harbour Four"], 4);
    assert_eq!(numbers["Lighthouse Extra"], 100);
    let held = library.store.live_channel_numbers("home", 0).unwrap();
    assert_eq!(held.values().filter(|entry| entry.list == "NL").count(), 3);
}

#[test]
fn the_first_channels_wait_for_the_first_official_lists() {
    let mock = MockTvServer::start();
    let couch = with_dutch_list(&mock);
    let home = couch.connect("home");
    home.page("/api/profiles");
    let asked = || {
        couch
            .upstream
            .aio_asked()
            .iter()
            .filter(|request| request.contains("/LiveTv/Channels?"))
            .count()
    };
    let before = asked();

    // One round starts both side by side. The channels are not even asked for until the list is there.
    mock.state.is_list_held.store(true, Ordering::SeqCst);
    couch.refresher.tick().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        asked(),
        before,
        "channels were read before the official list was there"
    );
    mock.state.is_list_held.store(false, Ordering::SeqCst);
    couch.wait_for_live_tasks();
    assert!(asked() > before);
    let numbers = numbers_of(&home, "NL");
    assert_eq!(numbers["Beacon One"], 1);
    assert_eq!(numbers["Lighthouse Extra"], 100);
}

#[test]
fn one_odd_entry_never_costs_the_whole_list() {
    let couch = Couch::start();
    let home = couch.connect("home");
    let owner = Aio::owner("home");
    let now = jiff::Timestamp::now();
    let minutes = |count: i64| {
        (now + jiff::SignedDuration::from_mins(count))
            .strftime("%Y-%m-%dT%H:%M:%S.000Z")
            .to_string()
    };
    let good = provider_channel(1, "DE| GENERAL", "DE: German One");
    let good_id = good["Id"].as_str().unwrap().to_owned();
    let mut odd_name = provider_channel(2, "DE| GENERAL", "DE: German Two");
    odd_name["Name"] = json!({"text": "German Two"});
    let mut odd_group = provider_channel(3, "DE| GENERAL", "DE: German Three");
    odd_group["Genres"] = json!(7);
    *couch.upstream.override_live_channels.lock().unwrap() = Some(vec![
        json!("no channel at all"),
        odd_name,
        json!(null),
        good,
        odd_group,
        json!({"Id": 12, "Name": "Number for an id"}),
        provider_channel(4, "DE| GENERAL", "DE: German Four"),
    ]);
    *couch.upstream.live_programs_override.lock().unwrap() = Some(vec![
        json!({"Id": "p0", "ChannelId": good_id, "Name": 12, "StartDate": minutes(-90), "EndDate": minutes(-10)}),
        json!({"Id": "p1", "ChannelId": good_id, "Name": "Evening Show", "StartDate": minutes(-10), "EndDate": minutes(20)}),
        json!({"Id": "p2", "ChannelId": good_id, "Name": "German One", "StartDate": minutes(20), "EndDate": minutes(50)}),
        json!({"Id": "p3", "ChannelId": good_id, "Name": "Late Film", "StartDate": minutes(50), "EndDate": minutes(110)}),
    ]);
    assert!(couch.refresher.library.refresh_live_tv(&owner).unwrap());

    let page = home.page("/api/live?profile=home&list=DE");
    let names: Vec<&str> = page["channels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|channel| channel["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["German One", "German Four"]);
    assert_eq!(page["channels"][0]["now"]["name"], "Evening Show");
    // What is only called like the channel itself says nothing: the film after it comes next.
    assert_eq!(page["channels"][0]["next"]["name"], "Late Film");
}
