//! Small pictures of a film for whoever skips through it, one for every ten seconds. Each is made when the page
//! asks for it, out of a key picture of the film itself: this part reads that from the file, the fenced helper
//! (`scene_maker`) looks at it. What was made is kept.
//!
//! None is made ahead of time. A new one takes about a third of a second, and a film has hundreds of them: the relay
//! that all films come through starts a worker anew after some 500 questions, and that cuts every film in it.
mod store;

use std::{
    collections::{HashMap, HashSet},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use key_pictures::{KeyPictures, Problem, Ranges};
use subtitle_timing::Bytes as _;
use tokio::sync::Notify;

use crate::{
    fetch::{RangeReader, TestMediaRoutes, locked},
    log::note,
    scene_maker::{self, MakerError},
    store::now_ms,
};

pub use self::store::Kept;
use self::store::{KEPT_BYTES_MAX, SCENES_FILE, SceneStore};

const STEP_SECONDS: u32 = 10;
/// No film is longer than a day.
const SECOND_MAX: u32 = 86_400;
/// A key picture that is further away shows another scene.
const NEAREST_MAX_MS: u64 = 20_000;
/// So many pictures are made at the same time, of one film and in all. The helper takes four.
const MAKING_PER_FILM_MAX: usize = 3;
const MAKING_MAX: usize = 4;
/// So many films are known in memory, each with its index. The one that was not used the longest goes.
const FILMS_MAX: usize = 8;
/// After so many failures in a row a film is left alone for a while.
const FAILED_MAX: u32 = 3;
/// More is never read for one index and for one picture.
const INDEX_BYTES_MAX: u64 = 40 * 1024 * 1024;
const PICTURE_BYTES_MAX: u64 = 20 * 1024 * 1024;

/// `{second}.jpg`, the only way a picture is asked for: a multiple of 10, without leading zeros.
pub fn parse_scene_second(file: &str) -> Option<u32> {
    let raw = file.strip_suffix(".jpg")?;
    let is_plain = raw.bytes().all(|byte| byte.is_ascii_digit());
    if !is_plain || (raw.len() > 1 && raw.starts_with('0')) {
        return None;
    }
    let second: u32 = raw.parse().ok()?;
    (second <= SECOND_MAX && second.is_multiple_of(STEP_SECONDS)).then_some(second)
}

/// Whether a file of this kind can have an index. One of an unknown kind is worth a look.
pub fn may_have_index(container: Option<&str>) -> bool {
    container.is_none_or(|kind| matches!(kind, "mkv" | "webm" | "mp4" | "mov" | "m4v" | "unknown"))
}

/// The file of a film that somebody has on. It has no `Debug`, because the address is a secret.
#[derive(Clone)]
pub struct SceneFile {
    /// The same for the same file, as long as it is the same household. Nothing can be read back from it.
    pub key: String,
    pub url: String,
    pub forbidden: Vec<String>,
    pub stream_hosts: Vec<String>,
    /// When this address was found. Addresses get old, so the newest one is read from.
    pub found_at: Instant,
}

/// All times, so that no check has to wait for real.
#[derive(Debug, Clone, Copy)]
pub struct SceneTuning {
    /// The page waits so long for a picture. The work goes on after that.
    pub request_wait: Duration,
    /// How long nobody knocks again at a helper that was not there, and at a file that could not be read.
    pub rest: Duration,
    pub index_time: Duration,
    pub picture_time: Duration,
    /// Longer than the helper gives itself for one picture.
    pub make_time: Duration,
}

impl Default for SceneTuning {
    fn default() -> Self {
        Self {
            request_wait: Duration::from_secs(3),
            rest: Duration::from_secs(60),
            index_time: Duration::from_secs(15),
            picture_time: Duration::from_secs(10),
            make_time: Duration::from_secs(12),
        }
    }
}

struct Indexed {
    pictures: KeyPictures,
    /// How big the file is, when the server said so.
    size_bytes: Option<u64>,
}

struct Film {
    file: SceneFile,
    index: Option<Arc<Indexed>>,
    failed: u32,
    /// Too much failed: no new try before this moment.
    rests_until: Option<Instant>,
    used: Instant,
}

/// A film, and a second in it.
type Place = (String, u32);

/// What is known of the helper.
#[derive(Default, Clone, Copy)]
enum Helper {
    #[default]
    Unknown,
    There,
    /// Nobody listened at its socket, and nobody knocks again before this moment.
    AwayUntil(Instant),
}

#[derive(Default)]
struct State {
    films: HashMap<String, Film>,
    /// The pictures that somebody is making right now. Their films stay known.
    making: HashSet<Place>,
    helper: Helper,
    tuning: SceneTuning,
    test_routes: Option<TestMediaRoutes>,
}

impl State {
    /// What is known of a film, from now on with its newest address.
    fn meet(&mut self, file: &SceneFile) -> &Film {
        if !self.films.contains_key(&file.key) && self.films.len() >= FILMS_MAX {
            let oldest = self
                .films
                .iter()
                .filter(|(key, _)| self.making.iter().all(|(film, _)| film != *key))
                .min_by_key(|(_, film)| film.used)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                self.films.remove(&oldest);
            }
        }
        let film = self.films.entry(file.key.clone()).or_insert_with(|| Film {
            file: file.clone(),
            index: None,
            failed: 0,
            rests_until: None,
            used: file.found_at,
        });
        film.used = Instant::now();
        if file.found_at >= film.file.found_at {
            if file.url != film.file.url {
                // A new address is a new chance.
                film.failed = 0;
                film.rests_until = None;
            }
            film.file = file.clone();
        }
        film
    }

    fn is_helper_away(&self) -> bool {
        matches!(self.helper, Helper::AwayUntil(until) if Instant::now() < until)
    }

    fn has_turn(&self, place: &Place) -> bool {
        if self.making.len() >= MAKING_MAX || self.making.contains(place) {
            return false;
        }
        let has_index = |key: &str| self.films.get(key).is_some_and(|film| film.index.is_some());
        let (key, _) = place;
        if has_index(key) {
            let busy = self.making.iter().filter(|(film, _)| film == key).count();
            busy < MAKING_PER_FILM_MAX
        } else {
            // The index has to be read first. That can take tens of MB, and the service may use little: one at a time.
            self.making.iter().all(|(film, _)| has_index(film))
        }
    }
}

