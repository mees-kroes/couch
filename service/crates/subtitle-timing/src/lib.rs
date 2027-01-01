#![forbid(unsafe_code)]

//! Sparse, zero-dependency, language-independent subtitle alignment against Matroska and MP4 files.
//!
//! Implement [`Bytes`] with your own HTTP/file client, then either:
//! - Reuse a [`Ruler`] across multiple external subtitles of the same file:
//!   [`Ruler::read`] followed by [`Ruler::fit`] (or [`Ruler::fit_with_config`]), or
//! - Call the one-shot helper [`align`] (or [`align_with_config`]).
//!
//! Apply any resulting [`Fit`] with [`apply_fit`].

mod align;
mod apply;
mod ebml;
mod fft;
mod mp4;
mod reader;
mod types;

use std::cell::Cell;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub use apply::{apply_fit, apply_pieces};
pub use types::{
    AlignConfig, AlignError, AlignStatus, Bytes, ContainerKind, Cue, Fit, How, Part, Piece,
    ReadError, ReadStats, Ruler, RulerSource, RulerTrack, WindowSpan,
};

use crate::align::align_competing_tracks;
use crate::ebml::{
    MkvIndex, WindowExtract, extract_window_subtitles, is_ebml, merge_window_extracts,
    parse_mkv_index, plan_initial_windows, plan_window_at,
};
use crate::mp4::{is_mp4, parse_mp4_subtitles};
use crate::reader::BudgetReader;
use crate::types::SubtitleTrackInfo;

const INITIAL_PROBE_BYTES: u64 = 256 * 1024;
const INITIAL_WINDOWS: usize = 8;
const MAX_OUTSIDE_CUES: usize = 500_000;
const MIN_RULER_CUES: usize = 8;

impl Ruler {
    /// Read a reusable subtitle [`Ruler`] from `bytes`.
    ///
    /// - For Matroska files whose `Cues` index already lists full subtitle tracks, reads only
    ///   head + tracks + index (~300–700 KB, 2–3 requests) and zero bytes of the movie body.
    /// - For MP4 files (`tx3g` / `wvtt`), reads only `moov` sample tables and zero media windows.
    /// - For Matroska files whose `Cues` lists only video frames, reads sparse media windows
    ///   adapted to measured throughput until a solid ruler is collected or limits are reached,
    ///   unless `config.index_only` is set (in which case [`AlignError::NoIndex`] is returned).
    pub fn read<Source: Bytes + ?Sized>(
        bytes: &Source,
        config: &AlignConfig,
    ) -> Result<Self, AlignError> {
        let reader = BudgetReader::new(bytes, config);
        let initial = reader.read_range(0, INITIAL_PROBE_BYTES)?;
        if initial.bytes.len() < 12 {
            return Err(AlignError::TruncatedFile(
                "file is too small to identify container".into(),
            ));
        }

        let mut ruler = if is_ebml(&initial.bytes) {
            read_mkv_ruler(&reader, &initial.bytes, config)?
        } else if is_mp4(&initial.bytes) {
            read_mp4_ruler(&reader, &initial.bytes)?
        } else {
            return Err(AlignError::UnsupportedContainer(
                "unrecognized container header (expected Matroska or MP4)".into(),
            ));
        };

        ruler.enforce_memory_limit(config.max_ruler_bytes);
        if ruler.tracks.is_empty() {
            return Err(AlignError::NoUsableSubtitleTrack(
                "no subtitle cues fit within ruler limits".into(),
            ));
        }
        Ok(ruler)
    }

    /// Align `outside_cues` against this in-memory [`Ruler`] using default accuracy settings.
    /// Reads zero additional bytes.
    pub fn fit(&self, outside_cues: &[Cue]) -> Fit {
        self.fit_with_config(outside_cues, &AlignConfig::default())
    }

