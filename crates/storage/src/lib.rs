//! Local SQLite cache of accounts, folders and message headers.
//!
//! The engine writes, the UI reads. Each side opens its own [`Store`]; SQLite in
//! WAL mode lets readers and one writer work at the same time.

mod account_edits;
mod bodies;
mod calendars;
mod contacts;
mod drafts;
pub mod encrypt;
mod flags;
mod invites;
mod listing;
mod migrations;
mod outbox;
mod own_contacts;
pub mod paths;
mod queue_invite;
mod recent_searches;
mod reminders;
mod rules;
mod saved_searches;
mod search;
mod snooze;
mod sync_headers;
mod tasks;
mod templates;
mod threads;
mod ui_state;
pub mod vault;

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, OptionalExtension, params};
use rustle_domain::{
    Account, AccountConfig, AccountId, Address, AuthKind, Flags, Folder, FolderId, FolderRole, MessageId,
    MessageLocation, MessageSummary, Provider, Security, ServerConfig,
};
use tracing::{debug, info, instrument};

pub use listing::{ListOrder, QuickFilter, SortBy};

pub use calendars::DavEndpoint;
pub use contacts::{ContactLists, Person};
pub use flags::LOCAL_FLAGS_WIN;
pub use invites::InviteAnswer;
pub use migrations::MIGRATIONS;
pub use outbox::INTERRUPTED as OUTBOX_INTERRUPTED;
pub use own_contacts::{Group, clean_email, clean_name};
pub use recent_searches::RECENT_SEARCHES_KEPT;
pub use saved_searches::{SAVED_SEARCH_MAX, SavedSearch, saved_search_text};
pub use search::{SearchOrder, SearchQuery, SearchScope, folder_word, search_query};
pub use tasks::{Task, clean_task_title};
pub use templates::{TEMPLATE_BODY_MAX, TEMPLATE_NAME_MAX, Template};
pub use ui_state::UI_STATE_MAX;
pub use vault::{DbKey, KeySlot, Lock, MemorySlot, Vault, VaultError};

