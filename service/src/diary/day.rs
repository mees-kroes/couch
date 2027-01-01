//! Plain daily report: `couch admin day [YYYY-MM-DD] [--json] [--short] [--zone <IANA>]`.
//! Strictly read-only: never creates, migrates, or writes any database file.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use jiff::{Timestamp, civil::Date, tz::TimeZone};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::Serialize;

use crate::{
    error::{StoreError, StoreResult},
    server::CACHE_FILE,
    store::now_ms,
};

use super::{
    ingest::clean_terminal_text,
    read::escape_json_for_terminal,
    store::{DIARY_FILE, LOST_PLAY_MS},
    trouble::{FileFailure, PlayRecord, TroubleRecord, format_plain_line},
};

const ADMIN_BUSY_MS: u32 = 2000;
const LINE_WIDTH_MAX: usize = 100;
const STALL_REPORT_MIN_MS: u64 = 5_000;
const LEFT_ON_ERROR_MAX_MS: i64 = 60_000;
const SLOW_SCREEN_MIN_MS: i64 = 2_000;
const TZIF_BYTES_MAX: u64 = 256 * 1024;
const USAGE: &str =
    "usage: couch admin day [YYYY-MM-DD] [--json] [--short] [--zone Europe/Amsterdam]";

fn problem(text: &str) -> StoreError {
    StoreError::Io(std::io::Error::other(text.to_owned()))
}

fn safe(text: &str) -> String {
    clean_terminal_text(text, false)
}

fn fit_line(text: &str, max_chars: usize) -> String {
    let cleaned = safe(text);
    if cleaned.chars().count() <= max_chars {
        return cleaned;
    }
    if max_chars <= 3 {
        return cleaned.chars().take(max_chars).collect();
    }
    let mut out: String = cleaned.chars().take(max_chars - 3).collect();
    out.push_str("...");
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputMode {
    Plain,
    Json,
    Short,
}

struct DayArgs {
    date: Option<Date>,
    zone: Option<String>,
    mode: OutputMode,
}

fn parse_args(args: &[&str]) -> StoreResult<DayArgs> {
    let mut date: Option<Date> = None;
    let mut zone: Option<String> = None;
    let mut mode = OutputMode::Plain;
    let mut idx = 0;
    while let Some(&arg) = args.get(idx) {
        match arg {
            "--json" => {
                if mode == OutputMode::Short {
                    return Err(problem("choose either --json or --short, not both"));
                }
                mode = OutputMode::Json;
                idx += 1;
            }
            "--short" => {
                if mode == OutputMode::Json {
                    return Err(problem("choose either --json or --short, not both"));
                }
                mode = OutputMode::Short;
                idx += 1;
            }
            "--zone" => {
                let Some(&name) = args.get(idx + 1) else {
                    return Err(problem(
                        "please give a time zone after --zone, for example Europe/Amsterdam",
                    ));
                };
                if zone.is_some() {
                    return Err(problem(USAGE));
                }
                zone = Some(name.to_owned());
                idx += 2;
            }
            other if other.starts_with("--zone=") => {
                let name = other.strip_prefix("--zone=").unwrap_or("");
                if name.is_empty() || zone.is_some() {
                    return Err(problem(USAGE));
                }
                zone = Some(name.to_owned());
                idx += 1;
            }
            other if other.starts_with('-') => return Err(problem(USAGE)),
            raw_date => {
                if date.is_some() {
                    return Err(problem(USAGE));
                }
                date = Some(parse_iso_date(raw_date)?);
                idx += 1;
            }
        }
    }
    Ok(DayArgs { date, zone, mode })
}

fn parse_iso_date(raw: &str) -> StoreResult<Date> {
    let bytes = raw.as_bytes();
    if bytes.len() != 10 || bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
        return Err(problem("date must be YYYY-MM-DD, for example 2026-12-28"));
    }
    raw.parse::<Date>()
        .map_err(|_| problem("date must be YYYY-MM-DD, for example 2026-12-28"))
}

struct ResolvedZone {
    name: String,
    zone: TimeZone,
}

fn resolve_zone(explicit: Option<&str>) -> StoreResult<ResolvedZone> {
    if let Some(name) = explicit {
        return load_iana_zone(name);
    }
    if let Ok(env_zone) = std::env::var("COUCH_ZONE")
        && !env_zone.trim().is_empty()
    {
        return load_iana_zone(env_zone.trim());
    }
    if let Ok(tz_env) = std::env::var("TZ") {
        let trimmed = tz_env.trim().trim_start_matches(':');
        if !trimmed.is_empty()
            && let Ok(loaded) = load_iana_zone(trimmed)
        {
            return Ok(loaded);
        }
    }
    if let Some(system_zone) = load_system_localtime() {
        return Ok(system_zone);
    }
    Ok(ResolvedZone {
        name: "UTC".to_owned(),
        zone: TimeZone::UTC,
    })
}

fn is_safe_zone_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('/')
        && !name.ends_with('/')
        && name.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'+'))
        })
}

