mod common;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use common::{
    Rng, ServerMode, SyntheticMkvTrack, SyntheticMp4Track, build_synthetic_mkv,
    build_synthetic_mkv_ext, build_synthetic_mp4, generate_commentary, generate_film_dialogue,
    simulate_other_language, start_mem_server,
};
use subtitle_timing::{
    AlignConfig, AlignError, AlignStatus, ContainerKind, Cue, Ruler, RulerSource, align,
    align_with_config, apply_fit,
};

use bombs::{build_rle_mp4_bomb, ebml_elem, ebml_uint};

const NTSC: f64 = 24000.0 / 1001.0;

fn median_err(aligned: &[Cue], truth: &[Cue]) -> f64 {
    let mut errs: Vec<f64> = aligned
        .iter()
        .zip(truth.iter())
        .map(|(lhs, rhs)| (lhs.start - rhs.start).abs())
        .collect();
    errs.sort_by(f64::total_cmp);
    errs.get(errs.len() / 2).copied().unwrap_or(0.0)
}

fn max_err(aligned: &[Cue], truth: &[Cue]) -> f64 {
    aligned
        .iter()
        .zip(truth.iter())
        .map(|(lhs, rhs)| (lhs.start - rhs.start).abs())
        .fold(0.0_f64, f64::max)
}

fn transform_cues(cues: &[Cue], map_fn: impl Fn(f64) -> f64) -> Vec<Cue> {
    cues.iter()
        .filter_map(|cue| {
            let start = map_fn(cue.start);
            let end = map_fn(cue.end);
            if start >= 0.0 && end > start {
                Some(Cue::new(start, end))
            } else {
                None
            }
        })
        .collect()
}

fn make_standard_mkv(duration: f64, ref_cues: &[Cue]) -> Arc<Vec<u8>> {
    let mkv = build_synthetic_mkv(
        duration,
        &[SyntheticMkvTrack {
            track_number: 2,
            codec_id: "S_TEXT/UTF8",
            language: "eng",
            name: Some("English"),
            forced: false,
            default: true,
            commentary: false,
            cues: ref_cues,
        }],
        18_000,
    );
    Arc::new(mkv)
}

#[test]
fn test_pure_shift_positive_and_negative() {
    let duration = 1200.0;
    let truth = generate_film_dialogue(101, duration);
    let data = make_standard_mkv(duration, &truth);
    let srv = start_mem_server(data, ServerMode::Normal);
    let client = srv.client();

    for &true_shift in &[14.7, -83.4, 155.2] {
        let outside: Vec<Cue> = truth
            .iter()
            .filter_map(|cue| {
                let start = cue.start - true_shift;
                let end = cue.end - true_shift;
                (start >= 0.0).then_some(Cue::new(start, end))
            })
            .collect();
        let expected: Vec<Cue> = truth
            .iter()
            .filter(|cue| cue.start - true_shift >= 0.0)
            .copied()
            .collect();

        let fit = align(&client, &outside).expect("align ok");
        assert!(
            fit.is_applied(),
            "expected applied for shift {true_shift}: {fit:?}"
        );
        assert!(
            fit.sure >= 0.75,
            "low sure {} for shift {true_shift}",
            fit.sure
        );
        assert_eq!(fit.pieces.len(), 1);
        assert!((fit.pieces[0].speed - 1.0).abs() < 1e-6);
        assert!(
            (fit.pieces[0].shift - true_shift).abs() < 0.15,
            "shift mismatch: got {}, expected {}",
            fit.pieces[0].shift,
            true_shift
        );

        let fixed = apply_fit(&outside, &fit);
        assert!(median_err(&fixed, &expected) < 0.10);
    }

    assert!(
        srv.max_concurrent.load(Ordering::SeqCst) <= 2,
        "exceeded max 2 concurrent requests!"
    );
}

#[test]
fn test_speed_changes() {
    let duration = 1800.0;
    let truth = generate_film_dialogue(202, duration);
    let data = make_standard_mkv(duration, &truth);
    let srv = start_mem_server(data, ServerMode::Normal);
    let client = srv.client();

    let cases = [
        (25.0 / NTSC, 4.2),
        (NTSC / 25.0, -7.5),
        (24.0 / NTSC, 1.8),
        (25.0 / 24.0, 12.0),
    ];

    for (true_speed, true_shift) in cases {
        let outside = transform_cues(&truth, |time| (time - true_shift) / true_speed);
        let expected: Vec<Cue> = truth
            .iter()
            .filter(|cue| (cue.start - true_shift) / true_speed >= 0.0)
            .copied()
            .collect();

        let fit = align(&client, &outside).expect("align ok");
        assert!(fit.is_applied(), "failed for speed {true_speed}: {fit:?}");
        assert!(
            fit.sure >= 0.70,
            "low sure {} for speed {true_speed}",
            fit.sure
        );
        assert!(
            (fit.pieces[0].speed - true_speed).abs() < 1e-4,
            "speed mismatch: got {}, expected {true_speed}",
            fit.pieces[0].speed
        );
        let fixed = apply_fit(&outside, &fit);
        let med = median_err(&fixed, &expected);
        assert!(
            med < 0.15,
            "median err {med} too high for speed {true_speed}"
        );
    }
}

