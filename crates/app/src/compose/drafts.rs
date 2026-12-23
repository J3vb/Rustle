//! Local draft saves and recovery when the disk cannot accept a write during lock.

use gpui::{App, Context};
use rustle_domain::{AccountId, DraftContent, DraftId, SavedDraft};
use rustle_engine::Command;
use rustle_storage::vault::LockedDraft;
use rustle_storage::{DbKey, VaultError};
use tracing::warn;

use super::{AUTOSAVE_DELAY, ComposeEvent, ComposeView, SAVE_FAILED, Sender};

impl ComposeView {
    pub fn lock_draft(&self, key: &DbKey, cx: &App) -> Result<LockedDraft, VaultError> {
        let account = self.draft_account().ok_or(VaultError::MissingKey)?;
        key.lock_draft(self.draft_id, account, &self.content(cx))
    }

    pub fn recover(
        id: Option<DraftId>,
        account: AccountId,
        content: DraftContent,
        senders: Vec<Sender>,
        cx: &mut Context<Self>,
    ) -> Self {
        let draft = SavedDraft { id: id.unwrap_or(DraftId(0)), account, content, updated_at: 0 };
        let mut editor = Self::resume(&draft, senders, cx);
        editor.draft_id = id;
        editor.recovered = true;
        editor.error = Some(SAVE_FAILED.into());
        editor
    }

    pub(super) fn draft_account(&self) -> Option<AccountId> {
        self.missing_sender.as_ref().map(|s| s.0).or_else(|| self.sender().map(|s| s.account))
    }

    /// A saved id only identifies an older version. Success means these exact edits were written.
    pub fn save_draft(&mut self, cx: &mut Context<Self>) -> bool {
        self.try_save(None, cx) == Some(true)
    }

    /// Some(false) is an untouched message, None a failed save that must keep its editor open.
    pub(super) fn try_save(&mut self, revision: Option<&str>, cx: &mut Context<Self>) -> Option<bool> {
        if self.draft_id.is_none() && !self.busy && !self.is_edited(cx) {
            return Some(false);
        }
        if let (Some(store), Some(account)) = (&self.store, self.draft_account()) {
            match store.save_draft_with_revision(self.draft_id, account, &self.content(cx), revision) {
                Ok(id) => {
                    self.draft_id = Some(id);
                    self.recovered = false;
                    if self.error.as_deref() == Some(SAVE_FAILED) {
                        self.error = None;
                    }
                    cx.emit(ComposeEvent::DraftSaved);
                    cx.notify();
                    return Some(true);
                }
                Err(e) => warn!(error = %e, "could not save the draft"),
            }
        }
        self.error = Some(SAVE_FAILED.into());
        cx.notify();
        None
    }

    #[cfg(test)]
    pub fn disconnect_store(&mut self) {
        self.store = None;
    }

    pub fn can_close(&mut self, cx: &mut Context<Self>) -> bool {
        self.try_save(None, cx).is_some()
    }

    /// Save the draft a moment after the last change.
    pub(super) fn save_soon(&mut self, cx: &mut Context<Self>) {
        if self.store.is_none() {
            return;
        }
        self.save_round += 1;
        let round = self.save_round;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(AUTOSAVE_DELAY).await;
            let _ = this.update(cx, |t, cx| {
                if t.save_round == round && !t.busy {
                    t.save_draft(cx);
                }
            });
        })
        .detach();
    }

    /// Closes the screen like Esc, to show the mail behind it, but only when nothing is lost.
    /// `false`: writing stays. The message is being sent or could not be saved, or a link or
    /// contact filled it in and it is still untouched, so Esc would not keep it.
    pub fn set_aside(&mut self, cx: &mut Context<Self>) -> bool {
        if self.busy || (self.prefilled && self.draft_id.is_none() && !self.is_edited(cx)) {
            return false;
        }
        let Some((kept, copy)) = self.save_draft_for_close(cx) else { return false };
        for cmd in copy {
            cx.emit(ComposeEvent::Engine(Box::new(cmd)));
        }
        cx.emit(ComposeEvent::Close { kept });
        true
    }

    /// Delete the saved draft: the message was sent or thrown away. Gives the
    /// engine work that removes its copy from the server, if it has one.
    #[must_use]
    pub fn drop_draft(&mut self) -> Option<Command> {
        // No late autosave may bring it back.
        self.save_round += 1;
        if let (Some(store), Some(id)) = (&self.store, self.draft_id.take())
            && let Err(e) = store.delete_draft(id)
        {
            warn!(error = %e, "could not delete the draft");
        }
        self.forget_server_copy()
    }
}
