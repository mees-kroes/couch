# subtitle-timing

Aligns external subtitles to a video file (Matroska / MKV or ISO BMFF / MP4) using only `std` and blocking byte-range reads of the file's embedded subtitle timings.

## How it works

1. Implement [`Bytes`] to serve blocking half-open byte ranges `[from, to)` up to a deadline.
2. Read a reusable timing [`Ruler`] once per file via [`Ruler::read`] (with `AlignConfig::index_only = true`, only the Matroska `Cues` index or MP4 `moov` tables are read—typically 0.3 to 1 MB in 2 or 3 requests—and files without subtitle index entries end with `AlignError::NoIndex`).
3. Fit any outside subtitle cue list against the ruler via [`Ruler::fit`] without further I/O. The fit reports `Applied` (shift, speed ratio, and/or scene cuts), `AlreadyAligned`, or `Refused` (wrong film or unalignable).
4. Rewrite cue timestamps with [`apply_fit`], which keeps cues monotonic, non-negative, and non-overlapping.
5. Persist rulers compactly using [`Ruler::to_bytes`] and [`Ruler::from_bytes`].
