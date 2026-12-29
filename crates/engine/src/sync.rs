//! One sync pass for one account.
//!
//! Per folder:
//! 1. EXAMINE → if UIDVALIDITY changed, drop the local cache for that folder.
//! 2. Get every UID on the server. Local UIDs that are gone get deleted.
//! 3. Fetch headers for UIDs we don't have (only the newest `initial_window` on first sync).
//! 4. Refresh flags for the UIDs we already had.
//!
//! One failing folder is logged and skipped; it does not stop the others.
//!
//! A folder where nothing changed since its last full sync stops after step 1:
//! the server's answer to EXAMINE (UIDVALIDITY, UIDNEXT, message count and, if
//! the server has it, HIGHESTMODSEQ) is kept as the folder's "sync mark". A
//! server without HIGHESTMODSEQ cannot say whether flags changed, so there the
//! sync asks which mail is unread and which is flagged, two short answers.
//!
//! Mail older than the first window stays on the server until the user asks for
//! it ([`load_older`]). Each folder remembers how many such messages there are.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use rustle_accounts::CredentialSource;
use rustle_domain::folder_label;
use rustle_domain::{Account, FolderId, NewMail};
use rustle_protocol::RemoteFolderStatus;
use rustle_storage::Store;
use tracing::{Instrument, debug, info, info_span, warn};

use crate::EngineError;
use crate::actions::folders::{RECOVERY_DEFERRED, recover_folder_renames};
use crate::backend::{MailBackend, MailSession};

use std::sync::{Arc, PoisonError};

/// Per-folder mutexes so a timed sync, an inbox watch, a folder refresh, and
/// "load older mail" never race on the same folder's local rows and sync mark.
#[derive(Debug, Default, Clone)]
pub struct FolderLocks(Arc<std::sync::Mutex<HashMap<rustle_domain::FolderId, Arc<tokio::sync::Mutex<()>>>>>);

impl FolderLocks {
    pub(crate) async fn lock(&self, folder: rustle_domain::FolderId) -> tokio::sync::OwnedMutexGuard<()> {
        let mutex = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(folder)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone();
        mutex.lock_owned().await
    }
}

#[derive(Debug, Clone)]
pub struct SyncOptions {
    /// On a folder's first sync, only fetch this many of the newest messages.
    /// "Load older mail" fetches the same number per request.
    pub initial_window: usize,
    /// Skip folders the server reports as unchanged. Off: every sync looks at every message.
    pub skip_unchanged: bool,
    /// Full syncs that only show counts leave deliveries for the app's rules and notices.
    pub report_arrivals: bool,
    /// For this many seconds a flag changed here wins over the flags a sync reads
    /// from the server (the change may still be on its way there).
    pub local_flags_seconds: i64,
    /// Mail a move or delete took out of a folder and the server still has. Give the pool
    /// the same one ([`crate::SessionPool::with_leaving`]), or a sync can add that mail back.
    pub leaving: Arc<crate::Leaving>,
    /// Serializes syncs of the same folder across timed sync, inbox watch, and refreshes.
    pub folder_locks: FolderLocks,
    /// The running engine downloads mail of at most this many bytes before it is opened,
    /// so it can be read and searched without a connection. `None`: only on opening.
    pub fetch_ahead: Option<u32>,
}

