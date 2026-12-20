//! Where a search looks: every account, the account of the open folder, or the open
//! folder (for "All inboxes": every Inbox). Chosen under the search box; it stays
//! until it is changed, and holds for the next search too.

use rustle_storage::{SearchOrder, SearchScope};
use tracing::debug;

use super::{MESSAGE_PAGE, MailState};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SearchPlace {
    #[default]
    All,
    Account,
    Folder,
}

impl MailState {
    /// Where a search looks now: the chosen place, or all accounts when that place
    /// can't be used here (no folder open).
    pub fn search_place(&self) -> SearchPlace {
        if self.search_places().contains(&self.search_place) { self.search_place } else { SearchPlace::All }
    }

    pub fn search_order(&self) -> SearchOrder {
        self.search_order
    }

    /// Sort the results newest first or best match first. A search that is on is read again.
    pub fn set_search_order(&mut self, order: SearchOrder) {
        if order == self.search_order {
            return;
        }
        debug!(?order, "search order changed");
        self.search_order = order;
        if self.search.is_some() {
            self.limit = MESSAGE_PAGE;
            self.reload_messages();
        }
    }

    /// Look somewhere else. A search that is on is run again there.
    pub fn set_search_place(&mut self, place: SearchPlace) {
        if place == self.search_place() && place == self.search_place {
            return;
        }
        debug!(?place, "search place changed");
        self.search_place = place;
        if self.search.is_some() {
            self.selected_message = None;
            self.clear_marks();
            self.limit = MESSAGE_PAGE;
            self.reload_messages();
        }
    }

    /// The places that can be picked now. "This account" needs a folder of one
    /// account; "This folder" needs a folder (or All inboxes).
    pub fn search_places(&self) -> Vec<SearchPlace> {
        let mut places = vec![SearchPlace::All];
        if !self.all_inboxes && self.selected_folder.is_some() {
            places.push(SearchPlace::Account);
        }
        if self.all_inboxes || self.selected_folder.is_some() {
            places.push(SearchPlace::Folder);
        }
        places
    }

    /// What the store is asked to search. A place that can't be used now (the
    /// folder went away) searches everything, so a search never quietly finds nothing.
    pub fn search_scope(&self) -> SearchScope {
        match self.search_place() {
            SearchPlace::All => SearchScope::All,
            SearchPlace::Account => self
                .selected_folder
                .and_then(|f| self.folder(f))
                .map_or(SearchScope::All, |f| SearchScope::Account(f.account_id)),
            SearchPlace::Folder if self.all_inboxes => SearchScope::Folders(self.inbox_ids()),
            SearchPlace::Folder => self.selected_folder.map_or(SearchScope::All, |f| SearchScope::Folders(vec![f])),
        }
    }

    /// The words for a place, as the chips under the search box say them.
    pub fn search_place_name(&self, place: SearchPlace) -> String {
        match place {
            SearchPlace::All => "All accounts".into(),
            SearchPlace::Account => {
                let account = self.selected_folder.and_then(|f| self.account_label(f));
                account.map_or_else(|| "This account".into(), |a| format!("This account · {a}"))
            }
            SearchPlace::Folder if self.all_inboxes => "All inboxes".into(),
            SearchPlace::Folder => {
                let folder = self.selected_folder.and_then(|f| self.folder(f)).map(|f| f.display_name());
                folder.map_or_else(|| "This folder".into(), |f| format!("This folder · {f}"))
            }
        }
    }

    /// The short account name of a folder (see `account_labels`).
    pub fn account_label(&self, folder: rustle_domain::FolderId) -> Option<String> {
        self.labels.get(&folder).cloned().or_else(|| self.account_labels().remove(&folder))
    }
}

#[cfg(test)]
mod tests {
    use rustle_domain::{Address, Flags, FolderRole, MessageHeaders, Provider};
    use rustle_storage::{SearchOrder, Store};

    use super::*;

    /// Best match first stays the store's order when rows are arranged again
    /// (a conversation opened, a mail moved away): it is not put back to newest first.
    #[test]
    fn best_match_keeps_its_order_when_rows_are_arranged_again() {
        let store = Store::open_in_memory().unwrap();
        let acc =
            store.insert_account(&rustle_accounts::presets::preset(Provider::Telenet, "me@telenet.be", "Me")).unwrap();
        let inbox = store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let mail = |uid: u32, subject: &str| MessageHeaders {
            uid,
            subject: subject.into(),
            from: Some(Address { name: None, email: "a@b.example".into() }),
            to: vec![],
            cc: Vec::new(),
            date: 1_000 + uid as i64,
            flags: Flags::default(),
            size: 10,
            message_id_header: None,
            has_attachments: false,
            references: Vec::new(),
        };
        store.upsert_messages(inbox, &[mail(1, "Keuken offerte"), mail(2, "Lunch")]).unwrap();
        let lunch = store.list_messages(inbox, 10, 0).unwrap()[0].id;
        store.index_body_text(lunch, "keuken").unwrap();
        let mut s = MailState::new(store);
        s.set_search("keuken");
        assert_eq!(s.messages[0].subject, "Lunch", "newest first");
        s.set_search_order(SearchOrder::BestMatch);
        assert_eq!(s.messages[0].subject, "Keuken offerte");
        s.rearrange(None);
        assert_eq!(s.messages[0].subject, "Keuken offerte", "arranged again, same order");
    }

    /// Review: the bar said "This folder" while the search looked everywhere (no folder open).
    #[test]
    fn a_place_that_cant_be_used_now_is_said_as_all() {
        let store = Store::open_in_memory().unwrap();
        let acc =
            store.insert_account(&rustle_accounts::presets::preset(Provider::Telenet, "me@telenet.be", "Me")).unwrap();
        store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let mut s = MailState::new(store);
        s.set_search_place(SearchPlace::Folder);
        assert_eq!(s.search_place(), SearchPlace::Folder);
        s.selected_folder = None;
        assert_eq!(s.search_place(), SearchPlace::All);
        assert_eq!(s.search_scope(), SearchScope::All);
    }
}
