use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use key_pictures::{KeyPictures, Problem, Ranges};

struct CountingRanges<'src> {
    data: &'src [u8],
    requests: AtomicUsize,
    bytes: AtomicU64,
}

impl<'src> CountingRanges<'src> {
    fn new(data: &'src [u8]) -> Self {
        Self {
            data,
            requests: AtomicUsize::new(0),
            bytes: AtomicU64::new(0),
        }
    }
}

impl Ranges for CountingRanges<'_> {
    fn read(&self, from: u64, len: u64) -> Result<Vec<u8>, Problem> {
        self.requests.fetch_add(1, Ordering::Relaxed);
        let start = usize::try_from(from).unwrap_or(usize::MAX);
        if start >= self.data.len() {
            return Ok(Vec::new());
        }
        let take = usize::try_from(len)
            .unwrap_or(usize::MAX)
            .min(self.data.len() - start);
        self.bytes.fetch_add(take as u64, Ordering::Relaxed);
        Ok(self.data.get(start..start + take).unwrap_or(&[]).to_vec())
    }
}

struct FailingRanges;

impl Ranges for FailingRanges {
    fn read(&self, _from: u64, _len: u64) -> Result<Vec<u8>, Problem> {
        Err(Problem::Unread)
    }
}

type Region = (u64, Vec<u8>);

/// Sparse virtual file backed by `(offset, bytes)` regions so tests can exercise multi-GB
/// offsets and large gaps without allocating gigabytes of RAM.
struct SparseRanges {
    total_len: u64,
    regions: Vec<Region>,
    requests: AtomicUsize,
    bytes: AtomicU64,
}

impl SparseRanges {
    fn new(total_len: u64, regions: Vec<Region>) -> Self {
        Self {
            total_len,
            regions,
            requests: AtomicUsize::new(0),
            bytes: AtomicU64::new(0),
        }
    }

    fn reset(&self) {
        self.requests.store(0, Ordering::Relaxed);
        self.bytes.store(0, Ordering::Relaxed);
    }

    fn requests(&self) -> usize {
        self.requests.load(Ordering::Relaxed)
    }
}

impl Ranges for SparseRanges {
    fn read(&self, from: u64, len: u64) -> Result<Vec<u8>, Problem> {
        self.requests.fetch_add(1, Ordering::Relaxed);
        if from >= self.total_len {
            return Ok(Vec::new());
        }
        let take = usize::try_from(len.min(self.total_len - from)).unwrap_or(0);
        let mut out = vec![0_u8; take];
        let req_end = from.saturating_add(take as u64);
        for (reg_start, reg_data) in &self.regions {
            let reg_end = reg_start.saturating_add(reg_data.len() as u64);
            let ov_start = from.max(*reg_start);
            let ov_end = req_end.min(reg_end);
            if ov_start < ov_end {
                let dst = usize::try_from(ov_start - from).unwrap_or(0);
                let src = usize::try_from(ov_start - reg_start).unwrap_or(0);
                let cnt = usize::try_from(ov_end - ov_start).unwrap_or(0);
                if let (Some(dst_slice), Some(src_slice)) =
                    (out.get_mut(dst..dst + cnt), reg_data.get(src..src + cnt))
                {
                    dst_slice.copy_from_slice(src_slice);
                }
            }
        }
        self.bytes.fetch_add(out.len() as u64, Ordering::Relaxed);
        Ok(out)
    }
}

// --- Tiny EBML / Matroska writer for synthetic tests ---

fn ebml_id(out: &mut Vec<u8>, id: u32) {
    let bytes = id.to_be_bytes();
    let skip = bytes.iter().take_while(|&&byte| byte == 0).count().min(3);
    if let Some(slice) = bytes.get(skip..) {
        out.extend_from_slice(slice);
    }
}

fn ebml_vint(out: &mut Vec<u8>, val: u64) {
    for len in 1_u32..=8 {
        let bits = 7 * len;
        if val < (1_u64 << bits) - 1 {
            let bytes = (val | (1_u64 << bits)).to_be_bytes();
            let start = usize::try_from(8 - len).unwrap_or(0);
            if let Some(slice) = bytes.get(start..) {
                out.extend_from_slice(slice);
            }
            return;
        }
    }
}

fn ebml_elem(id: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    ebml_id(&mut out, id);
    ebml_vint(&mut out, payload.len() as u64);
    out.extend_from_slice(payload);
    out
}

fn ebml_uint(id: u32, val: u64) -> Vec<u8> {
    let bytes = val.to_be_bytes();
    let skip = bytes.iter().take_while(|&&byte| byte == 0).count().min(7);
    ebml_elem(id, bytes.get(skip..).unwrap_or(&[0]))
}

fn mkv_ebml_header(doctype: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend(ebml_uint(0x4286, 1));
    body.extend(ebml_uint(0x42F7, 1));
    body.extend(ebml_uint(0x42F2, 4));
    body.extend(ebml_uint(0x42F3, 8));
    body.extend(ebml_elem(0x4282, doctype));
    body.extend(ebml_uint(0x4287, 4));
    body.extend(ebml_uint(0x4285, 2));
    ebml_elem(0x1A45_DFA3, &body)
}

fn mkv_segment_hdr() -> Vec<u8> {
    vec![
        0x18, 0x53, 0x80, 0x67, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
    ]
}

fn mkv_info(scale_ns: u64) -> Vec<u8> {
    ebml_elem(0x1549_A966, &ebml_uint(0x002A_D7B1, scale_ns))
}

fn mkv_track_entry(track_num: u64, track_type: u64, codec_id: &[u8], extra: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend(ebml_uint(0xD7, track_num));
    body.extend(ebml_uint(0x73C5, track_num));
    body.extend(ebml_uint(0x83, track_type));
    body.extend(ebml_elem(0x86, codec_id));
    body.extend_from_slice(extra);
    ebml_elem(0xAE, &body)
}

fn mkv_simple_block(track_num: u64, rel_ts: i16, flags: u8, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    ebml_vint(&mut body, track_num);
    body.extend_from_slice(&rel_ts.to_be_bytes());
    body.push(flags);
    body.extend_from_slice(payload);
    ebml_elem(0xA3, &body)
}

fn mkv_block_group(track_num: u64, rel_ts: i16, payload: &[u8], is_key: bool) -> Vec<u8> {
    let mut block = Vec::new();
    ebml_vint(&mut block, track_num);
    block.extend_from_slice(&rel_ts.to_be_bytes());
    block.push(0x00);
    block.extend_from_slice(payload);
    let mut group = ebml_elem(0xA1, &block);
    if !is_key {
        group.extend(ebml_elem(0xFB, &[0xFF]));
    }
    ebml_elem(0xA0, &group)
}

type CueTarget = (u64, u64, Option<u64>);

fn mkv_cue_point(time: u64, positions: &[CueTarget]) -> Vec<u8> {
    let mut body = ebml_uint(0xB3, time);
    for &(track, cluster_pos, rel_pos) in positions {
        let mut pos_body = Vec::new();
        pos_body.extend(ebml_uint(0xF7, track));
        // Fixed 4-byte cluster position keeps CuePoint length independent of the final offset.
        let pos32 = u32::try_from(cluster_pos).unwrap_or(0);
        pos_body.extend(ebml_elem(0xF1, &pos32.to_be_bytes()));
        if let Some(rel) = rel_pos {
            pos_body.extend(ebml_uint(0xF0, rel));
        }
        body.extend(ebml_elem(0xB7, &pos_body));
    }
    ebml_elem(0xBB, &body)
}

