//! Hiding folders from the folder list, and showing the hidden ones for a while.

use rustle_domain::{AccountId, FolderId};
use tracing::info;

use super::MailState;

impl MailState {
    /// Leave a folder (and what sits in it) out of the folder list, or put it back.
    /// The mail stays where it is. Says whether anything changed.
    pub fn hide_folder(&mut self, folder: FolderId, hide: bool) -> bool {
        let Some(tree) = self.accounts.iter().find(|t| t.folders.iter().any(|f| f.id == folder)) else {
            return false;
        };
        let Some(f) = tree.folders.iter().find(|f| f.id == folder) else { return false };
        let changed = self.hidden.set(&tree.account.config.email, f, hide);
        if changed {
            info!(%folder, account = %tree.account.id, hide, "folder hidden or shown in the folder list");
        }
        changed
    }

    /// Is this folder itself hidden (not only because the folder it sits in is)?
    pub fn is_hidden(&self, folder: FolderId) -> bool {
        self.accounts
            .iter()
            .any(|t| t.folders.iter().any(|f| f.id == folder && self.hidden.is_hidden(&t.account.config.email, f)))
    }

    /// How many folders of the account are hidden, the ones inside hidden folders included.
    pub fn hidden_count(&self, account: AccountId) -> usize {
        let Some(t) = self.accounts.iter().find(|t| t.account.id == account) else { return 0 };
        let none = crate::sidebar::Collapsed::default();
        crate::sidebar::folder_lines(&t.account.config.email, &t.folders, &none, &self.hidden, true)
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
    }
}
