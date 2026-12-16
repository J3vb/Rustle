//! Where a search looks: every account, the account of the open folder, or the open
//! folder (for "All inboxes": every Inbox). Chosen under the search box; it stays
//! until it is changed, and holds for the next search too.

use rustle_storage::SearchScope;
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
    pub fn search_place(&self) -> SearchPlace {
        self.search_place
    }

    /// Look somewhere else. A search that is on is run again there.
    pub fn set_search_place(&mut self, place: SearchPlace) {
        if place == self.search_place {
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
        if !self.search_places().contains(&self.search_place) {
            return SearchScope::All;
        }
        match self.search_place {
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
