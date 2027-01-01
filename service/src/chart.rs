//! Weekly country chart (Netflix Top 10 TSV), streamed without holding the file in memory.
use std::{
    collections::{BTreeMap, HashMap},
    io::{BufRead, BufReader, Read},
    sync::Arc,
    time::Duration,
};

use recommender::Date;
use serde::{Deserialize, Serialize};

use crate::{
    config::Config,
    diary::{Diary, OutwardKind},
    error::StoreResult,
    fetch::{Fetcher, Limits},
    log::note,
    store::Store,
    title::{Kind, TitleId},
    tmdb::{SearchHit, Tmdb},
};

const MAX_STREAM_BYTES: u64 = 60 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 64 * 1024;
const STREAM_TIMEOUT: Duration = Duration::from_secs(180);
const MAX_REDIRECTS: usize = 3;
const DAY_MS: i64 = 86_400_000;
const EXPECTED_HEADER: &str = "country_name\tcountry_iso2\tweek\tcategory\tweekly_rank\tshow_title\tseason_title\tcumulative_weeks_in_top_10";
const LIST_NAME: &str = "netflix";

/// Chart fact attached to every title card in API responses when present.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardChart {
    pub list: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rank: Option<u32>,
}

impl CardChart {
    pub fn netflix(country: &str, rank: u32) -> Self {
        Self {
            list: LIST_NAME.to_owned(),
            country: Some(country.to_owned()),
            rank: Some(rank),
        }
    }

    pub fn week() -> Self {
        Self {
            list: "week".to_owned(),
            country: None,
            rank: None,
        }
    }
}

/// One resolved entry stored inside `ChartData`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChartEntry {
    pub rank: u32,
    pub id: TitleId,
    pub title: String,
}

/// Resolved weekly country chart stored in `couch.db`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChartData {
    pub list: String,
    pub country: String,
    pub week: String,
    pub films: Vec<ChartEntry>,
    pub series: Vec<ChartEntry>,
}

impl ChartData {
    /// Film 1, series 1, film 2, series 2, ...
    pub fn interleaved_ids(&self) -> Vec<TitleId> {
        let mut films = self.films.clone();
        films.sort_by_key(|entry| entry.rank);
        let mut series = self.series.clone();
        series.sort_by_key(|entry| entry.rank);
        let max_len = films.len().max(series.len());
        let mut out = Vec::with_capacity(films.len() + series.len());
        for idx in 0..max_len {
            if let Some(entry) = films.get(idx) {
                out.push(entry.id.clone());
            }
            if let Some(entry) = series.get(idx) {
                out.push(entry.id.clone());
            }
        }
        out
    }

    /// Map of title id -> `"chart": {"list": "netflix", "country": C, "rank": R}`.
    pub fn badges(&self) -> HashMap<TitleId, CardChart> {
        let mut map: HashMap<TitleId, CardChart> = HashMap::new();
        for entry in self.films.iter().chain(&self.series) {
            let replace = map
                .get(&entry.id)
                .and_then(|held| held.rank)
                .is_none_or(|prev| entry.rank < prev);
            if replace {
                map.insert(
                    entry.id.clone(),
                    CardChart::netflix(&self.country, entry.rank),
                );
            }
        }
        map
    }
}

