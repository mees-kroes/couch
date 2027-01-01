use crate::{
    KeyPictures, Kind, MAX_PICTURE_BYTES, MAX_POINTS, MAX_TRACK_ENTRY_BYTES, PIECE_BYTES, Point,
    Problem, Ranges, add_u64, add_usize, finish_range, is_dv_profile_5, mul_usize, read_checked,
    to_u64, to_usize, wrap,
};

const MAX_MOOV_BYTES: u64 = 32 * 1024 * 1024;
const MOOV_PROBE: u64 = 512 * 1024;
const MAX_TOTAL_SAMPLES: u64 = 5_000_000;
/// A film has a handful of boxes, and each one that stands far from the last costs a question.
const MAX_BOXES: usize = 16;

fn be_u16(buf: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        buf.get(off..off.checked_add(2)?)?.try_into().ok()?,
    ))
}
fn be_u32(buf: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        buf.get(off..off.checked_add(4)?)?.try_into().ok()?,
    ))
}
fn be_u64(buf: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_be_bytes(
        buf.get(off..off.checked_add(8)?)?.try_into().ok()?,
    ))
}
fn fourcc(buf: &[u8], off: usize) -> Option<[u8; 4]> {
    buf.get(off..off.checked_add(4)?)?.try_into().ok()
}

struct BoxHdr {
    tag: [u8; 4],
    hlen: u64,
    size: Option<u64>,
}

fn parse_hdr(buf: &[u8]) -> Option<BoxHdr> {
    let (size32, tag) = (be_u32(buf, 0)?, fourcc(buf, 4)?);
    match size32 {
        0 => Some(BoxHdr {
            tag,
            hlen: 8,
            size: None,
        }),
        1 => be_u64(buf, 8).filter(|&val| val >= 16).map(|val| BoxHdr {
            tag,
            hlen: 16,
            size: Some(val),
        }),
        size if size >= 8 => Some(BoxHdr {
            tag,
            hlen: 8,
            size: Some(u64::from(size)),
        }),
        _ => None,
    }
}

pub(crate) fn is_mp4(data: &[u8]) -> bool {
    parse_hdr(data).is_some_and(|hdr| {
        matches!(
            &hdr.tag,
            b"ftyp" | b"moov" | b"wide" | b"free" | b"skip" | b"mdat"
        )
    })
}

fn iter_boxes(mut data: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    std::iter::from_fn(move || {
        let hdr = parse_hdr(data)?;
        let hlen = usize::try_from(hdr.hlen).ok()?;
        let total = hdr
            .size
            .map_or(Some(data.len()), |size| usize::try_from(size).ok())?;
        if total < hlen || total > data.len() {
            return None;
        }
        let body = data.get(hlen..total)?;
        data = data.get(total..)?;
        Some((hdr.tag, body))
    })
}

fn find_box(data: &[u8], tag: [u8; 4]) -> Option<&[u8]> {
    iter_boxes(data)
        .find(|(btype, _)| *btype == tag)
        .map(|(_, body)| body)
}

pub(crate) fn read_index(source: &impl Ranges, initial: &[u8]) -> Result<KeyPictures, Problem> {
    let moov = locate_moov(source, initial)?;
    let mut traks = 0_usize;
    for (tag, body) in iter_boxes(&moov) {
        if &tag != b"trak" {
            continue;
        }
        traks += 1;
        if traks > 256 {
            return Err(Problem::Broken);
        }
        if let Some(index) = parse_video_trak(body)? {
            return Ok(index);
        }
    }
    Err(Problem::NotSupported)
}

