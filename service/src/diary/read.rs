//! `couch admin` reading and closing commands for `diary.db`.
use std::{collections::BTreeSet, io::Write, path::Path};

use jiff::Timestamp;
use serde::Serialize;

use crate::{
    error::{StoreError, StoreResult},
    store::now_ms,
};

use super::{
    ingest::{clean_terminal_text, is_unsafe_terminal_char, scrub_text},
    store::{
        DAY_MS, DIARY_FILE, DiaryOverview, RouteAggregate, diary_overview, get_trouble, list_plays,
        list_troubles, mark_trouble_done, open_diary_db,
    },
    trouble::{PlayRecord, TroubleRecord, format_plain_line, parse_trouble_id},
};

const HOUR_MS: i64 = 3_600_000;
const ADMIN_BUSY_MS: u32 = 2000;
/// Maximum lines emitted by `couch admin troubles --new`.
const NEW_TROUBLES_LINES_MAX: usize = 50;

fn safe(text: &str) -> String {
    clean_terminal_text(text, false)
}

/// Escapes raw control, direction and invisible characters as `\uXXXX` so `--json`
/// stays valid JSON while never emitting terminal escapes or bidirectional overrides to stdout.
pub(super) fn escape_json_for_terminal(raw: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(raw.len());
    for chr in raw.chars() {
        if chr != '\n' && is_unsafe_terminal_char(chr) {
            if write!(out, "\\u{:04x}", u32::from(chr)).is_err() {
                break;
            }
        } else {
            out.push(chr);
        }
    }
    out
}

fn problem(text: &str) -> StoreError {
    StoreError::Io(std::io::Error::other(text.to_owned()))
}