fn mkv_seek_head(entries: &[(u32, u64)]) -> Vec<u8> {
    let mut body = Vec::new();
    for &(id, pos) in entries {
        let mut seek_id_bytes = Vec::new();
        ebml_id(&mut seek_id_bytes, id);
        let mut seek = ebml_elem(0x53AB, &seek_id_bytes);
        let pos32 = u32::try_from(pos).unwrap_or(0);
        seek.extend(ebml_elem(0x53AC, &pos32.to_be_bytes()));
        body.extend(ebml_elem(0x4DBB, &seek));
    }
    ebml_elem(0x114D_9B74, &body)
}

fn mkv_dv_mapping(add_type: u32, profile: u8) -> Vec<u8> {
    let mut mapping = ebml_uint(0x41E7, u64::from(add_type));
    let extra = [1_u8, 0, profile << 1, 0];
    mapping.extend(ebml_elem(0x41ED, &extra));
    ebml_elem(0x41E4, &mapping)
}

fn extract_wrapped_frame(buf: &[u8]) -> Option<Vec<u8>> {
    let cluster_pos = buf
        .windows(4)
        .position(|win| win == [0x1F, 0x43, 0xB6, 0x75])?;
    let mut pos = cluster_pos + 4;
    let clen = usize::try_from(buf.get(pos)?.leading_zeros()).ok()? + 1;
    pos += clen;
    assert_eq!(buf.get(pos..pos + 3)?, &[0xE7, 0x81, 0x00]);
    pos += 3;
    assert_eq!(*buf.get(pos)?, 0xA3);
    pos += 1;
    let slen = usize::try_from(buf.get(pos)?.leading_zeros()).ok()? + 1;
    pos += slen;
    let tlen = usize::try_from(buf.get(pos)?.leading_zeros()).ok()? + 1;
    pos += tlen + 3;
    Some(buf.get(pos..)?.to_vec())
}

// --- Tiny MP4 writer for synthetic tests ---

fn mp4_box(tag: [u8; 4], body: &[u8]) -> Vec<u8> {
    let total = u32::try_from(8 + body.len()).unwrap_or(0);
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(&tag);
    out.extend_from_slice(body);
    out
}

fn mp4_full_box(tag: [u8; 4], version: u8, body: &[u8]) -> Vec<u8> {
    let mut full = vec![version, 0, 0, 0];
    full.extend_from_slice(body);
    mp4_box(tag, &full)
}

fn mp4_visual_sample_entry(codec: [u8; 4], width: u16, height: u16, children: &[u8]) -> Vec<u8> {
    let mut body = vec![0_u8; 78];
    if let Some(slice) = body.get_mut(6..8) {
        slice.copy_from_slice(&1_u16.to_be_bytes());
    }
    if let Some(slice) = body.get_mut(24..26) {
        slice.copy_from_slice(&width.to_be_bytes());
    }
    if let Some(slice) = body.get_mut(26..28) {
        slice.copy_from_slice(&height.to_be_bytes());
    }
    body.extend_from_slice(children);
    mp4_box(codec, &body)
}

fn mp4_video_trak(
    timescale: u32,
    sample_entry: &[u8],
    stts: &[(u32, u32)],
    stss: Option<&[u32]>,
    stsc: &[(u32, u32)],
    stsz_or_stz2: Vec<u8>,
    stco_or_co64: Vec<u8>,
) -> Vec<u8> {
    let mut mdhd = vec![0_u8; 20];
    if let Some(slice) = mdhd.get_mut(8..12) {
        slice.copy_from_slice(&timescale.to_be_bytes());
    }
    let mdhd_box = mp4_full_box(*b"mdhd", 0, &mdhd);

    let mut hdlr = vec![0_u8; 21];
    if let Some(slice) = hdlr.get_mut(4..8) {
        slice.copy_from_slice(b"vide");
    }
    let hdlr_box = mp4_full_box(*b"hdlr", 0, &hdlr);

    let mut stsd_body = 1_u32.to_be_bytes().to_vec();
    stsd_body.extend_from_slice(sample_entry);
    let stsd_box = mp4_full_box(*b"stsd", 0, &stsd_body);

    let mut stts_body = u32::try_from(stts.len())
        .unwrap_or(0)
        .to_be_bytes()
        .to_vec();
    for &(cnt, delta) in stts {
        stts_body.extend_from_slice(&cnt.to_be_bytes());
        stts_body.extend_from_slice(&delta.to_be_bytes());
    }
    let stts_box = mp4_full_box(*b"stts", 0, &stts_body);

    let mut stsc_body = u32::try_from(stsc.len())
        .unwrap_or(0)
        .to_be_bytes()
        .to_vec();
    for &(first_chunk, spc) in stsc {
        stsc_body.extend_from_slice(&first_chunk.to_be_bytes());
        stsc_body.extend_from_slice(&spc.to_be_bytes());
        stsc_body.extend_from_slice(&1_u32.to_be_bytes());
    }
    let stsc_box = mp4_full_box(*b"stsc", 0, &stsc_body);

    let mut stbl = Vec::new();
    stbl.extend(stsd_box);
    stbl.extend(stts_box);
    if let Some(sync) = stss {
        let mut stss_body = u32::try_from(sync.len())
            .unwrap_or(0)
            .to_be_bytes()
            .to_vec();
        for &num in sync {
            stss_body.extend_from_slice(&num.to_be_bytes());
        }
        stbl.extend(mp4_full_box(*b"stss", 0, &stss_body));
    }
    stbl.extend(stsc_box);
    stbl.extend(stsz_or_stz2);
    stbl.extend(stco_or_co64);

    let minf = mp4_box(*b"minf", &mp4_box(*b"stbl", &stbl));
    let mut mdia = Vec::new();
    mdia.extend(mdhd_box);
    mdia.extend(hdlr_box);
    mdia.extend(minf);
    mp4_box(*b"trak", &mp4_box(*b"mdia", &mdia))
}

fn mp4_stsz_table(sizes: &[u32]) -> Vec<u8> {
    let mut body = 0_u32.to_be_bytes().to_vec();
    body.extend_from_slice(&u32::try_from(sizes.len()).unwrap_or(0).to_be_bytes());
    for &size in sizes {
        body.extend_from_slice(&size.to_be_bytes());
    }
    mp4_full_box(*b"stsz", 0, &body)
}

fn mp4_stco(offsets: &[u32]) -> Vec<u8> {
    let mut body = u32::try_from(offsets.len())
        .unwrap_or(0)
        .to_be_bytes()
        .to_vec();
    for &off in offsets {
        body.extend_from_slice(&off.to_be_bytes());
    }
    mp4_full_box(*b"stco", 0, &body)
}

// --- Tests ---

