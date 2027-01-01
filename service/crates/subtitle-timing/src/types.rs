use std::fmt;
use std::time::{Duration, Instant};

/// A single subtitle cue timing interval in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
}

impl Cue {
    pub const fn new(start: f64, end: f64) -> Self {
        Self { start, end }
    }

    #[inline]
    pub fn duration(&self) -> f64 {
        (self.end - self.start).max(0.0)
    }

    #[inline]
    pub fn midpoint(&self) -> f64 {
        f64::midpoint(self.start, self.end)
    }
}

/// One affine segment of a piecewise subtitle timing correction:
/// for outside cues at or after `from`, `video_time = outside_time * speed + shift`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Piece {
    /// Outside-subtitle timestamp (seconds) where this piece takes effect.
    pub from: f64,
    /// Additive offset in seconds.
    pub shift: f64,
    /// Speed multiplier (e.g. `1.0`, `25.0 / 23.976024`, etc.).
    pub speed: f64,
}

impl Piece {
    pub const fn identity() -> Self {
        Self {
            from: 0.0,
            shift: 0.0,
            speed: 1.0,
        }
    }

    #[inline]
    pub fn apply_time(&self, time: f64) -> f64 {
        time * self.speed + self.shift
    }

    #[inline]
    pub fn is_identity(&self) -> bool {
        self.shift.abs() < 1e-9 && (self.speed - 1.0).abs() < 1e-9
    }
}

/// Bytes returned by a single range read, together with the total file size if known.
#[derive(Debug, Clone)]
pub struct Part {
    pub bytes: Vec<u8>,
    pub total_size: Option<u64>,
}

/// Errors returned by a caller-supplied [`Bytes`] source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    /// Server ignored `Range` (e.g. returned `200 OK`) or returned an invalid `Content-Range`.
    RangeUnsupported(String),
    /// The operation did not finish before `until`.
    Timeout,
    /// Stream ended early or requested range was beyond EOF.
    Truncated(String),
    /// Unexpected HTTP status code (e.g. 403, 404, 500).
    HttpStatus(u16),
    /// Any other I/O or transport error.
    Other(String),
}

impl fmt::Display for ReadError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RangeUnsupported(msg) => write!(out, "byte ranges not supported: {msg}"),
            Self::Timeout => out.write_str("timed out"),
            Self::Truncated(msg) => write!(out, "truncated read: {msg}"),
            Self::HttpStatus(code) => write!(out, "HTTP status {code}"),
            Self::Other(msg) => write!(out, "read error: {msg}"),
        }
    }
}

impl std::error::Error for ReadError {}

/// Blocking byte-range source supplied by the caller (e.g. the service's own HTTP client).
///
/// `read(from, to, until)` requests the half-open byte range `[from, to)` (length `to - from`,
/// clamped to EOF by the source) and must abort if `Instant::now() >= until`.
pub trait Bytes: Sync {
    fn read(&self, from: u64, to: u64, until: Instant) -> Result<Part, ReadError>;
}

/// Container format detected from the media file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerKind {
    Matroska,
    Mp4,
}

impl fmt::Display for ContainerKind {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Matroska => out.write_str("Matroska"),
            Self::Mp4 => out.write_str("MP4"),
        }
    }
}

/// How the reference subtitle ruler was obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RulerSource {
    /// Extracted completely from Matroska `Cues` index (zero media clusters read).
    MatroskaIndex,
    /// Extracted from sparse Matroska media windows.
    MatroskaWindows,
    /// Extracted completely from MP4 `moov` sample tables (zero media windows read).
    Mp4SampleTable,
    /// Supplied directly by the caller in memory.
    Provided,
}

impl fmt::Display for RulerSource {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MatroskaIndex => out.write_str("mkv-index"),
            Self::MatroskaWindows => out.write_str("mkv-windows"),
            Self::Mp4SampleTable => out.write_str("mp4-tables"),
            Self::Provided => out.write_str("provided"),
        }
    }
}

/// I/O statistics captured while building a [`Ruler`] or running [`crate::align`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReadStats {
    pub bytes_read: u64,
    pub requests: usize,
    pub windows_read: usize,
    pub elapsed_ms: u64,
}

