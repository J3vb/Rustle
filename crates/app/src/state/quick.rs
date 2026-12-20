//! The quick filter above the list and the order of the list. Both change only the
//! folder view and "All inboxes", not search results. They stay when another folder opens (the bar
//! shows them), until the user clears them.

use rustle_domain::{FolderId, MessageSummary};
use rustle_storage::{ListOrder, QuickFilter, SortBy};
use tracing::debug;

use super::{MESSAGE_PAGE, MailState};

impl MailState {
    pub fn quick_filter(&self) -> &QuickFilter {
        &self.quick
    }

    /// Paging may already have loaded the edited filter while the background query waited.
    pub fn pending_quick_filter(&self) -> Option<&QuickFilter> {
        self.quick_pending.then_some(&self.quick)
    }

    pub fn list_order(&self) -> ListOrder {
        self.list_order
    }

    /// The filter itself stays the same when an address book changes.
    pub fn refresh_contact_filter(&mut self) {
        if self.quick.contacts && self.search.is_none() {
            self.reload_messages();
        }
    }

    /// Show only the folder's mail that passes `filter`.
    pub fn set_quick_filter(&mut self, filter: QuickFilter) {
        if filter == self.quick && !self.quick_pending {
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

    /// The folders currently shown by the folder list (all inboxes, or the single open folder).
    pub fn active_folder_ids(&self) -> Vec<FolderId> {
        if self.all_inboxes { self.inbox_ids() } else { self.selected_folder.into_iter().collect() }
    }

    /// Record new quick-filter text immediately without querying SQLite yet (the view runs
    /// the query off the UI thread after a short debounce). Keeping `self.quick.text` up to date
    /// ensures folder switches, sort clicks, or chip toggles during the debounce preserve the text.
    pub fn set_quick_filter_text_pending(&mut self, text: String) {
        self.quick.text = text;
        // The old rows now stand for individual messages. Drop hidden action targets
        // immediately, even when the user clears the text before the query runs.
        self.quick_pending = true;
        self.folded.clear();
        self.opened.clear();
    }

    /// Apply matching rows that were queried off the UI thread for `filter`.
    pub fn show_quick_filtered(&mut self, filter: QuickFilter, found: Vec<MessageSummary>) {
        self.quick = filter;
        self.limit = MESSAGE_PAGE;
        self.opened.clear();
        self.clear_marks();
        self.show_messages(found);
    }

    /// Sort on a column. The same column again turns the direction around; a new
    /// column starts with what matters first (see `SortBy::starts_ascending`).
    pub fn sort_by(&mut self, by: SortBy) {
        self.list_order = if self.list_order.by == by {
            ListOrder { by, ascending: !self.list_order.ascending }
        } else {
            ListOrder { by, ascending: by.starts_ascending() }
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
        // Best match first: the store's order is the only one there is.
        if self.search.is_some() && self.search_order() == rustle_storage::SearchOrder::BestMatch {
            return;
        }
        // Search results come newest first, whatever the folder view's order.
        let order = if self.search.is_some() { ListOrder::default() } else { self.list_order };
        let sender = |m: &MessageSummary| {
            m.from
                .as_ref()
                .map(|a| a.name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&a.email).to_ascii_lowercase())
                .unwrap_or_default()
        };
        let first_to = |m: &MessageSummary| {
            let first = m.to.first();
            first.map(|a| a.name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&a.email).to_ascii_lowercase())
        };
        let who = |m: &MessageSummary| if self.is_outgoing(m) { first_to(m).unwrap_or_default() } else { sender(m) };
        rows.sort_by(|a, b| {
            let first = match order.by {
                SortBy::Date => a.date.cmp(&b.date),
                SortBy::From => sender(a).cmp(&sender(b)),
                SortBy::Subject => a.subject.to_ascii_lowercase().cmp(&b.subject.to_ascii_lowercase()),
                SortBy::Size => a.size.cmp(&b.size),
                SortBy::To => first_to(a).unwrap_or_default().cmp(&first_to(b).unwrap_or_default()),
                SortBy::Who => who(a).cmp(&who(b)),
                SortBy::Flag => a.flags.flagged.cmp(&b.flags.flagged),
                SortBy::Files => a.has_attachments.cmp(&b.has_attachments),
                SortBy::Read => a.flags.seen.cmp(&b.flags.seen),
            };
            let first = if order.ascending { first } else { first.reverse() };
            // Ties: the store's order. Search results by date and row; Date ASC aligns with
            // SQLite's index scan (date ASC, uid ASC, id ASC); other columns tie-break newest first.
            let tie = if self.search.is_some() {
                (b.date, 0, b.id.0).cmp(&(a.date, 0, a.id.0))
            } else if order.by == SortBy::Date && order.ascending {
                (a.date, a.uid, a.id.0).cmp(&(b.date, b.uid, b.id.0))
            } else {
                (b.date, b.uid, b.id.0).cmp(&(a.date, a.uid, a.id.0))
            };
            first.then(tie)
        });
    }

    /// One page of the open folder, or of every Inbox for "All inboxes", filtered and
    /// in the list's order.
    pub(super) fn load_folders(&self, folders: &[FolderId], ask: u32) -> rustle_storage::Result<Vec<MessageSummary>> {
        match folders {
            [folder] => self.store.list_messages_filtered(*folder, &self.quick, self.list_order, ask, 0),
            _ => self.store.list_messages_in(folders, &self.quick, self.list_order, ask),
        }
    }

    /// New arrivals as well as read and flag changes can push an open message
    /// past the page. Keep it as the last row while it still matches this view.
    pub(super) fn keep_open_mail(&self, found: &mut Vec<MessageSummary>) {
        let page = self.limit as usize;
        // Sent replies in expanded conversations add screen rows, but do
        // not count against this folder's page when its limit shrinks.
        let Some(open) = self.selected() else { return };
        let index = self.selected_message.unwrap_or_default();
        if page == 0
            || (index >= page && self.messages[..index].iter().filter(|m| !self.lives_elsewhere(m)).count() >= page)
        {
            return;
        }
        if let Some(index) = found.iter().position(|m| m.id == open.id) {
            if index >= page {
                found.swap(page - 1, index);
            }
            return;
        }
        // A read or flag change may also remove the mail from the filter altogether.
        if self.active_folder_ids().contains(&open.folder_id)
            && let Ok(Some(mail)) = self.store.filtered_message(open.folder_id, open.id, &self.quick)
            && !self.is_held(&mail)
        {
            debug!("the open mail moved past the loaded page: kept as its last row");
            found.truncate(page - 1);
            found.push(mail);
        }
    }

    /// Mail is grouped by conversation in a folder, not in search results, and only in
    /// the plain view: newest first, no filter.
    pub(super) fn grouping(&self) -> bool {
        self.conversations
            && self.search.is_none()
            && !self.quick_pending
            && self.quick.is_empty()
            && self.list_order == ListOrder::default()
    }
}

#[cfg(test)]
mod tests {
    use rustle_domain::{Address, Flags, FolderRole, MessageHeaders};
    use rustle_storage::{ListOrder, SortBy, Store};

