//! Things the user does to one message: open it, mark it read, flag it.
//!
//! Connections are kept open per account in a [`SessionPool`], so clicking
//! through messages doesn't log in every time.

use std::collections::HashMap;
use std::sync::Arc;

use rustle_accounts::CredentialSource;
use rustle_domain::folder_label;
use rustle_domain::{
    AccountId, FolderId, FolderRole, MessageId, MessageLocation, OutgoingAttachment, OutgoingDraft, Provider,
};
use rustle_storage::Store;
use tokio::sync::Mutex;
use tracing::{Instrument, debug, info, info_span, warn};

use crate::EngineError;
use crate::backend::{MailBackend, MailSession};

mod flags;

use flags::FlagQueue;
pub use flags::{BulkFlagReport, FlagChange, StartedBulkFlags, StartedFlags};

pub struct SessionPool {
    pub(crate) store: Store,
    backend: Arc<dyn MailBackend>,
    credentials: Arc<dyn CredentialSource>,
    waiting: Mutex<Waiting>,
    /// Who may use a connection now. With both in use the next one waits its turn instead
    /// of logging in again: a run of quick logins looks like an attack to a mail server.
    turns: std::sync::Mutex<HashMap<AccountId, Arc<tokio::sync::Semaphore>>>,
    /// Flag changes on their way to the server.
    flags: Arc<FlagQueue>,
    /// The connection of each account's last timed sync, kept for the next one.
    /// Separate from the pooled ones, so a long sync never holds up a click.
    sync_kept: Mutex<HashMap<AccountId, Box<dyn MailSession>>>,
    /// Raised by `forget` (per account) and `close_all` (for all). A sync that ran
    /// across one of those (sign-in, removal, closing) does not keep its connection.
    sync_generation: Mutex<(u64, HashMap<AccountId, u64>)>,
    /// Mail taken out here whose move or delete is still on its way to the server.
    leaving: Arc<crate::Leaving>,
}

/// What [`SessionPool::take_for_sync`] gives: the kept connection, and a ticket
/// that says whether the connection may be kept again afterwards.
pub(crate) struct SyncTicket {
    pub session: Option<Box<dyn MailSession>>,
    generation: (u64, u64),
}

/// The connections nobody uses right now.
#[derive(Default)]
struct Waiting {
    idle: HashMap<AccountId, Vec<Pooled>>,
    /// Counts [`SessionPool::forget`] per account, so a connection that was in use then is not kept.
    forgotten: HashMap<AccountId, u64>,
    /// The program is closing: a connection that comes back now is logged out.
    closed: bool,
}

struct Pooled {
    session: Box<dyn MailSession>,
    since: tokio::time::Instant,
    /// Uses in a row that ended in an error although the connection still answered.
    strikes: u8,
}

/// A connection that keeps answering "are you there" but fails this many uses in a row
/// is not kept: some servers leave a session half alive.
const STRIKES_BEFORE_DROP: u8 = 2;

/// A connection taken from the pool, or made for it.
struct Taken {
    session: Box<dyn MailSession>,
    /// It was used before, so the server may have closed it since.
    reused: bool,
    /// How often the account was forgotten when it was taken.
    taken_at: u64,
    strikes: u8,
    /// It sat unused for a while before this. A server can let such a session go stale:
    /// it still answers "are you there", and says BAD to everything else.
    quiet: bool,
}

/// Connections the pool keeps per account. Two, so that a slow step (a big download, the
/// look at Trash after a delete) does not hold up the next click.
const CONNECTIONS_PER_ACCOUNT: u32 = 2;

/// A connection that sat unused for longer is asked "are you there" before it is used.
/// After the computer slept, a dead one would otherwise hold up a click until it times out.
const QUIET_BEFORE_ASKING: std::time::Duration = std::time::Duration::from_secs(30);

