//! Keeps the copies fresh: in the background all the time, and a little sooner when someone looks at a page.
//! A page waits for this only a moment, except for the very first one.
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use crate::{
    aio::{Aio, Profile},
    error::{PageResult, SourceError, StoreResult},
    fetch::locked,
    images::Images,
    library::{Library, LibraryError, LibraryResult, Rows},
    log::note,
    settings::Settings,
    store::{Dated, now_ms},
    tasks::Tasks,
    title::TitleId,
};

/// How long a page waits for something new before it shows what there is.
const PATIENCE: Duration = Duration::from_millis(1200);
/// The same when there is nothing to show yet.
const FIRST_PATIENCE: Duration = Duration::from_secs(25);
const TICK: Duration = Duration::from_secs(5);

const MINUTE_MS: i64 = 60_000;
/// Someone who is looking gets a copy no older than this.
const LOOKING_MS: i64 = MINUTE_MS;
const ACTIVE_MS: i64 = 2 * MINUTE_MS;
const IDLE_MS: i64 = 30 * MINUTE_MS;
/// Older than this, a page says that it is old.
pub const STALE_MS: i64 = 45 * MINUTE_MS;
const ACTIVE: Duration = Duration::from_secs(600);
const RETRY: Duration = Duration::from_secs(60);
const RETRY_SLOW: Duration = Duration::from_secs(300);
/// Someone who is added, renamed or hidden in AIOStreams changes here this soon.
const PROFILES_EVERY: Duration = Duration::from_mins(10);
const DAY: Duration = Duration::from_hours(24);
const BACKFILL_EVERY: Duration = Duration::from_secs(20);
const BACKFILL_BATCH: usize = 4;
/// When backfill learns new facts about titles in a profile's rows, rebuild at most once this often.
const BACKFILL_ROWS_EVERY_MS: i64 = 15 * MINUTE_MS;

const NAMES_BATCH: usize = 8;
const NAMES_PREFETCH_EVERY: Duration = Duration::from_secs(5);
const NAMES_PREFETCH_BATCH: usize = 2;

pub struct Refresher {
    pub library: Arc<Library>,
    pub images: Arc<Images>,
    pub tasks: Arc<Tasks>,
    language: String,
    /// When each profile was last on a screen.
    visited: Mutex<HashMap<String, Instant>>,
    /// When each piece of work was last begun, so one that fails is not begun again at once.
    begun: Mutex<HashMap<String, Instant>>,
    /// Profiles whose stored rows contain a title recently updated by backfill.
    rows_dirty: Mutex<HashSet<String>>,
    is_stopping: AtomicBool,
}

fn age_ms<Body>(held: Option<&Dated<Body>>) -> i64 {
    held.map_or(i64::MAX, |held| {
        let elapsed = now_ms().saturating_sub(held.at_ms);
        if elapsed < 0 { i64::MAX } else { elapsed }
    })
}

/// Says what went wrong without names of people or titles.
fn report<Done>(what: &str, outcome: LibraryResult<Done>) -> Option<Done> {
    match outcome {
        Ok(done) => Some(done),
        // Said once already when it began, and it goes on until the pause is over or there is a key.
        Err(LibraryError::Source(SourceError::Paused | SourceError::NoKey)) => None,
        Err(error) => {
            note(&format!("{what}: {error}"));
            None
        }
    }
}

impl Refresher {
    pub fn new(library: Arc<Library>, images: Arc<Images>, language: &str) -> Self {
        Self {
            library,
            images,
            tasks: Arc::new(Tasks::default()),
            language: language.to_owned(),
            visited: Mutex::new(HashMap::new()),
            begun: Mutex::new(HashMap::new()),
            rows_dirty: Mutex::new(HashSet::new()),
            is_stopping: AtomicBool::new(false),
        }
    }

    /// True, once, when this was not begun for so long.
    fn is_due(&self, what: &str, every: Duration) -> bool {
        let mut begun = locked(&self.begun);
        let now = Instant::now();
        if begun
            .get(what)
            .is_some_and(|at| now.duration_since(*at) < every)
        {
            return false;
        }
        begun.insert(what.to_owned(), now);
        true
    }

    /// True when `what` has not been begun within `every`, without recording a new timestamp.
    fn is_time(&self, what: &str, every: Duration) -> bool {
        let begun = locked(&self.begun);
        let now = Instant::now();
        begun
            .get(what)
            .is_none_or(|at| now.duration_since(*at) >= every)
    }

