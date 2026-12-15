//! Things the user does to one message: open it, mark it read, flag it.
//!
//! Connections are kept open per account in a [`SessionPool`], so clicking
//! through messages doesn't log in every time.

use std::collections::HashMap;
use std::sync::Arc;

use rustle_accounts::CredentialSource;
use rustle_domain::folder_label;
use rustle_domain::{
    AccountId, Flags, FolderId, FolderRole, MessageId, MessageLocation, OutgoingAttachment, OutgoingDraft, Provider,
};
use rustle_storage::Store;
use tokio::sync::Mutex;
use tracing::{Instrument, debug, info, info_span, warn};

use crate::EngineError;
use crate::backend::{MailBackend, MailSession};

pub struct SessionPool {
    pub(crate) store: Store,
    backend: Arc<dyn MailBackend>,
    credentials: Arc<dyn CredentialSource>,
    idle: Mutex<HashMap<AccountId, Box<dyn MailSession>>>,
    /// The connection of each account's last timed sync, kept for the next one.
    /// Separate from `idle`, so a long sync never holds up a click.
    sync_kept: Mutex<HashMap<AccountId, Box<dyn MailSession>>>,
    /// Raised by `forget` (per account) and `close_all` (for all). A sync that ran
    /// across one of those (sign-in, removal, closing) does not keep its connection.
    sync_generation: Mutex<(u64, HashMap<AccountId, u64>)>,
}

/// What [`SessionPool::take_for_sync`] gives: the kept connection, and a ticket
/// that says whether the connection may be kept again afterwards.
pub(crate) struct SyncTicket {
    pub session: Option<Box<dyn MailSession>>,
    generation: (u64, u64),
}

/// Which flags to change. `None` leaves a flag as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FlagChange {
    pub seen: Option<bool>,
    pub flagged: Option<bool>,
    pub answered: Option<bool>,
}

impl FlagChange {
    pub fn apply(&self, mut f: Flags) -> Flags {
        if let Some(v) = self.seen {
            f.seen = v;
        }
        if let Some(v) = self.flagged {
            f.flagged = v;
        }
        if let Some(v) = self.answered {
            f.answered = v;
        }
        f
    }

    fn imap_lists(&self) -> (Vec<&'static str>, Vec<&'static str>) {
        let (mut add, mut remove) = (Vec::new(), Vec::new());
        for (change, name) in [(self.seen, "\\Seen"), (self.flagged, "\\Flagged"), (self.answered, "\\Answered")] {
            match change {
                Some(true) => add.push(name),
                Some(false) => remove.push(name),
                None => {}
            }
        }
        (add, remove)
    }
}

impl SessionPool {
    pub fn new(store: Store, backend: Arc<dyn MailBackend>, credentials: Arc<dyn CredentialSource>) -> Self {
        Self {
            store,
            backend,
            credentials,
            idle: Mutex::new(HashMap::new()),
            sync_kept: Mutex::new(HashMap::new()),
            sync_generation: Mutex::new((0, HashMap::new())),
        }
    }

    async fn checkout(&self, account: AccountId) -> Result<(Box<dyn MailSession>, bool), EngineError> {
        if let Some(s) = self.idle.lock().await.remove(&account) {
            return Ok((s, true));
        }
        let acc = self.store.get_account(account)?;
        let creds = self.credentials.credentials(&acc).await?;
        match self.backend.connect(&acc, &creds).await {
            Ok(s) => {
                debug!(%account, "new pooled connection");
                Ok((s, false))
            }
            Err(e) => {
                if e.is_auth() {
                    self.credentials.invalidate(account);
                }
                Err(e)
            }
        }
    }

    async fn checkin(&self, account: AccountId, session: Box<dyn MailSession>) {
        if let Some(old) = self.idle.lock().await.insert(account, session) {
            old.logout().await;
        }
    }