impl SessionPool {
    pub fn new(store: Store, backend: Arc<dyn MailBackend>, credentials: Arc<dyn CredentialSource>) -> Self {
        Self {
            store,
            backend,
            credentials,
            waiting: Default::default(),
            turns: Default::default(),
            flags: Default::default(),
            sync_kept: Mutex::new(HashMap::new()),
            sync_generation: Mutex::new((0, HashMap::new())),
            leaving: Default::default(),
        }
    }

    /// Share the syncs' [`crate::Leaving`], so they leave out what a move took out here.
    pub fn with_leaving(mut self, leaving: Arc<crate::Leaving>) -> Self {
        self.leaving = leaving;
        self
    }

    /// A connection for this account: one from the pool, or a new login.
    async fn checkout(&self, account: AccountId) -> Result<Taken, EngineError> {
        loop {
            let (pooled, taken_at) = {
                let mut waiting = self.waiting.lock().await;
                let taken_at = waiting.forgotten.get(&account).copied().unwrap_or(0);
                (waiting.idle.get_mut(&account).and_then(Vec::pop), taken_at)
            };
            let Some(Pooled { mut session, since, strikes }) = pooled else {
                let session = self.connect_fresh(account).await?;
                return Ok(Taken { session, reused: false, taken_at, strikes: 0, quiet: false });
            };
            let quiet = since.elapsed() >= QUIET_BEFORE_ASKING;
            if !quiet || session.is_alive().await {
                return Ok(Taken { session, reused: true, taken_at, strikes, quiet });
            }
            debug!(%account, "a pooled connection was closed while it waited");
        }
    }

    /// Log in anew, whatever is waiting in the pool.
    async fn connect_fresh(&self, account: AccountId) -> Result<Box<dyn MailSession>, EngineError> {
        let acc = self.store.get_account(account)?;
        let creds = self.credentials.credentials(&acc).await?;
        match self.backend.connect(&acc, &creds).await {
            Ok(s) => {
                debug!(%account, "new pooled connection");
                Ok(s)
            }
            Err(e) => {
                if e.is_auth() {
                    self.credentials.invalidate(account);
                }
                Err(e)
            }
        }
    }

    /// Put a connection back for the next user. One from before a `forget` (the account
    /// signed in again or was removed meanwhile) or the close is logged out instead, and
    /// so is one that failed too often in a row.
    async fn checkin(&self, account: AccountId, session: Box<dyn MailSession>, taken_at: u64, strikes: u8) {
        if strikes < STRIKES_BEFORE_DROP {
            let mut waiting = self.waiting.lock().await;
            if !waiting.closed && waiting.forgotten.get(&account).copied().unwrap_or(0) == taken_at {
                let since = tokio::time::Instant::now();
                waiting.idle.entry(account).or_default().push(Pooled { session, since, strikes });
                return;
            }
        }
        debug!(%account, strikes, "connection not kept, logged out");
        session.logout().await;
    }

