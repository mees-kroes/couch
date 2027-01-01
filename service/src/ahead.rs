//! Looks up streams in the background before somebody presses Play, so AIOStreams has already
//! remembered the answer when a person opens a film or episode.
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use crate::{
    aio::Profile,
    config::Config,
    error::StoreResult,
    fetch::locked,
    log::note,
    pages::{ahead_home, play_target_for},
    playback::{AheadOutcome, Playback},
    refresh::Refresher,
    rows::RowName,
    store::{LookAheadOutcome, LookAheadState},
    title::TitleId,
};

const EVERY: Duration = Duration::from_secs(60);
const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;
const MINUTE_MS: i64 = 60_000;
/// Only look ahead for people who used Couch within the last week.
const ACTIVE_DAYS: i64 = 7;
/// Per person: first 3 of Continue watching, first 3 of every home row, first 3 saved titles.
const PER_SECTION: usize = 3;
/// `not_in_time` gets one retry after 30 minutes before waiting for the full due window.
const RETRY_NOT_IN_TIME_MS: i64 = 30 * MINUTE_MS;
/// After an upstream refusal (sign-in, 429, 5xx, unreachable), pause this household for 15 minutes.
const REFUSAL_REST_MS: i64 = 15 * MINUTE_MS;
/// Stay out of the way for 60 s after any person's search.
const SEARCH_QUIET_MS: i64 = MINUTE_MS;
/// Stay out of the way while somebody in the household reported playback in the last 3 minutes.
const WATCH_QUIET_MS: i64 = 3 * MINUTE_MS;

type TargetKey = (TitleId, Option<u32>, Option<u32>);

/// One title (and episode, if a series) to look up on behalf of `profile`.
#[derive(Debug, Clone)]
pub struct AheadTarget {
    pub profile: Profile,
    pub title: TitleId,
    pub season: Option<u32>,
    pub episode: Option<u32>,
}

pub struct LookAhead {
    refresher: Arc<Refresher>,
    playback: Arc<Playback>,
    enabled: bool,
    due_ms: i64,
    per_day: u32,
    interval: Mutex<Duration>,
    quiet_ms: Mutex<(i64, i64)>,
    next_household: AtomicUsize,
    refusal_until: Mutex<HashMap<String, i64>>,
    is_stopping: AtomicBool,
}