    /// Run `op` on a pooled connection. A reused connection that fails (the
    /// server may have closed it) is replaced once with a fresh one.
    pub(crate) async fn run<T, F>(&self, account: AccountId, op: F) -> Result<T, EngineError>
    where
        F: for<'a> Fn(&'a mut dyn MailSession) -> futures::future::BoxFuture<'a, Result<T, EngineError>>,
    {
        let (mut session, reused) = self.checkout(account).await?;
        match op(session.as_mut()).await {
            Ok(v) => {
                self.checkin(account, session).await;
                Ok(v)
            }
            Err(e) if reused && !e.is_auth() => {
                debug!(error = %e, "pooled connection failed, retrying on a fresh one");
                let (mut fresh, _) = self.checkout(account).await?;
                let v = op(fresh.as_mut()).await?;
                self.checkin(account, fresh).await;
                Ok(v)
            }
            Err(e) => Err(e),
        }
    }

    /// Drop the pooled connections of one account (after sign-in or removal).
    pub async fn forget(&self, account: AccountId) {
        *self.sync_generation.lock().await.1.entry(account).or_default() += 1;
        let pooled = self.idle.lock().await.remove(&account);
        let kept = self.sync_kept.lock().await.remove(&account);
        for s in pooled.into_iter().chain(kept) {
            s.logout().await;
        }
    }

    /// Close every pooled connection.
    pub async fn close_all(&self) {
        self.sync_generation.lock().await.0 += 1;
        let mut sessions: Vec<_> = self.idle.lock().await.drain().map(|(_, s)| s).collect();
        sessions.extend(self.sync_kept.lock().await.drain().map(|(_, s)| s));
        for s in sessions {
            s.logout().await;
        }
    }

    /// The connection the account's last sync left, if any.
    pub(crate) async fn take_for_sync(&self, account: AccountId) -> SyncTicket {
        let generation = self.sync_generation_of(account).await;
        SyncTicket { session: self.sync_kept.lock().await.remove(&account), generation }
    }

    async fn sync_generation_of(&self, account: AccountId) -> (u64, u64) {
        let g = self.sync_generation.lock().await;
        (g.0, g.1.get(&account).copied().unwrap_or(0))
    }

    /// Keep a sync's connection for the account's next sync.
    pub(crate) async fn keep_for_sync(&self, account: AccountId, ticket: SyncTicket, session: Box<dyn MailSession>) {
        // Signed in again, removed or closing while it synced: this connection is old news.
        if self.sync_generation_of(account).await != ticket.generation || self.store.get_account(account).is_err() {
            debug!(%account, "sync connection not kept");
            session.logout().await;
            return;
        }
        if let Some(old) = self.sync_kept.lock().await.insert(account, session) {
            old.logout().await;
        }
    }

    /// Download and cache the full message. Does nothing if it is cached already.
    pub async fn fetch_body(&self, message: MessageId) -> Result<(), EngineError> {
        if self.store.get_body(message)?.is_some() {
            return Ok(());
        }
        let loc = self.store.message_location(message)?;
        let span =
            info_span!("fetch_body", message_id = message.0, folder = %folder_label(&loc.folder_path), uid = loc.uid);
        let size = self.store.message_size(message)?;
        if size > MAX_MESSAGE {
            warn!(parent: &span, bytes = size, "mail too big to open");
            return Err(too_big(size as usize));
        }
        async {
            let raw = self
                .run(loc.account, |s| {
                    let loc = loc.clone();
                    Box::pin(async move {
                        let status = s.open_read(&loc.folder_path).await?;
                        check_validity(&loc, status.uid_validity)?;
                        s.fetch_raw(loc.uid).await
                    })
                })
                .await?
                .ok_or_else(|| EngineError::Server("message no longer on the server".into()))?;
            if raw.len() > MAX_MESSAGE as usize {
                warn!(bytes = raw.len(), "the server sent more than it said; not kept");
                return Err(too_big(raw.len()));
            }
            self.store.save_body(message, &raw)?;
            info!(bytes = raw.len(), "body cached");
            if let Err(e) = crate::search::index_one(&self.store, message, &raw) {
                warn!(error = %e, "could not make message searchable");
            }
            Ok(())
        }
        .instrument(span)
        .await
    }

    /// Change flags locally right away, then on the server. If the server
    /// refuses, the local change is undone. Returns the flags now in effect.
    pub async fn set_flags(&self, message: MessageId, change: FlagChange) -> Result<Flags, EngineError> {
        let before = self.store.message_flags(message)?;
        let after = change.apply(before);
        if after == before {
            return Ok(after);
        }
        self.store.set_message_flags(message, after)?;
        let loc = self.store.message_location(message)?;
        let span =
            info_span!("set_flags", message_id = message.0, folder = %folder_label(&loc.folder_path), uid = loc.uid);
        let (add, remove) = change.imap_lists();
        let result = self
            .run(loc.account, |s| {
                let loc = loc.clone();
                let (add, remove) = (add.clone(), remove.clone());
                Box::pin(async move {
                    let status = s.open_write(&loc.folder_path).await?;
                    check_validity(&loc, status.uid_validity)?;
                    s.store_flags(&[loc.uid], &add, &remove).await
                })
            })
            .instrument(span)
            .await;
        match result {
            Ok(()) => {
                let gmail_like = self.store.list_folders(loc.account)?.iter().any(|f| f.role == Some(FolderRole::All));
                let copies = if gmail_like { self.store.copy_flags_to_label_copies(message)? } else { 0 };
                debug!(message_id = message.0, ?after, copies, "flags updated");
                Ok(after)
            }
            Err(e) => {
                warn!(message_id = message.0, error = %e, "flag change failed, undone locally");
                self.store.set_message_flags(message, before)?;
                Err(e)
            }
        }
    }
}

