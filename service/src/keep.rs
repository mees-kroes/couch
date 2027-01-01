//! What cannot be made again and so must be backed up: household codes, devices, settings and passwords added
//! by hand. Codes and tokens of devices are here only as hashes. Sessions at AIOStreams are here as they are,
//! like the passwords, so this file is for its owner only.
use std::{
    collections::{HashMap, HashSet},
    fs::{self, Permissions},
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{Arc, Mutex, OnceLock, PoisonError, RwLock},
};

use ring::{
    digest, hmac, pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Serialize, de::DeserializeOwned};

use crate::{
    config::Secret,
    diary::{Diary, clean_terminal_text},
    error::{StoreError, StoreResult},
    fetch::locked,
    store::{connect, now_ms},
};

/// Without 0 O 1 I L, which look alike on a TV.
const CODE_LETTERS: &[u8; 31] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";
pub const CODE_LENGTH: usize = 8;
/// A code is short, so guessing it from a stolen file must cost time. About 0.1 s each.
const CODE_ROUNDS: u32 = 600_000;
const DEVICES_MAX: u32 = 40;
const SEEN_EVERY_MS: i64 = 3_600_000;
/// Devices unused for 180 days expire and must connect again.
const DEVICE_INACTIVE_MAX_MS: i64 = 180 * 86_400_000;
/// In a full household a new device takes the place of the one unused for longest, once that is a week.
/// A browser that forgets everything when it closes is a new device every evening.
const DEVICE_MAKES_ROOM_MS: i64 = 7 * 86_400_000;
/// Maximum kept choices/rejections/dismissals per profile; oldest rows go first.
const PROFILE_ROWS_MAX: i64 = 500;
/// Maximum disliked titles kept per profile; oldest rows go first.
const DISLIKED_MAX: i64 = 5000;

