//! Pure calendar and daylight-saving rules for event time zones.
use jiff::{Timestamp, ToSpan, civil::Date, tz::TimeZone};

pub(super) const HOUR_MS: i64 = 3_600_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Zone {
    Utc,
    /// Central European Time: CET (+1) / CEST (+2), EU rule.
    Europe,
    /// United Kingdom: GMT (+0) / BST (+1), UK rule.
    Britain,
    /// US Eastern Time (New York): EST (-5) / EDT (-4), US rule.
    UsEast,
    /// Australia/Sydney: AEST (+10) / AEDT (+11), NSW rule.
    Sydney,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TimeZoneSpec {
    Zone(Zone),
    FixedOffsetMs(i64),
}

pub(super) fn zone_for_list(list: &str) -> Zone {
    match list {
        "GB" | "IE" | "PT" => Zone::Britain,
        "US" | "CA" => Zone::UsEast,
        "AU" => Zone::Sydney,
        "AL" | "AT" | "BA" | "BE" | "CH" | "CZ" | "DE" | "DK" | "ES" | "FR" | "HR" | "HU"
        | "IT" | "LU" | "ME" | "NL" | "NO" | "PL" | "RS" | "SE" | "SI" | "SK" => Zone::Europe,
        _ => Zone::Utc,
    }
}

pub(super) fn parse_tz_abbrev(token: &str) -> Option<TimeZoneSpec> {
    match token.to_ascii_uppercase().as_str() {
        "UTC" | "GMT" => Some(TimeZoneSpec::FixedOffsetMs(0)),
        "BST" | "CET" => Some(TimeZoneSpec::FixedOffsetMs(HOUR_MS)),
        "CEST" => Some(TimeZoneSpec::FixedOffsetMs(2 * HOUR_MS)),
        "EST" => Some(TimeZoneSpec::FixedOffsetMs(-5 * HOUR_MS)),
        "EDT" => Some(TimeZoneSpec::FixedOffsetMs(-4 * HOUR_MS)),
        "ET" => Some(TimeZoneSpec::Zone(Zone::UsEast)),
        "UK" => Some(TimeZoneSpec::Zone(Zone::Britain)),
        "AEST" => Some(TimeZoneSpec::FixedOffsetMs(10 * HOUR_MS)),
        "AEDT" => Some(TimeZoneSpec::FixedOffsetMs(11 * HOUR_MS)),
        _ => None,
    }
}

/// Converts a wall-clock date and time in `spec` into UTC epoch milliseconds.
pub(super) fn wall_to_utc_ms(
    year: i16,
    month: i8,
    day: i8,
    hour: i8,
    minute: i8,
    second: i8,
    spec: TimeZoneSpec,
) -> Option<i64> {
    let date = Date::new(year, month, day).ok()?;
    let wall_ms = TimeZone::UTC
        .to_timestamp(date.at(hour, minute, second, 0))
        .ok()?
        .as_millisecond();
    let offset_ms = match spec {
        TimeZoneSpec::FixedOffsetMs(offset) => offset,
        TimeZoneSpec::Zone(zone) => zone_offset_wall_ms(zone, year, wall_ms),
    };
    Some(wall_ms - offset_ms)
}

/// Picks the year (`now_year - 1`, `now_year`, `now_year + 1`) that puts `(month, day, ...)`
/// closest to `now_ms`.
pub(super) fn closest_year_to_utc_ms(
    now_ms: i64,
    month: i8,
    day: i8,
    hour: i8,
    minute: i8,
    second: i8,
    spec: TimeZoneSpec,
) -> Option<i64> {
    let now_ts = Timestamp::from_millisecond(now_ms).ok()?;
    let now_year = TimeZone::UTC.to_datetime(now_ts).year();
    let mut best: Option<(i64, i64)> = None;
    for delta in [-1_i16, 0, 1] {
        let Some(candidate_year) = now_year.checked_add(delta) else {
            continue;
        };
        let Some(utc_ms) = wall_to_utc_ms(candidate_year, month, day, hour, minute, second, spec)
        else {
            continue;
        };
        let distance = utc_ms.abs_diff(now_ms);
        let distance_i64 = i64::try_from(distance).unwrap_or(i64::MAX);
        if best.is_none_or(|(held_dist, _)| distance_i64 < held_dist) {
            best = Some((distance_i64, utc_ms));
        }
    }
    best.map(|(_, utc_ms)| utc_ms)
}

fn zone_offset_wall_ms(zone: Zone, year: i16, wall_ms: i64) -> i64 {
    match zone {
        Zone::Utc => 0,
        Zone::Europe => eu_offset_wall_ms(year, wall_ms),
        Zone::Britain => uk_offset_wall_ms(year, wall_ms),
        Zone::UsEast => us_east_offset_wall_ms(year, wall_ms),
        Zone::Sydney => sydney_offset_wall_ms(year, wall_ms),
    }
}

/// Last Sunday of `month` (a 31-day month: March or October) at `hour:00:00` as UTC-tagged ms.
fn last_sunday_ms(year: i16, month: i8, hour: i8) -> Option<i64> {
    let end = Date::new(year, month, 31).ok()?;
    let back = end.weekday().to_sunday_zero_offset();
    let sunday = end.checked_sub(i64::from(back).days()).ok()?;
    TimeZone::UTC
        .to_timestamp(sunday.at(hour, 0, 0, 0))
        .ok()
        .map(Timestamp::as_millisecond)
}

/// Nth Sunday (1-indexed) of `month` at `hour:00:00` as UTC-tagged ms.
fn nth_sunday_ms(year: i16, month: i8, nth: i64, hour: i8) -> Option<i64> {
    let first = Date::new(year, month, 1).ok()?;
    let offset = i64::from(first.weekday().to_sunday_zero_offset());
    let days_to_first_sun = (7 - offset) % 7;
    let total_days = days_to_first_sun + (nth - 1) * 7;
    let sunday = first.checked_add(total_days.days()).ok()?;
    TimeZone::UTC
        .to_timestamp(sunday.at(hour, 0, 0, 0))
        .ok()
        .map(Timestamp::as_millisecond)
}

/// EU: last Sunday of March 01:00 UTC (02:00 CET -> 03:00 CEST)
/// until last Sunday of October 01:00 UTC (03:00 CEST -> 02:00 CET).
/// Repeated 02:00..02:59 in October is taken as the first (CEST) occurrence.
fn eu_offset_wall_ms(year: i16, wall_ms: i64) -> i64 {
    let (Some(spring_wall), Some(autumn_wall)) =
        (last_sunday_ms(year, 3, 3), last_sunday_ms(year, 10, 3))
    else {
        return HOUR_MS;
    };
    if wall_ms >= spring_wall && wall_ms < autumn_wall {
        2 * HOUR_MS
    } else {
        HOUR_MS
    }
}

/// UK: last Sunday of March 01:00 UTC (01:00 GMT -> 02:00 BST)
/// until last Sunday of October 01:00 UTC (02:00 BST -> 01:00 GMT).
/// Repeated 01:00..01:59 in October is taken as the first (BST) occurrence.
fn uk_offset_wall_ms(year: i16, wall_ms: i64) -> i64 {
    let (Some(spring_wall), Some(autumn_wall)) =
        (last_sunday_ms(year, 3, 2), last_sunday_ms(year, 10, 2))
    else {
        return 0;
    };
    if wall_ms >= spring_wall && wall_ms < autumn_wall {
        HOUR_MS
    } else {
        0
    }
}

/// US Eastern: 2nd Sunday of March 02:00 EST -> 03:00 EDT
/// until 1st Sunday of November 02:00 EDT -> 01:00 EST.
/// Repeated 01:00..01:59 in November is taken as the first (EDT) occurrence.
fn us_east_offset_wall_ms(year: i16, wall_ms: i64) -> i64 {
    let (Some(spring_wall), Some(autumn_wall)) =
        (nth_sunday_ms(year, 3, 2, 3), nth_sunday_ms(year, 11, 1, 2))
    else {
        return -5 * HOUR_MS;
    };
    if wall_ms >= spring_wall && wall_ms < autumn_wall {
        -4 * HOUR_MS
    } else {
        -5 * HOUR_MS
    }
}

/// Sydney (NSW): 1st Sunday of October 02:00 AEST -> 03:00 AEDT
/// until 1st Sunday of April 03:00 AEDT -> 02:00 AEST (wraps New Year).
/// Repeated 02:00..02:59 in April is taken as the first (AEDT) occurrence.
fn sydney_offset_wall_ms(year: i16, wall_ms: i64) -> i64 {
    let (Some(autumn_wall), Some(spring_wall)) =
        (nth_sunday_ms(year, 4, 1, 3), nth_sunday_ms(year, 10, 1, 3))
    else {
        return 10 * HOUR_MS;
    };
    if wall_ms < autumn_wall || wall_ms >= spring_wall {
        11 * HOUR_MS
    } else {
        10 * HOUR_MS
    }
}