impl LookAhead {
    pub fn new(refresher: Arc<Refresher>, playback: Arc<Playback>, config: &Config) -> Self {
        Self {
            refresher,
            playback,
            enabled: config.look_ahead_enabled,
            due_ms: i64::from(config.look_ahead_hours) * HOUR_MS,
            per_day: config.look_ahead_per_day,
            interval: Mutex::new(EVERY),
            quiet_ms: Mutex::new((SEARCH_QUIET_MS, WATCH_QUIET_MS)),
            next_household: AtomicUsize::new(0),
            refusal_until: Mutex::new(HashMap::new()),
            is_stopping: AtomicBool::new(false),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled && self.per_day > 0
    }

    pub fn stop(&self) {
        self.is_stopping.store(true, Ordering::Relaxed);
    }

    #[doc(hidden)]
    pub fn set_test_interval(&self, every: Duration) {
        *locked(&self.interval) = every;
    }

    #[doc(hidden)]
    pub fn set_test_quiet(&self, search_quiet: Duration, watch_quiet: Duration) {
        let search_ms = i64::try_from(search_quiet.as_millis()).unwrap_or(i64::MAX);
        let watch_ms = i64::try_from(watch_quiet.as_millis()).unwrap_or(i64::MAX);
        *locked(&self.quiet_ms) = (search_ms, watch_ms);
    }

    /// Background thread entry point. Runs at most one look-up per interval, waiting for its end
    /// before sleeping until the next.
    pub fn run(self: &Arc<Self>) {
        while !self.is_stopping.load(Ordering::Relaxed) {
            if let Err(error) = self.step() {
                note(&format!("look ahead: {error}"));
            }
            if self.is_stopping.load(Ordering::Relaxed) {
                break;
            }
            let wait = *locked(&self.interval);
            std::thread::park_timeout(wait);
        }
    }

    /// Does at most ONE look-up for at most ONE household. Returns `true` when an upstream
    /// look-up attempt ran (finished, shared, cancelled, or refused).
    pub fn step(&self) -> StoreResult<bool> {
        if !self.is_enabled() || self.is_stopping.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let library = &self.refresher.library;
        let households = &library.households;
        if households.is_empty() {
            return Ok(false);
        }
        let start = self.next_household.load(Ordering::Relaxed) % households.len();
        let (search_quiet_ms, watch_quiet_ms) = *locked(&self.quiet_ms);
        for offset in 0..households.len() {
            if self.is_stopping.load(Ordering::Relaxed) {
                return Ok(false);
            }
            let idx = (start + offset) % households.len();
            let Some(entry) = households.get(idx) else {
                continue;
            };
            let household = entry.label.as_str();
            if !library.has_password(entry)? {
                continue;
            }
            let now = library.store.clock_ms();
            if self.in_refusal_rest(household, now) {
                continue;
            }
            if library
                .store
                .look_ahead_count_since(household, now - DAY_MS)?
                >= self.per_day
            {
                continue;
            }
            if self
                .playback
                .is_household_busy_for_ahead(household, search_quiet_ms, watch_quiet_ms)
            {
                continue;
            }
            let candidates = self.candidates_for_household(household)?;
            for target in candidates {
                if self.is_stopping.load(Ordering::Relaxed) {
                    return Ok(false);
                }
                let state = library.store.look_ahead_state(
                    household,
                    &target.title,
                    target.season,
                    target.episode,
                )?;
                if !is_due(state.as_ref(), now, self.due_ms) {
                    continue;
                }
                let outcome = self.playback.run_ahead_lookup(
                    &target.profile,
                    &target.title,
                    target.season,
                    target.episode,
                    search_quiet_ms,
                    watch_quiet_ms,
                    &self.is_stopping,
                );
                match outcome {
                    AheadOutcome::Skipped => {}
                    AheadOutcome::Busy => break,
                    AheadOutcome::Refused => {
                        locked(&self.refusal_until)
                            .insert(household.to_owned(), now + REFUSAL_REST_MS);
                        self.next_household
                            .store((idx + 1) % households.len(), Ordering::Relaxed);
                        return Ok(true);
                    }
                    AheadOutcome::Finished(_) | AheadOutcome::Shared | AheadOutcome::Cancelled => {
                        self.next_household
                            .store((idx + 1) % households.len(), Ordering::Relaxed);
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    fn in_refusal_rest(&self, household: &str, now: i64) -> bool {
        locked(&self.refusal_until)
            .get(household)
            .is_some_and(|until| now < *until)
    }

    /// Fresh candidate list for `household` strictly from stored data (zero network calls).
    pub fn candidates_for_household(&self, household: &str) -> StoreResult<Vec<AheadTarget>> {
        let library = &self.refresher.library;
        let now = library.store.clock_ms();
        let cutoff = now - ACTIVE_DAYS * DAY_MS;
        let mut active = library.keep.active_profiles_since(cutoff)?;
        active.extend(library.store.profiles_used_since(household, cutoff)?);
        let profiles: Vec<Profile> = library
            .profiles_of(household)?
            .into_iter()
            .filter(|profile| !profile.is_locked && active.contains(&profile.id))
            .collect();
        let mut per_person: Vec<std::vec::IntoIter<AheadTarget>> =
            Vec::with_capacity(profiles.len());
        for profile in profiles {
            let list = self.targets_for_profile(&profile)?;
            if !list.is_empty() {
                per_person.push(list.into_iter());
            }
        }
        Ok(interleave_targets(per_person))
    }

    fn targets_for_profile(&self, profile: &Profile) -> StoreResult<Vec<AheadTarget>> {
        let library = &self.refresher.library;
        let language = self.refresher.settings(&profile.id)?.language;
        let Some(home) = ahead_home(library, profile, &language)? else {
            return Ok(Vec::new());
        };
        let mut raw_ids: Vec<TitleId> = Vec::new();
        if let Some(hero) = &home.hero {
            raw_ids.push(hero.clone());
        }
        if let Some(continue_row) = home
            .rows
            .iter()
            .find(|row| row.name == RowName::ContinueWatching)
        {
            raw_ids.extend(continue_row.titles.iter().take(PER_SECTION).cloned());
        }
        for row in home
            .rows
            .iter()
            .filter(|row| row.name != RowName::ContinueWatching)
        {
            raw_ids.extend(row.titles.iter().take(PER_SECTION).cloned());
        }
        raw_ids.extend(home.saved.iter().take(PER_SECTION).cloned());

        let mut targets = Vec::with_capacity(raw_ids.len());
        let mut seen: HashSet<TargetKey> = HashSet::new();
        for id in raw_ids {
            let Some((season, episode)) = play_target_for(
                library,
                &profile.household,
                &language,
                &id,
                &home.watch,
                &home.started_places,
            )?
            else {
                continue;
            };
            let key = (id.clone(), season, episode);
            if seen.insert(key) {
                targets.push(AheadTarget {
                    profile: profile.clone(),
                    title: id,
                    season,
                    episode,
                });
            }
        }
        Ok(targets)
    }
}

fn is_due(state: Option<&LookAheadState>, now: i64, due_ms: i64) -> bool {
    let Some(state) = state else {
        return true;
    };
    let age = now.saturating_sub(state.checked_at);
    if age >= due_ms {
        return true;
    }
    state.outcome == LookAheadOutcome::NotInTime
        && state.retries == 0
        && age >= RETRY_NOT_IN_TIME_MS
}

fn interleave_targets(mut queues: Vec<std::vec::IntoIter<AheadTarget>>) -> Vec<AheadTarget> {
    let mut seen: HashSet<TargetKey> = HashSet::new();
    let mut out = Vec::new();
    loop {
        let mut progressed = false;
        for queue in &mut queues {
            for target in queue.by_ref() {
                let key = (target.title.clone(), target.season, target.episode);
                if seen.insert(key) {
                    out.push(target);
                    progressed = true;
                    break;
                }
            }
        }
        if !progressed {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(checked_at: i64, outcome: LookAheadOutcome, retries: u32) -> LookAheadState {
        LookAheadState {
            checked_at,
            outcome,
            ms: 100,
            versions: 1,
            by_ahead: true,
            retries,
        }
    }

    #[test]
    fn due_rules_cover_22h_and_single_30m_retry_for_not_in_time() {
        let due_ms = 22 * HOUR_MS;
        let base = 1_000_000_000;
        assert!(is_due(None, base, due_ms));

        let ready = state(base, LookAheadOutcome::Ready, 0);
        assert!(!is_due(Some(&ready), base + due_ms - 1, due_ms));
        assert!(is_due(Some(&ready), base + due_ms, due_ms));

        let first_timeout = state(base, LookAheadOutcome::NotInTime, 0);
        assert!(!is_due(
            Some(&first_timeout),
            base + RETRY_NOT_IN_TIME_MS - 1,
            due_ms
        ));
        assert!(is_due(
            Some(&first_timeout),
            base + RETRY_NOT_IN_TIME_MS,
            due_ms
        ));

        let second_timeout = state(base, LookAheadOutcome::NotInTime, 1);
        assert!(!is_due(
            Some(&second_timeout),
            base + RETRY_NOT_IN_TIME_MS,
            due_ms
        ));
        assert!(!is_due(Some(&second_timeout), base + due_ms - 1, due_ms));
        assert!(is_due(Some(&second_timeout), base + due_ms, due_ms));
    }
}
