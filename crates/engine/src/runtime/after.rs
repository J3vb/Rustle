//! What the engine does after a move, delete or folder change ends: tell the screen, and
//! look at the folders that changed (or sync again when the server said no).

use std::sync::{Arc, PoisonError};

use rustle_domain::{AccountId, FolderId, MessageId};
use tracing::warn;

use super::{Engine, Event};
use crate::FolderEdit;

impl Engine {
    pub(super) async fn after_folder_edit(
        self: Arc<Self>,
        folder: Option<FolderId>,
        result: Result<(AccountId, FolderEdit, Option<FolderId>), crate::EngineError>,
    ) {
        match result {
            Ok((account, edit, landed_in)) => {
                // Retry only the read if CREATE succeeded but EXAMINE failed.
                let mut refresh = landed_in;
                if let FolderEdit::Created { folder, .. } = &edit
                    && self.cfg.store.folder(*folder).is_ok_and(|f| f.uid_validity.is_none())
                {
                    refresh = Some(*folder);
                }
                let _ = self.events.send(Event::FolderEdited { account, edit }).await;
                self.spawn_refresh(account, refresh.into_iter().collect());
            }
            Err(e) => {
                warn!(error = %e, "folder change failed");
                let _ = self.events.send(Event::FolderEditFailed { folder, error: e.to_string() }).await;
            }
        }
    }

    pub(super) async fn after_relocate(
        self: Arc<Self>,
        account: Option<AccountId>,
        messages: Vec<MessageId>,
        landed_in: Vec<FolderId>,
        result: Result<AccountId, crate::EngineError>,
    ) {
        match result {
            Ok(account) => {
                let _ = self.events.send(Event::Relocated { account, count: messages.len() }).await;
                // The source folders are already right locally; only the folder the
                // mail landed in needs a look.
                self.spawn_refresh(account, landed_in);
            }
            Err(e) => {
                warn!(error = %e, "move/delete failed");
                let _ = self.events.send(Event::RelocateFailed { error: e.to_string(), messages }).await;
                // The mail left the list before the server said no: a full sync brings it back.
                if let Some(account) = account {
                    self.sync_after_now(account);
                }
            }
        }
    }

    /// A sync that starts after now: a move or delete failed, and a sync that is already
    /// running may have left its mail out. Its mail comes back with this one.
    pub(super) fn sync_after_now(self: Arc<Self>, account: AccountId) {
        self.sync_again.lock().unwrap_or_else(PoisonError::into_inner).insert(account);
        self.spawn_sync(account);
    }
}
