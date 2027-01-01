use crate::reader::{BudgetReader, MAX_SINGLE_RANGE};
use crate::types::{
    AlignError, Bytes, Cue, MAX_FILE_CUES, RulerTrack, SubtitleTrackInfo, WindowSpan,
    name_looks_commentary, name_looks_forced,
};

const MAX_TOP_LEVEL_BOXES: usize = 64;
const MAX_MOOV_BYTES: u64 = 32 * 1024 * 1024;
const MAX_TRACKS: usize = 256;
const MAX_SAMPLES: usize = 500_000;
const MAX_FILE_SAMPLES: usize = 2_000_000;
const MAX_STTS_ENTRIES: usize = 500_000;
const MAX_INITIAL_MOOV_CAPACITY: usize = 64 * 1024;

type CachedBox<'buf> = (BoxHeader, Option<&'buf [u8]>);
type ParsedTrack = (SubtitleTrackInfo, Vec<Cue>);
type MdhdInfo = (u32, Option<String>);
type HdlrInfo = ([u8; 4], Option<String>);
type StsdSubtitle = ([u8; 4], bool);

struct ParsedTrackSpec {
    info: SubtitleTrackInfo,
    stts: Vec<(u32, u32)>,
    ctts: Vec<(u32, i64)>,
    sizes: SampleSizes,
    media_timescale: u32,
    edit_offset_secs: f64,
    empty_size_threshold: u32,
    cue_count: usize,
}

fn be_u16(buf: &[u8], offset: usize) -> Option<u16> {
    let slice = buf.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_be_bytes(slice.try_into().ok()?))
}

fn be_u32(buf: &[u8], offset: usize) -> Option<u32> {
    let slice = buf.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_be_bytes(slice.try_into().ok()?))
}

fn be_i32(buf: &[u8], offset: usize) -> Option<i32> {
    let slice = buf.get(offset..offset.checked_add(4)?)?;
    Some(i32::from_be_bytes(slice.try_into().ok()?))
}

fn be_u64(buf: &[u8], offset: usize) -> Option<u64> {
    let slice = buf.get(offset..offset.checked_add(8)?)?;
    Some(u64::from_be_bytes(slice.try_into().ok()?))
}

fn be_i64(buf: &[u8], offset: usize) -> Option<i64> {
    let slice = buf.get(offset..offset.checked_add(8)?)?;
    Some(i64::from_be_bytes(slice.try_into().ok()?))
}

fn fourcc(buf: &[u8], offset: usize) -> Option<[u8; 4]> {
    let slice = buf.get(offset..offset.checked_add(4)?)?;
    slice.try_into().ok()
}

/// Check if initial bytes look like an ISO BMFF / MP4 container.
pub(crate) fn is_mp4(data: &[u8]) -> bool {
    let Some(btype) = fourcc(data, 4) else {
        return false;
    };
    matches!(&btype, b"ftyp" | b"moov" | b"wide" | b"free" | b"skip")
}

#[derive(Debug, Clone)]
pub(crate) struct Mp4Subtitles {
    pub duration_secs: f64,
    pub span: WindowSpan,
    pub tracks: Vec<RulerTrack>,
}

#[derive(Debug, Clone, Copy)]
struct BoxHeader {
    box_type: [u8; 4],
    header_len: u64,
    total_size: Option<u64>,
}

fn parse_box_header(buf: &[u8]) -> Option<BoxHeader> {
    let size32 = be_u32(buf, 0)?;
    let box_type = fourcc(buf, 4)?;
    match size32 {
        0 => Some(BoxHeader {
            box_type,
            header_len: 8,
            total_size: None,
        }),
        1 => {
            let size64 = be_u64(buf, 8)?;
            if size64 < 16 {
                return None;
            }
            Some(BoxHeader {
                box_type,
                header_len: 16,
                total_size: Some(size64),
            })
        }
        size if size >= 8 => Some(BoxHeader {
            box_type,
            header_len: 8,
            total_size: Some(u64::from(size)),
        }),
        _ => None,
    }
}

