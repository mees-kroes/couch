#![forbid(unsafe_code)]

//! Read the key-picture index of a Matroska or MP4 film over byte ranges
//! and wrap any single key picture as a tiny standalone Matroska file.

mod matroska;
mod mp4;
mod wrap;

use std::fmt;
use std::sync::atomic::AtomicU64;

pub(crate) const INITIAL_READ_BYTES: u64 = 256 * 1024;
pub(crate) const MAX_POINTS: usize = 200_000;
pub(crate) const MAX_PICTURE_BYTES: u64 = 8 * 1024 * 1024;
pub(crate) const MAX_TRACK_ENTRY_BYTES: u64 = 512 * 1024;
/// More than this is not asked for at once, so that a long index is never in memory twice.
pub(crate) const PIECE_BYTES: u64 = 8 * 1024 * 1024;
/// No picture that `KeyPictures::one` wraps is bigger than this.
pub const WRAPPED_BYTES_MAX: usize = 9 * 1024 * 1024;
pub(crate) const NO_REL_POS: u32 = u32::MAX;

/// Byte ranges of one file, wherever it stands.
pub trait Ranges {
    /// Bytes `from..from + len`. Fewer only where the file ends, none past its end.
    fn read(&self, from: u64, len: u64) -> Result<Vec<u8>, Problem>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    NoIndex,
    NotSupported,
    Broken,
    Unread,
}

impl fmt::Display for Problem {
    fn fmt(&self, fmt: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt.write_str(match self {
            Self::NoIndex => "no key-picture index",
            Self::NotSupported => "unsupported container, codec or colour format",
            Self::Broken => "invalid structure or limit exceeded",
            Self::Unread => "range reader failed",
        })
    }
}

impl std::error::Error for Problem {}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Point {
    pub(crate) at_ms: u64,
    /// MP4 sample offset, or Matroska Cluster offset.
    pub(crate) pos: u64,
    /// MP4 sample size, or Matroska `CueRelativePosition` (`NO_REL_POS` when absent).
    pub(crate) extra: u32,
}

#[derive(Debug)]
pub(crate) enum Kind {
    Mp4,
    Matroska {
        timestamp_scale_ns: u64,
        guess_bytes: AtomicU64,
    },
}

#[derive(Debug)]
pub struct KeyPictures {
    pub(crate) points: Vec<Point>,
    pub(crate) track_entry: Vec<u8>,
    pub(crate) track_number: u64,
    pub(crate) kind: Kind,
}

#[derive(Debug)]
pub struct OnePicture {
    pub at_ms: u64,
    pub file: Vec<u8>,
    pub picture_bytes: u64,
}

impl KeyPictures {
    pub fn read(source: &impl Ranges) -> Result<Self, Problem> {
        let initial = read_checked(source, 0, INITIAL_READ_BYTES)?;
        if initial.is_empty() {
            return Err(Problem::NoIndex);
        }
        let mut index = if matroska::is_ebml(&initial) {
            matroska::read_index(source, &initial)?
        } else if mp4::is_mp4(&initial) {
            mp4::read_index(source, &initial)?
        } else {
            return Err(Problem::NotSupported);
        };
        if index.points.is_empty() {
            return Err(Problem::NoIndex);
        }
        index.points.shrink_to_fit();
        Ok(index)
    }

