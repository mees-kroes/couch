use crate::types::{Cue, Fit, Piece};

/// Apply a [`Fit`] to external subtitle cues.
///
/// Guarantees:
/// - Never produces negative timestamps (`start >= 0.0`, `end >= 0.0`).
/// - Never produces turned-around cues (`start <= end`, and non-decreasing starts).
/// - Never produces overlapping cues (`out[i - 1].end <= out[i].start`).
/// - Preserves 1-to-1 correspondence with the input slice length.
/// - If `fit` is identity (including refused or already-aligned fits) and the input cues
///   already satisfy the invariants, the output is bit-for-bit identical to the input.
pub fn apply_fit(cues: &[Cue], fit: &Fit) -> Vec<Cue> {
    apply_pieces(cues, &fit.pieces)
}

/// Apply a raw list of [`Piece`] segments to cues with full invariant enforcement.
pub fn apply_pieces(cues: &[Cue], pieces: &[Piece]) -> Vec<Cue> {
    if cues.is_empty() {
        return Vec::new();
    }

    // Sanitize and sort pieces by `from` ascending (defensive against hostile Fit structs).
    let mut clean_pieces: Vec<Piece> = pieces
        .iter()
        .copied()
        .filter(|piece| {
            piece.from.is_finite()
                && piece.shift.is_finite()
                && piece.speed.is_finite()
                && piece.speed > 0.0
        })
        .collect();
    if clean_pieces.is_empty() {
        clean_pieces.push(Piece::identity());
    }
    clean_pieces.sort_by(|left, right| left.from.total_cmp(&right.from));

    let is_identity =
        clean_pieces.len() == 1 && clean_pieces.first().is_some_and(Piece::is_identity);

    let mut out = Vec::with_capacity(cues.len());
    for &cue in cues {
        let raw_start = if cue.start.is_finite() {
            cue.start
        } else {
            0.0
        };
        let raw_end = if cue.end.is_finite() {
            cue.end.max(raw_start)
        } else {
            raw_start
        };

        let (mut start, mut end) = if is_identity {
            (raw_start, raw_end)
        } else {
            let mid = f64::midpoint(raw_start, raw_end);
            let piece = select_piece(&clean_pieces, mid);
            (piece.apply_time(raw_start), piece.apply_time(raw_end))
        };

        if !start.is_finite() || start < 0.0 {
            start = 0.0;
        }
        if !end.is_finite() || end < start {
            end = start;
        }
        out.push(Cue { start, end });
    }

    // Enforce monotonicity and non-overlap in a single forward pass.
    for idx in 1..out.len() {
        let (left, right) = out.split_at_mut(idx);
        let (Some(prev), Some(cur)) = (left.last_mut(), right.first_mut()) else {
            continue;
        };
        if cur.start < prev.end {
            if cur.start >= prev.start {
                // Trim previous cue end to remove overlap without moving current start.
                prev.end = cur.start;
            } else {
                // Current cue jumped earlier than previous cue's start (e.g. negative cut or
                // unsorted input). Clamp current start to previous end.
                cur.start = prev.end;
                if cur.end < prev.end {
                    cur.end = prev.end;
                }
            }
        }
    }

    out
}