fn is_to_come(moment: Option<Instant>) -> bool {
    moment.is_some_and(|until| Instant::now() < until)
}

/// The right to make one picture. Whoever has it is the only one. Given back when it is dropped, also in a panic.
pub struct Turn {
    scenes: Arc<Scenes>,
    place: Place,
}

impl Turn {
    /// Makes the picture and keeps it. With a slow film that takes up to half a minute.
    pub fn make(self) -> Option<Vec<u8>> {
        let (key, second) = &self.place;
        self.scenes.make(key, *second)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        locked(&self.scenes.state).making.remove(&self.place);
        self.scenes.changed.notify_waiters();
    }
}

/// Why there is no picture this time.
enum Trouble {
    Film,
    HelperAway,
}

/// The parts of a film as `key_pictures` asks for them.
struct FilmRanges {
    reader: RangeReader,
    until: Instant,
    max_bytes: u64,
    size_bytes: OnceLock<u64>,
}

impl Ranges for FilmRanges {
    fn read(&self, from: u64, len: u64) -> Result<Vec<u8>, Problem> {
        // Past the end there is nothing, and a server calls it an error.
        let end = self.size_bytes.get().copied().unwrap_or(u64::MAX);
        let to = from.checked_add(len).ok_or(Problem::Broken)?.min(end);
        if to <= from {
            return Ok(Vec::new());
        }
        if self.reader.bytes_read().saturating_add(to - from) > self.max_bytes {
            return Err(Problem::Broken);
        }
        let part = self
            .reader
            .read(from, to, self.until)
            .map_err(|_| Problem::Unread)?;
        if let Some(size) = part.total_size {
            self.size_bytes.get_or_init(|| size);
        }
        // Only at the end of the file an answer may be shorter. Anything else says nothing about the film.
        let got_to = from.saturating_add(part.bytes.len() as u64);
        if got_to < to && self.size_bytes.get() != Some(&got_to) {
            return Err(Problem::Unread);
        }
        Ok(part.bytes)
    }
}

