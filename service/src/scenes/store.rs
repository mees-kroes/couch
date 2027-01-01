//! `scenes.db`: the small pictures that were made, and what is remembered of each film file. It may be lost at
//! any moment, so a broken one is thrown away and begun anew, and nothing in here ever stops the service.
use std::{
    fs::{self, Permissions},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Mutex,
};

use rusqlite::{Connection, ErrorCode, OptionalExtension, TransactionBehavior, params};

use crate::{fetch::locked, log::note};

pub(super) const SCENES_FILE: &str = "scenes.db";
/// So much of pictures is kept: tens of thousands. Above it whole films go, the ones that were not used the longest
/// first.
pub(super) const KEPT_BYTES_MAX: u64 = 300 * 1024 * 1024;
/// A film that nobody skipped through for so long goes too.
const KEPT_MS: i64 = 30 * 86_400_000;
/// When a film was last used is only written down this often. Somebody who skips asks a few times each second.
const USED_STEP_MS: i64 = 60_000;
const SCHEMA_VERSION: i64 = 1;

/// `bytes` is what the pictures of a film weigh together: counting them one by one would read the whole file.
const SCHEMA_SQL: &str = "\
CREATE TABLE film (file TEXT PRIMARY KEY, bytes INTEGER NOT NULL DEFAULT 0, has_index INTEGER NOT NULL DEFAULT 1, used_ms INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE scene (file TEXT NOT NULL REFERENCES film (file) ON DELETE CASCADE, second INTEGER NOT NULL, jpeg BLOB NOT NULL, PRIMARY KEY (file, second));";

/// What is known of one moment of a film.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    Picture(Vec<u8>),
    /// Somebody looked, and there is no picture of it.
    Nothing,
    /// Nobody looked yet.
    Missing,
}

struct Inner {
    path: PathBuf,
    /// Gone when even a new file could not be made. Then nothing is kept.
    conn: Option<Connection>,
    max_bytes: u64,
}

pub(super) struct SceneStore {
    inner: Mutex<Inner>,
}

impl SceneStore {
    pub(super) fn open(path: &Path, max_bytes: u64) -> Self {
        let conn = if path.exists() {
            open_existing(path).ok().or_else(|| begin_anew(path))
        } else {
            make_new(path).ok()
        };
        Self {
            inner: Mutex::new(Inner {
                path: path.to_owned(),
                conn,
                max_bytes,
            }),
        }
    }

    /// Runs `work`; `otherwise` is the answer when that fails, for whatever reason.
    fn with_db<Out>(
        &self,
        otherwise: Out,
        work: impl FnOnce(&mut Connection, u64) -> rusqlite::Result<Out>,
    ) -> Out {
        let mut inner = locked(&self.inner);
        let max_bytes = inner.max_bytes;
        let Some(conn) = inner.conn.as_mut() else {
            return otherwise;
        };
        match work(conn, max_bytes) {
            Ok(out) => out,
            Err(error) => {
                if matches!(
                    error.sqlite_error_code(),
                    Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
                ) {
                    // Closed first: a file that is still open would come back.
                    inner.conn = None;
                    inner.conn = begin_anew(&inner.path);
                }
                otherwise
            }
        }
    }

    pub(super) fn scene(&self, file: &str, second: u32, now_ms: i64) -> Kept {
        self.with_db(Kept::Missing, |conn, _| {
            // Also when this one is not there yet: a film that somebody skips through is not the one to throw out.
            // A full disk is no reason to hold a picture back.
            drop(
                conn.prepare_cached(
                    "UPDATE film SET used_ms = ?2 WHERE file = ?1 AND has_index = 1 AND used_ms <= ?3",
                )?
                .execute(params![file, now_ms, now_ms - USED_STEP_MS]),
            );
            let jpeg: Option<Vec<u8>> = conn
                .prepare_cached("SELECT jpeg FROM scene WHERE file = ?1 AND second = ?2")?
                .query_row(params![file, second], |row| row.get(0))
                .optional()?;
            let Some(jpeg) = jpeg else {
                let is_known_without = conn
                    .prepare_cached(
                        "SELECT 1 FROM film WHERE file = ?1 AND has_index = 0 AND used_ms > ?2",
                    )?
                    .exists(params![file, now_ms - KEPT_MS])?;
                return Ok(if is_known_without {
                    Kept::Nothing
                } else {
                    Kept::Missing
                });
            };
            Ok(if jpeg.is_empty() {
                Kept::Nothing
            } else {
                Kept::Picture(jpeg)
            })
        })
    }