    use super::*;

    #[test]
    fn a_changed_address_book_refreshes_the_contacts_filter() {
        let store = crate::contacts_state::tests::store_with_people();
        let account = store.list_accounts().unwrap()[0].id;
        let mut state = MailState::new(store.clone());
        state.set_quick_filter(QuickFilter { contacts: true, ..Default::default() });
        assert!(state.messages.is_empty());

        store.upsert_contact(account, "c3", "e", "Carl", &["carl@example.org".into()]).unwrap();
        state.apply_event(&rustle_engine::Event::ContactsSynced { account, changed: true });
        assert_eq!(state.messages.len(), 1);
        assert_eq!(state.messages[0].subject, "Subject 3");
    }

    /// Rows arranged again in memory (after a move, a conversation opened) must lie
    /// as the store gives them, for every column and both ways.
    #[test]
    fn the_order_in_memory_is_the_order_of_the_store() {
        let person = |name: &str, email: &str| Address { name: Some(name.into()), email: email.into() };
        for role in [Some(FolderRole::Inbox), Some(FolderRole::Sent), None] {
            let store = Store::open_in_memory().unwrap();
            let config = rustle_accounts::presets::preset(rustle_domain::Provider::Telenet, "me@telenet.be", "Me");
            let acc = store.insert_account(&config).unwrap();
            let folder = store.upsert_folder(acc, "Folder", Some("/"), role).unwrap();
            let mail: Vec<_> = (1..=24u32)
                .map(|uid| MessageHeaders {
                    uid,
                    subject: format!("Subject {}", (uid * 7) % 5),
                    from: Some(match uid % 4 {
                        0 => person("Me", "ME@telenet.be"),
                        1 => person("", "carl@example.be"),
                        2 => person("anna", "a@example.be"),
                        _ => person("Bert", "b@example.be"),
                    }),
                    to: match uid % 3 {
                        0 => vec![],
                        1 => vec![person("", "zoe@example.be"), person("Al", "al@example.be")],
                        _ => vec![person("Dirk", "d@example.be")],
                    },
                    cc: Vec::new(),
                    date: 1_000 + (uid as i64 * 5) % 7,
                    flags: Flags { seen: uid % 2 == 0, flagged: uid % 5 == 0, ..Default::default() },
                    size: 10 + uid % 6,
                    message_id_header: None,
                    has_attachments: uid % 4 == 1,
                    references: Vec::new(),
                })
                .collect();
            store.upsert_messages(folder, &mail).unwrap();
            let mut s = MailState::new(store);
            s.select_folder(folder);
            let ids = |s: &MailState| s.messages.iter().map(|m| m.id).collect::<Vec<_>>();
            for by in [
                SortBy::Date,
                SortBy::From,
                SortBy::Subject,
                SortBy::Size,
                SortBy::To,
                SortBy::Who,
                SortBy::Flag,
                SortBy::Files,
                SortBy::Read,
            ] {
                for ascending in [true, false] {
                    s.set_list_order(ListOrder { by, ascending });
                    let from_store = ids(&s);
                    assert_eq!(from_store.len(), 24);
                    s.messages.reverse();
                    s.rearrange(None);
                    assert_eq!(ids(&s), from_store, "{by:?} ascending={ascending} role={role:?}");
                }
            }
        }
    }

