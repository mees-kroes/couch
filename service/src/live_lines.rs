//! The lines of one Live TV channel. A provider often has several for the same channel, and AIOStreams names them
//! all in one answer. A line without a picture is not refused: it plays a few seconds of black and ends. Only the
//! viewer's player finds that out, so it tells, and for a while the other lines go first.
use std::{collections::HashMap, path::Path, sync::Mutex};

use serde::Deserialize;

use crate::fetch::locked;

/// How long a line without a picture goes behind the others.
const EMPTY_FOR_MS: i64 = 3 * 3_600_000;
const REMEMBERED_MAX: usize = 2_000;

/// One line: the source of the channel, and which of the ways to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveLine {
    pub source: usize,
    pub way: usize,
}

#[derive(Default)]
struct Remembered {
    /// When a way to an item had no picture.
    empty: HashMap<(String, usize), i64>,
    /// How many ways an item had the last time.
    ways: HashMap<String, usize>,
}

/// What is known about the lines of all channels, by the id of the item in AIOStreams.
#[derive(Default)]
pub struct LiveLines {
    known: Mutex<Remembered>,
}

impl LiveLines {
    pub fn note_empty(&self, item_id: &str, way: usize, now_ms: i64) {
        let mut known = locked(&self.known);
        if known.empty.len() >= REMEMBERED_MAX {
            known.empty.retain(|_, at| is_recent(*at, now_ms));
        }
        if known.empty.len() < REMEMBERED_MAX {
            known.empty.insert((item_id.to_owned(), way), now_ms);
        }
    }

    pub fn is_empty(&self, item_id: &str, way: usize, now_ms: i64) -> bool {
        locked(&self.known)
            .empty
            .get(&(item_id.to_owned(), way))
            .is_some_and(|at| is_recent(*at, now_ms))
    }

    pub fn note_ways(&self, item_id: &str, count: usize) {
        let mut known = locked(&self.known);
        if known.ways.len() < REMEMBERED_MAX || known.ways.contains_key(item_id) {
            known.ways.insert(item_id.to_owned(), count);
        }
    }

    /// Whether every way to this item was tried already, so that it need not be asked again.
    pub fn is_used_up(&self, item_id: &str, source: usize, tried: &[LiveLine]) -> bool {
        let Some(count) = locked(&self.known).ways.get(item_id).copied() else {
            return false;
        };
        count > 0 && (0..count).all(|way| tried.contains(&LiveLine { source, way }))
    }
}

fn is_recent(at_ms: i64, now_ms: i64) -> bool {
    (0..EMPTY_FOR_MS).contains(&now_ms.saturating_sub(at_ms))
}

/// The addresses of one source in the order they are tried, each one once. A bare stream is the same line as the
/// first playlist and many players cannot open one, so it only counts when there is no playlist at all.
pub fn ways_of(addresses: Vec<String>) -> Vec<String> {
    let mut ways: Vec<String> = Vec::new();
    for address in addresses {
        if !ways.contains(&address) {
            ways.push(address);
        }
    }
    if ways.iter().any(|address| is_playlist(address)) {
        ways.retain(|address| is_playlist(address));
    }
    ways
}

fn is_playlist(address: &str) -> bool {
    let path = address.split(['?', '#']).next().unwrap_or_default();
    Path::new(path)
        .extension()
        .is_some_and(|ending| ending.eq_ignore_ascii_case("m3u8"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlists_go_first_and_every_address_counts_once() {
        let given = |addresses: &[&str]| {
            ways_of(
                addresses
                    .iter()
                    .map(|address| (*address).to_owned())
                    .collect(),
            )
        };
        assert_eq!(
            given(&[
                "https://tv.example/hls/one.m3u8?key=1",
                "https://tv.example/hls/two.M3U8",
                "https://tv.example/hls/one.m3u8?key=1",
                "https://tv.example/one.ts",
            ]),
            [
                "https://tv.example/hls/one.m3u8?key=1",
                "https://tv.example/hls/two.M3U8"
            ]
        );
        assert_eq!(
            given(&["https://tv.example/one.ts?list=a.m3u8"]),
            ["https://tv.example/one.ts?list=a.m3u8"]
        );
        assert!(given(&[]).is_empty());
    }

    #[test]
    fn a_line_without_a_picture_is_remembered_for_a_while() {
        let lines = LiveLines::default();
        lines.note_empty("item", 0, 1_000);
        assert!(lines.is_empty("item", 0, 1_000));
        assert!(lines.is_empty("item", 0, 1_000 + EMPTY_FOR_MS - 1));
        assert!(!lines.is_empty("item", 0, 1_000 + EMPTY_FOR_MS));
        assert!(!lines.is_empty("item", 1, 1_000));
        assert!(!lines.is_empty("other", 0, 1_000));
        assert!(
            !lines.is_empty("item", 0, 0),
            "a clock that went back forgets"
        );
    }

    #[test]
    fn an_item_is_used_up_once_every_way_was_tried() {
        let lines = LiveLines::default();
        let line = |source, way| LiveLine { source, way };
        assert!(!lines.is_used_up("item", 0, &[line(0, 0)]), "never asked");
        lines.note_ways("item", 2);
        assert!(!lines.is_used_up("item", 0, &[line(0, 0)]));
        assert!(!lines.is_used_up("item", 1, &[line(0, 0), line(0, 1)]));
        assert!(lines.is_used_up("item", 0, &[line(0, 1), line(0, 0)]));
        lines.note_ways("item", 0);
        assert!(
            !lines.is_used_up("item", 0, &[]),
            "nothing there the last time: worth asking again"
        );
    }

    #[test]
    fn what_is_remembered_stays_small() {
        let lines = LiveLines::default();
        for number in 0..REMEMBERED_MAX + 5 {
            lines.note_empty(&format!("old-{number}"), 0, 0);
            lines.note_ways(&format!("old-{number}"), 1);
        }
        assert_eq!(locked(&lines.known).empty.len(), REMEMBERED_MAX);
        assert_eq!(locked(&lines.known).ways.len(), REMEMBERED_MAX);
        lines.note_empty("new", 0, EMPTY_FOR_MS);
        assert_eq!(locked(&lines.known).empty.len(), 1);
    }
}
