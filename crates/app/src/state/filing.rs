//! Mark all read, empty a folder, move, archive and spam, and taking mail off the list.

use super::*;

impl MailState {
    /// The open folder, when the list shows a folder and not search results.
    pub(super) fn open_folder(&self) -> Option<&Folder> {
        if self.all_inboxes {
            return None;
        }
        self.search.as_ref().map_or(self.selected_folder, |_| None).and_then(|id| self.folder(id))
    }

    /// Older mail left on the server may still be unread.
    pub fn can_mark_all_read(&self) -> bool {
        self.open_folder().is_some_and(|f| f.unread > 0 || self.older_on_server > 0)
    }

    /// Mark every message of the open folder as read, also the ones the list has not loaded.
    pub fn mark_all_read(&mut self) -> Vec<Command> {
        let Some(folder) = self.open_folder() else { return Vec::new() };
        if folder.unread == 0 && self.older_on_server == 0 {
            return Vec::new();
        }
        let folder = folder.id;
        // Sent answers shown inside conversations live in another folder and stay as they are.
        for m in self.loaded_mut().filter(|m| m.folder_id == folder) {
            m.flags.seen = true;
        }
        if let Some(f) = self.accounts.iter_mut().flat_map(|t| t.folders.iter_mut()).find(|f| f.id == folder) {
            f.unread = 0;
        }
        info!(%folder, "mark all read requested");
        vec![Command::MarkFolderRead(folder)]
    }

    /// True when the open folder is a Trash or Junk folder with something in it.
    pub fn can_empty_folder(&self) -> bool {
        self.open_folder().is_some_and(|f| {
            matches!(f.role, Some(FolderRole::Trash | FolderRole::Junk)) && (f.total > 0 || self.older_on_server > 0)
        })
    }

    /// Delete everything in the open Trash or Junk folder for good. The first call only asks.
    pub fn empty_folder(&mut self) -> Vec<Command> {
        if !self.can_empty_folder() {
            return Vec::new();
        }
        let Some(shown) = self.open_folder().cloned() else { return Vec::new() };
        let (folder, name) = (shown.id, shown.display_name());
        let warning =
            Status::Error(format!("This deletes everything in {name} for good. Click Empty again to confirm."));
        if self.confirm_empty.as_ref().map(|(f, _)| f) != Some(&shown) || self.status != warning {
            self.confirm_empty = Some((shown, warning.clone()));
            self.status = warning;
            return Vec::new();
        }
        self.confirm_empty = None;
        self.status = Status::Idle;
        self.messages.clear();
        self.folded.clear();
        self.selected_message = None;
        self.clear_marks();
        self.clear_body();
        self.older_on_server = 0;
        if let Some(f) = self.accounts.iter_mut().flat_map(|t| t.folders.iter_mut()).find(|f| f.id == folder) {
            f.unread = 0;
            f.total = 0;
        }
        info!(%folder, "empty folder requested");
        vec![Command::EmptyFolder(shown)]
    }

    /// Move messages to another folder. Messages already in that folder are skipped.
    pub fn move_messages(&mut self, ids: &[MessageId], to: FolderId) -> Vec<Command> {
        let Some(target) = self.folder(to) else { return Vec::new() };
        let target_account = target.account_id;
        let chosen = as_set(ids);
        let moving: Vec<(MessageId, FolderId)> = self
            .loaded()
            .filter(|m| chosen.contains(&m.id) && m.folder_id != to)
            .map(|m| (m.id, m.folder_id))
            .collect();
        if moving.is_empty() {
            return Vec::new();
        }
        if moving.iter().any(|(_, from)| self.folder(*from).map(|f| f.account_id) != Some(target_account)) {
            self.status = Status::Error("Messages can only move between folders of the same account".into());
            return Vec::new();
        }
        let ids: Vec<MessageId> = moving.iter().map(|(id, _)| *id).collect();
        let ids = &ids[..];
        self.take_out(ids);
        info!(count = ids.len(), %to, "move requested");
        vec![Command::Move { messages: ids.to_vec(), to }]
    }

    pub fn move_selected(&mut self, to: FolderId) -> Vec<Command> {
        let ids = self.selection();
        self.move_messages(&ids, to)
    }

    /// The folder of the selection's account with one of these roles (first role wins),
    /// unless the selection is already in it.
    pub(super) fn role_target(&self, roles: &[FolderRole]) -> Option<FolderId> {
        let first = *self.selection().first()?;
        let from = self.loaded().find(|m| m.id == first)?.folder_id;
        let tree = self.accounts.iter().find(|t| t.folders.iter().any(|f| f.id == from))?;
        // Mail of several accounts (All inboxes, search) can't go to one folder.
        if !self.selection_all(|m| tree.folders.iter().any(|f| f.id == m.folder_id)) {
            return None;
        }
        let target =
            roles.iter().find_map(|role| tree.folders.iter().find(|f| f.role == Some(*role) && f.selectable))?;
        // Search results can include mail already there. move_messages skips those rows.
        (!self.selection_all(|m| m.folder_id == target.id)).then_some(target.id)
    }

    /// Where "Archive" puts the selection: the Archive folder, or "All Mail" without one.
    pub fn archive_target(&self) -> Option<FolderId> {
        if self.selection_in(FolderRole::Archive) || self.selection_in(FolderRole::All) {
            return None;
        }
        self.role_target(&[FolderRole::Archive, FolderRole::All])
    }

