use crate::fft::{Complex32, FftPlan, corr_at_lag};
use crate::types::{AlignConfig, AlignStatus, Cue, Piece, RulerTrack, WindowSpan};

/// Standard NTSC film rate `24000 / 1001 ≈ 23.976024`.
pub(crate) const NTSC_FILM: f64 = 24000.0 / 1001.0;

/// The 7 required speed hypotheses: `1`, `25/23.976`, `24/23.976`, `25/24`, and their inverses.
pub(crate) const SPEEDS: [f64; 7] = [
    1.0,
    25.0 / NTSC_FILM,
    NTSC_FILM / 25.0,
    24.0 / NTSC_FILM,
    NTSC_FILM / 24.0,
    25.0 / 24.0,
    24.0 / 25.0,
];

/// Coarse FFT bin size: 0.1 s for short films (<= 30 min), 0.25 s for feature films (> 30 min).
/// `refine_shift` always refines continuously to 5 ms precision around the coarse peak.
const DT_SHORT: f64 = 0.1;
const DT_LONG: f64 = 0.25;
/// Gap below which consecutive cues are merged into one continuous spoken span.
const MERGE_GAP_SECS: f64 = 0.38;
/// Maximum video duration rasterized for hostile-input safety (12 hours).
const MAX_TIMELINE_SECS: f64 = 12.0 * 3600.0;

type PrefixSums = (Vec<f64>, Vec<f64>, Vec<f64>);
type ProbeFnOutput = (WindowSpan, Vec<Cue>);
type SplitPair<'win> = (&'win [WindowSpan], &'win [WindowSpan]);
type SegmentShift = (Vec<WindowSpan>, f64);

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to non-negative finite range bounded by upper"
)]
fn nonneg_f64_to_usize(val: f64, upper: usize) -> usize {
    if !val.is_finite() || val <= 0.0 {
        return 0;
    }
    if val >= upper as f64 {
        upper
    } else {
        val as usize
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "clamped to finite range within [0, upper]"
)]
fn nonneg_f64_to_isize(val: f64, upper: isize) -> isize {
    if !val.is_finite() || val <= 0.0 {
        return 0;
    }
    if val >= upper as f64 {
        upper
    } else {
        val as isize
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "signal pulse amplitude in [0.0, 1.0] fits in f32"
)]
fn pulse_f32(val: f64) -> f32 {
    val as f32
}

#[derive(Debug, Clone)]
pub(crate) struct AlignOutcome {
    pub pieces: Vec<Piece>,
    pub sure: f64,
    pub agreement: f64,
    pub status: AlignStatus,
}

#[derive(Debug, Clone)]
struct SpeechSignal {
    cues: Vec<Cue>,
    spans: Vec<Cue>,
    turn_onsets: Vec<f64>,
    internal_onsets: Vec<f64>,
}

impl SpeechSignal {
    fn from_cues(raw_cues: &[Cue], speed: f64) -> Self {
        let mut clean: Vec<Cue> = raw_cues
            .iter()
            .filter_map(|cue| {
                if !cue.start.is_finite() || !cue.end.is_finite() {
                    return None;
                }
                let start = (cue.start * speed).clamp(0.0, MAX_TIMELINE_SECS);
                let end = (cue.end * speed).clamp(start, MAX_TIMELINE_SECS);
                if end - start < 0.05 {
                    return None;
                }
                Some(Cue::new(
                    start,
                    (start + (end - start).min(20.0)).min(MAX_TIMELINE_SECS),
                ))
            })
            .collect();
        clean.sort_by(|left, right| left.start.total_cmp(&right.start));

        let mut spans: Vec<Cue> = Vec::with_capacity(clean.len());
        let mut turn_onsets: Vec<f64> = Vec::with_capacity(clean.len());
        let mut internal_onsets: Vec<f64> = Vec::new();

        for &cue in &clean {
            if let Some(last) = spans.last_mut()
                && cue.start <= last.end + MERGE_GAP_SECS
            {
                if cue.start > last.start + 0.25 {
                    internal_onsets.push(cue.start);
                }
                last.end = last.end.max(cue.end);
                continue;
            }
            turn_onsets.push(cue.start);
            spans.push(cue);
        }

        Self {
            cues: clean,
            spans,
            turn_onsets,
            internal_onsets,
        }
    }

    fn rasterize(&self, len: usize, bin_secs: f64) -> (Vec<f32>, Vec<f32>) {
        let mut act = vec![0.0_f32; len];
        let mut ons = vec![0.0_f32; len];

        for span in &self.spans {
            let start_idx = nonneg_f64_to_usize((span.start / bin_secs).floor(), len);
            let end_idx = nonneg_f64_to_usize((span.end / bin_secs).ceil(), len);
            for slot in act.iter_mut().take(end_idx).skip(start_idx) {
                *slot = 1.0;
            }
        }

        let half_width = (0.35 / bin_secs).max(1.8);
        let max_bin = len.saturating_sub(1).cast_signed();
        let add_pulse = |buf: &mut [f32], time: f64, weight: f32| {
            let center = time / bin_secs;
            let low = nonneg_f64_to_isize((center - half_width).floor(), max_bin);
            let high = nonneg_f64_to_isize((center + half_width).ceil(), max_bin);
            for idx in low..=high {
                let dist = ((idx as f64) - center).abs();
                let val = pulse_f32((1.0 - dist / half_width).max(0.0)) * weight;
                if let Some(slot) = buf.get_mut(idx.cast_unsigned())
                    && val > *slot
                {
                    *slot = val;
                }
            }
        };

        for &time in &self.turn_onsets {
            add_pulse(&mut ons, time, 1.0);
        }
        for &time in &self.internal_onsets {
            add_pulse(&mut ons, time, 0.35);
        }

        (act, ons)
    }
}

fn build_prefix_sums(act: &[f32], ons: &[f32]) -> PrefixSums {
    let len = act.len();
    let mut pref_act = Vec::with_capacity(len + 1);
    let mut pref_ons = Vec::with_capacity(len + 1);
    let mut pref_ons_sq = Vec::with_capacity(len + 1);
    pref_act.push(0.0);
    pref_ons.push(0.0);
    pref_ons_sq.push(0.0);
    let mut sum_act = 0.0_f64;
    let mut sum_ons = 0.0_f64;
    let mut sum_ons_sq = 0.0_f64;
    for (&act_val, &ons_val) in act.iter().zip(ons.iter()) {
        sum_act += f64::from(act_val);
        let ons_f64 = f64::from(ons_val);
        sum_ons += ons_f64;
        sum_ons_sq += ons_f64 * ons_f64;
        pref_act.push(sum_act);
        pref_ons.push(sum_ons);
        pref_ons_sq.push(sum_ons_sq);
    }
    (pref_act, pref_ons, pref_ons_sq)
}

#[inline]
fn range_sum(prefix: &[f64], start: isize, end: isize) -> f64 {
    let max_idx = prefix.len().saturating_sub(1).cast_signed();
    let start_idx = start.clamp(0, max_idx).cast_unsigned();
    let end_idx = end.clamp(0, max_idx).cast_unsigned();
    if end_idx <= start_idx {
        return 0.0;
    }
    let end_val = prefix.get(end_idx).copied().unwrap_or(0.0);
    let start_val = prefix.get(start_idx).copied().unwrap_or(0.0);
    end_val - start_val
}

struct PrecomputedOutside {
    signal: SpeechSignal,
    fft_act: Vec<Complex32>,
    fft_ons: Vec<Complex32>,
    pref_act: Vec<f64>,
    pref_ons: Vec<f64>,
    pref_ons_sq: Vec<f64>,
}

/// Precomputed outside FFTs and O(1) prefix sums across all 7 speeds,
/// reused across all competing tracks in a [`crate::Ruler`].
pub(crate) struct OutsideBank {
    bin_secs: f64,
    len: usize,
    plan: FftPlan,
    max_shift: f64,
    max_lag: isize,
    outside_count: usize,
    speeds: Vec<PrecomputedOutside>,
}

impl OutsideBank {
    pub(crate) fn build(outside_cues: &[Cue], max_win_end: f64, config: &AlignConfig) -> Self {
        let max_shift = config.max_shift.clamp(1.0, 600.0);

        let max_out_end = outside_cues
            .iter()
            .filter(|cue| cue.end.is_finite())
            .map(|cue| cue.end)
            .fold(0.0_f64, f64::max)
            * 1.06;
        let max_time = max_win_end.max(max_out_end).min(MAX_TIMELINE_SECS) + 10.0;
        let bin_secs = if max_time > 1800.0 { DT_LONG } else { DT_SHORT };
        let max_lag = nonneg_f64_to_isize((max_shift / bin_secs).ceil(), 60_000);
        let len = nonneg_f64_to_usize((max_time / bin_secs).ceil(), 1_000_000).max(256);
        let fft_size = (len + (2 * max_lag.cast_unsigned()) + 32).next_power_of_two();
        let plan = FftPlan::new(fft_size);

        let speeds = SPEEDS
            .iter()
            .map(|&speed| {
                let signal = SpeechSignal::from_cues(outside_cues, speed);
                let (act, ons) = signal.rasterize(len, bin_secs);
                let (pref_act, pref_ons, pref_ons_sq) = build_prefix_sums(&act, &ons);
                let fft_act = plan.fft_real(&act);
                let fft_ons = plan.fft_real(&ons);
                PrecomputedOutside {
                    signal,
                    fft_act,
                    fft_ons,
                    pref_act,
                    pref_ons,
                    pref_ons_sq,
                }
            })
            .collect();

        Self {
            bin_secs,
            len,
            plan,
            max_shift,
            max_lag,
            outside_count: outside_cues.len(),
            speeds,
        }
    }
}

struct MaskedRefFft {
    /// Merged integer bin intervals `[start, end)` of the active window mask.
    bin_windows: Vec<(isize, isize)>,
    win_sum: f64,
    ref_act_sum: f64,
    prob_ref: f64,
    mean_ref_ons: f64,
    var_ref_ons: f64,
    fft_ref_act: Vec<Complex32>,
    fft_ref_ons: Vec<Complex32>,
}