/// Outcome status of an alignment attempt.
#[derive(Debug, Clone, PartialEq)]
pub enum AlignStatus {
    /// A confident non-trivial correction was found and returned in `pieces`.
    Applied,
    /// The subtitle was already within the tolerance (default 0.2 s) and left untouched.
    AlreadyAligned { measured_shift: f64 },
    /// Confidence was below the acceptance limit; `pieces` is identity so cues stay untouched.
    Refused { reason: String },
}

/// Diagnostic details describing how alignment was performed.
#[derive(Debug, Clone, PartialEq)]
pub struct How {
    pub container: ContainerKind,
    pub source: RulerSource,
    pub track_codec: String,
    pub track_language: Option<String>,
    pub track_number: u64,
    pub windows_read: usize,
    pub requests: usize,
    pub bytes_read: u64,
    pub elapsed_ms: u64,
    pub reference_cues: usize,
    pub status: AlignStatus,
}

impl fmt::Display for How {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let lang = self.track_language.as_deref().unwrap_or("und");
        write!(
            out,
            "{} ({}) track #{} ({}, {}) | {} req, {} win, {:.2} KB, {} ms, {} ref cues | ",
            self.container,
            self.source,
            self.track_number,
            self.track_codec,
            lang,
            self.requests,
            self.windows_read,
            self.bytes_read as f64 / 1024.0,
            self.elapsed_ms,
            self.reference_cues,
        )?;
        match &self.status {
            AlignStatus::Applied => out.write_str("applied"),
            AlignStatus::AlreadyAligned { measured_shift } => {
                write!(out, "already aligned ({measured_shift:+.3}s)")
            }
            AlignStatus::Refused { reason } => write!(out, "refused: {reason}"),
        }
    }
}

/// Result of aligning external cues to a video file or reusable [`Ruler`].
#[derive(Debug, Clone, PartialEq)]
pub struct Fit {
    /// Piecewise affine timing transform sorted by `from` ascending.
    /// When refused or already aligned, this is a single identity piece.
    pub pieces: Vec<Piece>,
    /// Honest confidence score in `0.0..=1.0`.
    pub sure: f64,
    /// Explanation of the container, source, track, I/O cost, and decision.
    pub how: How,
}

impl Fit {
    /// Returns `true` if the fit represents an accepted non-trivial correction to apply.
    pub fn is_applied(&self) -> bool {
        matches!(self.how.status, AlignStatus::Applied)
    }

    /// Returns `true` if alignment succeeded (either `Applied` or `AlreadyAligned`).
    pub fn is_accepted(&self) -> bool {
        matches!(
            self.how.status,
            AlignStatus::Applied | AlignStatus::AlreadyAligned { .. }
        )
    }

    /// Returns `true` if the fit leaves timings unchanged (either already aligned or refused).
    pub fn is_identity(&self) -> bool {
        self.pieces.len() == 1 && self.pieces.first().is_some_and(Piece::is_identity)
    }
}

/// Adjustable resource, memory, and accuracy limits.
#[derive(Debug, Clone)]
pub struct AlignConfig {
    /// Maximum total bytes read from [`Bytes`] (default: 150 MiB).
    pub max_bytes: u64,
    /// Hard wall-clock deadline covering all reads and computation (default: 12 seconds).
    pub timeout: Duration,
    /// Maximum concurrent window reads: `1` (single-threaded) or `2` (default: 2).
    pub max_concurrency: usize,
    /// Maximum in-memory size of a cached [`Ruler`] in bytes (default: 4 MiB).
    pub max_ruler_bytes: usize,
    /// When `true`, only container subtitle indexes (Matroska `Cues` / MP4 `moov`) are used;
    /// Matroska files without subtitle entries in `Cues` return [`AlignError::NoIndex`] instead
    /// of reading pieces of the film.
    pub index_only: bool,
    /// Minimum `sure` threshold to accept a non-identity fit (default: 0.58).
    pub min_sure: f64,
    /// Maximum shift searched in seconds, symmetric `[-max_shift, +max_shift]` (default: 180.0).
    pub max_shift: f64,
    /// Maximum timing deviation (seconds) considered already aligned (default: 0.2).
    pub already_aligned_threshold: f64,
}

impl Default for AlignConfig {
    fn default() -> Self {
        Self {
            max_bytes: 150 * 1024 * 1024,
            timeout: Duration::from_secs(12),
            max_concurrency: 2,
            max_ruler_bytes: 4 * 1024 * 1024,
            index_only: false,
            min_sure: 0.58,
            max_shift: 180.0,
            already_aligned_threshold: 0.2,
        }
    }
}