pub struct Scenes {
    socket: PathBuf,
    store: SceneStore,
    state: Mutex<State>,
    /// Rings when a turn came free or an index was read.
    changed: Notify,
}

impl Scenes {
    pub fn open(state_dir: &Path, socket: PathBuf) -> Self {
        Self {
            socket,
            store: SceneStore::open(&state_dir.join(SCENES_FILE), KEPT_BYTES_MAX),
            state: Mutex::new(State::default()),
            changed: Notify::new(),
        }
    }

    pub fn tuning(&self) -> SceneTuning {
        locked(&self.state).tuning
    }

    #[doc(hidden)]
    pub fn set_test_routes(&self, routes: TestMediaRoutes) {
        locked(&self.state).test_routes = Some(routes);
    }

    #[doc(hidden)]
    pub fn set_test_tuning(&self, tuning: SceneTuning) {
        locked(&self.state).tuning = tuning;
    }

    /// What is kept of that moment.
    pub fn kept(&self, file: &SceneFile, second: u32) -> Kept {
        self.store.scene(&file.key, second, now_ms())
    }

    /// The right to make the picture of a moment of which nothing is kept. Waiting for it takes no thread and no
    /// place, so whoever waits for a film that does not answer holds up nobody. `None`: this film is left alone for
    /// now, or there is no helper.
    pub async fn wait_for_turn(self: &Arc<Self>, file: &SceneFile, second: u32) -> Option<Turn> {
        let place = (file.key.clone(), second);
        loop {
            // It hears of every change from here on, so also of one between looking and waiting.
            let changed = self.changed.notified();
            {
                let mut state = locked(&self.state);
                // Every time again: while this one waited, its film can have made place for others.
                if is_to_come(state.meet(file).rests_until) || state.is_helper_away() {
                    return None;
                }
                if state.has_turn(&place) {
                    state.making.insert(place.clone());
                    return Some(Turn {
                        scenes: Arc::clone(self),
                        place,
                    });
                }
            }
            changed.await;
        }
    }

    /// Only for whoever has the turn.
    fn make(&self, key: &str, second: u32) -> Option<Vec<u8>> {
        // Whoever had the turn before can have made this very one.
        match self.store.scene(key, second, now_ms()) {
            Kept::Picture(jpeg) => return Some(jpeg),
            Kept::Nothing => return None,
            Kept::Missing => {}
        }
        // Before anything of the film is read for nothing.
        if !self.is_helper_there() {
            return None;
        }
        match self.make_now(key, second) {
            Ok(jpeg) => {
                self.note_success(key);
                jpeg
            }
            Err(Trouble::Film) => {
                self.note_failure(key);
                None
            }
            Err(Trouble::HelperAway) => {
                self.note_helper_away();
                None
            }
        }
    }

    /// `Ok(None)`: there is no picture of that moment, and that is kept too.
    fn make_now(&self, key: &str, second: u32) -> Result<Option<Vec<u8>>, Trouble> {
        let Some(index) = self.index_of(key)? else {
            return Ok(None);
        };
        let wanted_ms = u64::from(second) * 1000;
        let nearest = index.pictures.nearest(wanted_ms);
        let is_near = index
            .pictures
            .at_ms(nearest)
            .is_some_and(|at_ms| at_ms.abs_diff(wanted_ms) <= NEAREST_MAX_MS);
        let jpeg = if is_near {
            self.look_at(key, &index, nearest)?
        } else {
            None
        };
        let bytes = jpeg.as_deref().unwrap_or_default();
        self.store.put(key, second, bytes, now_ms());
        Ok(jpeg)
    }

