//! Hiding folders from the folder list, and showing the hidden ones for a while.

use rustle_domain::{AccountId, Folder, FolderId, FolderRole};
use tracing::info;

use super::{AccountTree, MailState};

/// A folder as it was before a rename or delete.
pub(super) struct EditNote {
    email: String,
    path: String,
    delimiter: String,
    /// It was hidden itself (by you or by default).
    hidden: bool,
    /// Renames and deletes of it the engine has not answered yet.
    pending: u32,
}
use crate::sidebar::{Collapsed, folder_lines, is_under, neighbour};

impl MailState {
    /// Leave a folder (and what sits in it) out of the folder list, or put it back.
    /// The mail stays where it is. Says whether anything changed.
    pub fn hide_folder(&mut self, folder: FolderId, hide: bool) -> bool {
        let Some(tree) = self.accounts.iter().find(|t| t.folders.iter().any(|f| f.id == folder)) else {
            return false;
        };
        let Some(f) = tree.folders.iter().find(|f| f.id == folder) else { return false };
        let account = tree.account.id;
        let email = tree.account.config.email.clone();
        let f = f.clone();
        let changed = self.hidden.set(&email, &f, hide);
        if changed && hide && !self.can_open_a_folder() {
            // Nothing left to open: keep this one.
            self.hidden.set(&email, &f, !hide);
            self.status = super::Status::Ok("Keep at least one folder in the folder list".into());
            return false;
        }
        if changed {
            info!(%folder, %account, hide, "folder hidden or shown in the folder list");
            self.leave_hidden_folder();
        }
        changed
    }

    /// The open folder went out of the folder list: open one that is still on screen,
    /// the account's Inbox if it can. On top of All inboxes or a search, only the folder
    /// that shows when they end changes.
    pub(super) fn leave_hidden_folder(&mut self) {
        let Some(open) = self.selected_folder else { return };
        let Some(account) = self.folder(open).map(|f| f.account_id) else { return };
        if self.single.is_some() || self.on_screen(open) {
            return;
        }
        let next = self.first_shown(Some(account)).or_else(|| self.first_shown(None)).filter(|next| *next != open);
        let Some(next) = next else { return };
        info!(from = %open, to = %next, "the open folder was hidden, another one opens");
        if self.all_inboxes || self.search.is_some() {
            let scope = self.search_scope();
            self.selected_folder = Some(next);
            if self.search.is_some() && self.search_scope() != scope {
                self.selected_message = None;
                self.clear_marks();
                self.reload_messages();
            }
        } else {
            self.select_folder(next);
        }
    }

    /// The first folder on screen that can be opened, an Inbox if there is one: of this
    /// account, or of any account (`None`).
    pub(super) fn first_shown(&self, account: Option<AccountId>) -> Option<FolderId> {
        let shown: Vec<&Folder> = self
            .accounts
            .iter()
            .filter(|t| account.is_none_or(|a| t.account.id == a))
            .flat_map(|t| self.shown_folders(t))
            .filter(|f| f.selectable)
            .collect();
        shown.iter().find(|f| f.role == Some(FolderRole::Inbox)).or(shown.first()).map(|f| f.id)
    }

    /// Is there a folder left that can be opened, with hidden folders left out?
    fn can_open_a_folder(&self) -> bool {
        self.accounts.iter().any(|t| {
            folder_lines(&t.account.config.email, &t.folders, &Collapsed::default(), &self.hidden, false)
                .iter()
                .any(|l| l.folder.selectable)
        })
    }

    /// A rename or delete of this folder failed: its note waits for one answer less.
    pub(super) fn settle_failed_edit(&mut self, folder: FolderId) {
        if let Some(note) = self.folder_edits.get_mut(&folder) {
            note.pending -= 1;
            if note.pending == 0 {
                self.folder_edits.remove(&folder);
            }
        }
    }