/// Plain error reasons when alignment or ruler extraction cannot proceed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlignError {
    RangeUnsupported(String),
    HttpStatus(u16),
    ReadFailed(String),
    Timeout,
    BudgetExceeded { max_bytes: u64 },
    TruncatedFile(String),
    UnsupportedContainer(String),
    CorruptContainer(String),
    NoUsableSubtitleTrack(String),
    NoIndex(String),
    EmptyOutsideCues,
}

impl From<ReadError> for AlignError {
    fn from(err: ReadError) -> Self {
        match err {
            ReadError::RangeUnsupported(msg) => Self::RangeUnsupported(msg),
            ReadError::Timeout => Self::Timeout,
            ReadError::Truncated(msg) => Self::TruncatedFile(msg),
            ReadError::HttpStatus(code) => Self::HttpStatus(code),
            ReadError::Other(msg) => Self::ReadFailed(msg),
        }
    }
}

impl fmt::Display for AlignError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RangeUnsupported(msg) => {
                write!(out, "server does not support byte ranges: {msg}")
            }
            Self::HttpStatus(code) => write!(out, "unexpected HTTP status {code}"),
            Self::ReadFailed(msg) => write!(out, "read failed: {msg}"),
            Self::Timeout => out.write_str("timed out waiting for bytes"),
            Self::BudgetExceeded { max_bytes } => {
                write!(out, "exceeded byte budget of {max_bytes} bytes")
            }
            Self::TruncatedFile(msg) => write!(out, "file ended early: {msg}"),
            Self::UnsupportedContainer(msg) => write!(out, "unsupported container: {msg}"),
            Self::CorruptContainer(msg) => write!(out, "malformed container: {msg}"),
            Self::NoUsableSubtitleTrack(msg) => write!(out, "no usable subtitle track: {msg}"),
            Self::NoIndex(msg) => write!(out, "container has no usable seek index: {msg}"),
            Self::EmptyOutsideCues => out.write_str("outside subtitle has no cues"),
        }
    }
}

impl std::error::Error for AlignError {}

/// Time interval `[start, end]` in video seconds that was actually sampled.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowSpan {
    pub start: f64,
    pub end: f64,
}

impl WindowSpan {
    pub fn new(start: f64, end: f64) -> Self {
        Self {
            start: start.min(end),
            end: start.max(end),
        }
    }

    pub fn duration(&self) -> f64 {
        (self.end - self.start).max(0.0)
    }
}

/// One extracted subtitle track stored inside a [`Ruler`].
#[derive(Debug, Clone)]
pub struct RulerTrack {
    pub track_number: u64,
    pub codec_id: String,
    pub language: Option<String>,
    pub is_forced: bool,
    pub is_commentary: bool,
    pub is_pgs: bool,
    pub cues: Vec<Cue>,
}

impl RulerTrack {
    pub fn approx_memory_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            .saturating_add(self.codec_id.capacity())
            .saturating_add(self.language.as_ref().map_or(0, String::capacity))
            .saturating_add(self.cues.len().saturating_mul(std::mem::size_of::<Cue>()))
    }
}

/// Plain, reusable, in-memory subtitle timing ruler extracted from a video file.
///
/// Build once with [`Ruler::read`] (or [`Ruler::from_cues`]) and reuse across any number of
/// external subtitles via [`Ruler::fit`] / [`Ruler::fit_with_config`] without reading any more bytes.
#[derive(Debug, Clone)]
pub struct Ruler {
    pub(crate) container: ContainerKind,
    pub(crate) source: RulerSource,
    pub(crate) duration_secs: f64,
    pub(crate) spans: Vec<WindowSpan>,
    pub(crate) tracks: Vec<RulerTrack>,
    pub(crate) stats: ReadStats,
}

