//! The folder list: the order of folders and accounts, open and closed folders.

use super::*;

impl MailState {
    /// The folders on screen in the folder list, in order: not the ones inside a closed
    /// account or folder, nor hidden ones.
    pub(super) fn folder_order(&self) -> Vec<FolderId> {
        self.accounts
            .iter()
            .filter(|t| !self.collapsed.account_closed(&t.account.config.email))
            .flat_map(|t| {
                let reveal = self.reveals_hidden(t.account.id);
                crate::sidebar::folder_lines(&t.account.config.email, &t.folders, &self.collapsed, &self.hidden, reveal)
                    .into_iter()
                    .filter(|l| l.folder.selectable)
                    .map(|l| l.folder.id)
            })
            .collect()
    }

    /// Close an open account in the folder list, or open a closed one.
    pub fn toggle_account(&mut self, account: AccountId) {
        if let Some(tree) = self.accounts.iter().find(|t| t.account.id == account) {
            let closed = self.collapsed.toggle_account(&tree.account.config.email);
            debug!(%account, closed, "account opened or closed in the folder list");
        }
    }

    /// The account a folder is in (its place in `accounts`) and the folder's path.
    pub(super) fn place_of(&self, folder: FolderId) -> Option<(usize, String)> {
        self.accounts
            .iter()
            .enumerate()
            .find_map(|(ix, t)| t.folders.iter().find(|f| f.id == folder).map(|f| (ix, f.path.clone())))
    }

    /// Put the folder `moved` on the place of `target` in the folder list. Only folders that
    /// sit next to each other (in the same folder of the same account) can change places.
    pub fn move_folder_onto(&mut self, moved: FolderId, target: FolderId) -> bool {
        let (Some((from, moved_path)), Some((to, target_path))) = (self.place_of(moved), self.place_of(target)) else {
            return false;
        };
        if from != to {
            return false;
        }
        let tree = &self.accounts[from];
        let changed = self.order.move_folder(&tree.account.config.email, &tree.folders, &moved_path, &target_path);
        if changed {
            debug!(folder = %moved, onto = %target, "folder moved in the folder list");
            self.refresh_counts();
        }
        changed
    }

    /// Can the folder go one place up (-1) or down (+1)?
    pub fn can_step_folder(&self, folder: FolderId, by: isize) -> bool {
        self.place_of(folder).is_some_and(|(ix, path)| self.visible_neighbour(ix, &path, by).is_some())
    }

    /// Move a folder one place up (-1) or down (+1) among the folders next to it on screen.
    pub fn step_folder(&mut self, folder: FolderId, by: isize) -> bool {
        let Some((ix, path)) = self.place_of(folder) else { return false };
        let Some(target) = self.visible_neighbour(ix, &path, by) else { return false };
        let tree = &self.accounts[ix];
        let changed = self.order.move_folder(&tree.account.config.email, &tree.folders, &path, &target);
        if changed {
            debug!(%folder, by, "folder moved one place in the folder list");
            self.refresh_counts();
        }
        changed
    }

    /// Back to the standard order of folders, for every account.
    pub fn reset_folder_order(&mut self) -> bool {
        let changed = self.order.reset_folders();
        if changed {
            info!("folder order back to standard");
            self.refresh_counts();
        }
        changed
    }

    pub(super) fn account_emails(&self) -> Vec<String> {
        self.accounts.iter().map(|t| t.account.config.email.clone()).collect()
    }

    pub(super) fn email_of(&self, account: AccountId) -> Option<String> {
        self.accounts.iter().find(|t| t.account.id == account).map(|t| t.account.config.email.clone())
    }

    /// After the account order changed: put the accounts in their new places. The open
    /// folder and the message list stay as they are.
    pub(super) fn sort_accounts(&mut self) {
        let order = &self.order;
        self.accounts.sort_by_key(|t| order.account_place(&t.account.config.email));
    }

    /// Put the account `moved` on the place of `target` in the folder list.
    pub fn move_account_onto(&mut self, moved: AccountId, target: AccountId) -> bool {
        let (Some(from), Some(to)) = (self.email_of(moved), self.email_of(target)) else { return false };
        let changed = self.order.move_account(&self.account_emails(), &from, &to);
        if changed {
            debug!(account = %moved, onto = %target, "account moved in the folder list");
            self.sort_accounts();
        }
        changed
    }

    /// Can the account go one place up (-1) or down (+1)?
    pub fn can_step_account(&self, account: AccountId, by: isize) -> bool {
        self.accounts
            .iter()
            .position(|t| t.account.id == account)
            .and_then(|at| usize::try_from(at as isize + by).ok())
            .is_some_and(|at| at < self.accounts.len())
    }

    /// Move an account one place up (-1) or down (+1).
    pub fn step_account(&mut self, account: AccountId, by: isize) -> bool {
        let Some(email) = self.email_of(account) else { return false };
        let changed = self.order.step_account(&self.account_emails(), &email, by);
        if changed {
            debug!(%account, by, "account moved one place in the folder list");
            self.sort_accounts();
        }
        changed
    }

    /// Back to the order the accounts were added in.
    pub fn reset_account_order(&mut self) -> bool {
        let changed = self.order.reset_accounts();
        if changed {
            info!("account order back to standard");
            self.accounts.sort_by_key(|t| t.account.id.0);
        }
        changed
    }

    /// Hide the subfolders of a folder, or show them again.
    pub fn toggle_folder(&mut self, folder: FolderId) {
        let found = self.accounts.iter().find_map(|t| {
            t.folders.iter().find(|f| f.id == folder).map(|f| (t.account.config.email.clone(), f.path.clone()))
        });
        if let Some((email, path)) = found {
            let closed = self.collapsed.toggle_folder(&email, &path);
            debug!(%folder, closed, "folder opened or closed in the folder list");
        }
    }
}
