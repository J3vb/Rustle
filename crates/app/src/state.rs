//! UI state without any GPUI types, so it can be tested with plain unit tests.

use std::collections::HashSet;

use rustle_domain::{Account, AccountId, Folder, FolderId, FolderRole, MessageSummary};
use rustle_engine::Event;
use rustle_storage::Store;
use tracing::{debug, error};

/// How many messages the list loads. Paging comes later.
pub const MESSAGE_PAGE: u32 = 500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Idle,
    Syncing(usize),
    Ok(String),
    Error(String),
}

pub struct AccountTree {
    pub account: Account,
    pub folders: Vec<Folder>,
    pub needs_sign_in: bool,
}

pub struct MailState {
    store: Store,
    pub accounts: Vec<AccountTree>,
    pub selected_folder: Option<FolderId>,
    pub messages: Vec<MessageSummary>,
    pub selected_message: Option<usize>,
    pub status: Status,
    pub last_sync: Option<chrono::DateTime<chrono::Local>>,
    syncing: HashSet<AccountId>,
}

impl MailState {
    pub fn new(store: Store) -> Self {
        let mut s = Self {
            store,
            accounts: Vec::new(),
            selected_folder: None,
            messages: Vec::new(),
            selected_message: None,
            status: Status::Idle,
            last_sync: None,
            syncing: HashSet::new(),
        };
        s.reload();
        s
    }

    /// Re-read accounts, folders and the current message list from the store.
    pub fn reload(&mut self) {
        let accounts = match self.store.list_accounts() {
            Ok(a) => a,
            Err(e) => {
                error!(error = %e, "could not load accounts");
                self.status = Status::Error(e.to_string());
                return;
            }
        };
        let old_flags: Vec<(AccountId, bool)> = self.accounts.iter().map(|t| (t.account.id, t.needs_sign_in)).collect();
        self.accounts = accounts
            .into_iter()
            .map(|account| {
                let folders = self.store.list_folders(account.id).unwrap_or_default();
                let needs_sign_in = old_flags.iter().any(|(id, f)| *id == account.id && *f);
                AccountTree { account, folders, needs_sign_in }
            })
            .collect();

        let still_exists =
            self.selected_folder.is_some_and(|sel| self.accounts.iter().any(|t| t.folders.iter().any(|f| f.id == sel)));
        if !still_exists {
            self.selected_folder = self.default_folder();
            self.selected_message = None;
        }
        self.reload_messages();
    }

    fn default_folder(&self) -> Option<FolderId> {
        let first = self.accounts.first()?;
        first.folders.iter().find(|f| f.role == Some(FolderRole::Inbox)).or(first.folders.first()).map(|f| f.id)
    }

    fn reload_messages(&mut self) {
        let selected_uid = self.selected_message.and_then(|i| self.messages.get(i)).map(|m| m.id);
        self.messages = match self.selected_folder {
            Some(f) => self.store.list_messages(f, MESSAGE_PAGE, 0).unwrap_or_else(|e| {
                error!(error = %e, "could not load messages");
                Vec::new()
            }),
            None => Vec::new(),
        };
        // Keep the same message selected after a refresh, even if its position moved.
        self.selected_message = selected_uid.and_then(|id| self.messages.iter().position(|m| m.id == id));
    }

    pub fn select_folder(&mut self, folder: FolderId) {
        if self.selected_folder == Some(folder) {
            return;
        }
        debug!(%folder, "folder selected");
        self.selected_folder = Some(folder);
        self.selected_message = None;
        self.reload_messages();
    }

    pub fn select_message(&mut self, index: usize) {
        if index < self.messages.len() {
            self.selected_message = Some(index);
        }
    }

    /// Move the message selection by `delta` rows (negative is up). Returns the new index.
    pub fn move_selection(&mut self, delta: isize) -> Option<usize> {
        if self.messages.is_empty() {
            return None;
        }
        let last = self.messages.len() as isize - 1;
        let next = match self.selected_message {
            Some(i) => (i as isize + delta).clamp(0, last),
            None if delta >= 0 => 0,
            None => last,
        } as usize;
        self.selected_message = Some(next);
        Some(next)
    }

