use std::collections::{BTreeMap, HashMap};

use crate::reader::BudgetReader;
use crate::types::{
    AlignError, Bytes, Cue, MAX_FILE_CUES, RulerTrack, SubtitleTrackInfo, WindowSpan,
    name_looks_commentary, name_looks_forced,
};

// Standard Matroska / EBML element IDs.
const ID_EBML: u32 = 0x1A45_DFA3;
const ID_SEGMENT: u32 = 0x1853_8067;
const ID_SEEK_HEAD: u32 = 0x114D_9B74;
const ID_SEEK: u32 = 0x4DBB;
const ID_SEEK_ID: u32 = 0x53AB;
const ID_SEEK_POSITION: u32 = 0x53AC;
const ID_INFO: u32 = 0x1549_A966;
const ID_TIMESTAMP_SCALE: u32 = 0x002A_D7B1;
const ID_DURATION: u32 = 0x4489;
const ID_TRACKS: u32 = 0x1654_AE6B;
const ID_TRACK_ENTRY: u32 = 0xAE;
const ID_TRACK_NUMBER: u32 = 0xD7;
const ID_TRACK_TYPE: u32 = 0x83;
const ID_FLAG_DEFAULT: u32 = 0x88;
const ID_FLAG_FORCED: u32 = 0x55AA;
const ID_FLAG_COMMENTARY: u32 = 0x55AF;
const ID_DEFAULT_DURATION: u32 = 0x0023_E383;
const ID_NAME: u32 = 0x536E;
const ID_LANGUAGE: u32 = 0x0022_B59C;
const ID_LANGUAGE_BCP47: u32 = 0x0022_B59D;
const ID_CODEC_ID: u32 = 0x86;
const ID_CUES: u32 = 0x1C53_BB6B;
const ID_CUE_POINT: u32 = 0xBB;
const ID_CUE_TIME: u32 = 0xB3;
const ID_CUE_TRACK_POSITIONS: u32 = 0xB7;
const ID_CUE_TRACK: u32 = 0xF7;
const ID_CUE_CLUSTER_POSITION: u32 = 0xF1;
const ID_CUE_DURATION: u32 = 0xB2;
const ID_CLUSTER: u32 = 0x1F43_B675;
const ID_CLUSTER_TIMESTAMP: u32 = 0xE7;
const ID_BLOCK_GROUP: u32 = 0xA0;
const ID_BLOCK: u32 = 0xA1;
const ID_BLOCK_DURATION: u32 = 0x9B;
const ID_SIMPLE_BLOCK: u32 = 0xA3;

// Hostile-input safety limits.
const MAX_TOP_LEVEL_STEPS: usize = 2048;
const MAX_SEEK_ENTRIES: usize = 128;
const MAX_TRACKS: usize = 256;
const MAX_INFO_BYTES: u64 = 2 * 1024 * 1024;
const MAX_TRACKS_BYTES: u64 = 8 * 1024 * 1024;
const MAX_CUES_BYTES: u64 = 12 * 1024 * 1024;
const MAX_SEEKHEAD_BYTES: u64 = 512 * 1024;
const MAX_CLUSTERS_PER_WINDOW: usize = 10_000;
const MAX_BLOCKS_PER_WINDOW: usize = 100_000;
/// Single-request tail fetch cap when `total_size` is known (1.5 MiB covers all typical Cues in 1 read).
const SINGLE_FETCH_TAIL_LIMIT: u64 = 1536 * 1024;

/// Check whether initial bytes begin with an EBML header.
pub(crate) fn is_ebml(data: &[u8]) -> bool {
    data.get(0..4) == Some(&[0x1A, 0x45, 0xDF, 0xA3])
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct CuePoint {
    pub time_secs: f64,
    pub cluster_pos: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct MkvIndex {
    pub timestamp_scale_ns: u64,
    pub duration_secs: Option<f64>,
    pub tracks: Vec<SubtitleTrackInfo>,
    /// Cluster seek points (video / general index for sparse window fallback).
    pub cues: Vec<CuePoint>,
    /// Subtitle cue timings extracted directly from `Cues` (`CueTime`, `CueTrack`, `CueDuration`).
    pub index_subtitles: HashMap<u64, Vec<Cue>>,
    pub total_file_size: Option<u64>,
}

impl MkvIndex {
    /// If `Cues` already lists a complete subtitle track (enough lines, spread over the film),
    /// return all complete full tracks so the caller needs to read nothing of the movie body.
    pub(crate) fn complete_index_tracks(&self) -> Option<Vec<RulerTrack>> {
        let dur = self.duration_secs.unwrap_or(0.0);
        // Minimum cue count scales gently with duration (15 for short films, up to 60 for features)
        // so forced tracks (5..15 lines) in a 2-hour movie are never mistaken for a full ruler.
        let min_full_cues = if dur > 1800.0 {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "bounded by clamp(30.0, 60.0)"
            )]
            let scaled = (dur / 90.0).clamp(30.0, 60.0) as usize;
            scaled
        } else {
            15
        };
        let min_spread = if dur > 10.0 { 0.40 * dur } else { 0.0 };

        let is_complete_cues = |cues: &[Cue]| -> bool {
            if cues.len() < min_full_cues {
                return false;
            }
            let first = cues.first().map_or(0.0, |cue| cue.start);
            let last = cues.last().map_or(0.0, |cue| cue.start);
            (last - first) >= min_spread
        };

        let mut full_normal: Vec<RulerTrack> = Vec::new();
        let mut fallback_other: Vec<RulerTrack> = Vec::new();

        for track in &self.tracks {
            let Some(cues) = self.index_subtitles.get(&track.track_number) else {
                continue;
            };
            if !is_complete_cues(cues) {
                continue;
            }
            let ruler_track = RulerTrack {
                track_number: track.track_number,
                codec_id: track.codec_id.clone(),
                language: track.language.clone(),
                is_forced: track.is_forced,
                is_commentary: track.is_commentary,
                is_pgs: track.is_pgs,
                cues: cues.clone(),
            };
            if !track.is_forced && !track.is_commentary {
                full_normal.push(ruler_track);
            } else {
                fallback_other.push(ruler_track);
            }
        }

        if !full_normal.is_empty() {
            return Some(full_normal);
        }

        // Only if the file has NO other non-commentary/non-forced tracks at all (e.g. a file
        // whose sole subtitle track is a commentary track indexed in Cues), return it so alignment
        // can honestly evaluate & refuse without downloading film windows.
        let has_unindexed_normal = self
            .tracks
            .iter()
            .any(|track| !track.is_forced && !track.is_commentary);
        if !has_unindexed_normal && !fallback_other.is_empty() {
            return Some(fallback_other);
        }

        None
    }
}

#[derive(Debug, Clone)]
struct RawSubBlock {
    timestamp_secs: f64,
    duration_secs: Option<f64>,
    payload_len: usize,
    pgs_pcs_objects: Option<u8>,
}

#[derive(Debug, Clone)]
pub(crate) struct WindowExtract {
    pub span: WindowSpan,
    pub track_cues: HashMap<u64, Vec<Cue>>,
}