#[test]
fn mkv_without_cue_relative_position_exact_match_and_nearest_key() {
    let mut tracks_body = mkv_track_entry(1, 2, b"A_AAC", &[]);
    tracks_body.extend(mkv_track_entry(2, 1, b"V_MPEG4/ISO/AVC", &[]));

    let mut cluster_one = ebml_uint(0xE7, 1000);
    cluster_one.extend(mkv_simple_block(1, 0, 0x80, b"AUDIO"));
    cluster_one.extend(mkv_simple_block(2, 0, 0x00, b"NONKEY_AT_1000"));
    cluster_one.extend(mkv_simple_block(2, 40, 0x80, b"EXACT_MATCH_1040"));

    let mut cluster_two = ebml_uint(0xE7, 3000);
    cluster_two.extend(mkv_simple_block(2, 0, 0x00, b"NOT_KEY"));
    cluster_two.extend(mkv_simple_block(2, 40, 0x80, b"FIRST_KEY"));
    cluster_two.extend(mkv_simple_block(2, 80, 0x80, b"SECOND_KEY"));

    let sh_probe = mkv_seek_head(&[(0x1C53_BB6B, 0)]);
    let sh_len = sh_probe.len();

    let mut final_seg = sh_probe;
    final_seg.extend(mkv_info(1_000_000));
    final_seg.extend(ebml_elem(0x1654_AE6B, &tracks_body));
    let c1_pos = final_seg.len() as u64;
    final_seg.extend(ebml_elem(0x1F43_B675, &cluster_one));
    let c2_pos = final_seg.len() as u64;
    final_seg.extend(ebml_elem(0x1F43_B675, &cluster_two));
    let mut final_cues = mkv_cue_point(1040, &[(2, c1_pos, None)]);
    final_cues.extend(mkv_cue_point(3500, &[(2, c2_pos, None)]));
    let exact_cues_pos = final_seg.len() as u64;
    let exact_sh = mkv_seek_head(&[(0x1C53_BB6B, exact_cues_pos)]);
    assert_eq!(exact_sh.len(), sh_len);
    final_seg[..sh_len].copy_from_slice(&exact_sh);
    final_seg.extend(ebml_elem(0x1C53_BB6B, &final_cues));

    let mut file = mkv_ebml_header(b"matroska");
    file.extend(mkv_segment_hdr());
    file.extend(final_seg);

    let source = CountingRanges::new(&file);
    let idx = KeyPictures::read(&source).expect("read mkv without CueRelativePosition");
    assert_eq!(idx.len(), 2);
    assert_eq!(idx.at_ms(0), Some(1040));
    assert_eq!(idx.at_ms(1), Some(3500));

    let pic_zero = idx.one(&source, 0).expect("pic 0");
    assert_eq!(
        extract_wrapped_frame(&pic_zero.file).expect("frame"),
        b"EXACT_MATCH_1040"
    );
    let pic_one = idx.one(&source, 1).expect("pic 1");
    assert_eq!(
        extract_wrapped_frame(&pic_one.file).expect("frame"),
        b"SECOND_KEY"
    );
}

#[test]
fn mkv_block_group_with_and_without_relative_position() {
    let tracks = ebml_elem(0x1654_AE6B, &mkv_track_entry(1, 1, b"V_VP8", &[]));
    let info = mkv_info(1_000_000);

    let ts_elem = ebml_uint(0xE7, 2000);
    let bg_nonkey = mkv_block_group(1, 0, b"NONKEY_BG", false);
    let bg_key = mkv_block_group(1, 40, b"KEY_BG_PAYLOAD", true);
    let rel_pos_of_key = (ts_elem.len() + bg_nonkey.len()) as u64;
    let mut cbody = Vec::new();
    cbody.extend(&ts_elem);
    cbody.extend(&bg_nonkey);
    cbody.extend(&bg_key);
    let cluster = ebml_elem(0x1F43_B675, &cbody);

    let cues_with_rel = ebml_elem(
        0x1C53_BB6B,
        &mkv_cue_point(2040, &[(1, 0, Some(rel_pos_of_key))]),
    );
    let cues_without_rel = ebml_elem(0x1C53_BB6B, &mkv_cue_point(2999, &[(1, 0, None)]));

    for (cues_template, use_rel, expected_ms) in
        [(cues_with_rel, true, 2040), (cues_without_rel, false, 2999)]
    {
        let cluster_pos = (info.len() + tracks.len() + cues_template.len()) as u64;
        let cues = ebml_elem(
            0x1C53_BB6B,
            &mkv_cue_point(
                expected_ms,
                &[(1, cluster_pos, use_rel.then_some(rel_pos_of_key))],
            ),
        );
        assert_eq!(cues.len(), cues_template.len());
        let mut file = mkv_ebml_header(b"matroska");
        file.extend(mkv_segment_hdr());
        file.extend(&info);
        file.extend(&tracks);
        file.extend(&cues);
        file.extend(&cluster);

        let source = CountingRanges::new(&file);
        let idx = KeyPictures::read(&source).expect("read BlockGroup mkv");
        let pic = idx.one(&source, 0).expect("fetch BlockGroup");
        assert_eq!(
            extract_wrapped_frame(&pic.file).expect("frame"),
            b"KEY_BG_PAYLOAD"
        );
    }
}

#[test]
fn mkv_header_stripping_travels_byte_for_byte_and_decodes_with_ffmpeg() {
    let mp4 = std::fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/films/h264-faststart.mp4"),
    )
    .expect("read h264-faststart.mp4");
    let full_frame = &mp4[6487..6487 + 1926];
    let stripped_prefix = &full_frame[..4];
    let stored_payload = &full_frame[4..];

    let avcc_pos = mp4.windows(4).position(|win| win == b"avcC").expect("avcC");
    let avcc_size = u32::from_be_bytes(mp4[avcc_pos - 4..avcc_pos].try_into().unwrap()) as usize;
    let avcc_body = &mp4[avcc_pos + 4..avcc_pos - 4 + avcc_size];

    let mut comp = ebml_uint(0x4254, 3);
    comp.extend(ebml_elem(0x4255, stripped_prefix));
    let content_enc = ebml_elem(0x6240, &ebml_elem(0x5034, &comp));
    let content_encs = ebml_elem(0x6D80, &content_enc);
    let mut video = ebml_uint(0xB0, 192);
    video.extend(ebml_uint(0xBA, 108));
    let mut extra = ebml_elem(0x63A2, avcc_body);
    extra.extend(ebml_elem(0xE0, &video));
    extra.extend(&content_encs);
    let track_entry = mkv_track_entry(1, 1, b"V_MPEG4/ISO/AVC", &extra);

    let info = mkv_info(1_000_000);
    let tracks = ebml_elem(0x1654_AE6B, &track_entry);
    let ts_elem = ebml_uint(0xE7, 0);
    let simple_blk = mkv_simple_block(1, 0, 0x80, stored_payload);
    let rel_pos = ts_elem.len() as u64;
    let mut cbody = ts_elem;
    cbody.extend(simple_blk);
    let cluster = ebml_elem(0x1F43_B675, &cbody);

    let cues_len = ebml_elem(0x1C53_BB6B, &mkv_cue_point(0, &[(1, 1000, Some(rel_pos))])).len();
    let cluster_pos = (info.len() + tracks.len() + cues_len) as u64;
    let cues = ebml_elem(
        0x1C53_BB6B,
        &mkv_cue_point(0, &[(1, cluster_pos, Some(rel_pos))]),
    );
    assert_eq!(cues.len(), cues_len);

    let mut file = mkv_ebml_header(b"matroska");
    file.extend(mkv_segment_hdr());
    file.extend(info);
    file.extend(tracks);
    file.extend(cues);
    file.extend(cluster);

    let source = CountingRanges::new(&file);
    let idx = KeyPictures::read(&source).expect("read header-stripped mkv");
    let pic = idx.one(&source, 0).expect("fetch header-stripped frame");
    assert_eq!(pic.picture_bytes, stored_payload.len() as u64);
    assert_eq!(
        extract_wrapped_frame(&pic.file).expect("frame"),
        stored_payload
    );
    assert!(
        pic.file
            .windows(track_entry.len())
            .any(|win| win == track_entry.as_slice()),
        "TrackEntry must travel byte-for-byte"
    );

    let has_ffmpeg = Command::new("ffmpeg")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if has_ffmpeg {
        let mut child = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "matroska",
                "-i",
                "pipe:0",
                "-frames:v",
                "1",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn ffmpeg");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(&pic.file)
            .expect("write");
        let output = child.wait_with_output().expect("wait");
        assert!(
            output.status.success(),
            "ffmpeg failed on header-stripped mkv: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout.len(), 192 * 108 * 3);
    }
}