impl MaskedRefFft {
    fn build(ref_sig: &SpeechSignal, windows: &[WindowSpan], bank: &OutsideBank) -> Option<Self> {
        let len = bank.len;
        let bin_secs = bank.bin_secs;

        let mut bin_windows: Vec<(usize, usize)> = windows
            .iter()
            .filter_map(|win| {
                let start = nonneg_f64_to_usize((win.start / bin_secs).floor(), len);
                let end = nonneg_f64_to_usize((win.end / bin_secs).ceil(), len);
                (end > start).then_some((start, end))
            })
            .collect();
        bin_windows.sort_by_key(|&(start, _)| start);
        let mut merged_bins: Vec<(usize, usize)> = Vec::with_capacity(bin_windows.len());
        for (start, end) in bin_windows {
            if let Some(last) = merged_bins.last_mut()
                && start <= last.1
            {
                last.1 = last.1.max(end);
                continue;
            }
            merged_bins.push((start, end));
        }

        let win_sum: f64 = merged_bins
            .iter()
            .map(|&(start, end)| (end - start) as f64)
            .sum();
        if win_sum * bin_secs < 4.0 {
            return None;
        }

        let (raw_act, raw_ons) = ref_sig.rasterize(len, bin_secs);
        let mut ref_act = vec![0.0_f32; len];
        let mut ref_ons = vec![0.0_f32; len];
        let mut ref_act_sum = 0.0_f64;
        let mut ref_ons_sum = 0.0_f64;
        let mut ref_ons_sq = 0.0_f64;

        for &(start, end) in &merged_bins {
            let Some(src_act) = raw_act.get(start..end) else {
                continue;
            };
            let Some(src_ons) = raw_ons.get(start..end) else {
                continue;
            };
            let Some(dst_act) = ref_act.get_mut(start..end) else {
                continue;
            };
            let Some(dst_ons) = ref_ons.get_mut(start..end) else {
                continue;
            };
            for ((out_a, out_o), (&in_a, &in_o)) in dst_act
                .iter_mut()
                .zip(dst_ons.iter_mut())
                .zip(src_act.iter().zip(src_ons.iter()))
            {
                *out_a = in_a;
                *out_o = in_o;
                ref_act_sum += f64::from(in_a);
                let ons_f64 = f64::from(in_o);
                ref_ons_sum += ons_f64;
                ref_ons_sq += ons_f64 * ons_f64;
            }
        }

        if ref_act_sum * bin_secs < 1.5 {
            return None;
        }
        let prob_ref = ref_act_sum / win_sum;
        if prob_ref <= 0.005 || prob_ref >= 0.995 {
            return None;
        }

        let mean_ref_ons = ref_ons_sum / win_sum;
        let var_ref_ons = (ref_ons_sq / win_sum - mean_ref_ons * mean_ref_ons).max(0.0);

        let fft_ref_act = bank.plan.fft_real(&ref_act);
        let fft_ref_ons = bank.plan.fft_real(&ref_ons);

        Some(Self {
            bin_windows: merged_bins
                .into_iter()
                .map(|(start, end)| (start.cast_signed(), end.cast_signed()))
                .collect(),
            win_sum,
            ref_act_sum,
            prob_ref,
            mean_ref_ons,
            var_ref_ons,
            fft_ref_act,
            fft_ref_ons,
        })
    }
}

#[derive(Debug, Clone)]
struct ScanResult {
    speed_idx: usize,
    best_shift: f64,
    best_score: f64,
    scores: Vec<f64>,
}

/// Fast 2-IFFT + O(1) prefix-sum scan for one speed.
fn scan_one_speed(
    ref_fft: &MaskedRefFft,
    out_fft: &PrecomputedOutside,
    speed_idx: usize,
    bank: &OutsideBank,
    scratch_act: &mut [Complex32],
    scratch_ons: &mut [Complex32],
) -> ScanResult {
    bank.plan
        .correlate_into(&ref_fft.fft_ref_act, &out_fft.fft_act, scratch_act);
    bank.plan
        .correlate_into(&ref_fft.fft_ref_ons, &out_fft.fft_ons, scratch_ons);

    let max_lag = bank.max_lag;
    let bin_secs = bank.bin_secs;
    let min_out_speech = (0.20 * ref_fft.ref_act_sum).clamp(1.5 / bin_secs, 4.5 / bin_secs);
    let total_lags = (2 * max_lag + 1).cast_unsigned();
    let mut scores = vec![0.0_f64; total_lags];

    let mut best_score = 0.0_f64;
    let mut best_lag = 0_isize;
    let inv_win = 1.0 / ref_fft.win_sum;
    let prob_ref_var = ref_fft.prob_ref * (1.0 - ref_fft.prob_ref);
    let single_win = ref_fft.bin_windows.len() == 1;

    for lag in -max_lag..=max_lag {
        let (out_speech, sum_ons, sum_ons_sq) =
            if single_win && let Some(&(win_start, win_end)) = ref_fft.bin_windows.first() {
                let start = win_start - lag;
                let end = win_end - lag;
                (
                    range_sum(&out_fft.pref_act, start, end),
                    range_sum(&out_fft.pref_ons, start, end),
                    range_sum(&out_fft.pref_ons_sq, start, end),
                )
            } else {
                let mut act_acc = 0.0_f64;
                let mut ons_acc = 0.0_f64;
                let mut ons_sq_acc = 0.0_f64;
                for &(win_start, win_end) in &ref_fft.bin_windows {
                    let start = win_start - lag;
                    let end = win_end - lag;
                    act_acc += range_sum(&out_fft.pref_act, start, end);
                    ons_acc += range_sum(&out_fft.pref_ons, start, end);
                    ons_sq_acc += range_sum(&out_fft.pref_ons_sq, start, end);
                }
                (act_acc, ons_acc, ons_sq_acc)
            };

        if out_speech < min_out_speech {
            continue;
        }
        let prob_out = (out_speech * inv_win).clamp(0.0, 1.0);
        if prob_out <= 0.005 || prob_out >= 0.995 {
            continue;
        }

        let cov_act = corr_at_lag(scratch_act, lag) * inv_win - ref_fft.prob_ref * prob_out;
        let denom_act = (prob_ref_var * prob_out * (1.0 - prob_out))
            .max(1e-6)
            .sqrt();
        let corr_act = (cov_act / denom_act).clamp(-1.0, 1.0);
        if corr_act <= 0.0 {
            continue;
        }

        let mean_out = sum_ons * inv_win;
        let var_out = (sum_ons_sq * inv_win - mean_out * mean_out).max(0.0);
        let corr_ons = if ref_fft.var_ref_ons > 1e-6 && var_out > 1e-6 {
            let cov_ons = corr_at_lag(scratch_ons, lag) * inv_win - ref_fft.mean_ref_ons * mean_out;
            (cov_ons / (ref_fft.var_ref_ons * var_out).sqrt()).clamp(-1.0, 1.0)
        } else {
            0.0
        };

        let score = 0.55 * corr_act + 0.45 * corr_ons.max(0.0);
        let idx = (lag + max_lag).cast_unsigned();
        if let Some(slot) = scores.get_mut(idx) {
            *slot = score;
        }
        if score > best_score {
            best_score = score;
            best_lag = lag;
        }
    }

    ScanResult {
        speed_idx,
        best_shift: (best_lag as f64) * bin_secs,
        best_score,
        scores,
    }
}

#[derive(Debug, Clone, Copy)]
struct PeakStats {
    speed_idx: usize,
    shift: f64,
    score: f64,
    second_best: f64,
    z_score: f64,
}

fn scan_all_speeds(
    ref_sig: &SpeechSignal,
    bank: &OutsideBank,
    windows: &[WindowSpan],
    scratch_act: &mut [Complex32],
    scratch_ons: &mut [Complex32],
) -> Option<PeakStats> {
    let ref_fft = MaskedRefFft::build(ref_sig, windows, bank)?;
    let scans: Vec<ScanResult> = bank
        .speeds
        .iter()
        .enumerate()
        .map(|(i, out_fft)| scan_one_speed(&ref_fft, out_fft, i, bank, scratch_act, scratch_ons))
        .collect();

    let mut best_idx = 0_usize;
    let mut best_adj = -1.0_f64;
    for (i, scan) in scans.iter().enumerate() {
        let bonus = if i == 0 { 0.008 } else { 0.0 };
        if scan.best_score + bonus > best_adj {
            best_adj = scan.best_score + bonus;
            best_idx = i;
        }
    }

    let best_scan = scans.get(best_idx)?;
    let best_speed = SPEEDS.get(best_idx).copied().unwrap_or(1.0);
    let best_shift = best_scan.best_shift;

    let win_start_vid = windows.first().map_or(0.0, |win| win.start);
    let win_end_vid = windows.last().map_or(win_start_vid, |win| win.end);
    let out_low = ((win_start_vid - best_shift) / best_speed).max(0.0);
    let out_high = ((win_end_vid - best_shift) / best_speed).max(out_low);

    Some(compute_peak_stats(
        &scans,
        best_idx,
        best_shift,
        best_scan.best_score,
        out_low,
        out_high,
        bank.max_lag,
        bank.bin_secs,
    ))
}

#[inline]
fn min_line_distance(
    speed_one: f64,
    shift_one: f64,
    speed_two: f64,
    shift_two: f64,
    out_low: f64,
    out_high: f64,
) -> f64 {
    let delta_speed = speed_two - speed_one;
    let delta_shift = shift_two - shift_one;
    if delta_speed.abs() < 1e-9 {
        return delta_shift.abs();
    }
    let cross = -delta_shift / delta_speed;
    if cross >= out_low && cross <= out_high {
        return 0.0;
    }
    let at_low = (delta_speed * out_low + delta_shift).abs();
    let at_high = (delta_speed * out_high + delta_shift).abs();
    at_low.min(at_high)
}

