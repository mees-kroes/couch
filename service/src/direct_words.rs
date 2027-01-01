//! The words of a subtitle straight from the public list of `OpenSubtitles`, for when an add-on of the box
//! could not get them. The add-on names the number it failed on, and the list says where that one lies.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use serde::Deserialize;

use crate::{
    config::Config,
    diary::{Diary, OutwardKind},
    fetch::{Fetcher, Limits, Request, locked, url_host},
    subcheck::srt_to_vtt,
};

const LIST_BYTES_MAX: u64 = 2 * 1024 * 1024;
const WORDS_BYTES_MAX: u64 = 4 * 1024 * 1024;
/// The other languages of the same episode fail in the same minutes, so the list is held for a while.
const LIST_HELD: Duration = Duration::from_mins(15);
const LISTS_MAX: usize = 32;

const LIMITS: Limits = Limits {
    at_once: 2,
    spacing: Duration::from_millis(100),
    // Somebody is looking at a film without words.
    timeout: Duration::from_secs(6),
    tries: 1,
    retry_wait: Duration::from_millis(500),
};

/// The film or episode a subtitle belongs to: its IMDb id, and season and episode for a series.
pub struct WordsOf<'title> {
    pub imdb_id: &'title str,
    pub episode: Option<(u32, u32)>,
}

impl WordsOf<'_> {
    fn path(&self) -> Option<String> {
        let digits = self.imdb_id.strip_prefix("tt")?;
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        Some(match self.episode {
            Some((season, episode)) => format!("series/{}:{season}:{episode}.json", self.imdb_id),
            None => format!("movie/{}.json", self.imdb_id),
        })
    }
}

/// Where each number of one film or episode lies.
type Places = HashMap<String, String>;
/// Per film or episode: when it was read, and what stood in it.
type HeldLists = HashMap<String, (Instant, Arc<Places>)>;

pub struct DirectWords {
    /// `None` when somebody turned it off.
    list_url: Option<String>,
    fetcher: Fetcher,
    held: Mutex<HeldLists>,
}

#[derive(Deserialize)]
struct RawList {
    #[serde(default)]
    subtitles: Vec<RawPlace>,
}

#[derive(Deserialize)]
struct RawPlace {
    id: String,
    url: String,
}

impl DirectWords {
    pub fn new(config: &Config) -> Self {
        let fetcher = config.subtitle_list_url.as_deref().map_or_else(
            || Fetcher::new_public(LIMITS),
            |url| Fetcher::for_url(url, LIMITS),
        );
        Self {
            list_url: config.subtitle_list_url.clone(),
            fetcher,
            held: Mutex::new(HashMap::new()),
        }
    }

    pub fn attach_diary(&self, diary: Arc<Diary>) {
        self.fetcher.attach_diary(diary, OutwardKind::Subtitles);
    }

    #[cfg(test)]
    fn set_test_routes(&mut self, routes: crate::fetch::TestMediaRoutes) {
        self.fetcher.set_test_routes(routes);
    }

    /// The words of subtitle `number` as `WebVTT`, or `None` when they are not to be had there either.
    pub fn read(&self, of: &WordsOf<'_>, number: &str) -> Option<String> {
        let list_url = self.list_url.as_deref()?;
        let path = of.path()?;
        let places = self.places(list_url, &path)?;
        let place = places.get(number)?;
        if !is_neighbour(list_url, place) {
            return None;
        }
        let request = Request::Get {
            url: place,
            header: ("accept", "*/*"),
            user_agent: None,
        };
        let reply = self.fetcher.send(&request, WORDS_BYTES_MAX).ok()?;
        srt_to_vtt(&String::from_utf8(reply.body).ok()?)
    }

    fn places(&self, list_url: &str, path: &str) -> Option<Arc<Places>> {
        let now = Instant::now();
        {
            let mut held = locked(&self.held);
            held.retain(|_, (read_at, _)| now.duration_since(*read_at) < LIST_HELD);
            if let Some((_, places)) = held.get(path) {
                return Some(Arc::clone(places));
            }
        }
        let url = format!("{}/{path}", list_url.trim_end_matches('/'));
        let request = Request::Get {
            url: &url,
            header: ("accept", "application/json"),
            user_agent: None,
        };
        let reply = self.fetcher.send(&request, LIST_BYTES_MAX).ok()?;
        let raw = serde_json::from_slice::<RawList>(&reply.body).ok()?;
        let places: Arc<Places> = Arc::new(
            raw.subtitles
                .into_iter()
                .map(|place| (place.id, place.url))
                .collect(),
        );
        let mut held = locked(&self.held);
        if held.len() >= LISTS_MAX {
            held.clear();
        }
        held.insert(path.to_owned(), (now, Arc::clone(&places)));
        Some(places)
    }
}

