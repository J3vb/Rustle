//! The draft's copy in the server's Drafts folder: made when the message is closed
//! and kept, replaced by each newer version, removed when it is sent or thrown away.

use gpui::App;
use rustle_engine::Command;
use tracing::debug;

use super::ComposeView;
use crate::compose_logic::to_server_draft;

impl ComposeView {
    /// Engine work that puts this version in the server's Drafts folder. A copy kept
    /// for another account before (the sender was changed) is removed there.
    pub(super) fn server_copy(&mut self, cx: &App, revision: Option<String>) -> Vec<Command> {
        // Never replace a complete server copy with one missing a temporarily unavailable file.
        if self.missing_copies() || !self.saved_forward_ready() || self.files.iter().any(|(_, size)| size.is_none()) {
            return Vec::new();
        }
        let (Some(sender), Some(token)) = (self.sender().cloned(), self.server_token.clone()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let Some(old) = self.server_account.filter(|a| *a != sender.account) {
            out.push(Command::DeleteDraftOnServer { account: old, token: token.clone() });
        }
        let mut draft = to_server_draft(&self.seed, &self.typed(cx));
        draft.files = self.files.iter().map(|(p, _)| p.clone()).collect();
        draft.saved_attachments = self.saved_attachments.clone();
        draft.file_selection = self.file_selection;
        draft.file_tokens = self.file_tokens.clone();
        draft.file_placements = self.file_placements.clone();
        draft.upload_revision = revision;
        draft.from = sender.alias_address();
        debug!(account = %sender.account, "draft goes to the server's Drafts folder");
        out.push(Command::SaveDraftOnServer { account: sender.account, draft: Box::new(draft), token });
        self.server_account = Some(sender.account);
        out
    }

    /// Engine work that removes the copy from the server, if one was made.
    pub(super) fn forget_server_copy(&mut self) -> Option<Command> {
        let account = self.server_account.take()?;
        let token = self.server_token.take()?;
        Some(Command::DeleteDraftOnServer { account, token })
    }
}