/// One raw row parsed from Netflix's weekly country TSV before TMDB matching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawChartRow {
    pub kind: Kind,
    pub rank: u32,
    pub show_title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedChartWeek {
    pub week: String,
    pub rows: Vec<RawChartRow>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ParseError {
    #[error("chart file exceeds 60 MB limit")]
    TooLarge,
    #[error("chart file has an unexpected header")]
    WrongHeader,
    #[error("chart file is malformed or truncated")]
    Malformed,
    #[error("country not found in chart file")]
    CountryNotFound,
    #[error("chart week for country is incomplete")]
    Incomplete,
    #[error("cannot read chart stream")]
    Io,
}

pub struct Chart {
    url: Option<String>,
    country: String,
    refresh_after_days: u32,
    recent_years: u32,
    fetcher: Fetcher,
}

impl Chart {
    pub fn new(config: &Config) -> Self {
        let limits = Limits {
            at_once: 1,
            spacing: Duration::ZERO,
            timeout: STREAM_TIMEOUT,
            tries: 1,
            retry_wait: Duration::from_secs(5),
        };
        let fetcher = config.chart_url.as_deref().map_or_else(
            || Fetcher::new_public(limits),
            |url| Fetcher::for_url(url, limits),
        );
        Self {
            url: config.chart_url.clone(),
            country: config.country.clone(),
            refresh_after_days: config.recommender.chart.refresh_after_days,
            recent_years: config.recommender.chart.recent_years,
            fetcher,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.url.is_some()
    }

    pub fn attach_diary(&self, diary: Arc<Diary>) {
        self.fetcher.attach_diary(diary, OutwardKind::Ratings);
    }

    #[cfg(test)]
    fn set_test_routes(&mut self, routes: crate::fetch::TestMediaRoutes) {
        self.fetcher.set_test_routes(routes);
    }

    /// Reads the stored chart for the configured country, if any.
    pub fn stored(&self, store: &Store) -> StoreResult<Option<ChartData>> {
        if self.url.is_none() {
            return Ok(None);
        }
        let Some(row) = store.chart(&self.country)? else {
            return Ok(None);
        };
        if row.body.is_empty() || row.week.is_empty() {
            return Ok(None);
        }
        match serde_json::from_str::<ChartData>(&row.body) {
            Ok(data) => Ok(Some(data)),
            Err(_) => Ok(None),
        }
    }

    /// Refreshes the weekly chart when enabled, at most once per day, and only when the held week
    /// is older than `refresh_after_days` (8 days). Keeps the previous week on any failure.
    pub fn refresh(
        &self,
        store: &Store,
        tmdb: &Tmdb,
        now_ms: i64,
        today: Date,
    ) -> StoreResult<bool> {
        let Some(url) = self.url.as_deref() else {
            return Ok(false);
        };
        let existing = store.chart(&self.country)?;
        if let Some(held) = &existing {
            if held.tried_at > 0 && now_ms.saturating_sub(held.tried_at) < DAY_MS {
                return Ok(false);
            }
            if !held.week.is_empty()
                && let Some(held_week) = Date::parse(&held.week)
                && today.days_since(held_week) <= i64::from(self.refresh_after_days)
            {
                return Ok(false);
            }
        }

        // Record the try up front without overwriting the previous week's body/week.
        store.mark_chart_tried(&self.country, now_ms)?;

        let fetched = self.fetcher.get_stream(
            url,
            ("accept", "text/tab-separated-values, text/plain, */*"),
            MAX_REDIRECTS,
            MAX_STREAM_BYTES,
            |reader| parse_tsv_stream(reader, &self.country),
        );
        let parsed = match fetched {
            Ok(Ok(parsed)) => parsed,
            Ok(Err(error)) => {
                note(&format!("chart: {error}, keeping old week"));
                return Ok(false);
            }
            Err(error) => {
                note(&format!("chart: {error}, keeping old week"));
                return Ok(false);
            }
        };

        if existing
            .as_ref()
            .is_some_and(|held| !held.body.is_empty() && held.week == parsed.week)
        {
            return Ok(false);
        }

        let resolved = resolve_chart(&self.country, &parsed, tmdb, today, self.recent_years);
        if resolved.films.is_empty() && resolved.series.is_empty() {
            note("chart: no titles matched TMDB, keeping old week");
            return Ok(false);
        }

        let body = serde_json::to_string(&resolved)?;
        store.save_chart(&self.country, &body, &resolved.week, now_ms, now_ms)?;
        note(&format!(
            "chart: {} week {} ({} films, {} series)",
            self.country,
            resolved.week,
            resolved.films.len(),
            resolved.series.len()
        ));
        Ok(true)
    }
}

/// Streams a Netflix Top 10 TSV, keeping only the newest week of `country` (20 lines) and stopping
/// immediately as soon as that week is complete. Never buffers the full file in memory.
pub fn parse_tsv_stream<R: Read>(reader: R, country: &str) -> Result<ParsedChartWeek, ParseError> {
    let mut buf = BufReader::with_capacity(64 * 1024, reader.take(MAX_STREAM_BYTES + 1));
    let mut line = String::new();
    let mut total_bytes = 0_u64;

    let read_next = |buf: &mut BufReader<std::io::Take<R>>,
                     line: &mut String,
                     total_bytes: &mut u64|
     -> Result<bool, ParseError> {
        line.clear();
        let read = buf.read_line(line).map_err(|_| ParseError::Io)?;
        if read == 0 {
            return Ok(false);
        }
        *total_bytes = total_bytes.saturating_add(u64::try_from(read).unwrap_or(u64::MAX));
        if *total_bytes > MAX_STREAM_BYTES {
            return Err(ParseError::TooLarge);
        }
        if read > MAX_LINE_BYTES {
            return Err(ParseError::Malformed);
        }
        Ok(true)
    };

    if !read_next(&mut buf, &mut line, &mut total_bytes)? {
        return Err(ParseError::WrongHeader);
    }
    let header = line
        .trim_end_matches(['\r', '\n'])
        .trim_start_matches('\u{feff}');
    if header != EXPECTED_HEADER {
        return Err(ParseError::WrongHeader);
    }

    let mut target_week: Option<String> = None;
    let mut film_ranks: BTreeMap<u32, RawChartRow> = BTreeMap::new();
    let mut tv_ranks: BTreeMap<u32, RawChartRow> = BTreeMap::new();

    while read_next(&mut buf, &mut line, &mut total_bytes)? {
        let had_newline = line.ends_with('\n');
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            continue;
        }
        let mut cols = trimmed.split('\t');
        let (
            Some(_country_name),
            Some(iso2),
            Some(week),
            Some(category),
            Some(rank_raw),
            Some(show_title),
            Some(_season_title),
            Some(_cum_weeks),
            None,
        ) = (
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
        )
        else {
            return Err(ParseError::Malformed);
        };

        if !iso2.eq_ignore_ascii_case(country) {
            if target_week.is_some() {
                // Country block ended; stop reading immediately.
                break;
            }
            continue;
        }

        if Date::parse(week).is_none() {
            return Err(ParseError::Malformed);
        }
        match &target_week {
            None => target_week = Some(week.to_owned()),
            Some(first_week) if first_week != week => {
                // File is newest week first per country; once week changes we are done.
                break;
            }
            Some(_) => {}
        }

        // If EOF hit mid-line on the final field without a newline, still require valid numeric cum_weeks.
        if !had_newline && _cum_weeks.trim().parse::<u32>().is_err() {
            return Err(ParseError::Malformed);
        }

        let kind = match category {
            "Films" => Kind::Movie,
            "TV" => Kind::Series,
            _ => return Err(ParseError::Malformed),
        };
        let rank: u32 = rank_raw.parse().map_err(|_| ParseError::Malformed)?;
        if !(1..=10).contains(&rank) {
            return Err(ParseError::Malformed);
        }
        let show_title = show_title.trim();
        if show_title.is_empty() {
            return Err(ParseError::Malformed);
        }
        let bucket = match kind {
            Kind::Movie => &mut film_ranks,
            Kind::Series => &mut tv_ranks,
        };
        if bucket.contains_key(&rank) {
            return Err(ParseError::Malformed);
        }
        bucket.insert(
            rank,
            RawChartRow {
                kind,
                rank,
                show_title: show_title.to_owned(),
            },
        );
        if film_ranks.len() == 10 && tv_ranks.len() == 10 {
            // All 20 lines for the newest week of country C are complete: stop reading immediately.
            break;
        }
    }

    let Some(week) = target_week else {
        return Err(ParseError::CountryNotFound);
    };
    if film_ranks.len() != 10 || tv_ranks.len() != 10 {
        return Err(ParseError::Incomplete);
    }

    let mut rows = Vec::with_capacity(20);
    rows.extend(film_ranks.into_values());
    rows.extend(tv_ranks.into_values());
    Ok(ParsedChartWeek { week, rows })
}

/// Normalizes a title name for exact comparison: ignores case, accents/diacritics, punctuation,
/// and whitespace.
pub fn normalize_title(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for letter in raw.chars() {
        // Skip Unicode combining diacritical marks (NFD accents).
        if ('\u{0300}'..='\u{036f}').contains(&letter) {
            continue;
        }
        if let Some(folded) = fold_latin(letter) {
            out.push_str(folded);
            continue;
        }
        for lower in letter.to_lowercase() {
            if lower.is_alphanumeric() {
                out.push(lower);
            }
        }
    }
    out
}

fn fold_latin(letter: char) -> Option<&'static str> {
    match letter {
        'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'Ā' | 'ā' | 'Ă'
        | 'ă' | 'Ą' | 'ą' => Some("a"),
        'Æ' | 'æ' => Some("ae"),
        'Ç' | 'ç' | 'Ć' | 'ć' | 'Ĉ' | 'ĉ' | 'Ċ' | 'ċ' | 'Č' | 'č' => Some("c"),
        'Ð' | 'ð' | 'Ď' | 'ď' | 'Đ' | 'đ' => Some("d"),
        'È' | 'É' | 'Ê' | 'Ë' | 'è' | 'é' | 'ê' | 'ë' | 'Ē' | 'ē' | 'Ĕ' | 'ĕ' | 'Ė' | 'ė' | 'Ę'
        | 'ę' | 'Ě' | 'ě' => Some("e"),
        'Ĝ' | 'ĝ' | 'Ğ' | 'ğ' | 'Ġ' | 'ġ' | 'Ģ' | 'ģ' => Some("g"),
        'Ĥ' | 'ĥ' | 'Ħ' | 'ħ' => Some("h"),
        'Ì' | 'Í' | 'Î' | 'Ï' | 'ì' | 'í' | 'î' | 'ï' | 'Ĩ' | 'ĩ' | 'Ī' | 'ī' | 'Ĭ' | 'ĭ' | 'Į'
        | 'į' | 'İ' | 'ı' => Some("i"),
        'Ĵ' | 'ĵ' => Some("j"),
        'Ķ' | 'ķ' => Some("k"),
        'Ĺ' | 'ĺ' | 'Ļ' | 'ļ' | 'Ľ' | 'ľ' | 'Ŀ' | 'ŀ' | 'Ł' | 'ł' => Some("l"),
        'Ñ' | 'ñ' | 'Ń' | 'ń' | 'Ņ' | 'ņ' | 'Ň' | 'ň' => Some("n"),
        'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'Ō' | 'ō' | 'Ŏ'
        | 'ŏ' | 'Ő' | 'ő' => Some("o"),
        'Œ' | 'œ' => Some("oe"),
        'Ŕ' | 'ŕ' | 'Ŗ' | 'ŗ' | 'Ř' | 'ř' => Some("r"),
        'Ś' | 'ś' | 'Ŝ' | 'ŝ' | 'Ş' | 'ş' | 'Š' | 'š' | 'Ș' | 'ș' => Some("s"),
        'ß' | 'ẞ' => Some("ss"),
        'Ţ' | 'ţ' | 'Ť' | 'ť' | 'Ŧ' | 'ŧ' | 'Ț' | 'ț' => Some("t"),
        'Þ' | 'þ' => Some("th"),
        'Ù' | 'Ú' | 'Û' | 'Ü' | 'ù' | 'ú' | 'û' | 'ü' | 'Ũ' | 'ũ' | 'Ū' | 'ū' | 'Ŭ' | 'ŭ' | 'Ů'
        | 'ů' | 'Ű' | 'ű' | 'Ų' | 'ų' => Some("u"),
        'Ŵ' | 'ŵ' => Some("w"),
        'Ý' | 'ý' | 'ÿ' | 'Ŷ' | 'ŷ' | 'Ÿ' => Some("y"),
        'Ź' | 'ź' | 'Ż' | 'ż' | 'Ž' | 'ž' => Some("z"),
        _ => None,
    }
}

