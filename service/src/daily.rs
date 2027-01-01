//! A file that somebody publishes for everybody. Fetched at most once a day and kept beside the cache, so a deleted
//! cache does not fetch it again.
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};

use crate::{
    diary::{Diary, OutwardKind},
    error::StoreResult,
    fetch::{Fetcher, Limits, Request},
    log::note,
    store::Store,
};

const FILE_BYTES_MAX: u64 = 64 * 1024 * 1024;
const DAY: Duration = Duration::from_hours(24);

pub struct DailyFile {
    fetcher: Fetcher,
    /// How the log names it. The store remembers under this name which file it holds.
    name: &'static str,
    url: String,
    path: PathBuf,
}

fn age(path: &Path) -> Option<Duration> {
    fs::metadata(path).ok()?.modified().ok()?.elapsed().ok()
}

impl DailyFile {
    pub fn new(name: &'static str, url: String, path: PathBuf) -> Self {
        let fetcher = Fetcher::for_url(
            &url,
            Limits {
                at_once: 1,
                spacing: Duration::ZERO,
                timeout: Duration::from_secs(120),
                tries: 1,
                retry_wait: Duration::from_secs(5),
            },
        );
        Self {
            fetcher,
            name,
            url,
            path,
        }
    }

    /// Fetches the file when it is a day old, and takes a new file into the cache. True when that happened.
    /// `read` gives nothing at all when the file is damaged; then the old one stays.
    pub fn refresh<Line>(
        &self,
        store: &Store,
        read: impl Fn(&Path) -> StoreResult<Vec<Line>>,
        keep: impl Fn(&Store, &[Line]) -> StoreResult<()>,
    ) -> StoreResult<bool> {
        let name = self.name;
        // A failed try counts too.
        let tried_path = self.path.with_extension("tried");
        if [&self.path, &tried_path]
            .into_iter()
            .all(|path| age(path).is_none_or(|age| age >= DAY))
        {
            fs::write(&tried_path, "")?;
            let request = Request::Get {
                url: &self.url,
                header: ("accept", "application/gzip"),
                user_agent: None,
            };
            match self.fetcher.send(&request, FILE_BYTES_MAX) {
                Ok(reply) => {
                    let part = self.path.with_extension("part");
                    fs::write(&part, reply.body)?;
                    if read(&part)?.is_empty() {
                        note(&format!(
                            "{name}: the file held nothing usable, keeping the old one"
                        ));
                    } else {
                        fs::rename(&part, &self.path)?;
                    }
                }
                Err(error) => note(&format!("{name}: {error}")),
            }
        }
        let Ok(changed) = fs::metadata(&self.path).and_then(|found| found.modified()) else {
            return Ok(false);
        };
        let version = changed
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs())
            .to_string();
        let imported = format!("{name}-imported");
        if store.fact(&imported)?.as_ref() == Some(&version) {
            return Ok(false);
        }
        let lines = read(&self.path)?;
        keep(store, &lines)?;
        store.save_fact(&imported, &version)?;
        note(&format!("{name}: {} lines", lines.len()));
        Ok(true)
    }

    pub fn age_hours(&self) -> Option<u64> {
        Some(age(&self.path)?.as_secs() / 3600)
    }

    pub fn attach_diary(&self, diary: Arc<Diary>, kind: OutwardKind) {
        self.fetcher.attach_diary(diary, kind);
    }

    #[cfg(test)]
    fn set_test_routes(&mut self, routes: crate::fetch::TestMediaRoutes) {
        self.fetcher.set_test_routes(routes);
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn daily_file_refuses_name_resolving_to_loopback_and_allows_loopback_setting() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);
        let server = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            let mut served = 0;
            while served < 2 && std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let mut buf = [0_u8; 1024];
                        drop(stream.read(&mut buf));
                        hits_bg.fetch_add(1, Ordering::SeqCst);
                        let resp =
                            "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndata";
                        drop(stream.write_all(resp.as_bytes()));
                        served += 1;
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("couch.db")).unwrap();
        let mut guarded = DailyFile::new(
            "intros",
            "http://intros.example/segments.csv.gz".to_owned(),
            dir.path().join("guarded.gz"),
        );
        guarded.set_test_routes(crate::fetch::TestMediaRoutes {
            mock_cdn: None,
            mock_hosts: Vec::new(),
            simulated_dns: vec![("intros.example".to_owned(), addr)],
        });
        let (res, lines) = crate::log::tests::capture(|| {
            guarded.refresh(
                &store,
                |path| Ok(vec![fs::read_to_string(path)?]),
                |_, _| Ok(()),
            )
        });
        assert!(!res.unwrap());
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "hostname resolving to loopback must be refused"
        );
        for line in &lines {
            assert!(!line.contains("intros.example"), "{line}");
            assert!(!line.contains("127.0.0.1"), "{line}");
        }

        // Loopback IP in the setting works directly.
        let local = DailyFile::new(
            "intros",
            format!("http://{addr}/segments.csv.gz"),
            dir.path().join("local.gz"),
        );
        let imported = local
            .refresh(
                &store,
                |path| Ok(vec![fs::read_to_string(path)?]),
                |_, _| Ok(()),
            )
            .unwrap();
        drop(server);
        assert!(imported, "loopback setting must work");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }
}