/// Handles `troubles`, `trouble`, `plays`, and `diary` subcommands of `couch admin`.
/// Returns `Ok(true)` if the command was handled, or `Ok(false)` if it belongs to `admin.rs`.
pub fn run(state_dir: &Path, words: &[&str], out: &mut impl Write) -> StoreResult<bool> {
    match words {
        ["troubles", rest @ ..] => {
            cmd_troubles(state_dir, rest, out)?;
            Ok(true)
        }
        ["trouble", rest @ ..] => {
            cmd_trouble(state_dir, rest, out)?;
            Ok(true)
        }
        ["plays", rest @ ..] => {
            cmd_plays(state_dir, rest, out)?;
            Ok(true)
        }
        ["diary", rest @ ..] => {
            cmd_diary(state_dir, rest, out)?;
            Ok(true)
        }
        ["day", rest @ ..] => {
            super::day::run(state_dir, rest, out)?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

#[derive(Serialize)]
struct TroubleJsonItem {
    id: String,
    kind: String,
    status: String,
    line: String,
    count: u64,
    first_at: i64,
    last_at: i64,
    told_at: Option<i64>,
    build: String,
    households: Vec<String>,
    profiles: Vec<String>,
    devices: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    screen: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    words: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    done_note: Option<String>,
}

fn cmd_troubles(state_dir: &Path, args: &[&str], out: &mut impl Write) -> StoreResult<()> {
    let mut only_new = false;
    let mut as_json = false;
    for &arg in args {
        match arg {
            "--new" => only_new = true,
            "--json" => as_json = true,
            _ => return Err(problem("usage: couch admin troubles [--new] [--json]")),
        }
    }
    let diary_path = state_dir.join(DIARY_FILE);
    if !diary_path.exists() {
        if as_json {
            writeln!(out, "[]")?;
        }
        return Ok(());
    }
    let (mut conn, _) = open_diary_db(&diary_path, ADMIN_BUSY_MS)?;
    let troubles = list_troubles(&mut conn, only_new, only_new)?;
    if as_json {
        let shown: &[TroubleRecord] = if only_new && troubles.len() > NEW_TROUBLES_LINES_MAX {
            troubles.get(..NEW_TROUBLES_LINES_MAX).unwrap_or(&troubles)
        } else {
            &troubles
        };
        let items: Vec<TroubleJsonItem> = shown.iter().map(trouble_to_json).collect();
        let json = escape_json_for_terminal(&serde_json::to_string_pretty(&items)?);
        writeln!(out, "{json}")?;
    } else if only_new && troubles.len() > NEW_TROUBLES_LINES_MAX {
        let show_count = NEW_TROUBLES_LINES_MAX.saturating_sub(1);
        for rec in troubles.iter().take(show_count) {
            let line = format_plain_line(rec);
            writeln!(
                out,
                "{:<6} {:<4} {} {:>4}x  {}",
                rec.short_id(),
                safe(&rec.status),
                fmt_time(rec.last_at),
                rec.count,
                line
            )?;
        }
        let more = troubles.len().saturating_sub(show_count);
        writeln!(
            out,
            "... and {more} more (run 'couch admin troubles' to see all)"
        )?;
    } else {
        for rec in &troubles {
            let line = format_plain_line(rec);
            writeln!(
                out,
                "{:<6} {:<4} {} {:>4}x  {}",
                rec.short_id(),
                safe(&rec.status),
                fmt_time(rec.last_at),
                rec.count,
                line
            )?;
        }
    }
    Ok(())
}

fn trouble_to_json(rec: &TroubleRecord) -> TroubleJsonItem {
    let households: BTreeSet<String> = rec
        .devices
        .iter()
        .map(|dev| safe(&dev.household))
        .filter(|text| !text.is_empty())
        .collect();
    let profiles: BTreeSet<String> = rec
        .devices
        .iter()
        .filter_map(|dev| dev.profile_id.as_deref().map(safe))
        .collect();
    let devices: BTreeSet<String> = rec
        .devices
        .iter()
        .map(|dev| {
            if dev.device_name.is_empty() {
                safe(&dev.device_id)
            } else {
                safe(&dev.device_name)
            }
        })
        .collect();
    TroubleJsonItem {
        id: rec.short_id(),
        kind: safe(&rec.kind),
        status: safe(&rec.status),
        line: format_plain_line(rec),
        count: rec.count,
        first_at: rec.first_at,
        last_at: rec.last_at,
        told_at: rec.told_at,
        build: safe(&rec.build),
        households: households.into_iter().collect(),
        profiles: profiles.into_iter().collect(),
        devices: devices.into_iter().collect(),
        screen: rec.screen.as_deref().map(safe),
        words: rec.words.as_deref().map(safe),
        done_note: rec.done_note.as_deref().map(safe),
    }
}

fn cmd_trouble(state_dir: &Path, args: &[&str], out: &mut impl Write) -> StoreResult<()> {
    let (raw_id, done_note, as_json) = match args {
        [id] => (*id, None, false),
        [id, "--json"] => (*id, None, true),
        [id, "--done", note] => (*id, Some(*note), false),
        _ => {
            return Err(problem(
                "usage: couch admin trouble <T-id> [--done \"what was repaired\"]",
            ));
        }
    };
    let id = parse_trouble_id(raw_id).ok_or_else(|| problem("no such trouble"))?;
    let diary_path = state_dir.join(DIARY_FILE);
    if !diary_path.exists() {
        return Err(problem("no such trouble"));
    }
    let (mut conn, _) = open_diary_db(&diary_path, ADMIN_BUSY_MS)?;

    if let Some(note_raw) = done_note {
        let note = scrub_text(note_raw, &[], 500, false);
        if note.is_empty() {
            return Err(problem("please say what was repaired after --done"));
        }
        if !mark_trouble_done(&mut conn, id, &note, now_ms())? {
            return Err(problem("no such trouble"));
        }
        writeln!(out, "Closed T-{id}.")?;
        return Ok(());
    }

    let Some(rec) = get_trouble(&conn, id)? else {
        return Err(problem("no such trouble"));
    };
    if as_json {
        let json = escape_json_for_terminal(&serde_json::to_string_pretty(&rec)?);
        writeln!(out, "{json}")?;
        return Ok(());
    }
    write_trouble_detail(out, &rec)
}

fn write_trouble_detail(out: &mut impl Write, rec: &TroubleRecord) -> StoreResult<()> {
    writeln!(
        out,
        "{} [{}] {}",
        rec.short_id(),
        safe(&rec.status),
        safe(&rec.kind)
    )?;
    writeln!(out, "Summary: {}", format_plain_line(rec))?;
    writeln!(
        out,
        "Seen:    first {} | last {} | count {}",
        fmt_time_secs(rec.first_at),
        fmt_time_secs(rec.last_at),
        rec.count
    )?;
    if !rec.build.is_empty() {
        writeln!(out, "Build:   {}", safe(&rec.build))?;
    }
    if let Some(told) = rec.told_at {
        writeln!(
            out,
            "Told:    {} (at count {})",
            fmt_time_secs(told),
            rec.told_count
        )?;
    }
    if let Some(done_at) = rec.done_at {
        let note = safe(rec.done_note.as_deref().unwrap_or(""));
        writeln!(out, "Done:    {} — {note}", fmt_time_secs(done_at))?;
    }
    if let Some(screen) = &rec.screen {
        writeln!(out, "Screen:  {}", safe(screen))?;
    }
    if let Some(words) = &rec.words {
        writeln!(out, "Words:   {}", safe(words))?;
    }
    writeln!(out, "Message: {}", safe(&rec.message))?;
    if let Some(stack) = &rec.stack {
        writeln!(out, "Stack:")?;
        for line in clean_terminal_text(stack, true).lines() {
            writeln!(out, "  {}", safe(line))?;
        }
    }

    if !rec.devices.is_empty() {
        writeln!(out, "\nDevices & people ({}):", rec.devices.len())?;
        for dev in &rec.devices {
            let household = safe(&dev.household);
            let who = match (&dev.profile_id, &dev.profile_name) {
                (Some(pid), Some(name)) if !name.is_empty() => {
                    format!("{household} / {} ({})", safe(pid), safe(name))
                }
                (Some(pid), _) => format!("{household} / {}", safe(pid)),
                _ => household,
            };
            let mut details = Vec::new();
            if let Some(val) = &dev.view {
                details.push(format!("view={}", safe(val)));
            }
            if let Some(val) = &dev.player {
                details.push(format!("player={}", safe(val)));
            }
            if let Some(val) = &dev.system {
                details.push(format!("system={}", safe(val)));
            }
            if let Some(val) = &dev.model {
                details.push(format!("model={}", safe(val)));
            }
            if let Some(val) = &dev.browser {
                details.push(format!("browser={}", safe(val)));
            }
            if let Some(val) = &dev.build {
                details.push(format!("build={}", safe(val)));
            }
            let tail = if details.is_empty() {
                String::new()
            } else {
                format!(" [{}]", details.join(", "))
            };
            writeln!(
                out,
                "  - {who} — {} ({}){tail}",
                safe(&dev.device_name),
                safe(&dev.device_id)
            )?;
        }
    }

    if let Some(app) = &rec.trail.app {
        let mut parts = Vec::new();
        for (label, val) in [
            ("build", &app.build),
            ("view", &app.view),
            ("player", &app.player),
            ("system", &app.system),
            ("model", &app.model),
            ("browser", &app.browser),
            ("screen", &app.screen),
            ("motion", &app.motion),
        ] {
            if let Some(text) = val {
                parts.push(format!("{label}={}", safe(text)));
            }
        }
        if let Some(skew) = rec.trail.clock_skew_ms {
            parts.push(format!("clock_skew={skew}ms"));
        }
        if !parts.is_empty() {
            writeln!(out, "\nApp: {}", parts.join(" "))?;
        }
    }

    if let Some(play) = &rec.trail.last_play {
        writeln!(out, "\nLast play:")?;
        write_play_block(out, play)?;
    }

    if !rec.trail.service_events.is_empty() {
        writeln!(
            out,
            "\nService events (5 min before, {}):",
            rec.trail.service_events.len()
        )?;
        for evt in &rec.trail.service_events {
            let err = evt
                .error
                .as_deref()
                .map(|key| format!(" err={}", safe(key)))
                .unwrap_or_default();
            let detail = evt
                .detail
                .as_deref()
                .map(|text| format!(" ({})", safe(text)))
                .unwrap_or_default();
            writeln!(
                out,
                "  {}  {}  {}  {}ms{err}{detail}",
                fmt_time_secs(evt.at_ms),
                evt.status,
                safe(&evt.route),
                evt.ms
            )?;
        }
    }

    if !rec.trail.entries.is_empty() {
        writeln!(
            out,
            "\nDevice trail ({} entries, oldest to newest):",
            rec.trail.entries.len()
        )?;
        for entry in &rec.trail.entries {
            let skew = entry
                .skew_ms
                .filter(|diff| diff.abs() >= 5_000)
                .map(|diff| format!(" skew={diff}ms"))
                .unwrap_or_default();
            writeln!(
                out,
                "  {}  {}{skew}  {}",
                fmt_time_secs(entry.received_at),
                safe(&entry.kind),
                safe(&entry.body.to_string())
            )?;
        }
    }
    Ok(())
}

fn cmd_plays(state_dir: &Path, args: &[&str], out: &mut impl Write) -> StoreResult<()> {
    let days: i64 = match args {
        [] => 7,
        ["--days", raw] => {
            let parsed: i64 = raw
                .parse()
                .map_err(|_| problem("usage: couch admin plays [--days 7]"))?;
            if !(1..=90).contains(&parsed) {
                return Err(problem("--days must be between 1 and 90"));
            }
            parsed
        }
        _ => return Err(problem("usage: couch admin plays [--days 7]")),
    };
    let diary_path = state_dir.join(DIARY_FILE);
    if !diary_path.exists() {
        writeln!(out, "No diary yet.")?;
        return Ok(());
    }
    let (conn, _) = open_diary_db(&diary_path, ADMIN_BUSY_MS)?;
    let since = now_ms().saturating_sub(days * DAY_MS);
    let plays = list_plays(&conn, since)?;
    writeln!(out, "Plays in the last {days} day(s): {}", plays.len())?;
    for play in &plays {
        write_play_line(out, play)?;
    }
    Ok(())
}

fn cmd_diary(state_dir: &Path, args: &[&str], out: &mut impl Write) -> StoreResult<()> {
    let hours: i64 = match args {
        [] => 24,
        ["--hours", raw] => {
            let parsed: i64 = raw
                .parse()
                .map_err(|_| problem("usage: couch admin diary [--hours 24]"))?;
            if !(1..=2160).contains(&parsed) {
                return Err(problem("--hours must be between 1 and 2160"));
            }
            parsed
        }
        _ => return Err(problem("usage: couch admin diary [--hours 24]")),
    };
    let diary_path = state_dir.join(DIARY_FILE);
    if !diary_path.exists() {
        writeln!(out, "No diary yet.")?;
        return Ok(());
    }
    let (conn, _) = open_diary_db(&diary_path, ADMIN_BUSY_MS)?;
    let since = now_ms().saturating_sub(hours * HOUR_MS);
    let overview = diary_overview(&conn, since)?;
    write_overview(out, hours, &overview)
}

fn write_overview(out: &mut impl Write, hours: i64, overview: &DiaryOverview) -> StoreResult<()> {
    writeln!(out, "Diary — last {hours} hour(s)")?;
    writeln!(
        out,
        "\nPlays: {} total ({} finished, {} left, {} failed, {} lost, {} active)",
        overview.plays_total,
        overview.plays_finished,
        overview.plays_left,
        overview.plays_failed,
        overview.plays_lost,
        overview.plays_active
    )?;
    match (overview.first_pic_p50_ms, overview.first_pic_max_ms) {
        (Some(p50), Some(worst)) => {
            writeln!(out, "  First picture: middle {p50}ms, worst {worst}ms")?;
        }
        _ => writeln!(out, "  First picture: none recorded")?,
    }
    writeln!(
        out,
        "  Stalls: {} plays stalled, {} stalls total ({}s together)",
        overview.stalled_plays,
        overview.stall_count_total,
        overview.stall_ms_total / 1000
    )?;

    writeln!(
        out,
        "\nRequests: {} total, {} failed",
        overview.requests_total, overview.requests_failed
    )?;
    if !overview.route_stats.is_empty() {
        writeln!(out, "  Slowest routes:")?;
        for route in overview.route_stats.iter().take(10) {
            write_bucket_line(out, route)?;
        }
    }
    if !overview.slow_requests.is_empty() {
        writeln!(
            out,
            "  Slow (>1s) or 5xx ({}):",
            overview.slow_requests.len()
        )?;
        for req in overview.slow_requests.iter().take(10) {
            let who = req
                .household
                .as_deref()
                .map_or_else(|| "-".to_owned(), safe);
            let err = req
                .error_key
                .as_deref()
                .map(|key| format!(" err={}", safe(key)))
                .unwrap_or_default();
            writeln!(
                out,
                "    {}  {}  {}  {}ms  {who}{err}",
                fmt_time_secs(req.at_ms),
                req.status,
                safe(&req.route),
                req.ms
            )?;
        }
    }

    if !overview.outward_stats.is_empty() {
        writeln!(out, "\nOutward calls:")?;
        for stat in &overview.outward_stats {
            write_bucket_line(out, stat)?;
        }
    }

    if !overview.outages.is_empty() {
        writeln!(out, "\nSources away / back ({}):", overview.outages.len())?;
        for row in &overview.outages {
            let detail = safe(row.detail.as_deref().unwrap_or(""));
            writeln!(
                out,
                "  {}  {}  {detail}",
                fmt_time_secs(row.at_ms),
                safe(&row.kind)
            )?;
        }
    } else {
        writeln!(out, "\nSources away: none")?;
    }

    if !overview.lifecycle.is_empty() || overview.dropped_total > 0 {
        writeln!(out, "\nService:")?;
        if overview.dropped_total > 0 {
            writeln!(
                out,
                "  Dropped diary items (all-time): {}",
                overview.dropped_total
            )?;
        }
        for row in overview.lifecycle.iter().take(10) {
            let detail = row
                .detail
                .as_deref()
                .map(|text| format!(" ({})", safe(text)))
                .unwrap_or_default();
            writeln!(
                out,
                "  {}  {}  v{}{detail}",
                fmt_time_secs(row.at_ms),
                safe(&row.kind),
                safe(&row.version)
            )?;
        }
    }

    writeln!(out, "\nOpen troubles: {}", overview.open_troubles.len())?;
    for rec in &overview.open_troubles {
        writeln!(
            out,
            "  {:<6} {} {:>4}x  {}",
            rec.short_id(),
            fmt_time(rec.last_at),
            rec.count,
            format_plain_line(rec)
        )?;
    }
    Ok(())
}

fn write_bucket_line(out: &mut impl Write, stat: &RouteAggregate) -> StoreResult<()> {
    let fails: String = if stat.fail_by_key.is_empty() {
        String::new()
    } else {
        let parts: Vec<String> = stat
            .fail_by_key
            .iter()
            .map(|(key, count)| format!("{}:{count}", safe(key)))
            .collect();
        format!("  fail=[{}]", parts.join(", "))
    };
    writeln!(
        out,
        "    {:<28} n={:<6} p50={}ms p95={}ms max={}ms{fails}",
        safe(&stat.key),
        stat.count,
        stat.p50_ms,
        stat.p95_ms,
        stat.max_ms
    )?;
    Ok(())
}

fn write_play_line(out: &mut impl Write, play: &PlayRecord) -> StoreResult<()> {
    let title = format_play_title(play);
    let household = safe(&play.household);
    let who = match &play.profile_name {
        Some(name) if !name.is_empty() => format!("{household} ({})", safe(name)),
        _ => format!("{household} / {}", safe(&play.profile_id)),
    };
    let player = play
        .player
        .as_deref()
        .map(|name| format!("/{}", safe(name)))
        .unwrap_or_default();
    let first_pic = play
        .first_picture_ms
        .map_or_else(|| "-".to_owned(), |ms| format!("{ms}ms"));
    let file = format_file_spec(play);
    let progress = format_progress(play.position_ms, play.duration_ms);
    let stalls = if play.stall_count > 0 {
        format!(" stalls={}({}s)", play.stall_count, play.stall_ms / 1000)
    } else {
        String::new()
    };
    let langs = match (&play.audio_lang, &play.subtitle_lang) {
        (Some(aud), Some(sub)) => format!(" lang={}/{}", safe(aud), safe(sub)),
        (Some(aud), None) => format!(" lang={}", safe(aud)),
        (None, Some(sub)) => format!(" sub={}", safe(sub)),
        (None, None) => String::new(),
    };
    let from = play
        .started_from
        .as_deref()
        .map(|src| format!(" from={}", safe(src)))
        .unwrap_or_default();
    writeln!(
        out,
        "{}  {:<8}  {who} on {}{player}  {title}{from}  1st={first_pic}  files={}  [{file}]{langs}{stalls}  pos={progress}",
        fmt_time(play.started_at),
        safe(&play.outcome),
        safe(&play.device_name),
        play.files_tried,
    )?;
    if !play.file_failures.is_empty() {
        let reasons: Vec<String> = play
            .file_failures
            .iter()
            .map(|fail| safe(&fail.reason))
            .collect();
        writeln!(out, "    file failures: {}", reasons.join(", "))?;
    }
    Ok(())
}

fn write_play_block(out: &mut impl Write, play: &PlayRecord) -> StoreResult<()> {
    writeln!(
        out,
        "  Title:    {} ({})",
        format_play_title(play),
        safe(&play.title_id)
    )?;
    writeln!(
        out,
        "  Who:      {} / {} on {} ({}){}",
        safe(&play.household),
        safe(&play.profile_id),
        safe(&play.device_name),
        safe(&play.device_id),
        play.player
            .as_deref()
            .map(|name| format!(", player={}", safe(name)))
            .unwrap_or_default()
    )?;
    writeln!(
        out,
        "  When:     {} | outcome={}{}",
        fmt_time_secs(play.started_at),
        safe(&play.outcome),
        play.started_from
            .as_deref()
            .map(|src| format!(" | from={}", safe(src)))
            .unwrap_or_default()
    )?;
    writeln!(
        out,
        "  Timing:   first_picture={} | progress={} | stalls={} ({}ms)",
        play.first_picture_ms
            .map_or_else(|| "none".to_owned(), |ms| format!("{ms}ms")),
        format_progress(play.position_ms, play.duration_ms),
        play.stall_count,
        play.stall_ms
    )?;
    writeln!(
        out,
        "  File:     {} | tried={} | audio={} | sub={}",
        format_file_spec(play),
        play.files_tried,
        play.audio_lang
            .as_deref()
            .map_or_else(|| "-".to_owned(), safe),
        play.subtitle_lang
            .as_deref()
            .map_or_else(|| "-".to_owned(), safe)
    )?;
    if let Some(reason) = &play.fail_reason {
        writeln!(out, "  Reason:   {}", safe(reason))?;
    }
    if !play.file_failures.is_empty() {
        writeln!(out, "  Tried & failed ({}):", play.file_failures.len())?;
        for fail in &play.file_failures {
            let mut tags = Vec::new();
            if let Some(val) = &fail.quality {
                tags.push(safe(val));
            }
            if let Some(val) = &fail.video_codec {
                tags.push(safe(val));
            }
            if let Some(val) = &fail.audio_codec {
                tags.push(safe(val));
            }
            if let Some(val) = &fail.container {
                tags.push(safe(val));
            }
            if fail.is_hdr == Some(true) {
                tags.push("hdr".to_owned());
            }
            let spec = if tags.is_empty() {
                String::new()
            } else {
                format!(" [{}]", tags.join(" "))
            };
            writeln!(
                out,
                "    - {}  {}{spec}",
                fmt_time_secs(fail.at_ms),
                safe(&fail.reason)
            )?;
        }
    }
    Ok(())
}

fn format_play_title(play: &PlayRecord) -> String {
    let base = safe(play.title_name.as_deref().unwrap_or(play.title_id.as_str()));
    match (play.season, play.episode) {
        (Some(season), Some(episode)) => format!("{base} S{season:02}E{episode:02}"),
        _ => base,
    }
}

fn format_file_spec(play: &PlayRecord) -> String {
    let mut parts = Vec::new();
    if let Some(val) = &play.quality {
        parts.push(safe(val));
    }
    if let Some(val) = &play.video_codec {
        parts.push(safe(val));
    }
    if let Some(val) = &play.audio_codec {
        parts.push(safe(val));
    }
    if let Some(val) = &play.container {
        parts.push(safe(val));
    }
    if play.is_hdr == Some(true) {
        parts.push("hdr".to_owned());
    }
    if let Some(bytes) = play.size_bytes {
        parts.push(format_bytes(bytes));
    }
    if let Some(val) = &play.release {
        parts.push(safe(val));
    }
    if let Some(instant) = play.is_instant {
        parts.push(if instant { "instant" } else { "cached=no" }.to_owned());
    }
    if parts.is_empty() {
        "-".to_owned()
    } else {
        parts.join(" ")
    }
}

fn format_bytes(bytes: u64) -> String {
    const GIB: u64 = 1024 * 1024 * 1024;
    const MIB: u64 = 1024 * 1024;
    if bytes >= GIB {
        format!("{:.1}GB", bytes as f64 / GIB as f64)
    } else if bytes >= MIB {
        format!("{}MB", bytes / MIB)
    } else {
        format!("{}KB", bytes / 1024)
    }
}

fn format_progress(pos_ms: u64, dur_ms: Option<u64>) -> String {
    let pos_m = pos_ms / 60_000;
    let pos_s = (pos_ms / 1000) % 60;
    match dur_ms {
        Some(dur) if dur > 0 => {
            let dur_m = dur / 60_000;
            let pct = pos_ms.saturating_mul(100) / dur;
            format!("{pos_m}m{pos_s:02}s/{dur_m}m ({pct}%)")
        }
        _ => format!("{pos_m}m{pos_s:02}s"),
    }
}

fn fmt_time(at_ms: i64) -> String {
    let at = Timestamp::from_millisecond(at_ms).unwrap_or(Timestamp::UNIX_EPOCH);
    at.to_string()
        .chars()
        .take(16)
        .collect::<String>()
        .replace('T', " ")
}

fn fmt_time_secs(at_ms: i64) -> String {
    let at = Timestamp::from_millisecond(at_ms).unwrap_or(Timestamp::UNIX_EPOCH);
    at.to_string()
        .chars()
        .take(19)
        .collect::<String>()
        .replace('T', " ")
}