fn locate_moov(source: &impl Ranges, initial: &[u8]) -> Result<Vec<u8>, Problem> {
    let (mut win_off, mut owned, mut off) = (0_u64, None, 0_u64);
    for _ in 0..MAX_BOXES {
        let need_fetch = {
            let win = owned.as_deref().unwrap_or(initial);
            let end = add_u64(win_off, to_u64(win.len())?)?;
            off < win_off || off >= end || {
                let avail = win.get(to_usize(off - win_off)?..).unwrap_or(&[]);
                avail.len() < 16 && !(avail.len() >= 8 && be_u32(avail, 0) != Some(1))
            }
        };
        if need_fetch {
            let probe = read_checked(source, off, MOOV_PROBE)?;
            if probe.is_empty() {
                return Err(Problem::NoIndex);
            }
            win_off = off;
            owned = Some(probe);
        }
        let win = owned.as_deref().unwrap_or(initial);
        let rel = to_usize(off.checked_sub(win_off).ok_or(Problem::Broken)?)?;
        let avail = win.get(rel..).ok_or(Problem::NoIndex)?;
        if avail.len() < 8 {
            return Err(Problem::NoIndex);
        }
        let hdr = parse_hdr(avail).ok_or(Problem::Broken)?;
        if &hdr.tag == b"moov" {
            return read_full_moov(source, off, &hdr, avail);
        }
        off = add_u64(off, hdr.size.ok_or(Problem::NoIndex)?)?;
    }
    Err(Problem::NoIndex)
}

fn read_full_moov(
    source: &impl Ranges,
    off: u64,
    hdr: &BoxHdr,
    avail: &[u8],
) -> Result<Vec<u8>, Problem> {
    let hlen = to_usize(hdr.hlen)?;
    if let Some(total) = hdr.size {
        if total < hdr.hlen || total > MAX_MOOV_BYTES {
            return Err(Problem::Broken);
        }
        return finish_range(
            source,
            off,
            avail,
            hlen,
            to_usize(total - hdr.hlen)?,
            Problem::NoIndex,
        );
    }
    let mut out = avail.get(hlen..).ok_or(Problem::Broken)?.to_vec();
    let mut next = add_u64(off, to_u64(avail.len())?)?;
    loop {
        let cur = add_u64(hdr.hlen, to_u64(out.len())?)?;
        if cur > MAX_MOOV_BYTES {
            return Err(Problem::Broken);
        }
        let allow = (MAX_MOOV_BYTES - cur).saturating_add(1).min(PIECE_BYTES);
        let part = read_checked(source, next, allow)?;
        let plen = to_u64(part.len())?;
        if add_u64(cur, plen)? > MAX_MOOV_BYTES {
            return Err(Problem::Broken);
        }
        out.reserve_exact(part.len());
        out.extend_from_slice(&part);
        next = add_u64(next, plen)?;
        if plen < allow {
            break;
        }
    }
    Ok(out)
}

