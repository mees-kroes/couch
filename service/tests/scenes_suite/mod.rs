//! The small pictures for skipping, over the real route: a film on a web server of the test, and a pretend helper
//! at the other end of the socket.
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpListener},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use couch::{fetch::TestMediaRoutes, scenes::SceneTuning};
use serde_json::{Value, json};

use crate::common::{Couch, Device};

const FILM_HOST: &str = "film.example";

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

fn load_sample_film(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("crates/key-pictures/tests/films")
        .join(name);
    fs::read(&path).unwrap()
}

fn ebml_vint_size(val: u64) -> Vec<u8> {
    if val < 0x7F {
        vec![u8::try_from(val).unwrap() | 0x80]
    } else if val < 0x3FFF {
        vec![
            u8::try_from(val >> 8).unwrap() | 0x40,
            u8::try_from(val & 0xFF).unwrap(),
        ]
    } else if val < 0x1F_FFFF {
        vec![
            u8::try_from(val >> 16).unwrap() | 0x20,
            u8::try_from((val >> 8) & 0xFF).unwrap(),
            u8::try_from(val & 0xFF).unwrap(),
        ]
    } else {
        vec![
            u8::try_from(val >> 24).unwrap() | 0x10,
            u8::try_from((val >> 16) & 0xFF).unwrap(),
            u8::try_from((val >> 8) & 0xFF).unwrap(),
            u8::try_from(val & 0xFF).unwrap(),
        ]
    }
}

fn ebml_elem(id: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(id.len() + 4 + body.len());
    out.extend_from_slice(id);
    out.extend_from_slice(&ebml_vint_size(u64::try_from(body.len()).unwrap()));
    out.extend_from_slice(body);
    out
}

fn ebml_uint(id: &[u8], val: u64) -> Vec<u8> {
    let bytes = val.to_be_bytes();
    let start = bytes.iter().position(|&byte| byte != 0).unwrap_or(7);
    ebml_elem(id, &bytes[start..])
}

/// Builds a valid Matroska file with one video key picture every 10 s from `0` to `duration_secs`,
/// embedding `SCEN<u32 sec>` inside each key picture so the pretend helper can tell which second
/// was decoded.
fn build_tagged_mkv(duration_secs: u32, payload_pad: usize) -> Vec<u8> {
    let ebml_hdr = ebml_elem(
        &[0x1A, 0x45, 0xDF, 0xA3],
        &ebml_elem(&[0x42, 0x82], b"matroska"),
    );
    let mut info_body = Vec::new();
    info_body.extend(ebml_uint(&[0x2A, 0xD7, 0xB1], 1_000_000));
    info_body.extend(ebml_elem(
        &[0x44, 0x89],
        &(f64::from(duration_secs) * 1000.0).to_be_bytes(),
    ));
    let info_elem = ebml_elem(&[0x15, 0x49, 0xA9, 0x66], &info_body);

    let mut vid = Vec::new();
    vid.extend(ebml_uint(&[0xD7], 1));
    vid.extend(ebml_uint(&[0x83], 1));
    vid.extend(ebml_elem(&[0x86], b"V_MPEG4/ISO/AVC"));
    let tracks_elem = ebml_elem(&[0x16, 0x54, 0xAE, 0x6B], &ebml_elem(&[0xAE], &vid));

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
    let info_pos = u64::try_from(dummy_sh.len()).unwrap();
    let tracks_pos = info_pos + u64::try_from(info_elem.len()).unwrap();
    let clusters_start_rel = tracks_pos + u64::try_from(tracks_elem.len()).unwrap();

    let mut cue_entries = Vec::new();
    let mut clusters_buf = Vec::new();
    let pad = vec![0x55_u8; payload_pad];
    let mut sec = 0_u32;
    while sec <= duration_secs {
        let ts_ms = u64::from(sec) * 1000;
        let rel_pos = clusters_start_rel + u64::try_from(clusters_buf.len()).unwrap();
        cue_entries.push((ts_ms, rel_pos));
        let mut cbody = ebml_uint(&[0xE7], ts_ms);
        let mut block = vec![0x81, 0, 0, 0x80];
        block.extend_from_slice(b"SCEN");
        block.extend_from_slice(&sec.to_be_bytes());
        block.extend_from_slice(&pad);
        cbody.extend(ebml_elem(&[0xA3], &block));
        clusters_buf.extend(ebml_elem(&[0x1F, 0x43, 0xB6, 0x75], &cbody));
        sec = sec.saturating_add(10);
    }

    let cues_pos = clusters_start_rel + u64::try_from(clusters_buf.len()).unwrap();
    let mut cues_body = Vec::new();
    for (ts_ms, rel_pos) in cue_entries {
        let mut ctp = ebml_uint(&[0xF7], 1);
        ctp.extend(ebml_uint(&[0xF1], rel_pos));
        let mut cue_point = ebml_uint(&[0xB3], ts_ms);
        cue_point.extend(ebml_elem(&[0xB7], &ctp));
        cues_body.extend(ebml_elem(&[0xBB], &cue_point));
    }
    let cues_elem = ebml_elem(&[0x1C, 0x53, 0xBB, 0x6B], &cues_body);
    let real_sh = make_seek_head(info_pos, tracks_pos, cues_pos);
    assert_eq!(real_sh.len(), dummy_sh.len());

    let mut seg_body = Vec::new();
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

fn extract_tag_second(film_bytes: &[u8]) -> Option<u32> {
    let pos = film_bytes.windows(4).position(|win| win == b"SCEN")?;
    let bytes = film_bytes.get(pos + 4..pos + 8)?;
    Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Test's own HTTP byte-range film server that counts every request and can return forced statuses.
struct FilmServer {
    addr: SocketAddr,
    state: Arc<FilmServerState>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

type FileBytesMap = HashMap<String, Vec<u8>>;
type RequestLog = Vec<(String, String)>;
/// When a request came in, and when its answer went out.
type Answered = (Instant, Instant);
type SharedGate = Arc<Mutex<Option<Arc<Gate>>>>;

#[derive(Default)]
struct FilmServerState {
    files: Mutex<FileBytesMap>,
    forced_status: Mutex<HashMap<String, u16>>,
    requests: Mutex<RequestLog>,
    request_count: AtomicUsize,
    /// How long the server thinks before it answers for a file.
    delays: Mutex<HashMap<String, Duration>>,
    /// The server gives no more than this at once, whatever was asked for.
    piece_max: Mutex<Option<usize>>,
    /// The requests for the very start of a file.
    from_the_start: Mutex<Vec<Answered>>,
}

type FilmEntry<'path> = (&'path str, Vec<u8>);

impl FilmServer {
    fn start(files: &[FilmEntry<'_>]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let state = Arc::new(FilmServerState::default());
        {
            let mut map = state.files.lock().unwrap();
            for (path, bytes) in files {
                map.insert((*path).to_owned(), bytes.clone());
            }
        }
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let shared = Arc::clone(&state);
        let handle = thread::spawn(move || {
            while !stop_flag.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let shared = Arc::clone(&shared);
                        thread::spawn(move || {
                            stream.set_nonblocking(false).ok();
                            stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
                            let mut buf = [0_u8; 4096];
                            let got = stream.read(&mut buf).unwrap_or(0);
                            if got == 0 {
                                return;
                            }
                            let text = String::from_utf8_lossy(&buf[..got]);
                            let path = text
                                .lines()
                                .next()
                                .and_then(|line| line.split_whitespace().nth(1))
                                .unwrap_or("/")
                                .to_owned();
                            let range_hdr = text
                                .lines()
                                .find_map(|line| {
                                    let (key, val) = line.split_once(':')?;
                                    key.trim()
                                        .eq_ignore_ascii_case("range")
                                        .then(|| val.trim().to_owned())
                                })
                                .unwrap_or_default();
                            shared
                                .requests
                                .lock()
                                .unwrap()
                                .push((path.clone(), range_hdr.clone()));
                            shared.request_count.fetch_add(1, Ordering::SeqCst);
                            let came_in = Instant::now();
                            let delay = shared.delays.lock().unwrap().get(&path).copied();
                            thread::sleep(delay.unwrap_or_default());
                            if range_hdr.starts_with("bytes=0-") {
                                let answered = (came_in, Instant::now());
                                shared.from_the_start.lock().unwrap().push(answered);
                            }

                            if let Some(&code) = shared.forced_status.lock().unwrap().get(&path) {
                                let reply = format!(
                                    "HTTP/1.1 {code} Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                );
                                drop(stream.write_all(reply.as_bytes()));
                                return;
                            }
                            let data = shared.files.lock().unwrap().get(&path).cloned();
                            let Some(data) = data else {
                                drop(stream.write_all(
                                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                ));
                                return;
                            };
                            let total = data.len();
                            if let Some(spec) = range_hdr.strip_prefix("bytes=")
                                && let Some((start_s, end_s)) = spec.split_once('-')
                                && let (Ok(start), Ok(req_end)) =
                                    (start_s.parse::<usize>(), end_s.parse::<usize>())
                            {
                                if start >= total {
                                    let reply = format!(
                                        "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                    );
                                    drop(stream.write_all(reply.as_bytes()));
                                    return;
                                }
                                let piece_max = shared.piece_max.lock().unwrap().unwrap_or(total);
                                let end = req_end.min(total - 1).min(start + piece_max - 1);
                                let slice = &data[start..=end];
                                let header = format!(
                                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    slice.len()
                                );
                                drop(stream.write_all(header.as_bytes()));
                                drop(stream.write_all(slice));
                                return;
                            }
                            let header = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                            );
                            drop(stream.write_all(header.as_bytes()));
                            drop(stream.write_all(&data));
                        });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            addr,
            state,
            stop,
            handle: Some(handle),
        }
    }

    fn routes(&self) -> TestMediaRoutes {
        TestMediaRoutes {
            mock_cdn: Some((FILM_HOST.to_owned(), self.addr)),
            mock_hosts: Vec::new(),
            simulated_dns: Vec::new(),
        }
    }

    fn count(&self) -> usize {
        self.state.request_count.load(Ordering::SeqCst)
    }

    fn set_delay(&self, path: &str, delay: Duration) {
        self.state
            .delays
            .lock()
            .unwrap()
            .insert(path.to_owned(), delay);
    }

    fn set_piece_max(&self, bytes: Option<usize>) {
        *self.state.piece_max.lock().unwrap() = bytes;
    }

    fn answered_from_the_start(&self) -> Vec<Answered> {
        let mut all = self.state.from_the_start.lock().unwrap().clone();
        all.sort_unstable();
        all
    }

    fn count_of(&self, path: &str) -> usize {
        let requests = self.state.requests.lock().unwrap();
        requests.iter().filter(|(asked, _)| asked == path).count()
    }

    fn reset_count(&self) {
        self.state.request_count.store(0, Ordering::SeqCst);
        self.state.requests.lock().unwrap().clear();
    }

    fn set_status(&self, path: &str, status: Option<u16>) {
        let mut map = self.state.forced_status.lock().unwrap();
        if let Some(code) = status {
            map.insert(path.to_owned(), code);
        } else {
            map.remove(path);
        }
    }
}

impl Drop for FilmServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            drop(handle.join());
        }
    }
}

#[derive(Clone)]
enum HelperMode {
    Fixed(Vec<u8>),
    Slow(Duration, Vec<u8>),
    /// It looked, and there is no picture in it.
    Nothing,
    /// It closes without a word, as a helper in trouble does.
    Trouble,
    /// Trouble with one moment of the film, and a picture for every other one.
    TroubleAt(u32, Vec<u8>),
}

struct Gate {
    open: Mutex<bool>,
    arrived: AtomicUsize,
    changed: Condvar,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            open: Mutex::new(false),
            arrived: AtomicUsize::new(0),
            changed: Condvar::new(),
        })
    }

    fn wait_until_arrived(&self, count: usize, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while self.arrived.load(Ordering::SeqCst) < count {
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(5));
        }
        true
    }

    fn enter(&self) {
        self.arrived.fetch_add(1, Ordering::SeqCst);
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.changed.wait(open).unwrap();
        }
    }

    fn release(&self) {
        *self.open.lock().unwrap() = true;
        self.changed.notify_all();
    }
}

