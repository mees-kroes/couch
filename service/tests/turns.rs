//! Whose turn it is to ask the cloud for the versions of a title.
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use couch::turns::{Pace, Turns};

const fn millis(count: u64) -> Duration {
    Duration::from_millis(count)
}

#[derive(Clone, Copy)]
enum End {
    RanOut,
    Empty,
    Answered,
}

fn turns() -> Turns {
    let turns = Turns::default();
    turns.set_test_pace(Pace {
        pauses: [100, 200].map(millis).to_vec(),
        after_empty: millis(20),
        lasts: millis(500),
        early_max: 2,
        pressed_max: 3,
        pressed_waits: millis(300),
    });
    turns
}

/// How long it took to get a turn, or nothing when there was none within a second.
fn waited(turns: &Turns, item: &str, is_pressed: bool, end: End) -> Option<Duration> {
    let started = Instant::now();
    let go_on = AtomicBool::new(false);
    let turn = turns.next(item, started + Duration::from_secs(1), &go_on, || {
        is_pressed
    })?;
    let took = started.elapsed();
    match end {
        End::RanOut => turn.ran_out(),
        End::Empty => turn.was_empty(),
        End::Answered => turn.answered(),
    }
    Some(took)
}

#[test]
fn the_same_title_waits_longer_each_time_until_its_list_is_there() {
    let turns = turns();
    let first = waited(&turns, "one", true, End::RanOut).unwrap();
    let second = waited(&turns, "one", true, End::RanOut).unwrap();
    // A quick empty list may be a refusal once a question ran out of time.
    let third = waited(&turns, "one", true, End::Empty).unwrap();
    let fourth = waited(&turns, "one", true, End::Answered).unwrap();
    let fifth = waited(&turns, "one", true, End::Answered).unwrap();
    assert!(first < millis(60), "{first:?}");
    assert!((millis(90)..millis(190)).contains(&second), "{second:?}");
    assert!((millis(190)..millis(290)).contains(&third), "{third:?}");
    assert!((millis(190)..millis(290)).contains(&fourth), "{fourth:?}");
    assert!(fifth < millis(60), "{fifth:?}");
}

#[test]
fn an_empty_list_that_came_right_away_is_looked_at_again_soon() {
    let turns = turns();
    assert!(waited(&turns, "one", true, End::Empty).unwrap() < millis(60));
    assert!(waited(&turns, "one", true, End::Empty).unwrap() < millis(90));
}

#[test]
fn pages_that_are_only_looked_at_wait_for_the_lists_in_the_making_and_play_does_not() {
    let turns = turns();
    waited(&turns, "one", false, End::RanOut).unwrap();
    waited(&turns, "two", false, End::RanOut).unwrap();
    // Two lists are in the making, so the third page waits until the first of them must be done.
    let pressed = waited(&turns, "three", true, End::Answered).unwrap();
    assert!(pressed < millis(60), "{pressed:?}");
    let looked_at = waited(&turns, "four", false, End::Answered).unwrap();
    assert!(
        (millis(300)..millis(700)).contains(&looked_at),
        "{looked_at:?}"
    );
}

#[test]
fn a_page_becomes_urgent_the_moment_play_is_pressed_on_it() {
    let turns = turns();
    waited(&turns, "one", false, End::RanOut).unwrap();
    waited(&turns, "two", false, End::RanOut).unwrap();
    let started = Instant::now();
    let go_on = AtomicBool::new(false);
    let has_pressed = || started.elapsed() > millis(80);
    let turn = turns.next(
        "three",
        started + Duration::from_secs(1),
        &go_on,
        has_pressed,
    );
    assert!(turn.is_some());
    assert!(started.elapsed() < millis(330), "{:?}", started.elapsed());
}

#[test]
fn too_many_who_pressed_play_wait_a_little_and_then_go_anyway() {
    let turns = turns();
    for title in ["one", "two", "three"] {
        waited(&turns, title, true, End::RanOut).unwrap();
    }
    let fourth = waited(&turns, "four", true, End::Answered).unwrap();
    assert!((millis(290)..millis(560)).contains(&fourth), "{fourth:?}");
}

#[test]
fn nobody_asks_for_a_title_that_somebody_else_is_asking_for_right_now() {
    let turns = turns();
    let go_on = AtomicBool::new(false);
    let until = Instant::now() + Duration::from_secs(1);
    let first = turns.next("one", until, &go_on, || true).unwrap();
    std::thread::scope(|scope| {
        let second = scope.spawn(|| waited(&turns, "one", true, End::Answered));
        std::thread::sleep(millis(150));
        first.answered();
        let took = second.join().unwrap().unwrap();
        assert!((millis(140)..millis(400)).contains(&took), "{took:?}");
    });
}

#[test]
fn whoever_leaves_or_runs_out_of_patience_gets_no_turn() {
    let turns = turns();
    waited(&turns, "one", true, End::RanOut).unwrap();
    waited(&turns, "one", true, End::RanOut).unwrap();
    // The next turn for this title comes after 200 ms.
    let go_on = AtomicBool::new(false);
    let started = Instant::now();
    assert!(
        turns
            .next("one", started + millis(100), &go_on, || true)
            .is_none()
    );
    assert!(started.elapsed() < millis(90), "{:?}", started.elapsed());
    let left = AtomicBool::new(true);
    assert!(
        turns
            .next("two", started + millis(900), &left, || true)
            .is_none()
    );
    assert!(left.load(Ordering::SeqCst));
}
