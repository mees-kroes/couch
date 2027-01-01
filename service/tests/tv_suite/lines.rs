//! Service-level checks for a channel with more than one line: which goes first, and what a line without a picture does.
use super::*;

const MAIN: &str = "c3000000000000000000000000000001";
const OTHER: &str = "c3000000000000000000000000000002";

fn answer(addresses: &[&str]) -> Value {
    let sources: Vec<Value> = addresses
        .iter()
        .map(|address| json!({ "Id": "ms", "Type": "Default", "Path": address }))
        .collect();
    json!({ "MediaSources": sources, "PlaySessionId": "ps-live" })
}

/// One channel that the provider has twice: once with three playlists and a bare stream, once with one playlist.
fn with_two_sources() -> (Couch, String) {
    let couch = Couch::start_custom(|_, upstream, _| {
        let mut playback = upstream.custom_live_playback.lock().unwrap();
        playback.insert(
            MAIN.to_owned(),
            answer(&[
                "https://live.example/main.m3u8",
                "https://live.example/spare-1.m3u8",
                "https://live.example/spare-2.m3u8",
                "https://live.example/main.ts",
            ]),
        );
        playback.insert(
            OTHER.to_owned(),
            answer(&["https://live.example/other.m3u8"]),
        );
    });
    *couch.upstream.override_live_channels.lock().unwrap() = Some(vec![
        provider_channel(1, "DE| GENERAL", "DE: German One"),
        provider_channel(2, "DE| GENERAL", "DE: German One"),
    ]);
    let home = couch.connect("home");
    assert!(
        couch
            .refresher
            .library
            .refresh_live_tv(&Aio::owner("home"))
            .unwrap()
    );
    let page = home.page("/api/live?profile=home&list=DE");
    assert_eq!(page["channels"][0]["sources"], 2, "{page}");
    let id = page["channels"][0]["id"].as_str().unwrap().to_owned();
    drop(home);
    (couch, id)
}

struct Viewer<'couch> {
    device: crate::common::Device<'couch>,
    path: String,
}

impl Viewer<'_> {
    fn asks(&self, body: &Value) -> crate::common::Reply {
        self.device
            .send("POST", &self.path, Some(&body.to_string()))
    }

    /// The line that was named: file name, source and way.
    fn gets(&self, body: &Value) -> (String, u64, u64) {
        let reply = self.asks(body);
        assert_eq!(reply.status, 200, "{}", reply.text());
        let page = reply.json();
        assert_eq!(page["sources"], 2);
        (
            page["stream"]
                .as_str()
                .unwrap()
                .rsplit('/')
                .next()
                .unwrap()
                .to_owned(),
            page["source"].as_u64().unwrap(),
            page["way"].as_u64().unwrap(),
        )
    }
}

fn viewer<'couch>(couch: &'couch Couch, id: &str) -> Viewer<'couch> {
    Viewer {
        device: couch.connect("home"),
        path: format!("/api/live/{id}/play?profile=home"),
    }
}

fn line(source: u64, way: u64) -> Value {
    json!({ "source": source, "way": way })
}

fn times_asked(couch: &Couch, item: &str) -> usize {
    let wanted = format!("/Items/{item}/PlaybackInfo");
    couch
        .upstream
        .aio_asked()
        .iter()
        .filter(|request| request.contains(&wanted))
        .count()
}

#[test]
fn every_line_of_a_channel_is_named_once_until_nothing_is_left() {
    let (couch, id) = with_two_sources();
    let viewer = viewer(&couch, &id);
    let mut tried: Vec<Value> = Vec::new();
    for expected in [
        ("main.m3u8", 0, 0),
        ("spare-1.m3u8", 0, 1),
        ("spare-2.m3u8", 0, 2),
        ("other.m3u8", 1, 0),
    ] {
        let named = viewer.gets(&json!({ "tried": tried }));
        assert_eq!((named.0.as_str(), named.1, named.2), expected);
        tried.push(line(named.1, named.2));
    }
    assert_eq!(
        times_asked(&couch, MAIN),
        3,
        "a source that was used up is not asked again"
    );
    let nothing = viewer.asks(&json!({ "tried": tried }));
    assert_eq!(nothing.status, 503, "{}", nothing.text());
    assert_eq!(nothing.json()["error"], "not_ready");

    // Lines that only failed are not held against them: a new try begins with the first one.
    assert_eq!(viewer.gets(&json!({})), ("main.m3u8".to_owned(), 0, 0));
}

#[test]
fn a_line_without_a_picture_goes_behind_the_others_for_a_while() {
    let (couch, id) = with_two_sources();
    let viewer = viewer(&couch, &id);
    assert_eq!(viewer.gets(&json!({})).0, "main.m3u8");
    let next = viewer.gets(&json!({ "tried": [line(0, 0)], "is_empty": true }));
    assert_eq!(next.0, "spare-1.m3u8");

    // The next time somebody opens this channel, it begins with the line that has a picture.
    assert_eq!(viewer.gets(&json!({})), ("spare-1.m3u8".to_owned(), 0, 1));
    // When all the others fail the empty one gets its chance after all, and then it is over.
    let others = [line(0, 1), line(0, 2), line(1, 0)];
    assert_eq!(viewer.gets(&json!({ "tried": others })).0, "main.m3u8");
    let all = [line(0, 1), line(0, 2), line(1, 0), line(0, 0)];
    assert_eq!(
        viewer
            .asks(&json!({ "tried": all, "is_empty": true }))
            .status,
        503
    );

    // With nothing but empty lines the order is the old one again.
    for used in [line(0, 1), line(0, 2), line(1, 0)] {
        viewer.asks(&json!({ "tried": [used], "is_empty": true }));
    }
    assert_eq!(viewer.gets(&json!({})).0, "main.m3u8");

    couch
        .refresher
        .library
        .store
        .advance_test_clock(Duration::from_hours(3));
    assert_eq!(viewer.gets(&json!({})), ("main.m3u8".to_owned(), 0, 0));
    assert_eq!(viewer.gets(&json!({ "tried": [line(0, 0)] })).2, 1);
}

#[test]
fn a_page_that_only_knows_sources_still_gets_the_next_one() {
    let (couch, id) = with_two_sources();
    let viewer = viewer(&couch, &id);
    assert_eq!(viewer.gets(&json!({ "source": 0 })).0, "main.m3u8");
    assert_eq!(
        viewer.gets(&json!({ "source": 1 })),
        ("other.m3u8".to_owned(), 1, 0)
    );
    assert_eq!(viewer.asks(&json!({ "source": 2 })).status, 400);
}

#[test]
fn odd_words_about_tried_lines_are_refused() {
    let (couch, id) = with_two_sources();
    let viewer = viewer(&couch, &id);
    for body in [
        json!({ "tried": vec![line(0, 0); 101] }),
        json!({ "tried": [{ "source": 0 }] }),
        json!({ "tried": [{ "source": 0, "way": -1 }] }),
        json!({ "tried": [{ "source": 0, "way": 0, "why": "x" }] }),
        json!({ "tried": 3 }),
    ] {
        assert_eq!(viewer.asks(&body).status, 400, "{body}");
    }
    // A line that does not exist says nothing about the ones that do.
    let named = viewer.gets(&json!({ "tried": [line(9, 9)], "is_empty": true }));
    assert_eq!(named.0, "main.m3u8");
}
