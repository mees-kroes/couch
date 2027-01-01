use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{
    KeyPictures, Kind, MAX_PICTURE_BYTES, MAX_POINTS, MAX_TRACK_ENTRY_BYTES, NO_REL_POS, Point,
    Problem, Ranges, add_u64, add_usize, finish_range, is_dv_profile_5, read_checked, to_u64,
    to_usize,
};

const ID_EBML: u32 = 0x1A45_DFA3;
const ID_SEGMENT: u32 = 0x1853_8067;
const ID_SEEK_HEAD: u32 = 0x114D_9B74;
const ID_INFO: u32 = 0x1549_A966;
const ID_TRACKS: u32 = 0x1654_AE6B;
const ID_CUES: u32 = 0x1C53_BB6B;
const ID_CLUSTER: u32 = 0x1F43_B675;
const ID_BLOCK_GROUP: u32 = 0xA0;
const ID_SIMPLE_BLOCK: u32 = 0xA3;

const MAX_TRACK_NUMBER: u64 = (1_u64 << 56) - 2;
const MAX_TRACKS_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CUES_BYTES: u64 = 16 * 1024 * 1024;
const MAX_WALK_BYTES: usize = 8 * 1024 * 1024;
const MAX_WALK_BLOCKS: usize = 20_000;
const MAX_BLOCK_GROUP_EXTRA: u64 = 256 * 1024;
const MIN_GUESS: u64 = 64 * 1024;
const INIT_GUESS: u64 = 256 * 1024;
const MAX_GUESS: u64 = 2 * 1024 * 1024;
const FAR_REL_POS: u64 = 32 * 1024;

type Vint = (Option<u64>, usize);
type TrackMatch = (u64, Vec<u8>);
type GroupResult = (Vec<u8>, i16, bool);
/// A key picture, and how many ms it stands from where the index says.
type NearKey = (Vec<u8>, u64);

struct ElemHdr {
    id: u32,
    size: Option<u64>,
    len: usize,
}

struct BlockParts<'buf> {
    track: u64,
    rel_ts: i16,
    flags: u8,
    payload: &'buf [u8],
}

pub(crate) fn is_ebml(data: &[u8]) -> bool {
    data.get(0..4) == Some(&[0x1A, 0x45, 0xDF, 0xA3])
}

fn read_vint(buf: &[u8], pos: usize, max_len: usize, strip: bool) -> Option<Vint> {
    let first = *buf.get(pos)?;
    if first == 0 {
        return None;
    }
    let zeros = first.leading_zeros();
    let len = usize::try_from(zeros).ok()?.checked_add(1)?;
    let slice = (len <= max_len).then(|| buf.get(pos..pos.checked_add(len)?))??;
    let mask = if !strip {
        0xFF
    } else if len == 8 {
        0
    } else {
        (1_u8 << (7 - zeros)) - 1
    };
    let (mut val, mut ones) = (u64::from(first & mask), u64::from(mask));
    for &byte in slice.get(1..).unwrap_or(&[]) {
        val = (val << 8) | u64::from(byte);
        ones = (ones << 8) | 0xFF;
    }
    Some(((!(strip && val == ones)).then_some(val), len))
}

fn read_hdr(buf: &[u8], pos: usize) -> Option<ElemHdr> {
    let (id_opt, id_len) = read_vint(buf, pos, 4, false)?;
    let (size, sz_len) = read_vint(buf, pos.checked_add(id_len)?, 8, true)?;
    Some(ElemHdr {
        id: u32::try_from(id_opt?).ok()?,
        size,
        len: id_len.checked_add(sz_len)?,
    })
}

fn read_uint(data: &[u8]) -> Option<u64> {
    (!data.is_empty() && data.len() <= 8).then(|| {
        data.iter()
            .fold(0_u64, |acc, &byte| (acc << 8) | u64::from(byte))
    })
}

fn bounds(pos: usize, hdr_len: usize, size: u64, limit: usize) -> Option<(usize, usize)> {
    let start = pos.checked_add(hdr_len)?;
    let end = start.checked_add(usize::try_from(size).ok()?)?;
    (end <= limit).then_some((start, end))
}

fn iter_elems(data: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    let mut pos = 0_usize;
    std::iter::from_fn(move || {
        let hdr = read_hdr(data, pos)?;
        let (start, end) = bounds(pos, hdr.len, hdr.size?, data.len())?;
        pos = end;
        Some((hdr.id, data.get(start..end)?))
    })
}