#[test]
fn mkv_dolby_vision_profile_5_rejected_and_profile_8_accepted() {
    for &(add_type, profile, expect_ok) in &[
        (0x6476_6343_u32, 5_u8, false),
        (0x6476_7643_u32, 5_u8, false),
        (0x6476_6343_u32, 8_u8, true),
        (0x6476_7643_u32, 7_u8, true),
    ] {
        let track_entry = mkv_track_entry(
            1,
            1,
            b"V_MPEGH/ISO/HEVC",
            &mkv_dv_mapping(add_type, profile),
        );
        let info = mkv_info(1_000_000);
        let tracks = ebml_elem(0x1654_AE6B, &track_entry);
        let ts_elem = ebml_uint(0xE7, 0);
        let rel = ts_elem.len() as u64;
        let mut cbody = ts_elem;
        cbody.extend(mkv_simple_block(1, 0, 0x80, b"HEVC_FRAME"));
        let cluster = ebml_elem(0x1F43_B675, &cbody);
        let cues_len = ebml_elem(0x1C53_BB6B, &mkv_cue_point(0, &[(1, 1000, Some(rel))])).len();
        let cpos = (info.len() + tracks.len() + cues_len) as u64;
        let cues = ebml_elem(0x1C53_BB6B, &mkv_cue_point(0, &[(1, cpos, Some(rel))]));
        assert_eq!(cues.len(), cues_len);

        let mut file = mkv_ebml_header(b"matroska");
        file.extend(mkv_segment_hdr());
        file.extend(info);
        file.extend(tracks);
        file.extend(cues);
        file.extend(cluster);

        let res = KeyPictures::read(&CountingRanges::new(&file));
        if expect_ok {
            assert!(res.is_ok(), "profile {profile} should succeed");
        } else {
            assert_eq!(res.unwrap_err(), Problem::NotSupported);
        }
    }
}

#[test]
fn mkv_track_selection_two_video_tracks_disabled_attachment_and_subtitle_cues() {
    let mut tracks_body = mkv_track_entry(1, 1, b"V_THEORA", &ebml_uint(0xB9, 0));
    tracks_body.extend(mkv_track_entry(2, 1, b"V_THEORA", &ebml_uint(0x7446, 99)));
    tracks_body.extend(mkv_track_entry(3, 1, b"V_MPEG2", &[]));
    tracks_body.extend(mkv_track_entry(4, 1, b"V_AV1", &[]));
    tracks_body.extend(mkv_track_entry(5, 17, b"S_TEXT/UTF8", &[]));

    let info = mkv_info(1_000_000);
    let tracks = ebml_elem(0x1654_AE6B, &tracks_body);
    let ts_elem = ebml_uint(0xE7, 500);
    let sb_sub = mkv_simple_block(5, 0, 0x80, b"SUBTITLE");
    let sb_v3 = mkv_simple_block(3, 0, 0x80, b"TRACK3_VIDEO");
    let sb_v4 = mkv_simple_block(4, 0, 0x80, b"TRACK4_VIDEO");
    let rel_v3 = (ts_elem.len() + sb_sub.len()) as u64;
    let rel_v4 = rel_v3 + sb_v3.len() as u64;
    let mut cbody = ts_elem;
    cbody.extend(sb_sub);
    cbody.extend(sb_v3);
    cbody.extend(sb_v4);
    let cluster = ebml_elem(0x1F43_B675, &cbody);

    let cues_template = ebml_elem(
        0x1C53_BB6B,
        &[
            mkv_cue_point(100, &[(5, 1000, Some(0))]),
            mkv_cue_point(
                500,
                &[
                    (5, 1000, Some(0)),
                    (3, 1000, Some(rel_v3)),
                    (4, 1000, Some(rel_v4)),
                ],
            ),
            mkv_cue_point(900, &[(5, 1000, Some(0))]),
        ]
        .concat(),
    );
    let cpos = (info.len() + tracks.len() + cues_template.len()) as u64;
    let cues = ebml_elem(
        0x1C53_BB6B,
        &[
            mkv_cue_point(100, &[(5, cpos, Some(0))]),
            mkv_cue_point(
                500,
                &[
                    (5, cpos, Some(0)),
                    (3, cpos, Some(rel_v3)),
                    (4, cpos, Some(rel_v4)),
                ],
            ),
            mkv_cue_point(900, &[(5, cpos, Some(0))]),
        ]
        .concat(),
    );
    assert_eq!(cues.len(), cues_template.len());

    let mut file = mkv_ebml_header(b"matroska");
    file.extend(mkv_segment_hdr());
    file.extend(info);
    file.extend(tracks);
    file.extend(cues);
    file.extend(cluster);

    let source = CountingRanges::new(&file);
    let idx = KeyPictures::read(&source).expect("read multi-track mkv");
    assert_eq!(idx.len(), 1);
    assert_eq!(idx.at_ms(0), Some(500));
    let pic = idx.one(&source, 0).expect("fetch track 3");
    assert_eq!(
        extract_wrapped_frame(&pic.file).expect("frame"),
        b"TRACK3_VIDEO"
    );
}

