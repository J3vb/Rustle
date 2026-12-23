//! Flag, read and Junk. For the selection (keys, buttons, menu), and for one row when
//! its mark is clicked in the mail list: that changes the row (a closed conversation:
//! all its mail) and leaves the selection alone.

use rustle_domain::{FolderId, FolderRole, MessageId, MessageSummary};
use rustle_engine::{Command, FlagChange};
use tracing::info;

use super::{MailState, SpamAction, as_set};

impl MailState {
    /// Mark read or unread. With several selected: all read if any is unread, otherwise all unread.
    pub fn toggle_read(&mut self) -> Vec<Command> {
        let ids = self.selection();
        if ids.len() > 1 {
            let seen = !self.selection_all(|m| m.flags.seen);
            self.set_seen_many(&ids, seen);
            self.keep_unread(&ids, seen);
            info!(count = ids.len(), seen, "bulk read change requested");
            return vec![Command::SetFlagsMany {
                messages: ids,
                change: FlagChange { seen: Some(seen), ..Default::default() },
            }];
        }
        let Some(ix) = self.selected_message else { return Vec::new() };
        let (id, seen) = (self.messages[ix].id, self.messages[ix].flags.seen);
        self.set_seen_locally(id, !seen);
        self.keep_unread(&[id], !seen);
        vec![Command::SetFlags { message: id, change: FlagChange { seen: Some(!seen), ..Default::default() } }]
    }

    /// Flag or unflag. With several selected: flag all if any is unflagged, otherwise unflag all.
    pub fn toggle_flag(&mut self) -> Vec<Command> {
        let ids = self.selection();
        if ids.len() > 1 {
            let flagged = !self.selection_all(|m| m.flags.flagged);
            let chosen = as_set(&ids);
            for m in self.loaded_mut().filter(|m| chosen.contains(&m.id)) {
                m.flags.flagged = flagged;
            }
            info!(count = ids.len(), flagged, "bulk flag change requested");
            return vec![Command::SetFlagsMany {
                messages: ids,
                change: FlagChange { flagged: Some(flagged), ..Default::default() },
            }];
        }
        let Some(ix) = self.selected_message else { return Vec::new() };
        let m = &mut self.messages[ix];
        m.flags.flagged = !m.flags.flagged;
        vec![Command::SetFlags {
            message: m.id,
            change: FlagChange { flagged: Some(m.flags.flagged), ..Default::default() },
        }]
    }

    /// The mail that row `index` stands for: itself and what is folded under it.
    fn row_ids(&self, index: usize) -> Vec<MessageId> {
        self.with_folded(self.messages.get(index).map(|m| m.id).into_iter().collect())
    }

    fn flags_command(ids: Vec<MessageId>, change: FlagChange) -> Vec<Command> {
        match ids[..] {
            [] => Vec::new(),
            [message] => vec![Command::SetFlags { message, change }],
            _ => vec![Command::SetFlagsMany { messages: ids, change }],
        }
    }

    /// Take the flag off the mail of this row when the row shows one (any of its mail is
    /// flagged), otherwise flag it.
    pub fn toggle_flag_at(&mut self, index: usize) -> Vec<Command> {
        let ids = self.row_ids(index);
        if ids.is_empty() {
            return Vec::new();
        }
        let chosen = as_set(&ids);
        let flagged = !self.loaded().any(|m| chosen.contains(&m.id) && m.flags.flagged);
        for m in self.loaded_mut().filter(|m| chosen.contains(&m.id)) {
            m.flags.flagged = flagged;
        }
        info!(count = ids.len(), flagged, "flag changed from the list column");
        Self::flags_command(ids, FlagChange { flagged: Some(flagged), ..Default::default() })
    }

    /// Mark the mail of this row read when the row shows unread (any of its mail is),
    /// otherwise unread.
    pub fn toggle_read_at(&mut self, index: usize) -> Vec<Command> {
        let ids = self.row_ids(index);
        if ids.is_empty() {
            return Vec::new();
        }
        let chosen = as_set(&ids);
        let seen = self.loaded().any(|m| chosen.contains(&m.id) && !m.flags.seen);
        self.set_seen_many(&ids, seen);
        self.keep_unread(&ids, seen);
        info!(count = ids.len(), seen, "read state changed from the list column");
        Self::flags_command(ids, FlagChange { seen: Some(seen), ..Default::default() })
    }