fn ticks_to_ms(ticks: u64, scale_ns: u64) -> Option<u64> {
    let nanos = u128::from(ticks).checked_mul(u128::from(scale_ns))?;
    u64::try_from(nanos.checked_add(500_000)? / 1_000_000).ok()
}

fn trim_nul(raw: &[u8]) -> &[u8] {
    raw.iter()
        .position(|&byte| byte == 0)
        .map_or(raw, |nul| raw.get(..nul).unwrap_or(raw))
}

pub(crate) fn read_index(source: &impl Ranges, initial: &[u8]) -> Result<KeyPictures, Problem> {
    let ebml = read_hdr(initial, 0).ok_or(Problem::Broken)?;
    let ebml_size = ebml.size.ok_or(Problem::Broken)?;
    if ebml.id != ID_EBML || ebml_size > 64 * 1024 {
        return Err(Problem::Broken);
    }
    let (ebml_start, seg_pos) =
        bounds(0, ebml.len, ebml_size, initial.len()).ok_or(Problem::NoIndex)?;
    for (id, body) in iter_elems(initial.get(ebml_start..seg_pos).ok_or(Problem::Broken)?) {
        if id == 0x4282 && !matches!(trim_nul(body), b"matroska" | b"webm") {
            return Err(Problem::NotSupported);
        }
    }

    let seg = read_hdr(initial, seg_pos).ok_or(Problem::NoIndex)?;
    if seg.id != ID_SEGMENT {
        return Err(Problem::Broken);
    }
    let seg_data_pos = add_usize(seg_pos, seg.len)?;
    let seg_off = to_u64(seg_data_pos)?;
    let seg_end = seg.size.and_then(|size| seg_off.checked_add(size));

    let (mut seeks, mut seen_sh) = (HashMap::<u32, Vec<u64>>::new(), Vec::new());
    let (mut scale_ns, mut have_info) = (1_000_000_u64, false);
    let (mut track, mut cues_inline, mut pos) = (None, None, seg_data_pos);

    for _ in 0..2048 {
        let Some(hdr) = read_hdr(initial, pos) else {
            break;
        };
        if hdr.id == ID_CLUSTER {
            break;
        }
        let Some(size) = hdr.size else { break };
        if let Some((start, end)) = bounds(pos, hdr.len, size, initial.len())
            && let Some(body) = initial.get(start..end)
        {
            match hdr.id {
                ID_SEEK_HEAD => {
                    seen_sh.push(to_u64(pos)?);
                    parse_seek_head(body, &mut seeks);
                }
                ID_INFO => {
                    scale_ns = parse_info(body)?;
                    have_info = true;
                }
                ID_TRACKS => {
                    if size > MAX_TRACKS_BYTES {
                        return Err(Problem::Broken);
                    }
                    track = Some(parse_tracks(body)?);
                }
                ID_CUES => {
                    if size > MAX_CUES_BYTES {
                        return Err(Problem::Broken);
                    }
                    cues_inline = Some(body);
                }
                _ => {}
            }
            pos = end;
        } else {
            if matches!(hdr.id, ID_SEEK_HEAD | ID_INFO | ID_TRACKS | ID_CUES) {
                let rel = to_u64(pos)?.checked_sub(seg_off).ok_or(Problem::Broken)?;
                seeks.entry(hdr.id).or_default().push(rel);
            }
            break;
        }
    }

    let fetch = |abs, id, max, probe, miss| fetch_elem(source, initial, abs, id, max, probe, miss);

    // A second SeekHead costs a request, so it is only read when the first one leaves something open.
    let is_open = |id, is_here: bool| !is_here && !seeks.contains_key(&id);
    if (is_open(ID_INFO, have_info)
        || is_open(ID_TRACKS, track.is_some())
        || is_open(ID_CUES, cues_inline.is_some()))
        && let Some(list) = seeks.get(&ID_SEEK_HEAD).cloned()
    {
        for rel in list.into_iter().take(2) {
            let Some(abs) = seg_off.checked_add(rel) else {
                continue;
            };
            if seen_sh.contains(&abs) {
                continue;
            }
            seen_sh.push(abs);
            match fetch(abs, ID_SEEK_HEAD, 512 * 1024, 64 * 1024, Problem::NoIndex) {
                Ok(body) => parse_seek_head(&body, &mut seeks),
                Err(Problem::Unread) => return Err(Problem::Unread),
                Err(_) => {}
            }
        }
    }

    if !have_info && let Some(&rel) = seeks.get(&ID_INFO).and_then(|list| list.first()) {
        let abs = add_u64(seg_off, rel)?;
        scale_ns = parse_info(&fetch(
            abs,
            ID_INFO,
            2 * 1024 * 1024,
            64 * 1024,
            Problem::Broken,
        )?)?;
    }

    let (track_number, track_entry) = if let Some(found) = track {
        found
    } else {
        let rel = *seeks
            .get(&ID_TRACKS)
            .and_then(|list| list.first())
            .ok_or(Problem::NoIndex)?;
        let abs = add_u64(seg_off, rel)?;
        parse_tracks(&fetch(
            abs,
            ID_TRACKS,
            MAX_TRACKS_BYTES,
            256 * 1024,
            Problem::NoIndex,
        )?)?
    };

    let cues_owned = if cues_inline.is_some() {
        None
    } else {
        let rel = *seeks
            .get(&ID_CUES)
            .and_then(|list| list.first())
            .ok_or(Problem::NoIndex)?;
        let abs = add_u64(seg_off, rel)?;
        Some(fetch(
            abs,
            ID_CUES,
            MAX_CUES_BYTES,
            512 * 1024,
            Problem::NoIndex,
        )?)
    };

    let cues = cues_inline
        .or(cues_owned.as_deref())
        .ok_or(Problem::NoIndex)?;
    let points = parse_cues(cues, seg_off, seg_end, scale_ns, track_number)?;
    Ok(KeyPictures {
        points,
        track_entry,
        track_number,
        kind: Kind::Matroska {
            timestamp_scale_ns: scale_ns,
            guess_bytes: AtomicU64::new(INIT_GUESS),
        },
    })
}