/// What a flag change on many messages did.
#[derive(Debug, Default)]
pub struct BulkFlagReport {
    /// Messages whose flags are now different.
    pub changed: usize,
    /// The first folder that failed, if any. Its messages keep their old flags.
    pub error: Option<EngineError>,
    pub accounts: Vec<AccountId>,
}

/// A message whose flags were changed locally: its id, UID and the flags it had before.
type Changed = (MessageId, u32, Flags);

/// So one command to the server never gets too long.
const UIDS_PER_COMMAND: usize = 500;

impl SessionPool {
    /// Change the same flags on many messages: locally right away, then on the
    /// server with one command per folder. A folder the server refuses is undone locally.
    pub async fn set_flags_many(&self, messages: &[MessageId], change: FlagChange) -> BulkFlagReport {
        let mut report = BulkFlagReport::default();
        let mut groups: Vec<(MessageLocation, Vec<Changed>)> = Vec::new();
        for id in messages {
            let (before, loc) = match (self.store.message_flags(*id), self.store.message_location(*id)) {
                (Ok(f), Ok(l)) => (f, l),
                // Gone in the meantime (moved or deleted): nothing to change.
                _ => continue,
            };
            let after = change.apply(before);
            if after == before {
                continue;
            }
            if let Err(e) = self.store.set_message_flags(*id, after) {
                report.error.get_or_insert(e.into());
                continue;
            }
            let entry = (*id, loc.uid, before);
            match groups.iter_mut().find(|(l, _)| l.folder == loc.folder) {
                Some((_, list)) => list.push(entry),
                None => groups.push((loc, vec![entry])),
            }
        }
        let (add, remove) = change.imap_lists();
        let span = info_span!("set_flags_many", count = messages.len(), folders = groups.len());
        async {
            for (loc, list) in groups {
                let uids: Vec<u32> = list.iter().map(|(_, uid, _)| *uid).collect();
                let result = self
                    .run(loc.account, |s| {
                        let (loc, uids) = (loc.clone(), uids.clone());
                        let (add, remove) = (add.clone(), remove.clone());
                        Box::pin(async move {
                            let status = s.open_write(&loc.folder_path).await?;
                            check_validity(&loc, status.uid_validity)?;
                            for chunk in uids.chunks(UIDS_PER_COMMAND) {
                                s.store_flags(chunk, &add, &remove).await?;
                            }
                            Ok(())
                        })
                    })
                    .await;
                if !report.accounts.contains(&loc.account) {
                    report.accounts.push(loc.account);
                }
                match result {
                    Ok(()) => {
                        report.changed += list.len();
                        let gmail_like = self
                            .store
                            .list_folders(loc.account)
                            .is_ok_and(|fs| fs.iter().any(|f| f.role == Some(FolderRole::All)));
                        if gmail_like {
                            for (id, _, _) in &list {
                                let _ = self.store.copy_flags_to_label_copies(*id);
                            }
                        }
                        debug!(folder = %folder_label(&loc.folder_path), count = list.len(), "flags updated");
                    }
                    Err(e) => {
                        warn!(folder = %folder_label(&loc.folder_path), error = %e, "flag change failed, undone locally");
                        for (id, _, before) in &list {
                            let _ = self.store.set_message_flags(*id, *before);
                        }
                        report.error.get_or_insert(e);
                    }
                }
            }
        }
        .instrument(span)
        .await;
        report
    }
}