    /// The mail of this row that a click on its Junk mark moves: what lives in the folder
    /// that is shown. Never the user's own mail: a sent answer shown in a conversation,
    /// or a row of Sent or Drafts.
    fn junk_ids(&self, index: usize) -> Vec<MessageId> {
        let row = as_set(&self.row_ids(index));
        let moves =
            |m: &&MessageSummary| row.contains(&m.id) && !self.lives_elsewhere(m) && !self.holds_own_mail(m.folder_id);
        self.loaded().filter(moves).map(|m| m.id).collect()
    }

    /// What a click on the Junk mark of this row does, if anything: to Junk, or from
    /// Junk back to the Inbox. Nothing without such a folder in the mail's account.
    pub fn spam_action_at(&self, index: usize) -> Option<SpamAction> {
        let first = *self.junk_ids(index).first()?;
        let from = self.loaded().find(|m| m.id == first)?.folder_id;
        let tree = self.accounts.iter().find(|t| t.folders.iter().any(|f| f.id == from))?;
        let in_junk = tree.folders.iter().any(|f| f.id == from && f.role == Some(FolderRole::Junk));
        let wanted = if in_junk { FolderRole::Inbox } else { FolderRole::Junk };
        let to: FolderId = tree.folders.iter().find(|f| f.role == Some(wanted) && f.selectable)?.id;
        Some(if in_junk { SpamAction::NotSpam(to) } else { SpamAction::Spam(to) })
    }

    /// Move the mail of this row to Junk, or from Junk back to the Inbox.
    pub fn toggle_spam_at(&mut self, index: usize) -> Vec<Command> {
        match self.spam_action_at(index) {
            Some(SpamAction::Spam(to) | SpamAction::NotSpam(to)) => {
                let ids = self.junk_ids(index);
                self.move_messages(&ids, to)
            }
            None => Vec::new(),
        }
    }

    /// The scam warning is for mail that came in: never for mail of Sent or Drafts.
    pub fn warns_about_scam(&self, id: MessageId) -> bool {
        self.loaded().chain(self.reading()).find(|m| m.id == id).is_some_and(|m| !self.holds_own_mail(m.folder_id))
    }

    /// Where Move to Junk on the scam warning sends this one mail: its account's Junk
    /// folder. `None` when it is there already, is the user's own mail, or there is no Junk.
    pub fn scam_junk_target(&self, id: MessageId) -> Option<FolderId> {
        let m = self.loaded().find(|m| m.id == id)?;
        if self.holds_own_mail(m.folder_id) || self.in_junk(m) {
            return None;
        }
        let tree = self.accounts.iter().find(|t| t.folders.iter().any(|f| f.id == m.folder_id))?;
        tree.folders.iter().find(|f| f.role == Some(FolderRole::Junk) && f.selectable).map(|f| f.id)
    }

    /// Move to Junk from the scam warning: only this mail, not its whole conversation.
    pub fn scam_to_junk(&mut self, id: MessageId) -> Vec<Command> {
        let Some(to) = self.scam_junk_target(id) else { return Vec::new() };
        info!(mail = id.0, "scam warning: moved to Junk");
        self.move_messages(&[id], to)
    }

    /// A folder of the user's own mail: Sent or Drafts.
    fn holds_own_mail(&self, folder: FolderId) -> bool {
        self.folder(folder).is_some_and(|f| matches!(f.role, Some(FolderRole::Sent | FolderRole::Drafts)))
    }

    /// Mail that goes out: the list shows who it is to. That is all mail of Sent and
    /// Drafts, and elsewhere (Archive, Trash, "All Mail", the user's own folders) mail
    /// that the account itself sent. Never mail of the Inbox or Junk: what comes in
    /// shows its sender, also when that poses as the user's own address.
    pub fn is_outgoing(&self, m: &MessageSummary) -> bool {
        let Some(tree) = self.accounts.iter().find(|t| t.folders.iter().any(|f| f.id == m.folder_id)) else {
            return false;
        };
        let role = tree.folders.iter().find(|f| f.id == m.folder_id).and_then(|f| f.role);
        match role {
            Some(FolderRole::Sent | FolderRole::Drafts) => true,
            Some(FolderRole::Inbox | FolderRole::Junk) => false,
            _ => m.from.as_ref().is_some_and(|a| {
                a.email.eq_ignore_ascii_case(&tree.account.config.email)
                    || tree.aliases.iter().any(|alias| a.email.eq_ignore_ascii_case(&alias.email))
            }),
        }
    }

    /// The user marked mail unread by hand. When the open mail is part of it, the clock
    /// that marks an open mail read leaves it alone (see `mark_read_if_still_open`).
    fn keep_unread(&mut self, ids: &[MessageId], seen: bool) {
        let open = self.selected().map(|m| m.id).filter(|id| ids.contains(id));
        if !seen && open.is_some() {
            self.left_unread = open;
        }
    }
}
