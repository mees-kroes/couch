//! Fenced picture maker (`couch scenes`): turns one coded video picture in a tiny
//! Matroska container into a small JPEG using `ffmpeg`, over a Unix domain socket.
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    net::Shutdown,
    os::{
        fd::{AsFd, OwnedFd},
        unix::{
            fs::{FileTypeExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use crate::log::note;

/// Never more than this goes in or out.
pub const FILM_BYTES_MAX: usize = key_pictures::WRAPPED_BYTES_MAX;
pub const PICTURE_BYTES_MAX: usize = 96 * 1024;

/// The answer when `ffmpeg` looked at the film and no picture comes out of it. That stays so, and may be
/// remembered. An answer without a single byte means that something went wrong here: another try may work.
const NOTHING: &[u8] = b"nothing";

const DEFAULT_FFMPEG: &str = "/usr/bin/ffmpeg";
const FFMPEG_ENV: &str = "COUCH_FFMPEG";
const MAX_IN_FLIGHT: usize = 4;
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const FFMPEG_TIMEOUT: Duration = Duration::from_secs(8);
const STDERR_KEEP_MAX: usize = 64 * 1024;
const MIN_DIMENSION: u16 = 16;
const MAX_WIDTH: u16 = 480;
const MAX_HEIGHT: u16 = 270;
const CODEC_WHITELIST: &str =
    "h264,hevc,av1,libdav1d,libaom-av1,vp9,vp8,mpeg2video,mpeg4,vc1,mjpeg";

/// Without `ffmpeg` every picture fails, and one line about that is enough.
static HAS_SAID_NO_FFMPEG: AtomicBool = AtomicBool::new(false);

/// Fits inside 480x270 by display aspect ratio (`dar`), even pixel counts, square pixels.
const SDR_FILTER: &str = "scale=w='if(gt(dar,16/9),480,max(2,round(270*dar/2)*2))':h='if(gt(dar,16/9),max(2,round(480/dar/2)*2),270)':flags=area,setsar=1";

/// Same sizing followed by linear-light Mobius tone mapping into full-range BT.709 JPEG.
const HDR_FILTER: &str = "scale=w='if(gt(dar,16/9),480,max(2,round(270*dar/2)*2))':h='if(gt(dar,16/9),max(2,round(480/dar/2)*2),270)':flags=area,setsar=1,zscale=t=linear:npl=203:p=bt709:m=gbr:r=full,format=gbrpf32le,tonemap=mobius:desat=0,zscale=t=bt709:m=bt709:r=full,format=yuvj420p";

#[derive(Debug, thiserror::Error)]
pub enum MakerError {
    #[error("usage: couch scenes [socket path]")]
    Usage,
    #[error("standard input is not a listening Unix socket")]
    StdinNotListeningSocket,
    #[error("socket path already exists and is not a socket")]
    PathNotASocket,
    #[error("socket is already in use")]
    SocketInUse,
    #[error("film exceeds the size limit")]
    FilmTooLarge,
    #[error("nobody listens at the scene maker's socket")]
    Unreachable,
    #[error("scene maker took too long")]
    TimedOut,
    #[error("scene maker could not look at it")]
    GaveUp,
    #[error("scene maker answered with something unusable")]
    Nonsense,
    #[error("scene maker socket error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Clone)]
struct ServerConfig {
    ffmpeg: PathBuf,
    run_limit: Duration,
    io_timeout: Duration,
    max_in_flight: usize,
}

impl ServerConfig {
    fn from_env() -> Self {
        let ffmpeg = std::env::var_os(FFMPEG_ENV)
            .filter(|value| !value.is_empty())
            .map_or_else(|| PathBuf::from(DEFAULT_FFMPEG), PathBuf::from);
        Self {
            ffmpeg,
            run_limit: FFMPEG_TIMEOUT,
            io_timeout: IO_TIMEOUT,
            max_in_flight: MAX_IN_FLIGHT,
        }
    }
}

struct AcceptedSocket {
    listener: UnixListener,
    first_stream: Option<UnixStream>,
}

/// `couch scenes [socket path]`: serves until it is stopped.
pub fn run(words: &[&str]) -> Result<(), MakerError> {
    let config = ServerConfig::from_env();
    let socket = match words {
        [] => listener_from_stdin()?,
        [path] => AcceptedSocket {
            listener: bind_socket(Path::new(path))?,
            first_stream: None,
        },
        _ => return Err(MakerError::Usage),
    };
    serve_listener(socket.listener, socket.first_stream, config, None);
    Ok(())
}

/// The service's side: hands one tiny film in, and gets its JPEG.
/// `Ok(None)`: the helper looked at it, and no picture comes out of this one. That will not change.
/// `Err(..)`: the helper is not there, too slow, in trouble, or answered nonsense. Another try may work.
pub fn make(socket: &Path, film: &[u8], within: Duration) -> Result<Option<Vec<u8>>, MakerError> {
    if film.len() > FILM_BYTES_MAX {
        return Err(MakerError::FilmTooLarge);
    }
    let deadline = Instant::now() + within;
    let mut stream = UnixStream::connect(socket).map_err(|_| MakerError::Unreachable)?;
    write_all_until(&mut stream, film, deadline)?;
    stream
        .shutdown(Shutdown::Write)
        .map_err(|_| MakerError::GaveUp)?;

    let mut reply = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let remaining = remaining_until(deadline)?;
        stream
            .set_read_timeout(Some(remaining))
            .map_err(|_| MakerError::GaveUp)?;
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                if reply.len().saturating_add(count) > PICTURE_BYTES_MAX {
                    return Err(MakerError::Nonsense);
                }
                let piece = chunk.get(..count).ok_or(MakerError::Nonsense)?;
                reply.extend_from_slice(piece);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(err) if is_timeout(&err) => return Err(MakerError::TimedOut),
            Err(_) => return Err(MakerError::GaveUp),
        }
    }

    if reply.is_empty() {
        return Err(MakerError::GaveUp);
    }
    if reply == NOTHING {
        return Ok(None);
    }
    validate_jpeg(&reply)?;
    Ok(Some(reply))
}

fn remaining_until(deadline: Instant) -> Result<Duration, MakerError> {
    let now = Instant::now();
    if now >= deadline {
        return Err(MakerError::TimedOut);
    }
    Ok(deadline.saturating_duration_since(now))
}

fn write_all_until(
    stream: &mut UnixStream,
    bytes: &[u8],
    deadline: Instant,
) -> Result<(), MakerError> {
    let mut written: usize = 0;
    while written < bytes.len() {
        let remaining = remaining_until(deadline)?;
        stream
            .set_write_timeout(Some(remaining))
            .map_err(|_| MakerError::GaveUp)?;
        let pending = bytes.get(written..).ok_or(MakerError::GaveUp)?;
        match stream.write(pending) {
            Ok(0) => return Err(MakerError::GaveUp),
            Ok(count) => written = written.saturating_add(count),
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(err) if is_timeout(&err) => return Err(MakerError::TimedOut),
            Err(_) => return Err(MakerError::GaveUp),
        }
    }
    Ok(())
}

fn is_timeout(err: &std::io::Error) -> bool {
    matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock)
}

fn listener_from_stdin() -> Result<AcceptedSocket, MakerError> {
    let descriptor = std::io::stdin()
        .as_fd()
        .try_clone_to_owned()
        .map_err(|_| MakerError::StdinNotListeningSocket)?;
    listener_from_fd(descriptor)
}

fn listener_from_fd(descriptor: OwnedFd) -> Result<AcceptedSocket, MakerError> {
    let listener = UnixListener::from(descriptor);
    // Check socket family first so we never alter O_NONBLOCK on a terminal, pipe or file.
    if listener.local_addr().is_err() {
        return Err(MakerError::StdinNotListeningSocket);
    }
    if listener.set_nonblocking(true).is_err() {
        return Err(MakerError::StdinNotListeningSocket);
    }
    let probe = loop {
        match listener.accept() {
            Ok((stream, _addr)) => {
                stream.set_nonblocking(false).ok();
                break Ok(Some(stream));
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => break Ok(None),
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(_) => break Err(MakerError::StdinNotListeningSocket),
        }
    };
    listener.set_nonblocking(false).ok();
    let first_stream = probe?;
    Ok(AcceptedSocket {
        listener,
        first_stream,
    })
}

fn bind_socket(path: &Path) -> Result<UnixListener, MakerError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.file_type().is_socket() {
                return Err(MakerError::PathNotASocket);
            }
            // Only remove a socket when nobody is listening on it anymore.
            match UnixStream::connect(path) {
                Ok(_active) => return Err(MakerError::SocketInUse),
                Err(err) if err.kind() == ErrorKind::ConnectionRefused => {
                    fs::remove_file(path)?;
                }
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => return Err(MakerError::Io(err)),
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(MakerError::Io(err)),
    }
    let listener = UnixListener::bind(path)?;
    if let Err(err) = fs::set_permissions(path, fs::Permissions::from_mode(0o600)) {
        fs::remove_file(path).ok();
        return Err(MakerError::Io(err));
    }
    Ok(listener)
}

struct Slots {
    limit: usize,
    active: Mutex<usize>,
    freed: Condvar,
}

struct SlotGuard {
    slots: Arc<Slots>,
}

impl Slots {
    fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            limit,
            active: Mutex::new(0),
            freed: Condvar::new(),
        })
    }

    fn acquire(self: &Arc<Self>) -> SlotGuard {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *active >= self.limit {
            active = self
                .freed
                .wait(active)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        *active += 1;
        SlotGuard {
            slots: Arc::clone(self),
        }
    }

    fn wait_all_idle(&self) {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *active > 0 {
            active = self
                .freed
                .wait(active)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        let mut active = self
            .slots
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *active = active.saturating_sub(1);
        self.slots.freed.notify_all();
    }
}

fn serve_listener(
    listener: UnixListener,
    first_stream: Option<UnixStream>,
    config: ServerConfig,
    stop: Option<Arc<AtomicBool>>,
) {
    note("scene maker ready");
    let slots = Slots::new(config.max_in_flight.max(1));

    if let Some(stream) = first_stream {
        let guard = slots.acquire();
        spawn_worker(stream, config.clone(), guard);
    }

    loop {
        if stop
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
        {
            break;
        }
        // Hold a worker slot before accepting so extra clients wait in the socket queue.
        let guard = slots.acquire();
        if stop
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
        {
            drop(guard);
            break;
        }
        match listener.accept() {
            Ok((stream, _addr)) => {
                if stop
                    .as_ref()
                    .is_some_and(|flag| flag.load(Ordering::Acquire))
                {
                    drop(guard);
                    break;
                }
                spawn_worker(stream, config.clone(), guard);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => {
                drop(guard);
            }
            Err(_) => {
                drop(guard);
                thread::sleep(Duration::from_millis(20));
            }
        }
    }

    slots.wait_all_idle();
}

fn spawn_worker(stream: UnixStream, config: ServerConfig, guard: SlotGuard) {
    let spawned = thread::Builder::new()
        .name("scene-worker".to_owned())
        .spawn(move || {
            let _slot = guard;
            handle_connection(stream, &config);
        });
    if spawned.is_err() {
        // Dropping the closure on spawn failure already releases the worker slot.
        thread::sleep(Duration::from_millis(20));
    }
}

fn handle_connection(mut stream: UnixStream, config: &ServerConfig) {
    let Some(film) = read_film(&mut stream, config.io_timeout) else {
        return;
    };
    if film.is_empty() {
        return;
    }
    match transcode(&config.ffmpeg, &film, config.run_limit) {
        Look::Picture(jpeg) => write_answer(&mut stream, &jpeg, config.io_timeout),
        Look::Nothing => write_answer(&mut stream, NOTHING, config.io_timeout),
        Look::Trouble => {}
    }
}

fn read_film(stream: &mut UnixStream, io_timeout: Duration) -> Option<Vec<u8>> {
    let deadline = Instant::now() + io_timeout;
    let mut film = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        let remaining = deadline.saturating_duration_since(now);
        stream.set_read_timeout(Some(remaining)).ok()?;
        match stream.read(&mut chunk) {
            Ok(0) => return Some(film),
            Ok(count) => {
                if film.len().saturating_add(count) > FILM_BYTES_MAX {
                    return None;
                }
                let piece = chunk.get(..count)?;
                film.extend_from_slice(piece);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

fn write_answer(stream: &mut UnixStream, answer: &[u8], io_timeout: Duration) {
    let deadline = Instant::now() + io_timeout;
    let mut written: usize = 0;
    while written < answer.len() {
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        let remaining = deadline.saturating_duration_since(now);
        if stream.set_write_timeout(Some(remaining)).is_err() {
            return;
        }
        let Some(pending) = answer.get(written..) else {
            return;
        };
        match stream.write(pending) {
            Ok(0) => return,
            Ok(count) => written = written.saturating_add(count),
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

/// What came of one look at a film.
#[derive(Debug, PartialEq, Eq)]
enum Look {
    Picture(Vec<u8>),
    /// `ffmpeg` looked and nothing usable came out of it.
    Nothing,
    /// `ffmpeg` could not be started, took too long, or was killed. That says nothing about the film.
    Trouble,
}

/// `run_limit` is for both looks together, so that whoever waits for the answer knows how long that can take.
fn transcode(ffmpeg: &Path, film: &[u8], run_limit: Duration) -> Look {
    let deadline = Instant::now() + run_limit;
    let Some(first) = run_ffmpeg_once(ffmpeg, film, SDR_FILTER, deadline) else {
        return Look::Trouble;
    };
    if !first.succeeded || !is_hdr_stream(&first.stderr) {
        return first.into_look();
    }
    drop(first);
    match run_ffmpeg_once(ffmpeg, film, HDR_FILTER, deadline) {
        Some(second) => second.into_look(),
        None => Look::Trouble,
    }
}

/// A run of `ffmpeg` that ended by itself.
struct FfmpegOutcome {
    succeeded: bool,
    stdout: Vec<u8>,
    stdout_too_large: bool,
    stderr: Vec<u8>,
}

impl FfmpegOutcome {
    fn into_look(self) -> Look {
        if !self.succeeded || self.stdout_too_large || validate_jpeg(&self.stdout).is_err() {
            return Look::Nothing;
        }
        Look::Picture(self.stdout)
    }
}

/// `None`: it did not come to an end of its own (not started, too slow, killed).
fn run_ffmpeg_once(
    ffmpeg: &Path,
    film: &[u8],
    filter: &str,
    deadline: Instant,
) -> Option<FfmpegOutcome> {
    let mut command = Command::new(ffmpeg);
    command.env_clear();
    if let Some(path_env) = std::env::var_os("PATH") {
        command.env("PATH", path_env);
    }
    // Limit decoder, filtergraph and encoder to one thread each so four parallel jobs fit in TasksMax=64.
    command
        .args([
            "-hide_banner",
            "-nostdin",
            "-v",
            "info",
            "-nostats",
            "-threads",
            "1",
            "-filter_threads",
            "1",
            "-protocol_whitelist",
            "pipe",
            "-codec_whitelist",
            CODEC_WHITELIST,
            "-f",
            "matroska",
            "-i",
            "pipe:0",
            "-map",
            "0:v:0",
            "-an",
            "-sn",
            "-dn",
            "-frames:v",
            "1",
            "-vf",
            filter,
            "-threads",
            "1",
            "-q:v",
            "5",
            "-f",
            "mjpeg",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let Ok(mut child) = command.spawn() else {
        if !HAS_SAID_NO_FFMPEG.swap(true, Ordering::Relaxed) {
            note("scene maker: cannot start ffmpeg, so there are no pictures");
        }
        return None;
    };

    let child_stdin = child.stdin.take();
    let child_stdout = child.stdout.take();
    let child_stderr = child.stderr.take();

    thread::scope(|scope| {
        let stdin_task = scope.spawn(move || {
            if let Some(mut pipe) = child_stdin {
                pipe.write_all(film).ok();
            }
        });

        let stdout_task = scope.spawn(move || {
            let mut out = Vec::new();
            let mut too_large = false;
            if let Some(mut pipe) = child_stdout {
                let mut chunk = [0u8; 8192];
                loop {
                    match pipe.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(count) => {
                            if out.len().saturating_add(count) > PICTURE_BYTES_MAX {
                                too_large = true;
                                break;
                            }
                            if let Some(piece) = chunk.get(..count) {
                                out.extend_from_slice(piece);
                            }
                        }
                        Err(err) if err.kind() == ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
            }
            (out, too_large)
        });

        let stderr_task = scope.spawn(move || {
            let mut kept = Vec::new();
            if let Some(mut pipe) = child_stderr {
                let mut chunk = [0u8; 4096];
                loop {
                    match pipe.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(count) => {
                            let room = STDERR_KEEP_MAX.saturating_sub(kept.len());
                            let take = count.min(room);
                            if take > 0
                                && let Some(piece) = chunk.get(..take)
                            {
                                kept.extend_from_slice(piece);
                            }
                        }
                        Err(err) if err.kind() == ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
            }
            kept
        });

        let mut step = Duration::from_millis(2);
        let status = loop {
            match child.try_wait() {
                Ok(Some(exit)) => break Some(exit),
                Ok(None) => {
                    let now = Instant::now();
                    if now >= deadline {
                        child.kill().ok();
                        child.wait().ok();
                        break None;
                    }
                    let wait = step.min(deadline.saturating_duration_since(now));
                    thread::sleep(wait);
                    step = (step * 2).min(Duration::from_millis(10));
                }
                Err(_) => {
                    child.kill().ok();
                    child.wait().ok();
                    break None;
                }
            }
        };

        let fed = stdin_task.join();
        let said = stdout_task.join();
        let told = stderr_task.join();
        fed.ok()?;
        let (stdout, stdout_too_large) = said.ok()?;
        // Killed by a signal (the memory limit, for one) is no answer: then there is no exit code. When it
        // said too much we stopped listening ourselves, and however it ended then, it has answered.
        let succeeded = !stdout_too_large && status?.code()? == 0;
        Some(FfmpegOutcome {
            succeeded,
            stdout,
            stdout_too_large,
            stderr: told.ok()?,
        })
    })
}

fn is_hdr_stream(stderr: &[u8]) -> bool {
    let text = String::from_utf8_lossy(stderr);
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("Output #0") {
            break;
        }
        if trimmed.starts_with("Stream #0:") && trimmed.contains(": Video:") {
            return trimmed.contains("smpte2084") || trimmed.contains("arib-std-b67");
        }
    }
    false
}

fn validate_jpeg(bytes: &[u8]) -> Result<(u16, u16), MakerError> {
    if bytes.len() > PICTURE_BYTES_MAX
        || !bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || !bytes.ends_with(&[0xFF, 0xD9])
    {
        return Err(MakerError::Nonsense);
    }
    let mut pos: usize = 2;
    let mut dimensions: Option<(u16, u16)> = None;
    loop {
        let first = *bytes.get(pos).ok_or(MakerError::Nonsense)?;
        if first != 0xFF {
            return Err(MakerError::Nonsense);
        }
        // Any number of 0xFF fill bytes may precede a marker byte.
        while bytes.get(pos) == Some(&0xFF) {
            pos += 1;
        }
        let marker = *bytes.get(pos).ok_or(MakerError::Nonsense)?;
        pos += 1;
        match marker {
            0x00 | 0xD8 => return Err(MakerError::Nonsense),
            0xDA | 0xD9 => return dimensions.ok_or(MakerError::Nonsense),
            0x01 | 0xD0..=0xD7 => {}
            _ => {
                let seg_len = usize::from(read_be_u16(bytes, pos)?);
                if seg_len < 2 {
                    return Err(MakerError::Nonsense);
                }
                let seg_end = pos.checked_add(seg_len).ok_or(MakerError::Nonsense)?;
                if seg_end > bytes.len() {
                    return Err(MakerError::Nonsense);
                }
                if is_sof_marker(marker) {
                    if dimensions.is_some() || seg_len < 8 {
                        return Err(MakerError::Nonsense);
                    }
                    let height = read_be_u16(bytes, pos + 3)?;
                    let width = read_be_u16(bytes, pos + 5)?;
                    let components = *bytes.get(pos + 7).ok_or(MakerError::Nonsense)?;
                    let expected_len = 8 + 3 * usize::from(components);
                    if components == 0
                        || seg_len != expected_len
                        || !(MIN_DIMENSION..=MAX_WIDTH).contains(&width)
                        || !(MIN_DIMENSION..=MAX_HEIGHT).contains(&height)
                    {
                        return Err(MakerError::Nonsense);
                    }
                    dimensions = Some((width, height));
                }
                pos = seg_end;
            }
        }
    }
}

const fn is_sof_marker(marker: u8) -> bool {
    matches!(
        marker,
        0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
    )
}

fn read_be_u16(bytes: &[u8], offset: usize) -> Result<u16, MakerError> {
    let high = *bytes.get(offset).ok_or(MakerError::Nonsense)?;
    let low = *bytes.get(offset + 1).ok_or(MakerError::Nonsense)?;
    Ok(u16::from_be_bytes([high, low]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    /// Minimal structurally valid JPEG with the requested width and height in SOF0.
    fn synthetic_jpeg(width: u16, height: u16) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&[0xFF, 0xD8]); // SOI
        // APP0 segment with a decoy FF C0 inside to prove the parser skips non-SOF payloads.
        out.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x08, 0xFF, 0xC0, 0x00, 0x0B, 0x00, 0x01]);
        // SOF0: length = 8 + 3*1 = 11, precision = 8, height, width, 1 component
        out.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x0B, 0x08]);
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&[0x01, 0x01, 0x11, 0x00]);
        // SOS (minimal 8-byte header) + 1 byte entropy + EOI
        out.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00]);
        out.push(0x00);
        out.extend_from_slice(&[0xFF, 0xD9]);
        out
    }

    fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, body).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    struct RunningServer {
        socket: PathBuf,
        stop: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl RunningServer {
        fn start(socket: PathBuf, config: ServerConfig) -> Self {
            let listener = bind_socket(&socket).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_flag = Arc::clone(&stop);
            let handle = thread::spawn(move || {
                serve_listener(listener, None, config, Some(stop_flag));
            });
            Self {
                socket,
                stop,
                handle: Some(handle),
            }
        }
    }

    impl Drop for RunningServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            UnixStream::connect(&self.socket).ok();
            if let Some(handle) = self.handle.take() {
                handle.join().ok();
            }
        }
    }

    #[test]
    fn jpeg_validation_checks_bounds_and_framing() {
        assert_eq!(validate_jpeg(&synthetic_jpeg(16, 16)).unwrap(), (16, 16));
        assert_eq!(
            validate_jpeg(&synthetic_jpeg(480, 270)).unwrap(),
            (480, 270)
        );
        assert_eq!(
            validate_jpeg(&synthetic_jpeg(480, 202)).unwrap(),
            (480, 202)
        );

        // Out-of-bounds dimensions.
        assert!(validate_jpeg(&synthetic_jpeg(15, 16)).is_err());
        assert!(validate_jpeg(&synthetic_jpeg(16, 15)).is_err());
        assert!(validate_jpeg(&synthetic_jpeg(481, 270)).is_err());
        assert!(validate_jpeg(&synthetic_jpeg(480, 271)).is_err());

        // Missing framing or garbage.
        assert!(validate_jpeg(b"not a jpeg").is_err());
        let mut no_eoi = synthetic_jpeg(200, 100);
        no_eoi.pop();
        assert!(validate_jpeg(&no_eoi).is_err());

        // No SOF before SOS.
        let no_sof = [
            0xFF, 0xD8, 0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00, 0xFF, 0xD9,
        ];
        assert!(validate_jpeg(&no_sof).is_err());

        // Over PICTURE_BYTES_MAX.
        let mut oversized = synthetic_jpeg(200, 100);
        oversized.truncate(oversized.len() - 2);
        oversized.resize(PICTURE_BYTES_MAX + 1, 0x00);
        oversized[PICTURE_BYTES_MAX - 1] = 0xFF;
        oversized[PICTURE_BYTES_MAX] = 0xD9;
        assert!(validate_jpeg(&oversized).is_err());
    }

    #[test]
    fn hdr_detection_checks_only_input_video_stream() {
        let pq_hdr = b"Input #0, matroska,webm, from 'pipe:0':\n  Stream #0:0(eng): Video: hevc (Main 10), yuv420p10le(tv, bt2020nc/bt2020/smpte2084, progressive), 3840x2160\n";
        let hlg = b"Input #0, matroska,webm, from 'pipe:0':\n  Stream #0:0: Video: hevc, yuv420p10le(tv, bt2020nc/bt2020/arib-std-b67, progressive), 3840x2160\n";
        let sdr = b"Input #0, matroska,webm, from 'pipe:0':\n  Metadata:\n    TITLE           : smpte2084\n  Stream #0:0: Video: h264, yuv420p(tv, bt709, progressive), 1920x1080\nOutput #0, mjpeg, to 'pipe:1':\n  Stream #0:0: Video: mjpeg, smpte2084\n";
        assert!(is_hdr_stream(pq_hdr));
        assert!(is_hdr_stream(hlg));
        assert!(!is_hdr_stream(sdr));
    }

    #[test]
    fn round_trip_with_fake_ffmpeg_passes_exact_bytes_and_clean_env() {
        let dir = tempfile::tempdir().unwrap();
        let expected_jpg = synthetic_jpeg(480, 202);
        let jpg_path = dir.path().join("out.jpg");
        let captured_in = dir.path().join("in.bin");
        let captured_env = dir.path().join("env.txt");
        let captured_args = dir.path().join("args.txt");
        fs::write(&jpg_path, &expected_jpg).unwrap();

        let script = write_script(
            dir.path(),
            "fake-ffmpeg.sh",
            &format!(
                "#!/bin/sh\ncat > '{}'\nenv > '{}'\nprintf '%s\\n' \"$*\" > '{}'\necho '  Stream #0:0: Video: h264, yuv420p(tv, bt709), 1920x1080' >&2\ncat '{}'\n",
                captured_in.display(),
                captured_env.display(),
                captured_args.display(),
                jpg_path.display()
            ),
        );

        let socket = dir.path().join("scenes.sock");
        let _server = RunningServer::start(
            socket.clone(),
            ServerConfig {
                ffmpeg: script,
                run_limit: Duration::from_secs(2),
                io_timeout: Duration::from_secs(2),
                max_in_flight: 4,
            },
        );

        let film = b"EBML-tiny-film-payload-12345";
        let got = make(&socket, film, Duration::from_secs(3))
            .unwrap()
            .unwrap();
        assert_eq!(got, expected_jpg);
        assert_eq!(fs::read(&captured_in).unwrap(), film);

        let args = fs::read_to_string(&captured_args).unwrap();
        for required in [
            "-hide_banner",
            "-nostdin",
            "-v info",
            "-nostats",
            "-threads 1",
            "-filter_threads 1",
            "-protocol_whitelist pipe",
            "-codec_whitelist h264,hevc,av1,libdav1d,libaom-av1,vp9,vp8,mpeg2video,mpeg4,vc1,mjpeg",
            "-f matroska -i pipe:0",
            "-map 0:v:0 -an -sn -dn -frames:v 1",
            "-q:v 5 -f mjpeg pipe:1",
        ] {
            assert!(args.contains(required), "missing {required:?} in {args:?}");
        }

        // Only PATH (plus shell-internal PWD/SHLVL/_ if sh sets them) may be present; no HOME or CARGO vars.
        let env_text = fs::read_to_string(&captured_env).unwrap();
        for line in env_text.lines() {
            let key = line.split('=').next().unwrap_or("");
            assert!(
                matches!(key, "PATH" | "PWD" | "SHLVL" | "_"),
                "unexpected env var leaked to ffmpeg: {line}"
            );
        }
    }

    #[test]
    fn hdr_triggers_exact_two_runs_with_tonemap_and_fails_cleanly_on_second_error() {
        let dir = tempfile::tempdir().unwrap();
        let pass1_jpg = synthetic_jpeg(480, 202);
        let pass2_jpg = synthetic_jpeg(320, 180);
        let pass1_path = dir.path().join("p1.jpg");
        let pass2_path = dir.path().join("p2.jpg");
        let runs_log = dir.path().join("runs.log");
        fs::write(&pass1_path, &pass1_jpg).unwrap();
        fs::write(&pass2_path, &pass2_jpg).unwrap();

        let script = write_script(
            dir.path(),
            "hdr-ffmpeg.sh",
            &format!(
                "#!/bin/sh\ncat > /dev/null\nprintf '%s\\n' \"$*\" >> '{}'\necho '  Stream #0:0: Video: hevc, yuv420p10le(tv, bt2020nc/bt2020/smpte2084), 3840x2160' >&2\ncase \"$*\" in\n  *tonemap=mobius:desat=0*) cat '{}' ;;\n  *) cat '{}' ;;\nesac\n",
                runs_log.display(),
                pass2_path.display(),
                pass1_path.display()
            ),
        );

        let socket = dir.path().join("hdr.sock");
        let _server = RunningServer::start(
            socket.clone(),
            ServerConfig {
                ffmpeg: script,
                run_limit: Duration::from_secs(2),
                io_timeout: Duration::from_secs(2),
                max_in_flight: 4,
            },
        );

        let got = make(&socket, b"hdr-film", Duration::from_secs(3))
            .unwrap()
            .unwrap();
        assert_eq!(got, pass2_jpg);
        let lines: Vec<String> = fs::read_to_string(&runs_log)
            .unwrap()
            .lines()
            .map(ToOwned::to_owned)
            .collect();
        assert_eq!(lines.len(), 2);
        assert!(!lines[0].contains("tonemap=mobius"));
        assert!(lines[1].contains("zscale=t=linear:npl=203:p=bt709:m=gbr:r=full"));
        assert!(lines[1].contains("tonemap=mobius:desat=0"));

        // When the second run fails, the first (grey) picture must be thrown away -> Ok(None).
        let fail_second_script = write_script(
            dir.path(),
            "hdr-fail2.sh",
            &format!(
                "#!/bin/sh\ncat > /dev/null\necho '  Stream #0:0: Video: hevc, yuv420p10le(tv, bt2020nc/bt2020/arib-std-b67), 3840x2160' >&2\ncase \"$*\" in\n  *tonemap=mobius:desat=0*) exit 1 ;;\n  *) cat '{}' ;;\nesac\n",
                pass1_path.display()
            ),
        );
        let socket2 = dir.path().join("hdr-fail2.sock");
        let _server2 = RunningServer::start(
            socket2.clone(),
            ServerConfig {
                ffmpeg: fail_second_script,
                run_limit: Duration::from_secs(2),
                io_timeout: Duration::from_secs(2),
                max_in_flight: 4,
            },
        );
        let second_out = make(&socket2, b"hlg-film", Duration::from_secs(3)).unwrap();
        assert_eq!(second_out, None);
    }

    #[test]
    fn hanging_ffmpeg_is_killed_after_limit() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("hang.pid");
        let script = write_script(
            dir.path(),
            "hang.sh",
            &format!(
                "#!/bin/sh\necho $$ > '{}'\nexec sleep 30\n",
                pid_file.display()
            ),
        );
        let socket = dir.path().join("hang.sock");
        let _server = RunningServer::start(
            socket.clone(),
            ServerConfig {
                ffmpeg: script,
                run_limit: Duration::from_millis(350),
                io_timeout: Duration::from_secs(2),
                max_in_flight: 4,
            },
        );

        let started = Instant::now();
        let result = make(&socket, b"stuck", Duration::from_secs(3));
        let elapsed = started.elapsed();
        assert!(matches!(result, Err(MakerError::GaveUp)), "{result:?}");
        assert!(
            elapsed < Duration::from_secs(2),
            "hanging run should be killed promptly, took {elapsed:?}"
        );
        let pid = fs::read_to_string(&pid_file).unwrap().trim().to_owned();
        assert!(
            !Path::new(&format!("/proc/{pid}")).exists(),
            "killed ffmpeg pid {pid} should be reaped"
        );
    }

    #[test]
    fn empty_ffmpeg_answer_gives_ok_none_and_ffmpeg_stderr_never_enters_log() {
        let dir = tempfile::tempdir().unwrap();
        let script = write_script(
            dir.path(),
            "empty.sh",
            "#!/bin/sh\ncat > /dev/null\necho 'SECRET_FFMPEG_STDERR_LINE' >&2\nexit 0\n",
        );
        let ((), lines) = crate::log::tests::capture(|| {
            let outcome = transcode(&script, b"empty", Duration::from_secs(2));
            assert_eq!(outcome, Look::Nothing);
        });
        assert!(
            lines
                .iter()
                .all(|line| !line.contains("SECRET_FFMPEG_STDERR_LINE")),
            "ffmpeg stderr leaked into log: {lines:?}"
        );

        let socket = dir.path().join("empty.sock");
        let _server = RunningServer::start(
            socket.clone(),
            ServerConfig {
                ffmpeg: script,
                run_limit: Duration::from_secs(2),
                io_timeout: Duration::from_secs(2),
                max_in_flight: 4,
            },
        );
        assert_eq!(
            make(&socket, b"empty", Duration::from_secs(2)).unwrap(),
            None
        );
    }

    #[test]
    fn missing_ffmpeg_is_trouble_and_is_said_once_not_for_every_picture() {
        let config = ServerConfig {
            ffmpeg: PathBuf::from("/nonexistent/couch-test-ffmpeg"),
            ..ServerConfig::from_env()
        };
        let ((), lines) = crate::log::tests::capture(|| {
            for _ in 0..3 {
                let (mut asks, answers) = UnixStream::pair().unwrap();
                asks.write_all(b"anything").unwrap();
                asks.shutdown(Shutdown::Write).unwrap();
                handle_connection(answers, &config);
                let mut answer = Vec::new();
                asks.read_to_end(&mut answer).unwrap();
                assert!(answer.is_empty());
            }
        });
        assert_eq!(lines.len(), 1, "{lines:?}");
    }

    #[test]
    fn killed_ffmpeg_says_nothing_about_the_film() {
        let dir = tempfile::tempdir().unwrap();
        let script = write_script(
            dir.path(),
            "killed.sh",
            "#!/bin/sh\ncat > /dev/null\nkill -9 $$\n",
        );
        let socket = dir.path().join("killed.sock");
        let _server = RunningServer::start(
            socket.clone(),
            ServerConfig {
                ffmpeg: script,
                run_limit: Duration::from_secs(2),
                io_timeout: Duration::from_secs(2),
                max_in_flight: 4,
            },
        );
        let result = make(&socket, b"film", Duration::from_secs(3));
        assert!(matches!(result, Err(MakerError::GaveUp)), "{result:?}");
    }

    #[test]
    fn a_helper_that_hangs_up_is_in_trouble_but_not_away() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("hangs-up.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let mock = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            // What it did not read makes the other side see an error, and not just an empty answer.
            stream.read_exact(&mut [0; 10]).unwrap();
        });
        let outcome = make(&socket, &vec![7; 1_000_000], Duration::from_secs(2));
        assert!(matches!(outcome, Err(MakerError::GaveUp)), "{outcome:?}");
        mock.join().unwrap();
    }

    #[test]
    fn both_looks_at_an_hdr_picture_share_one_limit() {
        let dir = tempfile::tempdir().unwrap();
        let script = write_script(
            dir.path(),
            "slow-hdr.sh",
            "#!/bin/sh\ncat > /dev/null\ncase \"$*\" in\n  *tonemap*) exec sleep 30 ;;\nesac\nsleep 1\necho '  Stream #0:0: Video: hevc, yuv420p10le(tv, bt2020nc/bt2020/smpte2084)' >&2\n",
        );
        let started = Instant::now();
        let look = transcode(&script, b"hdr-film", Duration::from_millis(1600));
        assert_eq!(look, Look::Trouble);
        assert!(started.elapsed() < Duration::from_millis(2300));
    }

    #[test]
    fn make_rejects_bad_oversized_or_wrong_size_answers() {
        let dir = tempfile::tempdir().unwrap();
        let bad_cases = [
            ("not a jpeg", b"hello world".to_vec()),
            ("too large", {
                let mut big = synthetic_jpeg(200, 150);
                big.truncate(big.len() - 2);
                big.resize(PICTURE_BYTES_MAX + 1, 0x00);
                big[PICTURE_BYTES_MAX - 1] = 0xFF;
                big[PICTURE_BYTES_MAX] = 0xD9;
                big
            }),
            ("too narrow", synthetic_jpeg(12, 100)),
            ("too wide", synthetic_jpeg(482, 200)),
            ("too tall", synthetic_jpeg(200, 272)),
            ("truncated", {
                let mut cut = synthetic_jpeg(200, 100);
                cut.pop();
                cut
            }),
        ];

        for (label, payload) in bad_cases {
            let socket = dir.path().join(format!("{}.sock", label.replace(' ', "_")));
            let listener = UnixListener::bind(&socket).unwrap();
            let mock = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut sink = Vec::new();
                stream.read_to_end(&mut sink).ok();
                stream.write_all(&payload).ok();
            });
            let outcome = make(&socket, b"film", Duration::from_secs(2));
            assert!(
                matches!(outcome, Err(MakerError::Nonsense)),
                "expected Nonsense for {label}, got {outcome:?}"
            );
            mock.join().unwrap();
        }
    }

    #[test]
    fn film_over_nine_megabytes_is_refused_by_both_client_and_server() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("invoked");
        let script = write_script(
            dir.path(),
            "should-not-run.sh",
            &format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        );
        let socket = dir.path().join("limit.sock");
        let _server = RunningServer::start(
            socket.clone(),
            ServerConfig {
                ffmpeg: script,
                run_limit: Duration::from_secs(2),
                io_timeout: Duration::from_secs(5),
                max_in_flight: 4,
            },
        );

        let oversized = vec![0x42u8; FILM_BYTES_MAX + 1];
        assert!(matches!(
            make(&socket, &oversized, Duration::from_secs(3)),
            Err(MakerError::FilmTooLarge)
        ));

        // Bypass `make` to prove the server itself enforces FILM_BYTES_MAX and closes without an answer.
        let mut raw = UnixStream::connect(&socket).unwrap();
        raw.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        raw.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        raw.write_all(&oversized).ok();
        raw.shutdown(Shutdown::Write).ok();
        let mut answer = Vec::new();
        raw.read_to_end(&mut answer).unwrap();
        assert!(answer.is_empty());
        assert!(
            !marker.exists(),
            "ffmpeg must not be invoked when input exceeds FILM_BYTES_MAX"
        );
    }

    #[test]
    fn five_clients_at_once_with_one_silent_client() {
        let dir = tempfile::tempdir().unwrap();
        let jpg = synthetic_jpeg(320, 180);
        let jpg_path = dir.path().join("ok.jpg");
        fs::write(&jpg_path, &jpg).unwrap();
        let script = write_script(
            dir.path(),
            "fast.sh",
            &format!(
                "#!/bin/sh\ncat > /dev/null\nsleep 0.05\ncat '{}'\n",
                jpg_path.display()
            ),
        );

        let socket = dir.path().join("five.sock");
        let _server = RunningServer::start(
            socket.clone(),
            ServerConfig {
                ffmpeg: script,
                run_limit: Duration::from_secs(2),
                io_timeout: Duration::from_millis(600),
                max_in_flight: 4,
            },
        );

        // One client connects and stays silent (never shuts down write).
        let mut silent = UnixStream::connect(&socket).unwrap();
        silent
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();

        // Four more clients connect at the exact same moment (5 total > 4 slots).
        let barrier = Arc::new(Barrier::new(4));
        let mut tasks = Vec::new();
        for idx in 0..4 {
            let sock = socket.clone();
            let bar = Arc::clone(&barrier);
            let want = jpg.clone();
            tasks.push(thread::spawn(move || {
                bar.wait();
                let got = make(
                    &sock,
                    format!("film-{idx}").as_bytes(),
                    Duration::from_secs(3),
                )
                .unwrap()
                .unwrap();
                assert_eq!(got, want);
            }));
        }
        let started = Instant::now();
        for task in tasks {
            task.join().unwrap();
        }
        // All 4 real clients finished without waiting for the silent client's timeout.
        assert!(started.elapsed() < Duration::from_millis(550));

        // The silent client is still cut off by io_timeout (~600ms) and gets EOF.
        let mut buf = Vec::new();
        silent.read_to_end(&mut buf).unwrap();
        assert!(buf.is_empty());

        // Four silent clients fill all slots; a fifth waits in the socket queue and succeeds once they time out.
        let mut four_silent = Vec::new();
        for _ in 0..4 {
            four_silent.push(UnixStream::connect(&socket).unwrap());
        }
        let queued = make(&socket, b"queued-fifth", Duration::from_secs(3))
            .unwrap()
            .unwrap();
        assert_eq!(queued, jpg);
        drop(four_silent);
    }

    #[test]
    fn oversized_ffmpeg_output_is_never_sent_and_counts_as_no_picture() {
        let dir = tempfile::tempdir().unwrap();
        let big_path = dir.path().join("big.bin");
        fs::write(&big_path, vec![0xAAu8; PICTURE_BYTES_MAX + 64]).unwrap();
        let script = write_script(
            dir.path(),
            "big.sh",
            &format!("#!/bin/sh\ncat > /dev/null\ncat '{}'\n", big_path.display()),
        );
        let socket = dir.path().join("big.sock");
        let _server = RunningServer::start(
            socket.clone(),
            ServerConfig {
                ffmpeg: script,
                run_limit: Duration::from_secs(2),
                io_timeout: Duration::from_secs(2),
                max_in_flight: 4,
            },
        );
        let mut raw = UnixStream::connect(&socket).unwrap();
        raw.write_all(b"film").unwrap();
        raw.shutdown(Shutdown::Write).unwrap();
        let mut reply = Vec::new();
        raw.read_to_end(&mut reply).unwrap();
        assert_eq!(reply, NOTHING);
    }

    #[test]
    fn stale_socket_is_replaced_normal_file_is_untouched_and_missing_helper_errors() {
        let dir = tempfile::tempdir().unwrap();

        // Stale socket: bind and drop listener without unlinking.
        let stale = dir.path().join("stale.sock");
        {
            let _old = UnixListener::bind(&stale).unwrap();
        }
        assert!(stale.exists());
        let bound = bind_socket(&stale).unwrap();
        let mode = fs::metadata(&stale).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        // An active listener must not be replaced.
        assert!(matches!(bind_socket(&stale), Err(MakerError::SocketInUse)));
        drop(bound);

        // Normal file: left alone and returns an error.
        let regular = dir.path().join("keep-me.txt");
        fs::write(&regular, b"do not delete").unwrap();
        assert!(matches!(
            bind_socket(&regular),
            Err(MakerError::PathNotASocket)
        ));
        assert_eq!(fs::read(&regular).unwrap(), b"do not delete");

        // Missing helper: make returns Unreachable.
        let missing = dir.path().join("nobody-home.sock");
        assert!(matches!(
            make(&missing, b"film", Duration::from_secs(1)),
            Err(MakerError::Unreachable)
        ));
    }

    #[test]
    fn stdin_socket_validation_accepts_listening_and_rejects_non_listening_fds() {
        let dir = tempfile::tempdir().unwrap();

        // Regular file fd is rejected.
        let file = fs::File::open("/dev/null").unwrap();
        let cloned = file.as_fd().try_clone_to_owned().unwrap();
        assert!(matches!(
            listener_from_fd(cloned),
            Err(MakerError::StdinNotListeningSocket)
        ));

        // Connected Unix socket pair is rejected (not a listening socket).
        let (left, _right) = UnixStream::pair().unwrap();
        let left_fd = left.as_fd().try_clone_to_owned().unwrap();
        assert!(matches!(
            listener_from_fd(left_fd),
            Err(MakerError::StdinNotListeningSocket)
        ));

        // Real listening Unix socket with a client already queued is accepted and preserves the client.
        let sock = dir.path().join("activated.sock");
        let raw_listener = UnixListener::bind(&sock).unwrap();
        let mut client = UnixStream::connect(&sock).unwrap();
        client.write_all(b"early").unwrap();
        client.shutdown(Shutdown::Write).unwrap();

        let owned = raw_listener.as_fd().try_clone_to_owned().unwrap();
        drop(raw_listener);
        let accepted_socket = listener_from_fd(owned).unwrap();
        let mut accepted = accepted_socket
            .first_stream
            .expect("queued connection should be preserved");
        let mut got = Vec::new();
        accepted.read_to_end(&mut got).unwrap();
        assert_eq!(got, b"early");
    }
}