impl SessionPool {
    /// Mark every unread message of a folder as read.
    pub async fn mark_folder_read(&self, folder: FolderId) -> BulkFlagReport {
        match self.store.unread_messages(folder) {
            Ok(ids) => self.set_flags_many(&ids, FlagChange { seen: Some(true), ..Default::default() }).await,
            Err(e) => BulkFlagReport { error: Some(e.into()), ..Default::default() },
        }
    }

    /// Delete everything in Trash or Junk for good, also mail that was never
    /// downloaded. Returns the account and how many messages the server held.
    pub async fn empty_folder(&self, folder: FolderId) -> Result<(AccountId, usize), EngineError> {
        let f = self.store.folder(folder)?;
        if !matches!(f.role, Some(FolderRole::Trash | FolderRole::Junk)) {
            return Err(EngineError::Invalid("Only Trash and Junk can be emptied.".into()));
        }
        let span = info_span!("empty_folder", account = %f.account_id, folder = %folder_label(&f.path));
        async {
            let local = self.store.list_uids(folder)?;
            self.store.delete_uids(folder, &local)?;
            let count = self
                .run(f.account_id, |s| {
                    let path = f.path.clone();
                    Box::pin(async move {
                        s.select(&path).await?;
                        let uids = s.all_uids().await?;
                        for chunk in uids.chunks(UIDS_PER_COMMAND) {
                            s.expunge_messages(chunk).await?;
                        }
                        Ok(uids.len())
                    })
                })
                .await?;
            self.store.set_older_on_server(folder, 0)?;
            info!(count, "folder emptied");
            Ok((f.account_id, count))
        }
        .instrument(span)
        .await
    }
}

/// What a folder change did, for the status line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderEdit {
    Created {
        folder: FolderId,
        name: String,
    },
    Renamed {
        folder: FolderId,
        name: String,
    },
    /// `messages` were in it; they went to Trash, or were deleted for good without one.
    Deleted {
        name: String,
        messages: usize,
        to_trash: bool,
    },
}

/// Check a folder name the user typed and pack it the way IMAP wants it.
fn folder_segment(name: &str, delimiter: &str) -> Result<String, EngineError> {
    let name = name.trim();
    let problem = if name.is_empty() {
        Some("Type a name for the folder.".to_string())
    } else if name.chars().count() > 80 {
        Some("That name is too long (80 letters at most).".to_string())
    } else if name.chars().any(char::is_control) || name.contains(['%', '*']) {
        Some("A folder name cannot contain % or *.".to_string())
    } else if !delimiter.is_empty() && name.contains(delimiter) {
        Some(format!("A folder name cannot contain \"{delimiter}\"."))
    } else {
        None
    };
    match problem {
        Some(text) => Err(EngineError::Invalid(text)),
        None => Ok(rustle_domain::encode_folder_name(name)),
    }
}

/// Some servers keep every folder inside the Inbox ("INBOX.Work"). There a new
/// top-level folder has to go inside it too.
fn top_level_prefix(folders: &[rustle_domain::Folder], delimiter: &str) -> String {
    let inside_inbox = format!("INBOX{delimiter}");
    let mut others = folders.iter().filter(|f| !f.path.eq_ignore_ascii_case("INBOX")).peekable();
    if !delimiter.is_empty() && others.peek().is_some() && others.all(|f| f.path.starts_with(&inside_inbox)) {
        inside_inbox
    } else {
        String::new()
    }
}