    /// Align `outside_cues` against this in-memory [`Ruler`] with custom settings.
    /// Reads zero additional bytes.
    pub fn fit_with_config(&self, outside_cues: &[Cue], config: &AlignConfig) -> Fit {
        let started = Instant::now();
        if outside_cues.is_empty() || outside_cues.len() > MAX_OUTSIDE_CUES {
            return self.make_refused_fit(
                0.0,
                if outside_cues.is_empty() {
                    "outside subtitle has no cues".into()
                } else {
                    format!("outside subtitle exceeds maximum of {MAX_OUTSIDE_CUES} cues")
                },
                started,
            );
        }

        let is_complete = self.is_complete();
        let best = align_competing_tracks(
            outside_cues,
            &self.tracks,
            &self.spans,
            is_complete,
            config,
            |track_num, center_time| {
                if !is_complete {
                    return None;
                }
                let track = self
                    .tracks
                    .iter()
                    .find(|entry| entry.track_number == track_num)?;
                let span = WindowSpan::new(
                    (center_time - 10.0).max(0.0),
                    (center_time + 10.0).min(self.duration_secs),
                );
                let slice: Vec<Cue> = track
                    .cues
                    .iter()
                    .copied()
                    .filter(|cue| cue.end >= span.start && cue.start <= span.end)
                    .collect();
                Some((span, slice))
            },
        );

        let Some((track_idx, outcome)) = best else {
            return self.make_refused_fit(
                0.0,
                "ruler has no track with enough subtitle lines".into(),
                started,
            );
        };

        let Some(track) = self.tracks.get(track_idx) else {
            return self.make_refused_fit(
                0.0,
                "ruler has no track with enough subtitle lines".into(),
                started,
            );
        };
        Fit {
            pieces: outcome.pieces,
            sure: outcome.sure,
            how: How {
                container: self.container,
                source: self.source,
                track_codec: track.codec_id.clone(),
                track_language: track.language.clone(),
                track_number: track.track_number,
                windows_read: self.stats.windows_read,
                requests: self.stats.requests,
                bytes_read: self.stats.bytes_read,
                elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                reference_cues: track.cues.len(),
                status: outcome.status,
            },
        }
    }

    fn make_refused_fit(&self, sure: f64, reason: String, started: Instant) -> Fit {
        let first = self.tracks.first();
        Fit {
            pieces: vec![Piece::identity()],
            sure,
            how: How {
                container: self.container,
                source: self.source,
                track_codec: first.map_or_else(String::new, |track| track.codec_id.clone()),
                track_language: first.and_then(|track| track.language.clone()),
                track_number: first.map_or(0, |track| track.track_number),
                windows_read: self.stats.windows_read,
                requests: self.stats.requests,
                bytes_read: self.stats.bytes_read,
                elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                reference_cues: first.map_or(0, |track| track.cues.len()),
                status: AlignStatus::Refused { reason },
            },
        }
    }
}

/// One-shot alignment using default limits (at most 2 concurrent reads, 150 MiB, 12 s).
pub fn align<Source: Bytes + ?Sized>(
    bytes: &Source,
    outside_cues: &[Cue],
) -> Result<Fit, AlignError> {
    align_with_config(bytes, outside_cues, &AlignConfig::default())
}

