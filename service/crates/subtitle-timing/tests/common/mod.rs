use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use subtitle_timing::{Bytes, Cue, Part, ReadError};

type ParsedRange = (u64, u64, Option<u64>);
type CueEntry = (u64, u64, u64, Option<u64>);

// =========================================================================
// Small blocking HTTP/1.1 Byte-Range Client (for tests only)
// =========================================================================

pub(crate) struct HttpBytes {
    addr: SocketAddr,
    path: String,
    in_flight: Arc<AtomicUsize>,
    max_in_flight: Arc<AtomicUsize>,
}

impl HttpBytes {
    pub(crate) fn new(addr: SocketAddr, path: impl Into<String>) -> Self {
        Self {
            addr,
            path: path.into(),
            in_flight: Arc::new(AtomicUsize::new(0)),
            max_in_flight: Arc::new(AtomicUsize::new(0)),
        }
    }
}

struct InFlightGuard<'counter>(&'counter AtomicUsize);

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Bytes for HttpBytes {
    fn read(&self, from: u64, to: u64, until: Instant) -> Result<Part, ReadError> {
        let cur = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(cur, Ordering::SeqCst);
        let _guard = InFlightGuard(&self.in_flight);
        if to <= from {
            return Ok(Part {
                bytes: Vec::new(),
                total_size: None,
            });
        }
        let rem = until
            .checked_duration_since(Instant::now())
            .filter(|dur| !dur.is_zero())
            .ok_or(ReadError::Timeout)?;

        let mut stream = TcpStream::connect_timeout(&self.addr, rem).map_err(|err| {
            if err.kind() == std::io::ErrorKind::TimedOut
                || err.kind() == std::io::ErrorKind::WouldBlock
                || Instant::now() >= until
            {
                ReadError::Timeout
            } else {
                ReadError::Other(format!("connect failed: {err}"))
            }
        })?;

        let set_timeouts = |sock: &TcpStream| -> Result<(), ReadError> {
            let left = until
                .checked_duration_since(Instant::now())
                .filter(|dur| !dur.is_zero())
                .ok_or(ReadError::Timeout)?;
            drop(sock.set_read_timeout(Some(left)));
            drop(sock.set_write_timeout(Some(left)));
            Ok(())
        };

        set_timeouts(&stream)?;

        let end_inclusive = to - 1;
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nRange: bytes={}-{}\r\nConnection: close\r\n\r\n",
            self.path, self.addr, from, end_inclusive
        );

        stream.write_all(req.as_bytes()).map_err(|err| {
            if Instant::now() >= until || err.kind() == std::io::ErrorKind::TimedOut {
                ReadError::Timeout
            } else {
                ReadError::Other(format!("write failed: {err}"))
            }
        })?;

        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader.read_line(&mut status_line).map_err(|err| {
            if Instant::now() >= until
                || matches!(
                    err.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                )
            {
                ReadError::Timeout
            } else {
                ReadError::Other(format!("read status failed: {err}"))
            }
        })?;

        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse().ok())
            .ok_or_else(|| ReadError::Other(format!("malformed status line: {status_line:?}")))?;

        let mut content_range: Option<String> = None;
        loop {
            set_timeouts(reader.get_ref())?;
            let mut line = String::new();
            let got = reader.read_line(&mut line).map_err(|err| {
                if Instant::now() >= until
                    || matches!(
                        err.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    )
                {
                    ReadError::Timeout
                } else {
                    ReadError::Other(format!("read header failed: {err}"))
                }
            })?;
            if got == 0 || line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((key, val)) = line.split_once(':')
                && key.trim().eq_ignore_ascii_case("content-range")
            {
                content_range = Some(val.trim().to_owned());
            }
        }

        if status == 200 {
            return Err(ReadError::RangeUnsupported(
                "server returned 200 OK instead of 206 Partial Content".into(),
            ));
        }
        if status == 416 {
            return Err(ReadError::Truncated(format!(
                "416 Range Not Satisfiable for bytes={from}-{end_inclusive}"
            )));
        }
        if status != 206 {
            return Err(ReadError::HttpStatus(status));
        }

        let range_hdr = content_range.ok_or_else(|| {
            ReadError::RangeUnsupported("206 response missing Content-Range".into())
        })?;
        let (range_start, range_end, total) = parse_content_range(&range_hdr).ok_or_else(|| {
            ReadError::RangeUnsupported(format!("bad Content-Range: {range_hdr}"))
        })?;
        if range_start != from || range_end < range_start {
            return Err(ReadError::RangeUnsupported(format!(
                "Content-Range {range_start}-{range_end} did not match requested {from}"
            )));
        }
        let expected_u64 = range_end - range_start + 1;
        if expected_u64 > to - from {
            return Err(ReadError::RangeUnsupported(format!(
                "server offered {expected_u64} bytes, more than requested {}",
                to - from
            )));
        }
        let expected = usize::try_from(expected_u64)
            .map_err(|_| ReadError::RangeUnsupported("range too large".into()))?;

        let mut buf = Vec::with_capacity(expected.min(2 * 1024 * 1024));
        let mut tmp = vec![0_u8; 32 * 1024];
        while buf.len() < expected {
            set_timeouts(reader.get_ref())?;
            let want = (expected - buf.len()).min(tmp.len());
            let Some(chunk) = tmp.get_mut(..want) else {
                break;
            };
            match reader.read(chunk) {
                Ok(0) => {
                    return Err(ReadError::Truncated(format!(
                        "server closed early after {} of {} bytes",
                        buf.len(),
                        expected
                    )));
                }
                Ok(got) => {
                    if let Some(filled) = tmp.get(..got) {
                        buf.extend_from_slice(filled);
                    }
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    ) || Instant::now() >= until =>
                {
                    return Err(ReadError::Timeout);
                }
                Err(err) => {
                    return Err(ReadError::Truncated(format!("read error: {err}")));
                }
            }
        }

        Ok(Part {
            bytes: buf,
            total_size: total,
        })
    }
}