    pub fn archive_selected(&mut self) -> Vec<Command> {
        match self.archive_target() {
            Some(to) => self.move_selected(to),
            None => {
                self.say_if_mixed();
                Vec::new()
            }
        }
    }

    pub(super) fn selection_in(&self, role: FolderRole) -> bool {
        self.selection_len() > 0
            && self.selection_all(|m| self.folder(m.folder_id).is_some_and(|f| f.role == Some(role)))
    }

    /// What the spam button does for the selection, if anything.
    pub fn spam_action(&self) -> Option<SpamAction> {
        if self.selection_in(FolderRole::Junk) {
            self.role_target(&[FolderRole::Inbox]).map(SpamAction::NotSpam)
        } else {
            self.role_target(&[FolderRole::Junk]).map(SpamAction::Spam)
        }
    }

    /// Move the selection to Junk, or from Junk back to the Inbox.
    pub fn toggle_spam(&mut self) -> Vec<Command> {
        match self.spam_action() {
            Some(SpamAction::Spam(to) | SpamAction::NotSpam(to)) => self.move_selected(to),
            None => {
                self.say_if_mixed();
                Vec::new()
            }
        }
    }

    /// What to drag when a drag starts on this row: the whole selection if the
    /// row is part of it, otherwise just this row.
    pub fn drag_ids(&self, index: usize) -> Vec<MessageId> {
        if !self.marked.is_empty() && self.is_selected(index) {
            self.selection()
        } else {
            self.with_folded(self.messages.get(index).map(|m| m.id).into_iter().collect())
        }
    }

    /// Folders the selected message can be moved to: the other folders of its account.
    pub fn move_targets(&self) -> Vec<Folder> {
        let open = self.selected_folder.filter(|_| !self.all_inboxes);
        let Some(current) = self.selected().map(|m| m.folder_id).or(open) else {
            return Vec::new();
        };
        // Mail of several accounts (All inboxes, search) can't go to one folder.
        let same_account = |folder: FolderId| self.folder(folder).map(|f| f.account_id);
        if !self.selection_all(|m| same_account(m.folder_id) == same_account(current)) {
            return Vec::new();
        }
        let mixed = !self.selection_all(|m| m.folder_id == current);
        self.accounts
            .iter()
            .find(|t| t.folders.iter().any(|f| f.id == current))
            .map(|t| t.folders.iter().filter(|f| (mixed || f.id != current) && f.selectable).cloned().collect())
            .unwrap_or_default()
    }

    /// Remove messages from the visible list, keeping the selection on the row that
    /// takes the place of the first removed one.
    pub(super) fn take_out(&mut self, ids: &[MessageId]) {
        let ids = as_set(ids);
        let open = self.selected().map(|m| m.id);
        let first_removed = self.messages.iter().position(|m| ids.contains(&m.id));
        self.messages.retain(|m| !ids.contains(&m.id));
        for rest in self.folded.values_mut() {
            rest.retain(|m| !ids.contains(&m.id));
        }
        if !self.folded.is_empty() || !self.opened.is_empty() {
            // A conversation that lost its newest mail is now led by the next one.
            self.rearrange(None);
        }
        self.marked.retain(|id| !ids.contains(id));
        if self.anchor.is_some_and(|a| ids.contains(&a)) {
            self.anchor = None;
        }
        let showing = match &self.body {
            BodyView::Ready(id, _) | BodyView::Loading(id) | BodyView::Failed(id, _) => Some(*id),
            BodyView::Nothing => None,
        };
        if showing.is_some_and(|id| ids.contains(&id)) {
            self.clear_body();
        }
        // The open message stays open if it is still there. If it was removed,
        // the row that took its place is selected.
        self.selected_message = match (open, first_removed) {
            _ if self.messages.is_empty() => None,
            (Some(id), Some(gap)) if ids.contains(&id) => Some(gap.min(self.messages.len() - 1)),
            (Some(id), _) => self.messages.iter().position(|m| m.id == id),
            (None, _) => None,
        };
        self.settle_marks();
    }

    /// Update the list and the folder's unread count right away, before the server answers.
    pub(super) fn set_seen_locally(&mut self, id: MessageId, seen: bool) {
        self.set_seen_many(&[id], seen);
    }

    /// The same for several mails, going over the list once.
    pub(super) fn set_seen_many(&mut self, ids: &[MessageId], seen: bool) {
        let ids = as_set(ids);
        // An explicit read or unread replaces the pending timer. Only an automatic
        // read reinstates the header after setting the local flag.
        if self.selected().is_some_and(|m| ids.contains(&m.id)) {
            self.auto_read = None;
            self.read_later = None;
        }
        let mut changed: HashMap<FolderId, u32> = HashMap::new();
        for m in self.loaded_mut().filter(|m| m.flags.seen != seen && ids.contains(&m.id)) {
            m.flags.seen = seen;
            *changed.entry(m.folder_id).or_default() += 1;
        }
        for f in self.accounts.iter_mut().flat_map(|t| t.folders.iter_mut()) {
            if let Some(&n) = changed.get(&f.id) {
                f.unread = if seen { f.unread.saturating_sub(n) } else { f.unread + n };
            }
        }
    }
}