fn compute_peak_stats(
    scans: &[ScanResult],
    best_speed_idx: usize,
    best_shift: f64,
    best_score: f64,
    out_low: f64,
    out_high: f64,
    max_lag: isize,
    bin_secs: f64,
) -> PeakStats {
    let best_speed = SPEEDS.get(best_speed_idx).copied().unwrap_or(1.0);
    let mut second_best = 0.0_f64;
    let mut sum = 0.0_f64;
    let mut sum_sq = 0.0_f64;
    let mut count = 0_u64;

    for scan in scans {
        let speed = SPEEDS.get(scan.speed_idx).copied().unwrap_or(1.0);
        let same_speed = scan.speed_idx == best_speed_idx;
        let excl = if same_speed { 4.0 } else { 3.5 };
        for (idx, &val) in scan.scores.iter().enumerate() {
            let lag = idx.cast_signed() - max_lag;
            let shift = (lag as f64) * bin_secs;
            if min_line_distance(best_speed, best_shift, speed, shift, out_low, out_high) <= excl {
                continue;
            }
            if val > second_best {
                second_best = val;
            }
            sum += val;
            sum_sq += val * val;
            count += 1;
        }
    }

    let (bg_mean, bg_std) = if count > 10 {
        let mean = sum / (count as f64);
        let var = (sum_sq / (count as f64) - mean * mean).max(0.0);
        (mean, var.sqrt())
    } else {
        (0.0, 0.05)
    };
    let z_score = (best_score - bg_mean) / bg_std.max(0.025);

    PeakStats {
        speed_idx: best_speed_idx,
        shift: best_shift,
        score: best_score,
        second_best,
        z_score,
    }
}

/// Pre-clipped reference data for a window subset so `refine_shift` does zero redundant work.
struct ClippedRef {
    windows: Vec<WindowSpan>,
    win_total: f64,
    ref_spans: Vec<Cue>,
    ref_total: f64,
    ref_ons: Vec<f64>,
    ref_starts: Vec<f64>,
}

impl ClippedRef {
    fn new(ref_sig: &SpeechSignal, raw_windows: &[WindowSpan]) -> Self {
        let mut windows = raw_windows.to_vec();
        windows.sort_by(|left, right| left.start.total_cmp(&right.start));
        let mut merged: Vec<WindowSpan> = Vec::with_capacity(windows.len());
        for win in windows {
            if let Some(last) = merged.last_mut()
                && win.start <= last.end + 1e-6
            {
                last.end = last.end.max(win.end);
                continue;
            }
            merged.push(win);
        }

        let win_total: f64 = merged.iter().map(WindowSpan::duration).sum();
        let ref_spans = clip_spans_to_windows(&ref_sig.spans, &merged, 0.0);
        let ref_total: f64 = ref_spans.iter().map(Cue::duration).sum();
        let ref_ons: Vec<f64> = ref_sig
            .turn_onsets
            .iter()
            .copied()
            .filter(|&time| in_any_window(time, &merged))
            .collect();
        let ref_starts: Vec<f64> = ref_sig
            .cues
            .iter()
            .map(|cue| cue.start)
            .filter(|&time| in_any_window(time, &merged))
            .collect();

        Self {
            windows: merged,
            win_total,
            ref_spans,
            ref_total,
            ref_ons,
            ref_starts,
        }
    }
}

/// Fast zero-sort continuous score using pre-clipped reference data.
fn score_preclipped(
    cref: &ClippedRef,
    out_sig_scaled: &SpeechSignal,
    shift: f64,
    onset_sigma: f64,
    out_spans_buf: &mut Vec<Cue>,
    out_ons_buf: &mut Vec<f64>,
) -> (f64, f64, usize) {
    if cref.win_total < 2.0 || cref.ref_total < 0.5 {
        return (0.0, 0.0, 0);
    }

    out_spans_buf.clear();
    let mut out_total = 0.0_f64;
    for win in &cref.windows {
        let low = out_sig_scaled
            .spans
            .partition_point(|span| span.end + shift <= win.start);
        for span in out_sig_scaled.spans.get(low..).unwrap_or(&[]) {
            let start = span.start + shift;
            if start >= win.end {
                break;
            }
            let clipped_start = start.max(win.start);
            let clipped_end = (span.end + shift).min(win.end);
            if clipped_end > clipped_start {
                out_total += clipped_end - clipped_start;
                out_spans_buf.push(Cue::new(clipped_start, clipped_end));
            }
        }
    }
    if out_total < 0.5 {
        return (0.0, 0.0, 0);
    }

    let overlap = interval_overlap(&cref.ref_spans, out_spans_buf);
    let prob_ref = (cref.ref_total / cref.win_total).clamp(1e-4, 0.9999);
    let prob_out = (out_total / cref.win_total).clamp(1e-4, 0.9999);
    let cov = overlap / cref.win_total - prob_ref * prob_out;
    let corr_act =
        (cov / (prob_ref * (1.0 - prob_ref) * prob_out * (1.0 - prob_out)).sqrt()).clamp(-1.0, 1.0);
    if corr_act <= 0.0 {
        return (0.0, corr_act, 0);
    }

    out_ons_buf.clear();
    for win in &cref.windows {
        let low = out_sig_scaled
            .turn_onsets
            .partition_point(|&time| time + shift < win.start);
        for &time in out_sig_scaled.turn_onsets.get(low..).unwrap_or(&[]) {
            let shifted = time + shift;
            if shifted > win.end {
                break;
            }
            out_ons_buf.push(shifted);
        }
    }

    let (corr_ons, matched_turns) = onset_match_score(
        &cref.ref_ons,
        out_ons_buf,
        &cref.ref_spans,
        out_spans_buf,
        onset_sigma,
    );

    (
        0.55 * corr_act + 0.45 * corr_ons.max(0.0),
        corr_act,
        matched_turns,
    )
}

fn continuous_score(
    ref_sig: &SpeechSignal,
    out_sig_scaled: &SpeechSignal,
    windows: &[WindowSpan],
    shift: f64,
    onset_sigma: f64,
) -> (f64, f64, usize) {
    let cref = ClippedRef::new(ref_sig, windows);
    let mut span_buf = Vec::new();
    let mut ons_buf = Vec::new();
    score_preclipped(
        &cref,
        out_sig_scaled,
        shift,
        onset_sigma,
        &mut span_buf,
        &mut ons_buf,
    )
}

fn onset_match_score(
    ref_ons: &[f64],
    out_ons: &[f64],
    ref_spans: &[Cue],
    out_spans: &[Cue],
    sigma: f64,
) -> (f64, usize) {
    if ref_ons.is_empty() || out_ons.is_empty() {
        return (0.0, 0);
    }

    let inv_two_sigma_sq = 0.5 / (sigma * sigma);

    let dir_gauss = |first: &[f64], second: &[f64]| -> f64 {
        let mut sum = 0.0_f64;
        let mut j = 0_usize;
        for &first_time in first {
            while let Some(&next_time) = second.get(j + 1)
                && next_time <= first_time
            {
                j += 1;
            }
            let mut best_gauss = 0.0_f64;
            for cand_idx in [j.saturating_sub(1), j, j + 1] {
                if let Some(&second_time) = second.get(cand_idx) {
                    let diff = first_time - second_time;
                    if diff.abs() < 1.0 {
                        let gauss = (-diff * diff * inv_two_sigma_sq).exp();
                        if gauss > best_gauss {
                            best_gauss = gauss;
                        }
                    }
                }
            }
            sum += best_gauss;
        }
        sum / (first.len() as f64)
    };

    let gauss_ro = dir_gauss(ref_ons, out_ons);
    let gauss_or = dir_gauss(out_ons, ref_ons);
    let score = (gauss_ro * gauss_or).sqrt().clamp(0.0, 1.0);

    let mut matched = 0_usize;
    let mut out_idx = 0_usize;
    for ref_span in ref_spans {
        while let Some(span) = out_spans.get(out_idx)
            && span.end < ref_span.start
        {
            out_idx += 1;
        }
        let mut overlap = 0.0_f64;
        let mut scan_idx = out_idx;
        while let Some(span) = out_spans.get(scan_idx)
            && span.start < ref_span.end
        {
            let start = ref_span.start.max(span.start);
            let end = ref_span.end.min(span.end);
            if end > start {
                overlap += end - start;
            }
            scan_idx += 1;
        }
        if overlap >= 0.35 * ref_span.duration().min(2.0) {
            matched += 1;
        }
    }

    (score, matched)
}

fn fine_cue_start_score_preclipped(cref: &ClippedRef, out_cues_scaled: &[Cue], shift: f64) -> f64 {
    if cref.ref_starts.is_empty() || out_cues_scaled.is_empty() {
        return 0.0;
    }

    let sigma = 0.14_f64;
    let inv_two_sigma_sq = 0.5 / (sigma * sigma);
    let mut sum = 0.0_f64;
    let mut count = 0_usize;
    let ref_starts = &cref.ref_starts;

    for win in &cref.windows {
        let low = out_cues_scaled.partition_point(|cue| cue.start + shift < win.start);
        let mut j = ref_starts.partition_point(|&ref_time| ref_time < win.start);
        for cue in out_cues_scaled.get(low..).unwrap_or(&[]) {
            let out_time = cue.start + shift;
            if out_time > win.end {
                break;
            }
            count += 1;
            while let Some(&next_ref) = ref_starts.get(j + 1)
                && next_ref <= out_time
            {
                j += 1;
            }
            let mut best_gauss = 0.0_f64;
            for idx in [j.saturating_sub(1), j, j + 1] {
                if let Some(&ref_time) = ref_starts.get(idx) {
                    let diff = out_time - ref_time;
                    if diff.abs() < 0.7 {
                        let gauss = (-diff * diff * inv_two_sigma_sq).exp();
                        if gauss > best_gauss {
                            best_gauss = gauss;
                        }
                    }
                }
            }
            sum += best_gauss;
        }
    }

    if count > 0 { sum / (count as f64) } else { 0.0 }
}