fn parse_content_range(header: &str) -> Option<ParsedRange> {
    let trimmed = header.trim();
    let rest = trimmed
        .strip_prefix("bytes ")
        .or_else(|| trimmed.strip_prefix("BYTES "))?;
    let (range_part, total_part) = rest.trim().split_once('/')?;
    let (start_str, end_str) = range_part.split_once('-')?;
    let start: u64 = start_str.trim().parse().ok()?;
    let end: u64 = end_str.trim().parse().ok()?;
    let total = if total_part.trim() == "*" {
        None
    } else {
        Some(total_part.trim().parse().ok()?)
    };
    Some((start, end, total))
}

// =========================================================================
// Local Blocking HTTP/1.1 Range Test Server
// =========================================================================

#[derive(Clone)]
pub(crate) enum Backing {
    Memory(Arc<Vec<u8>>),
}

impl Backing {
    fn total_size(&self) -> u64 {
        match self {
            Self::Memory(data) => data.len() as u64,
        }
    }

    fn read_slice(&self, start: u64, end_inclusive: u64) -> Result<Vec<u8>, u16> {
        let start_idx = usize::try_from(start).map_err(|_| 500_u16)?;
        let end_idx = usize::try_from(end_inclusive).map_err(|_| 500_u16)?;
        match self {
            Self::Memory(data) => data
                .get(start_idx..=end_idx)
                .map(ToOwned::to_owned)
                .ok_or(500_u16),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) enum ServerMode {
    Normal,
    IgnoreRanges,
    TruncateAfter(usize),
    Slow(Duration),
    Throttle(u64),
}

pub(crate) struct TestServer {
    pub addr: SocketAddr,
    pub bytes_sent: Arc<AtomicU64>,
    pub requests: Arc<AtomicUsize>,
    pub max_concurrent: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl TestServer {
    pub(crate) fn client(&self) -> HttpBytes {
        HttpBytes::new(self.addr, "/video.mkv")
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        drop(TcpStream::connect(self.addr));
        if let Some(worker) = self.handle.take() {
            drop(worker.join());
        }
    }
}

pub(crate) fn start_server(backing: Backing, mode: ServerMode) -> TestServer {
    #[expect(
        clippy::expect_used,
        reason = "test helper binds an ephemeral loopback port"
    )]
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    #[expect(
        clippy::expect_used,
        reason = "test helper reads bound loopback address"
    )]
    let addr = listener.local_addr().expect("local_addr");
    let bytes_sent = Arc::new(AtomicU64::new(0));
    let requests = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicUsize::new(0));
    let max_concurrent = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));

    let bytes_ref = Arc::clone(&bytes_sent);
    let reqs_ref = Arc::clone(&requests);
    let active_ref = Arc::clone(&active);
    let max_ref = Arc::clone(&max_concurrent);
    let stop_ref = Arc::clone(&stop);

    let handle = thread::spawn(move || {
        for incoming in listener.incoming() {
            if stop_ref.load(Ordering::SeqCst) {
                break;
            }
            let Ok(mut stream) = incoming else {
                break;
            };
            let backing = backing.clone();
            let mode = mode.clone();
            let bytes_ref = Arc::clone(&bytes_ref);
            let reqs_ref = Arc::clone(&reqs_ref);
            let active_ref = Arc::clone(&active_ref);
            let max_ref = Arc::clone(&max_ref);

            thread::spawn(move || {
                let mut req_buf = [0_u8; 4096];
                let Ok(got) = stream.read(&mut req_buf) else {
                    return;
                };
                if got == 0 {
                    return;
                }
                reqs_ref.fetch_add(1, Ordering::Relaxed);
                let cur = active_ref.fetch_add(1, Ordering::SeqCst) + 1;
                max_ref.fetch_max(cur, Ordering::SeqCst);

                let req_str = String::from_utf8_lossy(req_buf.get(..got).unwrap_or(&[]));
                let range = parse_range_header(&req_str);
                let total = backing.total_size();

                match &mode {
                    ServerMode::Slow(delay) => thread::sleep(*delay),
                    ServerMode::IgnoreRanges => {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                        );
                        if stream.write_all(hdr.as_bytes()).is_ok() {
                            let chunk = vec![0x1A_u8; 32 * 1024];
                            let mut sent = 0_u64;
                            while sent < total {
                                let want = usize::try_from((total - sent).min(chunk.len() as u64))
                                    .unwrap_or(chunk.len());
                                let Some(slice) = chunk.get(..want) else {
                                    break;
                                };
                                if stream.write_all(slice).is_err() {
                                    break;
                                }
                                sent += want as u64;
                                bytes_ref.fetch_add(want as u64, Ordering::Relaxed);
                                thread::sleep(Duration::from_millis(5));
                            }
                        }
                        active_ref.fetch_sub(1, Ordering::SeqCst);
                        return;
                    }
                    _ => {}
                }

                let Some((start, end_req)) = range else {
                    let resp = "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    drop(stream.write_all(resp.as_bytes()));
                    active_ref.fetch_sub(1, Ordering::SeqCst);
                    return;
                };

                if start >= total {
                    let resp = format!(
                        "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    drop(stream.write_all(resp.as_bytes()));
                    active_ref.fetch_sub(1, Ordering::SeqCst);
                    return;
                }

                let end = end_req.min(total - 1);
                match backing.read_slice(start, end) {
                    Err(code) => {
                        let resp = format!(
                            "HTTP/1.1 {code} Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        drop(stream.write_all(resp.as_bytes()));
                    }
                    Ok(slice) => {
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            slice.len()
                        );
                        if stream.write_all(hdr.as_bytes()).is_ok() {
                            match mode {
                                ServerMode::TruncateAfter(limit) => {
                                    let to_send =
                                        slice.get(..slice.len().min(limit)).unwrap_or(&[]);
                                    if stream.write_all(to_send).is_ok() {
                                        bytes_ref
                                            .fetch_add(to_send.len() as u64, Ordering::Relaxed);
                                    }
                                }
                                ServerMode::Throttle(bps) => {
                                    let bps = bps.max(1024);
                                    let started = Instant::now();
                                    let mut sent = 0_usize;
                                    for chunk in slice.chunks(64 * 1024) {
                                        if stream.write_all(chunk).is_err() {
                                            break;
                                        }
                                        sent += chunk.len();
                                        bytes_ref.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                                        let expected_elapsed =
                                            Duration::from_secs_f64(sent as f64 / bps as f64);
                                        if let Some(wait) =
                                            expected_elapsed.checked_sub(started.elapsed())
                                        {
                                            thread::sleep(wait);
                                        }
                                    }
                                }
                                _ => {
                                    // Over once its last byte is out: from then on the client may ask
                                    // for more. Counted down later, this one would sometimes still
                                    // stand beside the next on a busy machine.
                                    let (most, last) =
                                        slice.split_at(slice.len().saturating_sub(1));
                                    if stream.write_all(most).is_ok() {
                                        active_ref.fetch_sub(1, Ordering::SeqCst);
                                        if stream.write_all(last).is_ok() {
                                            bytes_ref
                                                .fetch_add(slice.len() as u64, Ordering::Relaxed);
                                        }
                                        return;
                                    }
                                }
                            }
                        }
                    }
                }
                active_ref.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });

    TestServer {
        addr,
        bytes_sent,
        requests,
        max_concurrent,
        stop,
        handle: Some(handle),
    }
}

pub(crate) fn start_mem_server(data: Arc<Vec<u8>>, mode: ServerMode) -> TestServer {
    start_server(Backing::Memory(data), mode)
}

fn parse_range_header(req: &str) -> Option<(u64, u64)> {
    for line in req.lines() {
        if let Some((key, val)) = line.split_once(':')
            && key.trim().eq_ignore_ascii_case("range")
        {
            let rest = val.trim().strip_prefix("bytes=")?;
            let (start_str, end_str) = rest.split_once('-')?;
            return Some((start_str.trim().parse().ok()?, end_str.trim().parse().ok()?));
        }
    }
    None
}

// =========================================================================
// Deterministic PRNG + Dialogue / Commentary Generators
// =========================================================================

pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        let mut state = self.0;
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        self.0 = state;
        state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub(crate) fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / ((1_u64 << 53) as f64)
    }

    pub(crate) fn range_f64(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * self.next_f64()
    }
}