#[test]
fn mkv_secondary_seekhead_far_rel_pos_adaptive_guess_and_no_tail_scan() {
    let ebml = mkv_ebml_header(b"matroska");
    let seg = mkv_segment_hdr();
    let seg_data_off = (ebml.len() + seg.len()) as u64;

    let sh2_rel: u64 = 2 * 1024 * 1024;
    let cues_rel: u64 = 3 * 1024 * 1024;
    let c1_rel: u64 = 1024 * 1024;
    let c2_rel: u64 = 1_536 * 1024;
    let c3_rel: u64 = 2_500 * 1024;

    let sh1 = mkv_seek_head(&[(0x114D_9B74, sh2_rel)]);
    let sh2 = mkv_seek_head(&[(0x1C53_BB6B, cues_rel)]);
    let info = mkv_info(1_000_000);
    let tracks = ebml_elem(0x1654_AE6B, &mkv_track_entry(1, 1, b"V_MPEG4/ISO/ASP", &[]));

    let mut head = Vec::new();
    head.extend(&ebml);
    head.extend(&seg);
    head.extend(&sh1);
    head.extend(&info);
    head.extend(&tracks);

    let far_rel: u64 = 100 * 1024;
    let c1_hdr = vec![
        0x1F, 0x43, 0xB6, 0x75, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
    ];
    let sb1 = mkv_simple_block(1, 0, 0x80, b"FAR_BLOCK_DATA");

    let big_frame_1 = vec![0xAB_u8; 300 * 1024];
    let ts2 = ebml_uint(0xE7, 2000);
    let rel2 = ts2.len() as u64;
    let mut cluster2_body = ts2;
    cluster2_body.extend(mkv_simple_block(1, 0, 0x80, &big_frame_1));
    let cluster2 = ebml_elem(0x1F43_B675, &cluster2_body);

    let big_frame_2 = vec![0xCD_u8; 340 * 1024];
    let ts3 = ebml_uint(0xE7, 4000);
    let rel3 = ts3.len() as u64;
    let mut cluster3_body = ts3;
    cluster3_body.extend(mkv_simple_block(1, 0, 0x80, &big_frame_2));
    let cluster3 = ebml_elem(0x1F43_B675, &cluster3_body);

    let cues = ebml_elem(
        0x1C53_BB6B,
        &[
            mkv_cue_point(0, &[(1, c1_rel, Some(far_rel))]),
            mkv_cue_point(2000, &[(1, c2_rel, Some(rel2))]),
            mkv_cue_point(4000, &[(1, c3_rel, Some(rel3))]),
        ]
        .concat(),
    );

    let source = SparseRanges::new(
        4 * 1024 * 1024,
        vec![
            (0, head),
            (seg_data_off + c1_rel, c1_hdr.clone()),
            (seg_data_off + c1_rel + c1_hdr.len() as u64 + far_rel, sb1),
            (seg_data_off + c2_rel, cluster2),
            (seg_data_off + sh2_rel, sh2),
            (seg_data_off + c3_rel, cluster3),
            (seg_data_off + cues_rel, cues.clone()),
        ],
    );

    let idx = KeyPictures::read(&source).expect("index via secondary SeekHead");
    assert_eq!(source.requests(), 3, "head + SeekHead2 + Cues = 3 requests");
    assert_eq!(idx.len(), 3);

    source.reset();
    let pic_zero = idx.one(&source, 0).expect("far rel_pos");
    assert_eq!(source.requests(), 2);
    assert_eq!(
        extract_wrapped_frame(&pic_zero.file).expect("frame"),
        b"FAR_BLOCK_DATA"
    );

    source.reset();
    let pic_one = idx.one(&source, 1).expect("300 KB frame");
    assert_eq!(source.requests(), 2);
    assert_eq!(pic_one.picture_bytes, 300 * 1024);

    source.reset();
    let pic_two = idx.one(&source, 2).expect("340 KB frame");
    assert_eq!(source.requests(), 1);
    assert_eq!(pic_two.picture_bytes, 340 * 1024);

    let mut no_sh_head = Vec::new();
    no_sh_head.extend(&ebml);
    no_sh_head.extend(&seg);
    no_sh_head.extend(&info);
    no_sh_head.extend(&tracks);
    let no_sh_source = SparseRanges::new(
        4 * 1024 * 1024,
        vec![(0, no_sh_head), (seg_data_off + cues_rel, cues)],
    );
    assert_eq!(
        KeyPictures::read(&no_sh_source).unwrap_err(),
        Problem::NoIndex
    );
    assert_eq!(no_sh_source.requests(), 1, "must not probe tail for Cues");
}

#[test]
fn mp4_cover_art_skip_dv_profiles_stz2_co64_and_64bit_mdat() {
    let ftyp = mp4_box(*b"ftyp", b"isom\0\0\0\0isom");
    let mdat_off = ftyp.len() as u64;
    let mdat_size: u64 = 5 * 1024 * 1024 * 1024;
    let mut mdat_hdr = Vec::new();
    mdat_hdr.extend_from_slice(&1_u32.to_be_bytes());
    mdat_hdr.extend_from_slice(b"mdat");
    mdat_hdr.extend_from_slice(&mdat_size.to_be_bytes());
    let sample_off = mdat_off + 16 + 4_500_000_000_u64;
    let sample_bytes = b"SAMPLE_AT_4.5GB_OFFSET".to_vec();

    let cover_entry = mp4_visual_sample_entry(*b"jpeg", 320, 320, &[]);
    let cover_trak = mp4_video_trak(
        1000,
        &cover_entry,
        &[(1, 1000)],
        Some(&[1]),
        &[(1, 1)],
        mp4_stsz_table(&[500]),
        mp4_stco(&[100]),
    );

    let avcc = mp4_box(*b"avcC", &[1, 0x42, 0x00, 0x1E, 0xFF, 0xE0, 0x00]);
    let dv8 = mp4_box(*b"dvcC", &[1, 0, 8 << 1, 0]);
    let mut avc_children = avcc;
    avc_children.extend(dv8);
    let real_entry = mp4_visual_sample_entry(*b"avc1", 192, 108, &avc_children);

    let mut stz2_body = vec![0, 0, 0, 16];
    stz2_body.extend_from_slice(&1_u32.to_be_bytes());
    let sample_len_u16 = u16::try_from(sample_bytes.len()).expect("len u16");
    stz2_body.extend_from_slice(&sample_len_u16.to_be_bytes());
    let stz2 = mp4_full_box(*b"stz2", 0, &stz2_body);

    let mut co64_body = 1_u32.to_be_bytes().to_vec();
    co64_body.extend_from_slice(&sample_off.to_be_bytes());
    let co64 = mp4_full_box(*b"co64", 0, &co64_body);

    let real_trak = mp4_video_trak(
        1000,
        &real_entry,
        &[(1, 1000)],
        Some(&[1]),
        &[(1, 1)],
        stz2,
        co64,
    );
    let mut moov_body = cover_trak;
    moov_body.extend(real_trak);
    let moov = mp4_box(*b"moov", &moov_body);
    let moov_off = mdat_off + mdat_size;

    let source = SparseRanges::new(
        moov_off + moov.len() as u64,
        vec![
            (0, [ftyp.clone(), mdat_hdr].concat()),
            (sample_off, sample_bytes.clone()),
            (moov_off, moov),
        ],
    );

    let idx = KeyPictures::read(&source).expect("index 5 GiB MP4");
    assert_eq!(source.requests(), 2, "initial + moov = 2 requests");
    assert_eq!(idx.len(), 1);
    source.reset();
    let pic = idx.one(&source, 0).expect("fetch 64-bit sample");
    assert_eq!(source.requests(), 1);
    assert_eq!(
        extract_wrapped_frame(&pic.file).expect("frame"),
        sample_bytes
    );

    for box_tag in [*b"dvcC", *b"dvvC"] {
        let mut children = mp4_box(*b"hvcC", &[1, 2, 3, 4]);
        children.extend(mp4_box(box_tag, &[1, 0, 5 << 1, 0]));
        let entry = mp4_visual_sample_entry(*b"dvh1", 192, 108, &children);
        let trak = mp4_video_trak(
            1000,
            &entry,
            &[(1, 1000)],
            Some(&[1]),
            &[(1, 1)],
            mp4_stsz_table(&[10]),
            mp4_stco(&[100]),
        );
        let file = [ftyp.clone(), mp4_box(*b"moov", &trak)].concat();
        assert_eq!(
            KeyPictures::read(&CountingRanges::new(&file)).unwrap_err(),
            Problem::NotSupported
        );
    }

    let no_stss_trak = mp4_video_trak(
        1000,
        &real_entry,
        &[(1, 1000)],
        None,
        &[(1, 1)],
        mp4_stsz_table(&[10]),
        mp4_stco(&[100]),
    );
    let no_stss_file = [ftyp.clone(), mp4_box(*b"moov", &no_stss_trak)].concat();
    assert_eq!(
        KeyPictures::read(&CountingRanges::new(&no_stss_file)).unwrap_err(),
        Problem::NoIndex
    );

    let mdat_zero = [ftyp, vec![0, 0, 0, 0, b'm', b'd', b'a', b't', 1, 2, 3, 4]].concat();
    assert_eq!(
        KeyPictures::read(&CountingRanges::new(&mdat_zero)).unwrap_err(),
        Problem::NoIndex
    );
}