#[test]
fn test_cut_40s_in_middle() {
    let duration = 1600.0;
    let truth = generate_film_dialogue(303, duration);
    let data = make_standard_mkv(duration, &truth);
    let srv = start_mem_server(data, ServerMode::Normal);
    let client = srv.client();

    let cut_out = 795.0;
    let mut outside = Vec::new();
    let mut expected = Vec::new();
    for &cue in &truth {
        if cue.end < 800.0 {
            let start = cue.start - 3.0;
            let end = cue.end - 3.0;
            if start >= 0.0 {
                outside.push(Cue::new(start, end));
                expected.push(cue);
            }
        } else if cue.start > 840.0 {
            let start = cue.start - 43.0;
            let end = cue.end - 43.0;
            outside.push(Cue::new(start, end));
            expected.push(cue);
        }
    }

    let fit = align(&client, &outside).expect("align ok");
    assert!(fit.is_applied(), "cut not applied: {fit:?}");
    assert_eq!(fit.pieces.len(), 2, "expected 2 pieces: {fit:?}");
    assert!(fit.sure >= 0.65, "low sure {}", fit.sure);
    assert!((fit.pieces[0].shift - 3.0).abs() < 0.25);
    assert!((fit.pieces[1].shift - 43.0).abs() < 0.25);

    let cut_from = fit.pieces[1].from;
    assert!(
        (cut_from - cut_out).abs() <= 25.0,
        "cut_from {cut_from} too far from {cut_out}"
    );
    let inside_cue = outside
        .iter()
        .any(|cue| cut_from > cue.start + 0.01 && cut_from < cue.end - 0.01);
    assert!(
        !inside_cue,
        "cut {cut_from} was placed inside a spoken cue!"
    );

    let fixed = apply_fit(&outside, &fit);
    assert!(median_err(&fixed, &expected) < 0.15);
}

#[test]
fn test_indexed_mkv_cut_exact_to_the_line_and_zero_windows() {
    let duration = 1800.0;
    let truth = generate_film_dialogue(3031, duration);
    // Build MKV with subtitle entries directly inside Cues (mkvmerge default!)
    let mkv = Arc::new(build_synthetic_mkv_ext(
        duration,
        &[SyntheticMkvTrack {
            track_number: 2,
            codec_id: "S_TEXT/UTF8",
            language: "eng",
            name: Some("English"),
            forced: false,
            default: true,
            commentary: false,
            cues: &truth,
        }],
        25_000, // ~9 MB body
        true,   // index_subtitles!
    ));
    let srv = start_mem_server(mkv, ServerMode::Normal);
    let client = srv.client();

    // 40 s scene inserted into video at [900..940) -> outside subtitle jumps directly from
    // t_out ~ 895.5 to t_out ~ 895.5 with NO artificial gap around the cut!
    let mut outside = Vec::new();
    let mut expected = Vec::new();
    for &cue in &truth {
        let shift_opt = if cue.end < 900.0 {
            Some(4.5)
        } else if cue.start >= 940.0 {
            Some(44.5)
        } else {
            None
        };
        if let Some(shift) = shift_opt {
            let start = cue.start - shift;
            let end = cue.end - shift;
            if start >= 0.0 {
                outside.push(Cue::new(start, end));
                expected.push(cue);
            }
        }
    }

    let fit = align(&client, &outside).expect("align ok");
    assert!(fit.is_applied(), "indexed cut failed: {fit:?}");
    assert_eq!(fit.how.source, RulerSource::MatroskaIndex);
    assert_eq!(fit.how.windows_read, 0, "must read 0 windows when indexed!");
    assert!(
        fit.how.requests <= 2,
        "expected <= 2 requests, got {}",
        fit.how.requests
    );
    assert!(
        fit.how.bytes_read < 512 * 1024,
        "read {} bytes",
        fit.how.bytes_read
    );
    assert_eq!(fit.pieces.len(), 2);

    let fixed = apply_fit(&outside, &fit);
    // EVERY SINGLE LINE including right at the cut must be within 0.05 s!
    assert!(
        max_err(&fixed, &expected) < 0.05,
        "worst line error {}s at cut!",
        max_err(&fixed, &expected)
    );
}

#[test]
fn test_ruler_reuse_and_memory_limit_and_single_thread_mode() {
    let duration = 1500.0;
    let truth = generate_film_dialogue(3032, duration);
    let mkv = Arc::new(build_synthetic_mkv_ext(
        duration,
        &[SyntheticMkvTrack {
            track_number: 2,
            codec_id: "S_TEXT/UTF8",
            language: "eng",
            name: None,
            forced: false,
            default: true,
            commentary: false,
            cues: &truth,
        }],
        18_000,
        true,
    ));
    let srv = start_mem_server(mkv, ServerMode::Normal);
    let client = srv.client();

    let cfg = AlignConfig {
        max_concurrency: 1,
        max_ruler_bytes: 256 * 1024,
        ..AlignConfig::default()
    };
    let ruler = Ruler::read(&client, &cfg).expect("ruler read ok");
    assert!(ruler.is_complete());
    assert!(ruler.approx_memory_bytes() <= cfg.max_ruler_bytes);
    let reqs_after_read = srv.requests.load(Ordering::Relaxed);
    assert!(reqs_after_read <= 2);
    assert_eq!(srv.max_concurrent.load(Ordering::SeqCst), 1);

    // Fit 3 different subtitles against the SAME cached Ruler -> ZERO extra reads!
    for &shift in &[12.4, -45.2, 0.04] {
        let out = transform_cues(&truth, |time| time - shift);
        let fit = ruler.fit(&out);
        assert!(fit.is_accepted(), "failed for shift={shift}: {fit:?}");
    }
    assert_eq!(
        srv.requests.load(Ordering::Relaxed),
        reqs_after_read,
        "Ruler::fit must read nothing!"
    );
}