impl SessionPool {
    /// Make a new folder on the server, inside `parent` or at the top.
    pub async fn create_folder(
        &self,
        account: AccountId,
        parent: Option<FolderId>,
        name: &str,
    ) -> Result<FolderEdit, EngineError> {
        let folders = self.store.list_folders(account)?;
        let parent = match parent {
            Some(id) => Some(
                folders
                    .iter()
                    .find(|f| f.id == id)
                    .ok_or_else(|| EngineError::Invalid("The folder to put it in is gone.".into()))?,
            ),
            None => None,
        };
        let delimiter = parent
            .and_then(|p| p.delimiter.clone())
            .or_else(|| folders.iter().find_map(|f| f.delimiter.clone()))
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| "/".into());
        let segment = folder_segment(name, &delimiter)?;
        let prefix = match parent {
            Some(p) => format!("{}{delimiter}", p.path),
            None => top_level_prefix(&folders, &delimiter),
        };
        let path = format!("{prefix}{segment}");
        if folders.iter().any(|f| f.path == path) || path.eq_ignore_ascii_case("INBOX") {
            return Err(EngineError::Invalid("There is already a folder with that name.".into()));
        }
        let span = info_span!("create_folder", %account);
        async {
            self.run(account, |s| {
                let path = path.clone();
                Box::pin(async move { s.create_folder(&path).await })
            })
            .await?;
            let folder = self.store.upsert_folder(account, &path, Some(&delimiter), None)?;
            info!(%folder, inside = parent.is_some(), "folder created");
            Ok(FolderEdit::Created { folder, name: name.trim().to_string() })
        }
        .instrument(span)
        .await
    }

    /// Give a folder another name. It stays where it is, and its mail and subfolders stay with it.
    pub async fn rename_folder(&self, folder: FolderId, name: &str) -> Result<(AccountId, FolderEdit), EngineError> {
        let f = self.store.folder(folder)?;
        if f.role.is_some() {
            return Err(EngineError::Invalid(
                "The mail account uses this folder itself, so it cannot be renamed.".into(),
            ));
        }
        let delimiter = f.delimiter.clone().unwrap_or_default();
        let segment = folder_segment(name, &delimiter)?;
        let parent = match f.path.rfind(&delimiter) {
            Some(i) if !delimiter.is_empty() => &f.path[..i + delimiter.len()],
            _ => "",
        };
        let path = format!("{parent}{segment}");
        let edit = FolderEdit::Renamed { folder, name: name.trim().to_string() };
        if path == f.path {
            return Ok((f.account_id, edit));
        }
        if self.store.list_folders(f.account_id)?.iter().any(|o| o.path == path) {
            return Err(EngineError::Invalid("There is already a folder with that name.".into()));
        }
        let span = info_span!("rename_folder", account = %f.account_id, %folder);
        async {
            self.run(f.account_id, |s| {
                let (from, to) = (f.path.clone(), path.clone());
                Box::pin(async move { s.rename_folder(&from, &to).await })
            })
            .await?;
            let moved = self.store.rename_folder(f.account_id, &f.path, &path, &delimiter)?;
            info!(folders = moved, "folder renamed");
            Ok((f.account_id, edit))
        }
        .instrument(span)
        .await
    }

    /// Delete a folder. The mail in it goes to Trash first when the account has one.
    /// Returns the account, what happened, and the Trash folder if mail landed there.
    pub async fn delete_folder(
        &self,
        folder: FolderId,
    ) -> Result<(AccountId, FolderEdit, Option<FolderId>), EngineError> {
        let f = self.store.folder(folder)?;
        if f.role.is_some() {
            return Err(EngineError::Invalid(
                "The mail account uses this folder itself, so it cannot be deleted.".into(),
            ));
        }
        let folders = self.store.list_folders(f.account_id)?;
        let delimiter = f.delimiter.clone().unwrap_or_default();
        let inside = |parent: &rustle_domain::Folder, child: &rustle_domain::Folder| {
            !delimiter.is_empty() && child.path.starts_with(&format!("{}{delimiter}", parent.path))
        };
        if folders.iter().any(|o| inside(&f, o)) {
            return Err(EngineError::Invalid("Delete or move the folders inside it first.".into()));
        }
        // Mail in a folder that already sits inside Trash is not moved up into Trash.
        let trash = folders.iter().find(|t| t.role == Some(FolderRole::Trash)).filter(|t| !inside(t, &f));
        let inbox = folders
            .iter()
            .find(|i| i.role == Some(FolderRole::Inbox))
            .map_or_else(|| "INBOX".to_string(), |i| i.path.clone());
        let span = info_span!("delete_folder", account = %f.account_id, %folder);
        async {
            let messages = self
                .run(f.account_id, |s| {
                    let (path, inbox) = (f.path.clone(), inbox.clone());
                    let trash = trash.map(|t| t.path.clone());
                    let selectable = f.selectable;
                    Box::pin(async move {
                        let mut count = 0;
                        if selectable {
                            s.select(&path).await?;
                            let uids = s.all_uids().await?;
                            count = uids.len();
                            if let Some(trash) = &trash {
                                for chunk in uids.chunks(UIDS_PER_COMMAND) {
                                    s.move_messages(chunk, trash).await?;
                                }
                            }
                            // Servers refuse to delete the folder a connection has open.
                            s.examine(&inbox).await?;
                        }
                        s.delete_folder(&path).await?;
                        Ok(count)
                    })
                })
                .await?;
            self.store.remove_folder(folder)?;
            info!(messages, to_trash = trash.is_some(), "folder deleted");
            let edit = FolderEdit::Deleted { name: f.display_name(), messages, to_trash: trash.is_some() };
            Ok((f.account_id, edit, trash.filter(|_| messages > 0).map(|t| t.id)))
        }
        .instrument(span)
        .await
    }
}

