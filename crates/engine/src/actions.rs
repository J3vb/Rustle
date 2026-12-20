//! Things the user does to one message: open it, mark it read, flag it.
//!
//! Connections are kept open per account in a [`SessionPool`], so clicking
//! through messages doesn't log in every time.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError};

use futures::future::BoxFuture;
use rustle_accounts::CredentialSource;
use rustle_domain::folder_label;
use rustle_domain::{
    AccountId, FolderId, FolderRole, MessageId, MessageLocation, OutgoingAttachment, OutgoingDraft, Provider,
    ServerConfig,
};
use rustle_storage::Store;
use tokio::sync::Mutex;
use tracing::{Instrument, debug, info, info_span, warn};

use crate::EngineError;
use crate::backend::{MailBackend, MailSession};

mod flags;
pub(crate) mod folders;

use flags::FlagQueue;
pub use flags::{BulkFlagReport, FlagChange, StartedBulkFlags, StartedFlags};
pub use folders::FolderEdit;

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
    /// The connection of each account's last timed sync, plus generation counters and closing
    /// flag under one mutex so `evict`/`close_all` can never race with `keep_for_sync`.
    sync_sessions: Mutex<SyncSessions>,
    /// The end of the last server-draft job; the next one waits for it (see `server_drafts`).
    pub(crate) draft_line: crate::server_drafts::DraftLine,
    /// Mail taken out here whose move or delete is still on its way to the server.
    leaving: Arc<crate::Leaving>,
}

/// Sync-kept connections plus their generation/closed state guarded by a single lock.
#[derive(Default)]
struct SyncSessions {
    kept: HashMap<AccountId, (ServerConfig, Box<dyn MailSession>)>,
    global_gen: u64,
    account_gen: HashMap<AccountId, u64>,
    closed: bool,
}

impl SyncSessions {
    fn generation(&self, account: AccountId) -> (u64, u64) {
        (self.global_gen, self.account_gen.get(&account).copied().unwrap_or(0))
    }
}