    fn note_begun(&self, what: &str) {
        locked(&self.begun).insert(what.to_owned(), Instant::now());
    }

    fn is_active(&self, profile_id: &str) -> bool {
        locked(&self.visited)
            .get(profile_id)
            .is_some_and(|at| at.elapsed() < ACTIVE)
    }

    pub fn settings(&self, profile_id: &str) -> StoreResult<Settings> {
        Settings::of(&self.library.keep, profile_id, &self.language)
    }

    /// The profiles of one household. Waits for them when there are none yet.
    pub fn profiles(self: &Arc<Self>, household: &str) -> PageResult<Vec<Profile>> {
        let held = self.library.profiles_of(household)?;
        if !held.is_empty() {
            return Ok(held);
        }
        let this = Arc::clone(self);
        let name = household.to_owned();
        self.tasks.run_for(
            Some(household),
            &format!("profiles:{household}"),
            FIRST_PATIENCE,
            move || this.read_profiles(&name),
        );
        Ok(self.library.profiles_of(household)?)
    }

    fn read_profiles(&self, household: &str) {
        report(
            &format!("profiles of {household}"),
            self.library.refresh_profiles(household),
        );
    }

    /// Marks `profile_id` as currently active on a screen without running network refreshes.
    pub fn note_visited(&self, profile_id: &str) {
        locked(&self.visited).insert(profile_id.to_owned(), Instant::now());
    }

    /// True when either `play_log` or cached `watch` records a play newer than `rows`.
    pub fn has_play_since_build(&self, profile_id: &str, rows: &Dated<Rows>) -> StoreResult<bool> {
        let logged = self.library.keep.last_play_at(profile_id)?.unwrap_or(0);
        let watch_ms = self
            .library
            .watch(profile_id)?
            .map_or(0, |held| held.body.latest_play_ms());
        let latest = logged.max(watch_ms);
        let baseline = if rows.body.last_play_ms > 0 {
            rows.body.last_play_ms
        } else {
            rows.at_ms
        };
        Ok(latest > baseline)
    }

    /// Runs the network half of a day-rollover rebuild in the background, behind the answer (#27b).
    pub fn refresh_day_rollover(self: &Arc<Self>, profile: &Profile, today: &str) {
        if !self.is_due(&format!("day:{}:{today}", profile.id), DAY) {
            return;
        }
        let this = Arc::clone(self);
        let household = profile.household.clone();
        let key = format!("profile:{}", profile.id);
        let profile = profile.clone();
        self.tasks
            .run_for(Some(&household), &key, Duration::ZERO, move || {
                this.renew(&profile, true, true, false);
            });
    }

    /// Someone opened a page: read what they watched since, but do not let them wait for it.
    pub fn visit(self: &Arc<Self>, profile: &Profile) -> StoreResult<()> {
        self.note_visited(&profile.id);
        let this = Arc::clone(self);
        let rows = self.library.rows(&profile.id)?;
        let key = format!("profile:{}", profile.id);
        if rows.is_none() {
            let profile_for_task = profile.clone();
            self.tasks
                .run_for(Some(&profile.household), &key, FIRST_PATIENCE, move || {
                    this.renew(&profile_for_task, true, false, false);
                });
        } else if let Some(held) = &rows
            && self.has_play_since_build(&profile.id, held)?
        {
            // Someone opened the app after a play since the last build (#27a).
            let profile_for_task = profile.clone();
            self.tasks
                .run_for(Some(&profile.household), &key, PATIENCE, move || {
                    this.renew(&profile_for_task, true, true, false);
                });
        } else if age_ms(self.library.watch(&profile.id)?.as_ref()) > LOOKING_MS
            && self.is_due(&format!("look:{}", profile.id), RETRY / 2)
        {
            let profile_for_task = profile.clone();
            self.tasks
                .run_for(Some(&profile.household), &key, PATIENCE, move || {
                    this.renew(&profile_for_task, true, false, false);
                });
        }
        Ok(())
    }

