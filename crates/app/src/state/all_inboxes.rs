//! "All inboxes": the Inbox of every account in one list, and the helpers it needs.

use super::*;

impl MailState {
    /// Down to one Inbox: the row is gone, so that Inbox shows on its own. True when it closed.
    pub(super) fn close_all_inboxes_if_gone(&mut self) -> bool {
        if !self.all_inboxes || self.has_all_inboxes() {
            return false;
        }
        self.all_inboxes = false;
        self.selected_folder = self.inbox_ids().first().copied().or_else(|| self.default_folder());
        info!(folder = ?self.selected_folder, "one inbox left: all inboxes closed");
        // A search on top keeps its list as it is.
        if self.search.is_none() {
            self.opened.clear();
            self.limit = MESSAGE_PAGE;
            self.selected_message = None;
            self.clear_marks();
        }
        true
    }

    /// "All inboxes" is offered when two or more accounts have an Inbox; with one it is just that Inbox.
    pub fn has_all_inboxes(&self) -> bool {
        self.accounts
            .iter()
            .filter(|t| t.folders.iter().any(|f| f.role == Some(FolderRole::Inbox) && f.selectable))
            .nth(1)
            .is_some()
    }

    /// The folders "All inboxes" shows.
    pub(super) fn inboxes(&self) -> impl Iterator<Item = &Folder> {
        self.accounts
            .iter()
            .flat_map(|t| t.folders.iter())
            .filter(|f| f.role == Some(FolderRole::Inbox) && f.selectable)
    }

    pub(super) fn inbox_ids(&self) -> Vec<FolderId> {
        self.inboxes().map(|f| f.id).collect()
    }

    /// Unread and all mail of every Inbox, for the "All inboxes" row.
    pub fn all_inbox_counts(&self) -> (u32, u32) {
        self.inboxes().fold((0, 0), |(unread, total), f| (unread + f.unread, total + f.total))
    }

    /// Show the Inbox of every account together, newest first.
    pub fn select_all_inboxes(&mut self) {
        if !self.has_all_inboxes() {
            return;
        }
        let was_searching = self.search.take().is_some();
        if self.all_inboxes && !was_searching {
            return;
        }
        debug!(inboxes = self.inbox_ids().len(), "all inboxes selected");
        self.all_inboxes = true;
        self.labels = self.account_labels();
        self.confirm_empty = None;
        self.opened.clear();
        self.selected_message = None;
        self.clear_marks();
        self.limit = MESSAGE_PAGE;
        self.reload_messages();
    }

    /// The account a new mail, reply or forward goes out from: the one of `message`, else the
    /// one of the open folder, else the account on top. "All inboxes" is no folder of one account.
    pub fn sender_account(&self, message: Option<&MessageSummary>) -> Option<AccountId> {
        let owner = |folder| self.accounts.iter().find(|t| t.folders.iter().any(|f| f.id == folder));
        message
            .and_then(|m| owner(m.folder_id))
            .or_else(|| self.selected_folder.filter(|_| !self.all_inboxes).and_then(owner))
            .or(self.accounts.first())
            .map(|t| t.account.id)
    }

    /// The short name of the account a folder belongs to, as All inboxes shows it.
    #[cfg(test)]
    pub(super) fn account_name_of(&self, folder: FolderId) -> Option<String> {
        self.account_labels().remove(&folder)
    }

    /// The account name of every folder, worked out once (the list asks for each row).
    /// It must be short (the row has little room) and tell the accounts apart: the
    /// account's name; when another account has the same name (it is the sender name,
    /// often the same person) the mail provider ("Gmail", "Telenet"); when that is the
    /// same too, the part of the address before the @.
    pub(super) fn account_labels(&self) -> HashMap<FolderId, String> {
        let names: Vec<(AccountId, String, String)> = self
            .accounts
            .iter()
            .map(|t| {
                let email = t.account.config.email.trim();
                (t.account.id, t.account.config.display_name.trim().to_string(), provider_word(email))
            })
            .collect();
        let mut picked: Vec<(AccountId, String)> = Vec::new();
        for (id, name, provider) in &names {
            let email = self.accounts.iter().find(|t| t.account.id == *id).map(|t| t.account.config.email.trim());
            let email = email.unwrap_or_default();
            let others = || names.iter().filter(|(other, ..)| other != id);
            let clash =
                |word: &str| others().any(|(_, n, p)| n.eq_ignore_ascii_case(word) || p.eq_ignore_ascii_case(word));
            let label = if !name.is_empty() && !others().any(|(_, n, _)| n.eq_ignore_ascii_case(name)) {
                name.clone()
            } else if !provider.is_empty() && !clash(provider) {
                provider.clone()
            } else {
                email.split('@').next().filter(|local| !local.is_empty()).unwrap_or(email).to_string()
            };
            picked.push((*id, label));
        }
        // Short names that still meet (me@outlook.com and me@outlook.be) say the whole address.
        let labels: Vec<(AccountId, String)> = picked
            .iter()
            .map(|(id, label)| {
                let twice = picked.iter().any(|(other, l)| other != id && l.eq_ignore_ascii_case(label));
                let email = || {
                    self.accounts
                        .iter()
                        .find(|t| t.account.id == *id)
                        .map(|t| t.account.config.email.trim().to_string())
                };
                (*id, if twice { email().unwrap_or_else(|| label.clone()) } else { label.clone() })
            })
            .collect();
        let mut by_folder = HashMap::new();
        for tree in &self.accounts {
            if let Some((_, label)) = labels.iter().find(|(id, _)| *id == tree.account.id) {
                by_folder.extend(tree.folders.iter().map(|f| (f.id, label.clone())));
            }
        }
        by_folder
    }

