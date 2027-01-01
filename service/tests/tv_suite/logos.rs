//! Service-level checks for the logos: an official one goes before whatever the provider has.
use super::*;

const PROVIDERS: [u8; 3] = [40, 120, 200];

fn png(colour: [u8; 3]) -> Vec<u8> {
    let picture = image::RgbaImage::from_fn(300, 100, |across, _| {
        let [red, green, blue] = colour;
        image::Rgba([red, green, blue, if across < 30 { 0 } else { 255 }])
    });
    let mut out = Vec::new();
    picture
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
    out
}

/// A channel of the provider with a logo of its own.
fn with_logo(idx: u32, group: &str, name: &str) -> Value {
    let mut channel = provider_channel(idx, group, name);
    channel["ImageTags"] = json!({ "Primary": "logo-relay" });
    channel
}

fn with_official_logos(mock: &MockTvServer) -> Couch {
    let mut countries = BTreeMap::new();
    countries.insert(
        "NL".to_owned(),
        CountryGuideConfig {
            channels: Some("http://guide-a.example/v2/channels".to_owned()),
            hosts: vec!["guide-a.example".to_owned(), "pic.example".to_owned()],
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
    let logo = |name: &str| json!({ "focused": format!("http://pic.example/pic/{name}.png") });
    *mock.state.channels_body.lock().unwrap() = serde_json::to_vec(&json!([
        {"id": "NL_1", "name": "Beacon One", "logicalChannelNumber": 1, "logo": logo("beacon")},
        {"id": "NL_2", "name": "Harbour Two", "logicalChannelNumber": 2, "logo": { "focused": "http://evil.example/pic/harbour.png" }},
        {"id": "NL_3", "name": "Canal Three", "logicalChannelNumber": 3},
        {"id": "NL_4", "name": "Gone Four", "logicalChannelNumber": 4, "logo": logo("gone")},
        {"id": "NL_9", "name": "Night Nine", "logicalChannelNumber": 9, "isAdult": true, "logo": logo("night")},
        {"id": "NL_20", "name": "Tide Radio", "logicalChannelNumber": 20, "logo": logo("tide")},
    ]))
    .unwrap();
    let mut pics = mock.state.pic_by_path.lock().unwrap();
    for (name, colour) in [
        ("beacon", [250, 10, 10]),
        ("night", [1, 1, 1]),
        ("tide", [10, 250, 10]),
    ] {
        pics.insert(format!("/pic/{name}.png"), MockPicReply::Png(png(colour)));
    }
    drop(pics);
    *couch.upstream.override_live_channels.lock().unwrap() = Some(vec![
        with_logo(1, "NL| GENERAL", "NL: Beacon One HD"),
        with_logo(2, "NL| GENERAL", "NL: Harbour Two"),
        with_logo(3, "NL| GENERAL", "NL: Canal Three"),
        with_logo(4, "NL| GENERAL", "NL: Gone Four"),
        with_logo(5, "NL| GENERAL", "NL: Night Nine"),
        with_logo(6, "NL| GENERAL", "NL: Lighthouse Extra"),
        with_logo(7, "NL| RADIO", "NL: Tide Radio"),
        with_logo(8, "IT| GENERAL", "IT: BEACON ONE FHD"),
        with_logo(9, "IT| RADIO", "IT: Tide Radio"),
        provider_channel(10, "IT| GENERAL", "IT: Canal Three"),
    ]);
    assert!(couch.refresher.library.refresh_tv_guides());
    assert!(
        couch
            .refresher
            .library
            .refresh_live_tv(&Aio::owner("home"))
            .unwrap()
    );
    couch
}

/// The logo files of a list by channel name.
fn logos_of(device: &crate::common::Device<'_>, list: &str, kind: &str) -> HashMap<String, Value> {
    device.page(&format!("/api/live?profile=home&list={list}&kind={kind}"))["channels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|channel| {
            (
                channel["name"].as_str().unwrap().to_owned(),
                channel["logo"].clone(),
            )
        })
        .collect()
}

#[test]
fn a_channel_wears_its_official_logo_and_never_that_of_a_stranger() {
    let mock = MockTvServer::start();
    let couch = with_official_logos(&mock);
    let home = couch.connect("home");
    let images = home.page("/api/profiles")["images"]
        .as_str()
        .unwrap()
        .to_owned();
    let ask = |file: &Value| {
        couch.send(
            "GET",
            &format!("{images}channel/{}", file.as_str().unwrap()),
            &[],
            None,
        )
    };
    // The colour in the middle, and whether its left edge can be seen through.
    let look = |file: &Value| {
        let reply = ask(file);
        assert_eq!(reply.status, 200, "{file}");
        assert_eq!(reply.headers["content-type"], "image/png");
        let picture = image::load_from_memory(&reply.bytes).unwrap().into_rgba8();
        let (width, height) = picture.dimensions();
        assert!(width <= 240 && height <= 160);
        let [red, green, blue, _] = picture.get_pixel(width / 2, height / 2).0;
        (
            [red, green, blue],
            picture.get_pixel(0, height / 2).0[3] == 0,
        )
    };

    let dutch = logos_of(&home, "NL", "all");
    assert_eq!(look(&dutch["Beacon One"]), ([250, 10, 10], true));
    for (name, why) in [
        ("Harbour Two", "an address on a strange host is no logo"),
        ("Canal Three", "the official list has none for it"),
        ("Lighthouse Extra", "no official channel at all"),
        ("Night Nine", "nothing is fetched for a channel for adults"),
    ] {
        assert_eq!(look(&dutch[name]), (PROVIDERS, false), "{why}");
    }

    // The same brand abroad wears the same logo, under the same file name. One without any stays without.
    let italian = logos_of(&home, "IT", "all");
    assert_eq!(italian["Beacon One"], dutch["Beacon One"]);
    assert_eq!(italian["Canal Three"], Value::Null);

    // A radio station has its own official logo, but does not get one because of its name.
    let radio = logos_of(&home, "NL", "radio");
    assert_eq!(look(&radio["Tide Radio"]).0, [10, 250, 10]);
    let radio_abroad = logos_of(&home, "IT", "radio");
    assert_eq!(look(&radio_abroad["Tide Radio"]).0, PROVIDERS);

    // Kept after the first time, and only what the official list names can be asked for.
    let asked = |path: &str| {
        mock.state
            .pic_asked
            .lock()
            .unwrap()
            .iter()
            .filter(|seen| seen.as_str() == path)
            .count()
    };
    look(&dutch["Beacon One"]);
    assert_eq!(asked("/pic/beacon.png"), 1);
    assert_eq!(asked("/pic/night.png"), 0);
    assert_eq!(ask(&json!("live000000000000000000000000.png")).status, 404);

    // A logo that is not there gives no stranger's logo instead: the page writes the name.
    assert_eq!(ask(&dutch["Gone Four"]).status, 404);

    // Without the key of a device nobody gets anything.
    let file = dutch["Beacon One"].as_str().unwrap();
    let strange = couch.send("GET", &format!("/img/nokey/channel/{file}"), &[], None);
    assert_ne!(strange.status, 200);
}

#[test]
fn official_logos_are_there_again_after_a_restart() {
    let mock = MockTvServer::start();
    let mut couch = with_official_logos(&mock);
    let header = {
        let home = couch.connect("home");
        let before = logos_of(&home, "NL", "all");
        assert!(before["Beacon One"].is_string());
        home.header
    };
    couch.restart();
    let home = couch.device(&header);
    let images = home.page("/api/profiles")["images"]
        .as_str()
        .unwrap()
        .to_owned();
    attach_mock_routes(&couch, mock.addr);
    let after = logos_of(&home, "NL", "all");
    let file = after["Beacon One"].as_str().unwrap();
    let reply = couch.send("GET", &format!("{images}channel/{file}"), &[], None);
    assert_eq!(reply.status, 200);
    let picture = image::load_from_memory(&reply.bytes).unwrap().into_rgb8();
    assert_eq!(picture.get_pixel(120, 40).0, [250, 10, 10]);
}
