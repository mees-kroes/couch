//! Whose turn it is to ask the cloud which versions of a title there are.
//!
//! The first list for a title takes the cloud 10 to 90 seconds, while the back end stops waiting after seven and
//! answers with an empty one. What it asked goes on by itself, and once that is done the same question is answered at
//! once. A question in between helps nobody: it starts the whole list over, and when five of them run together the
//! cloud refuses them all ("Please slow down"), so that nobody ever gets a list. Hence two rules. The same title is
//! asked again after a pause that grows, whoever asks, and only a few lists are made at a time. Somebody who pressed
//! Play goes before pages that are only looked at.
use std::{
    collections::HashMap,
    sync::{
        Condvar, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use crate::fetch::locked;

/// Often enough to notice that somebody left or pressed Play.
const LOOK_EVERY: Duration = Duration::from_millis(200);
/// A title nobody asked for in this long starts with short pauses again.
const FORGET_AFTER: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub struct Pace {
    /// Pauses after the first, second, ... question that ran out of time. The last one goes for all that follow.
    pub pauses: Vec<Duration>,
    /// The pause after a list that came back empty right away.
    pub after_empty: Duration,
    /// How long the cloud is busy with one list, counted from the question.
    pub lasts: Duration,
    /// How many lists are made at a time for pages that are only looked at.
    pub early_max: usize,
    /// How many of other titles are made at most when somebody pressed Play, who goes anyway after `pressed_waits`.
    pub pressed_max: usize,
    pub pressed_waits: Duration,
}

impl Default for Pace {
    /// Questions at 0, 15, 40, 75 and 120 seconds, since the back end gives up on each after seven. Of 48 lists that
    /// were timed in real use half were done after 20 seconds and nine out of ten within a minute.
    fn default() -> Self {
        Self {
            pauses: [8, 18, 28, 38].map(Duration::from_secs).to_vec(),
            after_empty: Duration::from_secs(3),
            lasts: Duration::from_secs(40),
            early_max: 2,
            pressed_max: 3,
            pressed_waits: Duration::from_secs(8),
        }
    }
}

impl Pace {
    fn pause_after(&self, times: usize) -> Duration {
        let pause = self.pauses.get(times).or_else(|| self.pauses.last());
        pause.copied().unwrap_or(self.after_empty)
    }
}

struct List {
    id: u64,
    item: String,
    began: Instant,
    is_waited_for: bool,
}

struct Asked {
    ran_out: usize,
    not_before: Instant,
}

#[derive(Default)]
struct Making {
    lists: Vec<List>,
    asked: HashMap<String, Asked>,
    last_id: u64,
}

impl Making {
    fn forget_old(&mut self, now: Instant, lasts: Duration) {
        self.lists
            .retain(|list| list.is_waited_for || list.began + lasts > now);
        self.asked
            .retain(|_, asked| asked.not_before + FORGET_AFTER > now);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    Answered,
    RanOut,
    Empty,
    Left,
}

#[derive(Default)]
pub struct Turns {
    pace: Mutex<Pace>,
    making: Mutex<Making>,
    changed: Condvar,
}

/// One question to the cloud. Say how it ended, or it counts as one that nobody waited for.
pub struct Turn<'turns> {
    turns: &'turns Turns,
    id: u64,
    item: String,
    is_settled: bool,
}

impl Turns {
    #[doc(hidden)]
    pub fn set_test_pace(&self, pace: Pace) {
        *locked(&self.pace) = pace;
    }

    /// Waits until `item` may be asked for. `None` when nobody wants to know any more, or when it is not going to be
    /// before `until`.
    pub fn next(
        &self,
        item: &str,
        until: Instant,
        stop: &AtomicBool,
        is_pressed: impl Fn() -> bool,
    ) -> Option<Turn<'_>> {
        let came = Instant::now();
        loop {
            let has_pressed = is_pressed();
            let pace = locked(&self.pace).clone();
            let mut making = locked(&self.making);
            let now = Instant::now();
            if stop.load(Ordering::SeqCst) || now >= until {
                return None;
            }
            making.forget_old(now, pace.lasts);
            let not_before = making.asked.get(item).map(|asked| asked.not_before);
            let is_asked_now = making
                .lists
                .iter()
                .any(|list| list.is_waited_for && list.item == item);
            let has_room = if has_pressed {
                let others = making.lists.iter().filter(|list| list.item != item);
                others.count() < pace.pressed_max || came.elapsed() >= pace.pressed_waits
            } else {
                making.lists.len() < pace.early_max
            };
            if has_room && !is_asked_now && not_before.is_none_or(|at| now >= at) {
                making.last_id += 1;
                let id = making.last_id;
                making.lists.push(List {
                    id,
                    item: item.to_owned(),
                    began: now,
                    is_waited_for: true,
                });
                return Some(Turn {
                    turns: self,
                    id,
                    item: item.to_owned(),
                    is_settled: false,
                });
            }
            if not_before.is_some_and(|at| at >= until) {
                return None;
            }
            let rest = not_before
                .map_or(LOOK_EVERY, |at| at.saturating_duration_since(now))
                .clamp(Duration::from_millis(1), LOOK_EVERY)
                .min(until.saturating_duration_since(now));
            drop(
                self.changed
                    .wait_timeout(making, rest)
                    .unwrap_or_else(PoisonError::into_inner),
            );
        }
    }

    fn settle(&self, id: u64, item: &str, end: End) {
        let pace = locked(&self.pace).clone();
        let mut making = locked(&self.making);
        if end == End::RanOut {
            if let Some(list) = making.lists.iter_mut().find(|list| list.id == id) {
                list.is_waited_for = false;
            }
        } else {
            making.lists.retain(|list| list.id != id);
        }
        let before = making.asked.get(item).map_or(0, |asked| asked.ran_out);
        // After a question that ran out of time a quick empty list may as well be a refusal, so there is no hurry.
        let is_slow = end == End::RanOut || (end == End::Empty && before > 0);
        match end {
            End::Left => {}
            End::Answered => {
                making.asked.remove(item);
            }
            End::RanOut | End::Empty => {
                let pause = if is_slow {
                    pace.pause_after(before)
                } else {
                    pace.after_empty
                };
                making.asked.insert(
                    item.to_owned(),
                    Asked {
                        ran_out: before + usize::from(is_slow),
                        not_before: Instant::now() + pause,
                    },
                );
            }
        }
        drop(making);
        self.changed.notify_all();
    }
}

impl Turn<'_> {
    fn end(&mut self, end: End) {
        if !self.is_settled {
            self.is_settled = true;
            self.turns.settle(self.id, &self.item, end);
        }
    }

    /// The list came. Whoever asks next is answered at once.
    pub fn answered(mut self) {
        self.end(End::Answered);
    }

    /// The back end stopped waiting. The cloud goes on with the list.
    pub fn ran_out(mut self) {
        self.end(End::RanOut);
    }

    /// An empty list came back right away.
    pub fn was_empty(mut self) {
        self.end(End::Empty);
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.end(End::Left);
    }
}
