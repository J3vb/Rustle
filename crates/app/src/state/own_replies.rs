//! Own replies in conversations: answers the user sent, shown from the Sent
//! folder inside the conversations of the open folder.

use rustle_domain::{AccountId, FolderId, FolderRole, MessageSummary};
use tracing::{debug, error};

use super::MailState;

impl MailState {
    /// Paging may cut through a conversation. Complete those groups before calculating
    /// action targets, using only the folders actually represented on screen.
    pub(super) fn complete_threads(&self, found: &mut Vec<MessageSummary>) {
        if !self.has_more || !self.grouping() || self.single.is_some() {
            return;
        }
        let mut ids: std::collections::HashSet<_> = found.iter().map(|m| m.id).collect();
        for folder in self.active_folder_ids() {
            let threads: Vec<_> = found.iter().filter(|m| m.folder_id == folder).map(|m| m.thread).collect();
            match self.store.folder_in_threads(folder, &threads) {
                Ok(mail) => found.extend(mail.into_iter().filter(|m| ids.insert(m.id))),
                Err(e) => error!(error = %e, "could not load the rest of the conversations"),
            }
        }
        self.sort_rows(found);
    }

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
        // A pending quick filter changes grouping before the previous rows leave the screen.
        if self.search.is_some() || self.single.is_some() {
            return false;
        }
        if self.all_inboxes {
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

#[cfg(test)]
mod tests {
    use super::super::tests::{store_with_conversation, subjects, talk};
    use crate::state::{MailState, ThreadRow};

    #[test]
    fn a_pending_filter_does_not_add_sent_mail_to_a_folder_action() {
        let (store, _, sent) = store_with_conversation();
        store.upsert_messages(sent, &[talk(1, 60, "Re: Plan", "<me@x>", &["<a@x>"])]).unwrap();
        let mut s = MailState::new(store);
        s.select_message(0);
        let lead = s.messages[0].id;
        assert_eq!(s.selection().len(), 3);
        s.set_quick_filter_text_pending("plan".into());
        assert_eq!(s.thread_row(0), ThreadRow::Single);
        assert_eq!(s.selection(), vec![lead]);
    }

    #[test]
    fn sent_replies_are_skipped_by_range_and_unread_navigation_and_stay_snoozed() {
        let (store, _, sent) = store_with_conversation();
        store.upsert_messages(sent, &[talk(1, 60, "Re: Plan", "<me@x>", &["<a@x>"])]).unwrap();
        let reply = store.list_messages(sent, 1, 0).unwrap()[0].id;
        let mut s = MailState::new(store.clone());
        for m in s.loaded_mut() {
            m.flags.seen = m.id != reply;
        }
        assert_eq!(s.select_next_unread(), None);
        s.set_thread_open(0, true);
        s.select_message(0);
        assert_eq!(s.extend_selection(1), Some(2));
        assert_eq!(s.selection_len(), 2);
        assert_eq!(s.select_next_unread(), None);
        store.snooze(&[reply], i64::MAX).unwrap();
        s.reload();
        assert!(s.loaded().all(|m| m.id != reply));
    }

    /// Feature list: "Own replies shown inside conversations".
    #[test]
    fn my_sent_answers_show_in_the_conversation_but_stay_where_they_are() {
        let (store, inbox, sent) = store_with_conversation();
        // My answer to "Re: Plan" (40) is the newest mail of the conversation.
        store.upsert_messages(sent, &[talk(1, 60, "Re: Plan", "<me@x>", &["<a@x>", "<b@x>"])]).unwrap();
        store.upsert_messages(sent, &[talk(2, 70, "Lonely", "<l@x>", &[])]).unwrap();
        let mut s = MailState::new(store);
        assert_eq!(s.selected_folder, Some(inbox));
        // The conversation keeps its place and its newest Inbox mail leads; mail I sent
        // that answers nothing here is not shown.
        assert_eq!(subjects(&s), [("Re: Plan", 50), ("s2", 20), ("s1", 10)]);
        assert!(matches!(s.thread_row(0), ThreadRow::Lead { count: 4, unread: 3, .. }));
        assert_eq!(s.loaded_len(), 5, "sent answers are not counted as mail of the folder");

        s.set_thread_open(0, true);
        assert_eq!(
            subjects(&s),
            [("Re: Plan", 50), ("Re: Plan", 60), ("Re: Plan", 40), ("Plan", 30), ("s2", 20), ("s1", 10)]
        );
        assert!(s.lives_elsewhere(&s.messages[1]) && !s.lives_elsewhere(&s.messages[0]));
        assert_eq!(s.messages[1].folder_id, sent);

        // Acting on the whole conversation leaves my answer in Sent.
        s.set_thread_open(0, false);
        s.select_message(0);
        let picked = s.selection();
        assert_eq!(picked.len(), 3);
        assert!(picked.iter().all(|id| s.loaded().any(|m| m.id == *id && m.folder_id == inbox)));
        s.select_all();
        assert!(s.selection().iter().all(|id| s.loaded().any(|m| m.id == *id && m.folder_id == inbox)));

        // A shift-click range over the opened conversation leaves my answer out too.
        s.set_thread_open(0, true);
        s.select_message(0);
        s.select_range_to(3);
        assert_eq!(s.marked.len(), 3);
        assert!(s.marked.iter().all(|id| s.loaded().any(|m| m.id == *id && m.folder_id == inbox)));
        s.set_thread_open(0, false);

        // With the Inbox lead open, a newer answer of mine does not force the conversation open.
        s.select_message(0);
        s.reload();
        assert!(matches!(s.thread_row(0), ThreadRow::Lead { open: false, .. }));
        assert_eq!(s.selected_message, Some(0));

        // When the Inbox mail is gone, the answer alone is not shown.
        s.take_out(&picked);
        assert_eq!(subjects(&s), [("s2", 20), ("s1", 10)]);

        // In Sent itself nothing is added.
        s.select_folder(sent);
        assert_eq!(s.messages.len(), 2);
    }
}
