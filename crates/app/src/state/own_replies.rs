//! Own replies in conversations: answers the user sent, shown from the Sent
//! folder inside the conversations of the open folder.

use rustle_domain::{FolderRole, MessageSummary};
use tracing::{debug, error};

use super::MailState;

impl MailState {
    /// In a conversation, the answers the user sent are shown too, from the Sent folder,
    /// like Outlook and Gmail do. Not when the open folder is Sent itself.
    pub(super) fn add_own_replies(&self, found: &mut Vec<MessageSummary>) {
        if !self.grouping() || self.single.is_some() {
            return;
        }
        let Some(folder) = self.selected_folder.and_then(|f| self.folder(f)) else { return };
        if folder.role == Some(FolderRole::Sent) {
            return;
        }
        let threads: Vec<i64> = found.iter().map(|m| m.thread).filter(|t| *t != 0).collect();
        let sent = self.store.sent_in_threads(folder.account_id, &threads).unwrap_or_else(|e| {
            error!(error = %e, "could not load sent answers");
            Vec::new()
        });
        if sent.is_empty() {
            return;
        }
        debug!(count = sent.len(), "sent answers shown in conversations");
        found.extend(sent);
        found.sort_by_key(|m| std::cmp::Reverse((m.date, m.uid)));
    }

    /// A sent answer shown in a conversation of another folder: it doesn't live here.
    pub fn lives_elsewhere(&self, m: &MessageSummary) -> bool {
        self.grouping() && self.single.is_none() && self.selected_folder.is_some_and(|f| f != m.folder_id)
    }

    /// How many messages of this folder the list holds, folded ones included.
    /// Sent answers from another folder are not counted.
    pub fn loaded_len(&self) -> usize {
        self.loaded().filter(|m| !self.lives_elsewhere(m)).count()
    }
}