fn fetch_elem(
    source: &impl Ranges,
    initial: &[u8],
    abs_off: u64,
    expected_id: u32,
    max_bytes: u64,
    probe: u64,
    missing: Problem,
) -> Result<Vec<u8>, Problem> {
    let owned;
    let first: &[u8] = if let Ok(start) = to_usize(abs_off)
        && let Some(slice) = initial.get(start..)
        && read_hdr(slice, 0).is_some()
    {
        slice
    } else {
        owned = read_checked(source, abs_off, probe.min(max_bytes.saturating_add(16)))?;
        if owned.is_empty() {
            return Err(missing);
        }
        &owned
    };
    let hdr = read_hdr(first, 0).ok_or(Problem::Broken)?;
    let size = hdr.size.ok_or(Problem::Broken)?;
    if hdr.id != expected_id || size > max_bytes {
        return Err(Problem::Broken);
    }
    finish_range(source, abs_off, first, hdr.len, to_usize(size)?, missing)
}

fn parse_seek_head(data: &[u8], out: &mut HashMap<u32, Vec<u64>>) {
    for (_, body) in iter_elems(data).filter(|(id, _)| *id == 0x4DBB).take(128) {
        let (mut key, mut off) = (None, None);
        for (sid, sbody) in iter_elems(body) {
            match sid {
                0x53AB => key = read_uint(sbody).and_then(|val| u32::try_from(val).ok()),
                0x53AC => off = read_uint(sbody),
                _ => {}
            }
        }
        if let (Some(id), Some(pos)) = (key, off) {
            out.entry(id).or_default().push(pos);
        }
    }
}

fn parse_info(data: &[u8]) -> Result<u64, Problem> {
    let mut scale_ns = 1_000_000_u64;
    for (id, body) in iter_elems(data) {
        if id == 0x002A_D7B1 {
            scale_ns = read_uint(body)
                .filter(|&val| val > 0)
                .ok_or(Problem::Broken)?;
        }
    }
    Ok(scale_ns)
}

fn parse_tracks(data: &[u8]) -> Result<TrackMatch, Problem> {
    let (mut chosen, mut pos, mut count) = (None, 0_usize, 0_usize);
    while pos < data.len() {
        let Some(hdr) = read_hdr(data, pos) else {
            break;
        };
        let size = hdr.size.ok_or(Problem::Broken)?;
        if hdr.id == 0xAE && size > MAX_TRACK_ENTRY_BYTES {
            return Err(Problem::Broken);
        }
        let (start, end) = bounds(pos, hdr.len, size, data.len()).ok_or(Problem::Broken)?;
        if hdr.id == 0xAE {
            count += 1;
            if count > 256 || to_u64(end - pos)? > MAX_TRACK_ENTRY_BYTES {
                return Err(Problem::Broken);
            }
            if chosen.is_none()
                && let Some(num) = inspect_video(data.get(start..end).ok_or(Problem::Broken)?)?
            {
                chosen = Some((num, data.get(pos..end).ok_or(Problem::Broken)?.to_vec()));
            }
        }
        pos = end;
    }
    chosen.ok_or(Problem::NotSupported)
}