    /// Review: sorted unread first, the mail being read turned read, and at the next
    /// reload its new place was past the loaded page: the reading pane went empty.
    #[test]
    fn the_open_mail_stays_when_its_mark_moves_it_past_the_page() {
        let store = Store::open_in_memory().unwrap();
        let config = rustle_accounts::presets::preset(rustle_domain::Provider::Telenet, "me@telenet.be", "Me");
        let acc = store.insert_account(&config).unwrap();
        let inbox = store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let mail = |uid: u32, seen: bool| MessageHeaders {
            uid,
            subject: format!("Subject {uid}"),
            from: Some(Address { name: None, email: "a@b.example".into() }),
            to: vec![],
            cc: Vec::new(),
            date: 1_000 + uid as i64,
            flags: Flags { seen, ..Default::default() },
            size: 10,
            message_id_header: None,
            has_attachments: false,
            references: Vec::new(),
        };
        // 30 unread mails; uid 1 is the oldest.
        store.upsert_messages(inbox, &(1..=30).map(|uid| mail(uid, false)).collect::<Vec<_>>()).unwrap();
        let mut s = MailState::new(store.clone());
        s.select_folder(inbox);
        s.limit = 10;
        s.set_list_order(ListOrder { by: SortBy::Read, ascending: true });
        s.select_message(4);
        let open = s.selected().unwrap().clone();
        assert_eq!(open.subject, "Subject 26");

        // It is marked read on the server side: among read mail it now sorts last of all.
        store.upsert_messages(inbox, &[mail(open.uid, true)]).unwrap();
        s.reload_messages();
        assert_eq!(s.selected().map(|m| m.id), Some(open.id), "still selected");
        assert_eq!(s.messages.len(), 10);
        assert_eq!(s.messages.last().map(|m| m.id), Some(open.id), "as the last row of the page");
        assert!(s.has_more);
        s.rearrange(Some(open.id));
        assert_eq!(s.messages.last().map(|m| m.id), Some(open.id), "arranged again it keeps that place");

        // Snoozed, or gone from the folder, it does leave the list.
        store.snooze(&[open.id], i64::MAX).unwrap();
        s.reload_messages();
        assert_eq!(s.selected(), None);
        assert!(!s.messages.iter().any(|m| m.id == open.id));
        s.select_message(0);
        let first = s.selected().unwrap().clone();
        store.delete_uids(inbox, &[first.uid]).unwrap();
        s.reload_messages();
        assert_eq!(s.selected(), None);
        assert_eq!(s.messages.len(), 10);

        // Sorted by date nothing is kept: a mail does not change place by being read.
        s.set_list_order(ListOrder::default());
        s.select_message(9);
        let last = s.selected().unwrap().id;
        s.limit = 5;
        s.reload_messages();
        assert_eq!(s.selected(), None);
        assert!(!s.messages.iter().any(|m| m.id == last));
    }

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
                cc: Vec::new(),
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
