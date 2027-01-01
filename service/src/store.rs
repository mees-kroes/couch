//! The cache: a SQLite file in which everything can be made again from AIOStreams, TMDB and IMDb, so deleting it
//! is always safe. What cannot be made again is in `keep.rs`.
//! Titles are shared. What a profile watched is always read by profile id.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    io::{Read, Write},
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};

use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use rusqlite::{Connection, ErrorCode, OptionalExtension, TransactionBehavior, params};
use serde::{Serialize, de::DeserializeOwned};
use subtitle_timing::Ruler;

use crate::{
    error::{StoreError, StoreResult},
    fetch::locked,
    intros::KnownPart,
    lineup::{HeldNumber, is_valid_channel_number},
    playback::{PartKind, VideoPart},
    title::{EpisodeText, Rated, Rating, Show, Title, TitleId, TitleText, is_language},
    tmdb::{ENGLISH, Fetched},
};

/// Raise this when a stored form changes. Compatible bumps migrate in place; older files are made again.
const SCHEMA_VERSION: i64 = 8;
/// TMDB's terms allow six months.
pub const TMDB_DAYS_MAX: i64 = 90;
const DAY_MS: i64 = 86_400_000;
pub const LOOK_AHEAD_KEEP_DAYS: i64 = 3;
pub const LOOK_AHEAD_NOTHING_DAYS: i64 = 7;
const SUBTITLE_CACHE_MAX: i64 = 500;
pub const SUBTITLE_RULER_DAYS: i64 = 30;
const SUBTITLE_RULER_MAX: i64 = 300;
const SUBTITLE_RULER_DECODE_MAX: u64 = 4 * 1024 * 1024;
const LIVE_BLOB_DECODE_MAX: u64 = 64 * 1024 * 1024;
pub const LIVE_NUMBER_HOLD_DAYS: i64 = 30;

/// Remembered alignment outcome for one outside subtitle against one video file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FitOutcome {
    Moved,
    Right,
    Refused,
}

impl FitOutcome {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Moved => "moved",
            Self::Right => "right",
            Self::Refused => "refused",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "moved" => Some(Self::Moved),
            "right" => Some(Self::Right),
            "refused" => Some(Self::Refused),
            _ => None,
        }
    }
}

/// How a stream look-up ended for one household and target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookAheadOutcome {
    Ready,
    Nothing,
    NotInTime,
}

impl LookAheadOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Nothing => "nothing",
            Self::NotInTime => "not_in_time",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "ready" => Some(Self::Ready),
            "nothing" => Some(Self::Nothing),
            "not_in_time" => Some(Self::NotInTime),
            _ => None,
        }
    }
}

/// Last remembered stream look-up for one `(household, title_id, season, episode)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookAheadState {
    pub checked_at: i64,
    pub outcome: LookAheadOutcome,
    pub ms: u64,
    pub versions: u32,
    pub by_ahead: bool,
    pub retries: u32,
}

