//! Folder creation, renaming, deletion, and emptying on [`SessionPool`].

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use rustle_domain::{AccountId, Folder, FolderId, FolderRole, folder_label};
use rustle_storage::Store;
use tracing::{Instrument, info, info_span, warn};

use super::{Arc, SessionPool, UIDS_PER_COMMAND};
use crate::{EngineError, MailSession};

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

/// Folder names are reusable. Every destructive action needs a positive match
/// against the generation originally cached for this mailbox.
fn same_mailbox(expected: Option<u32>, actual: u32) -> Result<(), EngineError> {
    if actual == 0 || expected != Some(actual) {
        return Err(EngineError::Invalid("The folder changed on the server. Sync and try again.".into()));
    }
    Ok(())
}

pub(super) fn check_source(store: &Store, expected: &Folder) -> Result<(), EngineError> {
    let current = store.folder(expected.id)?;
    if current.account_id != expected.account_id
        || current.path != expected.path
        || current.uid_validity != expected.uid_validity
        || current.role != expected.role
        || current.delimiter != expected.delimiter
        || !expected.selectable
        || !current.selectable
    {
        return Err(EngineError::Invalid("The folder changed while waiting. Sync and try again.".into()));
    }
    Ok(())
}

impl SessionPool {
    /// Delete everything in Trash or Junk for good, also mail that was never
    /// downloaded. Returns the account and how many messages the server held.
    pub async fn empty_folder(&self, folder: FolderId) -> Result<(AccountId, usize), EngineError> {
        self.empty_folder_as_shown(self.store.folder(folder)?).await
    }

    pub(crate) async fn empty_folder_as_shown(&self, f: Folder) -> Result<(AccountId, usize), EngineError> {
        check_source(&self.store, &f)?;
        let folder = f.id;
        if !matches!(f.role, Some(FolderRole::Trash | FolderRole::Junk)) {
            return Err(EngineError::Invalid("Only Trash and Junk can be emptied.".into()));
        }
        let span = info_span!("empty_folder", account = %f.account_id, folder = %folder_label(&f.path));
        async {
            // The server is asked for everything in the folder, also for mail that was
            // never downloaded. Mail that a move or delete of its own holds is left to
            // that one, also while it still waits to be sent: should it fail, the mail
            // just stays here.
            let local = self.store.list_uids(folder)?;
            let (_claim, mine) = self.leaving.claim(folder, f.uid_validity, &local);
            let (_hidden, _) = self.store.hide_for_move(folder, f.uid_validity, &mine)?;
            let sent = Arc::new(AtomicBool::new(false));
            let (deleted, _late_claim) = self
                .run_until_sent(f.account_id, &sent, |s| {
                    let (store, source, sent) = (self.store.clone(), f.clone(), sent.clone());
                    let (leaving, local, mine) = (self.leaving.clone(), local.clone(), mine.clone());
                    Box::pin(async move {
                        check_source(&store, &source)?;
                        same_mailbox(source.uid_validity, s.select(&source.path).await?.uid_validity)?;
                        let uids = s.all_uids().await?;
                        check_source(&store, &source)?;
                        same_mailbox(source.uid_validity, s.select(&source.path).await?.uid_validity)?;
                        // Nothing is deleted yet. Until here a new login may start over.
                        let known: HashSet<u32> = local.into_iter().collect();
                        let new: Vec<u32> = uids.iter().copied().filter(|u| !known.contains(u)).collect();
                        let (late, new) = leaving.claim(source.id, source.uid_validity, &new);
                        let ours: HashSet<u32> = mine.into_iter().chain(new).collect();
                        let uids: Vec<u32> = uids.into_iter().filter(|u| ours.contains(u)).collect();
                        sent.store(true, Ordering::SeqCst);
                        for chunk in uids.chunks(UIDS_PER_COMMAND) {
                            s.expunge_messages(chunk).await?;
                        }
                        Ok((uids, late))
                    })
                })
                .await?;
            let count = deleted.len();
            self.store.remove_moved_uids(folder, f.uid_validity, &[mine, deleted].concat())?;
            self.store.set_older_on_server(folder, 0)?;
            info!(count, "folder emptied");
            Ok((f.account_id, count))
        }
        .instrument(span)
        .await
    }