fn inspect_video(body: &[u8]) -> Result<Option<u64>, Problem> {
    let (mut num, mut kind, mut enabled, mut attach, mut codec, mut dv5) =
        (None, None, true, false, None, false);
    for (id, slice) in iter_elems(body) {
        match id {
            0xD7 => num = read_uint(slice),
            0x83 => kind = read_uint(slice),
            0xB9 => enabled = read_uint(slice).unwrap_or(1) != 0,
            0x7446 => attach = true,
            0x86 => codec = Some(slice),
            0x41E4 if mapping_is_dv5(slice) => dv5 = true,
            _ => {}
        }
    }
    if kind != Some(1) || !enabled || attach {
        return Ok(None);
    }
    let track_num = num
        .filter(|&val| val > 0 && val <= MAX_TRACK_NUMBER)
        .ok_or(Problem::Broken)?;
    let codec_raw = trim_nul(codec.ok_or(Problem::NotSupported)?);
    let codec_str = std::str::from_utf8(codec_raw).map_err(|_| Problem::NotSupported)?;
    let ok = codec_str.starts_with("V_MPEG4/ISO/")
        || matches!(
            codec_str,
            "V_MPEGH/ISO/HEVC" | "V_AV1" | "V_VP9" | "V_VP8" | "V_MPEG2" | "V_MS/VFW/FOURCC"
        );
    if !ok || dv5 {
        return Err(Problem::NotSupported);
    }
    Ok(Some(track_num))
}

fn mapping_is_dv5(data: &[u8]) -> bool {
    let (mut add_type, mut extra) = (None, None);
    for (id, slice) in iter_elems(data) {
        match id {
            0x41E7 => add_type = read_uint(slice),
            0x41ED => extra = Some(slice),
            _ => {}
        }
    }
    matches!(add_type, Some(0x6476_6343 | 0x6476_7643)) && extra.is_some_and(is_dv_profile_5)
}

fn parse_cues(
    data: &[u8],
    seg_off: u64,
    seg_end: Option<u64>,
    scale_ns: u64,
    target_track: u64,
) -> Result<Vec<Point>, Problem> {
    let mut points = Vec::new();
    for (id, body) in iter_elems(data) {
        if id != 0xBB {
            continue;
        }
        // The first place that is inside the film counts. A broken file can name millions of them for one moment.
        let (mut cue_time, mut place) = (None, None);
        for (sid, sbody) in iter_elems(body) {
            if sid == 0xB3 {
                cue_time = read_uint(sbody);
            } else if sid == 0xB7 && place.is_none() {
                let (mut track, mut cluster, mut rel) = (None, None, None);
                for (pid, pbody) in iter_elems(sbody) {
                    match pid {
                        0xF7 => track = read_uint(pbody),
                        0xF1 => cluster = read_uint(pbody),
                        0xF0 => rel = read_uint(pbody),
                        _ => {}
                    }
                }
                if track == Some(target_track)
                    && let Some(pos) = cluster.and_then(|cluster| seg_off.checked_add(cluster))
                    && seg_end.is_none_or(|limit| pos < limit)
                    && let Some(extra) = rel.map_or(Some(NO_REL_POS), |val| {
                        u32::try_from(val).ok().filter(|&num| num != NO_REL_POS)
                    })
                {
                    place = Some((pos, extra));
                }
            }
        }
        let at_ms = cue_time.and_then(|ticks| ticks_to_ms(ticks, scale_ns));
        let (Some((pos, extra)), Some(at_ms)) = (place, at_ms) else {
            continue;
        };
        if points
            .last()
            .is_some_and(|prev: &Point| at_ms <= prev.at_ms)
        {
            continue;
        }
        if points.len() >= MAX_POINTS {
            return Err(Problem::Broken);
        }
        points.push(Point { at_ms, pos, extra });
    }
    Ok(points)
}