    /// `Ok(None)`: the file has none that we can read, and that is kept.
    fn index_of(&self, key: &str) -> Result<Option<Arc<Indexed>>, Trouble> {
        let known = locked(&self.state)
            .films
            .get(key)
            .and_then(|film| film.index.clone());
        if known.is_some() {
            return Ok(known);
        }
        let ranges = self.ranges(key, INDEX_BYTES_MAX, self.tuning().index_time, None)?;
        match KeyPictures::read(&ranges) {
            Ok(pictures) => {
                let index = Arc::new(Indexed {
                    pictures,
                    size_bytes: ranges.size_bytes.get().copied(),
                });
                if let Some(film) = locked(&self.state).films.get_mut(key) {
                    film.index = Some(Arc::clone(&index));
                }
                self.changed.notify_waiters();
                Ok(Some(index))
            }
            Err(Problem::Unread) => Err(Trouble::Film),
            Err(Problem::NoIndex | Problem::NotSupported | Problem::Broken) => {
                self.store.note_without_index(key, now_ms());
                Ok(None)
            }
        }
    }

    fn look_at(
        &self,
        key: &str,
        index: &Indexed,
        nearest: usize,
    ) -> Result<Option<Vec<u8>>, Trouble> {
        let tuning = self.tuning();
        let ranges = self.ranges(
            key,
            PICTURE_BYTES_MAX,
            tuning.picture_time,
            index.size_bytes,
        )?;
        let film = match index.pictures.one(&ranges, nearest) {
            Ok(one) => one.file,
            Err(Problem::Unread) => return Err(Trouble::Film),
            Err(Problem::NoIndex | Problem::NotSupported | Problem::Broken) => return Ok(None),
        };
        scene_maker::make(&self.socket, &film, tuning.make_time).map_err(|error| match error {
            MakerError::Unreachable => Trouble::HelperAway,
            _ => Trouble::Film,
        })
    }

    /// A reader for one job, at the newest address of the film.
    fn ranges(
        &self,
        key: &str,
        max_bytes: u64,
        within: Duration,
        size_bytes: Option<u64>,
    ) -> Result<FilmRanges, Trouble> {
        let state = locked(&self.state);
        let file = state.films.get(key).ok_or(Trouble::Film)?.file.clone();
        let test_routes = state.test_routes.clone();
        drop(state);
        Ok(FilmRanges {
            reader: RangeReader::with_test_routes(
                file.url,
                file.forbidden,
                &file.stream_hosts,
                max_bytes,
                within,
                test_routes,
            ),
            until: Instant::now() + within,
            max_bytes,
            size_bytes: size_bytes.map_or_else(OnceLock::new, OnceLock::from),
        })
    }

    fn note_success(&self, key: &str) {
        if let Some(film) = locked(&self.state).films.get_mut(key) {
            film.failed = 0;
        }
    }

    /// One bad place does not hold up the rest of a film. An index that cannot be read does, and so does every
    /// failure from the third in a row on, until something works again.
    fn note_failure(&self, key: &str) {
        let mut state = locked(&self.state);
        let until = Instant::now() + state.tuning.rest;
        if let Some(film) = state.films.get_mut(key) {
            film.failed += 1;
            if film.index.is_none() || film.failed >= FAILED_MAX {
                film.rests_until = Some(until);
            }
        }
    }

    /// Whether anybody listens at the helper's socket. Nobody knocks only to see that once it was there, and not
    /// for a while when it was not.
    fn is_helper_there(&self) -> bool {
        let known = locked(&self.state).helper;
        match known {
            Helper::There => return true,
            Helper::AwayUntil(until) if Instant::now() < until => return false,
            Helper::Unknown | Helper::AwayUntil(_) => {}
        }
        if UnixStream::connect(&self.socket).is_err() {
            self.note_helper_away();
            return false;
        }
        let mut state = locked(&self.state);
        // Somebody else can have seen it go in the meantime.
        if !state.is_helper_away() {
            state.helper = Helper::There;
        }
        true
    }

