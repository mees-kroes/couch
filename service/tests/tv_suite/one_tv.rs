//! A household whose AIOStreams settings only give Live TV to one TV: Couch asks under the name of that TV,
//! and shows the channels on that TV only.
use std::collections::HashSet;

use super::*;

const TV: &str = "Mozilla/5.0 (SMART-TV; LINUX; Tizen 4.0) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 TV Safari/537.36";
const NEWER_TV: &str = "Mozilla/5.0 (SMART-TV; LINUX; Tizen 6.0) AppleWebKit/537.36";
const PHONE: &str = "Mozilla/5.0 (Linux; Android 16; Pixel 9 Pro) AppleWebKit/537.36";

fn as_device(
    couch: &Couch,
    device: &str,
    user_agent: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> (u16, Value) {
    let headers = [("authorization", device), ("user-agent", user_agent)];
    let reply = couch.send(method, path, &headers, body);
    let json = serde_json::from_slice(&reply.bytes).unwrap_or(Value::Null);
    (reply.status, json)
}

#[test]
fn live_tv_shows_on_the_one_tv_that_the_household_has_it_for() {
    let couch = Couch::start_custom(|config, upstream, _| {
        config.households[0].user_agent = Some(TV.to_owned());
        config.households[0].live_tv_only_on = Some("tizen 4.0".to_owned());
        *upstream.live_tv_only_for.lock().unwrap() = Some("Tizen 4.0");
        upstream.live_tv_enabled_solo.store(true, Ordering::SeqCst);
    });
    let home = couch.connect("home");
    let solo = couch.connect("solo");
    couch.refresher.tick().unwrap();
    couch.wait_for_live_tasks();
    let get = |user_agent: &str, path: &str| {
        let (status, page) = as_device(&couch, &home.header, user_agent, "GET", path, None);
        assert_eq!(status, 200, "{path}: {page}");
        page
    };

    // The TV: a menu button, the channels, and one that plays.
    assert_eq!(get(TV, "/api/profiles")["has_live_tv"], true);
    assert_eq!(get(TV, "/api/home?profile=home")["has_live_tv"], true);
    let own = get(TV, "/api/live?profile=home");
    let channels = own["channels"].as_array().unwrap();
    let harbour = channels
        .iter()
        .find(|channel| channel["name"] == "Harbour Sport 1")
        .and_then(|channel| channel["id"].as_str())
        .unwrap();
    let play = format!("/api/live/{harbour}/play?profile=home");
    let (status, played) = as_device(&couch, &home.header, TV, "POST", &play, Some("{}"));
    assert_eq!(
        (status, &played["name"]),
        (200, &json!("Harbour Sport 1")),
        "{played}"
    );

    // Everything else in that house, even a newer TV or a device without a name: the page of a household without channels.
    let paths = [
        "/api/live?profile=home",
        "/api/live?profile=home&q=harbour",
        "/api/live?profile=home&list=mine",
        "/api/live?profile=home&list=NL",
    ];
    for other in [PHONE, NEWER_TV, ""] {
        assert_eq!(get(other, "/api/profiles")["has_live_tv"], false, "{other}");
        assert_eq!(get(other, "/api/home?profile=home")["has_live_tv"], false);
        for path in paths {
            assert!(!get(TV, path)["channels"].is_null(), "{path}");
            assert_eq!(get(other, path)["channels"], json!([]), "{other} {path}");
        }
        let (status, _) = as_device(&couch, &home.header, other, "POST", &play, Some("{}"));
        assert_eq!(status, 404, "{other}");
    }

    // A household without such settings asks as Couch, so a rule for one TV gives it nothing, on no device.
    assert_eq!(
        as_device(&couch, &solo.header, TV, "GET", "/api/profiles", None).1["has_live_tv"],
        false
    );

    // Every question for the first household went out under the name of its TV, the other one's as Couch.
    let both = HashSet::from([TV.to_owned(), "couch/0.1".to_owned()]);
    for path in ["/LiveTv/Info", "/Users/AuthenticateByName"] {
        assert_eq!(couch.upstream.names_that_asked(path), both, "{path}");
    }
    assert_eq!(
        couch.upstream.names_that_asked("/LiveTv/Channels"),
        HashSet::from([TV.to_owned()])
    );
}

#[test]
fn films_are_asked_for_under_the_name_of_the_tv_too() {
    let couch = Couch::start_custom(|config, _, _| {
        config.households[0].user_agent = Some(TV.to_owned());
    });
    let home = couch.connect("home");
    let body = r#"{"can_play":{"containers":["mkv","mp4"],"video":["h264","hevc"],"audio":["aac","ac3","eac3"],"tracks":32}}"#;
    let (status, started) = as_device(
        &couch,
        &home.header,
        PHONE,
        "POST",
        "/api/play/movie-1?profile=home",
        Some(body),
    );
    assert!(matches!(status, 200 | 202), "{status} {started}");
    for _ in 0..100 {
        let names = couch.upstream.names_that_asked("/PlaybackInfo");
        if !names.is_empty() {
            assert_eq!(names, HashSet::from([TV.to_owned()]));
            // Without `live_tv_only_on` every device of the household shows its channels.
            couch.refresher.tick().unwrap();
            couch.wait_for_live_tasks();
            let (_, page) = as_device(&couch, &home.header, PHONE, "GET", "/api/profiles", None);
            assert_eq!(page["has_live_tv"], true);
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("the film was never asked for");
}
