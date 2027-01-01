//! End-to-end checks for `couch scenes`, both with a fake ffmpeg and with the machine's real ffmpeg.
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use couch::scene_maker::{MakerError, make};
use image::{GenericImageView, ImageFormat};

const REAL_FFMPEG: &str = "/usr/bin/ffmpeg";

struct RunningBinary {
    child: Child,
}

impl RunningBinary {
    fn start(socket: &Path, ffmpeg_override: Option<&Path>) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_couch"));
        command
            .arg("scenes")
            .arg(socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        if let Some(ffmpeg) = ffmpeg_override {
            command.env("COUCH_FFMPEG", ffmpeg);
        } else {
            command.env_remove("COUCH_FFMPEG");
        }
        let child = command.spawn().expect("spawn couch scenes");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !socket.exists() {
            assert!(
                Instant::now() < deadline,
                "couch scenes did not create socket {} in time",
                socket.display()
            );
            thread::sleep(Duration::from_millis(20));
        }
        Self { child }
    }
}

impl Drop for RunningBinary {
    fn drop(&mut self) {
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

fn synthetic_jpeg(width: u16, height: u16) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[0xFF, 0xD8]);
    out.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x0B, 0x08]);
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&[0x01, 0x01, 0x11, 0x00]);
    out.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00]);
    out.push(0x00);
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}

fn run_ffmpeg_gen(args: &[&str], out_path: &Path) {
    let status = Command::new(REAL_FFMPEG)
        .args(args)
        .arg(out_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("run ffmpeg to generate fixture");
    assert!(
        status.success(),
        "ffmpeg failed to generate {}",
        out_path.display()
    );
}

struct SampledBars {
    width: u32,
    height: u32,
    bars: Vec<[u8; 3]>,
}

fn sample_bar_rgb(jpeg: &[u8]) -> SampledBars {
    let picture =
        image::load_from_memory_with_format(jpeg, ImageFormat::Jpeg).expect("decode returned JPEG");
    let (width, height) = picture.dimensions();
    let rgb = picture.to_rgb8();
    let row = height / 4;
    let mut bars = Vec::with_capacity(7);
    for bar in 0..7u32 {
        let col = ((bar * 2 + 1) * width) / 14;
        let pixel = rgb.get_pixel(col, row);
        bars.push([pixel[0], pixel[1], pixel[2]]);
    }
    SampledBars {
        width,
        height,
        bars,
    }
}

fn bar_colour_diff(left: &[[u8; 3]], right: &[[u8; 3]]) -> (f64, u8) {
    let mut total: u64 = 0;
    let mut worst: u8 = 0;
    let mut samples: u64 = 0;
    for (one, two) in left.iter().zip(right.iter()) {
        for idx in 0..3 {
            let delta = one[idx].abs_diff(two[idx]);
            total += u64::from(delta);
            worst = worst.max(delta);
            samples += 1;
        }
    }
    (total as f64 / samples as f64, worst)
}

#[test]
fn scenes_cli_rejects_non_socket_stdin_and_normal_file_and_honors_couch_ffmpeg() {
    let dir = tempfile::tempdir().unwrap();

    // Without a path, /dev/null on stdin must fail with one clear line.
    let output = Command::new(env!("CARGO_BIN_EXE_couch"))
        .arg("scenes")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        stderr.lines().count(),
        1,
        "expected one line, got: {stderr:?}"
    );
    assert!(stderr.contains("socket"), "unexpected message: {stderr:?}");

    // A normal file at the socket path must fail and remain untouched.
    let regular = dir.path().join("normal-file");
    fs::write(&regular, b"stay intact").unwrap();
    let bad = Command::new(env!("CARGO_BIN_EXE_couch"))
        .args(["scenes", regular.to_str().unwrap()])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!bad.status.success());
    assert_eq!(fs::read(&regular).unwrap(), b"stay intact");

    // Round trip through the real binary with COUCH_FFMPEG pointing at a fake script.
    let expected = synthetic_jpeg(480, 202);
    let jpg_path = dir.path().join("reply.jpg");
    fs::write(&jpg_path, &expected).unwrap();
    let script_path: PathBuf = dir.path().join("fake-ffmpeg.sh");
    fs::write(
        &script_path,
        format!("#!/bin/sh\ncat > /dev/null\ncat '{}'\n", jpg_path.display()),
    )
    .unwrap();
    fs::set_permissions(&script_path, fs::Permissions::from_mode(0o700)).unwrap();

    let socket = dir.path().join("cli.sock");
    let _running = RunningBinary::start(&socket, Some(&script_path));
    let got = make(&socket, b"tiny-mkv", Duration::from_secs(3))
        .unwrap()
        .unwrap();
    assert_eq!(got, expected);

    // Missing socket returns Err(Unreachable).
    let missing = dir.path().join("missing.sock");
    assert!(matches!(
        make(&missing, b"tiny-mkv", Duration::from_secs(1)),
        Err(MakerError::Unreachable)
    ));
}

