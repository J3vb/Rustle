//! The answer to a folder made, renamed or deleted: tell the app, and show mail that
//! went to Trash there.

use std::sync::Arc;

use rustle_domain::{AccountId, FolderId};
use tracing::warn;

use super::{Engine, Event};
use crate::actions::FolderEdit;

impl Engine {
    pub(super) async fn after_folder_edit(
        self: Arc<Self>,
        folder: Option<FolderId>,
        result: Result<(AccountId, FolderEdit, Option<FolderId>), crate::EngineError>,
    ) {
        match result {
            Ok((account, edit, landed_in)) => {
                let _ = self.events.send(Event::FolderEdited { account, edit }).await;
                // Mail of a deleted folder went to Trash: show it there.
                self.spawn_refresh(account, landed_in.into_iter().collect());
            }
            Err(e) => {
                warn!(error = %e, "folder change failed");
                let _ = self.events.send(Event::FolderEditFailed { folder, error: e.to_string() }).await;
            }
        }
    }
}