pub(crate) fn generate_film_dialogue(seed: u64, duration_secs: f64) -> Vec<Cue> {
    let mut rng = Rng::new(seed);
    let mut cues = Vec::new();
    let mut time = rng.range_f64(12.0, 28.0);

    while time < duration_secs - 20.0 {
        let burst = 2 + usize::try_from(rng.next_u64() % 6).unwrap_or(0);
        for _ in 0..burst {
            let dur = rng.range_f64(1.2, 4.2);
            if time + dur >= duration_secs - 10.0 {
                break;
            }
            cues.push(Cue::new(time, time + dur));
            time += dur + rng.range_f64(0.15, 1.4);
        }
        time += rng.range_f64(3.5, 16.0);
    }

    cues
}

pub(crate) fn generate_commentary(seed: u64, duration_secs: f64) -> Vec<Cue> {
    let mut rng = Rng::new(seed);
    let mut cues = Vec::new();
    let mut time = 3.0;
    while time < duration_secs - 5.0 {
        let dur = rng.range_f64(2.5, 5.5);
        cues.push(Cue::new(time, (time + dur).min(duration_secs - 1.0)));
        time += dur + rng.range_f64(0.1, 0.8);
    }
    cues
}

pub(crate) fn simulate_other_language(cues: &[Cue], seed: u64) -> Vec<Cue> {
    let mut rng = Rng::new(seed);
    let mut out = Vec::new();
    let mut idx = 0;
    while let Some(&cue) = cues.get(idx) {
        let roll = rng.next_f64();
        if roll < 0.25
            && let Some(&next_cue) = cues.get(idx + 1)
            && next_cue.start - cue.end < 0.8
        {
            let start = (cue.start + rng.range_f64(-0.12, 0.12)).max(0.0);
            let end = (next_cue.end + rng.range_f64(-0.12, 0.12)).max(start + 0.4);
            out.push(Cue::new(start, end));
            idx += 2;
        } else if roll < 0.50 && cue.duration() > 2.2 {
            let start = (cue.start + rng.range_f64(-0.12, 0.12)).max(0.0);
            let end = (cue.end + rng.range_f64(-0.12, 0.12)).max(start + 1.0);
            let mid = start + (end - start) * rng.range_f64(0.4, 0.6);
            out.push(Cue::new(start, mid - 0.05));
            out.push(Cue::new(mid + 0.05, end));
            idx += 1;
        } else {
            let start = (cue.start + rng.range_f64(-0.14, 0.14)).max(0.0);
            let end = (cue.end + rng.range_f64(-0.14, 0.14)).max(start + 0.35);
            out.push(Cue::new(start, end));
            idx += 1;
        }
    }
    out
}