    /// What they watched, and new rows when that changed or rules/backfill ask for them.
    fn renew(
        self: &Arc<Self>,
        profile: &Profile,
        need_watch: bool,
        is_time_for_rows: bool,
        wait_for_rows: bool,
    ) {
        let what = format!("profile {}", profile.id);
        let owner = Aio::owner(&profile.household);
        let Some(settings) = report(
            &what,
            self.settings(&profile.id).map_err(LibraryError::from),
        ) else {
            return;
        };
        let is_changed = if need_watch {
            report(
                &what,
                self.library.refresh_watch(profile, &settings.language),
            )
            .unwrap_or(false)
        } else {
            false
        };
        // Without knowing what someone watched, a page could recommend exactly that.
        let Some(Some(_)) = report(
            &what,
            self.library.watch(&profile.id).map_err(LibraryError::from),
        ) else {
            return;
        };
        let rows = report(
            &what,
            self.library.rows(&profile.id).map_err(LibraryError::from),
        )
        .flatten();
        let is_first = rows.is_none();
        let needs_full = rows.as_ref().is_none_or(|rows| !rows.body.is_current());
        if is_first {
            report(
                &format!("lists of {}", profile.household),
                self.library.refresh_catalogues(&owner, true),
            );
            report(&what, self.library.build_rows(profile, false));
        }
        if !needs_full && !is_changed && !is_time_for_rows {
            return;
        }
        if is_changed && !is_first {
            report(
                &what,
                self.library
                    .rebuild_rows_local(profile)
                    .map_err(LibraryError::from),
            );
        }
        let this = Arc::clone(self);
        let household = profile.household.clone();
        let key = format!("rows:{}", profile.id);
        let profile = profile.clone();
        let patience = if wait_for_rows {
            Duration::from_secs(60)
        } else {
            Duration::ZERO
        };
        self.tasks
            .run_for(Some(&household), &key, patience, move || {
                if report(
                    &format!("rows of {}", profile.id),
                    this.library.build_rows(&profile, true),
                )
                .is_some()
                {
                    locked(&this.rows_dirty).remove(&profile.id);
                }
            });
    }

    /// Reads what they watched in the background after playback stops.
    pub fn refresh_watch_soon(self: &Arc<Self>, profile: &Profile) {
        let this = Arc::clone(self);
        let household = profile.household.clone();
        let key = format!("profile:{}", profile.id);
        let profile = profile.clone();
        self.tasks
            .run_for(Some(&household), &key, Duration::ZERO, move || {
                this.renew(&profile, true, false, false);
            });
    }

    /// Reads the words of the series someone is watching, after they chose another language.
    pub fn speak(self: &Arc<Self>, profile: &Profile) {
        let this = Arc::clone(self);
        let household = profile.household.clone();
        let key = format!("words:{}", profile.id);
        let profile = profile.clone();
        self.tasks
            .run_for(Some(&household), &key, PATIENCE, move || {
                let what = format!("words of {}", profile.id);
                if let Some(settings) = report(
                    &what,
                    this.settings(&profile.id).map_err(LibraryError::from),
                ) {
                    report(&what, this.library.load_words(&profile, &settings.language));
                }
            });
    }

    /// Rebuilds rows in the background after a `seen_elsewhere` tick, keeping today's
    /// `which_liked` row intact until the next day or a full rebuild.
    pub fn rebuild_rows_after_elsewhere(self: &Arc<Self>, profile: &Profile) {
        let this = Arc::clone(self);
        let household = profile.household.clone();
        let key = format!("rows:{}", profile.id);
        let profile = profile.clone();
        self.tasks
            .run_for(Some(&household), &key, Duration::ZERO, move || {
                if report(
                    &format!("rows of {}", profile.id),
                    this.library.build_rows_after_elsewhere(&profile),
                )
                .is_some()
                {
                    locked(&this.rows_dirty).remove(&profile.id);
                }
            });
    }

    /// Rebuilds rows in the background without throttling (for watched/saved/failed-play changes).
    pub fn rebuild_rows_immediately(self: &Arc<Self>, profile: &Profile) {
        let this = Arc::clone(self);
        let household = profile.household.clone();
        let key = format!("rows:{}", profile.id);
        let profile = profile.clone();
        self.tasks
            .run_for(Some(&household), &key, Duration::ZERO, move || {
                if report(
                    &format!("rows of {}", profile.id),
                    this.library.build_rows(&profile, true),
                )
                .is_some()
                {
                    locked(&this.rows_dirty).remove(&profile.id);
                }
            });
    }