/// One-shot alignment with custom resource and accuracy limits.
///
/// For Matroska files with complete subtitle entries in `Cues` and for MP4 files, reads only
/// headers/tables (zero film windows). For video-only-index Matroska files, reads windows
/// progressively until the fit is sure or the byte/time budget is exhausted.
pub fn align_with_config<Source: Bytes + ?Sized>(
    bytes: &Source,
    outside_cues: &[Cue],
    config: &AlignConfig,
) -> Result<Fit, AlignError> {
    if outside_cues.is_empty() {
        return Err(AlignError::EmptyOutsideCues);
    }
    if outside_cues.len() > MAX_OUTSIDE_CUES {
        return Err(AlignError::CorruptContainer(format!(
            "outside subtitle exceeds maximum of {MAX_OUTSIDE_CUES} cues"
        )));
    }

    let reader = BudgetReader::new(bytes, config);
    let initial = reader.read_range(0, INITIAL_PROBE_BYTES)?;
    if initial.bytes.len() < 12 {
        return Err(AlignError::TruncatedFile(
            "file is too small to identify container".into(),
        ));
    }

    if is_ebml(&initial.bytes) {
        let index = parse_mkv_index(&reader, &initial.bytes)?;
        if let Some(complete_tracks) = index.complete_index_tracks() {
            let dur = index.duration_secs.unwrap_or_else(|| {
                complete_tracks
                    .iter()
                    .filter_map(|track| track.cues.last().map(|cue| cue.end))
                    .fold(1.0_f64, f64::max)
            });
            let mut ruler = Ruler {
                container: ContainerKind::Matroska,
                source: RulerSource::MatroskaIndex,
                duration_secs: dur,
                spans: vec![WindowSpan::new(0.0, dur)],
                tracks: complete_tracks,
                stats: reader.stats(0),
            };
            ruler.enforce_memory_limit(config.max_ruler_bytes);
            let mut fit = ruler.fit_with_config(outside_cues, config);
            fit.how.elapsed_ms = reader.elapsed_ms();
            return Ok(fit);
        }

        if config.index_only {
            return Err(AlignError::NoIndex(
                "Matroska Cues index has no complete subtitle track".into(),
            ));
        }

        align_mkv_windows_progressive(&reader, &index, outside_cues, config)
    } else if is_mp4(&initial.bytes) {
        let mut ruler = read_mp4_ruler(&reader, &initial.bytes)?;
        ruler.enforce_memory_limit(config.max_ruler_bytes);
        let mut fit = ruler.fit_with_config(outside_cues, config);
        fit.how.elapsed_ms = reader.elapsed_ms();
        Ok(fit)
    } else {
        Err(AlignError::UnsupportedContainer(
            "unrecognized container header (expected Matroska or MP4)".into(),
        ))
    }
}

fn read_mp4_ruler<Source: Bytes + ?Sized>(
    reader: &BudgetReader<'_, Source>,
    initial_buf: &[u8],
) -> Result<Ruler, AlignError> {
    let mp4_subs = parse_mp4_subtitles(reader, initial_buf)?;
    let viable: Vec<RulerTrack> = mp4_subs
        .tracks
        .into_iter()
        .filter(|track| track.cues.len() >= MIN_RULER_CUES)
        .collect();
    if viable.is_empty() {
        return Err(AlignError::NoUsableSubtitleTrack(
            "MP4 subtitle tracks have too few lines to serve as a ruler".into(),
        ));
    }
    Ok(Ruler {
        container: ContainerKind::Mp4,
        source: RulerSource::Mp4SampleTable,
        duration_secs: mp4_subs.duration_secs,
        spans: vec![mp4_subs.span],
        tracks: viable,
        stats: reader.stats(0),
    })
}

fn read_mkv_ruler<Source: Bytes + ?Sized>(
    reader: &BudgetReader<'_, Source>,
    initial_buf: &[u8],
    config: &AlignConfig,
) -> Result<Ruler, AlignError> {
    let index = parse_mkv_index(reader, initial_buf)?;

    if let Some(complete_tracks) = index.complete_index_tracks() {
        let dur = index.duration_secs.unwrap_or_else(|| {
            complete_tracks
                .iter()
                .filter_map(|track| track.cues.last().map(|cue| cue.end))
                .fold(1.0_f64, f64::max)
        });
        return Ok(Ruler {
            container: ContainerKind::Matroska,
            source: RulerSource::MatroskaIndex,
            duration_secs: dur,
            spans: vec![WindowSpan::new(0.0, dur)],
            tracks: complete_tracks,
            stats: reader.stats(0),
        });
    }

    if config.index_only {
        return Err(AlignError::NoIndex(
            "Matroska Cues index has no complete subtitle track".into(),
        ));
    }

    // Video-only index: read sparse windows progressively up to a rich ruler or budget/deadline.
    let window_data = read_windows_for_ruler(reader, &index, config)?;
    let tracks = build_window_ruler_tracks(&index.tracks, &window_data.per_track);
    if tracks.is_empty() {
        return Err(AlignError::NoUsableSubtitleTrack(
            "embedded subtitle tracks have too few lines to serve as a ruler".into(),
        ));
    }
    let dur = index
        .duration_secs
        .unwrap_or_else(|| window_data.spans.last().map_or(1.0, |span| span.end));
    Ok(Ruler {
        container: ContainerKind::Matroska,
        source: RulerSource::MatroskaWindows,
        duration_secs: dur,
        spans: window_data.spans,
        tracks,
        stats: reader.stats(window_data.windows_read),
    })
}