#[test]
fn test_speed_and_cut_40s_together() {
    let duration = 1800.0;
    let truth = generate_film_dialogue(404, duration);
    let data = make_standard_mkv(duration, &truth);
    let srv = start_mem_server(data, ServerMode::Normal);
    let client = srv.client();

    let true_speed = 25.0 / NTSC;
    let shift1 = 5.0;
    let shift2 = 45.0;

    let mut outside = Vec::new();
    let mut expected = Vec::new();
    for &cue in &truth {
        if cue.end < 880.0 {
            let start = (cue.start - shift1) / true_speed;
            let end = (cue.end - shift1) / true_speed;
            if start >= 0.0 {
                outside.push(Cue::new(start, end));
                expected.push(cue);
            }
        } else if cue.start > 920.0 {
            let start = (cue.start - shift2) / true_speed;
            let end = (cue.end - shift2) / true_speed;
            outside.push(Cue::new(start, end));
            expected.push(cue);
        }
    }

    let fit = align(&client, &outside).expect("align ok");
    assert!(fit.is_applied(), "speed+cut not applied: {fit:?}");
    assert_eq!(fit.pieces.len(), 2, "expected 2 pieces: {fit:?}");
    assert!((fit.pieces[0].speed - true_speed).abs() < 1e-4);
    assert!(
        (fit.pieces[0].shift - shift1).abs() < 0.35 && (fit.pieces[1].shift - shift2).abs() < 0.35,
        "wrong shifts: {:?}",
        fit.pieces
    );

    let fixed = apply_fit(&outside, &fit);
    assert!(median_err(&fixed, &expected) < 0.20);
}

#[test]
fn test_another_film_is_refused() {
    let duration = 1400.0;
    let film_a = generate_film_dialogue(505, duration);
    let film_b = generate_film_dialogue(99999, duration);
    let data = make_standard_mkv(duration, &film_a);
    let srv = start_mem_server(data, ServerMode::Normal);
    let client = srv.client();

    let fit = align(&client, &film_b).expect("align returns low-sure fit");
    assert!(
        !fit.is_applied(),
        "wrongly applied to another film! {fit:?}"
    );
    assert!(fit.is_identity(), "wrong film must stay untouched!");
    assert!(
        fit.sure < 0.45,
        "sure {} too high for another film!",
        fit.sure
    );
    assert_eq!(apply_fit(&film_b, &fit), film_b);
}

#[test]
fn test_half_lines_missing() {
    let duration = 1500.0;
    let truth = generate_film_dialogue(606, duration);
    let data = make_standard_mkv(duration, &truth);
    let srv = start_mem_server(data, ServerMode::Normal);
    let client = srv.client();

    let mut rng = Rng::new(6060);
    let true_shift = -22.5;
    let mut outside = Vec::new();
    let mut expected = Vec::new();
    for &cue in &truth {
        if rng.next_f64() < 0.50 {
            continue;
        }
        let start = cue.start - true_shift;
        let end = cue.end - true_shift;
        if start >= 0.0 {
            outside.push(Cue::new(start, end));
            expected.push(cue);
        }
    }

    let fit = align(&client, &outside).expect("align ok");
    assert!(fit.is_applied(), "half-missing refused: {fit:?}");
    assert!((fit.pieces[0].shift - true_shift).abs() < 0.20);
    let fixed = apply_fit(&outside, &fit);
    assert!(median_err(&fixed, &expected) < 0.15);
}

#[test]
fn test_lines_merged_and_split_cross_language() {
    let duration = 1500.0;
    let english = generate_film_dialogue(707, duration);
    let dutch_truth = simulate_other_language(&english, 7070);
    let data = make_standard_mkv(duration, &english);
    let srv = start_mem_server(data, ServerMode::Normal);
    let client = srv.client();

    let true_shift = 31.8;
    let outside = transform_cues(&dutch_truth, |time| time - true_shift);
    let expected: Vec<Cue> = dutch_truth
        .iter()
        .filter(|cue| cue.start - true_shift >= 0.0)
        .copied()
        .collect();

    let fit = align(&client, &outside).expect("align ok");
    assert!(fit.is_applied(), "merged/split refused: {fit:?}");
    assert!(fit.sure >= 0.70, "low sure {}", fit.sure);
    assert!((fit.pieces[0].shift - true_shift).abs() < 0.20);
    let fixed = apply_fit(&outside, &fit);
    assert!(median_err(&fixed, &expected) < 0.15);
}

#[test]
fn test_commentary_track_refused_and_skipped_when_real_track_exists() {
    let duration = 1400.0;
    let film = generate_film_dialogue(808, duration);
    let comm = generate_commentary(8080, duration);

    let mkv_only_comm = Arc::new(build_synthetic_mkv(
        duration,
        &[SyntheticMkvTrack {
            track_number: 2,
            codec_id: "S_TEXT/UTF8",
            language: "eng",
            name: Some("Director Commentary"),
            forced: false,
            default: true,
            commentary: true,
            cues: &comm,
        }],
        14_000,
    ));
    let srv1 = start_mem_server(mkv_only_comm, ServerMode::Normal);
    let fit1 = align(&srv1.client(), &film).expect("returns refused fit");
    assert!(
        !fit1.is_applied(),
        "wrongly aligned against commentary! {fit1:?}"
    );
    assert!(fit1.sure < 0.45);

    let mkv_both = Arc::new(build_synthetic_mkv(
        duration,
        &[
            SyntheticMkvTrack {
                track_number: 2,
                codec_id: "S_TEXT/UTF8",
                language: "eng",
                name: None,
                forced: false,
                default: true,
                commentary: false,
                cues: &comm,
            },
            SyntheticMkvTrack {
                track_number: 3,
                codec_id: "S_TEXT/UTF8",
                language: "fra",
                name: Some("French"),
                forced: false,
                default: false,
                commentary: false,
                cues: &film,
            },
        ],
        14_000,
    ));
    let srv2 = start_mem_server(mkv_both, ServerMode::Normal);
    let outside = transform_cues(&film, |time| time - 18.0);
    let fit2 = align(&srv2.client(), &outside).expect("align ok");
    assert!(
        fit2.is_applied(),
        "should fall through to track 3: {fit2:?}"
    );
    assert_eq!(fit2.how.track_number, 3);
    assert!((fit2.pieces[0].shift - 18.0).abs() < 0.15);
}