impl Ruler {
    /// Construct a complete in-memory [`Ruler`] directly from a known reference cue list.
    /// Useful for caching, testing, or when the caller already extracted a reference track.
    pub fn from_cues(
        cues: Vec<Cue>,
        duration_secs: Option<f64>,
        language: Option<String>,
        codec_id: impl Into<String>,
    ) -> Self {
        let mut clean: Vec<Cue> = cues
            .into_iter()
            .filter(|cue| {
                cue.start.is_finite()
                    && cue.end.is_finite()
                    && cue.end > cue.start
                    && cue.start >= 0.0
            })
            .collect();
        clean.sort_by(|left, right| left.start.total_cmp(&right.start));

        let span_start = clean.first().map_or(0.0, |cue| cue.start);
        let max_end = clean.last().map_or(1.0, |cue| cue.end);
        let dur = duration_secs
            .filter(|&secs| secs.is_finite() && secs > 0.0)
            .unwrap_or(max_end)
            .max(max_end);
        // If cues start far into the film (e.g. a partial truth starting at 600s),
        // only mark the actually covered range as sampled!
        let cov_start = if span_start > 300.0 {
            (span_start - 5.0).max(0.0)
        } else {
            0.0
        };

        Self {
            container: ContainerKind::Matroska,
            source: RulerSource::Provided,
            duration_secs: dur,
            spans: vec![WindowSpan::new(cov_start, dur)],
            tracks: vec![RulerTrack {
                track_number: 1,
                codec_id: codec_id.into(),
                language,
                is_forced: false,
                is_commentary: false,
                is_pgs: false,
                cues: clean,
            }],
            stats: ReadStats::default(),
        }
    }

    /// Returns `true` if this ruler covers the full film (from MKV Cues index, MP4 tables, or
    /// caller-provided cues) rather than sparse media windows.
    pub fn is_complete(&self) -> bool {
        matches!(
            self.source,
            RulerSource::MatroskaIndex | RulerSource::Mp4SampleTable | RulerSource::Provided
        )
    }

    pub fn container(&self) -> ContainerKind {
        self.container
    }

    pub fn source(&self) -> RulerSource {
        self.source
    }

    pub fn duration_secs(&self) -> f64 {
        self.duration_secs
    }

    pub fn tracks(&self) -> &[RulerTrack] {
        &self.tracks
    }

    pub fn stats(&self) -> &ReadStats {
        &self.stats
    }

