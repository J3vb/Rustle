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

use std::collections::HashSet;
use std::time::{Duration, Instant};

use rustle_accounts::CredentialSource;
use rustle_domain::folder_label;
use rustle_domain::{Account, NewMail};
use rustle_storage::Store;
use tracing::{Instrument, debug, info, info_span, warn};

use crate::EngineError;
use crate::backend::{MailBackend, MailSession};

#[derive(Debug, Clone)]
pub struct SyncOptions {
    /// On a folder's first sync, only fetch this many of the newest messages.
    /// "Load older mail" fetches the same number per request.
    pub initial_window: usize,
    /// Skip folders the server reports as unchanged. Off: every sync looks at every message.
    pub skip_unchanged: bool,
    /// For this many seconds a flag changed here wins over the flags a sync reads
    /// from the server (the change may still be on its way there).
    pub local_flags_seconds: i64,
}

impl Default for SyncOptions {
    fn default() -> Self {
        Self { initial_window: 2000, skip_unchanged: true, local_flags_seconds: rustle_storage::LOCAL_FLAGS_WIN }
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
    pub duration: Duration,
    /// Unread mail that arrived in an Inbox since its last sync. Empty on a folder's first sync.
    pub new_mail: Vec<NewMail>,
}

impl SyncReport {
    /// Add one folder's numbers. Only an Inbox announces its new mail.
    fn add_folder(&mut self, folder: &rustle_domain::Folder, r: SyncReport) {
        self.folders += 1;
        self.unchanged_folders += r.unchanged_folders;
        self.new_messages += r.new_messages;
        self.flag_changes += r.flag_changes;
        self.removed_messages += r.removed_messages;
        if folder.role == Some(rustle_domain::FolderRole::Inbox) {
            self.new_mail.extend(r.new_mail);
        }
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

        let mut report = match sync_folders(store, session.as_mut(), account, opts).await {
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
        (Ok(report), Some(session))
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

/// Sync only the given folders, without listing folders first. Used after a
/// move, delete or send, where only the folder that received mail changed.
pub async fn sync_some_folders(
    store: &Store,
    backend: &dyn MailBackend,
    creds: &dyn CredentialSource,
    account: &Account,
    folders: &[rustle_domain::FolderId],
    opts: &SyncOptions,
) -> Result<SyncReport, EngineError> {
    let span = info_span!("sync_folders", account = account.id.0, count = folders.len());
    async move {
        let credentials = creds.credentials(account).await?;
        let mut session = backend.connect(account, &credentials).await?;
        let mut report = SyncReport::default();
        for id in folders {
            let folder = store.folder(*id)?;
            let span = info_span!("folder", path = %folder_label(&folder.path));
            match sync_folder(store, session.as_mut(), folder.id, &folder.path, opts).instrument(span).await {
                Ok(r) => report.add_folder(&folder, r),
                Err(e) => {
                    warn!(folder = %folder_label(&folder.path), error = %e, "folder sync failed");
                    report.folder_errors.push((folder.path.clone(), e.to_string()));
                }
            }
        }
        session.logout().await;
        debug!(folders = report.folders, new = report.new_messages, "folder sync finished");
        Ok(report)
    }
    .instrument(span)
    .await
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
    let span = info_span!("load_older", account = account.id.0, path = %folder_label(&folder.path));
    async move {
        let credentials = creds.credentials(account).await?;
        let mut session = backend.connect(account, &credentials).await?;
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
    let status = session.examine(&folder.path).await?;
    if store.set_uid_validity(folder.id, status.uid_validity)? {
        // The server renumbered the folder, so "older than what we have" means
        // nothing now. A normal sync rebuilds the folder.
        info!("UIDVALIDITY changed; syncing the folder instead");
        let r = sync_folder(store, session, folder.id, &folder.path, opts).await?;
        return Ok(OlderReport { loaded: r.new_messages, remaining: store.older_on_server(folder.id)? as usize });
    }
    let server_uids = session.all_uids().await?;
    let mut older: Vec<u32> = match store.list_uids(folder.id)?.first().copied() {
        Some(oldest_local) => server_uids.iter().copied().filter(|u| *u < oldest_local).collect(),
        None => server_uids,
    };
    let remaining = older.len().saturating_sub(opts.initial_window);
    older.drain(..remaining);
    let loaded = if older.is_empty() {
        0
    } else {
        let headers = session.fetch_headers(&older).await?;
        store.upsert_messages(folder.id, &headers)?;
        headers.len()
    };
    store.set_older_on_server(folder.id, remaining as u32)?;
    Ok(OlderReport { loaded, remaining })
}

async fn sync_folders(
    store: &Store,
    session: &mut dyn MailSession,
    account: &Account,
    opts: &SyncOptions,
) -> Result<SyncReport, EngineError> {
    let mut report = SyncReport::default();
    let remote = session.list_folders().await?;

    let mut keep = Vec::new();
    for rf in &remote {
        store.upsert_folder(account.id, &rf.path, rf.delimiter.as_deref(), rf.role)?;
        store.set_folder_selectable(account.id, &rf.path, rf.selectable)?;
        keep.push(rf.path.as_str());
    }
    let gone = store.remove_folders_except(account.id, &keep)?;
    if gone > 0 {
        info!(gone, "removed folders deleted on server");
    }

    let local_folders = store.list_folders(account.id)?;
    for rf in remote.iter().filter(|f| f.selectable) {
        let Some(local) = local_folders.iter().find(|f| f.path == rf.path) else { continue };
        let span = info_span!("folder", path = %folder_label(&rf.path));
        match sync_folder(store, session, local.id, &rf.path, opts).instrument(span).await {
            Ok(r) => report.add_folder(local, r),
            Err(e) if e.is_auth() => return Err(e),
            Err(e) => {
                warn!(folder = %folder_label(&rf.path), error = %e, "folder sync failed, skipping");
                report.folder_errors.push((rf.path.clone(), e.to_string()));
            }
        }
    }
    Ok(report)
}

pub(crate) async fn sync_folder(
    store: &Store,
    session: &mut dyn MailSession,
    folder: rustle_domain::FolderId,
    path: &str,
    opts: &SyncOptions,
) -> Result<SyncReport, EngineError> {
    let mut report = SyncReport::default();
    // Mail found by a folder's first sync was already there; it is not "new mail".
    let synced_before = store.folder_was_synced(folder)?;
    let status = session.examine(path).await?;
    let renumbered = store.set_uid_validity(folder, status.uid_validity)?;
    if renumbered {
        info!("UIDVALIDITY changed; refetching folder");
    }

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

    let mark = status.mark().filter(|_| opts.skip_unchanged);
    if !renumbered && mark.is_some() && store.sync_mark(folder)? == mark {
        if status.highest_modseq.is_none() {
            // No mail came or went, but this server cannot say whether flags
            // changed. Ask which mail is unread and which is flagged.
            let keep_after = unix_now() - opts.local_flags_seconds;
            let unseen = session.search_uids("UNSEEN").await?;
            let flagged = session.search_uids("FLAGGED").await?;
            report.flag_changes = store.apply_unseen_and_flagged(folder, &unseen, &flagged, keep_after)?;
            if store.flags_changed_here_after(folder, keep_after)? {
                // A flag kept from a change made here: the next sync must look again.
                store.set_sync_mark(folder, None)?;
            } else if report.flag_changes > 0 {
                store.set_sync_mark(folder, mark.as_deref())?;
            }
        }
        store.mark_folder_synced(folder)?;
        report.unchanged_folders = 1;
        debug!(flags = report.flag_changes, "folder unchanged on the server, skipped");
        return Ok(report);
    }

    let server_uids = session.all_uids().await?;
    let server_set: HashSet<u32> = server_uids.iter().copied().collect();
    let local_uids = store.list_uids(folder)?;
    let local_set: HashSet<u32> = local_uids.iter().copied().collect();

    let removed: Vec<u32> = local_uids.iter().copied().filter(|u| !server_set.contains(u)).collect();
    if !removed.is_empty() {
        report.removed_messages = store.delete_uids(folder, &removed)?;
    }

    let mut missing: Vec<u32> = server_uids.iter().copied().filter(|u| !local_set.contains(u)).collect();
    if local_uids.is_empty() && missing.len() > opts.initial_window {
        let skip = missing.len() - opts.initial_window;
        debug!(skipped = skip, "first sync: only fetching newest messages");
        missing.drain(..skip);
    } else if let Some(&oldest_local) = local_uids.first() {
        // Older messages we skipped on purpose during first sync stay skipped.
        missing.retain(|&u| u >= oldest_local);
    }

    // Everything on the server below the oldest message we keep is "older mail"
    // the user can ask for.
    let floor = local_uids.first().copied().into_iter().chain(missing.first().copied()).min();
    let older = floor.map_or(0, |f| server_uids.iter().filter(|u| **u < f).count());
    store.set_older_on_server(folder, older as u32)?;

    if !missing.is_empty() {
        let headers = session.fetch_headers(&missing).await?;
        let added = store.upsert_messages(folder, &headers)?;
        report.new_messages = headers.len();
        if synced_before && !renumbered {
            // Only mail above everything we had: a gap filled in later is old mail.
            let newest_before = local_uids.last().copied().unwrap_or(0);
            report.new_mail = headers
                .iter()
                .filter(|h| h.uid > newest_before && !h.flags.seen && !h.flags.deleted)
                .filter_map(|h| {
                    let (_, message) = added.iter().find(|(uid, _)| *uid == h.uid)?;
                    Some(NewMail {
                        message: *message,
                        folder,
                        from: h.from.as_ref().map(|a| a.display().to_string()).unwrap_or_default(),
                        subject: h.subject.clone(),
                    })
                })
                .collect();
        }
    }

    let existing: Vec<u32> = local_uids.iter().copied().filter(|u| server_set.contains(u)).collect();
    let mut kept_here = false;
    if !existing.is_empty() {
        let keep_after = unix_now() - opts.local_flags_seconds;
        let flags = session.fetch_flags(&existing).await?;
        report.flag_changes = store.update_flags(folder, &flags, keep_after)?;
        kept_here = store.flags_changed_here_after(folder, keep_after)?;
    }

    // Written last: the mail rows changed above cleared the old mark. When a flag
    // changed here was kept over the server's, no mark: the next sync looks again.
    store.set_sync_mark(folder, if kept_here { None } else { mark.as_deref() })?;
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

/// Now, in Unix seconds (what the store's `unixepoch()` gives).
fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}