fn parse_video_trak(body: &[u8]) -> Result<Option<KeyPictures>, Problem> {
    let Some(mdia) = find_box(body, *b"mdia") else {
        return Ok(None);
    };
    if find_box(mdia, *b"hdlr").and_then(|raw| fourcc(raw, 8)) != Some(*b"vide") {
        return Ok(None);
    }
    let scale = find_box(mdia, *b"mdhd")
        .and_then(|raw| match raw.first() {
            Some(0) => be_u32(raw, 12),
            Some(1) => be_u32(raw, 20),
            _ => None,
        })
        .filter(|&val| val > 0)
        .ok_or(Problem::Broken)?;
    let stbl = find_box(mdia, *b"minf")
        .and_then(|minf| find_box(minf, *b"stbl"))
        .ok_or(Problem::Broken)?;

    let stsd = find_box(stbl, *b"stsd").ok_or(Problem::NotSupported)?;
    if be_u32(stsd, 4).unwrap_or(0) == 0 {
        return Err(Problem::NotSupported);
    }
    let (codec, entry) = stsd
        .get(8..)
        .and_then(|raw| iter_boxes(raw).next())
        .ok_or(Problem::NotSupported)?;
    let sizes = match (find_box(stbl, *b"stsz"), find_box(stbl, *b"stz2")) {
        (Some(raw), _) => SampleSizes::parse(raw, false)?,
        (None, Some(raw)) => SampleSizes::parse(raw, true)?,
        (None, None) => return Err(Problem::Broken),
    };
    // Skip single-sample cover artwork tracks so the real video track is picked.
    if matches!(&codec, b"jpeg" | b"png " | b"mjpg") && sizes.count == 1 {
        return Ok(None);
    }

    let width = be_u16(entry, 24).ok_or(Problem::Broken)?;
    let height = be_u16(entry, 26).ok_or(Problem::Broken)?;
    if width == 0 || height == 0 {
        return Err(Problem::Broken);
    }
    let (codec_id, want_cfg) = match &codec {
        b"avc1" | b"avc3" => ("V_MPEG4/ISO/AVC", Some(*b"avcC")),
        b"hvc1" | b"hev1" | b"dvh1" | b"dvhe" => ("V_MPEGH/ISO/HEVC", Some(*b"hvcC")),
        b"av01" => ("V_AV1", Some(*b"av1C")),
        b"vp09" => ("V_VP9", None),
        _ => return Err(Problem::NotSupported),
    };
    let (mut cfg, mut dv5) = (None, false);
    for (tag, cbody) in iter_boxes(entry.get(78..).unwrap_or(&[])) {
        if want_cfg == Some(tag) {
            cfg = Some(cbody);
        } else if matches!(&tag, b"dvcC" | b"dvvC") && is_dv_profile_5(cbody) {
            dv5 = true;
        }
    }
    if dv5 {
        return Err(Problem::NotSupported);
    }
    let codec_private = match want_cfg {
        Some(_) => {
            let raw = cfg
                .filter(|slice| !slice.is_empty())
                .ok_or(Problem::Broken)?;
            if to_u64(raw.len())? >= MAX_TRACK_ENTRY_BYTES {
                return Err(Problem::Broken);
            }
            Some(raw)
        }
        None => None,
    };

    let (offsets, wide_off) = match (find_box(stbl, *b"co64"), find_box(stbl, *b"stco")) {
        (Some(raw), _) => (checked_table(raw, 8)?, true),
        (None, Some(raw)) => (checked_table(raw, 4)?, false),
        (None, None) => return Err(Problem::Broken),
    };
    let points = resolve_points(
        find_box(stbl, *b"stss").ok_or(Problem::NoIndex)?,
        find_box(stbl, *b"stts").ok_or(Problem::Broken)?,
        find_box(stbl, *b"stsc").ok_or(Problem::Broken)?,
        &sizes,
        &offsets,
        wide_off,
        scale,
    )?;
    let track_entry = wrap::build_mp4_track_entry(codec_id, codec_private, width, height)?;
    Ok(Some(KeyPictures {
        points,
        track_entry,
        track_number: 1,
        kind: Kind::Mp4,
    }))
}

struct SampleSizes<'buf> {
    count: u32,
    default_size: u32,
    bits: u8,
    data: &'buf [u8],
}

impl<'buf> SampleSizes<'buf> {
    fn parse(body: &'buf [u8], compact: bool) -> Result<Self, Problem> {
        let count = be_u32(body, 8).ok_or(Problem::Broken)?;
        if u64::from(count) > MAX_TOTAL_SAMPLES {
            return Err(Problem::Broken);
        }
        let default_size = if compact {
            0
        } else {
            be_u32(body, 4).ok_or(Problem::Broken)?
        };
        if default_size != 0 {
            return Ok(Self {
                count,
                default_size,
                bits: 0,
                data: &[],
            });
        }
        let bits = if compact {
            *body.get(7).ok_or(Problem::Broken)?
        } else {
            32
        };
        let data = body.get(12..).ok_or(Problem::Broken)?;
        let cnt = to_usize(u64::from(count))?;
        let need = match bits {
            4 => cnt.div_ceil(2),
            8 => cnt,
            16 => mul_usize(cnt, 2)?,
            32 => mul_usize(cnt, 4)?,
            _ => return Err(Problem::Broken),
        };
        if data.len() < need {
            return Err(Problem::Broken);
        }
        Ok(Self {
            count,
            default_size: 0,
            bits,
            data,
        })
    }