fn load_iana_zone(raw: &str) -> StoreResult<ResolvedZone> {
    let name = raw.trim();
    if matches!(name, "UTC" | "Etc/UTC" | "GMT" | "Etc/GMT") {
        return Ok(ResolvedZone {
            name: name.to_owned(),
            zone: TimeZone::UTC,
        });
    }
    if !is_safe_zone_name(name) {
        return Err(problem(&format!(
            "unknown time zone '{name}', use an IANA name like Europe/Amsterdam"
        )));
    }
    let tz_root = std::env::var_os("TZDIR")
        .filter(|val| !val.is_empty())
        .map_or_else(|| PathBuf::from("/usr/share/zoneinfo"), PathBuf::from);
    let path = tz_root.join(name);
    let meta = fs::metadata(&path).map_err(|_| {
        problem(&format!(
            "unknown time zone '{name}', use an IANA name like Europe/Amsterdam"
        ))
    })?;
    if !meta.is_file() || meta.len() > TZIF_BYTES_MAX {
        return Err(problem(&format!(
            "unknown time zone '{name}', use an IANA name like Europe/Amsterdam"
        )));
    }
    let bytes = fs::read(&path).map_err(|_| {
        problem(&format!(
            "unknown time zone '{name}', use an IANA name like Europe/Amsterdam"
        ))
    })?;
    let zone = TimeZone::tzif(name, &bytes).map_err(|_| {
        problem(&format!(
            "unknown time zone '{name}', use an IANA name like Europe/Amsterdam"
        ))
    })?;
    Ok(ResolvedZone {
        name: name.to_owned(),
        zone,
    })
}