fn resolve_chart(
    country: &str,
    parsed: &ParsedChartWeek,
    tmdb: &Tmdb,
    today: Date,
    recent_years: u32,
) -> ChartData {
    let cutoff = today.subtract_months(recent_years.saturating_mul(12));
    let mut films = Vec::new();
    let mut series = Vec::new();
    let mut seen_ids = std::collections::BTreeSet::new();

    for row in &parsed.rows {
        let Ok(hits) = tmdb.search_kind(row.kind, &row.show_title) else {
            continue;
        };
        let Some(matched) = pick_exact_match(&row.show_title, row.kind, &hits, cutoff, |tmdb_id| {
            tmdb.series_last_air_date(tmdb_id).ok().flatten()
        }) else {
            continue;
        };
        if !seen_ids.insert(matched.id.clone()) {
            continue;
        }
        let entry = ChartEntry {
            rank: row.rank,
            id: matched.id,
            title: row.show_title.clone(),
        };
        match row.kind {
            Kind::Movie => films.push(entry),
            Kind::Series => series.push(entry),
        }
    }

    films.sort_by_key(|entry| entry.rank);
    series.sort_by_key(|entry| entry.rank);
    ChartData {
        list: LIST_NAME.to_owned(),
        country: country.to_owned(),
        week: parsed.week.clone(),
        films,
        series,
    }
}