/// Refine a coarse shift to ~5 ms precision using pre-clipped zero-allocation scoring.
fn refine_shift(
    ref_sig: &SpeechSignal,
    out_sig_scaled: &SpeechSignal,
    windows: &[WindowSpan],
    coarse_shift: f64,
    max_shift: f64,
) -> (f64, f64, usize) {
    let cref = ClippedRef::new(ref_sig, windows);
    let mut span_buf = Vec::with_capacity(out_sig_scaled.spans.len());
    let mut ons_buf = Vec::with_capacity(out_sig_scaled.turn_onsets.len());

    let mut best_shift = coarse_shift.clamp(-max_shift, max_shift);
    let (mut best_cont, _, mut best_matched) = score_preclipped(
        &cref,
        out_sig_scaled,
        best_shift,
        0.22,
        &mut span_buf,
        &mut ons_buf,
    );
    let mut best_obj =
        best_cont + 0.25 * fine_cue_start_score_preclipped(&cref, &out_sig_scaled.cues, best_shift);

    // Stage 1: ±0.56s at 0.04s step (handles up to DT_LONG = 0.25s quantization easily).
    for step in -14..=14 {
        let shift = (coarse_shift + f64::from(step) * 0.04).clamp(-max_shift, max_shift);
        let (score, _, matched) = score_preclipped(
            &cref,
            out_sig_scaled,
            shift,
            0.22,
            &mut span_buf,
            &mut ons_buf,
        );
        let obj =
            score + 0.25 * fine_cue_start_score_preclipped(&cref, &out_sig_scaled.cues, shift);
        if obj > best_obj {
            best_obj = obj;
            best_cont = score;
            best_shift = shift;
            best_matched = matched;
        }
    }

    // Stage 2: ±0.05s at 0.005s step (5 ms precision).
    let stage_one = best_shift;
    let mut best_fine = -1.0_f64;
    for step in -10..=10 {
        let shift = (stage_one + f64::from(step) * 0.005).clamp(-max_shift, max_shift);
        let (score, _, matched) = score_preclipped(
            &cref,
            out_sig_scaled,
            shift,
            0.16,
            &mut span_buf,
            &mut ons_buf,
        );
        let obj =
            score + 0.35 * fine_cue_start_score_preclipped(&cref, &out_sig_scaled.cues, shift);
        if obj > best_fine {
            best_fine = obj;
            best_cont = score;
            best_shift = shift;
            best_matched = matched;
        }
    }

    (best_shift, best_cont, best_matched)
}

fn clip_spans_to_windows(spans: &[Cue], windows: &[WindowSpan], shift: f64) -> Vec<Cue> {
    let mut out = Vec::new();
    for win in windows {
        let low = spans.partition_point(|span| span.end + shift <= win.start);
        for span in spans.get(low..).unwrap_or(&[]) {
            let start = span.start + shift;
            if start >= win.end {
                break;
            }
            let clipped_start = start.max(win.start);
            let clipped_end = (span.end + shift).min(win.end);
            if clipped_end > clipped_start {
                out.push(Cue::new(clipped_start, clipped_end));
            }
        }
    }
    out
}

fn interval_overlap(first: &[Cue], second: &[Cue]) -> f64 {
    let mut i = 0_usize;
    let mut j = 0_usize;
    let mut total = 0.0_f64;
    while let (Some(lhs), Some(rhs)) = (first.get(i), second.get(j)) {
        let start = lhs.start.max(rhs.start);
        let end = lhs.end.min(rhs.end);
        if end > start {
            total += end - start;
        }
        if lhs.end < rhs.end {
            i += 1;
        } else {
            j += 1;
        }
    }
    total
}

fn in_any_window(time: f64, windows: &[WindowSpan]) -> bool {
    windows
        .iter()
        .any(|win| time >= win.start && time <= win.end)
}

fn ramp(val: f64, low: f64, high: f64) -> f64 {
    if high <= low {
        return if val >= high { 1.0 } else { 0.0 };
    }
    ((val - low) / (high - low)).clamp(0.0, 1.0)
}

fn piece_confidence(
    stats: &PeakStats,
    continuous_sc: f64,
    matched_turns: usize,
    agreeing_windows: usize,
    speech_windows: usize,
    outside_cue_count: usize,
    ref_cue_count: usize,
    is_sub_piece: bool,
    balanced_halves: bool,
) -> (f64, Option<String>) {
    let min_cues = if is_sub_piece { 6 } else { 8 };
    let min_matched = if is_sub_piece { 3 } else { 5 };
    if outside_cue_count < min_cues || ref_cue_count < min_cues {
        return (
            0.05,
            Some(format!(
                "too few subtitle lines (outside={outside_cue_count}, reference={ref_cue_count})"
            )),
        );
    }
    if matched_turns < min_matched {
        return (
            0.08,
            Some(format!("too few matching speech turns ({matched_turns})")),
        );
    }

    let eff_score = stats.score.max(continuous_sc);
    let score_factor = ramp(eff_score, 0.16, 0.45);
    let z_factor = ramp(stats.z_score, 4.2, 8.0);

    let ratio = stats.score / stats.second_best.max(0.05);
    let gap = stats.score - stats.second_best;
    let margin_factor = (ramp(ratio, 1.18, 1.85) * ramp(gap, 0.05, 0.18)).sqrt();

    let (match_low, match_high) = if is_sub_piece {
        (3.0, 8.0)
    } else {
        (4.5, 12.0)
    };
    let matched_factor = ramp(matched_turns as f64, match_low, match_high);
    let win_frac = if speech_windows > 0 {
        (agreeing_windows as f64) / (speech_windows as f64)
    } else {
        0.0
    };
    let mut win_factor = ramp(win_frac, 0.35, 0.72);
    if !is_sub_piece && !balanced_halves {
        win_factor = win_factor.min(0.32);
    }
    let support_factor = matched_factor.min(win_factor.max(0.20));

    let geom = score_factor.powf(0.30)
        * z_factor.powf(0.28)
        * margin_factor.powf(0.24)
        * support_factor.powf(0.18);
    let bottleneck = score_factor
        .min(z_factor)
        .min(margin_factor)
        .min(support_factor);
    let sure = (0.55 * geom + 0.45 * bottleneck).clamp(0.0, 0.995);

    let reason = if !is_sub_piece && !balanced_halves {
        Some("alignment disagrees across first and second halves of the film".into())
    } else if margin_factor < 0.45 {
        Some(format!(
            "ambiguous match (best {:.2} vs second-best {:.2})",
            stats.score, stats.second_best
        ))
    } else if z_factor < 0.45 || score_factor < 0.45 {
        Some(format!(
            "weak alignment (score {:.2}, z {:.1})",
            eff_score, stats.z_score
        ))
    } else if support_factor < 0.45 {
        Some(format!(
            "insufficient supporting evidence ({matched_turns} matched turns, {agreeing_windows}/{speech_windows} windows)"
        ))
    } else {
        None
    };

    (sure, reason)
}

fn partition_windows(raw_windows: &[WindowSpan]) -> Vec<WindowSpan> {
    let total_dur: f64 = raw_windows.iter().map(WindowSpan::duration).sum();
    if raw_windows.len() == 1
        && total_dur >= 60.0
        && let Some(&win) = raw_windows.first()
    {
        let count = if total_dur >= 3000.0 { 12 } else { 8 };
        let step = (win.end - win.start) / f64::from(count);
        return (0..count)
            .map(|idx| {
                WindowSpan::new(
                    win.start + f64::from(idx) * step,
                    win.start + f64::from(idx + 1) * step,
                )
            })
            .collect();
    }

    let mut out = Vec::with_capacity(raw_windows.len());
    for &win in raw_windows {
        let dur = win.duration();
        if dur > 30.0 {
            let parts = nonneg_f64_to_usize((dur / 20.0).ceil(), 8).clamp(2, 8);
            let step = dur / (parts as f64);
            for i in 0..parts {
                out.push(WindowSpan::new(
                    win.start + (i as f64) * step,
                    win.start + ((i + 1) as f64) * step,
                ));
            }
        } else {
            out.push(win);
        }
    }
    out
}

fn filter_speech_windows(ref_sig: &SpeechSignal, windows: &[WindowSpan]) -> Vec<WindowSpan> {
    windows
        .iter()
        .copied()
        .filter(|win| {
            let clipped = clip_spans_to_windows(&ref_sig.spans, &[*win], 0.0);
            let dur: f64 = clipped.iter().map(Cue::duration).sum();
            dur >= 1.5
        })
        .collect()
}

fn count_agreeing_windows(
    ref_sig: &SpeechSignal,
    out_sig_scaled: &SpeechSignal,
    speech_windows: &[WindowSpan],
    shift: f64,
) -> (usize, Vec<f64>) {
    let mut scores = Vec::with_capacity(speech_windows.len());
    let mut good = 0_usize;
    for &win in speech_windows {
        let (score, corr_act, _) = continuous_score(ref_sig, out_sig_scaled, &[win], shift, 0.22);
        scores.push(score);
        if score >= 0.20 || corr_act >= 0.25 {
            good += 1;
        }
    }
    (good, scores)
}

#[derive(Debug, Clone)]
struct MultiPieceCandidate {
    speed_idx: usize,
    segments: Vec<SegmentShift>,
    weighted_score: f64,
    overall_sure: f64,
}