/// Extract all `tx3g` / `wvtt` subtitle tracks from an MP4 file by reading only `moov`.
pub(crate) fn parse_mp4_subtitles<Source: Bytes + ?Sized>(
    reader: &BudgetReader<'_, Source>,
    initial_buf: &[u8],
) -> Result<Mp4Subtitles, AlignError> {
    let moov_bytes = locate_and_fetch_moov(reader, initial_buf)?;
    parse_moov_bytes(&moov_bytes)
}

fn locate_and_fetch_moov<Source: Bytes + ?Sized>(
    reader: &BudgetReader<'_, Source>,
    initial_buf: &[u8],
) -> Result<Vec<u8>, AlignError> {
    let total_size = reader.total_size();
    let mut offset: u64 = 0;

    for _ in 0..MAX_TOP_LEVEL_BOXES {
        if let Some(total) = total_size
            && offset >= total
        {
            break;
        }

        let (hdr, cached_slice): CachedBox<'_> =
            if offset < initial_buf.len() as u64 && (initial_buf.len() as u64 - offset) >= 16 {
                let start = usize::try_from(offset)
                    .map_err(|_| AlignError::CorruptContainer("MP4 box offset overflow".into()))?;
                let slice = initial_buf.get(start..).unwrap_or(&[]);
                let hdr = parse_box_header(slice).ok_or_else(|| {
                    AlignError::CorruptContainer("invalid MP4 top-level box header".into())
                })?;
                (hdr, Some(slice))
            } else {
                // If near EOF (within 1.5 MiB), fetch straight to EOF in one read!
                let probe_len = if let Some(total) = total_size
                    && offset < total
                    && total - offset <= 1536 * 1024
                {
                    total - offset
                } else {
                    65_536
                };
                let probe = reader.read_range(offset, probe_len)?;
                let hdr = parse_box_header(&probe.bytes).ok_or_else(|| {
                    AlignError::CorruptContainer("invalid MP4 top-level box header".into())
                })?;
                if &hdr.box_type == b"moov" {
                    return finish_reading_moov(reader, offset, hdr, &probe.bytes, total_size);
                }
                let Some(box_size) = hdr.total_size else {
                    break;
                };
                offset = offset.checked_add(box_size).ok_or_else(|| {
                    AlignError::CorruptContainer("MP4 box offset overflow".into())
                })?;
                continue;
            };

        if &hdr.box_type == b"moov" {
            return finish_reading_moov(
                reader,
                offset,
                hdr,
                cached_slice.unwrap_or(&[]),
                total_size,
            );
        }

        let Some(box_size) = hdr.total_size else {
            break;
        };
        offset = offset
            .checked_add(box_size)
            .ok_or_else(|| AlignError::CorruptContainer("MP4 box offset overflow".into()))?;
    }

    Err(AlignError::CorruptContainer(
        "MP4 file has no moov atom".into(),
    ))
}

fn finish_reading_moov<Source: Bytes + ?Sized>(
    reader: &BudgetReader<'_, Source>,
    moov_offset: u64,
    hdr: BoxHeader,
    already_have: &[u8],
    total_size: Option<u64>,
) -> Result<Vec<u8>, AlignError> {
    let moov_total = if let Some(size) = hdr.total_size {
        size
    } else {
        let total = total_size.ok_or_else(|| {
            AlignError::CorruptContainer("moov has size 0 and file length is unknown".into())
        })?;
        total.saturating_sub(moov_offset)
    };

    if moov_total < hdr.header_len {
        return Err(AlignError::CorruptContainer(
            "moov size smaller than header".into(),
        ));
    }
    if moov_total > MAX_MOOV_BYTES {
        return Err(AlignError::CorruptContainer(format!(
            "moov size {moov_total} exceeds safety limit {MAX_MOOV_BYTES}"
        )));
    }

    let body_start = usize::try_from(hdr.header_len)
        .map_err(|_| AlignError::CorruptContainer("invalid moov header".into()))?;
    let total_usize = usize::try_from(moov_total)
        .map_err(|_| AlignError::CorruptContainer("moov size overflow".into()))?;

    if let Some(body) = already_have.get(body_start..total_usize) {
        return Ok(body.to_vec());
    }

    let prefix_len = already_have.len().min(total_usize);
    let mut full = Vec::with_capacity(
        total_usize
            .min(MAX_INITIAL_MOOV_CAPACITY)
            .max(prefix_len.min(MAX_INITIAL_MOOV_CAPACITY)),
    );
    if let Some(prefix) = already_have.get(..prefix_len) {
        full.extend_from_slice(prefix);
    }

    while full.len() < total_usize {
        let next_off = moov_offset
            .checked_add(full.len() as u64)
            .ok_or_else(|| AlignError::CorruptContainer("MP4 moov offset overflow".into()))?;
        let want = ((total_usize - full.len()) as u64).min(MAX_SINGLE_RANGE);
        let part = reader.read_range(next_off, want)?;
        if part.bytes.is_empty() {
            return Err(AlignError::TruncatedFile(
                "file ended before moov atom finished".into(),
            ));
        }
        full.extend_from_slice(&part.bytes);
    }

    full.get(body_start..total_usize)
        .map(ToOwned::to_owned)
        .ok_or_else(|| AlignError::TruncatedFile("truncated moov atom".into()))
}