/// Picks the best exact-name match from TMDB search hits: prefers one released within the last
/// `recent_years` (or a series with a new season within that window), then most popular.
pub struct RankedMatch<'hit> {
    is_recent: bool,
    popularity: f64,
    hit: &'hit SearchHit,
}

fn pick_exact_match(
    query: &str,
    kind: Kind,
    hits: &[SearchHit],
    recent_cutoff: Date,
    mut latest_series_air: impl FnMut(u64) -> Option<String>,
) -> Option<SearchHit> {
    let target = normalize_title(query);
    if target.is_empty() {
        return None;
    }
    let exact: Vec<&SearchHit> = hits
        .iter()
        .filter(|hit| {
            hit.kind == kind
                && (normalize_title(&hit.name) == target
                    || hit
                        .original_name
                        .as_deref()
                        .is_some_and(|orig| normalize_title(orig) == target))
        })
        .collect();
    if exact.is_empty() {
        return None;
    }
    if exact.len() == 1 {
        return exact.first().map(|hit| (*hit).clone());
    }

    let mut ranked: Vec<RankedMatch<'_>> = Vec::with_capacity(exact.len());
    for hit in exact {
        let mut is_recent = hit
            .released
            .as_deref()
            .and_then(Date::parse)
            .is_some_and(|day| day >= recent_cutoff);
        if !is_recent
            && kind == Kind::Series
            && let Some((_, tmdb_id)) = hit.id.tmdb_ref()
            && let Some(last_air) = latest_series_air(tmdb_id)
        {
            is_recent = Date::parse(&last_air).is_some_and(|day| day >= recent_cutoff);
        }
        ranked.push(RankedMatch {
            is_recent,
            popularity: hit.popularity,
            hit,
        });
    }
    ranked.sort_by(|one, other| {
        other
            .is_recent
            .cmp(&one.is_recent)
            .then_with(|| other.popularity.total_cmp(&one.popularity))
            .then_with(|| one.hit.id.cmp(&other.hit.id))
    });
    ranked.first().map(|item| item.hit.clone())
}

#[cfg(test)]
mod tests {
    use std::{fmt::Write as _, io};

    use super::*;

    fn week_block(country: &str, week: &str) -> String {
        let mut out = String::new();
        for rank in 1..=10_u32 {
            writeln!(
                out,
                "Country\t{country}\t{week}\tFilms\t{rank}\tFilm {country} {week} #{rank}\tN/A\t1"
            )
            .unwrap();
        }
        for rank in 1..=10_u32 {
            writeln!(
                out,
                "Country\t{country}\t{week}\tTV\t{rank}\tShow {country} {week} #{rank}\tShow {country} {week} #{rank}: Season 1\t2"
            )
            .unwrap();
        }
        out
    }