    /// A search on top of All inboxes ends: All inboxes shows again from its first page.
    pub(super) fn end_search_on_all_inboxes(&mut self) {
        if self.search.take().is_some() {
            self.selected_message = None;
            self.clear_marks();
            self.opened.clear();
            self.limit = MESSAGE_PAGE;
            self.reload_messages();
        }
    }

    /// Select the row of `message`, loading a few more pages when it is not on the list yet.
    /// When it is not found, the list goes back to the size it had; `restore` reads it again
    /// (not needed when another list is read next).
    pub(super) fn find_row(&mut self, message: MessageId, restore: bool) -> bool {
        if self.open_row(message) {
            return true;
        }
        if !self.has_more {
            return false;
        }
        // One read of ten pages more, not ten reads.
        let limit = self.limit;
        self.limit = limit.saturating_add(MESSAGE_PAGE * 10);
        self.reload_messages();
        if self.open_row(message) {
            return true;
        }
        debug!(
            message_id = message.0,
            folder = ?self.selected_folder,
            all_inboxes = self.all_inboxes,
            "mail not on the list, also not ten pages further"
        );
        self.limit = limit;
        if restore {
            self.reload_messages();
        }
        false
    }

    /// Select the row of `message`, opening its conversation when it is folded away.
    pub(super) fn open_row(&mut self, message: MessageId) -> bool {
        if let Some(key) = self.folded.values().flatten().find(|m| m.id == message).map(thread_key) {
            // It sits folded inside a conversation: open that up.
            self.opened.insert(key);
            self.rearrange(None);
        }
        match self.messages.iter().position(|m| m.id == message) {
            Some(ix) => {
                self.select_message(ix);
                true
            }
            None => false,
        }
    }

    /// Move to the folder above (-1) or below (+1) in the sidebar.
    /// False when nothing changed (already at the end, nowhere to go).
    pub fn move_folder(&mut self, delta: isize) -> bool {
        let order = self.folder_order();
        // "All inboxes" is the place above the first folder (-1) when it is there.
        let top = if self.has_all_inboxes() { -1 } else { 0 };
        let last = order.len() as isize - 1;
        if last < top {
            return false;
        }
        let current = if self.all_inboxes {
            Some(-1)
        } else {
            self.selected_folder.and_then(|id| order.iter().position(|f| *f == id)).map(|i| i as isize)
        };
        let next = match current {
            Some(i) => (i + delta).clamp(top, last),
            // The open folder is hidden (its account is closed): up goes to the top.
            None if delta < 0 => top,
            None if last < 0 => return false,
            None => 0,
        };
        let before = (self.all_inboxes, self.selected_folder, self.search.is_some());
        match usize::try_from(next) {
            Ok(next) => self.select_folder(order[next]),
            Err(_) => self.select_all_inboxes(),
        }
        before != (self.all_inboxes, self.selected_folder, self.search.is_some())
    }

    /// Archive or Spam did nothing because the mail is of several accounts: say so.
    pub(super) fn say_if_mixed(&mut self) {
        let ids = as_set(&self.selection());
        let first = self.loaded().find(|m| ids.contains(&m.id)).map(|m| m.folder_id);
        let Some(first) = first.and_then(|f| self.folder(f)).map(|f| f.account_id) else {
            return;
        };
        if !self.selection_all(|m| self.folder(m.folder_id).map(|f| f.account_id) == Some(first)) {
            self.status = Status::Error("Messages can only move between folders of the same account".into());
        }
    }

    /// Re-read unread/total counts for the sidebar without touching the list, except that
    /// "All inboxes" lets go of the mail of an Inbox that went away (or closes when one is left).
    pub(super) fn refresh_counts(&mut self) {
        // As a set: a new folder order must not count as a change.
        let mut inboxes_before = self.inbox_ids();
        inboxes_before.sort_by_key(|f| f.0);
        for t in &mut self.accounts {
            if let Ok(folders) = self.store.list_folders(t.account.id) {
                t.folders = arrange(&t.account.config.email, folders, &self.order);
            }
        }
        self.uncount_held();
        // The inboxes of "All inboxes" changed: its list is read again, as a full reload does.
        let closed = self.close_all_inboxes_if_gone() && self.search.is_none();
        let mut now = self.inbox_ids();
        now.sort_by_key(|f| f.0);
        if self.all_inboxes {
            // Folder ids can be new after a refresh; only All inboxes shows the labels.
            self.labels = self.account_labels();
        }
        if closed || (self.all_inboxes && self.search.is_none() && now != inboxes_before) {
            self.reload_messages();
        }
    }
}

/// The word of the mail provider in an address, with a capital: "Gmail" for
/// a@gmail.com, "Telenet" for b@mail.telenet.be. Empty when there is no domain.
pub(super) fn provider_word(email: &str) -> String {
    let domain = email.rsplit_once('@').map(|(_, d)| d).unwrap_or_default();
    let parts: Vec<&str> = domain.split('.').filter(|p| !p.is_empty()).collect();
    // A country domain with a second level, such as yahoo.co.uk or bigpond.com.au.
    let second_level = |p: &str| {
        matches!(p.to_ascii_lowercase().as_str(), "co" | "com" | "net" | "org" | "ac" | "gov" | "edu" | "ne" | "or")
    };
    let word = match parts.as_slice() {
        [] => "",
        [one] => one,
        [.., word, second, top] if second_level(second) && top.chars().count() == 2 => word,
        [.., word, _top] => word,
    };
    let mut chars = word.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}