#[test]
fn test_forced_track_skipped_for_full_track_and_ass_pgs_supported() {
    let duration = 1200.0;
    let film = generate_film_dialogue(909, duration);
    let forced_cues = vec![
        Cue::new(50.0, 52.0),
        Cue::new(400.0, 402.0),
        Cue::new(900.0, 902.0),
    ];

    let mkv_pgs = Arc::new(build_synthetic_mkv(
        duration,
        &[
            SyntheticMkvTrack {
                track_number: 2,
                codec_id: "S_TEXT/ASS",
                language: "eng",
                name: Some("Forced"),
                forced: true,
                default: true,
                commentary: false,
                cues: &forced_cues,
            },
            SyntheticMkvTrack {
                track_number: 3,
                codec_id: "S_HDMV/PGS",
                language: "eng",
                name: Some("Full PGS"),
                forced: false,
                default: false,
                commentary: false,
                cues: &film,
            },
        ],
        12_000,
    ));
    let srv = start_mem_server(mkv_pgs, ServerMode::Normal);
    let outside = transform_cues(&film, |time| time + 9.4);
    let fit = align(&srv.client(), &outside).expect("align ok");
    assert!(fit.is_applied(), "pgs failed: {fit:?}");
    assert_eq!(fit.how.track_number, 3);
    assert_eq!(fit.how.track_codec, "S_HDMV/PGS");
    assert!((fit.pieces[0].shift - (-9.4)).abs() < 0.20);
}

#[test]
fn test_already_aligned_stays_untouched() {
    let duration = 1200.0;
    let truth = generate_film_dialogue(1010, duration);
    let data = make_standard_mkv(duration, &truth);
    let srv = start_mem_server(data, ServerMode::Normal);

    let outside = transform_cues(&truth, |time| time + 0.08);
    let fit = align(&srv.client(), &outside).expect("align ok");
    assert!(matches!(fit.how.status, AlignStatus::AlreadyAligned { .. }));
    assert!(fit.is_identity());
    assert!(fit.sure >= 0.75);
    assert_eq!(apply_fit(&outside, &fit), outside);
}

#[test]
fn test_mp4_tx3g_and_wvtt_no_windows_needed() {
    let duration = 1400.0;
    let truth = generate_film_dialogue(1111, duration);
    let outside = transform_cues(&truth, |time| time - 27.3);

    let mp4_tx3g = Arc::new(build_synthetic_mp4(
        duration,
        &[SyntheticMp4Track {
            track_id: 2,
            codec_4cc: *b"tx3g",
            language: *b"eng",
            name: Some("English"),
            forced: false,
            cues: &truth,
        }],
        6 * 1024 * 1024,
        true,
    ));
    let srv1 = start_mem_server(mp4_tx3g, ServerMode::Normal);
    let fit1 = align(&srv1.client(), &outside).expect("mp4 tx3g ok");
    assert!(fit1.is_applied());
    assert_eq!(fit1.how.container, ContainerKind::Mp4);
    assert_eq!(fit1.how.source, RulerSource::Mp4SampleTable);
    assert_eq!(fit1.how.track_codec, "tx3g");
    assert_eq!(fit1.how.windows_read, 0);
    assert!(fit1.how.bytes_read < 512 * 1024);
    assert!((fit1.pieces[0].shift - 27.3).abs() < 0.15);

    let mp4_wvtt = Arc::new(build_synthetic_mp4(
        duration,
        &[SyntheticMp4Track {
            track_id: 3,
            codec_4cc: *b"wvtt",
            language: *b"nld",
            name: Some("Dutch"),
            forced: false,
            cues: &truth,
        }],
        6 * 1024 * 1024,
        false,
    ));
    let srv2 = start_mem_server(mp4_wvtt, ServerMode::Normal);
    let fit2 = align(&srv2.client(), &outside).expect("mp4 wvtt ok");
    assert!(fit2.is_applied());
    assert_eq!(fit2.how.track_codec, "wvtt");
    assert_eq!(fit2.how.windows_read, 0);
    assert_eq!(srv2.requests.load(Ordering::Relaxed), 1);
    assert!((fit2.pieces[0].shift - 27.3).abs() < 0.15);
}

#[test]
fn test_server_without_ranges_stops_immediately() {
    let big = Arc::new(vec![0x1A; 20 * 1024 * 1024]);
    let srv = start_mem_server(big, ServerMode::IgnoreRanges);
    let cues = generate_film_dialogue(1212, 600.0);

    let err = align(&srv.client(), &cues).expect_err("must fail when server ignores ranges");
    assert!(
        matches!(err, AlignError::RangeUnsupported(_)),
        "got {err:?}"
    );
    let sent = srv.bytes_sent.load(Ordering::Relaxed);
    assert!(sent < 1024 * 1024, "downloaded too much: {sent} bytes");
}