    fn get(&self, index: u32) -> Result<u32, Problem> {
        if index >= self.count {
            return Err(Problem::Broken);
        }
        if self.default_size != 0 {
            return Ok(self.default_size);
        }
        let idx = to_usize(u64::from(index))?;
        match self.bits {
            4 => {
                let byte = *self.data.get(idx / 2).ok_or(Problem::Broken)?;
                Ok(u32::from(if idx.is_multiple_of(2) {
                    byte >> 4
                } else {
                    byte & 0x0F
                }))
            }
            8 => Ok(u32::from(*self.data.get(idx).ok_or(Problem::Broken)?)),
            16 => be_u16(self.data, mul_usize(idx, 2)?)
                .map(u32::from)
                .ok_or(Problem::Broken),
            32 => be_u32(self.data, mul_usize(idx, 4)?).ok_or(Problem::Broken),
            _ => Err(Problem::Broken),
        }
    }
}

struct Table<'buf> {
    count: u32,
    data: &'buf [u8],
}

fn chunk_offset(table: &Table<'_>, index: u32, wide: bool) -> Result<u64, Problem> {
    if index >= table.count {
        return Err(Problem::Broken);
    }
    let idx = to_usize(u64::from(index))?;
    if wide {
        be_u64(table.data, mul_usize(idx, 8)?).ok_or(Problem::Broken)
    } else {
        be_u32(table.data, mul_usize(idx, 4)?)
            .map(u64::from)
            .ok_or(Problem::Broken)
    }
}

fn checked_table(body: &[u8], stride: usize) -> Result<Table<'_>, Problem> {
    let count = be_u32(body, 4).ok_or(Problem::Broken)?;
    let data = body.get(8..).ok_or(Problem::Broken)?;
    if data.len() < mul_usize(to_usize(u64::from(count))?, stride)? {
        return Err(Problem::Broken);
    }
    Ok(Table { count, data })
}

fn pair_u32(data: &[u8], idx: u32, stride: usize) -> Result<(u32, u32), Problem> {
    let off = mul_usize(to_usize(u64::from(idx))?, stride)?;
    Ok((
        be_u32(data, off).ok_or(Problem::Broken)?,
        be_u32(data, add_usize(off, 4)?).ok_or(Problem::Broken)?,
    ))
}