/// The list only ever points at servers of its own house: the same server, or another one of the same name.
fn is_neighbour(list_url: &str, place: &str) -> bool {
    let (Some(list_host), Some(host)) = (url_host(list_url), url_host(place)) else {
        return false;
    };
    if host == list_host {
        return true;
    }
    let house = |name: &str| -> Option<String> {
        let parts: Vec<&str> = name.rsplit('.').take(2).collect();
        let is_name = parts
            .first()
            .is_some_and(|last| last.bytes().all(|byte| byte.is_ascii_alphabetic()));
        (parts.len() == 2 && is_name).then(|| parts.join("."))
    };
    place.starts_with("https://") && house(&host).is_some() && house(&host) == house(&list_host)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DEFAULT_SUBTITLE_LIST_URL;

    #[test]
    fn only_servers_of_the_same_house() {
        let list = DEFAULT_SUBTITLE_LIST_URL;
        assert!(is_neighbour(list, "https://subs5.strem.io/en/file/1"));
        assert!(!is_neighbour(list, "http://subs5.strem.io/en/file/1"));
        assert!(!is_neighbour(list, "https://strem.io.evil.example/file/1"));
        assert!(!is_neighbour(list, "https://evil.example/file/1"));
        let local = "http://127.0.0.1:4000/subtitles";
        assert!(is_neighbour(local, "http://127.0.0.1:4000/file/1"));
        assert!(!is_neighbour(local, "https://10.0.0.1/file/1"));
        assert!(!is_neighbour(local, "https://192.0.0.1/file/1"));
    }

    #[test]
    fn asks_by_the_number_of_imdb_only() {
        let path = |imdb_id: &str, episode| WordsOf { imdb_id, episode }.path();
        assert_eq!(path("tt123", None).unwrap(), "movie/tt123.json");
        assert_eq!(
            path("tt123", Some((3, 22))).unwrap(),
            "series/tt123:3:22.json"
        );
        assert!(path("tt1/../../x", None).is_none());
        assert!(path("nm123", None).is_none());
        assert!(path("tt", None).is_none());
    }

    fn test_config(dir: &std::path::Path, subtitle_list_url: Option<String>) -> Config {
        Config {
            listen: "127.0.0.1:4185".parse().unwrap(),
            state_dir: dir.to_owned(),
            site_dir: dir.to_owned(),
            aio_url: "http://127.0.0.1:3000/jellyfin".to_owned(),
            tmdb_url: "http://127.0.0.1:9".to_owned(),
            tmdb_image_url: "http://127.0.0.1:9".to_owned(),
            tmdb_exports_url: "http://127.0.0.1:9".to_owned(),
            ratings_url: "http://127.0.0.1:9".to_owned(),
            chart_url: None,
            intros_url: None,
            subtitle_list_url,
            tmdb_token: crate::config::Secret::new("test-token"),
            households: Vec::new(),
            country: "NL".to_owned(),
            language: "en".to_owned(),
            hosts: vec!["127.0.0.1:4185".to_owned()],
            client_ip_header: None,
            image_cache_bytes: 1024 * 1024,
            logo_hosts: Vec::new(),
            cors_origins: Vec::new(),
            guide_clock: crate::config::GuideClock::Utc,
            tv_guides: crate::tv_guides::TvGuidesConfig::default(),
            stream_hosts: Vec::new(),
            diary_enabled: false,
            look_ahead_enabled: false,
            look_ahead_hours: 22,
            look_ahead_per_day: 40,
            recommender: recommender::RecommenderConfig::from_builtin().unwrap(),
            scenes_socket: None,
        }
    }

    type TestSubtitleServer = (
        std::net::SocketAddr,
        Arc<std::sync::atomic::AtomicUsize>,
        std::thread::JoinHandle<()>,
    );

    fn spawn_subtitle_server(routes: Vec<(String, String)>) -> TestSubtitleServer {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);
        let handle = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut served = 0;
            while served < routes.len() && Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let mut buf = [0_u8; 2048];
                        let got = stream.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(buf.get(..got).unwrap_or(&[]));
                        let path = req
                            .lines()
                            .next()
                            .and_then(|line| line.split_whitespace().nth(1))
                            .unwrap_or("/");
                        hits_bg.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let reply = routes
                            .iter()
                            .find(|(want, _)| want == path)
                            .map_or_else(
                                || {
                                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                        .to_owned()
                                },
                                |(_, body)| body.clone(),
                            );
                        drop(stream.write_all(reply.as_bytes()));
                        served += 1;
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        (addr, hits, handle)
    }

    #[test]
    fn custom_public_subtitle_url_refuses_loopback_dns() {
        let dir = tempfile::tempdir().unwrap();
        let list_body = r#"{"subtitles":[{"id":"42","url":"http://subs.example/file/42.srt"}]}"#;
        let srt_body = "1\n00:00:01,000 --> 00:00:02,000\nHello world\n";
        let (addr, hits, server) = spawn_subtitle_server(vec![
            (
                "/subtitles/movie/tt123.json".to_owned(),
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{list_body}",
                    list_body.len()
                ),
            ),
            (
                "/file/42.srt".to_owned(),
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{srt_body}",
                    srt_body.len()
                ),
            ),
        ]);
        let config = test_config(dir.path(), Some("http://subs.example/subtitles".to_owned()));
        let mut direct = DirectWords::new(&config);
        direct.set_test_routes(crate::fetch::TestMediaRoutes {
            mock_cdn: None,
            mock_hosts: Vec::new(),
            simulated_dns: vec![("subs.example".to_owned(), addr)],
        });
        let words = direct.read(
            &WordsOf {
                imdb_id: "tt123",
                episode: None,
            },
            "42",
        );
        drop(server);
        assert!(
            words.is_none(),
            "custom non-default subtitle hostname resolving to loopback must be refused"
        );
        assert_eq!(
            hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "loopback server must receive zero requests"
        );
    }

    #[test]
    fn custom_public_subtitle_url_refuses_redirect_to_private() {
        let dir = tempfile::tempdir().unwrap();
        let (secret_addr, secret_hits, secret_server) = spawn_subtitle_server(vec![(
            "/secret.srt".to_owned(),
            "HTTP/1.1 200 OK\r\nContent-Length: 42\r\nConnection: close\r\n\r\n1\n00:00:01,000 --> 00:00:02,000\nSecret\n"
                .to_owned(),
        )]);
        let redirect = format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{}/secret.srt\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            secret_addr.port()
        );
        let (cdn_addr, _, cdn_server) =
            spawn_subtitle_server(vec![("/subtitles/movie/tt123.json".to_owned(), redirect)]);
        let config = test_config(dir.path(), Some("http://subs.example/subtitles".to_owned()));
        let mut direct = DirectWords::new(&config);
        direct.set_test_routes(crate::fetch::TestMediaRoutes {
            mock_cdn: Some(("subs.example".to_owned(), cdn_addr)),
            mock_hosts: Vec::new(),
            simulated_dns: Vec::new(),
        });
        let words = direct.read(
            &WordsOf {
                imdb_id: "tt123",
                episode: None,
            },
            "42",
        );
        drop(cdn_server.join());
        drop(secret_server);
        assert!(
            words.is_none(),
            "redirect to private address must be refused"
        );
        assert_eq!(secret_hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[test]
    fn loopback_subtitle_setting_works_and_refuses_redirects() {
        let dir = tempfile::tempdir().unwrap();
        let (secret_addr, secret_hits, secret_server) = spawn_subtitle_server(vec![(
            "/secret.srt".to_owned(),
            "HTTP/1.1 200 OK\r\nContent-Length: 42\r\nConnection: close\r\n\r\n1\n00:00:01,000 --> 00:00:02,000\nSecret\n"
                .to_owned(),
        )]);
        let srt_body = "1\n00:00:01,000 --> 00:00:02,000\nHello home\n";
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let list_body = format!(
            r#"{{"subtitles":[{{"id":"42","url":"http://{addr}/file/42.srt"}},{{"id":"99","url":"http://{addr}/redirect"}}]}}"#
        );
        let redirect_resp = format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{}/secret.srt\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            secret_addr.port()
        );
        let handle = std::thread::spawn(move || {
            use std::io::{Read as _, Write as _};
            for incoming in listener.incoming().take(3) {
                let Ok(mut stream) = incoming else {
                    break;
                };
                let mut buf = [0_u8; 2048];
                let got = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(buf.get(..got).unwrap_or(&[]));
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let resp = if path == "/subtitles/movie/tt123.json" {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{list_body}",
                        list_body.len()
                    )
                } else if path == "/file/42.srt" {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{srt_body}",
                        srt_body.len()
                    )
                } else if path == "/redirect" {
                    redirect_resp.clone()
                } else {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_owned()
                };
                drop(stream.write_all(resp.as_bytes()));
            }
        });
        let config = test_config(dir.path(), Some(format!("http://{addr}/subtitles")));
        let direct = DirectWords::new(&config);
        let ok_words = direct
            .read(
                &WordsOf {
                    imdb_id: "tt123",
                    episode: None,
                },
                "42",
            )
            .expect("loopback subtitle server must work");
        assert!(ok_words.contains("Hello home"), "{ok_words}");
        let redirected = direct.read(
            &WordsOf {
                imdb_id: "tt123",
                episode: None,
            },
            "99",
        );
        drop(handle.join());
        drop(secret_server);
        assert!(
            redirected.is_none(),
            "redirect from loopback subtitle server must be refused"
        );
        assert_eq!(secret_hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
}