#[test]
fn test_file_that_ends_early() {
    let duration = 1000.0;
    let truth = generate_film_dialogue(1313, duration);
    let data = make_standard_mkv(duration, &truth);

    let srv = start_mem_server(data, ServerMode::TruncateAfter(200));
    let err = align(&srv.client(), &truth).expect_err("must fail on truncated stream");
    assert!(matches!(err, AlignError::TruncatedFile(_)), "got {err:?}");

    let raw = build_synthetic_mkv(duration, &[], 1000);
    let short_file = Arc::new(raw[..120.min(raw.len())].to_vec());
    let srv2 = start_mem_server(short_file, ServerMode::Normal);
    let err2 = align(&srv2.client(), &truth).expect_err("must fail on truncated mkv");
    assert!(matches!(
        err2,
        AlignError::CorruptContainer(_)
            | AlignError::NoUsableSubtitleTrack(_)
            | AlignError::TruncatedFile(_)
    ));
}

#[test]
fn test_hard_deadline_and_throttled_relay_and_byte_budget() {
    let duration = 1200.0;
    let truth = generate_film_dialogue(1414, duration);
    let data = make_standard_mkv(duration, &truth);

    // 1. Slow server stalling for 2s -> hard deadline of 300ms MUST hold!
    let srv_slow = start_mem_server(Arc::clone(&data), ServerMode::Slow(Duration::from_secs(2)));
    let cfg_fast_timeout = AlignConfig {
        timeout: Duration::from_millis(300),
        ..AlignConfig::default()
    };
    let started_slow = Instant::now();
    let err = align_with_config(&srv_slow.client(), &truth, &cfg_fast_timeout)
        .expect_err("must time out");
    let elapsed = started_slow.elapsed();
    assert!(matches!(err, AlignError::Timeout), "got {err:?}");
    assert!(
        elapsed < Duration::from_millis(600),
        "hard deadline was violated: took {elapsed:?} for 300ms limit"
    );

    // 2. Throttled 2 MB/s relay with 1.5s hard deadline -> MUST finish within deadline!
    let srv_relay = start_mem_server(Arc::clone(&data), ServerMode::Throttle(2 * 1024 * 1024));
    let cfg_relay = AlignConfig {
        timeout: Duration::from_millis(1500),
        ..AlignConfig::default()
    };
    let started_relay = Instant::now();
    drop(align_with_config(&srv_relay.client(), &truth, &cfg_relay));
    let elapsed_relay = started_relay.elapsed();
    assert!(
        elapsed_relay < Duration::from_millis(1800),
        "throttled relay overran 1.5s hard deadline: {elapsed_relay:?}"
    );

    // 3. Tiny byte budget -> BudgetExceeded.
    let srv_ok = start_mem_server(data, ServerMode::Normal);
    let cfg_tiny_budget = AlignConfig {
        max_bytes: 50_000,
        ..AlignConfig::default()
    };
    let err2 = align_with_config(&srv_ok.client(), &truth, &cfg_tiny_budget)
        .expect_err("must exceed tiny byte budget");
    assert!(
        matches!(err2, AlignError::BudgetExceeded { .. }),
        "got {err2:?}"
    );
}

#[test]
fn test_too_few_lines_and_ambiguous_periodic_cues_refused() {
    let duration = 1200.0;
    let truth = generate_film_dialogue(1515, duration);
    let data = make_standard_mkv(duration, &truth);
    let srv = start_mem_server(data, ServerMode::Normal);

    let tiny = truth[..5].to_vec();
    let fit = align(&srv.client(), &tiny).expect("returns refused fit");
    assert!(!fit.is_applied());
    assert!(fit.sure < 0.30);

    let periodic: Vec<Cue> = (1..100)
        .map(|i| Cue::new(f64::from(i) * 10.0, f64::from(i) * 10.0 + 2.0))
        .collect();
    let mkv_per = make_standard_mkv(1100.0, &periodic);
    let srv_per = start_mem_server(mkv_per, ServerMode::Normal);
    let shifted_per = transform_cues(&periodic, |time| time + 3.0);
    let fit_per = align(&srv_per.client(), &shifted_per).expect("returns refused fit");
    assert!(!fit_per.is_applied());
    assert!(fit_per.sure < 0.50);
}

#[test]
fn test_two_cuts_and_negative_cut() {
    let duration = 1800.0;
    let truth = generate_film_dialogue(1717, duration);
    let data = make_standard_mkv(duration, &truth);
    let srv = start_mem_server(data, ServerMode::Normal);

    let mut outside = Vec::new();
    let mut expected = Vec::new();
    for &cue in &truth {
        let shift_opt = if cue.end < 560.0 {
            Some(4.0)
        } else if cue.start > 600.0 && cue.end < 1160.0 {
            Some(44.0)
        } else if cue.start > 1200.0 {
            Some(14.0)
        } else {
            None
        };
        if let Some(shift) = shift_opt {
            let start = cue.start - shift;
            let end = cue.end - shift;
            if start >= 0.0 {
                outside.push(Cue::new(start, end));
                expected.push(cue);
            }
        }
    }

    let fit = align(&srv.client(), &outside).expect("align ok");
    assert!(fit.is_applied(), "two cuts not applied: {fit:?}");
    assert_eq!(fit.pieces.len(), 3, "expected 3 pieces: {fit:?}");
    assert!((fit.pieces[0].shift - 4.0).abs() < 0.25);
    assert!((fit.pieces[1].shift - 44.0).abs() < 0.25);
    assert!((fit.pieces[2].shift - 14.0).abs() < 0.25);

    let fixed = apply_fit(&outside, &fit);
    assert!(median_err(&fixed, &expected) < 0.15);
}