pub(crate) fn fetch_picture(
    source: &impl Ranges,
    point: Point,
    track: u64,
    scale_ns: u64,
    guess_bytes: &AtomicU64,
) -> Result<Vec<u8>, Problem> {
    let guess = guess_bytes
        .load(Ordering::Relaxed)
        .clamp(MIN_GUESS, MAX_GUESS);
    let coded = if point.extra == NO_REL_POS {
        walk_cluster(source, point.pos, point.at_ms, track, scale_ns, guess)?
    } else {
        fetch_by_rel_pos(source, point.pos, u64::from(point.extra), track, guess)?
    };
    let len = to_u64(coded.len())?;
    let next = len.saturating_add(len / 4).clamp(MIN_GUESS, MAX_GUESS);
    guess_bytes.store(next, Ordering::Relaxed);
    Ok(coded)
}

fn fetch_by_rel_pos(
    source: &impl Ranges,
    cluster_abs: u64,
    rel_pos: u64,
    track: u64,
    guess: u64,
) -> Result<Vec<u8>, Problem> {
    let (block_abs, initial) = if rel_pos <= FAR_REL_POS {
        let want = 16_u64.saturating_add(rel_pos).saturating_add(guess);
        let buf = read_checked(source, cluster_abs, want)?;
        let chdr = read_hdr(&buf, 0)
            .filter(|hdr| hdr.id == ID_CLUSTER)
            .ok_or(Problem::Broken)?;
        let in_buf = add_usize(chdr.len, to_usize(rel_pos)?)?;
        let slice = buf.get(in_buf..).ok_or(Problem::Broken)?.to_vec();
        (add_u64(cluster_abs, to_u64(in_buf)?)?, slice)
    } else {
        // Cluster begins far ahead of the block: read cluster header and block separately.
        let hdr_buf = read_checked(source, cluster_abs, 16)?;
        let chdr = read_hdr(&hdr_buf, 0)
            .filter(|hdr| hdr.id == ID_CLUSTER)
            .ok_or(Problem::Broken)?;
        let block_abs = add_u64(add_u64(cluster_abs, to_u64(chdr.len)?)?, rel_pos)?;
        (block_abs, read_checked(source, block_abs, guess)?)
    };

    let hdr = read_hdr(&initial, 0).ok_or(Problem::Broken)?;
    let max_elem = match hdr.id {
        ID_SIMPLE_BLOCK => MAX_PICTURE_BYTES + 16,
        ID_BLOCK_GROUP => MAX_PICTURE_BYTES + MAX_BLOCK_GROUP_EXTRA,
        _ => return Err(Problem::Broken),
    };
    let size = hdr
        .size
        .filter(|&val| val > 0 && val <= max_elem)
        .ok_or(Problem::Broken)?;
    let body = finish_range(
        source,
        block_abs,
        &initial,
        hdr.len,
        to_usize(size)?,
        Problem::Broken,
    )?;
    extract_any_block(hdr.id, &body, track)?
        .map(|(data, _, _)| data)
        .ok_or(Problem::Broken)
}

fn parse_block(body: &[u8]) -> Result<BlockParts<'_>, Problem> {
    let (track_opt, tlen) = read_vint(body, 0, 8, true).ok_or(Problem::Broken)?;
    let ts_end = add_usize(tlen, 2)?;
    let ts_slice = body.get(tlen..ts_end).ok_or(Problem::Broken)?;
    let ts_bytes: [u8; 2] = ts_slice.try_into().map_err(|_| Problem::Broken)?;
    let flags = *body.get(ts_end).ok_or(Problem::Broken)?;
    let payload = body.get(add_usize(ts_end, 1)?..).ok_or(Problem::Broken)?;
    Ok(BlockParts {
        track: track_opt.ok_or(Problem::Broken)?,
        rel_ts: i16::from_be_bytes(ts_bytes),
        flags,
        payload,
    })
}

fn checked_payload(parts: &BlockParts<'_>) -> Result<Vec<u8>, Problem> {
    if (parts.flags & 0x06) != 0 {
        return Err(Problem::NotSupported);
    }
    if parts.payload.is_empty() || to_u64(parts.payload.len())? > MAX_PICTURE_BYTES {
        return Err(Problem::Broken);
    }
    Ok(parts.payload.to_vec())
}

fn extract_any_block(id: u32, body: &[u8], track: u64) -> Result<Option<GroupResult>, Problem> {
    if id == ID_SIMPLE_BLOCK {
        let parts = parse_block(body)?;
        return (parts.track == track)
            .then(|| {
                Ok((
                    checked_payload(&parts)?,
                    parts.rel_ts,
                    (parts.flags & 0x80) != 0,
                ))
            })
            .transpose();
    }
    let (mut found, mut has_ref) = (None, false);
    for (cid, slice) in iter_elems(body) {
        if cid == 0xA1 {
            let parts = parse_block(slice)?;
            if parts.track == track {
                found = Some((checked_payload(&parts)?, parts.rel_ts));
            }
        } else if cid == 0xFB {
            has_ref = true;
        }
    }
    Ok(found.map(|(data, rel_ts)| (data, rel_ts, !has_ref)))
}