// SQLCipher calls AWS-LC for its AES through this crate (see .cargo/config.toml).
use aws_lc_sqlcipher as _;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{0}")]
    InvalidInput(&'static str),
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
        let sql = zeroize::Zeroizing::new(format!("PRAGMA key = {};", key.sql_literal().as_str()));
        conn.execute_batch(&sql)?;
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
        conn.pragma_update(None, "temp_store", "MEMORY")?; // Sorting never spills plain text to disk.
        migrate(&mut conn)?;
        // SQLite's lower() only handles ASCII. Match each card before grouping shared addresses.
        let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
        conn.create_scalar_function("rustle_lower", 1, flags, |ctx| {
            Ok(ctx.get::<Option<String>>(0)?.map(|s| s.to_lowercase()))
        })?;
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
        let restore = conn.pragma_update(None, "synchronous", before);
        match result {
            Ok(v) => {
                restore?;
                Ok(v)
            }
            Err(e) => Err(e),
        }
    }

    pub fn schema_version(&self) -> Result<u32> {
        Ok(self.conn().pragma_query_value(None, "user_version", |r| r.get(0))?)
    }

    // ---- accounts ----

    #[instrument(skip_all, fields(email = %cfg.email))]
    pub fn insert_account(&self, cfg: &AccountConfig) -> Result<AccountId> {
        Self::insert_account_on(&self.conn(), cfg)
    }

    /// The CLI and UI may finish signing in at the same time. Recheck under SQLite's
    /// write lock, using the same Unicode case folding as the initial form check.
    pub fn insert_account_once(&self, cfg: &AccountConfig) -> Result<Option<AccountId>> {
        self.insert_account_once_with(cfg, |_| Ok(|| Ok(())))
    }

    fn insert_account_on(conn: &Connection, cfg: &AccountConfig) -> Result<AccountId> {
        conn.execute(
            // Never the id of a removed account (migration 34).
            "INSERT INTO accounts (id, display_name, email, provider, username, auth,
                imap_host, imap_port, imap_security, smtp_host, smtp_port, smtp_security)
             VALUES ((SELECT max(coalesce((SELECT max(id) FROM accounts), 0), last) + 1 FROM id_floors
                WHERE name = 'accounts'), ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                if cfg.display_name.trim().is_empty() { &cfg.email } else { &cfg.display_name },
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
        self.conn()
            .query_row(
                "SELECT id, display_name, email, provider, username, auth,
                    imap_host, imap_port, imap_security, smtp_host, smtp_port, smtp_security
                 FROM accounts WHERE id = ?1",
                [id.0],
                read_account_row,
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(id.to_string()))?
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
            "INSERT INTO folders (id, account_id, path, delimiter, role)
             VALUES ((SELECT max(coalesce((SELECT max(id) FROM folders), 0), last) + 1
                      FROM id_floors WHERE name = 'folders'), ?1, ?2, ?3, ?4)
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
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        // RENAME moves both names of any child awaiting recovery. The stale
        // rename trigger clears its marker on the path change, so restore the
        // translated marker in this same transaction, before rules can run.
        let mut children = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT f.id, f.path, p.temporary, p.retry_later FROM pending_folder_renames p
                 JOIN folders f ON f.id = p.folder_id WHERE f.account_id = ?1",
            )?;
            let mut rows = stmt.query([account.0])?;
            let prefix = format!("{from}{delimiter}");
            while let Some(row) = rows.next()? {
                let path: String = row.get(1)?;
                if path == from {
                    return Err(StoreError::InvalidInput("Folder recovery pending. Sync and try again."));
                }
                if from != to && !delimiter.is_empty() && path.starts_with(&prefix) {
                    let mut temporary: String = row.get(2)?;
                    if let Some(suffix) = temporary.strip_prefix(&prefix) {
                        temporary = format!("{to}{delimiter}{suffix}");
                    }
                    children.push((row.get::<_, i64>(0)?, temporary, row.get::<_, bool>(3)?));
                }
            }
        }
        let n = tx.execute(
            "UPDATE folders SET path = ?3 || substr(path, length(?2) + 1)
             WHERE account_id = ?1
               AND (path = ?2 OR (?4 <> '' AND substr(path, 1, length(?2) + length(?4)) = ?2 || ?4))",
            params![account.0, from, to, delimiter],
        )?;
        for (id, temporary, deferred) in children {
            tx.execute(
                "INSERT INTO pending_folder_renames (folder_id, temporary, retry_later) VALUES (?1, ?2, ?3)",
                params![id, temporary, deferred],
            )?;
        }
        tx.commit()?;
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
        let keep: std::collections::HashSet<&str> = keep.iter().copied().collect();
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        let gone: Vec<(i64, String)> = {
            let mut stmt = tx.prepare("SELECT id, path FROM folders WHERE account_id = ?1")?;
            let rows = stmt
                .query_map([account.0], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows.into_iter().filter(|(_, path)| !keep.contains(path.as_str())).collect()
        };
        if !gone.is_empty() {
            let mut stmt = tx.prepare("DELETE FROM folders WHERE id = ?1")?;
            for (id, path) in &gone {
                stmt.execute([id])?;
                debug!(path = %rustle_domain::folder_label(path), "folder removed locally (gone on server)");
            }
        }
        tx.commit()?;
        Ok(gone.len())
    }

    /// Folders for one account, Inbox first, with unread/total counts.
    pub fn list_folders(&self, account: AccountId) -> Result<Vec<Folder>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(LIST_FOLDERS_SQL)?;
        let rows = stmt.query_map([account.0], read_folder_row)?;
        let mut folders = rows.collect::<std::result::Result<Vec<_>, _>>()?;
        sort_as_tree(&mut folders);
        Ok(folders)
    }

    /// One folder by id, with its counts.
    pub fn folder(&self, id: FolderId) -> Result<Folder> {
        self.conn()
            .query_row(FOLDER_SQL, [id.0], read_folder_row)
            .optional()?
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
        // A targeted refresh can bypass LIST. A reused name must not reset
        // the cached mailbox before its temporary name has been checked.
        let (old, pending): (Option<i64>, bool) = tx.query_row(
            "SELECT uid_validity, EXISTS(SELECT 1 FROM pending_folder_renames WHERE folder_id = ?1)
             FROM folders WHERE id = ?1",
            [folder.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if pending {
            return Err(StoreError::InvalidInput("Folder recovery pending. Sync and try again."));
        }
        let reset = matches!(old, Some(v) if v as u32 != uid_validity);
        if reset {
            // Only renumbering needs restoration. An ordinary removal (including a
            // server-side move) ends the snooze no matter which folder syncs first.
            tx.execute(
                "INSERT INTO snoozed_kept (folder_id, message_id_header, until)
                 SELECT m.folder_id, m.message_id_header, max(s.until)
                 FROM snoozed s JOIN messages m ON m.id = s.message_id
                 WHERE m.folder_id = ?1 AND m.message_id_header IS NOT NULL
                 GROUP BY m.folder_id, m.message_id_header
                 ON CONFLICT (folder_id, message_id_header) DO UPDATE SET until = excluded.until",
                [folder.0],
            )?;
            let n = tx.execute("DELETE FROM messages WHERE folder_id = ?1", [folder.0])?;
            tx.execute(
                "UPDATE folders SET uid_validity = ?2, highest_seen_uid = NULL, last_synced = NULL,
                    sync_mark = NULL, older_on_server = 0 WHERE id = ?1",
                params![folder.0, uid_validity as i64],
            )?;
            info!(old = ?old, new = uid_validity, dropped = n, "UIDVALIDITY changed, folder cache reset");
        } else {
            tx.execute("UPDATE folders SET uid_validity = ?2 WHERE id = ?1", params![folder.0, uid_validity as i64])?;
        }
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

    /// UIDs of the folder's mail that has a colour tag here.
    pub fn tagged_uids(&self, folder: FolderId) -> Result<Vec<u32>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT uid FROM messages WHERE folder_id = ?1 AND ((flags >> 8) & 511) != 0 ORDER BY uid")?;
        let rows = stmt.query_map([folder.0], |r| r.get::<_, i64>(0).map(|v| v as u32))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn list_uids(&self, folder: FolderId) -> Result<Vec<u32>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT uid FROM messages WHERE folder_id = ?1 ORDER BY uid")?;
        let rows = stmt.query_map([folder.0], |r| r.get::<_, i64>(0).map(|v| v as u32))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Newest first.
    pub fn list_messages(&self, folder: FolderId, limit: u32, offset: u32) -> Result<Vec<MessageSummary>> {
        self.list_messages_filtered(folder, &QuickFilter::default(), ListOrder::default(), limit, offset)
    }

    /// One message as a list row shows it, or `None` when it is gone (deleted or moved away).
    pub fn message_summary(&self, id: MessageId) -> Result<Option<MessageSummary>> {
        let found = self
            .conn()
            .query_row(&format!("SELECT {SUMMARY_COLUMNS} FROM messages WHERE id = ?1"), [id.0], summary_row)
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

    /// The size the server gave for a message, in bytes.
    pub fn message_size(&self, id: MessageId) -> Result<u32> {
        self.conn()
            .query_row("SELECT size FROM messages WHERE id = ?1", [id.0], |r| r.get::<_, i64>(0))
            .optional()?
            .map(|n| n.clamp(0, i64::from(u32::MAX)) as u32)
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
        self.conn().execute(
            "UPDATE messages SET flags = ?2, flags_changed_at = unixepoch() WHERE id = ?1",
            params![id.0, flags.to_bits()],
        )?;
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

    /// Search all accounts and folders, newest first. See [`SearchQuery`] for the syntax.
    pub fn search(&self, query: &str, limit: u32) -> Result<Vec<MessageSummary>> {
        self.search_in(query, &SearchScope::All, SearchOrder::Newest, limit)
    }

    /// Search where `scope` says, newest first.
    #[instrument(skip(self, query), fields(len = query.len()))]
    pub fn search_in(
        &self,
        query: &str,
        scope: &SearchScope,
        order: SearchOrder,
        limit: u32,
    ) -> Result<Vec<MessageSummary>> {
        let Some(q) = SearchQuery::parse(query) else { return Ok(Vec::new()) };
        if q.too_long {
            return Err(StoreError::InvalidInput("Use at most 128 search terms."));
        }
        // bm25: a lower score is a better match. Columns: subject, sender, recipients, body.
        let order_sql = match order {
            SearchOrder::BestMatch if q.words.is_some() => {
                "bm25(message_search, 4.0, 2.0, 1.0, 1.0), m.date DESC, m.id DESC"
            }
            _ => "m.date DESC, m.id DESC",
        };
        let mut from = String::from("messages m JOIN folders f ON f.id = m.folder_id");
        let mut conds = vec!["m.id NOT IN (SELECT message_id FROM hidden_messages)"];
        let mut args: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(words) = q.words {
            from = "message_search s JOIN messages m ON m.id = s.rowid JOIN folders f ON f.id = m.folder_id".into();
            conds.push("message_search MATCH ?");
            args.push(words.into());
        }
        for address in q.correspondents {
            conds.push(
                "(rustle_lower(m.from_email) = ? OR EXISTS (
                    SELECT 1 FROM json_each(m.to_json) j WHERE rustle_lower(j.value ->> 'email') = ?
                ))",
            );
            args.extend([address.clone().into(), address.into()]);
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
        if q.tags != 0 {
            conds.push("((m.flags >> 8) & ?) = ?");
            args.extend([i64::from(q.tags).into(), i64::from(q.tags).into()]);
        }
        let folders_sql = self.folders_condition(&q.folders, &mut args)?;
        conds.extend(folders_sql.as_deref());
        let scope_sql = search::scope_condition(scope, &mut args);
        conds.extend(scope_sql.as_deref());
        let sql = format!(
            "SELECT m.id, m.uid, m.subject, m.from_name, m.from_email, m.to_json, m.date, m.flags, m.size,
                    m.message_id_header, m.folder_id, f.account_id, f.role, m.has_attachments, m.thread
             FROM {from} WHERE {} ORDER BY {order_sql}",
            conds.join(" AND ")
        );
        let conn = self.conn();
        let mut stmt = conn.prepare(&sql)?;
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
        let found = search::unique_results(rows, limit as usize)?;
        debug!(found = found.len(), "search done");
        Ok(found)
    }

    /// The unread messages of a folder (all of them, not just the ones a list shows).
    pub fn unread_messages(&self, folder: FolderId) -> Result<Vec<MessageId>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id FROM messages
             WHERE folder_id = ?1 AND (flags & 1) = 0
               AND id NOT IN (SELECT message_id FROM hidden_messages)
               AND NOT EXISTS (SELECT 1 FROM snoozed s WHERE s.message_id = messages.id)",
        )?;
        let rows = stmt.query_map([folder.0], |r| r.get(0).map(MessageId))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn count_messages(&self, folder: FolderId) -> Result<u32> {
        Ok(self.conn().query_row(
            "SELECT COUNT(*) FROM messages
             WHERE folder_id = ?1
               AND id NOT IN (SELECT message_id FROM hidden_messages)
               AND NOT EXISTS (SELECT 1 FROM snoozed s WHERE s.message_id = messages.id)",
            [folder.0],
            |r| r.get::<_, i64>(0).map(|v| v as u32),
        )?)
    }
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

/// The columns `summary_row` reads, in its order.
pub(crate) const SUMMARY_COLUMNS: &str = "id, uid, subject, from_name, from_email, to_json, date, flags, size, \
     message_id_header, has_attachments, thread, folder_id";

/// A message as a list row shows it, from the columns of `SUMMARY_COLUMNS`.
pub(crate) fn summary_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MessageSummary> {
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
}

fn read_folder_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Folder> {
    let role: Option<String> = r.get(4)?;
    Ok(Folder {
        id: FolderId(r.get(0)?),
        account_id: AccountId(r.get(1)?),
        path: r.get(2)?,
        delimiter: r.get(3)?,
        role: role.as_deref().and_then(FolderRole::parse),
        uid_validity: r.get::<_, Option<i64>>(5)?.map(|v| v as u32),
        unread: r.get::<_, i64>(6)? as u32,
        total: r.get::<_, i64>(7)? as u32,
        selectable: r.get::<_, i64>(8)? != 0,
    })
}

/// Folders with their unread and total counts (excluding snoozed mail).
const LIST_FOLDERS_SQL: &str = "SELECT f.id, f.account_id, f.path, f.delimiter, f.role, f.uid_validity,
        COALESCE(SUM(CASE WHEN sn.message_id IS NULL AND (m.flags & 1) = 0 THEN 1 ELSE 0 END), 0),
        COUNT(CASE WHEN sn.message_id IS NULL THEN m.id END),
        f.selectable
     FROM folders f
     LEFT JOIN messages m ON m.folder_id = f.id AND m.id NOT IN (SELECT message_id FROM hidden_messages)
     LEFT JOIN snoozed sn ON sn.message_id = m.id
     WHERE f.account_id = ?1
     GROUP BY f.id";

const FOLDER_SQL: &str = "SELECT f.id, f.account_id, f.path, f.delimiter, f.role, f.uid_validity,
        COALESCE(SUM(CASE WHEN sn.message_id IS NULL AND (m.flags & 1) = 0 THEN 1 ELSE 0 END), 0),
        COUNT(CASE WHEN sn.message_id IS NULL THEN m.id END),
        f.selectable
     FROM folders f
     LEFT JOIN messages m ON m.folder_id = f.id AND m.id NOT IN (SELECT message_id FROM hidden_messages)
     LEFT JOIN snoozed sn ON sn.message_id = m.id
     WHERE f.id = ?1
     GROUP BY f.id";

/// Finds the other copies through the `messages_message_id` index.
pub(crate) const COPY_FLAGS_SQL: &str = "UPDATE messages SET flags = (SELECT flags FROM messages WHERE id = ?1),
         flags_changed_at = unixepoch()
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
    if current as usize > MIGRATIONS.len() {
        return Err(StoreError::Io(format!(
            "database schema version {current} is newer than this version of Rustle supports ({})",
            MIGRATIONS.len()
        )));
    }
    if current as usize == MIGRATIONS.len() {
        return Ok(());
    }
    let tx = write_tx(conn)?;
    let current: u32 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if current as usize > MIGRATIONS.len() {
        return Err(StoreError::Io(format!(
            "database schema version {current} is newer than this version of Rustle supports ({})",
            MIGRATIONS.len()
        )));
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let version = i as u32 + 1;
        tx.execute_batch(sql)?;
        if version == 46 {
            contacts::rebuild_scores(&tx)?;
        }
        if version == 56 {
            queue_invite::migrate_queued_replies(&tx)?;
        }
        tx.pragma_update(None, "user_version", version)?;
        info!(version, "database migrated");
    }
    // Also repair databases that reached version 35 before the old backfill finished.
    invites::backfill_calendar_uids(&tx)?;
    tx.commit()?;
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
