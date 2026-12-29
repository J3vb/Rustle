//! Moving, Junk, tags, snooze, search and the address book: what can be done with mail
//! besides reading it.

use std::time::{SystemTime, UNIX_EPOCH};

use rustle_domain::{FolderId, FolderRole, MessageId, MessageSummary, TAGS};
use rustle_engine::{Command, FlagChange};
use rustle_storage::{SearchOrder, SearchScope};
use tracing::{info, warn};

use crate::CoreError;
use crate::mailbox::Mailbox;
use crate::types::{MailList, MailRow, Person, SearchPlace, Tag};

/// Suggestions under the To field.
const PEOPLE_SHOWN: usize = 8;

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

#[uniffi::export]
impl Mailbox {
    pub fn move_to(&self, ids: Vec<i64>, folder: i64) -> Result<(), CoreError> {
        let target = self.store.folder(FolderId(folder))?;
        let mut messages = Vec::new();
        for id in ids.into_iter().map(MessageId) {
            let Some(mail) = self.store.message_summary(id)? else { continue };
            if self.store.folder(mail.folder_id)?.account_id != target.account_id {
                return Err(CoreError::new("Mail cannot be moved to another account."));
            }
            if mail.folder_id != target.id {
                messages.push(id);
            }
        }
        if messages.is_empty() {
            return Ok(());
        }
        self.send(Command::Move { messages, to: target.id })
    }

    /// Move each mail to its account's Archive (Gmail: All Mail).
    pub fn archive(&self, ids: Vec<i64>) -> Result<(), CoreError> {
        let roles = [FolderRole::Archive, FolderRole::All];
        self.move_by_role(ids, &roles, |_| true, "This account has no Archive folder.")
    }

    /// To Junk, or (`junk` off) from Junk back to the Inbox.
    pub fn set_junk(&self, ids: Vec<i64>, junk: bool) -> Result<(), CoreError> {
        if junk {
            self.move_by_role(ids, &[FolderRole::Junk], |_| true, "This account has no Junk folder.")
        } else {
            let from_junk = |role| role == Some(FolderRole::Junk);
            self.move_by_role(ids, &[FolderRole::Inbox], from_junk, "This account has no Inbox.")
        }
    }

    pub fn set_tag(&self, ids: Vec<i64>, tag: Tag, on: bool) -> Result<(), CoreError> {
        let change = FlagChange { seen: None, flagged: None, answered: None, tag: Some((tag.place(), on)) };
        self.set_flags(ids, change)
    }

    /// Out of the list until `until` (Unix seconds), then back as unread.
    pub fn snooze(&self, ids: Vec<i64>, until: i64) -> Result<(), CoreError> {
        let ids: Vec<MessageId> = ids.into_iter().map(MessageId).collect();
        self.store.snooze(&ids, until)?;
        info!(count = ids.len(), "mail snoozed");
        self.events.changed();
        Ok(())
    }

    /// The newest `limit` mails that fit `words`, in the desktop's search language.
    pub fn search(&self, words: String, place: SearchPlace, limit: u32) -> Result<MailList, CoreError> {
        let scope = match place {
            SearchPlace::Everywhere => SearchScope::All,
            SearchPlace::Account { id } => SearchScope::Account(rustle_domain::AccountId(id)),
            SearchPlace::Folder { id: Some(id) } => SearchScope::Folders(vec![FolderId(id)]),
            SearchPlace::Folder { id: None } => SearchScope::Folders(self.inboxes()?.iter().map(|f| f.id).collect()),
        };
        let found = self.store.search_in(&words, &scope, SearchOrder::Newest, limit.saturating_add(1))?;
        let has_more = found.len() > limit as usize;
        let unread = self.store.search_unread(&words, &scope, SearchOrder::Newest)?.len();
        let mut rows: Vec<MailRow> =
            found.iter().take(limit as usize).map(|m| self.row(m)).collect::<Result<_, _>>()?;
        self.add_previews(&mut rows)?;
        Ok(MailList { rows, unread: u32::try_from(unread).unwrap_or(u32::MAX), has_more })
    }

    pub fn recent_searches(&self) -> Result<Vec<String>, CoreError> {
        Ok(self.store.recent_searches()?)
    }

    pub fn keep_search(&self, words: String) -> Result<(), CoreError> {
        self.store.remember_search(&words, now())?;
        self.events.changed();
        Ok(())
    }

    pub fn forget_search(&self, words: String) -> Result<(), CoreError> {
        self.store.forget_search(&words)?;
        self.events.changed();
        Ok(())
    }

    /// People from the address book and the mail who fit what was typed so far.
    pub fn people(&self, part: String) -> Result<Vec<Person>, CoreError> {
        let found = self.store.suggest_addresses(&part)?;
        Ok(found.into_iter().take(PEOPLE_SHOWN).map(|a| Person::new(&a, "")).collect())
    }
}

impl Mailbox {
    fn row(&self, mail: &MessageSummary) -> Result<MailRow, CoreError> {
        Ok(MailRow::new(mail, self.store.folder(mail.folder_id)?.role))
    }

    /// Snoozed mail whose time has come is unread again, in its folder.
    pub(crate) fn wake_snoozed(&self) {
        match self.store.take_due_snoozes(now()) {
            Ok(due) if due.is_empty() => {}
            Ok(due) => {
                info!(count = due.len(), "snoozed mail is back");
                let change = FlagChange { seen: Some(false), flagged: None, answered: None, tag: None };
                if let Err(e) = self.send(Command::SetFlagsMany { messages: due, change }) {
                    warn!(error = %e, "could not mark the returned mail unread");
                }
            }
            Err(e) => warn!(error = %e, "could not look at the snoozed mail"),
        }
    }

    /// Move each mail for which `wanted` holds (asked with its folder's role) to the
    /// first of `roles` its account has. Nothing moves when an account has none.
    fn move_by_role(
        &self,
        ids: Vec<i64>,
        roles: &[FolderRole],
        wanted: impl Fn(Option<FolderRole>) -> bool,
        missing: &str,
    ) -> Result<(), CoreError> {
        let mut moves: Vec<(FolderId, Vec<MessageId>)> = Vec::new();
        for id in ids.into_iter().map(MessageId) {
            let Some(mail) = self.store.message_summary(id)? else { continue };
            let from = self.store.folder(mail.folder_id)?;
            if from.role.is_some_and(|r| roles.contains(&r)) || !wanted(from.role) {
                continue;
            }
            let folders = self.store.list_folders(from.account_id)?;
            let to = roles
                .iter()
                .find_map(|role| folders.iter().find(|f| f.role == Some(*role)))
                .ok_or_else(|| CoreError::new(missing))?
                .id;
            match moves.iter_mut().find(|(folder, _)| *folder == to) {
                Some((_, messages)) => messages.push(id),
                None => moves.push((to, vec![id])),
            }
        }
        for (to, messages) in moves {
            self.send(Command::Move { messages, to })?;
        }
        Ok(())
    }

    pub(crate) fn tags(bits: u16) -> Vec<Tag> {
        (0..TAGS.len()).filter(|i| bits & (1 << i) != 0).filter_map(Tag::at).collect()
    }
}
