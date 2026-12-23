//! Moving and deleting mail on the server: the user's own clicks, and the rules.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rustle_domain::folder_label;
use rustle_domain::{AccountId, FolderId, FolderRole, MessageId, MessageLocation};
use rustle_storage::Store;
use tracing::{Instrument, info, info_span};

use super::{SessionPool, UIDS_PER_COMMAND, check_validity, folders};
use crate::EngineError;
use crate::backend::MailSession;

/// Where a delete or move goes on the server.
#[derive(Clone)]
pub(super) enum Target {
    Folder(rustle_domain::Folder),
    /// With the sign that the destination is no longer the folder the rule was made for.
    Rule(rustle_domain::Folder, Arc<AtomicBool>),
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
            // Claim the mail before any waiting: an "Empty" meanwhile must leave it alone.
            // A mail another move or delete already holds is left to that one. Sending a
            // second command for it could leave two copies on a server without MOVE.
            let mut claimed = Vec::with_capacity(groups.len());
            for mut group in groups {
                let loc = &group.source;
                if matches!(&target, Target::Folder(f) if f.path == loc.folder_path) {
                    continue;
                }
                group.messages.sort_unstable_by_key(|m| m.0);
                group.messages.dedup_by_key(|m| m.0);
                let uids: Vec<_> = group.messages.iter().map(|m| m.0).collect();
                let (claim, uids) = self.leaving.claim(loc.folder, loc.uid_validity, &uids);
                claimed.push((group, claim, uids));
            }
            self.wait_for_flags(account).await;
            for (mut group, _claim, uids) in claimed {
                // The folder may have been renamed while this waited.
                group.source.folder_path = self.store.folder(group.source.folder)?.path;
                let loc = &group.source;
                let (_hidden, uids) = self.store.hide_for_move(loc.folder, loc.uid_validity, &uids)?;
                group.messages.retain(|m| uids.binary_search(&m.0).is_ok());
                if uids.is_empty() {
                    continue;
                }
                self.send_move(group, &uids, &target, &Arc::default()).await?;
            }
            Ok(account)
        }
        .instrument(span)
        .await
    }

    /// A pooled connection can have died or gone stale while it waited. That shows when
    /// the folders are opened, and then a new login does the work. Once `sent` is set a
    /// MOVE or COPY is on its way, and this never sends another: a lost answer could
    /// otherwise leave two copies.
    pub(super) async fn send_move(
        &self,
        group: MoveGroup,
        uids: &[u32],
        target: &Target,
        sent: &Arc<AtomicBool>,
    ) -> Result<(), EngineError> {
        let loc = &group.source;
        self.run_until_sent(loc.account, sent, |s| {
            let (store, leaving, sent) = (self.store.clone(), self.leaving.clone(), sent.clone());
            let (group, uids, target) = (group.clone(), uids.to_vec(), target.clone());
            Box::pin(async move {
                match target {
                    Target::Folder(dest) | Target::Rule(dest, _) if dest.role == Some(FolderRole::Inbox) => {
                        group.return_to_inbox(s, &store, &leaving, &dest, &sent).await
                    }
                    Target::Rule(dest, unavailable) => {
                        group.send_rule_move(s, &store, &dest, &uids, &unavailable, &sent).await
                    }
                    Target::Folder(dest) => {
                        group.open_source(s, &store, Some(&dest)).await?;
                        sent.store(true, Ordering::SeqCst);
                        s.move_messages(&uids, &dest.path).await
                    }
                    // Never marked as sent: deleting the same mail twice does no harm.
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
pub(super) struct MoveGroup {
    pub(super) source: MessageLocation,
    pub(super) messages: Vec<(u32, MessageId)>,
}

impl MoveGroup {
    /// Recheck both names after waiting for the session. A pending RENAME means
    /// that another client may already have taken over the old path.
    pub(super) async fn open_source(
        &self,
        s: &mut dyn MailSession,
        store: &Store,
        dest: Option<&rustle_domain::Folder>,
    ) -> Result<(), EngineError> {
        let loc = &self.source;
        let status = s.open_write(&loc.folder_path).await?;
        check_validity(loc, status.uid_validity)?;
        self.check_open_source(store, dest)
    }

    pub(super) fn check_open_source(
        &self,
        store: &Store,
        dest: Option<&rustle_domain::Folder>,
    ) -> Result<(), EngineError> {
        let loc = &self.source;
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
        sent: &AtomicBool,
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
            sent.store(true, Ordering::SeqCst);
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