impl Default for SyncOptions {
    fn default() -> Self {
        Self {
            initial_window: 2000,
            skip_unchanged: true,
            report_arrivals: true,
            local_flags_seconds: rustle_storage::LOCAL_FLAGS_WIN,
            leaving: Default::default(),
            folder_locks: Default::default(),
            fetch_ahead: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub folders: usize,
    /// Folders where the server said nothing changed, so their mail was not compared.
    pub unchanged_folders: usize,
    pub new_messages: usize,
    pub flag_changes: usize,
    pub removed_messages: usize,
    pub folder_errors: Vec<(String, String)>,
    /// Folders of a look at some folders that lost their connection: worth another try.
    pub lost_folders: Vec<rustle_domain::FolderId>,
    pub duration: Duration,
    /// Unread mail that arrived in an Inbox since its last sync. Empty on a folder's first sync.
    pub new_mail: Vec<NewMail>,
    /// Arrivals read on another device still go through rules, without an unread notice.
    pub read_arrivals: Vec<NewMail>,
    /// The server did not understand a command for a folder (BAD): what it said. A
    /// connection that keeps doing this is replaced.
    pub not_understood: Option<String>,
}

impl SyncReport {
    pub(crate) fn take_arrivals(&mut self) -> Vec<NewMail> {
        let mut mail = std::mem::take(&mut self.new_mail);
        mail.append(&mut self.read_arrivals);
        mail
    }

    /// Add the numbers of another look at some folders.
    pub(crate) fn merge(&mut self, r: SyncReport) {
        self.folders += r.folders;
        self.unchanged_folders += r.unchanged_folders;
        self.new_messages += r.new_messages;
        self.flag_changes += r.flag_changes;
        self.removed_messages += r.removed_messages;
        self.new_mail.extend(r.new_mail);
        self.read_arrivals.extend(r.read_arrivals);
        self.folder_errors.extend(r.folder_errors);
        self.lost_folders.extend(r.lost_folders);
        self.not_understood = self.not_understood.take().or(r.not_understood);
    }

    /// Add one folder's numbers. Only an Inbox announces its new mail.
    fn add_folder(&mut self, folder: &rustle_domain::Folder, r: SyncReport, inboxes: &mut Vec<FolderId>) {
        self.folders += 1;
        self.unchanged_folders += r.unchanged_folders;
        self.new_messages += r.new_messages;
        self.flag_changes += r.flag_changes;
        self.removed_messages += r.removed_messages;
        if folder.role == Some(rustle_domain::FolderRole::Inbox) {
            inboxes.push(folder.id);
        }
    }

    /// Get arrivals only after the last operation that can discard this report.
    /// Accounts with rules keep their queue entries until rule processing completes.
    pub(crate) fn collect_arrivals(&mut self, store: &Store, inboxes: &[FolderId]) -> Result<(), EngineError> {
        for m in store.take_inbox_arrivals(inboxes)? {
            let arrival = NewMail {
                message: m.id,
                folder: m.folder_id,
                from: m.from.as_ref().map(|a| a.display().to_string()).unwrap_or_default(),
                subject: m.subject,
            };
            if m.flags.seen {
                self.read_arrivals.push(arrival);
            } else {
                self.new_mail.push(arrival);
            }
        }
        Ok(())
    }
}

pub async fn sync_account(
    store: &Store,
    backend: &dyn MailBackend,
    creds: &dyn CredentialSource,
    account: &Account,
    opts: &SyncOptions,
) -> Result<SyncReport, EngineError> {
    let (result, session) = sync_account_kept(store, backend, creds, account, opts, None).await;
    if let Some(s) = session {
        s.logout().await;
    }
    result
}

/// How long a kept connection may take to say it is still there.
const KEPT_CHECK: std::time::Duration = std::time::Duration::from_secs(15);

/// Like [`sync_account`], on `kept` (the connection of the last sync) when it still
/// works, so a timed sync does not log in again. Gives back the connection to keep
/// for next time; `None` after a failed sync.
pub async fn sync_account_kept(
    store: &Store,
    backend: &dyn MailBackend,
    creds: &dyn CredentialSource,
    account: &Account,
    opts: &SyncOptions,
    kept: Option<Box<dyn MailSession>>,
) -> (Result<SyncReport, EngineError>, Option<Box<dyn MailSession>>) {
    let span = info_span!("sync", account = account.id.0, email = %account.config.email);
    async move {
        let started = Instant::now();
        let mut session = match reuse(kept).await {
            Some(s) => s,
            None => {
                let credentials = match creds.credentials(account).await {
                    Ok(c) => c,
                    Err(e) => return (Err(e.into()), None),
                };
                match backend.connect(account, &credentials).await {
                    Ok(s) => s,
                    Err(e) => {
                        if e.is_auth() {
                            creds.invalidate(account.id);
                        }
                        return (Err(e), None);
                    }
                }
            }
        };

        let (mut report, healthy) = match sync_folders(store, &mut session, backend, creds, account, opts).await {
            Ok(r) => r,
            Err(e) => {
                session.logout().await;
                return (Err(e), None);
            }
        };
        report.duration = started.elapsed();
        info!(
            folders = report.folders,
            unchanged = report.unchanged_folders,
            new = report.new_messages,
            flags = report.flag_changes,
            removed = report.removed_messages,
            errors = report.folder_errors.len(),
            ms = report.duration.as_millis() as u64,
            "sync finished"
        );
        let keep = if healthy {
            Some(session)
        } else {
            drop(session);
            None
        };
        (Ok(report), keep)
    }
    .instrument(span)
    .await
}

/// The kept connection, if it still answers.
async fn reuse(kept: Option<Box<dyn MailSession>>) -> Option<Box<dyn MailSession>> {
    let mut s = kept?;
    match tokio::time::timeout(KEPT_CHECK, s.noop()).await {
        Ok(Ok(())) => {
            debug!("reusing the kept connection");
            Some(s)
        }
        Ok(Err(e)) => {
            debug!(error = %e, "kept connection is gone, logging in again");
            None
        }
        Err(_) => {
            debug!("kept connection did not answer, logging in again");
            None
        }
    }
}

/// New connections one sync may make after losing its own.
const MAX_RECONNECTS_PER_SYNC: u32 = 3;

/// Sync only the given folders, without listing folders first, over a connection that is
/// already open (it stays open). Used after a move, delete or send, where only the folder
/// that received mail changed.
///
/// A folder the server says no to goes in the report. An error is handed back only when
/// a new connection could help (this one is gone) or the sign-in was refused.
pub async fn sync_folders_on(
    store: &Store,
    session: &mut dyn MailSession,
    folders: &[rustle_domain::FolderId],
    opts: &SyncOptions,
) -> Result<SyncReport, EngineError> {
    let (mut report, inboxes) = refresh_on(store, session, folders, opts).await?;
    report.collect_arrivals(store, &inboxes)?;
    Ok(report)
}

/// A pooled refresh can still fail while opening a later folder on another
/// connection. Its caller owns the final report and claims the arrivals.
pub(crate) async fn refresh_on(
    store: &Store,
    session: &mut dyn MailSession,
    folders: &[FolderId],
    opts: &SyncOptions,
) -> Result<(SyncReport, Vec<FolderId>), EngineError> {
    let mut report = SyncReport::default();
    let mut inboxes = Vec::new();
    for id in folders {
        let folder = match store.folder(*id) {
            Ok(folder) => folder,
            // Removed here in the meantime: nothing to read, and no reason for a new connection.
            Err(e) => {
                warn!(folder_id = id.0, error = %e, "folder to sync is not in the store");
                report.folder_errors.push((format!("folder {}", id.0), e.to_string()));
                continue;
            }
        };
        if !folder.selectable {
            continue;
        }
        let span = info_span!("folder", path = %folder_label(&folder.path));
        match sync_folder(store, session, folder.id, &folder.path, opts).instrument(span).await {
            Ok(r) => report.add_folder(&folder, r, &mut inboxes),
            Err(e) if e.is_auth() || e.connection_lost() => return Err(e),
            Err(e) => {
                warn!(folder = %folder_label(&folder.path), error = %e, "folder sync failed");
                // The server said no. Should the connection be gone all the same, say so.
                let from_server = matches!(e, EngineError::Server(_) | EngineError::NotUnderstood(_));
                if from_server && !session.is_alive().await {
                    return Err(e.into_lost());
                }
                if let EngineError::NotUnderstood(text) = &e {
                    report.not_understood.get_or_insert_with(|| text.clone());
                }
                report.folder_errors.push((folder.path.clone(), e.to_string()));
            }
        }
    }
    debug!(
        folders = report.folders,
        new = report.new_messages,
        errors = report.folder_errors.len(),
        "folder sync finished"
    );
    Ok((report, inboxes))
}

/// What one "load older mail" request did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OlderReport {
    pub loaded: usize,
    /// Older messages still only on the server.
    pub remaining: usize,
}

/// Download the next batch (`opts.initial_window`) of mail that is older than
/// anything stored for this folder. Newest of the old mail comes first.
pub async fn load_older(
    store: &Store,
    backend: &dyn MailBackend,
    creds: &dyn CredentialSource,
    account: &Account,
    folder: rustle_domain::FolderId,
    opts: &SyncOptions,
) -> Result<OlderReport, EngineError> {
    let folder = store.folder(folder)?;
    if folder.account_id != account.id || store.get_account(account.id)?.config.imap != account.config.imap {
        return Err(EngineError::Invalid("Account changed. Sync again first.".into()));
    }
    let span = info_span!("load_older", account = account.id.0, path = %folder_label(&folder.path));
    async move {
        let credentials = creds.credentials(account).await?;
        let mut session = match backend.connect(account, &credentials).await {
            Ok(s) => s,
            Err(e) => {
                if e.is_auth() {
                    creds.invalidate(account.id);
                }
                return Err(e);
            }
        };
        let result = older_batch(store, session.as_mut(), &folder, opts).await;
        session.logout().await;
        if let Ok(r) = &result {
            info!(loaded = r.loaded, remaining = r.remaining, "older mail loaded");
        }
        result
    }
    .instrument(span)
    .await
}

async fn older_batch(
    store: &Store,
    session: &mut dyn MailSession,
    folder: &rustle_domain::Folder,
    opts: &SyncOptions,
) -> Result<OlderReport, EngineError> {
    let _folder_guard = opts.folder_locks.lock(folder.id).await;
    let status = session.examine(&folder.path).await?;
    if store.set_sync_validity(folder, status.uid_validity)? {
        // Keep `_folder_guard` held while rebuilding the folder so no concurrent sync can race in.
        info!("UIDVALIDITY changed; syncing the folder instead");
        let r = sync_folder_locked(store, session, folder.id, &folder.path, opts).await?;
        return Ok(OlderReport { loaded: r.new_messages, remaining: store.older_on_server(folder.id)? as usize });
    }
    let watch = opts.leaving.watch(folder.id).in_generation(status.uid_validity);
    let server_uids = session.all_uids().await?;
    // When the whole local window has moved away, the last known UID still
    // separates backfill from deliveries that need rules and notifications.
    let Some(limit) = store.older_uid_limit(folder.id)? else {
        // An upgraded cache may lack a watermark. Preserve its older count
        // until a normal sync can rebuild the window without announcing it.
        return Ok(OlderReport { loaded: 0, remaining: store.older_on_server(folder.id)? as usize });
    };
    let leaving = watch.left_out();
    let mut older: Vec<u32> = server_uids.into_iter().filter(|u| *u <= limit && !leaving.contains(u)).collect();
    let remaining = older.len().saturating_sub(opts.initial_window);
    older.drain(..remaining);
    let loaded = if older.is_empty() {
        0
    } else {
        let headers = session.fetch_headers(&older).await?;
        store.save_sync_headers(folder, status.uid_validity, &headers)?;
        headers.len()
    };
    store.set_older_on_server(folder.id, remaining as u32)?;
    Ok(OlderReport { loaded, remaining })
}

async fn sync_folders(
    store: &Store,
    session: &mut Box<dyn MailSession>,
    backend: &dyn MailBackend,
    creds: &dyn CredentialSource,
    account: &Account,
    opts: &SyncOptions,
) -> Result<(SyncReport, bool), EngineError> {
    let mut report = SyncReport::default();
    let mut inboxes = Vec::new();
    let mut deferred = Vec::new();
    let seen = recover_folder_renames(session.as_mut(), store, account, &opts.leaving, &mut deferred).await?;
    let mut remote = session.list_folders().await?;
    for (original, temporary) in deferred {
        remote.retain(|f| f.path != original && f.path != temporary);
        report.folder_errors.push((original, RECOVERY_DEFERRED.into()));
    }

    let applied = opts.leaving.apply_folder_list(account.id, seen, || {
        store.apply_folder_listing(
            account,
            remote.iter().map(|f| (f.path.as_str(), f.delimiter.as_deref(), f.role, f.selectable)),
        )
    });
    match applied.transpose()? {
        Some(gone) if gone > 0 => info!(gone, "removed folders deleted on server"),
        Some(_) => {}
        // The next round lists them again.
        None => info!("a folder was made, renamed or deleted here meanwhile; folder list kept as it is"),
    }

    let local_folders = store.list_folders(account.id)?;
    if store.get_account(account.id)?.config.imap != account.config.imap {
        return Err(EngineError::Invalid("Incoming server changed during sync.".into()));
    }
    let by_path: HashMap<&str, &rustle_domain::Folder> = local_folders.iter().map(|f| (f.path.as_str(), f)).collect();
    let selectable_total = remote.iter().filter(|f| f.selectable).count();
    // New connections this round, and whether the round ended before every folder was tried.
    let (mut connected_again, mut gave_up, mut session_healthy) = (0, false, true);
    let mut reached = 0;
    // A session gone stale on the server still answers "are you there" and says BAD to
    // everything else: one that did is not kept for the next sync.
    let mut not_understood = false;
    for rf in remote.iter().filter(|f| f.selectable) {
        reached += 1;
        let Some(local) = by_path.get(rf.path.as_str()).copied() else { continue };
        let span = info_span!("folder", path = %folder_label(&rf.path));
        let error = match sync_folder(store, session.as_mut(), local.id, &rf.path, opts).instrument(span).await {
            Ok(r) => {
                report.add_folder(local, r, &mut inboxes);
                continue;
            }
            Err(e) if e.is_auth() => return Err(e),
            Err(e) => e,
        };
        warn!(folder = %folder_label(&rf.path), %error, "folder sync failed, skipping");
        report.folder_errors.push((rf.path.clone(), error.to_string()));
        not_understood |= matches!(error, EngineError::NotUnderstood(_));
        // Is the connection gone? A line can break without saying so, and a server can say
        // BAD to one folder on a connection that is fine: ask. One that said itself that it
        // is lost (cut off, or an answer read halfway) is not used again, whatever it
        // answers now: the rest of the old answer may still be on the line.
        if !error.connection_lost() && session.is_alive().await {
            continue;
        }
        session_healthy = false;
        if reached == selectable_total {
            // That was the last folder: no new connection for nothing, and never cache the broken one.
            break;
        }
        // This connection is of no use any more: the other folders get a new one. A few
        // folders that each break their connection must not turn into a run of logins:
        // after some new connections the round ends with what was read (the caller still
        // hears about new mail). A line that is down ends it sooner: connecting fails.
        if connected_again == MAX_RECONNECTS_PER_SYNC {
            warn!(connected_again, "the connection keeps getting lost, the rest waits for the next sync");
            gave_up = true;
            break;
        }
        let fresh = match creds.credentials(account).await {
            Ok(credentials) => backend.connect(account, &credentials).await,
            Err(e) => Err(e.into()),
        };
        match fresh {
            Ok(fresh) => {
                debug!("connected again for the other folders");
                *session = fresh;
                (session_healthy, not_understood) = (true, false);
                connected_again += 1;
            }
            Err(e) if e.is_auth() => {
                creds.invalidate(account.id);
                return Err(e);
            }
            Err(e) => {
                warn!(error = %e, "could not connect again, the rest waits for the next sync");
                gave_up = true;
                break;
            }
        }
    }
    if gave_up {
        // The folders that were not reached are in the report too, not silently left out.
        for rf in remote.iter().filter(|f| f.selectable).skip(reached) {
            if local_folders.iter().any(|f| f.path == rf.path) {
                report.folder_errors.push((rf.path.clone(), "not read: the connection was lost".into()));
            }
        }
    }
    if opts.report_arrivals {
        report.collect_arrivals(store, &inboxes)?;
    }
    Ok((report, session_healthy && !not_understood))
}

/// Up to this many stored messages, a server without a change counter is asked for all their
/// flags in one go. Larger folders use searches, except for Drafts.
const FLAGS_IN_ONE_QUESTION: usize = 500;

pub(crate) async fn sync_folder(
    store: &Store,
    session: &mut dyn MailSession,
    folder: rustle_domain::FolderId,
    path: &str,
    opts: &SyncOptions,
) -> Result<SyncReport, EngineError> {
    let _folder_guard = opts.folder_locks.lock(folder).await;
    sync_folder_locked(store, session, folder, path, opts).await
}

#[expect(clippy::too_many_lines, reason = "the steps of one folder sync in order; split when it next grows")]
async fn sync_folder_locked(
    store: &Store,
    session: &mut dyn MailSession,
    folder: rustle_domain::FolderId,
    path: &str,
    opts: &SyncOptions,
) -> Result<SyncReport, EngineError> {
    let mut report = SyncReport::default();
    // Before the server is asked anything: mail that starts leaving from here on may
    // still be in the server's answers.
    let leaving = opts.leaving.watch(folder);
    let _returns = opts.leaving.returns.lock(folder).await;
    let expected = store.folder(folder)?;
    if expected.path != path {
        return Err(EngineError::Invalid("Folder changed. Sync again first.".into()));
    }
    let status = session.examine(path).await?;
    let leaving = leaving.in_generation(status.uid_validity);
    let renumbered = store.set_sync_validity(&expected, status.uid_validity)?;
    if renumbered {
        info!("UIDVALIDITY changed; refetching folder");
    }
    let synced_before = store.folder_was_synced(folder)?;

    let (clips_done, threads_done) = (store.attachments_checked(folder)?, store.threads_checked(folder)?);
    if !clips_done || !threads_done {
        // Once per folder: mail stored by an older version has no paperclip marks
        // and is not linked into conversations yet. Its headers are read once more.
        let stored = store.list_uids(folder)?;
        let headers = if stored.is_empty() { Vec::new() } else { session.fetch_headers(&stored).await? };
        if !clips_done {
            let marks: Vec<(u32, bool)> = headers.iter().map(|h| (h.uid, h.has_attachments)).collect();
            let marked = store.set_attachment_marks(folder, &marks)?;
            debug!(looked_at = stored.len(), marked, "paperclip marks added to stored mail");
        }
        if !threads_done {
            let links: Vec<_> = headers.into_iter().map(|h| (h.uid, h.message_id_header, h.references)).collect();
            let joined = store.set_thread_links(folder, &links)?;
            debug!(looked_at = stored.len(), joined, "stored mail linked into conversations");
        }
    }

    // Once per folder, after an update: subjects and names that the older version could
    // not read (their character set) are read from the server once more.
    if let Some(uids) = store.garbled_headers(folder)? {
        let headers = if uids.is_empty() { Vec::new() } else { session.fetch_headers(&uids).await? };
        store.save_reread_headers(folder, &headers)?;
        if !uids.is_empty() {
            info!(count = headers.len(), "garbled subjects and names read again");
        }
    }

    let mark = status.mark().filter(|_| opts.skip_unchanged);
    let stored_mark = store.sync_mark(folder)?;
    if !renumbered && mark.is_some() && stored_mark == mark {
        if status.highest_modseq.is_none() && status.exists > 0 {
            // No mail came or went, but this server cannot say whether flags changed.
            // (An empty folder has no flags to ask for.)
            let keep_after = unix_now() - opts.local_flags_seconds;
            let local = store.list_uids(folder)?;
            // Old draft copies can acquire or lose \Deleted without a change to UIDNEXT.
            // Fetch all their flags, in batches, even when the folder is large.
            let drafts = expected.role == Some(rustle_domain::FolderRole::Drafts);
            report.flag_changes = if drafts || local.len() <= FLAGS_IN_ONE_QUESTION {
                let flags = session.fetch_flags(&local).await?;
                store.update_flags(folder, &flags, keep_after)?
            } else {
                // A big folder: ask only which mail is unread and which is flagged.
                let unseen = session.search_uids("UNSEEN").await?;
                let flagged = session.search_uids("FLAGGED").await?;
                let mut changes = store.apply_unseen_and_flagged(folder, &unseen, &flagged, keep_after)?;
                // Colour tags: one more short search finds mail tagged on the server; with the
                // mail tagged here, those are the only rows whose tags can have changed.
                let mut look = match session.search_uids(&rustle_domain::any_tag_search()).await {
                    Ok(found) => found,
                    // A no to this one question (Exchange knows no such search) finds no mail
                    // and no more than that. A lost connection is still an error.
                    Err(EngineError::Server(said) | EngineError::NotUnderstood(said)) => {
                        debug!(%said, "the server refused the search for colour tags");
                        Vec::new()
                    }
                    Err(e) => return Err(e),
                };
                look.extend(store.tagged_uids(folder)?);
                look.sort_unstable();
                look.dedup();
                if !look.is_empty() {
                    let fresh = session.fetch_flags(&look).await?;
                    changes += store.update_flags(folder, &fresh, keep_after)?;
                }
                changes
            };
            let next_mark = if report.flag_changes > 0 && leaving.left_out().is_empty() {
                mark.as_deref()
            } else if leaving.left_out().is_empty() {
                stored_mark.as_deref()
            } else {
                None
            };
            set_mark_unless_leaving(store, &leaving, folder, next_mark, None, Some(keep_after))?;
        }
        store.mark_folder_synced(folder)?;
        report.unchanged_folders = 1;
        debug!(flags = report.flag_changes, "folder unchanged on the server, skipped");
        return Ok(report);
    }

    // Same mail as last time, only the server's change counter moved: flags are all that can
    // differ. Gmail counts changes for the whole account, so one mail read anywhere moves the
    // counter of every folder; asking "what changed since" is then one short question a folder.
    let since = match (&stored_mark, &mark) {
        (Some(old), Some(new)) if !renumbered => RemoteFolderStatus::only_flags_since(old, new),
        _ => None,
    };
    if let Some(since) = since.filter(|_| status.exists == 0) {
        // No mail in the folder, so no flags either: nothing to ask.
        store.set_sync_mark_if_unchanged(folder, mark.as_deref(), Some(stored_mark.as_deref()), None)?;
        store.mark_folder_synced(folder)?;
        report.unchanged_folders = 1;
        debug!(since, "empty folder, only the change counter moved");
        return Ok(report);
    }
    if let Some(since) = since {
        match session.fetch_flags_changed_since(since).await {
            Ok(flags) => {
                // A change made here while the server was asked (a delete, a flag) took the
                // mark away, so the next sync checks that it arrived. Then it stays away:
                // the server's answer is from before that change.
                // The same goes for a flag changed here a moment ago, which is kept.
                let keep_after = unix_now() - opts.local_flags_seconds;
                let expected = store.sync_mark(folder)? == stored_mark;
                report.flag_changes = store.update_flags(folder, &flags, keep_after)?;
                // Mail leaving meanwhile: its move can still fail, and then the next sync must look.
                let candidate = if expected && leaving.left_out().is_empty() { mark.as_deref() } else { None };
                set_mark_unless_leaving(store, &leaving, folder, candidate, None, Some(keep_after))?;
                store.mark_folder_synced(folder)?;
                report.unchanged_folders = usize::from(report.flag_changes == 0);
                debug!(flags = report.flag_changes, "only flags could have changed, asked for those");
                return Ok(report);
            }
            Err(e) if e.is_auth() => return Err(e),
            Err(e) if e.connection_lost() => {
                // Without a mark the next look reads the folder in full, whatever broke here.
                store.set_sync_mark(folder, None)?;
                return Err(e);
            }
            Err(e) => debug!(error = %e, "server did not answer what changed; reading the whole folder"),
        }
    }

    let server_uids = session.all_uids().await?;
    let server_set: HashSet<u32> = server_uids.iter().copied().collect();
    let local_uids = store.list_uids(folder)?;
    let local_set: HashSet<u32> = local_uids.iter().copied().collect();

    let removed: Vec<u32> = local_uids.iter().copied().filter(|u| !server_set.contains(u)).collect();
    if !removed.is_empty() {
        report.removed_messages = store.delete_sync_uids(&expected, status.uid_validity, &removed)?;
    }

    // Mail a move or delete took out here is still on the server until that step is done.
    // Read after the store's list: a move takes its rows out after marking them.
    let leaving_now = leaving.left_out();
    let left_out = server_uids.iter().filter(|u| !local_set.contains(u) && leaving_now.contains(u)).count();
    let mut missing: Vec<u32> =
        server_uids.iter().copied().filter(|u| !local_set.contains(u) && !leaving_now.contains(u)).collect();
    if left_out > 0 {
        debug!(count = left_out, "mail on its way out left out");
    }
    // Limit only the backfill. Even a completely empty cache can belong to
    // a previously synced Inbox whose entire new batch still needs rules.
    let previous = store.highest_seen_uid(folder)?;
    let known_empty = local_uids.is_empty() && store.older_on_server(folder)? == 0;
    // A committed first page establishes the boundary for this generation
    // even if the subsequent recovery page failed before marking the folder synced.
    let newest_before = if !renumbered && expected.role == Some(rustle_domain::FolderRole::Inbox) {
        previous.unwrap_or(if synced_before && known_empty { 0 } else { u32::MAX })
    } else {
        u32::MAX
    };
    if local_uids.is_empty() && missing.len() > opts.initial_window {
        let old = missing.partition_point(|&uid| uid <= newest_before);
        let skip = old.min(missing.len() - opts.initial_window);
        debug!(skipped = skip, "first sync: only fetching newest messages");
        missing.drain(..skip);
    } else if let Some(&oldest_local) = local_uids.first() {
        // Older messages we skipped on purpose during first sync stay skipped.
        missing.retain(|&u| u >= oldest_local);
    }

    // Everything on the server below the oldest message we keep is "older mail"
    // the user can ask for.
    let floor = local_uids.first().copied().into_iter().chain(missing.first().copied()).min().unwrap_or(0);
    // Mail on its way out is not older mail to offer: "Load older" would bring it back.
    let mut older = server_uids.iter().filter(|u| **u < floor && !leaving_now.contains(u)).count();

    // Finish network reads before committing new mail. A failing flag request must leave
    // these headers missing, so the next successful sync still runs rules and notifications.
    let existing: Vec<u32> = local_uids.iter().copied().filter(|u| server_set.contains(u)).collect();
    // Also with no mail to compare (a first sync, a rebuild): a flag changed here meanwhile
    // still keeps the mark away.
    let keep_after = unix_now() - opts.local_flags_seconds;
    if !existing.is_empty() {
        let flags = session.fetch_flags(&existing).await?;
        report.flag_changes = store.update_flags(folder, &flags, keep_after)?;
    }

    if !missing.is_empty() {
        let headers = session.fetch_headers(&missing).await?;
        store.save_sync_batch(&expected, status.uid_validity, &headers, newest_before)?;
        report.new_messages = headers.len();
    }

    // Continue a rebuild one bounded page per sync, including after a restart.
    // Keep the window contiguous so "Load older" cannot skip a gap. These
    // older headers must never be reported as fresh Inbox arrivals.
    if older > 0 && store.has_pending_folder_actions(folder)? {
        let mut page: Vec<_> = server_uids
            .iter()
            .copied()
            .rev()
            .filter(|uid| *uid < floor && !leaving_now.contains(uid))
            .take(opts.initial_window.clamp(1, 500))
            .collect();
        page.reverse();
        let headers = session.fetch_headers(&page).await?;
        store.save_sync_headers(&expected, status.uid_validity, &headers)?;
        report.new_messages += headers.len();
        older = older.saturating_sub(headers.len());
    }
    store.set_older_on_server(folder, older as u32)?;

    // Written atomically last: when a flag changed here was kept over the server's (or changed
    // concurrently right before this commit), or mail was leaving, clear the mark so the next sync looks again.
    let recovering = older > 0 && store.has_pending_folder_actions(folder)?;
    let look_again = recovering || left_out > 0 || !leaving.left_out().is_empty();
    let candidate = if look_again { None } else { mark.as_deref() };
    set_mark_unless_leaving(store, &leaving, folder, candidate, None, Some(keep_after))?;
    store.mark_folder_synced(folder)?;
    debug!(
        server = server_uids.len(),
        new = report.new_messages,
        flags = report.flag_changes,
        removed = report.removed_messages,
        "folder synced"
    );
    Ok(report)
}

/// The mark is set as [`Store::set_sync_mark_if_unchanged`] does, then taken away when mail
/// started leaving the folder in between the check and the write: that move can still fail,
/// and then the next sync must look at the whole folder to bring the mail back.
fn set_mark_unless_leaving(
    store: &Store,
    leaving: &crate::leaving::LeavingWatch,
    folder: rustle_domain::FolderId,
    mark: Option<&str>,
    expected: Option<Option<&str>>,
    keep_after: Option<i64>,
) -> Result<(), EngineError> {
    store.set_sync_mark_if_unchanged(folder, mark, expected, keep_after)?;
    if mark.is_some() && !leaving.left_out().is_empty() {
        store.set_sync_mark(folder, None)?;
    }
    Ok(())
}

/// Now, in Unix seconds (what the store's `unixepoch()` gives).
fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustle_domain::{AccountConfig, AuthKind, FolderRole, Provider, Security, ServerConfig};