fn walk_cluster(
    source: &impl Ranges,
    cluster_abs: u64,
    target_ms: u64,
    track: u64,
    scale_ns: u64,
    guess: u64,
) -> Result<Vec<u8>, Problem> {
    // Nothing says how far into the cluster the picture stands, so every next piece is twice as long.
    let (mut buf, mut eof, mut step) = (Vec::new(), false, guess);
    let mut ensure = |buf: &mut Vec<u8>, need: usize| -> Result<bool, Problem> {
        if need > MAX_WALK_BYTES {
            return Err(Problem::Broken);
        }
        while buf.len() < need && !eof {
            let rem = to_u64(MAX_WALK_BYTES - buf.len())?;
            let want = to_u64(need - buf.len())?.max(step).min(rem);
            step = step.saturating_mul(2);
            let part = read_checked(source, add_u64(cluster_abs, to_u64(buf.len())?)?, want)?;
            if to_u64(part.len())? < want {
                eof = true;
            }
            buf.extend_from_slice(&part);
        }
        Ok(buf.len() >= need)
    };

    let _ = ensure(&mut buf, 12)?;
    let chdr = read_hdr(&buf, 0)
        .filter(|hdr| hdr.id == ID_CLUSTER)
        .ok_or(Problem::Broken)?;
    let mut pos = chdr.len;
    let cend = chdr
        .size
        .and_then(|size| usize::try_from(size).ok()?.checked_add(chdr.len));
    let (mut cluster_ts, mut blocks) = (None, 0_usize);
    // The times of some indexes are a little off. Then it is the key picture nearest to it.
    let mut nearest: Option<NearKey> = None;

    for _ in 0..40_000 {
        if cend.is_some_and(|limit| pos >= limit) {
            break;
        }
        let _ = ensure(&mut buf, pos.saturating_add(12).min(MAX_WALK_BYTES))?;
        let Some(hdr) = read_hdr(&buf, pos) else {
            break;
        };
        if matches!(
            hdr.id,
            ID_EBML | ID_SEGMENT | ID_SEEK_HEAD | ID_INFO | ID_TRACKS | ID_CLUSTER | ID_CUES
        ) {
            break;
        }
        let Some(size) = hdr.size else { break };
        let body_start = add_usize(pos, hdr.len)?;
        let elem_end = add_usize(body_start, to_usize(size)?)?;
        if elem_end > MAX_WALK_BYTES || cend.is_some_and(|limit| elem_end > limit) {
            break;
        }
        match hdr.id {
            0xE7 if size <= 8 && ensure(&mut buf, elem_end)? => {
                cluster_ts = buf.get(body_start..elem_end).and_then(read_uint);
            }
            ID_SIMPLE_BLOCK | ID_BLOCK_GROUP => {
                blocks += 1;
                if blocks > MAX_WALK_BLOCKS || !ensure(&mut buf, elem_end)? {
                    break;
                }
                let body = buf.get(body_start..elem_end).ok_or(Problem::Broken)?;
                if let Some((payload, rel_ts, is_key)) = extract_any_block(hdr.id, body, track)? {
                    let at_ms = cluster_ts
                        .and_then(|base| u64::try_from(i128::from(base) + i128::from(rel_ts)).ok())
                        .and_then(|ticks| ticks_to_ms(ticks, scale_ns));
                    let off_ms = at_ms.map_or(u64::MAX, |at| at.abs_diff(target_ms));
                    // Also when it is not marked as one: the index names it.
                    if off_ms == 0 {
                        return Ok(payload);
                    }
                    let is_nearer = nearest.as_ref().is_none_or(|(_, best)| off_ms < *best);
                    if is_key && is_nearer {
                        nearest = Some((payload, off_ms));
                    }
                    // Key pictures stand in the order of their times: after this one they are only further away.
                    let is_past = at_ms.is_none_or(|at| at > target_ms);
                    if is_past && nearest.is_some() && (is_key || !is_nearer) {
                        break;
                    }
                }
            }
            _ => {}
        }
        pos = elem_end;
    }
    nearest.map(|(payload, _)| payload).ok_or(Problem::Broken)
}