    /// Rebuilds rows in the background after audio languages change, at most once a minute.
    pub fn rebuild_rows_soon(self: &Arc<Self>, profile: &Profile) {
        let has_rows = self.library.rows(&profile.id).ok().flatten().is_some();
        let has_watch = self.library.watch(&profile.id).ok().flatten().is_some();
        if !has_rows || !has_watch {
            return;
        }
        if !self.is_due(&format!("audio-rows:{}", profile.id), RETRY) {
            locked(&self.rows_dirty).insert(profile.id.clone());
            return;
        }
        let this = Arc::clone(self);
        let household = profile.household.clone();
        let key = format!("rows:{}", profile.id);
        let profile = profile.clone();
        self.tasks
            .run_for(Some(&household), &key, Duration::ZERO, move || {
                if report(
                    &format!("rows of {}", profile.id),
                    this.library.build_rows(&profile, true),
                )
                .is_some()
                {
                    locked(&this.rows_dirty).remove(&profile.id);
                }
            });
    }

    /// The background work. Returns after `stop`.
    pub fn run(self: &Arc<Self>) {
        while !self.is_stopping.load(Ordering::Relaxed) {
            if let Err(error) = self.tick() {
                note(&format!("background: {error}"));
            }
            std::thread::park_timeout(TICK);
        }
    }

    pub fn stop(&self) {
        self.is_stopping.store(true, Ordering::Relaxed);
    }

    /// One round. Does what is due and leaves the rest for the next.
    pub fn tick(self: &Arc<Self>) -> StoreResult<()> {
        let library = &self.library;
        if !library.tmdb.has_own_key() {
            let every = if library.tmdb.key_trouble().is_none() {
                PROFILES_EVERY
            } else {
                RETRY
            };
            // At once when a household got its password: from then on the key has to be its key too.
            let whose = format!("tmdb-key:{}", library.labels_with_password()?.join(","));
            if self.is_due(&whose, every) && library.refresh_tmdb_key()? {
                // What had to do without a key may try again at once.
                locked(&self.begun).retain(|what, _| {
                    what != "languages" && what != "chart" && !what.starts_with("rows:")
                });
            }
        }
        if self.is_due("ratings", Duration::from_secs(3600))
            && library.ratings.refresh(&library.store)?
        {
            // New ratings, so other titles may be the greatest.
            locked(&self.begun).retain(|what, _| !what.starts_with("rows:"));
        }
        if self.is_due("intros", Duration::from_secs(3600)) {
            library.intros.refresh(&library.store)?;
        }
        if self.is_due("chart", Duration::from_secs(3600)) && library.refresh_chart()? {
            locked(&self.begun).retain(|what, _| !what.starts_with("rows:"));
        }
        if self.is_due("languages", RETRY_SLOW) {
            report("languages", library.refresh_languages());
        }
        if self.is_due("backfill", BACKFILL_EVERY)
            && let Some(updated) = report("backfill", library.backfill_titles(BACKFILL_BATCH))
            && !updated.is_empty()
        {
            self.mark_rows_needing_rebuild(&updated)?;
        }
        if self.is_due("tidy", DAY) {
            library.store.forget_old(now_ms())?;
            library.keep.expire_inactive_devices()?;
            library.keep.prune_recommender_logs(
                now_ms(),
                library.recommender.logging.shown_retention_days,
                library.recommender.logging.failed_play_retention_days,
            )?;
            self.images.tidy(SystemTime::now())?;
        }
        if !self.is_stopping.load(Ordering::Relaxed)
            && !library.tv_guides.config.countries.is_empty()
        {
            let this = Arc::clone(self);
            self.tasks
                .run_for(None, "tv-guides", Duration::ZERO, move || {
                    let stopping = || this.is_stopping.load(Ordering::Relaxed);
                    if this.library.refresh_tv_guides_until(stopping) {
                        locked(&this.begun).retain(|what, _| !what.starts_with("live:"));
                    }
                });
        }
        for household in &library.households {
            if self.is_stopping.load(Ordering::Relaxed) {
                return Ok(());
            }
            if !library.has_password(household)? {
                continue;
            }
            self.look_after(&household.label)?;
        }
        if !self.is_stopping.load(Ordering::Relaxed) && !library.tmdb.has_waiting_caller() {
            let stopping = || self.is_stopping.load(Ordering::Relaxed);
            library.step_names(NAMES_BATCH, crate::names::FILL_SPACING, stopping)?;
            if self.is_due("names-prefetch", NAMES_PREFETCH_EVERY) {
                library.step_prefetch_names(
                    NAMES_PREFETCH_BATCH,
                    crate::names::PREFETCH_SPACING,
                    stopping,
                )?;
            }
        }
        Ok(())
    }