struct WindowRulerData {
    spans: Vec<WindowSpan>,
    per_track: BTreeMap<u64, Vec<Cue>>,
    windows_read: usize,
}

/// Read windows for `Ruler::read` (without knowing `outside_cues` yet), aiming for a rich ruler
/// (~200+ cues) while adapting window sizes to measured throughput and respecting the hard deadline.
fn read_windows_for_ruler<Source: Bytes + ?Sized>(
    reader: &BudgetReader<'_, Source>,
    index: &MkvIndex,
    _config: &AlignConfig,
) -> Result<WindowRulerData, AlignError> {
    let mut extracts: Vec<WindowExtract> = Vec::with_capacity(24);
    let mut windows_read = 0_usize;

    let initial_cap = reader
        .time_budget_bytes(Duration::from_millis(700))
        .min((reader.remaining_bytes().saturating_mul(45)) / 100)
        .min(48 * 1024 * 1024);
    if initial_cap < 256 * 1024 {
        return Err(if reader.is_expired() {
            AlignError::Timeout
        } else {
            AlignError::BudgetExceeded {
                max_bytes: reader.bytes_read().saturating_add(reader.remaining_bytes()),
            }
        });
    }

    let initial_ranges = plan_initial_windows(index, initial_cap, INITIAL_WINDOWS);
    if initial_ranges.is_empty() {
        return Err(AlignError::NoIndex(
            "could not plan any byte windows from Matroska Cues".into(),
        ));
    }

    fetch_window_batch(
        reader,
        index,
        &initial_ranges,
        &mut extracts,
        &mut windows_read,
        true,
    )?;

    let (mut spans, mut per_track) = merge_window_extracts(&extracts)?;
    let film_dur = index
        .duration_secs
        .unwrap_or_else(|| spans.last().map_or(0.0, |span| span.end + 10.0));

    // Keep reading fill-in batches until we have >= 200 cues (or >= 22 on short films) or budget ends.
    let target_cues = if film_dur > 1800.0 { 220 } else { 28 };
    for _round in 0..8 {
        let best_cues = best_non_forced_cue_count(&index.tracks, &per_track);
        let cov = covered_fraction(&spans, film_dur);
        if best_cues >= target_cues || cov >= 0.75 {
            break;
        }
        let usable = reader.time_budget_bytes(Duration::from_millis(800));
        if usable < 1024 * 1024 || spans.len() < 2 {
            break;
        }

        let fill_centers = plan_fill_in_centers(&spans, &per_track, &index.tracks, film_dur, 4);
        if fill_centers.is_empty() {
            break;
        }
        let count = fill_centers.len() as u64;
        let per_win_cap = (usable / count.max(1)).clamp(256 * 1024, 6 * 1024 * 1024);
        let fill_ranges: Vec<(u64, u64)> = fill_centers
            .into_iter()
            .filter_map(|time| plan_window_at(index, time, 30.0, per_win_cap))
            .collect();
        if fill_ranges.is_empty() {
            break;
        }
        let got_any = fetch_window_batch(
            reader,
            index,
            &fill_ranges,
            &mut extracts,
            &mut windows_read,
            false,
        )?;
        if !got_any {
            break;
        }
        let merged = merge_window_extracts(&extracts)?;
        spans = merged.0;
        per_track = merged.1;
    }

    Ok(WindowRulerData {
        spans,
        per_track,
        windows_read,
    })
}