#[test]
fn test_hostile_corrupt_inputs_never_panic() {
    let truth = generate_film_dialogue(1616, 600.0);

    let hostile_payloads: Vec<Vec<u8>> = vec![
        vec![
            0x1A, 0x45, 0xDF, 0xA3, 0xFF, 0xFF, 0xFF, 0xFF, 0x18, 0x53, 0x80, 0x67, 0x00, 0x00,
        ],
        vec![
            0x00, 0x00, 0x00, 0x01, b'f', b't', b'y', b'p', 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
            0xFF, 0xFF,
        ],
        vec![
            0x00, 0x00, 0x00, 0x10, b'm', b'o', b'o', b'v', 0xFF, 0xFF, 0xFF, 0xFF, b't', b'r',
            b'a', b'k',
        ],
        [0xDE, 0xAD, 0xBE, 0xEF].repeat(1024),
    ];

    for payload in hostile_payloads {
        let srv = start_mem_server(Arc::new(payload), ServerMode::Normal);
        let res = align(&srv.client(), &truth);
        assert!(res.is_err(), "hostile payload should fail cleanly");
    }
}

#[test]
fn test_index_only_returns_no_index_without_reading_body_and_ruler_roundtrips() {
    let duration = 1200.0;
    let truth = generate_film_dialogue(1818, duration);

    // 1. MKV without subtitle entries in Cues -> index_only returns NoIndex without reading film body.
    let unindexed = make_standard_mkv(duration, &truth);
    let srv_unindexed = start_mem_server(unindexed, ServerMode::Normal);
    let index_cfg = AlignConfig {
        index_only: true,
        max_concurrency: 1,
        ..AlignConfig::default()
    };
    let err = Ruler::read(&srv_unindexed.client(), &index_cfg).expect_err("expected NoIndex");
    assert!(matches!(err, AlignError::NoIndex(_)), "got {err:?}");
    assert!(
        srv_unindexed.bytes_sent.load(Ordering::Relaxed) < 512 * 1024,
        "index_only should not read film windows"
    );

    // 2. Indexed MKV -> index_only succeeds and to_bytes/from_bytes round-trips losslessly.
    let indexed = Arc::new(build_synthetic_mkv_ext(
        duration,
        &[SyntheticMkvTrack {
            track_number: 2,
            codec_id: "S_TEXT/UTF8",
            language: "eng",
            name: Some("English"),
            forced: false,
            default: true,
            commentary: false,
            cues: &truth,
        }],
        18_000,
        true,
    ));
    let srv_indexed = start_mem_server(indexed, ServerMode::Normal);
    let ruler = Ruler::read(&srv_indexed.client(), &index_cfg).expect("indexed ruler ok");
    assert!(ruler.is_complete());
    let encoded = ruler.to_bytes();
    let restored = Ruler::from_bytes(&encoded).expect("decode ruler ok");
    assert!(restored.is_complete());
    assert_eq!(restored.container(), ruler.container());
    assert_eq!(restored.source(), ruler.source());
    assert_eq!(restored.tracks().len(), ruler.tracks().len());

    let shifted = transform_cues(&truth, |time| time - 19.25);
    let fit = restored.fit(&shifted);
    assert!(fit.is_applied(), "fit from restored ruler failed: {fit:?}");
    assert!((fit.pieces[0].shift - 19.25).abs() < 0.15);
    assert!(Ruler::from_bytes(b"bad").is_none());
}

/// Small files that claim to hold enormous numbers of lines.
#[cfg(test)]
mod bombs {
    pub(super) fn mp4_box(fourcc: [u8; 4], body: &[u8]) -> Vec<u8> {
        let total = u32::try_from(8 + body.len()).expect("box fits u32");
        let mut out = Vec::with_capacity(8 + body.len());
        out.extend_from_slice(&total.to_be_bytes());
        out.extend_from_slice(&fourcc);
        out.extend_from_slice(body);
        out
    }

    pub(super) fn build_rle_mp4_bomb(track_count: u32, samples_per_track: u32) -> Vec<u8> {
        let ftyp = mp4_box(*b"ftyp", b"isom\0\0\x02\0isommp41");

        let mut mvhd = vec![0_u8; 100];
        mvhd[12..16].copy_from_slice(&1000_u32.to_be_bytes());
        mvhd[16..20].copy_from_slice(&3_600_000_u32.to_be_bytes());
        let mut moov_body = mp4_box(*b"mvhd", &mvhd);

        for tid in 1..=track_count {
            let mut tkhd = vec![0_u8; 84];
            tkhd[12..16].copy_from_slice(&tid.to_be_bytes());

            let mut mdhd = vec![0_u8; 24];
            mdhd[12..16].copy_from_slice(&1000_u32.to_be_bytes());
            mdhd[16..20].copy_from_slice(&3_600_000_u32.to_be_bytes());

            let mut hdlr = vec![0_u8; 25];
            hdlr[8..12].copy_from_slice(b"sbtl");

            let tx3g = mp4_box(*b"tx3g", &[0_u8; 32]);
            let mut stsd_body = Vec::with_capacity(8 + tx3g.len());
            stsd_body.extend_from_slice(&0_u32.to_be_bytes());
            stsd_body.extend_from_slice(&1_u32.to_be_bytes());
            stsd_body.extend_from_slice(&tx3g);

            let mut stts_body = Vec::with_capacity(16);
            stts_body.extend_from_slice(&0_u32.to_be_bytes());
            stts_body.extend_from_slice(&1_u32.to_be_bytes());
            stts_body.extend_from_slice(&samples_per_track.to_be_bytes());
            stts_body.extend_from_slice(&1000_u32.to_be_bytes());

            let mut stsz_body = Vec::with_capacity(12);
            stsz_body.extend_from_slice(&0_u32.to_be_bytes());
            stsz_body.extend_from_slice(&16_u32.to_be_bytes());
            stsz_body.extend_from_slice(&samples_per_track.to_be_bytes());

            let mut stbl_body = Vec::new();
            stbl_body.extend_from_slice(&mp4_box(*b"stsd", &stsd_body));
            stbl_body.extend_from_slice(&mp4_box(*b"stts", &stts_body));
            stbl_body.extend_from_slice(&mp4_box(*b"stsz", &stsz_body));

            let minf = mp4_box(*b"minf", &mp4_box(*b"stbl", &stbl_body));
            let mut mdia_body = Vec::new();
            mdia_body.extend_from_slice(&mp4_box(*b"mdhd", &mdhd));
            mdia_body.extend_from_slice(&mp4_box(*b"hdlr", &hdlr));
            mdia_body.extend_from_slice(&minf);

            let mut trak_body = Vec::new();
            trak_body.extend_from_slice(&mp4_box(*b"tkhd", &tkhd));
            trak_body.extend_from_slice(&mp4_box(*b"mdia", &mdia_body));
            moov_body.extend_from_slice(&mp4_box(*b"trak", &trak_body));
        }

        let mut file = Vec::new();
        file.extend_from_slice(&ftyp);
        file.extend_from_slice(&mp4_box(*b"moov", &moov_body));
        file
    }