    /// Keeps one picture (an empty one for "there is none") and throws out what is too old or too much, but never
    /// this film.
    pub(super) fn put(&self, file: &str, second: u32, jpeg: &[u8], now_ms: i64) {
        self.with_db((), |conn, max_bytes| {
            let txn = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            txn.execute(
                "INSERT INTO film (file, used_ms) VALUES (?1, ?2) \
                 ON CONFLICT (file) DO UPDATE SET used_ms = excluded.used_ms, has_index = 1",
                params![file, now_ms],
            )?;
            let added = txn.execute(
                "INSERT INTO scene (file, second, jpeg) VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
                params![file, second, jpeg],
            )?;
            if added > 0 {
                txn.execute(
                    "UPDATE film SET bytes = bytes + ?2 WHERE file = ?1",
                    params![file, to_db(jpeg.len())],
                )?;
            }
            make_room(&txn, max_bytes, file, now_ms)?;
            txn.commit()
        });
    }

    /// No picture can be made of this file. It is not looked at again for as long as this is kept.
    pub(super) fn note_without_index(&self, file: &str, now_ms: i64) {
        self.with_db((), |conn, _| {
            conn.execute(
                "INSERT INTO film (file, has_index, used_ms) VALUES (?1, 0, ?2) \
                 ON CONFLICT (file) DO UPDATE SET has_index = 0, used_ms = excluded.used_ms",
                params![file, now_ms],
            )?;
            Ok(())
        });
    }
}

/// What a film leaves behind is used again by the next ones, so the file stays about as big as `max_bytes`.
fn make_room(conn: &Connection, max_bytes: u64, spared: &str, now_ms: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM film WHERE used_ms <= ?1", [now_ms - KEPT_MS])?;
    let mut total = conn.query_row("SELECT coalesce(sum(bytes), 0) FROM film", [], |row| {
        row.get(0).map(from_db)
    })?;
    if total <= max_bytes {
        return Ok(());
    }
    let films: Vec<(String, u64)> = conn
        .prepare("SELECT file, bytes FROM film WHERE bytes > 0 AND file <> ?1 ORDER BY used_ms")?
        .query_map([spared], |row| Ok((row.get(0)?, from_db(row.get(1)?))))?
        .collect::<rusqlite::Result<_>>()?;
    for (film, bytes) in films {
        if total <= max_bytes {
            break;
        }
        conn.execute("DELETE FROM film WHERE file = ?1", [&film])?;
        total = total.saturating_sub(bytes);
    }
    Ok(())
}

/// Not read through at the start: that would hold up the whole service. What is broken inside comes to light when
/// it is used.
fn open_existing(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    set_up(&conn)?;
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version != SCHEMA_VERSION {
        return Err(rusqlite::Error::InvalidQuery);
    }
    conn.query_row("SELECT count(*) FROM film", [], |_| Ok(()))?;
    Ok(conn)
}

fn begin_anew(path: &Path) -> Option<Connection> {
    note("scenes: the pictures could not be read, starting anew");
    for ending in ["", "-wal", "-shm"] {
        let mut name = path.as_os_str().to_owned();
        name.push(ending);
        drop(fs::remove_file(name));
    }
    make_new(path).ok()
}

fn make_new(path: &Path) -> rusqlite::Result<Connection> {
    let mut conn = Connection::open(path)?;
    drop(fs::set_permissions(path, Permissions::from_mode(0o600)));
    set_up(&conn)?;
    let txn = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    txn.execute_batch(SCHEMA_SQL)?;
    txn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    txn.commit()?;
    Ok(conn)
}

fn set_up(conn: &Connection) -> rusqlite::Result<()> {
    for (name, value) in [
        ("foreign_keys", "ON"),
        ("busy_timeout", "5000"),
        ("journal_mode", "WAL"),
        ("synchronous", "NORMAL"),
    ] {
        conn.pragma_update(None, name, value)?;
    }
    Ok(())
}