fn select_piece(sorted_pieces: &[Piece], time: f64) -> Piece {
    // Find the last piece with `from <= time`, falling back to the first piece.
    let idx = sorted_pieces.partition_point(|piece| piece.from <= time);
    sorted_pieces
        .get(idx.saturating_sub(1))
        .copied()
        .unwrap_or_else(Piece::identity)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{AlignStatus, ContainerKind, How, RulerSource};

    fn dummy_how(status: AlignStatus) -> How {
        How {
            container: ContainerKind::Matroska,
            source: RulerSource::MatroskaIndex,
            track_codec: "S_TEXT/UTF8".into(),
            track_language: Some("eng".into()),
            track_number: 1,
            windows_read: 0,
            requests: 2,
            bytes_read: 1024,
            elapsed_ms: 10,
            reference_cues: 50,
            status,
        }
    }

    fn assert_invariants(cues: &[Cue]) {
        for (i, cue) in cues.iter().enumerate() {
            assert!(
                cue.start.is_finite() && cue.end.is_finite(),
                "non-finite at {i}"
            );
            assert!(cue.start >= 0.0, "negative start at {i}: {}", cue.start);
            assert!(
                cue.end >= cue.start,
                "turned around at {i}: {} > {}",
                cue.start,
                cue.end
            );
            if i > 0 {
                assert!(
                    cues[i - 1].start <= cue.start,
                    "start went backwards at {i}: {} > {}",
                    cues[i - 1].start,
                    cue.start
                );
                assert!(
                    cues[i - 1].end <= cue.start,
                    "overlap at {i}: {} > {}",
                    cues[i - 1].end,
                    cue.start
                );
            }
        }
    }

    #[test]
    fn identity_leaves_valid_cues_exact() {
        let cues = vec![
            Cue::new(1.25, 3.5),
            Cue::new(4.0, 6.75),
            Cue::new(10.0, 12.1),
        ];
        let fit = Fit {
            pieces: vec![Piece::identity()],
            sure: 0.95,
            how: dummy_how(AlignStatus::AlreadyAligned {
                measured_shift: 0.05,
            }),
        };
        let out = apply_fit(&cues, &fit);
        assert_eq!(out, cues);
        assert_invariants(&out);
    }

    #[test]
    fn negative_shift_clamps_to_zero_without_overlap() {
        let cues = vec![Cue::new(1.0, 3.0), Cue::new(4.0, 6.0), Cue::new(12.0, 15.0)];
        let fit = Fit {
            pieces: vec![Piece {
                from: 0.0,
                shift: -5.0,
                speed: 1.0,
            }],
            sure: 0.9,
            how: dummy_how(AlignStatus::Applied),
        };
        let out = apply_fit(&cues, &fit);
        assert_invariants(&out);
        assert_eq!(out[0], Cue::new(0.0, 0.0));
        assert_eq!(out[1], Cue::new(0.0, 1.0));
        assert_eq!(out[2], Cue::new(7.0, 10.0));
    }

    #[test]
    fn large_negative_cut_never_overlaps_or_reverses() {
        let cues = vec![
            Cue::new(90.0, 95.0),
            Cue::new(98.0, 102.0),
            Cue::new(105.0, 110.0),
            Cue::new(150.0, 155.0),
        ];
        let fit = Fit {
            pieces: vec![
                Piece {
                    from: 0.0,
                    shift: 0.0,
                    speed: 1.0,
                },
                Piece {
                    from: 103.0,
                    shift: -40.0,
                    speed: 1.0,
                },
            ],
            sure: 0.9,
            how: dummy_how(AlignStatus::Applied),
        };
        let out = apply_fit(&cues, &fit);
        assert_invariants(&out);
        assert_eq!(out[0], Cue::new(90.0, 95.0));
        assert_eq!(out[1], Cue::new(98.0, 102.0));
        assert_eq!(out[2].start, 102.0);
        assert_eq!(out[3], Cue::new(110.0, 115.0));
    }

    #[test]
    fn hostile_nan_and_reversed_cues_sanitized() {
        let cues = vec![
            Cue::new(-5.0, -1.0),
            Cue::new(10.0, 5.0),
            Cue::new(f64::NAN, f64::INFINITY),
            Cue::new(8.0, 12.0),
        ];
        let fit = Fit {
            pieces: vec![Piece {
                from: f64::NAN,
                shift: 2.0,
                speed: -1.0,
            }],
            sure: 0.9,
            how: dummy_how(AlignStatus::Applied),
        };
        let out = apply_fit(&cues, &fit);
        assert_eq!(out.len(), cues.len());
        assert_invariants(&out);
    }
}