fn load_system_localtime() -> Option<ResolvedZone> {
    let path = Path::new("/etc/localtime");
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > TZIF_BYTES_MAX {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let inferred_name = fs::read_link(path)
        .ok()
        .and_then(|target| target.to_str().map(ToOwned::to_owned))
        .and_then(|text| {
            text.split_once("zoneinfo/")
                .map(|(_, rest)| rest.to_owned())
        })
        .unwrap_or_else(|| "local".to_owned());
    let zone = TimeZone::tzif(&inferred_name, &bytes).ok()?;
    Some(ResolvedZone {
        name: inferred_name,
        zone,
    })
}

fn day_window_ms(date: Date, zone: &TimeZone) -> StoreResult<(i64, i64)> {
    let start_ts = zone
        .to_timestamp(date.at(0, 0, 0, 0))
        .map_err(|_| problem("cannot compute start of day in this time zone"))?;
    let next_day = date
        .tomorrow()
        .map_err(|_| problem("date is out of range"))?;
    let end_ts = zone
        .to_timestamp(next_day.at(0, 0, 0, 0))
        .map_err(|_| problem("cannot compute end of day in this time zone"))?;
    Ok((start_ts.as_millisecond(), end_ts.as_millisecond()))
}

// Report data structures -----------------------------------------------------

#[derive(Debug, Serialize)]
pub struct DayReport {
    pub date: String,
    pub zone: String,
    pub day_start_ms: i64,
    pub day_end_ms: i64,
    pub service: ServiceDay,
    pub who_watched: Vec<PersonWatch>,
    pub plays: PlaysSummary,
    pub failed_plays: Vec<FailedPlayItem>,
    pub stalls: Vec<StallItem>,
    pub versions: Vec<VersionItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub look_ahead: Option<LookAheadSummary>,
    pub slow_screens: Vec<SlowScreenItem>,
    pub troubles: Vec<DayTroubleItem>,
    pub devices: Vec<DayDeviceItem>,
}

#[derive(Debug, Default, Serialize)]
pub struct ServiceDay {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub running_since_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub running_version: Option<String>,
    pub restarts: Vec<RestartItem>,
    pub downtime_ms: u64,
    pub downtime_minutes: u64,
}

#[derive(Debug, Serialize)]
pub struct RestartItem {
    pub at_ms: i64,
    pub time: String,
    pub version: String,
    pub clean: bool,
}

#[derive(Debug, Serialize)]
pub struct PersonWatch {
    pub person: String,
    pub household: String,
    pub titles: usize,
    pub plays: usize,
    pub duration_ms: u64,
}

#[derive(Debug, Default, Serialize)]
pub struct PlaysSummary {
    pub started: usize,
    pub with_picture: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub middle_first_picture_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slowest_first_picture_ms: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct FailedPlayItem {
    pub at_ms: i64,
    pub time: String,
    pub person: String,
    pub device: String,
    pub title: String,
    pub reason: String,
    pub waited_ms: u64,
}

#[derive(Debug, Serialize)]
pub struct StallItem {
    pub at_ms: i64,
    pub time: String,
    pub person: String,
    pub device: String,
    pub title: String,
    pub count: u32,
    pub total_ms: u64,
}

#[derive(Debug, Serialize)]
pub struct VersionItem {
    pub at_ms: i64,
    pub time: String,
    pub person: String,
    pub device: String,
    pub title: String,
    pub files_tried: u32,
    pub kind: String,
}

#[derive(Debug, Serialize)]
pub struct LookAheadSummary {
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub middle_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slowest_ms: Option<u64>,
    pub nothing_titles: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct SlowScreenItem {
    pub route: String,
    pub count: u64,
    pub slowest_ms: u64,
}

#[derive(Debug, Serialize)]
pub struct DayTroubleItem {
    pub id: String,
    pub count: u64,
    pub summary: String,
}

#[derive(Debug, Serialize)]
pub struct DayDeviceItem {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub player: Option<String>,
    pub last_seen_ms: i64,
    pub last_seen: String,
}

impl DayReport {
    fn is_empty_day(&self) -> bool {
        self.plays.started == 0
            && self.service.restarts.is_empty()
            && self.service.downtime_ms == 0
            && self.look_ahead.is_none()
            && self.slow_screens.is_empty()
            && self.troubles.is_empty()
            && self.devices.is_empty()
    }
}

// Entry points ---------------------------------------------------------------

pub fn run(state_dir: &Path, args: &[&str], out: &mut impl Write) -> StoreResult<()> {
    run_at(state_dir, args, None, out)
}

#[doc(hidden)]
pub fn run_at(
    state_dir: &Path,
    args: &[&str],
    now_override_ms: Option<i64>,
    out: &mut impl Write,
) -> StoreResult<()> {
    let parsed = parse_args(args)?;
    let zone = resolve_zone(parsed.zone.as_deref())?;
    let now = now_override_ms.unwrap_or_else(now_ms);
    let date = if let Some(chosen) = parsed.date {
        chosen
    } else {
        let now_ts = Timestamp::from_millisecond(now).unwrap_or(Timestamp::UNIX_EPOCH);
        let today = zone.zone.to_datetime(now_ts).date();
        today
            .yesterday()
            .map_err(|_| problem("cannot compute yesterday's date"))?
    };
    let (day_start_ms, day_end_ms) = day_window_ms(date, &zone.zone)?;
    let report = collect_report(state_dir, date, &zone, day_start_ms, day_end_ms, now)?;
    match parsed.mode {
        OutputMode::Json => {
            let json = escape_json_for_terminal(&serde_json::to_string_pretty(&report)?);
            writeln!(out, "{json}")?;
        }
        OutputMode::Short => {
            writeln!(out, "{}", format_short(&report))?;
        }
        OutputMode::Plain => {
            write_plain(out, &report, &zone.zone)?;
        }
    }
    Ok(())
}

// Data collection (strictly read-only) ---------------------------------------

fn open_read_only(path: &Path) -> StoreResult<Option<Connection>> {
    if !path.exists() {
        return Ok(None);
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)?;
    conn.pragma_update(None, "busy_timeout", ADMIN_BUSY_MS)?;
    Ok(Some(conn))
}

fn has_table(conn: &Connection, name: &str) -> StoreResult<bool> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [name],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

fn collect_report(
    state_dir: &Path,
    date: Date,
    zone: &ResolvedZone,
    day_start_ms: i64,
    day_end_ms: i64,
    now: i64,
) -> StoreResult<DayReport> {
    let mut report = DayReport {
        date: date.to_string(),
        zone: zone.name.clone(),
        day_start_ms,
        day_end_ms,
        service: ServiceDay::default(),
        who_watched: Vec::new(),
        plays: PlaysSummary::default(),
        failed_plays: Vec::new(),
        stalls: Vec::new(),
        versions: Vec::new(),
        look_ahead: None,
        slow_screens: Vec::new(),
        troubles: Vec::new(),
        devices: Vec::new(),
    };
    let Some(conn) = open_read_only(&state_dir.join(DIARY_FILE))? else {
        return Ok(report);
    };
    let cache_conn = open_read_only(&state_dir.join(CACHE_FILE)).ok().flatten();

    let effective_end_ms = day_end_ms.min(now.max(day_start_ms));
    report.service = query_service_day(
        &conn,
        day_start_ms,
        day_end_ms,
        effective_end_ms,
        &zone.zone,
    )?;

    let plays = query_day_plays(&conn, day_start_ms, day_end_ms)?;
    let multiple_households = plays
        .iter()
        .map(|play| play.record.household.as_str())
        .collect::<BTreeSet<_>>()
        .len()
        > 1;

    fill_play_sections(&mut report, &plays, multiple_households, &zone.zone);
    report.look_ahead = query_look_ahead(&conn, cache_conn.as_ref(), day_start_ms, day_end_ms)?;
    report.slow_screens = query_slow_screens(&conn, day_start_ms, day_end_ms)?;
    report.troubles = query_day_troubles(&conn, day_start_ms, day_end_ms)?;
    report.devices = query_day_devices(&conn, day_start_ms, day_end_ms, &zone.zone)?;

    Ok(report)
}

fn query_service_day(
    conn: &Connection,
    day_start_ms: i64,
    day_end_ms: i64,
    effective_end_ms: i64,
    zone: &TimeZone,
) -> StoreResult<ServiceDay> {
    if !has_table(conn, "lifecycle")? {
        return Ok(ServiceDay::default());
    }
    let prev: Option<(i64, String, String)> = conn
        .query_row(
            "SELECT at_ms, kind, version FROM lifecycle
             WHERE kind IN ('start', 'stop') AND at_ms < ?1
             ORDER BY at_ms DESC, id DESC LIMIT 1",
            [day_start_ms],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;

    let mut stmt = conn.prepare(
        "SELECT at_ms, kind, version FROM lifecycle
         WHERE kind IN ('start', 'stop') AND at_ms >= ?1 AND at_ms < ?2
         ORDER BY at_ms ASC, id ASC",
    )?;
    let events: Vec<(i64, String, String)> = stmt
        .query_map(params![day_start_ms, day_end_ms], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?
        .collect::<Result<_, _>>()?;

    let mut running_since_ms: Option<i64> = None;
    let mut running_version: Option<String> = None;
    let mut stopped_since_ms: Option<i64> = None;
    let mut prev_was_running = false;

    if let Some((at_ms, kind, version)) = prev {
        if kind == "start" {
            running_since_ms = Some(at_ms);
            running_version = Some(version);
            prev_was_running = true;
        } else {
            stopped_since_ms = Some(day_start_ms);
        }
    }

    let mut restarts = Vec::new();
    let mut down_ms = 0_u64;

    for (at_ms, kind, version) in events {
        if kind == "start" {
            let clean = !prev_was_running;
            if let Some(down_start) = stopped_since_ms.take()
                && at_ms > down_start
            {
                down_ms = down_ms.saturating_add(u64::try_from(at_ms - down_start).unwrap_or(0));
            }
            restarts.push(RestartItem {
                at_ms,
                time: fmt_hm(at_ms, zone),
                version: safe(&version),
                clean,
            });
            running_since_ms = Some(at_ms);
            running_version = Some(safe(&version));
            prev_was_running = true;
        } else if kind == "stop" {
            if prev_was_running {
                stopped_since_ms = Some(at_ms);
            }
            running_since_ms = None;
            prev_was_running = false;
        }
    }

    if let Some(down_start) = stopped_since_ms
        && effective_end_ms > down_start
    {
        down_ms = down_ms.saturating_add(u64::try_from(effective_end_ms - down_start).unwrap_or(0));
    }

    let downtime_minutes = if down_ms == 0 {
        0
    } else {
        down_ms.saturating_add(30_000) / 60_000
    };
    Ok(ServiceDay {
        running_since_ms,
        running_version,
        restarts,
        downtime_ms: down_ms,
        downtime_minutes,
    })
}

struct DayPlay {
    record: PlayRecord,
    saw_start: bool,
}

fn query_day_plays(conn: &Connection, start_ms: i64, end_ms: i64) -> StoreResult<Vec<DayPlay>> {
    if !has_table(conn, "play")? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT play_id, household, profile_id, profile_name, device_id, device_name, player,
                title_id, title_name, title_kind, season, episode, started_from,
                started_at, updated_at, first_picture_ms,
                quality, container, video_codec, audio_codec, is_hdr, size_bytes, release, is_instant,
                files_tried, file_failures_json, audio_lang, subtitle_lang,
                stall_count, stall_ms, position_ms, duration_ms, outcome, fail_reason, saw_start
         FROM play
         WHERE started_at >= ?1 AND started_at < ?2
         ORDER BY started_at ASC, play_id ASC",
    )?;
    let rows = stmt.query_map(params![start_ms, end_ms], |row| {
        let failures_json: String = row.get(25)?;
        let file_failures: Vec<FileFailure> = serde_json::from_str(&failures_json)
            .ok()
            .unwrap_or_default();
        let saw_start = row.get::<_, i64>(34)? != 0;
        Ok(DayPlay {
            record: PlayRecord {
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
            },
            saw_start,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

struct PersonAccum {
    person: String,
    titles: BTreeSet<String>,
    plays: usize,
    duration_ms: u64,
}

fn fill_play_sections(
    report: &mut DayReport,
    plays: &[DayPlay],
    multiple_households: bool,
    zone: &TimeZone,
) {
    let mut first_pics = Vec::new();
    let mut by_person: BTreeMap<(String, String), PersonAccum> = BTreeMap::new();

    for entry in plays {
        let play = &entry.record;
        report.plays.started += 1;
        let gave_picture =
            play.first_picture_ms.is_some() || entry.saw_start || play.position_ms > 0;
        if gave_picture {
            report.plays.with_picture += 1;
        }
        if let Some(ms) = play.first_picture_ms {
            first_pics.push(ms);
        }

        let person = person_label(play, multiple_households);
        let device = if play.device_name.is_empty() {
            safe(&play.device_id)
        } else {
            safe(&play.device_name)
        };
        let title = format_play_title(play);
        let time = fmt_hm(play.started_at, zone);

        if gave_picture {
            let watched_ms = estimate_watch_ms(play);
            let slot = by_person
                .entry((play.household.clone(), play.profile_id.clone()))
                .or_insert_with(|| PersonAccum {
                    person: person.clone(),
                    titles: BTreeSet::new(),
                    plays: 0,
                    duration_ms: 0,
                });
            slot.titles.insert(play.title_id.clone());
            slot.plays += 1;
            slot.duration_ms = slot.duration_ms.saturating_add(watched_ms);
        }

        let has_error = play.outcome == "failed"
            || play.fail_reason.is_some()
            || !play.file_failures.is_empty();
        let waited_raw = play.updated_at.saturating_sub(play.started_at).max(0);
        let left_short_on_error = gave_picture
            && play.outcome != "finished"
            && has_error
            && (play.position_ms <= u64::try_from(LEFT_ON_ERROR_MAX_MS).unwrap_or(60_000)
                || waited_raw <= LEFT_ON_ERROR_MAX_MS);
        if !gave_picture || left_short_on_error {
            let waited_ms = if play.outcome == "lost" && !gave_picture {
                u64::try_from(waited_raw.saturating_sub(LOST_PLAY_MS).max(0)).unwrap_or(0)
            } else {
                u64::try_from(waited_raw).unwrap_or(0)
            };
            report.failed_plays.push(FailedPlayItem {
                at_ms: play.started_at,
                time: time.clone(),
                person: person.clone(),
                device: device.clone(),
                title: title.clone(),
                reason: plain_fail_reason(play),
                waited_ms,
            });
        }

        if play.stall_ms > STALL_REPORT_MIN_MS {
            report.stalls.push(StallItem {
                at_ms: play.started_at,
                time: time.clone(),
                person: person.clone(),
                device: device.clone(),
                title: title.clone(),
                count: play.stall_count,
                total_ms: play.stall_ms,
            });
        }

        if play.files_tried > 1 || !play.file_failures.is_empty() {
            report.versions.push(VersionItem {
                at_ms: play.started_at,
                time,
                person,
                device,
                title,
                files_tried: play.files_tried.max(1),
                kind: describe_version_change(play),
            });
        }
    }

    first_pics.sort_unstable();
    if !first_pics.is_empty() {
        report.plays.middle_first_picture_ms = first_pics.get(first_pics.len() / 2).copied();
        report.plays.slowest_first_picture_ms = first_pics.last().copied();
    }

    report.who_watched = by_person
        .into_iter()
        .map(|((household, _), accum)| PersonWatch {
            person: accum.person,
            household: safe(&household),
            titles: accum.titles.len(),
            plays: accum.plays,
            duration_ms: accum.duration_ms,
        })
        .collect();
    report.who_watched.sort_by(|left, right| {
        right
            .duration_ms
            .cmp(&left.duration_ms)
            .then_with(|| right.titles.cmp(&left.titles))
            .then_with(|| left.person.cmp(&right.person))
    });
}

fn estimate_watch_ms(play: &PlayRecord) -> u64 {
    let raw_wall =
        u64::try_from(play.updated_at.saturating_sub(play.started_at).max(0)).unwrap_or(0);
    let wall_ms = if play.outcome == "lost" {
        raw_wall.saturating_sub(u64::try_from(LOST_PLAY_MS).unwrap_or(0))
    } else {
        raw_wall.saturating_sub(play.first_picture_ms.unwrap_or(0))
    };
    if play.position_ms > 0 && wall_ms > 0 {
        play.position_ms.min(wall_ms)
    } else if play.position_ms > 0 {
        play.position_ms
    } else {
        wall_ms
    }
}

fn person_label(play: &PlayRecord, include_household: bool) -> String {
    let base = match play.profile_name.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() => safe(name),
        _ => safe(&play.profile_id),
    };
    if include_household && !play.household.is_empty() {
        format!("{base} ({})", safe(&play.household))
    } else {
        base
    }
}

fn format_play_title(play: &PlayRecord) -> String {
    let base = safe(play.title_name.as_deref().unwrap_or(play.title_id.as_str()));
    match (play.season, play.episode) {
        (Some(season), Some(episode)) => format!("{base} S{season:02}E{episode:02}"),
        _ => base,
    }
}

fn plain_fail_reason(play: &PlayRecord) -> String {
    let raw = play
        .fail_reason
        .as_deref()
        .or_else(|| play.file_failures.last().map(|fail| fail.reason.as_str()));
    match raw {
        Some("no_streams") => "no version found".to_owned(),
        Some("not_playable") => "no version this device can play".to_owned(),
        Some("not_ready") => "could not be fetched".to_owned(),
        Some("fetching_back") => "left while still fetching".to_owned(),
        Some("back") => match play.file_failures.last() {
            Some(fail) => format!("left after {}", safe(&fail.reason)),
            None => "left before picture".to_owned(),
        },
        Some("error" | "no_picture" | "no_playable_file") => match play.file_failures.last() {
            Some(fail) => safe(&fail.reason),
            None => "did not start".to_owned(),
        },
        Some(other) if !other.is_empty() => safe(other),
        _ => match play.outcome.as_str() {
            "left" => "left before picture".to_owned(),
            "lost" => "stopped reporting before picture".to_owned(),
            _ => "no picture".to_owned(),
        },
    }
}

fn describe_version_change(play: &PlayRecord) -> String {
    let rejected = play
        .file_failures
        .iter()
        .any(|fail| fail.reason == "rejected");
    let failed_reasons: Vec<String> = play
        .file_failures
        .iter()
        .filter(|fail| fail.reason != "rejected")
        .map(|fail| safe(&fail.reason))
        .collect();
    if rejected && !failed_reasons.is_empty() {
        format!(
            "tried another one; moved on after {}",
            failed_reasons.join(", ")
        )
    } else if rejected {
        "pressed Try another one".to_owned()
    } else if !failed_reasons.is_empty() {
        format!("moved on after {}", failed_reasons.join(", "))
    } else {
        "changed version or quality".to_owned()
    }
}

fn query_look_ahead(
    conn: &Connection,
    cache_conn: Option<&Connection>,
    start_ms: i64,
    end_ms: i64,
) -> StoreResult<Option<LookAheadSummary>> {
    if !has_table(conn, "look_ahead")? {
        return Ok(None);
    }
    let mut stmt = conn.prepare(
        "SELECT household, title_id, season, episode, outcome, ms
         FROM look_ahead
         WHERE at_ms >= ?1 AND at_ms < ?2
         ORDER BY at_ms ASC, id ASC",
    )?;
    let mut durations = Vec::new();
    let mut nothing_set = BTreeSet::new();
    let mut rows = stmt.query(params![start_ms, end_ms])?;
    while let Some(row) = rows.next()? {
        let household: String = row.get(0)?;
        let title_id: String = row.get(1)?;
        let season = u32::try_from(row.get::<_, i64>(2)?.max(0)).unwrap_or(0);
        let episode = u32::try_from(row.get::<_, i64>(3)?.max(0)).unwrap_or(0);
        let outcome: String = row.get(4)?;
        let ms = u64::try_from(row.get::<_, i64>(5)?.max(0)).unwrap_or(0);
        durations.push(ms);
        if outcome == "nothing" {
            let name = resolve_cached_title_name(cache_conn, &household, &title_id)
                .unwrap_or_else(|| safe(&title_id));
            let label = if season > 0 && episode > 0 {
                format!("{name} S{season:02}E{episode:02}")
            } else {
                name
            };
            nothing_set.insert(label);
        }
    }
    if durations.is_empty() {
        return Ok(None);
    }
    durations.sort_unstable();
    Ok(Some(LookAheadSummary {
        count: durations.len(),
        middle_ms: durations.get(durations.len() / 2).copied(),
        slowest_ms: durations.last().copied(),
        nothing_titles: nothing_set.into_iter().collect(),
    }))
}

fn resolve_cached_title_name(
    cache_conn: Option<&Connection>,
    household: &str,
    title_id: &str,
) -> Option<String> {
    let conn = cache_conn?;
    let body: Option<String> = if title_id.starts_with("aio-") {
        conn.query_row(
            "SELECT body FROM household_title WHERE household = ?1 AND id = ?2",
            [household, title_id],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten()
    } else {
        conn.query_row("SELECT body FROM title WHERE id = ?1", [title_id], |row| {
            row.get(0)
        })
        .optional()
        .ok()
        .flatten()
    };
    let parsed: serde_json::Value = serde_json::from_str(&body?).ok()?;
    let name = parsed.get("name")?.as_str()?.trim();
    (!name.is_empty()).then(|| safe(name))
}

fn query_slow_screens(
    conn: &Connection,
    start_ms: i64,
    end_ms: i64,
) -> StoreResult<Vec<SlowScreenItem>> {
    if !has_table(conn, "slow_request")? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT route, count(*), max(ms)
         FROM slow_request
         WHERE at_ms >= ?1 AND at_ms < ?2 AND ms > ?3
         GROUP BY route
         ORDER BY max(ms) DESC, count(*) DESC, route ASC",
    )?;
    let rows = stmt.query_map(params![start_ms, end_ms, SLOW_SCREEN_MIN_MS], |row| {
        Ok(SlowScreenItem {
            route: safe(&row.get::<_, String>(0)?),
            count: u64::try_from(row.get::<_, i64>(1)?.max(0)).unwrap_or(0),
            slowest_ms: u64::try_from(row.get::<_, i64>(2)?.max(0)).unwrap_or(0),
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn query_day_troubles(
    conn: &Connection,
    start_ms: i64,
    end_ms: i64,
) -> StoreResult<Vec<DayTroubleItem>> {
    if !has_table(conn, "trouble")? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT id, kind, status, build, message, stack, screen, words,
                first_at, last_at, count, told_at, told_count, done_at, done_note,
                household, device_id, devices_json, play_summary_json
         FROM trouble
         WHERE (first_at >= ?1 AND first_at < ?2) OR (last_at >= ?1 AND last_at < ?2)
         ORDER BY count DESC, id ASC",
    )?;
    let rows = stmt.query_map(params![start_ms, end_ms], |row| {
        let devices_json: String = row.get(17)?;
        let play_summary_json: Option<String> = row.get(18)?;
        Ok(TroubleRecord {
            id: row.get(0)?,
            kind: row.get(1)?,
            status: row.get(2)?,
            build: row.get(3)?,
            message: row.get(4)?,
            stack: row.get(5)?,
            screen: row.get(6)?,
            words: row.get(7)?,
            first_at: row.get(8)?,
            last_at: row.get(9)?,
            count: u64::try_from(row.get::<_, i64>(10)?.max(0)).unwrap_or(0),
            told_at: row.get(11)?,
            told_count: u64::try_from(row.get::<_, i64>(12)?.max(0)).unwrap_or(0),
            done_at: row.get(13)?,
            done_note: row.get(14)?,
            household: row.get(15)?,
            device_id: row.get(16)?,
            devices: serde_json::from_str(&devices_json).ok().unwrap_or_default(),
            play_summary: play_summary_json.and_then(|text| serde_json::from_str(&text).ok()),
            trail: super::trouble::TroubleTrail::default(),
        })
    })?;
    let mut out = Vec::new();
    for item in rows {
        let rec = item?;
        out.push(DayTroubleItem {
            id: rec.short_id(),
            count: rec.count,
            summary: format_plain_line(&rec),
        });
    }
    Ok(out)
}

struct DeviceRow {
    device_name: String,
    build: Option<String>,
    player: Option<String>,
    updated_at: i64,
}

fn query_day_devices(
    conn: &Connection,
    start_ms: i64,
    end_ms: i64,
    zone: &TimeZone,
) -> StoreResult<Vec<DayDeviceItem>> {
    let mut seen_at: HashMap<String, i64> = HashMap::new();
    let mut fallback_name: HashMap<String, String> = HashMap::new();
    let mut fallback_player: HashMap<String, String> = HashMap::new();

    if has_table(conn, "play")? {
        let mut stmt = conn.prepare(
            "SELECT device_id, device_name, player, max(updated_at)
             FROM play
             WHERE started_at >= ?1 AND started_at < ?2
             GROUP BY device_id",
        )?;
        let mut rows = stmt.query(params![start_ms, end_ms])?;
        while let Some(row) = rows.next()? {
            let dev_id: String = row.get(0)?;
            let name: String = row.get(1)?;
            let player: Option<String> = row.get(2)?;
            let at_ms: i64 = row.get(3)?;
            seen_at
                .entry(dev_id.clone())
                .and_modify(|prev| *prev = (*prev).max(at_ms))
                .or_insert(at_ms);
            if !name.is_empty() {
                fallback_name.insert(dev_id.clone(), name);
            }
            if let Some(plr) = player {
                fallback_player.insert(dev_id, plr);
            }
        }
    }

    if has_table(conn, "app_entry")? {
        let mut stmt = conn.prepare(
            "SELECT device_id, max(received_at)
             FROM app_entry
             WHERE received_at >= ?1 AND received_at < ?2
             GROUP BY device_id",
        )?;
        let mut rows = stmt.query(params![start_ms, end_ms])?;
        while let Some(row) = rows.next()? {
            let dev_id: String = row.get(0)?;
            let at_ms: i64 = row.get(1)?;
            seen_at
                .entry(dev_id)
                .and_modify(|prev| *prev = (*prev).max(at_ms))
                .or_insert(at_ms);
        }
    }

    if has_table(conn, "device_info")? {
        let mut stmt = conn.prepare(
            "SELECT device_id, updated_at
             FROM device_info
             WHERE updated_at >= ?1 AND updated_at < ?2",
        )?;
        let mut rows = stmt.query(params![start_ms, end_ms])?;
        while let Some(row) = rows.next()? {
            let dev_id: String = row.get(0)?;
            let at_ms: i64 = row.get(1)?;
            seen_at
                .entry(dev_id)
                .and_modify(|prev| *prev = (*prev).max(at_ms))
                .or_insert(at_ms);
        }
    }

    let mut devices = Vec::new();
    let has_info = has_table(conn, "device_info")?;
    for (dev_id, day_seen) in seen_at {
        let info = if has_info {
            conn.query_row(
                "SELECT device_name, build, player, updated_at FROM device_info WHERE device_id = ?1",
                [&dev_id],
                |row| {
                    Ok(DeviceRow {
                        device_name: row.get(0)?,
                        build: row.get(1)?,
                        player: row.get(2)?,
                        updated_at: row.get(3)?,
                    })
                },
            )
            .optional()?
        } else {
            None
        };
        let fb_player = fallback_player.remove(&dev_id);
        let fb_name = fallback_name.remove(&dev_id);
        let (name, build, player, last_seen_ms) = match info {
            Some(row) => (
                if row.device_name.is_empty() {
                    fb_name.unwrap_or(dev_id)
                } else {
                    row.device_name
                },
                row.build.map(|val| safe(&val)),
                row.player.or(fb_player).map(|val| safe(&val)),
                day_seen.min(row.updated_at.max(day_seen)),
            ),
            None => (
                fb_name.unwrap_or(dev_id),
                None,
                fb_player.map(|val| safe(&val)),
                day_seen,
            ),
        };
        devices.push(DayDeviceItem {
            name: safe(&name),
            build,
            player,
            last_seen_ms,
            last_seen: fmt_hm(last_seen_ms, zone),
        });
    }
    devices.sort_by(|left, right| {
        right
            .last_seen_ms
            .cmp(&left.last_seen_ms)
            .then_with(|| left.name.cmp(&right.name))
    });
    Ok(devices)
}

// Formatting -----------------------------------------------------------------

fn write_plain(out: &mut impl Write, report: &DayReport, zone: &TimeZone) -> StoreResult<()> {
    writeln!(
        out,
        "{}",
        fit_line(
            &format!("{} ({})", report.date, report.zone),
            LINE_WIDTH_MAX
        )
    )?;
    if report.is_empty_day() {
        writeln!(out, "Nobody watched.")?;
        return Ok(());
    }

    // 1. Service uptime / restarts
    if let Some(since_ms) = report.service.running_since_ms {
        let ver = report
            .service
            .running_version
            .as_deref()
            .map(|text| format!(" (v{text})"))
            .unwrap_or_default();
        let since = fmt_date_hm(since_ms, &report.date, zone);
        writeln!(
            out,
            "{}",
            fit_line(
                &format!("Service running since {since}{ver}."),
                LINE_WIDTH_MAX
            )
        )?;
    }
    if !report.service.restarts.is_empty() || report.service.downtime_ms > 0 {
        for restart in &report.service.restarts {
            let kind = if restart.clean {
                "Restarted"
            } else {
                "Restarted (unclean)"
            };
            writeln!(
                out,
                "{}",
                fit_line(
                    &format!("  {} at {} (v{})", kind, restart.time, restart.version),
                    LINE_WIDTH_MAX
                )
            )?;
        }
        if report.service.downtime_ms > 0 {
            let down = if report.service.downtime_minutes == 0 {
                "less than 1 minute".to_owned()
            } else {
                plural(report.service.downtime_minutes, "minute", "minutes")
            };
            writeln!(
                out,
                "{}",
                fit_line(&format!("  Not running for {down}."), LINE_WIDTH_MAX)
            )?;
        }
    }

    // 2. Who watched
    if report.who_watched.is_empty() && report.plays.started == 0 {
        writeln!(out, "\nNobody watched.")?;
    } else if !report.who_watched.is_empty() {
        writeln!(out, "\nWho watched")?;
        for person in &report.who_watched {
            let titles = plural(person.titles as u64, "title", "titles");
            let dur = fmt_watch_duration(person.duration_ms);
            writeln!(
                out,
                "{}",
                fit_line(
                    &format!("  {}: {titles}, {dur}", person.person),
                    LINE_WIDTH_MAX
                )
            )?;
        }
    }

    // 3. Plays
    if report.plays.started > 0 {
        writeln!(out, "\nPlays")?;
        let timing = match (
            report.plays.middle_first_picture_ms,
            report.plays.slowest_first_picture_ms,
        ) {
            (Some(mid), Some(slow)) => format!(
                "; time to picture: middle {}, slowest {}",
                fmt_short_ms(mid),
                fmt_short_ms(slow)
            ),
            _ => String::new(),
        };
        writeln!(
            out,
            "{}",
            fit_line(
                &format!(
                    "  {} started, {} gave a picture{timing}",
                    report.plays.started, report.plays.with_picture
                ),
                LINE_WIDTH_MAX
            )
        )?;
    }

    // 4. Failed or left within a minute because of an error
    if !report.failed_plays.is_empty() {
        writeln!(out, "\nDid not play")?;
        for item in &report.failed_plays {
            let line = format!(
                "  {}  {} on {} — {} ({}, waited {})",
                item.time,
                item.person,
                item.device,
                item.title,
                item.reason,
                fmt_short_ms(item.waited_ms)
            );
            writeln!(out, "{}", fit_line(&line, LINE_WIDTH_MAX))?;
        }
    }

    // 5. Stalls (> 5 s together)
    if !report.stalls.is_empty() {
        writeln!(out, "\nStalls (over 5 s)")?;
        for item in &report.stalls {
            let count = plural(u64::from(item.count), "stall", "stalls");
            let line = format!(
                "  {}  {} on {} — {}: {count}, {} together",
                item.time,
                item.person,
                item.device,
                item.title,
                fmt_short_ms(item.total_ms)
            );
            writeln!(out, "{}", fit_line(&line, LINE_WIDTH_MAX))?;
        }
    }

    // 6. Versions
    if !report.versions.is_empty() {
        writeln!(out, "\nVersions")?;
        for item in &report.versions {
            let line = format!(
                "  {}  {} on {} — {} ({}, {} tried)",
                item.time, item.person, item.device, item.title, item.kind, item.files_tried
            );
            writeln!(out, "{}", fit_line(&line, LINE_WIDTH_MAX))?;
        }
    }

    // 7. Looking ahead
    if let Some(ahead) = &report.look_ahead {
        writeln!(out, "\nLooking ahead")?;
        let timing = match (ahead.middle_ms, ahead.slowest_ms) {
            (Some(mid), Some(slow)) => format!(
                " (middle {}, slowest {})",
                fmt_short_ms(mid),
                fmt_short_ms(slow)
            ),
            _ => String::new(),
        };
        let count = plural(ahead.count as u64, "look-up", "look-ups");
        writeln!(
            out,
            "{}",
            fit_line(&format!("  {count}{timing}"), LINE_WIDTH_MAX)
        )?;
        if !ahead.nothing_titles.is_empty() {
            writeln!(
                out,
                "{}",
                fit_line(
                    &format!("  Nothing to play: {}", ahead.nothing_titles.join(", ")),
                    LINE_WIDTH_MAX
                )
            )?;
        }
    }

    // 8. Slow screens & errors in the app
    if !report.slow_screens.is_empty() || !report.troubles.is_empty() {
        writeln!(out, "\nSlow screens and errors")?;
        for screen in &report.slow_screens {
            let times = plural(screen.count, "time", "times");
            let line = format!(
                "  Slow {}: {times}, slowest {}",
                screen.route,
                fmt_short_ms(screen.slowest_ms)
            );
            writeln!(out, "{}", fit_line(&line, LINE_WIDTH_MAX))?;
        }
        for trouble in &report.troubles {
            let line = if trouble.count > 1 {
                format!("  {}: {}", trouble.id, trouble.summary)
            } else {
                format!("  {} (1x): {}", trouble.id, trouble.summary)
            };
            writeln!(out, "{}", fit_line(&line, LINE_WIDTH_MAX))?;
        }
    }

    // 9. Devices
    if !report.devices.is_empty() {
        writeln!(out, "\nDevices")?;
        for device in &report.devices {
            let build = device.build.as_deref().unwrap_or("-");
            let player = device.player.as_deref().unwrap_or("-");
            let line = format!(
                "  {}  build {}  player {}  last seen {}",
                device.name, build, player, device.last_seen
            );
            writeln!(out, "{}", fit_line(&line, LINE_WIDTH_MAX))?;
        }
    }

    Ok(())
}

/// One-line summary for a phone message: never includes any title, person name, or device name.
fn format_short(report: &DayReport) -> String {
    if report.is_empty_day() {
        return "Nobody watched.".to_owned();
    }
    let mut parts = Vec::new();
    if report.plays.started > 0 {
        let timing = match (
            report.plays.middle_first_picture_ms,
            report.plays.slowest_first_picture_ms,
        ) {
            (Some(mid), Some(slow)) => format!(
                " (middle {}, slowest {})",
                fmt_short_ms(mid),
                fmt_short_ms(slow)
            ),
            _ => String::new(),
        };
        parts.push(format!(
            "{} started, {} with a picture{timing}",
            report.plays.started, report.plays.with_picture
        ));
        if !report.failed_plays.is_empty() {
            parts.push(format!("{} did not play", report.failed_plays.len()));
        }
    } else {
        parts.push("Nobody watched".to_owned());
    }
    if !report.stalls.is_empty() {
        parts.push(format!("{} stalled", report.stalls.len()));
    }
    if !report.troubles.is_empty() {
        parts.push(plural(report.troubles.len() as u64, "error", "errors"));
    }
    if !report.service.restarts.is_empty() {
        parts.push(plural(
            report.service.restarts.len() as u64,
            "restart",
            "restarts",
        ));
    }
    if let Some(ahead) = &report.look_ahead {
        parts.push(format!("{} looked ahead", ahead.count));
    }
    parts.join(", ")
}

fn fmt_hm(at_ms: i64, zone: &TimeZone) -> String {
    let stamp = Timestamp::from_millisecond(at_ms).unwrap_or(Timestamp::UNIX_EPOCH);
    let local = zone.to_datetime(stamp);
    format!("{:02}:{:02}", local.hour(), local.minute())
}

fn fmt_date_hm(at_ms: i64, same_day: &str, zone: &TimeZone) -> String {
    let stamp = Timestamp::from_millisecond(at_ms).unwrap_or(Timestamp::UNIX_EPOCH);
    let local = zone.to_datetime(stamp);
    let day = local.date().to_string();
    if day == same_day {
        format!("{:02}:{:02}", local.hour(), local.minute())
    } else {
        format!("{day} {:02}:{:02}", local.hour(), local.minute())
    }
}

fn fmt_short_ms(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        let secs = (ms + 500) / 1_000;
        format!("{secs} s")
    } else {
        let total_secs = (ms + 500) / 1_000;
        let mins = total_secs / 60;
        let secs = total_secs % 60;
        if secs == 0 {
            format!("{mins} m")
        } else {
            format!("{mins} m {secs} s")
        }
    }
}

fn fmt_watch_duration(ms: u64) -> String {
    let mins = (ms + 30_000) / 60_000;
    if mins == 0 {
        "under 1 min".to_owned()
    } else if mins < 60 {
        format!("{mins} min")
    } else {
        let hours = mins / 60;
        let rem = mins % 60;
        if rem == 0 {
            format!("{hours} h")
        } else {
            format!("{hours} h {rem} min")
        }
    }
}

fn plural(count: u64, singular: &str, plural_word: &str) -> String {
    if count == 1 {
        format!("1 {singular}")
    } else {
        format!("{count} {plural_word}")
    }
}