fn iter_boxes(mut data: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    std::iter::from_fn(move || {
        if data.len() < 8 {
            return None;
        }
        let hdr = parse_box_header(data)?;
        let header_len = usize::try_from(hdr.header_len).ok()?;
        let total = match hdr.total_size {
            Some(size) => usize::try_from(size).ok()?,
            None => data.len(),
        };
        if total < header_len || total > data.len() {
            return None;
        }
        let body = data.get(header_len..total)?;
        data = data.get(total..)?;
        Some((hdr.box_type, body))
    })
}

pub(crate) fn parse_moov_bytes(moov_body: &[u8]) -> Result<Mp4Subtitles, AlignError> {
    let mut movie_timescale: u32 = 1000;
    let mut movie_duration_secs: f64 = 0.0;
    let mut specs: Vec<ParsedTrackSpec> = Vec::new();
    let mut trak_count = 0_usize;
    let mut remaining_cues = MAX_FILE_CUES;
    let mut remaining_samples = MAX_FILE_SAMPLES;

    for (btype, body) in iter_boxes(moov_body) {
        if &btype == b"mvhd"
            && let Some((scale, dur_secs)) = parse_mvhd(body)
        {
            movie_timescale = scale;
            movie_duration_secs = dur_secs;
        }
    }

    for (btype, body) in iter_boxes(moov_body) {
        if &btype == b"trak" {
            trak_count += 1;
            if trak_count > MAX_TRACKS {
                break;
            }
            if let Some(spec) = parse_trak_spec(
                body,
                movie_timescale,
                &mut remaining_cues,
                &mut remaining_samples,
            )? {
                specs.push(spec);
            }
        }
    }

    if specs.is_empty() {
        return Err(AlignError::NoUsableSubtitleTrack(
            "MP4 contains no tx3g or wvtt subtitle tracks".into(),
        ));
    }

    let mut tracks: Vec<ParsedTrack> = Vec::with_capacity(specs.len());
    for spec in specs {
        let cues = fill_mp4_cues(
            &spec.stts,
            &spec.ctts,
            &spec.sizes,
            spec.media_timescale,
            spec.edit_offset_secs,
            spec.empty_size_threshold,
            spec.cue_count,
        );
        tracks.push((spec.info, cues));
    }

    tracks.sort_by_key(|(info, _)| info.rank_key());

    let max_cue_end = tracks
        .iter()
        .filter_map(|(_, cues)| cues.last().map(|cue| cue.end))
        .fold(0.0_f64, f64::max);
    let duration = movie_duration_secs.max(max_cue_end).max(1.0);

    let ruler_tracks = tracks
        .into_iter()
        .map(|(info, cues)| RulerTrack {
            track_number: info.track_number,
            codec_id: info.codec_id,
            language: info.language,
            is_forced: info.is_forced,
            is_commentary: info.is_commentary,
            is_pgs: false,
            cues,
        })
        .collect();

    Ok(Mp4Subtitles {
        duration_secs: duration,
        span: WindowSpan::new(0.0, duration),
        tracks: ruler_tracks,
    })
}

fn parse_mvhd(body: &[u8]) -> Option<(u32, f64)> {
    let version = *body.first()?;
    let (scale, dur) = match version {
        0 => (be_u32(body, 12)?, u64::from(be_u32(body, 16)?)),
        1 => (be_u32(body, 20)?, be_u64(body, 24)?),
        _ => return None,
    };
    if scale == 0 {
        return None;
    }
    Some((scale, (dur as f64) / f64::from(scale)))
}