type VintSize = (Option<u64>, usize);
type ElementHeader = (u32, Option<u64>, usize);
type RawSubEntry = (f64, Option<f64>);
type MergedExtracts = (Vec<WindowSpan>, BTreeMap<u64, Vec<Cue>>);

/// Read an EBML element ID (preserving marker bit, 1..=4 bytes).
fn read_vint_id(buf: &[u8], pos: usize) -> Option<(u32, usize)> {
    let first = *buf.get(pos)?;
    if first == 0 {
        return None;
    }
    let zeros = first.leading_zeros() as usize;
    let len = zeros + 1;
    let slice = buf.get(pos..pos.checked_add(len)?)?;
    if len > 4 {
        return None;
    }
    let mut val = 0_u32;
    for &byte in slice {
        val = (val << 8) | u32::from(byte);
    }
    Some((val, len))
}

/// Read an EBML VINT size (stripping marker bit, 1..=8 bytes).
/// Returns `Some((None, len))` when the size is "unknown" (all payload bits 1).
fn read_vint_size(buf: &[u8], pos: usize) -> Option<VintSize> {
    let first = *buf.get(pos)?;
    if first == 0 {
        return None;
    }
    let zeros = first.leading_zeros() as usize;
    let len = zeros + 1;
    let slice = buf.get(pos..pos.checked_add(len)?)?;
    if len > 8 {
        return None;
    }
    let mask = if len == 8 {
        0_u8
    } else {
        (1_u8 << (7 - zeros)) - 1
    };
    let mut val = u64::from(first & mask);
    let mut all_ones = u64::from(mask);
    for &byte in slice.get(1..).unwrap_or(&[]) {
        val = (val << 8) | u64::from(byte);
        all_ones = (all_ones << 8) | 0xFF;
    }
    if val == all_ones {
        Some((None, len))
    } else {
        Some((Some(val), len))
    }
}

/// Read an unsigned integer VINT (used for `TrackNumber` inside Block/SimpleBlock).
fn read_vint_uint(buf: &[u8], pos: usize) -> Option<(u64, usize)> {
    let (opt, len) = read_vint_size(buf, pos)?;
    Some((opt?, len))
}

fn read_element_header(buf: &[u8], pos: usize) -> Option<ElementHeader> {
    let (id, id_len) = read_vint_id(buf, pos)?;
    let (size, sz_len) = read_vint_size(buf, pos.checked_add(id_len)?)?;
    Some((id, size, id_len + sz_len))
}

fn read_uint_be(data: &[u8]) -> Option<u64> {
    if data.is_empty() || data.len() > 8 {
        return None;
    }
    let mut val = 0_u64;
    for &byte in data {
        val = (val << 8) | u64::from(byte);
    }
    Some(val)
}

fn read_float_be(data: &[u8]) -> Option<f64> {
    match data.len() {
        4 => {
            let arr: [u8; 4] = data.try_into().ok()?;
            let val = f64::from(f32::from_be_bytes(arr));
            val.is_finite().then_some(val)
        }
        8 => {
            let arr: [u8; 8] = data.try_into().ok()?;
            let val = f64::from_be_bytes(arr);
            val.is_finite().then_some(val)
        }
        _ => None,
    }
}

