//! Own replies in conversations: answers the user sent, shown from the Sent
//! folder inside the conversations of the open folder.

use rustle_domain::{AccountId, FolderId, FolderRole, MessageSummary};
use tracing::{debug, error};

use super::MailState;

impl MailState {
    /// In a conversation, the answers the user sent are shown too, from the Sent folder,
    /// like Outlook and Gmail do. Not when the open folder is Sent itself.
    pub(super) fn add_own_replies(&self, found: &mut Vec<MessageSummary>) {
        if !self.grouping() || self.single.is_some() {
            return;
        }
        // All inboxes: each account's answers, for the conversations of its own Inbox.
        let open: Vec<(AccountId, FolderId)> = if self.all_inboxes && self.search.is_none() {
            self.inboxes().map(|f| (f.account_id, f.id)).collect()
        } else {
            let Some(folder) = self.selected_folder.and_then(|f| self.folder(f)) else { return };
            if folder.role == Some(FolderRole::Sent) {
                return;
            }
            vec![(folder.account_id, folder.id)]
        };
        let mut sent = Vec::new();
        for (account, folder) in open {
            let threads: Vec<i64> =
                found.iter().filter(|m| m.folder_id == folder).map(|m| m.thread).filter(|t| *t != 0).collect();
            if threads.is_empty() {
                continue;
            }
            sent.extend(self.store.sent_in_threads(account, &threads).unwrap_or_else(|e| {
                error!(error = %e, "could not load sent answers");
                Vec::new()
            }));
        }
        if sent.is_empty() {
            return;
        }
        debug!(count = sent.len(), "sent answers shown in conversations");
        found.extend(sent);
        found.sort_by_key(|m| std::cmp::Reverse((m.date, m.uid)));
    }

    /// A sent answer shown in a conversation of another folder: it doesn't live here.
    pub fn lives_elsewhere(&self, m: &MessageSummary) -> bool {
        if !self.grouping() || self.single.is_some() {
            return false;
        }
        if self.all_inboxes && self.search.is_none() {
            return self.inboxes().all(|f| f.id != m.folder_id);
        }
        self.selected_folder.is_some_and(|f| f != m.folder_id)
    }

    /// How many messages of this folder the list holds, folded ones included.
    /// Sent answers from another folder are not counted.
    pub fn loaded_len(&self) -> usize {
        self.loaded().filter(|m| !self.lives_elsewhere(m)).count()
    }
}