    /// Approximate heap memory used by this [`Ruler`] in bytes (bounded by `AlignConfig::max_ruler_bytes`).
    pub fn approx_memory_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            .saturating_add(
                self.spans
                    .len()
                    .saturating_mul(std::mem::size_of::<WindowSpan>()),
            )
            .saturating_add(
                self.tracks
                    .iter()
                    .map(RulerTrack::approx_memory_bytes)
                    .fold(0_usize, usize::saturating_add),
            )
    }

    /// Encodes this ruler into a compact little-endian binary form (millisecond cue precision)
    /// suitable for persisting in a cache.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.approx_memory_bytes() / 2);
        out.extend_from_slice(RULER_MAGIC);
        let container_byte = match self.container {
            ContainerKind::Matroska => 0_u8,
            ContainerKind::Mp4 => 1_u8,
        };
        let source_byte = match self.source {
            RulerSource::MatroskaIndex => 0_u8,
            RulerSource::MatroskaWindows => 1_u8,
            RulerSource::Mp4SampleTable => 2_u8,
            RulerSource::Provided => 3_u8,
        };
        out.push(container_byte);
        out.push(source_byte);
        out.extend_from_slice(&self.duration_secs.to_le_bytes());

        let span_count = u16::try_from(self.spans.len()).unwrap_or(u16::MAX);
        out.extend_from_slice(&span_count.to_le_bytes());
        for span in self.spans.iter().take(usize::from(span_count)) {
            out.extend_from_slice(&secs_to_ms(span.start).to_le_bytes());
            out.extend_from_slice(&secs_to_ms(span.end).to_le_bytes());
        }

        let track_count = u16::try_from(self.tracks.len()).unwrap_or(u16::MAX);
        out.extend_from_slice(&track_count.to_le_bytes());
        for track in self.tracks.iter().take(usize::from(track_count)) {
            out.extend_from_slice(&track.track_number.to_le_bytes());
            write_short_str(&mut out, &track.codec_id);
            write_short_str(&mut out, track.language.as_deref().unwrap_or(""));
            let flags = u8::from(track.is_forced)
                | (u8::from(track.is_commentary) << 1)
                | (u8::from(track.is_pgs) << 2);
            out.push(flags);
            let cue_count = u32::try_from(track.cues.len()).unwrap_or(u32::MAX);
            out.extend_from_slice(&cue_count.to_le_bytes());
            let mut prev_start_ms = 0_u32;
            let cue_limit = usize::try_from(cue_count).unwrap_or(usize::MAX);
            for cue in track.cues.iter().take(cue_limit) {
                let start_ms = secs_to_ms(cue.start).max(prev_start_ms);
                let dur_ms = secs_to_ms(cue.end).saturating_sub(start_ms).max(1);
                write_varint(&mut out, start_ms.saturating_sub(prev_start_ms));
                write_varint(&mut out, dur_ms);
                prev_start_ms = start_ms;
            }
        }
        out
    }

    /// Restores a [`Ruler`] previously encoded with [`Ruler::to_bytes`].
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let mut cursor = ByteCursor::new(bytes);
        if cursor.take(4)? != RULER_MAGIC {
            return None;
        }
        let container = match cursor.byte()? {
            0 => ContainerKind::Matroska,
            1 => ContainerKind::Mp4,
            _ => return None,
        };
        let source = match cursor.byte()? {
            0 => RulerSource::MatroskaIndex,
            1 => RulerSource::MatroskaWindows,
            2 => RulerSource::Mp4SampleTable,
            3 => RulerSource::Provided,
            _ => return None,
        };
        let duration_secs = f64::from_le_bytes(cursor.take(8)?.try_into().ok()?);
        if !duration_secs.is_finite() || duration_secs < 0.0 || duration_secs > 100_000.0 {
            return None;
        }

        let span_count = usize::from(cursor.u16()?);
        if span_count > MAX_ENCODED_SPANS {
            return None;
        }
        let mut spans = Vec::with_capacity(span_count.min(cursor.remaining() / 8));
        for _ in 0..span_count {
            let start_ms = cursor.u32()?;
            let end_ms = cursor.u32()?;
            spans.push(WindowSpan::new(
                f64::from(start_ms) / 1000.0,
                f64::from(end_ms) / 1000.0,
            ));
        }

        let track_count = usize::from(cursor.u16()?);
        if track_count == 0 || track_count > MAX_ENCODED_TRACKS {
            return None;
        }
        let mut tracks = Vec::with_capacity(track_count.min(cursor.remaining() / 15));
        let mut total_cues = 0_usize;
        for _ in 0..track_count {
            let track_number = cursor.u64()?;
            let codec_id = cursor.short_str()?;
            let lang_raw = cursor.short_str()?;
            let language = (!lang_raw.is_empty()).then_some(lang_raw);
            let flags = cursor.byte()?;
            let cue_count = usize::try_from(cursor.u32()?).ok()?;
            total_cues = total_cues.checked_add(cue_count)?;
            if cue_count > MAX_ENCODED_CUES || total_cues > MAX_FILE_CUES {
                return None;
            }
            let mut cues = Vec::with_capacity(cue_count.min(cursor.remaining() / 2).min(4096));
            let mut cur_start_ms = 0_u32;
            for _ in 0..cue_count {
                let delta = cursor.varint()?;
                let dur = cursor.varint()?;
                cur_start_ms = cur_start_ms.checked_add(delta)?;
                let end_ms = cur_start_ms.checked_add(dur.max(1))?;
                cues.push(Cue::new(
                    f64::from(cur_start_ms) / 1000.0,
                    f64::from(end_ms) / 1000.0,
                ));
            }
            tracks.push(RulerTrack {
                track_number,
                codec_id,
                language,
                is_forced: (flags & 1) != 0,
                is_commentary: (flags & 2) != 0,
                is_pgs: (flags & 4) != 0,
                cues,
            });
        }
        if !cursor.is_empty() {
            return None;
        }
        Some(Self {
            container,
            source,
            duration_secs,
            spans,
            tracks,
            stats: ReadStats::default(),
        })
    }

    /// Enforce the configured in-memory size limit on tracks/cues (keeping highest-priority tracks first).
    pub(crate) fn enforce_memory_limit(&mut self, max_ruler_bytes: usize) {
        let cap = max_ruler_bytes.max(64 * 1024);
        let mut used = std::mem::size_of::<Self>().saturating_add(
            self.spans
                .len()
                .saturating_mul(std::mem::size_of::<WindowSpan>()),
        );
        let mut kept = Vec::with_capacity(self.tracks.len());

        for mut track in std::mem::take(&mut self.tracks) {
            let fixed = std::mem::size_of::<RulerTrack>()
                .saturating_add(track.codec_id.capacity())
                .saturating_add(track.language.as_ref().map_or(0, String::capacity));
            let base = used.saturating_add(fixed);
            if base >= cap {
                break;
            }
            let avail_for_cues = cap.saturating_sub(base);
            let max_cues = avail_for_cues / std::mem::size_of::<Cue>();
            if track.cues.len() > max_cues {
                track.cues.truncate(max_cues);
                track.cues.shrink_to_fit();
            }
            if !track.cues.is_empty() {
                used = used.saturating_add(track.approx_memory_bytes());
                kept.push(track);
            }
        }
        self.tracks = kept;
    }
}