    /// The account's folders that are lines of the folder list, closed folders aside.
    pub(super) fn shown_folders<'a>(&self, t: &'a AccountTree) -> impl Iterator<Item = &'a Folder> + use<'a> {
        let reveal = self.reveals_hidden(t.account.id);
        folder_lines(&t.account.config.email, &t.folders, &Collapsed::default(), &self.hidden, reveal)
            .into_iter()
            .map(|l| l.folder)
    }

    /// Is the folder a line of the folder list right now (closed accounts and folders aside)?
    pub fn on_screen(&self, folder: FolderId) -> bool {
        self.accounts.iter().any(|t| self.shown_folders(t).any(|f| f.id == folder))
    }

    /// A folder is about to be renamed or deleted: note how it is now, so what was
    /// hidden can follow it when the engine is done (`settle_folder_edits`).
    pub fn note_folder_edit(&mut self, folder: FolderId) {
        if let Some(note) = self.folder_edits.get_mut(&folder) {
            // Edited again before the engine answered: the first note knows how it was.
            note.pending += 1;
            return;
        }
        let Some(t) = self.accounts.iter().find(|t| t.folders.iter().any(|f| f.id == folder)) else { return };
        let Some(f) = t.folders.iter().find(|f| f.id == folder) else { return };
        let email = t.account.config.email.clone();
        let note = EditNote {
            hidden: self.hidden.is_hidden(&email, f),
            email,
            path: f.path.clone(),
            delimiter: f.delimiter.clone().unwrap_or_default(),
            pending: 1,
        };
        self.folder_edits.insert(folder, note);
    }

    /// Folder preferences use account and path so they survive a fresh download.
    fn move_folder_preferences(&mut self, note: &EditNote, new: Option<&str>) {
        let prefix = format!("{}\n", note.email);
        let under = format!("{}{}", note.path, note.delimiter);
        let changed = |path: &str| {
            if path == note.path || (!note.delimiter.is_empty() && path.starts_with(&under)) {
                new.map(|p| format!("{p}{}", &path[note.path.len()..]))
            } else {
                Some(path.to_string())
            }
        };
        let key = |k: String| match k.strip_prefix(&prefix) {
            Some(path) => changed(path).map(|p| format!("{prefix}{p}")),
            None => Some(k),
        };
        self.collapsed.folders = std::mem::take(&mut self.collapsed.folders).into_iter().filter_map(key).collect();
        self.order.folders = std::mem::take(&mut self.order.folders)
            .into_iter()
            .filter_map(|(k, paths)| {
                if !k.starts_with(&prefix) {
                    return Some((k, paths));
                }
                Some((key(k)?, paths.iter().filter_map(|p| changed(p)).collect()))
            })
            .collect();
    }

    /// After a folder edit: a renamed folder (`renamed`, its id) stays hidden under its
    /// new name, and a deleted one is forgotten, so a new folder with its name is not
    /// hidden at once. Notes of other edits wait for their own answer.
    pub(super) fn settle_folder_edits(&mut self, renamed: Option<FolderId>) {
        if let Some(folder) = renamed
            && let Some(mut note) = self.folder_edits.remove(&folder)
            && let Some(f) = self.folder(folder).cloned()
        {
            self.move_folder_preferences(&note, Some(&f.path));
            let mut moved = self.hidden.rename(&note.email, &note.path, Some(&f.path), &note.delimiter);
            if note.hidden {
                // Hidden by default under its old name, maybe not under the new one.
                moved |= self.hidden.set(&note.email, &f, true);
            }
            if moved {
                info!(%folder, "hidden folder settings follow the new name");
            }
            // Renamed again since: that answer moves them on from here.
            if note.pending > 1 {
                note.pending -= 1;
                note.path = f.path;
                self.folder_edits.insert(folder, note);
            }
        }
        let gone: Vec<FolderId> = self.folder_edits.keys().filter(|id| self.folder(**id).is_none()).copied().collect();
        for folder in gone {
            if let Some(note) = self.folder_edits.remove(&folder) {
                self.move_folder_preferences(&note, None);
                if self.hidden.rename(&note.email, &note.path, None, &note.delimiter) {
                    info!(%folder, "a deleted folder's hidden settings forgotten");
                }
            }
        }
    }

    /// Is this folder itself hidden (not only because the folder it sits in is)?
    pub fn is_hidden(&self, folder: FolderId) -> bool {
        self.accounts
            .iter()
            .any(|t| t.folders.iter().any(|f| f.id == folder && self.hidden.is_hidden(&t.account.config.email, f)))
    }

    /// Does this folder sit in a hidden folder? Then that one is to show or hide, not this one.
    pub fn in_hidden_folder(&self, folder: FolderId) -> bool {
        self.accounts.iter().any(|t| {
            let email = &t.account.config.email;
            t.folders.iter().find(|f| f.id == folder).is_some_and(|f| {
                t.folders.iter().any(|parent| is_under(f, parent) && self.hidden.is_hidden(email, parent))
            })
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

    /// Is the account closed in the folder list?
    pub fn account_closed(&self, account: AccountId) -> bool {
        self.accounts.iter().any(|t| t.account.id == account && self.collapsed.account_closed(&t.account.config.email))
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
        self.leave_hidden_folder();
    }
}