fn parse_trak_spec(
    body: &[u8],
    movie_timescale: u32,
    remaining_cues: &mut usize,
    remaining_samples: &mut usize,
) -> Result<Option<ParsedTrackSpec>, AlignError> {
    let mut track_id: u32 = 0;
    let mut track_name: Option<String> = None;
    let mut edit_empty_secs: f64 = 0.0;
    let mut edit_media_trim_ticks: i64 = 0;
    let mut mdia_body: Option<&[u8]> = None;

    for (btype, child) in iter_boxes(body) {
        match &btype {
            b"tkhd" => {
                if let Some(id) = parse_tkhd(child) {
                    track_id = id;
                }
            }
            b"edts" => {
                for (edit_box, ebody) in iter_boxes(child) {
                    if &edit_box == b"elst"
                        && let Some((empty_secs, trim_ticks)) = parse_elst(ebody, movie_timescale)
                    {
                        edit_empty_secs = empty_secs;
                        edit_media_trim_ticks = trim_ticks;
                    }
                }
            }
            b"udta" => {
                for (user_box, ubody) in iter_boxes(child) {
                    if &user_box == b"name" && ubody.len() <= 512 {
                        let text = String::from_utf8_lossy(ubody)
                            .trim_matches('\0')
                            .trim()
                            .to_owned();
                        if !text.is_empty() {
                            track_name = Some(text);
                        }
                    }
                }
            }
            b"mdia" => mdia_body = Some(child),
            _ => {}
        }
    }

    let Some(mdia) = mdia_body else {
        return Ok(None);
    };
    let mut media_timescale: u32 = 0;
    let mut language: Option<String> = None;
    let mut handler_type: Option<[u8; 4]> = None;
    let mut handler_name: Option<String> = None;
    let mut minf_body: Option<&[u8]> = None;

    for (btype, child) in iter_boxes(mdia) {
        match &btype {
            b"mdhd" => {
                if let Some((scale, lang)) = parse_mdhd(child) {
                    media_timescale = scale;
                    language = lang;
                }
            }
            b"hdlr" => {
                if let Some((htype, hname)) = parse_hdlr(child) {
                    handler_type = Some(htype);
                    handler_name = hname;
                }
            }
            b"minf" => minf_body = Some(child),
            _ => {}
        }
    }

    if media_timescale == 0 {
        return Ok(None);
    }
    let Some(htype) = handler_type else {
        return Ok(None);
    };
    if !matches!(&htype, b"sbtl" | b"text" | b"subt") {
        return Ok(None);
    }

    let Some(minf) = minf_body else {
        return Ok(None);
    };
    let mut stbl_body: Option<&[u8]> = None;
    for (btype, child) in iter_boxes(minf) {
        if &btype == b"stbl" {
            stbl_body = Some(child);
            break;
        }
    }
    let Some(stbl) = stbl_body else {
        return Ok(None);
    };

    let mut codec_4cc: Option<[u8; 4]> = None;
    let mut tx3g_all_forced = false;
    let mut stts: Vec<(u32, u32)> = Vec::new();
    let mut ctts: Vec<(u32, i64)> = Vec::new();
    let mut sizes: SampleSizes = SampleSizes::Empty;

    for (btype, child) in iter_boxes(stbl) {
        match &btype {
            b"stsd" => {
                if let Some((fmt, forced)) = parse_stsd_subtitle(child) {
                    codec_4cc = Some(fmt);
                    tx3g_all_forced = forced;
                }
            }
            b"stts" => stts = parse_stts(child),
            b"ctts" => ctts = parse_ctts(child),
            b"stsz" => sizes = parse_stsz(child),
            b"stz2" => sizes = parse_stz2(child),
            _ => {}
        }
    }

    let Some(codec) = codec_4cc else {
        return Ok(None);
    };
    let (codec_id, empty_size_threshold): (&str, u32) = match &codec {
        b"tx3g" => ("tx3g", 2),
        b"wvtt" => ("wvtt", 8),
        _ => return Ok(None),
    };

    let edit_offset_secs =
        edit_empty_secs - (edit_media_trim_ticks as f64) / f64::from(media_timescale);
    let cue_count = count_mp4_cues(
        &stts,
        &ctts,
        &sizes,
        media_timescale,
        edit_offset_secs,
        empty_size_threshold,
        *remaining_cues,
        remaining_samples,
    )?;
    *remaining_cues = remaining_cues.saturating_sub(cue_count);

    let effective_name = track_name.or(handler_name);
    let is_forced = tx3g_all_forced || effective_name.as_deref().is_some_and(name_looks_forced);
    let is_commentary = effective_name.as_deref().is_some_and(name_looks_commentary);

    Ok(Some(ParsedTrackSpec {
        info: SubtitleTrackInfo {
            track_number: u64::from(track_id),
            codec_id: codec_id.to_owned(),
            language,
            is_forced,
            is_default: false,
            is_commentary,
            is_pgs: false,
            default_duration_secs: None,
        },
        stts,
        ctts,
        sizes,
        media_timescale,
        edit_offset_secs,
        empty_size_threshold,
        cue_count,
    }))
}