/// Hard whole-file cap on extracted cues across all subtitle tracks (2 MiB / 16 B per `Cue`).
pub(crate) const MAX_FILE_CUES: usize = 131_072;

const RULER_MAGIC: &[u8; 4] = b"STR1";
const MAX_ENCODED_SPANS: usize = 256;
const MAX_ENCODED_TRACKS: usize = 64;
const MAX_ENCODED_CUES: usize = MAX_FILE_CUES;
const MAX_ENCODED_STR: usize = 256;

fn secs_to_ms(secs: f64) -> u32 {
    if !secs.is_finite() || secs <= 0.0 {
        return 0;
    }
    let ms = (secs * 1000.0).round();
    if ms >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "checked 0 < ms < u32::MAX above"
        )]
        #[expect(clippy::cast_sign_loss, reason = "checked secs > 0.0 above")]
        let rounded = ms as u32;
        rounded
    }
}

fn write_short_str(out: &mut Vec<u8>, text: &str) {
    let bytes = text.as_bytes();
    let len = bytes.len().min(MAX_ENCODED_STR);
    let len_u16 = u16::try_from(len).unwrap_or(0);
    out.extend_from_slice(&len_u16.to_le_bytes());
    if let Some(prefix) = bytes.get(..len) {
        out.extend_from_slice(prefix);
    }
}

fn write_varint(out: &mut Vec<u8>, mut value: u32) {
    loop {
        let mut byte = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

struct ByteCursor<'src> {
    bytes: &'src [u8],
    pos: usize,
}

impl<'src> ByteCursor<'src> {
    const fn new(bytes: &'src [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    const fn is_empty(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    const fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn take(&mut self, len: usize) -> Option<&'src [u8]> {
        let end = self.pos.checked_add(len)?;
        let slice = self.bytes.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn byte(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn short_str(&mut self) -> Option<String> {
        let len = usize::from(self.u16()?);
        if len > MAX_ENCODED_STR {
            return None;
        }
        let raw = self.take(len)?;
        std::str::from_utf8(raw).ok().map(str::to_owned)
    }

    fn varint(&mut self) -> Option<u32> {
        let mut value = 0_u32;
        let mut shift = 0_u32;
        for _ in 0..5 {
            let byte = self.byte()?;
            let low = u32::from(byte & 0x7F);
            if shift == 28 && low > 0x0F {
                return None;
            }
            value |= low << shift;
            if (byte & 0x80) == 0 {
                return Some(value);
            }
            shift += 7;
        }
        None
    }
}

/// Internal subtitle track metadata extracted from MKV or MP4 headers.
#[derive(Debug, Clone)]
pub(crate) struct SubtitleTrackInfo {
    pub track_number: u64,
    pub codec_id: String,
    pub language: Option<String>,
    pub is_forced: bool,
    pub is_default: bool,
    pub is_commentary: bool,
    pub is_pgs: bool,
    pub default_duration_secs: Option<f64>,
}

impl SubtitleTrackInfo {
    /// Priority key for ordering tracks (lower is better).
    pub(crate) fn rank_key(&self) -> (u8, u8, u8, u64) {
        let bad_kind = if self.is_commentary {
            3
        } else if self.is_forced {
            2
        } else {
            0
        };
        let codec_rank = u8::from(self.is_pgs);
        let default_rank = u8::from(!self.is_default);
        (bad_kind, codec_rank, default_rank, self.track_number)
    }
}

pub(crate) fn name_looks_forced(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("forced") || lower.contains("signs") || lower.contains("songs only")
}

pub(crate) fn name_looks_commentary(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("commentary")
        || lower.contains("director")
        || lower.contains("audio description")
}