    pub fn select_first(&mut self) -> Option<usize> {
        self.selected_message = (!self.messages.is_empty()).then_some(0);
        self.selected_message
    }

    pub fn select_last(&mut self) -> Option<usize> {
        self.selected_message = self.messages.len().checked_sub(1);
        self.selected_message
    }

    /// All folders of all accounts, in sidebar order.
    fn folder_order(&self) -> Vec<FolderId> {
        self.accounts.iter().flat_map(|t| t.folders.iter().map(|f| f.id)).collect()
    }

    /// Move to the folder above (-1) or below (+1) in the sidebar.
    pub fn move_folder(&mut self, delta: isize) {
        let order = self.folder_order();
        if order.is_empty() {
            return;
        }
        let current = self.selected_folder.and_then(|id| order.iter().position(|f| *f == id));
        let next = match current {
            Some(i) => (i as isize + delta).clamp(0, order.len() as isize - 1) as usize,
            None => 0,
        };
        self.select_folder(order[next]);
    }

    pub fn selected(&self) -> Option<&MessageSummary> {
        self.selected_message.and_then(|i| self.messages.get(i))
    }

    pub fn folder(&self, id: FolderId) -> Option<&Folder> {
        self.accounts.iter().flat_map(|t| t.folders.iter()).find(|f| f.id == id)
    }

    pub fn total_unread(&self) -> u32 {
        self.accounts
            .iter()
            .flat_map(|t| t.folders.iter())
            .filter(|f| f.role == Some(FolderRole::Inbox))
            .map(|f| f.unread)
            .sum()
    }

    pub fn is_syncing(&self, account: AccountId) -> bool {
        self.syncing.contains(&account)
    }

    pub fn apply_event(&mut self, event: &Event) {
        match event {
            Event::SyncStarted { account } => {
                self.syncing.insert(*account);
            }
            Event::SyncFinished { account, report } => {
                self.syncing.remove(account);
                self.set_sign_in(*account, false);
                self.last_sync = Some(chrono::Local::now());
                self.status = if report.folder_errors.is_empty() {
                    Status::Ok(format!("Synced: {} new", report.new_messages))
                } else {
                    Status::Error(format!("Synced with {} folder errors", report.folder_errors.len()))
                };
                self.reload();
            }
            Event::SyncFailed { account, error, needs_sign_in } => {
                self.syncing.remove(account);
                self.set_sign_in(*account, *needs_sign_in);
                let email = self
                    .accounts
                    .iter()
                    .find(|t| t.account.id == *account)
                    .map(|t| t.account.config.email.clone())
                    .unwrap_or_default();
                self.status = Status::Error(format!("{email}: {error}"));
            }
        }
        if !self.syncing.is_empty() {
            self.status = Status::Syncing(self.syncing.len());
        }
    }

