//! Deleting mail: what leaves the list, the question before a delete for good, and
//! the mail that is kept out of the list while its delete can still be undone.

use rustle_domain::{AccountId, FolderId, FolderRole, MessageId};
use rustle_engine::Command;
use tracing::info;

use super::{MailState, Status};

impl MailState {
    /// Keep these out of the list: their delete is on its way or waits for a possible undo.
    pub fn hold_back(&mut self, ids: &[MessageId]) {
        self.held.extend(ids.iter().copied());
        self.refresh_counts();
    }

    /// The delete of these was called off: they are back in the list.
    pub fn bring_back(&mut self, ids: &[MessageId]) {
        self.held.retain(|id| !ids.contains(id));
        info!(count = ids.len(), "delete undone");
        self.reload();
        if let Some(ix) = ids.first().and_then(|id| self.messages.iter().position(|m| m.id == *id)) {
            // Chosen alone: rows that were marked meanwhile are let go, so the next key
            // works on the mail that is shown.
            self.select_message(ix);
        }
        // Counted in the store: mail that went another way meanwhile is not back.
        let back = ids.iter().filter(|id| self.store.message_location(**id).is_ok()).count();
        self.status = match back {
            0 => Status::Error("Nothing to bring back: the mail was deleted or moved somewhere else".into()),
            1 => Status::Ok("1 message is back".into()),
            n => Status::Ok(format!("{n} messages are back")),
        };
    }

    /// The engine did not take the delete of these: they show again.
    pub fn show_again(&mut self, ids: &[MessageId]) {
        self.held.retain(|id| !ids.contains(id));
        self.refresh_counts();
    }

    /// A move or delete ended. Mail whose delete still `waiting` for an undo stays hidden.
    /// The mail of a delete that `failed` shows again. Of the rest, only what is still in
    /// the store stays hidden (its delete is on its way). What is gone from the store is
    /// forgotten, or a new mail that gets its row number would never show.
    pub fn a_delete_ended(&mut self, failed: &[MessageId], waiting: &[MessageId]) {
        let store = &self.store;
        self.held.retain(|id| waiting.contains(id) || (!failed.contains(id) && store.message_location(*id).is_ok()));
        self.refresh_counts();
    }

    /// Held mail stays in the store until its delete is done: the folder counts (and the
    /// unread number on the taskbar) leave it out already, like the list does.
    pub(super) fn uncount_held(&mut self) {
        let gone: Vec<(FolderId, bool)> = self
            .held
            .iter()
            .filter_map(|id| {
                Some((self.store.message_location(*id).ok()?.folder, self.store.message_flags(*id).ok()?.seen))
            })
            .collect();
        for (folder, seen) in gone {
            if let Some(f) = self.accounts.iter_mut().flat_map(|t| t.folders.iter_mut()).find(|f| f.id == folder) {
                f.total = f.total.saturating_sub(1);
                f.unread = f.unread.saturating_sub(u32::from(!seen));
            }
        }
    }

    #[cfg(test)]
    pub fn hidden_for_a_delete(&self) -> usize {
        self.held.len()
    }

    /// The question was about other mail than what is chosen now: it is over, and does
    /// not come back when that mail is chosen again.
    pub fn settle_delete_question(&mut self) {
        if self.confirm_delete.as_ref().is_some_and(|(asked, _)| *asked != self.selection()) {
            info!("delete for good: the selection changed, question dropped");
            let (_, question) = self.confirm_delete.take().unwrap_or_default();
            if self.status == Status::Ok(question) {
                self.status = Status::Idle;
            }
        }
    }

    /// Delete the selected message: it leaves the list now and the next one is selected.
    pub fn delete_selected(&mut self) -> Vec<Command> {
        let ids = self.selection();
        if ids.is_empty() {
            return Vec::new();
        }
        // (message, its folder) of everything chosen.
        let chosen: Vec<(MessageId, FolderId)> =
            self.loaded().filter(|m| ids.contains(&m.id)).map(|m| (m.id, m.folder_id)).collect();
        let for_good = chosen.iter().filter(|(_, folder)| self.deletes_for_good(*folder)).count();
        if for_good > 0 && self.confirm_delete.as_ref().map(|(asked, _)| asked) != Some(&ids) {
            let question = match (ids.len(), for_good) {
                (1, _) => "Delete this message for good?".to_string(),
                (n, g) if n == g => format!("Delete {n} messages for good?"),
                (n, g) => format!("Delete {n} messages? {g} of them will be gone for good."),
            };
            info!(count = ids.len(), for_good, "delete for good: asking first");
            // Not an error: the question is on screen, and nothing went wrong.
            self.status = Status::Ok(question.clone());
            self.confirm_delete = Some((ids, question));
            return Vec::new();
        }
        self.confirm_delete = None;
        // One command per account: the engine works on one mailbox at a time.
        let mut per_account: Vec<(Option<AccountId>, Vec<MessageId>)> = Vec::new();
        for (id, folder) in &chosen {
            let account = self.folder(*folder).map(|f| f.account_id);
            match per_account.iter_mut().find(|(a, _)| *a == account) {
                Some((_, list)) => list.push(*id),
                None => per_account.push((account, vec![*id])),
            }
        }
        self.take_out(&ids);
        info!(count = ids.len(), "delete requested");
        per_account.into_iter().map(|(_, list)| Command::Delete(list)).collect()
    }

    /// True when Delete in this folder can't be undone: it is the Trash, or the
    /// account has no Trash at all.
    fn deletes_for_good(&self, folder: FolderId) -> bool {
        let Some(tree) = self.accounts.iter().find(|t| t.folders.iter().any(|f| f.id == folder)) else {
            return false;
        };
        tree.folders.iter().find(|f| f.role == Some(FolderRole::Trash)).is_none_or(|trash| trash.id == folder)
    }

    /// The question on screen before a delete for good, while the same mail is still selected.
    pub fn delete_question(&self) -> Option<&str> {
        let (asked, question) = self.confirm_delete.as_ref()?;
        (*asked == self.selection()).then_some(question.as_str())
    }

    /// The answer was no: nothing is deleted.
    pub fn forget_delete_question(&mut self) {
        if self.confirm_delete.take().is_some() {
            info!("delete for good: called off");
            self.status = Status::Ok("Nothing deleted".into());
        }
    }
}
