//! SQLite storage for `diary.db`: schema, batched writes, 90-day / 200 MB retention, deletion, and queries.
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    fs::{self, Permissions},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
    sync::atomic::{AtomicI64, Ordering},
};

use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{error::StoreResult, playback::ReportEvent, store::now_ms};

use super::{
    PlayFileMeta,
    ingest::{AppInfo, CleanEntry, EntryBody, PlayEventKind, is_valid_play_id, truncate_chars},
    trouble::{
        FileFailure, NewTrouble, PlayRecord, PlaySummary, ServiceEvent, TrailEntry, TroubleDevice,
        TroubleKind, TroubleRecord, TroubleTrail, base_key, fingerprint, should_notify,
    },
};

pub const DIARY_FILE: &str = "diary.db";
pub const RETENTION_DAYS: i64 = 90;
pub const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;
pub const DEFAULT_MAX_BYTES: u64 = 200 * 1024 * 1024;
/// Maximum new troubles stored per device per hour (excess are dropped and counted). Twice: see `is_loud`.
pub const NEW_TROUBLES_PER_DEVICE_HOUR: usize = 10;
/// Maximum new troubles stored per household per day (excess are dropped and counted). Twice: see `is_loud`.
pub const NEW_TROUBLES_PER_HOUSEHOLD_DAY: usize = 60;
/// Maximum number of previous app entries attached to a trouble trail.
const TRAIL_ENTRIES_MAX: i64 = 100;
/// Who goes back sooner than this changed their mind. Who waited this long wanted to see it, and did not.
const PATIENCE_MS: i64 = 20_000;
/// Plays left in `playing` with no report or diary event for 20 minutes are marked `lost`.
pub const LOST_PLAY_MS: i64 = 20 * 60_000;
/// A film that is still on is never kept waiting long by whoever writes in the logbook.
const KNOWN_PLAY_BUSY_MS: i64 = 500;