    /// Make a new folder on the server, inside `parent` or at the top.
    pub async fn create_folder(
        &self,
        account: AccountId,
        parent: Option<FolderId>,
        name: &str,
    ) -> Result<FolderEdit, EngineError> {
        let _edit = self.leaving.folder_edit(account);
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
            // CREATE is final once acknowledged. Still propagate an EXAMINE
            // failure to the pool so it discards a broken connection.
            let (created, sent) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
            let inbox = folders.iter().find(|f| f.role == Some(FolderRole::Inbox)).map(|f| f.path.clone());
            let result = self
                .run_until_sent(account, &sent, |s| {
                    let (path, created, sent) = (path.clone(), created.clone(), sent.clone());
                    let inbox = inbox.clone().unwrap_or_else(|| "INBOX".into());
                    Box::pin(async move {
                        // CREATE must not go out twice. A connection that died or went stale
                        // while it waited fails at this harmless question instead, and a new
                        // login takes over. A plain no says the connection is fine.
                        if let Err(e) = s.examine(&inbox).await
                            && !matches!(e, EngineError::Server(_))
                        {
                            return Err(e);
                        }
                        sent.store(true, Ordering::SeqCst);
                        s.create_folder(&path).await?;
                        created.store(true, Ordering::SeqCst);
                        s.examine(&path).await
                    })
                })
                .await;
            let status = match result {
                Ok(status) => Some(status),
                Err(e) if created.load(Ordering::SeqCst) => {
                    warn!(error = %e, "folder created, awaiting UIDVALIDITY on refresh");
                    None
                }
                Err(e) => return Err(e),
            };
            let folder = self.store.upsert_folder(account, &path, Some(&delimiter), None)?;
            if let Some(status) = status {
                self.store.set_uid_validity(folder, status.uid_validity)?;
            }
            info!(%folder, inside = parent.is_some(), "folder created");
            Ok(FolderEdit::Created { folder, name: name.trim().to_string() })
        }
        .instrument(span)
        .await
    }

    /// Give a folder another name. It stays where it is, and its mail and subfolders stay with it.
    pub async fn rename_folder(&self, folder: FolderId, name: &str) -> Result<(AccountId, FolderEdit), EngineError> {
        self.rename_folder_as_shown(self.store.folder(folder)?, name).await
    }

    pub(crate) async fn rename_folder_as_shown(
        &self,
        f: Folder,
        name: &str,
    ) -> Result<(AccountId, FolderEdit), EngineError> {
        check_source(&self.store, &f)?;
        let folder = f.id;
        let _edit = self.leaving.folder_edit(f.account_id);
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
            let asked = Arc::new(AtomicBool::new(false));
            self.run_alone(f.account_id, |s| {
                let (from, to, inbox, asked) = (f.path.clone(), path.clone(), inbox.clone(), asked.clone());
                let (store, source) = (self.store.clone(), f.clone());
                Box::pin(async move {
                    check_source(&store, &source)?;
                    let pending = store.pending_folder_renames(source.account_id)?;
                    if pending.iter().any(|(id, _)| *id == source.id) {
                        return Err(EngineError::Invalid(RECOVERY_DEFERRED.into()));
                    }
                    // A second try after the rename was sent and its connection lost: it
                    // may have got through. Only then; a first try that never got that far
                    // says nothing about a folder with the new name on the server.
                    if asked.load(Ordering::SeqCst) {
                        let there = s.list_folders().await?;
                        if !there.iter().any(|f| f.path == from) && there.iter().any(|f| f.path == to) {
                            return same_mailbox(source.uid_validity, s.examine(&to).await?.uid_validity);
                        }
                    }
                    same_mailbox(source.uid_validity, s.examine(&from).await?.uid_validity)?;
                    // Servers refuse to rename the folder a connection has open.
                    s.examine(&inbox).await?;
                    asked.store(true, Ordering::SeqCst);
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

    /// Delete a folder with the promise that its mail goes to Trash.
    /// Returns the account, what happened, and the Trash folder if mail landed there.
    pub async fn delete_folder(
        &self,
        folder: FolderId,
    ) -> Result<(AccountId, FolderEdit, Option<FolderId>), EngineError> {
        self.delete_folder_confirmed(folder, false).await
    }

    /// The caller records the choice made in the confirmation dialog, before queuing the job.
    pub async fn delete_folder_confirmed(
        &self,
        folder: FolderId,
        permanent: bool,
    ) -> Result<(AccountId, FolderEdit, Option<FolderId>), EngineError> {
        self.delete_folder_as_shown(self.store.folder(folder)?, permanent).await
    }

    pub(crate) async fn delete_folder_as_shown(
        &self,
        f: Folder,
        permanent: bool,
    ) -> Result<(AccountId, FolderEdit, Option<FolderId>), EngineError> {
        check_source(&self.store, &f)?;
        let folder = f.id;
        let _edit = self.leaving.folder_edit(f.account_id);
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
        let trash =
            folders.iter().find(|t| t.role == Some(FolderRole::Trash) && t.selectable).filter(|t| !inside(t, &f));
        if permanent == trash.is_some() {
            return Err(EngineError::Invalid("Trash changed. Sync and confirm the folder deletion again.".into()));
        }
        let inbox = folders
            .iter()
            .find(|i| i.role == Some(FolderRole::Inbox))
            .map_or_else(|| "INBOX".to_string(), |i| i.path.clone());
        let span = info_span!("delete_folder", account = %f.account_id, %folder);
        async {
            // A move out of this folder that waits for flag changes goes first.
            self.wait_for_flags(f.account_id).await;
            let job = Arc::new(Removal::new(&f, inbox, trash.cloned()));
            let mut outcome = self
                .run_alone(f.account_id, |s| {
                    let (job, store) = (job.clone(), self.store.clone());
                    let leaving = self.leaving.clone();
                    Box::pin(async move {
                        // A sync using the pre-move UID list must finish before
                        // the rollback can give the same rows their new UIDs.
                        let _returns = leaving.returns.lock(job.source.id).await;
                        check_source(&store, &job.source)?;
                        // Both connections are ours, so a move that still holds mail of
                        // this folder waits behind us: keep the folder, and its mail.
                        if leaving.any_claimed(job.source.id) {
                            return Err(EngineError::Invalid(
                                "The folder changed while waiting. Sync and try again.".into(),
                            ));
                        }
                        job.remove(s, &store).await
                    })
                })
                .await;
            // A fresh connection is not retried by the pool. Recover on either
            // kind of connection, without issuing another move or delete.
            if outcome.is_err() && job.renaming.load(Ordering::SeqCst) {
                let recovered = self
                    .run_alone(f.account_id, |s| {
                        let (job, store) = (job.clone(), self.store.clone());
                        Box::pin(async move { recover_rename(s, &store, &job.source, &job.temporary).await })
                    })
                    .await;
                match recovered {
                    Ok(Recovery::Missing) if job.asked.load(Ordering::SeqCst) => outcome = Ok(()),
                    Ok(Recovery::Restored) => {
                        outcome = Err(EngineError::Invalid("Deletion interrupted. The folder was restored.".into()));
                    }
                    Ok(Recovery::Kept) => {
                        outcome = Err(EngineError::Invalid("The folder kept its temporary Rustle name.".into()));
                    }
                    Ok(Recovery::Deferred) => {
                        outcome = Err(EngineError::Invalid(RECOVERY_DEFERRED.into()));
                    }
                    Ok(Recovery::Missing | Recovery::Changed) => {}
                    Err(e) => {
                        warn!(error = %e, "folder recovery will resume on the next sync");
                        outcome = Err(EngineError::Invalid("Deletion interrupted. Sync to recover the folder.".into()));
                    }
                }
            }
            let messages = job.count.load(Ordering::SeqCst);
            if let Err(e) = outcome {
                if trash.is_some() && (messages > 0 || job.moving.load(Ordering::SeqCst)) {
                    return Err(EngineError::Server(format!(
                        "Folder deletion incomplete. Check Trash and the original folder. {e}"
                    )));
                }
                return Err(e);
            }
            self.store.remove_folder(folder)?;
            info!(messages, to_trash = trash.is_some(), "folder deleted");
            let edit = FolderEdit::Deleted { name: f.display_name(), messages, to_trash: trash.is_some() };
            Ok((f.account_id, edit, trash.filter(|_| messages > 0).map(|t| t.id)))
        }
        .instrument(span)
        .await
    }
}

/// State kept when a pooled connection has to be replaced during folder removal.
struct Removal {
    source: rustle_domain::Folder,
    trash: Option<rustle_domain::Folder>,
    inbox: String,
    temporary: String,
    count: AtomicUsize,
    moving: AtomicBool,
    renaming: AtomicBool,
    asked: AtomicBool,
}

/// A command can produce several untagged COPYUID replies in any order.
fn confirmed_moves(
    asked: &[u32],
    mut receipt: Vec<(u32, u32, u32)>,
    validity: u32,
    next: Option<u32>,
) -> Option<Vec<(u32, u32)>> {
    if validity == 0 || receipt.len() != asked.len() || asked.windows(2).any(|p| p[0] >= p[1]) {
        return None;
    }
    receipt.sort_unstable_by_key(|&(from, _, _)| from);
    let mut pairs = Vec::with_capacity(asked.len());
    let mut targets = HashSet::new();
    for (&uid, (from, generation, to)) in asked.iter().zip(receipt) {
        if from == 0 || from != uid || generation != validity || to == 0 || to < next.unwrap_or(1) {
            return None;
        }
        if !targets.insert(to) {
            return None;
        }
        pairs.push((from, to));
    }
    Some(pairs)
}

impl Removal {
    fn new(source: &rustle_domain::Folder, inbox: String, trash: Option<rustle_domain::Folder>) -> Self {
        let elapsed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let stamp = elapsed.as_nanos();
        let temporary = format!("{}-Rustle-{stamp}", source.path);
        Self {
            source: source.clone(),
            trash,
            inbox,
            temporary,
            count: AtomicUsize::new(0),
            moving: AtomicBool::new(false),
            renaming: AtomicBool::new(false),
            asked: AtomicBool::new(false),
        }
    }

    async fn remove(&self, s: &mut dyn MailSession, store: &Store) -> Result<(), EngineError> {
        let path = &self.source.path;
        if self.renaming.load(Ordering::SeqCst) {
            // The old path may already belong to another mailbox.
            return Err(EngineError::Invalid("Could not confirm folder deletion. Sync and check the folder.".into()));
        }
        if let Some(trash) = &self.trash {
            same_mailbox(trash.uid_validity, s.examine(&trash.path).await?.uid_validity)?;
        }
        same_mailbox(self.source.uid_validity, s.select(path).await?.uid_validity)?;
        let uids = s.all_uids().await?;

        // Avoid renaming at all if we already know the move cannot proceed.
        if self.trash.is_some() && !uids.is_empty() && !s.can_move_messages().await? {
            return Err(EngineError::Invalid("Moving mail to Trash safely requires MOVE or UIDPLUS.".into()));
        }

        // Some servers permit MOVE but refuse RENAME. Acquire the temporary
        // name before the first move, and never retry a move after a lost reply.
        self.rename_for_removal(s, store).await?;
        if let Some(trash) = &self.trash {
            // RENAME can carry a new child with it. Check before moving any mail.
            self.require_leaf(s, &self.temporary).await?;
            let before = s.examine(&trash.path).await?;
            same_mailbox(trash.uid_validity, before.uid_validity)?;
            same_mailbox(self.source.uid_validity, s.select(&self.temporary).await?.uid_validity)?;
            let mut moved = Vec::new();
            for chunk in uids.chunks(UIDS_PER_COMMAND) {
                self.moving.store(true, Ordering::SeqCst);
                // COPYUID may precede a failed STORE or a lost MOVE reply. Only
                // keep the receipt after the entire command succeeded.
                let copied = s.move_mapped(chunk, &trash.path).await?;
                self.moving.store(false, Ordering::SeqCst);
                self.count.fetch_add(chunk.len(), Ordering::SeqCst);
                if let Some(pairs) = confirmed_moves(chunk, copied, before.uid_validity, before.uid_next) {
                    moved.extend(pairs);
                }
            }
            if !s.all_uids().await?.is_empty() {
                return Err(EngineError::Invalid("New mail arrived. The folder was kept.".into()));
            }
            let result = self.delete_temporary(s, &[]).await;
            if self.asked.load(Ordering::SeqCst)
                && matches!(result, Err(EngineError::Server(_) | EngineError::NotUnderstood(_)))
                && !moved.is_empty()
                && moved.len() == uids.len()
            {
                self.restore_messages(s, store, trash, &mut moved).await?;
            }
            result
        } else {
            // Only reached after explicit confirmation of permanent deletion.
            self.count.store(uids.len(), Ordering::SeqCst);
            self.delete_temporary(s, &uids).await
        }
    }

    /// A definite DELETE refusal leaves the temporary mailbox in place. Undo
    /// only this job's moves. Never infer ownership from a range of Trash UIDs.
    async fn restore_messages(
        &self,
        s: &mut dyn MailSession,
        store: &Store,
        trash: &Folder,
        moved: &mut [(u32, u32)],
    ) -> Result<(), EngineError> {
        moved.sort_unstable_by_key(|&(_, uid)| uid);
        if moved.windows(2).any(|p| p[0].1 == p[1].1) {
            return Ok(());
        }
        // A returned UID must exceed every original UID, including those
        // in later batches and outside the cached window.
        let mut highest = moved.iter().map(|&(uid, _)| uid).max().unwrap_or(0);
        for chunk in moved.chunks(UIDS_PER_COMMAND) {
            self.require_leaf(s, &self.temporary).await?;
            let before = s.examine(&self.temporary).await?;
            same_mailbox(self.source.uid_validity, before.uid_validity)?;
            same_mailbox(trash.uid_validity, s.select(&trash.path).await?.uid_validity)?;
            check_source(store, &self.source)?;
            check_source(store, trash)?;
            let uids: Vec<_> = chunk.iter().map(|&(_, uid)| uid).collect();
            let receipt = s.move_mapped(&uids, &self.temporary).await?;
            let Some(pairs) = confirmed_moves(&uids, receipt, before.uid_validity, before.uid_next) else {
                return Ok(());
            };
            if pairs.iter().any(|&(_, new)| new <= highest) {
                return Ok(());
            }
            // Both sequences are keyed by the same Trash UIDs. Commit each
            // confirmed command before another one can fail or lose its reply.
            let mut restored = Vec::with_capacity(chunk.len());
            for (&(old, _), (_, new)) in chunk.iter().zip(pairs) {
                restored.push((old, new));
                highest = highest.max(new);
            }
            store.restore_folder_uids(&self.source, &self.temporary, trash, &restored)?;
            self.count.fetch_sub(chunk.len(), Ordering::SeqCst);
        }
        Ok(())
    }

    /// A remote child, even a non-selectable container, may have appeared
    /// since the last sync. DELETE need not fail on a parent mailbox.
    async fn require_leaf(&self, s: &mut dyn MailSession, path: &str) -> Result<(), EngineError> {
        let folders = s.list_folders().await?;
        let candidate = folders.iter().find(|f| f.path == path && f.role.is_none() && f.selectable);
        if candidate.is_none_or(|f| f.delimiter != self.source.delimiter) {
            return Err(EngineError::Invalid("The folder changed on the server. Sync and try again.".into()));
        }
        if let Some(delimiter) = self.source.delimiter.as_deref().filter(|d| !d.is_empty()) {
            let prefix = format!("{path}{delimiter}");
            if folders.iter().any(|f| f.path.starts_with(&prefix)) {
                return Err(EngineError::Invalid("Delete or move the folders inside it first.".into()));
            }
        }
        Ok(())
    }

    /// IMAP has no conditional DELETE. Take the old name out of service and
    /// recheck the mailbox and its contents before deleting the temporary path.
    async fn rename_for_removal(&self, s: &mut dyn MailSession, store: &Store) -> Result<(), EngineError> {
        // Some servers stop listing the subscription once the original name is gone.
        let subscribed = match s.is_subscribed(&self.source.path).await {
            Ok(subscribed) => Some(subscribed),
            Err(e) if e.connection_lost() || e.is_auth() => return Err(e),
            Err(_) => {
                warn!(folder = %self.source.id, "could not check folder subscription");
                None
            }
        };
        same_mailbox(self.source.uid_validity, s.examine(&self.source.path).await?.uid_validity)?;
        s.examine(&self.inbox).await?;
        self.require_leaf(s, &self.source.path).await?;
        store.begin_folder_rename_with_subscription(&self.source, &self.temporary, subscribed)?;
        self.renaming.store(true, Ordering::SeqCst);
        if let Err(e) = s.rename_only(&self.source.path, &self.temporary).await {
            if !e.connection_lost() {
                self.renaming.store(false, Ordering::SeqCst);
                store.finish_folder_rename(self.source.id, &self.temporary, false)?;
            }
            return Err(e);
        }
        Ok(())
    }

    async fn delete_temporary(&self, s: &mut dyn MailSession, expected: &[u32]) -> Result<(), EngineError> {
        self.require_leaf(s, &self.temporary).await?;
        let status = s.examine(&self.temporary).await?;
        let unchanged = Some(status.uid_validity) == self.source.uid_validity
            && status.exists as usize == expected.len()
            && (expected.is_empty() || s.all_uids().await? == expected);
        s.examine(&self.inbox).await?;
        if !unchanged {
            return Err(EngineError::Invalid(
                "The folder changed or received new mail. Its contents were kept.".into(),
            ));
        }
        self.asked.store(true, Ordering::SeqCst);
        s.delete_folder(&self.temporary).await?;
        // Another client can reuse and subscribe to the original name during
        // DELETE. Only clean up after a fresh LIST, never fail a confirmed deletion.
        if let Ok(folders) = s.list_folders().await
            && !folders.iter().any(|f| f.path == self.source.path)
        {
            s.unsubscribe_folder(&self.source.path).await;
        }
        Ok(())
    }
}

pub(crate) const RECOVERY_DEFERRED: &str = "Cannot inspect the folder. Sync will retry recovery.";

enum Recovery {
    Missing,
    Restored,
    Kept,
    Changed,
    Deferred,
}

#[derive(PartialEq, Eq)]
enum MailboxMatch {
    Original,
    AbsentOrReplaced,
    Unverified,
}

async fn identify_mailbox(
    s: &mut dyn MailSession,
    source: &Folder,
    candidate: Option<&rustle_protocol::RemoteFolder>,
) -> Result<MailboxMatch, EngineError> {
    let Some(folder) = candidate else { return Ok(MailboxMatch::AbsentOrReplaced) };
    if !folder.selectable || source.uid_validity.is_none_or(|v| v == 0) {
        return Ok(MailboxMatch::Unverified);
    }
    match s.examine(&folder.path).await {
        Ok(status) if status.uid_validity == 0 => Ok(MailboxMatch::Unverified),
        Ok(status) if Some(status.uid_validity) != source.uid_validity => Ok(MailboxMatch::AbsentOrReplaced),
        // A special-use replacement can be synced under a new id. Never send
        // a restoring RENAME for a temporary mailbox the server now uses itself.
        Ok(_) if folder.role.is_some() && folder.path != source.path => Ok(MailboxMatch::Unverified),
        Ok(_) => Ok(MailboxMatch::Original),
        Err(e @ (EngineError::Server(_) | EngineError::NotUnderstood(_))) => {
            if !s.is_alive().await {
                return Err(e.into_lost());
            }
            warn!(folder = %source.id, "could not check mailbox, will retry recovery");
            Ok(MailboxMatch::Unverified)
        }
        Err(e) => Err(e),
    }
}

/// After a disconnect, never replay the deletion or guess from a name suffix.
/// A mailbox may have received new mail, or either path may have been reused.
async fn recover_rename(
    s: &mut dyn MailSession,
    store: &Store,
    source: &Folder,
    temporary: &str,
) -> Result<Recovery, EngineError> {
    check_source(store, source)?;
    let folders = s.list_folders().await?;
    let candidate = folders.iter().find(|f| f.path == temporary);
    let original = folders.iter().find(|f| f.path == source.path);
    let defer = || {
        store.set_rename_deferred(source.id, temporary, true)?;
        Ok(Recovery::Deferred)
    };
    let renamed = identify_mailbox(s, source, candidate).await?;
    if renamed == MailboxMatch::Unverified {
        return defer();
    }
    if renamed == MailboxMatch::AbsentOrReplaced {
        // A restoring RENAME may have succeeded without a reply. Only release the
        // old id at its original path after verifying that generation as well.
        match identify_mailbox(s, source, original).await? {
            MailboxMatch::Unverified => return defer(),
            MailboxMatch::Original => {
                store.finish_folder_rename(source.id, temporary, false)?;
                return Ok(Recovery::Restored);
            }
            MailboxMatch::AbsentOrReplaced => {
                warn!(folder = %source.id, "neither name holds the original mailbox, detaching move rules");
                store.retire_folder_rename(source.id, temporary)?;
                return Ok(if candidate.is_none() { Recovery::Missing } else { Recovery::Changed });
            }
        }
    }
    let mut keep = original.is_some();
    if !keep {
        let inbox = folders.iter().find(|f| f.role == Some(FolderRole::Inbox)).map_or("INBOX", |f| f.path.as_str());
        s.examine(inbox).await?;
        check_source(store, source)?;
        store.set_rename_deferred(source.id, temporary, false)?;
        match s.rename_only(temporary, &source.path).await {
            Ok(()) => info!(folder = %source.id, "restored interrupted folder removal"),
            Err(e) if e.connection_lost() || e.is_auth() => return Err(e),
            Err(e) => {
                warn!(error = %e, "server refused to restore the name, following the temporary mailbox");
                keep = true;
            }
        }
    }
    if keep {
        // The temporary path is now permanent. Recheck it after a failed
        // RENAME, and never unsubscribe a client that reused the old name.
        if identify_mailbox(s, source, candidate).await? != MailboxMatch::Original {
            return defer();
        }
        let subscribed = store.rename_subscription(source.id, temporary)?;
        if let Err(e) = follow_subscription(s, &source.path, temporary, subscribed).await {
            if e.connection_lost() || e.is_auth() {
                return Err(e);
            }
            warn!(folder = %source.id, "could not restore the folder subscription");
        }
    }
    store.finish_folder_rename(source.id, temporary, keep)?;
    Ok(if keep { Recovery::Kept } else { Recovery::Restored })
}

async fn follow_subscription(
    s: &mut dyn MailSession,
    original: &str,
    temporary: &str,
    subscribed: Option<bool>,
) -> Result<(), EngineError> {
    let subscribed = match subscribed {
        Some(known) => known,
        // Older jobs and failed initial LSUB attempts have no recorded state.
        // Once the name is reused its subscription says nothing about the old mailbox.
        None => s.is_subscribed(original).await? && !s.list_folders().await?.iter().any(|f| f.path == original),
    };
    if subscribed {
        s.subscribe_folder(temporary).await?;
        if !s.list_folders().await?.iter().any(|f| f.path == original) {
            s.unsubscribe_folder(original).await;
        }
    }
    Ok(())
}

/// Run before LIST can drop the old folder and cascade into its mail and rules.
pub(crate) async fn recover_folder_renames(
    s: &mut dyn MailSession,
    store: &Store,
    account: &rustle_domain::Account,
    leaving: &Arc<crate::Leaving>,
    deferred: &mut Vec<(String, String)>,
) -> Result<u64, EngineError> {
    let seen = leaving.folder_edits_seen(account.id);
    let Some(pending) = leaving.apply_folder_list(account.id, seen, || store.pending_folder_renames(account.id)) else {
        return Ok(seen);
    };
    let pending = pending?;
    if pending.is_empty() {
        return Ok(seen);
    }
    for (folder, temporary) in pending {
        let _edit = leaving.folder_edit(account.id);
        let source = store.folder(folder)?;
        if source.account_id != account.id || store.get_account(account.id)?.config.imap != account.config.imap {
            return Err(EngineError::Invalid("Incoming server changed during recovery.".into()));
        }
        if matches!(recover_rename(s, store, &source, &temporary).await?, Recovery::Deferred) {
            deferred.push((source.path, temporary));
        }
    }
    Ok(leaving.folder_edits_seen(account.id))
}

#[cfg(test)]
mod tests {
    use super::confirmed_moves;

    #[test]
    fn only_a_complete_copyuid_bijection_can_carry_local_actions() {
        let verify = |pairs| confirmed_moves(&[1, 2], pairs, 7, Some(11));
        assert_eq!(verify(vec![(2, 7, 11), (1, 7, 13)]), Some(vec![(1, 13), (2, 11)]));
        assert!(verify(vec![(1, 7, 11)]).is_none());
        assert!(verify(vec![(1, 7, 11), (1, 7, 12)]).is_none());
        assert!(verify(vec![(1, 7, 11), (2, 7, 11)]).is_none());
        assert!(verify(vec![(1, 7, 11), (3, 7, 12)]).is_none());
        assert!(verify(vec![(1, 7, 11), (2, 8, 12)]).is_none());
        assert!(verify(vec![(1, 7, 10), (2, 7, 11)]).is_none());
    }
}