/// Progressive window alignment for video-only-index Matroska files:
/// keeps reading additional windows (planned with measured throughput under the single hard
/// deadline) until alignment is confident and well-supported, or bytes/time run out.
fn align_mkv_windows_progressive<Source: Bytes + ?Sized>(
    reader: &BudgetReader<'_, Source>,
    index: &MkvIndex,
    outside_cues: &[Cue],
    config: &AlignConfig,
) -> Result<Fit, AlignError> {
    let mut extracts: Vec<WindowExtract> = Vec::with_capacity(32);
    let mut windows_read: usize = 0;

    // Plan initial 8 windows using measured/default relay speed so we leave time for progressive
    // follow-up rounds if needed.
    let initial_budget = reader
        .time_budget_bytes(Duration::from_millis(800))
        .min((reader.remaining_bytes().saturating_mul(45)) / 100)
        .min(48 * 1024 * 1024);

    if initial_budget < 256 * 1024 {
        return Err(if reader.is_expired() {
            AlignError::Timeout
        } else {
            AlignError::BudgetExceeded {
                max_bytes: config.max_bytes,
            }
        });
    }

    let initial_ranges = plan_initial_windows(index, initial_budget, INITIAL_WINDOWS);
    if initial_ranges.is_empty() {
        return Err(AlignError::NoIndex(
            "could not plan any byte windows from Matroska Cues".into(),
        ));
    }

    fetch_window_batch(
        reader,
        index,
        &initial_ranges,
        &mut extracts,
        &mut windows_read,
        true,
    )?;

    let film_dur = index.duration_secs.unwrap_or_else(|| {
        extracts
            .iter()
            .map(|entry| entry.span.end)
            .fold(1.0_f64, f64::max)
    });

    let mut best_fit: Option<Fit> = None;

    for round in 0..10 {
        let (spans, per_track) = merge_window_extracts(&extracts)?;
        let tracks = build_window_ruler_tracks(&index.tracks, &per_track);

        if !tracks.is_empty() {
            let extra_reads = Cell::new(0_usize);
            let outcome_opt = align_competing_tracks(
                outside_cues,
                &tracks,
                &spans,
                false,
                config,
                |track_num, center_time| {
                    let usable = reader.time_budget_bytes(Duration::from_millis(600));
                    if usable < 256 * 1024 {
                        return None;
                    }
                    let cap = (usable / 2).clamp(256 * 1024, 3 * 1024 * 1024);
                    let (pos, len) = plan_window_at(index, center_time, 20.0, cap)?;
                    let part = reader.read_range(pos, len).ok()?;
                    extra_reads.set(extra_reads.get() + 1);
                    let ext = extract_window_subtitles(&part.bytes, index)?;
                    let cues = ext.track_cues.get(&track_num).cloned().unwrap_or_default();
                    Some((ext.span, cues))
                },
            );
            windows_read += extra_reads.get();

            if let Some((track_idx, outcome)) = outcome_opt
                && let Some(track) = tracks.get(track_idx)
            {
                let fit = Fit {
                    pieces: outcome.pieces,
                    sure: outcome.sure,
                    how: How {
                        container: ContainerKind::Matroska,
                        source: RulerSource::MatroskaWindows,
                        track_codec: track.codec_id.clone(),
                        track_language: track.language.clone(),
                        track_number: track.track_number,
                        windows_read,
                        requests: reader.requests(),
                        bytes_read: reader.bytes_read(),
                        elapsed_ms: reader.elapsed_ms(),
                        reference_cues: track.cues.len(),
                        status: outcome.status,
                    },
                };

                let accepted = fit.is_accepted();
                let cov = covered_fraction(&spans, film_dur);
                let enough_lines_for_precision = if film_dur > 1800.0 {
                    track.cues.len() >= 140.min((outside_cues.len() / 5).max(30)) || round >= 2
                } else {
                    track.cues.len() >= 22.min((outside_cues.len() / 2).max(10))
                        || cov >= 0.18
                        || round >= 2
                };

                // Stop as soon as we have a confident fit with enough lines for tight shift accuracy!
                if accepted && fit.sure >= 0.72 && enough_lines_for_precision {
                    return Ok(fit);
                }
                if accepted && round >= 3 {
                    return Ok(fit);
                }

                best_fit = Some(fit);
            }
        }

        // Not sure yet (or too few cues for tight accuracy): check remaining time/bytes budget.
        let cov = covered_fraction(&spans, film_dur);
        let usable = reader.time_budget_bytes(Duration::from_millis(800));
        if cov >= 0.85
            || usable < 512 * 1024
            || reader.remaining_time() < Duration::from_millis(900)
        {
            break;
        }

        let fill_centers = plan_fill_in_centers(&spans, &per_track, &index.tracks, film_dur, 4);
        if fill_centers.is_empty() {
            break;
        }
        let count = fill_centers.len() as u64;
        let per_win_cap = (usable / count.max(1)).clamp(256 * 1024, 6 * 1024 * 1024);
        let fill_ranges: Vec<(u64, u64)> = fill_centers
            .into_iter()
            .filter_map(|time| plan_window_at(index, time, 30.0, per_win_cap))
            .collect();
        if fill_ranges.is_empty() {
            break;
        }

        let got_any = fetch_window_batch(
            reader,
            index,
            &fill_ranges,
            &mut extracts,
            &mut windows_read,
            false,
        )?;
        if !got_any {
            break;
        }
    }

    if let Some(mut fit) = best_fit {
        fit.how.windows_read = windows_read;
        fit.how.requests = reader.requests();
        fit.how.bytes_read = reader.bytes_read();
        fit.how.elapsed_ms = reader.elapsed_ms();
        return Ok(fit);
    }

    Err(AlignError::NoUsableSubtitleTrack(
        "embedded subtitle tracks have too few lines to serve as a ruler".into(),
    ))
}