fn parse_tkhd(body: &[u8]) -> Option<u32> {
    let version = *body.first()?;
    match version {
        0 => be_u32(body, 12),
        1 => be_u32(body, 20),
        _ => None,
    }
}

fn parse_elst(body: &[u8], movie_timescale: u32) -> Option<(f64, i64)> {
    if movie_timescale == 0 {
        return None;
    }
    let version = *body.first()?;
    let count = usize::try_from(be_u32(body, 4)?.min(16)).ok()?;
    let mut pos = 8_usize;
    let mut empty_secs = 0.0_f64;
    let mut media_trim = 0_i64;

    for _ in 0..count {
        let (seg_dur, media_time): (u64, i64) = match version {
            0 => {
                let Some(dur) = be_u32(body, pos).map(u64::from) else {
                    break;
                };
                let Some(m_time) = be_i32(body, pos + 4).map(i64::from) else {
                    break;
                };
                if pos + 12 > body.len() {
                    break;
                }
                pos += 12;
                (dur, m_time)
            }
            1 => {
                let Some(dur) = be_u64(body, pos) else {
                    break;
                };
                let Some(m_time) = be_i64(body, pos + 8) else {
                    break;
                };
                if pos + 20 > body.len() {
                    break;
                }
                pos += 20;
                (dur, m_time)
            }
            _ => break,
        };
        if media_time < 0 {
            empty_secs += (seg_dur as f64) / f64::from(movie_timescale);
        } else {
            media_trim = media_time;
            break;
        }
    }

    Some((empty_secs, media_trim))
}

fn parse_mdhd(body: &[u8]) -> Option<MdhdInfo> {
    let version = *body.first()?;
    let (scale, lang_bits) = match version {
        0 => (be_u32(body, 12)?, be_u16(body, 20)?),
        1 => (be_u32(body, 20)?, be_u16(body, 32)?),
        _ => return None,
    };
    let ch1 = (((lang_bits >> 10) & 0x1F) as u8).wrapping_add(0x60);
    let ch2 = (((lang_bits >> 5) & 0x1F) as u8).wrapping_add(0x60);
    let ch3 = ((lang_bits & 0x1F) as u8).wrapping_add(0x60);
    let lang = if ch1.is_ascii_lowercase() && ch2.is_ascii_lowercase() && ch3.is_ascii_lowercase() {
        let code = String::from_utf8(vec![ch1, ch2, ch3]).ok();
        if code.as_deref() == Some("und") {
            None
        } else {
            code
        }
    } else {
        None
    };
    Some((scale, lang))
}

fn parse_hdlr(body: &[u8]) -> Option<HdlrInfo> {
    if body.len() < 24 {
        return None;
    }
    let htype = fourcc(body, 8)?;
    let name_bytes = body.get(24..body.len().min(536)).unwrap_or(&[]);
    let name = if let Some(&first_byte) = name_bytes.first() {
        let slice = if usize::from(first_byte) + 1 == name_bytes.len() && first_byte < 0x20 {
            name_bytes.get(1..).unwrap_or(&[])
        } else {
            let nul = name_bytes
                .iter()
                .position(|&byte| byte == 0)
                .unwrap_or(name_bytes.len());
            name_bytes.get(..nul).unwrap_or(&[])
        };
        let text = String::from_utf8_lossy(slice).trim().to_owned();
        if text.is_empty() || text.eq_ignore_ascii_case("subtitlehandler") {
            None
        } else {
            Some(text)
        }
    } else {
        None
    };
    Some((htype, name))
}