#[test]
fn containers_errors_limits_and_memory_footprint() {
    for raw in [
        b"RIFF\x20\x00\x00\x00AVI LIST".as_slice(),
        b"\x47\x40\x00\x10\x00\x00\x00\x00\x00\x00\x00\x00",
        b"OggS\x00\x02\x00\x00\x00\x00\x00\x00",
    ] {
        assert_eq!(
            KeyPictures::read(&CountingRanges::new(raw)).unwrap_err(),
            Problem::NotSupported
        );
    }

    let bad_ebml = [mkv_ebml_header(b"other"), mkv_segment_hdr()].concat();
    assert_eq!(
        KeyPictures::read(&CountingRanges::new(&bad_ebml)).unwrap_err(),
        Problem::NotSupported
    );

    assert_eq!(
        KeyPictures::read(&FailingRanges).unwrap_err(),
        Problem::Unread
    );

    let ftyp = mp4_box(*b"ftyp", b"isom\0\0\0\0isom");
    let huge_size = (49 * 1024 * 1024_u32).to_be_bytes();
    let mut huge_moov = ftyp.clone();
    huge_moov.extend_from_slice(&huge_size);
    huge_moov.extend_from_slice(b"moov");
    assert_eq!(
        KeyPictures::read(&CountingRanges::new(&huge_moov)).unwrap_err(),
        Problem::Broken
    );

    let mut huge_te_hdr = Vec::new();
    ebml_id(&mut huge_te_hdr, 0xAE);
    ebml_vint(&mut huge_te_hdr, 1024 * 1024 + 10);
    let mut huge_tracks = Vec::new();
    ebml_id(&mut huge_tracks, 0x1654_AE6B);
    ebml_vint(&mut huge_tracks, huge_te_hdr.len() as u64);
    huge_tracks.extend(huge_te_hdr);
    let bad_te_mkv = [mkv_ebml_header(b"matroska"), mkv_segment_hdr(), huge_tracks].concat();
    assert_eq!(
        KeyPictures::read(&CountingRanges::new(&bad_te_mkv)).unwrap_err(),
        Problem::Broken
    );

    let avcc = mp4_box(*b"avcC", &[1, 0x42, 0x00, 0x1E]);
    let entry = mp4_visual_sample_entry(*b"avc1", 192, 108, &avcc);
    let mut huge_stss = (200_001_u32).to_be_bytes().to_vec();
    huge_stss.resize(4 + 200_001 * 4, 0);
    let stsz_const = mp4_full_box(
        *b"stsz",
        0,
        &[10_u32.to_be_bytes(), 200_001_u32.to_be_bytes()].concat(),
    );
    let mut stbl = mp4_full_box(
        *b"stsd",
        0,
        &[1_u32.to_be_bytes().as_slice(), &entry].concat(),
    );
    stbl.extend(mp4_full_box(
        *b"stts",
        0,
        &[
            1_u32.to_be_bytes(),
            200_001_u32.to_be_bytes(),
            1_u32.to_be_bytes(),
        ]
        .concat(),
    ));
    stbl.extend(mp4_full_box(*b"stss", 0, &huge_stss));
    stbl.extend(mp4_full_box(
        *b"stsc",
        0,
        &[
            1_u32.to_be_bytes(),
            1_u32.to_be_bytes(),
            200_001_u32.to_be_bytes(),
            1_u32.to_be_bytes(),
        ]
        .concat(),
    ));
    stbl.extend(stsz_const);
    stbl.extend(mp4_stco(&[100]));
    let mut mdia = mp4_full_box(
        *b"mdhd",
        0,
        &[vec![0; 8], 1000_u32.to_be_bytes().to_vec(), vec![0; 8]].concat(),
    );
    mdia.extend(mp4_full_box(
        *b"hdlr",
        0,
        &[vec![0; 4], b"vide".to_vec(), vec![0; 13]].concat(),
    ));
    mdia.extend(mp4_box(*b"minf", &mp4_box(*b"stbl", &stbl)));
    let huge_pts_mp4 = [
        ftyp.clone(),
        mp4_box(*b"moov", &mp4_box(*b"trak", &mp4_box(*b"mdia", &mdia))),
    ]
    .concat();
    assert_eq!(
        KeyPictures::read(&CountingRanges::new(&huge_pts_mp4)).unwrap_err(),
        Problem::Broken
    );

    let sync: Vec<u32> = (1..=5000).collect();
    let stsz_5k = mp4_full_box(
        *b"stsz",
        0,
        &[100_u32.to_be_bytes(), 5000_u32.to_be_bytes()].concat(),
    );
    let trak_5k = mp4_video_trak(
        1000,
        &entry,
        &[(5000, 2000)],
        Some(&sync),
        &[(1, 5000)],
        stsz_5k,
        mp4_stco(&[100]),
    );
    let mp4_5k = [ftyp, mp4_box(*b"moov", &trak_5k)].concat();
    let src_5k = CountingRanges::new(&mp4_5k);
    let idx_5k = KeyPictures::read(&src_5k).expect("5000-point index");
    assert_eq!(idx_5k.len(), 5000);
    assert_eq!(idx_5k.at_ms(4999), Some(4999 * 2000));
    assert_eq!(idx_5k.one(&src_5k, 5000).unwrap_err(), Problem::Broken);
    let approx_mem = std::mem::size_of::<KeyPictures>() + 5000 * 24 + 128;
    assert!(approx_mem < 200 * 1024);
    println!(
        "MEMORY 5000 points: size_of::<KeyPictures>()={} + 5000*24=120000 + TrackEntry(~70 B) ~= {} B",
        std::mem::size_of::<KeyPictures>(),
        std::mem::size_of::<KeyPictures>() + 5000 * 24 + 70
    );
}