    pub fn len(&self) -> usize {
        self.points.len()
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    /// Which key picture lies nearest to that time. The earlier one when two are equally near.
    pub fn nearest(&self, at_ms: u64) -> usize {
        let mut idx = self.points.partition_point(|point| point.at_ms < at_ms);
        if idx == 0 {
            return 0;
        }
        if idx >= self.points.len() {
            idx = self.points.len().saturating_sub(1);
        } else if let (Some(left), Some(right)) = (self.points.get(idx - 1), self.points.get(idx))
            && at_ms.saturating_sub(left.at_ms) <= right.at_ms.saturating_sub(at_ms)
        {
            idx -= 1;
        }
        while idx > 0
            && let (Some(prev), Some(curr)) = (self.points.get(idx - 1), self.points.get(idx))
            && prev.at_ms == curr.at_ms
        {
            idx -= 1;
        }
        idx
    }

    pub fn at_ms(&self, index: usize) -> Option<u64> {
        self.points.get(index).map(|point| point.at_ms)
    }

    /// Fetches that key picture and wraps it.
    pub fn one(&self, source: &impl Ranges, index: usize) -> Result<OnePicture, Problem> {
        let point = *self.points.get(index).ok_or(Problem::Broken)?;
        let coded = match &self.kind {
            Kind::Mp4 => mp4::fetch_picture(source, point)?,
            Kind::Matroska {
                timestamp_scale_ns,
                guess_bytes,
            } => matroska::fetch_picture(
                source,
                point,
                self.track_number,
                *timestamp_scale_ns,
                guess_bytes,
            )?,
        };
        let picture_bytes = to_u64(coded.len())?;
        if picture_bytes == 0 || picture_bytes > MAX_PICTURE_BYTES {
            return Err(Problem::Broken);
        }
        let file = wrap::wrap_picture(&self.track_entry, self.track_number, &coded)?;
        Ok(OnePicture {
            at_ms: point.at_ms,
            file,
            picture_bytes,
        })
    }
}

pub(crate) fn to_u64(val: usize) -> Result<u64, Problem> {
    u64::try_from(val).map_err(|_| Problem::Broken)
}

pub(crate) fn to_usize(val: u64) -> Result<usize, Problem> {
    usize::try_from(val).map_err(|_| Problem::Broken)
}

pub(crate) fn add_u64(lhs: u64, rhs: u64) -> Result<u64, Problem> {
    lhs.checked_add(rhs).ok_or(Problem::Broken)
}

pub(crate) fn add_usize(lhs: usize, rhs: usize) -> Result<usize, Problem> {
    lhs.checked_add(rhs).ok_or(Problem::Broken)
}

pub(crate) fn mul_usize(lhs: usize, rhs: usize) -> Result<usize, Problem> {
    lhs.checked_mul(rhs).ok_or(Problem::Broken)
}

pub(crate) fn read_checked(source: &impl Ranges, from: u64, len: u64) -> Result<Vec<u8>, Problem> {
    if len == 0 {
        return Ok(Vec::new());
    }
    let _end = add_u64(from, len)?;
    let data = source.read(from, len)?;
    if to_u64(data.len())? > len {
        return Err(Problem::Broken);
    }
    Ok(data)
}

pub(crate) fn finish_range(
    source: &impl Ranges,
    abs_off: u64,
    first: &[u8],
    hdr_len: usize,
    body_len: usize,
    missing_err: Problem,
) -> Result<Vec<u8>, Problem> {
    let total = hdr_len.checked_add(body_len).ok_or(Problem::Broken)?;
    if let Some(body) = first.get(hdr_len..total) {
        return Ok(body.to_vec());
    }
    let mut out = Vec::with_capacity(body_len);
    out.extend_from_slice(first.get(hdr_len..).ok_or(Problem::Broken)?);
    let mut next = add_u64(abs_off, to_u64(first.len())?)?;
    while let Some(missing) = body_len.checked_sub(out.len()).filter(|&left| left > 0) {
        let want = to_u64(missing)?.min(PIECE_BYTES);
        let piece = read_checked(source, next, want)?;
        let got = to_u64(piece.len())?;
        out.extend_from_slice(&piece);
        next = add_u64(next, got)?;
        if got < want {
            return Err(missing_err);
        }
    }
    Ok(out)
}

pub(crate) fn is_dv_profile_5(config: &[u8]) -> bool {
    // DOVIDecoderConfigurationRecord puts dv_profile in the upper seven bits of byte 2.
    config.get(2).is_some_and(|&byte| (byte >> 1) == 5)
}