struct PretendHelper {
    socket: PathBuf,
    mode: Arc<Mutex<HelperMode>>,
    gate: SharedGate,
    decodes: Arc<AtomicUsize>,
    /// Whoever came only to see whether somebody is there.
    knocks: Arc<AtomicUsize>,
    peak_in_flight: Arc<AtomicUsize>,
    decoded_seconds: Arc<Mutex<Vec<u32>>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl PretendHelper {
    fn start(socket: PathBuf, mode: HelperMode) -> Self {
        drop(fs::remove_file(&socket));
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mode = Arc::new(Mutex::new(mode));
        let gate: SharedGate = Arc::new(Mutex::new(None));
        let decodes = Arc::new(AtomicUsize::new(0));
        let knocks = Arc::new(AtomicUsize::new(0));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let peak_in_flight = Arc::new(AtomicUsize::new(0));
        let decoded_seconds = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));

        let mode_c = Arc::clone(&mode);
        let gate_c = Arc::clone(&gate);
        let decodes_c = Arc::clone(&decodes);
        let knocks_c = Arc::clone(&knocks);
        let in_flight_c = Arc::clone(&in_flight);
        let peak_c = Arc::clone(&peak_in_flight);
        let seconds_c = Arc::clone(&decoded_seconds);
        let stop_c = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            while !stop_c.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let mode_c = Arc::clone(&mode_c);
                        let gate_c = Arc::clone(&gate_c);
                        let decodes_c = Arc::clone(&decodes_c);
                        let knocks_c = Arc::clone(&knocks_c);
                        let in_flight_c = Arc::clone(&in_flight_c);
                        let peak_c = Arc::clone(&peak_c);
                        let seconds_c = Arc::clone(&seconds_c);
                        thread::spawn(move || {
                            stream.set_nonblocking(false).ok();
                            let mut input = Vec::new();
                            drop(stream.read_to_end(&mut input));
                            if input.is_empty() {
                                knocks_c.fetch_add(1, Ordering::SeqCst);
                                return;
                            }
                            decodes_c.fetch_add(1, Ordering::SeqCst);
                            let second = extract_tag_second(&input);
                            seconds_c.lock().unwrap().extend(second);
                            let now_active = in_flight_c.fetch_add(1, Ordering::SeqCst) + 1;
                            peak_c.fetch_max(now_active, Ordering::SeqCst);
                            let maybe_gate = gate_c.lock().unwrap().clone();
                            if let Some(barrier) = maybe_gate {
                                barrier.enter();
                            }
                            let current = mode_c.lock().unwrap().clone();
                            match current {
                                HelperMode::Fixed(jpeg) => {
                                    drop(stream.write_all(&jpeg));
                                }
                                HelperMode::Slow(delay, jpeg) => {
                                    thread::sleep(delay);
                                    drop(stream.write_all(&jpeg));
                                }
                                HelperMode::Nothing => {
                                    drop(stream.write_all(b"nothing"));
                                }
                                HelperMode::Trouble => {}
                                HelperMode::TroubleAt(bad, jpeg) => {
                                    if second != Some(bad) {
                                        drop(stream.write_all(&jpeg));
                                    }
                                }
                            }
                            in_flight_c.fetch_sub(1, Ordering::SeqCst);
                        });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            socket,
            mode,
            gate,
            decodes,
            knocks,
            peak_in_flight,
            decoded_seconds,
            stop,
            handle: Some(handle),
        }
    }

    fn set_mode(&self, mode: HelperMode) {
        *self.mode.lock().unwrap() = mode;
    }

    fn set_gate(&self, gate: Option<Arc<Gate>>) {
        *self.gate.lock().unwrap() = gate;
    }

    fn decodes(&self) -> usize {
        self.decodes.load(Ordering::SeqCst)
    }

    fn knocks(&self) -> usize {
        self.knocks.load(Ordering::SeqCst)
    }

    fn peak_in_flight(&self) -> usize {
        self.peak_in_flight.load(Ordering::SeqCst)
    }

    fn decoded_seconds(&self) -> Vec<u32> {
        self.decoded_seconds.lock().unwrap().clone()
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Release);
        drop(UnixStream::connect(&self.socket));
        if let Some(handle) = self.handle.take() {
            drop(handle.join());
        }
        drop(fs::remove_file(&self.socket));
    }
}