// =========================================================================
// Synthetic Matroska (MKV) Builder
// =========================================================================

pub(crate) struct SyntheticMkvTrack<'src> {
    pub track_number: u64,
    pub codec_id: &'src str,
    pub language: &'src str,
    pub name: Option<&'src str>,
    pub forced: bool,
    pub default: bool,
    pub commentary: bool,
    pub cues: &'src [Cue],
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "EBML VINT length bands mask each byte to 8 bits"
)]
fn ebml_vint_size(val: u64) -> Vec<u8> {
    if val < 0x7F {
        vec![(val as u8) | 0x80]
    } else if val < 0x3FFF {
        vec![((val >> 8) as u8) | 0x40, (val & 0xFF) as u8]
    } else if val < 0x1F_FFFF {
        vec![
            ((val >> 16) as u8) | 0x20,
            ((val >> 8) & 0xFF) as u8,
            (val & 0xFF) as u8,
        ]
    } else {
        vec![
            ((val >> 24) as u8) | 0x10,
            ((val >> 16) & 0xFF) as u8,
            ((val >> 8) & 0xFF) as u8,
            (val & 0xFF) as u8,
        ]
    }
}

fn ebml_elem(id: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(id.len() + 4 + body.len());
    out.extend_from_slice(id);
    out.extend_from_slice(&ebml_vint_size(body.len() as u64));
    out.extend_from_slice(body);
    out
}

