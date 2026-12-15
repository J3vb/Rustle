//! Local SQLite cache of accounts, folders and message headers.
//!
//! The engine writes, the UI reads. Each side opens its own [`Store`]; SQLite in
//! WAL mode lets readers and one writer work at the same time.

mod calendars;
mod contacts;
mod drafts;
pub mod encrypt;
mod invites;
mod migrations;
mod outbox;
pub mod paths;
mod reminders;
mod search;
mod templates;
mod threads;
pub mod vault;

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension, params};
use rustle_domain::{
    Account, AccountConfig, AccountId, Address, AuthKind, Flags, Folder, FolderId, FolderRole, MessageHeaders,
    MessageId, MessageLocation, MessageSummary, Provider, Security, ServerConfig,
};
use tracing::{debug, info, instrument};

pub use calendars::DavEndpoint;
pub use contacts::Person;
pub use invites::InviteAnswer;
pub use migrations::MIGRATIONS;
pub use outbox::INTERRUPTED as OUTBOX_INTERRUPTED;
pub use search::{SearchQuery, search_query};
pub use templates::{TEMPLATE_BODY_MAX, TEMPLATE_NAME_MAX, Template};
pub use vault::{DbKey, KeySlot, Lock, MemorySlot, Vault, VaultError};

// SQLCipher calls AWS-LC for its AES through this crate (see .cargo/config.toml).
use aws_lc_sqlcipher as _;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("corrupt value in column {column}: {value}")]
    Corrupt { column: &'static str, value: String },
    #[error("not found: {0}")]
    NotFound(String),
    /// The file is not a database this key opens: another key, or not a database at all.
    #[error("the database cannot be opened with this key")]
    WrongKey,
    #[error("file error: {0}")]
    Io(String),
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// Where a folder's sync left off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FolderSyncState {
    pub uid_validity: Option<u32>,
    pub highest_uid: Option<u32>,
}

#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