#[test]
fn scene_real_ffmpeg_turns_h264_and_hdr_hevc_into_right_sized_right_coloured_jpegs() {
    if !Path::new(REAL_FFMPEG).is_file() {
        eprintln!("skipped real ffmpeg scene test: {REAL_FFMPEG} is not present");
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let sdr_mkv = dir.path().join("sdr.mkv");
    let pq_mkv = dir.path().join("pq.mkv");
    let hlg_mkv = dir.path().join("hlg.mkv");
    let anamorphic_mkv = dir.path().join("anamorphic.mkv");

    // Tiny H.264 SDR fixture (BT.709 SMPTE colour bars, 640x360).
    run_ffmpeg_gen(
        &[
            "-hide_banner",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "smptebars=size=640x360:duration=0.04:rate=25",
            "-pix_fmt",
            "yuv420p",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-color_range",
            "tv",
            "-c:v",
            "libx264",
            "-frames:v",
            "1",
            "-f",
            "matroska",
        ],
        &sdr_mkv,
    );

    // Tiny 10-bit HEVC PQ (smpte2084) fixture of the exact same colour bars.
    run_ffmpeg_gen(
        &[
            "-hide_banner",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "smptebars=size=640x360:duration=0.04:rate=25",
            "-vf",
            "setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv,zscale=t=linear:npl=203:p=bt709:m=gbr:r=full,format=gbrpf32le,zscale=p=bt2020:t=smpte2084:m=bt2020nc:r=tv:npl=203,format=yuv420p10le",
            "-c:v",
            "libx265",
            "-x265-params",
            "colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:range=limited",
            "-frames:v",
            "1",
            "-f",
            "matroska",
        ],
        &pq_mkv,
    );

    // Tiny 10-bit HEVC HLG (arib-std-b67) fixture of the exact same colour bars.
    run_ffmpeg_gen(
        &[
            "-hide_banner",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "smptebars=size=640x360:duration=0.04:rate=25",
            "-vf",
            "setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv,zscale=t=linear:npl=203:p=bt709:m=gbr:r=full,format=gbrpf32le,zscale=p=bt2020:t=arib-std-b67:m=bt2020nc:r=tv:npl=203,format=yuv420p10le",
            "-c:v",
            "libx265",
            "-x265-params",
            "colorprim=bt2020:transfer=arib-std-b67:colormatrix=bt2020nc:range=limited",
            "-frames:v",
            "1",
            "-f",
            "matroska",
        ],
        &hlg_mkv,
    );

    // Anamorphic PAL-like 720x576 frame with DAR 16:9 (SAR 64:45) must scale by DAR, not coded pixels.
    run_ffmpeg_gen(
        &[
            "-hide_banner",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "smptebars=size=720x576:duration=0.04:rate=25",
            "-vf",
            "setsar=64/45",
            "-pix_fmt",
            "yuv420p",
            "-c:v",
            "libx264",
            "-frames:v",
            "1",
            "-f",
            "matroska",
        ],
        &anamorphic_mkv,
    );

    let socket = dir.path().join("real.sock");
    let _running = RunningBinary::start(&socket, None);

    let sdr_jpg = make(
        &socket,
        &fs::read(&sdr_mkv).unwrap(),
        Duration::from_secs(10),
    )
    .unwrap()
    .expect("SDR picture");
    let pq_jpg = make(
        &socket,
        &fs::read(&pq_mkv).unwrap(),
        Duration::from_secs(10),
    )
    .unwrap()
    .expect("PQ HDR picture");
    let hlg_jpg = make(
        &socket,
        &fs::read(&hlg_mkv).unwrap(),
        Duration::from_secs(10),
    )
    .unwrap()
    .expect("HLG HDR picture");
    let anamorphic_jpg = make(
        &socket,
        &fs::read(&anamorphic_mkv).unwrap(),
        Duration::from_secs(10),
    )
    .unwrap()
    .expect("anamorphic picture");

    let sdr = sample_bar_rgb(&sdr_jpg);
    let pq_bars = sample_bar_rgb(&pq_jpg);
    let hlg = sample_bar_rgb(&hlg_jpg);
    let anamorphic = sample_bar_rgb(&anamorphic_jpg);

    assert_eq!((sdr.width, sdr.height), (480, 270));
    assert_eq!((pq_bars.width, pq_bars.height), (480, 270));
    assert_eq!((hlg.width, hlg.height), (480, 270));
    assert_eq!((anamorphic.width, anamorphic.height), (480, 270));

    let (pq_mean, pq_max) = bar_colour_diff(&sdr.bars, &pq_bars.bars);
    assert!(
        pq_mean < 18.0 && pq_max < 42,
        "PQ tone-mapped colours drifted too far from SDR: mean={pq_mean:.1}, max={pq_max}, sdr={:?}, pq={:?}",
        sdr.bars,
        pq_bars.bars
    );

    let (hlg_mean, hlg_max) = bar_colour_diff(&sdr.bars, &hlg.bars);
    assert!(
        hlg_mean < 18.0 && hlg_max < 42,
        "HLG tone-mapped colours drifted too far from SDR: mean={hlg_mean:.1}, max={hlg_max}, sdr={:?}, hlg={:?}",
        sdr.bars,
        hlg.bars
    );
}
