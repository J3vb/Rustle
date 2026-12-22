//! Turning an old, unencrypted database into an encrypted one, once.
//!
//! Steps, each safe to cut off (the next start picks up where it stopped):
//! 1. copy everything into `rustle.db.encrypting` with SQLCipher's export;
//! 2. check that copy opens with the key;
//! 3. move the old file aside as `rustle.db.wiping`;
//! 4. move the copy to `rustle.db`;
//! 5. overwrite the old file with zeros and delete it.
//!
//! Overwriting removes the old text from the file itself. On an SSD the drive can
//! still hold old copies of those blocks until it reuses them; only full-disk
//! encryption (BitLocker / Device encryption) covers that.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use tracing::{info, instrument, warn};

use crate::vault::DbKey;
use crate::{Result, StoreError};

const PLAIN_HEADER: &[u8; 16] = b"SQLite format 3\0";

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

fn encrypting(path: &Path) -> PathBuf {
    with_suffix(path, ".encrypting")
}

fn wiping(path: &Path) -> PathBuf {
    with_suffix(path, ".wiping")
}

/// True when the file is an ordinary, readable SQLite database.
pub fn is_plain_database(path: &Path) -> bool {
    let mut head = [0u8; 16];
    fs::File::open(path).and_then(|mut f| f.read_exact(&mut head)).is_ok() && &head == PLAIN_HEADER
}

/// True when `path` is an existing non-empty database file that is not plaintext SQLite.
pub fn is_encrypted_database(path: &Path) -> bool {
    path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) && !is_plain_database(path)
}

/// Outcome of testing whether a candidate key opens an encrypted SQLCipher database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyProbe {
    /// The key cryptographically opened the database.
    Opens,
    /// The file is not an encrypted database or SQLCipher rejected the key (`NotADatabase`).
    WrongKey,
    /// The database could not be probed cleanly right now (busy, locked, or IO error).
    Unavailable(String),
}

/// Check whether `key` cryptographically opens an existing encrypted SQLCipher database,
/// distinguishing a wrong key from transient busy/WAL-recovery/IO errors.
pub fn probe_key(path: &Path, key: &DbKey) -> KeyProbe {
    if !is_encrypted_database(path) {
        return KeyProbe::WrongKey;
    }
    // Open read-write (without CREATE) first so SQLite can recover an uncheckpointed -wal
    // file; fall back to read-only only if the file itself is read-only.
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
        .or_else(|_| Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY));
    let conn = match conn {
        Ok(c) => c,
        Err(e) => return KeyProbe::Unavailable(e.to_string()),
    };
    let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
    let sql = zeroize::Zeroizing::new(format!("PRAGMA key = {};", key.sql_literal().as_str()));
    if let Err(e) = conn.execute_batch(&sql) {
        return KeyProbe::Unavailable(e.to_string());
    }
    match conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0)) {
        Ok(_) => KeyProbe::Opens,
        Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == rusqlite::ErrorCode::NotADatabase => KeyProbe::WrongKey,
        Err(e) => KeyProbe::Unavailable(e.to_string()),
    }
}

/// Convenience wrapper returning true only when [`probe_key`] confirms the key opens `path`.
pub fn key_opens(path: &Path, key: &DbKey) -> bool {
    matches!(probe_key(path, key), KeyProbe::Opens)
}

impl StoreError {
    /// True when the error is a transient SQLite busy/locked contention failure.
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            StoreError::Sqlite(rusqlite::Error::SqliteFailure(e, _))
                if matches!(e.code, rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
        )
    }
}

/// Overwrite a file with zeros, flush it to disk, then delete it. A missing file is fine.
pub fn wipe_file(path: &Path) -> std::io::Result<()> {
    let len = match fs::metadata(path) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    {
        let mut f = OpenOptions::new().write(true).open(path)?;
        let zeros = vec![0u8; len.min(1024 * 1024) as usize];
        let mut left = len;
        while left > 0 {
            let n = left.min(zeros.len() as u64) as usize;
            f.write_all(&zeros[..n])?;
            left -= n as u64;
        }
        f.sync_all()?;
    }
    fs::remove_file(path)
}

fn wipe_with_journals(path: &Path) -> std::io::Result<()> {
    for p in [with_suffix(path, "-wal"), with_suffix(path, "-shm"), with_suffix(path, "-journal"), path.to_path_buf()] {
        wipe_file(&p)?;
    }
    Ok(())
}

fn any_with_journals_exists(path: &Path) -> bool {
    path.exists()
        || with_suffix(path, "-wal").exists()
        || with_suffix(path, "-shm").exists()
        || with_suffix(path, "-journal").exists()
}

fn io(e: std::io::Error) -> StoreError {
    StoreError::Io(e.to_string())
}