/// What happened after a message went out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SendReport {
    /// A copy was put in the Sent folder by Rustle (Gmail and Outlook do this themselves).
    pub saved_copy: bool,
}

/// Most providers (Gmail, Outlook, Telenet) refuse mail over about 25 MB, and
/// attachments grow by a third when encoded, so stop well before that.
pub use rustle_protocol::imap::MAX_MESSAGE;

fn too_big(bytes: usize) -> EngineError {
    EngineError::Server(format!(
        "this mail is {} MB; Rustle opens mail up to {} MB. Open it in your mail provider's website.",
        bytes.div_ceil(1_048_576),
        MAX_MESSAGE / 1_048_576
    ))
}

pub const MAX_ATTACHMENTS: usize = 18 * 1_048_576;

/// Read the files picked in the compose screen.
pub(crate) async fn read_files(paths: &[std::path::PathBuf]) -> Result<Vec<OutgoingAttachment>, EngineError> {
    let mut out = Vec::new();
    for path in paths {
        let filename =
            path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "attachment".into());
        let data =
            tokio::fs::read(path).await.map_err(|e| EngineError::Invalid(format!("Could not read {filename}: {e}")))?;
        let mime = rustle_protocol::mime::mime_for_name(&filename).to_string();
        out.push(OutgoingAttachment { filename, mime, data });
    }
    Ok(out)
}