const NAMES_SQL: &str = "
CREATE TABLE IF NOT EXISTS name_title (
  gen INTEGER NOT NULL,
  id TEXT NOT NULL,
  kind TEXT NOT NULL,
  year INTEGER,
  votes INTEGER NOT NULL,
  popularity REAL NOT NULL,
  genres TEXT NOT NULL,
  orig_lang TEXT,
  names TEXT NOT NULL,
  PRIMARY KEY (gen, id)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS name_person (
  gen INTEGER NOT NULL,
  id INTEGER NOT NULL,
  name TEXT NOT NULL,
  popularity REAL NOT NULL,
  known_for_votes INTEGER NOT NULL,
  PRIMARY KEY (gen, id)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS name_collection (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  part_count INTEGER
) WITHOUT ROWID;
";

const LOOK_AHEAD_SQL: &str = "
CREATE TABLE IF NOT EXISTS look_ahead (
  household TEXT NOT NULL,
  title_id TEXT NOT NULL,
  season INTEGER NOT NULL,
  episode INTEGER NOT NULL,
  checked_at INTEGER NOT NULL,
  outcome TEXT NOT NULL,
  ms INTEGER NOT NULL,
  versions INTEGER NOT NULL,
  by_ahead INTEGER NOT NULL,
  retries INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (household, title_id, season, episode)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS look_ahead_household_at ON look_ahead (household, checked_at);
CREATE INDEX IF NOT EXISTS look_ahead_nothing ON look_ahead (household, outcome, checked_at);
CREATE TABLE IF NOT EXISTS look_ahead_log (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  household TEXT NOT NULL,
  title_id TEXT NOT NULL,
  season INTEGER NOT NULL,
  episode INTEGER NOT NULL,
  checked_at INTEGER NOT NULL,
  outcome TEXT NOT NULL,
  ms INTEGER NOT NULL,
  versions INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS look_ahead_log_at ON look_ahead_log (household, checked_at);
";

const SUBTITLE_TIMING_SQL: &str = "
CREATE TABLE IF NOT EXISTS subtitle_ruler (file_key TEXT PRIMARY KEY, body BLOB NOT NULL, read_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS subtitle_fit (household TEXT NOT NULL, file_key TEXT NOT NULL, sub_key TEXT NOT NULL,
  outcome TEXT NOT NULL, changed_at INTEGER NOT NULL, PRIMARY KEY (household, file_key, sub_key)) WITHOUT ROWID;
";

const CHART_SQL: &str = "
CREATE TABLE IF NOT EXISTS chart (country TEXT PRIMARY KEY, body TEXT NOT NULL, week TEXT NOT NULL,
  tried_at INTEGER NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
";

const DROP_LEGACY_GUIDE_TABLES_SQL: &str = "
DROP TABLE IF EXISTS guide_picture_slot;
DROP TABLE IF EXISTS guide_picture;
DROP TABLE IF EXISTS guide_picture_feed;
";

const KNOWN_PARTS_SQL: &str = "
CREATE TABLE IF NOT EXISTS known_part (imdb_id TEXT NOT NULL, season INTEGER NOT NULL, episode INTEGER NOT NULL,
  kind TEXT NOT NULL, start_ms INTEGER NOT NULL, end_ms INTEGER NOT NULL,
  PRIMARY KEY (imdb_id, season, episode, kind)) WITHOUT ROWID;
";

const TV_LIVE_SQL: &str = "
CREATE TABLE IF NOT EXISTS live_lineup (
  household TEXT PRIMARY KEY,
  body BLOB NOT NULL,
  read_at INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS live_channel_number (
  household TEXT NOT NULL,
  channel_id TEXT NOT NULL,
  list TEXT NOT NULL,
  number INTEGER NOT NULL,
  seen_at INTEGER NOT NULL,
  PRIMARY KEY (household, channel_id)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS tv_official_channels (
  country TEXT PRIMARY KEY,
  url TEXT NOT NULL,
  etag TEXT,
  body BLOB NOT NULL,
  checked_at INTEGER NOT NULL,
  read_at INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS tv_official_events (
  country TEXT NOT NULL,
  block_start INTEGER NOT NULL,
  url TEXT NOT NULL,
  etag TEXT,
  body BLOB NOT NULL,
  checked_at INTEGER NOT NULL,
  read_at INTEGER NOT NULL,
  PRIMARY KEY (country, block_start)
) WITHOUT ROWID;
";

const SUBTITLE_CACHE_SQL: &str = "
CREATE TABLE IF NOT EXISTS subtitle_cache (household TEXT NOT NULL, file_key TEXT NOT NULL, sub_key TEXT NOT NULL,
  body BLOB NOT NULL, read_at INTEGER NOT NULL, PRIMARY KEY (household, file_key, sub_key));
";

const HOUSEHOLD_SCOPE_SQL: &str = "
CREATE TABLE IF NOT EXISTS household_title (household TEXT NOT NULL, id TEXT NOT NULL, body TEXT NOT NULL,
  read_at INTEGER NOT NULL, PRIMARY KEY (household, id)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS household_show (household TEXT NOT NULL, title_id TEXT NOT NULL, body TEXT NOT NULL,
  read_at INTEGER NOT NULL, PRIMARY KEY (household, title_id)) WITHOUT ROWID;
DELETE FROM title WHERE substr(id, 1, 4) = 'aio-';
DELETE FROM show WHERE substr(title_id, 1, 4) = 'aio-';
DROP TABLE IF EXISTS item_link;
CREATE TABLE item_link (household TEXT NOT NULL, item_id TEXT NOT NULL, title_id TEXT NOT NULL,
  read_at INTEGER NOT NULL, PRIMARY KEY (household, item_id)) WITHOUT ROWID;
CREATE INDEX item_link_title ON item_link (household, title_id);
DELETE FROM title_list WHERE substr(name, 1, 8) = 'similar:';
";

const SCHEMA: &str = "
CREATE TABLE title (id TEXT PRIMARY KEY, body TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE title_text (title_id TEXT NOT NULL REFERENCES title (id) ON DELETE CASCADE, language TEXT NOT NULL,
  body TEXT NOT NULL, PRIMARY KEY (title_id, language)) WITHOUT ROWID;
CREATE TABLE show_text (title_id TEXT NOT NULL REFERENCES show (title_id) ON DELETE CASCADE, language TEXT NOT NULL,
  body TEXT NOT NULL, PRIMARY KEY (title_id, language)) WITHOUT ROWID;
CREATE TABLE show (title_id TEXT PRIMARY KEY, body TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE household_title (household TEXT NOT NULL, id TEXT NOT NULL, body TEXT NOT NULL,
  read_at INTEGER NOT NULL, PRIMARY KEY (household, id)) WITHOUT ROWID;
CREATE TABLE household_show (household TEXT NOT NULL, title_id TEXT NOT NULL, body TEXT NOT NULL,
  read_at INTEGER NOT NULL, PRIMARY KEY (household, title_id)) WITHOUT ROWID;
CREATE TABLE title_list (name TEXT PRIMARY KEY, body TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE item_link (household TEXT NOT NULL, item_id TEXT NOT NULL, title_id TEXT NOT NULL,
  read_at INTEGER NOT NULL, PRIMARY KEY (household, item_id)) WITHOUT ROWID;
CREATE INDEX item_link_title ON item_link (household, title_id);
CREATE TABLE outside_link (outside_id TEXT PRIMARY KEY, body TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE image (file TEXT PRIMARY KEY, chosen_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE rating (imdb_id TEXT PRIMARY KEY, tenths INTEGER NOT NULL, votes INTEGER NOT NULL) WITHOUT ROWID;
CREATE INDEX rating_votes ON rating (votes);
CREATE TABLE profile (id TEXT PRIMARY KEY, household TEXT NOT NULL, place INTEGER NOT NULL, body TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE profile_part (profile_id TEXT NOT NULL REFERENCES profile (id) ON DELETE CASCADE, part TEXT NOT NULL,
  body TEXT NOT NULL, made_at INTEGER NOT NULL, PRIMARY KEY (profile_id, part)) WITHOUT ROWID;
CREATE TABLE fact (name TEXT PRIMARY KEY, body TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE live_tv (household TEXT PRIMARY KEY, body TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE live_logo (household TEXT NOT NULL, file TEXT NOT NULL, item_id TEXT NOT NULL,
  tag TEXT NOT NULL, chosen_at INTEGER NOT NULL, PRIMARY KEY (household, file)) WITHOUT ROWID;
CREATE TABLE bad_subtitle (household TEXT NOT NULL, file_key TEXT NOT NULL, sub_key TEXT NOT NULL,
  marked_at INTEGER NOT NULL, PRIMARY KEY (household, file_key, sub_key)) WITHOUT ROWID;
CREATE TABLE subtitle_cache (household TEXT NOT NULL, file_key TEXT NOT NULL, sub_key TEXT NOT NULL,
  body BLOB NOT NULL, read_at INTEGER NOT NULL, PRIMARY KEY (household, file_key, sub_key));
CREATE TABLE subtitle_ruler (file_key TEXT PRIMARY KEY, body BLOB NOT NULL, read_at INTEGER NOT NULL);
CREATE TABLE subtitle_fit (household TEXT NOT NULL, file_key TEXT NOT NULL, sub_key TEXT NOT NULL,
  outcome TEXT NOT NULL, changed_at INTEGER NOT NULL, PRIMARY KEY (household, file_key, sub_key)) WITHOUT ROWID;
CREATE TABLE chart (country TEXT PRIMARY KEY, body TEXT NOT NULL, week TEXT NOT NULL,
  tried_at INTEGER NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE look_ahead (household TEXT NOT NULL, title_id TEXT NOT NULL, season INTEGER NOT NULL,
  episode INTEGER NOT NULL, checked_at INTEGER NOT NULL, outcome TEXT NOT NULL, ms INTEGER NOT NULL,
  versions INTEGER NOT NULL, by_ahead INTEGER NOT NULL, retries INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (household, title_id, season, episode)) WITHOUT ROWID;
CREATE INDEX look_ahead_household_at ON look_ahead (household, checked_at);
CREATE INDEX look_ahead_nothing ON look_ahead (household, outcome, checked_at);
CREATE TABLE look_ahead_log (id INTEGER PRIMARY KEY AUTOINCREMENT, household TEXT NOT NULL,
  title_id TEXT NOT NULL, season INTEGER NOT NULL, episode INTEGER NOT NULL, checked_at INTEGER NOT NULL,
  outcome TEXT NOT NULL, ms INTEGER NOT NULL, versions INTEGER NOT NULL);
CREATE INDEX look_ahead_log_at ON look_ahead_log (household, checked_at);
CREATE TABLE name_title (gen INTEGER NOT NULL, id TEXT NOT NULL, kind TEXT NOT NULL, year INTEGER,
  votes INTEGER NOT NULL, popularity REAL NOT NULL, genres TEXT NOT NULL, orig_lang TEXT,
  names TEXT NOT NULL, PRIMARY KEY (gen, id)) WITHOUT ROWID;
CREATE TABLE name_person (gen INTEGER NOT NULL, id INTEGER NOT NULL, name TEXT NOT NULL,
  popularity REAL NOT NULL, known_for_votes INTEGER NOT NULL, PRIMARY KEY (gen, id)) WITHOUT ROWID;
CREATE TABLE name_collection (id INTEGER PRIMARY KEY, name TEXT NOT NULL, part_count INTEGER) WITHOUT ROWID;
";

pub struct Store {
    writer: Mutex<Connection>,
    reader: Mutex<Connection>,
    clock_offset_ms: AtomicI64,
}

/// Something stored, with the moment it was read or made.
#[derive(Debug, Clone, PartialEq)]
pub struct Dated<Body> {
    pub body: Body,
    pub at_ms: i64,
}

pub type DatedList = Dated<Vec<TitleId>>;
/// `(file, item_id, tag)` for a Live TV channel logo.
pub type LiveLogoEntry = (String, String, String);
/// `(item_id, tag)` for fetching a chosen Live TV channel logo from AIOStreams.
pub type LiveLogoSource = (String, String);

/// Stored official channel list for one country.
#[derive(Debug, Clone)]
pub struct StoredOfficialChannels {
    pub country: String,
    pub url: String,
    pub etag: Option<String>,
    pub body: Vec<u8>,
    pub checked_at: i64,
    pub read_at: i64,
}

/// Stored official event guide block for one `(country, block_start)`.
#[derive(Debug, Clone)]
pub struct StoredOfficialEventsBlock {
    pub country: String,
    pub block_start: i64,
    pub url: String,
    pub etag: Option<String>,
    pub body: Vec<u8>,
    pub checked_at: i64,
    pub read_at: i64,
}

/// One stored weekly chart (e.g. Netflix Top 10) for a country.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredChart {
    pub body: String,
    pub week: String,
    pub tried_at: i64,
    pub read_at: i64,
}

/// One title entry stored in `name_title`.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredNameTitle {
    pub id: TitleId,
    pub kind: crate::title::Kind,
    pub year: Option<u16>,
    pub votes: u32,
    pub popularity: f64,
    pub genre_ids: Vec<u16>,
    pub original_language: Option<String>,
    /// Keyed by `"orig"`, `"en"`, `"nl"`, ...
    pub names: BTreeMap<String, String>,
}

/// One person entry stored in `name_person`.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredNamePerson {
    pub id: u64,
    pub name: String,
    pub popularity: f64,
    pub known_for_votes: u32,
}

/// One film series entry stored in `name_collection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredNameCollection {
    pub id: u64,
    pub name: String,
    pub part_count: Option<u16>,
}

pub fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// The one way to open a SQLite file here.
pub fn connect(path: &Path) -> StoreResult<Connection> {
    let connection = Connection::open(path)?;
    connection.pragma_update(None, "foreign_keys", true)?;
    connection.pragma_update(None, "busy_timeout", 5000)?;
    connection.pragma_update(None, "journal_mode", "WAL")?;
    // Losing the last seconds in a power cut costs nothing here: the file can be made again.
    connection.pragma_update(None, "synchronous", "NORMAL")?;
    Ok(connection)
}

/// Reads the stored schema version, or `None` when the file is missing or not a valid database.
/// A file that is merely busy is an error, so a second copy of this service never deletes the store of the first.
fn stored_schema_version(path: &Path) -> StoreResult<Option<i64>> {
    if !path.exists() {
        return Ok(None);
    }
    let version = connect(path).and_then(|connection| {
        Ok(connection.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?)
    });
    match version {
        Ok(version) => Ok(Some(version)),
        Err(StoreError::Sqlite(error)) => match error.sqlite_error_code() {
            Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt) => Ok(None),
            _ => Err(error.into()),
        },
        Err(error) => Err(error),
    }
}

impl Store {
    /// Opens the file, migrating compatible versions in place so old rows stay readable immediately,
    /// or starts a new file when it is missing, damaged or of an incompatible older form.
    pub fn open(path: &Path) -> StoreResult<Self> {
        match stored_schema_version(path)? {
            Some(SCHEMA_VERSION) => {}
            Some(version @ 3..=7) => {
                let mut connection = connect(path)?;
                let transaction =
                    connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
                if version < 4 {
                    transaction.execute_batch(SUBTITLE_CACHE_SQL)?;
                }
                if version < 5 {
                    transaction.execute_batch(HOUSEHOLD_SCOPE_SQL)?;
                }
                if version < 6 {
                    transaction.execute_batch(SUBTITLE_TIMING_SQL)?;
                }
                if version < 7 {
                    transaction.execute_batch(CHART_SQL)?;
                    transaction.execute_batch(LOOK_AHEAD_SQL)?;
                }
                if version < 8 {
                    transaction.execute_batch(NAMES_SQL)?;
                }
                transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
                transaction.commit()?;
            }
            _ => {
                for suffix in ["", "-wal", "-shm"] {
                    let mut name = path.as_os_str().to_owned();
                    name.push(suffix);
                    match fs::remove_file(&name) {
                        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                            return Err(error.into());
                        }
                        _ => {}
                    }
                }
                let mut connection = connect(path)?;
                let transaction =
                    connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
                transaction.execute_batch(SCHEMA)?;
                transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
                transaction.commit()?;
            }
        }
        let writer = connect(path)?;
        writer.execute_batch(DROP_LEGACY_GUIDE_TABLES_SQL)?;
        writer.execute_batch(KNOWN_PARTS_SQL)?;
        writer.execute_batch(TV_LIVE_SQL)?;
        Ok(Self {
            writer: Mutex::new(writer),
            reader: Mutex::new(connect(path)?),
            clock_offset_ms: AtomicI64::new(0),
        })
    }

    /// Wall-clock milliseconds, optionally shifted by `advance_test_clock` in tests.
    pub fn clock_ms(&self) -> i64 {
        now_ms().saturating_add(self.clock_offset_ms.load(Ordering::Relaxed))
    }

    #[doc(hidden)]
    pub fn advance_test_clock(&self, delta: Duration) {
        let added = i64::try_from(delta.as_millis()).unwrap_or(i64::MAX);
        self.clock_offset_ms.fetch_add(added, Ordering::Relaxed);
    }

    #[doc(hidden)]
    pub fn rewind_test_clock(&self, delta: Duration) {
        let removed = i64::try_from(delta.as_millis()).unwrap_or(i64::MAX);
        self.clock_offset_ms.fetch_sub(removed, Ordering::Relaxed);
    }

    // Titles ------------------------------------------------------------------

    /// Saves a title in all its languages, and makes its artwork fetchable.
    pub fn save_title(&self, fetched: &Fetched) -> StoreResult<()> {
        let now = now_ms();
        let title = &fetched.title;
        let mut files: BTreeSet<&String> = [&title.art.titled, &title.art.clean, &title.art.poster]
            .into_iter()
            .flatten()
            .collect();
        files.extend(title.art.logo.as_ref().map(|logo| &logo.file));
        let mut writer = locked(&self.writer);
        let transaction = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // This also deletes the old texts.
        transaction
            .prepare_cached("DELETE FROM title WHERE id = ?1")?
            .execute([title.id.as_str()])?;
        transaction
            .prepare_cached("INSERT INTO title VALUES (?1, ?2, ?3)")?
            .execute(params![
                title.id.as_str(),
                serde_json::to_string(title)?,
                now
            ])?;
        for (language, text) in &fetched.texts {
            transaction
                .prepare_cached("INSERT INTO title_text VALUES (?1, ?2, ?3)")?
                .execute(params![
                    title.id.as_str(),
                    language,
                    serde_json::to_string(text)?
                ])?;
            files.extend([&text.titled, &text.poster].into_iter().flatten());
            files.extend(text.logo.as_ref().map(|logo| &logo.file));
        }
        for file in files {
            transaction
                .prepare_cached("INSERT OR REPLACE INTO image VALUES (?1, ?2)")?
                .execute(params![file, now])?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn title_read_at(&self, id: &TitleId) -> StoreResult<Option<i64>> {
        Ok(locked(&self.reader)
            .prepare_cached("SELECT read_at FROM title WHERE id = ?1")?
            .query_row([id.as_str()], |row| row.get(0))
            .optional()?)
    }

    pub fn title(&self, id: &TitleId, language: &str) -> StoreResult<Option<Title>> {
        Ok(self.titles([id], language)?.remove(id))
    }

    /// Those that are there, in the given language as far as they have it. The rest is left out.
    pub fn titles<'id>(
        &self,
        ids: impl IntoIterator<Item = &'id TitleId>,
        language: &str,
    ) -> StoreResult<HashMap<TitleId, Title>> {
        let reader = locked(&self.reader);
        let mut statement = reader.prepare_cached("SELECT body FROM title WHERE id = ?1")?;
        let mut texts = reader
            .prepare_cached("SELECT body FROM title_text WHERE title_id = ?1 AND language = ?2")?;
        let mut found = HashMap::new();
        for id in ids {
            if found.contains_key(id) {
                continue;
            }
            let body: Option<String> = statement
                .query_row([id.as_str()], |row| row.get(0))
                .optional()?;
            let Some(body) = body else {
                continue;
            };
            let mut title: Title = serde_json::from_str(&body)?;
            let text: Option<TitleText> = if language == ENGLISH {
                None
            } else {
                texts
                    .query_row([id.as_str(), language], |row| row.get::<_, String>(0))
                    .optional()?
                    .map(|raw| serde_json::from_str(&raw))
                    .transpose()?
            };
            apply_language(&mut title, language, text);
            found.insert(id.clone(), title);
        }
        Ok(found)
    }

    /// Saves a non-TMDB (`aio-...`) title scoped strictly to `household`.
    pub fn save_household_title(&self, household: &str, title: &Title) -> StoreResult<()> {
        locked(&self.writer)
            .prepare_cached("INSERT OR REPLACE INTO household_title VALUES (?1, ?2, ?3, ?4)")?
            .execute(params![
                household,
                title.id.as_str(),
                serde_json::to_string(title)?,
                now_ms()
            ])?;
        Ok(())
    }

    /// Reads one title visible to `household`: shared TMDB titles or this household's `aio-...` titles.
    pub fn title_for(
        &self,
        household: &str,
        id: &TitleId,
        language: &str,
    ) -> StoreResult<Option<Title>> {
        Ok(self.titles_for(household, [id], language)?.remove(id))
    }

    /// Titles visible to `household`: shared TMDB titles plus this household's own `aio-...` titles.
    pub fn titles_for<'id>(
        &self,
        household: &str,
        ids: impl IntoIterator<Item = &'id TitleId>,
        language: &str,
    ) -> StoreResult<HashMap<TitleId, Title>> {
        let reader = locked(&self.reader);
        let mut statement = reader.prepare_cached("SELECT body FROM title WHERE id = ?1")?;
        let mut household_stmt = reader
            .prepare_cached("SELECT body FROM household_title WHERE household = ?1 AND id = ?2")?;
        let mut texts = reader
            .prepare_cached("SELECT body FROM title_text WHERE title_id = ?1 AND language = ?2")?;
        let mut found = HashMap::new();
        for id in ids {
            if found.contains_key(id) {
                continue;
            }
            if id.tmdb_ref().is_none() {
                let body: Option<String> = household_stmt
                    .query_row([household, id.as_str()], |row| row.get(0))
                    .optional()?;
                if let Some(body) = body {
                    found.insert(id.clone(), serde_json::from_str(&body)?);
                }
                continue;
            }
            let body: Option<String> = statement
                .query_row([id.as_str()], |row| row.get(0))
                .optional()?;
            let Some(body) = body else {
                continue;
            };
            let mut title: Title = serde_json::from_str(&body)?;
            let text: Option<TitleText> = if language == ENGLISH {
                None
            } else {
                texts
                    .query_row([id.as_str(), language], |row| row.get::<_, String>(0))
                    .optional()?
                    .map(|raw| serde_json::from_str(&raw))
                    .transpose()?
            };
            apply_language(&mut title, language, text);
            found.insert(id.clone(), title);
        }
        Ok(found)
    }

    /// Visits cached English JSON bodies for `ids` under a single read snapshot, skipping unused
    /// `Title` fields and per-row WAL lock churn during local recommendation rebuilds.
    pub fn visit_title_bodies<'id>(
        &self,
        household: &str,
        ids: impl IntoIterator<Item = &'id TitleId>,
        mut visit: impl FnMut(&TitleId, &str) -> StoreResult<()>,
    ) -> StoreResult<()> {
        let reader = locked(&self.reader);
        let read_tx = reader.unchecked_transaction()?;
        {
            let mut statement = read_tx.prepare_cached("SELECT body FROM title WHERE id = ?1")?;
            let mut household_stmt = read_tx.prepare_cached(
                "SELECT body FROM household_title WHERE household = ?1 AND id = ?2",
            )?;
            let mut seen = HashSet::new();
            for id in ids {
                if !seen.insert(id) {
                    continue;
                }
                let mut rows = if id.tmdb_ref().is_none() {
                    household_stmt.query([household, id.as_str()])?
                } else {
                    statement.query([id.as_str()])?
                };
                if let Some(row) = rows.next()? {
                    let raw = row.get_ref(0)?.as_str().map_err(|err| {
                        rusqlite::Error::FromSqlConversionFailure(
                            0,
                            rusqlite::types::Type::Text,
                            Box::new(err),
                        )
                    })?;
                    visit(id, raw)?;
                }
            }
        }
        read_tx.finish()?;
        Ok(())
    }

    /// All shared TMDB titles (in `language`) plus this household's own non-TMDB (`aio-...`) titles.
    pub fn all_titles_for(&self, household: &str, language: &str) -> StoreResult<Vec<Title>> {
        let reader = locked(&self.reader);
        let mut found = Vec::new();
        {
            let mut statement = reader.prepare_cached("SELECT id, body FROM title ORDER BY id")?;
            let mut texts = reader.prepare_cached(
                "SELECT body FROM title_text WHERE title_id = ?1 AND language = ?2",
            )?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                let raw_id: String = row.get(0)?;
                let mut title: Title = serde_json::from_str(&row.get::<_, String>(1)?)?;
                let text: Option<TitleText> = if language == ENGLISH {
                    None
                } else {
                    texts
                        .query_row([raw_id.as_str(), language], |row| row.get::<_, String>(0))
                        .optional()?
                        .map(|raw| serde_json::from_str(&raw))
                        .transpose()?
                };
                apply_language(&mut title, language, text);
                found.push(title);
            }
        }
        {
            let mut statement = reader.prepare_cached(
                "SELECT body FROM household_title WHERE household = ?1 ORDER BY id",
            )?;
            let mut rows = statement.query([household])?;
            while let Some(row) = rows.next()? {
                found.push(serde_json::from_str(&row.get::<_, String>(0)?)?);
            }
        }
        Ok(found)
    }

    /// TMDB titles saved before release dates/collections, own-language `original_name`, or
    /// TV genre keywords (10765 split) were stored, newest first.
    pub fn titles_needing_release_info(&self, limit: usize) -> StoreResult<Vec<TitleId>> {
        let reader = locked(&self.reader);
        let mut statement = reader.prepare_cached(
            "SELECT id, body FROM title
             WHERE body NOT LIKE '%\"has_release_info\":true%'
                OR (body NOT LIKE '%\"has_original_name\":true%'
                    AND body NOT LIKE '%\"language\":\"en\"%'
                    AND body NOT LIKE '%\"language\":null%')
                OR (body NOT LIKE '%\"has_genre_keywords\":true%'
                    AND substr(id, 1, 7) = 'series-'
                    AND body LIKE '%\"sci-fi\"%'
                    AND body LIKE '%\"fantasy\"%')
             ORDER BY read_at DESC",
        )?;
        let mut texts = reader
            .prepare_cached("SELECT body FROM title_text WHERE title_id = ?1 AND language = ?2")?;
        let mut rows = statement.query([])?;
        let mut found = Vec::new();
        while let Some(row) = rows.next()? {
            let raw_id: String = row.get(0)?;
            let Some(id) = TitleId::parse(&raw_id).filter(|id| id.tmdb_ref().is_some()) else {
                continue;
            };
            let body: String = row.get(1)?;
            let Ok(title) = serde_json::from_str::<Title>(&body) else {
                continue;
            };
            let needs_release = !title.has_release_info;
            let needs_own_name = !title.has_original_name
                && title
                    .language
                    .as_deref()
                    .filter(|lang| *lang != ENGLISH && is_language(lang))
                    .is_some_and(|lang| {
                        let existing = texts
                            .query_row([raw_id.as_str(), lang], |row| row.get::<_, String>(0))
                            .optional()
                            .ok()
                            .flatten()
                            .and_then(|raw| serde_json::from_str::<TitleText>(&raw).ok());
                        existing
                            .and_then(|text| text.name)
                            .is_none_or(|word| word.trim().is_empty())
                    });
            let needs_genre_keywords = title.kind == crate::title::Kind::Series
                && !title.has_genre_keywords
                && title.genres.iter().any(|genre| genre == "sci-fi")
                && title.genres.iter().any(|genre| genre == "fantasy");
            if needs_release || needs_own_name || needs_genre_keywords {
                found.push(id);
                if found.len() >= limit {
                    break;
                }
            }
        }
        Ok(found)
    }

    /// True when a cached TMDB title predates `original_name`, was made in `language`, and lacks a
    /// translated name in `language` (so opening its title page refreshes it immediately).
    pub fn title_needs_original_name(&self, id: &TitleId, language: &str) -> StoreResult<bool> {
        if id.tmdb_ref().is_none() || language == ENGLISH || !is_language(language) {
            return Ok(false);
        }
        let reader = locked(&self.reader);
        let body: Option<String> = reader
            .prepare_cached("SELECT body FROM title WHERE id = ?1")?
            .query_row([id.as_str()], |row| row.get(0))
            .optional()?;
        let Some(body) = body else {
            return Ok(false);
        };
        let title: Title = serde_json::from_str(&body)?;
        if title.has_original_name || title.language.as_deref() != Some(language) {
            return Ok(false);
        }
        let text: Option<String> = reader
            .prepare_cached("SELECT body FROM title_text WHERE title_id = ?1 AND language = ?2")?
            .query_row([id.as_str(), language], |row| row.get(0))
            .optional()?;
        let has_name = text
            .and_then(|raw| serde_json::from_str::<TitleText>(&raw).ok())
            .and_then(|text| text.name)
            .is_some_and(|word| !word.trim().is_empty());
        Ok(!has_name)
    }

    pub fn save_show(&self, id: &TitleId, show: &Show) -> StoreResult<()> {
        let now = now_ms();
        let mut writer = locked(&self.writer);
        let transaction = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction
            .prepare_cached(
                "INSERT INTO show VALUES (?1, ?2, ?3)
                 ON CONFLICT (title_id) DO UPDATE SET body = excluded.body, read_at = excluded.read_at",
            )?
            .execute(params![id.as_str(), serde_json::to_string(show)?, now])?;
        for episode in show.seasons.iter().flat_map(|season| &season.episodes) {
            if let Some(file) = &episode.still {
                transaction
                    .prepare_cached("INSERT OR REPLACE INTO image VALUES (?1, ?2)")?
                    .execute(params![file, now])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn save_household_show(
        &self,
        household: &str,
        id: &TitleId,
        show: &Show,
    ) -> StoreResult<()> {
        locked(&self.writer)
            .prepare_cached("INSERT OR REPLACE INTO household_show VALUES (?1, ?2, ?3, ?4)")?
            .execute(params![
                household,
                id.as_str(),
                serde_json::to_string(show)?,
                now_ms()
            ])?;
        Ok(())
    }

    pub fn show(&self, id: &TitleId) -> StoreResult<Option<Dated<Show>>> {
        self.one(
            "SELECT body, read_at FROM show WHERE title_id = ?1",
            id.as_str(),
        )
    }

    pub fn show_for(&self, household: &str, id: &TitleId) -> StoreResult<Option<Dated<Show>>> {
        if id.tmdb_ref().is_some() {
            return self.show(id);
        }
        let reader = locked(&self.reader);
        let mut statement = reader.prepare_cached(
            "SELECT body, read_at FROM household_show WHERE household = ?1 AND title_id = ?2",
        )?;
        let raw: Option<(String, i64)> = statement
            .query_row([household, id.as_str()], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?;
        raw.map(|(body, at_ms)| {
            Ok(Dated {
                body: serde_json::from_str(&body)?,
                at_ms,
            })
        })
        .transpose()
    }

    pub fn save_show_text(
        &self,
        id: &TitleId,
        language: &str,
        texts: &[EpisodeText],
    ) -> StoreResult<()> {
        locked(&self.writer)
            .prepare_cached("INSERT OR REPLACE INTO show_text VALUES (?1, ?2, ?3)")?
            .execute(params![
                id.as_str(),
                language,
                serde_json::to_string(texts)?
            ])?;
        Ok(())
    }

    /// None when the words of this language were never asked for.
    pub fn show_text(&self, id: &TitleId, language: &str) -> StoreResult<Option<Vec<EpisodeText>>> {
        let body: Option<String> = locked(&self.reader)
            .prepare_cached("SELECT body FROM show_text WHERE title_id = ?1 AND language = ?2")?
            .query_row([id.as_str(), language], |row| row.get(0))
            .optional()?;
        Ok(body.map(|body| serde_json::from_str(&body)).transpose()?)
    }

    /// Whether this service chose the picture. Nothing else may be fetched.
    pub fn is_chosen_image(&self, file: &str) -> StoreResult<bool> {
        Ok(locked(&self.reader)
            .prepare_cached("SELECT 1 FROM image WHERE file = ?1")?
            .exists([file])?)
    }

    // Lists of titles: catalogues, similar titles, genres ---------------------

    pub fn save_list(&self, name: &str, ids: &[TitleId]) -> StoreResult<()> {
        locked(&self.writer)
            .prepare_cached("INSERT OR REPLACE INTO title_list VALUES (?1, ?2, ?3)")?
            .execute(params![name, serde_json::to_string(ids)?, now_ms()])?;
        Ok(())
    }

    pub fn list(&self, name: &str) -> StoreResult<Option<DatedList>> {
        self.one("SELECT body, read_at FROM title_list WHERE name = ?1", name)
    }

    /// Lists whose name begins with `prefix`, which holds only our own words.
    pub fn lists(&self, prefix: &str) -> StoreResult<Vec<Vec<TitleId>>> {
        let reader = locked(&self.reader);
        let mut statement = reader.prepare_cached(
            "SELECT body FROM title_list WHERE substr(name, 1, length(?1)) = ?1 ORDER BY name",
        )?;
        let mut rows = statement.query([prefix])?;
        let mut found = Vec::new();
        while let Some(row) = rows.next()? {
            found.push(serde_json::from_str(&row.get::<_, String>(0)?)?);
        }
        Ok(found)
    }

    pub fn forget_lists_except(&self, prefix: &str, names: &[String]) -> StoreResult<()> {
        let held: Vec<String> = {
            let reader = locked(&self.reader);
            let mut statement = reader.prepare_cached(
                "SELECT name FROM title_list WHERE substr(name, 1, length(?1)) = ?1",
            )?;
            let rows = statement.query_map([prefix], |row| row.get(0))?;
            rows.collect::<Result<_, _>>()?
        };
        let writer = locked(&self.writer);
        for name in held.iter().filter(|name| !names.contains(name)) {
            writer.execute("DELETE FROM title_list WHERE name = ?1", [name])?;
        }
        Ok(())
    }

    // Links between ids (scoped per household) --------------------------------

    pub fn save_item_link(
        &self,
        household: &str,
        item_id: &str,
        title_id: &TitleId,
    ) -> StoreResult<()> {
        locked(&self.writer)
            .prepare_cached("INSERT OR REPLACE INTO item_link VALUES (?1, ?2, ?3, ?4)")?
            .execute(params![household, item_id, title_id.as_str(), now_ms()])?;
        Ok(())
    }

    pub fn title_of_item(&self, household: &str, item_id: &str) -> StoreResult<Option<TitleId>> {
        let id: Option<String> = locked(&self.reader)
            .prepare_cached("SELECT title_id FROM item_link WHERE household = ?1 AND item_id = ?2")?
            .query_row([household, item_id], |row| row.get(0))
            .optional()?;
        Ok(id.as_deref().and_then(TitleId::parse))
    }

    /// The id under which AIOStreams last showed the title for this household.
    pub fn item_of_title(
        &self,
        household: &str,
        title_id: &TitleId,
    ) -> StoreResult<Option<String>> {
        Ok(locked(&self.reader)
            .prepare_cached(
                "SELECT item_id FROM item_link WHERE household = ?1 AND title_id = ?2 ORDER BY read_at DESC, item_id LIMIT 1",
            )?
            .query_row([household, title_id.as_str()], |row| row.get(0))
            .optional()?)
    }

    pub fn save_outside_link<Body: Serialize>(
        &self,
        outside_id: &str,
        body: &Body,
    ) -> StoreResult<()> {
        locked(&self.writer)
            .prepare_cached("INSERT OR REPLACE INTO outside_link VALUES (?1, ?2, ?3)")?
            .execute(params![outside_id, serde_json::to_string(body)?, now_ms()])?;
        Ok(())
    }

    pub fn outside_link<Body: DeserializeOwned>(
        &self,
        outside_id: &str,
    ) -> StoreResult<Option<Dated<Body>>> {
        self.one(
            "SELECT body, read_at FROM outside_link WHERE outside_id = ?1",
            outside_id,
        )
    }

    // Ratings -----------------------------------------------------------------

    pub fn replace_ratings(&self, ratings: &[Rated]) -> StoreResult<()> {
        let mut writer = locked(&self.writer);
        let transaction = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute("DELETE FROM rating", [])?;
        {
            let mut insert =
                transaction.prepare("INSERT OR REPLACE INTO rating VALUES (?1, ?2, ?3)")?;
            for (imdb_id, rating) in ratings {
                insert.execute(params![imdb_id, rating.tenths, rating.votes])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn rating(&self, imdb_id: &str) -> StoreResult<Option<Rating>> {
        Ok(locked(&self.reader)
            .prepare_cached("SELECT tenths, votes FROM rating WHERE imdb_id = ?1")?
            .query_row([imdb_id], |row| {
                Ok(Rating {
                    tenths: row.get(0)?,
                    votes: row.get(1)?,
                })
            })
            .optional()?)
    }

    // Intros and credits ------------------------------------------------------

    pub fn replace_known_parts(&self, parts: &[KnownPart]) -> StoreResult<()> {
        let mut writer = locked(&self.writer);
        let transaction = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute("DELETE FROM known_part", [])?;
        {
            let mut insert = transaction
                .prepare("INSERT OR REPLACE INTO known_part VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?;
            for ((imdb_id, season, episode), part) in parts {
                insert.execute(params![
                    imdb_id,
                    season,
                    episode,
                    part.kind.as_str(),
                    part.start_ms.cast_signed(),
                    part.end_ms.cast_signed()
                ])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// The recap, the intro and the credits of one episode, in the order in which they come. A film has season 0,
    /// episode 0.
    pub fn known_parts(
        &self,
        imdb_id: &str,
        season: u32,
        episode: u32,
    ) -> StoreResult<Vec<VideoPart>> {
        let reader = locked(&self.reader);
        let mut statement = reader.prepare_cached(
            "SELECT kind, start_ms, end_ms FROM known_part
             WHERE imdb_id = ?1 AND season = ?2 AND episode = ?3 ORDER BY start_ms, end_ms",
        )?;
        let rows = statement.query_map(params![imdb_id, season, episode], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?;
        let mut parts = Vec::new();
        for row in rows {
            let (kind, start_ms, end_ms) = row?;
            if let Some(kind) = PartKind::parse(&kind) {
                parts.push(VideoPart {
                    kind,
                    start_ms: start_ms.max(0).cast_unsigned(),
                    end_ms: end_ms.max(0).cast_unsigned(),
                });
            }
        }
        Ok(parts)
    }

    /// The best with at least so many votes. A score from few votes is pulled towards an average one.
    pub fn best_rated(&self, votes_min: u32, count: u32) -> StoreResult<Vec<Rated>> {
        let reader = locked(&self.reader);
        let mut statement = reader.prepare_cached(
            "SELECT imdb_id, tenths, votes FROM rating WHERE votes >= ?1
             ORDER BY (CAST(votes AS REAL) * tenths + 100000.0 * 70) / (votes + 100000.0) DESC, imdb_id LIMIT ?2",
        )?;
        let rows = statement.query_map([votes_min, count], |row| {
            Ok((
                row.get(0)?,
                Rating {
                    tenths: row.get(1)?,
                    votes: row.get(2)?,
                },
            ))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    // Weekly country chart (e.g. Netflix Top 10) ------------------------------

    pub fn chart(&self, country: &str) -> StoreResult<Option<StoredChart>> {
        let reader = locked(&self.reader);
        let mut statement = reader
            .prepare_cached("SELECT body, week, tried_at, read_at FROM chart WHERE country = ?1")?;
        Ok(statement
            .query_row([country], |row| {
                Ok(StoredChart {
                    body: row.get(0)?,
                    week: row.get(1)?,
                    tried_at: row.get(2)?,
                    read_at: row.get(3)?,
                })
            })
            .optional()?)
    }

    pub fn save_chart(
        &self,
        country: &str,
        body: &str,
        week: &str,
        tried_at: i64,
        read_at: i64,
    ) -> StoreResult<()> {
        locked(&self.writer)
            .prepare_cached(
                "INSERT INTO chart (country, body, week, tried_at, read_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (country) DO UPDATE SET
                   body = excluded.body,
                   week = excluded.week,
                   tried_at = excluded.tried_at,
                   read_at = excluded.read_at",
            )?
            .execute(params![country, body, week, tried_at, read_at])?;
        Ok(())
    }

    /// Records a refresh attempt without replacing the previously stored chart week.
    pub fn mark_chart_tried(&self, country: &str, tried_at: i64) -> StoreResult<()> {
        locked(&self.writer)
            .prepare_cached(
                "INSERT INTO chart (country, body, week, tried_at, read_at)
                 VALUES (?1, '', '', ?2, 0)
                 ON CONFLICT (country) DO UPDATE SET tried_at = excluded.tried_at",
            )?
            .execute(params![country, tried_at])?;
        Ok(())
    }

    // Profiles ----------------------------------------------------------------

    /// Replaces the profiles of one household. What belonged to a profile that is gone goes with it.
    /// Returns the ids of any profiles removed from this household.
    pub fn save_profiles<Body: Serialize>(
        &self,
        household: &str,
        profiles: &[(String, Body)],
    ) -> StoreResult<Vec<String>> {
        let mut writer = locked(&self.writer);
        let transaction = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let held: Vec<String> = {
            let mut statement =
                transaction.prepare("SELECT id FROM profile WHERE household = ?1")?;
            let rows = statement.query_map([household], |row| row.get(0))?;
            rows.collect::<Result<_, _>>()?
        };
        let mut removed = Vec::new();
        for id in held
            .into_iter()
            .filter(|id| !profiles.iter().any(|(kept, _)| kept == id))
        {
            transaction.execute("DELETE FROM profile WHERE id = ?1", [&id])?;
            removed.push(id);
        }
        for (place, (id, body)) in (0_i64..).zip(profiles) {
            transaction.execute(
                "INSERT INTO profile VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (id) DO UPDATE SET household = excluded.household, place = excluded.place, body = excluded.body",
                params![id, household, place, serde_json::to_string(body)?],
            )?;
        }
        transaction.commit()?;
        Ok(removed)
    }

    /// Drops what belongs to households that are no longer in the settings.
    pub fn forget_other_households(&self, households: &[&str]) -> StoreResult<()> {
        let writer = locked(&self.writer);
        for table in [
            "profile",
            "live_tv",
            "live_logo",
            "live_lineup",
            "live_channel_number",
            "bad_subtitle",
            "subtitle_cache",
            "household_title",
            "household_show",
            "item_link",
            "look_ahead",
            "look_ahead_log",
        ] {
            let held: Vec<String> = {
                let mut statement =
                    writer.prepare(&format!("SELECT DISTINCT household FROM {table}"))?;
                let rows = statement.query_map([], |row| row.get(0))?;
                rows.collect::<Result<_, _>>()?
            };
            for household in held
                .iter()
                .filter(|household| !households.contains(&household.as_str()))
            {
                writer.execute(
                    &format!("DELETE FROM {table} WHERE household = ?1"),
                    [household],
                )?;
            }
        }
        // Drop household-scoped `similar:{household}:*` and `catalogue:{household}:*` lists too.
        let list_names: Vec<String> = {
            let mut statement = writer.prepare(
                "SELECT name FROM title_list
                 WHERE substr(name, 1, 8) = 'similar:' OR substr(name, 1, 10) = 'catalogue:'",
            )?;
            let rows = statement.query_map([], |row| row.get(0))?;
            rows.collect::<Result<_, _>>()?
        };
        for name in list_names {
            let owner = name
                .strip_prefix("similar:")
                .or_else(|| name.strip_prefix("catalogue:"))
                .and_then(|rest| rest.split_once(':'))
                .map(|(label, _)| label);
            if owner.is_some_and(|label| !households.contains(&label)) {
                writer.execute("DELETE FROM title_list WHERE name = ?1", [&name])?;
            }
        }
        Ok(())
    }

    pub fn profiles<Body: DeserializeOwned>(&self) -> StoreResult<Vec<Body>> {
        let reader = locked(&self.reader);
        let mut statement =
            reader.prepare_cached("SELECT body FROM profile ORDER BY household, place")?;
        let mut rows = statement.query([])?;
        let mut found = Vec::new();
        while let Some(row) = rows.next()? {
            found.push(serde_json::from_str(&row.get::<_, String>(0)?)?);
        }
        Ok(found)
    }

    /// `part` is `watch`, `taste` or `rows`.
    pub fn save_part<Body: Serialize>(
        &self,
        profile_id: &str,
        part: &str,
        body: &Body,
    ) -> StoreResult<()> {
        locked(&self.writer)
            .prepare_cached("INSERT OR REPLACE INTO profile_part VALUES (?1, ?2, ?3, ?4)")?
            .execute(params![
                profile_id,
                part,
                serde_json::to_string(body)?,
                now_ms()
            ])?;
        Ok(())
    }

    /// Saves a profile part only when the stored copy is still the one made at `made_before` (`None`: there was
    /// none). False when another one was saved in between; then nothing is written.
    pub fn save_part_if_same<Body: Serialize>(
        &self,
        profile_id: &str,
        part: &str,
        body: &Body,
        made_before: Option<i64>,
    ) -> StoreResult<bool> {
        let text = serde_json::to_string(body)?;
        let mut writer = locked(&self.writer);
        let write_tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let made_now: Option<i64> = write_tx
            .prepare_cached("SELECT made_at FROM profile_part WHERE profile_id = ?1 AND part = ?2")?
            .query_row([profile_id, part], |row| row.get(0))
            .optional()?;
        if made_now != made_before {
            return Ok(false);
        }
        // Never the same stamp twice, or a change within one millisecond would go unseen.
        let made_at = made_before.map_or_else(now_ms, |before| now_ms().max(before + 1));
        write_tx
            .prepare_cached("INSERT OR REPLACE INTO profile_part VALUES (?1, ?2, ?3, ?4)")?
            .execute(params![profile_id, part, text, made_at])?;
        write_tx.commit()?;
        Ok(true)
    }

    /// Saves two profile parts atomically in one SQLite transaction.
    pub fn save_two_parts<First: Serialize, Second: Serialize>(
        &self,
        profile_id: &str,
        first_part: &str,
        first_body: &First,
        second_part: &str,
        second_body: &Second,
    ) -> StoreResult<()> {
        let first_json = serde_json::to_string(first_body)?;
        let second_json = serde_json::to_string(second_body)?;
        let now = now_ms();
        let mut writer = locked(&self.writer);
        let write_tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut statement = write_tx
                .prepare_cached("INSERT OR REPLACE INTO profile_part VALUES (?1, ?2, ?3, ?4)")?;
            statement.execute(params![profile_id, first_part, first_json, now])?;
            statement.execute(params![profile_id, second_part, second_json, now])?;
        }
        write_tx.commit()?;
        Ok(())
    }

    pub fn part<Body: DeserializeOwned>(
        &self,
        profile_id: &str,
        part: &str,
    ) -> StoreResult<Option<Dated<Body>>> {
        let reader = locked(&self.reader);
        let mut statement = reader.prepare_cached(
            "SELECT body, made_at FROM profile_part WHERE profile_id = ?1 AND part = ?2",
        )?;
        let raw: Option<(String, i64)> = statement
            .query_row([profile_id, part], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        raw.map(|(body, at_ms)| {
            Ok(Dated {
                body: serde_json::from_str(&body)?,
                at_ms,
            })
        })
        .transpose()
    }

    // Live TV -----------------------------------------------------------------

    /// Replaces the Live TV lineup and its chosen channel logos for one household.
    pub fn save_live_tv<Body: Serialize>(
        &self,
        household: &str,
        body: &Body,
        logos: &[LiveLogoEntry],
    ) -> StoreResult<()> {
        let now = now_ms();
        let mut writer = locked(&self.writer);
        let transaction = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction
            .prepare_cached("INSERT OR REPLACE INTO live_tv VALUES (?1, ?2, ?3)")?
            .execute(params![household, serde_json::to_string(body)?, now])?;
        transaction
            .prepare_cached("DELETE FROM live_logo WHERE household = ?1")?
            .execute([household])?;
        {
            let mut insert = transaction
                .prepare_cached("INSERT OR REPLACE INTO live_logo VALUES (?1, ?2, ?3, ?4, ?5)")?;
            for (file, item_id, tag) in logos {
                insert.execute(params![household, file, item_id, tag, now])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// Updates only the stored Live TV guide without replacing the channel logos.
    pub fn save_live_tv_guide<Body: Serialize>(
        &self,
        household: &str,
        body: &Body,
    ) -> StoreResult<()> {
        locked(&self.writer)
            .prepare_cached("INSERT OR REPLACE INTO live_tv VALUES (?1, ?2, ?3)")?
            .execute(params![household, serde_json::to_string(body)?, now_ms()])?;
        Ok(())
    }

    pub fn live_tv<Body: DeserializeOwned>(
        &self,
        household: &str,
    ) -> StoreResult<Option<Dated<Body>>> {
        self.one(
            "SELECT body, read_at FROM live_tv WHERE household = ?1",
            household,
        )
    }

    /// Upstream item id and tag for a channel logo chosen for this household.
    pub fn live_logo(&self, household: &str, file: &str) -> StoreResult<Option<LiveLogoSource>> {
        Ok(locked(&self.reader)
            .prepare_cached(
                "SELECT item_id, tag FROM live_logo WHERE household = ?1 AND file = ?2",
            )?
            .query_row([household, file], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?)
    }

    /// Replaces the household's live lineup (gzipped JSON), replaces its chosen logos,
    /// upserts the held channel numbers with `seen_at = now`, and frees numbers unseen since `cutoff_ms`.
    pub fn save_live_lineup<Body: Serialize>(
        &self,
        household: &str,
        body: &Body,
        logos: &[LiveLogoEntry],
        numbers: &[(String, HeldNumber)],
        cutoff_ms: i64,
        now: i64,
    ) -> StoreResult<()> {
        let compressed = gzip_json(body)?;
        let mut writer = locked(&self.writer);
        let transaction = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction
            .prepare_cached("INSERT OR REPLACE INTO live_lineup VALUES (?1, ?2, ?3)")?
            .execute(params![household, compressed, now])?;
        transaction
            .prepare_cached("DELETE FROM live_logo WHERE household = ?1")?
            .execute([household])?;
        {
            let mut insert_logo = transaction
                .prepare_cached("INSERT OR REPLACE INTO live_logo VALUES (?1, ?2, ?3, ?4, ?5)")?;
            for (file, item_id, tag) in logos {
                insert_logo.execute(params![household, file, item_id, tag, now])?;
            }
        }
        {
            let mut upsert_num = transaction.prepare_cached(
                "INSERT OR REPLACE INTO live_channel_number VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for (channel_id, entry) in numbers {
                if is_valid_channel_number(entry.number) && !entry.list.is_empty() {
                    upsert_num.execute(params![
                        household,
                        channel_id,
                        entry.list,
                        i64::from(entry.number),
                        now
                    ])?;
                }
            }
        }
        transaction
            .prepare_cached(
                "DELETE FROM live_channel_number WHERE household = ?1 AND seen_at < ?2",
            )?
            .execute(params![household, cutoff_ms])?;
        transaction.commit()?;
        Ok(())
    }

    /// Updates only the stored gzipped live lineup without touching logos or held channel numbers.
    pub fn save_live_lineup_body<Body: Serialize>(
        &self,
        household: &str,
        body: &Body,
        now: i64,
    ) -> StoreResult<()> {
        let compressed = gzip_json(body)?;
        locked(&self.writer)
            .prepare_cached("INSERT OR REPLACE INTO live_lineup VALUES (?1, ?2, ?3)")?
            .execute(params![household, compressed, now])?;
        Ok(())
    }

    /// Reads the household's stored live lineup once (used on startup to build the in-memory index).
    pub fn live_lineup<Body: DeserializeOwned>(
        &self,
        household: &str,
    ) -> StoreResult<Option<Dated<Body>>> {
        let row = locked(&self.reader)
            .prepare_cached("SELECT body, read_at FROM live_lineup WHERE household = ?1")?
            .query_row([household], |row| {
                Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, i64>(1)?))
            })
            .optional()?;
        let Some((blob, at_ms)) = row else {
            return Ok(None);
        };
        let Some(body) = gunzip_json(&blob) else {
            return Ok(None);
        };
        Ok(Some(Dated { body, at_ms }))
    }

    /// Channel numbers held for `household` whose channel was seen on or after `since_ms`.
    pub fn live_channel_numbers(
        &self,
        household: &str,
        since_ms: i64,
    ) -> StoreResult<HashMap<String, HeldNumber>> {
        let reader = locked(&self.reader);
        let mut statement = reader.prepare_cached(
            "SELECT channel_id, list, number FROM live_channel_number
             WHERE household = ?1 AND seen_at >= ?2",
        )?;
        let rows = statement.query_map(params![household, since_ms], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?;
        let mut held = HashMap::new();
        for row in rows {
            let (channel_id, list, raw_num) = row?;
            if let Ok(number) = u32::try_from(raw_num)
                && is_valid_channel_number(number)
                && !list.is_empty()
            {
                held.insert(channel_id, HeldNumber { list, number });
            }
        }
        Ok(held)
    }

    /// Official channels list per country (shared across households).
    pub fn official_channels_all(&self) -> StoreResult<Vec<StoredOfficialChannels>> {
        let reader = locked(&self.reader);
        let mut statement = reader.prepare_cached(
            "SELECT country, url, etag, body, checked_at, read_at FROM tv_official_channels",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(StoredOfficialChannels {
                country: row.get(0)?,
                url: row.get(1)?,
                etag: row.get(2)?,
                body: row.get(3)?,
                checked_at: row.get(4)?,
                read_at: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn official_channels(&self, country: &str) -> StoreResult<Option<StoredOfficialChannels>> {
        Ok(locked(&self.reader)
            .prepare_cached(
                "SELECT country, url, etag, body, checked_at, read_at
                 FROM tv_official_channels WHERE country = ?1",
            )?
            .query_row([country], |row| {
                Ok(StoredOfficialChannels {
                    country: row.get(0)?,
                    url: row.get(1)?,
                    etag: row.get(2)?,
                    body: row.get(3)?,
                    checked_at: row.get(4)?,
                    read_at: row.get(5)?,
                })
            })
            .optional()?)
    }

    pub fn save_official_channels<Body: Serialize>(
        &self,
        country: &str,
        url: &str,
        etag: Option<&str>,
        body: &Body,
        checked_at: i64,
        read_at: i64,
    ) -> StoreResult<()> {
        let compressed = gzip_json(body)?;
        locked(&self.writer)
            .prepare_cached(
                "INSERT OR REPLACE INTO tv_official_channels VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?
            .execute(params![country, url, etag, compressed, checked_at, read_at])?;
        Ok(())
    }

    pub fn mark_official_channels_checked(
        &self,
        country: &str,
        checked_at: i64,
    ) -> StoreResult<()> {
        locked(&self.writer)
            .prepare_cached("UPDATE tv_official_channels SET checked_at = ?2 WHERE country = ?1")?
            .execute(params![country, checked_at])?;
        Ok(())
    }

    pub fn official_events_all(&self) -> StoreResult<Vec<StoredOfficialEventsBlock>> {
        let reader = locked(&self.reader);
        let mut statement = reader.prepare_cached(
            "SELECT country, block_start, url, etag, body, checked_at, read_at
             FROM tv_official_events ORDER BY country, block_start",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(StoredOfficialEventsBlock {
                country: row.get(0)?,
                block_start: row.get(1)?,
                url: row.get(2)?,
                etag: row.get(3)?,
                body: row.get(4)?,
                checked_at: row.get(5)?,
                read_at: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn official_events_block(
        &self,
        country: &str,
        block_start: i64,
    ) -> StoreResult<Option<StoredOfficialEventsBlock>> {
        Ok(locked(&self.reader)
            .prepare_cached(
                "SELECT country, block_start, url, etag, body, checked_at, read_at
                 FROM tv_official_events WHERE country = ?1 AND block_start = ?2",
            )?
            .query_row(params![country, block_start], |row| {
                Ok(StoredOfficialEventsBlock {
                    country: row.get(0)?,
                    block_start: row.get(1)?,
                    url: row.get(2)?,
                    etag: row.get(3)?,
                    body: row.get(4)?,
                    checked_at: row.get(5)?,
                    read_at: row.get(6)?,
                })
            })
            .optional()?)
    }

    pub fn save_official_events_block<Body: Serialize>(
        &self,
        country: &str,
        block_start: i64,
        url: &str,
        etag: Option<&str>,
        body: &Body,
        checked_at: i64,
        read_at: i64,
    ) -> StoreResult<()> {
        let compressed = gzip_json(body)?;
        locked(&self.writer)
            .prepare_cached(
                "INSERT OR REPLACE INTO tv_official_events VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?
            .execute(params![
                country,
                block_start,
                url,
                etag,
                compressed,
                checked_at,
                read_at
            ])?;
        Ok(())
    }

    pub fn mark_official_events_checked(
        &self,
        country: &str,
        block_start: i64,
        checked_at: i64,
    ) -> StoreResult<()> {
        locked(&self.writer)
            .prepare_cached(
                "UPDATE tv_official_events SET checked_at = ?3
                 WHERE country = ?1 AND block_start = ?2",
            )?
            .execute(params![country, block_start, checked_at])?;
        Ok(())
    }

    pub fn prune_official_events(&self, country: &str, min_block_start: i64) -> StoreResult<()> {
        locked(&self.writer)
            .prepare_cached(
                "DELETE FROM tv_official_events WHERE country = ?1 AND block_start < ?2",
            )?
            .execute(params![country, min_block_start])?;
        Ok(())
    }

    /// Removes stored official channel lists and event blocks that no longer match the settings.
    pub fn prune_official_stale(
        &self,
        mut keep_channel: impl FnMut(&str, &str) -> bool,
        mut keep_event: impl FnMut(&str, i64, &str) -> bool,
    ) -> StoreResult<()> {
        let mut writer = locked(&self.writer);
        let transaction = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let rows: Vec<(String, String)> = {
                let mut statement =
                    transaction.prepare("SELECT country, url FROM tv_official_channels")?;
                let mapped = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
                mapped.collect::<Result<_, _>>()?
            };
            for (country, url) in rows {
                if !keep_channel(&country, &url) {
                    transaction.execute(
                        "DELETE FROM tv_official_channels WHERE country = ?1",
                        [&country],
                    )?;
                }
            }
        }
        {
            let rows: Vec<(String, i64, String)> = {
                let mut statement = transaction
                    .prepare("SELECT country, block_start, url FROM tv_official_events")?;
                let mapped =
                    statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
                mapped.collect::<Result<_, _>>()?
            };
            for (country, block_start, url) in rows {
                if !keep_event(&country, block_start, &url) {
                    transaction.execute(
                        "DELETE FROM tv_official_events WHERE country = ?1 AND block_start = ?2",
                        params![country, block_start],
                    )?;
                }
            }
        }
        transaction.commit()?;
        Ok(())
    }

    // Bad external subtitles --------------------------------------------------

    pub fn mark_bad_subtitle(
        &self,
        household: &str,
        file_key: &str,
        sub_key: &str,
    ) -> StoreResult<()> {
        locked(&self.writer)
            .prepare_cached("INSERT OR REPLACE INTO bad_subtitle VALUES (?1, ?2, ?3, ?4)")?
            .execute(params![household, file_key, sub_key, now_ms()])?;
        Ok(())
    }

    pub fn is_bad_subtitle(
        &self,
        household: &str,
        file_key: &str,
        sub_key: &str,
    ) -> StoreResult<bool> {
        Ok(locked(&self.reader)
            .prepare_cached(
                "SELECT 1 FROM bad_subtitle WHERE household = ?1 AND file_key = ?2 AND sub_key = ?3",
            )?
            .exists([household, file_key, sub_key])?)
    }

    pub fn bad_subtitles(&self, household: &str, file_key: &str) -> StoreResult<HashSet<String>> {
        let reader = locked(&self.reader);
        let mut statement = reader.prepare_cached(
            "SELECT sub_key FROM bad_subtitle WHERE household = ?1 AND file_key = ?2",
        )?;
        let rows = statement.query_map([household, file_key], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    // Cached external subtitles (kept for the rest of the day) ----------------

    pub fn save_subtitle_cache(
        &self,
        household: &str,
        file_key: &str,
        sub_key: &str,
        body: &[u8],
    ) -> StoreResult<()> {
        let now = now_ms();
        let mut writer = locked(&self.writer);
        let transaction = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction
            .prepare_cached("INSERT OR REPLACE INTO subtitle_cache VALUES (?1, ?2, ?3, ?4, ?5)")?
            .execute(params![household, file_key, sub_key, body, now])?;
        transaction
            .prepare_cached(
                "DELETE FROM subtitle_cache WHERE rowid NOT IN (
                   SELECT rowid FROM subtitle_cache ORDER BY read_at DESC LIMIT ?1
                 )",
            )?
            .execute([SUBTITLE_CACHE_MAX])?;
        transaction.commit()?;
        Ok(())
    }

    pub fn cached_subtitle(
        &self,
        household: &str,
        file_key: &str,
        sub_key: &str,
        since_ms: i64,
    ) -> StoreResult<Option<Vec<u8>>> {
        Ok(locked(&self.reader)
            .prepare_cached(
                "SELECT body FROM subtitle_cache
                 WHERE household = ?1 AND file_key = ?2 AND sub_key = ?3 AND read_at >= ?4",
            )?
            .query_row(params![household, file_key, sub_key, since_ms], |row| {
                row.get(0)
            })
            .optional()?)
    }

    // Subtitle timing rulers and alignment outcomes ---------------------------

    /// Stores a compact gzip-compressed timing ruler for `file_key` (kept for 30 days, max 300).
    pub fn save_subtitle_ruler(&self, file_key: &str, ruler: &Ruler) -> StoreResult<()> {
        let raw = ruler.to_bytes();
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&raw)?;
        let compressed = encoder.finish()?;
        let now = now_ms();
        let mut writer = locked(&self.writer);
        let transaction = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction
            .prepare_cached("INSERT OR REPLACE INTO subtitle_ruler VALUES (?1, ?2, ?3)")?
            .execute(params![file_key, compressed, now])?;
        transaction
            .prepare_cached(
                "DELETE FROM subtitle_ruler WHERE rowid NOT IN (
                   SELECT rowid FROM subtitle_ruler ORDER BY read_at DESC LIMIT ?1
                 )",
            )?
            .execute([SUBTITLE_RULER_MAX])?;
        transaction.commit()?;
        Ok(())
    }

    pub fn subtitle_ruler(&self, file_key: &str, now: i64) -> StoreResult<Option<Ruler>> {
        let since = now - SUBTITLE_RULER_DAYS * DAY_MS;
        let blob: Option<Vec<u8>> = locked(&self.reader)
            .prepare_cached(
                "SELECT body FROM subtitle_ruler WHERE file_key = ?1 AND read_at >= ?2",
            )?
            .query_row(params![file_key, since], |row| row.get(0))
            .optional()?;
        let Some(blob) = blob else {
            return Ok(None);
        };
        let mut decoded = Vec::new();
        let mut decoder = GzDecoder::new(blob.as_slice()).take(SUBTITLE_RULER_DECODE_MAX);
        if decoder.read_to_end(&mut decoded).is_err() {
            return Ok(None);
        }
        Ok(Ruler::from_bytes(&decoded))
    }

    pub fn save_subtitle_fit(
        &self,
        household: &str,
        file_key: &str,
        sub_key: &str,
        outcome: FitOutcome,
    ) -> StoreResult<()> {
        locked(&self.writer)
            .prepare_cached("INSERT OR REPLACE INTO subtitle_fit VALUES (?1, ?2, ?3, ?4, ?5)")?
            .execute(params![
                household,
                file_key,
                sub_key,
                outcome.as_str(),
                now_ms()
            ])?;
        Ok(())
    }

    pub fn subtitle_fit(
        &self,
        household: &str,
        file_key: &str,
        sub_key: &str,
        now: i64,
    ) -> StoreResult<Option<FitOutcome>> {
        let since = now - SUBTITLE_RULER_DAYS * DAY_MS;
        let raw: Option<String> = locked(&self.reader)
            .prepare_cached(
                "SELECT outcome FROM subtitle_fit
                 WHERE household = ?1 AND file_key = ?2 AND sub_key = ?3 AND changed_at >= ?4",
            )?
            .query_row(params![household, file_key, sub_key, since], |row| {
                row.get(0)
            })
            .optional()?;
        Ok(raw.as_deref().and_then(FitOutcome::parse))
    }

    pub fn subtitle_fits(
        &self,
        household: &str,
        file_key: &str,
        now: i64,
    ) -> StoreResult<HashMap<String, FitOutcome>> {
        let since = now - SUBTITLE_RULER_DAYS * DAY_MS;
        let reader = locked(&self.reader);
        let mut statement = reader.prepare_cached(
            "SELECT sub_key, outcome FROM subtitle_fit
             WHERE household = ?1 AND file_key = ?2 AND changed_at >= ?3",
        )?;
        let rows = statement.query_map(params![household, file_key, since], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (sub_key, raw) = row?;
            if let Some(outcome) = FitOutcome::parse(&raw) {
                out.insert(sub_key, outcome);
            }
        }
        Ok(out)
    }

    // Look-ahead state & profile usage ----------------------------------------

    /// Records the outcome of a finished stream search (by a person or by look-ahead).
    pub fn record_look_ahead(
        &self,
        household: &str,
        title_id: &TitleId,
        season: Option<u32>,
        episode: Option<u32>,
        checked_at: i64,
        outcome: LookAheadOutcome,
        ms: u64,
        versions: u32,
        by_ahead: bool,
        due_ms: i64,
    ) -> StoreResult<()> {
        let season_num = i64::from(season.unwrap_or(0));
        let episode_num = i64::from(episode.unwrap_or(0));
        let ms_i64 = i64::try_from(ms).unwrap_or(i64::MAX);
        let versions_i64 = i64::from(versions);
        let mut writer = locked(&self.writer);
        let transaction = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let retries: i64 = if outcome == LookAheadOutcome::NotInTime {
            let prev: Option<(String, i64, i64)> = transaction
                .prepare_cached(
                    "SELECT outcome, checked_at, retries FROM look_ahead
                     WHERE household = ?1 AND title_id = ?2 AND season = ?3 AND episode = ?4",
                )?
                .query_row(
                    params![household, title_id.as_str(), season_num, episode_num],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            match prev {
                Some((prev_outcome, prev_at, prev_retries))
                    if prev_outcome == LookAheadOutcome::NotInTime.as_str()
                        && checked_at.saturating_sub(prev_at) < due_ms =>
                {
                    prev_retries.saturating_add(1)
                }
                _ => 0,
            }
        } else {
            0
        };
        transaction
            .prepare_cached(
                "INSERT OR REPLACE INTO look_ahead
                   (household, title_id, season, episode, checked_at, outcome, ms, versions, by_ahead, retries)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?
            .execute(params![
                household,
                title_id.as_str(),
                season_num,
                episode_num,
                checked_at,
                outcome.as_str(),
                ms_i64,
                versions_i64,
                i64::from(by_ahead),
                retries,
            ])?;
        if by_ahead {
            transaction
                .prepare_cached(
                    "INSERT INTO look_ahead_log
                       (household, title_id, season, episode, checked_at, outcome, ms, versions)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                )?
                .execute(params![
                    household,
                    title_id.as_str(),
                    season_num,
                    episode_num,
                    checked_at,
                    outcome.as_str(),
                    ms_i64,
                    versions_i64,
                ])?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn look_ahead_state(
        &self,
        household: &str,
        title_id: &TitleId,
        season: Option<u32>,
        episode: Option<u32>,
    ) -> StoreResult<Option<LookAheadState>> {
        let season_num = i64::from(season.unwrap_or(0));
        let episode_num = i64::from(episode.unwrap_or(0));
        let state = locked(&self.reader)
            .prepare_cached(
                "SELECT checked_at, outcome, ms, versions, by_ahead, retries FROM look_ahead
                 WHERE household = ?1 AND title_id = ?2 AND season = ?3 AND episode = ?4",
            )?
            .query_row(
                params![household, title_id.as_str(), season_num, episode_num],
                |row| {
                    let checked_at: i64 = row.get(0)?;
                    let outcome: String = row.get(1)?;
                    let ms: i64 = row.get(2)?;
                    let versions: i64 = row.get(3)?;
                    let by_ahead: i64 = row.get(4)?;
                    let retries: i64 = row.get(5)?;
                    Ok(
                        LookAheadOutcome::parse(&outcome).map(|parsed| LookAheadState {
                            checked_at,
                            outcome: parsed,
                            ms: u64::try_from(ms.max(0)).unwrap_or(0),
                            versions: u32::try_from(versions.max(0)).unwrap_or(0),
                            by_ahead: by_ahead != 0,
                            retries: u32::try_from(retries.max(0)).unwrap_or(0),
                        }),
                    )
                },
            )
            .optional()?
            .flatten();
        Ok(state)
    }

    /// Number of look-ups performed by look-ahead itself for `household` since `since_ms`.
    pub fn look_ahead_count_since(&self, household: &str, since_ms: i64) -> StoreResult<u32> {
        let count: i64 = locked(&self.reader)
            .prepare_cached(
                "SELECT count(*) FROM look_ahead_log WHERE household = ?1 AND checked_at >= ?2",
            )?
            .query_row(params![household, since_ms], |row| row.get(0))?;
        Ok(u32::try_from(count.max(0)).unwrap_or(u32::MAX))
    }

    /// Titles with a recent `nothing` outcome for `household` (since `since_ms`), excluding any title
    /// where a later search found playable streams (`ready`).
    pub fn nothing_titles(&self, household: &str, since_ms: i64) -> StoreResult<HashSet<TitleId>> {
        let reader = locked(&self.reader);
        let mut statement = reader.prepare_cached(
            "SELECT DISTINCT title_id FROM look_ahead
             WHERE household = ?1 AND outcome = 'nothing' AND checked_at >= ?2
               AND NOT EXISTS (
                 SELECT 1 FROM look_ahead AS newer
                 WHERE newer.household = look_ahead.household
                   AND newer.title_id = look_ahead.title_id
                   AND newer.outcome = 'ready'
                   AND newer.checked_at >= look_ahead.checked_at
               )",
        )?;
        let rows =
            statement.query_map(params![household, since_ms], |row| row.get::<_, String>(0))?;
        let mut hidden = HashSet::new();
        for row in rows {
            if let Some(id) = TitleId::parse(&row?) {
                hidden.insert(id);
            }
        }
        Ok(hidden)
    }

    /// Notes that `profile_id` actively used Couch at `at_ms` (survives restarts; drops with the profile).
    pub fn note_profile_used(&self, profile_id: &str, at_ms: i64) -> StoreResult<()> {
        let writer = locked(&self.writer);
        let exists: bool = writer
            .prepare_cached("SELECT 1 FROM profile WHERE id = ?1")?
            .exists([profile_id])?;
        if !exists {
            return Ok(());
        }
        writer
            .prepare_cached(
                "INSERT INTO profile_part (profile_id, part, body, made_at)
                 VALUES (?1, 'used', '1', ?2)
                 ON CONFLICT (profile_id, part) DO UPDATE
                   SET made_at = max(profile_part.made_at, excluded.made_at)",
            )?
            .execute(params![profile_id, at_ms])?;
        Ok(())
    }

    /// Profiles of `household` that opened a home page or reported playback since `since_ms`.
    pub fn profiles_used_since(
        &self,
        household: &str,
        since_ms: i64,
    ) -> StoreResult<HashSet<String>> {
        let reader = locked(&self.reader);
        let mut statement = reader.prepare_cached(
            "SELECT p.id FROM profile AS p
             JOIN profile_part AS pp ON pp.profile_id = p.id
             WHERE p.household = ?1 AND pp.part = 'used' AND pp.made_at >= ?2",
        )?;
        let rows = statement.query_map(params![household, since_ms], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    // Care --------------------------------------------------------------------

    pub fn save_fact(&self, name: &str, body: &str) -> StoreResult<()> {
        locked(&self.writer)
            .execute("INSERT OR REPLACE INTO fact VALUES (?1, ?2)", [name, body])?;
        Ok(())
    }

    pub fn fact(&self, name: &str) -> StoreResult<Option<String>> {
        Ok(locked(&self.reader)
            .query_row("SELECT body FROM fact WHERE name = ?1", [name], |row| {
                row.get(0)
            })
            .optional()?)
    }

    /// Deletes what came from TMDB more than 90 days ago.
    pub fn forget_old(&self, now: i64) -> StoreResult<usize> {
        let oldest = now - TMDB_DAYS_MAX * DAY_MS;
        let writer = locked(&self.writer);
        let mut count = 0;
        for (table, column) in [
            ("title", "read_at"),
            ("show", "read_at"),
            ("household_title", "read_at"),
            ("household_show", "read_at"),
            ("title_list", "read_at"),
            ("item_link", "read_at"),
            ("outside_link", "read_at"),
            ("image", "chosen_at"),
            ("bad_subtitle", "marked_at"),
        ] {
            count += writer.execute(
                &format!("DELETE FROM {table} WHERE {column} < ?1"),
                [oldest],
            )?;
        }
        // Nobody looks at an old search again, and there is no end to what people can type.
        count += writer.execute(
            "DELETE FROM title_list WHERE substr(name, 1, 7) = 'search:' AND read_at < ?1",
            [now - DAY_MS],
        )?;
        count += writer.execute(
            "DELETE FROM outside_link WHERE substr(outside_id, 1, 12) = 'search_hits:' AND read_at < ?1",
            [now - DAY_MS],
        )?;
        count += writer.execute(
            "DELETE FROM outside_link WHERE substr(outside_id, 1, 5) = 'word:' AND read_at < ?1",
            [now - 30 * DAY_MS],
        )?;
        // Fetched external subtitles are kept for a day.
        count += writer.execute(
            "DELETE FROM subtitle_cache WHERE read_at < ?1",
            [now - DAY_MS],
        )?;
        // Subtitle timing rulers and outcomes are kept for 30 days.
        let ruler_oldest = now - SUBTITLE_RULER_DAYS * DAY_MS;
        count += writer.execute(
            "DELETE FROM subtitle_ruler WHERE read_at < ?1",
            [ruler_oldest],
        )?;
        count += writer.execute(
            "DELETE FROM subtitle_fit WHERE changed_at < ?1",
            [ruler_oldest],
        )?;
        // Look-ahead records are kept 3 days, except `nothing` which hides dead titles for 7 days.
        count += writer.execute(
            "DELETE FROM look_ahead WHERE outcome != 'nothing' AND checked_at < ?1",
            [now - LOOK_AHEAD_KEEP_DAYS * DAY_MS],
        )?;
        count += writer.execute(
            "DELETE FROM look_ahead WHERE outcome = 'nothing' AND checked_at < ?1",
            [now - LOOK_AHEAD_NOTHING_DAYS * DAY_MS],
        )?;
        count += writer.execute(
            "DELETE FROM look_ahead_log WHERE checked_at < ?1",
            [now - LOOK_AHEAD_KEEP_DAYS * DAY_MS],
        )?;
        // Held live TV channel numbers come free after 30 days away.
        count += writer.execute(
            "DELETE FROM live_channel_number WHERE seen_at < ?1",
            [now - LIVE_NUMBER_HOLD_DAYS * DAY_MS],
        )?;
        // Official event guide blocks older than 2 days go.
        let oldest_block_secs = (now - 2 * DAY_MS) / 1000;
        count += writer.execute(
            "DELETE FROM tv_official_events WHERE block_start < ?1",
            [oldest_block_secs],
        )?;
        Ok(count)
    }

    pub fn title_count(&self) -> StoreResult<u32> {
        Ok(locked(&self.reader).query_row("SELECT count(*) FROM title", [], |row| row.get(0))?)
    }

    /// Returns which TMDB `ids` are not yet cached in the `title` table.
    pub fn missing_title_ids(&self, ids: &[TitleId]) -> StoreResult<Vec<TitleId>> {
        let reader = locked(&self.reader);
        let mut statement = reader.prepare_cached("SELECT 1 FROM title WHERE id = ?1")?;
        let mut missing = Vec::new();
        for id in ids {
            if id.tmdb_ref().is_none() {
                continue;
            }
            let exists: Option<i64> = statement
                .query_row([id.as_str()], |row| row.get(0))
                .optional()?;
            if exists.is_none() {
                missing.push(id.clone());
            }
        }
        Ok(missing)
    }

    /// Reads household-private (`aio-*`) titles only, without touching the shared TMDB `title` table.
    pub fn household_only_titles(&self, household: &str) -> StoreResult<Vec<Title>> {
        let reader = locked(&self.reader);
        let mut statement =
            reader.prepare_cached("SELECT body FROM household_title WHERE household = ?1")?;
        let rows = statement.query_map([household], |row| row.get::<_, String>(0))?;
        let mut found = Vec::new();
        for raw in rows {
            found.push(serde_json::from_str(&raw?)?);
        }
        Ok(found)
    }

    // Names index -------------------------------------------------------------

    /// Inserts or merges titles into generation `generation`, preserving names from other language passes.
    pub fn upsert_name_titles(
        &self,
        generation: i64,
        items: &[StoredNameTitle],
    ) -> StoreResult<()> {
        if items.is_empty() {
            return Ok(());
        }
        let mut writer = locked(&self.writer);
        let transaction = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut select = transaction.prepare_cached(
                "SELECT votes, popularity, year, genres, orig_lang, names FROM name_title WHERE gen = ?1 AND id = ?2",
            )?;
            let mut upsert = transaction.prepare_cached(
                "INSERT OR REPLACE INTO name_title (gen, id, kind, year, votes, popularity, genres, orig_lang, names) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )?;
            for item in items {
                type ExistingNameRow = (u32, f64, Option<u16>, String, Option<String>, String);
                let existing: Option<ExistingNameRow> = select
                    .query_row(params![generation, item.id.as_str()], |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                            row.get(5)?,
                        ))
                    })
                    .optional()?;
                let (votes, popularity, year, genres_json, orig_lang, mut names) =
                    if let Some((old_votes, old_pop, old_year, old_genres, old_lang, old_names)) =
                        existing
                    {
                        let parsed_names: BTreeMap<String, String> =
                            serde_json::from_str(&old_names)?;
                        let genres_str = if item.genre_ids.is_empty() {
                            old_genres
                        } else {
                            serde_json::to_string(&item.genre_ids)?
                        };
                        (
                            old_votes.max(item.votes),
                            old_pop.max(item.popularity),
                            item.year.or(old_year),
                            genres_str,
                            item.original_language.clone().or(old_lang),
                            parsed_names,
                        )
                    } else {
                        (
                            item.votes,
                            item.popularity,
                            item.year,
                            serde_json::to_string(&item.genre_ids)?,
                            item.original_language.clone(),
                            BTreeMap::new(),
                        )
                    };
                for (lang, text) in &item.names {
                    if !text.trim().is_empty() {
                        names.insert(lang.clone(), text.clone());
                    }
                }
                upsert.execute(params![
                    generation,
                    item.id.as_str(),
                    item.kind.word(),
                    year,
                    votes,
                    popularity,
                    genres_json,
                    orig_lang,
                    serde_json::to_string(&names)?,
                ])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn upsert_name_people(
        &self,
        generation: i64,
        people: &[StoredNamePerson],
    ) -> StoreResult<()> {
        if people.is_empty() {
            return Ok(());
        }
        let mut writer = locked(&self.writer);
        let transaction = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut upsert = transaction.prepare_cached(
                "INSERT INTO name_person (gen, id, name, popularity, known_for_votes) \
                 VALUES (?1, ?2, ?3, ?4, ?5) \
                 ON CONFLICT(gen, id) DO UPDATE SET \
                   name = excluded.name, \
                   popularity = MAX(popularity, excluded.popularity), \
                   known_for_votes = MAX(known_for_votes, excluded.known_for_votes)",
            )?;
            for person in people {
                let id_i64 = i64::try_from(person.id).unwrap_or(i64::MAX);
                upsert.execute(params![
                    generation,
                    id_i64,
                    &person.name,
                    person.popularity,
                    person.known_for_votes,
                ])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// Atomically replaces all collections from a daily export while keeping any known `part_count`.
    pub fn replace_name_collections(&self, entries: &[(u64, String)]) -> StoreResult<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let mut writer = locked(&self.writer);
        let transaction = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing_counts: HashMap<i64, u16> = {
            let mut stmt = transaction.prepare_cached(
                "SELECT id, part_count FROM name_collection WHERE part_count IS NOT NULL",
            )?;
            let rows =
                stmt.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, u16>(1)?)))?;
            let mut map = HashMap::new();
            for row in rows {
                let (id, count) = row?;
                map.insert(id, count);
            }
            map
        };
        transaction.execute("DELETE FROM name_collection", [])?;
        {
            let mut insert = transaction.prepare_cached(
                "INSERT OR REPLACE INTO name_collection (id, name, part_count) VALUES (?1, ?2, ?3)",
            )?;
            for (id, name) in entries {
                let id_i64 = i64::try_from(*id).unwrap_or(i64::MAX);
                let count = existing_counts.get(&id_i64).copied();
                insert.execute(params![id_i64, name, count])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn set_name_collection_parts(
        &self,
        id: u64,
        name: Option<&str>,
        part_count: u16,
    ) -> StoreResult<()> {
        let id_i64 = i64::try_from(id).unwrap_or(i64::MAX);
        let writer = locked(&self.writer);
        let updated = writer.execute(
            "UPDATE name_collection SET part_count = ?2, name = COALESCE(?3, name) WHERE id = ?1",
            params![id_i64, part_count, name],
        )?;
        if updated == 0
            && let Some(label) = name
        {
            writer.execute(
                "INSERT OR REPLACE INTO name_collection (id, name, part_count) VALUES (?1, ?2, ?3)",
                params![id_i64, label, part_count],
            )?;
        }
        Ok(())
    }

    /// Removes older generations once `active_gen` is complete and active.
    pub fn prune_old_name_gens(&self, active_gen: i64) -> StoreResult<()> {
        let mut writer = locked(&self.writer);
        let transaction = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute("DELETE FROM name_title WHERE gen != ?1", [active_gen])?;
        transaction.execute("DELETE FROM name_person WHERE gen != ?1", [active_gen])?;
        transaction.commit()?;
        Ok(())
    }

    pub fn load_name_titles(&self, generation: i64) -> StoreResult<Vec<StoredNameTitle>> {
        let reader = locked(&self.reader);
        let mut stmt = reader.prepare_cached(
            "SELECT id, kind, year, votes, popularity, genres, orig_lang, names \
             FROM name_title WHERE gen = ?1",
        )?;
        let rows = stmt.query_map([generation], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<u16>>(2)?,
                row.get::<_, u32>(3)?,
                row.get::<_, f64>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, String>(7)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (raw_id, raw_kind, year, votes, popularity, genres_raw, orig_lang, names_raw) =
                row?;
            let Some(id) = TitleId::parse(&raw_id) else {
                continue;
            };
            let kind = match raw_kind.as_str() {
                "movie" => crate::title::Kind::Movie,
                "series" => crate::title::Kind::Series,
                _ => continue,
            };
            let genre_ids: Vec<u16> = serde_json::from_str(&genres_raw)?;
            let names: BTreeMap<String, String> = serde_json::from_str(&names_raw)?;
            out.push(StoredNameTitle {
                id,
                kind,
                year,
                votes,
                popularity,
                genre_ids,
                original_language: orig_lang,
                names,
            });
        }
        Ok(out)
    }

    pub fn load_name_people(&self, generation: i64) -> StoreResult<Vec<StoredNamePerson>> {
        let reader = locked(&self.reader);
        let mut stmt = reader.prepare_cached(
            "SELECT id, name, popularity, known_for_votes FROM name_person WHERE gen = ?1",
        )?;
        let rows = stmt.query_map([generation], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, f64>(2)?,
                row.get::<_, u32>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id_i64, name, popularity, known_for_votes) = row?;
            let Ok(id) = u64::try_from(id_i64) else {
                continue;
            };
            out.push(StoredNamePerson {
                id,
                name,
                popularity,
                known_for_votes,
            });
        }
        Ok(out)
    }

    pub fn load_name_collections(&self) -> StoreResult<Vec<StoredNameCollection>> {
        let reader = locked(&self.reader);
        let mut stmt = reader.prepare_cached("SELECT id, name, part_count FROM name_collection")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<u16>>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id_i64, name, part_count) = row?;
            let Ok(id) = u64::try_from(id_i64) else {
                continue;
            };
            out.push(StoredNameCollection {
                id,
                name,
                part_count,
            });
        }
        Ok(out)
    }

    /// Reads highest known vote count per TMDB collection from already-cached titles.
    pub fn collection_fame_votes(&self) -> StoreResult<HashMap<u64, u32>> {
        let reader = locked(&self.reader);
        let mut stmt = reader.prepare_cached("SELECT body FROM title")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut map: HashMap<u64, u32> = HashMap::new();
        for raw in rows {
            let Ok(title) = serde_json::from_str::<Title>(&raw?) else {
                continue;
            };
            if let Some(col_id) = title.collection {
                let entry = map.entry(col_id).or_insert(0);
                *entry = (*entry).max(title.vote_count);
            }
        }
        Ok(map)
    }

    fn one<Body: DeserializeOwned>(
        &self,
        sql: &str,
        key: &str,
    ) -> StoreResult<Option<Dated<Body>>> {
        let reader = locked(&self.reader);
        let mut statement = reader.prepare_cached(sql)?;
        let raw: Option<(String, i64)> = statement
            .query_row([key], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        raw.map(|(body, at_ms)| {
            Ok(Dated {
                body: serde_json::from_str(&body)?,
                at_ms,
            })
        })
        .transpose()
    }
}

fn apply_language(title: &mut Title, language: &str, text: Option<TitleText>) {
    let has_translated_name = text
        .as_ref()
        .and_then(|held| held.name.as_deref())
        .is_some_and(|word| !word.trim().is_empty());
    if let Some(text) = text {
        title.speak(text);
    }
    if !has_translated_name
        && title.language.as_deref() == Some(language)
        && (language != ENGLISH || title.name.trim().is_empty())
        && let Some(orig) = title
            .original_name
            .as_deref()
            .filter(|word| !word.trim().is_empty())
    {
        title.name = orig.to_owned();
    }
}

fn gzip_json<Body: Serialize>(body: &Body) -> StoreResult<Vec<u8>> {
    let raw = serde_json::to_vec(body)?;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(&raw)?;
    Ok(encoder.finish()?)
}

pub(crate) fn gunzip_json<Body: DeserializeOwned>(blob: &[u8]) -> Option<Body> {
    let mut decoded = Vec::new();
    let mut decoder = GzDecoder::new(blob).take(LIVE_BLOB_DECODE_MAX);
    if decoder.read_to_end(&mut decoded).is_err() {
        return None;
    }
    serde_json::from_slice(&decoded).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::title::Kind;

    #[test]
    fn old_and_damaged_files_are_made_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("couch.db");
        fs::write(&path, "this is not a database, not even nearly one").unwrap();
        let store = Store::open(&path).unwrap();
        store.save_fact("a", "b").unwrap();
        drop(store);
        assert_eq!(
            Store::open(&path).unwrap().fact("a").unwrap().as_deref(),
            Some("b")
        );
    }

    #[test]
    fn a_language_is_laid_over_the_shared_title() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("couch.db")).unwrap();
        let title = crate::taste::tests::movie(1, &["drama"], &[]);
        let dutch = TitleText {
            name: Some("Film 1".into()),
            poster: Some("dutchposter.jpg".into()),
            ..TitleText::default()
        };
        store
            .save_title(&Fetched {
                title: title.clone(),
                texts: [("nl".to_owned(), dutch)].into(),
            })
            .unwrap();
        let named = |language| store.title(&title.id, language).unwrap().unwrap();
        assert_eq!(
            (named("en").name.as_str(), named("nl").name.as_str()),
            ("Movie 1", "Film 1")
        );
        assert_eq!(
            (named("nl").synopsis, named("de").name),
            (title.synopsis.clone(), title.name.clone())
        );
        assert!(store.is_chosen_image("dutchposter.jpg").unwrap());
        assert!(!store.is_chosen_image("otherposter.jpg").unwrap());
        // Reading it again without Dutch leaves no old Dutch behind.
        store
            .save_title(&Fetched {
                title: title.clone(),
                texts: [].into(),
            })
            .unwrap();
        assert_eq!(named("nl").name, "Movie 1");
    }

    #[test]
    fn tmdb_data_goes_after_90_days() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("couch.db")).unwrap();
        store
            .save_list("x", &[TitleId::tmdb(Kind::Movie, 1)])
            .unwrap();
        assert_eq!(store.forget_old(now_ms() + 89 * DAY_MS).unwrap(), 0);
        assert_eq!(store.forget_old(now_ms() + 91 * DAY_MS).unwrap(), 1);
        assert!(store.list("x").unwrap().is_none());
    }

    #[test]
    fn a_profile_that_is_gone_takes_its_history_along() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("couch.db")).unwrap();
        store
            .save_profiles(
                "home",
                &[("home".to_owned(), 1), ("home-kid".to_owned(), 2)],
            )
            .unwrap();
        store.save_part("home-kid", "watch", &"seen").unwrap();
        store
            .save_profiles("home", &[("home".to_owned(), 1)])
            .unwrap();
        assert!(store.part::<String>("home-kid", "watch").unwrap().is_none());
        assert!(store.save_part("home-kid", "watch", &"seen").is_err());
    }

    #[test]
    fn upgrades_v3_store_in_place_and_finds_titles_needing_release_info() {
        const V3_SCHEMA: &str = "
CREATE TABLE title (id TEXT PRIMARY KEY, body TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE title_text (title_id TEXT NOT NULL REFERENCES title (id) ON DELETE CASCADE, language TEXT NOT NULL,
  body TEXT NOT NULL, PRIMARY KEY (title_id, language)) WITHOUT ROWID;
CREATE TABLE show_text (title_id TEXT NOT NULL REFERENCES show (title_id) ON DELETE CASCADE, language TEXT NOT NULL,
  body TEXT NOT NULL, PRIMARY KEY (title_id, language)) WITHOUT ROWID;
CREATE TABLE show (title_id TEXT PRIMARY KEY, body TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE title_list (name TEXT PRIMARY KEY, body TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE item_link (item_id TEXT PRIMARY KEY, title_id TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE INDEX item_link_title ON item_link (title_id);
CREATE TABLE outside_link (outside_id TEXT PRIMARY KEY, body TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE image (file TEXT PRIMARY KEY, chosen_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE rating (imdb_id TEXT PRIMARY KEY, tenths INTEGER NOT NULL, votes INTEGER NOT NULL) WITHOUT ROWID;
CREATE INDEX rating_votes ON rating (votes);
CREATE TABLE profile (id TEXT PRIMARY KEY, household TEXT NOT NULL, place INTEGER NOT NULL, body TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE profile_part (profile_id TEXT NOT NULL REFERENCES profile (id) ON DELETE CASCADE, part TEXT NOT NULL,
  body TEXT NOT NULL, made_at INTEGER NOT NULL, PRIMARY KEY (profile_id, part)) WITHOUT ROWID;
CREATE TABLE fact (name TEXT PRIMARY KEY, body TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE live_tv (household TEXT PRIMARY KEY, body TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE live_logo (household TEXT NOT NULL, file TEXT NOT NULL, item_id TEXT NOT NULL,
  tag TEXT NOT NULL, chosen_at INTEGER NOT NULL, PRIMARY KEY (household, file)) WITHOUT ROWID;
CREATE TABLE bad_subtitle (household TEXT NOT NULL, file_key TEXT NOT NULL, sub_key TEXT NOT NULL,
  marked_at INTEGER NOT NULL, PRIMARY KEY (household, file_key, sub_key)) WITHOUT ROWID;
";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("couch.db");
        {
            let connection = connect(&path).unwrap();
            connection.execute_batch(V3_SCHEMA).unwrap();
            connection.pragma_update(None, "user_version", 3).unwrap();
            let legacy_title = r#"{"id":"movie-42","kind":"movie","name":"Legacy Film","imdb_id":null,"year":"2026","last_year":null,"released":"2026-06-01","minutes":100,"genres":[],"synopsis":"","cast":[],"popularity":1.0,"trailer":null,"language":"en","seasons":[],"art":{"titled":null,"clean":null,"poster":null,"logo":null}}"#;
            let legacy_aio = r#"{"id":"aio-0123456789abcdef0123456789abcdef","kind":"movie","name":"Private Item","imdb_id":null,"year":"2026","last_year":null,"released":null,"minutes":90,"genres":[],"synopsis":"","cast":[],"popularity":0.0,"trailer":null,"language":null,"seasons":[],"art":{"titled":null,"clean":null,"poster":null,"logo":null}}"#;
            connection
                .execute(
                    "INSERT INTO title VALUES ('movie-42', ?1, 1000)",
                    [legacy_title],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO title VALUES ('aio-0123456789abcdef0123456789abcdef', ?1, 1000)",
                    [legacy_aio],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO item_link VALUES ('0123456789abcdef0123456789abcdef', 'movie-42', 1000)",
                    [],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO title_list VALUES ('similar:movie-42', '[\"movie-42\"]', 1000)",
                    [],
                )
                .unwrap();
            connection
                .execute("INSERT INTO profile VALUES ('home', 'home', 0, '{}')", [])
                .unwrap();
            connection
                .execute(
                    "INSERT INTO profile_part VALUES ('home', 'rows', '{\"is_complete\":true,\"rows\":[]}', 1000)",
                    [],
                )
                .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let kept = store
            .title_for("home", &TitleId::tmdb(Kind::Movie, 42), ENGLISH)
            .unwrap()
            .unwrap();
        assert_eq!(kept.name, "Legacy Film");
        assert!(!kept.has_release_info);
        // Legacy unscoped aio-* titles and similar:* lists are cleared on upgrade to v5.
        let aio_id = TitleId::parse("aio-0123456789abcdef0123456789abcdef").unwrap();
        assert!(store.title_for("home", &aio_id, ENGLISH).unwrap().is_none());
        assert!(store.list("similar:movie-42").unwrap().is_none());
        assert!(
            store
                .part::<serde_json::Value>("home", "rows")
                .unwrap()
                .is_some()
        );
        assert_eq!(
            store.titles_needing_release_info(10).unwrap(),
            [TitleId::tmdb(Kind::Movie, 42)]
        );
        // Subtitle cache and household-scoped tables work immediately after upgrade.
        store
            .save_subtitle_cache("home", "file1", "sub1", b"WEBVTT\n")
            .unwrap();
        assert_eq!(
            store
                .cached_subtitle("home", "file1", "sub1", 0)
                .unwrap()
                .as_deref(),
            Some(&b"WEBVTT\n"[..])
        );
        let mut private = kept;
        private.id = aio_id.clone();
        private.name = "Home Only".to_owned();
        store.save_household_title("home", &private).unwrap();
        assert!(store.title_for("home", &aio_id, ENGLISH).unwrap().is_some());
        assert!(store.title_for("solo", &aio_id, ENGLISH).unwrap().is_none());
    }

    #[test]
    fn upgrades_v5_store_in_place_and_bounds_rulers() {
        const V5_SCHEMA: &str = "
CREATE TABLE title (id TEXT PRIMARY KEY, body TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE title_text (title_id TEXT NOT NULL REFERENCES title (id) ON DELETE CASCADE, language TEXT NOT NULL,
  body TEXT NOT NULL, PRIMARY KEY (title_id, language)) WITHOUT ROWID;
CREATE TABLE show_text (title_id TEXT NOT NULL REFERENCES show (title_id) ON DELETE CASCADE, language TEXT NOT NULL,
  body TEXT NOT NULL, PRIMARY KEY (title_id, language)) WITHOUT ROWID;
CREATE TABLE show (title_id TEXT PRIMARY KEY, body TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE household_title (household TEXT NOT NULL, id TEXT NOT NULL, body TEXT NOT NULL,
  read_at INTEGER NOT NULL, PRIMARY KEY (household, id)) WITHOUT ROWID;
CREATE TABLE household_show (household TEXT NOT NULL, title_id TEXT NOT NULL, body TEXT NOT NULL,
  read_at INTEGER NOT NULL, PRIMARY KEY (household, title_id)) WITHOUT ROWID;
CREATE TABLE title_list (name TEXT PRIMARY KEY, body TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE item_link (household TEXT NOT NULL, item_id TEXT NOT NULL, title_id TEXT NOT NULL,
  read_at INTEGER NOT NULL, PRIMARY KEY (household, item_id)) WITHOUT ROWID;
CREATE INDEX item_link_title ON item_link (household, title_id);
CREATE TABLE outside_link (outside_id TEXT PRIMARY KEY, body TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE image (file TEXT PRIMARY KEY, chosen_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE rating (imdb_id TEXT PRIMARY KEY, tenths INTEGER NOT NULL, votes INTEGER NOT NULL) WITHOUT ROWID;
CREATE INDEX rating_votes ON rating (votes);
CREATE TABLE profile (id TEXT PRIMARY KEY, household TEXT NOT NULL, place INTEGER NOT NULL, body TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE profile_part (profile_id TEXT NOT NULL REFERENCES profile (id) ON DELETE CASCADE, part TEXT NOT NULL,
  body TEXT NOT NULL, made_at INTEGER NOT NULL, PRIMARY KEY (profile_id, part)) WITHOUT ROWID;
CREATE TABLE fact (name TEXT PRIMARY KEY, body TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE live_tv (household TEXT PRIMARY KEY, body TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE live_logo (household TEXT NOT NULL, file TEXT NOT NULL, item_id TEXT NOT NULL,
  tag TEXT NOT NULL, chosen_at INTEGER NOT NULL, PRIMARY KEY (household, file)) WITHOUT ROWID;
CREATE TABLE bad_subtitle (household TEXT NOT NULL, file_key TEXT NOT NULL, sub_key TEXT NOT NULL,
  marked_at INTEGER NOT NULL, PRIMARY KEY (household, file_key, sub_key)) WITHOUT ROWID;
CREATE TABLE subtitle_cache (household TEXT NOT NULL, file_key TEXT NOT NULL, sub_key TEXT NOT NULL,
  body BLOB NOT NULL, read_at INTEGER NOT NULL, PRIMARY KEY (household, file_key, sub_key));
";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("couch.db");
        {
            let connection = connect(&path).unwrap();
            connection.execute_batch(V5_SCHEMA).unwrap();
            connection.pragma_update(None, "user_version", 5).unwrap();
            connection
                .execute("INSERT INTO fact VALUES ('keep', 'yes')", [])
                .unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.fact("keep").unwrap().as_deref(), Some("yes"));

        let cues: Vec<subtitle_timing::Cue> = (1..=40)
            .map(|i| subtitle_timing::Cue::new(f64::from(i) * 5.0, f64::from(i) * 5.0 + 2.0))
            .collect();
        let ruler = Ruler::from_cues(cues, Some(250.0), Some("en".to_owned()), "S_TEXT/UTF8");
        for idx in 0..305 {
            store
                .save_subtitle_ruler(&format!("file-{idx}"), &ruler)
                .unwrap();
        }
        let count: i64 = locked(&store.reader)
            .query_row("SELECT count(*) FROM subtitle_ruler", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, SUBTITLE_RULER_MAX);

        let now = now_ms();
        let restored = store.subtitle_ruler("file-304", now).unwrap().unwrap();
        assert!(restored.is_complete());
        assert!(
            store
                .subtitle_ruler("file-304", now + 31 * DAY_MS)
                .unwrap()
                .is_none()
        );

        store
            .save_subtitle_fit("home", "file-304", "sub-a", FitOutcome::Moved)
            .unwrap();
        store
            .save_subtitle_fit("home", "file-304", "sub-b", FitOutcome::Refused)
            .unwrap();
        assert_eq!(
            store
                .subtitle_fit("home", "file-304", "sub-a", now)
                .unwrap(),
            Some(FitOutcome::Moved)
        );
        assert_eq!(
            store
                .subtitle_fit("solo", "file-304", "sub-a", now)
                .unwrap(),
            None
        );
        let fits = store.subtitle_fits("home", "file-304", now).unwrap();
        assert_eq!(fits.get("sub-a"), Some(&FitOutcome::Moved));
        assert_eq!(fits.get("sub-b"), Some(&FitOutcome::Refused));
        assert!(store.forget_old(now + 31 * DAY_MS).unwrap() >= 302);
        assert!(store.subtitle_ruler("file-304", now).unwrap().is_none());
        assert!(
            store
                .subtitle_fits("home", "file-304", now)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn v6_store_drops_legacy_guide_tables_without_raising_schema_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("couch.db");
        {
            let connection = connect(&path).unwrap();
            connection.execute_batch(SCHEMA).unwrap();
            connection
                .execute_batch(
                    "CREATE TABLE guide_picture_feed (url TEXT PRIMARY KEY, last_modified TEXT, checked_at INTEGER NOT NULL) WITHOUT ROWID;
                     CREATE TABLE guide_picture (file TEXT PRIMARY KEY, icon_url TEXT NOT NULL, seen_at INTEGER NOT NULL) WITHOUT ROWID;
                     CREATE TABLE guide_picture_slot (feed_url TEXT NOT NULL, channel_key TEXT NOT NULL, country TEXT NOT NULL, is_alias INTEGER NOT NULL, start_ms INTEGER NOT NULL, end_ms INTEGER NOT NULL, title TEXT NOT NULL, file TEXT NOT NULL);
                     CREATE INDEX guide_picture_slot_key ON guide_picture_slot (channel_key, start_ms);",
                )
                .unwrap();
            connection
                .pragma_update(None, "user_version", SCHEMA_VERSION)
                .unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(stored_schema_version(&path).unwrap(), Some(SCHEMA_VERSION));
        let remaining: i64 = locked(&store.reader)
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('guide_picture_feed', 'guide_picture', 'guide_picture_slot', 'guide_picture_slot_key')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 0);
    }

    #[test]
    fn legacy_non_english_titles_without_own_name_are_selected_for_backfill_while_english_are_skipped()
     {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("couch.db")).unwrap();

        // 1. Legacy English film with has_release_info = true, has_original_name = false -> skipped!
        let mut legacy_en = crate::taste::tests::movie(10, &["drama"], &[]);
        legacy_en.has_original_name = false;
        store
            .save_title(&Fetched {
                title: legacy_en,
                texts: [].into(),
            })
            .unwrap();

        // 2. Legacy Dutch film with has_release_info = true, has_original_name = false, NO nl name -> selected!
        let mut legacy_nl = crate::taste::tests::movie(11, &["drama"], &[]);
        legacy_nl.name = "Soldier of Orange".to_owned();
        legacy_nl.language = Some("nl".to_owned());
        legacy_nl.has_original_name = false;
        store
            .save_title(&Fetched {
                title: legacy_nl.clone(),
                texts: [(
                    "nl".to_owned(),
                    TitleText {
                        name: None,
                        synopsis: Some("Nederlands.".to_owned()),
                        ..TitleText::default()
                    },
                )]
                .into(),
            })
            .unwrap();

        // 3. Legacy French film that already had a translated fr name -> skipped!
        let mut legacy_fr_named = crate::taste::tests::movie(12, &["drama"], &[]);
        legacy_fr_named.language = Some("fr".to_owned());
        legacy_fr_named.has_original_name = false;
        store
            .save_title(&Fetched {
                title: legacy_fr_named,
                texts: [(
                    "fr".to_owned(),
                    TitleText {
                        name: Some("Déjà nommé".to_owned()),
                        ..TitleText::default()
                    },
                )]
                .into(),
            })
            .unwrap();

        // 4. Fresh Dutch film with has_original_name = true -> skipped and uses original_name in nl!
        let mut fresh_nl = crate::taste::tests::movie(13, &["drama"], &[]);
        fresh_nl.name = "Fresh English".to_owned();
        fresh_nl.original_name = Some("Verse Nederlandse".to_owned());
        fresh_nl.language = Some("nl".to_owned());
        fresh_nl.has_original_name = true;
        store
            .save_title(&Fetched {
                title: fresh_nl.clone(),
                texts: [].into(),
            })
            .unwrap();

        assert_eq!(
            store.titles_needing_release_info(10).unwrap(),
            [legacy_nl.id.clone()]
        );
        assert!(
            store
                .title_needs_original_name(&legacy_nl.id, "nl")
                .unwrap()
        );
        assert!(
            !store
                .title_needs_original_name(&legacy_nl.id, "en")
                .unwrap()
        );
        assert!(!store.title_needs_original_name(&fresh_nl.id, "nl").unwrap());

        let nl_all = store.all_titles_for("home", "nl").unwrap();
        let fresh_in_nl = nl_all.iter().find(|item| item.id == fresh_nl.id).unwrap();
        assert_eq!(fresh_in_nl.name, "Verse Nederlandse");
        let en_all = store.all_titles_for("home", "en").unwrap();
        let fresh_in_en = en_all.iter().find(|item| item.id == fresh_nl.id).unwrap();
        assert_eq!(fresh_in_en.name, "Fresh English");
    }

    #[test]
    fn v6_store_upgrades_in_place_to_v7_preserving_titles_and_adding_chart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("couch.db");
        let kept = crate::taste::tests::movie(42, &["drama"], &[]);
        {
            let connection = connect(&path).unwrap();
            let v6_schema = SCHEMA.replace(
                "CREATE TABLE chart (country TEXT PRIMARY KEY, body TEXT NOT NULL, week TEXT NOT NULL,\n  tried_at INTEGER NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;\n",
                "",
            );
            connection.execute_batch(&v6_schema).unwrap();
            connection
                .execute(
                    "INSERT INTO title VALUES (?1, ?2, ?3)",
                    params![
                        kept.id.as_str(),
                        serde_json::to_string(&kept).unwrap(),
                        1_750_000_000_000_i64
                    ],
                )
                .unwrap();
            connection.pragma_update(None, "user_version", 6).unwrap();
        }

        let store = Store::open(&path).unwrap();
        assert_eq!(stored_schema_version(&path).unwrap(), Some(SCHEMA_VERSION));
        assert_eq!(
            store.title(&kept.id, ENGLISH).unwrap().unwrap().name,
            kept.name
        );
        store
            .save_chart("NL", "{\"week\":\"2026-06-14\"}", "2026-06-14", 100, 100)
            .unwrap();
        assert_eq!(store.chart("NL").unwrap().unwrap().week, "2026-06-14");
        store.mark_chart_tried("NL", 200).unwrap();
        let after = store.chart("NL").unwrap().unwrap();
        assert_eq!(after.week, "2026-06-14");
        assert_eq!(after.tried_at, 200);
    }

    #[test]
    fn legacy_10765_series_without_genre_keywords_is_selected_for_backfill() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("couch.db")).unwrap();

        let mut legacy_knight =
            crate::taste::tests::series(501, &["sci-fi", "fantasy", "drama"], 8);
        legacy_knight.has_genre_keywords = false;
        let mut fresh_both = crate::taste::tests::series(502, &["sci-fi", "fantasy"], 8);
        fresh_both.has_genre_keywords = true;
        let mut legacy_drama = crate::taste::tests::series(503, &["drama"], 8);
        legacy_drama.has_genre_keywords = false;
        let mut legacy_movie = crate::taste::tests::movie(504, &["sci-fi", "fantasy"], &[]);
        legacy_movie.has_genre_keywords = false;

        for title in [&legacy_knight, &fresh_both, &legacy_drama, &legacy_movie] {
            store
                .save_title(&Fetched {
                    title: title.clone(),
                    texts: [].into(),
                })
                .unwrap();
        }
        assert_eq!(
            store.titles_needing_release_info(10).unwrap(),
            [legacy_knight.id]
        );
    }

    #[test]
    fn upgrades_v6_store_in_place_and_prunes_look_ahead_with_7_day_nothing() {
        const V6_SCHEMA: &str = "
CREATE TABLE title (id TEXT PRIMARY KEY, body TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE title_text (title_id TEXT NOT NULL REFERENCES title (id) ON DELETE CASCADE, language TEXT NOT NULL,
  body TEXT NOT NULL, PRIMARY KEY (title_id, language)) WITHOUT ROWID;
CREATE TABLE show_text (title_id TEXT NOT NULL REFERENCES show (title_id) ON DELETE CASCADE, language TEXT NOT NULL,
  body TEXT NOT NULL, PRIMARY KEY (title_id, language)) WITHOUT ROWID;
CREATE TABLE show (title_id TEXT PRIMARY KEY, body TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE household_title (household TEXT NOT NULL, id TEXT NOT NULL, body TEXT NOT NULL,
  read_at INTEGER NOT NULL, PRIMARY KEY (household, id)) WITHOUT ROWID;
CREATE TABLE household_show (household TEXT NOT NULL, title_id TEXT NOT NULL, body TEXT NOT NULL,
  read_at INTEGER NOT NULL, PRIMARY KEY (household, title_id)) WITHOUT ROWID;
CREATE TABLE title_list (name TEXT PRIMARY KEY, body TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE item_link (household TEXT NOT NULL, item_id TEXT NOT NULL, title_id TEXT NOT NULL,
  read_at INTEGER NOT NULL, PRIMARY KEY (household, item_id)) WITHOUT ROWID;
CREATE INDEX item_link_title ON item_link (household, title_id);
CREATE TABLE outside_link (outside_id TEXT PRIMARY KEY, body TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE image (file TEXT PRIMARY KEY, chosen_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE rating (imdb_id TEXT PRIMARY KEY, tenths INTEGER NOT NULL, votes INTEGER NOT NULL) WITHOUT ROWID;
CREATE INDEX rating_votes ON rating (votes);
CREATE TABLE profile (id TEXT PRIMARY KEY, household TEXT NOT NULL, place INTEGER NOT NULL, body TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE profile_part (profile_id TEXT NOT NULL REFERENCES profile (id) ON DELETE CASCADE, part TEXT NOT NULL,
  body TEXT NOT NULL, made_at INTEGER NOT NULL, PRIMARY KEY (profile_id, part)) WITHOUT ROWID;
CREATE TABLE fact (name TEXT PRIMARY KEY, body TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE live_tv (household TEXT PRIMARY KEY, body TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE live_logo (household TEXT NOT NULL, file TEXT NOT NULL, item_id TEXT NOT NULL,
  tag TEXT NOT NULL, chosen_at INTEGER NOT NULL, PRIMARY KEY (household, file)) WITHOUT ROWID;
CREATE TABLE bad_subtitle (household TEXT NOT NULL, file_key TEXT NOT NULL, sub_key TEXT NOT NULL,
  marked_at INTEGER NOT NULL, PRIMARY KEY (household, file_key, sub_key)) WITHOUT ROWID;
CREATE TABLE subtitle_cache (household TEXT NOT NULL, file_key TEXT NOT NULL, sub_key TEXT NOT NULL,
  body BLOB NOT NULL, read_at INTEGER NOT NULL, PRIMARY KEY (household, file_key, sub_key));
CREATE TABLE subtitle_ruler (file_key TEXT PRIMARY KEY, body BLOB NOT NULL, read_at INTEGER NOT NULL);
CREATE TABLE subtitle_fit (household TEXT NOT NULL, file_key TEXT NOT NULL, sub_key TEXT NOT NULL,
  outcome TEXT NOT NULL, changed_at INTEGER NOT NULL, PRIMARY KEY (household, file_key, sub_key)) WITHOUT ROWID;
";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("couch.db");
        {
            let connection = connect(&path).unwrap();
            connection.execute_batch(V6_SCHEMA).unwrap();
            connection.pragma_update(None, "user_version", 6).unwrap();
            connection
                .execute("INSERT INTO fact VALUES ('keep', 'v6')", [])
                .unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(stored_schema_version(&path).unwrap(), Some(SCHEMA_VERSION));
        assert_eq!(store.fact("keep").unwrap().as_deref(), Some("v6"));

        let now = 1_760_000_000_000_i64;
        let due_ms = 22 * 3_600_000;
        let ready_movie = TitleId::tmdb(Kind::Movie, 10);
        let dead_movie = TitleId::tmdb(Kind::Movie, 11);
        let slow_series = TitleId::tmdb(Kind::Series, 12);

        store
            .record_look_ahead(
                "home",
                &ready_movie,
                None,
                None,
                now,
                LookAheadOutcome::Ready,
                1200,
                4,
                true,
                due_ms,
            )
            .unwrap();
        store
            .record_look_ahead(
                "home",
                &dead_movie,
                None,
                None,
                now,
                LookAheadOutcome::Nothing,
                800,
                0,
                true,
                due_ms,
            )
            .unwrap();
        store
            .record_look_ahead(
                "home",
                &slow_series,
                Some(1),
                Some(2),
                now,
                LookAheadOutcome::NotInTime,
                75_000,
                0,
                false,
                due_ms,
            )
            .unwrap();
        // Second `not_in_time` inside 22h increments retries.
        store
            .record_look_ahead(
                "home",
                &slow_series,
                Some(1),
                Some(2),
                now + 31 * 60_000,
                LookAheadOutcome::NotInTime,
                75_000,
                0,
                true,
                due_ms,
            )
            .unwrap();

        let state = store
            .look_ahead_state("home", &slow_series, Some(1), Some(2))
            .unwrap()
            .unwrap();
        assert_eq!(state.outcome, LookAheadOutcome::NotInTime);
        assert_eq!(state.retries, 1);
        assert_eq!(
            store.look_ahead_count_since("home", now - DAY_MS).unwrap(),
            3
        );
        assert!(
            store
                .nothing_titles("home", now - 7 * DAY_MS)
                .unwrap()
                .contains(&dead_movie)
        );
        // After 4 days: ready and not_in_time are pruned, but `nothing` stays for 7 days!
        store.forget_old(now + 4 * DAY_MS).unwrap();
        assert!(
            store
                .look_ahead_state("home", &ready_movie, None, None)
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .look_ahead_state("home", &slow_series, Some(1), Some(2))
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .look_ahead_state("home", &dead_movie, None, None)
                .unwrap()
                .is_some()
        );
        // After 8 days: `nothing` is pruned too.
        store.forget_old(now + 8 * DAY_MS).unwrap();
        assert!(
            store
                .look_ahead_state("home", &dead_movie, None, None)
                .unwrap()
                .is_none()
        );

        // A later `ready` clears `nothing` immediately.
        store
            .record_look_ahead(
                "home",
                &dead_movie,
                None,
                None,
                now,
                LookAheadOutcome::Nothing,
                500,
                0,
                true,
                due_ms,
            )
            .unwrap();
        assert!(
            store
                .nothing_titles("home", now - 7 * DAY_MS)
                .unwrap()
                .contains(&dead_movie)
        );
        store
            .record_look_ahead(
                "home",
                &dead_movie,
                None,
                None,
                now + 10_000,
                LookAheadOutcome::Ready,
                500,
                2,
                false,
                due_ms,
            )
            .unwrap();
        assert!(
            !store
                .nothing_titles("home", now - 7 * DAY_MS)
                .unwrap()
                .contains(&dead_movie)
        );
    }

    #[test]
    fn upgrades_v7_database_to_v8_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("couch.db");
        {
            let conn = connect(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE title (id TEXT PRIMARY KEY, body TEXT NOT NULL, read_at INTEGER NOT NULL) WITHOUT ROWID;
                 CREATE TABLE fact (name TEXT PRIMARY KEY, body TEXT NOT NULL) WITHOUT ROWID;
                 INSERT INTO fact VALUES ('keep-me', 'still-here');",
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 7_i64).unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(
            store.fact("keep-me").unwrap().as_deref(),
            Some("still-here")
        );
        let version = stored_schema_version(&path).unwrap();
        assert_eq!(version, Some(SCHEMA_VERSION));

        // New name tables work immediately after migration.
        store
            .upsert_name_titles(
                1,
                &[StoredNameTitle {
                    id: TitleId::tmdb(Kind::Movie, 603),
                    kind: Kind::Movie,
                    year: Some(1999),
                    votes: 25_000,
                    popularity: 80.0,
                    genre_ids: vec![28, 878],
                    original_language: Some("en".to_owned()),
                    names: BTreeMap::from([("en".to_owned(), "The Matrix".to_owned())]),
                }],
            )
            .unwrap();
        let loaded = store.load_name_titles(1).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded.first().map(|entry| entry.votes), Some(25_000));
    }
}