#[test]
fn mkv_cluster_walk_limits_bytes_and_blocks() {
    let tracks = ebml_elem(0x1654_AE6B, &mkv_track_entry(1, 1, b"V_VP8", &[]));
    let info = mkv_info(1_000_000);
    let mut cbody = ebml_uint(0xE7, 0);
    let tiny_audio = mkv_simple_block(2, 0, 0x80, b"x");
    for _ in 0..20_005 {
        cbody.extend_from_slice(&tiny_audio);
    }
    let cluster = ebml_elem(0x1F43_B675, &cbody);
    let cues_len = ebml_elem(0x1C53_BB6B, &mkv_cue_point(0, &[(1, 1000, None)])).len();
    let cpos = (info.len() + tracks.len() + cues_len) as u64;
    let cues = ebml_elem(0x1C53_BB6B, &mkv_cue_point(0, &[(1, cpos, None)]));
    assert_eq!(cues.len(), cues_len);
    let file = [
        mkv_ebml_header(b"matroska"),
        mkv_segment_hdr(),
        info,
        tracks,
        cues,
        cluster,
    ]
    .concat();
    let src = CountingRanges::new(&file);
    let idx = KeyPictures::read(&src).expect("read index");
    assert_eq!(idx.one(&src, 0).unwrap_err(), Problem::Broken);

    let ebml = mkv_ebml_header(b"matroska");
    let seg = mkv_segment_hdr();
    let seg_off = (ebml.len() + seg.len()) as u64;
    let tracks2 = ebml_elem(0x1654_AE6B, &mkv_track_entry(1, 1, b"V_VP8", &[]));
    let info2 = mkv_info(1_000_000);
    let c2_rel = 100_000_u64;
    let cues2 = ebml_elem(0x1C53_BB6B, &mkv_cue_point(0, &[(1, c2_rel, None)]));
    let mut c2_hdr = vec![
        0x1F, 0x43, 0xB6, 0x75, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
    ];
    ebml_id(&mut c2_hdr, 0xEC);
    ebml_vint(&mut c2_hdr, 9 * 1024 * 1024);
    let sparse = SparseRanges::new(
        12 * 1024 * 1024,
        vec![
            (0, [ebml, seg, info2, tracks2, cues2].concat()),
            (seg_off + c2_rel, c2_hdr),
        ],
    );
    let idx2 = KeyPictures::read(&sparse).expect("read sparse index");
    assert_eq!(idx2.one(&sparse, 0).unwrap_err(), Problem::Broken);
}

#[test]
fn mkv_long_cluster_still_gives_the_key_block_met_on_the_way() {
    let head = |cues: &[u8]| {
        [
            mkv_ebml_header(b"matroska"),
            mkv_segment_hdr(),
            mkv_info(1_000_000),
            ebml_elem(0x1654_AE6B, &mkv_track_entry(1, 1, b"V_VP8", &[])),
            cues.to_vec(),
        ]
        .concat()
    };
    let cluster_rel = 100_000_u64;
    // The index says 0 ms, the picture stands at 40 ms, and more than can be walked follows it.
    let cues = ebml_elem(0x1C53_BB6B, &mkv_cue_point(0, &[(1, cluster_rel, None)]));
    let seg_off = (mkv_ebml_header(b"matroska").len() + mkv_segment_hdr().len()) as u64;
    let mut cluster = vec![
        0x1F, 0x43, 0xB6, 0x75, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
    ];
    cluster.extend(ebml_uint(0xE7, 0));
    cluster.extend(mkv_simple_block(1, 40, 0x80, b"KEY_A_LITTLE_LATER"));
    ebml_id(&mut cluster, 0xEC);
    ebml_vint(&mut cluster, 9 * 1024 * 1024);
    let source = SparseRanges::new(
        12 * 1024 * 1024,
        vec![(0, head(&cues)), (seg_off + cluster_rel, cluster)],
    );
    let index = KeyPictures::read(&source).expect("read index");
    let picture = index
        .one(&source, 0)
        .expect("the key block before the limit");
    assert_eq!(
        extract_wrapped_frame(&picture.file).expect("frame"),
        b"KEY_A_LITTLE_LATER"
    );
}

/// A film of one block of time from `at_ms` on, and an index that says there is a key picture in it at `cue_ms`.
fn mkv_of_one_cluster(cue_ms: u64, at_ms: u64, blocks: &[Vec<u8>]) -> Vec<u8> {
    let head = [
        mkv_info(1_000_000),
        ebml_elem(0x1654_AE6B, &mkv_track_entry(1, 1, b"V_VP8", &[])),
    ]
    .concat();
    let cues = |pos: u64| ebml_elem(0x1C53_BB6B, &mkv_cue_point(cue_ms, &[(1, pos, None)]));
    let cluster_pos = (head.len() + cues(0).len()) as u64;
    let cluster = [ebml_uint(0xE7, at_ms), blocks.concat()].concat();
    [
        mkv_ebml_header(b"matroska"),
        mkv_segment_hdr(),
        head,
        cues(cluster_pos),
        ebml_elem(0x1F43_B675, &cluster),
    ]
    .concat()
}

fn the_only_picture(source: &impl Ranges) -> Option<Vec<u8>> {
    let index = KeyPictures::read(source).ok()?;
    let picture = index.one(source, 0).ok()?;
    extract_wrapped_frame(&picture.file)
}

/// Pictures of a film: how many ms after 10 s, whether it is a key picture, what is in it.
type Pictures<'data> = &'data [(i16, bool, &'data [u8])];

/// The picture that comes out of a film with these pictures and a lot of sound behind them, and how much was read for it.
fn picture_at(cue_ms: u64, pictures: Pictures<'_>) -> (Option<Vec<u8>>, u64) {
    let mut blocks: Vec<Vec<u8>> = pictures
        .iter()
        .map(|&(rel_ts, is_key, data)| {
            mkv_simple_block(1, rel_ts, if is_key { 0x80 } else { 0 }, data)
        })
        .collect();
    let sound = mkv_simple_block(2, 0, 0x80, &vec![7; 100_000]);
    blocks.resize(pictures.len() + 60, sound);
    let film = mkv_of_one_cluster(cue_ms, 10_000, &blocks);
    let source = CountingRanges::new(&film);
    let picture = the_only_picture(&source);
    (picture, source.bytes.load(Ordering::Relaxed))
}

#[test]
fn mkv_what_the_index_names_exactly_is_taken_whatever_else_stands_there() {
    let two_keys: Pictures<'_> = &[(0, true, b"BEFORE"), (83, true, b"NAMED")];
    // Some files do not mark every picture that can stand alone.
    let unmarked: Pictures<'_> = &[
        (0, true, b"BEFORE"),
        (5000, false, b"NAMED"),
        (25_000, true, b"AFTER"),
    ];
    for (cue_ms, pictures) in [(10_083, two_keys), (15_000, unmarked)] {
        let (picture, read) = picture_at(cue_ms, pictures);
        assert_eq!(picture.unwrap(), b"NAMED");
        assert!(read < 1024 * 1024, "{read} bytes for one small picture");
    }
}

#[test]
fn mkv_with_an_index_that_is_a_little_off_the_nearest_key_picture_is_taken() {
    let around: Pictures<'_> = &[
        (0, true, b"FAR_BEFORE"),
        (4850, true, b"NEAR"),
        (4892, false, b"-"),
        (5017, false, b"-"),
        (5160, false, b"-"),
        (32_000, true, b"FAR_AFTER"),
    ];
    let after: Pictures<'_> = &[(0, true, b"FAR_BEFORE"), (5040, true, b"NEAR")];
    let only_after: Pictures<'_> = &[(5040, true, b"NEAR")];
    for pictures in [around, after, only_after] {
        let (picture, read) = picture_at(15_000, pictures);
        assert_eq!(picture.unwrap(), b"NEAR");
        assert!(read < 1024 * 1024, "{read} bytes for one small picture");
    }
}