const STEPS: [&str; 3] = [
    "
CREATE TABLE meta (
  name TEXT PRIMARY KEY,
  val TEXT NOT NULL
) WITHOUT ROWID;

CREATE TABLE request_bucket (
  bucket_ms INTEGER NOT NULL,
  route TEXT NOT NULL,
  run_id TEXT NOT NULL,
  count INTEGER NOT NULL,
  fail_json TEXT NOT NULL,
  p50_ms INTEGER NOT NULL,
  p95_ms INTEGER NOT NULL,
  max_ms INTEGER NOT NULL,
  PRIMARY KEY (bucket_ms, route)
) WITHOUT ROWID;
CREATE INDEX request_bucket_at ON request_bucket (bucket_ms);

CREATE TABLE slow_request (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  at_ms INTEGER NOT NULL,
  route TEXT NOT NULL,
  household TEXT,
  device_id TEXT,
  status INTEGER NOT NULL,
  ms INTEGER NOT NULL,
  error_key TEXT
);
CREATE INDEX slow_request_at ON slow_request (at_ms);
CREATE INDEX slow_request_dev ON slow_request (household, device_id);

CREATE TABLE outward_bucket (
  bucket_ms INTEGER NOT NULL,
  kind TEXT NOT NULL,
  run_id TEXT NOT NULL,
  count INTEGER NOT NULL,
  fail_json TEXT NOT NULL,
  p50_ms INTEGER NOT NULL,
  p95_ms INTEGER NOT NULL,
  max_ms INTEGER NOT NULL,
  PRIMARY KEY (bucket_ms, kind)
) WITHOUT ROWID;
CREATE INDEX outward_bucket_at ON outward_bucket (bucket_ms);

CREATE TABLE device_info (
  device_id TEXT PRIMARY KEY,
  household TEXT NOT NULL,
  device_name TEXT NOT NULL,
  build TEXT,
  view TEXT,
  player TEXT,
  system TEXT,
  model TEXT,
  browser TEXT,
  screen TEXT,
  motion TEXT,
  clock_skew_ms INTEGER,
  updated_at INTEGER NOT NULL
) WITHOUT ROWID;
CREATE INDEX device_info_household ON device_info (household);

CREATE TABLE play (
  play_id TEXT PRIMARY KEY,
  household TEXT NOT NULL,
  profile_id TEXT NOT NULL,
  profile_name TEXT,
  device_id TEXT NOT NULL,
  device_name TEXT NOT NULL,
  player TEXT,
  title_id TEXT NOT NULL,
  title_name TEXT,
  title_kind TEXT,
  season INTEGER,
  episode INTEGER,
  started_from TEXT,
  started_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  first_picture_ms INTEGER,
  quality TEXT,
  container TEXT,
  video_codec TEXT,
  audio_codec TEXT,
  is_hdr INTEGER,
  size_bytes INTEGER,
  release TEXT,
  is_instant INTEGER,
  files_tried INTEGER NOT NULL DEFAULT 0,
  file_failures_json TEXT NOT NULL DEFAULT '[]',
  audio_lang TEXT,
  subtitle_lang TEXT,
  stall_count INTEGER NOT NULL DEFAULT 0,
  stall_ms INTEGER NOT NULL DEFAULT 0,
  stall_open_at INTEGER,
  position_ms INTEGER NOT NULL DEFAULT 0,
  duration_ms INTEGER,
  saw_start INTEGER NOT NULL DEFAULT 0,
  outcome TEXT NOT NULL DEFAULT 'playing',
  fail_reason TEXT,
  fail_trouble_sent INTEGER NOT NULL DEFAULT 0,
  stall_trouble_sent INTEGER NOT NULL DEFAULT 0
) WITHOUT ROWID;
CREATE INDEX play_started ON play (started_at);
CREATE INDEX play_device ON play (device_id, started_at);
CREATE INDEX play_household ON play (household);

CREATE TABLE app_entry (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  household TEXT NOT NULL,
  device_id TEXT NOT NULL,
  received_at INTEGER NOT NULL,
  client_at INTEGER,
  skew_ms INTEGER,
  kind TEXT NOT NULL,
  body_json TEXT NOT NULL
);
CREATE INDEX app_entry_device ON app_entry (device_id, id);
CREATE INDEX app_entry_received ON app_entry (received_at);
CREATE INDEX app_entry_household ON app_entry (household);

CREATE TABLE lifecycle (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  at_ms INTEGER NOT NULL,
  kind TEXT NOT NULL,
  version TEXT NOT NULL,
  detail TEXT
);
CREATE INDEX lifecycle_at ON lifecycle (at_ms);

CREATE TABLE trouble (
  id INTEGER PRIMARY KEY,
  kind TEXT NOT NULL,
  status TEXT NOT NULL,
  fingerprint TEXT NOT NULL,
  base_key TEXT NOT NULL,
  build TEXT NOT NULL,
  closed_builds_json TEXT NOT NULL DEFAULT '[]',
  message TEXT NOT NULL,
  stack TEXT,
  screen TEXT,
  words TEXT,
  first_at INTEGER NOT NULL,
  last_at INTEGER NOT NULL,
  count INTEGER NOT NULL,
  told_at INTEGER,
  told_count INTEGER NOT NULL DEFAULT 0,
  done_at INTEGER,
  done_note TEXT,
  household TEXT,
  device_id TEXT,
  devices_json TEXT NOT NULL DEFAULT '[]',
  play_summary_json TEXT,
  trail_json TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX trouble_last ON trouble (last_at);
CREATE INDEX trouble_fp ON trouble (fingerprint);
CREATE INDEX trouble_base ON trouble (base_key);
CREATE INDEX trouble_status ON trouble (status, last_at);

CREATE TABLE trouble_link (
  trouble_id INTEGER NOT NULL REFERENCES trouble (id) ON DELETE CASCADE,
  household TEXT NOT NULL,
  device_id TEXT NOT NULL,
  PRIMARY KEY (trouble_id, household, device_id)
) WITHOUT ROWID;
CREATE INDEX trouble_link_household ON trouble_link (household);
CREATE INDEX trouble_link_device ON trouble_link (device_id);
",
    "
UPDATE trouble
  SET fingerprint = coalesce(household, '') || '|' || fingerprint,
      base_key = coalesce(household, '') || '|' || base_key
  WHERE kind != 'press'
    AND fingerprint NOT LIKE coalesce(household, '') || '|%';
",
    "
DELETE FROM app_entry
  WHERE client_at IS NOT NULL
    AND id NOT IN (
      SELECT min(id) FROM app_entry
      WHERE client_at IS NOT NULL
      GROUP BY device_id, client_at, kind, body_json
    );
CREATE UNIQUE INDEX IF NOT EXISTS app_entry_dedup
  ON app_entry (device_id, client_at, kind, body_json)
  WHERE client_at IS NOT NULL;

CREATE TABLE IF NOT EXISTS look_ahead (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  at_ms INTEGER NOT NULL,
  household TEXT NOT NULL,
  title_id TEXT NOT NULL,
  season INTEGER NOT NULL,
  episode INTEGER NOT NULL,
  outcome TEXT NOT NULL,
  ms INTEGER NOT NULL,
  versions INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS look_ahead_at ON look_ahead (at_ms);
CREATE INDEX IF NOT EXISTS look_ahead_household ON look_ahead (household);
",
];

/// A person who says that something is wrong, and an app that fell over. They have room of their own, because a
/// device that is about to fall over fills the other room with small errors first.
fn is_loud(kind: TroubleKind) -> bool {
    matches!(kind, TroubleKind::Press | TroubleKind::Crash)
}

/// When troubles came, by who sent them and whether they are loud.
type TroubleTimes = HashMap<(String, bool), VecDeque<i64>>;

/// Tracks new trouble creation counts per device (hourly) and per household (daily)
/// in memory so pruning cannot reset quotas, paired with a DB check across restarts.
#[derive(Default)]
pub struct TroubleQuota {
    per_device: TroubleTimes,
    per_household: TroubleTimes,
}

impl TroubleQuota {
    fn check_and_record(
        &mut self,
        txn: &Transaction<'_>,
        household: &str,
        device_id: &str,
        kind: TroubleKind,
        at_ms: i64,
    ) -> StoreResult<bool> {
        let is_loud = is_loud(kind);
        let hour_cutoff = at_ms.saturating_sub(HOUR_MS);
        let day_cutoff = at_ms.saturating_sub(DAY_MS);

        let dev_times = self
            .per_device
            .entry((device_id.to_owned(), is_loud))
            .or_default();
        while dev_times
            .front()
            .is_some_and(|&at_time| at_time <= hour_cutoff)
        {
            dev_times.pop_front();
        }
        let dev_db: i64 = txn.query_row(
            "SELECT count(*) FROM trouble
             WHERE household = ?1 AND device_id = ?2 AND first_at > ?3
               AND (kind IN ('press', 'crash')) = ?4",
            params![household, device_id, hour_cutoff, is_loud],
            |row| row.get(0),
        )?;
        let dev_count = dev_times
            .len()
            .max(usize::try_from(dev_db.max(0)).unwrap_or(0));
        if dev_count >= NEW_TROUBLES_PER_DEVICE_HOUR {
            return Ok(false);
        }

        let hh_times = self
            .per_household
            .entry((household.to_owned(), is_loud))
            .or_default();
        while hh_times
            .front()
            .is_some_and(|&at_time| at_time <= day_cutoff)
        {
            hh_times.pop_front();
        }
        let hh_db: i64 = txn.query_row(
            "SELECT count(*) FROM trouble
             WHERE household = ?1 AND first_at > ?2 AND (kind IN ('press', 'crash')) = ?3",
            params![household, day_cutoff, is_loud],
            |row| row.get(0),
        )?;
        let hh_count = hh_times
            .len()
            .max(usize::try_from(hh_db.max(0)).unwrap_or(0));
        if hh_count >= NEW_TROUBLES_PER_HOUSEHOLD_DAY {
            return Ok(false);
        }

        dev_times.push_back(at_ms);
        hh_times.push_back(at_ms);
        Ok(true)
    }

    pub fn forget_device(&mut self, device_id: &str) {
        self.per_device.retain(|(held, _), _| held != device_id);
    }

    pub fn forget_household(&mut self, household: &str) {
        self.per_household.retain(|(held, _), _| held != household);
    }
}

/// Result of calling [`record_trouble`].
#[derive(Debug, Clone, Copy, Default)]
pub struct RecordOutcome {
    pub id: Option<i64>,
    pub wrote_trail: bool,
    pub written_bytes: u64,
    pub dropped: bool,
}

/// Identifies the file on disk so we detect when `diary.db` is deleted or replaced at runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileIdentity {
    dev: u64,
    ino: u64,
}

impl FileIdentity {
    pub fn of(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        Some(Self {
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }
}

/// Summary row for one 10-minute request or outward bucket.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BucketRow {
    pub bucket_ms: i64,
    pub key: String,
    pub count: u64,
    pub fail_by_key: BTreeMap<String, u64>,
    pub p50_ms: u64,
    pub p95_ms: u64,
    pub max_ms: u64,
}

#[derive(Debug, Clone)]
pub struct SlowRequestRow {
    pub at_ms: i64,
    pub route: String,
    pub household: Option<String>,
    pub device_id: Option<String>,
    pub status: u16,
    pub ms: u64,
    pub error_key: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LifecycleRow {
    pub at_ms: i64,
    pub kind: String,
    pub version: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PlayStartInput {
    pub play_id: String,
    pub household: String,
    pub profile_id: String,
    pub profile_name: Option<String>,
    pub device_id: String,
    pub device_name: String,
    pub title_id: String,
    pub title_name: Option<String>,
    pub title_kind: Option<String>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub started_from: Option<String>,
    pub started_at: i64,
}

/// Aggregated overview returned for `couch admin diary --hours N`.
#[derive(Debug, Default)]
pub struct DiaryOverview {
    pub plays_total: u64,
    pub plays_finished: u64,
    pub plays_left: u64,
    pub plays_failed: u64,
    pub plays_lost: u64,
    pub plays_active: u64,
    pub first_pic_p50_ms: Option<u64>,
    pub first_pic_max_ms: Option<u64>,
    pub stalled_plays: u64,
    pub stall_count_total: u64,
    pub stall_ms_total: u64,
    pub requests_total: u64,
    pub requests_failed: u64,
    pub route_stats: Vec<RouteAggregate>,
    pub slow_requests: Vec<SlowRequestRow>,
    pub outward_stats: Vec<RouteAggregate>,
    pub outages: Vec<LifecycleRow>,
    pub lifecycle: Vec<LifecycleRow>,
    pub dropped_total: u64,
    pub open_troubles: Vec<TroubleRecord>,
}

#[derive(Debug, Clone)]
pub struct RouteAggregate {
    pub key: String,
    pub count: u64,
    pub fail_by_key: BTreeMap<String, u64>,
    pub p50_ms: u64,
    pub p95_ms: u64,
    pub max_ms: u64,
}

pub type OpenedDiary = (Connection, Option<FileIdentity>);
pub type LoadedDevice = (TroubleDevice, AppInfo, Option<i64>);
type ExistingBucket = (String, i64, String, i64, i64, i64);
type ExistingTrouble = (i64, String, i64, String);
type ClosedTrouble = (i64, i64, String, String);
type TroubleOwner = (Option<String>, Option<String>, String);
type AggEntry = (u64, BTreeMap<String, u64>, u64, u64, u64);

/// Opens `diary.db` with mode 600, incremental auto-vacuum, WAL, secure delete, and schema migrations.
pub fn open_diary_db(path: &Path, busy_ms: u32) -> StoreResult<OpenedDiary> {
    let mut connection = Connection::open(path)?;
    set_private_mode(path);
    connection.pragma_update(None, "busy_timeout", busy_ms)?;
    connection.pragma_update(None, "foreign_keys", true)?;
    connection.pragma_update(None, "secure_delete", "ON")?;
    let user_ver: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if user_ver == 0 {
        // 2 = INCREMENTAL; must be set before the first schema write initializes page 1.
        connection.pragma_update(None, "auto_vacuum", 2_i64)?;
    }
    connection.pragma_update(None, "journal_mode", "WAL")?;
    connection.pragma_update(None, "synchronous", "NORMAL")?;
    set_sidecar_modes(path);

    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let done: u32 = transaction.pragma_query_value(None, "user_version", |row| row.get(0))?;
    for (version, step) in (1_u32..).zip(STEPS) {
        if version > done {
            transaction.execute_batch(step)?;
            transaction.pragma_update(None, "user_version", version)?;
        }
    }
    transaction.commit()?;
    set_private_mode(path);
    set_sidecar_modes(path);
    Ok((connection, FileIdentity::of(path)))
}

fn set_private_mode(path: &Path) {
    drop(fs::set_permissions(path, Permissions::from_mode(0o600)));
}

pub fn set_sidecar_modes(path: &Path) {
    for suffix in ["-wal", "-shm"] {
        let mut side = path.as_os_str().to_owned();
        side.push(suffix);
        let side_path = Path::new(&side);
        if side_path.exists() {
            set_private_mode(side_path);
        }
    }
}

pub fn max_trouble_id(conn: &Connection) -> StoreResult<i64> {
    let max_id: i64 = conn.query_row("SELECT coalesce(max(id), 0) FROM trouble", [], |row| {
        row.get(0)
    })?;
    Ok(max_id)
}

pub fn record_start(
    txn: &Transaction<'_>,
    run_id: &str,
    version: &str,
    at_ms: i64,
    id_counter: &AtomicI64,
) -> StoreResult<()> {
    let previous: Option<String> = txn
        .query_row(
            "SELECT val FROM meta WHERE name = 'active_run'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(prev) = previous {
        // Any plays left active in the crashed run are now lost.
        expire_lost_plays(txn, at_ms.saturating_add(1), at_ms, version, id_counter)?;
        let message = format!("service started after an unclean stop (previous run {prev})");
        record_trouble(
            txn,
            &NewTrouble {
                preallocated_id: None,
                kind: TroubleKind::Restart,
                build: version.to_owned(),
                message,
                stack: None,
                screen: None,
                words: None,
                at_ms,
                device: None,
                play: None,
                service_events: Vec::new(),
                attach_trail: true,
            },
            id_counter,
            None,
        )?;
    }
    txn.execute(
        "INSERT OR REPLACE INTO meta (name, val) VALUES ('active_run', ?1)",
        [run_id],
    )?;
    txn.execute(
        "INSERT INTO lifecycle (at_ms, kind, version, detail) VALUES (?1, 'start', ?2, NULL)",
        params![at_ms, version],
    )?;
    Ok(())
}

pub fn record_stop(txn: &Transaction<'_>, version: &str, at_ms: i64) -> StoreResult<()> {
    txn.execute("DELETE FROM meta WHERE name = 'active_run'", [])?;
    txn.execute(
        "INSERT INTO lifecycle (at_ms, kind, version, detail) VALUES (?1, 'stop', ?2, NULL)",
        params![at_ms, version],
    )?;
    Ok(())
}

pub fn record_lifecycle(
    txn: &Transaction<'_>,
    kind: &str,
    version: &str,
    detail: Option<&str>,
    at_ms: i64,
) -> StoreResult<()> {
    txn.execute(
        "INSERT INTO lifecycle (at_ms, kind, version, detail) VALUES (?1, ?2, ?3, ?4)",
        params![at_ms, kind, version, detail],
    )?;
    Ok(())
}

pub fn add_dropped(txn: &Transaction<'_>, delta: u64) -> StoreResult<()> {
    if delta == 0 {
        return Ok(());
    }
    let current: u64 = txn
        .query_row("SELECT val FROM meta WHERE name = 'dropped'", [], |row| {
            row.get::<_, String>(0)
        })
        .optional()?
        .and_then(|text| text.parse().ok())
        .unwrap_or(0);
    let next = current.saturating_add(delta).to_string();
    txn.execute(
        "INSERT OR REPLACE INTO meta (name, val) VALUES ('dropped', ?1)",
        [&next],
    )?;
    Ok(())
}

pub fn upsert_request_bucket(
    txn: &Transaction<'_>,
    row: &BucketRow,
    run_id: &str,
) -> StoreResult<()> {
    upsert_bucket(txn, "request_bucket", "route", row, run_id)
}

pub fn upsert_outward_bucket(
    txn: &Transaction<'_>,
    row: &BucketRow,
    run_id: &str,
) -> StoreResult<()> {
    upsert_bucket(txn, "outward_bucket", "kind", row, run_id)
}

fn upsert_bucket(
    txn: &Transaction<'_>,
    table: &str,
    key_col: &str,
    row: &BucketRow,
    run_id: &str,
) -> StoreResult<()> {
    let select_sql = format!(
        "SELECT run_id, count, fail_json, p50_ms, p95_ms, max_ms FROM {table} WHERE bucket_ms = ?1 AND {key_col} = ?2"
    );
    let existing: Option<ExistingBucket> = txn
        .prepare_cached(&select_sql)?
        .query_row(params![row.bucket_ms, row.key], |rec| {
            Ok((
                rec.get(0)?,
                rec.get(1)?,
                rec.get(2)?,
                rec.get(3)?,
                rec.get(4)?,
                rec.get(5)?,
            ))
        })
        .optional()?;

    let (count, fail_map, p50, p95, max_ms) = match existing {
        Some((prev_run, prev_count, prev_fail_json, prev_p50, prev_p95, prev_max))
            if prev_run != run_id =>
        {
            let mut merged: BTreeMap<String, u64> = serde_json::from_str(&prev_fail_json)
                .ok()
                .unwrap_or_default();
            for (key, val) in &row.fail_by_key {
                *merged.entry(key.clone()).or_insert(0) += *val;
            }
            let prev_c = u64::try_from(prev_count.max(0)).unwrap_or(0);
            let total = prev_c.saturating_add(row.count);
            let prev_p50_u = u64::try_from(prev_p50.max(0)).unwrap_or(0);
            let prev_p95_u = u64::try_from(prev_p95.max(0)).unwrap_or(0);
            let prev_max_u = u64::try_from(prev_max.max(0)).unwrap_or(0);
            let weighted = prev_p50_u
                .saturating_mul(prev_c)
                .saturating_add(row.p50_ms.saturating_mul(row.count));
            let merged_p50 = weighted.checked_div(total).unwrap_or(row.p50_ms);
            (
                total,
                merged,
                merged_p50,
                prev_p95_u.max(row.p95_ms),
                prev_max_u.max(row.max_ms),
            )
        }
        _ => (
            row.count,
            row.fail_by_key.clone(),
            row.p50_ms,
            row.p95_ms,
            row.max_ms,
        ),
    };

    let fail_json = serde_json::to_string(&fail_map)?;
    let upsert_sql = format!(
        "INSERT OR REPLACE INTO {table} (bucket_ms, {key_col}, run_id, count, fail_json, p50_ms, p95_ms, max_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"
    );
    txn.prepare_cached(&upsert_sql)?.execute(params![
        row.bucket_ms,
        row.key,
        run_id,
        u64_to_i64(count),
        fail_json,
        u64_to_i64(p50),
        u64_to_i64(p95),
        u64_to_i64(max_ms),
    ])?;
    Ok(())
}

pub fn insert_slow_request(txn: &Transaction<'_>, row: &SlowRequestRow) -> StoreResult<()> {
    txn.prepare_cached(
        "INSERT INTO slow_request (at_ms, route, household, device_id, status, ms, error_key)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?
    .execute(params![
        row.at_ms,
        row.route,
        row.household,
        row.device_id,
        i64::from(row.status),
        u64_to_i64(row.ms),
        row.error_key,
    ])?;
    Ok(())
}

pub fn upsert_device_info(
    txn: &Transaction<'_>,
    household: &str,
    device_id: &str,
    device_name: &str,
    app: Option<&AppInfo>,
    clock_skew_ms: Option<i64>,
    at_ms: i64,
) -> StoreResult<()> {
    txn.prepare_cached(
        "INSERT INTO device_info
           (device_id, household, device_name, build, view, player, system, model, browser, screen, motion, clock_skew_ms, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT (device_id) DO UPDATE SET
           household = excluded.household,
           device_name = excluded.device_name,
           build = coalesce(excluded.build, device_info.build),
           view = coalesce(excluded.view, device_info.view),
           player = coalesce(excluded.player, device_info.player),
           system = coalesce(excluded.system, device_info.system),
           model = coalesce(excluded.model, device_info.model),
           browser = coalesce(excluded.browser, device_info.browser),
           screen = coalesce(excluded.screen, device_info.screen),
           motion = coalesce(excluded.motion, device_info.motion),
           clock_skew_ms = coalesce(excluded.clock_skew_ms, device_info.clock_skew_ms),
           updated_at = excluded.updated_at",
    )?
    .execute(params![
        device_id,
        household,
        device_name,
        app.and_then(|info| info.build.as_deref()),
        app.and_then(|info| info.view.as_deref()),
        app.and_then(|info| info.player.as_deref()),
        app.and_then(|info| info.system.as_deref()),
        app.and_then(|info| info.model.as_deref()),
        app.and_then(|info| info.browser.as_deref()),
        app.and_then(|info| info.screen.as_deref()),
        app.and_then(|info| info.motion.as_deref()),
        clock_skew_ms,
        at_ms,
    ])?;
    Ok(())
}

pub fn load_device_info(
    conn: &Connection,
    household: &str,
    device_id: &str,
) -> StoreResult<Option<LoadedDevice>> {
    let found = conn
        .prepare_cached(
            "SELECT household, device_name, build, view, player, system, model, browser, screen, motion, clock_skew_ms
             FROM device_info WHERE household = ?1 AND device_id = ?2",
        )?
        .query_row([household, device_id], |row| {
            let household: String = row.get(0)?;
            let device_name: String = row.get(1)?;
            let build: Option<String> = row.get(2)?;
            let view: Option<String> = row.get(3)?;
            let player: Option<String> = row.get(4)?;
            let system: Option<String> = row.get(5)?;
            let model: Option<String> = row.get(6)?;
            let browser: Option<String> = row.get(7)?;
            let screen: Option<String> = row.get(8)?;
            let motion: Option<String> = row.get(9)?;
            let skew: Option<i64> = row.get(10)?;
            let app = AppInfo {
                build: build.clone(),
                view: view.clone(),
                player: player.clone(),
                system: system.clone(),
                model: model.clone(),
                browser: browser.clone(),
                screen,
                motion,
            };
            let dev = TroubleDevice {
                household,
                device_id: device_id.to_owned(),
                device_name,
                profile_id: None,
                profile_name: None,
                view,
                player,
                system,
                model,
                browser,
                build,
            };
            Ok((dev, app, skew))
        })
        .optional()?;
    Ok(found)
}

pub fn insert_app_entry(
    txn: &Transaction<'_>,
    household: &str,
    device_id: &str,
    received_at: i64,
    entry: &CleanEntry,
) -> StoreResult<Option<u64>> {
    let body_json = serde_json::to_string(&entry.body)?;
    let bytes = u64::try_from(body_json.len().saturating_add(64)).unwrap_or(u64::MAX);
    let inserted = txn
        .prepare_cached(
            "INSERT OR IGNORE INTO app_entry (household, device_id, received_at, client_at, skew_ms, kind, body_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?
        .execute(params![
            household,
            device_id,
            received_at,
            entry.client_at,
            entry.skew_ms,
            entry.body.kind_name(),
            body_json,
        ])?;
    Ok((inserted > 0).then_some(bytes))
}

pub fn insert_look_ahead(
    txn: &Transaction<'_>,
    at_ms: i64,
    household: &str,
    title_id: &str,
    season: Option<u32>,
    episode: Option<u32>,
    outcome: &str,
    ms: u64,
    versions: u32,
) -> StoreResult<()> {
    txn.prepare_cached(
        "INSERT INTO look_ahead (at_ms, household, title_id, season, episode, outcome, ms, versions)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?
    .execute(params![
        at_ms,
        household,
        title_id,
        i64::from(season.unwrap_or(0)),
        i64::from(episode.unwrap_or(0)),
        outcome,
        u64_to_i64(ms),
        i64::from(versions),
    ])?;
    Ok(())
}

pub fn play_start(txn: &Transaction<'_>, input: &PlayStartInput) -> StoreResult<()> {
    let player: Option<String> = txn
        .prepare_cached("SELECT player FROM device_info WHERE household = ?1 AND device_id = ?2")?
        .query_row([&input.household, &input.device_id], |row| row.get(0))
        .optional()?
        .flatten();
    let started_from = match &input.started_from {
        Some(from) => Some(from.clone()),
        None => infer_started_from(txn, &input.household, &input.device_id, input.started_at)?,
    };
    txn.prepare_cached(
        "INSERT INTO play (
           play_id, household, profile_id, profile_name, device_id, device_name, player,
           title_id, title_name, title_kind, season, episode, started_from,
           started_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?14)
         ON CONFLICT (play_id) DO UPDATE SET
           household = excluded.household,
           profile_id = excluded.profile_id,
           profile_name = coalesce(excluded.profile_name, play.profile_name),
           device_id = excluded.device_id,
           device_name = excluded.device_name,
           player = coalesce(play.player, excluded.player),
           title_id = excluded.title_id,
           title_name = coalesce(excluded.title_name, play.title_name),
           title_kind = coalesce(excluded.title_kind, play.title_kind),
           season = coalesce(excluded.season, play.season),
           episode = coalesce(excluded.episode, play.episode),
           started_from = coalesce(play.started_from, excluded.started_from),
           updated_at = excluded.updated_at
         WHERE play.household = excluded.household",
    )?
    .execute(params![
        input.play_id,
        input.household,
        input.profile_id,
        input.profile_name,
        input.device_id,
        input.device_name,
        player,
        input.title_id,
        input.title_name,
        input.title_kind,
        input.season.map(i64::from),
        input.episode.map(i64::from),
        started_from,
        input.started_at,
    ])?;
    Ok(())
}

fn infer_started_from(
    txn: &Transaction<'_>,
    household: &str,
    device_id: &str,
    started_at: i64,
) -> StoreResult<Option<String>> {
    let cutoff = started_at.saturating_sub(120_000);
    let body: Option<String> = txn
        .prepare_cached(
            "SELECT body_json FROM app_entry
             WHERE household = ?1 AND device_id = ?2 AND kind = 'step' AND received_at >= ?3
             ORDER BY id DESC LIMIT 1",
        )?
        .query_row(params![household, device_id, cutoff], |row| row.get(0))
        .optional()?;
    let Some(body) = body else {
        return Ok(None);
    };
    let Ok(EntryBody::Step { screen, what, .. }) = serde_json::from_str::<EntryBody>(&body) else {
        return Ok(None);
    };
    Ok(screen.or(what))
}

pub fn play_file_selected(
    txn: &Transaction<'_>,
    play_id: &str,
    meta: &PlayFileMeta,
    audio_lang: Option<&str>,
    subtitle_lang: Option<&str>,
    is_switch: bool,
    at_ms: i64,
) -> StoreResult<()> {
    let tried_expr = if is_switch {
        "files_tried + 1"
    } else {
        "max(files_tried, 1)"
    };
    let sql = format!(
        "UPDATE play SET
           quality = coalesce(?2, quality),
           container = coalesce(?3, container),
           video_codec = coalesce(?4, video_codec),
           audio_codec = coalesce(?5, audio_codec),
           is_hdr = coalesce(?6, is_hdr),
           size_bytes = coalesce(?7, size_bytes),
           release = coalesce(?8, release),
           is_instant = coalesce(?9, is_instant),
           audio_lang = coalesce(?10, audio_lang),
           subtitle_lang = coalesce(?11, subtitle_lang),
           duration_ms = coalesce(?12, duration_ms),
           files_tried = {tried_expr},
           updated_at = ?13
         WHERE play_id = ?1"
    );
    txn.prepare_cached(&sql)?.execute(params![
        play_id,
        meta.quality,
        meta.container,
        meta.video_codec,
        meta.audio_codec,
        meta.is_hdr.map(i64::from),
        meta.size_bytes.map(u64_to_i64),
        meta.release,
        meta.is_instant.map(i64::from),
        audio_lang,
        subtitle_lang,
        meta.duration_ms.map(u64_to_i64),
        at_ms,
    ])?;
    Ok(())
}

pub fn play_file_rejected(
    txn: &Transaction<'_>,
    play_id: &str,
    rejected_meta: Option<&PlayFileMeta>,
    next_meta: Option<&PlayFileMeta>,
    audio_lang: Option<&str>,
    subtitle_lang: Option<&str>,
    at_ms: i64,
) -> StoreResult<()> {
    append_file_failure(txn, play_id, "rejected", rejected_meta, at_ms)?;
    if let Some(next) = next_meta {
        play_file_selected(txn, play_id, next, audio_lang, subtitle_lang, true, at_ms)?;
    }
    Ok(())
}

pub fn play_subtitle_fetched(
    txn: &Transaction<'_>,
    play_id: &str,
    lang: &str,
    at_ms: i64,
) -> StoreResult<()> {
    txn.prepare_cached("UPDATE play SET subtitle_lang = ?2, updated_at = ?3 WHERE play_id = ?1")?
        .execute(params![play_id, lang, at_ms])?;
    Ok(())
}

pub struct PlayDiaryEventInput<'input> {
    pub household: &'input str,
    pub device_id: &'input str,
    pub device_name: &'input str,
    pub play_id: &'input str,
    pub play_owned_by_household: bool,
    /// Id and name, when somebody watches Live TV.
    pub channel: Option<(&'input str, &'input str)>,
    pub event: PlayEventKind,
    pub ms: Option<u64>,
    pub code: Option<&'input str>,
    pub file_meta: Option<&'input PlayFileMeta>,
    pub from: Option<&'input str>,
    pub app_player: Option<&'input str>,
    pub service_events: &'input [ServiceEvent],
    pub version: &'input str,
    pub at_ms: i64,
    /// When it happened by our own clock: an app may send its entries minutes later.
    pub happened_ms: i64,
    pub attach_trail: bool,
}

pub fn play_search_failed(
    txn: &Transaction<'_>,
    play_id: &str,
    reason: &str,
    service_events: &[ServiceEvent],
    version: &str,
    at_ms: i64,
    id_counter: &AtomicI64,
) -> StoreResult<RecordOutcome> {
    txn.prepare_cached(
        "UPDATE play SET outcome = 'failed', fail_reason = ?2, updated_at = ?3 WHERE play_id = ?1",
    )?
    .execute(params![play_id, reason, at_ms])?;
    maybe_raise_play_failed(
        txn,
        play_id,
        service_events,
        version,
        at_ms,
        id_counter,
        true,
        None,
    )
}

pub fn play_report(
    txn: &Transaction<'_>,
    play_id: &str,
    event: ReportEvent,
    position_ms: u64,
    duration_ms: Option<u64>,
    service_events: &[ServiceEvent],
    version: &str,
    at_ms: i64,
    id_counter: &AtomicI64,
) -> StoreResult<RecordOutcome> {
    match event {
        ReportEvent::Start => {
            txn.prepare_cached(
                "UPDATE play SET
                   saw_start = 1,
                   position_ms = max(position_ms, ?2),
                   duration_ms = coalesce(?3, duration_ms),
                   outcome = CASE outcome WHEN 'lost' THEN 'playing' ELSE outcome END,
                   updated_at = ?4
                 WHERE play_id = ?1",
            )?
            .execute(params![
                play_id,
                u64_to_i64(position_ms),
                duration_ms.map(u64_to_i64),
                at_ms,
            ])?;
        }
        // Whoever comes back after a long pause was not lost.
        ReportEvent::Progress | ReportEvent::Pause => {
            txn.prepare_cached(
                "UPDATE play SET
                   position_ms = max(position_ms, ?2),
                   duration_ms = coalesce(?3, duration_ms),
                   outcome = CASE outcome WHEN 'lost' THEN 'playing' ELSE outcome END,
                   updated_at = ?4
                 WHERE play_id = ?1",
            )?
            .execute(params![
                play_id,
                u64_to_i64(position_ms),
                duration_ms.map(u64_to_i64),
                at_ms,
            ])?;
        }
        // The player gave up on every file.
        ReportEvent::Failed => {
            txn.prepare_cached(
                "UPDATE play SET
                   outcome = 'failed',
                   position_ms = max(position_ms, ?2),
                   duration_ms = coalesce(?3, duration_ms),
                   updated_at = ?4
                 WHERE play_id = ?1",
            )?
            .execute(params![
                play_id,
                u64_to_i64(position_ms),
                duration_ms.map(u64_to_i64),
                at_ms,
            ])?;
            return maybe_raise_play_failed(
                txn,
                play_id,
                service_events,
                version,
                at_ms,
                id_counter,
                true,
                None,
            );
        }
        ReportEvent::Stop => {
            txn.prepare_cached(
                "UPDATE play SET
                   position_ms = max(position_ms, ?2),
                   duration_ms = coalesce(?3, duration_ms),
                   updated_at = ?4
                 WHERE play_id = ?1",
            )?
            .execute(params![
                play_id,
                u64_to_i64(position_ms),
                duration_ms.map(u64_to_i64),
                at_ms,
            ])?;
            if let Some(play) = load_play(txn, play_id)? {
                let saw_start = play_saw_start(txn, play_id)?;
                let outcome = classify_end_outcome(
                    play.first_picture_ms.is_some(),
                    saw_start,
                    play.position_ms,
                    play.duration_ms,
                );
                txn.prepare_cached(
                    "UPDATE play SET outcome = ?2, updated_at = ?3 WHERE play_id = ?1",
                )?
                .execute(params![play_id, outcome, at_ms])?;
                if outcome == "failed" {
                    return maybe_raise_play_failed(
                        txn,
                        play_id,
                        service_events,
                        version,
                        at_ms,
                        id_counter,
                        true,
                        None,
                    );
                }
            }
        }
    }
    Ok(RecordOutcome::default())
}

pub fn play_cancelled(
    txn: &Transaction<'_>,
    play_id: &str,
    service_events: &[ServiceEvent],
    version: &str,
    at_ms: i64,
    id_counter: &AtomicI64,
) -> StoreResult<RecordOutcome> {
    let Some(play) = load_play(txn, play_id)? else {
        return Ok(RecordOutcome::default());
    };
    if play.outcome != "playing" {
        return Ok(RecordOutcome::default());
    }
    let saw_start = play_saw_start(txn, play_id)?;
    let outcome = if play.first_picture_ms.is_some() || saw_start || play.position_ms > 0 {
        classify_end_outcome(true, saw_start, play.position_ms, play.duration_ms)
    } else if play.files_tried > 0 {
        "failed"
    } else {
        "left"
    };
    txn.prepare_cached("UPDATE play SET outcome = ?2, updated_at = ?3 WHERE play_id = ?1")?
        .execute(params![play_id, outcome, at_ms])?;
    if outcome == "failed" {
        return maybe_raise_play_failed(
            txn,
            play_id,
            service_events,
            version,
            at_ms,
            id_counter,
            true,
            None,
        );
    }
    Ok(RecordOutcome::default())
}

pub fn play_diary_event(
    txn: &Transaction<'_>,
    input: &PlayDiaryEventInput<'_>,
    id_counter: &AtomicI64,
    quota: Option<&mut TroubleQuota>,
) -> StoreResult<RecordOutcome> {
    if !is_valid_play_id(input.play_id) {
        return Ok(RecordOutcome::default());
    }
    let existing_owner: Option<String> = txn
        .prepare_cached("SELECT household FROM play WHERE play_id = ?1")?
        .query_row([input.play_id], |row| row.get(0))
        .optional()?;
    match existing_owner.as_deref() {
        Some(owner) if owner != input.household => {
            // Another household owns this play_id: refuse all mutations.
            return Ok(RecordOutcome::default());
        }
        None if !input.play_owned_by_household => {
            // Unknown or unowned play_id: never invent synthetic play rows from untrusted input.
            return Ok(RecordOutcome::default());
        }
        None => {
            // Active play owned by this household (e.g. diary.db recreated mid-play) or live channel.
            let (title_id, title_name) = input.channel.unzip();
            txn.prepare_cached(
                "INSERT INTO play (
                   play_id, household, profile_id, device_id, device_name, player,
                   title_id, title_name, title_kind, started_from, started_at, updated_at
                 ) VALUES (?1, ?2, ?2, ?3, ?4, ?5, coalesce(?8, 'unknown'), ?9, ?10, ?6, ?7, ?7)",
            )?
            .execute(params![
                input.play_id,
                input.household,
                input.device_id,
                input.device_name,
                input.app_player,
                input.from,
                input.at_ms,
                title_id,
                title_name,
                input.channel.map(|_| "live"),
            ])?;
        }
        Some(_) => {
            if input.app_player.is_some() || input.from.is_some() {
                txn.prepare_cached(
                    "UPDATE play SET
                       player = coalesce(?3, player),
                       started_from = coalesce(started_from, ?4),
                       updated_at = ?5
                     WHERE play_id = ?1 AND household = ?2",
                )?
                .execute(params![
                    input.play_id,
                    input.household,
                    input.app_player,
                    input.from,
                    input.at_ms
                ])?;
            }
        }
    }

    match input.event {
        PlayEventKind::FirstPicture => {
            let Some(started_at): Option<i64> = txn
                .prepare_cached(
                    "SELECT started_at FROM play WHERE play_id = ?1 AND household = ?2",
                )?
                .query_row([input.play_id, input.household], |row| row.get(0))
                .optional()?
            else {
                return Ok(RecordOutcome::default());
            };
            let first_ms = input.ms.unwrap_or_else(|| {
                u64::try_from(input.at_ms.saturating_sub(started_at).max(0)).unwrap_or(0)
            });
            txn.prepare_cached(
                "UPDATE play SET
                   first_picture_ms = coalesce(first_picture_ms, ?3),
                   saw_start = 1,
                   files_tried = max(files_tried, 1),
                   updated_at = ?4
                 WHERE play_id = ?1 AND household = ?2",
            )?
            .execute(params![
                input.play_id,
                input.household,
                u64_to_i64(first_ms),
                input.at_ms
            ])?;
        }
        PlayEventKind::Stall => {
            if let Some(dur) = input.ms {
                txn.prepare_cached(
                    "UPDATE play SET
                       stall_count = stall_count + 1,
                       stall_ms = stall_ms + ?3,
                       stall_open_at = NULL,
                       updated_at = ?4
                     WHERE play_id = ?1 AND household = ?2",
                )?
                .execute(params![
                    input.play_id,
                    input.household,
                    u64_to_i64(dur),
                    input.at_ms
                ])?;
            } else {
                txn.prepare_cached(
                    "UPDATE play SET
                       stall_count = stall_count + 1,
                       stall_open_at = ?3,
                       updated_at = ?3
                     WHERE play_id = ?1 AND household = ?2",
                )?
                .execute(params![input.play_id, input.household, input.at_ms])?;
            }
            return maybe_raise_play_stalls(
                txn,
                input.play_id,
                input.household,
                input.service_events,
                input.version,
                input.at_ms,
                id_counter,
                input.attach_trail,
                quota,
            );
        }
        PlayEventKind::Resumed => {
            let open_at: Option<i64> = txn
                .prepare_cached(
                    "SELECT stall_open_at FROM play WHERE play_id = ?1 AND household = ?2",
                )?
                .query_row([input.play_id, input.household], |row| row.get(0))
                .optional()?
                .flatten();
            let added = input.ms.or_else(|| {
                open_at.map(|start| {
                    u64::try_from(input.at_ms.saturating_sub(start).clamp(0, 600_000)).unwrap_or(0)
                })
            });
            txn.prepare_cached(
                "UPDATE play SET
                   stall_ms = stall_ms + ?3,
                   stall_open_at = NULL,
                   updated_at = ?4
                 WHERE play_id = ?1 AND household = ?2",
            )?
            .execute(params![
                input.play_id,
                input.household,
                u64_to_i64(added.unwrap_or(0)),
                input.at_ms
            ])?;
            return maybe_raise_play_stalls(
                txn,
                input.play_id,
                input.household,
                input.service_events,
                input.version,
                input.at_ms,
                id_counter,
                input.attach_trail,
                quota,
            );
        }
        PlayEventKind::FileFailed => {
            let reason = input.code.unwrap_or("failed");
            append_file_failure_for(
                txn,
                input.play_id,
                Some(input.household),
                reason,
                input.file_meta,
                input.at_ms,
            )?;
        }
        PlayEventKind::Ended => {
            if let Some(play) = load_play_for(txn, input.play_id, input.household)? {
                let saw_start = play_saw_start(txn, input.play_id)?;
                let ended_ms = input
                    .happened_ms
                    .clamp(play.started_at, input.at_ms.max(play.started_at));
                let outcome = outcome_of_ended(
                    &play,
                    saw_start,
                    EndedBy::of(input.code),
                    ended_ms.saturating_sub(play.started_at),
                );
                let reason = input.code.filter(|text| {
                    !text.is_empty() && outcome == "failed" && play.outcome != "failed"
                });
                txn.prepare_cached(
                    "UPDATE play SET
                       outcome = ?3,
                       fail_reason = coalesce(?4, fail_reason),
                       stall_open_at = NULL,
                       updated_at = ?5
                     WHERE play_id = ?1 AND household = ?2",
                )?
                .execute(params![
                    input.play_id,
                    input.household,
                    outcome,
                    reason,
                    ended_ms
                ])?;
                if outcome == "failed" && play.first_picture_ms.is_none() {
                    return maybe_raise_play_failed(
                        txn,
                        input.play_id,
                        input.service_events,
                        input.version,
                        input.at_ms,
                        id_counter,
                        input.attach_trail,
                        quota,
                    );
                }
            }
        }
    }
    Ok(RecordOutcome::default())
}

fn append_file_failure(
    txn: &Transaction<'_>,
    play_id: &str,
    reason: &str,
    meta: Option<&PlayFileMeta>,
    at_ms: i64,
) -> StoreResult<()> {
    append_file_failure_for(txn, play_id, None, reason, meta, at_ms)
}

fn append_file_failure_for(
    txn: &Transaction<'_>,
    play_id: &str,
    household: Option<&str>,
    reason: &str,
    meta: Option<&PlayFileMeta>,
    at_ms: i64,
) -> StoreResult<()> {
    let found: Option<(i64, String)> = match household {
        Some(owner) => txn
            .prepare_cached(
                "SELECT files_tried, file_failures_json FROM play WHERE play_id = ?1 AND household = ?2",
            )?
            .query_row([play_id, owner], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?,
        None => txn
            .prepare_cached("SELECT files_tried, file_failures_json FROM play WHERE play_id = ?1")?
            .query_row([play_id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?,
    };
    let Some((tried, raw_json)) = found else {
        return Ok(());
    };
    let mut failures: Vec<FileFailure> = serde_json::from_str(&raw_json).ok().unwrap_or_default();
    if reason == "rejected"
        && failures.last().is_some_and(|prev| {
            prev.reason != "rejected" && at_ms.saturating_sub(prev.at_ms) <= 5_000
        })
    {
        return Ok(());
    }
    if failures.len() < 32 {
        failures.push(FileFailure {
            at_ms,
            reason: truncate_chars(reason, 120),
            quality: meta.and_then(|info| info.quality.clone()),
            container: meta.and_then(|info| info.container.clone()),
            video_codec: meta.and_then(|info| info.video_codec.clone()),
            audio_codec: meta.and_then(|info| info.audio_codec.clone()),
            is_hdr: meta.and_then(|info| info.is_hdr),
            release: meta.and_then(|info| info.release.clone()),
            is_instant: meta.and_then(|info| info.is_instant),
        });
    }
    let next_tried = tried.max(i64::try_from(failures.len()).unwrap_or(tried));
    let json = serde_json::to_string(&failures)?;
    match household {
        Some(owner) => {
            txn.prepare_cached(
                "UPDATE play SET files_tried = ?3, file_failures_json = ?4, updated_at = ?5 WHERE play_id = ?1 AND household = ?2",
            )?
            .execute(params![play_id, owner, next_tried, json, at_ms])?;
        }
        None => {
            txn.prepare_cached(
                "UPDATE play SET files_tried = ?2, file_failures_json = ?3, updated_at = ?4 WHERE play_id = ?1",
            )?
            .execute(params![play_id, next_tried, json, at_ms])?;
        }
    }
    Ok(())
}

/// Who or what ended a play, as the app says it in `code`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EndedBy {
    /// The film came to its end (`eof`).
    Film,
    /// Somebody went back (`back`), also while the file was still being fetched (`fetching_back`).
    Viewer,
    /// The app gave up: any other word.
    Trouble,
    /// The app does not say.
    Unknown,
}

impl EndedBy {
    fn of(code: Option<&str>) -> Self {
        match code {
            None | Some("") => Self::Unknown,
            Some("eof") => Self::Film,
            Some("back" | "fetching_back") => Self::Viewer,
            Some(_) => Self::Trouble,
        }
    }
}

/// How a play ended: stopping a film that plays is no failure, waiting in vain is.
fn outcome_of_ended(
    play: &PlayRecord,
    saw_start: bool,
    ended_by: EndedBy,
    waited_ms: i64,
) -> &'static str {
    let saw_picture = play.first_picture_ms.is_some() || saw_start || play.position_ms > 0;
    match ended_by {
        EndedBy::Film if saw_picture => "finished",
        EndedBy::Trouble => "failed",
        // Who goes back after "we cannot find this film" still did not see it.
        EndedBy::Viewer | EndedBy::Unknown if play.outcome == "failed" => "failed",
        EndedBy::Viewer
            if !saw_picture && play.file_failures.is_empty() && waited_ms < PATIENCE_MS =>
        {
            "left"
        }
        _ => classify_end_outcome(
            play.first_picture_ms.is_some(),
            saw_start,
            play.position_ms,
            play.duration_ms,
        ),
    }
}

fn classify_end_outcome(
    had_first_picture: bool,
    saw_start: bool,
    position_ms: u64,
    duration_ms: Option<u64>,
) -> &'static str {
    if !had_first_picture && !saw_start && position_ms == 0 {
        return "failed";
    }
    if let Some(dur) = duration_ms
        && dur > 0
        && position_ms.saturating_mul(100) >= dur.saturating_mul(90)
    {
        return "finished";
    }
    if had_first_picture || saw_start || position_ms > 0 {
        "left"
    } else {
        "failed"
    }
}

fn play_saw_start(txn: &Transaction<'_>, play_id: &str) -> StoreResult<bool> {
    let flag: i64 = txn
        .prepare_cached("SELECT saw_start FROM play WHERE play_id = ?1")?
        .query_row([play_id], |row| row.get(0))
        .optional()?
        .unwrap_or(0);
    Ok(flag != 0)
}

pub fn expire_lost_plays(
    txn: &Transaction<'_>,
    cutoff_ms: i64,
    at_ms: i64,
    version: &str,
    id_counter: &AtomicI64,
) -> StoreResult<()> {
    let lost_ids: Vec<String> = {
        let mut stmt = txn.prepare_cached(
            "SELECT play_id FROM play WHERE outcome = 'playing' AND updated_at < ?1",
        )?;
        let rows = stmt.query_map([cutoff_ms], |row| row.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    for play_id in lost_ids {
        txn.prepare_cached(
            "UPDATE play SET outcome = 'lost', stall_open_at = NULL, updated_at = ?2 WHERE play_id = ?1",
        )?
        .execute(params![play_id, at_ms])?;
        if let Some(play) = load_play(txn, &play_id)?
            && play.first_picture_ms.is_none()
            && play.position_ms == 0
            && !play_saw_start(txn, &play_id)?
        {
            maybe_raise_play_failed(txn, &play_id, &[], version, at_ms, id_counter, true, None)?;
        }
    }
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper threading play trouble metadata and quota"
)]
fn maybe_raise_play_failed(
    txn: &Transaction<'_>,
    play_id: &str,
    service_events: &[ServiceEvent],
    version: &str,
    at_ms: i64,
    id_counter: &AtomicI64,
    attach_trail: bool,
    quota: Option<&mut TroubleQuota>,
) -> StoreResult<RecordOutcome> {
    let sent: i64 = txn
        .prepare_cached("SELECT fail_trouble_sent FROM play WHERE play_id = ?1")?
        .query_row([play_id], |row| row.get(0))
        .optional()?
        .unwrap_or(1);
    if sent != 0 {
        return Ok(RecordOutcome::default());
    }
    txn.prepare_cached("UPDATE play SET fail_trouble_sent = 1 WHERE play_id = ?1")?
        .execute([play_id])?;
    let Some(play) = load_play(txn, play_id)? else {
        return Ok(RecordOutcome::default());
    };
    let dev = device_for_play(txn, &play)?;
    let build = dev.build.clone().unwrap_or_else(|| version.to_owned());
    let reason = play
        .fail_reason
        .clone()
        .or_else(|| play.file_failures.last().map(|fail| fail.reason.clone()))
        .unwrap_or_else(|| "no_picture".to_owned());
    let message = format!(
        "play ended without first picture ({reason}, {} files tried)",
        play.files_tried
    );
    record_trouble(
        txn,
        &NewTrouble {
            preallocated_id: None,
            kind: TroubleKind::PlayFailed,
            build,
            message,
            stack: None,
            screen: Some("player".to_owned()),
            words: None,
            at_ms,
            device: Some(dev),
            play: Some(play),
            service_events: service_events.to_vec(),
            attach_trail,
        },
        id_counter,
        quota,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper threading stall trouble metadata and quota"
)]
fn maybe_raise_play_stalls(
    txn: &Transaction<'_>,
    play_id: &str,
    household: &str,
    service_events: &[ServiceEvent],
    version: &str,
    at_ms: i64,
    id_counter: &AtomicI64,
    attach_trail: bool,
    quota: Option<&mut TroubleQuota>,
) -> StoreResult<RecordOutcome> {
    let state: Option<(i64, i64, i64)> = txn
        .prepare_cached(
            "SELECT stall_count, stall_ms, stall_trouble_sent FROM play WHERE play_id = ?1 AND household = ?2",
        )?
        .query_row([play_id, household], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .optional()?;
    let Some((count, stall_ms, sent)) = state else {
        return Ok(RecordOutcome::default());
    };
    if sent != 0 || (count <= 3 && stall_ms <= 30_000) {
        return Ok(RecordOutcome::default());
    }
    txn.prepare_cached(
        "UPDATE play SET stall_trouble_sent = 1 WHERE play_id = ?1 AND household = ?2",
    )?
    .execute([play_id, household])?;
    let Some(play) = load_play_for(txn, play_id, household)? else {
        return Ok(RecordOutcome::default());
    };
    let dev = device_for_play(txn, &play)?;
    let build = dev.build.clone().unwrap_or_else(|| version.to_owned());
    let message = format!(
        "excessive stalls during playback ({} stalls, {}s)",
        play.stall_count,
        play.stall_ms / 1000
    );
    record_trouble(
        txn,
        &NewTrouble {
            preallocated_id: None,
            kind: TroubleKind::PlayStalls,
            build,
            message,
            stack: None,
            screen: Some("player".to_owned()),
            words: None,
            at_ms,
            device: Some(dev),
            play: Some(play),
            service_events: service_events.to_vec(),
            attach_trail,
        },
        id_counter,
        quota,
    )
}

fn device_for_play(txn: &Transaction<'_>, play: &PlayRecord) -> StoreResult<TroubleDevice> {
    let mut dev = load_device_info(txn, &play.household, &play.device_id)?
        .map(|(info, _, _)| info)
        .unwrap_or_else(|| TroubleDevice {
            household: play.household.clone(),
            device_id: play.device_id.clone(),
            device_name: play.device_name.clone(),
            ..TroubleDevice::default()
        });
    dev.profile_id = Some(play.profile_id.clone());
    dev.profile_name.clone_from(&play.profile_name);
    if dev.player.is_none() {
        dev.player.clone_from(&play.player);
    }
    Ok(dev)
}

/// Creates a new trouble, adds to an existing same-build trouble within the same household,
/// or reopens a closed trouble when it reappears in a newer build within the same household.
pub fn record_trouble(
    txn: &Transaction<'_>,
    input: &NewTrouble,
    id_counter: &AtomicI64,
    quota: Option<&mut TroubleQuota>,
) -> StoreResult<RecordOutcome> {
    let scope = input.device.as_ref().map(|dev| dev.household.as_str());
    // Two films that do not start are two troubles, or the owner only hears of the first one.
    let title = input
        .play
        .as_ref()
        .filter(|_| input.kind == TroubleKind::PlayFailed)
        .map(|play| play.title_id.as_str());
    let with_title = |key: String| match title {
        Some(title) => format!("{key}|{title}"),
        None => key,
    };
    let exact_fp = if input.kind == TroubleKind::Press {
        String::new()
    } else {
        with_title(fingerprint(
            scope,
            input.kind,
            &input.message,
            input.stack.as_deref(),
            &input.build,
        ))
    };
    let reopen_key = if input.kind == TroubleKind::Press {
        String::new()
    } else {
        with_title(base_key(
            scope,
            input.kind,
            &input.message,
            input.stack.as_deref(),
        ))
    };

    // 1. Non-press: look for an exact same-build match in the SAME household first.
    if input.kind != TroubleKind::Press {
        let existing: Option<ExistingTrouble> = txn
            .prepare_cached(
                "SELECT id, status, count, devices_json FROM trouble
                 WHERE fingerprint = ?1 AND household IS ?2
                 ORDER BY id DESC LIMIT 1",
            )?
            .query_row(params![exact_fp, scope], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .optional()?;
        if let Some((existing_id, status, prev_count, devices_json)) = existing {
            let next_count = prev_count.saturating_add(1);
            let devices = merge_devices(&devices_json, input.device.as_ref());
            let new_devices_json = serde_json::to_string(&devices)?;
            let mut wrote_trail = false;
            let mut written_bytes = u64::try_from(new_devices_json.len()).unwrap_or(0);
            if status == "open" {
                if input.attach_trail {
                    let trail = assemble_trail(txn, input)?;
                    let trail_json = serde_json::to_string(&trail)?;
                    let play_summary_json = input
                        .play
                        .as_ref()
                        .or(trail.last_play.as_ref())
                        .map(PlaySummary::from)
                        .map(|summary| serde_json::to_string(&summary))
                        .transpose()?;
                    written_bytes =
                        written_bytes.saturating_add(u64::try_from(trail_json.len()).unwrap_or(0));
                    wrote_trail = true;
                    txn.prepare_cached(
                        "UPDATE trouble SET
                           count = ?2,
                           last_at = max(last_at, ?3),
                           devices_json = ?4,
                           play_summary_json = coalesce(?5, play_summary_json),
                           trail_json = ?6
                         WHERE id = ?1",
                    )?
                    .execute(params![
                        existing_id,
                        next_count,
                        input.at_ms,
                        new_devices_json,
                        play_summary_json,
                        trail_json,
                    ])?;
                } else {
                    let play_summary_json = input
                        .play
                        .as_ref()
                        .map(PlaySummary::from)
                        .map(|summary| serde_json::to_string(&summary))
                        .transpose()?;
                    txn.prepare_cached(
                        "UPDATE trouble SET
                           count = ?2,
                           last_at = max(last_at, ?3),
                           devices_json = ?4,
                           play_summary_json = coalesce(?5, play_summary_json)
                         WHERE id = ?1",
                    )?
                    .execute(params![
                        existing_id,
                        next_count,
                        input.at_ms,
                        new_devices_json,
                        play_summary_json,
                    ])?;
                }
            } else {
                // Same old build after closing: count it, keep closed.
                txn.prepare_cached(
                    "UPDATE trouble SET count = ?2, last_at = max(last_at, ?3), devices_json = ?4 WHERE id = ?1",
                )?
                .execute(params![
                    existing_id,
                    next_count,
                    input.at_ms,
                    new_devices_json,
                ])?;
            }
            link_trouble_device(txn, existing_id, input.device.as_ref())?;
            return Ok(RecordOutcome {
                id: Some(existing_id),
                wrote_trail,
                written_bytes,
                dropped: false,
            });
        }

        // 2. Check if a closed trouble with the same base_key in the SAME household should reopen.
        let closed: Option<ClosedTrouble> = txn
            .prepare_cached(
                "SELECT id, count, closed_builds_json, devices_json FROM trouble
                 WHERE base_key = ?1 AND status = 'done' AND household IS ?2
                 ORDER BY id DESC LIMIT 1",
            )?
            .query_row(params![reopen_key, scope], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .optional()?;
        if let Some((closed_id, prev_count, closed_builds_json, devices_json)) = closed {
            let closed_builds: Vec<String> = serde_json::from_str(&closed_builds_json)
                .ok()
                .unwrap_or_default();
            let devices = merge_devices(&devices_json, input.device.as_ref());
            let new_devices_json = serde_json::to_string(&devices)?;
            let next_count = prev_count.saturating_add(1);
            if !input.build.is_empty() && !closed_builds.iter().any(|held| held == &input.build) {
                let (trail_json, play_summary_json, wrote_trail) = if input.attach_trail {
                    let trail = assemble_trail(txn, input)?;
                    let tjson = serde_json::to_string(&trail)?;
                    let psjson = input
                        .play
                        .as_ref()
                        .or(trail.last_play.as_ref())
                        .map(PlaySummary::from)
                        .map(|summary| serde_json::to_string(&summary))
                        .transpose()?;
                    (tjson, psjson, true)
                } else {
                    let psjson = input
                        .play
                        .as_ref()
                        .map(PlaySummary::from)
                        .map(|summary| serde_json::to_string(&summary))
                        .transpose()?;
                    ("{}".to_owned(), psjson, false)
                };
                let written_bytes = u64::try_from(
                    trail_json
                        .len()
                        .saturating_add(new_devices_json.len())
                        .saturating_add(input.message.len()),
                )
                .unwrap_or(0);
                txn.prepare_cached(
                    "UPDATE trouble SET
                       status = 'open',
                       fingerprint = ?2,
                       build = ?3,
                       message = ?4,
                       stack = coalesce(?5, stack),
                       screen = coalesce(?6, screen),
                       last_at = max(last_at, ?7),
                       count = ?8,
                       told_at = NULL,
                       told_count = 0,
                       done_at = NULL,
                       done_note = NULL,
                       household = coalesce(?9, household),
                       device_id = coalesce(?10, device_id),
                       devices_json = ?11,
                       play_summary_json = coalesce(?12, play_summary_json),
                       trail_json = ?13
                     WHERE id = ?1",
                )?
                .execute(params![
                    closed_id,
                    exact_fp,
                    input.build,
                    input.message,
                    input.stack,
                    input.screen,
                    input.at_ms,
                    next_count,
                    input.device.as_ref().map(|dev| dev.household.as_str()),
                    input.device.as_ref().map(|dev| dev.device_id.as_str()),
                    new_devices_json,
                    play_summary_json,
                    trail_json,
                ])?;
                link_trouble_device(txn, closed_id, input.device.as_ref())?;
                return Ok(RecordOutcome {
                    id: Some(closed_id),
                    wrote_trail,
                    written_bytes,
                    dropped: false,
                });
            }
            // Still an old closed build: count without reopening.
            txn.prepare_cached(
                "UPDATE trouble SET count = ?2, last_at = max(last_at, ?3), devices_json = ?4 WHERE id = ?1",
            )?
            .execute(params![
                closed_id,
                next_count,
                input.at_ms,
                new_devices_json,
            ])?;
            link_trouble_device(txn, closed_id, input.device.as_ref())?;
            return Ok(RecordOutcome {
                id: Some(closed_id),
                wrote_trail: false,
                written_bytes: u64::try_from(new_devices_json.len()).unwrap_or(0),
                dropped: false,
            });
        }
    }

    // 3. Enforce per-device hourly (10) and per-household daily (60) new trouble quotas.
    if let (Some(dev), Some(tracker)) = (&input.device, quota)
        && !tracker.check_and_record(
            txn,
            &dev.household,
            &dev.device_id,
            input.kind,
            input.at_ms,
        )?
    {
        return Ok(RecordOutcome {
            id: None,
            wrote_trail: false,
            written_bytes: 0,
            dropped: true,
        });
    }

    // 4. Create a brand-new trouble row.
    let db_max: i64 = txn.query_row("SELECT coalesce(max(id), 0) FROM trouble", [], |row| {
        row.get(0)
    })?;
    let pre_available = match input.preallocated_id {
        Some(pre) if pre > 0 => {
            let exists: Option<i64> = txn
                .prepare_cached("SELECT 1 FROM trouble WHERE id = ?1")?
                .query_row([pre], |row| row.get(0))
                .optional()?;
            exists.is_none().then_some(pre)
        }
        _ => None,
    };
    let id = if let Some(pre) = pre_available {
        id_counter.fetch_max(pre, Ordering::SeqCst);
        pre
    } else {
        let next = id_counter.fetch_add(1, Ordering::SeqCst) + 1;
        if next <= db_max {
            let bumped = db_max + 1;
            id_counter.fetch_max(bumped, Ordering::SeqCst);
            bumped
        } else {
            next
        }
    };
    let final_fp = if input.kind == TroubleKind::Press {
        format!("press:{id}")
    } else {
        exact_fp
    };
    let final_bk = if input.kind == TroubleKind::Press {
        format!("press:{id}")
    } else {
        reopen_key
    };
    let (trail_json, play_summary_json, wrote_trail) = if input.attach_trail {
        let trail = assemble_trail(txn, input)?;
        let tjson = serde_json::to_string(&trail)?;
        let psjson = input
            .play
            .as_ref()
            .or(trail.last_play.as_ref())
            .map(PlaySummary::from)
            .map(|summary| serde_json::to_string(&summary))
            .transpose()?;
        (tjson, psjson, true)
    } else {
        let psjson = input
            .play
            .as_ref()
            .map(PlaySummary::from)
            .map(|summary| serde_json::to_string(&summary))
            .transpose()?;
        ("{}".to_owned(), psjson, false)
    };
    let devices: Vec<TroubleDevice> = input.device.iter().cloned().collect();
    let devices_json = serde_json::to_string(&devices)?;
    let written_bytes = u64::try_from(
        trail_json
            .len()
            .saturating_add(devices_json.len())
            .saturating_add(input.message.len())
            .saturating_add(input.stack.as_ref().map_or(0, String::len))
            .saturating_add(128),
    )
    .unwrap_or(0);

    txn.prepare_cached(
        "INSERT INTO trouble (
           id, kind, status, fingerprint, base_key, build, closed_builds_json,
           message, stack, screen, words, first_at, last_at, count,
           told_at, told_count, done_at, done_note,
           household, device_id, devices_json, play_summary_json, trail_json
         ) VALUES (?1, ?2, 'open', ?3, ?4, ?5, '[]', ?6, ?7, ?8, ?9, ?10, ?10, 1,
                   NULL, 0, NULL, NULL, ?11, ?12, ?13, ?14, ?15)",
    )?
    .execute(params![
        id,
        input.kind.as_str(),
        final_fp,
        final_bk,
        input.build,
        input.message,
        input.stack,
        input.screen,
        input.words,
        input.at_ms,
        input.device.as_ref().map(|dev| dev.household.as_str()),
        input.device.as_ref().map(|dev| dev.device_id.as_str()),
        devices_json,
        play_summary_json,
        trail_json,
    ])?;
    link_trouble_device(txn, id, input.device.as_ref())?;
    Ok(RecordOutcome {
        id: Some(id),
        wrote_trail,
        written_bytes,
        dropped: false,
    })
}

fn link_trouble_device(
    txn: &Transaction<'_>,
    trouble_id: i64,
    device: Option<&TroubleDevice>,
) -> StoreResult<()> {
    if let Some(dev) = device {
        txn.prepare_cached(
            "INSERT OR IGNORE INTO trouble_link (trouble_id, household, device_id) VALUES (?1, ?2, ?3)",
        )?
        .execute(params![trouble_id, dev.household, dev.device_id])?;
    }
    Ok(())
}

fn merge_devices(existing_json: &str, added: Option<&TroubleDevice>) -> Vec<TroubleDevice> {
    let mut list: Vec<TroubleDevice> = serde_json::from_str(existing_json).ok().unwrap_or_default();
    let Some(dev) = added else {
        return list;
    };
    if let Some(held) = list.iter_mut().find(|item| {
        item.household == dev.household
            && item.device_id == dev.device_id
            && item.profile_id == dev.profile_id
    }) {
        *held = dev.clone();
    } else if list.len() < 40 {
        list.push(dev.clone());
    }
    list
}

fn assemble_trail(txn: &Transaction<'_>, input: &NewTrouble) -> StoreResult<TroubleTrail> {
    let Some(dev) = &input.device else {
        return Ok(TroubleTrail {
            app: None,
            clock_skew_ms: None,
            entries: Vec::new(),
            last_play: input.play.clone(),
            service_events: input.service_events.clone(),
        });
    };
    let (app, clock_skew_ms) = load_device_info(txn, &dev.household, &dev.device_id)?
        .map(|(_, info, skew)| (Some(info), skew))
        .unwrap_or((None, None));
    let mut entries: Vec<TrailEntry> = {
        let mut stmt = txn.prepare_cached(
            "SELECT received_at, client_at, skew_ms, kind, body_json
             FROM app_entry
             WHERE household = ?1 AND device_id = ?2
             ORDER BY id DESC
             LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            params![dev.household, dev.device_id, TRAIL_ENTRIES_MAX],
            |row| {
                let body_text: String = row.get(4)?;
                let body = serde_json::from_str::<Value>(&body_text).unwrap_or(Value::Null);
                Ok(TrailEntry {
                    received_at: row.get(0)?,
                    client_at: row.get(1)?,
                    skew_ms: row.get(2)?,
                    kind: row.get(3)?,
                    body,
                })
            },
        )?;
        rows.collect::<Result<_, _>>()?
    };
    entries.reverse();
    let last_play = match &input.play {
        Some(play) => Some(play.clone()),
        None => load_last_play_for_device(txn, &dev.household, &dev.device_id)?,
    };
    Ok(TroubleTrail {
        app,
        clock_skew_ms,
        entries,
        last_play,
        service_events: input.service_events.clone(),
    })
}

/// Checks if a panic with the same `(at_ms, message)` was already ingested from `diary.panic`.
pub fn has_panic_marker(txn: &Transaction<'_>, marker: &str) -> StoreResult<bool> {
    let key = format!("panic:{marker}");
    let found: Option<String> = txn
        .prepare_cached("SELECT val FROM meta WHERE name = ?1")?
        .query_row([&key], |row| row.get(0))
        .optional()?;
    Ok(found.is_some())
}

pub fn mark_panic_ingested(txn: &Transaction<'_>, marker: &str, at_ms: i64) -> StoreResult<()> {
    let key = format!("panic:{marker}");
    txn.prepare_cached("INSERT OR REPLACE INTO meta (name, val) VALUES (?1, ?2)")?
        .execute(params![key, at_ms.to_string()])?;
    Ok(())
}

/// Enforces 90-day age retention (including `device_info`) and `max_bytes` size limit:
/// first old trails of closed troubles, then trails of oldest open troubles, then oldest rows
/// evenly across all tables (never wiping a whole table).
pub fn prune(conn: &mut Connection, now: i64, max_bytes: u64) -> StoreResult<()> {
    let cutoff = now.saturating_sub(RETENTION_DAYS * DAY_MS);
    let age_deleted = {
        let txn = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut count = 0usize;
        count += txn.execute("DELETE FROM request_bucket WHERE bucket_ms < ?1", [cutoff])?;
        count += txn.execute("DELETE FROM slow_request WHERE at_ms < ?1", [cutoff])?;
        count += txn.execute("DELETE FROM outward_bucket WHERE bucket_ms < ?1", [cutoff])?;
        count += txn.execute("DELETE FROM play WHERE started_at < ?1", [cutoff])?;
        count += txn.execute("DELETE FROM app_entry WHERE received_at < ?1", [cutoff])?;
        count += txn.execute("DELETE FROM lifecycle WHERE at_ms < ?1", [cutoff])?;
        count += txn.execute("DELETE FROM trouble WHERE last_at < ?1", [cutoff])?;
        count += txn.execute("DELETE FROM device_info WHERE updated_at < ?1", [cutoff])?;
        count += txn.execute("DELETE FROM look_ahead WHERE at_ms < ?1", [cutoff])?;
        // Prune old panic deduplication markers older than 90 days.
        count += txn.execute(
            "DELETE FROM meta WHERE substr(name, 1, 6) = 'panic:' AND CAST(val AS INTEGER) < ?1",
            [cutoff],
        )?;
        txn.commit()?;
        count
    };

    let mut pruned_any = age_deleted > 0;
    if pruned_any {
        reclaim_free_pages(conn)?;
    }

    for _ in 0..64 {
        let size = db_size_bytes(conn)?;
        if size <= max_bytes {
            break;
        }
        let changed = {
            let txn = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            // Phase 1: strip oldest trails of closed troubles first.
            let mut touched = clear_oldest_trouble_trails(&txn, "done")?;
            // Phase 2: strip trails of oldest open troubles next.
            if touched == 0 {
                touched = clear_oldest_trouble_trails(&txn, "open")?;
            }
            // Phase 3: delete oldest rows evenly over all tables, never wiping a whole table.
            if touched == 0 {
                touched = delete_oldest_even_pass(&txn, false)?;
                if touched == 0 {
                    touched = delete_oldest_even_pass(&txn, true)?;
                }
            }
            txn.commit()?;
            touched
        };
        if changed == 0 {
            break;
        }
        pruned_any = true;
        reclaim_free_pages(conn)?;
    }
    if pruned_any {
        checkpoint_truncate(conn)?;
    }
    Ok(())
}

fn clear_oldest_trouble_trails(txn: &Transaction<'_>, status: &str) -> StoreResult<usize> {
    let total: i64 = txn.query_row(
        "SELECT count(*) FROM trouble WHERE status = ?1 AND trail_json != '{}'",
        [status],
        |row| row.get(0),
    )?;
    if total <= 0 {
        return Ok(0);
    }
    let lim = (total / 4).max(10).min(total);
    let updated = txn.execute(
        "UPDATE trouble SET trail_json = '{}'
         WHERE id IN (
           SELECT id FROM trouble
           WHERE status = ?1 AND trail_json != '{}'
           ORDER BY last_at ASC, id ASC
           LIMIT ?2
         )",
        params![status, lim],
    )?;
    Ok(updated)
}

fn delete_oldest_even_pass(txn: &Transaction<'_>, aggressive: bool) -> StoreResult<usize> {
    let mut removed = 0usize;
    let app_lim = even_delete_chunk(txn, "app_entry", aggressive)?;
    let slow_lim = even_delete_chunk(txn, "slow_request", aggressive)?;
    let req_lim = even_delete_chunk(txn, "request_bucket", aggressive)?;
    let out_lim = even_delete_chunk(txn, "outward_bucket", aggressive)?;
    let play_lim = even_delete_chunk(txn, "play", aggressive)?;
    let life_lim = even_delete_chunk(txn, "lifecycle", aggressive)?;
    let trouble_lim = even_delete_chunk(txn, "trouble", aggressive)?;
    let ahead_lim = even_delete_chunk(txn, "look_ahead", aggressive)?;

    if app_lim > 0 {
        removed += txn.execute(
            "DELETE FROM app_entry WHERE id IN (SELECT id FROM app_entry ORDER BY received_at ASC, id ASC LIMIT ?1)",
            [app_lim],
        )?;
    }
    if slow_lim > 0 {
        removed += txn.execute(
            "DELETE FROM slow_request WHERE id IN (SELECT id FROM slow_request ORDER BY at_ms ASC, id ASC LIMIT ?1)",
            [slow_lim],
        )?;
    }
    if req_lim > 0 {
        removed += txn.execute(
            "DELETE FROM request_bucket WHERE (bucket_ms, route) IN (
               SELECT bucket_ms, route FROM request_bucket ORDER BY bucket_ms ASC LIMIT ?1
             )",
            [req_lim],
        )?;
    }
    if out_lim > 0 {
        removed += txn.execute(
            "DELETE FROM outward_bucket WHERE (bucket_ms, kind) IN (
               SELECT bucket_ms, kind FROM outward_bucket ORDER BY bucket_ms ASC LIMIT ?1
             )",
            [out_lim],
        )?;
    }
    if play_lim > 0 {
        removed += txn.execute(
            "DELETE FROM play WHERE play_id IN (SELECT play_id FROM play ORDER BY started_at ASC LIMIT ?1)",
            [play_lim],
        )?;
    }
    if life_lim > 0 {
        removed += txn.execute(
            "DELETE FROM lifecycle WHERE id IN (SELECT id FROM lifecycle ORDER BY at_ms ASC, id ASC LIMIT ?1)",
            [life_lim],
        )?;
    }
    if trouble_lim > 0 {
        removed += txn.execute(
            "DELETE FROM trouble WHERE id IN (SELECT id FROM trouble ORDER BY last_at ASC, id ASC LIMIT ?1)",
            [trouble_lim],
        )?;
    }
    if ahead_lim > 0 {
        removed += txn.execute(
            "DELETE FROM look_ahead WHERE id IN (SELECT id FROM look_ahead ORDER BY at_ms ASC, id ASC LIMIT ?1)",
            [ahead_lim],
        )?;
    }
    Ok(removed)
}

/// Steps through `PRAGMA incremental_vacuum` until all freelist pages are reclaimed.
fn reclaim_free_pages(conn: &Connection) -> StoreResult<()> {
    let mut stmt = conn.prepare("PRAGMA incremental_vacuum")?;
    let mut rows = stmt.query([])?;
    while rows.next()?.is_some() {}
    Ok(())
}

fn checkpoint_truncate(conn: &Connection) -> StoreResult<()> {
    let mut stmt = conn.prepare("PRAGMA wal_checkpoint(TRUNCATE)")?;
    let mut rows = stmt.query([])?;
    while rows.next()?.is_some() {}
    Ok(())
}

/// Deletes oldest rows evenly (~25%, or up to 50% when aggressive) while ALWAYS leaving at least
/// one row in any non-empty table so size-cap pruning never wipes an entire table.
fn even_delete_chunk(txn: &Transaction<'_>, table: &str, aggressive: bool) -> StoreResult<i64> {
    let sql = format!("SELECT count(*) FROM {table}");
    let total: i64 = txn.query_row(&sql, [], |row| row.get(0))?;
    if total <= 1 {
        return Ok(0);
    }
    let max_removable = total - 1;
    let want = if aggressive {
        (total / 2).max(1)
    } else {
        total / 4
    };
    Ok(want.min(max_removable))
}

pub fn db_size_bytes(conn: &Connection) -> StoreResult<u64> {
    let page_count: i64 = conn.pragma_query_value(None, "page_count", |row| row.get(0))?;
    let page_size: i64 = conn.pragma_query_value(None, "page_size", |row| row.get(0))?;
    let count = u64::try_from(page_count.max(0)).unwrap_or(0);
    let size = u64::try_from(page_size.max(0)).unwrap_or(0);
    Ok(count.saturating_mul(size))
}

/// Removes everything belonging to one device from `diary.db`. False when there was nothing.
pub fn forget_device(conn: &mut Connection, household: &str, device_id: &str) -> StoreResult<bool> {
    let mut removed = 0;
    {
        let txn = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for sql in [
            "DELETE FROM slow_request WHERE household = ?1 AND device_id = ?2",
            "DELETE FROM device_info WHERE household = ?1 AND device_id = ?2",
            "DELETE FROM play WHERE household = ?1 AND device_id = ?2",
            "DELETE FROM app_entry WHERE household = ?1 AND device_id = ?2",
        ] {
            removed += txn.execute(sql, [household, device_id])?;
        }
        scrub_troubles_for(&txn, household, Some(device_id))?;
        txn.commit()?;
    }
    reclaim_free_pages(conn)?;
    checkpoint_truncate(conn)?;
    Ok(removed > 0)
}

/// Removes everything belonging to one household and all its devices from `diary.db`.
pub fn forget_household(conn: &mut Connection, household: &str) -> StoreResult<()> {
    {
        let txn = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        txn.execute("DELETE FROM slow_request WHERE household = ?1", [household])?;
        txn.execute("DELETE FROM device_info WHERE household = ?1", [household])?;
        txn.execute("DELETE FROM play WHERE household = ?1", [household])?;
        txn.execute("DELETE FROM app_entry WHERE household = ?1", [household])?;
        txn.execute("DELETE FROM look_ahead WHERE household = ?1", [household])?;
        scrub_troubles_for(&txn, household, None)?;
        txn.commit()?;
    }
    reclaim_free_pages(conn)?;
    checkpoint_truncate(conn)?;
    Ok(())
}

/// Removes all households not present in `keep_households`.
pub fn forget_other_households(conn: &mut Connection, keep_households: &[&str]) -> StoreResult<()> {
    let keep_set: HashSet<&str> = keep_households.iter().copied().collect();
    let held: HashSet<String> = {
        let mut all = HashSet::new();
        for sql in [
            "SELECT DISTINCT household FROM device_info",
            "SELECT DISTINCT household FROM play",
            "SELECT DISTINCT household FROM app_entry",
            "SELECT DISTINCT household FROM slow_request WHERE household IS NOT NULL",
            "SELECT DISTINCT household FROM trouble_link",
            "SELECT DISTINCT household FROM trouble WHERE household IS NOT NULL",
            "SELECT DISTINCT household FROM look_ahead",
        ] {
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            for item in rows {
                all.insert(item?);
            }
        }
        all
    };
    for household in held {
        if !keep_set.contains(household.as_str()) {
            forget_household(conn, &household)?;
        }
    }
    Ok(())
}

fn scrub_troubles_for(
    txn: &Transaction<'_>,
    household: &str,
    device_id: Option<&str>,
) -> StoreResult<()> {
    let affected: Vec<i64> = if let Some(dev) = device_id {
        let mut stmt = txn.prepare(
            "SELECT DISTINCT trouble_id FROM trouble_link WHERE household = ?1 AND device_id = ?2
             UNION
             SELECT id FROM trouble WHERE household = ?1 AND device_id = ?2",
        )?;
        let rows = stmt.query_map([household, dev], |row| row.get(0))?;
        rows.collect::<Result<_, _>>()?
    } else {
        let mut stmt = txn.prepare(
            "SELECT DISTINCT trouble_id FROM trouble_link WHERE household = ?1
             UNION
             SELECT id FROM trouble WHERE household = ?1",
        )?;
        let rows = stmt.query_map([household], |row| row.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    if let Some(dev) = device_id {
        txn.execute(
            "DELETE FROM trouble_link WHERE household = ?1 AND device_id = ?2",
            [household, dev],
        )?;
    } else {
        txn.execute("DELETE FROM trouble_link WHERE household = ?1", [household])?;
    }

    for tid in affected {
        let remaining_links: i64 = txn.query_row(
            "SELECT count(*) FROM trouble_link WHERE trouble_id = ?1",
            [tid],
            |row| row.get(0),
        )?;
        let row: Option<TroubleOwner> = txn
            .query_row(
                "SELECT household, device_id, devices_json FROM trouble WHERE id = ?1",
                [tid],
                |rec| Ok((rec.get(0)?, rec.get(1)?, rec.get(2)?)),
            )
            .optional()?;
        let Some((t_hh, t_dev, devices_json)) = row else {
            continue;
        };
        let mut devices: Vec<TroubleDevice> =
            serde_json::from_str(&devices_json).ok().unwrap_or_default();
        devices.retain(|item| match device_id {
            Some(dev) => !(item.household == household && item.device_id == dev),
            None => item.household != household,
        });
        if remaining_links == 0 && devices.is_empty() {
            txn.execute("DELETE FROM trouble WHERE id = ?1", [tid])?;
            continue;
        }
        let primary_matches = match device_id {
            Some(dev) => t_hh.as_deref() == Some(household) && t_dev.as_deref() == Some(dev),
            None => t_hh.as_deref() == Some(household),
        };
        let new_devices_json = serde_json::to_string(&devices)?;
        if primary_matches {
            let next_hh = devices.first().map(|dev| dev.household.as_str());
            let next_dev = devices.first().map(|dev| dev.device_id.as_str());
            txn.execute(
                "UPDATE trouble SET
                   household = ?2,
                   device_id = ?3,
                   devices_json = ?4,
                   play_summary_json = NULL,
                   trail_json = '{}'
                 WHERE id = ?1",
                params![tid, next_hh, next_dev, new_devices_json],
            )?;
        } else {
            txn.execute(
                "UPDATE trouble SET
                   devices_json = ?2,
                   play_summary_json = NULL,
                   trail_json = '{}'
                 WHERE id = ?1",
                params![tid, new_devices_json],
            )?;
        }
    }
    Ok(())
}

// Read queries for `couch admin` ---------------------------------------------

const TROUBLE_SUMMARY_COLS: &str = "id, kind, status, fingerprint, base_key, build, closed_builds_json, message, stack, screen, words, first_at, last_at, count, told_at, told_count, done_at, done_note, household, device_id, devices_json, play_summary_json";

pub fn list_troubles(
    conn: &mut Connection,
    only_new: bool,
    mark_told: bool,
) -> StoreResult<Vec<TroubleRecord>> {
    let sql = format!("SELECT {TROUBLE_SUMMARY_COLS} FROM trouble ORDER BY last_at DESC, id DESC");
    let all = query_trouble_summaries(conn, &sql)?;
    let selected: Vec<TroubleRecord> = if only_new {
        all.into_iter()
            .filter(|rec| should_notify(&rec.status, rec.told_at, rec.told_count, rec.count))
            .collect()
    } else {
        all
    };
    if mark_told && !selected.is_empty() {
        let now = now_ms();
        let txn = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for rec in &selected {
            txn.prepare_cached("UPDATE trouble SET told_at = ?2, told_count = ?3 WHERE id = ?1")?
                .execute(params![rec.id, now, u64_to_i64(rec.count)])?;
        }
        txn.commit()?;
    }
    Ok(selected)
}

pub fn get_trouble(conn: &Connection, id: i64) -> StoreResult<Option<TroubleRecord>> {
    let sql = format!("SELECT {TROUBLE_SUMMARY_COLS}, trail_json FROM trouble WHERE id = ?1");
    let mut stmt = conn.prepare(&sql)?;
    Ok(stmt.query_row([id], read_trouble_full_row).optional()?)
}

pub fn mark_trouble_done(
    conn: &mut Connection,
    id: i64,
    note: &str,
    at_ms: i64,
) -> StoreResult<bool> {
    let txn = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let existing: Option<(String, String)> = txn
        .query_row(
            "SELECT build, closed_builds_json FROM trouble WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((build, closed_json)) = existing else {
        return Ok(false);
    };
    let mut closed_builds: Vec<String> =
        serde_json::from_str(&closed_json).ok().unwrap_or_default();
    if !build.is_empty() && !closed_builds.iter().any(|held| held == &build) {
        closed_builds.push(build);
    }
    let next_closed = serde_json::to_string(&closed_builds)?;
    txn.execute(
        "UPDATE trouble SET
           status = 'done',
           done_at = ?2,
           done_note = ?3,
           closed_builds_json = ?4
         WHERE id = ?1",
        params![id, at_ms, note, next_closed],
    )?;
    txn.commit()?;
    Ok(true)
}

pub fn list_plays(conn: &Connection, since_ms: i64) -> StoreResult<Vec<PlayRecord>> {
    let mut stmt = conn.prepare(
        "SELECT play_id, household, profile_id, profile_name, device_id, device_name, player,
                title_id, title_name, title_kind, season, episode, started_from,
                started_at, updated_at, first_picture_ms,
                quality, container, video_codec, audio_codec, is_hdr, size_bytes, release, is_instant,
                files_tried, file_failures_json, audio_lang, subtitle_lang,
                stall_count, stall_ms, position_ms, duration_ms, outcome, fail_reason
         FROM play
         WHERE started_at >= ?1
         ORDER BY started_at DESC",
    )?;
    let rows = stmt.query_map([since_ms], read_play_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn diary_overview(conn: &Connection, since_ms: i64) -> StoreResult<DiaryOverview> {
    let mut out = DiaryOverview::default();
    let plays = list_plays(conn, since_ms)?;
    let mut first_pics: Vec<u64> = Vec::new();
    for play in &plays {
        out.plays_total += 1;
        match play.outcome.as_str() {
            "finished" => out.plays_finished += 1,
            "left" => out.plays_left += 1,
            "failed" => out.plays_failed += 1,
            "lost" => out.plays_lost += 1,
            _ => out.plays_active += 1,
        }
        if let Some(ms) = play.first_picture_ms {
            first_pics.push(ms);
        }
        if play.stall_count > 0 {
            out.stalled_plays += 1;
            out.stall_count_total += u64::from(play.stall_count);
            out.stall_ms_total += play.stall_ms;
        }
    }
    first_pics.sort_unstable();
    if !first_pics.is_empty() {
        out.first_pic_p50_ms = first_pics.get(first_pics.len() / 2).copied();
        out.first_pic_max_ms = first_pics.last().copied();
    }

    out.route_stats = aggregate_buckets(conn, "request_bucket", "route", since_ms)?;
    for stat in &out.route_stats {
        out.requests_total += stat.count;
        out.requests_failed += stat.fail_by_key.values().sum::<u64>();
    }
    out.route_stats.sort_by(|left, right| {
        right
            .p95_ms
            .cmp(&left.p95_ms)
            .then_with(|| right.max_ms.cmp(&left.max_ms))
            .then_with(|| right.count.cmp(&left.count))
    });

    {
        let mut stmt = conn.prepare(
            "SELECT at_ms, route, household, device_id, status, ms, error_key
             FROM slow_request
             WHERE at_ms >= ?1
             ORDER BY at_ms DESC
             LIMIT 25",
        )?;
        let rows = stmt.query_map([since_ms], |row| {
            Ok(SlowRequestRow {
                at_ms: row.get(0)?,
                route: row.get(1)?,
                household: row.get(2)?,
                device_id: row.get(3)?,
                status: u16::try_from(row.get::<_, i64>(4)?).unwrap_or(0),
                ms: u64::try_from(row.get::<_, i64>(5)?.max(0)).unwrap_or(0),
                error_key: row.get(6)?,
            })
        })?;
        out.slow_requests = rows.collect::<Result<_, _>>()?;
    }

    out.outward_stats = aggregate_buckets(conn, "outward_bucket", "kind", since_ms)?;
    out.outward_stats
        .sort_by(|left, right| left.key.cmp(&right.key));

    {
        let mut stmt = conn.prepare(
            "SELECT at_ms, kind, version, detail FROM lifecycle WHERE at_ms >= ?1 ORDER BY at_ms DESC LIMIT 50",
        )?;
        let rows = stmt.query_map([since_ms], |row| {
            Ok(LifecycleRow {
                at_ms: row.get(0)?,
                kind: row.get(1)?,
                version: row.get(2)?,
                detail: row.get(3)?,
            })
        })?;
        for row in rows {
            let entry = row?;
            if matches!(entry.kind.as_str(), "outage" | "recovered") {
                out.outages.push(entry);
            } else {
                out.lifecycle.push(entry);
            }
        }
    }

    out.dropped_total = conn
        .query_row("SELECT val FROM meta WHERE name = 'dropped'", [], |row| {
            row.get::<_, String>(0)
        })
        .optional()?
        .and_then(|text| text.parse().ok())
        .unwrap_or(0);

    let open_sql = format!(
        "SELECT {TROUBLE_SUMMARY_COLS} FROM trouble WHERE status = 'open' ORDER BY last_at DESC, id DESC"
    );
    out.open_troubles = query_trouble_summaries(conn, &open_sql)?;
    Ok(out)
}

fn aggregate_buckets(
    conn: &Connection,
    table: &str,
    key_col: &str,
    since_ms: i64,
) -> StoreResult<Vec<RouteAggregate>> {
    let sql = format!(
        "SELECT {key_col}, count, fail_json, p50_ms, p95_ms, max_ms FROM {table} WHERE bucket_ms >= ?1"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([since_ms])?;
    let mut by_key: BTreeMap<String, AggEntry> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let key: String = row.get(0)?;
        let count = u64::try_from(row.get::<_, i64>(1)?.max(0)).unwrap_or(0);
        let fail_json: String = row.get(2)?;
        let p50 = u64::try_from(row.get::<_, i64>(3)?.max(0)).unwrap_or(0);
        let p95 = u64::try_from(row.get::<_, i64>(4)?.max(0)).unwrap_or(0);
        let max_ms = u64::try_from(row.get::<_, i64>(5)?.max(0)).unwrap_or(0);
        let fails: BTreeMap<String, u64> =
            serde_json::from_str(&fail_json).ok().unwrap_or_default();
        let entry = by_key
            .entry(key)
            .or_insert_with(|| (0, BTreeMap::new(), 0, 0, 0));
        let prev_count = entry.0;
        let next_count = prev_count.saturating_add(count);
        for (fail_key, fail_val) in fails {
            *entry.1.entry(fail_key).or_insert(0) += fail_val;
        }
        let weighted = entry
            .2
            .saturating_mul(prev_count)
            .saturating_add(p50.saturating_mul(count));
        entry.2 = weighted.checked_div(next_count).unwrap_or(p50);
        entry.3 = entry.3.max(p95);
        entry.4 = entry.4.max(max_ms);
        entry.0 = next_count;
    }
    Ok(by_key
        .into_iter()
        .map(
            |(key, (count, fail_by_key, p50_ms, p95_ms, max_ms))| RouteAggregate {
                key,
                count,
                fail_by_key,
                p50_ms,
                p95_ms,
                max_ms,
            },
        )
        .collect())
}

/// Which film a play was, for a service that no longer has it in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownPlay {
    pub household: String,
    pub profile_id: String,
    pub title_id: String,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    /// How long the file is, when the player said so already.
    pub duration_ms: Option<u64>,
}

/// Reads one play that began after `since_ms`, on a line of its own that cannot write.
pub fn known_play(path: &Path, play_id: &str, since_ms: i64) -> StoreResult<Option<KnownPlay>> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)?;
    conn.pragma_update(None, "busy_timeout", KNOWN_PLAY_BUSY_MS)?;
    Ok(conn
        .query_row(
            "SELECT household, profile_id, title_id, season, episode, duration_ms
             FROM play WHERE play_id = ?1 AND started_at >= ?2",
            params![play_id, since_ms],
            |row| {
                let number = |held: Option<i64>| held.and_then(|held| u32::try_from(held).ok());
                Ok(KnownPlay {
                    household: row.get(0)?,
                    profile_id: row.get(1)?,
                    title_id: row.get(2)?,
                    season: number(row.get(3)?),
                    episode: number(row.get(4)?),
                    duration_ms: row
                        .get::<_, Option<i64>>(5)?
                        .and_then(|held| u64::try_from(held).ok()),
                })
            },
        )
        .optional()?)
}

fn load_play(conn: &Connection, play_id: &str) -> StoreResult<Option<PlayRecord>> {
    let mut stmt = conn.prepare_cached(
        "SELECT play_id, household, profile_id, profile_name, device_id, device_name, player,
                title_id, title_name, title_kind, season, episode, started_from,
                started_at, updated_at, first_picture_ms,
                quality, container, video_codec, audio_codec, is_hdr, size_bytes, release, is_instant,
                files_tried, file_failures_json, audio_lang, subtitle_lang,
                stall_count, stall_ms, position_ms, duration_ms, outcome, fail_reason
         FROM play WHERE play_id = ?1",
    )?;
    Ok(stmt.query_row([play_id], read_play_row).optional()?)
}

fn load_play_for(
    conn: &Connection,
    play_id: &str,
    household: &str,
) -> StoreResult<Option<PlayRecord>> {
    let mut stmt = conn.prepare_cached(
        "SELECT play_id, household, profile_id, profile_name, device_id, device_name, player,
                title_id, title_name, title_kind, season, episode, started_from,
                started_at, updated_at, first_picture_ms,
                quality, container, video_codec, audio_codec, is_hdr, size_bytes, release, is_instant,
                files_tried, file_failures_json, audio_lang, subtitle_lang,
                stall_count, stall_ms, position_ms, duration_ms, outcome, fail_reason
         FROM play WHERE play_id = ?1 AND household = ?2",
    )?;
    Ok(stmt
        .query_row([play_id, household], read_play_row)
        .optional()?)
}

fn load_last_play_for_device(
    conn: &Connection,
    household: &str,
    device_id: &str,
) -> StoreResult<Option<PlayRecord>> {
    let mut stmt = conn.prepare_cached(
        "SELECT play_id, household, profile_id, profile_name, device_id, device_name, player,
                title_id, title_name, title_kind, season, episode, started_from,
                started_at, updated_at, first_picture_ms,
                quality, container, video_codec, audio_codec, is_hdr, size_bytes, release, is_instant,
                files_tried, file_failures_json, audio_lang, subtitle_lang,
                stall_count, stall_ms, position_ms, duration_ms, outcome, fail_reason
         FROM play WHERE household = ?1 AND device_id = ?2 ORDER BY started_at DESC LIMIT 1",
    )?;
    Ok(stmt
        .query_row([household, device_id], read_play_row)
        .optional()?)
}

fn query_trouble_summaries(conn: &Connection, sql: &str) -> StoreResult<Vec<TroubleRecord>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([], read_trouble_summary_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn read_play_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PlayRecord> {
    let failures_json: String = row.get(25)?;
    let file_failures: Vec<FileFailure> = serde_json::from_str(&failures_json)
        .ok()
        .unwrap_or_default();
    Ok(PlayRecord {
        play_id: row.get(0)?,
        household: row.get(1)?,
        profile_id: row.get(2)?,
        profile_name: row.get(3)?,
        device_id: row.get(4)?,
        device_name: row.get(5)?,
        player: row.get(6)?,
        title_id: row.get(7)?,
        title_name: row.get(8)?,
        title_kind: row.get(9)?,
        season: row
            .get::<_, Option<i64>>(10)?
            .and_then(|val| u32::try_from(val).ok()),
        episode: row
            .get::<_, Option<i64>>(11)?
            .and_then(|val| u32::try_from(val).ok()),
        started_from: row.get(12)?,
        started_at: row.get(13)?,
        updated_at: row.get(14)?,
        first_picture_ms: row
            .get::<_, Option<i64>>(15)?
            .and_then(|val| u64::try_from(val).ok()),
        quality: row.get(16)?,
        container: row.get(17)?,
        video_codec: row.get(18)?,
        audio_codec: row.get(19)?,
        is_hdr: row.get::<_, Option<i64>>(20)?.map(|val| val != 0),
        size_bytes: row
            .get::<_, Option<i64>>(21)?
            .and_then(|val| u64::try_from(val).ok()),
        release: row.get(22)?,
        is_instant: row.get::<_, Option<i64>>(23)?.map(|val| val != 0),
        files_tried: u32::try_from(row.get::<_, i64>(24)?.max(0)).unwrap_or(0),
        file_failures,
        audio_lang: row.get(26)?,
        subtitle_lang: row.get(27)?,
        stall_count: u32::try_from(row.get::<_, i64>(28)?.max(0)).unwrap_or(0),
        stall_ms: u64::try_from(row.get::<_, i64>(29)?.max(0)).unwrap_or(0),
        position_ms: u64::try_from(row.get::<_, i64>(30)?.max(0)).unwrap_or(0),
        duration_ms: row
            .get::<_, Option<i64>>(31)?
            .and_then(|val| u64::try_from(val).ok()),
        outcome: row.get(32)?,
        fail_reason: row.get(33)?,
    })
}

fn read_trouble_summary_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TroubleRecord> {
    let devices_json: String = row.get(20)?;
    let play_summary_json: Option<String> = row.get(21)?;
    Ok(TroubleRecord {
        id: row.get(0)?,
        kind: row.get(1)?,
        status: row.get(2)?,
        build: row.get(5)?,
        message: row.get(7)?,
        stack: row.get(8)?,
        screen: row.get(9)?,
        words: row.get(10)?,
        first_at: row.get(11)?,
        last_at: row.get(12)?,
        count: u64::try_from(row.get::<_, i64>(13)?.max(0)).unwrap_or(0),
        told_at: row.get(14)?,
        told_count: u64::try_from(row.get::<_, i64>(15)?.max(0)).unwrap_or(0),
        done_at: row.get(16)?,
        done_note: row.get(17)?,
        household: row.get(18)?,
        device_id: row.get(19)?,
        devices: serde_json::from_str(&devices_json).ok().unwrap_or_default(),
        play_summary: play_summary_json.and_then(|text| serde_json::from_str(&text).ok()),
        trail: TroubleTrail::default(),
    })
}

fn read_trouble_full_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TroubleRecord> {
    let mut record = read_trouble_summary_row(row)?;
    let trail_json: String = row.get(22)?;
    record.trail = serde_json::from_str(&trail_json).ok().unwrap_or_default();
    Ok(record)
}

fn u64_to_i64(val: u64) -> i64 {
    i64::try_from(val).unwrap_or(i64::MAX)
}