impl Drop for PretendHelper {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn film_source_json(
    num: u64,
    path: &str,
    container: Option<&str>,
    size_bytes: usize,
    duration_secs: u64,
    release: &str,
) -> Value {
    let msid = format!("c{num:031x}");
    let mut source = json!({
        "Id": msid,
        "Path": format!("http://{FILM_HOST}{path}"),
        "Size": size_bytes,
        "RunTimeTicks": duration_secs * 10_000_000,
        "Bitrate": 8_000_000,
        "MediaStreams": [
            { "Type": "Video", "Index": 0, "Codec": "h264", "Height": 1080 },
            { "Type": "Audio", "Index": 1, "Codec": "aac", "Language": "eng", "IsDefault": true, "Channels": 2 }
        ],
        "aiostreams": {
            "id": msid,
            "release": release,
            "resolution": "1080p",
            "cached": true,
            "addon": "TestAddon"
        }
    });
    if let Some(cont) = container {
        source["Container"] = json!(cont);
    }
    source
}

fn start_couch_with_scenes(
    socket: Option<PathBuf>,
    film_server: &FilmServer,
    movie_num: u64,
    sources: Vec<Value>,
) -> Couch {
    let couch = Couch::start_custom(|config, upstream, _| {
        config.scenes_socket = socket;
        upstream
            .custom_playback
            .lock()
            .unwrap()
            .insert(movie_num, Value::Array(sources));
    });
    couch.playback.set_test_media_routes(film_server.routes());
    couch
}

fn start_play_ready(device: &Device<'_>, profile: &str, movie_num: u64) -> Value {
    let reply = device.send(
        "POST",
        &format!("/api/play/movie-{movie_num}?profile={profile}"),
        Some("{}"),
    );
    assert_eq!(reply.status, 200, "{}", reply.text());
    let body = reply.json();
    assert_eq!(body["status"], "ready", "{body}");
    body
}

fn wait_until(timeout: Duration, check: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while !check() {
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
    true
}

fn fast_tuning() -> SceneTuning {
    SceneTuning {
        request_wait: Duration::from_millis(250),
        rest: Duration::from_secs(60),
        index_time: Duration::from_secs(5),
        picture_time: Duration::from_secs(5),
        make_time: Duration::from_secs(5),
    }
}

/// A `couch` with one film for each of `files`, `movie-{num}` with that file, and what the page gets for each.
fn start_couch_with_films(
    socket: PathBuf,
    server: &FilmServer,
    files: &[(u64, &str)],
    tuning: SceneTuning,
) -> (Couch, Vec<String>) {
    let couch = Couch::start_custom(|config, upstream, _| {
        config.scenes_socket = Some(socket);
        let mut custom = upstream.custom_playback.lock().unwrap();
        for &(num, path) in files {
            let release = format!("rel-{num}");
            let source = film_source_json(num, path, Some("mkv"), 1_000_000, 120, &release);
            custom.insert(num, Value::Array(vec![source]));
        }
    });
    couch.playback.set_test_media_routes(server.routes());
    couch.playback.scenes().unwrap().set_test_tuning(tuning);
    let dev = couch.connect("home");
    let prefixes = files
        .iter()
        .map(|&(num, _)| {
            let ready = start_play_ready(&dev, "home", num);
            ready["scenes"].as_str().unwrap().to_owned()
        })
        .collect();
    (couch, prefixes)
}

fn status_of(couch: &Couch, prefix: &str, second: u32) -> u16 {
    couch
        .send("GET", &format!("{prefix}{second}.jpg"), &[], None)
        .status
}

#[test]
fn scene_play_answer_field_presence_and_absence() {
    let film = load_sample_film("h264.mkv");
    let server = FilmServer::start(&[("/h264.mkv", film.clone())]);
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("helper.sock");

    // 1. Setting unset: no `scenes` field and no `scenes.db`.
    let couch_off = start_couch_with_scenes(
        None,
        &server,
        10,
        vec![film_source_json(
            10,
            "/h264.mkv",
            Some("mkv"),
            film.len(),
            8,
            "rel-10",
        )],
    );
    let dev_off = couch_off.connect("home");
    let ready_off = start_play_ready(&dev_off, "home", 10);
    assert!(ready_off.get("scenes").is_none(), "{ready_off}");
    assert!(!couch_off.state_dir.join("scenes.db").exists());

    // 2. Setting set: present for mkv, webm, mp4, mov, m4v, and a container of which we do not know the name;
    //    absent for avi/ts, keep: true, kept: true, and stream: null (all rejected).
    let couch = Couch::start_custom(|config, upstream, _| {
        config.scenes_socket = Some(sock.clone());
        let mut custom = upstream.custom_playback.lock().unwrap();
        for (idx, cont) in [
            (20_u64, Some("mkv")),
            (21, Some("webm")),
            (22, Some("mp4")),
            (23, Some("mov")),
            (24, Some("m4v")),
            (25, None),
            (26, Some("avi")),
            (27, Some("ts")),
            (28, Some("matroska,webm")),
        ] {
            custom.insert(
                idx,
                Value::Array(vec![film_source_json(
                    idx,
                    "/h264.mkv",
                    cont,
                    film.len(),
                    8,
                    &format!("rel-{idx}"),
                )]),
            );
        }
    });
    couch.playback.set_test_media_routes(server.routes());
    let dev = couch.connect("home");
    let profiles = dev.page("/api/profiles");
    let images_prefix = profiles["images"].as_str().unwrap();

    for num in [20, 21, 22, 23, 24, 25, 28] {
        let ready = start_play_ready(&dev, "home", num);
        let expected = format!(
            "{images_prefix}scene/{}/{}/",
            ready["id"].as_str().unwrap(),
            ready["chosen"].as_str().unwrap()
        );
        assert_eq!(
            ready["scenes"].as_str(),
            Some(expected.as_str()),
            "movie-{num}"
        );
    }
    for num in [26, 27] {
        let ready = start_play_ready(&dev, "home", num);
        assert!(ready.get("scenes").is_none(), "movie-{num}: {ready}");
    }

    // `keep: true` -> no `scenes`.
    let keep_reply = dev.send(
        "POST",
        "/api/play/movie-20?profile=home",
        Some(r#"{"keep":true}"#),
    );
    assert_eq!(keep_reply.status, 200, "{}", keep_reply.text());
    assert!(keep_reply.json().get("scenes").is_none());

    // `kept: true` (no stream) -> no `scenes`.
    let kept_reply = dev.send(
        "POST",
        "/api/play/movie-20?profile=home",
        Some(r#"{"kept":true}"#),
    );
    assert_eq!(kept_reply.status, 200, "{}", kept_reply.text());
    assert!(kept_reply.json().get("scenes").is_none());

    // Reject the only file so `stream` becomes null -> no `scenes`.
    let ready = start_play_ready(&dev, "home", 20);
    let play_id = ready["id"].as_str().unwrap();
    let rejected = dev.send(
        "POST",
        &format!("/api/play/{play_id}/reject?profile=home"),
        Some("{}"),
    );
    assert_eq!(rejected.status, 200, "{}", rejected.text());
    let rej_json = rejected.json();
    assert!(rej_json["stream"].is_null());
    assert!(rej_json.get("scenes").is_none(), "{rej_json}");
}

#[test]
fn scene_route_serves_caches_coalesces_and_validates_access() {
    let film = load_sample_film("h264.mkv");
    let expected_jpg = synthetic_jpeg(320, 180);
    let server = FilmServer::start(&[("/h264.mkv", film.clone())]);
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("helper.sock");
    let helper = PretendHelper::start(sock.clone(), HelperMode::Fixed(expected_jpg.clone()));

    let couch = start_couch_with_scenes(
        Some(sock),
        &server,
        30,
        vec![film_source_json(
            30,
            "/h264.mkv",
            Some("mkv"),
            film.len(),
            8,
            "rel-30",
        )],
    );
    let dev_home = couch.connect("home");
    let dev_solo = couch.connect("solo");
    let solo_images = dev_solo.page("/api/profiles")["images"]
        .as_str()
        .unwrap()
        .to_owned();

    let ready = start_play_ready(&dev_home, "home", 30);
    let scenes_prefix = ready["scenes"].as_str().unwrap().to_owned();
    let play_id = ready["id"].as_str().unwrap().to_owned();
    let file_id = ready["chosen"].as_str().unwrap().to_owned();

    // 1. First request fetches film and decodes once; returns 200 JPEG with immutable cache header.
    let first = couch.send("GET", &format!("{scenes_prefix}0.jpg"), &[], None);
    assert_eq!(first.status, 200, "{}", first.text());
    assert_eq!(
        first
            .headers
            .get("content-type")
            .and_then(|val| val.to_str().ok()),
        Some("image/jpeg")
    );
    assert_eq!(
        first
            .headers
            .get("cache-control")
            .and_then(|val| val.to_str().ok()),
        Some("private, max-age=86400, immutable")
    );
    assert_eq!(first.bytes, expected_jpg);
    assert_eq!(helper.decodes(), 1);
    let reqs_after_first = server.count();
    assert!(reqs_after_first > 0);

    // 2. Second request comes straight from scenes.db with zero film or helper requests.
    let second = couch.send("GET", &format!("{scenes_prefix}0.jpg"), &[], None);
    assert_eq!(second.status, 200);
    assert_eq!(second.bytes, expected_jpg);
    assert_eq!(server.count(), reqs_after_first);
    assert_eq!(helper.decodes(), 1);

    // 3. Two concurrent requests for the same (file, 10) coalesce into one decode.
    helper.set_mode(HelperMode::Slow(
        Duration::from_millis(120),
        expected_jpg.clone(),
    ));
    let path_10 = format!("{scenes_prefix}10.jpg");
    let (res_a, res_b) = thread::scope(|scope| {
        let one = scope.spawn(|| couch.send("GET", &path_10, &[], None));
        let two = scope.spawn(|| couch.send("GET", &path_10, &[], None));
        (one.join().unwrap(), two.join().unwrap())
    });
    assert_eq!(res_a.status, 200);
    assert_eq!(res_b.status, 200);
    assert_eq!(res_a.bytes, expected_jpg);
    assert_eq!(res_b.bytes, expected_jpg);
    assert_eq!(helper.decodes(), 2, "two at once must decode only once");

    // 4. Another household, another play, another file id, and malformed seconds: all 404 no-store.
    let other_household_url = format!("{solo_images}scene/{play_id}/{file_id}/0.jpg");
    let home_images = dev_home.page("/api/profiles")["images"]
        .as_str()
        .unwrap()
        .to_owned();
    let other_play_url = format!("{home_images}scene/{}/{file_id}/0.jpg", "a".repeat(32));
    let other_file_url = format!("{home_images}scene/{play_id}/{}/0.jpg", "b".repeat(32));
    for bad_url in [
        other_household_url,
        other_play_url,
        other_file_url,
        format!("{scenes_prefix}07.jpg"),
        format!("{scenes_prefix}15.jpg"),
        format!("{scenes_prefix}-10.jpg"),
        format!("{scenes_prefix}99999999.jpg"),
        format!("{scenes_prefix}00.jpg"),
        format!("{scenes_prefix}86410.jpg"),
    ] {
        let reply = couch.send("GET", &bad_url, &[], None);
        assert_eq!(
            reply.status,
            404,
            "{bad_url}: got {} ({} bytes)",
            reply.status,
            reply.bytes.len()
        );
        assert_eq!(
            reply
                .headers
                .get("cache-control")
                .and_then(|val| val.to_str().ok()),
            Some("no-store"),
            "{bad_url}"
        );
    }

    // 5. Helper returns empty (Ok(None)): remembered as "no picture", second ask fetches nothing.
    helper.set_mode(HelperMode::Nothing);
    let reqs_before_empty = server.count();
    let decodes_before_empty = helper.decodes();
    let empty_1 = couch.send("GET", &format!("{scenes_prefix}20.jpg"), &[], None);
    assert_eq!(empty_1.status, 404);
    assert_eq!(helper.decodes(), decodes_before_empty + 1);
    let reqs_after_empty = server.count();
    assert!(reqs_after_empty > reqs_before_empty);
    let empty_2 = couch.send("GET", &format!("{scenes_prefix}20.jpg"), &[], None);
    assert_eq!(empty_2.status, 404);
    assert_eq!(server.count(), reqs_after_empty);
    assert_eq!(helper.decodes(), decodes_before_empty + 1);
}

#[test]
fn scene_timeout_returns_404_then_200_once_background_work_finishes() {
    let film = load_sample_film("h264.mkv");
    let expected_jpg = synthetic_jpeg(320, 180);
    let server = FilmServer::start(&[("/h264.mkv", film.clone())]);
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("helper.sock");
    let helper = PretendHelper::start(sock.clone(), HelperMode::Fixed(expected_jpg.clone()));
    let gate = Gate::new();
    helper.set_gate(Some(Arc::clone(&gate)));

    let couch = start_couch_with_scenes(
        Some(sock),
        &server,
        31,
        vec![film_source_json(
            31,
            "/h264.mkv",
            Some("mkv"),
            film.len(),
            8,
            "rel-31",
        )],
    );
    couch
        .playback
        .scenes()
        .unwrap()
        .set_test_tuning(SceneTuning {
            request_wait: Duration::from_millis(120),
            ..fast_tuning()
        });
    let dev = couch.connect("home");
    let ready = start_play_ready(&dev, "home", 31);
    let url = format!("{}0.jpg", ready["scenes"].as_str().unwrap());

    // First request times out at 120 ms with 404 no-store while the helper is still gated.
    let first = couch.send("GET", &url, &[], None);
    assert_eq!(first.status, 404);
    assert_eq!(
        first
            .headers
            .get("cache-control")
            .and_then(|val| val.to_str().ok()),
        Some("no-store")
    );
    assert!(gate.wait_until_arrived(1, Duration::from_secs(2)));
    let reqs_while_blocked = server.count();

    // Release the helper so the detached blocking task finishes and stores the picture.
    gate.release();
    assert!(wait_until(Duration::from_secs(2), || {
        couch.send("GET", &url, &[], None).status == 200
    }));
    let second = couch.send("GET", &url, &[], None);
    assert_eq!(second.status, 200);
    assert_eq!(second.bytes, expected_jpg);
    assert_eq!(helper.decodes(), 1, "work continued once; never redone");
    assert_eq!(server.count(), reqs_while_blocked);
}

#[test]
fn scene_per_file_limit_of_three_rejects_fourth_without_fetching() {
    let film = build_tagged_mkv(120, 256);
    let expected_jpg = synthetic_jpeg(320, 180);
    let server = FilmServer::start(&[("/limit3.mkv", film.clone())]);
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("helper.sock");
    let helper = PretendHelper::start(sock.clone(), HelperMode::Fixed(expected_jpg));

    let couch = start_couch_with_scenes(
        Some(sock),
        &server,
        32,
        vec![film_source_json(
            32,
            "/limit3.mkv",
            Some("mkv"),
            film.len(),
            120,
            "rel-32",
        )],
    );
    couch
        .playback
        .scenes()
        .unwrap()
        .set_test_tuning(SceneTuning {
            request_wait: Duration::from_millis(200),
            ..fast_tuning()
        });
    let dev = couch.connect("home");
    let ready = start_play_ready(&dev, "home", 32);
    let prefix = ready["scenes"].as_str().unwrap().to_owned();

    // Warm the index with 0.jpg so subsequent requests only fetch their own key pictures.
    assert_eq!(
        couch
            .send("GET", &format!("{prefix}0.jpg"), &[], None)
            .status,
        200
    );
    assert_eq!(helper.decodes(), 1);

    // Gate the helper so 3 pictures (10, 20, 30) stay in flight simultaneously.
    let gate = Gate::new();
    helper.set_gate(Some(Arc::clone(&gate)));

    thread::scope(|scope| {
        let mut handles = Vec::new();
        for sec in [10, 20, 30] {
            let url = format!("{prefix}{sec}.jpg");
            let couch_ref = &couch;
            handles.push(scope.spawn(move || couch_ref.send("GET", &url, &[], None)));
        }
        assert!(
            gate.wait_until_arrived(3, Duration::from_secs(3)),
            "3 requests should reach the helper"
        );
        let reqs_with_three = server.count();

        // 4th request for 40.jpg must wait up to request_wait and give up with 404 WITHOUT fetching.
        let fourth = couch.send("GET", &format!("{prefix}40.jpg"), &[], None);
        assert_eq!(fourth.status, 404);
        assert_eq!(
            server.count(),
            reqs_with_three,
            "4th request must not fetch anything when 3 are active for the same file"
        );
        assert_eq!(
            helper.peak_in_flight(),
            3,
            "never more than 3 in flight per file"
        );

        gate.release();
        for handle in handles {
            drop(handle.join());
        }
    });

    // Confirm 40.jpg was never decoded in the background.
    assert!(
        !helper.decoded_seconds().contains(&40),
        "40 must never have been decoded: {:?}",
        helper.decoded_seconds()
    );
}

#[test]
fn scene_helper_absent_fetches_nothing_and_403_does_not_hammer() {
    let film = load_sample_film("h264.mkv");
    let expected_jpg = synthetic_jpeg(320, 180);
    let server = FilmServer::start(&[
        ("/no-helper.mkv", film.clone()),
        ("/forbidden.mkv", film.clone()),
    ]);
    server.set_status("/forbidden.mkv", Some(403));

    // 1. Socket path set, nobody listens there -> 0 requests to the film server.
    let dir = tempfile::tempdir().unwrap();
    let dead_sock = dir.path().join("nobody.sock");
    let couch_dead = start_couch_with_scenes(
        Some(dead_sock),
        &server,
        33,
        vec![film_source_json(
            33,
            "/no-helper.mkv",
            Some("mkv"),
            film.len(),
            8,
            "rel-33",
        )],
    );
    let dev_dead = couch_dead.connect("home");
    let ready_dead = start_play_ready(&dev_dead, "home", 33);
    let prefix_dead = ready_dead["scenes"].as_str().unwrap();
    for sec in [0, 10, 20] {
        let reply = couch_dead.send("GET", &format!("{prefix_dead}{sec}.jpg"), &[], None);
        assert_eq!(reply.status, 404);
    }
    assert_eq!(
        server.count(),
        0,
        "no part of any film may be fetched when helper is unreachable"
    );

    // 2. Helper alive, film server says 403 -> one try, and then the film is left alone for a while.
    let live_sock = dir.path().join("live.sock");
    let _helper = PretendHelper::start(live_sock.clone(), HelperMode::Fixed(expected_jpg));
    let couch_403 = start_couch_with_scenes(
        Some(live_sock),
        &server,
        34,
        vec![film_source_json(
            34,
            "/forbidden.mkv",
            Some("mkv"),
            film.len(),
            8,
            "rel-34",
        )],
    );
    let dev_403 = couch_403.connect("home");
    let ready_403 = start_play_ready(&dev_403, "home", 34);
    let prefix_403 = ready_403["scenes"].as_str().unwrap();
    for sec in [0, 10, 20, 30, 40] {
        let reply = couch_403.send("GET", &format!("{prefix_403}{sec}.jpg"), &[], None);
        assert_eq!(reply.status, 404);
    }
    assert_eq!(
        server.count(),
        1,
        "one try is enough when not even the index can be read"
    );
}

#[test]
fn scene_unindexed_file_is_remembered_and_never_read_twice() {
    let broken_bytes = vec![0x00_u8; 4096];
    let expected_jpg = synthetic_jpeg(320, 180);
    let server = FilmServer::start(&[("/no-index.mkv", broken_bytes.clone())]);
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("helper.sock");
    let _helper = PretendHelper::start(sock.clone(), HelperMode::Fixed(expected_jpg));

    let mut couch = start_couch_with_scenes(
        Some(sock),
        &server,
        35,
        vec![film_source_json(
            35,
            "/no-index.mkv",
            Some("mkv"),
            broken_bytes.len(),
            60,
            "rel-35",
        )],
    );
    let dev = couch.connect("home");
    let ready = start_play_ready(&dev, "home", 35);
    let prefix = ready["scenes"].as_str().unwrap().to_owned();

    assert_eq!(
        couch
            .send("GET", &format!("{prefix}0.jpg"), &[], None)
            .status,
        404
    );
    let after_first = server.count();
    assert!(after_first >= 1);

    // Second request does not read the file again.
    assert_eq!(
        couch
            .send("GET", &format!("{prefix}10.jpg"), &[], None)
            .status,
        404
    );
    assert_eq!(server.count(), after_first);

    // Not after a restart either.
    let header = dev.header;
    couch.restart();
    couch.playback.set_test_media_routes(server.routes());
    let dev2 = couch.device(&header);
    let ready2 = start_play_ready(&dev2, "home", 35);
    let prefix2 = ready2["scenes"].as_str().unwrap();
    assert_eq!(
        couch
            .send("GET", &format!("{prefix2}0.jpg"), &[], None)
            .status,
        404
    );
    assert_eq!(server.count(), after_first);
}

#[test]
fn scene_pictures_live_through_a_restart_but_the_play_from_before_has_none() {
    let film = load_sample_film("h264.mkv");
    let expected_jpg = synthetic_jpeg(320, 180);
    let server = FilmServer::start(&[("/restart.mkv", film.clone())]);
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("helper.sock");
    let helper = PretendHelper::start(sock.clone(), HelperMode::Fixed(expected_jpg.clone()));

    let mut couch = start_couch_with_scenes(
        Some(sock),
        &server,
        45,
        vec![film_source_json(
            45,
            "/restart.mkv",
            Some("mkv"),
            film.len(),
            8,
            "rel-45",
        )],
    );
    let dev = couch.connect("home");
    let header = dev.header.clone();
    let ready = start_play_ready(&dev, "home", 45);
    let play_id = ready["id"].as_str().unwrap().to_owned();
    let old_picture = format!("{}0.jpg", ready["scenes"].as_str().unwrap());
    assert_eq!(couch.send("GET", &old_picture, &[], None).status, 200);
    couch.diary.flush();

    couch.restart();
    couch.playback.set_test_media_routes(server.routes());
    server.reset_count();

    // The film goes on, and its place is kept. Its address is gone, so there are no pictures.
    let dev = couch.device(&header);
    assert_eq!(
        dev.send(
            "POST",
            &format!("/api/play/{play_id}/report?profile=home"),
            Some(r#"{"event":"progress","position_ms":2000,"duration_ms":8000}"#)
        )
        .status,
        200
    );
    assert_eq!(couch.send("GET", &old_picture, &[], None).status, 404);

    // Opened again, what was made before is there without a look at the film.
    let ready = start_play_ready(&dev, "home", 45);
    let picture = format!("{}0.jpg", ready["scenes"].as_str().unwrap());
    let kept = couch.send("GET", &picture, &[], None);
    assert_eq!(kept.status, 200);
    assert_eq!(kept.bytes, expected_jpg);
    assert_eq!(server.count(), 0);
    assert_eq!(helper.decodes(), 1);
}

#[test]
fn scene_episodes_of_one_season_pack_never_show_each_others_pictures() {
    let film = load_sample_film("h264.mkv");
    let server = FilmServer::start(&[("/e1.mkv", film.clone()), ("/e2.mkv", film)]);
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("helper.sock");
    let first_jpg = synthetic_jpeg(320, 180);
    let second_jpg = synthetic_jpeg(320, 134);
    let helper = PretendHelper::start(sock.clone(), HelperMode::Fixed(first_jpg.clone()));

    // One package: the same release for both, and a size that was rounded to the same number.
    let couch = Couch::start_custom(|config, upstream, _| {
        config.scenes_socket = Some(sock);
        let mut custom = upstream.custom_episode_playback.lock().unwrap();
        for (episode, num, path) in [(1_u32, 0x5101_u64, "/e1.mkv"), (2, 0x5102, "/e2.mkv")] {
            custom.insert(
                (1000, 1, episode),
                Value::Array(vec![film_source_json(
                    num,
                    path,
                    Some("mkv"),
                    1_500_000_000,
                    8,
                    "season-pack",
                )]),
            );
        }
    });
    couch.playback.set_test_media_routes(server.routes());
    let dev = couch.connect("home");
    let picture_of = |episode: u32| {
        let reply = dev.send(
            "POST",
            "/api/play/series-1000?profile=home",
            Some(&format!(r#"{{"season":1,"episode":{episode}}}"#)),
        );
        assert_eq!(reply.status, 200, "{}", reply.text());
        let ready = reply.json();
        assert_eq!(ready["status"], "ready", "{ready}");
        let url = format!("{}0.jpg", ready["scenes"].as_str().unwrap());
        couch.send("GET", &url, &[], None)
    };
    assert_eq!(picture_of(1).bytes, first_jpg);
    helper.set_mode(HelperMode::Fixed(second_jpg.clone()));
    assert_eq!(picture_of(2).bytes, second_jpg);
    assert_eq!(picture_of(1).bytes, first_jpg);
    assert_eq!(helper.decodes(), 2);
}

#[test]
fn scene_pictures_of_one_household_do_not_show_up_for_another() {
    let film = load_sample_film("h264.mkv");
    let server = FilmServer::start(&[("/both.mkv", film.clone())]);
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("helper.sock");
    let helper = PretendHelper::start(sock.clone(), HelperMode::Fixed(synthetic_jpeg(320, 180)));
    let couch = start_couch_with_scenes(
        Some(sock),
        &server,
        51,
        vec![film_source_json(
            51,
            "/both.mkv",
            Some("mkv"),
            film.len(),
            8,
            "rel-51",
        )],
    );
    for (looked, household) in [(1, "home"), (2, "solo")] {
        let dev = couch.connect(household);
        let ready = start_play_ready(&dev, household, 51);
        let url = format!("{}0.jpg", ready["scenes"].as_str().unwrap());
        assert_eq!(couch.send("GET", &url, &[], None).status, 200);
        // Nobody can tell from a picture that is there at once what the other household watched.
        assert_eq!(helper.decodes(), looked);
    }
}

#[test]
fn scene_trouble_at_the_helper_is_not_remembered_as_no_picture() {
    let film = load_sample_film("h264.mkv");
    let expected_jpg = synthetic_jpeg(320, 180);
    let server = FilmServer::start(&[("/trouble.mkv", film.clone())]);
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("helper.sock");
    let helper = PretendHelper::start(sock.clone(), HelperMode::Trouble);
    let couch = start_couch_with_scenes(
        Some(sock),
        &server,
        47,
        vec![film_source_json(
            47,
            "/trouble.mkv",
            Some("mkv"),
            film.len(),
            8,
            "rel-47",
        )],
    );
    let dev = couch.connect("home");
    let ready = start_play_ready(&dev, "home", 47);
    let url = format!("{}0.jpg", ready["scenes"].as_str().unwrap());
    assert_eq!(couch.send("GET", &url, &[], None).status, 404);
    helper.set_mode(HelperMode::Fixed(expected_jpg.clone()));
    let again = couch.send("GET", &url, &[], None);
    assert_eq!(again.status, 200);
    assert_eq!(again.bytes, expected_jpg);
}

#[test]
fn scene_one_bad_place_does_not_hold_up_the_rest_of_the_film() {
    let server = FilmServer::start(&[("/one-bad.mkv", build_tagged_mkv(120, 128))]);
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("helper.sock");
    let jpeg = synthetic_jpeg(320, 180);
    let _helper = PretendHelper::start(sock.clone(), HelperMode::TroubleAt(60, jpeg));
    let films = [(48, "/one-bad.mkv")];
    let (couch, prefixes) = start_couch_with_films(sock, &server, &films, fast_tuning());
    for second in [60, 50, 60, 70, 60, 80, 60, 90] {
        let expected = if second == 60 { 404 } else { 200 };
        assert_eq!(status_of(&couch, &prefixes[0], second), expected);
    }
}

#[test]
fn scene_an_address_that_got_too_old_is_left_alone_until_a_play_brings_a_new_one() {
    let film = build_tagged_mkv(120, 128);
    let server = FilmServer::start(&[("/old.mkv", film.clone()), ("/new.mkv", film)]);
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("helper.sock");
    let _helper = PretendHelper::start(sock.clone(), HelperMode::Fixed(synthetic_jpeg(320, 180)));
    let films = [(52, "/old.mkv")];
    let (couch, prefixes) = start_couch_with_films(sock, &server, &films, fast_tuning());
    assert_eq!(status_of(&couch, &prefixes[0], 0), 200);

    server.set_status("/old.mkv", Some(403));
    server.reset_count();
    for second in [10, 20, 30, 40, 50, 60, 70] {
        assert_eq!(status_of(&couch, &prefixes[0], second), 404);
    }
    assert_eq!(server.count(), 3);
    // What is there already stays there.
    assert_eq!(status_of(&couch, &prefixes[0], 0), 200);

    let source = film_source_json(520, "/new.mkv", Some("mkv"), 1_000_000, 120, "rel-52");
    couch
        .upstream
        .custom_playback
        .lock()
        .unwrap()
        .insert(52, Value::Array(vec![source]));
    let dev = couch.connect("home");
    let ready = dev
        .send(
            "POST",
            "/api/play/movie-52?profile=home",
            Some(r#"{"refresh":true}"#),
        )
        .json();
    let prefix = ready["scenes"].as_str().unwrap();
    assert_eq!(status_of(&couch, prefix, 10), 200);
}

#[test]
fn scene_what_is_kept_never_waits_for_what_is_still_made() {
    let server = FilmServer::start(&[("/kept.mkv", build_tagged_mkv(120, 128))]);
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("helper.sock");
    let helper = PretendHelper::start(sock.clone(), HelperMode::Fixed(synthetic_jpeg(320, 180)));
    let films = [(53, "/kept.mkv")];
    let tuning = SceneTuning {
        request_wait: Duration::from_secs(2),
        ..fast_tuning()
    };
    let (couch, prefixes) = start_couch_with_films(sock, &server, &films, tuning);
    assert_eq!(status_of(&couch, &prefixes[0], 0), 200);

    let gate = Gate::new();
    helper.set_gate(Some(Arc::clone(&gate)));
    thread::scope(|scope| {
        // More of them than there may be at once, and none of them comes to an end.
        for second in (10..=100).step_by(10) {
            let (couch, prefix) = (&couch, &prefixes[0]);
            scope.spawn(move || status_of(couch, prefix, second));
        }
        assert!(gate.wait_until_arrived(3, Duration::from_secs(3)));
        thread::sleep(Duration::from_millis(200));
        let asked = Instant::now();
        assert_eq!(status_of(&couch, &prefixes[0], 0), 200);
        assert!(asked.elapsed() < Duration::from_millis(500));
        gate.release();
    });
}

#[test]
fn scene_a_film_that_does_not_answer_leaves_room_for_the_others() {
    let film = build_tagged_mkv(120, 128);
    let server = FilmServer::start(&[("/stuck.mkv", film.clone()), ("/fine.mkv", film)]);
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("helper.sock");
    let _helper = PretendHelper::start(sock.clone(), HelperMode::Fixed(synthetic_jpeg(320, 180)));
    let films = [(54, "/stuck.mkv"), (55, "/fine.mkv")];
    let tuning = SceneTuning {
        request_wait: Duration::from_millis(600),
        ..fast_tuning()
    };
    let (couch, prefixes) = start_couch_with_films(sock, &server, &films, tuning);
    assert_eq!(status_of(&couch, &prefixes[1], 0), 200);
    server.set_delay("/stuck.mkv", Duration::from_secs(4));
    thread::scope(|scope| {
        for second in (0..=120).step_by(10) {
            let (couch, prefix) = (&couch, &prefixes[0]);
            scope.spawn(move || assert_eq!(status_of(couch, prefix, second), 404));
        }
        thread::sleep(Duration::from_millis(200));
        let asked = Instant::now();
        for second in [10, 20, 30] {
            assert_eq!(status_of(&couch, &prefixes[1], second), 200);
        }
        // They did not have to wait until the others gave up.
        assert!(asked.elapsed() < Duration::from_millis(300));
    });
}

#[test]
fn scene_whoever_waits_goes_on_as_soon_as_there_is_room() {
    let server = FilmServer::start(&[("/crowd.mkv", build_tagged_mkv(120, 128))]);
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("helper.sock");
    let helper = PretendHelper::start(sock.clone(), HelperMode::Fixed(synthetic_jpeg(320, 180)));
    let films = [(61, "/crowd.mkv")];
    let tuning = SceneTuning {
        request_wait: Duration::from_secs(4),
        ..fast_tuning()
    };
    let (couch, prefixes) = start_couch_with_films(sock, &server, &films, tuning);
    let gate = Gate::new();
    helper.set_gate(Some(Arc::clone(&gate)));
    thread::scope(|scope| {
        for second in (0..80).step_by(10) {
            let (couch, prefix) = (&couch, &prefixes[0]);
            scope.spawn(move || assert_eq!(status_of(couch, prefix, second), 200));
        }
        // Once the index is known the next two begin, while the first one is still being looked at.
        assert!(gate.wait_until_arrived(3, Duration::from_secs(2)));
        gate.release();
    });
    assert_eq!(helper.peak_in_flight(), 3);
}

#[test]
fn scene_half_an_answer_says_nothing_about_the_film() {
    let server = FilmServer::start(&[("/half.mkv", build_tagged_mkv(120, 4000))]);
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("helper.sock");
    let _helper = PretendHelper::start(sock.clone(), HelperMode::Fixed(synthetic_jpeg(320, 180)));
    let tuning = SceneTuning {
        rest: Duration::ZERO,
        ..fast_tuning()
    };
    let films = [(56, "/half.mkv")];
    let (couch, prefixes) = start_couch_with_films(sock, &server, &films, tuning);
    server.set_piece_max(Some(900));
    assert_eq!(status_of(&couch, &prefixes[0], 0), 404);
    server.set_piece_max(None);
    assert_eq!(status_of(&couch, &prefixes[0], 0), 200);
}

#[test]
fn scene_only_one_index_is_read_at_a_time() {
    let film = load_sample_film("h264.mkv");
    let server = FilmServer::start(&[("/a.mkv", film.clone()), ("/b.mkv", film.clone())]);
    for path in ["/a.mkv", "/b.mkv"] {
        server.set_delay(path, Duration::from_millis(150));
    }
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("helper.sock");
    let _helper = PretendHelper::start(sock.clone(), HelperMode::Fixed(synthetic_jpeg(320, 180)));
    let couch = Couch::start_custom(|config, upstream, _| {
        config.scenes_socket = Some(sock);
        let mut custom = upstream.custom_playback.lock().unwrap();
        for (num, path, release) in [(49_u64, "/a.mkv", "rel-49"), (50, "/b.mkv", "rel-50")] {
            custom.insert(
                num,
                Value::Array(vec![film_source_json(
                    num,
                    path,
                    Some("mkv"),
                    film.len(),
                    8,
                    release,
                )]),
            );
        }
    });
    couch.playback.set_test_media_routes(server.routes());
    let dev = couch.connect("home");
    let urls = [49, 50].map(|num| {
        let ready = start_play_ready(&dev, "home", num);
        format!("{}0.jpg", ready["scenes"].as_str().unwrap())
    });
    thread::scope(|scope| {
        for url in &urls {
            let couch = &couch;
            scope.spawn(move || assert_eq!(couch.send("GET", url, &[], None).status, 200));
        }
    });
    // The index is what the first answer from the start of each file gives.
    let index_reads = server.answered_from_the_start();
    assert_eq!(index_reads.len(), 2);
    assert!(
        index_reads[1].0 >= index_reads[0].1,
        "the second index was asked for before the first one was in"
    );
}

#[test]
fn scene_client_hangup_keeps_work_running_and_new_play_uses_newest_url() {
    let film = load_sample_film("h264.mkv");
    let expected_jpg = synthetic_jpeg(320, 180);
    let server = FilmServer::start(&[
        ("/old-url.mkv", film.clone()),
        ("/new-url.mkv", film.clone()),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("helper.sock");
    let helper = PretendHelper::start(sock.clone(), HelperMode::Fixed(expected_jpg.clone()));

    let couch = start_couch_with_scenes(
        Some(sock),
        &server,
        46,
        vec![film_source_json(
            46,
            "/old-url.mkv",
            Some("mkv"),
            film.len(),
            8,
            "rel-46",
        )],
    );
    let dev = couch.connect("home");
    let ready1 = start_play_ready(&dev, "home", 46);
    let prefix1 = ready1["scenes"].as_str().unwrap().to_owned();

    // 1. Open a raw TCP connection, send GET for 0.jpg, wait for helper to receive it, then drop TCP.
    let gate = Gate::new();
    helper.set_gate(Some(Arc::clone(&gate)));
    let mut raw = std::net::TcpStream::connect(couch.address).unwrap();
    let req = format!(
        "GET {prefix1}0.jpg HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
        couch.address
    );
    raw.write_all(req.as_bytes()).unwrap();
    assert!(gate.wait_until_arrived(1, Duration::from_secs(2)));
    drop(raw);
    // Release helper: work completes despite browser hangup.
    gate.release();
    helper.set_gate(None);
    assert!(wait_until(Duration::from_secs(2), || {
        couch
            .send("GET", &format!("{prefix1}0.jpg"), &[], None)
            .status
            == 200
    }));
    assert_eq!(helper.decodes(), 1);

    // 2. Old URL now returns 403; a newer play of the same file brings `/new-url.mkv`.
    server.set_status("/old-url.mkv", Some(403));
    couch.upstream.custom_playback.lock().unwrap().insert(
        46,
        Value::Array(vec![film_source_json(
            460,
            "/new-url.mkv",
            Some("mkv"),
            film.len(),
            8,
            "rel-46",
        )]),
    );
    let ready2 = dev
        .send(
            "POST",
            "/api/play/movie-46?profile=home",
            Some(r#"{"refresh":true}"#),
        )
        .json();
    assert_eq!(ready2["status"], "ready");
    let prefix2 = ready2["scenes"].as_str().unwrap().to_owned();

    let got2 = couch.send("GET", &format!("{prefix2}10.jpg"), &[], None);
    assert_eq!(got2.status, 200, "{}", got2.text());
    assert_eq!(got2.bytes, expected_jpg);
    let got1 = couch.send("GET", &format!("{prefix1}20.jpg"), &[], None);
    assert_eq!(got1.status, 200, "old play should inherit newest play URL");
    assert_eq!(got1.bytes, expected_jpg);
}

/// The newest play is not always the one with the newest address: it can take over what an older one had found.
#[test]
fn scene_an_older_address_never_takes_the_place_of_a_newer_one() {
    let film = build_tagged_mkv(120, 128);
    let server = FilmServer::start(&[("/old.mkv", film.clone()), ("/new.mkv", film)]);
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("helper.sock");
    let _helper = PretendHelper::start(sock.clone(), HelperMode::Fixed(synthetic_jpeg(320, 180)));
    let films = [(57, "/old.mkv")];
    let (couch, _) = start_couch_with_films(sock, &server, &films, fast_tuning());

    let source = film_source_json(570, "/new.mkv", Some("mkv"), 1_000_000, 120, "rel-57");
    couch
        .upstream
        .custom_playback
        .lock()
        .unwrap()
        .insert(57, Value::Array(vec![source]));
    let dev = couch.connect("home");
    let play = |profile: &str, asked: &str| {
        let path = format!("/api/play/movie-57?profile={profile}");
        let ready = dev.send("POST", &path, Some(asked)).json();
        ready["scenes"].as_str().unwrap().to_owned()
    };
    let of_kids = play("home-kids", r#"{"refresh":true}"#);
    assert_eq!(status_of(&couch, &of_kids, 0), 200);
    assert_eq!(server.count_of("/old.mkv"), 0);

    server.set_status("/old.mkv", Some(403));
    let again = play("home", "{}");
    assert_eq!(status_of(&couch, &again, 10), 200);
    assert_eq!(status_of(&couch, &of_kids, 20), 200);
    assert_eq!(server.count_of("/old.mkv"), 0);
}

#[test]
fn scene_a_helper_that_went_away_is_left_alone_for_a_while() {
    let server = FilmServer::start(&[("/away.mkv", build_tagged_mkv(120, 128))]);
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("helper.sock");
    let jpeg = synthetic_jpeg(320, 180);
    let mut helper = PretendHelper::start(sock.clone(), HelperMode::Fixed(jpeg.clone()));
    let films = [(58, "/away.mkv")];
    let tuning = SceneTuning {
        rest: Duration::from_millis(1500),
        ..fast_tuning()
    };
    let (couch, prefixes) = start_couch_with_films(sock.clone(), &server, &films, tuning);
    assert_eq!(status_of(&couch, &prefixes[0], 0), 200);
    helper.shutdown();
    assert_eq!(status_of(&couch, &prefixes[0], 10), 404);
    let gone = Instant::now();

    // Back again, but nobody looks yet, and nothing of the film is read for nothing.
    let helper = PretendHelper::start(sock, HelperMode::Fixed(jpeg));
    let asked = server.count();
    for second in [10, 20, 30] {
        assert_eq!(status_of(&couch, &prefixes[0], second), 404);
    }
    assert!(gone.elapsed() < Duration::from_secs(1));
    assert_eq!((helper.knocks(), server.count()), (0, asked));

    thread::sleep(Duration::from_millis(1600));
    assert_eq!(status_of(&couch, &prefixes[0], 20), 200);
}

#[test]
fn scene_a_helper_that_is_there_is_not_knocked_at_for_every_picture() {
    let server = FilmServer::start(&[("/known.mkv", build_tagged_mkv(120, 128))]);
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("helper.sock");
    let helper = PretendHelper::start(sock.clone(), HelperMode::Fixed(synthetic_jpeg(320, 180)));
    let films = [(60, "/known.mkv")];
    let (couch, prefixes) = start_couch_with_films(sock, &server, &films, fast_tuning());
    for second in (0..60).step_by(10) {
        assert_eq!(status_of(&couch, &prefixes[0], second), 200);
    }
    assert_eq!(helper.decodes(), 6);
    assert!(helper.knocks() <= 1, "{} knocks", helper.knocks());
}
