//! The quick filter above the list and the order of the list. Both change only the
//! folder view, not search results. They stay when another folder opens (the bar
//! shows them), until the user clears them.

use std::cmp::Ordering;

use rustle_domain::{FolderId, MessageId, MessageSummary};
use rustle_storage::{ListOrder, QuickFilter, SortBy};
use tracing::{debug, error};

use super::{MESSAGE_PAGE, MailState};

impl MailState {
    pub fn quick_filter(&self) -> &QuickFilter {
        &self.quick
    }

    pub fn list_order(&self) -> ListOrder {
        self.list_order
    }

    /// Show only the folder's mail that passes `filter`.
    pub fn set_quick_filter(&mut self, filter: QuickFilter) {
        if filter == self.quick {
            return;
        }
        debug!(
            unread = filter.unread,
            flagged = filter.flagged,
            attachments = filter.attachments,
            contacts = filter.contacts,
            words = filter.text.split_whitespace().count(),
            "quick filter changed"
        );
        self.quick = filter;
        self.limit = MESSAGE_PAGE;
        self.opened.clear();
        self.clear_marks();
        self.reload_messages();
    }

    /// Sort on a column. The same column again turns the direction around; a new
    /// column starts newest first for the date and A to Z (small to big) for the rest.
    pub fn sort_by(&mut self, by: SortBy) {
        self.list_order = if self.list_order.by == by {
            ListOrder { by, ascending: !self.list_order.ascending }
        } else {
            ListOrder { by, ascending: by != SortBy::Date }
        };
        debug!(by = ?self.list_order.by, ascending = self.list_order.ascending, "list order changed");
        self.limit = MESSAGE_PAGE;
        self.opened.clear();
        self.reload_messages();
    }

    /// Use a saved order (from the settings).
    pub fn set_list_order(&mut self, order: ListOrder) {
        if order != self.list_order {
            self.list_order = order;
            self.reload_messages();
        }
    }

    /// Put loaded rows in the list's order, the same as the store's `ORDER BY`.
    pub(super) fn sort_rows(&self, rows: &mut [MessageSummary]) {
        // ASCII only, like SQLite's lower(), so this matches a fresh load.
        // Search results come newest first, whatever the folder view's order.
        let order = if self.search.is_some() { ListOrder::default() } else { self.list_order };
        let sender = |m: &MessageSummary| {
            m.from
                .as_ref()
                .map(|a| a.name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&a.email).to_ascii_lowercase())
                .unwrap_or_default()
        };
        rows.sort_by(|a, b| {
            let first = match order.by {
                SortBy::Date => a.date.cmp(&b.date),
                SortBy::From => sender(a).cmp(&sender(b)),
                SortBy::Subject => a.subject.to_ascii_lowercase().cmp(&b.subject.to_ascii_lowercase()),
                SortBy::Size => a.size.cmp(&b.size),
            };
            let first = if order.ascending { first } else { first.reverse() };
            first.then_with(|| (b.date, b.uid).cmp(&(a.date, a.uid))).then(Ordering::Equal)
        });
    }

    /// One page of the open folder, filtered and in the list's order.
    pub(super) fn load_folder(&self, folder: FolderId, ask: u32) -> Vec<MessageSummary> {
        self.store.list_messages_filtered(folder, &self.quick, self.list_order, ask, 0).unwrap_or_else(|e| {
            error!(error = %e, "could not load messages");
            Vec::new()
        })
    }

    /// In another order than newest first a mail can lie past the first page: load more
    /// pages (at most 20) until it is there.
    pub(super) fn page_until_loaded(&mut self, message: MessageId) {
        while self.has_more
            && self.limit < 20 * MESSAGE_PAGE
            && !self.messages.iter().chain(self.folded.values().flatten()).any(|m| m.id == message)
        {
            self.limit += MESSAGE_PAGE;
            self.reload_messages();
        }
    }

    /// Mail is grouped by conversation in a folder, not in search results, and only in
    /// the plain view: newest first, no filter.
    pub(super) fn grouping(&self) -> bool {
        self.conversations && self.search.is_none() && self.quick.is_empty() && self.list_order == ListOrder::default()
    }
}

#[cfg(test)]
mod tests {
    use rustle_domain::{Address, Flags, FolderRole, MessageHeaders};
    use rustle_storage::{ListOrder, SortBy, Store};

    use super::*;

    /// Review: in another order than newest first, a mail opened from elsewhere (a
    /// notice) could lie past the first page and was not found.
    #[test]
    fn a_mail_past_the_first_page_of_a_sorted_list_still_opens() {
        let store = Store::open_in_memory().unwrap();
        let config = rustle_accounts::presets::preset(rustle_domain::Provider::Telenet, "me@telenet.be", "Me");
        let acc = store.insert_account(&config).unwrap();
        let inbox = store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let mail: Vec<_> = (1..=30)
            .map(|uid| MessageHeaders {
                uid,
                subject: format!("Subject {uid}"),
                from: Some(Address { name: None, email: "a@b.example".into() }),
                to: vec![],
                date: 1_000 + uid as i64,
                flags: Flags::default(),
                size: 10,
                message_id_header: None,
                has_attachments: false,
                references: Vec::new(),
            })
            .collect();
        store.upsert_messages(inbox, &mail).unwrap();
        let newest = store.list_messages(inbox, 1, 0).unwrap()[0].id;

        let mut s = MailState::new(store);
        s.select_folder(inbox);
        s.limit = 5;
        s.set_list_order(ListOrder { by: SortBy::Subject, ascending: true });
        assert!(!s.messages.iter().any(|m| m.id == newest), "not on the first page");
        assert!(s.show_message(inbox, newest));
        assert_eq!(s.selected().map(|m| m.id), Some(newest));
    }
}