    /// Audit H12: a sync checked "nothing leaving" and then wrote its mark. A delete that
    /// started in between took the mark away, and the sync wrote it back: should the
    /// delete then fail on the server, the next sync skipped the folder and the mail
    /// stayed hidden.
    #[test]
    fn mail_that_starts_leaving_before_the_mark_is_written_keeps_the_mark_away() {
        let store = Store::open_in_memory().unwrap();
        let server = ServerConfig { host: "imap.example.com".into(), port: 993, security: Security::Tls };
        let acc = store
            .insert_account(&AccountConfig {
                display_name: "Test".into(),
                email: "me@example.com".into(),
                provider: Provider::Telenet,
                username: "me@example.com".into(),
                auth: AuthKind::Password,
                imap: server.clone(),
                smtp: server,
            })
            .unwrap();
        let inbox = store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let leaving = Arc::new(crate::leaving::Leaving::default());
        let watch = leaving.watch(inbox);
        assert!(watch.left_out().is_empty(), "the sync's check: nothing leaving");
        let delete = leaving.start(inbox, &[7]);
        set_mark_unless_leaving(&store, &watch, inbox, Some("mark-1"), None, None).unwrap();
        assert_eq!(store.sync_mark(inbox).unwrap(), None);

        drop((watch, delete));
        set_mark_unless_leaving(&store, &leaving.watch(inbox), inbox, Some("mark-2"), None, None).unwrap();
        assert_eq!(store.sync_mark(inbox).unwrap().as_deref(), Some("mark-2"), "with nothing leaving it is kept");
    }
}
