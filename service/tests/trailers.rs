//! Without `COUCH_TRAILERS=on` no page has a trailer, and the app is told that its setting does nothing.
#[expect(dead_code, reason = "the other suites use the rest of it")]
mod common;

use std::collections::BTreeMap;

use common::Couch;
use couch::{title::TitleId, tmdb::Fetched};
use serde_json::{Value, json};

/// Every `trailer` in an answer, however deep.
fn trailers_in(page: &Value, found: &mut Vec<Value>) {
    match page {
        Value::Object(parts) => {
            for (name, part) in parts {
                if name == "trailer" {
                    found.push(part.clone());
                }
                trailers_in(part, found);
            }
        }
        Value::Array(parts) => parts.iter().for_each(|part| trailers_in(part, found)),
        _ => {}
    }
}

#[test]
fn with_trailers_off_no_page_has_one_and_the_app_hears_it() {
    let couch = Couch::start();
    let device = couch.connect("home");
    let pages = [
        "/api/home?profile=home",
        "/api/title/movie-1?profile=home",
        "/api/search?profile=home&q=lamp",
    ];
    let look = || {
        let mut found = Vec::new();
        for page in pages {
            trailers_in(&device.page(page), &mut found);
        }
        found
    };
    look();
    couch.wait_for_all_rows("home");
    // The pretend TMDB knows no trailers, so this title gets one here.
    let store = &couch.refresher.library.store;
    let id = TitleId::parse("movie-1").unwrap();
    let mut title = store.title(&id, "en").unwrap().unwrap();
    title.trailer = Some("AAAAAAAAAAA".to_owned());
    store
        .save_title(&Fetched {
            title,
            texts: BTreeMap::new(),
        })
        .unwrap();
    let before = look();
    assert!(before.iter().any(Value::is_string), "{before:?}");
    assert_eq!(device.page("/api/health").get("trailers"), None);

    couch.refresher.library.show_trailers(false);
    let after = look();
    assert!(!after.is_empty());
    assert!(after.iter().all(Value::is_null), "{after:?}");
    assert_eq!(device.page("/api/health")["trailers"], json!(false));
}
