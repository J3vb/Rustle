//! Hiding folders from the folder list, and showing the hidden ones for a while.

use rustle_domain::{AccountId, Folder, FolderId, FolderRole};
use tracing::info;

use super::MailState;
use crate::sidebar::{Collapsed, folder_lines, neighbour};

impl MailState {
    /// Leave a folder (and what sits in it) out of the folder list, or put it back.
    /// The mail stays where it is. Says whether anything changed.
    pub fn hide_folder(&mut self, folder: FolderId, hide: bool) -> bool {
        let Some(tree) = self.accounts.iter().find(|t| t.folders.iter().any(|f| f.id == folder)) else {
            return false;
        };
        let Some(f) = tree.folders.iter().find(|f| f.id == folder) else { return false };
        let account = tree.account.id;
        let changed = self.hidden.set(&tree.account.config.email, f, hide);
        if changed {
            info!(%folder, %account, hide, "folder hidden or shown in the folder list");
            self.leave_hidden_folder(account);
        }
        changed
    }

    /// The open folder went out of the folder list: open one that is still on screen,
    /// the account's Inbox if it can. All inboxes and a search stay as they are.
    fn leave_hidden_folder(&mut self, account: AccountId) {
        let Some(open) = self.selected_folder else { return };
        if self.all_inboxes || self.search.is_some() || self.single.is_some() || self.on_screen(open) {
            return;
        }
        let order = self.folder_order();
        let of_account = |id: &&FolderId| self.folder(**id).is_some_and(|f| f.account_id == account);
        let is_inbox = |id: &&FolderId| self.folder(**id).is_some_and(|f| f.role == Some(FolderRole::Inbox));
        let next = order
            .iter()
            .find(|id| of_account(id) && is_inbox(id))
            .or_else(|| order.iter().find(of_account))
            .or(order.first())
            .copied();
        if let Some(next) = next {
            info!(from = %open, to = %next, "the open folder was hidden, another one opens");
            self.select_folder(next);
        }
    }

    /// Is the folder a line of the folder list right now (closed accounts and folders aside)?
    pub fn on_screen(&self, folder: FolderId) -> bool {
        self.accounts.iter().any(|t| {
            let reveal = self.reveals_hidden(t.account.id);
            folder_lines(&t.account.config.email, &t.folders, &Collapsed::default(), &self.hidden, reveal)
                .iter()
                .any(|l| l.folder.id == folder)
        })
    }

    /// Is this folder itself hidden (not only because the folder it sits in is)?
    pub fn is_hidden(&self, folder: FolderId) -> bool {
        self.accounts
            .iter()
            .any(|t| t.folders.iter().any(|f| f.id == folder && self.hidden.is_hidden(&t.account.config.email, f)))
    }

    /// Is this folder hidden only because a folder it sits in is?
    pub fn in_hidden_folder(&self, folder: FolderId) -> bool {
        !self.is_hidden(folder)
            && self.accounts.iter().any(|t| {
                folder_lines(&t.account.config.email, &t.folders, &Collapsed::default(), &self.hidden, true)
                    .iter()
                    .any(|l| l.folder.id == folder && l.hidden)
            })
    }

    /// The folder one place above (-1) or below (+1) among the ones next to it on screen:
    /// a hidden folder in between is passed over. `ix` is the account's place in `accounts`.
    pub(super) fn visible_neighbour(&self, ix: usize, path: &str, by: isize) -> Option<String> {
        let t = &self.accounts[ix];
        let reveal = self.reveals_hidden(t.account.id);
        let visible: Vec<Folder> =
            folder_lines(&t.account.config.email, &t.folders, &Collapsed::default(), &self.hidden, reveal)
                .iter()
                .map(|l| l.folder.clone())
                .collect();
        neighbour(&visible, path, by)
    }

    /// How many folders of the account are hidden, the ones inside hidden folders included.
    pub fn hidden_count(&self, account: AccountId) -> usize {
        let Some(t) = self.accounts.iter().find(|t| t.account.id == account) else { return 0 };
        folder_lines(&t.account.config.email, &t.folders, &Collapsed::default(), &self.hidden, true)
            .iter()
            .filter(|l| l.hidden)
            .count()
    }

    /// Does the account show its hidden folders right now?
    pub fn reveals_hidden(&self, account: AccountId) -> bool {
        self.revealed.contains(&account)
    }

    /// Show the account's hidden folders, or leave them out again. Only until Rustle closes.
    pub fn toggle_reveal(&mut self, account: AccountId) {
        if !self.revealed.remove(&account) {
            self.revealed.insert(account);
        }
        // Leaving them out again may take away the open folder.
        self.leave_hidden_folder(account);
    }
}