    fn set_sign_in(&mut self, account: AccountId, value: bool) {
        if let Some(t) = self.accounts.iter_mut().find(|t| t.account.id == account) {
            t.needs_sign_in = value;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustle_accounts::preset;
    use rustle_domain::{Address, Flags, MessageHeaders, Provider};
    use rustle_engine::SyncReport;

    fn headers(uid: u32, date: i64) -> MessageHeaders {
        MessageHeaders {
            uid,
            subject: format!("s{uid}"),
            from: Some(Address { name: None, email: "a@b.c".into() }),
            to: vec![],
            date,
            flags: Flags::default(),
            size: 1,
            message_id_header: None,
        }
    }

    fn store_with_mail() -> (Store, AccountId, FolderId, FolderId) {
        let store = Store::open_in_memory().unwrap();
        let acc = store.insert_account(&preset(Provider::Telenet, "me@telenet.be", "Me")).unwrap();
        let sent = store.upsert_folder(acc, "Sent", Some("/"), Some(FolderRole::Sent)).unwrap();
        let inbox = store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        store.upsert_messages(inbox, &[headers(1, 10), headers(2, 20)]).unwrap();
        (store, acc, inbox, sent)
    }

    #[test]
    fn starts_on_inbox_with_messages() {
        let (store, _, inbox, _) = store_with_mail();
        let s = MailState::new(store);
        assert_eq!(s.selected_folder, Some(inbox));
        assert_eq!(s.messages.len(), 2);
        assert_eq!(s.messages[0].subject, "s2");
        assert_eq!(s.total_unread(), 2);
    }

    #[test]
    fn empty_store_has_no_selection() {
        let s = MailState::new(Store::open_in_memory().unwrap());
        assert!(s.accounts.is_empty());
        assert_eq!(s.selected_folder, None);
    }

    #[test]
    fn switching_folder_clears_message_selection() {
        let (store, _, _, sent) = store_with_mail();
        let mut s = MailState::new(store);
        s.select_message(0);
        s.select_folder(sent);
        assert!(s.messages.is_empty());
        assert_eq!(s.selected_message, None);
    }

    #[test]
    fn selection_follows_message_after_new_mail_arrives() {
        let (store, acc, inbox, _) = store_with_mail();
        let mut s = MailState::new(store.clone());
        s.select_message(0);
        let before = s.selected().unwrap().id;
        store.upsert_messages(inbox, &[headers(3, 30)]).unwrap();
        s.apply_event(&Event::SyncFinished {
            account: acc,
            report: SyncReport { new_messages: 1, ..Default::default() },
        });
        assert_eq!(s.selected().unwrap().id, before);
        assert_eq!(s.selected_message, Some(1));
        assert_eq!(s.status, Status::Ok("Synced: 1 new".into()));
        assert!(s.last_sync.is_some());
    }

    #[test]
    fn sync_events_drive_status_and_sign_in_flag() {
        let (store, acc, _, _) = store_with_mail();
        let mut s = MailState::new(store);
        s.apply_event(&Event::SyncStarted { account: acc });
        assert!(s.is_syncing(acc));
        assert_eq!(s.status, Status::Syncing(1));
        s.apply_event(&Event::SyncFailed { account: acc, error: "bad password".into(), needs_sign_in: true });
        assert!(!s.is_syncing(acc));
        assert!(s.accounts[0].needs_sign_in);
        assert!(matches!(&s.status, Status::Error(m) if m.contains("bad password")));
        s.apply_event(&Event::SyncFinished { account: acc, report: SyncReport::default() });
        assert!(!s.accounts[0].needs_sign_in);
    }

    #[test]
    fn keyboard_selection_moves_and_clamps() {
        let (store, ..) = store_with_mail();
        let mut s = MailState::new(store);
        assert_eq!(s.move_selection(1), Some(0));
        assert_eq!(s.move_selection(1), Some(1));
        assert_eq!(s.move_selection(1), Some(1));
        assert_eq!(s.move_selection(-5), Some(0));
        assert_eq!(s.select_last(), Some(1));
        assert_eq!(s.select_first(), Some(0));
    }

    #[test]
    fn up_with_nothing_selected_picks_last() {
        let (store, ..) = store_with_mail();
        let mut s = MailState::new(store);
        assert_eq!(s.move_selection(-1), Some(1));
    }

    #[test]
    fn folder_navigation_walks_sidebar_order() {
        let (store, _, inbox, sent) = store_with_mail();
        let mut s = MailState::new(store);
        assert_eq!(s.selected_folder, Some(inbox));
        s.move_folder(1);
        assert_eq!(s.selected_folder, Some(sent));
        s.move_folder(1);
        assert_eq!(s.selected_folder, Some(sent));
        s.move_folder(-1);
        assert_eq!(s.selected_folder, Some(inbox));
    }

    #[test]
    fn navigation_on_empty_store_does_nothing() {
        let mut s = MailState::new(Store::open_in_memory().unwrap());
        assert_eq!(s.move_selection(1), None);
        assert_eq!(s.select_last(), None);
        s.move_folder(1);
        assert_eq!(s.selected_folder, None);
    }

    #[test]
    fn out_of_range_selection_is_ignored() {
        let (store, ..) = store_with_mail();
        let mut s = MailState::new(store);
        s.select_message(99);
        assert_eq!(s.selected_message, None);
    }
}
