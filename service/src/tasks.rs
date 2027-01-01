//! Work that a page would like to have, but does not wait for longer than it should.
//! The same work never runs twice at once: who asks second waits for the first.
use std::{
    collections::HashMap,
    sync::{Arc, Condvar, Mutex, PoisonError},
    time::{Duration, Instant},
};

use crate::fetch::locked;

/// So much may run in the background at once. Above it, pages show what there is.
const RUNNING_MAX: usize = 24;
/// No single household may occupy more than a third of the task slots.
const HOUSEHOLD_MAX: usize = 8;
/// At most half of the background slots may be spent on `similar:` lists across all households.
const SIMILAR_MAX: usize = 12;
/// No single household may take more than 4 `similar:` background places (leaving room for other
/// households and for this household's own title/search tasks).
const SIMILAR_HOUSEHOLD_MAX: usize = 4;

type Running = HashMap<String, Option<String>>;

#[derive(Default)]
pub struct Tasks {
    running: Mutex<Running>,
    ended: Condvar,
}

/// Takes the key off the list, also when the work ended in a panic.
struct Ending {
    tasks: Arc<Tasks>,
    key: String,
}

impl Drop for Ending {
    fn drop(&mut self) {
        locked(&self.tasks.running).remove(&self.key);
        self.tasks.ended.notify_all();
    }
}

impl Tasks {
    /// Starts the work unless it runs already, and waits for its end for at most `patience`.
    /// True when it ended in time.
    pub fn run(
        self: &Arc<Self>,
        key: &str,
        patience: Duration,
        work: impl FnOnce() + Send + 'static,
    ) -> bool {
        self.run_for(None, key, patience, work)
    }