fn parse_stsd_subtitle(body: &[u8]) -> Option<StsdSubtitle> {
    let entry_count = be_u32(body, 4)?;
    if entry_count == 0 {
        return None;
    }
    let entry = body.get(8..)?;
    let hdr = parse_box_header(entry)?;
    let fmt = hdr.box_type;
    if !matches!(&fmt, b"tx3g" | b"wvtt") {
        return None;
    }
    let mut all_forced = false;
    if &fmt == b"tx3g"
        && let Some(display_flags) = be_u32(entry, 16)
        && (display_flags & 0x4000_0000) != 0
    {
        all_forced = true;
    }
    Some((fmt, all_forced))
}

fn parse_stts(body: &[u8]) -> Vec<(u32, u32)> {
    let Some(raw_count) = be_u32(body, 4) else {
        return Vec::new();
    };
    let count = usize::try_from(raw_count)
        .unwrap_or(MAX_STTS_ENTRIES)
        .min(MAX_STTS_ENTRIES);
    let payload = body.get(8..).unwrap_or(&[]);
    payload
        .as_chunks::<8>()
        .0
        .iter()
        .take(count)
        .filter_map(|chunk| Some((be_u32(chunk, 0)?, be_u32(chunk, 4)?)))
        .collect()
}

fn parse_ctts(body: &[u8]) -> Vec<(u32, i64)> {
    let Some(&version) = body.first() else {
        return Vec::new();
    };
    let Some(raw_count) = be_u32(body, 4) else {
        return Vec::new();
    };
    let count = usize::try_from(raw_count)
        .unwrap_or(MAX_STTS_ENTRIES)
        .min(MAX_STTS_ENTRIES);
    let payload = body.get(8..).unwrap_or(&[]);
    payload
        .as_chunks::<8>()
        .0
        .iter()
        .take(count)
        .filter_map(|chunk| {
            let sample_count = be_u32(chunk, 0)?;
            let raw = be_u32(chunk, 4)?;
            let offset = if version == 1 {
                i64::from(raw.cast_signed())
            } else {
                i64::from(raw)
            };
            Some((sample_count, offset))
        })
        .collect()
}

enum SampleSizes {
    Empty,
    Constant { size: u32, count: usize },
    Table(Vec<u32>),
}

impl SampleSizes {
    fn get(&self, idx: usize) -> Option<u32> {
        match self {
            Self::Empty => None,
            Self::Constant { size, count } => (idx < *count).then_some(*size),
            Self::Table(list) => list.get(idx).copied(),
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Constant { count, .. } => *count,
            Self::Table(list) => list.len(),
        }
    }

    fn can_emit(&self, empty_size_threshold: u32) -> bool {
        match self {
            Self::Empty => false,
            Self::Constant { size, count } => *count > 0 && *size > empty_size_threshold,
            Self::Table(list) => !list.is_empty(),
        }
    }
}

fn parse_stsz(body: &[u8]) -> SampleSizes {
    let Some(sample_size) = be_u32(body, 4) else {
        return SampleSizes::Empty;
    };
    let Some(raw_count) = be_u32(body, 8) else {
        return SampleSizes::Empty;
    };
    let count = usize::try_from(raw_count)
        .unwrap_or(MAX_SAMPLES)
        .min(MAX_SAMPLES);
    if sample_size != 0 {
        return SampleSizes::Constant {
            size: sample_size,
            count,
        };
    }
    let payload = body.get(12..).unwrap_or(&[]);
    let out: Vec<u32> = payload
        .as_chunks::<4>()
        .0
        .iter()
        .take(count)
        .filter_map(|chunk| be_u32(chunk, 0))
        .collect();
    SampleSizes::Table(out)
}