fn resolve_points(
    stss_body: &[u8],
    stts_body: &[u8],
    stsc_body: &[u8],
    sizes: &SampleSizes<'_>,
    offsets: &Table<'_>,
    wide_off: bool,
    scale: u32,
) -> Result<Vec<Point>, Problem> {
    let stss = checked_table(stss_body, 4)?;
    let stss_len = to_usize(u64::from(stss.count))?;
    if stss_len == 0 {
        return Err(Problem::NoIndex);
    }
    if stss_len > MAX_POINTS {
        return Err(Problem::Broken);
    }
    let stts = checked_table(stts_body, 8)?;
    let stsc = checked_table(stsc_body, 12)?;
    if stsc.count == 0 || offsets.count == 0 || pair_u32(stsc.data, 0, 12)?.0 != 1 {
        return Err(Problem::Broken);
    }

    let (total_chunks, scale_u128) = (u64::from(offsets.count), u128::from(scale));
    let (mut stts_idx, mut stts_base, mut stts_dts) = (0_u32, 0_u64, 0_u128);
    let (mut stsc_idx, mut stsc_base) = (0_u32, 0_u64);
    let (mut cache_chunk, mut cache_sample, mut cache_off) = (None, 0_u32, 0_u64);
    let (mut prev_sample, mut points) = (None::<u32>, Vec::with_capacity(stss_len.min(4096)));

    for idx in 0..stss_len {
        let sample_num = be_u32(stss.data, idx * 4).ok_or(Problem::Broken)?;
        if sample_num == 0
            || sample_num > sizes.count
            || prev_sample.is_some_and(|prev| sample_num <= prev)
        {
            continue;
        }
        prev_sample = Some(sample_num);
        let (target, target_u64) = (sample_num - 1, u64::from(sample_num - 1));

        let dts = loop {
            if stts_idx >= stts.count {
                return Err(Problem::Broken);
            }
            let (cnt, delta) = pair_u32(stts.data, stts_idx, 8)?;
            let end = add_u64(stts_base, u64::from(cnt))?;
            if target_u64 < end {
                let extra = u128::from(target_u64 - stts_base) * u128::from(delta);
                break stts_dts.checked_add(extra).ok_or(Problem::Broken)?;
            }
            stts_base = end;
            let run = u128::from(cnt) * u128::from(delta);
            stts_dts = stts_dts.checked_add(run).ok_or(Problem::Broken)?;
            stts_idx += 1;
        };
        let at_ms = u64::try_from(
            dts.checked_mul(1000)
                .and_then(|val| val.checked_add(scale_u128 / 2))
                .ok_or(Problem::Broken)?
                / scale_u128,
        )
        .map_err(|_| Problem::Broken)?;

        let (chunk_idx, in_chunk) = loop {
            if stsc_idx >= stsc.count {
                return Err(Problem::Broken);
            }
            let (first_chunk, spc) = pair_u32(stsc.data, stsc_idx, 12)?;
            if first_chunk == 0 || spc == 0 {
                return Err(Problem::Broken);
            }
            let next_first = if stsc_idx + 1 < stsc.count {
                let next_fc = pair_u32(stsc.data, stsc_idx + 1, 12)?.0;
                if next_fc < first_chunk {
                    return Err(Problem::Broken);
                }
                u64::from(next_fc).min(total_chunks + 1)
            } else {
                total_chunks + 1
            };
            let run = next_first
                .saturating_sub(u64::from(first_chunk))
                .checked_mul(u64::from(spc))
                .ok_or(Problem::Broken)?;
            let end = add_u64(stsc_base, run)?;
            if target_u64 < end {
                let (in_run, spc_u64) = (target_u64 - stsc_base, u64::from(spc));
                let delta = u32::try_from(in_run / spc_u64).map_err(|_| Problem::Broken)?;
                let rem = u32::try_from(in_run % spc_u64).map_err(|_| Problem::Broken)?;
                let chunk = (first_chunk - 1)
                    .checked_add(delta)
                    .ok_or(Problem::Broken)?;
                break (chunk, rem);
            }
            stsc_base = end;
            stsc_idx += 1;
        };

        let sample_off = if sizes.default_size != 0 {
            let delta = u64::from(in_chunk) * u64::from(sizes.default_size);
            add_u64(chunk_offset(offsets, chunk_idx, wide_off)?, delta)?
        } else {
            let (mut cur, mut off) = if cache_chunk == Some(chunk_idx) && target >= cache_sample {
                (cache_sample, cache_off)
            } else {
                let start = target.checked_sub(in_chunk).ok_or(Problem::Broken)?;
                (start, chunk_offset(offsets, chunk_idx, wide_off)?)
            };
            while cur < target {
                off = add_u64(off, u64::from(sizes.get(cur)?))?;
                cur += 1;
            }
            (cache_chunk, cache_sample, cache_off) = (Some(chunk_idx), target, off);
            off
        };

        let sample_size = sizes.get(target)?;
        // One odd sample costs one place on the line, not the pictures of the whole film.
        if sample_size == 0 || u64::from(sample_size) > MAX_PICTURE_BYTES {
            continue;
        }
        let _end = add_u64(sample_off, u64::from(sample_size))?;
        if points.last().is_none_or(|prev: &Point| at_ms > prev.at_ms) {
            points.push(Point {
                at_ms,
                pos: sample_off,
                extra: sample_size,
            });
        }
    }

    if points.is_empty() {
        Err(Problem::NoIndex)
    } else {
        Ok(points)
    }
}

pub(crate) fn fetch_picture(source: &impl Ranges, point: Point) -> Result<Vec<u8>, Problem> {
    let want = u64::from(point.extra);
    if want == 0 || want > MAX_PICTURE_BYTES {
        return Err(Problem::Broken);
    }
    let data = read_checked(source, point.pos, want)?;
    if to_u64(data.len())? != want {
        return Err(Problem::Broken);
    }
    Ok(data)
}
