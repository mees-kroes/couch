use crate::{MAX_TRACK_ENTRY_BYTES, Problem, to_u64};

/// Fixed EBML header (`matroska` v4/2), unknown-size Segment, and Info (`TimestampScale` 1 ms).
const MKV_PREFIX: &[u8] = &[
    0x1A, 0x45, 0xDF, 0xA3, 0xA3, 0x42, 0x86, 0x81, 0x01, 0x42, 0xF7, 0x81, 0x01, 0x42, 0xF2, 0x81,
    0x04, 0x42, 0xF3, 0x81, 0x08, 0x42, 0x82, 0x88, b'm', b'a', b't', b'r', b'o', b's', b'k', b'a',
    0x42, 0x87, 0x81, 0x04, 0x42, 0x85, 0x81, 0x02, 0x18, 0x53, 0x80, 0x67, 0x01, 0xFF, 0xFF, 0xFF,
    0xFF, 0xFF, 0xFF, 0xFF, 0x15, 0x49, 0xA9, 0x66, 0x87, 0x2A, 0xD7, 0xB1, 0x83, 0x0F, 0x42, 0x40,
];

/// Build a Matroska `TrackEntry` element for an MP4/MOV video track.
pub(crate) fn build_mp4_track_entry(
    codec_id: &str,
    codec_private: Option<&[u8]>,
    width: u16,
    height: u16,
) -> Result<Vec<u8>, Problem> {
    let mut video = Vec::with_capacity(12);
    push_uint(&mut video, 0xB0, u64::from(width))?;
    push_uint(&mut video, 0xBA, u64::from(height))?;

    let mut body = Vec::with_capacity(64 + codec_private.map_or(0, <[u8]>::len));
    push_uint(&mut body, 0xD7, 1)?; // TrackNumber
    push_uint(&mut body, 0x73C5, 1)?; // TrackUID
    push_uint(&mut body, 0x83, 1)?; // TrackType = video
    push_elem(&mut body, 0x86, codec_id.as_bytes())?; // CodecID
    if let Some(raw_priv) = codec_private {
        push_elem(&mut body, 0x63A2, raw_priv)?; // CodecPrivate
    }
    push_elem(&mut body, 0xE0, &video)?; // Video

    let mut entry = Vec::with_capacity(body.len() + 12);
    push_elem(&mut entry, 0xAE, &body)?; // TrackEntry
    if to_u64(entry.len())? > MAX_TRACK_ENTRY_BYTES {
        return Err(Problem::Broken);
    }
    Ok(entry)
}

/// Wrap one coded key picture with its `TrackEntry` into a minimal Matroska file.
pub(crate) fn wrap_picture(
    track_entry: &[u8],
    track_number: u64,
    coded_picture: &[u8],
) -> Result<Vec<u8>, Problem> {
    let mut track_vint = Vec::with_capacity(8);
    push_vint(&mut track_vint, track_number)?;
    let block_len = track_vint
        .len()
        .checked_add(3)
        .and_then(|val| val.checked_add(coded_picture.len()))
        .ok_or(Problem::Broken)?;

    let mut block_hdr = Vec::with_capacity(16);
    push_id(&mut block_hdr, 0xA3); // SimpleBlock
    push_vint(&mut block_hdr, to_u64(block_len)?)?;
    block_hdr.extend_from_slice(&track_vint);
    // Relative timestamp 0 and keyframe flag set with no lacing.
    block_hdr.extend_from_slice(&[0x00, 0x00, 0x80]);

    let ts_zero: &[u8] = &[0xE7, 0x81, 0x00]; // Cluster Timestamp = 0
    let cluster_len = ts_zero
        .len()
        .checked_add(block_hdr.len())
        .and_then(|val| val.checked_add(coded_picture.len()))
        .ok_or(Problem::Broken)?;

    let cap = MKV_PREFIX.len() + 32 + track_entry.len() + coded_picture.len();
    let mut out = Vec::with_capacity(cap);
    out.extend_from_slice(MKV_PREFIX);
    push_elem(&mut out, 0x1654_AE6B, track_entry)?; // Tracks
    push_id(&mut out, 0x1F43_B675); // Cluster
    push_vint(&mut out, to_u64(cluster_len)?)?;
    out.extend_from_slice(ts_zero);
    out.extend_from_slice(&block_hdr);
    out.extend_from_slice(coded_picture);
    Ok(out)
}

fn push_id(out: &mut Vec<u8>, id: u32) {
    let bytes = id.to_be_bytes();
    let skip = bytes.iter().take_while(|&&byte| byte == 0).count().min(3);
    if let Some(slice) = bytes.get(skip..) {
        out.extend_from_slice(slice);
    }
}

fn push_vint(out: &mut Vec<u8>, val: u64) -> Result<(), Problem> {
    for len in 1_u32..=8 {
        let bits = 7 * len;
        if val < (1_u64 << bits) - 1 {
            let bytes = (val | (1_u64 << bits)).to_be_bytes();
            let start = usize::try_from(8 - len).map_err(|_| Problem::Broken)?;
            out.extend_from_slice(bytes.get(start..).ok_or(Problem::Broken)?);
            return Ok(());
        }
    }
    Err(Problem::Broken)
}

fn push_elem(out: &mut Vec<u8>, id: u32, payload: &[u8]) -> Result<(), Problem> {
    push_id(out, id);
    push_vint(out, to_u64(payload.len())?)?;
    out.extend_from_slice(payload);
    Ok(())
}

fn push_uint(out: &mut Vec<u8>, id: u32, val: u64) -> Result<(), Problem> {
    let bytes = val.to_be_bytes();
    let skip = bytes.iter().take_while(|&&byte| byte == 0).count().min(7);
    push_elem(out, id, bytes.get(skip..).ok_or(Problem::Broken)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MAX_PICTURE_BYTES, WRAPPED_BYTES_MAX};

    #[test]
    fn the_biggest_picture_there_can_be_still_fits() {
        let entry = vec![0; usize::try_from(MAX_TRACK_ENTRY_BYTES).unwrap()];
        let coded = vec![0; usize::try_from(MAX_PICTURE_BYTES).unwrap()];
        let film = wrap_picture(&entry, (1 << 56) - 2, &coded).unwrap();
        assert!(film.len() <= WRAPPED_BYTES_MAX, "{} bytes", film.len());
    }
}
