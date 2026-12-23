//! Deleting mail: what leaves the list, the question before a delete for good, and
//! the mail that is kept out of the list while its delete can still be undone.

use std::collections::HashSet;

use rustle_domain::{AccountId, FolderId, FolderRole, MessageId};
use rustle_engine::Command;
use tracing::info;

use super::{MailState, Status, as_set};

/// Where a mail kept out of the list for a delete is: its folder and its number on the
/// server. Not its row number: the store can give that to a new mail once the row is gone.
pub(super) type HeldPlace = (FolderId, u32);

impl MailState {
    /// Keep these out of the list: their delete is on its way or waits for a possible undo.
    pub fn hold_back(&mut self, ids: &[MessageId]) {
        for id in ids {
            let Ok(at) = self.store.message_location(*id) else { continue };
            if self.held.insert((at.folder, at.uid), *id).is_none() {
                // The counts on screen go with the rows on screen, which may be read already.
                let seen = self.taken_seen.get(id).copied();
                let seen = seen.or_else(|| self.store.message_flags(*id).ok().map(|f| f.seen)).unwrap_or(true);
                self.count(at.folder, seen, -1);
            }
        }
    }

    /// The delete of these was called off: they are back in the list.
    pub fn bring_back(&mut self, ids: &[MessageId]) {
        let in_store = self.held_in_store();
        let chosen = as_set(ids);
        let back = self.held.iter().filter(|(place, id)| chosen.contains(id) && in_store.contains(place)).count();
        self.held.retain(|_, id| !chosen.contains(id));
        info!(count = ids.len(), "delete undone");
        self.reload();
        if let Some(ix) = ids.first().and_then(|id| self.messages.iter().position(|m| m.id == *id)) {
            // Chosen alone: rows that were marked meanwhile are let go, so the next key
            // works on the mail that is shown.
            self.select_message(ix);
        }
        // Counted in the store: mail that went another way meanwhile is not back.
        self.status = match back {
            0 => Status::Error("Nothing to bring back: the mail was deleted or moved somewhere else".into()),
            1 => Status::Ok("1 message is back".into()),
            n => Status::Ok(format!("{n} messages are back")),
        };
    }

    /// The engine did not take the delete of these: they show again.
    pub fn show_again(&mut self, ids: &[MessageId]) {
        let chosen = as_set(ids);
        self.let_go(|_, id| chosen.contains(id));
    }

    /// A move or delete ended. Mail whose delete still `waiting` for an undo stays hidden.
    /// The mail of a delete that `failed` shows again. Of the rest, only what is still in
    /// the store stays hidden (its delete is on its way). What is gone from the store is
    /// forgotten, or a new mail that gets its place would never show.
    pub fn a_delete_ended(&mut self, failed: &[MessageId], waiting: &[MessageId]) {
        let in_store = self.held_in_store();
        let (failed, waiting) = (as_set(failed), as_set(waiting));
        self.let_go(|place, id| !waiting.contains(id) && (failed.contains(id) || !in_store.contains(place)));
    }

    /// Of `ids`, the held mail that is still where it was held: what a held delete may
    /// send. A row number the store gave to a new mail meanwhile is left out.
    pub fn still_held(&self, ids: &[MessageId]) -> Vec<MessageId> {
        let here = |id: &MessageId| self.store.message_location(*id).map(|at| (at.folder, at.uid));
        ids.iter().copied().filter(|id| here(id).is_ok_and(|place| self.held.get(&place) == Some(id))).collect()
    }

    /// Stop holding the mail `which` picks. What is still in the store counts again.
    fn let_go(&mut self, which: impl Fn(&HeldPlace, &MessageId) -> bool) {
        let in_store = self.held_in_store();
        let gone: Vec<(HeldPlace, MessageId)> =
            self.held.iter().filter(|(place, id)| which(place, id)).map(|(p, i)| (*p, *i)).collect();
        for (place, id) in gone {
            self.held.remove(&place);
            if in_store.contains(&place) {
                let seen = self.store.message_flags(id).map_or(true, |f| f.seen);
                self.count(place.0, seen, 1);
            }
        }
    }

    /// UIDVALIDITY can change during the undo period. A replacement with the same UID
    /// has a different, non-reusable message ID.
    fn held_in_store(&self) -> HashSet<HeldPlace> {
        let folders: HashSet<_> = self.held.keys().map(|(folder, _)| *folder).collect();
        let mut found = HashSet::new();
        for folder in folders {
            for (uid, id) in self.store.visible_mail_ids(folder).unwrap_or_default() {
                if self.held.get(&(folder, uid)) == Some(&id) {
                    found.insert((folder, uid));
                }
            }
        }
        found
    }

    /// True for a row of held mail: the list leaves it out.
    pub(super) fn is_held(&self, m: &rustle_domain::MessageSummary) -> bool {
        self.held.get(&(m.folder_id, m.uid)) == Some(&m.id)
    }