    /// Counting reader that tracks how many bytes were actually pulled from the stream.
    struct CountingReader {
        data: Vec<u8>,
        pos: usize,
        bytes_read: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    impl Read for CountingReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let remaining = self.data.len().saturating_sub(self.pos);
            let take = remaining.min(buf.len());
            if let (Some(dst), Some(src)) = (
                buf.get_mut(..take),
                self.data.get(self.pos..self.pos + take),
            ) {
                dst.copy_from_slice(src);
            }
            self.pos += take;
            self.bytes_read
                .fetch_add(take, std::sync::atomic::Ordering::Relaxed);
            Ok(take)
        }
    }

    #[test]
    fn streaming_parser_keeps_newest_week_and_stops_early() {
        let mut body = format!("{EXPECTED_HEADER}\n");
        body.push_str(&week_block("BE", "2026-06-14"));
        body.push_str(&week_block("NL", "2026-06-14"));
        body.push_str(&week_block("NL", "2026-06-07"));
        // Append ~2 MB of trailing countries after NL so we verify the reader stops early.
        let tail_row =
            "United States\tUS\t2026-06-14\tFilms\t1\tTrailing Film Name Padding Here\tN/A\t3\n";
        for _ in 0..30_000 {
            body.push_str(tail_row);
        }
        let total_len = body.len();
        let read_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let reader = CountingReader {
            data: body.into_bytes(),
            pos: 0,
            bytes_read: std::sync::Arc::clone(&read_count),
        };

        let parsed = parse_tsv_stream(reader, "NL").unwrap();
        assert_eq!(parsed.week, "2026-06-14");
        assert_eq!(parsed.rows.len(), 20);
        assert_eq!(parsed.rows[0].kind, Kind::Movie);
        assert_eq!(parsed.rows[0].rank, 1);
        assert_eq!(parsed.rows[0].show_title, "Film NL 2026-06-14 #1");
        assert_eq!(parsed.rows[10].kind, Kind::Series);
        assert_eq!(parsed.rows[10].rank, 1);
        assert_eq!(parsed.rows[10].show_title, "Show NL 2026-06-14 #1");

        let pulled = read_count.load(std::sync::atomic::Ordering::Relaxed);
        assert!(
            pulled < total_len / 10,
            "expected early stop well before full file ({pulled} of {total_len} bytes)"
        );
    }

    #[test]
    fn parser_rejects_wrong_header_half_files_and_missing_country() {
        assert_eq!(
            parse_tsv_stream(&b"wrong\theader\n"[..], "NL"),
            Err(ParseError::WrongHeader)
        );
        assert_eq!(
            parse_tsv_stream(&b""[..], "NL"),
            Err(ParseError::WrongHeader)
        );

        // Half file: only 5 films for NL, then EOF.
        let mut half = format!("{EXPECTED_HEADER}\n");
        for rank in 1..=5_u32 {
            writeln!(
                half,
                "Netherlands\tNL\t2026-06-14\tFilms\t{rank}\tFilm #{rank}\tN/A\t1"
            )
            .unwrap();
        }
        assert_eq!(
            parse_tsv_stream(half.as_bytes(), "NL"),
            Err(ParseError::Incomplete)
        );

        // Truncated mid-line.
        let trunc = format!("{EXPECTED_HEADER}\nNetherlands\tNL\t2026-06-14\tFilms\t1\tCutOff");
        assert_eq!(
            parse_tsv_stream(trunc.as_bytes(), "NL"),
            Err(ParseError::Malformed)
        );

        // Valid file without requested country.
        let other = format!("{EXPECTED_HEADER}\n{}", week_block("BE", "2026-06-14"));
        assert_eq!(
            parse_tsv_stream(other.as_bytes(), "NL"),
            Err(ParseError::CountryNotFound)
        );
    }

    #[test]
    fn exact_name_matching_ignores_case_accents_punctuation_and_prefers_recent_or_new_season() {
        assert_eq!(normalize_title("Café: L'Étoile!"), "cafeletoile");
        assert_eq!(normalize_title("CAFE LETOILE"), "cafeletoile");
        assert_eq!(normalize_title("Über-Straße"), "uberstrasse");
        assert_ne!(normalize_title("The Lantern"), normalize_title("Lantern"));

        let cutoff = Date::parse("2023-06-15").unwrap();
        let hits = vec![
            SearchHit {
                id: TitleId::tmdb(Kind::Movie, 1),
                kind: Kind::Movie,
                name: "Cafe Letoile: Returns".to_owned(), // NOT exact!
                original_name: None,
                released: Some("2026-01-01".to_owned()),
                popularity: 999.0,
            },
            SearchHit {
                id: TitleId::tmdb(Kind::Movie, 2),
                kind: Kind::Movie,
                name: "Café L'Étoile".to_owned(), // Old but very popular
                original_name: None,
                released: Some("2010-05-01".to_owned()),
                popularity: 500.0,
            },
            SearchHit {
                id: TitleId::tmdb(Kind::Movie, 3),
                kind: Kind::Movie,
                name: "CAFE LETOILE".to_owned(), // Recent (within 3 years)
                original_name: None,
                released: Some("2025-02-01".to_owned()),
                popularity: 120.0,
            },
        ];
        let picked = pick_exact_match("Café: L'Étoile!", Kind::Movie, &hits, cutoff, |_| None)
            .expect("exact match found");
        assert_eq!(picked.id, TitleId::tmdb(Kind::Movie, 3));

        // No exact match -> None.
        assert!(pick_exact_match("Missing Film", Kind::Movie, &hits, cutoff, |_| None).is_none());

        // Series with older first_air_date but a new season in the last 3 years wins over old ended show.
        let series_hits = vec![
            SearchHit {
                id: TitleId::tmdb(Kind::Series, 10),
                kind: Kind::Series,
                name: "Harbor Watch".to_owned(),
                original_name: None,
                released: Some("2016-01-01".to_owned()),
                popularity: 400.0,
            },
            SearchHit {
                id: TitleId::tmdb(Kind::Series, 11),
                kind: Kind::Series,
                name: "Harbor Watch".to_owned(),
                original_name: None,
                released: Some("2019-01-01".to_owned()),
                popularity: 150.0,
            },
        ];
        let picked_s = pick_exact_match("Harbor Watch", Kind::Series, &series_hits, cutoff, |id| {
            if id == 11 {
                Some("2026-04-01".to_owned())
            } else {
                Some("2017-05-01".to_owned())
            }
        })
        .expect("series match");
        assert_eq!(picked_s.id, TitleId::tmdb(Kind::Series, 11));
    }

    #[test]
    fn chart_data_interleaves_films_and_series_and_builds_badges() {
        let data = ChartData {
            list: "netflix".to_owned(),
            country: "NL".to_owned(),
            week: "2026-06-14".to_owned(),
            films: vec![
                ChartEntry {
                    rank: 2,
                    id: TitleId::tmdb(Kind::Movie, 20),
                    title: "Film Two".to_owned(),
                },
                ChartEntry {
                    rank: 1,
                    id: TitleId::tmdb(Kind::Movie, 10),
                    title: "Film One".to_owned(),
                },
            ],
            series: vec![
                ChartEntry {
                    rank: 1,
                    id: TitleId::tmdb(Kind::Series, 100),
                    title: "Show One".to_owned(),
                },
                ChartEntry {
                    rank: 2,
                    id: TitleId::tmdb(Kind::Series, 200),
                    title: "Show Two".to_owned(),
                },
            ],
        };
        assert_eq!(
            data.interleaved_ids(),
            [
                TitleId::tmdb(Kind::Movie, 10),
                TitleId::tmdb(Kind::Series, 100),
                TitleId::tmdb(Kind::Movie, 20),
                TitleId::tmdb(Kind::Series, 200),
            ]
        );
        let badges = data.badges();
        assert_eq!(
            badges.get(&TitleId::tmdb(Kind::Movie, 20)),
            Some(&CardChart::netflix("NL", 2))
        );
    }

    fn test_config(dir: &std::path::Path, chart_url: Option<String>, tmdb_url: String) -> Config {
        Config {
            listen: "127.0.0.1:4185".parse().unwrap(),
            state_dir: dir.to_owned(),
            site_dir: dir.to_owned(),
            aio_url: "http://127.0.0.1:3000/jellyfin".to_owned(),
            tmdb_url,
            tmdb_image_url: "http://127.0.0.1:9".to_owned(),
            tmdb_exports_url: "http://127.0.0.1:9".to_owned(),
            ratings_url: "http://127.0.0.1:9".to_owned(),
            chart_url,
            intros_url: None,
            subtitle_list_url: None,
            tmdb_token: crate::config::Secret::new("test-token"),
            households: Vec::new(),
            country: "NL".to_owned(),
            language: "en".to_owned(),
            hosts: vec!["127.0.0.1:4185".to_owned()],
            client_ip_header: None,
            image_cache_bytes: 1024 * 1024,
            logo_hosts: Vec::new(),
            cors_origins: Vec::new(),
            guide_clock: crate::config::GuideClock::Utc,
            tv_guides: crate::tv_guides::TvGuidesConfig::default(),
            stream_hosts: Vec::new(),
            diary_enabled: false,
            look_ahead_enabled: false,
            look_ahead_hours: 22,
            look_ahead_per_day: 40,
            recommender: recommender::RecommenderConfig::from_builtin().unwrap(),
            scenes_socket: None,
        }
    }

    type TestHttpServer = (
        std::net::SocketAddr,
        Arc<std::sync::atomic::AtomicUsize>,
        std::thread::JoinHandle<()>,
    );

    fn spawn_one_shot_http(responses: Vec<(&'static str, String)>) -> TestHttpServer {
        use std::io::Write as _;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);
        let handle = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            let mut served = 0;
            while served < responses.len() && std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        drop(stream.set_read_timeout(Some(Duration::from_secs(1))));
                        let mut buf = [0_u8; 2048];
                        let got = stream.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(buf.get(..got).unwrap_or(&[]));
                        let path = req
                            .lines()
                            .next()
                            .and_then(|line| line.split_whitespace().nth(1))
                            .unwrap_or("/");
                        hits_bg.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let reply = responses
                            .iter()
                            .find(|(want, _)| *want == path)
                            .map_or_else(
                                || {
                                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                        .to_owned()
                                },
                                |(_, body)| body.clone(),
                            );
                        drop(stream.write_all(reply.as_bytes()));
                        served += 1;
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        (addr, hits, handle)
    }

    fn spawn_mock_tmdb() -> (std::net::SocketAddr, Arc<std::sync::atomic::AtomicBool>) {
        use std::io::Write as _;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !stop_bg.load(std::sync::atomic::Ordering::SeqCst)
                && std::time::Instant::now() < deadline
            {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let mut buf = [0_u8; 2048];
                        let got = stream.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(buf.get(..got).unwrap_or(&[]));
                        let path = req
                            .lines()
                            .next()
                            .and_then(|line| line.split_whitespace().nth(1))
                            .unwrap_or("/");
                        let body = if path.starts_with("/3/search/movie") {
                            r#"{"results":[{"id":101,"title":"Film NL 2026-06-14 #1","release_date":"2026-01-01","popularity":80.0}]}"#
                        } else {
                            r#"{"results":[]}"#
                        };
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        drop(stream.write_all(resp.as_bytes()));
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        (addr, stop)
    }

    fn tsv_http_ok() -> String {
        let body = format!("{EXPECTED_HEADER}\n{}", week_block("NL", "2026-06-14"));
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/tab-separated-values\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[test]
    fn chart_refuses_name_resolving_to_loopback() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("couch.db")).unwrap();
        let (secret_addr, secret_hits, secret_server) =
            spawn_one_shot_http(vec![("/top10.tsv", tsv_http_ok())]);
        let (tmdb_addr, stop_tmdb) = spawn_mock_tmdb();
        let config = test_config(
            dir.path(),
            Some("http://sneaky.example/top10.tsv".to_owned()),
            format!("http://{tmdb_addr}/3"),
        );
        let tmdb = Tmdb::new(&config);
        let mut chart = Chart::new(&config);
        chart.set_test_routes(crate::fetch::TestMediaRoutes {
            mock_cdn: None,
            mock_hosts: Vec::new(),
            simulated_dns: vec![("sneaky.example".to_owned(), secret_addr)],
        });
        let refreshed = chart
            .refresh(&store, &tmdb, 1_000, Date::parse("2026-06-15").unwrap())
            .unwrap();
        stop_tmdb.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(secret_server);
        assert!(!refreshed, "hostname resolving to loopback must be refused");
        assert_eq!(
            secret_hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "loopback server must receive zero requests"
        );
    }

    #[test]
    fn chart_refuses_redirect_to_private_or_loopback_address() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("couch.db")).unwrap();
        let (secret_addr, secret_hits, secret_server) =
            spawn_one_shot_http(vec![("/secret.tsv", tsv_http_ok())]);
        let to_loopback = format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{}/secret.tsv\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            secret_addr.port()
        );
        let to_private =
            "HTTP/1.1 302 Found\r\nLocation: http://10.0.0.1/secret.tsv\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_owned();
        let to_dns =
            "HTTP/1.1 302 Found\r\nLocation: http://sneaky.example/secret.tsv\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_owned();
        let (cdn_addr, _, cdn_server) = spawn_one_shot_http(vec![
            ("/to-loopback", to_loopback.clone()),
            ("/to-private", to_private),
            ("/to-dns", to_dns),
            ("/local-redirect", to_loopback),
        ]);
        let (tmdb_addr, stop_tmdb) = spawn_mock_tmdb();

        // 1. Public chart URL redirecting to loopback, RFC1918 private, or DNS-to-loopback must fail.
        for path in ["/to-loopback", "/to-private", "/to-dns"] {
            let sub_dir = tempfile::tempdir().unwrap();
            let sub_store = Store::open(&sub_dir.path().join("couch.db")).unwrap();
            let config = test_config(
                sub_dir.path(),
                Some(format!("http://chart.example{path}")),
                format!("http://{tmdb_addr}/3"),
            );
            let tmdb = Tmdb::new(&config);
            let mut chart = Chart::new(&config);
            chart.set_test_routes(crate::fetch::TestMediaRoutes {
                mock_cdn: Some(("chart.example".to_owned(), cdn_addr)),
                mock_hosts: Vec::new(),
                simulated_dns: vec![("sneaky.example".to_owned(), secret_addr)],
            });
            let refreshed = chart
                .refresh(&sub_store, &tmdb, 1_000, Date::parse("2026-06-15").unwrap())
                .unwrap();
            assert!(!refreshed, "redirect {path} must be refused");
        }

        // 2. Loopback setting must never follow redirects.
        let local_config = test_config(
            dir.path(),
            Some(format!("http://{cdn_addr}/local-redirect")),
            format!("http://{tmdb_addr}/3"),
        );
        let tmdb = Tmdb::new(&local_config);
        let local_chart = Chart::new(&local_config);
        let refreshed = local_chart
            .refresh(&store, &tmdb, 1_000, Date::parse("2026-06-15").unwrap())
            .unwrap();
        stop_tmdb.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(cdn_server);
        drop(secret_server);
        assert!(!refreshed, "loopback setting must not follow redirects");
        assert_eq!(
            secret_hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "redirect target must receive zero requests"
        );
    }

    #[test]
    fn chart_loopback_setting_works() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("couch.db")).unwrap();
        let (chart_addr, chart_hits, chart_server) =
            spawn_one_shot_http(vec![("/top10.tsv", tsv_http_ok())]);
        let (tmdb_addr, stop_tmdb) = spawn_mock_tmdb();
        let config = test_config(
            dir.path(),
            Some(format!("http://{chart_addr}/top10.tsv")),
            format!("http://{tmdb_addr}/3"),
        );
        let tmdb = Tmdb::new(&config);
        let chart = Chart::new(&config);
        let refreshed = chart
            .refresh(&store, &tmdb, 1_000, Date::parse("2026-06-15").unwrap())
            .unwrap();
        stop_tmdb.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(chart_server.join());
        assert!(refreshed, "loopback chart setting must work");
        assert_eq!(chart_hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        let stored = chart.stored(&store).unwrap().expect("chart saved");
        assert_eq!(stored.week, "2026-06-14");
    }

    #[test]
    fn chart_public_redirect_to_safe_public_target_works() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("couch.db")).unwrap();
        let to_ok = "HTTP/1.1 302 Found\r\nLocation: /real.tsv\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned();
        let (cdn_addr, cdn_hits, cdn_server) =
            spawn_one_shot_http(vec![("/start.tsv", to_ok), ("/real.tsv", tsv_http_ok())]);
        let (tmdb_addr, stop_tmdb) = spawn_mock_tmdb();
        let config = test_config(
            dir.path(),
            Some("http://chart.example/start.tsv".to_owned()),
            format!("http://{tmdb_addr}/3"),
        );
        let tmdb = Tmdb::new(&config);
        let mut chart = Chart::new(&config);
        chart.set_test_routes(crate::fetch::TestMediaRoutes {
            mock_cdn: Some(("chart.example".to_owned(), cdn_addr)),
            mock_hosts: Vec::new(),
            simulated_dns: Vec::new(),
        });
        let refreshed = chart
            .refresh(&store, &tmdb, 1_000, Date::parse("2026-06-15").unwrap())
            .unwrap();
        stop_tmdb.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(cdn_server.join());
        assert!(refreshed, "redirect to safe public path must succeed");
        assert_eq!(cdn_hits.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[test]
    fn chart_failure_log_line_never_contains_address() {
        // 1. A redirect carrying a malformed Location URI must never leak into the log line.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("couch.db")).unwrap();
        let bad_redirect = "HTTP/1.1 302 Found\r\nLocation: http:secret-internal.example/private.tsv\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned();
        let (addr, _, server) = spawn_one_shot_http(vec![("/top10.tsv", bad_redirect)]);
        let config = test_config(
            dir.path(),
            Some(format!("http://{addr}/top10.tsv")),
            "http://127.0.0.1:9/3".to_owned(),
        );
        let tmdb = Tmdb::new(&config);
        let chart = Chart::new(&config);
        let (result, lines) = crate::log::tests::capture(|| {
            chart.refresh(&store, &tmdb, 1_000, Date::parse("2026-06-15").unwrap())
        });
        drop(server.join());
        assert!(!result.unwrap());
        assert!(!lines.is_empty(), "expected a failure log line");
        for line in &lines {
            for forbidden in [
                "secret-internal.example",
                "private.tsv",
                "127.0.0.1",
                "http:",
                "://",
            ] {
                assert!(
                    !line.contains(forbidden),
                    "log line leaked '{forbidden}': {line}"
                );
            }
        }

        // 2. A malformed configured address must never appear in the failure log line either.
        let dir2 = tempfile::tempdir().unwrap();
        let store2 = Store::open(&dir2.path().join("couch.db")).unwrap();
        let config2 = test_config(
            dir2.path(),
            Some("//secret-chart.example:8443/top10.tsv".to_owned()),
            "http://127.0.0.1:9/3".to_owned(),
        );
        let tmdb2 = Tmdb::new(&config2);
        let chart2 = Chart::new(&config2);
        let (result2, lines2) = crate::log::tests::capture(|| {
            chart2.refresh(&store2, &tmdb2, 1_000, Date::parse("2026-06-15").unwrap())
        });
        assert!(!result2.unwrap());
        assert!(!lines2.is_empty(), "expected a failure log line");
        for line in &lines2 {
            for forbidden in ["secret-chart.example", "8443", "top10.tsv", "://"] {
                assert!(
                    !line.contains(forbidden),
                    "log line leaked '{forbidden}': {line}"
                );
            }
        }
    }
}