fn ebml_uint(id: &[u8], val: u64) -> Vec<u8> {
    let bytes = val.to_be_bytes();
    let start = bytes.iter().position(|&byte| byte != 0).unwrap_or(7);
    ebml_elem(id, bytes.get(start..).unwrap_or(&bytes))
}

fn ebml_str(id: &[u8], text: &str) -> Vec<u8> {
    ebml_elem(id, text.as_bytes())
}

fn ebml_f64(id: &[u8], val: f64) -> Vec<u8> {
    ebml_elem(id, &val.to_be_bytes())
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped non-negative synthetic test millisecond timestamp"
)]
fn secs_to_ms_u64(secs: f64) -> u64 {
    secs.max(0.0).round() as u64
}

pub(crate) fn build_synthetic_mkv(
    duration_secs: f64,
    tracks: &[SyntheticMkvTrack<'_>],
    video_padding_per_cluster: usize,
) -> Vec<u8> {
    build_synthetic_mkv_ext(duration_secs, tracks, video_padding_per_cluster, false)
}

struct SubEvent {
    ts_ms: u64,
    track_num: u64,
    dur_ms: Option<u64>,
    payload: Vec<u8>,
}

/// Build a valid Matroska file; if `index_subtitles` is true, also writes mkvmerge-style
/// subtitle entries directly into `Cues`.
pub(crate) fn build_synthetic_mkv_ext(
    duration_secs: f64,
    tracks: &[SyntheticMkvTrack<'_>],
    video_padding_per_cluster: usize,
    index_subtitles: bool,
) -> Vec<u8> {
    let mut ebml_body = Vec::new();
    ebml_body.extend(ebml_str(&[0x42, 0x82], "matroska"));
    let ebml_hdr = ebml_elem(&[0x1A, 0x45, 0xDF, 0xA3], &ebml_body);

    let mut info_body = Vec::new();
    info_body.extend(ebml_uint(&[0x2A, 0xD7, 0xB1], 1_000_000));
    info_body.extend(ebml_f64(&[0x44, 0x89], duration_secs * 1000.0));
    let info_elem = ebml_elem(&[0x15, 0x49, 0xA9, 0x66], &info_body);

    let mut tracks_body = Vec::new();
    {
        let mut vid = Vec::new();
        vid.extend(ebml_uint(&[0xD7], 1));
        vid.extend(ebml_uint(&[0x83], 1));
        vid.extend(ebml_str(&[0x86], "V_MPEG4/ISO/AVC"));
        tracks_body.extend(ebml_elem(&[0xAE], &vid));
    }
    for track in tracks {
        let mut entry = Vec::new();
        entry.extend(ebml_uint(&[0xD7], track.track_number));
        entry.extend(ebml_uint(&[0x83], 0x11));
        entry.extend(ebml_str(&[0x86], track.codec_id));
        entry.extend(ebml_str(&[0x22, 0xB5, 0x9C], track.language));
        if let Some(name) = track.name {
            entry.extend(ebml_str(&[0x53, 0x6E], name));
        }
        entry.extend(ebml_uint(&[0x55, 0xAA], u64::from(track.forced)));
        entry.extend(ebml_uint(&[0x88], u64::from(track.default)));
        if track.commentary {
            entry.extend(ebml_uint(&[0x55, 0xAF], 1));
        }
        tracks_body.extend(ebml_elem(&[0xAE], &entry));
    }
    let tracks_elem = ebml_elem(&[0x16, 0x54, 0xAE, 0x6B], &tracks_body);

    let mut events: Vec<SubEvent> = Vec::new();
    for track in tracks {
        let is_pgs = track.codec_id == "S_HDMV/PGS";
        for cue in track.cues {
            let start_ms = secs_to_ms_u64(cue.start * 1000.0);
            let end_ms = secs_to_ms_u64((cue.end * 1000.0).max((start_ms + 100) as f64));
            if is_pgs {
                let mut show = vec![0_u8; 64];
                if let Some(slot) = show.first_mut() {
                    *slot = 0x16;
                }
                if let Some(slot) = show.get_mut(13) {
                    *slot = 1;
                }
                let mut clear = vec![0_u8; 14];
                if let Some(slot) = clear.first_mut() {
                    *slot = 0x16;
                }
                events.push(SubEvent {
                    ts_ms: start_ms,
                    track_num: track.track_number,
                    dur_ms: None,
                    payload: show,
                });
                events.push(SubEvent {
                    ts_ms: end_ms,
                    track_num: track.track_number,
                    dur_ms: None,
                    payload: clear,
                });
            } else {
                let text = if track.codec_id == "S_TEXT/ASS" {
                    b"0,0,Default,,0,0,0,,Dialogue line".to_vec()
                } else {
                    b"Dialogue line".to_vec()
                };
                events.push(SubEvent {
                    ts_ms: start_ms,
                    track_num: track.track_number,
                    dur_ms: Some(end_ms - start_ms),
                    payload: text,
                });
            }
        }
    }
    events.sort_by_key(|event| event.ts_ms);

    let make_seek_head = |info_pos: u64, tracks_pos: u64, cues_pos: u64| -> Vec<u8> {
        let mut seek_head = Vec::new();
        for (id_val, pos) in [
            (0x1549_A966_u64, info_pos),
            (0x1654_AE6B_u64, tracks_pos),
            (0x1C53_BB6B_u64, cues_pos),
        ] {
            let mut seek = Vec::new();
            seek.extend(ebml_uint(&[0x53, 0xAB], id_val));
            seek.extend(ebml_elem(&[0x53, 0xAC], &pos.to_be_bytes()));
            seek_head.extend(ebml_elem(&[0x4D, 0xBB], &seek));
        }
        ebml_elem(&[0x11, 0x4D, 0x9B, 0x74], &seek_head)
    };

    let dummy_sh = make_seek_head(0, 0, 0);
    let info_pos = dummy_sh.len() as u64;
    let tracks_pos = info_pos + info_elem.len() as u64;
    let clusters_start_rel = tracks_pos + tracks_elem.len() as u64;

    let cluster_step_ms = 5_000_u64;
    let total_ms = secs_to_ms_u64((duration_secs * 1000.0).ceil());
    let mut clusters_buf = Vec::new();
    let mut cue_entries: Vec<CueEntry> = Vec::new();
    let mut ev_idx = 0_usize;
    let video_pad = vec![0xAA_u8; video_padding_per_cluster];

    let mut cluster_ts = 0_u64;
    while cluster_ts < total_ms {
        let rel_pos = clusters_start_rel + clusters_buf.len() as u64;
        cue_entries.push((cluster_ts, 1, rel_pos, None));

        let mut cbody = Vec::new();
        cbody.extend(ebml_uint(&[0xE7], cluster_ts));

        let mut vid_blk = Vec::with_capacity(4 + video_pad.len());
        vid_blk.push(0x81);
        vid_blk.extend_from_slice(&0_i16.to_be_bytes());
        vid_blk.push(0x80);
        vid_blk.extend_from_slice(&video_pad);
        cbody.extend(ebml_elem(&[0xA3], &vid_blk));

        let cluster_end_ts = (cluster_ts + cluster_step_ms).min(total_ms);
        while let Some(event) = events.get(ev_idx)
            && event.ts_ms < cluster_end_ts
        {
            if index_subtitles {
                cue_entries.push((event.ts_ms, event.track_num, rel_pos, event.dur_ms));
            }
            let diff = i128::from(event.ts_ms) - i128::from(cluster_ts);
            let rel_ts =
                i16::try_from(diff.clamp(i128::from(i16::MIN), i128::from(i16::MAX))).unwrap_or(0);
            let mut blk = Vec::with_capacity(4 + event.payload.len());
            blk.extend(ebml_vint_size(event.track_num));
            blk.extend_from_slice(&rel_ts.to_be_bytes());
            blk.push(0x00);
            blk.extend_from_slice(&event.payload);

            if let Some(dur_ms) = event.dur_ms {
                let mut block_group = Vec::new();
                block_group.extend(ebml_elem(&[0xA1], &blk));
                block_group.extend(ebml_uint(&[0x9B], dur_ms));
                cbody.extend(ebml_elem(&[0xA0], &block_group));
            } else {
                cbody.extend(ebml_elem(&[0xA3], &blk));
            }
            ev_idx += 1;
        }

        let end_rel_u64 = (cluster_end_ts.saturating_sub(cluster_ts))
            .saturating_sub(40)
            .min(32_000);
        let end_rel = i16::try_from(end_rel_u64).unwrap_or(0);
        let mut vid_end = vec![0x81];
        vid_end.extend_from_slice(&end_rel.to_be_bytes());
        vid_end.push(0x00);
        vid_end.extend_from_slice(&[0_u8; 8]);
        cbody.extend(ebml_elem(&[0xA3], &vid_end));

        clusters_buf.extend(ebml_elem(&[0x1F, 0x43, 0xB6, 0x75], &cbody));
        cluster_ts += cluster_step_ms;
    }

    cue_entries.sort_by_key(|entry| (entry.0, entry.1));

    let cues_pos = clusters_start_rel + clusters_buf.len() as u64;
    let mut cues_body = Vec::new();
    for (ts_ms, track_num, rel_pos, dur_ms) in cue_entries {
        let mut ctp = Vec::new();
        ctp.extend(ebml_uint(&[0xF7], track_num));
        ctp.extend(ebml_uint(&[0xF1], rel_pos));
        if let Some(dur) = dur_ms {
            ctp.extend(ebml_uint(&[0xB2], dur));
        }
        let mut cue_point = Vec::new();
        cue_point.extend(ebml_uint(&[0xB3], ts_ms));
        cue_point.extend(ebml_elem(&[0xB7], &ctp));
        cues_body.extend(ebml_elem(&[0xBB], &cue_point));
    }
    let cues_elem = ebml_elem(&[0x1C, 0x53, 0xBB, 0x6B], &cues_body);

    let real_sh = make_seek_head(info_pos, tracks_pos, cues_pos);
    assert_eq!(real_sh.len(), dummy_sh.len());

    let mut seg_body = Vec::with_capacity(
        real_sh.len() + info_elem.len() + tracks_elem.len() + clusters_buf.len() + cues_elem.len(),
    );
    seg_body.extend_from_slice(&real_sh);
    seg_body.extend_from_slice(&info_elem);
    seg_body.extend_from_slice(&tracks_elem);
    seg_body.extend_from_slice(&clusters_buf);
    seg_body.extend_from_slice(&cues_elem);

    let seg_elem = ebml_elem(&[0x18, 0x53, 0x80, 0x67], &seg_body);
    let mut file = Vec::with_capacity(ebml_hdr.len() + seg_elem.len());
    file.extend_from_slice(&ebml_hdr);
    file.extend_from_slice(&seg_elem);
    file
}

// =========================================================================
// Synthetic MP4 (tx3g / wvtt) Builder
// =========================================================================

fn mp4_box(btype: [u8; 4], body: &[u8]) -> Vec<u8> {
    let total = u32::try_from(8 + body.len()).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(&btype);
    out.extend_from_slice(body);
    out
}

fn write_at(buf: &mut [u8], offset: usize, bytes: &[u8]) {
    if let Some(slot) = buf.get_mut(offset..offset + bytes.len()) {
        slot.copy_from_slice(bytes);
    }
}

pub(crate) struct SyntheticMp4Track<'src> {
    pub track_id: u32,
    pub codec_4cc: [u8; 4],
    pub language: [u8; 3],
    pub name: Option<&'src str>,
    pub forced: bool,
    pub cues: &'src [Cue],
}

pub(crate) fn build_synthetic_mp4(
    duration_secs: f64,
    tracks: &[SyntheticMp4Track<'_>],
    mdat_size: usize,
    moov_at_end: bool,
) -> Vec<u8> {
    let ftyp = mp4_box(*b"ftyp", b"isom\x00\x00\x02\x00isommp41");
    let timescale = 1000_u32;
    let dur_ms = u32::try_from(secs_to_ms_u64(duration_secs * 1000.0)).unwrap_or(u32::MAX);

    let mut mvhd_body = vec![0_u8; 100];
    write_at(&mut mvhd_body, 12, &timescale.to_be_bytes());
    write_at(&mut mvhd_body, 16, &dur_ms.to_be_bytes());
    let mut moov_body = mp4_box(*b"mvhd", &mvhd_body);

    for track in tracks {
        let mut tkhd_body = vec![0_u8; 84];
        write_at(&mut tkhd_body, 12, &track.track_id.to_be_bytes());
        let tkhd = mp4_box(*b"tkhd", &tkhd_body);

        let mut mdhd_body = vec![0_u8; 24];
        write_at(&mut mdhd_body, 12, &timescale.to_be_bytes());
        write_at(&mut mdhd_body, 16, &dur_ms.to_be_bytes());
        let lbits: u16 = (u16::from(track.language[0].saturating_sub(0x60)) << 10)
            | (u16::from(track.language[1].saturating_sub(0x60)) << 5)
            | u16::from(track.language[2].saturating_sub(0x60));
        write_at(&mut mdhd_body, 20, &lbits.to_be_bytes());
        let mdhd = mp4_box(*b"mdhd", &mdhd_body);

        let mut hdlr_body = vec![0_u8; 24];
        write_at(&mut hdlr_body, 8, b"sbtl");
        if let Some(name) = track.name {
            hdlr_body.extend_from_slice(name.as_bytes());
            hdlr_body.push(0);
        }
        let hdlr = mp4_box(*b"hdlr", &hdlr_body);

        let mut entry_body = vec![0_u8; 20];
        if track.forced && &track.codec_4cc == b"tx3g" {
            write_at(&mut entry_body, 8, &0x4000_0000_u32.to_be_bytes());
        }
        let entry = mp4_box(track.codec_4cc, &entry_body);
        let mut stsd_body = Vec::with_capacity(8 + entry.len());
        stsd_body.extend_from_slice(&[0_u8; 4]);
        stsd_body.extend_from_slice(&1_u32.to_be_bytes());
        stsd_body.extend_from_slice(&entry);
        let stsd = mp4_box(*b"stsd", &stsd_body);

        let empty_sz: u32 = if &track.codec_4cc == b"wvtt" { 8 } else { 2 };
        let spoken_sz: u32 = 36;
        let mut samples: Vec<(u32, u32)> = Vec::new();
        let mut cursor_ms = 0_u32;
        for cue in track.cues {
            let start = u32::try_from(secs_to_ms_u64(
                (cue.start * 1000.0).max(f64::from(cursor_ms)),
            ))
            .unwrap_or(cursor_ms);
            let end = u32::try_from(secs_to_ms_u64(
                (cue.end * 1000.0).max(f64::from(start + 100)),
            ))
            .unwrap_or(start + 100);
            if start > cursor_ms {
                samples.push((start - cursor_ms, empty_sz));
            }
            samples.push((end - start, spoken_sz));
            cursor_ms = end;
        }
        if dur_ms > cursor_ms {
            samples.push((dur_ms - cursor_ms, empty_sz));
        }

        let sample_count = u32::try_from(samples.len()).unwrap_or(u32::MAX);
        let mut stts_body = Vec::with_capacity(8 + samples.len() * 8);
        stts_body.extend_from_slice(&[0_u8; 4]);
        stts_body.extend_from_slice(&sample_count.to_be_bytes());
        for &(delta, _) in &samples {
            stts_body.extend_from_slice(&1_u32.to_be_bytes());
            stts_body.extend_from_slice(&delta.to_be_bytes());
        }
        let stts = mp4_box(*b"stts", &stts_body);

        let mut stsz_body = Vec::with_capacity(12 + samples.len() * 4);
        stsz_body.extend_from_slice(&[0_u8; 4]);
        stsz_body.extend_from_slice(&0_u32.to_be_bytes());
        stsz_body.extend_from_slice(&sample_count.to_be_bytes());
        for &(_, size) in &samples {
            stsz_body.extend_from_slice(&size.to_be_bytes());
        }
        let stsz = mp4_box(*b"stsz", &stsz_body);

        let mut stbl_body = Vec::new();
        stbl_body.extend(stsd);
        stbl_body.extend(stts);
        stbl_body.extend(stsz);
        let stbl = mp4_box(*b"stbl", &stbl_body);
        let minf = mp4_box(*b"minf", &stbl);

        let mut mdia_body = Vec::new();
        mdia_body.extend(mdhd);
        mdia_body.extend(hdlr);
        mdia_body.extend(minf);
        let mdia = mp4_box(*b"mdia", &mdia_body);

        let mut trak_body = Vec::new();
        trak_body.extend(tkhd);
        trak_body.extend(mdia);
        moov_body.extend(mp4_box(*b"trak", &trak_body));
    }

    let moov = mp4_box(*b"moov", &moov_body);
    let mdat = mp4_box(*b"mdat", &vec![0_u8; mdat_size]);

    let mut file = Vec::with_capacity(ftyp.len() + moov.len() + mdat.len());
    file.extend(ftyp);
    if moov_at_end {
        file.extend(mdat);
        file.extend(moov);
    } else {
        file.extend(moov);
        file.extend(mdat);
    }
    file
}