    /// Change the counts on screen of `folder` by `by` (-1 or 1) for one mail.
    fn count(&mut self, folder: FolderId, seen: bool, by: i64) {
        if let Some(f) = self.accounts.iter_mut().flat_map(|t| t.folders.iter_mut()).find(|f| f.id == folder) {
            let step = |n: u32| (i64::from(n) + by).max(0) as u32;
            f.total = step(f.total);
            if !seen {
                f.unread = step(f.unread);
            }
        }
    }

    /// Held mail stays in the store until its delete is done: counts read from the store
    /// (and the unread number on the taskbar) leave it out already, like the list does.
    pub(super) fn uncount_held(&mut self) {
        let in_store = self.held_in_store();
        let held: Vec<(FolderId, MessageId)> =
            self.held.iter().filter(|(place, _)| in_store.contains(place)).map(|(p, id)| (p.0, *id)).collect();
        for (folder, id) in held {
            // The store's flag, as the counts just read from it.
            let seen = self.store.message_flags(id).map_or(true, |f| f.seen);
            self.count(folder, seen, -1);
        }
    }

    #[cfg(test)]
    pub fn hidden_for_a_delete(&self) -> usize {
        self.held.len()
    }

    /// The question was about other mail than what is chosen now: it is over, and does
    /// not come back when that mail is chosen again.
    pub fn settle_delete_question(&mut self) {
        if self.confirm_delete.as_ref().is_some_and(|(asked, _, _)| *asked != self.selection()) {
            info!("delete for good: the selection changed, question dropped");
            let (_, _, question) = self.confirm_delete.take().unwrap_or_default();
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
        let asked = as_set(&ids);
        let chosen: Vec<(MessageId, FolderId)> =
            self.loaded().filter(|m| asked.contains(&m.id)).map(|m| (m.id, m.folder_id)).collect();
        let permanent: Vec<_> =
            chosen.iter().filter(|(_, folder)| self.deletes_for_good(*folder)).map(|m| m.0).collect();
        let for_good = permanent.len();
        let confirmed = self.confirm_delete.as_ref().is_some_and(|(all, gone, _)| all == &ids && gone == &permanent);
        if for_good > 0 && !confirmed {
            let question = match (ids.len(), for_good) {
                (1, _) => "Delete this message for good?".to_string(),
                (n, g) if n == g => format!("Delete {n} messages for good?"),
                (n, g) => format!("Delete {n} messages? {g} of them will be gone for good."),
            };
            info!(count = ids.len(), for_good, "delete for good: asking first");
            // Not an error: the question is on screen, and nothing went wrong.
            self.status = Status::Ok(question.clone());
            self.confirm_delete = Some((ids, permanent, question));
            return Vec::new();
        }
        self.confirm_delete = None;
        // Keep ordinary moves separate from explicitly confirmed permanent deletions.
        let mut per_account: Vec<(Option<AccountId>, bool, Vec<MessageId>)> = Vec::new();
        for (id, folder) in &chosen {
            let account = self.folder(*folder).map(|f| f.account_id);
            let permanent = self.deletes_for_good(*folder);
            match per_account.iter_mut().find(|(a, p, _)| *a == account && *p == permanent) {
                Some((_, _, list)) => list.push(*id),
                None => per_account.push((account, permanent, vec![*id])),
            }
        }
        self.taken_seen = self.loaded().filter(|m| asked.contains(&m.id)).map(|m| (m.id, m.flags.seen)).collect();
        self.take_out(&ids);
        info!(count = ids.len(), "delete requested");
        per_account
            .into_iter()
            .map(|(_, permanent, ids)| if permanent { Command::Expunge(ids) } else { Command::Delete(ids) })
            .collect()
    }

    /// Only offer a notice action when a move to a selectable Trash is possible.
    pub fn can_delete_from_notice(&self, folder: FolderId) -> bool {
        self.folder(folder).is_some() && !self.deletes_for_good(folder)
    }

    /// Move one message to Trash without opening it (a button on a new-mail notice).
    /// Mail in Trash, or in an account without a Trash, is left alone: that would delete it for good.
    pub fn delete_one(&mut self, id: MessageId) -> Vec<Command> {
        let Ok(Some(m)) = self.store.message_summary(id) else { return Vec::new() };
        if !self.can_delete_from_notice(m.folder_id) {
            return Vec::new();
        }
        self.take_out(&[id]);
        info!("deleted from a notice");
        vec![Command::Delete(vec![id])]
    }

    /// True when Delete in this folder can't be undone: it is the Trash, or the
    /// account has no Trash at all.
    fn deletes_for_good(&self, folder: FolderId) -> bool {
        let Some(tree) = self.accounts.iter().find(|t| t.folders.iter().any(|f| f.id == folder)) else {
            return false;
        };
        tree.folders
            .iter()
            .find(|f| f.role == Some(FolderRole::Trash) && f.selectable)
            .is_none_or(|trash| trash.id == folder)
    }

    /// The question on screen before a delete for good, while the same mail is still selected.
    pub fn delete_question(&self) -> Option<&str> {
        let (asked, _, question) = self.confirm_delete.as_ref()?;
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