#[test]
fn mkv_second_seekhead_is_left_alone_when_the_first_one_says_enough() {
    let cues_rel = 3 * 1024 * 1024_u64;
    let second_rel = 2 * 1024 * 1024_u64;
    let head = [
        mkv_ebml_header(b"matroska"),
        mkv_segment_hdr(),
        mkv_seek_head(&[(0x114D_9B74, second_rel), (0x1C53_BB6B, cues_rel)]),
        mkv_info(1_000_000),
        ebml_elem(0x1654_AE6B, &mkv_track_entry(1, 1, b"V_VP8", &[])),
    ]
    .concat();
    let seg_off = (mkv_ebml_header(b"matroska").len() + mkv_segment_hdr().len()) as u64;
    let source = SparseRanges::new(
        4 * 1024 * 1024,
        vec![
            (0, head),
            (seg_off + second_rel, mkv_seek_head(&[])),
            (
                seg_off + cues_rel,
                ebml_elem(0x1C53_BB6B, &mkv_cue_point(0, &[(1, 1_000_000, None)])),
            ),
        ],
    );
    let index = KeyPictures::read(&source).expect("read index");
    assert_eq!(index.len(), 1);
    assert_eq!(source.requests(), 2, "the head and the Cues, nothing else");
}

#[test]
fn mp4_one_odd_key_sample_costs_only_its_own_place() {
    let entry = mp4_visual_sample_entry(*b"avc1", 192, 108, &mp4_box(*b"avcC", &[1, 0x42, 0, 30]));
    let trak = mp4_video_trak(
        1000,
        &entry,
        &[(4, 1000)],
        Some(&[1, 2, 3, 4]),
        &[(1, 4)],
        mp4_stsz_table(&[10, 0, 9 * 1024 * 1024, 20]),
        mp4_stco(&[100]),
    );
    let file = [
        mp4_box(*b"ftyp", b"isom\0\0\0\0isom"),
        mp4_box(*b"moov", &trak),
    ]
    .concat();
    let index = KeyPictures::read(&CountingRanges::new(&file)).expect("read index");
    assert_eq!(index.len(), 2);
    assert_eq!((index.at_ms(0), index.at_ms(1)), (Some(0), Some(3000)));
}

/// A long index, asked for by whoever remembers the longest piece of it that was wanted at once.
struct LongestPiece<'src> {
    data: &'src [u8],
    longest: AtomicU64,
}

impl Ranges for LongestPiece<'_> {
    fn read(&self, from: u64, len: u64) -> Result<Vec<u8>, Problem> {
        self.longest.fetch_max(len, Ordering::Relaxed);
        CountingRanges::new(self.data).read(from, len)
    }
}

#[test]
fn a_long_index_is_read_in_pieces_so_that_it_is_never_there_twice() {
    let entry = mp4_visual_sample_entry(*b"avc1", 192, 108, &mp4_box(*b"avcC", &[1, 0x42, 0, 30]));
    let trak = mp4_video_trak(
        1000,
        &entry,
        &[(3, 1000)],
        Some(&[1, 3]),
        &[(1, 3)],
        mp4_stsz_table(&[10, 20, 30]),
        mp4_stco(&[100]),
    );
    // The picture track stands behind 20 MB of something else, so every byte has to be in its place.
    let moov = [mp4_box(*b"free", &vec![0; 20 * 1024 * 1024]), trak].concat();
    let file = [
        mp4_box(*b"ftyp", b"isom\0\0\0\0isom"),
        mp4_box(*b"moov", &moov),
    ]
    .concat();
    let source = LongestPiece {
        data: &file,
        longest: AtomicU64::new(0),
    };
    let index = KeyPictures::read(&source).expect("read index");
    assert_eq!((index.at_ms(0), index.at_ms(1)), (Some(0), Some(2000)));
    assert!(source.longest.load(Ordering::Relaxed) <= 8 * 1024 * 1024);

    // Cut off in the middle there is none.
    let cut = file.get(..15 * 1024 * 1024).expect("a part of it");
    assert_eq!(
        KeyPictures::read(&CountingRanges::new(cut)).unwrap_err(),
        Problem::NoIndex
    );
}

#[test]
fn mp4_an_index_that_does_not_say_how_long_it_is_takes_few_questions_too() {
    let entry = mp4_visual_sample_entry(*b"avc1", 192, 108, &mp4_box(*b"avcC", &[1, 0x42, 0, 30]));
    let trak = mp4_video_trak(
        1000,
        &entry,
        &[(3, 1000)],
        Some(&[1, 3]),
        &[(1, 3)],
        mp4_stsz_table(&[10, 20, 30]),
        mp4_stco(&[100]),
    );
    let mut moov = [mp4_box(*b"free", &vec![0; 20 * 1024 * 1024]), trak].concat();
    moov.splice(..0, *b"\0\0\0\0moov");
    let file = [mp4_box(*b"ftyp", b"isom\0\0\0\0isom"), moov].concat();
    let source = CountingRanges::new(&file);
    let index = KeyPictures::read(&source).expect("read index");
    assert_eq!((index.at_ms(0), index.at_ms(1)), (Some(0), Some(2000)));
    let asked = source.requests.load(Ordering::Relaxed);
    assert!(asked <= 5, "{asked} questions");
    let source = LongestPiece {
        data: &file,
        longest: AtomicU64::new(0),
    };
    KeyPictures::read(&source).expect("read index");
    assert!(source.longest.load(Ordering::Relaxed) <= 8 * 1024 * 1024);
}

#[test]
fn mp4_a_long_row_of_boxes_is_not_walked_to_its_end() {
    let box_len = 512 * 1024 + 1_u32;
    let start = 16_u64;
    let mut regions = vec![(0, mp4_box(*b"ftyp", b"isom\0\0\0\0"))];
    for number in 0..79 {
        let header = [&box_len.to_be_bytes()[..], b"free"].concat();
        regions.push((start + number * u64::from(box_len), header));
    }
    let source = SparseRanges::new(start + 79 * u64::from(box_len), regions);
    assert_eq!(KeyPictures::read(&source).unwrap_err(), Problem::NoIndex);
    let asked = source.requests();
    assert!(asked <= 20, "{asked} questions");
}