fn parse_stz2(body: &[u8]) -> SampleSizes {
    let Some(&field_size) = body.get(7) else {
        return SampleSizes::Empty;
    };
    let Some(raw_count) = be_u32(body, 8) else {
        return SampleSizes::Empty;
    };
    let count = usize::try_from(raw_count)
        .unwrap_or(MAX_SAMPLES)
        .min(MAX_SAMPLES);
    let data = body.get(12..).unwrap_or(&[]);
    let available = match field_size {
        4 => data.len().saturating_mul(2),
        8 => data.len(),
        16 => data.len() / 2,
        _ => return SampleSizes::Empty,
    };
    let mut out = Vec::with_capacity(count.min(available).min(4096));
    match field_size {
        4 => {
            for idx in 0..count {
                let Some(&byte) = data.get(idx / 2) else {
                    break;
                };
                let val = if idx % 2 == 0 { byte >> 4 } else { byte & 0x0F };
                out.push(u32::from(val));
            }
        }
        8 => {
            for &byte in data.iter().take(count) {
                out.push(u32::from(byte));
            }
        }
        16 => {
            for chunk in data.as_chunks::<2>().0.iter().take(count) {
                if let Some(val) = be_u16(chunk, 0) {
                    out.push(u32::from(val));
                }
            }
        }
        _ => return SampleSizes::Empty,
    }
    SampleSizes::Table(out)
}

#[expect(
    clippy::too_many_arguments,
    reason = "MP4 sample table fields mirror fill_mp4_cues"
)]
fn count_mp4_cues(
    stts: &[(u32, u32)],
    ctts: &[(u32, i64)],
    sizes: &SampleSizes,
    media_timescale: u32,
    edit_offset_secs: f64,
    empty_size_threshold: u32,
    max_cues: usize,
    remaining_samples: &mut usize,
) -> Result<usize, AlignError> {
    let scale = f64::from(media_timescale);
    if scale <= 0.0 || !sizes.can_emit(empty_size_threshold) {
        return Ok(0);
    }

    let size_limit = sizes.len().min(MAX_SAMPLES);
    let mut count = 0_usize;
    let mut dts: u64 = 0;
    let mut sample_idx: usize = 0;

    let mut ctts_entry_idx = 0_usize;
    let mut ctts_entry_rem = ctts.first().map_or(0, |entry| entry.0);
    let mut ctts_entry_off = ctts.first().map_or(0, |entry| entry.1);

    for &(run_count, delta) in stts {
        for _ in 0..run_count {
            if sample_idx >= size_limit {
                return Ok(count);
            }
            if *remaining_samples == 0 {
                return Err(AlignError::CorruptContainer(
                    "MP4 subtitle sample count exceeds safety limit".into(),
                ));
            }
            *remaining_samples -= 1;

            let ctts_off = next_ctts_offset(
                ctts,
                &mut ctts_entry_idx,
                &mut ctts_entry_rem,
                &mut ctts_entry_off,
            );
            let size = sizes.get(sample_idx).unwrap_or(0);
            if sample_cue(
                dts,
                ctts_off,
                delta,
                size,
                scale,
                edit_offset_secs,
                empty_size_threshold,
            )
            .is_some()
            {
                count += 1;
                if count > max_cues {
                    return Err(AlignError::CorruptContainer(format!(
                        "MP4 subtitle cue count exceeds safety limit {MAX_FILE_CUES}"
                    )));
                }
            }

            dts = dts.saturating_add(u64::from(delta));
            sample_idx += 1;
        }
    }

    Ok(count)
}