fn to_db<Num>(value: Num) -> i64
where
    i64: TryFrom<Num>,
{
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn from_db(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: i64 = 60_000;

    fn kept_seconds(store: &SceneStore, film: &str) -> Vec<u32> {
        (0..2000)
            .step_by(10)
            .filter(|&second| store.scene(film, second, 0) != Kept::Missing)
            .collect()
    }

    #[test]
    fn too_much_throws_out_whole_films_unused_the_longest_but_never_the_one_that_is_made() {
        let dir = tempfile::tempdir().unwrap();
        let store = SceneStore::open(&dir.path().join(SCENES_FILE), 250);
        store.put("film-a", 0, &[1; 60], MINUTE);
        store.put("film-a", 10, &[1; 40], MINUTE);
        store.put("film-b", 0, &[2; 100], 2 * MINUTE);
        assert_eq!(
            store.scene("film-a", 0, 3 * MINUTE),
            Kept::Picture(vec![1; 60])
        );

        // `film-a` is the older one, but somebody looked at it last.
        store.put("film-c", 0, &[3; 100], 4 * MINUTE);
        assert_eq!(store.scene("film-b", 0, 5 * MINUTE), Kept::Missing);
        assert_eq!(
            store.scene("film-a", 10, 5 * MINUTE),
            Kept::Picture(vec![1; 40])
        );

        store.put("film-d", 0, &[5; 400], 7 * MINUTE);
        assert_eq!(
            store.scene("film-d", 0, 7 * MINUTE),
            Kept::Picture(vec![5; 400])
        );
        assert_eq!(store.scene("film-a", 0, 7 * MINUTE), Kept::Missing);
        assert_eq!(store.scene("film-c", 0, 7 * MINUTE), Kept::Missing);
    }

    #[test]
    fn a_film_of_which_something_is_asked_that_is_not_there_yet_does_not_go_first() {
        let dir = tempfile::tempdir().unwrap();
        let store = SceneStore::open(&dir.path().join(SCENES_FILE), 250);
        store.put("film-a", 0, &[1; 100], MINUTE);
        store.put("film-b", 0, &[2; 100], 2 * MINUTE);
        assert_eq!(store.scene("film-a", 10, 3 * MINUTE), Kept::Missing);

        store.put("film-c", 0, &[3; 100], 4 * MINUTE);
        assert_eq!(
            store.scene("film-a", 0, 5 * MINUTE),
            Kept::Picture(vec![1; 100])
        );
        assert_eq!(store.scene("film-b", 0, 5 * MINUTE), Kept::Missing);
    }

    #[test]
    fn looking_at_the_same_film_again_and_again_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SCENES_FILE);
        let store = SceneStore::open(&path, 10_000);
        store.put("film-a", 0, b"jpeg", 1000);
        let written = || fs::metadata(path.with_extension("db-wal")).unwrap().len();
        let before = written();
        for now_ms in 1000..1100 {
            assert_eq!(store.scene("film-a", 10, now_ms), Kept::Missing);
            assert_eq!(
                store.scene("film-a", 0, now_ms),
                Kept::Picture(b"jpeg".to_vec())
            );
        }
        assert_eq!(written(), before);
    }

    #[test]
    fn the_same_picture_twice_counts_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = SceneStore::open(&dir.path().join(SCENES_FILE), 250);
        store.put("film-a", 0, &[1; 100], 1000);
        for now_ms in 2000..2005 {
            store.put("film-b", 0, &[2; 100], now_ms);
        }
        assert_eq!(store.scene("film-a", 0, 3000), Kept::Picture(vec![1; 100]));
    }

    #[test]
    fn a_film_that_nobody_skips_through_any_more_goes_after_a_month() {
        let dir = tempfile::tempdir().unwrap();
        let store = SceneStore::open(&dir.path().join(SCENES_FILE), 10_000);
        store.put("film-a", 0, b"jpeg", 1000);
        store.put("film-b", 0, b"jpeg", 1000);
        assert_eq!(
            store.scene("film-b", 0, KEPT_MS),
            Kept::Picture(b"jpeg".to_vec())
        );
        store.put("film-c", 0, b"jpeg", KEPT_MS + 1000);
        assert!(kept_seconds(&store, "film-a").is_empty());
        assert_eq!(kept_seconds(&store, "film-b"), [0]);
    }

    #[test]
    fn a_file_without_an_index_is_known_for_a_month_even_when_it_gets_full() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SCENES_FILE);
        let store = SceneStore::open(&path, 150);
        assert_eq!(store.scene("film-a", 10, 1000), Kept::Missing);
        store.note_without_index("film-a", 1000);
        store.put("film-b", 0, &[2; 100], 2000);
        store.put("film-c", 0, &[3; 100], 3000);
        assert_eq!(store.scene("film-b", 0, 3000), Kept::Missing);
        drop(store);

        let store = SceneStore::open(&path, 150);
        assert_eq!(store.scene("film-a", 10, 4000), Kept::Nothing);
        assert_eq!(store.scene("film-a", 20, KEPT_MS), Kept::Nothing);
        assert_eq!(store.scene("film-a", 20, KEPT_MS + 1000), Kept::Missing);
    }

    #[test]
    fn what_is_known_of_a_moment_lives_through_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SCENES_FILE);
        let store = SceneStore::open(&path, 10_000);
        store.put("film-a", 0, b"jpeg", 1000);
        store.put("film-a", 10, b"", 1000);
        drop(store);

        let store = SceneStore::open(&path, 10_000);
        assert_eq!(
            store.scene("film-a", 0, 2000),
            Kept::Picture(b"jpeg".to_vec())
        );
        assert_eq!(store.scene("film-a", 10, 2000), Kept::Nothing);
        assert_eq!(store.scene("film-a", 20, 2000), Kept::Missing);
    }

    #[test]
    fn the_file_does_not_grow_when_films_come_and_go() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SCENES_FILE);
        let store = SceneStore::open(&path, 1_000_000);
        for number in 0..40_i64 {
            for second in [0, 10] {
                store.put(&format!("film-{number}"), second, &vec![7; 100_000], number);
            }
        }
        drop(store);
        let conn = Connection::open(&path).unwrap();
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .unwrap();
        let on_disk = fs::metadata(&path).unwrap().len();
        assert!(on_disk < 1_500_000, "{on_disk} bytes for 1 MB of pictures");
    }

    #[test]
    fn without_a_place_to_keep_anything_nothing_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let store = SceneStore::open(&dir.path().join("no such folder").join(SCENES_FILE), 10_000);
        store.put("film-a", 0, b"jpeg", 1000);
        assert_eq!(store.scene("film-a", 0, 1000), Kept::Missing);
    }

    #[test]
    fn a_broken_file_is_thrown_away_with_one_line_in_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SCENES_FILE);
        let (store, lines) = crate::log::tests::capture(|| SceneStore::open(&path, 10_000));
        assert!(
            lines.is_empty(),
            "nothing is wrong with a first start: {lines:?}"
        );
        drop(store);

        fs::write(
            &path,
            b"this is no database, and longer than the first bytes of one",
        )
        .unwrap();
        let (store, lines) = crate::log::tests::capture(|| SceneStore::open(&path, 10_000));
        assert_eq!(lines.len(), 1, "{lines:?}");
        store.put("film-a", 10, b"jpeg", 1000);
        assert_eq!(
            store.scene("film-a", 10, 2000),
            Kept::Picture(b"jpeg".to_vec())
        );
    }

    #[test]
    fn a_file_that_breaks_while_it_is_in_use_is_thrown_away_too() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SCENES_FILE);
        let store = SceneStore::open(&path, 10_000_000);
        for second in (0..2000).step_by(10) {
            store.put("film-a", second, &[7; 5000], 1000);
        }
        drop(store);
        let mut bytes = fs::read(&path).unwrap();
        for page in bytes.chunks_mut(4096).skip(1) {
            page.fill(0xA5);
        }
        fs::write(&path, bytes).unwrap();

        let store = SceneStore::open(&path, 10_000_000);
        assert!(kept_seconds(&store, "film-a").is_empty());
        store.put("film-a", 10, b"jpeg", 3000);
        assert_eq!(
            store.scene("film-a", 10, 3000),
            Kept::Picture(b"jpeg".to_vec())
        );
    }

    #[test]
    fn only_this_service_may_read_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SCENES_FILE);
        let store = SceneStore::open(&path, 10_000);
        store.put("film-a", 10, b"jpeg", 1000);
        for name in ["scenes.db", "scenes.db-wal", "scenes.db-shm"] {
            let mode = fs::metadata(dir.path().join(name))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "{name}");
        }
    }
}