impl SessionPool {
    /// The checks that need no network, done before a message goes into the
    /// outbox: the addresses can be read, the files are there and not too big.
    pub async fn check_outgoing(&self, account: AccountId, draft: &OutgoingDraft) -> Result<(), EngineError> {
        let acc = self.store.get_account(account)?;
        rustle_protocol::smtp::compose(&acc.config.display_name, &acc.config.email, draft, &[])
            .map_err(|e| EngineError::Invalid(e.to_string().replace("smtp: ", "")))?;
        let mut total = 0u64;
        for path in &draft.files {
            let name =
                path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "attachment".into());
            let meta = tokio::fs::metadata(path)
                .await
                .map_err(|e| EngineError::Invalid(format!("Could not read {name}: {e}")))?;
            total += meta.len();
        }
        if total > MAX_ATTACHMENTS as u64 {
            return Err(EngineError::Invalid(format!(
                "The attachments are {} MB together. Most mail servers take at most 25 MB.",
                total.div_ceil(1_048_576)
            )));
        }
        Ok(())
    }

    /// Send a message, keep a copy in Sent, and mark the original as answered.
    pub async fn send(&self, account: AccountId, draft: OutgoingDraft) -> Result<SendReport, EngineError> {
        let span = info_span!("send", %account, to = draft.to.len(), cc = draft.cc.len(), bcc = draft.bcc.len());
        async {
            let acc = self.store.get_account(account)?;
            let mut attachments = match draft.attachments_from {
                Some(src) => {
                    self.fetch_body(src).await?;
                    let raw = self.store.get_body(src)?.unwrap_or_default();
                    rustle_protocol::mime::all_attachments(&raw)
                }
                None => Vec::new(),
            };
            attachments.extend(read_files(&draft.files).await?);
            let total: usize = attachments.iter().map(|a| a.data.len()).sum();
            if total > MAX_ATTACHMENTS {
                return Err(EngineError::Invalid(format!(
                    "The attachments are {} MB together. Most mail servers take at most 25 MB.",
                    total.div_ceil(1_048_576)
                )));
            }
            let composed =
                rustle_protocol::smtp::compose(&acc.config.display_name, &acc.config.email, &draft, &attachments)
                    .map_err(|e| EngineError::Invalid(e.to_string().replace("smtp: ", "")))?;
            let (message, raw) = (composed.message, composed.sent_copy);
            let creds = self.credentials.credentials(&acc).await?;
            if let Err(e) = self.backend.send(&acc, &creds, message).await {
                if e.is_auth() {
                    self.credentials.invalidate(account);
                }
                return Err(e);
            }
            info!(bytes = raw.len(), attachments = attachments.len(), "message sent");

            let provider_saves = matches!(acc.config.provider, Provider::Gmail | Provider::Microsoft);
            let sent_folder = self
                .store
                .list_folders(account)?
                .into_iter()
                .find(|f| f.role == Some(FolderRole::Sent))
                .map(|f| f.path);
            let saved_copy = match (provider_saves, sent_folder) {
                (false, Some(path)) => {
                    let result = self
                        .run(account, |s| {
                            let (path, raw) = (path.clone(), raw.clone());
                            Box::pin(async move { s.append(&path, &raw, &["\\Seen"]).await })
                        })
                        .await;
                    match result {
                        Ok(()) => true,
                        Err(e) => {
                            warn!(error = %e, "sent, but could not save a copy in Sent");
                            false
                        }
                    }
                }
                (false, None) => {
                    warn!("no Sent folder found; no copy saved");
                    false
                }
                (true, _) => false,
            };

            if let Some(original) = draft.replying_to
                && let Err(e) =
                    self.set_flags(original, FlagChange { answered: Some(true), ..Default::default() }).await
            {
                warn!(error = %e, "could not mark the original as answered");
            }
            Ok(SendReport { saved_copy })
        }
        .instrument(span)
        .await
    }
}

/// Where a delete or move goes on the server.
enum Target {
    Folder(String),
    Expunge,
}

impl SessionPool {
    /// Move messages to another folder of the same account.
    pub async fn move_messages(&self, ids: &[MessageId], dest: FolderId) -> Result<AccountId, EngineError> {
        let dest_folder = self.store.folder(dest)?;
        self.relocate(ids, dest_folder.account_id, |_| Target::Folder(dest_folder.path.clone())).await
    }

    /// Delete messages: move them to Trash, or delete for good when they are
    /// already in Trash or the account has no Trash folder.
    pub async fn delete_messages(&self, ids: &[MessageId]) -> Result<AccountId, EngineError> {
        let Some(first) = ids.first() else { return Err(EngineError::Invalid("nothing selected".into())) };
        let account = self.store.message_location(*first)?.account;
        let trash = self.store.list_folders(account)?.into_iter().find(|f| f.role == Some(FolderRole::Trash));
        self.relocate(ids, account, |loc| match &trash {
            Some(t) if t.id != loc.folder => Target::Folder(t.path.clone()),
            _ => Target::Expunge,
        })
        .await
    }