/// Each step brings an older file one version further. Never change one that was released.
const STEPS: [&str; 5] = [
    "
CREATE TABLE salt (id INTEGER PRIMARY KEY CHECK (id = 1), body BLOB NOT NULL);
CREATE TABLE code (household TEXT PRIMARY KEY, hash BLOB NOT NULL, made_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE device (id TEXT PRIMARY KEY, household TEXT NOT NULL, name TEXT NOT NULL, token_hash BLOB NOT NULL UNIQUE,
  made_at INTEGER NOT NULL, seen_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE settings (profile_id TEXT PRIMARY KEY, body TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE password (household TEXT PRIMARY KEY, body TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE session (name_hash BLOB PRIMARY KEY, household TEXT NOT NULL, token TEXT NOT NULL) WITHOUT ROWID;
",
    "
CREATE TABLE title_choice (profile_id TEXT NOT NULL, title_id TEXT NOT NULL, body TEXT NOT NULL,
  changed_at INTEGER NOT NULL, PRIMARY KEY (profile_id, title_id)) WITHOUT ROWID;
CREATE TABLE rejected_file (profile_id TEXT NOT NULL, title_id TEXT NOT NULL, file_key TEXT NOT NULL,
  rejected_at INTEGER NOT NULL, PRIMARY KEY (profile_id, title_id, file_key)) WITHOUT ROWID;
CREATE TABLE dismissed_continue (profile_id TEXT NOT NULL, title_id TEXT NOT NULL, dismissed_at INTEGER NOT NULL,
  PRIMARY KEY (profile_id, title_id)) WITHOUT ROWID;
CREATE TABLE saved_channel (profile_id TEXT NOT NULL, channel_id TEXT NOT NULL, saved_at INTEGER NOT NULL,
  PRIMARY KEY (profile_id, channel_id)) WITHOUT ROWID;
CREATE TABLE watched_channel (profile_id TEXT NOT NULL, channel_id TEXT NOT NULL, watches INTEGER NOT NULL,
  last_at INTEGER NOT NULL, PRIMARY KEY (profile_id, channel_id)) WITHOUT ROWID;
",
    "
CREATE TABLE shown (profile_id TEXT NOT NULL, title_id TEXT NOT NULL, day TEXT NOT NULL,
  visit TEXT NOT NULL, row_id TEXT NOT NULL, slot INTEGER NOT NULL, shown_at INTEGER NOT NULL,
  PRIMARY KEY (profile_id, title_id, day)) WITHOUT ROWID;
CREATE INDEX shown_at_idx ON shown (shown_at);
CREATE TABLE hero_history (profile_id TEXT NOT NULL, title_id TEXT NOT NULL, day TEXT NOT NULL,
  shown_at INTEGER NOT NULL, PRIMARY KEY (profile_id, title_id, day)) WITHOUT ROWID;
CREATE TABLE play_log (play_id TEXT PRIMARY KEY, profile_id TEXT NOT NULL, title_id TEXT NOT NULL,
  row_id TEXT, slot INTEGER, started_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE failed_play (profile_id TEXT NOT NULL, title_id TEXT NOT NULL, count INTEGER NOT NULL,
  last_failed_at INTEGER NOT NULL, PRIMARY KEY (profile_id, title_id)) WITHOUT ROWID;
CREATE TABLE saved_since (profile_id TEXT NOT NULL, title_id TEXT NOT NULL, saved_at INTEGER NOT NULL,
  PRIMARY KEY (profile_id, title_id)) WITHOUT ROWID;
",
    "
CREATE TABLE disliked (household TEXT NOT NULL, profile_id TEXT NOT NULL, title_id TEXT NOT NULL,
  disliked_at INTEGER NOT NULL, PRIMARY KEY (profile_id, title_id)) WITHOUT ROWID;
CREATE INDEX disliked_household_idx ON disliked (household);
CREATE INDEX disliked_profile_at_idx ON disliked (profile_id, disliked_at);
",
    "
CREATE TABLE seen_elsewhere (household TEXT NOT NULL, profile_id TEXT NOT NULL, title_id TEXT NOT NULL,
  seen_at INTEGER NOT NULL, episodes INTEGER, PRIMARY KEY (profile_id, title_id)) WITHOUT ROWID;
CREATE INDEX seen_elsewhere_household_idx ON seen_elsewhere (household);
CREATE INDEX seen_elsewhere_profile_at_idx ON seen_elsewhere (profile_id, seen_at);
",
];

#[derive(Default)]
struct KnownDevices {
    token_hashes: HashSet<[u8; 32]>,
    by_device: HashMap<String, [u8; 32]>,
}

impl KnownDevices {
    fn insert(&mut self, device_id: String, token_hash: [u8; 32]) {
        if let Some(old) = self.by_device.insert(device_id, token_hash) {
            self.token_hashes.remove(&old);
        }
        self.token_hashes.insert(token_hash);
    }

    fn remove_device(&mut self, device_id: &str) {
        if let Some(hash) = self.by_device.remove(device_id) {
            self.token_hashes.remove(&hash);
        }
    }

    fn remove_token_hash(&mut self, token_hash: &[u8; 32]) {
        self.token_hashes.remove(token_hash);
        self.by_device.retain(|_, held| held != token_hash);
    }
}

pub struct Keep {
    connection: Mutex<Connection>,
    /// Immutable per-installation HMAC key read once from `salt`.
    secret: hmac::Key,
    /// In-memory index of existing device token hashes and device ids, so unknown tokens and
    /// picture keys never reach SQLite or a blocking thread.
    known: RwLock<KnownDevices>,
    /// Optional diary handle for registering runtime passwords and forwarding device expiries.
    diary: OnceLock<Arc<Diary>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub household: String,
    pub name: String,
    pub made_at: i64,
    pub seen_at: i64,
}

/// What a new device gets, once.
pub struct Added {
    pub token: String,
    pub image_key: String,
}

/// `(device_id, household)` of the device that owns a picture key.
pub type ImageOwner = (String, String);

/// One title reported visible on screen by `POST /api/shown`.
pub struct ShownEntry<'item> {
    pub row: &'item str,
    pub at: u32,
    pub title_id: &'item str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedPlayRow {
    pub title_id: String,
    pub count: u32,
    pub last_failed_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeroHistoryRow {
    pub title_id: String,
    pub day: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownRow {
    pub title_id: String,
    pub day: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenElsewhereRow {
    pub title_id: String,
    pub seen_at: i64,
    pub episodes: Option<u32>,
}

const DEVICE_ID_LENGTH: usize = 8;

fn random<const LENGTH: usize>() -> StoreResult<[u8; LENGTH]> {
    let mut bytes = [0; LENGTH];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| StoreError::Io(std::io::Error::other("no random numbers")))?;
    Ok(bytes)
}

pub fn random_id() -> StoreResult<String> {
    Ok(hex(&random::<16>()?))
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 15])
        .filter_map(|half| char::from_digit(u32::from(half), 16))
        .collect()
}

/// Enough for a token, which has 256 random bits.
fn plain_hash_bytes(token: &str) -> [u8; 32] {
    let sum = digest::digest(&digest::SHA256, token.as_bytes());
    let mut out = [0u8; 32];
    out.copy_from_slice(sum.as_ref());
    out
}

fn plain_hash(token: &str) -> Vec<u8> {
    plain_hash_bytes(token).to_vec()
}

/// True when `typed` (after removing spaces and dashes) consists of exactly 8 known characters
/// from `CODE_LETTERS` (31-character alphabet without 0/O/1/I/L).
pub fn is_valid_code(typed: &str) -> bool {
    if typed.len() > 64 {
        return false;
    }
    let mut count = 0usize;
    for letter in typed.chars() {
        if letter == ' ' || letter == '-' {
            continue;
        }
        if !letter.is_ascii() {
            return false;
        }
        let upper = (letter as u8).to_ascii_uppercase();
        if !CODE_LETTERS.contains(&upper) {
            return false;
        }
        count += 1;
        if count > CODE_LENGTH {
            return false;
        }
    }
    count == CODE_LENGTH
}

/// As typed on a remote: any case, spaces and dashes anywhere.
fn tidy_code(typed: &str) -> String {
    typed
        .chars()
        .filter(|letter| !letter.is_whitespace() && *letter != '-')
        .take(64)
        .collect::<String>()
        .to_uppercase()
}

/// A name from outside, fit to show in a terminal.
fn tidy_name(typed: &str) -> String {
    let safe = clean_terminal_text(typed, false);
    let fits = |letter: &char| letter.is_alphanumeric() || " -_.()'".contains(*letter);
    let plain: String = safe.chars().filter(fits).take(40).collect();
    match plain.trim() {
        "" => "Device".to_owned(),
        plain => plain.to_owned(),
    }
}

impl Keep {
    pub fn open(path: &Path) -> StoreResult<Self> {
        let mut connection = connect(path)?;
        fs::set_permissions(path, Permissions::from_mode(0o600))?;
        // Unlike the cache, this must survive a power cut.
        connection.pragma_update(None, "synchronous", "FULL")?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let done: u32 = transaction.pragma_query_value(None, "user_version", |row| row.get(0))?;
        for (version, step) in (1_u32..).zip(STEPS) {
            if version > done {
                transaction.execute_batch(step)?;
                transaction.pragma_update(None, "user_version", version)?;
            }
        }
        transaction.execute(
            "INSERT OR IGNORE INTO salt VALUES (1, ?1)",
            [random::<16>()?.as_slice()],
        )?;
        let salt: Vec<u8> = transaction.query_row("SELECT body FROM salt", [], |row| row.get(0))?;
        let mut known = KnownDevices::default();
        {
            let mut statement = transaction.prepare("SELECT id, token_hash FROM device")?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                let id: String = row.get(0)?;
                let hash_blob: Vec<u8> = row.get(1)?;
                if let Ok(hash) = <[u8; 32]>::try_from(hash_blob.as_slice()) {
                    known.insert(id, hash);
                }
            }
        }
        transaction.commit()?;
        Ok(Self {
            connection: Mutex::new(connection),
            secret: hmac::Key::new(hmac::HMAC_SHA256, &salt),
            known: RwLock::new(known),
            diary: OnceLock::new(),
        })
    }

    pub fn attach_diary(&self, diary: Arc<Diary>) {
        drop(self.diary.set(diary));
    }

    fn notify_expired(&self, expired: &[(String, String)]) {
        if let Some(diary) = self.diary.get() {
            for (household, device_id) in expired {
                diary.forget_device(household, device_id);
            }
        }
    }

    /// Removes all devices inactive for 180+ days and forgets them in the diary too.
    pub fn expire_inactive_devices(&self) -> StoreResult<()> {
        let cutoff = now_ms().saturating_sub(DEVICE_INACTIVE_MAX_MS);
        let expired: Vec<(String, String)> = {
            let mut connection = locked(&self.connection);
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let found: Vec<(String, String)> = {
                let mut stmt =
                    transaction.prepare("SELECT household, id FROM device WHERE seen_at <= ?1")?;
                let rows = stmt.query_map([cutoff], |row| Ok((row.get(0)?, row.get(1)?)))?;
                rows.collect::<Result<_, _>>()?
            };
            if !found.is_empty() {
                transaction.execute("DELETE FROM device WHERE seen_at <= ?1", [cutoff])?;
            }
            transaction.commit()?;
            found
        };
        if !expired.is_empty() {
            let mut known = self.known.write().unwrap_or_else(PoisonError::into_inner);
            for (_, id) in &expired {
                known.remove_device(id);
            }
            drop(known);
            self.notify_expired(&expired);
        }
        Ok(())
    }

    /// Fast in-memory check: false means this token cannot exist, without touching SQLite.
    pub fn knows_token(&self, token: &str) -> bool {
        let hash = plain_hash_bytes(token);
        self.known
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .token_hashes
            .contains(&hash)
    }

    /// Fast in-memory check for picture keys: verifies format, known device id, and HMAC without touching SQLite.
    pub fn knows_image_key(&self, key: &str) -> bool {
        let Some(device_id) = parse_image_key_device(key) else {
            return false;
        };
        let is_known_device = self
            .known
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .by_device
            .contains_key(device_id);
        if !is_known_device {
            return false;
        }
        self.image_key(device_id)
            .is_ok_and(|expected| plain_hash_bytes(&expected) == plain_hash_bytes(key))
    }

    /// The same work for every text, so that time does not tell what was wrong with it.
    fn code_hash(&self, code: &str) -> StoreResult<[u8; 32]> {
        let salt: Vec<u8> =
            locked(&self.connection).query_row("SELECT body FROM salt", [], |row| row.get(0))?;
        let mut hash = [0; 32];
        let rounds = std::num::NonZeroU32::new(CODE_ROUNDS).unwrap_or(std::num::NonZeroU32::MIN);
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            rounds,
            &salt,
            code.as_bytes(),
            &mut hash,
        );
        Ok(hash)
    }

    /// Makes a new code for a household and forgets the old one. Devices stay connected.
    pub fn new_code(&self, household: &str) -> StoreResult<String> {
        let mut code = String::with_capacity(CODE_LENGTH);
        while code.len() < CODE_LENGTH {
            let [byte] = random::<1>()?;
            // 248 is 8 times 31. Without the bytes from there on, every letter is as likely.
            if byte >= 248 {
                continue;
            }
            if let Some(letter) = CODE_LETTERS.get(usize::from(byte % 31)) {
                code.push(char::from(*letter));
            }
        }
        let hash = self.code_hash(&code)?;
        locked(&self.connection).execute(
            "INSERT OR REPLACE INTO code VALUES (?1, ?2, ?3)",
            params![household, hash.as_slice(), now_ms()],
        )?;
        Ok(code)
    }

    /// The household whose code this is.
    pub fn household_of_code(&self, typed: &str) -> StoreResult<Option<String>> {
        let hash = self.code_hash(&tidy_code(typed))?;
        let connection = locked(&self.connection);
        let mut statement = connection.prepare_cached("SELECT household, hash FROM code")?;
        let mut rows = statement.query([])?;
        let mut found = None;
        while let Some(row) = rows.next()? {
            let held: Vec<u8> = row.get(1)?;
            // Both are salted hashes, so how long this takes tells nothing about the code itself.
            if held == hash {
                found = Some(row.get(0)?);
            }
        }
        Ok(found)
    }

    /// Opens pictures for one device, and nothing else. It can be made again from the id, so it is not kept.
    pub fn image_key(&self, device_id: &str) -> StoreResult<String> {
        let mark = hmac::sign(&self.secret, device_id.as_bytes());
        Ok(format!("{device_id}{}", hex(mark.as_ref())))
    }

    /// A short, keyed, household-bound opaque id derived from this installation's secret salt.
    pub fn mac(&self, purpose: &str, value: &str) -> StoreResult<String> {
        let mark = hmac::sign(&self.secret, format!("{purpose}|{value}").as_bytes());
        Ok(hex(mark.as_ref().get(..16).unwrap_or(mark.as_ref())))
    }

    /// The `(device_id, household)` of the active connected device that owns this picture key, or None.
    pub fn device_of_image_key(&self, key: &str) -> StoreResult<Option<ImageOwner>> {
        let Some(device_id) = parse_image_key_device(key) else {
            return Ok(None);
        };
        // Check the HMAC before touching SQLite so bogus picture keys never contend on keep.db.
        if plain_hash_bytes(&self.image_key(device_id)?) != plain_hash_bytes(key) {
            return Ok(None);
        }
        let connection = locked(&self.connection);
        let found: Option<(String, i64)> = connection
            .prepare_cached("SELECT household, seen_at FROM device WHERE id = ?1")?
            .query_row([device_id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let Some((household, seen_at)) = found else {
            self.known
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .remove_device(device_id);
            return Ok(None);
        };
        if now_ms() - seen_at >= DEVICE_INACTIVE_MAX_MS {
            connection.execute("DELETE FROM device WHERE id = ?1", [device_id])?;
            drop(connection);
            self.known
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .remove_device(device_id);
            self.notify_expired(&[(household, device_id.to_owned())]);
            return Ok(None);
        }
        Ok(Some((device_id.to_owned(), household)))
    }

    /// The household of the connected device that owns this picture key, or None.
    pub fn household_of_image_key(&self, key: &str) -> StoreResult<Option<String>> {
        Ok(self
            .device_of_image_key(key)?
            .map(|(_, household)| household))
    }

    /// Whether a device that is still connected has this key.
    pub fn is_image_key(&self, key: &str) -> StoreResult<bool> {
        Ok(self.household_of_image_key(key)?.is_some())
    }

    /// Returns the token, which is not kept. None when the household has too many devices that are all in use.
    pub fn add_device(&self, household: &str, name: &str) -> StoreResult<Option<Added>> {
        let token = hex(&random::<32>()?);
        let id = hex(&random::<4>()?);
        let image_key = self.image_key(&id)?;
        let now = now_ms();
        let token_hash = plain_hash_bytes(&token);
        let mut connection = locked(&self.connection);
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut expired_ids: Vec<String> = {
            let mut stmt = transaction
                .prepare("SELECT id FROM device WHERE household = ?1 AND seen_at <= ?2")?;
            let rows = stmt.query_map(params![household, now - DEVICE_INACTIVE_MAX_MS], |row| {
                row.get(0)
            })?;
            rows.collect::<Result<_, _>>()?
        };
        transaction.execute(
            "DELETE FROM device WHERE household = ?1 AND seen_at <= ?2",
            params![household, now - DEVICE_INACTIVE_MAX_MS],
        )?;
        let count: u32 = transaction.query_row(
            "SELECT count(*) FROM device WHERE household = ?1",
            [household],
            |row| row.get(0),
        )?;
        if count >= DEVICES_MAX {
            let unused: Option<String> = transaction
                .query_row(
                    "SELECT id FROM device WHERE household = ?1 AND seen_at <= ?2 ORDER BY seen_at LIMIT 1",
                    params![household, now - DEVICE_MAKES_ROOM_MS],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(unused) = unused else {
                return Ok(None);
            };
            transaction.execute("DELETE FROM device WHERE id = ?1", [&unused])?;
            expired_ids.push(unused);
        }
        transaction.execute(
            "INSERT INTO device VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![id, household, tidy_name(name), token_hash.as_slice(), now],
        )?;
        transaction.commit()?;
        drop(connection);
        {
            let mut known = self.known.write().unwrap_or_else(PoisonError::into_inner);
            for old_id in &expired_ids {
                known.remove_device(old_id);
            }
            known.insert(id, token_hash);
        }
        if !expired_ids.is_empty() {
            let pairs: Vec<(String, String)> = expired_ids
                .into_iter()
                .map(|old_id| (household.to_owned(), old_id))
                .collect();
            self.notify_expired(&pairs);
        }
        Ok(Some(Added { token, image_key }))
    }

    /// Whose device this is. Expires devices unused for 180 days, and notes activity at most once an hour.
    pub fn device_of_token(&self, token: &str) -> StoreResult<Option<Device>> {
        let token_hash = plain_hash_bytes(token);
        let connection = locked(&self.connection);
        let device = connection
            .prepare_cached(
                "SELECT id, household, name, made_at, seen_at FROM device WHERE token_hash = ?1",
            )?
            .query_row([token_hash.as_slice()], read_device)
            .optional()?;
        let now = now_ms();
        let Some(device) = device else {
            self.known
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .remove_token_hash(&token_hash);
            return Ok(None);
        };
        if now - device.seen_at >= DEVICE_INACTIVE_MAX_MS {
            connection.execute("DELETE FROM device WHERE id = ?1", [&device.id])?;
            drop(connection);
            self.known
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .remove_device(&device.id);
            self.notify_expired(&[(device.household, device.id)]);
            return Ok(None);
        }
        if now - device.seen_at > SEEN_EVERY_MS {
            connection.execute(
                "UPDATE device SET seen_at = ?2 WHERE id = ?1",
                params![device.id, now],
            )?;
        }
        Ok(Some(device))
    }

    pub fn devices(&self, household: &str) -> StoreResult<Vec<Device>> {
        let connection = locked(&self.connection);
        let mut statement = connection.prepare_cached(
            "SELECT id, household, name, made_at, seen_at FROM device WHERE household = ?1 ORDER BY made_at, id",
        )?;
        let rows = statement.query_map([household], read_device)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn remove_device(&self, household: &str, id: &str) -> StoreResult<bool> {
        let removed = locked(&self.connection).execute(
            "DELETE FROM device WHERE household = ?1 AND id = ?2",
            [household, id],
        )? > 0;
        if removed {
            self.known
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .remove_device(id);
        }
        Ok(removed)
    }

    pub fn save_password(&self, household: &str, password: &Secret) -> StoreResult<()> {
        locked(&self.connection).execute(
            "INSERT OR REPLACE INTO password VALUES (?1, ?2)",
            [household, password.expose()],
        )?;
        if let Some(diary) = self.diary.get() {
            diary.register_secret(password.expose());
        }
        Ok(())
    }

    /// The token of a sign-in at AIOStreams, by the name that was signed in with.
    pub fn save_session(&self, household: &str, name: &str, token: &Secret) -> StoreResult<()> {
        locked(&self.connection).execute(
            "INSERT OR REPLACE INTO session VALUES (?1, ?2, ?3)",
            params![plain_hash(name), household, token.expose()],
        )?;
        Ok(())
    }

    pub fn session(&self, name: &str) -> StoreResult<Option<Secret>> {
        let token: Option<String> = locked(&self.connection)
            .query_row(
                "SELECT token FROM session WHERE name_hash = ?1",
                [plain_hash(name)],
                |row| row.get(0),
            )
            .optional()?;
        Ok(token.map(Secret::new))
    }

    pub fn forget_session(&self, name: &str) -> StoreResult<()> {
        locked(&self.connection).execute(
            "DELETE FROM session WHERE name_hash = ?1",
            [plain_hash(name)],
        )?;
        Ok(())
    }

    /// Drops the sessions of households that are no longer in the settings.
    pub fn forget_other_sessions(&self, households: &[&str]) -> StoreResult<()> {
        let connection = locked(&self.connection);
        let held: Vec<String> = {
            let mut statement = connection.prepare("SELECT DISTINCT household FROM session")?;
            let rows = statement.query_map([], |row| row.get(0))?;
            rows.collect::<Result<_, _>>()?
        };
        for household in held
            .iter()
            .filter(|household| !households.contains(&household.as_str()))
        {
            connection.execute("DELETE FROM session WHERE household = ?1", [household])?;
        }
        Ok(())
    }

    pub fn password(&self, household: &str) -> StoreResult<Option<Secret>> {
        let body: Option<String> = locked(&self.connection)
            .query_row(
                "SELECT body FROM password WHERE household = ?1",
                [household],
                |row| row.get(0),
            )
            .optional()?;
        if let (Some(text), Some(diary)) = (&body, self.diary.get()) {
            diary.register_secret(text);
        }
        Ok(body.map(Secret::new))
    }

    pub fn save_settings<Body: Serialize>(
        &self,
        profile_id: &str,
        settings: &Body,
    ) -> StoreResult<()> {
        let body = serde_json::to_string(settings)?;
        locked(&self.connection).execute(
            "INSERT OR REPLACE INTO settings VALUES (?1, ?2)",
            [profile_id, &body],
        )?;
        Ok(())
    }

    pub fn settings<Body: DeserializeOwned>(&self, profile_id: &str) -> StoreResult<Option<Body>> {
        let body: Option<String> = locked(&self.connection)
            .prepare_cached("SELECT body FROM settings WHERE profile_id = ?1")?
            .query_row([profile_id], |row| row.get(0))
            .optional()?;
        Ok(body.map(|body| serde_json::from_str(&body)).transpose()?)
    }

    pub fn save_title_choice<Body: Serialize>(
        &self,
        profile_id: &str,
        title_id: &str,
        choice: &Body,
    ) -> StoreResult<()> {
        let body = serde_json::to_string(choice)?;
        let mut connection = locked(&self.connection);
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let last: i64 = transaction.query_row(
            "SELECT coalesce(max(changed_at), 0) FROM title_choice WHERE profile_id = ?1",
            [profile_id],
            |row| row.get(0),
        )?;
        let changed_at = now_ms().max(last.saturating_add(1));
        transaction
            .prepare_cached("INSERT OR REPLACE INTO title_choice VALUES (?1, ?2, ?3, ?4)")?
            .execute(params![profile_id, title_id, body, changed_at])?;
        transaction
            .prepare_cached(
                "DELETE FROM title_choice
                 WHERE profile_id = ?1
                   AND title_id NOT IN (
                       SELECT title_id FROM title_choice
                       WHERE profile_id = ?1
                       ORDER BY changed_at DESC, title_id DESC
                       LIMIT ?2
                   )",
            )?
            .execute(params![profile_id, PROFILE_ROWS_MAX])?;
        transaction.commit()?;
        Ok(())
    }

    pub fn forget_title_choice(&self, profile_id: &str, title_id: &str) -> StoreResult<()> {
        locked(&self.connection).execute(
            "DELETE FROM title_choice WHERE profile_id = ?1 AND title_id = ?2",
            [profile_id, title_id],
        )?;
        Ok(())
    }

    pub fn title_choice<Body: DeserializeOwned>(
        &self,
        profile_id: &str,
        title_id: &str,
    ) -> StoreResult<Option<Body>> {
        let body: Option<String> = locked(&self.connection)
            .prepare_cached(
                "SELECT body FROM title_choice WHERE profile_id = ?1 AND title_id = ?2",
            )?
            .query_row([profile_id, title_id], |row| row.get(0))
            .optional()?;
        Ok(body.map(|body| serde_json::from_str(&body)).transpose()?)
    }

    pub fn reject_file(&self, profile_id: &str, title_id: &str, file_key: &str) -> StoreResult<()> {
        let mut connection = locked(&self.connection);
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let last: i64 = transaction.query_row(
            "SELECT coalesce(max(rejected_at), 0) FROM rejected_file WHERE profile_id = ?1",
            [profile_id],
            |row| row.get(0),
        )?;
        let rejected_at = now_ms().max(last.saturating_add(1));
        transaction
            .prepare_cached("INSERT OR REPLACE INTO rejected_file VALUES (?1, ?2, ?3, ?4)")?
            .execute(params![profile_id, title_id, file_key, rejected_at])?;
        transaction
            .prepare_cached(
                "DELETE FROM rejected_file
                 WHERE profile_id = ?1
                   AND (title_id, file_key) NOT IN (
                       SELECT title_id, file_key FROM rejected_file
                       WHERE profile_id = ?1
                       ORDER BY rejected_at DESC, title_id DESC, file_key DESC
                       LIMIT ?2
                   )",
            )?
            .execute(params![profile_id, PROFILE_ROWS_MAX])?;
        transaction.commit()?;
        Ok(())
    }

    /// What somebody refused for this title, and when.
    pub fn rejected_files(
        &self,
        profile_id: &str,
        title_id: &str,
    ) -> StoreResult<HashMap<String, i64>> {
        let connection = locked(&self.connection);
        let mut statement = connection.prepare_cached(
            "SELECT file_key, rejected_at FROM rejected_file WHERE profile_id = ?1 AND title_id = ?2",
        )?;
        let rows =
            statement.query_map([profile_id, title_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn take_back_refusal(
        &self,
        profile_id: &str,
        title_id: &str,
        file_key: &str,
    ) -> StoreResult<()> {
        locked(&self.connection)
            .prepare_cached(
                "DELETE FROM rejected_file WHERE profile_id = ?1 AND title_id = ?2 AND file_key = ?3",
            )?
            .execute([profile_id, title_id, file_key])?;
        Ok(())
    }

    pub fn dismiss_continue(
        &self,
        profile_id: &str,
        title_id: &str,
        at_ms: i64,
    ) -> StoreResult<()> {
        let mut connection = locked(&self.connection);
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction
            .prepare_cached("INSERT OR REPLACE INTO dismissed_continue VALUES (?1, ?2, ?3)")?
            .execute(params![profile_id, title_id, at_ms])?;
        transaction
            .prepare_cached(
                "DELETE FROM dismissed_continue
                 WHERE profile_id = ?1
                   AND title_id NOT IN (
                       SELECT title_id FROM dismissed_continue
                       WHERE profile_id = ?1
                       ORDER BY dismissed_at DESC, title_id DESC
                       LIMIT ?2
                   )",
            )?
            .execute(params![profile_id, PROFILE_ROWS_MAX])?;
        transaction.commit()?;
        Ok(())
    }

    pub fn undismiss_continue(&self, profile_id: &str, title_id: &str) -> StoreResult<()> {
        locked(&self.connection).execute(
            "DELETE FROM dismissed_continue WHERE profile_id = ?1 AND title_id = ?2",
            [profile_id, title_id],
        )?;
        Ok(())
    }

    pub fn dismissed_continue(&self, profile_id: &str) -> StoreResult<HashMap<String, i64>> {
        let connection = locked(&self.connection);
        let mut statement = connection.prepare_cached(
            "SELECT title_id, dismissed_at FROM dismissed_continue WHERE profile_id = ?1",
        )?;
        let rows = statement.query_map([profile_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn save_channel(&self, profile_id: &str, channel_id: &str) -> StoreResult<()> {
        locked(&self.connection).execute(
            "INSERT OR REPLACE INTO saved_channel VALUES (?1, ?2, ?3)",
            params![profile_id, channel_id, now_ms()],
        )?;
        Ok(())
    }

    pub fn unsave_channel(&self, profile_id: &str, channel_id: &str) -> StoreResult<()> {
        locked(&self.connection).execute(
            "DELETE FROM saved_channel WHERE profile_id = ?1 AND channel_id = ?2",
            [profile_id, channel_id],
        )?;
        Ok(())
    }

    pub fn saved_channels(&self, profile_id: &str) -> StoreResult<Vec<String>> {
        let connection = locked(&self.connection);
        let mut statement = connection.prepare_cached(
            "SELECT channel_id FROM saved_channel WHERE profile_id = ?1 ORDER BY saved_at DESC, channel_id",
        )?;
        let rows = statement.query_map([profile_id], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn record_channel_watch(&self, profile_id: &str, channel_id: &str) -> StoreResult<()> {
        locked(&self.connection).execute(
            "INSERT INTO watched_channel VALUES (?1, ?2, 1, ?3)
             ON CONFLICT (profile_id, channel_id) DO UPDATE SET watches = watches + 1, last_at = excluded.last_at",
            params![profile_id, channel_id, now_ms()],
        )?;
        Ok(())
    }

    pub fn most_watched_channels(
        &self,
        profile_id: &str,
        limit: usize,
    ) -> StoreResult<Vec<String>> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let connection = locked(&self.connection);
        let mut statement = connection.prepare_cached(
            "SELECT channel_id FROM watched_channel WHERE profile_id = ?1
             ORDER BY watches DESC, last_at DESC, channel_id LIMIT ?2",
        )?;
        let rows = statement.query_map(params![profile_id, limit], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Keeps each shown title at most once per `(profile_id, title_id, day)`.
    pub fn record_shown(
        &self,
        profile_id: &str,
        day: &str,
        visit: &str,
        items: &[ShownEntry<'_>],
        at_ms: i64,
    ) -> StoreResult<()> {
        if items.is_empty() {
            return Ok(());
        }
        let mut connection = locked(&self.connection);
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut statement = transaction.prepare_cached(
                "INSERT OR IGNORE INTO shown (profile_id, title_id, day, visit, row_id, slot, shown_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for item in items {
                statement.execute(params![
                    profile_id,
                    item.title_id,
                    day,
                    visit,
                    item.row,
                    i64::from(item.at),
                    at_ms,
                ])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// Records that `title_id` was served as the pick hero on `day`, once per `(profile, title, day)`.
    pub fn record_hero(
        &self,
        profile_id: &str,
        title_id: &str,
        day: &str,
        at_ms: i64,
    ) -> StoreResult<()> {
        locked(&self.connection)
            .prepare_cached(
                "INSERT OR IGNORE INTO hero_history (profile_id, title_id, day, shown_at)
                 VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![profile_id, title_id, day, at_ms])?;
        Ok(())
    }

    pub fn recent_heroes(
        &self,
        profile_id: &str,
        cutoff_day: &str,
    ) -> StoreResult<Vec<HeroHistoryRow>> {
        let connection = locked(&self.connection);
        let mut statement = connection.prepare_cached(
            "SELECT title_id, day FROM hero_history WHERE profile_id = ?1 AND day >= ?2",
        )?;
        let rows = statement.query_map(params![profile_id, cutoff_day], |row| {
            Ok(HeroHistoryRow {
                title_id: row.get(0)?,
                day: row.get(1)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Keeps where a play started from (`row` and `slot` when the app sent `from`).
    pub fn record_play_start(
        &self,
        play_id: &str,
        profile_id: &str,
        title_id: &str,
        row_id: Option<&str>,
        slot: Option<u32>,
        started_at: i64,
    ) -> StoreResult<()> {
        locked(&self.connection)
            .prepare_cached(
                "INSERT OR REPLACE INTO play_log (play_id, profile_id, title_id, row_id, slot, started_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?
            .execute(params![
                play_id,
                profile_id,
                title_id,
                row_id,
                slot.map(i64::from),
                started_at,
            ])?;
        Ok(())
    }

    /// Latest play start timestamp recorded via Couch for `profile_id`, if any.
    pub fn last_play_at(&self, profile_id: &str) -> StoreResult<Option<i64>> {
        let connection = locked(&self.connection);
        let mut statement = connection
            .prepare_cached("SELECT MAX(started_at) FROM play_log WHERE profile_id = ?1")?;
        let latest: Option<i64> = statement.query_row([profile_id], |row| row.get(0))?;
        Ok(latest)
    }

    /// Profiles with recorded Couch activity (shown rows, pick hero, plays, failed plays, or Live TV) since `since_ms`.
    pub fn active_profiles_since(&self, since_ms: i64) -> StoreResult<HashSet<String>> {
        let connection = locked(&self.connection);
        let mut statement = connection.prepare_cached(
            "SELECT DISTINCT profile_id FROM shown WHERE shown_at >= ?1
             UNION
             SELECT DISTINCT profile_id FROM hero_history WHERE shown_at >= ?1
             UNION
             SELECT DISTINCT profile_id FROM play_log WHERE started_at >= ?1
             UNION
             SELECT DISTINCT profile_id FROM failed_play WHERE last_failed_at >= ?1
             UNION
             SELECT DISTINCT profile_id FROM watched_channel WHERE last_at >= ?1",
        )?;
        let rows = statement.query_map([since_ms], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Notes that a play failed (no streams found or player gave up, while AIOStreams answered).
    pub fn record_failed_play(
        &self,
        profile_id: &str,
        title_id: &str,
        failed_at: i64,
    ) -> StoreResult<()> {
        locked(&self.connection)
            .prepare_cached(
                "INSERT INTO failed_play (profile_id, title_id, count, last_failed_at)
                 VALUES (?1, ?2, 1, ?3)
                 ON CONFLICT (profile_id, title_id)
                 DO UPDATE SET count = count + 1, last_failed_at = excluded.last_failed_at",
            )?
            .execute(params![profile_id, title_id, failed_at])?;
        Ok(())
    }

    /// Clears a title's failed-play record once playback actually succeeds.
    pub fn clear_failed_play(&self, profile_id: &str, title_id: &str) -> StoreResult<()> {
        locked(&self.connection)
            .prepare_cached("DELETE FROM failed_play WHERE profile_id = ?1 AND title_id = ?2")?
            .execute([profile_id, title_id])?;
        Ok(())
    }

    pub fn failed_plays(&self, profile_id: &str) -> StoreResult<Vec<FailedPlayRow>> {
        let connection = locked(&self.connection);
        let mut statement = connection.prepare_cached(
            "SELECT title_id, count, last_failed_at FROM failed_play WHERE profile_id = ?1",
        )?;
        let rows = statement.query_map([profile_id], |row| {
            let count: i64 = row.get(1)?;
            Ok(FailedPlayRow {
                title_id: row.get(0)?,
                count: u32::try_from(count).unwrap_or(0),
                last_failed_at: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Tracks when each saved title was first seen saved, dropping titles removed from the list.
    pub fn sync_saved_since(
        &self,
        profile_id: &str,
        current_ids: &[String],
        at_ms: i64,
    ) -> StoreResult<HashMap<String, i64>> {
        let mut connection = locked(&self.connection);
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing: HashMap<String, i64> = {
            let mut stmt = transaction.prepare_cached(
                "SELECT title_id, saved_at FROM saved_since WHERE profile_id = ?1",
            )?;
            let rows = stmt.query_map([profile_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<Result<_, _>>()?
        };
        let wanted: HashSet<&str> = current_ids.iter().map(String::as_str).collect();
        let mut out = HashMap::with_capacity(wanted.len());
        {
            let mut insert = transaction.prepare_cached(
                "INSERT OR IGNORE INTO saved_since (profile_id, title_id, saved_at) VALUES (?1, ?2, ?3)",
            )?;
            for id in current_ids {
                if let Some(&saved_at) = existing.get(id) {
                    out.insert(id.clone(), saved_at);
                } else {
                    insert.execute(params![profile_id, id, at_ms])?;
                    out.insert(id.clone(), at_ms);
                }
            }
        }
        {
            let mut delete = transaction.prepare_cached(
                "DELETE FROM saved_since WHERE profile_id = ?1 AND title_id = ?2",
            )?;
            for old_id in existing.keys() {
                if !wanted.contains(old_id.as_str()) {
                    delete.execute([profile_id, old_id])?;
                }
            }
        }
        transaction.commit()?;
        Ok(out)
    }

    pub fn saved_since(&self, profile_id: &str) -> StoreResult<HashMap<String, i64>> {
        let connection = locked(&self.connection);
        let mut statement = connection
            .prepare_cached("SELECT title_id, saved_at FROM saved_since WHERE profile_id = ?1")?;
        let rows = statement.query_map([profile_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Removes old impression, hero, play-start and failed-play logs beyond retention.
    pub fn prune_recommender_logs(
        &self,
        now: i64,
        retention_days: u32,
        failed_play_retention_days: u32,
    ) -> StoreResult<()> {
        let retention_ms = i64::from(retention_days.max(1)).saturating_mul(86_400_000);
        let cutoff = now.saturating_sub(retention_ms);
        // Keep `which_liked` shown history long enough for the 14-day streak + 90-day row cooldown.
        let asking_cutoff =
            now.saturating_sub(i64::from(retention_days.max(180)).saturating_mul(86_400_000));
        let failed_ms = i64::from(failed_play_retention_days.max(1)).saturating_mul(86_400_000);
        let failed_cutoff = now.saturating_sub(failed_ms);
        let mut connection = locked(&self.connection);
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute(
            "DELETE FROM shown WHERE (row_id != 'which_liked' AND shown_at < ?1)
                OR (row_id = 'which_liked' AND shown_at < ?2)",
            params![cutoff, asking_cutoff],
        )?;
        transaction.execute("DELETE FROM hero_history WHERE shown_at < ?1", [cutoff])?;
        transaction.execute("DELETE FROM play_log WHERE started_at < ?1", [cutoff])?;
        transaction.execute(
            "DELETE FROM failed_play WHERE last_failed_at < ?1",
            [failed_cutoff],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Marks or unmarks `title_id` as disliked for `profile_id` (capped at 5000 per profile, oldest evicted).
    /// Returns true when `is_on` is true or when an existing dislike was removed.
    pub fn set_disliked(
        &self,
        household: &str,
        profile_id: &str,
        title_id: &str,
        is_on: bool,
    ) -> StoreResult<bool> {
        if !is_on {
            let removed = locked(&self.connection)
                .prepare_cached("DELETE FROM disliked WHERE profile_id = ?1 AND title_id = ?2")?
                .execute([profile_id, title_id])?
                > 0;
            return Ok(removed);
        }
        let mut connection = locked(&self.connection);
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let last: i64 = transaction.query_row(
            "SELECT coalesce(max(disliked_at), 0) FROM disliked WHERE profile_id = ?1",
            [profile_id],
            |row| row.get(0),
        )?;
        let disliked_at = now_ms().max(last.saturating_add(1));
        transaction
            .prepare_cached(
                "INSERT OR REPLACE INTO disliked (household, profile_id, title_id, disliked_at)
                 VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![household, profile_id, title_id, disliked_at])?;
        let count: i64 = transaction.query_row(
            "SELECT count(*) FROM disliked WHERE profile_id = ?1",
            [profile_id],
            |row| row.get(0),
        )?;
        if count > DISLIKED_MAX {
            let excess = count - DISLIKED_MAX;
            transaction
                .prepare_cached(
                    "DELETE FROM disliked
                     WHERE profile_id = ?1
                       AND title_id IN (
                           SELECT title_id FROM disliked
                           WHERE profile_id = ?1
                           ORDER BY disliked_at ASC, title_id ASC
                           LIMIT ?2
                       )",
                )?
                .execute(params![profile_id, excess])?;
        }
        transaction.commit()?;
        Ok(true)
    }

    pub fn is_disliked(&self, profile_id: &str, title_id: &str) -> StoreResult<bool> {
        Ok(locked(&self.connection)
            .prepare_cached("SELECT 1 FROM disliked WHERE profile_id = ?1 AND title_id = ?2")?
            .exists([profile_id, title_id])?)
    }

    pub fn disliked(&self, profile_id: &str) -> StoreResult<HashMap<String, i64>> {
        let connection = locked(&self.connection);
        let mut statement = connection
            .prepare_cached("SELECT title_id, disliked_at FROM disliked WHERE profile_id = ?1")?;
        let rows = statement.query_map([profile_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Removes all dislikes of a profile that disappeared from AIOStreams.
    pub fn forget_disliked_for_profile(&self, profile_id: &str) -> StoreResult<()> {
        locked(&self.connection)
            .prepare_cached("DELETE FROM disliked WHERE profile_id = ?1")?
            .execute([profile_id])?;
        Ok(())
    }

    /// Removes all dislikes of households that are no longer configured.
    pub fn forget_other_disliked_households(&self, households: &[&str]) -> StoreResult<()> {
        let connection = locked(&self.connection);
        let held: Vec<String> = {
            let mut statement = connection.prepare("SELECT DISTINCT household FROM disliked")?;
            let rows = statement.query_map([], |row| row.get(0))?;
            rows.collect::<Result<_, _>>()?
        };
        for household in held
            .iter()
            .filter(|household| !households.contains(&household.as_str()))
        {
            connection.execute("DELETE FROM disliked WHERE household = ?1", [household])?;
        }
        Ok(())
    }

    /// Titles shown in a specific row (such as `which_liked`), across all retained days.
    pub fn shown_in_row(&self, profile_id: &str, row_id: &str) -> StoreResult<Vec<ShownRow>> {
        let connection = locked(&self.connection);
        let mut statement = connection.prepare_cached(
            "SELECT title_id, day FROM shown WHERE profile_id = ?1 AND row_id = ?2",
        )?;
        let rows = statement.query_map([profile_id, row_id], |row| {
            Ok(ShownRow {
                title_id: row.get(0)?,
                day: row.get(1)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Records that `profile_id` saw and liked `title_id` outside AIOStreams.
    pub fn set_seen_elsewhere(
        &self,
        household: &str,
        profile_id: &str,
        title_id: &str,
        seen_at: i64,
        episodes: Option<u32>,
    ) -> StoreResult<()> {
        locked(&self.connection)
            .prepare_cached(
                "INSERT OR REPLACE INTO seen_elsewhere (household, profile_id, title_id, seen_at, episodes)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?
            .execute(params![
                household,
                profile_id,
                title_id,
                seen_at,
                episodes.map(i64::from),
            ])?;
        Ok(())
    }

    /// Removes a `seen_elsewhere` mark. Returns true if an entry existed.
    pub fn remove_seen_elsewhere(&self, profile_id: &str, title_id: &str) -> StoreResult<bool> {
        let removed = locked(&self.connection)
            .prepare_cached("DELETE FROM seen_elsewhere WHERE profile_id = ?1 AND title_id = ?2")?
            .execute([profile_id, title_id])?
            > 0;
        Ok(removed)
    }

    pub fn is_seen_elsewhere(&self, profile_id: &str, title_id: &str) -> StoreResult<bool> {
        Ok(locked(&self.connection)
            .prepare_cached("SELECT 1 FROM seen_elsewhere WHERE profile_id = ?1 AND title_id = ?2")?
            .exists([profile_id, title_id])?)
    }

    pub fn seen_elsewhere(&self, profile_id: &str) -> StoreResult<Vec<SeenElsewhereRow>> {
        let connection = locked(&self.connection);
        let mut statement = connection.prepare_cached(
            "SELECT title_id, seen_at, episodes FROM seen_elsewhere
             WHERE profile_id = ?1 ORDER BY seen_at DESC, title_id ASC",
        )?;
        let rows = statement.query_map([profile_id], |row| {
            let eps: Option<i64> = row.get(2)?;
            Ok(SeenElsewhereRow {
                title_id: row.get(0)?,
                seen_at: row.get(1)?,
                episodes: eps.and_then(|count| u32::try_from(count).ok()),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn forget_seen_elsewhere_for_profile(&self, profile_id: &str) -> StoreResult<()> {
        locked(&self.connection)
            .prepare_cached("DELETE FROM seen_elsewhere WHERE profile_id = ?1")?
            .execute([profile_id])?;
        Ok(())
    }

    pub fn forget_other_seen_elsewhere_households(&self, households: &[&str]) -> StoreResult<()> {
        let connection = locked(&self.connection);
        let held: Vec<String> = {
            let mut statement =
                connection.prepare("SELECT DISTINCT household FROM seen_elsewhere")?;
            let rows = statement.query_map([], |row| row.get(0))?;
            rows.collect::<Result<_, _>>()?
        };
        for household in held
            .iter()
            .filter(|household| !households.contains(&household.as_str()))
        {
            connection.execute(
                "DELETE FROM seen_elsewhere WHERE household = ?1",
                [household],
            )?;
        }
        Ok(())
    }
}

fn read_device(row: &rusqlite::Row<'_>) -> rusqlite::Result<Device> {
    Ok(Device {
        id: row.get(0)?,
        household: row.get(1)?,
        name: row.get(2)?,
        made_at: row.get(3)?,
        seen_at: row.get(4)?,
    })
}

fn parse_image_key_device(key: &str) -> Option<&str> {
    if key.len() != DEVICE_ID_LENGTH + 64
        || !key
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return None;
    }
    key.split_at_checked(DEVICE_ID_LENGTH).map(|(id, _)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keep(dir: &tempfile::TempDir) -> Keep {
        Keep::open(&dir.path().join("keep.db")).unwrap()
    }

    #[test]
    fn codes_are_easy_to_read_and_forgiving_to_type() {
        let dir = tempfile::tempdir().unwrap();
        let keep = keep(&dir);
        let code = keep.new_code("home").unwrap();
        assert_eq!(code.len(), CODE_LENGTH);
        assert!(!code.contains(['0', 'O', '1', 'I', 'L']));
        let (start, end) = code.split_at(4);
        let typed = format!(" {} - {}", start.to_lowercase(), end);
        assert_eq!(
            keep.household_of_code(&typed).unwrap().as_deref(),
            Some("home")
        );
        for wrong in [
            "",
            "ABCDEFGH",
            code.strip_suffix(|_| true).unwrap(),
            &format!("{code}2"),
        ] {
            assert_eq!(keep.household_of_code(wrong).unwrap(), None);
        }
        let newer = keep.new_code("home").unwrap();
        assert_eq!(keep.household_of_code(&code).unwrap(), None);
        assert_eq!(
            keep.household_of_code(&newer).unwrap().as_deref(),
            Some("home")
        );
    }

    #[test]
    fn neither_code_nor_token_is_in_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let keep = keep(&dir);
        let code = keep.new_code("home").unwrap();
        let token = keep.add_device("home", "TV").unwrap().unwrap().token;
        for file in std::fs::read_dir(dir.path()).unwrap() {
            let bytes = std::fs::read(file.unwrap().path()).unwrap();
            for secret in [&code, &token] {
                assert!(
                    !bytes
                        .windows(secret.len())
                        .any(|part| part == secret.as_bytes())
                );
            }
        }
        assert_eq!(
            keep.device_of_token(&token).unwrap().unwrap().household,
            "home"
        );
    }

    #[test]
    fn a_removed_device_is_out_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let keep = keep(&dir);
        let token = keep
            .add_device("home", "\u{1b}[31mTV\u{202e}\n")
            .unwrap()
            .unwrap()
            .token;
        let device = keep.devices("home").unwrap().remove(0);
        assert_eq!(device.name, "31mTV");
        assert!(!keep.remove_device("other", &device.id).unwrap());
        assert!(keep.device_of_token(&token).unwrap().is_some());
        assert!(keep.remove_device("home", &device.id).unwrap());
        assert!(keep.device_of_token(&token).unwrap().is_none());
        assert!(keep.device_of_token("").unwrap().is_none());
    }

    #[test]
    fn a_key_for_pictures_goes_with_its_device() {
        let dir = tempfile::tempdir().unwrap();
        let keep = keep(&dir);
        let added = keep.add_device("home", "TV").unwrap().unwrap();
        assert!(keep.is_image_key(&added.image_key).unwrap());
        assert!(keep.device_of_token(&added.image_key).unwrap().is_none());
        let id = keep.devices("home").unwrap().remove(0).id;
        for wrong in [
            "",
            "é",
            &id,
            &format!("{id}{}", "0".repeat(64)),
            &format!("{}0", added.image_key),
            &added.token,
        ] {
            assert!(!keep.is_image_key(wrong).unwrap(), "{wrong}");
        }
        keep.remove_device("home", &id).unwrap();
        assert!(!keep.is_image_key(&added.image_key).unwrap());
    }

    #[test]
    fn a_household_has_a_most_of_devices() {
        let dir = tempfile::tempdir().unwrap();
        let keep = keep(&dir);
        for _ in 0..DEVICES_MAX {
            assert!(keep.add_device("home", "TV").unwrap().is_some());
        }
        assert!(keep.add_device("home", "TV").unwrap().is_none());
        assert!(keep.add_device("other", "TV").unwrap().is_some());
    }

    #[test]
    fn in_a_full_household_a_new_device_takes_the_place_of_one_unused_for_a_week() {
        let dir = tempfile::tempdir().unwrap();
        let keep = keep(&dir);
        let tokens: Vec<String> = (0..DEVICES_MAX)
            .map(|number| {
                let name = format!("tab {number}");
                let added = keep.add_device("home", &name).unwrap();
                added.unwrap().token
            })
            .collect();
        let unused_for = |name: &str, days: i64| {
            let changed = locked(&keep.connection)
                .execute(
                    "UPDATE device SET seen_at = ?1 WHERE name = ?2",
                    params![now_ms() - days * 86_400_000, name],
                )
                .unwrap();
            assert_eq!(changed, 1);
        };
        unused_for("tab 3", 6);
        assert!(keep.add_device("home", "TV").unwrap().is_none());

        unused_for("tab 5", 8);
        unused_for("tab 9", 30);
        assert!(keep.add_device("home", "TV").unwrap().is_some());
        let names: Vec<String> = keep
            .devices("home")
            .unwrap()
            .into_iter()
            .map(|device| device.name)
            .collect();
        assert_eq!(names.len(), DEVICES_MAX as usize);
        assert!(!names.contains(&"tab 9".to_owned()));
        assert!(keep.device_of_token(&tokens[9]).unwrap().is_none());

        // Somebody comes back to the next one in line, so nobody has to go for another device.
        assert!(keep.device_of_token(&tokens[5]).unwrap().is_some());
        assert!(keep.add_device("home", "phone").unwrap().is_none());
        assert!(keep.device_of_token(&tokens[3]).unwrap().is_some());
    }

    #[test]
    fn opens_a_database_of_the_previous_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keep.db");
        let token = "a".repeat(64);
        {
            let connection = connect(&path).unwrap();
            connection.execute_batch(STEPS[0]).unwrap();
            connection.pragma_update(None, "user_version", 1).unwrap();
            connection
                .execute("INSERT INTO salt VALUES (1, ?1)", [[7_u8; 16].as_slice()])
                .unwrap();
            let recent = now_ms();
            connection
                .execute(
                    "INSERT INTO device VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                    params!["12345678", "home", "Living TV", plain_hash(&token), recent],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO settings VALUES (?1, ?2)",
                    [
                        "home",
                        r#"{"language":"nl","trailers":false,"ask_after":2,"audio":"nl","subtitles":"off"}"#,
                    ],
                )
                .unwrap();
            connection
                .execute("INSERT INTO password VALUES (?1, ?2)", ["home", "pw"])
                .unwrap();
            connection
                .execute(
                    "INSERT INTO session VALUES (?1, ?2, ?3)",
                    params![plain_hash("u-1"), "home", "tok-1"],
                )
                .unwrap();
        }
        let keep = Keep::open(&path).unwrap();
        let version: u32 = locked(&keep.connection)
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, u32::try_from(STEPS.len()).unwrap());
        assert_eq!(
            keep.device_of_token(&token).unwrap().unwrap().name,
            "Living TV"
        );
        assert_eq!(keep.password("home").unwrap().unwrap().expose(), "pw");
        assert_eq!(keep.session("u-1").unwrap().unwrap().expose(), "tok-1");
        let settings = crate::settings::Settings::of(&keep, "home", "en").unwrap();
        assert_eq!(settings.language, "nl");
        assert_eq!(settings.audio, ["nl"]);
        assert!(!settings.subtitles_on);
        assert_eq!(settings.subtitles, ["nl", "en"]);
        assert!(settings.face.is_none());

        keep.save_title_choice("home", "series-1", &serde_json::json!({"audio": "en"}))
            .unwrap();
        let kept: serde_json::Value = keep.title_choice("home", "series-1").unwrap().unwrap();
        assert_eq!(kept["audio"], "en");

        keep.reject_file("home", "movie-1", "key-a").unwrap();
        assert!(
            keep.rejected_files("home", "movie-1")
                .unwrap()
                .contains_key("key-a")
        );
        keep.take_back_refusal("home", "movie-2", "key-a").unwrap();
        assert_eq!(keep.rejected_files("home", "movie-1").unwrap().len(), 1);
        keep.take_back_refusal("home", "movie-1", "key-a").unwrap();
        assert!(keep.rejected_files("home", "movie-1").unwrap().is_empty());

        keep.dismiss_continue("home", "series-1", 500).unwrap();
        assert_eq!(
            keep.dismissed_continue("home")
                .unwrap()
                .get("series-1")
                .copied(),
            Some(500)
        );
        keep.undismiss_continue("home", "series-1").unwrap();
        assert!(keep.dismissed_continue("home").unwrap().is_empty());

        keep.save_channel("home", "ch-0123456789abcdef").unwrap();
        assert_eq!(
            keep.saved_channels("home").unwrap(),
            ["ch-0123456789abcdef"]
        );
        keep.unsave_channel("home", "ch-0123456789abcdef").unwrap();
        assert!(keep.saved_channels("home").unwrap().is_empty());

        keep.record_channel_watch("home", "ch-0123456789abcdef")
            .unwrap();
        keep.record_channel_watch("home", "ch-0123456789abcdef")
            .unwrap();
        keep.record_channel_watch("home", "ch-fedcba9876543210")
            .unwrap();
        assert_eq!(
            keep.most_watched_channels("home", 10).unwrap(),
            ["ch-0123456789abcdef", "ch-fedcba9876543210"]
        );
    }

    #[test]
    fn devices_expire_after_180_days_of_inactivity() {
        let dir = tempfile::tempdir().unwrap();
        let keep = keep(&dir);
        let added = keep.add_device("home", "Hotel TV").unwrap().unwrap();
        let id = keep.devices("home").unwrap().remove(0).id;
        assert!(keep.device_of_token(&added.token).unwrap().is_some());
        assert!(keep.is_image_key(&added.image_key).unwrap());

        // 179 days ago: still valid.
        let still_ok = now_ms() - 179 * 86_400_000;
        locked(&keep.connection)
            .execute(
                "UPDATE device SET seen_at = ?2 WHERE id = ?1",
                params![&id, still_ok],
            )
            .unwrap();
        assert!(keep.is_image_key(&added.image_key).unwrap());

        // 181 days ago: expired on both token and image key, and removed from keep.db.
        let expired = now_ms() - 181 * 86_400_000;
        locked(&keep.connection)
            .execute(
                "UPDATE device SET seen_at = ?2 WHERE id = ?1",
                params![&id, expired],
            )
            .unwrap();
        assert!(keep.device_of_token(&added.token).unwrap().is_none());
        assert!(!keep.is_image_key(&added.image_key).unwrap());
        assert!(keep.devices("home").unwrap().is_empty());
    }

    #[test]
    fn title_choices_cap_at_500_per_profile_and_evict_oldest() {
        let dir = tempfile::tempdir().unwrap();
        let keep = keep(&dir);
        for idx in 1..=505 {
            keep.save_title_choice(
                "home",
                &format!("movie-{idx}"),
                &serde_json::json!({"audio": "en"}),
            )
            .unwrap();
        }
        // Oldest 5 (movie-1..=5) are evicted; newest 500 (movie-6..=505) stay.
        for gone in 1..=5 {
            assert!(
                keep.title_choice::<serde_json::Value>("home", &format!("movie-{gone}"))
                    .unwrap()
                    .is_none(),
                "movie-{gone}"
            );
        }
        for kept in [6, 250, 505] {
            assert!(
                keep.title_choice::<serde_json::Value>("home", &format!("movie-{kept}"))
                    .unwrap()
                    .is_some(),
                "movie-{kept}"
            );
        }
    }

    #[test]
    fn code_format_and_known_device_index_track_connect_disconnect_and_admin_remove() {
        for good in ["23456789", "k7rm-4wq9", " K7RM 4WQ9 ", "a-b-c-d-e-f-g-h"] {
            assert!(is_valid_code(good), "{good}");
        }
        for bad in [
            "",
            "2345678",
            "23456789A",
            "WRNGCODE",
            "ABCD01IL",
            "ABCD\tEFGH",
            &"A".repeat(65),
        ] {
            assert!(!is_valid_code(bad), "{bad}");
        }

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keep.db");
        let keep = Keep::open(&path).unwrap();
        let added = keep.add_device("home", "TV").unwrap().unwrap();
        let id = keep.devices("home").unwrap().remove(0).id;
        assert!(keep.knows_token(&added.token));
        assert!(keep.knows_image_key(&added.image_key));
        assert!(!keep.knows_token(&"a".repeat(64)));
        assert!(!keep.knows_image_key(&format!("{id}{}", "0".repeat(64))));

        // Reopening fills the in-memory set from SQLite.
        let reopened = Keep::open(&path).unwrap();
        assert!(reopened.knows_token(&added.token));
        assert!(reopened.knows_image_key(&added.image_key));

        // Removing via another process (admin tool) stops immediately on DB check and prunes memory.
        assert!(keep.remove_device("home", &id).unwrap());
        assert!(!keep.knows_token(&added.token));
        assert!(!keep.knows_image_key(&added.image_key));
        assert!(reopened.device_of_token(&added.token).unwrap().is_none());
        assert!(!reopened.knows_token(&added.token));
        assert!(!reopened.knows_image_key(&added.image_key));
    }

    #[test]
    fn upgrades_v3_keep_database_without_losing_data_and_adds_disliked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keep.db");
        let token = "b".repeat(64);
        {
            let connection = connect(&path).unwrap();
            for step in &STEPS[..3] {
                connection.execute_batch(step).unwrap();
            }
            connection.pragma_update(None, "user_version", 3).unwrap();
            connection
                .execute("INSERT INTO salt VALUES (1, ?1)", [[9_u8; 16].as_slice()])
                .unwrap();
            let recent = now_ms();
            connection
                .execute(
                    "INSERT INTO device VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                    params!["87654321", "home", "Den TV", plain_hash(&token), recent],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO failed_play VALUES ('home', 'movie-99', 2, ?1)",
                    [recent],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO saved_since VALUES ('home', 'movie-10', ?1)",
                    [recent],
                )
                .unwrap();
        }
        let keep = Keep::open(&path).unwrap();
        let version: u32 = locked(&keep.connection)
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, u32::try_from(STEPS.len()).unwrap());
        assert_eq!(
            keep.device_of_token(&token).unwrap().unwrap().name,
            "Den TV"
        );
        assert_eq!(keep.failed_plays("home").unwrap().len(), 1);
        assert!(keep.saved_since("home").unwrap().contains_key("movie-10"));

        assert!(
            keep.set_disliked("home", "home", "movie-603", true)
                .unwrap()
        );
        assert!(keep.is_disliked("home", "movie-603").unwrap());
        assert!(
            keep.set_disliked("home", "home", "movie-603", false)
                .unwrap()
        );
        assert!(!keep.is_disliked("home", "movie-603").unwrap());
    }

    #[test]
    fn disliked_caps_at_5000_evicts_oldest_and_forgets_profile_or_household() {
        let dir = tempfile::tempdir().unwrap();
        let keep = keep(&dir);
        for idx in 1..=5005_u64 {
            keep.set_disliked("home", "p1", &format!("movie-{idx}"), true)
                .unwrap();
        }
        let map = keep.disliked("p1").unwrap();
        assert_eq!(map.len(), 5000);
        for gone in 1..=5 {
            assert!(!map.contains_key(&format!("movie-{gone}")), "movie-{gone}");
        }
        for kept in [6, 2500, 5005] {
            assert!(map.contains_key(&format!("movie-{kept}")), "movie-{kept}");
        }

        keep.set_disliked("home", "p2", "movie-10", true).unwrap();
        keep.set_disliked("other", "p3", "movie-20", true).unwrap();

        keep.forget_disliked_for_profile("p1").unwrap();
        assert!(keep.disliked("p1").unwrap().is_empty());
        assert!(keep.is_disliked("p2", "movie-10").unwrap());

        keep.forget_other_disliked_households(&["home"]).unwrap();
        assert!(keep.is_disliked("p2", "movie-10").unwrap());
        assert!(!keep.is_disliked("p3", "movie-20").unwrap());
    }

    #[test]
    fn r97_prune_recommender_logs_uses_failed_play_retention_days_and_last_play_at() {
        let dir = tempfile::tempdir().unwrap();
        let keep = keep(&dir);
        let now = 2_000_000_000_000_i64;
        let day = 86_400_000_i64;
        keep.record_failed_play("p1", "movie-1", now - 200 * day)
            .unwrap();
        keep.record_failed_play("p1", "movie-2", now - 50 * day)
            .unwrap();
        keep.record_play_start("play-1", "p1", "movie-3", None, None, now - 10 * day)
            .unwrap();
        assert_eq!(keep.last_play_at("p1").unwrap(), Some(now - 10 * day));

        // With failed_play_retention_days = 100, the 200-day failed play is pruned while 50-day stays.
        keep.prune_recommender_logs(now, 90, 100).unwrap();
        let failed = keep.failed_plays("p1").unwrap();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].title_id, "movie-2");
    }

    #[test]
    fn upgrades_v4_keep_database_without_losing_data_and_adds_seen_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keep.db");
        let token = "c".repeat(64);
        let recent = now_ms();
        {
            let connection = connect(&path).unwrap();
            for step in &STEPS[..4] {
                connection.execute_batch(step).unwrap();
            }
            connection.pragma_update(None, "user_version", 4).unwrap();
            connection
                .execute("INSERT INTO salt VALUES (1, ?1)", [[7_u8; 16].as_slice()])
                .unwrap();
            connection
                .execute(
                    "INSERT INTO device VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                    params!["12345678", "home", "Living TV", plain_hash(&token), recent],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO disliked VALUES ('home', 'p1', 'movie-55', ?1)",
                    [recent],
                )
                .unwrap();
        }
        let keep = Keep::open(&path).unwrap();
        let version: u32 = locked(&keep.connection)
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 5);
        assert_eq!(
            keep.device_of_token(&token).unwrap().unwrap().name,
            "Living TV"
        );
        assert!(keep.is_disliked("p1", "movie-55").unwrap());

        keep.set_seen_elsewhere("home", "p1", "movie-10", recent, None)
            .unwrap();
        keep.set_seen_elsewhere("home", "p1", "series-20", recent + 1, Some(6))
            .unwrap();
        assert!(keep.is_seen_elsewhere("p1", "movie-10").unwrap());
        let rows = keep.seen_elsewhere("p1").unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].title_id, "series-20");
        assert_eq!(rows[0].episodes, Some(6));
        assert_eq!(rows[1].title_id, "movie-10");
        assert_eq!(rows[1].episodes, None);

        assert!(keep.remove_seen_elsewhere("p1", "movie-10").unwrap());
        assert!(!keep.remove_seen_elsewhere("p1", "movie-10").unwrap());
        assert!(!keep.is_seen_elsewhere("p1", "movie-10").unwrap());

        keep.record_shown(
            "p1",
            "2026-06-01",
            "visit-1",
            &[ShownEntry {
                row: "which_liked",
                at: 0,
                title_id: "movie-99",
            }],
            recent,
        )
        .unwrap();
        assert_eq!(
            keep.shown_in_row("p1", "which_liked").unwrap(),
            [ShownRow {
                title_id: "movie-99".to_owned(),
                day: "2026-06-01".to_owned(),
            }]
        );
    }
}