/// Fetch a batch of MKV byte ranges and parse subtitle blocks out of them.
/// When `is_initial == true`, propagates timeout/budget/range errors and fails if 0 clusters parsed.
/// When `is_initial == false`, stops cleanly on timeout/budget so already-collected windows are kept!
fn fetch_window_batch<Source: Bytes + ?Sized>(
    reader: &BudgetReader<'_, Source>,
    index: &MkvIndex,
    ranges: &[(u64, u64)],
    extracts: &mut Vec<WindowExtract>,
    windows_read: &mut usize,
    is_initial: bool,
) -> Result<bool, AlignError> {
    let before = extracts.len();
    let mut first_err: Option<AlignError> = None;

    for res in reader.read_ranges_batched(ranges) {
        match res {
            Ok(part) => {
                *windows_read += 1;
                if let Some(ext) = extract_window_subtitles(&part.bytes, index) {
                    extracts.push(ext);
                }
            }
            Err(err @ AlignError::RangeUnsupported(_)) => return Err(err),
            Err(err @ (AlignError::Timeout | AlignError::BudgetExceeded { .. })) => {
                if is_initial && extracts.is_empty() {
                    return Err(err);
                }
                break;
            }
            Err(err) => {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
    }

    if is_initial && extracts.is_empty() {
        return Err(first_err.unwrap_or_else(|| {
            AlignError::TruncatedFile(
                "no Matroska clusters could be parsed from sampled windows".into(),
            )
        }));
    }

    Ok(extracts.len() > before)
}

fn build_window_ruler_tracks(
    tracks: &[SubtitleTrackInfo],
    per_track: &BTreeMap<u64, Vec<Cue>>,
) -> Vec<RulerTrack> {
    tracks
        .iter()
        .filter_map(|track| {
            let cues = per_track.get(&track.track_number)?;
            if cues.len() < MIN_RULER_CUES {
                return None;
            }
            Some(RulerTrack {
                track_number: track.track_number,
                codec_id: track.codec_id.clone(),
                language: track.language.clone(),
                is_forced: track.is_forced,
                is_commentary: track.is_commentary,
                is_pgs: track.is_pgs,
                cues: cues.clone(),
            })
        })
        .collect()
}

fn covered_fraction(spans: &[WindowSpan], film_dur: f64) -> f64 {
    if film_dur <= 1.0 {
        return 1.0;
    }
    let total: f64 = spans.iter().map(WindowSpan::duration).sum();
    (total / film_dur).clamp(0.0, 1.0)
}

fn best_non_forced_cue_count(
    tracks: &[SubtitleTrackInfo],
    per_track: &BTreeMap<u64, Vec<Cue>>,
) -> usize {
    tracks
        .iter()
        .filter(|track| !track.is_forced && !track.is_commentary)
        .filter_map(|track| per_track.get(&track.track_number).map(Vec::len))
        .max()
        .unwrap_or(0)
}

fn plan_fill_in_centers(
    spans: &[WindowSpan],
    per_track: &BTreeMap<u64, Vec<Cue>>,
    tracks: &[SubtitleTrackInfo],
    film_dur: f64,
    max_count: usize,
) -> Vec<f64> {
    let body_lo = 0.04 * film_dur;
    let body_hi = 0.90 * film_dur;
    let mut chosen: Vec<f64> = Vec::with_capacity(max_count);

    let already_covered = |time: f64, picked: &[f64]| -> bool {
        spans
            .iter()
            .any(|win| time >= win.start - 2.0 && time <= win.end + 2.0)
            || picked.iter().any(|&center| (center - time).abs() < 8.0)
    };

    let best_cues: &[Cue] = tracks
        .iter()
        .filter(|track| !track.is_forced && !track.is_commentary)
        .filter_map(|track| per_track.get(&track.track_number).map(Vec::as_slice))
        .max_by_key(|cues| cues.len())
        .unwrap_or(&[]);

    // 1. Expand the OUTER edges of merged spans that already contain dialogue.
    let mut dialogue_spans: Vec<(usize, WindowSpan)> = spans
        .iter()
        .copied()
        .filter_map(|span| {
            let cnt = best_cues
                .iter()
                .filter(|cue| cue.end >= span.start && cue.start <= span.end)
                .count();
            (cnt > 0).then_some((cnt, span))
        })
        .collect();
    dialogue_spans.sort_by_key(|entry| std::cmp::Reverse(entry.0));

    let adj_limit = max_count / 2;
    for (_, span) in dialogue_spans {
        if chosen.len() >= adj_limit {
            break;
        }
        for cand in [span.start - 8.0, span.end + 8.0] {
            if chosen.len() >= adj_limit {
                break;
            }
            if cand >= body_lo && cand <= body_hi && !already_covered(cand, &chosen) {
                chosen.push(cand);
            }
        }
    }

    // 2. Fill remaining slots with midpoints of the largest unsampled gaps in the film body.
    let mut gaps: Vec<(f64, f64)> = spans
        .windows(2)
        .filter_map(|pair| {
            let (first, second) = (pair.first()?, pair.get(1)?);
            let gap = (second.start - first.end).max(0.0);
            let mid = f64::midpoint(first.end, second.start);
            (gap >= 16.0 && (film_dur <= 1.0 || (mid >= body_lo && mid <= body_hi)))
                .then_some((gap, mid))
        })
        .collect();
    gaps.sort_by(|left, right| right.0.total_cmp(&left.0));

    for (_, mid) in gaps {
        if chosen.len() >= max_count {
            break;
        }
        if !already_covered(mid, &chosen) {
            chosen.push(mid);
        }
    }

    chosen
}