    /// Remove the messages from the local list right away, then do the work on the server,
    /// grouped per folder. Returns the account, which needs a sync afterwards either way.
    async fn relocate(
        &self,
        ids: &[MessageId],
        account: AccountId,
        target: impl Fn(&MessageLocation) -> Target,
    ) -> Result<AccountId, EngineError> {
        let mut groups: Vec<(MessageLocation, Vec<u32>)> = Vec::new();
        for id in ids {
            let loc = self.store.message_location(*id)?;
            if loc.account != account {
                return Err(EngineError::Invalid("messages can only move within one account".into()));
            }
            match groups.iter_mut().find(|(l, _)| l.folder == loc.folder) {
                Some((_, uids)) => uids.push(loc.uid),
                None => {
                    let uid = loc.uid;
                    groups.push((loc, vec![uid]));
                }
            }
        }
        for (loc, uids) in &groups {
            if let Target::Folder(path) = target(loc)
                && path == loc.folder_path
            {
                continue;
            }
            self.store.delete_uids(loc.folder, uids)?;
        }
        let span = info_span!("relocate", %account, count = ids.len());
        async {
            for (loc, uids) in groups {
                let t = target(&loc);
                if matches!(&t, Target::Folder(p) if *p == loc.folder_path) {
                    continue;
                }
                self.run(account, |s| {
                    let (loc, uids) = (loc.clone(), uids.clone());
                    let t = match &t {
                        Target::Folder(p) => Target::Folder(p.clone()),
                        Target::Expunge => Target::Expunge,
                    };
                    Box::pin(async move {
                        let status = s.open_write(&loc.folder_path).await?;
                        check_validity(&loc, status.uid_validity)?;
                        match t {
                            Target::Folder(dest) => s.move_messages(&uids, &dest).await,
                            Target::Expunge => s.expunge_messages(&uids).await,
                        }
                    })
                })
                .await?;
                info!(from = %folder_label(&loc.folder_path), count = uids.len(), "messages relocated");
            }
            Ok(account)
        }
        .instrument(span)
        .await
    }
}

fn check_validity(loc: &MessageLocation, server: u32) -> Result<(), EngineError> {
    match loc.uid_validity {
        Some(v) if v != server => Err(EngineError::Server("folder changed on the server; sync first".into())),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_change_lists() {
        let c = FlagChange { seen: Some(true), flagged: Some(false), answered: None };
        assert_eq!(c.imap_lists(), (vec!["\\Seen"], vec!["\\Flagged"]));
        let f = c.apply(Flags { flagged: true, ..Default::default() });
        assert!(f.seen && !f.flagged);
        assert_eq!(FlagChange::default().imap_lists(), (vec![], vec![]));
    }

    /// Review finding: a sync that ran across a new sign-in (or removal, or closing)
    /// put its old connection back, and the next sync used it.
    #[tokio::test]
    async fn a_sync_connection_is_not_kept_across_sign_in_or_closing() {
        use rustle_accounts::{MemorySecrets, OAuthClients, StoredCredentials, preset};
        let store = Store::open_in_memory().unwrap();
        let account = store.insert_account(&preset(Provider::Telenet, "me@telenet.be", "Me")).unwrap();
        let server = crate::fake::FakeBackend::new();
        let creds = Arc::new(StoredCredentials::new(Arc::new(MemorySecrets::default()), OAuthClients::default()));
        let pool = SessionPool::new(store.clone(), Arc::new(server.clone()), creds);
        let acc = store.get_account(account).unwrap();
        let fresh =
            || async { server.connect(&acc, &rustle_accounts::Credentials::Password("pw".into())).await.unwrap() };

        let ticket = pool.take_for_sync(account).await;
        pool.keep_for_sync(account, ticket, fresh().await).await;
        assert!(pool.take_for_sync(account).await.session.is_some(), "kept when nothing happened");

        let ticket = pool.take_for_sync(account).await;
        pool.forget(account).await;
        pool.keep_for_sync(account, ticket, fresh().await).await;
        assert!(pool.take_for_sync(account).await.session.is_none(), "signed in again meanwhile");

        let ticket = pool.take_for_sync(account).await;
        pool.close_all().await;
        pool.keep_for_sync(account, ticket, fresh().await).await;
        assert!(pool.take_for_sync(account).await.session.is_none(), "closing meanwhile");
    }
}