/// Align `outside_cues` against ALL candidate tracks in `tracks`, picking the track with the
/// strongest accepted agreement (competing all full non-forced, non-commentary tracks!).
pub(crate) fn align_competing_tracks<Probe>(
    outside_cues: &[Cue],
    tracks: &[RulerTrack],
    raw_windows: &[WindowSpan],
    is_complete: bool,
    config: &AlignConfig,
    mut probe_for_track: Probe,
) -> Option<(usize, AlignOutcome)>
where
    Probe: FnMut(u64, f64) -> Option<ProbeFnOutput>,
{
    let max_win_end = raw_windows
        .iter()
        .map(|win| win.end)
        .fold(0.0_f64, f64::max);
    let bank = OutsideBank::build(outside_cues, max_win_end, config);
    let mut scratch_act = vec![Complex32::default(); bank.plan.len()];
    let mut scratch_ons = vec![Complex32::default(); bank.plan.len()];

    let normal_indices: Vec<usize> = tracks
        .iter()
        .enumerate()
        .filter(|(_, track)| !track.is_forced && !track.is_commentary && track.cues.len() >= 8)
        .map(|(i, _)| i)
        .collect();
    let mut candidate_indices: Vec<usize> = if !normal_indices.is_empty() {
        normal_indices
    } else {
        tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| track.cues.len() >= 8)
            .map(|(i, _)| i)
            .collect()
    };

    if candidate_indices.is_empty() {
        return None;
    }

    // In sparse window mode, cap competing tracks to the top 3 richest candidates so
    // 10+ language MKVs do not redo redundant FFTs on every progressive round.
    if !is_complete && candidate_indices.len() > 3 {
        candidate_indices.sort_by(|&left, &right| {
            let right_len = tracks.get(right).map_or(0, |track| track.cues.len());
            let left_len = tracks.get(left).map_or(0, |track| track.cues.len());
            right_len.cmp(&left_len)
        });
        candidate_indices.truncate(3);
    }

    let mut best_accepted: Option<(usize, AlignOutcome)> = None;
    let mut best_refused: Option<(usize, AlignOutcome)> = None;

    for &idx in &candidate_indices {
        let Some(track) = tracks.get(idx) else {
            continue;
        };
        let track_num = track.track_number;
        let outcome = align_single_track(
            outside_cues,
            &track.cues,
            raw_windows,
            is_complete,
            &bank,
            config,
            &mut scratch_act,
            &mut scratch_ons,
            |center_time| probe_for_track(track_num, center_time),
        );

        let accepted = matches!(
            outcome.status,
            AlignStatus::Applied | AlignStatus::AlreadyAligned { .. }
        );
        if accepted {
            let exact_hit = outcome.sure >= 0.99 && outcome.agreement >= 0.92;
            let better = best_accepted.as_ref().is_none_or(|(_, prev)| {
                (outcome.agreement + 0.15 * outcome.sure) > (prev.agreement + 0.15 * prev.sure)
            });
            if better {
                best_accepted = Some((idx, outcome));
            }
            if exact_hit {
                break;
            }
        } else if best_refused
            .as_ref()
            .is_none_or(|(_, prev)| outcome.sure > prev.sure)
        {
            best_refused = Some((idx, outcome));
        }
    }

    best_accepted.or(best_refused)
}

fn align_single_track<Probe>(
    outside_cues: &[Cue],
    ref_cues: &[Cue],
    raw_windows: &[WindowSpan],
    is_complete: bool,
    bank: &OutsideBank,
    config: &AlignConfig,
    scratch_act: &mut [Complex32],
    scratch_ons: &mut [Complex32],
    mut probe_window: Probe,
) -> AlignOutcome
where
    Probe: FnMut(f64) -> Option<ProbeFnOutput>,
{
    if outside_cues.len() < 8 || ref_cues.len() < 8 {
        return AlignOutcome {
            pieces: vec![Piece::identity()],
            sure: 0.0,
            agreement: 0.0,
            status: AlignStatus::Refused {
                reason: format!(
                    "too few subtitle lines (outside={}, reference={})",
                    outside_cues.len(),
                    ref_cues.len()
                ),
            },
        };
    }

    let windows = partition_windows(raw_windows);
    let ref_sig = SpeechSignal::from_cues(ref_cues, 1.0);
    let speech_windows = filter_speech_windows(&ref_sig, &windows);
    if speech_windows.is_empty() {
        return AlignOutcome {
            pieces: vec![Piece::identity()],
            sure: 0.0,
            agreement: 0.0,
            status: AlignStatus::Refused {
                reason: "no speech found in sampled reference windows".into(),
            },
        };
    }

    // 1. Global single-piece scan across all windows.
    let Some(global_stats) = scan_all_speeds(&ref_sig, bank, &windows, scratch_act, scratch_ons)
    else {
        return AlignOutcome {
            pieces: vec![Piece::identity()],
            sure: 0.0,
            agreement: 0.0,
            status: AlignStatus::Refused {
                reason: "insufficient speech in sampled windows".into(),
            },
        };
    };

    let Some(global_outside) = bank.speeds.get(global_stats.speed_idx) else {
        return AlignOutcome {
            pieces: vec![Piece::identity()],
            sure: 0.0,
            agreement: 0.0,
            status: AlignStatus::Refused {
                reason: "invalid speed candidate".into(),
            },
        };
    };

    let (global_shift, global_cont_score, global_matched) = refine_shift(
        &ref_sig,
        &global_outside.signal,
        &windows,
        global_stats.shift,
        bank.max_shift,
    );
    let (global_agree, global_win_scores) = count_agreeing_windows(
        &ref_sig,
        &global_outside.signal,
        &speech_windows,
        global_shift,
    );

    let out_min_vid = global_outside
        .signal
        .spans
        .first()
        .map_or(0.0, |cue| cue.start + global_shift);
    let out_max_vid = global_outside
        .signal
        .spans
        .last()
        .map_or(f64::MAX, |cue| cue.end + global_shift);
    let overlap_pairs: Vec<(WindowSpan, f64)> = speech_windows
        .iter()
        .copied()
        .zip(global_win_scores.iter().copied())
        .filter(|(win, _)| win.end >= out_min_vid && win.start <= out_max_vid)
        .collect();

    let balanced_halves = if overlap_pairs.len() >= 4 {
        let time_first = overlap_pairs.first().map_or(0.0, |(win, _)| win.start);
        let time_last = overlap_pairs.last().map_or(0.0, |(win, _)| win.end);
        let time_mid = f64::midpoint(time_first, time_last);
        let early_has_win = overlap_pairs
            .iter()
            .any(|(win, score)| f64::midpoint(win.start, win.end) < time_mid && *score >= 0.20);
        let late_has_win = overlap_pairs
            .iter()
            .any(|(win, score)| f64::midpoint(win.start, win.end) >= time_mid && *score >= 0.20);
        let count = overlap_pairs.len();
        let edge_count = (count / 5).max(2);
        let head_ok = overlap_pairs
            .get(..edge_count)
            .is_some_and(|slice| slice.iter().any(|&(_, score)| score >= 0.15));
        let tail_ok = overlap_pairs
            .get(count.saturating_sub(edge_count)..)
            .is_some_and(|slice| slice.iter().any(|&(_, score)| score >= 0.15));
        early_has_win && late_has_win && head_ok && tail_ok
    } else if overlap_pairs.len() == 3 {
        let first_ok = overlap_pairs
            .first()
            .is_some_and(|&(_, score)| score >= 0.15);
        let last_ok = overlap_pairs
            .get(2)
            .is_some_and(|&(_, score)| score >= 0.15);
        first_ok && last_ok
    } else {
        true
    };

    let (global_sure, global_refuse_reason) = piece_confidence(
        &global_stats,
        global_cont_score,
        global_matched,
        global_agree,
        speech_windows.len(),
        bank.outside_count,
        ref_cues.len(),
        false,
        balanced_halves,
    );

    let overlap_scores: Vec<f64> = overlap_pairs.iter().map(|(_, score)| *score).collect();
    let good_wins = overlap_scores
        .iter()
        .filter(|&&score| score >= 0.25)
        .count();
    let has_consecutive_weak = overlap_scores.windows(2).any(|pair| {
        pair.first().is_some_and(|&lhs| lhs < 0.22) && pair.get(1).is_some_and(|&rhs| rhs < 0.22)
    });
    let all_ends_good = overlap_scores.len() >= 2
        && overlap_scores.first().is_some_and(|&score| score >= 0.22)
        && overlap_scores.last().is_some_and(|&score| score >= 0.22);
    let strong_single = global_sure >= 0.82
        && balanced_halves
        && all_ends_good
        && !has_consecutive_weak
        && (good_wins as f64) >= 0.80 * (overlap_scores.len().max(1) as f64);

    // 2. Check for 1 or 2 cuts ONLY if the single-piece fit is not already consistent across
    //    the film (and global score is above the noise floor of a 3-piece film).
    let mut best_multi: Option<MultiPieceCandidate> = None;
    let worth_cut_search = !strong_single
        && speech_windows.len() >= 3
        && (global_cont_score >= 0.18 || global_stats.score >= 0.22);
    if worth_cut_search {
        if let Some(cand_two) = search_one_cut(
            &ref_sig,
            bank,
            &speech_windows,
            ref_cues.len(),
            scratch_act,
            scratch_ons,
        ) && cand_two.weighted_score > global_cont_score.max(global_stats.score) + 0.08
            && cand_two.overall_sure >= config.min_sure * 0.85
        {
            best_multi = Some(cand_two);
        }

        let best_so_far = best_multi.as_ref().map_or_else(
            || global_cont_score.max(global_stats.score),
            |cand| cand.weighted_score,
        );
        let has_weak_window = overlap_scores.iter().any(|&score| score < 0.22);
        if speech_windows.len() >= 6
            && best_so_far < 0.72
            && (best_multi.is_some() || has_weak_window)
            && let Some(cand_three) = search_two_cuts(
                &ref_sig,
                bank,
                &speech_windows,
                ref_cues.len(),
                scratch_act,
                scratch_ons,
            )
            && cand_three.weighted_score > best_so_far + 0.08
            && cand_three.overall_sure >= config.min_sure * 0.85
        {
            best_multi = Some(cand_three);
        }
    }

    // 3. Finalize multi-piece (cut) model.
    if let Some(multi) = best_multi
        && let Some(out_entry) = bank.speeds.get(multi.speed_idx)
    {
        let speed = SPEEDS.get(multi.speed_idx).copied().unwrap_or(1.0);
        let out_scaled = &out_entry.signal;

        let pieces = if is_complete {
            let shifts: Vec<f64> = multi.segments.iter().map(|(_, shift)| *shift).collect();
            localize_cuts_exact_complete(
                outside_cues,
                &ref_sig,
                out_scaled,
                speed,
                &shifts,
                bank.max_shift,
            )
        } else {
            let mut built_pieces = Vec::with_capacity(multi.segments.len());
            if let Some(first_seg) = multi.segments.first() {
                built_pieces.push(Piece {
                    from: 0.0,
                    shift: first_seg.1,
                    speed,
                });
            }
            for pair in multi.segments.windows(2) {
                let (Some(left_seg), Some(right_seg)) = (pair.first(), pair.get(1)) else {
                    continue;
                };
                let left_wins = &left_seg.0;
                let right_wins = &right_seg.0;
                let shift_left = left_seg.1;
                let shift_right = right_seg.1;

                let mut time_low = left_wins.last().map_or(0.0, |win| win.end);
                let mut time_high = right_wins.first().map_or(time_low, |win| win.start);
                if time_high < time_low {
                    std::mem::swap(&mut time_low, &mut time_high);
                }

                let mut silent_misses = 0_usize;
                for _ in 0..7 {
                    if time_high - time_low <= 12.0 {
                        break;
                    }
                    let frac = match silent_misses {
                        0 => 0.50,
                        1 => 0.35,
                        _ => 0.65,
                    };
                    let time_mid = time_low + frac * (time_high - time_low);
                    let Some((probe_span, probe_cues)) = probe_window(time_mid) else {
                        break;
                    };

                    if probe_cues.is_empty() {
                        silent_misses += 1;
                        if silent_misses >= 2 {
                            break;
                        }
                        continue;
                    }

                    let probe_ref = SpeechSignal::from_cues(&probe_cues, 1.0);
                    let (score_left, act_left, _) =
                        continuous_score(&probe_ref, out_scaled, &[probe_span], shift_left, 0.22);
                    let (score_right, act_right, _) =
                        continuous_score(&probe_ref, out_scaled, &[probe_span], shift_right, 0.22);

                    if probe_span.duration() >= 8.0
                        && let Some(split_time) = find_internal_split(
                            &probe_ref,
                            out_scaled,
                            probe_span,
                            shift_left,
                            shift_right,
                        )
                    {
                        time_low = (split_time - 3.0).max(time_low);
                        time_high = (split_time + 3.0).min(time_high);
                        break;
                    }

                    if score_left > score_right + 0.06 && (score_left >= 0.16 || act_left >= 0.22) {
                        time_low = probe_span.end.min(time_high).max(time_low);
                        silent_misses = 0;
                    } else if score_right > score_left + 0.06
                        && (score_right >= 0.16 || act_right >= 0.22)
                    {
                        time_high = probe_span.start.max(time_low).min(time_high);
                        silent_misses = 0;
                    } else {
                        silent_misses += 1;
                        if silent_misses >= 2 {
                            break;
                        }
                    }
                }

                let cut_from = choose_silence_cut(
                    outside_cues,
                    time_low,
                    time_high,
                    shift_left,
                    shift_right,
                    speed,
                );
                built_pieces.push(Piece {
                    from: cut_from,
                    shift: shift_right,
                    speed,
                });
            }
            built_pieces.sort_by(|left, right| left.from.total_cmp(&right.from));
            built_pieces
        };

        let sure = multi.overall_sure.clamp(0.0, 0.995);
        if sure < config.min_sure {
            return AlignOutcome {
                pieces: vec![Piece::identity()],
                sure,
                agreement: multi.weighted_score,
                status: AlignStatus::Refused {
                    reason: "multi-piece confidence below threshold".into(),
                },
            };
        }

        return AlignOutcome {
            pieces,
            sure,
            agreement: multi.weighted_score,
            status: AlignStatus::Applied,
        };
    }

    // 4. Finalize single-piece decision.
    let agreement = global_cont_score.max(global_stats.score);
    if global_sure < config.min_sure {
        return AlignOutcome {
            pieces: vec![Piece::identity()],
            sure: global_sure,
            agreement,
            status: AlignStatus::Refused {
                reason: global_refuse_reason.unwrap_or_else(|| "confidence below threshold".into()),
            },
        };
    }

    let speed = SPEEDS.get(global_stats.speed_idx).copied().unwrap_or(1.0);
    let piece = Piece {
        from: 0.0,
        shift: global_shift,
        speed,
    };

    let max_dev = outside_cues
        .iter()
        .filter(|cue| cue.start.is_finite() && cue.end.is_finite())
        .map(|cue| {
            (piece.apply_time(cue.start) - cue.start)
                .abs()
                .max((piece.apply_time(cue.end) - cue.end).abs())
        })
        .fold(0.0_f64, f64::max);

    if max_dev < config.already_aligned_threshold {
        return AlignOutcome {
            pieces: vec![Piece::identity()],
            sure: global_sure,
            agreement,
            status: AlignStatus::AlreadyAligned {
                measured_shift: global_shift,
            },
        };
    }

    AlignOutcome {
        pieces: vec![piece],
        sure: global_sure,
        agreement,
        status: AlignStatus::Applied,
    }
}