    /// One to four bytes; the first set bit says how many.
    pub(super) fn ebml_vint_size(len: u64) -> Vec<u8> {
        let width = [0x7F_u64, 0x3FFF, 0x1F_FFFF]
            .iter()
            .position(|&most| len < most)
            .unwrap_or(3)
            + 1;
        let marked = len | (1 << (7 * width));
        marked.to_be_bytes()[8 - width..].to_vec()
    }

    pub(super) fn ebml_elem(id: &[u8], body: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(id.len() + 4 + body.len());
        out.extend_from_slice(id);
        out.extend_from_slice(&ebml_vint_size(body.len() as u64));
        out.extend_from_slice(body);
        out
    }

    pub(super) fn ebml_uint(id: &[u8], val: u64) -> Vec<u8> {
        let bytes = val.to_be_bytes();
        let start = bytes.iter().position(|&byte| byte != 0).unwrap_or(7);
        ebml_elem(id, &bytes[start..])
    }
}

#[test]
fn test_mp4_cue_bomb_is_rejected_without_allocating() {
    // 4 tracks x 50_000 cues = 200_000 cues > whole-file cap (131_072).
    let medium_bomb = Arc::new(build_rle_mp4_bomb(4, 50_000));
    let srv = start_mem_server(medium_bomb, ServerMode::Normal);
    let err = Ruler::read(&srv.client(), &AlignConfig::default())
        .expect_err("over-cap MP4 must fail as CorruptContainer");
    assert!(
        matches!(err, AlignError::CorruptContainer(_)),
        "expected CorruptContainer, got {err:?}"
    );

    // 256 tracks x 500_000 cues (~52 KB file) must also reject immediately without OOM.
    let huge_bomb = Arc::new(build_rle_mp4_bomb(256, 500_000));
    assert!(huge_bomb.len() < 100 * 1024);
    let srv2 = start_mem_server(huge_bomb, ServerMode::Normal);
    let err2 = Ruler::read(&srv2.client(), &AlignConfig::default())
        .expect_err("256-track MP4 cue bomb must fail as CorruptContainer");
    assert!(
        matches!(err2, AlignError::CorruptContainer(_)),
        "expected CorruptContainer, got {err2:?}"
    );
}

#[test]
fn test_mkv_cue_bomb_is_rejected_without_allocating() {
    // 4 subtitle tracks, 40_000 CuePoints each referencing all 4 tracks = 160_000 cues > 131_072.
    let ebml_hdr = ebml_elem(
        &[0x1A, 0x45, 0xDF, 0xA3],
        &ebml_elem(&[0x42, 0x82], b"matroska"),
    );
    let info = ebml_elem(
        &[0x15, 0x49, 0xA9, 0x66],
        &ebml_uint(&[0x2A, 0xD7, 0xB1], 1_000_000),
    );
    let mut tracks_body = Vec::new();
    for tid in 1_u64..=4 {
        let mut entry = Vec::new();
        entry.extend_from_slice(&ebml_uint(&[0xD7], tid));
        entry.extend_from_slice(&ebml_uint(&[0x83], 0x11));
        entry.extend_from_slice(&ebml_elem(&[0x86], b"S_TEXT/UTF8"));
        tracks_body.extend_from_slice(&ebml_elem(&[0xAE], &entry));
    }
    let tracks = ebml_elem(&[0x16, 0x54, 0xAE, 0x6B], &tracks_body);

    let mut cues_body = Vec::new();
    for idx in 0_u64..40_000 {
        let mut cue_point = ebml_uint(&[0xB3], idx * 1000);
        for tid in 1_u64..=4 {
            let mut pos = ebml_uint(&[0xF7], tid);
            pos.extend_from_slice(&ebml_uint(&[0xF1], 0));
            pos.extend_from_slice(&ebml_uint(&[0xB2], 500));
            cue_point.extend_from_slice(&ebml_elem(&[0xB7], &pos));
        }
        cues_body.extend_from_slice(&ebml_elem(&[0xBB], &cue_point));
    }
    let cues = ebml_elem(&[0x1C, 0x53, 0xBB, 0x6B], &cues_body);

    let mut seg_body = Vec::new();
    seg_body.extend_from_slice(&info);
    seg_body.extend_from_slice(&tracks);
    seg_body.extend_from_slice(&cues);
    let mut mkv = ebml_hdr;
    mkv.extend_from_slice(&ebml_elem(&[0x18, 0x53, 0x80, 0x67], &seg_body));

    let srv = start_mem_server(Arc::new(mkv), ServerMode::Normal);
    let err = Ruler::read(&srv.client(), &AlignConfig::default())
        .expect_err("over-cap MKV cues must fail as CorruptContainer");
    assert!(
        matches!(err, AlignError::CorruptContainer(_)),
        "expected CorruptContainer, got {err:?}"
    );
}