/// What [`SessionPool::take_for_sync`] gives: the kept connection, and a ticket
/// that says whether the connection may be kept again afterwards.
pub(crate) struct SyncTicket {
    pub session: Option<Box<dyn MailSession>>,
    server: Option<ServerConfig>,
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
    server: ServerConfig,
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
    server: ServerConfig,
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
            sync_sessions: Mutex::new(SyncSessions::default()),
            draft_line: Default::default(),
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
                if waiting.closed {
                    return Err(EngineError::Lost("engine is closing".into()));
                }
                let taken_at = waiting.forgotten.get(&account).copied().unwrap_or(0);
                (waiting.idle.get_mut(&account).and_then(Vec::pop), taken_at)
            };
            let Some(Pooled { mut session, since, strikes, server }) = pooled else {
                let (session, server) = self.connect_fresh(account).await?;
                return Ok(Taken { server, session, reused: false, taken_at, strikes: 0, quiet: false });
            };
            if self.store.get_account(account)?.config.imap != server {
                continue;
            }
            let quiet = since.elapsed() >= QUIET_BEFORE_ASKING;
            if !quiet || session.is_alive().await {
                return Ok(Taken { server, session, reused: true, taken_at, strikes, quiet });
            }
            debug!(%account, "a pooled connection was closed while it waited");
        }
    }

    /// Log in anew, whatever is waiting in the pool.
    async fn connect_fresh(&self, account: AccountId) -> Result<(Box<dyn MailSession>, ServerConfig), EngineError> {
        let acc = self.store.get_account(account)?;
        let creds = self.credentials.credentials(&acc).await?;
        match self.backend.connect(&acc, &creds).await {
            Ok(s) => {
                debug!(%account, "new pooled connection");
                Ok((s, acc.config.imap))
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
    async fn checkin(
        &self,
        account: AccountId,
        server: ServerConfig,
        session: Box<dyn MailSession>,
        taken_at: u64,
        strikes: u8,
    ) {
        if strikes < STRIKES_BEFORE_DROP {
            let mut waiting = self.waiting.lock().await;
            if !waiting.closed && waiting.forgotten.get(&account).copied().unwrap_or(0) == taken_at {
                let since = tokio::time::Instant::now();
                waiting.idle.entry(account).or_default().push(Pooled { server, session, since, strikes });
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
        F: for<'a> Fn(&'a mut dyn MailSession) -> BoxFuture<'a, Result<T, EngineError>>,
    {
        self.run_with(account, 1, op).await
    }

    /// For operations such as APPEND and COPY where losing the acknowledgement makes
    /// another attempt unsafe. The failed connection is discarded as usual.
    pub(crate) async fn run_once<T, F>(&self, account: AccountId, op: F) -> Result<T, EngineError>
    where
        F: for<'a> Fn(&'a mut dyn MailSession) -> BoxFuture<'a, Result<T, EngineError>>,
    {
        self.run_pooled(account, 1, false, move |s, _| op(s)).await.0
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
        F: for<'a> Fn(&'a mut dyn MailSession) -> BoxFuture<'a, Result<T, EngineError>>,
    {
        self.run_with(account, CONNECTIONS_PER_ACCOUNT, op).await
    }

    async fn run_with<T, F>(&self, account: AccountId, turns_needed: u32, op: F) -> Result<T, EngineError>
    where
        F: for<'a> Fn(&'a mut dyn MailSession) -> BoxFuture<'a, Result<T, EngineError>>,
    {
        self.run_pooled(account, turns_needed, true, move |s, _| op(s)).await.0
    }

    /// Pass the endpoint used to log in to each attempt, including a retry.
    /// The second return value says whether logging in failed.
    async fn run_pooled<T, F>(
        &self,
        account: AccountId,
        turns_needed: u32,
        retry: bool,
        op: F,
    ) -> (Result<T, EngineError>, bool)
    where
        F: for<'a> Fn(&'a mut dyn MailSession, &'a ServerConfig) -> BoxFuture<'a, Result<T, EngineError>>,
    {
        let turns = self
            .turns
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(account)
            .or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(CONNECTIONS_PER_ACCOUNT as usize)))
            .clone();
        // Never closed, so this cannot fail; the turns are given back when this function ends.
        let _turns = turns.acquire_many_owned(turns_needed).await.ok();
        let Taken { mut session, server, reused, taken_at, strikes, quiet } = match self.checkout(account).await {
            Ok(taken) => taken,
            Err(e) => return (Err(e), true),
        };
        if turns_needed == CONNECTIONS_PER_ACCOUNT {
            // Every turn is ours, so what still waits in the pool (and any idle sync session)
            // is closed so the server doesn't refuse folder rename/delete on an open folder.
            let mut others: Vec<_> = self
                .waiting
                .lock()
                .await
                .idle
                .remove(&account)
                .unwrap_or_default()
                .into_iter()
                .map(|p| p.session)
                .collect();
            if let Some((_, kept)) = self.sync_sessions.lock().await.kept.remove(&account) {
                others.push(kept);
            }
            for other in others {
                other.logout().await;
            }
        }
        let error = match op(session.as_mut(), &server).await {
            Ok(v) => {
                self.checkin(account, server, session, taken_at, 0).await;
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
            self.checkin(account, server, session, taken_at, strikes).await;
            return (Err(error), false);
        }
        drop(session);
        if !reused || !retry {
            return (Err(error), false);
        }
        debug!(%error, "pooled connection was gone, retrying on a fresh one");
        // The account may have signed in again or the engine may be closing meanwhile.
        let taken_at = {
            let waiting = self.waiting.lock().await;
            if waiting.closed {
                return (Err(EngineError::Lost("engine is closing".into())), true);
            }
            waiting.forgotten.get(&account).copied().unwrap_or(0)
        };
        let (mut fresh, fresh_server) = match self.connect_fresh(account).await {
            Ok(fresh) => fresh,
            Err(e) => return (Err(e), true),
        };
        if fresh_server != server {
            return (Err(EngineError::Invalid("Incoming server changed. Sync and try again.".into())), false);
        }
        let done = match op(fresh.as_mut(), &fresh_server).await {
            Ok(v) => {
                self.checkin(account, server, fresh, taken_at, 0).await;
                Ok(v)
            }
            Err(e) => {
                if !e.is_auth() && !e.connection_lost() && fresh.is_alive().await {
                    let strike = u8::from(matches!(e, EngineError::NotUnderstood(_)));
                    self.checkin(account, server, fresh, taken_at, strike).await;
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

    /// Immediately evict all idle/kept sessions for `account` and bump its generation so
    /// in-flight connections won't be returned to the pool. Caller decides whether to await
    /// `logout()` inline or in a detached task.
    pub(crate) async fn evict(&self, account: AccountId) -> Vec<Box<dyn MailSession>> {
        self.forget_unreachable(account);
        let kept = {
            let mut sync = self.sync_sessions.lock().await;
            *sync.account_gen.entry(account).or_default() += 1;
            sync.kept.remove(&account).map(|(_, session)| session)
        };
        let sessions = {
            let mut waiting = self.waiting.lock().await;
            *waiting.forgotten.entry(account).or_default() += 1;
            waiting.idle.remove(&account).unwrap_or_default()
        };
        sessions.into_iter().map(|pooled| pooled.session).chain(kept).collect()
    }

    /// Drop the pooled connections of one account (after sign-in or removal). One that is
    /// in use right now is logged out when it comes back.
    pub async fn forget(&self, account: AccountId) {
        for session in self.evict(account).await {
            session.logout().await;
        }
    }

    /// Close every pooled connection. One that is in use right now is logged out when it comes back.
    pub async fn close_all(&self) {
        let mut sessions: Vec<_> = {
            let mut waiting = self.waiting.lock().await;
            waiting.closed = true;
            waiting.idle.drain().flat_map(|(_, s)| s).map(|pooled| pooled.session).collect()
        };
        {
            let mut sync = self.sync_sessions.lock().await;
            sync.closed = true;
            sync.global_gen += 1;
            sessions.extend(sync.kept.drain().map(|(_, (_, s))| s));
        }
        for session in sessions {
            session.logout().await;
        }
    }

    /// The connection the account's last sync left, if any.
    pub(crate) async fn take_for_sync(&self, account: AccountId) -> SyncTicket {
        let mut sync = self.sync_sessions.lock().await;
        let generation = sync.generation(account);
        let server = self.store.get_account(account).ok().map(|a| a.config.imap);
        let session = sync
            .kept
            .remove(&account)
            .filter(|(old, _)| !sync.closed && Some(old) == server.as_ref())
            .map(|(_, session)| session);
        SyncTicket { session, server, generation }
    }

    /// Keep a sync's connection for the account's next sync.
    pub(crate) async fn keep_for_sync(&self, account: AccountId, ticket: SyncTicket, session: Box<dyn MailSession>) {
        // Check account existence first; then check generation & closed atomically with insert.
        let Some(server) = ticket.server else { return };
        let current = self.store.get_account(account).is_ok_and(|a| a.config.imap == server);
        let to_logout = {
            let mut sync = self.sync_sessions.lock().await;
            if !current || sync.closed || sync.generation(account) != ticket.generation {
                Some(session)
            } else {
                sync.kept.insert(account, (server, session)).map(|(_, old)| old)
            }
        };
        if let Some(old) = to_logout {
            debug!(%account, "sync connection not kept");
            old.logout().await;
        }
    }

    /// Download and cache the full message. Does nothing if it is cached already.
    pub async fn fetch_body(&self, message: MessageId) -> Result<(), EngineError> {
        // Only whether it is there: the stored mail can be big and is encrypted.
        if self.store.has_body(message)? {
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
            let store = self.store.clone();
            match tokio::task::spawn_blocking(move || crate::search::index_one(&store, message, &raw)).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => warn!(error = %e, "could not make message searchable"),
                Err(e) => warn!(error = %e, "search indexing task failed"),
            }
            Ok(())
        }
        .instrument(span)
        .await
    }
}

/// So one command to the server never gets too long.
pub(super) const UIDS_PER_COMMAND: usize = 500;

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
}

/// What happened after a message went out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SendReport {
    /// A copy was put in the Sent folder by Rustle (Gmail and Outlook do this themselves).
    pub saved_copy: bool,
    /// Rustle had to save the copy and could not (or found no Sent folder): the mail went
    /// out, but there is no copy of it in Sent.
    pub copy_failed: bool,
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

/// Read the files picked in the compose screen without ever reading more than `max_bytes`
/// total into memory.
pub(crate) async fn read_files(
    paths: &[std::path::PathBuf],
    max_bytes: usize,
) -> Result<Vec<OutgoingAttachment>, EngineError> {
    use tokio::io::AsyncReadExt;
    let mut out = Vec::new();
    let mut remaining = max_bytes;
    for path in paths {
        let filename =
            path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "attachment".into());
        let meta = tokio::fs::metadata(path)
            .await
            .map_err(|e| EngineError::Invalid(format!("Could not read {filename}: {e}")))?;
        if meta.len() > remaining as u64 {
            let over = (max_bytes - remaining) as u64 + meta.len();
            return Err(EngineError::Invalid(format!(
                "The attachments are {} MB together. Most mail servers take at most 25 MB.",
                over.div_ceil(1_048_576)
            )));
        }
        let file = tokio::fs::File::open(path)
            .await
            .map_err(|e| EngineError::Invalid(format!("Could not read {filename}: {e}")))?;
        let mut data = Vec::with_capacity((meta.len() as usize).min(remaining));
        let limit = (remaining as u64).saturating_add(1);
        file.take(limit)
            .read_to_end(&mut data)
            .await
            .map_err(|e| EngineError::Invalid(format!("Could not read {filename}: {e}")))?;
        if data.len() > remaining {
            let over = (max_bytes - remaining).saturating_add(data.len());
            return Err(EngineError::Invalid(format!(
                "The attachments are {} MB together. Most mail servers take at most 25 MB.",
                over.div_ceil(1_048_576)
            )));
        }
        remaining -= data.len();
        let mime = rustle_protocol::mime::mime_for_name(&filename).to_string();
        out.push(OutgoingAttachment { filename, mime, data });
    }
    Ok(out)
}

impl SessionPool {
    /// Validate the addresses and attachments before accepting the message.
    pub async fn check_outgoing(&self, account: AccountId, draft: &OutgoingDraft) -> Result<(), EngineError> {
        self.prepare_outgoing(account, draft).await.map(|_| ())
    }

    /// Take a bounded copy before acknowledging the send. A scheduled message
    /// and every retry use these bytes even if a file or the original mail moves.
    pub(crate) async fn prepare_outgoing(
        &self,
        account: AccountId,
        draft: &OutgoingDraft,
    ) -> Result<Vec<OutgoingAttachment>, EngineError> {
        let acc = self.store.get_account(account)?;
        rustle_protocol::smtp::compose(&acc.config.display_name, &acc.config.email, draft, &[])
            .map_err(|e| EngineError::Invalid(e.to_string().replace("smtp: ", "")))?;
        let mut attachments = match draft.attachments_from {
            Some(src) => {
                match self.fetch_body(src).await {
                    Ok(()) => {}
                    Err(EngineError::Store(rustle_storage::StoreError::NotFound(_))) => {
                        return Err(EngineError::Invalid(
                            "The original message whose attachments were forwarded was deleted.".into(),
                        ));
                    }
                    Err(EngineError::Server(msg)) if msg.contains("no longer on the server") => {
                        return Err(EngineError::Invalid(
                            "The original message whose attachments were forwarded is no longer on the server.".into(),
                        ));
                    }
                    Err(e) => return Err(e),
                }
                let Some(raw) = self.store.get_body(src)? else {
                    return Err(EngineError::Invalid(
                        "The original message whose attachments were forwarded is no longer available.".into(),
                    ));
                };
                let parts = rustle_protocol::mime::all_attachments(&raw);
                if parts.is_empty() {
                    return Err(EngineError::Invalid("The original attachments could not be read.".into()));
                }
                parts
            }
            None => Vec::new(),
        };
        let saved = self.store.draft_attachments(&draft.saved_attachments)?;
        let existing: usize = attachments.iter().chain(&saved).map(|a| a.data.len()).sum();
        if existing > MAX_ATTACHMENTS {
            return Err(EngineError::Invalid(format!(
                "The attachments are {} MB together. Most mail servers take at most 25 MB.",
                existing.div_ceil(1_048_576)
            )));
        }
        let files = read_files(&draft.files, MAX_ATTACHMENTS - existing).await?;
        attachments.extend(rustle_domain::merge_attachments(saved, files, &draft.file_placements));
        Ok(attachments)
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
        let attachments = self.prepare_outgoing(account, &draft).await?;
        self.send_prepared(account, draft, attachments, gone_out).await
    }

    pub(crate) async fn send_prepared(
        &self,
        account: AccountId,
        draft: OutgoingDraft,
        attachments: Vec<OutgoingAttachment>,
        gone_out: impl FnOnce() + Send,
    ) -> Result<SendReport, EngineError> {
        let span = info_span!("send", %account, to = draft.to.len(), cc = draft.cc.len(), bcc = draft.bcc.len());
        async {
            let acc = self.store.get_account(account)?;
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
                        .run_once(account, |s| {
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
            let copy_failed = !provider_saves && !saved_copy;
            Ok(SendReport { saved_copy, copy_failed })
        }
        .instrument(span)
        .await
    }
}

/// Where a delete or move goes on the server.
#[derive(Clone)]
enum Target {
    Folder(rustle_domain::Folder),
    Expunge,
}

impl SessionPool {
    /// Move messages to another folder of the same account.
    pub async fn move_messages(&self, ids: &[MessageId], dest: FolderId) -> Result<AccountId, EngineError> {
        let dest_folder = self.store.folder(dest)?;
        self.relocate(ids, dest_folder.account_id, Target::Folder(dest_folder)).await
    }

    /// A normal delete is always reversible. This includes deletes from notifications.
    pub async fn delete_messages(&self, ids: &[MessageId]) -> Result<AccountId, EngineError> {
        self.delete_confirmed(ids, false).await
    }

    /// Use the exact action the user approved. Never downgrade a move to an expunge.
    pub async fn delete_confirmed(&self, ids: &[MessageId], permanent: bool) -> Result<AccountId, EngineError> {
        if ids.is_empty() {
            return Err(EngineError::Invalid("nothing selected".into()));
        }
        let mut by_account: Vec<(AccountId, Vec<MessageId>)> = Vec::new();
        for id in ids {
            let loc = self.store.message_location(*id)?;
            match by_account.iter_mut().find(|(a, _)| *a == loc.account) {
                Some((_, list)) => list.push(*id),
                None => by_account.push((loc.account, vec![*id])),
            }
        }
        let first = by_account[0].0;
        for (account, group) in by_account {
            let trash = self
                .store
                .list_folders(account)?
                .into_iter()
                .find(|f| f.role == Some(FolderRole::Trash) && f.selectable);
            for id in &group {
                let loc = self.store.message_location(*id)?;
                if permanent != trash.as_ref().is_none_or(|t| t.id == loc.folder) {
                    return Err(EngineError::Invalid("Trash changed. Sync and try again.".into()));
                }
            }
            if permanent {
                self.relocate(&group, account, Target::Expunge).await?;
            } else if let Some(t) = trash {
                self.relocate(&group, account, Target::Folder(t)).await?;
            }
        }
        Ok(first)
    }

    /// Keep the source rows and their identities until the server confirms the change.
    /// The window hides a pending delete immediately.
    async fn relocate(&self, ids: &[MessageId], account: AccountId, target: Target) -> Result<AccountId, EngineError> {
        self.wait_for_flags(account).await;
        let mut groups: Vec<MoveGroup> = Vec::new();
        for id in ids {
            let loc = self.store.message_location(*id)?;
            if loc.account != account {
                return Err(EngineError::Invalid("messages can only move within one account".into()));
            }
            let message = (loc.uid, *id);
            match groups.iter_mut().find(|g| g.source.folder == loc.folder) {
                Some(group) => group.messages.push(message),
                None => groups.push(MoveGroup { source: loc, messages: vec![message] }),
            }
        }
        let span = info_span!("relocate", %account, count = ids.len());
        async {
            for mut group in groups {
                let loc = &group.source;
                if matches!(&target, Target::Folder(f) if f.path == loc.folder_path) {
                    continue;
                }
                group.messages.sort_unstable_by_key(|m| m.0);
                group.messages.dedup_by_key(|m| m.0);
                let uids: Vec<_> = group.messages.iter().map(|m| m.0).collect();
                let _leaving = self.leaving.start(loc.folder, &uids);
                let _hidden = self.store.hide_for_move(loc.folder, loc.uid_validity, &uids)?;
                self.send_move(group, &uids, &target).await?;
            }
            Ok(account)
        }
        .instrument(span)
        .await
    }

    /// The rule selection may have gone stale while flags or an earlier batch were sent.
    pub(crate) async fn move_for_rule(
        &self,
        from: &rustle_domain::Folder,
        ids: &mut Vec<MessageId>,
        to: FolderId,
    ) -> Result<AccountId, EngineError> {
        self.wait_for_flags(from.account_id).await;
        folders::check_source(&self.store, from)?;
        let dest = self.store.folder(to)?;
        if dest.account_id != from.account_id {
            return Err(EngineError::Invalid("messages can only move within one account".into()));
        }
        let (_hidden, messages) = self.store.claim_rule_moves(from, ids)?;
        ids.clear();
        ids.extend(messages.iter().map(|m| m.1));
        if let Some(&(uid, _)) = messages.first() {
            let (account, folder, uid_validity) = (from.account_id, from.id, from.uid_validity);
            let source = MessageLocation { account, folder, folder_path: from.path.clone(), uid, uid_validity };
            let uids: Vec<_> = messages.iter().map(|m| m.0).collect();
            let _leaving = self.leaving.start(from.id, &uids);
            self.send_move(MoveGroup { source, messages }, &uids, &Target::Folder(dest)).await?;
        }
        Ok(from.account_id)
    }

    async fn send_move(&self, group: MoveGroup, uids: &[u32], target: &Target) -> Result<(), EngineError> {
        let loc = &group.source;
        self.run_once(loc.account, |s| {
            let (store, leaving) = (self.store.clone(), self.leaving.clone());
            let (group, uids, target) = (group.clone(), uids.to_vec(), target.clone());
            Box::pin(async move {
                match target {
                    Target::Folder(dest) if dest.role == Some(FolderRole::Inbox) => {
                        group.return_to_inbox(s, &store, &leaving, &dest).await
                    }
                    Target::Folder(dest) => {
                        group.open_source(s, &store, Some(&dest)).await?;
                        s.move_messages(&uids, &dest.path).await
                    }
                    Target::Expunge => {
                        group.open_source(s, &store, None).await?;
                        s.expunge_messages(&uids).await
                    }
                }
            })
        })
        .await?;
        self.store.remove_moved_uids(loc.folder, loc.uid_validity, uids)?;
        info!(from = %folder_label(&loc.folder_path), count = uids.len(), "messages relocated");
        Ok(())
    }
}

#[derive(Clone)]
struct MoveGroup {
    source: MessageLocation,
    messages: Vec<(u32, MessageId)>,
}

impl MoveGroup {
    /// Recheck both names after waiting for the session. A pending RENAME means
    /// that another client may already have taken over the old path.
    async fn open_source(
        &self,
        s: &mut dyn MailSession,
        store: &Store,
        dest: Option<&rustle_domain::Folder>,
    ) -> Result<(), EngineError> {
        let loc = &self.source;
        let status = s.open_write(&loc.folder_path).await?;
        check_validity(loc, status.uid_validity)?;
        for (pending, _) in store.pending_folder_renames(loc.account)? {
            if pending == loc.folder || dest.is_some_and(|d| d.id == pending) {
                return Err(EngineError::Invalid(folders::RECOVERY_DEFERRED.into()));
            }
        }
        let current = store.folder(loc.folder)?;
        if current.account_id != loc.account
            || current.path != loc.folder_path
            || current.uid_validity != loc.uid_validity
        {
            return Err(EngineError::Invalid("Source folder changed. Sync and try again.".into()));
        }
        if let Some(dest) = dest {
            folders::check_source(store, dest)?;
        }
        Ok(())
    }

    /// Persist each command's returns before another Inbox sync or shutdown.
    /// A later refusal must leave earlier successful batches intact.
    async fn return_to_inbox(
        &self,
        s: &mut dyn MailSession,
        store: &Store,
        leaving: &crate::Leaving,
        dest: &rustle_domain::Folder,
    ) -> Result<(), EngineError> {
        for batch in self.messages.chunks(UIDS_PER_COMMAND) {
            let _guard = leaving.returns.lock(dest.id).await;
            // Even a UIDPLUS server can lose its reply. Never include deliveries
            // that already reached the Inbox in this command's fallback.
            let status = s.examine(&dest.path).await?;
            if Some(status.uid_validity) != dest.uid_validity {
                return Err(EngineError::Invalid("Inbox changed. Sync and try again.".into()));
            }
            let after = status.uid_next.unwrap_or(1).saturating_sub(1);
            self.open_source(s, store, Some(dest)).await?;
            let mut rows = Vec::with_capacity(batch.len());
            for &(_, id) in batch {
                if let Some(row) = store.message_summary(id)? {
                    rows.push(row);
                }
            }
            let uids: Vec<_> = batch.iter().map(|m| m.0).collect();
            let markers = store.begin_inbox_return(dest, after, &rows)?;
            let mut copied = Vec::new();
            let result = s.move_with_uids(&uids, &dest.path, &mut copied).await;
            if uids.len() > 1 && copied.is_empty() && matches!(result, Err(EngineError::Server(_))) {
                // A tagged NO can follow a partial UID MOVE (RFC 6851 §3.3).
                // Check just these UIDs in the still-selected source. A failed
                // check leaves the pre-command fallback intact, as for a lost reply.
                let flags = s.fetch_flags(&uids).await?;
                let present: std::collections::HashSet<_> = flags.into_iter().map(|(uid, _)| uid).collect();
                let outcomes = markers.into_iter().zip(&rows).map(|(id, row)| (id, !present.contains(&row.uid)));
                store.reconcile_inbox_return(dest, outcomes, &[])?;
            } else if !copied.is_empty() || !result.as_ref().is_err_and(|e| e.connection_lost()) {
                let applied = result.is_ok() || result.as_ref().is_err_and(|e| e.move_may_have_applied());
                store.finish_inbox_return(dest, &markers, &copied, applied)?;
            }
            result?;
        }
        Ok(())
    }
}

fn check_validity(loc: &MessageLocation, server: u32) -> Result<(), EngineError> {
    match loc.uid_validity {
        Some(v) if v != server => Err(EngineError::Server("folder changed on the server; sync first".into())),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests;