/// Exact cut-to-the-line localization on a complete ruler using `IoU` + onset scoring,
/// exact DP with a gentle scene-silence bonus, and per-piece shift re-refinement.
fn localize_cuts_exact_complete(
    outside_cues: &[Cue],
    ref_sig: &SpeechSignal,
    out_scaled: &SpeechSignal,
    speed: f64,
    coarse_shifts: &[f64],
    max_shift: f64,
) -> Vec<Piece> {
    let mut sorted_out: Vec<Cue> = outside_cues
        .iter()
        .copied()
        .filter(|cue| cue.start.is_finite() && cue.end.is_finite() && cue.end >= cue.start)
        .collect();
    sorted_out.sort_by(|left, right| left.start.total_cmp(&right.start));

    let count = sorted_out.len();
    let num_pieces = coarse_shifts.len();
    if count < 4 || num_pieces < 2 {
        return vec![Piece {
            from: 0.0,
            shift: coarse_shifts.first().copied().unwrap_or(0.0),
            speed,
        }];
    }

    let per_piece_scores: Vec<Vec<f64>> = coarse_shifts
        .iter()
        .map(|&shift| {
            sorted_out
                .iter()
                .map(|&cue| {
                    single_cue_match_score(cue, speed, shift, &ref_sig.cues, &ref_sig.spans)
                })
                .collect()
        })
        .collect();

    let gap_bonus = |split: usize| -> f64 {
        let Some(curr) = sorted_out.get(split) else {
            return 0.0;
        };
        let Some(prev) = split.checked_sub(1).and_then(|idx| sorted_out.get(idx)) else {
            return 0.0;
        };
        let gap = (curr.start - prev.end).max(0.0);
        0.18 * (gap / 8.0).min(1.0)
    };

    let score_at = |piece_idx: usize, cue_idx: usize| -> f64 {
        per_piece_scores
            .get(piece_idx)
            .and_then(|list| list.get(cue_idx))
            .copied()
            .unwrap_or(0.0)
    };

    let split_indices: Vec<usize> = if num_pieces == 2 {
        let mut pref = vec![0.0_f64; count + 1];
        for i in 0..count {
            let prev = pref.get(i).copied().unwrap_or(0.0);
            if let Some(slot) = pref.get_mut(i + 1) {
                *slot = prev + score_at(0, i);
            }
        }
        let mut suff = vec![0.0_f64; count + 1];
        for i in (0..count).rev() {
            let next = suff.get(i + 1).copied().unwrap_or(0.0);
            if let Some(slot) = suff.get_mut(i) {
                *slot = next + score_at(1, i);
            }
        }

        let mut best_split = 1_usize;
        let mut best_val = f64::NEG_INFINITY;
        for split in 1..count {
            let val = pref.get(split).copied().unwrap_or(0.0)
                + suff.get(split).copied().unwrap_or(0.0)
                + gap_bonus(split);
            if val > best_val {
                best_val = val;
                best_split = split;
            }
        }
        vec![best_split]
    } else {
        let mut dp0 = vec![0.0_f64; count + 1];
        for i in 0..count {
            let prev = dp0.get(i).copied().unwrap_or(0.0);
            if let Some(slot) = dp0.get_mut(i + 1) {
                *slot = prev + score_at(0, i);
            }
        }
        let mut dp1 = vec![f64::NEG_INFINITY; count + 1];
        let mut from1 = vec![1_usize; count + 1];
        for i in 1..=count {
            let prev_dp1 = dp1.get(i - 1).copied().unwrap_or(f64::NEG_INFINITY);
            let stay = if prev_dp1.is_finite() {
                prev_dp1 + score_at(1, i - 1)
            } else {
                f64::NEG_INFINITY
            };
            let split_one = i - 1;
            let enter = if split_one >= 1 {
                dp0.get(split_one).copied().unwrap_or(0.0)
                    + gap_bonus(split_one)
                    + score_at(1, i - 1)
            } else {
                f64::NEG_INFINITY
            };
            if enter >= stay {
                if let Some(slot) = dp1.get_mut(i) {
                    *slot = enter;
                }
                if let Some(slot) = from1.get_mut(i) {
                    *slot = split_one;
                }
            } else {
                if let Some(slot) = dp1.get_mut(i) {
                    *slot = stay;
                }
                let prev_from = from1.get(i - 1).copied().unwrap_or(1);
                if let Some(slot) = from1.get_mut(i) {
                    *slot = prev_from;
                }
            }
        }
        let mut suff2 = vec![0.0_f64; count + 1];
        for i in (0..count).rev() {
            let next = suff2.get(i + 1).copied().unwrap_or(0.0);
            if let Some(slot) = suff2.get_mut(i) {
                *slot = next + score_at(2, i);
            }
        }

        let mut best_split_two = (2 * count) / 3;
        let mut best_tot = f64::NEG_INFINITY;
        for split_two in 2..count {
            let dp_val = dp1.get(split_two).copied().unwrap_or(f64::NEG_INFINITY);
            if dp_val.is_finite() {
                let tot =
                    dp_val + suff2.get(split_two).copied().unwrap_or(0.0) + gap_bonus(split_two);
                if tot > best_tot {
                    best_tot = tot;
                    best_split_two = split_two;
                }
            }
        }
        let best_split_one = from1
            .get(best_split_two)
            .copied()
            .unwrap_or(1)
            .clamp(1, best_split_two.saturating_sub(1).max(1));
        vec![best_split_one, best_split_two]
    };

    let mut bounds: Vec<(usize, usize)> = Vec::with_capacity(num_pieces);
    let mut prev_split = 0_usize;
    for &split in &split_indices {
        bounds.push((prev_split, split));
        prev_split = split;
    }
    bounds.push((prev_split, count));

    let mut pieces = Vec::with_capacity(num_pieces);
    for (piece_idx, &(low, high)) in bounds.iter().enumerate() {
        let from = if piece_idx == 0 {
            0.0
        } else if let (Some(prev), Some(curr)) = (
            low.checked_sub(1).and_then(|idx| sorted_out.get(idx)),
            sorted_out.get(low),
        ) {
            if curr.start >= prev.end {
                f64::midpoint(prev.end, curr.start)
            } else {
                curr.start
            }
        } else {
            0.0
        };

        let coarse = coarse_shifts.get(piece_idx).copied().unwrap_or(0.0);
        let refined_shift = if high > low
            && let (Some(first_cue), Some(last_cue)) =
                (sorted_out.get(low), sorted_out.get(high - 1))
        {
            let win_low = (first_cue.start * speed + coarse - 2.0).max(0.0);
            let win_high = last_cue.end * speed + coarse + 2.0;
            let win = WindowSpan::new(win_low, win_high);
            refine_shift(ref_sig, out_scaled, &[win], coarse, max_shift).0
        } else {
            coarse
        };

        pieces.push(Piece {
            from,
            shift: refined_shift,
            speed,
        });
    }

    pieces.sort_by(|left, right| left.from.total_cmp(&right.from));
    pieces
}