    fn note_helper_away(&self) {
        let mut state = locked(&self.state);
        let is_news = !matches!(state.helper, Helper::AwayUntil(_));
        state.helper = Helper::AwayUntil(Instant::now() + state.tuning.rest);
        drop(state);
        if is_news {
            note(
                "scenes: nobody listens at the helper's socket, so there are no pictures while skipping",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_asked_for_in_one_way_only() {
        assert_eq!(parse_scene_second("0.jpg"), Some(0));
        assert_eq!(parse_scene_second("10.jpg"), Some(10));
        assert_eq!(parse_scene_second("86400.jpg"), Some(86_400));
        for bad in [
            "00.jpg",
            "010.jpg",
            "15.jpg",
            "-10.jpg",
            "+10.jpg",
            "86410.jpg",
            "99999999999.jpg",
            "10.png",
            "10",
            ".jpg",
            "abc.jpg",
            "",
        ] {
            assert_eq!(parse_scene_second(bad), None, "{bad}");
        }
    }

    fn film(key: &str) -> SceneFile {
        SceneFile {
            key: key.to_owned(),
            url: "https://film.example/a.mkv".to_owned(),
            forbidden: Vec::new(),
            stream_hosts: Vec::new(),
            found_at: Instant::now(),
        }
    }

    #[test]
    fn a_film_of_which_a_picture_is_being_made_never_makes_place_for_others() {
        let mut state = State::default();
        state.meet(&film("film-0"));
        state.making.insert(("film-0".to_owned(), 0));
        for number in 1..20 {
            state.meet(&film(&format!("film-{number}")));
        }
        assert_eq!(state.films.len(), FILMS_MAX);
        assert!(state.films.contains_key("film-0"));
        assert!(state.films.contains_key("film-19"));
        assert!(!state.films.contains_key("film-1"));
    }

    #[test]
    fn whoever_waits_for_a_turn_hears_that_the_helper_went_away() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("nobody.sock");
        let scenes = Arc::new(Scenes::open(dir.path(), socket));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            let first = scenes.wait_for_turn(&film("film-a"), 0).await.unwrap();
            let waits = {
                let scenes = Arc::clone(&scenes);
                tokio::spawn(async move {
                    let turn = scenes.wait_for_turn(&film("film-b"), 0).await;
                    turn.is_some()
                })
            };
            tokio::time::sleep(Duration::from_millis(50)).await;
            // An index at a time, and nobody knows that of the first one yet.
            assert!(!waits.is_finished());
            assert_eq!(first.make(), None);
            let had_turn = tokio::time::timeout(Duration::from_secs(1), waits).await;
            assert!(!had_turn.unwrap().unwrap());
        });
    }

    #[test]
    fn that_the_helper_is_not_there_is_said_once_each_time_it_goes() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("helper.sock");
        let scenes = Scenes::open(dir.path(), socket.clone());
        scenes.set_test_tuning(SceneTuning {
            rest: Duration::ZERO,
            ..SceneTuning::default()
        });
        let ((), lines) = crate::log::tests::capture(|| {
            assert!(!scenes.is_helper_there());
            assert!(!scenes.is_helper_there());
            let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
            assert!(scenes.is_helper_there());
            drop(listener);
            // Nobody knocks only to see that. It comes to light with the next picture.
            assert!(scenes.is_helper_there());
            scenes.note_helper_away();
            assert!(!scenes.is_helper_there());
        });
        assert_eq!(lines.len(), 2, "{lines:?}");
    }

    #[test]
    fn more_than_a_film_ever_needs_is_not_read() {
        let file = film("film-a");
        let within = Duration::from_secs(1);
        let ranges = FilmRanges {
            reader: RangeReader::with_test_routes(file.url, Vec::new(), &[], 100, within, None),
            until: Instant::now() + within,
            max_bytes: 100,
            size_bytes: OnceLock::new(),
        };
        assert_eq!(ranges.read(0, 101), Err(Problem::Broken));
    }

    #[test]
    fn only_a_known_kind_without_an_index_is_left_out() {
        for kind in [None, Some("mkv"), Some("mp4"), Some("unknown")] {
            assert!(may_have_index(kind), "{kind:?}");
        }
        for kind in ["avi", "ts", "m2ts", "wmv"] {
            assert!(!may_have_index(Some(kind)), "{kind}");
        }
    }
}