impl Store {
    /// Open (or create) the encrypted database. An old unencrypted one is
    /// encrypted first, and its plain file overwritten and deleted.
    #[instrument(skip_all, fields(path = %path.as_ref().display()))]
    pub fn open(path: impl AsRef<Path>, key: &DbKey) -> Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        encrypt::prepare(path, key)?;
        let conn = Self::open_raw(path, key)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // With WAL this is still safe from corruption, and saves a disk flush per write.
        // A power cut can lose the last moments of writes: fine for what the next sync
        // fetches again. Mail only kept here (outbox, drafts) is written with `durable`.
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        Self::init(conn)
    }

    /// A connection with the key set and checked, nothing else.
    pub(crate) fn open_raw(path: &Path, key: &DbKey) -> Result<Connection> {
        let conn = Connection::open(path)?;
        conn.execute_batch(&format!("PRAGMA key = {};", key.sql_literal().as_str()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        match conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0)) {
            Ok(_) => Ok(conn),
            Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == rusqlite::ErrorCode::NotADatabase => {
                tracing::warn!("database refused the key");
                Err(StoreError::WrongKey)
            }
            Err(e) => Err(e.into()),
        }
    }

    /// True when the open database is encrypted (SQLCipher reports a cipher).
    pub fn is_encrypted(&self) -> Result<bool> {
        let conn = self.conn();
        let mut stmt = conn.prepare("PRAGMA cipher_status")?;
        let status: Option<String> = stmt.query_row([], |r| r.get(0)).optional()?;
        Ok(status.as_deref() == Some("1"))
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        migrate(&mut conn)?;
        Ok(Self { conn: Arc::new(Mutex::new(conn)) })
    }

    /// True when both handles use the same database connection (clones do).
    /// The window and the engine must not: one long write would freeze the other.
    pub fn same_connection(&self, other: &Store) -> bool {
        Arc::ptr_eq(&self.conn, &other.conn)
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Run `f` with writes flushed to disk at once (`synchronous=FULL`), for data that
    /// only exists here and that no sync can bring back. The normal mode returns after.
    pub(crate) fn durable<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let conn = self.conn();
        let before: i64 = conn.pragma_query_value(None, "synchronous", |r| r.get(0))?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        let result = f(&conn);
        conn.pragma_update(None, "synchronous", before)?;
        result
    }

    pub fn schema_version(&self) -> Result<u32> {
        Ok(self.conn().pragma_query_value(None, "user_version", |r| r.get(0))?)
    }

    // ---- accounts ----

    #[instrument(skip_all, fields(email = %cfg.email))]
    pub fn insert_account(&self, cfg: &AccountConfig) -> Result<AccountId> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO accounts (display_name, email, provider, username, auth,
                imap_host, imap_port, imap_security, smtp_host, smtp_port, smtp_security)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                cfg.display_name,
                cfg.email,
                cfg.provider.as_str(),
                cfg.username,
                cfg.auth.as_str(),
                cfg.imap.host,
                cfg.imap.port,
                cfg.imap.security.as_str(),
                cfg.smtp.host,
                cfg.smtp.port,
                cfg.smtp.security.as_str(),
            ],
        )?;
        let id = AccountId(conn.last_insert_rowid());
        info!(%id, "account added");
        Ok(id)
    }

    pub fn list_accounts(&self) -> Result<Vec<Account>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, display_name, email, provider, username, auth,
                imap_host, imap_port, imap_security, smtp_host, smtp_port, smtp_security
             FROM accounts ORDER BY id",
        )?;
        let rows = stmt.query_map([], read_account_row)?;
        rows.map(|r| r.map_err(StoreError::from).and_then(|r| r)).collect()
    }

    pub fn get_account(&self, id: AccountId) -> Result<Account> {
        self.list_accounts()?.into_iter().find(|a| a.id == id).ok_or_else(|| StoreError::NotFound(id.to_string()))
    }

    /// The text put under new messages from this account. Empty means none.
    pub fn signature(&self, id: AccountId) -> Result<String> {
        Ok(self
            .conn()
            .query_row("SELECT signature FROM accounts WHERE id = ?1", [id.0], |r| r.get(0))
            .optional()?
            .unwrap_or_default())
    }

    pub fn set_signature(&self, id: AccountId, text: &str) -> Result<()> {
        let n = self.conn().execute("UPDATE accounts SET signature = ?2 WHERE id = ?1", params![id.0, text.trim()])?;
        if n == 0 {
            return Err(StoreError::NotFound(id.to_string()));
        }
        info!(chars = text.trim().chars().count(), "signature saved");
        Ok(())
    }

    /// The name put in front of the address in mail from this account.
    pub fn set_display_name(&self, id: AccountId, name: &str) -> Result<()> {
        let n =
            self.conn().execute("UPDATE accounts SET display_name = ?2 WHERE id = ?1", params![id.0, name.trim()])?;
        if n == 0 {
            return Err(StoreError::NotFound(id.to_string()));
        }
        info!("account name changed");
        Ok(())
    }

    /// Move an account to other servers. The engine calls this only after a sign-in there worked.
    pub fn set_servers(&self, id: AccountId, imap: &ServerConfig, smtp: &ServerConfig) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE accounts SET imap_host = ?2, imap_port = ?3, imap_security = ?4,
                                 smtp_host = ?5, smtp_port = ?6, smtp_security = ?7 WHERE id = ?1",
            params![id.0, imap.host, imap.port, imap.security.as_str(), smtp.host, smtp.port, smtp.security.as_str()],
        )?;
        if n == 0 {
            return Err(StoreError::NotFound(id.to_string()));
        }
        Ok(())
    }

    /// Other addresses this account can send as.
    pub fn aliases(&self, id: AccountId) -> Result<Vec<Address>> {
        let json: Option<String> =
            self.conn().query_row("SELECT aliases FROM accounts WHERE id = ?1", [id.0], |r| r.get(0)).optional()?;
        let json = json.unwrap_or_default();
        if json.is_empty() {
            return Ok(Vec::new());
        }
        serde_json::from_str(&json).map_err(|_| StoreError::Corrupt { column: "aliases", value: String::new() })
    }

    pub fn set_aliases(&self, id: AccountId, aliases: &[Address]) -> Result<()> {
        let json = serde_json::to_string(aliases)
            .map_err(|e| StoreError::Corrupt { column: "aliases", value: e.to_string() })?;
        let n = self.conn().execute("UPDATE accounts SET aliases = ?2 WHERE id = ?1", params![id.0, json])?;
        if n == 0 {
            return Err(StoreError::NotFound(id.to_string()));
        }
        info!(count = aliases.len(), "send-as addresses saved");
        Ok(())
    }

    #[instrument(skip(self))]
    pub fn delete_account(&self, id: AccountId) -> Result<()> {
        let n = self.conn().execute("DELETE FROM accounts WHERE id = ?1", [id.0])?;
        if n == 0 {
            return Err(StoreError::NotFound(id.to_string()));
        }
        info!("account deleted");
        Ok(())
    }

    // ---- folders ----

    /// Insert the folder or update its delimiter/role. Returns its id.
    pub fn upsert_folder(
        &self,
        account: AccountId,
        path: &str,
        delimiter: Option<&str>,
        role: Option<FolderRole>,
    ) -> Result<FolderId> {
        let conn = self.conn();
        let id = conn.query_row(
            "INSERT INTO folders (account_id, path, delimiter, role) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (account_id, path) DO UPDATE SET delimiter = excluded.delimiter, role = excluded.role
             RETURNING id",
            params![account.0, path, delimiter, role.map(|r| r.as_str())],
            |r| r.get(0),
        )?;
        Ok(FolderId(id))
    }

    pub fn set_folder_selectable(&self, account: AccountId, path: &str, selectable: bool) -> Result<()> {
        self.conn().execute(
            "UPDATE folders SET selectable = ?3 WHERE account_id = ?1 AND path = ?2",
            params![account.0, path, selectable],
        )?;
        Ok(())
    }

    /// A folder got another path on the server. Its subfolders move along, and the
    /// mail stored for all of them stays.
    pub fn rename_folder(&self, account: AccountId, from: &str, to: &str, delimiter: &str) -> Result<usize> {
        let n = self.conn().execute(
            "UPDATE folders SET path = ?3 || substr(path, length(?2) + 1)
             WHERE account_id = ?1
               AND (path = ?2 OR (?4 <> '' AND substr(path, 1, length(?2) + length(?4)) = ?2 || ?4))",
            params![account.0, from, to, delimiter],
        )?;
        debug!(folders = n, "folder renamed locally");
        Ok(n)
    }

    /// Forget a folder and the mail stored for it.
    pub fn remove_folder(&self, folder: FolderId) -> Result<()> {
        self.conn().execute("DELETE FROM folders WHERE id = ?1", [folder.0])?;
        Ok(())
    }

    /// Delete local folders that no longer exist on the server.
    pub fn remove_folders_except(&self, account: AccountId, keep: &[&str]) -> Result<usize> {
        let existing = self.list_folders(account)?;
        let conn = self.conn();
        let mut removed = 0;
        for f in existing.iter().filter(|f| !keep.contains(&f.path.as_str())) {
            conn.execute("DELETE FROM folders WHERE id = ?1", [f.id.0])?;
            debug!(path = %f.path, "folder removed locally (gone on server)");
            removed += 1;
        }
        Ok(removed)
    }

    /// Folders for one account, Inbox first, with unread/total counts.
    pub fn list_folders(&self, account: AccountId) -> Result<Vec<Folder>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(LIST_FOLDERS_SQL)?;
        let rows = stmt.query_map([account.0], |r| {
            let role: Option<String> = r.get(3)?;
            Ok(Folder {
                id: FolderId(r.get(0)?),
                account_id: account,
                path: r.get(1)?,
                delimiter: r.get(2)?,
                role: role.as_deref().and_then(FolderRole::parse),
                uid_validity: r.get::<_, Option<i64>>(4)?.map(|v| v as u32),
                unread: r.get::<_, i64>(5)? as u32,
                total: r.get::<_, i64>(6)? as u32,
                selectable: r.get::<_, i64>(7)? != 0,
            })
        })?;
        let mut folders = rows.collect::<std::result::Result<Vec<_>, _>>()?;
        sort_as_tree(&mut folders);
        Ok(folders)
    }

    /// One folder by id, with its counts.
    pub fn folder(&self, id: FolderId) -> Result<Folder> {
        let account: i64 = self
            .conn()
            .query_row("SELECT account_id FROM folders WHERE id = ?1", [id.0], |r| r.get(0))
            .optional()?
            .ok_or_else(|| StoreError::NotFound(id.to_string()))?;
        self.list_folders(AccountId(account))?
            .into_iter()
            .find(|f| f.id == id)
            .ok_or_else(|| StoreError::NotFound(id.to_string()))
    }

    pub fn folder_sync_state(&self, folder: FolderId) -> Result<FolderSyncState> {
        let conn = self.conn();
        let uid_validity: Option<i64> = conn
            .query_row("SELECT uid_validity FROM folders WHERE id = ?1", [folder.0], |r| r.get(0))
            .optional()?
            .ok_or_else(|| StoreError::NotFound(folder.to_string()))?;
        let highest: Option<i64> =
            conn.query_row("SELECT MAX(uid) FROM messages WHERE folder_id = ?1", [folder.0], |r| r.get(0))?;
        Ok(FolderSyncState { uid_validity: uid_validity.map(|v| v as u32), highest_uid: highest.map(|v| v as u32) })
    }

    /// Record the server's UIDVALIDITY. If it changed, every cached UID is
    /// meaningless, so the folder's messages are dropped. Returns true if they were.
    #[instrument(skip(self))]
    pub fn set_uid_validity(&self, folder: FolderId, uid_validity: u32) -> Result<bool> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        let old: Option<i64> =
            tx.query_row("SELECT uid_validity FROM folders WHERE id = ?1", [folder.0], |r| r.get(0))?;
        let reset = matches!(old, Some(v) if v as u32 != uid_validity);
        if reset {
            let n = tx.execute("DELETE FROM messages WHERE folder_id = ?1", [folder.0])?;
            info!(old = ?old, new = uid_validity, dropped = n, "UIDVALIDITY changed, folder cache reset");
        }
        tx.execute("UPDATE folders SET uid_validity = ?2 WHERE id = ?1", params![folder.0, uid_validity as i64])?;
        tx.commit()?;
        Ok(reset)
    }

    /// Remember how many messages on the server are older than the oldest one stored here.
    pub fn set_older_on_server(&self, folder: FolderId, count: u32) -> Result<()> {
        self.conn().execute("UPDATE folders SET older_on_server = ?2 WHERE id = ?1", params![folder.0, count])?;
        Ok(())
    }

    /// Older messages on the server that are not downloaded yet, as of the last sync.
    pub fn older_on_server(&self, folder: FolderId) -> Result<u32> {
        Ok(self
            .conn()
            .query_row("SELECT older_on_server FROM folders WHERE id = ?1", [folder.0], |r| r.get(0))
            .optional()?
            .unwrap_or(0))
    }

    /// What the server said about the folder at its last full sync, if nothing here changed since.
    pub fn sync_mark(&self, folder: FolderId) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row("SELECT sync_mark FROM folders WHERE id = ?1", [folder.0], |r| r.get(0))
            .optional()?
            .flatten())
    }

    pub fn set_sync_mark(&self, folder: FolderId, mark: Option<&str>) -> Result<()> {
        self.conn().execute("UPDATE folders SET sync_mark = ?2 WHERE id = ?1", params![folder.0, mark])?;
        Ok(())
    }

    /// Make "read" and "flagged" of the folder's mail match the server's lists of
    /// unread and flagged UIDs. Other flags stay. Returns how many messages changed.
    pub fn apply_unseen_and_flagged(&self, folder: FolderId, unseen: &[u32], flagged: &[u32]) -> Result<usize> {
        let unseen: std::collections::HashSet<u32> = unseen.iter().copied().collect();
        let flagged: std::collections::HashSet<u32> = flagged.iter().copied().collect();
        let rows: Vec<(u32, i64)> = {
            let conn = self.conn();
            let mut stmt = conn.prepare("SELECT uid, flags FROM messages WHERE folder_id = ?1")?;
            stmt.query_map([folder.0], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?
        };
        let changes: Vec<(u32, Flags)> = rows
            .into_iter()
            .filter_map(|(uid, bits)| {
                let old = Flags::from_bits(bits);
                let new = Flags { seen: !unseen.contains(&uid), flagged: flagged.contains(&uid), ..old };
                (new != old).then_some((uid, new))
            })
            .collect();
        if changes.is_empty() { Ok(0) } else { self.update_flags(folder, &changes) }
    }

    /// Has a sync of this folder ever finished? False while its first sync is still to come or running.
    pub fn folder_was_synced(&self, folder: FolderId) -> Result<bool> {
        let at: Option<i64> = self
            .conn()
            .query_row("SELECT last_synced FROM folders WHERE id = ?1", [folder.0], |r| r.get(0))
            .optional()?
            .ok_or_else(|| StoreError::NotFound(folder.to_string()))?;
        Ok(at.is_some())
    }

    pub fn mark_folder_synced(&self, folder: FolderId) -> Result<()> {
        self.conn().execute("UPDATE folders SET last_synced = unixepoch() WHERE id = ?1", [folder.0])?;
        Ok(())
    }

    // ---- messages ----

    /// Insert or update message headers in one transaction.
    /// Returns the messages that were not in the folder before, as (UID, id).
    pub fn upsert_messages(&self, folder: FolderId, msgs: &[MessageHeaders]) -> Result<Vec<(u32, MessageId)>> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        let mut added = Vec::new();
        {
            let (account, sent): (i64, bool) = tx
                .query_row("SELECT account_id, role IS 'sent' FROM folders WHERE id = ?1", [folder.0], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()?
                .ok_or_else(|| StoreError::NotFound(folder.to_string()))?;
            // People seen in new mail, for suggestions: who wrote it, and who you wrote to.
            let mut person = tx.prepare(
                "INSERT INTO known_addresses (account_id, email, name, score)
                 SELECT ?1, lower(?2), NULLIF(trim(?3), ''), ?4 WHERE ?2 LIKE '%@%'
                 ON CONFLICT (account_id, email) DO UPDATE SET
                    score = score + excluded.score, name = COALESCE(excluded.name, name)",
            )?;
            let mut known = tx.prepare("SELECT 1 FROM messages WHERE folder_id = ?1 AND uid = ?2")?;
            let mut stmt = tx.prepare(
                "INSERT INTO messages (folder_id, uid, subject, from_name, from_email, to_json, date, flags, size, message_id_header, has_attachments)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT (folder_id, uid) DO UPDATE SET
                    subject = excluded.subject, from_name = excluded.from_name,
                    from_email = excluded.from_email, to_json = excluded.to_json,
                    date = excluded.date, flags = excluded.flags, size = excluded.size,
                    message_id_header = excluded.message_id_header,
                    -- Once the message was downloaded the mark is exact; headers are only a guess.
                    has_attachments = CASE
                        WHEN EXISTS (SELECT 1 FROM message_bodies b WHERE b.message_id = messages.id)
                        THEN messages.has_attachments ELSE excluded.has_attachments END",
            )?;
            for m in msgs {
                let is_new = !known.exists(params![folder.0, m.uid as i64])?;
                let to_json = serde_json::to_string(&m.to).unwrap_or_else(|_| "[]".into());
                stmt.execute(params![
                    folder.0,
                    m.uid as i64,
                    m.subject,
                    m.from.as_ref().and_then(|a| a.name.clone()),
                    m.from.as_ref().map(|a| a.email.clone()),
                    to_json,
                    m.date,
                    m.flags.to_bits(),
                    m.size as i64,
                    m.message_id_header,
                    m.has_attachments,
                ])?;
                if is_new {
                    let row = tx.last_insert_rowid();
                    added.push((m.uid, MessageId(row)));
                    threads::join_thread(&tx, account, row, &m.subject, m.message_id_header.as_deref(), &m.references)?;
                    if let Some(from) = &m.from {
                        person.execute(params![account, from.email, from.name, 1])?;
                    }
                    for to in m.to.iter().filter(|_| sent) {
                        person.execute(params![account, to.email, to.name, 3])?;
                    }
                }
            }
        }
        tx.commit()?;
        Ok(added)
    }

    /// Update flags for existing messages. Unknown UIDs are ignored.
    pub fn update_flags(&self, folder: FolderId, flags: &[(u32, Flags)]) -> Result<usize> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        let mut changed = 0;
        {
            let mut stmt =
                tx.prepare("UPDATE messages SET flags = ?3 WHERE folder_id = ?1 AND uid = ?2 AND flags != ?3")?;
            for (uid, f) in flags {
                changed += stmt.execute(params![folder.0, *uid as i64, f.to_bits()])?;
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    pub fn delete_uids(&self, folder: FolderId, uids: &[u32]) -> Result<usize> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        let mut n = 0;
        {
            let mut stmt = tx.prepare("DELETE FROM messages WHERE folder_id = ?1 AND uid = ?2")?;
            for uid in uids {
                n += stmt.execute(params![folder.0, *uid as i64])?;
            }
        }
        tx.commit()?;
        Ok(n)
    }

    pub fn list_uids(&self, folder: FolderId) -> Result<Vec<u32>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT uid FROM messages WHERE folder_id = ?1 ORDER BY uid")?;
        let rows = stmt.query_map([folder.0], |r| r.get::<_, i64>(0).map(|v| v as u32))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Newest first.
    pub fn list_messages(&self, folder: FolderId, limit: u32, offset: u32) -> Result<Vec<MessageSummary>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, uid, subject, from_name, from_email, to_json, date, flags, size, message_id_header,
                    has_attachments, thread
             FROM messages WHERE folder_id = ?1
             ORDER BY date DESC, uid DESC LIMIT ?2 OFFSET ?3",
        )?;
        let rows = stmt.query_map(params![folder.0, limit, offset], |r| {
            let from_email: Option<String> = r.get(4)?;
            let to_json: String = r.get(5)?;
            Ok(MessageSummary {
                id: MessageId(r.get(0)?),
                folder_id: folder,
                uid: r.get::<_, i64>(1)? as u32,
                subject: r.get(2)?,
                from: from_email.map(|email| Address { name: r.get(3).ok().flatten(), email }),
                to: serde_json::from_str(&to_json).unwrap_or_default(),
                date: r.get(6)?,
                flags: Flags::from_bits(r.get(7)?),
                size: r.get::<_, i64>(8)? as u32,
                message_id_header: r.get(9)?,
                has_attachments: r.get(10)?,
                thread: r.get(11)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// One message as a list row shows it, or `None` when it is gone (deleted or moved away).
    pub fn message_summary(&self, id: MessageId) -> Result<Option<MessageSummary>> {
        let found = self
            .conn()
            .query_row(
                "SELECT id, uid, subject, from_name, from_email, to_json, date, flags, size, message_id_header,
                        has_attachments, thread, folder_id
                 FROM messages WHERE id = ?1",
                [id.0],
                |r| {
                    let from_email: Option<String> = r.get(4)?;
                    let to_json: String = r.get(5)?;
                    Ok(MessageSummary {
                        id: MessageId(r.get(0)?),
                        folder_id: FolderId(r.get(12)?),
                        uid: r.get::<_, i64>(1)? as u32,
                        subject: r.get(2)?,
                        from: from_email.map(|email| Address { name: r.get(3).ok().flatten(), email }),
                        to: serde_json::from_str(&to_json).unwrap_or_default(),
                        date: r.get(6)?,
                        flags: Flags::from_bits(r.get(7)?),
                        size: r.get::<_, i64>(8)? as u32,
                        message_id_header: r.get(9)?,
                        has_attachments: r.get(10)?,
                        thread: r.get(11)?,
                    })
                },
            )
            .optional()?;
        Ok(found)
    }

    /// Account, folder and UID of a message, for talking to the server about it.
    pub fn message_location(&self, id: MessageId) -> Result<MessageLocation> {
        self.conn()
            .query_row(
                "SELECT f.account_id, f.id, f.path, m.uid, f.uid_validity
                 FROM messages m JOIN folders f ON f.id = m.folder_id WHERE m.id = ?1",
                [id.0],
                |r| {
                    Ok(MessageLocation {
                        account: AccountId(r.get(0)?),
                        folder: FolderId(r.get(1)?),
                        folder_path: r.get(2)?,
                        uid: r.get::<_, i64>(3)? as u32,
                        uid_validity: r.get::<_, Option<i64>>(4)?.map(|v| v as u32),
                    })
                },
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("message#{}", id.0)))
    }

    pub fn message_flags(&self, id: MessageId) -> Result<Flags> {
        self.conn()
            .query_row("SELECT flags FROM messages WHERE id = ?1", [id.0], |r| r.get(0))
            .optional()?
            .map(Flags::from_bits)
            .ok_or_else(|| StoreError::NotFound(format!("message#{}", id.0)))
    }

    pub fn set_message_flags(&self, id: MessageId, flags: Flags) -> Result<()> {
        self.conn().execute("UPDATE messages SET flags = ?2 WHERE id = ?1", params![id.0, flags.to_bits()])?;
        Ok(())
    }

    /// Give every other copy of this message in the same account (same Message-ID)
    /// the same flags. Gmail shares flags between its label copies, so reading a
    /// mail in Inbox also makes it read in All Mail. Returns how many copies changed.
    pub fn copy_flags_to_label_copies(&self, id: MessageId) -> Result<usize> {
        Ok(self.conn().execute(COPY_FLAGS_SQL, [id.0])?)
    }

    /// Set the paperclip mark of one message. Returns true if it changed.
    pub fn set_has_attachments(&self, id: MessageId, has: bool) -> Result<bool> {
        let n = self.conn().execute(
            "UPDATE messages SET has_attachments = ?2 WHERE id = ?1 AND has_attachments <> ?2",
            params![id.0, has],
        )?;
        Ok(n > 0)
    }

    /// Has the mail that was stored before paperclips existed got its marks?
    pub fn attachments_checked(&self, folder: FolderId) -> Result<bool> {
        let checked: Option<bool> = self
            .conn()
            .query_row("SELECT attachments_checked FROM folders WHERE id = ?1", [folder.0], |r| r.get(0))
            .optional()?;
        checked.ok_or_else(|| StoreError::NotFound(folder.to_string()))
    }

    /// Store paperclip marks for mail already in the folder (messages that were
    /// downloaded keep their exact mark), and remember that the folder is done.
    pub fn set_attachment_marks(&self, folder: FolderId, marks: &[(u32, bool)]) -> Result<usize> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        let mut changed = 0;
        {
            let mut stmt = tx.prepare(
                "UPDATE messages SET has_attachments = ?3
                 WHERE folder_id = ?1 AND uid = ?2 AND has_attachments <> ?3
                   AND NOT EXISTS (SELECT 1 FROM message_bodies b WHERE b.message_id = messages.id)",
            )?;
            for (uid, has) in marks {
                changed += stmt.execute(params![folder.0, *uid as i64, has])?;
            }
        }
        tx.execute("UPDATE folders SET attachments_checked = 1 WHERE id = ?1", [folder.0])?;
        tx.commit()?;
        Ok(changed)
    }

    /// Always show web pictures in mail from this address.
    pub fn allow_pictures_from(&self, email: &str) -> Result<()> {
        let email = email.trim();
        if !email.is_empty() {
            self.conn().execute("INSERT OR IGNORE INTO picture_senders (email) VALUES (?1)", [email])?;
        }
        Ok(())
    }

    /// How many senders are on the "always show pictures" list.
    pub fn picture_sender_count(&self) -> Result<usize> {
        let n: i64 = self.conn().query_row("SELECT COUNT(*) FROM picture_senders", [], |r| r.get(0))?;
        Ok(n as usize)
    }

    /// Empty the "always show pictures" list. Returns how many senders it held.
    pub fn forget_picture_senders(&self) -> Result<usize> {
        Ok(self.conn().execute("DELETE FROM picture_senders", [])?)
    }

    pub fn pictures_allowed_from(&self, email: &str) -> Result<bool> {
        let n: i64 =
            self.conn()
                .query_row("SELECT COUNT(*) FROM picture_senders WHERE email = ?1", [email.trim()], |r| r.get(0))?;
        Ok(n > 0)
    }

    pub fn save_body(&self, id: MessageId, raw: &[u8]) -> Result<()> {
        self.conn().execute(
            "INSERT INTO message_bodies (message_id, raw) VALUES (?1, ?2)
             ON CONFLICT (message_id) DO UPDATE SET raw = excluded.raw, fetched_at = unixepoch(), indexed = 0",
            params![id.0, raw],
        )?;
        Ok(())
    }

    pub fn get_body(&self, id: MessageId) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn()
            .query_row("SELECT raw FROM message_bodies WHERE message_id = ?1", [id.0], |r| r.get(0))
            .optional()?)
    }

    /// Remember a downloaded picture. An empty `data` marks one that should not be
    /// shown (failed, too big, or a tracking pixel), so it is not downloaded again.
    pub fn save_web_image(&self, url: &str, mime: &str, data: &[u8]) -> Result<()> {
        self.conn().execute(
            "INSERT INTO web_images (url, mime, data) VALUES (?1, ?2, ?3)
             ON CONFLICT (url) DO UPDATE SET mime = excluded.mime, data = excluded.data, fetched_at = unixepoch()",
            params![url, mime, data],
        )?;
        Ok(())
    }

    /// A stored picture as (mime type, bytes). Bytes are empty for one that is not shown.
    pub fn web_image(&self, url: &str) -> Result<Option<(String, Vec<u8>)>> {
        Ok(self
            .conn()
            .query_row("SELECT mime, data FROM web_images WHERE url = ?1", [url], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?)
    }

    /// Make the readable text of a downloaded message searchable.
    pub fn index_body_text(&self, id: MessageId, text: &str) -> Result<()> {
        let conn = self.conn();
        conn.execute("UPDATE message_search SET body = ?2 WHERE rowid = ?1", params![id.0, text])?;
        conn.execute("UPDATE message_bodies SET indexed = 1 WHERE message_id = ?1", [id.0])?;
        Ok(())
    }

    /// Downloaded messages whose text is not searchable yet.
    pub fn unindexed_bodies(&self, limit: u32) -> Result<Vec<(MessageId, Vec<u8>)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT message_id, raw FROM message_bodies WHERE indexed = 0 LIMIT ?1")?;
        let rows = stmt.query_map([limit], |r| Ok((MessageId(r.get(0)?), r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Search all accounts and folders, newest first. See [`SearchQuery`] for the syntax.
    #[instrument(skip(self, query), fields(len = query.len()))]
    pub fn search(&self, query: &str, limit: u32) -> Result<Vec<MessageSummary>> {
        let Some(q) = SearchQuery::parse(query) else { return Ok(Vec::new()) };
        let mut from = String::from("messages m JOIN folders f ON f.id = m.folder_id");
        let mut conds: Vec<&str> = Vec::new();
        let mut args: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(words) = q.words {
            from = "message_search s JOIN messages m ON m.id = s.rowid JOIN folders f ON f.id = m.folder_id".into();
            conds.push("message_search MATCH ?");
            args.push(words.into());
        }
        if q.has_attachment {
            conds.push("m.has_attachments = 1");
        }
        match q.unread {
            Some(true) => conds.push("(m.flags & 1) = 0"),
            Some(false) => conds.push("(m.flags & 1) = 1"),
            None => {}
        }
        if q.flagged {
            conds.push("(m.flags & 2) = 2");
        }
        if let Some(t) = q.after {
            conds.push("m.date >= ?");
            args.push(t.into());
        }
        if let Some(t) = q.before {
            conds.push("m.date < ?");
            args.push(t.into());
        }
        // Copies are dropped below, so ask for more rows than we show.
        args.push(i64::from(limit.saturating_mul(4)).into());
        let sql = format!(
            "SELECT m.id, m.uid, m.subject, m.from_name, m.from_email, m.to_json, m.date, m.flags, m.size,
                    m.message_id_header, m.folder_id, f.account_id, f.role, m.has_attachments, m.thread
             FROM {from} WHERE {} ORDER BY m.date DESC, m.id DESC LIMIT ?",
            conds.join(" AND ")
        );
        let conn = self.conn();
        let mut stmt = conn.prepare(&sql)?;
        // Copies are dropped below, so ask for more rows than we show.
        let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| {
            let from_email: Option<String> = r.get(4)?;
            let to_json: String = r.get(5)?;
            let role: Option<String> = r.get(12)?;
            let copy_rank = match role.as_deref().and_then(FolderRole::parse) {
                Some(FolderRole::Trash | FolderRole::Junk) => 2,
                Some(FolderRole::All) => 1,
                _ => 0,
            };
            let key = (r.get::<_, i64>(11)?, r.get::<_, Option<String>>(9)?);
            Ok((
                key,
                copy_rank,
                MessageSummary {
                    id: MessageId(r.get(0)?),
                    folder_id: FolderId(r.get(10)?),
                    uid: r.get::<_, i64>(1)? as u32,
                    subject: r.get(2)?,
                    from: from_email.map(|email| Address { name: r.get(3).ok().flatten(), email }),
                    to: serde_json::from_str(&to_json).unwrap_or_default(),
                    date: r.get(6)?,
                    flags: Flags::from_bits(r.get(7)?),
                    size: r.get::<_, i64>(8)? as u32,
                    message_id_header: r.get(9)?,
                    has_attachments: r.get(13)?,
                    thread: r.get(14)?,
                },
            ))
        })?;
        let rows: Vec<_> = rows.collect::<std::result::Result<_, _>>()?;
        let found = drop_label_copies(rows, limit as usize);
        debug!(found = found.len(), "search done");
        Ok(found)
    }

    /// The unread messages of a folder (all of them, not just the ones a list shows).
    pub fn unread_messages(&self, folder: FolderId) -> Result<Vec<MessageId>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT id FROM messages WHERE folder_id = ?1 AND (flags & 1) = 0")?;
        let rows = stmt.query_map([folder.0], |r| r.get(0).map(MessageId))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn count_messages(&self, folder: FolderId) -> Result<u32> {
        Ok(self.conn().query_row("SELECT COUNT(*) FROM messages WHERE folder_id = ?1", [folder.0], |r| {
            r.get::<_, i64>(0).map(|v| v as u32)
        })?)
    }
}

type SearchRow = ((i64, Option<String>), u8, MessageSummary);

/// Gmail keeps one copy of a message per label (Inbox, All Mail, ...). Show each
/// message once per account: the copy in Inbox or a normal folder beats All Mail,
/// which beats Trash and Junk. Rows come in date order and keep it.
fn drop_label_copies(rows: Vec<SearchRow>, limit: usize) -> Vec<MessageSummary> {
    use std::collections::HashMap;
    let mut best: HashMap<(i64, String), (usize, u8)> = HashMap::new();
    let mut keep = vec![true; rows.len()];
    for (ix, ((account, mid), rank, _)) in rows.iter().enumerate() {
        let Some(mid) = mid else { continue };
        match best.get_mut(&(*account, mid.clone())) {
            None => {
                best.insert((*account, mid.clone()), (ix, *rank));
            }
            Some((kept, kept_rank)) if *rank < *kept_rank => {
                keep[*kept] = false;
                *kept = ix;
                *kept_rank = *rank;
            }
            Some(_) => keep[ix] = false,
        }
    }
    rows.into_iter().zip(keep).filter(|(_, k)| *k).map(|((_, _, m), _)| m).take(limit).collect()
}

/// Order folders as a tree: every folder right after its parent. Siblings go
/// Inbox first, then the special folders (Drafts, Sent, ...), then by name. A
/// parent that holds special folders (Gmail's "[Gmail]") sorts with them.
pub fn sort_as_tree(folders: &mut [Folder]) {
    use std::collections::HashMap;
    let split = |f: &Folder| -> Vec<String> {
        match f.delimiter.as_deref().filter(|d| !d.is_empty()) {
            Some(d) => f.path.split(d).map(str::to_string).collect(),
            None => vec![f.path.clone()],
        }
    };
    // The best (lowest) rank found at or below each path prefix.
    let mut rank: HashMap<Vec<String>, u8> = HashMap::new();
    for f in folders.iter() {
        let parts = split(f);
        let r = FolderRole::sort_rank(f.role);
        for n in 1..=parts.len() {
            let e = rank.entry(parts[..n].to_vec()).or_insert(u8::MAX);
            *e = (*e).min(r);
        }
    }
    let key = |f: &Folder| -> Vec<(u8, String)> {
        let parts = split(f);
        (1..=parts.len())
            .map(|n| {
                // Every level ranks by the best role in its subtree, so a parent
                // always sorts right before its own children.
                (rank[&parts[..n]], parts[n - 1].to_lowercase())
            })
            .collect()
    };
    folders.sort_by_cached_key(key);
}

/// Folders with their unread and total counts. Answered from the
/// `messages_folder_flags` index alone, without reading the mail rows.
const LIST_FOLDERS_SQL: &str = "SELECT f.id, f.path, f.delimiter, f.role, f.uid_validity,
        COALESCE(SUM(CASE WHEN (m.flags & 1) = 0 THEN 1 ELSE 0 END), 0),
        COUNT(m.id), f.selectable
     FROM folders f LEFT JOIN messages m ON m.folder_id = f.id
     WHERE f.account_id = ?1
     GROUP BY f.id";

/// Finds the other copies through the `messages_message_id` index.
const COPY_FLAGS_SQL: &str = "UPDATE messages SET flags = (SELECT flags FROM messages WHERE id = ?1)
     WHERE id != ?1
       AND message_id_header IS NOT NULL
       AND message_id_header = (SELECT message_id_header FROM messages WHERE id = ?1)
       AND flags != (SELECT flags FROM messages WHERE id = ?1)
       AND folder_id IN (SELECT id FROM folders WHERE account_id =
           (SELECT f.account_id FROM messages m JOIN folders f ON f.id = m.folder_id WHERE m.id = ?1))";

/// A transaction that takes the write lock at once. The window and the engine
/// have their own connections; a transaction that reads first and only then asks
/// for the write lock would fail when the other side wrote in between.
fn write_tx(conn: &mut Connection) -> rusqlite::Result<rusqlite::Transaction<'_>> {
    conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let current: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let version = i as u32 + 1;
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
        info!(version, "database migrated");
    }
    Ok(())
}

fn read_account_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Result<Account>> {
    let provider: String = r.get(3)?;
    let auth: String = r.get(5)?;
    let imap_sec: String = r.get(8)?;
    let smtp_sec: String = r.get(11)?;
    let id = AccountId(r.get(0)?);
    let display_name: String = r.get(1)?;
    let email: String = r.get(2)?;
    let username: String = r.get(4)?;
    let imap_host: String = r.get(6)?;
    let imap_port: u16 = r.get(7)?;
    let smtp_host: String = r.get(9)?;
    let smtp_port: u16 = r.get(10)?;

    let parse = || -> Result<Account> {
        Ok(Account {
            id,
            config: AccountConfig {
                display_name,
                email,
                provider: Provider::parse(&provider)
                    .ok_or(StoreError::Corrupt { column: "provider", value: provider.clone() })?,
                username,
                auth: AuthKind::parse(&auth).ok_or(StoreError::Corrupt { column: "auth", value: auth.clone() })?,
                imap: ServerConfig {
                    host: imap_host,
                    port: imap_port,
                    security: Security::parse(&imap_sec)
                        .ok_or(StoreError::Corrupt { column: "imap_security", value: imap_sec.clone() })?,
                },
                smtp: ServerConfig {
                    host: smtp_host,
                    port: smtp_port,
                    security: Security::parse(&smtp_sec)
                        .ok_or(StoreError::Corrupt { column: "smtp_security", value: smtp_sec.clone() })?,
                },
            },
        })
    };
    Ok(parse())
}

#[cfg(test)]
mod tests;