fn single_cue_match_score(
    cue: Cue,
    speed: f64,
    shift: f64,
    ref_cues: &[Cue],
    ref_spans: &[Cue],
) -> f64 {
    let start = cue.start * speed + shift;
    let end = cue.end * speed + shift;
    let dur = (end - start).max(0.1);

    // 1. Speech-span IoU-weighted overlap in [0, 1].
    let low = ref_spans.partition_point(|span| span.end <= start);
    let mut overlap = 0.0_f64;
    let mut ref_ov_dur = 0.0_f64;
    for span in ref_spans.get(low..).unwrap_or(&[]) {
        if span.start >= end {
            break;
        }
        let ov_start = start.max(span.start);
        let ov_end = end.min(span.end);
        if ov_end > ov_start {
            overlap += ov_end - ov_start;
            ref_ov_dur += span.duration().min(dur * 2.5);
        }
    }
    let union = (dur + ref_ov_dur - overlap).max(dur);
    let iou = (overlap / union).clamp(0.0, 1.0);

    // 2. Nearest reference cue start & end Gaussian proximity in [0, 1.2].
    let idx = ref_cues.partition_point(|ref_cue| ref_cue.start < start);
    let mut best_onset = 0.0_f64;
    for cand in [idx.saturating_sub(1), idx] {
        if let Some(ref_cue) = ref_cues.get(cand) {
            let diff_start = (ref_cue.start - start).abs();
            if diff_start < 1.0 {
                let gauss_start = (-0.5 * (diff_start / 0.22) * (diff_start / 0.22)).exp();
                let diff_end = (ref_cue.end - end).abs();
                let gauss_end = if diff_end < 1.0 {
                    (-0.5 * (diff_end / 0.35) * (diff_end / 0.35)).exp()
                } else {
                    0.0
                };
                best_onset = best_onset.max(gauss_start + 0.25 * gauss_end);
            }
        }
    }

    iou + best_onset
}

struct RawCut2 {
    speed_idx: usize,
    split_at: usize,
    coarse_left: f64,
    coarse_right: f64,
    approx_score: f64,
}

fn search_one_cut(
    ref_sig: &SpeechSignal,
    bank: &OutsideBank,
    speech_windows: &[WindowSpan],
    ref_count: usize,
    scratch_act: &mut [Complex32],
    scratch_ons: &mut [Complex32],
) -> Option<MultiPieceCandidate> {
    let win_count = speech_windows.len();
    if win_count < 3 {
        return None;
    }

    let split_pairs: Vec<SplitPair<'_>> = if win_count == 3 {
        vec![speech_windows.split_at(1), speech_windows.split_at(2)]
    } else {
        let mut pairs = Vec::new();
        let time_first = speech_windows.first().map_or(0.0, |win| win.start);
        let time_last = speech_windows.last().map_or(0.0, |win| win.end);
        let time_mid = f64::midpoint(time_first, time_last);
        let time_split =
            speech_windows.partition_point(|win| f64::midpoint(win.start, win.end) < time_mid);
        if time_split >= 1 && win_count - time_split >= 1 {
            pairs.push(speech_windows.split_at(time_split));
        }
        let half = win_count / 2;
        if pairs.is_empty() {
            pairs.push(speech_windows.split_at(half));
        }
        let edge = (win_count / 3).max(2);
        if edge < win_count - edge
            && edge != time_split
            && let (Some(left_edge), Some(right_edge)) = (
                speech_windows.get(..edge),
                speech_windows.get(win_count - edge..),
            )
        {
            pairs.push((left_edge, right_edge));
        }
        pairs
    };

    let mut top: Vec<RawCut2> = Vec::new();

    for (pair_idx, (left_probe, right_probe)) in split_pairs.into_iter().enumerate() {
        if pair_idx > 0 && top.iter().any(|cand| cand.approx_score >= 0.55) {
            break;
        }
        let Some(ref_left) = MaskedRefFft::build(ref_sig, left_probe, bank) else {
            continue;
        };
        let Some(ref_right) = MaskedRefFft::build(ref_sig, right_probe, bank) else {
            continue;
        };

        for (speed_idx, out_fft) in bank.speeds.iter().enumerate() {
            let scan_left = scan_one_speed(
                &ref_left,
                out_fft,
                speed_idx,
                bank,
                scratch_act,
                scratch_ons,
            );
            let scan_right = scan_one_speed(
                &ref_right,
                out_fft,
                speed_idx,
                bank,
                scratch_act,
                scratch_ons,
            );

            if scan_left.best_score < 0.22 || scan_right.best_score < 0.22 {
                continue;
            }
            if (scan_left.best_shift - scan_right.best_shift).abs() < 0.6 {
                continue;
            }

            let scores_left: Vec<f64> = speech_windows
                .iter()
                .map(|&win| {
                    continuous_score(ref_sig, &out_fft.signal, &[win], scan_left.best_shift, 0.22).0
                })
                .collect();
            let scores_right: Vec<f64> = speech_windows
                .iter()
                .map(|&win| {
                    continuous_score(
                        ref_sig,
                        &out_fft.signal,
                        &[win],
                        scan_right.best_shift,
                        0.22,
                    )
                    .0
                })
                .collect();

            let mut best_split = 1_usize;
            let mut best_sum = -1.0_f64;
            for split in 1..win_count {
                let left_sum: f64 = scores_left.get(..split).unwrap_or(&[]).iter().sum();
                let right_sum: f64 = scores_right.get(split..).unwrap_or(&[]).iter().sum();
                let total = left_sum + right_sum;
                if total > best_sum {
                    best_sum = total;
                    best_split = split;
                }
            }

            let speed_bonus = if speed_idx == 0 { 0.008 } else { 0.0 };
            top.push(RawCut2 {
                speed_idx,
                split_at: best_split,
                coarse_left: scan_left.best_shift,
                coarse_right: scan_right.best_shift,
                approx_score: best_sum / (win_count as f64) + speed_bonus,
            });
        }
    }

    top.sort_by(|left, right| right.approx_score.total_cmp(&left.approx_score));

    let mut best_cand: Option<MultiPieceCandidate> = None;
    let mut checked_speeds = Vec::new();

    for raw in top {
        if checked_speeds.contains(&raw.speed_idx) {
            continue;
        }
        checked_speeds.push(raw.speed_idx);
        if checked_speeds.len() > 2 {
            break;
        }

        let Some(left_wins) = speech_windows.get(..raw.split_at).map(ToOwned::to_owned) else {
            continue;
        };
        let Some(right_wins) = speech_windows.get(raw.split_at..).map(ToOwned::to_owned) else {
            continue;
        };
        let Some(out_fft) = bank.speeds.get(raw.speed_idx) else {
            continue;
        };

        let Some(mut stats_left) =
            scan_all_speeds(ref_sig, bank, &left_wins, scratch_act, scratch_ons)
        else {
            continue;
        };
        let Some(mut stats_right) =
            scan_all_speeds(ref_sig, bank, &right_wins, scratch_act, scratch_ons)
        else {
            continue;
        };

        let (ref_shift_left, cont_left, matched_left) = refine_shift(
            ref_sig,
            &out_fft.signal,
            &left_wins,
            raw.coarse_left,
            bank.max_shift,
        );
        let (ref_shift_right, cont_right, matched_right) = refine_shift(
            ref_sig,
            &out_fft.signal,
            &right_wins,
            raw.coarse_right,
            bank.max_shift,
        );

        if (ref_shift_left - ref_shift_right).abs() < 0.6 || matched_left + matched_right < 8 {
            continue;
        }

        let (agree_left, _) =
            count_agreeing_windows(ref_sig, &out_fft.signal, &left_wins, ref_shift_left);
        let (agree_right, _) =
            count_agreeing_windows(ref_sig, &out_fft.signal, &right_wins, ref_shift_right);

        stats_left.speed_idx = raw.speed_idx;
        stats_left.shift = ref_shift_left;
        stats_left.score = stats_left.score.max(cont_left);
        stats_right.speed_idx = raw.speed_idx;
        stats_right.shift = ref_shift_right;
        stats_right.score = stats_right.score.max(cont_right);

        let (sure_left, _) = piece_confidence(
            &stats_left,
            cont_left,
            matched_left,
            agree_left,
            left_wins.len(),
            bank.outside_count,
            ref_count,
            true,
            true,
        );
        let (sure_right, _) = piece_confidence(
            &stats_right,
            cont_right,
            matched_right,
            agree_right,
            right_wins.len(),
            bank.outside_count,
            ref_count,
            true,
            true,
        );

        let weight_left = left_wins.len() as f64;
        let weight_right = right_wins.len() as f64;
        let weighted =
            (weight_left * cont_left + weight_right * cont_right) / (weight_left + weight_right);
        let speed_bonus = if raw.speed_idx == 0 { 0.008 } else { 0.0 };
        let overall_sure = (sure_left.min(sure_right) * 0.96).clamp(0.0, 0.99);

        let cand = MultiPieceCandidate {
            speed_idx: raw.speed_idx,
            segments: vec![(left_wins, ref_shift_left), (right_wins, ref_shift_right)],
            weighted_score: weighted + speed_bonus,
            overall_sure,
        };

        let better = best_cand
            .as_ref()
            .is_none_or(|prev| cand.weighted_score > prev.weighted_score);
        if better && cand.overall_sure >= 0.45 {
            best_cand = Some(cand);
        }
    }

    best_cand
}