    /// Like `run`, enforcing that a single `household` holds at most `HOUSEHOLD_MAX` of `RUNNING_MAX` slots.
    pub fn run_for(
        self: &Arc<Self>,
        household: Option<&str>,
        key: &str,
        patience: Duration,
        work: impl FnOnce() + Send + 'static,
    ) -> bool {
        let is_new = {
            let mut running = locked(&self.running);
            if running.contains_key(key) {
                false
            } else {
                if running.len() >= RUNNING_MAX {
                    return false;
                }
                if let Some(owner) = household {
                    let held = running
                        .values()
                        .filter(|entry| entry.as_deref() == Some(owner))
                        .count();
                    if held >= HOUSEHOLD_MAX {
                        return false;
                    }
                }
                if key.starts_with("similar:") {
                    let total_similar = running
                        .keys()
                        .filter(|entry| entry.starts_with("similar:"))
                        .count();
                    if total_similar >= SIMILAR_MAX {
                        return false;
                    }
                    if let Some(owner) = household {
                        let held_similar = running
                            .iter()
                            .filter(|(entry_key, entry_owner)| {
                                entry_key.starts_with("similar:")
                                    && entry_owner.as_deref() == Some(owner)
                            })
                            .count();
                        if held_similar >= SIMILAR_HOUSEHOLD_MAX {
                            return false;
                        }
                    }
                }
                running.insert(key.to_owned(), household.map(ToOwned::to_owned));
                true
            }
        };
        if is_new {
            let ending = Ending {
                tasks: Arc::clone(self),
                key: key.to_owned(),
            };
            let started = std::thread::Builder::new()
                .name("couch-task".to_owned())
                .spawn(move || {
                    let _ending = ending;
                    work();
                });
            if started.is_err() {
                return false;
            }
        }
        let deadline = Instant::now() + patience;
        let mut running = locked(&self.running);
        while running.contains_key(key) {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            running = self
                .ended
                .wait_timeout(running, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }

    #[doc(hidden)]
    pub fn wait_for_prefix(&self, prefix: &str, patience: Duration) -> bool {
        let deadline = Instant::now() + patience;
        let mut running = locked(&self.running);
        while running.keys().any(|key| key.starts_with(prefix)) {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            running = self
                .ended
                .wait_timeout(running, deadline.saturating_duration_since(now))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn slow_work_is_not_waited_for_and_not_started_twice() {
        let tasks = Arc::new(Tasks::default());
        let count = Arc::new(AtomicU32::new(0));
        let start = |patience| {
            let count = Arc::clone(&count);
            tasks.run("a", Duration::from_millis(patience), move || {
                count.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(300));
            })
        };
        assert!(!start(20));
        assert!(!start(20));
        assert!(start(5000));
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn work_that_panics_does_not_block_the_next() {
        let tasks = Arc::new(Tasks::default());
        assert!(tasks.run("a", Duration::from_secs(5), || panic!("on purpose")));
        assert!(tasks.run("a", Duration::from_secs(5), || {}));
    }

    #[test]
    fn one_household_holds_at_most_eight_of_twenty_four_slots() {
        let tasks = Arc::new(Tasks::default());
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        for idx in 0..HOUSEHOLD_MAX {
            let gate = Arc::clone(&gate);
            assert!(!tasks.run_for(
                Some("solo"),
                &format!("solo-{idx}"),
                Duration::ZERO,
                move || {
                    let mut open = locked(&gate.0);
                    while !*open {
                        open = gate.1.wait(open).unwrap_or_else(PoisonError::into_inner);
                    }
                },
            ));
        }
        // 9th concurrent task for the same household is refused immediately (does not start).
        let started = Arc::new(AtomicU32::new(0));
        let mark = Arc::clone(&started);
        assert!(!tasks.run_for(
            Some("solo"),
            "solo-extra",
            Duration::from_millis(50),
            move || {
                mark.fetch_add(1, Ordering::SeqCst);
            }
        ));
        assert_eq!(started.load(Ordering::SeqCst), 0);

        // Another household still runs cleanly with 16 slots remaining.
        assert!(tasks.run_for(Some("home"), "home-1", Duration::from_secs(2), || {}));

        *locked(&gate.0) = true;
        gate.1.notify_all();
    }

    #[test]
    fn similar_tasks_are_capped_per_household_and_globally() {
        type Gate = Arc<(Mutex<bool>, Condvar)>;
        let tasks = Arc::new(Tasks::default());
        let gate: Gate = Arc::new((Mutex::new(false), Condvar::new()));
        let hold = |gate: &Gate| {
            let gate = Arc::clone(gate);
            move || {
                let mut open = locked(&gate.0);
                while !*open {
                    open = gate.1.wait(open).unwrap_or_else(PoisonError::into_inner);
                }
            }
        };

        // One household can hold at most 4 `similar:` tasks, not all 12 or 24.
        for idx in 0..SIMILAR_HOUSEHOLD_MAX {
            assert!(!tasks.run_for(
                Some("solo"),
                &format!("similar:solo:movie-{idx}"),
                Duration::ZERO,
                hold(&gate),
            ));
        }
        let started = Arc::new(AtomicU32::new(0));
        let mark = Arc::clone(&started);
        assert!(!tasks.run_for(
            Some("solo"),
            "similar:solo:movie-extra",
            Duration::from_millis(20),
            move || {
                mark.fetch_add(1, Ordering::SeqCst);
            }
        ));
        assert_eq!(started.load(Ordering::SeqCst), 0);

        // That household's own non-similar task and another household's similar task both still run!
        assert!(tasks.run_for(
            Some("solo"),
            "title:en:movie-99",
            Duration::from_secs(2),
            || {}
        ));
        assert!(tasks.run_for(
            Some("home"),
            "similar:home:movie-1",
            Duration::from_secs(2),
            || {}
        ));

        // Even 3 households filling SIMILAR_MAX (12) still leave 12 slots for non-similar work.
        for owner in ["home", "other"] {
            for idx in 0..SIMILAR_HOUSEHOLD_MAX {
                assert!(!tasks.run_for(
                    Some(owner),
                    &format!("similar:{owner}:movie-{idx}"),
                    Duration::ZERO,
                    hold(&gate),
                ));
            }
        }
        let mark2 = Arc::clone(&started);
        assert!(!tasks.run_for(
            Some("fourth"),
            "similar:fourth:movie-1",
            Duration::from_millis(20),
            move || {
                mark2.fetch_add(1, Ordering::SeqCst);
            }
        ));
        assert_eq!(started.load(Ordering::SeqCst), 0);
        assert!(tasks.run_for(
            Some("fourth"),
            "title:en:movie-100",
            Duration::from_secs(2),
            || {}
        ));

        *locked(&gate.0) = true;
        gate.1.notify_all();
    }
}