fn fill_mp4_cues(
    stts: &[(u32, u32)],
    ctts: &[(u32, i64)],
    sizes: &SampleSizes,
    media_timescale: u32,
    edit_offset_secs: f64,
    empty_size_threshold: u32,
    expected_cues: usize,
) -> Vec<Cue> {
    let scale = f64::from(media_timescale);
    if scale <= 0.0 || expected_cues == 0 || !sizes.can_emit(empty_size_threshold) {
        return Vec::new();
    }

    let size_limit = sizes.len().min(MAX_SAMPLES);
    let mut cues = Vec::with_capacity(expected_cues);
    let mut dts: u64 = 0;
    let mut sample_idx: usize = 0;

    let mut ctts_entry_idx = 0_usize;
    let mut ctts_entry_rem = ctts.first().map_or(0, |entry| entry.0);
    let mut ctts_entry_off = ctts.first().map_or(0, |entry| entry.1);

    for &(run_count, delta) in stts {
        for _ in 0..run_count {
            if sample_idx >= size_limit || cues.len() >= expected_cues {
                return cues;
            }
            let ctts_off = next_ctts_offset(
                ctts,
                &mut ctts_entry_idx,
                &mut ctts_entry_rem,
                &mut ctts_entry_off,
            );
            let size = sizes.get(sample_idx).unwrap_or(0);
            if let Some(cue) = sample_cue(
                dts,
                ctts_off,
                delta,
                size,
                scale,
                edit_offset_secs,
                empty_size_threshold,
            ) {
                cues.push(cue);
            }

            dts = dts.saturating_add(u64::from(delta));
            sample_idx += 1;
        }
    }

    cues
}

fn next_ctts_offset(
    ctts: &[(u32, i64)],
    entry_idx: &mut usize,
    entry_rem: &mut u32,
    entry_off: &mut i64,
) -> i64 {
    if ctts.is_empty() {
        return 0;
    }
    while *entry_rem == 0
        && let Some(&(next_rem, next_off)) = ctts.get(*entry_idx + 1)
    {
        *entry_idx += 1;
        *entry_rem = next_rem;
        *entry_off = next_off;
    }
    if *entry_rem > 0 {
        *entry_rem -= 1;
        *entry_off
    } else {
        0
    }
}

fn sample_cue(
    dts: u64,
    ctts_off: i64,
    delta: u32,
    size: u32,
    scale: f64,
    edit_offset_secs: f64,
    empty_size_threshold: u32,
) -> Option<Cue> {
    if size <= empty_size_threshold || delta == 0 {
        return None;
    }
    let pts = (dts as f64 + ctts_off as f64) / scale + edit_offset_secs;
    let dur = (f64::from(delta) / scale).min(30.0);
    let end = pts + dur;
    if end > 0.0 && pts.is_finite() && end.is_finite() {
        let start = pts.max(0.0);
        let clamped_end = end.max(start);
        if clamped_end - start >= 0.05 {
            return Some(Cue::new(start, clamped_end));
        }
    }
    None
}

#[cfg(test)]
fn build_mp4_cues(
    stts: &[(u32, u32)],
    ctts: &[(u32, i64)],
    sizes: &SampleSizes,
    media_timescale: u32,
    edit_offset_secs: f64,
    empty_size_threshold: u32,
) -> Vec<Cue> {
    let mut rem_samples = MAX_FILE_SAMPLES;
    let count = count_mp4_cues(
        stts,
        ctts,
        sizes,
        media_timescale,
        edit_offset_secs,
        empty_size_threshold,
        MAX_FILE_CUES,
        &mut rem_samples,
    )
    .unwrap_or(0);
    fill_mp4_cues(
        stts,
        ctts,
        sizes,
        media_timescale,
        edit_offset_secs,
        empty_size_threshold,
        count,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tx3g_empty_two_byte_samples_are_skipped() {
        let stts = vec![(1, 5000), (1, 2500), (1, 3000), (1, 4000)];
        let sizes = SampleSizes::Table(vec![2, 24, 2, 30]);
        let cues = build_mp4_cues(&stts, &[], &sizes, 1000, 0.0, 2);
        assert_eq!(cues.len(), 2);
        assert!((cues[0].start - 5.0).abs() < 1e-6);
        assert!((cues[0].end - 7.5).abs() < 1e-6);
        assert!((cues[1].start - 10.5).abs() < 1e-6);
        assert!((cues[1].end - 14.5).abs() < 1e-6);
    }

    #[test]
    fn wvtt_empty_eight_byte_samples_are_skipped() {
        let stts = vec![(1, 2000), (1, 3000), (1, 1000)];
        let sizes = SampleSizes::Table(vec![8, 42, 8]);
        let cues = build_mp4_cues(&stts, &[], &sizes, 1000, 1.5, 8);
        assert_eq!(cues.len(), 1);
        assert!((cues[0].start - 3.5).abs() < 1e-6);
        assert!((cues[0].end - 6.5).abs() < 1e-6);
    }
}