struct RawCut3 {
    speed_idx: usize,
    split_one: usize,
    split_two: usize,
    coarse: [f64; 3],
    approx: f64,
}

fn search_two_cuts(
    ref_sig: &SpeechSignal,
    bank: &OutsideBank,
    speech_windows: &[WindowSpan],
    ref_count: usize,
    scratch_act: &mut [Complex32],
    scratch_ons: &mut [Complex32],
) -> Option<MultiPieceCandidate> {
    let win_count = speech_windows.len();
    if win_count < 6 {
        return None;
    }
    let third_one = win_count / 3;
    let third_two = (2 * win_count) / 3;
    let ref_early = MaskedRefFft::build(ref_sig, speech_windows.get(..third_one)?, bank)?;
    let ref_mid = MaskedRefFft::build(ref_sig, speech_windows.get(third_one..third_two)?, bank)?;
    let ref_late = MaskedRefFft::build(ref_sig, speech_windows.get(third_two..)?, bank)?;

    let mut top: Vec<RawCut3> = Vec::new();

    for (speed_idx, out_fft) in bank.speeds.iter().enumerate() {
        let scan_early = scan_one_speed(
            &ref_early,
            out_fft,
            speed_idx,
            bank,
            scratch_act,
            scratch_ons,
        );
        let scan_mid = scan_one_speed(&ref_mid, out_fft, speed_idx, bank, scratch_act, scratch_ons);
        let scan_late = scan_one_speed(
            &ref_late,
            out_fft,
            speed_idx,
            bank,
            scratch_act,
            scratch_ons,
        );

        if scan_early.best_score < 0.24 || scan_mid.best_score < 0.24 || scan_late.best_score < 0.24
        {
            continue;
        }
        if (scan_early.best_shift - scan_mid.best_shift).abs() < 0.6
            || (scan_mid.best_shift - scan_late.best_shift).abs() < 0.6
        {
            continue;
        }

        let scores_early: Vec<f64> = speech_windows
            .iter()
            .map(|&win| {
                continuous_score(
                    ref_sig,
                    &out_fft.signal,
                    &[win],
                    scan_early.best_shift,
                    0.22,
                )
                .0
            })
            .collect();
        let scores_mid: Vec<f64> = speech_windows
            .iter()
            .map(|&win| {
                continuous_score(ref_sig, &out_fft.signal, &[win], scan_mid.best_shift, 0.22).0
            })
            .collect();
        let scores_late: Vec<f64> = speech_windows
            .iter()
            .map(|&win| {
                continuous_score(ref_sig, &out_fft.signal, &[win], scan_late.best_shift, 0.22).0
            })
            .collect();

        let mut best_split = (third_one, third_two);
        let mut best_sum = -1.0_f64;
        for split_one in 1..(win_count - 2) {
            for split_two in (split_one + 1)..(win_count - 1) {
                let sum: f64 = scores_early
                    .get(..split_one)
                    .unwrap_or(&[])
                    .iter()
                    .sum::<f64>()
                    + scores_mid
                        .get(split_one..split_two)
                        .unwrap_or(&[])
                        .iter()
                        .sum::<f64>()
                    + scores_late
                        .get(split_two..)
                        .unwrap_or(&[])
                        .iter()
                        .sum::<f64>();
                if sum > best_sum {
                    best_sum = sum;
                    best_split = (split_one, split_two);
                }
            }
        }

        let speed_bonus = if speed_idx == 0 { 0.008 } else { 0.0 };
        top.push(RawCut3 {
            speed_idx,
            split_one: best_split.0,
            split_two: best_split.1,
            coarse: [
                scan_early.best_shift,
                scan_mid.best_shift,
                scan_late.best_shift,
            ],
            approx: best_sum / (win_count as f64) + speed_bonus,
        });
    }

    top.sort_by(|left, right| right.approx.total_cmp(&left.approx));
    let mut best_cand: Option<MultiPieceCandidate> = None;

    for raw in top.into_iter().take(2) {
        let Some(out_fft) = bank.speeds.get(raw.speed_idx) else {
            continue;
        };
        let (Some(part_one), Some(part_two), Some(part_three)) = (
            speech_windows.get(..raw.split_one).map(ToOwned::to_owned),
            speech_windows
                .get(raw.split_one..raw.split_two)
                .map(ToOwned::to_owned),
            speech_windows.get(raw.split_two..).map(ToOwned::to_owned),
        ) else {
            continue;
        };
        let parts = [
            (part_one, raw.coarse[0]),
            (part_two, raw.coarse[1]),
            (part_three, raw.coarse[2]),
        ];

        let mut segments = Vec::with_capacity(3);
        let mut min_sure = 1.0_f64;
        let mut weighted_num = 0.0_f64;
        let mut weighted_den = 0.0_f64;
        let mut total_matched = 0_usize;
        let mut ok = true;

        for (wins, coarse) in parts {
            let Some(mut stats) = scan_all_speeds(ref_sig, bank, &wins, scratch_act, scratch_ons)
            else {
                ok = false;
                break;
            };
            let (refined_shift, cont, matched) =
                refine_shift(ref_sig, &out_fft.signal, &wins, coarse, bank.max_shift);
            let (agree, _) = count_agreeing_windows(ref_sig, &out_fft.signal, &wins, refined_shift);
            stats.speed_idx = raw.speed_idx;
            stats.shift = refined_shift;
            stats.score = stats.score.max(cont);

            let (sure_part, _) = piece_confidence(
                &stats,
                cont,
                matched,
                agree,
                wins.len(),
                bank.outside_count,
                ref_count,
                true,
                true,
            );
            min_sure = min_sure.min(sure_part);
            total_matched += matched;
            weighted_num += (wins.len() as f64) * cont;
            weighted_den += wins.len() as f64;
            segments.push((wins, refined_shift));
        }

        if !ok || total_matched < 10 {
            continue;
        }
        let (Some(seg0), Some(seg1), Some(seg2)) =
            (segments.first(), segments.get(1), segments.get(2))
        else {
            continue;
        };
        if (seg0.1 - seg1.1).abs() < 0.6 || (seg1.1 - seg2.1).abs() < 0.6 {
            continue;
        }

        let speed_bonus = if raw.speed_idx == 0 { 0.008 } else { 0.0 };
        let overall_sure = (min_sure * 0.92).clamp(0.0, 0.98);
        let cand = MultiPieceCandidate {
            speed_idx: raw.speed_idx,
            segments,
            weighted_score: weighted_num / weighted_den.max(1.0) + speed_bonus,
            overall_sure,
        };

        let better = best_cand
            .as_ref()
            .is_none_or(|prev| cand.weighted_score > prev.weighted_score);
        if better && cand.overall_sure >= 0.45 {
            best_cand = Some(cand);
        }
    }

    best_cand
}

fn find_internal_split(
    probe_ref: &SpeechSignal,
    out_scaled: &SpeechSignal,
    span: WindowSpan,
    shift_left: f64,
    shift_right: f64,
) -> Option<f64> {
    let steps = 8_usize;
    let step = span.duration() / (steps as f64);
    let mut best_time = None;
    let mut best_gain = 0.0_f64;

    let (whole_left, _, _) = continuous_score(probe_ref, out_scaled, &[span], shift_left, 0.22);
    let (whole_right, _, _) = continuous_score(probe_ref, out_scaled, &[span], shift_right, 0.22);
    let whole_best = whole_left.max(whole_right);

    for i in 1..steps {
        let time = span.start + (i as f64) * step;
        let win_left = WindowSpan::new(span.start, time);
        let win_right = WindowSpan::new(time, span.end);
        let (score_left, _, _) =
            continuous_score(probe_ref, out_scaled, &[win_left], shift_left, 0.22);
        let (score_right, _, _) =
            continuous_score(probe_ref, out_scaled, &[win_right], shift_right, 0.22);
        let combined =
            ((i as f64) * score_left + ((steps - i) as f64) * score_right) / (steps as f64);
        if score_left >= 0.25
            && score_right >= 0.25
            && combined > whole_best + 0.14
            && combined - whole_best > best_gain
        {
            best_gain = combined - whole_best;
            best_time = Some(time);
        }
    }

    best_time
}

fn choose_silence_cut(
    outside_cues: &[Cue],
    low_vid: f64,
    high_vid: f64,
    shift_left: f64,
    shift_right: f64,
    speed: f64,
) -> f64 {
    let out_left = ((low_vid - shift_left) / speed).max(0.0);
    let out_right = ((high_vid - shift_right) / speed).max(0.0);
    let out_min = out_left.min(out_right);
    let out_max = out_left.max(out_right);
    let out_target = f64::midpoint(out_min, out_max);

    let mut sorted: Vec<Cue> = outside_cues
        .iter()
        .copied()
        .filter(|cue| cue.start.is_finite() && cue.end.is_finite() && cue.end >= cue.start)
        .collect();
    sorted.sort_by(|left, right| left.start.total_cmp(&right.start));

    for pad in [0.0, 5.0, 15.0] {
        let low = (out_min - pad).max(0.0);
        let high = out_max + pad;
        let mut best: Option<(f64, f64)> = None;

        for pair in sorted.windows(2) {
            let (Some(first), Some(second)) = (pair.first(), pair.get(1)) else {
                continue;
            };
            let gap_start = first.end;
            let gap_end = second.start;
            let gap = gap_end - gap_start;
            if gap <= 0.05 {
                continue;
            }
            let mid = f64::midpoint(gap_start, gap_end);
            if mid < low || mid > high {
                continue;
            }
            let dist = (mid - out_target).abs();
            let half_span = (0.5 * (out_max - out_min) + pad).max(1.0);
            let proximity = (1.0 - 0.5 * (dist / half_span)).clamp(0.2, 1.0);
            let quality = gap.min(8.0) * proximity;
            if best.is_none_or(|(_, best_q)| quality > best_q) {
                best = Some((mid, quality));
            }
        }

        if let Some((cut_time, _)) = best {
            return cut_time;
        }
    }

    out_target
}