    /// Notes profiles whose stored rows contain any of `updated`, so their rows rebuild at most once per 15 minutes.
    pub fn mark_rows_needing_rebuild(&self, updated: &[TitleId]) -> StoreResult<()> {
        let updated: HashSet<&TitleId> = updated.iter().collect();
        let mut dirty = locked(&self.rows_dirty);
        for household in &self.library.households {
            for profile in self.library.profiles_of(&household.label)? {
                if profile.is_locked || dirty.contains(&profile.id) {
                    continue;
                }
                let Some(rows) = self.library.rows(&profile.id)? else {
                    continue;
                };
                let touches_rows = rows
                    .body
                    .rows
                    .iter()
                    .flat_map(|row| &row.titles)
                    .any(|id| updated.contains(id));
                if touches_rows {
                    dirty.insert(profile.id);
                }
            }
        }
        Ok(())
    }

    fn look_after(self: &Arc<Self>, household: &str) -> StoreResult<()> {
        let library = &self.library;
        let has_profiles = !library.profiles_of(household)?.is_empty();
        let every = if has_profiles {
            PROFILES_EVERY
        } else {
            RETRY_SLOW
        };
        if library.aio.is_ready_unasked(&Aio::owner(household))
            && self.is_due(&format!("profiles:{household}"), every)
        {
            self.read_profiles(household);
        }
        for profile in library
            .profiles_of(household)?
            .into_iter()
            .filter(|profile| !profile.is_locked)
        {
            if self.is_stopping.load(Ordering::Relaxed) {
                return Ok(());
            }
            let watch_age = age_ms(library.watch(&profile.id)?.as_ref());
            let longest = if self.is_active(&profile.id) {
                ACTIVE_MS
            } else {
                IDLE_MS
            };
            let rows = library.rows(&profile.id)?;
            let rows_age = age_ms(rows.as_ref());
            let outdated_rows = rows.as_ref().is_none_or(|rows| !rows.body.is_current());
            let dirty_due = locked(&self.rows_dirty).contains(&profile.id)
                && rows_age >= BACKFILL_ROWS_EVERY_MS;
            // Rebuild only on outdated rules, backfill updates, or watch changes (no 6-hour rebuild).
            let is_time_for_rows = outdated_rows || dirty_due;
            let need_watch = watch_age > longest || library.watch(&profile.id)?.is_none();
            if !need_watch && !is_time_for_rows {
                continue;
            }
            // Outdated rules, backfill-affected rows, and stale watch retry within a minute.
            let retry = if outdated_rows || dirty_due || need_watch {
                RETRY
            } else {
                RETRY_SLOW
            };
            if (need_watch && !library.aio.is_ready_unasked(&profile))
                || !self.is_due(&format!("rows:{}", profile.id), retry)
            {
                continue;
            }
            let this = Arc::clone(self);
            let key = format!("profile:{}", profile.id);
            let owner = profile.household.clone();
            self.tasks
                .run_for(Some(&owner), &key, Duration::from_secs(60), move || {
                    this.renew(&profile, need_watch, is_time_for_rows, true);
                });
        }
        let owner = Aio::owner(household);
        for (part, is_first) in [("first", true), ("rest", false)] {
            if library.aio.is_ready_unasked(&owner)
                && self.is_due(&format!("lists:{household}:{part}"), RETRY_SLOW)
            {
                report(
                    &format!("lists of {household}"),
                    library.refresh_catalogues(&owner, is_first),
                );
            }
        }
        let live_key = format!("live:{household}");
        let live_outdated = library.live_tv_needs_immediate_refresh(household);
        let live_every = if live_outdated { RETRY } else { RETRY_SLOW };
        if library.aio.is_ready_unasked(&owner) && self.is_time(&live_key, live_every) {
            let this = Arc::clone(self);
            let label = household.to_owned();
            let key_for_task = live_key.clone();
            self.tasks
                .run_for(Some(household), &live_key, Duration::ZERO, move || {
                    // Record the start time only once a slot is granted so a full pool retries on
                    // the next round instead of waiting for `live_every`.
                    this.note_begun(&key_for_task);
                    let stopping = || this.is_stopping.load(Ordering::Relaxed);
                    this.library.tv_guides.wait_for_first_round(stopping);
                    report(
                        &format!("live tv of {label}"),
                        this.library.refresh_live_tv(&owner),
                    );
                });
        }
        Ok(())
    }
}