    /// Run `op` on a pooled connection. A reused connection that turns out to be gone
    /// (the server may have closed it) is replaced once with a fresh one.
    ///
    /// With both connections of the account in use this waits for one. That wait ends: a
    /// read or write that makes no progress fails after the connection's time limit
    /// (`rustle_protocol::timeout::IdleTimeout`), and the turn is given back.
    pub(crate) async fn run<T, F>(&self, account: AccountId, op: F) -> Result<T, EngineError>
    where
        F: for<'a> Fn(&'a mut dyn MailSession) -> futures::future::BoxFuture<'a, Result<T, EngineError>>,
    {
        self.run_with(account, 1, op).await
    }

    /// Like [`Self::run`], with no other connection of this pool open for the account
    /// meanwhile. For removing or renaming a folder: a server can refuse that while another
    /// connection still has the folder open. (A sync or the inbox watch has a connection of
    /// its own; this does not wait for those.)
    ///
    /// While this waits for a connection that is in use, the account's other actions wait
    /// behind it, also when the second connection is free. That is meant: letting them
    /// pass could keep a rename waiting for ever, and the wait ends with the step that
    /// is running (a step that gets no answer times out).
    async fn run_alone<T, F>(&self, account: AccountId, op: F) -> Result<T, EngineError>
    where
        F: for<'a> Fn(&'a mut dyn MailSession) -> futures::future::BoxFuture<'a, Result<T, EngineError>>,
    {
        self.run_with(account, CONNECTIONS_PER_ACCOUNT, op).await
    }

    async fn run_with<T, F>(&self, account: AccountId, turns_needed: u32, op: F) -> Result<T, EngineError>
    where
        F: for<'a> Fn(&'a mut dyn MailSession) -> futures::future::BoxFuture<'a, Result<T, EngineError>>,
    {
        self.run_noting_login(account, turns_needed, op).await.0
    }

    /// Like [`Self::run_with`], and says whether the error came from logging in.
    async fn run_noting_login<T, F>(
        &self,
        account: AccountId,
        turns_needed: u32,
        op: F,
    ) -> (Result<T, EngineError>, bool)
    where
        F: for<'a> Fn(&'a mut dyn MailSession) -> futures::future::BoxFuture<'a, Result<T, EngineError>>,
    {
        let turns = self
            .turns
            .lock()
            .unwrap()
            .entry(account)
            .or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(CONNECTIONS_PER_ACCOUNT as usize)))
            .clone();
        // Never closed, so this cannot fail; the turns are given back when this function ends.
        let _turns = turns.acquire_many_owned(turns_needed).await.ok();
        let Taken { mut session, reused, taken_at, strikes, quiet } = match self.checkout(account).await {
            Ok(taken) => taken,
            Err(e) => return (Err(e), true),
        };
        if turns_needed == CONNECTIONS_PER_ACCOUNT {
            // Every turn is ours, so what still waits in the pool is all there is: close it.
            let others = self.waiting.lock().await.idle.remove(&account).unwrap_or_default();
            for other in others {
                other.session.logout().await;
            }
        }
        let error = match op(session.as_mut()).await {
            Ok(v) => {
                self.checkin(account, session, taken_at, 0).await;
                return (Ok(v), false);
            }
            Err(e) if e.is_auth() => return (Err(e), false),
            Err(e) => e,
        };
        // Something went wrong here (the store, a folder that changed): the connection has
        // nothing to do with it. Or the server said no: then the connection is asked whether
        // it is still there. Only "I do not understand" (BAD) counts against it: a session
        // gone stale answers everything that way, a plain no is about the request.
        let from_server = matches!(error, EngineError::Server(_) | EngineError::NotUnderstood(_));
        // "Not understood" as the first answer after a quiet spell: the session went stale
        // on the server. A new login does the work, as for a connection that is gone. On a
        // connection used a moment ago it is about the command, and costs no login.
        let stale = quiet && matches!(error, EngineError::NotUnderstood(_));
        if !stale && !error.connection_lost() && (!from_server || session.is_alive().await) {
            // "In a row": a no that made sense shows the session is in step again.
            let strikes = match error {
                EngineError::NotUnderstood(_) => strikes + 1,
                EngineError::Server(_) => 0,
                _ => strikes,
            };
            self.checkin(account, session, taken_at, strikes).await;
            return (Err(error), false);
        }
        drop(session);
        if !reused {
            return (Err(error), false);
        }
        debug!(%error, "pooled connection was gone, retrying on a fresh one");
        // The account may have signed in again meanwhile: the new connection is of now.
        let taken_at = self.waiting.lock().await.forgotten.get(&account).copied().unwrap_or(0);
        let mut fresh = match self.connect_fresh(account).await {
            Ok(fresh) => fresh,
            Err(e) => return (Err(e), true),
        };
        let done = match op(fresh.as_mut()).await {
            Ok(v) => {
                self.checkin(account, fresh, taken_at, 0).await;
                Ok(v)
            }
            Err(e) => {
                if !e.is_auth() && !e.connection_lost() && fresh.is_alive().await {
                    let strike = u8::from(matches!(e, EngineError::NotUnderstood(_)));
                    self.checkin(account, fresh, taken_at, strike).await;
                }
                Err(e)
            }
        };
        (done, false)
    }

    /// Sync just these folders over the pooled connection. After a delete or move this
    /// looks at the folder the mail landed in; a login of its own for each one made a
    /// run of deletes look like an attack to the mail server.
    ///
    /// Each folder is a step of its own, so one that breaks its connection does not take
    /// the others with it. An error comes back only when no folder could be read.
    pub async fn refresh_folders(
        &self,
        account: AccountId,
        folders: &[rustle_domain::FolderId],
        opts: &crate::sync::SyncOptions,
    ) -> Result<crate::sync::SyncReport, EngineError> {
        let span = tracing::info_span!("refresh_folders", %account, count = folders.len());
        async {
            let mut report = crate::sync::SyncReport::default();
            let mut first_error = None;
            for folder in folders {
                let one = self
                    .run(account, |session| {
                        let (store, folder, opts) = (self.store.clone(), [*folder], opts.clone());
                        Box::pin(async move {
                            let report = crate::sync::sync_folders_on(&store, session, &folder, &opts).await?;
                            // Handed on as an error, so it counts against the connection.
                            match report.not_understood {
                                Some(text) => Err(EngineError::NotUnderstood(text)),
                                None => Ok(report),
                            }
                        })
                    })
                    .await;
                match one {
                    Ok(r) => report.merge(r),
                    Err(e) if e.is_auth() => return Err(e),
                    Err(e) => {
                        warn!(folder_id = folder.0, error = %e, "folder refresh failed");
                        if e.connection_lost() {
                            report.lost_folders.push(*folder);
                        }
                        report.folder_errors.push((format!("folder {}", folder.0), e.to_string()));
                        first_error.get_or_insert(e);
                    }
                }
            }
            match first_error {
                Some(e) if report.folders == 0 && report.folder_errors.len() == folders.len() => Err(e),
                _ => Ok(report),
            }
        }
        .instrument(span)
        .await
    }

    /// Drop the pooled connections of one account (after sign-in or removal). One that is
    /// in use right now is logged out when it comes back.
    pub async fn forget(&self, account: AccountId) {
        self.forget_unreachable(account);
        *self.sync_generation.lock().await.1.entry(account).or_default() += 1;
        let sessions = {
            let mut waiting = self.waiting.lock().await;
            *waiting.forgotten.entry(account).or_default() += 1;
            waiting.idle.remove(&account).unwrap_or_default()
        };
        let kept = self.sync_kept.lock().await.remove(&account);
        for session in sessions.into_iter().map(|pooled| pooled.session).chain(kept) {
            session.logout().await;
        }
    }

    /// Close every pooled connection. One that is in use right now is logged out when it comes back.
    pub async fn close_all(&self) {
        self.sync_generation.lock().await.0 += 1;
        let mut sessions: Vec<_> = {
            let mut waiting = self.waiting.lock().await;
            waiting.closed = true;
            waiting.idle.drain().flat_map(|(_, s)| s).map(|pooled| pooled.session).collect()
        };
        sessions.extend(self.sync_kept.lock().await.drain().map(|(_, s)| s));
        for session in sessions {
            session.logout().await;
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
}

/// So one command to the server never gets too long.
const UIDS_PER_COMMAND: usize = 500;

impl SessionPool {
    /// Mark every unread message of a folder as read.
    pub async fn mark_folder_read(&self, folder: FolderId) -> BulkFlagReport {
        let started = self.start_mark_folder_read(folder);
        self.send_flags_many(started).await
    }

    /// The first half of [`Self::mark_folder_read`], without waiting (see [`Self::start_flags`]).
    pub fn start_mark_folder_read(&self, folder: FolderId) -> StartedBulkFlags {
        self.start_bulk(flags::BulkMails::UnreadIn(folder), FlagChange { seen: Some(true), ..Default::default() })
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
            let _leaving = self.leaving.start(folder, &local);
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
            let inbox = self
                .store
                .list_folders(f.account_id)?
                .iter()
                .find(|i| i.role == Some(FolderRole::Inbox))
                .map_or_else(|| "INBOX".to_string(), |i| i.path.clone());
            let asked = Arc::new(std::sync::atomic::AtomicBool::new(false));
            self.run_alone(f.account_id, |s| {
                let (from, to, inbox, asked) = (f.path.clone(), path.clone(), inbox.clone(), asked.clone());
                Box::pin(async move {
                    // A second try after the rename was sent and its connection lost: it
                    // may have got through. Only then; a first try that never got that far
                    // says nothing about a folder with the new name on the server.
                    if asked.load(std::sync::atomic::Ordering::SeqCst) {
                        let there = s.list_folders().await?;
                        if !there.iter().any(|f| f.path == from) && there.iter().any(|f| f.path == to) {
                            return Ok(());
                        }
                    }
                    // Servers refuse to rename the folder a connection has open.
                    s.examine(&inbox).await?;
                    asked.store(true, std::sync::atomic::Ordering::SeqCst);
                    s.rename_folder(&from, &to).await
                })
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
            // A second try on a new connection finds the mail already moved: the first count stands.
            let moved = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let asked = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let messages = self
                .run_alone(f.account_id, |s| {
                    let (path, inbox, moved, asked) = (f.path.clone(), inbox.clone(), moved.clone(), asked.clone());
                    let trash = trash.map(|t| t.path.clone());
                    let selectable = f.selectable;
                    Box::pin(async move {
                        // A second try after the delete was sent and its connection lost: it
                        // may have got through. Only then; a folder that is gone for another
                        // reason (renamed elsewhere) is not our work, and the server says so.
                        if asked.load(std::sync::atomic::Ordering::SeqCst)
                            && !s.list_folders().await?.iter().any(|f| f.path == path)
                        {
                            return Ok(moved.load(std::sync::atomic::Ordering::SeqCst));
                        }
                        let mut count = 0;
                        if selectable {
                            s.select(&path).await?;
                            let uids = s.all_uids().await?;
                            if let Some(trash) = &trash {
                                for chunk in uids.chunks(UIDS_PER_COMMAND) {
                                    s.move_messages(chunk, trash).await?;
                                    moved.fetch_add(chunk.len(), std::sync::atomic::Ordering::SeqCst);
                                }
                                count = moved.load(std::sync::atomic::Ordering::SeqCst);
                            } else {
                                count = uids.len();
                                moved.store(count, std::sync::atomic::Ordering::SeqCst);
                            }
                            // Servers refuse to delete the folder a connection has open.
                            s.examine(&inbox).await?;
                        }
                        asked.store(true, std::sync::atomic::Ordering::SeqCst);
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
        self.send_then(account, draft, || {}).await
    }

    /// [`Self::send`], with `gone_out` called the moment the mail server has taken the
    /// message. The copy in Sent and the answered mark come after that and can wait for a
    /// connection that is in use; whoever keeps track of the message must not wait with them.
    pub async fn send_then(
        &self,
        account: AccountId,
        draft: OutgoingDraft,
        gone_out: impl FnOnce() + Send,
    ) -> Result<SendReport, EngineError> {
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
            gone_out();

            let provider_saves = matches!(acc.config.provider, Provider::Gmail | Provider::Microsoft);
            // From here on nothing is an error any more: the mail went out.
            let sent_folder = self
                .store
                .list_folders(account)
                .unwrap_or_else(|e| {
                    warn!(error = %e, "sent, but the folders could not be read; no copy saved");
                    Vec::new()
                })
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
        // Dropped when this ends, done or failed: until then a sync leaves this mail out.
        let mut _leaving = Vec::new();
        for (loc, uids) in &groups {
            if let Target::Folder(path) = target(loc)
                && path == loc.folder_path
            {
                continue;
            }
            _leaving.push(self.leaving.start(loc.folder, uids));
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