struct UnknownSizeSliceSource {
    data: Vec<u8>,
}

impl subtitle_timing::Bytes for UnknownSizeSliceSource {
    fn read(
        &self,
        from: u64,
        to: u64,
        _until: Instant,
    ) -> Result<subtitle_timing::Part, subtitle_timing::ReadError> {
        let start = usize::try_from(from).unwrap_or(self.data.len());
        let end = usize::try_from(to)
            .unwrap_or(self.data.len())
            .min(self.data.len());
        let slice = self
            .data
            .get(start..end)
            .map(<[u8]>::to_vec)
            .unwrap_or(Vec::new());
        Ok(subtitle_timing::Part {
            bytes: slice,
            total_size: None,
        })
    }
}

#[test]
fn test_mkv_huge_cue_cluster_position_does_not_panic() {
    let ebml_hdr = ebml_elem(
        &[0x1A, 0x45, 0xDF, 0xA3],
        &ebml_elem(&[0x42, 0x82], b"matroska"),
    );
    let mut info_body = ebml_uint(&[0x2A, 0xD7, 0xB1], 1_000_000);
    info_body.extend_from_slice(&ebml_elem(&[0x44, 0x89], &600_000.0_f64.to_be_bytes()));
    let info = ebml_elem(&[0x15, 0x49, 0xA9, 0x66], &info_body);

    let mut entry = Vec::new();
    entry.extend_from_slice(&ebml_uint(&[0xD7], 2));
    entry.extend_from_slice(&ebml_uint(&[0x83], 0x11));
    entry.extend_from_slice(&ebml_elem(&[0x86], b"S_TEXT/UTF8"));
    let tracks = ebml_elem(&[0x16, 0x54, 0xAE, 0x6B], &ebml_elem(&[0xAE], &entry));

    // CuePoint for video track 1 with CueClusterPosition near u64::MAX.
    let mut pos = ebml_uint(&[0xF7], 1);
    pos.extend_from_slice(&ebml_uint(&[0xF1], u64::MAX - 1024));
    let cue_point = ebml_elem(
        &[0xBB],
        &[ebml_uint(&[0xB3], 1000), ebml_elem(&[0xB7], &pos)].concat(),
    );
    let cues = ebml_elem(&[0x1C, 0x53, 0xBB, 0x6B], &cue_point);

    let mut seg_body = Vec::new();
    seg_body.extend_from_slice(&info);
    seg_body.extend_from_slice(&tracks);
    seg_body.extend_from_slice(&cues);
    let mut mkv = ebml_hdr;
    mkv.extend_from_slice(&ebml_elem(&[0x18, 0x53, 0x80, 0x67], &seg_body));

    let src = UnknownSizeSliceSource { data: mkv };
    let cfg = AlignConfig {
        index_only: false,
        max_concurrency: 1,
        ..AlignConfig::default()
    };
    let res = Ruler::read(&src, &cfg);
    assert!(
        res.is_err(),
        "extreme cluster offset must not succeed or panic"
    );
}

#[test]
fn test_seeded_fuzz_mp4_mkv_and_ruler_bytes_never_panic() {
    let mut rng = Rng::new(0x5EED_F00D_2026);
    let cfg_index = AlignConfig {
        index_only: true,
        max_concurrency: 1,
        max_bytes: 512 * 1024,
        ..AlignConfig::default()
    };
    let cfg_full = AlignConfig {
        index_only: false,
        max_concurrency: 1,
        max_bytes: 512 * 1024,
        ..AlignConfig::default()
    };

    for case in 0..160 {
        let len = (rng.next_u64() % 4096) as usize;
        let mut buf = vec![0_u8; len.max(24)];
        for byte in &mut buf {
            *byte = (rng.next_u64() & 0xFF) as u8;
        }
        match case % 4 {
            0 => {
                // MP4 header prefix with odd box lengths/types
                buf[4..8].copy_from_slice(b"ftyp");
                if buf.len() >= 24 {
                    buf[12..16].copy_from_slice(b"moov");
                }
            }
            1 => {
                // MP4 moov at offset 0 claiming huge size on short file
                buf[0..4].copy_from_slice(&(16 * 1024 * 1024_u32).to_be_bytes());
                buf[4..8].copy_from_slice(b"moov");
            }
            2 => {
                // EBML/MKV prefix
                buf[0..4].copy_from_slice(&[0x1A, 0x45, 0xDF, 0xA3]);
                if buf.len() >= 20 {
                    buf[12..16].copy_from_slice(&[0x18, 0x53, 0x80, 0x67]);
                }
            }
            _ => {
                // Encoded Ruler magic prefix
                buf[0..4].copy_from_slice(b"STR1");
            }
        }

        drop(Ruler::from_bytes(&buf));
        let src = UnknownSizeSliceSource { data: buf };
        drop(Ruler::read(&src, &cfg_index));
        drop(Ruler::read(&src, &cfg_full));
    }
}