/// Finish an encryption that was cut off, or start one for an unencrypted database.
/// Does nothing for a database that is already encrypted (the usual case).
#[instrument(skip_all, fields(path = %path.display()))]
pub fn prepare(path: &Path, key: &DbKey) -> Result<()> {
    let enc = encrypting(path);
    let old = wiping(path);

    // The old plain file is only wiped once the encrypted copy is known to open with this
    // key. A key that was lost meanwhile (and made again) must not cost the only readable copy:
    // then the plain file comes back and is encrypted again with the new key. A copy that
    // only cannot be opened right now (busy, an IO error) says nothing about the key, and an
    // old file that is half wiped already is no copy to go back to: then nothing is touched.
    // Cut off after step 4: wipe the old file and any stray journals left beside it.
    if any_with_journals_exists(&old) && path.exists() && !enc.exists() {
        let probe = if old.exists() { probe_key(path, key) } else { KeyProbe::Opens };
        match probe {
            KeyProbe::Opens => {
                info!("finishing the wipe of the old unencrypted database");
                wipe_with_journals(&old).map_err(io)?;
            }
            KeyProbe::WrongKey if is_plain_database(&old) => {
                warn!("the encrypted database does not open with this key; going back to the old file");
                fs::rename(path, &enc).map_err(io)?;
                fs::rename(&old, path).map_err(io)?;
            }
            KeyProbe::WrongKey => warn!("the database does not open with this key; both files are kept"),
            KeyProbe::Unavailable(why) => warn!(%why, "cannot check the database now; both files are kept"),
        }
    }
    // Cut off between steps 3 and 4.
    if !path.exists() && enc.exists() && old.exists() {
        match probe_key(&enc, key) {
            KeyProbe::Opens => {
                info!("finishing the move of the encrypted copy");
                fs::rename(&enc, path).map_err(io)?;
                wipe_with_journals(&old).map_err(io)?;
            }
            KeyProbe::WrongKey if is_plain_database(&old) => {
                warn!("the encrypted copy does not open with this key; going back to the old file");
                fs::rename(&old, path).map_err(io)?;
            }
            // Going on would wipe the copy below, or make an empty database beside it.
            KeyProbe::WrongKey => return Err(StoreError::WrongKey),
            KeyProbe::Unavailable(why) => return Err(StoreError::Io(why)),
        }
    }
    // Cut off before step 3: the copy may be half done, start it again.
    if any_with_journals_exists(&enc) {
        wipe_with_journals(&enc).map_err(io)?;
    }
    if is_plain_database(path) {
        encrypt_plain(path, key)?;
    }
    Ok(())
}

fn encrypt_plain(path: &Path, key: &DbKey) -> Result<()> {
    let started = std::time::Instant::now();
    let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    info!(bytes = size, "encrypting the existing database");
    let enc = encrypting(path);
    {
        let plain = Connection::open(path)?;
        plain.busy_timeout(std::time::Duration::from_secs(5))?;
        // Every write must be in the main file before it is copied and its journal goes.
        let busy: i64 = plain.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
        let mode: String = plain.query_row("PRAGMA journal_mode = DELETE", [], |r| r.get(0))?;
        if busy != 0 || !mode.eq_ignore_ascii_case("delete") {
            return Err(StoreError::Io("the old database is in use; it is encrypted on the next start".into()));
        }
        let version: u32 = plain.pragma_query_value(None, "user_version", |r| r.get(0))?;
        let target =
            enc.to_str().ok_or_else(|| StoreError::Io("database path is not valid UTF-8".into()))?.replace('\'', "''");
        let attach = zeroize::Zeroizing::new(format!(
            "ATTACH DATABASE '{target}' AS encrypted KEY {};",
            key.sql_literal().as_str()
        ));
        plain.execute_batch(&attach)?;
        plain.query_row("SELECT sqlcipher_export('encrypted')", [], |_| Ok(()))?;
        plain.execute_batch(&format!("PRAGMA encrypted.user_version = {version}; DETACH DATABASE encrypted;"))?;
    }
    // Step 2: the copy must open with the key and hold the same tables.
    {
        let check = crate::Store::open_raw(&enc, key)?;
        let tables: i64 = check.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))?;
        let integrity: String = check.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
        if integrity != "ok" || tables == 0 {
            warn!(%integrity, tables, "encrypted copy failed its check; keeping the old file");
            drop(check);
            let _ = wipe_with_journals(&enc);
            return Err(StoreError::Io(format!("encrypted copy failed its check: {integrity}")));
        }
    }
    fs::OpenOptions::new().write(true).open(&enc).and_then(|f| f.sync_all()).map_err(io)?;
    let old = wiping(path);
    // The old journals are gone (journal_mode DELETE checkpointed and removed the WAL),
    // but make sure no stray -wal is left that SQLite would pair with the new file.
    for j in ["-wal", "-shm"] {
        let p = with_suffix(path, j);
        if p.exists() {
            fs::rename(&p, with_suffix(&old, j)).map_err(io)?;
        }
    }
    fs::rename(path, &old).map_err(io)?;
    fs::rename(&enc, path).map_err(io)?;
    wipe_with_journals(&old).map_err(io)?;
    info!(ms = started.elapsed().as_millis() as u64, "database encrypted; old file overwritten and deleted");
    Ok(())
}