/// Parse Matroska metadata (`Info`, `Tracks`, `Cues`) using minimal blocking range reads.
pub(crate) fn parse_mkv_index<Source: Bytes + ?Sized>(
    reader: &BudgetReader<'_, Source>,
    initial_buf: &[u8],
) -> Result<MkvIndex, AlignError> {
    let (ebml_id, ebml_size, ebml_hdr_len) = read_element_header(initial_buf, 0)
        .ok_or_else(|| AlignError::CorruptContainer("invalid EBML header".into()))?;
    if ebml_id != ID_EBML {
        return Err(AlignError::UnsupportedContainer("not an EBML file".into()));
    }
    let ebml_size = ebml_size
        .ok_or_else(|| AlignError::CorruptContainer("EBML header has unknown size".into()))?;
    let seg_offset = (ebml_hdr_len as u64)
        .checked_add(ebml_size)
        .ok_or_else(|| AlignError::CorruptContainer("EBML header size overflow".into()))?;

    let seg_pos = usize::try_from(seg_offset)
        .map_err(|_| AlignError::CorruptContainer("Segment offset too large".into()))?;
    let (seg_id, _seg_size, seg_hdr_len) = read_element_header(initial_buf, seg_pos)
        .ok_or_else(|| AlignError::CorruptContainer("missing Matroska Segment header".into()))?;
    if seg_id != ID_SEGMENT {
        return Err(AlignError::CorruptContainer(
            "expected Matroska Segment element".into(),
        ));
    }
    let segment_data_offset = seg_offset
        .checked_add(seg_hdr_len as u64)
        .ok_or_else(|| AlignError::CorruptContainer("Segment data offset overflow".into()))?;

    // Scan top-level elements already present inside `initial_buf`.
    let mut seek_positions: HashMap<u32, Vec<u64>> = HashMap::new();
    let mut timestamp_scale_ns: u64 = 1_000_000;
    let mut raw_duration: Option<f64> = None;
    let mut have_info = false;
    let mut tracks: Vec<SubtitleTrackInfo> = Vec::new();
    let mut have_tracks = false;
    let mut cues_raw_inline: Option<&[u8]> = None;

    let mut pos = seg_pos + seg_hdr_len;
    let mut steps = 0_usize;
    while pos < initial_buf.len() && steps < MAX_TOP_LEVEL_STEPS {
        steps += 1;
        let Some((id, size_opt, hdr_len)) = read_element_header(initial_buf, pos) else {
            break;
        };
        let data_start = pos + hdr_len;

        if id == ID_CLUSTER {
            break;
        }
        let Some(size) = size_opt else {
            break;
        };
        let elem_end_u64 = (data_start as u64).saturating_add(size);

        if let Ok(elem_end) = usize::try_from(elem_end_u64)
            && let Some(elem_data) = initial_buf.get(data_start..elem_end)
        {
            match id {
                ID_SEEK_HEAD => parse_seek_head(elem_data, &mut seek_positions),
                ID_INFO => {
                    parse_info(elem_data, &mut timestamp_scale_ns, &mut raw_duration);
                    have_info = true;
                }
                ID_TRACKS => {
                    parse_tracks(elem_data, &mut tracks);
                    have_tracks = true;
                }
                ID_CUES => {
                    cues_raw_inline = Some(elem_data);
                }
                _ => {}
            }
            pos = elem_end;
        } else {
            let rel_pos = (pos as u64).saturating_sub(segment_data_offset);
            if matches!(id, ID_SEEK_HEAD | ID_INFO | ID_TRACKS | ID_CUES) {
                seek_positions.entry(id).or_default().push(rel_pos);
            }
            break;
        }
    }

    // Follow secondary SeekHead if present and we're missing Info, Tracks, or Cues.
    if (!have_info || !have_tracks || cues_raw_inline.is_none())
        && let Some(sh_positions) = seek_positions.get(&ID_SEEK_HEAD).cloned()
    {
        for rel_pos in sh_positions.into_iter().take(2) {
            let Some(abs) = segment_data_offset.checked_add(rel_pos) else {
                continue;
            };
            if abs < initial_buf.len() as u64 {
                continue;
            }
            if let Ok(elem_data) = fetch_element(reader, abs, ID_SEEK_HEAD, MAX_SEEKHEAD_BYTES) {
                parse_seek_head(&elem_data, &mut seek_positions);
            }
        }
    }

    // Fetch Info if not yet parsed.
    if !have_info
        && let Some(&rel_pos) = seek_positions.get(&ID_INFO).and_then(|list| list.first())
        && let Some(abs) = segment_data_offset.checked_add(rel_pos)
        && let Ok(elem_data) = fetch_element(reader, abs, ID_INFO, MAX_INFO_BYTES)
    {
        parse_info(&elem_data, &mut timestamp_scale_ns, &mut raw_duration);
    }

    // Fetch Tracks if not yet parsed.
    if !have_tracks
        && let Some(&rel_pos) = seek_positions.get(&ID_TRACKS).and_then(|list| list.first())
    {
        let abs = segment_data_offset
            .checked_add(rel_pos)
            .ok_or_else(|| AlignError::CorruptContainer("Tracks seek offset overflow".into()))?;
        let elem_data = fetch_element(reader, abs, ID_TRACKS, MAX_TRACKS_BYTES)?;
        parse_tracks(&elem_data, &mut tracks);
    }

    if tracks.is_empty() {
        return Err(AlignError::NoUsableSubtitleTrack(
            "Matroska file contains no supported subtitle tracks (S_TEXT/UTF8, S_TEXT/ASS, S_HDMV/PGS)"
                .into(),
        ));
    }

    tracks.sort_by_key(SubtitleTrackInfo::rank_key);

    // Fetch Cues (inline, via SeekHead, or tail probe).
    let cues_owned: Option<Vec<u8>> = if cues_raw_inline.is_some() {
        None
    } else if let Some(&rel_pos) = seek_positions.get(&ID_CUES).and_then(|list| list.first()) {
        let abs = segment_data_offset
            .checked_add(rel_pos)
            .ok_or_else(|| AlignError::CorruptContainer("Cues seek offset overflow".into()))?;
        Some(fetch_element(reader, abs, ID_CUES, MAX_CUES_BYTES)?)
    } else if let Some(total_size) = reader.total_size() {
        let probe_len = (512 * 1024_u64).min(total_size);
        let probe_start = total_size.saturating_sub(probe_len);
        if let Ok(part) = reader.read_range(probe_start, probe_len)
            && let Some(rel) = find_bytes(&part.bytes, &[0x1C, 0x53, 0xBB, 0x6B])
            && let Some(cues_abs) = probe_start.checked_add(rel as u64)
        {
            if let Some((_, Some(size), hdr_len)) = read_element_header(&part.bytes, rel) {
                let body_start = rel.saturating_add(hdr_len);
                if size <= MAX_CUES_BYTES
                    && let Ok(size_usize) = usize::try_from(size)
                    && let Some(slice) = part
                        .bytes
                        .get(body_start..body_start.saturating_add(size_usize))
                {
                    Some(slice.to_vec())
                } else if size <= MAX_CUES_BYTES {
                    fetch_element(reader, cues_abs, ID_CUES, MAX_CUES_BYTES).ok()
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    let mut cues: Vec<CuePoint> = Vec::new();
    let mut index_subtitles: HashMap<u64, Vec<Cue>> = HashMap::new();

    if let Some(cues_slice) = cues_raw_inline.or(cues_owned.as_deref()) {
        parse_cues_full(
            cues_slice,
            segment_data_offset,
            timestamp_scale_ns,
            &tracks,
            &mut cues,
            &mut index_subtitles,
        )?;
    }

    cues.sort_by(|left, right| left.time_secs.total_cmp(&right.time_secs));
    cues.dedup_by(|left, right| {
        (left.time_secs - right.time_secs).abs() < 1e-4 && left.cluster_pos == right.cluster_pos
    });

    let max_sub_end = index_subtitles
        .values()
        .filter_map(|list| list.last().map(|cue| cue.end))
        .fold(0.0_f64, f64::max);
    let duration_secs = raw_duration
        .map(|dur| dur * (timestamp_scale_ns as f64) / 1e9)
        .filter(|&dur| dur.is_finite() && dur > 0.0)
        .or_else(|| {
            let cue_max = cues.last().map_or(0.0, |cue| cue.time_secs + 5.0);
            let max_dur = cue_max.max(max_sub_end);
            (max_dur > 0.0).then_some(max_dur)
        });

    if cues.is_empty() && index_subtitles.is_empty() {
        return Err(AlignError::NoIndex(
            "Matroska file has no Cues index".into(),
        ));
    }

    Ok(MkvIndex {
        timestamp_scale_ns,
        duration_secs,
        tracks,
        cues,
        index_subtitles,
        total_file_size: reader.total_size(),
    })
}

/// Fetch a single Matroska element at `abs_offset`, verifying its expected ID and bounding size.
/// When `total_size` is known and the element sits near EOF (within 1.5 MiB), reads it in ONE request!
fn fetch_element<Source: Bytes + ?Sized>(
    reader: &BudgetReader<'_, Source>,
    abs_offset: u64,
    expected_id: u32,
    max_bytes: u64,
) -> Result<Vec<u8>, AlignError> {
    let first_len = if let Some(total) = reader.total_size()
        && abs_offset < total
        && total - abs_offset <= SINGLE_FETCH_TAIL_LIMIT
    {
        (total - abs_offset).min(max_bytes.saturating_add(16))
    } else {
        65_536_u64.min(max_bytes.saturating_add(16))
    };

    let first = reader.read_range(abs_offset, first_len)?;
    let (id, size_opt, hdr_len) = read_element_header(&first.bytes, 0).ok_or_else(|| {
        AlignError::CorruptContainer("invalid element header at seek target".into())
    })?;
    if id != expected_id {
        return Err(AlignError::CorruptContainer(format!(
            "seek target ID mismatch: expected 0x{expected_id:X}, got 0x{id:X}"
        )));
    }
    let size = size_opt
        .ok_or_else(|| AlignError::CorruptContainer("seek target has unknown size".into()))?;
    if size > max_bytes {
        return Err(AlignError::CorruptContainer(format!(
            "element 0x{expected_id:X} size {size} exceeds safety limit {max_bytes}"
        )));
    }
    let size_usize = usize::try_from(size)
        .map_err(|_| AlignError::CorruptContainer("element size overflow".into()))?;
    let total_needed = (hdr_len as u64)
        .checked_add(size)
        .ok_or_else(|| AlignError::CorruptContainer("element length overflow".into()))?;
    if let Ok(total_usize) = usize::try_from(total_needed)
        && let Some(slice) = first.bytes.get(hdr_len..total_usize)
    {
        return Ok(slice.to_vec());
    }

    let first_len_u64 = first.bytes.len() as u64;
    let remaining = total_needed
        .checked_sub(first_len_u64)
        .ok_or_else(|| AlignError::CorruptContainer("element length underflow".into()))?;
    let next_offset = abs_offset
        .checked_add(first_len_u64)
        .ok_or_else(|| AlignError::CorruptContainer("element offset overflow".into()))?;
    let rest = reader.read_range(next_offset, remaining)?;
    let first_tail = first.bytes.get(hdr_len..).unwrap_or(&[]);
    let actual_total = first_tail.len().saturating_add(rest.bytes.len());
    if (actual_total as u64) < size {
        return Err(AlignError::TruncatedFile(format!(
            "truncated element 0x{expected_id:X}"
        )));
    }
    let mut out = Vec::with_capacity(size_usize);
    let take_first = first_tail.len().min(size_usize);
    if let Some(prefix) = first_tail.get(..take_first) {
        out.extend_from_slice(prefix);
    }
    let need_rest = size_usize.saturating_sub(out.len());
    if let Some(suffix) = rest.bytes.get(..need_rest) {
        out.extend_from_slice(suffix);
    }
    Ok(out)
}

fn elem_bounds(pos: usize, hdr_len: usize, size: u64, limit: usize) -> Option<(usize, usize)> {
    let body_start = pos.checked_add(hdr_len)?;
    let size_usize = usize::try_from(size).ok()?;
    let end = body_start.checked_add(size_usize)?;
    (end <= limit).then_some((body_start, end))
}

fn parse_seek_head(data: &[u8], out: &mut HashMap<u32, Vec<u64>>) {
    let mut pos = 0_usize;
    let mut count = 0_usize;
    while pos < data.len() && count < MAX_SEEK_ENTRIES {
        let Some((id, Some(size), hdr_len)) = read_element_header(data, pos) else {
            break;
        };
        let Some((body_start, end)) = elem_bounds(pos, hdr_len, size, data.len()) else {
            break;
        };
        if id == ID_SEEK {
            count += 1;
            let mut seek_id: Option<u32> = None;
            let mut seek_pos: Option<u64> = None;
            let mut sub = body_start;
            while sub < end {
                let Some((sid, Some(ssize), shdr)) = read_element_header(data, sub) else {
                    break;
                };
                let Some((sstart, send)) = elem_bounds(sub, shdr, ssize, end) else {
                    break;
                };
                let Some(sdata) = data.get(sstart..send) else {
                    break;
                };
                match sid {
                    ID_SEEK_ID => {
                        if let Some(val) = read_uint_be(sdata)
                            && let Ok(val32) = u32::try_from(val)
                        {
                            seek_id = Some(val32);
                        }
                    }
                    ID_SEEK_POSITION => {
                        seek_pos = read_uint_be(sdata);
                    }
                    _ => {}
                }
                sub = send;
            }
            if let (Some(key), Some(offset)) = (seek_id, seek_pos) {
                out.entry(key).or_default().push(offset);
            }
        }
        pos = end;
    }
}

fn parse_info(data: &[u8], timestamp_scale_ns: &mut u64, raw_duration: &mut Option<f64>) {
    let mut pos = 0_usize;
    while pos < data.len() {
        let Some((id, Some(size), hdr_len)) = read_element_header(data, pos) else {
            break;
        };
        let Some((body_start, end)) = elem_bounds(pos, hdr_len, size, data.len()) else {
            break;
        };
        let Some(body) = data.get(body_start..end) else {
            break;
        };
        match id {
            ID_TIMESTAMP_SCALE => {
                if let Some(val) = read_uint_be(body)
                    && val > 0
                {
                    *timestamp_scale_ns = val;
                }
            }
            ID_DURATION => {
                *raw_duration = read_float_be(body);
            }
            _ => {}
        }
        pos = end;
    }
}

fn is_supported_mkv_codec(codec_id: &str) -> Option<bool> {
    match codec_id {
        "S_TEXT/UTF8" | "S_TEXT/ASS" | "S_TEXT/SSA" | "S_TEXT/WEBVTT" => Some(false),
        "S_HDMV/PGS" => Some(true),
        _ => None,
    }
}

fn parse_tracks(data: &[u8], out: &mut Vec<SubtitleTrackInfo>) {
    let mut pos = 0_usize;
    let mut count = 0_usize;
    while pos < data.len() && count < MAX_TRACKS {
        let Some((id, Some(size), hdr_len)) = read_element_header(data, pos) else {
            break;
        };
        let Some((body_start, end)) = elem_bounds(pos, hdr_len, size, data.len()) else {
            break;
        };
        if id == ID_TRACK_ENTRY {
            count += 1;
            if let Some(slice) = data.get(body_start..end)
                && let Some(info) = parse_track_entry(slice)
            {
                out.push(info);
            }
        }
        pos = end;
    }
}

fn parse_track_entry(data: &[u8]) -> Option<SubtitleTrackInfo> {
    let mut track_number: Option<u64> = None;
    let mut track_type: Option<u64> = None;
    let mut codec_id: Option<String> = None;
    let mut language: Option<String> = None;
    let mut language_bcp47: Option<String> = None;
    let mut name: Option<String> = None;
    let mut flag_forced = false;
    let mut flag_default = true;
    let mut flag_commentary = false;
    let mut default_duration_ns: Option<u64> = None;

    let mut pos = 0_usize;
    while pos < data.len() {
        let Some((id, Some(size), hdr_len)) = read_element_header(data, pos) else {
            break;
        };
        let Some((body_start, end)) = elem_bounds(pos, hdr_len, size, data.len()) else {
            break;
        };
        let Some(body) = data.get(body_start..end) else {
            break;
        };
        match id {
            ID_TRACK_NUMBER => track_number = read_uint_be(body),
            ID_TRACK_TYPE => track_type = read_uint_be(body),
            ID_CODEC_ID => {
                if body.len() <= 128 {
                    codec_id = Some(
                        String::from_utf8_lossy(body)
                            .trim_end_matches('\0')
                            .to_owned(),
                    );
                }
            }
            ID_LANGUAGE => {
                if body.len() <= 32 {
                    language = Some(
                        String::from_utf8_lossy(body)
                            .trim_end_matches('\0')
                            .to_owned(),
                    );
                }
            }
            ID_LANGUAGE_BCP47 => {
                if body.len() <= 64 {
                    language_bcp47 = Some(
                        String::from_utf8_lossy(body)
                            .trim_end_matches('\0')
                            .to_owned(),
                    );
                }
            }
            ID_NAME => {
                if body.len() <= 512 {
                    name = Some(
                        String::from_utf8_lossy(body)
                            .trim_end_matches('\0')
                            .to_owned(),
                    );
                }
            }
            ID_FLAG_FORCED => flag_forced = read_uint_be(body).unwrap_or(0) != 0,
            ID_FLAG_DEFAULT => flag_default = read_uint_be(body).unwrap_or(1) != 0,
            ID_FLAG_COMMENTARY => flag_commentary = read_uint_be(body).unwrap_or(0) != 0,
            ID_DEFAULT_DURATION => default_duration_ns = read_uint_be(body),
            _ => {}
        }
        pos = end;
    }

    if track_type != Some(0x11) {
        return None;
    }
    let track_number = track_number?;
    let codec_id = codec_id?;
    let is_pgs = is_supported_mkv_codec(&codec_id)?;

    let is_forced = flag_forced || name.as_deref().is_some_and(name_looks_forced);
    let is_commentary = flag_commentary || name.as_deref().is_some_and(name_looks_commentary);
    let lang = language_bcp47.or(language);

    Some(SubtitleTrackInfo {
        track_number,
        codec_id,
        language: lang,
        is_forced,
        is_default: flag_default,
        is_commentary,
        is_pgs,
        default_duration_secs: default_duration_ns.map(|nanos| (nanos as f64) / 1e9),
    })
}

fn read_cue_point_time(data: &[u8], body_start: usize, end: usize) -> Option<u64> {
    let mut sub = body_start;
    while sub < end {
        let Some((sid, Some(ssize), shdr)) = read_element_header(data, sub) else {
            break;
        };
        let Some((sstart, send)) = elem_bounds(sub, shdr, ssize, end) else {
            break;
        };
        if sid == ID_CUE_TIME {
            return data.get(sstart..send).and_then(read_uint_be);
        }
        sub = send;
    }
    None
}

struct CueTrackPos {
    track: Option<u64>,
    cluster_rel: Option<u64>,
    duration: Option<u64>,
}

fn parse_cue_track_position(data: &[u8], sstart: usize, send: usize) -> CueTrackPos {
    let mut cue_track: Option<u64> = None;
    let mut cluster_rel: Option<u64> = None;
    let mut cue_dur: Option<u64> = None;
    let mut psub = sstart;
    while psub < send {
        let Some((pid, Some(psize), phdr)) = read_element_header(data, psub) else {
            break;
        };
        let Some((pstart, pend)) = elem_bounds(psub, phdr, psize, send) else {
            break;
        };
        let Some(pbody) = data.get(pstart..pend) else {
            break;
        };
        match pid {
            ID_CUE_TRACK => cue_track = read_uint_be(pbody),
            ID_CUE_CLUSTER_POSITION => cluster_rel = read_uint_be(pbody),
            ID_CUE_DURATION => cue_dur = read_uint_be(pbody),
            _ => {}
        }
        psub = pend;
    }
    CueTrackPos {
        track: cue_track,
        cluster_rel,
        duration: cue_dur,
    }
}

/// Parse `Cues`, collecting BOTH cluster seek points (for window fallback) AND per-subtitle-track
/// `(CueTime, CueDuration)` entries (when mkvmerge indexed subtitle tracks directly in `Cues`).
///
/// Counts all emitted cues across the whole file before taking memory for any cue vector.
fn parse_cues_full(
    data: &[u8],
    segment_data_offset: u64,
    timestamp_scale_ns: u64,
    sub_tracks: &[SubtitleTrackInfo],
    out_seek_cues: &mut Vec<CuePoint>,
    out_sub_cues: &mut HashMap<u64, Vec<Cue>>,
) -> Result<(), AlignError> {
    let scale_secs = (timestamp_scale_ns as f64) / 1e9;
    let sub_map: HashMap<u64, &SubtitleTrackInfo> = sub_tracks
        .iter()
        .map(|track| (track.track_number, track))
        .collect();

    // Pass 1: count total subtitle cues and seek points without allocating cue vectors.
    let mut total_sub_cues = 0_usize;
    let mut total_seek_cues = 0_usize;
    let mut pos = 0_usize;
    while pos < data.len() {
        let Some((id, Some(size), hdr_len)) = read_element_header(data, pos) else {
            break;
        };
        let Some((body_start, end)) = elem_bounds(pos, hdr_len, size, data.len()) else {
            break;
        };
        if id == ID_CUE_POINT
            && let Some(time_ticks) = read_cue_point_time(data, body_start, end)
        {
            let time_secs = (time_ticks as f64) * scale_secs;
            if time_secs.is_finite() && time_secs >= 0.0 {
                let mut added_seek = false;
                let mut sub = body_start;
                while sub < end {
                    let Some((sid, Some(ssize), shdr)) = read_element_header(data, sub) else {
                        break;
                    };
                    let Some((sstart, send)) = elem_bounds(sub, shdr, ssize, end) else {
                        break;
                    };
                    if sid == ID_CUE_TRACK_POSITIONS {
                        let parsed = parse_cue_track_position(data, sstart, send);
                        if parsed
                            .track
                            .is_some_and(|track_num| sub_map.contains_key(&track_num))
                        {
                            total_sub_cues = total_sub_cues.saturating_add(1);
                            if total_sub_cues > MAX_FILE_CUES {
                                return Err(AlignError::CorruptContainer(format!(
                                    "Matroska subtitle cue count exceeds safety limit {MAX_FILE_CUES}"
                                )));
                            }
                        } else if !added_seek
                            && let Some(cpos) = parsed.cluster_rel
                            && segment_data_offset.checked_add(cpos).is_some()
                        {
                            total_seek_cues = total_seek_cues.saturating_add(1);
                            if total_seek_cues > MAX_FILE_CUES {
                                return Err(AlignError::CorruptContainer(format!(
                                    "Matroska seek cue count exceeds safety limit {MAX_FILE_CUES}"
                                )));
                            }
                            added_seek = true;
                        }
                    }
                    sub = send;
                }
            }
        }
        pos = end;
    }

    // Pass 2: materialize bounded cue vectors.
    let mut raw_sub_entries: HashMap<u64, Vec<RawSubEntry>> = HashMap::new();
    out_seek_cues.reserve(total_seek_cues);

    pos = 0;
    while pos < data.len() {
        let Some((id, Some(size), hdr_len)) = read_element_header(data, pos) else {
            break;
        };
        let Some((body_start, end)) = elem_bounds(pos, hdr_len, size, data.len()) else {
            break;
        };
        if id == ID_CUE_POINT
            && let Some(time_ticks) = read_cue_point_time(data, body_start, end)
        {
            let time_secs = (time_ticks as f64) * scale_secs;
            if time_secs.is_finite() && time_secs >= 0.0 {
                let mut added_seek = false;
                let mut sub = body_start;
                while sub < end {
                    let Some((sid, Some(ssize), shdr)) = read_element_header(data, sub) else {
                        break;
                    };
                    let Some((sstart, send)) = elem_bounds(sub, shdr, ssize, end) else {
                        break;
                    };
                    if sid == ID_CUE_TRACK_POSITIONS {
                        let parsed = parse_cue_track_position(data, sstart, send);
                        if let Some(track_num) = parsed.track
                            && sub_map.contains_key(&track_num)
                        {
                            let dur_secs = parsed
                                .duration
                                .map(|dur| (dur as f64) * scale_secs)
                                .filter(|&dur| dur.is_finite() && dur > 0.0);
                            raw_sub_entries
                                .entry(track_num)
                                .or_default()
                                .push((time_secs, dur_secs));
                        } else if !added_seek
                            && let Some(cpos) = parsed.cluster_rel
                            && let Some(abs) = segment_data_offset.checked_add(cpos)
                        {
                            out_seek_cues.push(CuePoint {
                                time_secs,
                                cluster_pos: abs,
                            });
                            added_seek = true;
                        }
                    }
                    sub = send;
                }
            }
        }
        pos = end;
    }

    // Convert raw per-track Cues entries into clean Cue intervals.
    for (track_num, mut entries) in raw_sub_entries {
        let Some(track) = sub_map.get(&track_num) else {
            continue;
        };
        entries.sort_by(|left, right| left.0.total_cmp(&right.0));

        let cues = if track.is_pgs && entries.iter().all(|(_, dur)| dur.is_none()) {
            pgs_index_times_to_cues(&entries)
        } else {
            text_index_entries_to_cues(&entries, track.default_duration_secs)
        };

        if !cues.is_empty() {
            out_sub_cues.insert(track_num, cues);
        }
    }
    Ok(())
}

/// Convert alternating PGS `(show, clear)` `CueTime` entries into `[start, end]` cues.
/// Guards against an isolated unpaired event by capping show->clear pairing at 12 s.
fn pgs_index_times_to_cues(entries: &[RawSubEntry]) -> Vec<Cue> {
    let mut cues = Vec::with_capacity(entries.len() / 2);
    let mut idx = 0_usize;
    while let Some(&(start, _)) = entries.get(idx) {
        if let Some(&(next_time, _)) = entries.get(idx + 1) {
            let delta = next_time - start;
            if (0.10..=12.0).contains(&delta) {
                cues.push(Cue::new(start, next_time));
                idx += 2;
                continue;
            }
            if delta < 0.10 {
                // Duplicate timestamp at same instant; skip the duplicate.
                idx += 1;
                continue;
            }
            // Gap > 12s means `start` had no paired clear entry; assign a bounded fallback duration
            // and do not flip show/clear parity for subsequent entries.
            cues.push(Cue::new(start, start + 2.5));
            idx += 1;
        } else {
            cues.push(Cue::new(start, start + 2.0));
            idx += 1;
        }
    }
    cues
}

fn text_index_entries_to_cues(entries: &[RawSubEntry], default_dur: Option<f64>) -> Vec<Cue> {
    let mut cues = Vec::with_capacity(entries.len());
    for (idx, &(start, dur_opt)) in entries.iter().enumerate() {
        let next_start = entries.get(idx + 1).map_or(start + 2.5, |entry| entry.0);
        let dur = dur_opt
            .or(default_dur)
            .unwrap_or_else(|| (next_start - start).clamp(0.3, 3.0))
            .clamp(0.15, 15.0);
        cues.push(Cue::new(start, start + dur));
    }
    cues
}

/// Plan byte ranges `[start, len)` for `num_windows` windows spread across the film.
pub(crate) fn plan_initial_windows(
    index: &MkvIndex,
    max_initial_bytes: u64,
    num_windows: usize,
) -> Vec<(u64, u64)> {
    let duration = index
        .duration_secs
        .unwrap_or_else(|| index.cues.last().map_or(0.0, |cue| cue.time_secs + 5.0));
    if duration <= 1.0 || index.cues.is_empty() || num_windows == 0 {
        return Vec::new();
    }

    let target_win_secs = if duration <= 240.0 {
        (duration / (num_windows as f64)).clamp(15.0, 45.0)
    } else if duration <= 1200.0 {
        35.0
    } else {
        30.0
    };

    let per_win_byte_cap =
        (max_initial_bytes / (num_windows as u64)).clamp(256 * 1024, 6 * 1024 * 1024);

    let start_frac = 0.06;
    let end_frac = 0.86;
    let mut ranges = Vec::with_capacity(num_windows);

    for i in 0..num_windows {
        let frac = if num_windows == 1 {
            0.5
        } else {
            start_frac + (end_frac - start_frac) * (i as f64) / ((num_windows - 1) as f64)
        };
        let center = duration * frac;
        if let Some(range) = plan_window_at(index, center, target_win_secs, per_win_byte_cap) {
            ranges.push(range);
        }
    }

    merge_overlapping_ranges(ranges)
}

/// Plan a single short window centered around `center_time_secs`.
pub(crate) fn plan_window_at(
    index: &MkvIndex,
    center_time_secs: f64,
    win_secs: f64,
    max_win_bytes: u64,
) -> Option<(u64, u64)> {
    let est_win_secs = match (index.total_file_size, index.duration_secs) {
        (Some(size), Some(dur)) if size > 0 && dur > 1.0 => {
            let bps = (size as f64) / dur;
            let cap_secs = (max_win_bytes as f64) / bps.max(1.0);
            win_secs.min(cap_secs).max(4.0)
        }
        _ => win_secs,
    };
    let start_time = (center_time_secs - 0.5 * est_win_secs).max(0.0);
    byte_range_for_time_window(index, start_time, est_win_secs, max_win_bytes)
}

fn byte_range_for_time_window(
    index: &MkvIndex,
    start_time: f64,
    win_secs: f64,
    max_win_bytes: u64,
) -> Option<(u64, u64)> {
    if index.cues.is_empty() {
        return None;
    }

    let idx = index
        .cues
        .partition_point(|cue| cue.time_secs <= start_time);
    let start_idx = idx.saturating_sub(1);
    let start_pos = index.cues.get(start_idx)?.cluster_pos;

    let end_time = start_time + win_secs;
    let end_idx = index.cues.partition_point(|cue| cue.time_secs < end_time);

    let est_end_pos = if end_idx < index.cues.len() {
        let next_idx = (end_idx + 1).min(index.cues.len() - 1);
        let pos = index.cues.get(next_idx)?.cluster_pos;
        if pos > start_pos {
            pos
        } else {
            index
                .total_file_size
                .unwrap_or_else(|| start_pos.saturating_add(max_win_bytes))
        }
    } else {
        index
            .total_file_size
            .unwrap_or_else(|| start_pos.saturating_add(max_win_bytes))
    };

    let raw_len = est_end_pos.saturating_sub(start_pos);
    let min_len = 256 * 1024_u64;
    let len = raw_len.max(min_len).min(max_win_bytes);

    let clamped_len = if let Some(total) = index.total_file_size {
        if start_pos >= total {
            return None;
        }
        len.min(total - start_pos)
    } else {
        len
    };

    if clamped_len < 64 {
        return None;
    }
    Some((start_pos, clamped_len))
}

fn merge_overlapping_ranges(mut ranges: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    if ranges.len() <= 1 {
        return ranges;
    }
    ranges.sort_by_key(|&(start, _)| start);
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
    for (start, len) in ranges {
        let end = start.saturating_add(len);
        if let Some(last) = merged.last_mut() {
            let last_end = last.0.saturating_add(last.1);
            if start <= last_end.saturating_add(16 * 1024)
                && end.saturating_sub(last.0) <= 8 * 1024 * 1024
            {
                last.1 = last_end.max(end).saturating_sub(last.0);
                continue;
            }
        }
        merged.push((start, len));
    }
    merged
}

/// Extract subtitle cues for ALL candidate subtitle tracks in a single pass over a fetched MKV byte window.
pub(crate) fn extract_window_subtitles(buf: &[u8], index: &MkvIndex) -> Option<WindowExtract> {
    let scale_secs = (index.timestamp_scale_ns as f64) / 1e9;
    let track_map: HashMap<u64, &SubtitleTrackInfo> = index
        .tracks
        .iter()
        .map(|track| (track.track_number, track))
        .collect();

    let mut raw_blocks: HashMap<u64, Vec<RawSubBlock>> = HashMap::new();
    let mut min_ts: Option<f64> = None;
    let mut max_ts: Option<f64> = None;

    let mut pos = 0_usize;
    if buf.get(0..4) != Some(&[0x1F, 0x43, 0xB6, 0x75]) {
        pos = find_bytes(buf, &[0x1F, 0x43, 0xB6, 0x75])?;
    }

    let mut clusters_seen = 0_usize;
    let mut blocks_seen = 0_usize;

    while pos < buf.len() && clusters_seen < MAX_CLUSTERS_PER_WINDOW {
        let Some((id, size_opt, hdr_len)) = read_element_header(buf, pos) else {
            break;
        };
        let Some(body_start) = pos.checked_add(hdr_len) else {
            break;
        };
        if id != ID_CLUSTER {
            let Some(size) = size_opt else {
                break;
            };
            let Ok(size_usize) = usize::try_from(size) else {
                break;
            };
            let next = body_start.saturating_add(size_usize);
            if next <= pos || next > buf.len() {
                break;
            }
            pos = next;
            continue;
        }

        clusters_seen += 1;
        let cluster_end = match size_opt.and_then(|size| usize::try_from(size).ok()) {
            Some(size_usize) => body_start.saturating_add(size_usize).min(buf.len()),
            None => buf.len(),
        };

        let mut cluster_ts_ticks: Option<u64> = None;
        let mut cpos = body_start;
        while cpos < cluster_end && blocks_seen < MAX_BLOCKS_PER_WINDOW {
            let Some((cid, csize_opt, chdr)) = read_element_header(buf, cpos) else {
                break;
            };
            if size_opt.is_none() && cid == ID_CLUSTER {
                pos = cpos;
                break;
            }
            let Some(csize) = csize_opt else {
                break;
            };
            let Some((cbody_start, cend)) = elem_bounds(cpos, chdr, csize, cluster_end) else {
                break;
            };
            let Some(cslice) = buf.get(cbody_start..cend) else {
                break;
            };

            match cid {
                ID_CLUSTER_TIMESTAMP => {
                    if let Some(ticks) = read_uint_be(cslice) {
                        cluster_ts_ticks = Some(ticks);
                        let time_sec = (ticks as f64) * scale_secs;
                        update_min_max(&mut min_ts, &mut max_ts, time_sec);
                    }
                }
                ID_SIMPLE_BLOCK => {
                    blocks_seen += 1;
                    if let Some(base) = cluster_ts_ticks {
                        parse_block_header(
                            cslice,
                            base,
                            None,
                            scale_secs,
                            &track_map,
                            &mut raw_blocks,
                            &mut min_ts,
                            &mut max_ts,
                        );
                    }
                }
                ID_BLOCK_GROUP => {
                    blocks_seen += 1;
                    if let Some(base) = cluster_ts_ticks {
                        parse_block_group(
                            cslice,
                            base,
                            scale_secs,
                            &track_map,
                            &mut raw_blocks,
                            &mut min_ts,
                            &mut max_ts,
                        );
                    }
                }
                _ => {}
            }

            cpos = cend;
        }

        if let Some(size) = size_opt.and_then(|val| usize::try_from(val).ok()) {
            let next = body_start.saturating_add(size);
            if next <= pos || next >= buf.len() {
                break;
            }
            pos = next;
        } else if body_start.checked_sub(hdr_len) == Some(pos) {
            break;
        }
    }

    let (win_start, win_end) = match (min_ts, max_ts) {
        (Some(low), Some(high)) if high > low => (low, high),
        (Some(low), Some(high)) => (low, high + 0.5),
        _ => return None,
    };

    let mut track_cues = HashMap::new();
    for track in &index.tracks {
        if let Some(blocks) = raw_blocks.remove(&track.track_number) {
            let cues = blocks_to_cues(blocks, track, win_end);
            if !cues.is_empty() {
                track_cues.insert(track.track_number, cues);
            }
        }
    }

    Some(WindowExtract {
        span: WindowSpan::new(win_start, win_end),
        track_cues,
    })
}

fn parse_block_group(
    data: &[u8],
    cluster_ts_ticks: u64,
    scale_secs: f64,
    track_map: &HashMap<u64, &SubtitleTrackInfo>,
    raw_blocks: &mut HashMap<u64, Vec<RawSubBlock>>,
    min_ts: &mut Option<f64>,
    max_ts: &mut Option<f64>,
) {
    let mut block_slice: Option<&[u8]> = None;
    let mut block_dur_ticks: Option<u64> = None;

    let mut pos = 0_usize;
    while pos < data.len() {
        let Some((id, Some(size), hdr_len)) = read_element_header(data, pos) else {
            break;
        };
        let Some((body_start, end)) = elem_bounds(pos, hdr_len, size, data.len()) else {
            break;
        };
        let Some(slice) = data.get(body_start..end) else {
            break;
        };
        match id {
            ID_BLOCK => block_slice = Some(slice),
            ID_BLOCK_DURATION => block_dur_ticks = read_uint_be(slice),
            _ => {}
        }
        pos = end;
    }

    if let Some(blk) = block_slice {
        let dur_secs = block_dur_ticks.map(|dur| (dur as f64) * scale_secs);
        parse_block_header(
            blk,
            cluster_ts_ticks,
            dur_secs,
            scale_secs,
            track_map,
            raw_blocks,
            min_ts,
            max_ts,
        );
    }
}

fn parse_block_header(
    blk: &[u8],
    cluster_ts_ticks: u64,
    duration_secs: Option<f64>,
    scale_secs: f64,
    track_map: &HashMap<u64, &SubtitleTrackInfo>,
    raw_blocks: &mut HashMap<u64, Vec<RawSubBlock>>,
    min_ts: &mut Option<f64>,
    max_ts: &mut Option<f64>,
) {
    let Some((track_num, vlen)) = read_vint_uint(blk, 0) else {
        return;
    };
    let header_len = vlen + 3;
    let (Some(&high), Some(&low)) = (blk.get(vlen), blk.get(vlen + 1)) else {
        return;
    };
    let Some(payload) = blk.get(header_len..) else {
        return;
    };
    let rel_ts = i16::from_be_bytes([high, low]);
    let abs_ticks = i128::from(cluster_ts_ticks) + i128::from(rel_ts);
    if abs_ticks < 0 {
        return;
    }
    let ts_secs = (abs_ticks as f64) * scale_secs;
    if !ts_secs.is_finite() {
        return;
    }
    update_min_max(min_ts, max_ts, ts_secs);

    let Some(track) = track_map.get(&track_num) else {
        return;
    };

    let pgs_pcs_objects = if track.is_pgs && payload.first() == Some(&0x16) {
        payload.get(13).copied()
    } else {
        None
    };

    raw_blocks.entry(track_num).or_default().push(RawSubBlock {
        timestamp_secs: ts_secs,
        duration_secs: duration_secs.filter(|&dur| dur.is_finite() && dur > 0.0),
        payload_len: payload.len(),
        pgs_pcs_objects,
    });
}

fn blocks_to_cues(
    mut blocks: Vec<RawSubBlock>,
    track: &SubtitleTrackInfo,
    win_end: f64,
) -> Vec<Cue> {
    if blocks.is_empty() {
        return Vec::new();
    }
    blocks.sort_by(|left, right| left.timestamp_secs.total_cmp(&right.timestamp_secs));

    if track.is_pgs {
        return pgs_blocks_to_cues(&blocks, win_end);
    }

    let mut cues = Vec::with_capacity(blocks.len());
    for (idx, block) in blocks.iter().enumerate() {
        let start = block.timestamp_secs;
        let next_start = blocks
            .get(idx + 1)
            .map_or_else(|| win_end.max(start + 2.5), |next| next.timestamp_secs);
        let dur = block
            .duration_secs
            .or(track.default_duration_secs)
            .unwrap_or_else(|| (next_start - start).clamp(0.3, 3.0))
            .clamp(0.15, 15.0);
        cues.push(Cue::new(start, start + dur));
    }
    cues
}

fn pgs_blocks_to_cues(blocks: &[RawSubBlock], win_end: f64) -> Vec<Cue> {
    let mut cues = Vec::new();
    let mut open_start: Option<f64> = None;

    for blk in blocks {
        let is_clear = match blk.pgs_pcs_objects {
            Some(0) => true,
            Some(_) => false,
            None => blk.payload_len <= 32,
        };

        if is_clear {
            if let Some(start) = open_start.take() {
                let dur = (blk.timestamp_secs - start).clamp(0.15, 12.0);
                cues.push(Cue::new(start, start + dur));
            }
        } else if let Some(prev_start) = open_start.replace(blk.timestamp_secs) {
            let dur = (blk.timestamp_secs - prev_start).clamp(0.15, 8.0);
            cues.push(Cue::new(prev_start, prev_start + dur));
        }
    }

    if let Some(start) = open_start {
        let dur = (win_end - start).clamp(0.3, 3.0);
        cues.push(Cue::new(start, start + dur));
    }

    cues
}

/// Merge multiple `WindowExtract`s (e.g. from initial windows + progressive fill-in windows).
///
/// Counts all cues across all extracts before allocating merged vectors.
pub(crate) fn merge_window_extracts(
    extracts: &[WindowExtract],
) -> Result<MergedExtracts, AlignError> {
    let mut total_cues = 0_usize;
    for ext in extracts {
        for cues in ext.track_cues.values() {
            total_cues = total_cues.saturating_add(cues.len());
            if total_cues > MAX_FILE_CUES {
                return Err(AlignError::CorruptContainer(format!(
                    "Matroska window cue count exceeds safety limit {MAX_FILE_CUES}"
                )));
            }
        }
    }

    let mut spans: Vec<WindowSpan> = extracts.iter().map(|entry| entry.span).collect();
    spans.sort_by(|left, right| left.start.total_cmp(&right.start));
    let mut merged_spans: Vec<WindowSpan> = Vec::with_capacity(spans.len());
    for span in spans {
        if let Some(last) = merged_spans.last_mut()
            && span.start <= last.end + 0.5
        {
            last.end = last.end.max(span.end);
            continue;
        }
        merged_spans.push(span);
    }

    let mut per_track: BTreeMap<u64, Vec<Cue>> = BTreeMap::new();
    for ext in extracts {
        for (&track_num, cues) in &ext.track_cues {
            per_track
                .entry(track_num)
                .or_default()
                .extend_from_slice(cues);
        }
    }
    for cues in per_track.values_mut() {
        cues.sort_by(|left, right| left.start.total_cmp(&right.start));
        cues.dedup_by(|left, right| {
            (left.start - right.start).abs() < 0.02 && (left.end - right.end).abs() < 0.02
        });
    }

    Ok((merged_spans, per_track))
}

fn update_min_max(min_ts: &mut Option<f64>, max_ts: &mut Option<f64>, val: f64) {
    if !val.is_finite() || val < 0.0 {
        return;
    }
    *min_ts = Some(match *min_ts {
        Some(held) => held.min(val),
        None => val,
    });
    *max_ts = Some(match *max_ts {
        Some(held) => held.max(val),
        None => val,
    });
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vint_decoding_handles_bounds_and_unknown() {
        assert_eq!(read_vint_id(&[0xAE], 0), Some((0xAE, 1)));
        assert_eq!(
            read_vint_id(&[0x1A, 0x45, 0xDF, 0xA3], 0),
            Some((ID_EBML, 4))
        );
        assert_eq!(read_vint_size(&[0xFF], 0), Some((None, 1)));
        assert_eq!(read_vint_size(&[0x85], 0), Some((Some(5), 1)));
        assert_eq!(read_vint_id(&[0x00, 0x01], 0), None);
        assert_eq!(read_vint_size(&[0x00], 0), None);
        assert_eq!(read_vint_id(&[0x1A, 0x45], 0), None);
    }

    #[test]
    fn pgs_index_pairs_show_and_clear_and_survives_unpaired() {
        let entries = vec![
            (31.031, None),
            (33.033, None),
            (36.495, None),
            (38.497, None),
            // Stray unpaired event (gap > 12s to next)
            (100.0, None),
            (150.0, None),
            (152.5, None),
        ];
        let cues = pgs_index_times_to_cues(&entries);
        assert_eq!(cues.len(), 4);
        assert!((cues[0].start - 31.031).abs() < 1e-6);
        assert!((cues[0].end - 33.033).abs() < 1e-6);
        assert!((cues[1].start - 36.495).abs() < 1e-6);
        assert!((cues[1].end - 38.497).abs() < 1e-6);
        assert!((cues[2].start - 100.0).abs() < 1e-6);
        assert!((cues[3].start - 150.0).abs() < 1e-6);
        assert!((cues[3].end - 152.5).abs() < 1e-6);
    }

    #[test]
    fn pgs_blocks_pair_show_and_clear() {
        let blocks = vec![
            RawSubBlock {
                timestamp_secs: 10.0,
                duration_secs: None,
                payload_len: 500,
                pgs_pcs_objects: Some(1),
            },
            RawSubBlock {
                timestamp_secs: 13.2,
                duration_secs: None,
                payload_len: 14,
                pgs_pcs_objects: Some(0),
            },
        ];
        let cues = pgs_blocks_to_cues(&blocks, 30.0);
        assert_eq!(cues.len(), 1);
        assert!((cues[0].start - 10.0).abs() < 1e-6);
        assert!((cues[0].end - 13.2).abs() < 1e-6);
    }
}
