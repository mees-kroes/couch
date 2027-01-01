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

    fn reset(&self) {
        self.requests.store(0, Ordering::Relaxed);
        self.bytes.store(0, Ordering::Relaxed);
    }

    fn requests(&self) -> usize {
        self.requests.load(Ordering::Relaxed)
    }

    fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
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
        let out = self.data.get(start..start + take).unwrap_or(&[]).to_vec();
        self.bytes.fetch_add(out.len() as u64, Ordering::Relaxed);
        Ok(out)
    }
}

fn film_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("films")
        .join(name)
}

fn load_film(name: &str) -> Result<Vec<u8>, std::io::Error> {
    std::fs::read(film_path(name))
}

type Vint = (Option<u64>, usize);
type ElemHdr = (u32, Option<u64>, usize);

fn read_vint_test(buf: &[u8], pos: usize, strip: bool) -> Option<Vint> {
    let first = *buf.get(pos)?;
    let zeros = first.leading_zeros();
    let len = usize::try_from(zeros).ok()? + 1;
    let slice = buf.get(pos..pos + len)?;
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

fn read_hdr_test(buf: &[u8], pos: usize) -> Option<ElemHdr> {
    let (id_opt, id_len) = read_vint_test(buf, pos, false)?;
    let (size, sz_len) = read_vint_test(buf, pos + id_len, true)?;
    Some((u32::try_from(id_opt?).ok()?, size, id_len + sz_len))
}

/// Extract the single `SimpleBlock` payload from a wrapped Matroska file and check its structure.
fn parse_wrapped_mkv(buf: &[u8]) -> Option<Vec<u8>> {
    let (ebml_id, ebml_sz, ebml_hdr) = read_hdr_test(buf, 0)?;
    assert_eq!(ebml_id, 0x1A45_DFA3);
    let ebml_end = ebml_hdr + usize::try_from(ebml_sz?).ok()?;
    assert!(
        buf.get(ebml_hdr..ebml_end)?
            .windows(8)
            .any(|win| win == b"matroska")
    );

    let (seg_id, seg_sz, seg_hdr) = read_hdr_test(buf, ebml_end)?;
    assert_eq!(seg_id, 0x1853_8067);
    assert_eq!(seg_sz, None, "Segment must have unknown size");

    let mut pos = ebml_end + seg_hdr;
    let (mut saw_info, mut saw_tracks) = (false, false);
    let mut coded_frame: Option<Vec<u8>> = None;

    while pos < buf.len() {
        let (id, size, hdr) = read_hdr_test(buf, pos)?;
        let start = pos + hdr;
        let end = start + usize::try_from(size?).ok()?;
        match id {
            0x1549_A966 => {
                let (ts_id, ts_sz, ts_hdr) = read_hdr_test(buf, start)?;
                assert_eq!(ts_id, 0x002A_D7B1);
                let ts_end = start + ts_hdr + usize::try_from(ts_sz?).ok()?;
                let scale = buf
                    .get(start + ts_hdr..ts_end)?
                    .iter()
                    .fold(0_u64, |acc, &byte| (acc << 8) | u64::from(byte));
                assert_eq!(scale, 1_000_000);
                saw_info = true;
            }
            0x1654_AE6B => {
                let (te_id, te_sz, te_hdr) = read_hdr_test(buf, start)?;
                assert_eq!(te_id, 0xAE);
                assert_eq!(start + te_hdr + usize::try_from(te_sz?).ok()?, end);
                saw_tracks = true;
            }
            0x1F43_B675 => {
                let (ts_id, ts_sz, ts_hdr) = read_hdr_test(buf, start)?;
                assert_eq!(ts_id, 0xE7);
                let ts_end = start + ts_hdr + usize::try_from(ts_sz?).ok()?;
                assert!(
                    buf.get(start + ts_hdr..ts_end)?
                        .iter()
                        .all(|&byte| byte == 0)
                );

                let (sb_id, sb_sz, sb_hdr) = read_hdr_test(buf, ts_end)?;
                assert_eq!(sb_id, 0xA3);
                let sb_start = ts_end + sb_hdr;
                let sb_end = sb_start + usize::try_from(sb_sz?).ok()?;
                assert_eq!(sb_end, end);

                let (_track, tlen) = read_vint_test(buf, sb_start, true)?;
                assert_eq!(buf.get(sb_start + tlen..sb_start + tlen + 2)?, &[0, 0]);
                let flags = *buf.get(sb_start + tlen + 2)?;
                assert_eq!(flags & 0x80, 0x80, "keyframe flag must be set");
                assert_eq!(flags & 0x06, 0x00, "no lacing allowed");
                coded_frame = Some(buf.get(sb_start + tlen + 3..sb_end)?.to_vec());
            }
            other => {
                assert_eq!(other, 0, "unexpected element 0x{other:X}");
            }
        }
        pos = end;
    }

    assert!(saw_info && saw_tracks);
    coded_frame
}

struct SampleSpec {
    name: &'static str,
    is_mp4: bool,
    ref_mp4: &'static str,
    /// `(pts_ms, ref_mp4_pos, packet_size)` from `ffprobe -show_entries packet=pts_time,flags,pos,size`.
    packets: [(u64, usize, usize); 4],
}

const SAMPLES: &[SampleSpec] = &[
    SampleSpec {
        name: "h264.mkv",
        is_mp4: false,
        ref_mp4: "h264-faststart.mp4",
        packets: [
            (0, 6487, 1926),
            (2000, 22536, 1771),
            (4000, 42981, 1685),
            (6000, 61062, 1977),
        ],
    },
    SampleSpec {
        name: "h264-faststart.mp4",
        is_mp4: true,
        ref_mp4: "h264-faststart.mp4",
        packets: [
            (0, 6487, 1926),
            (2000, 22536, 1771),
            (4000, 42981, 1685),
            (6000, 61062, 1977),
        ],
    },
    SampleSpec {
        name: "h264-tailmoov.mp4",
        is_mp4: true,
        ref_mp4: "h264-tailmoov.mp4",
        packets: [
            (0, 48, 1926),
            (2000, 16097, 1771),
            (4000, 36542, 1685),
            (6000, 54623, 1977),
        ],
    },
    SampleSpec {
        name: "hevc10.mkv",
        is_mp4: false,
        ref_mp4: "hevc10.mp4",
        packets: [
            (0, 5672, 1159),
            (2000, 14649, 1648),
            (4000, 26058, 1505),
            (6000, 36965, 1878),
        ],
    },
    SampleSpec {
        name: "hevc10.mp4",
        is_mp4: true,
        ref_mp4: "hevc10.mp4",
        packets: [
            (0, 5672, 1159),
            (2000, 14649, 1648),
            (4000, 26058, 1505),
            (6000, 36965, 1878),
        ],
    },
    SampleSpec {
        name: "av1.mkv",
        is_mp4: false,
        ref_mp4: "av1.mp4",
        packets: [
            (0, 1650, 970),
            (2000, 11829, 1001),
            (4000, 23687, 1007),
            (6000, 34803, 1091),
        ],
    },
    SampleSpec {
        name: "av1.mp4",
        is_mp4: true,
        ref_mp4: "av1.mp4",
        packets: [
            (0, 1650, 970),
            (2000, 11829, 1001),
            (4000, 23687, 1007),
            (6000, 34803, 1091),
        ],
    },
    SampleSpec {
        name: "vp9.webm",
        is_mp4: false,
        ref_mp4: "vp9.mp4",
        packets: [
            (0, 1642, 2172),
            (2000, 18027, 2610),
            (4000, 39028, 2563),
            (6000, 58076, 2965),
        ],
    },
    SampleSpec {
        name: "vp9.mp4",
        is_mp4: true,
        ref_mp4: "vp9.mp4",
        packets: [
            (0, 1642, 2172),
            (2000, 18027, 2610),
            (4000, 39028, 2563),
            (6000, 58076, 2965),
        ],
    },
];

fn assert_send_sync<Type: Send + Sync>() {}

#[test]
fn key_pictures_is_send_and_sync_and_concurrent() {
    assert_send_sync::<KeyPictures>();

    let data = load_film("h264.mkv").expect("sample missing");
    let source = CountingRanges::new(&data);
    let index = KeyPictures::read(&source).expect("read h264.mkv");

    std::thread::scope(|scope| {
        for idx in 0..index.len() {
            let idx_ref = &index;
            let src_ref = &source;
            scope.spawn(move || {
                let pic = idx_ref.one(src_ref, idx).expect("fetch one");
                assert_eq!(pic.at_ms, (idx as u64) * 2000);
                assert!(pic.picture_bytes > 0);
            });
        }
    });
}

#[test]
fn all_samples_match_ffprobe_packets_and_request_contract() {
    for spec in SAMPLES {
        let data = load_film(spec.name).expect("sample missing");
        let ref_data = load_film(spec.ref_mp4).expect("ref missing");
        let source = CountingRanges::new(&data);

        let index = KeyPictures::read(&source)
            .unwrap_or_else(|err| panic!("failed to index {}: {err:?}", spec.name));
        let idx_reqs = source.requests();
        let idx_bytes = source.bytes();
        assert!(
            idx_reqs <= 4,
            "{}: index took {idx_reqs} requests (limit 4)",
            spec.name
        );
        assert_eq!(index.len(), spec.packets.len(), "{}", spec.name);
        assert!(!index.is_empty());

        assert_eq!(index.nearest(0), 0);
        assert_eq!(index.nearest(999), 0);
        assert_eq!(index.nearest(1000), 0);
        assert_eq!(index.nearest(1001), 1);
        assert_eq!(index.nearest(3000), 1);
        assert_eq!(index.nearest(3001), 2);
        assert_eq!(index.nearest(5000), 2);
        assert_eq!(index.nearest(99_999), 3);
        assert_eq!(index.at_ms(4), None);

        let mut pic_reqs_first = 0;
        let mut pic_bytes_first = 0;
        for (idx, &(exp_ms, ref_pos, exp_size)) in spec.packets.iter().enumerate() {
            assert_eq!(index.at_ms(idx), Some(exp_ms), "{}[{idx}]", spec.name);
            source.reset();
            let pic = index
                .one(&source, idx)
                .unwrap_or_else(|err| panic!("{}[{idx}] failed: {err:?}", spec.name));
            let reqs = source.requests();
            let bytes = source.bytes();
            if idx == 0 {
                pic_reqs_first = reqs;
                pic_bytes_first = bytes;
            }
            if spec.is_mp4 {
                assert_eq!(reqs, 1, "{}[{idx}] MP4 must take 1 request", spec.name);
                assert_eq!(
                    bytes, exp_size as u64,
                    "{}[{idx}] MP4 exact bytes",
                    spec.name
                );
            } else {
                assert!(reqs <= 4, "{}[{idx}] MKV took {reqs} requests", spec.name);
            }
            assert_eq!(pic.at_ms, exp_ms);
            assert_eq!(pic.picture_bytes, exp_size as u64);

            let coded = parse_wrapped_mkv(&pic.file).expect("valid tiny matroska");
            assert_eq!(coded.len(), exp_size, "{}[{idx}] coded size", spec.name);
            assert_eq!(
                coded.as_slice(),
                &ref_data[ref_pos..ref_pos + exp_size],
                "{}[{idx}] coded bytes mismatch",
                spec.name
            );
        }
        println!(
            "SAMPLE {:20} index=({idx_reqs} req, {idx_bytes:6} B) one[0]=({pic_reqs_first} req, {pic_bytes_first:6} B)",
            spec.name
        );
    }
}

fn decode_rgb24_from_stdin(mkv_bytes: &[u8]) -> Result<Vec<u8>, String> {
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
        .map_err(|err| err.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(mkv_bytes).map_err(|err| err.to_string())?;
    }
    let output = child.wait_with_output().map_err(|err| err.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    Ok(output.stdout)
}

fn decode_reference_keyframes(film: &str) -> Result<Vec<Vec<u8>>, String> {
    let frame_bytes = 192 * 108 * 3;
    let path = film_path(film);
    let output = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-i",
            path.to_str().ok_or_else(|| "non-utf8 path".to_owned())?,
            "-vf",
            "select='eq(n,0)+eq(n,50)+eq(n,100)+eq(n,150)'",
            "-vsync",
            "0",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "pipe:1",
        ])
        .output()
        .map_err(|err| err.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    if output.stdout.len() != frame_bytes * 4 {
        return Err(format!("unexpected ref size {}", output.stdout.len()));
    }
    Ok(output
        .stdout
        .chunks_exact(frame_bytes)
        .map(<[u8]>::to_vec)
        .collect())
}

fn avg_rgb(frame: &[u8]) -> [f64; 3] {
    let mut sum = [0_u64; 3];
    let pixels = frame.len() / 3;
    for &[red, green, blue] in frame.as_chunks::<3>().0 {
        sum[0] += u64::from(red);
        sum[1] += u64::from(green);
        sum[2] += u64::from(blue);
    }
    [
        sum[0] as f64 / pixels as f64,
        sum[1] as f64 / pixels as f64,
        sum[2] as f64 / pixels as f64,
    ]
}

#[test]
fn ffmpeg_decodes_every_wrapped_sample_picture() {
    let has_ffmpeg = Command::new("ffmpeg")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !has_ffmpeg {
        println!("skipped ffmpeg decode test: ffmpeg not found");
        return;
    }

    let frame_bytes = 192 * 108 * 3;
    for spec in SAMPLES {
        let data = load_film(spec.name).expect("sample missing");
        let source = CountingRanges::new(&data);
        let index = KeyPictures::read(&source).expect("index sample");
        let ref_frames = decode_reference_keyframes(spec.name).expect("ref ffmpeg");

        for idx in 0..index.len() {
            let pic = index.one(&source, idx).expect("wrap picture");
            let decoded = decode_rgb24_from_stdin(&pic.file).expect("decode wrapped mkv");
            assert_eq!(
                decoded.len(),
                frame_bytes,
                "{}[{idx}] wrong decoded size",
                spec.name
            );

            let got_avg = avg_rgb(&decoded);
            let ref_avg = avg_rgb(&ref_frames[idx]);
            for channel in 0..3 {
                assert!(
                    (got_avg[channel] - ref_avg[channel]).abs() <= 2.0,
                    "{}[{idx}] avg channel {channel} mismatch: got {:.2}, ref {:.2}",
                    spec.name,
                    got_avg[channel],
                    ref_avg[channel]
                );
            }

            let other = (idx + 1) % index.len();
            let same_diff: u64 = decoded
                .iter()
                .zip(ref_frames[idx].iter())
                .map(|(&left, &right)| u64::from(left.abs_diff(right)))
                .sum();
            let other_diff: u64 = decoded
                .iter()
                .zip(ref_frames[other].iter())
                .map(|(&left, &right)| u64::from(left.abs_diff(right)))
                .sum();
            assert!(
                same_diff < other_diff,
                "{}[{idx}] decoded frame did not match its own timestamp ({same_diff} vs {other_diff})",
                spec.name
            );
        }
    }
}
