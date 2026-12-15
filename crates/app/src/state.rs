//! UI state without any GPUI types, so it can be tested with plain unit tests.

use std::collections::{HashMap, HashSet};

use rustle_domain::{Account, AccountId, Folder, FolderId, FolderRole, MessageBody, MessageId, MessageSummary};
use rustle_engine::{Command, Event, FlagChange, FolderEdit};
use rustle_storage::Store;
use tracing::{debug, error, info};

use crate::sidebar::{Collapsed, Order, arrange};

/// How many messages the list loads at first, and how many more each time the
/// end of the list comes into view.
pub const MESSAGE_PAGE: u32 = 500;

/// What the last row of the message list offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListFooter {
    None,
    /// More mail is stored on this computer; it loads when this row scrolls into view.
    MoreHere,
    /// This many older messages are only on the server; a click downloads a batch.
    OlderOnServer(u32),
    LoadingOlder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Idle,
    Syncing(usize),
    Ok(String),
    Error(String),
}

/// What the reading pane shows for the selected message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BodyView {
    Nothing,
    Loading(MessageId),
    Ready(MessageId, MessageBody),
    Failed(MessageId, String),
}

/// A picture the open message shows, ready to draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub mime: String,
    pub data: std::sync::Arc<Vec<u8>>,
}

pub struct AccountTree {
    pub account: Account,
    pub folders: Vec<Folder>,
    pub needs_sign_in: bool,
}

/// Attached pictures bigger than this get no preview (they still open with a click).
const MAX_PREVIEW_BYTES: usize = 15 * 1_048_576;

/// The `pictures` key for the preview of attachment `index`.
/// What the spam button does, and the folder the mail goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpamAction {
    Spam(FolderId),
    NotSpam(FolderId),
}

pub fn attachment_key(index: usize) -> String {
    format!("attachment:{index}")
}

/// Where an update stands, as the status bar shows it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Update {
    #[default]
    None,
    Available(String),
    Downloading(String),
    Ready {
        version: String,
        path: std::path::PathBuf,
    },
}

/// How a row of the message list stands in its conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadRow {
    /// A mail on its own.
    Single,
    /// The newest mail of a conversation of `count` mails in this list. `flagged`
    /// and `files`: what the row should show, for a closed conversation any of its mail.
    Lead { count: usize, unread: usize, open: bool, flagged: bool, files: bool },
    /// An older mail of a conversation that is shown opened.
    Member,
}

pub struct MailState {
    store: Store,
    pub accounts: Vec<AccountTree>,
    /// The accounts and folders that are closed in the folder list.
    pub collapsed: Collapsed,
    /// Your own order of the folder list.
    pub order: Order,
    /// A window for one mail: the list holds only this message, whatever folder or search is open elsewhere.
    single: Option<MessageId>,
    pub selected_folder: Option<FolderId>,
    /// The list shows the Inbox of every account together ("All inboxes").
    pub all_inboxes: bool,
    /// The account name of every folder, as the rows of All inboxes show it.
    pub labels: HashMap<FolderId, String>,
    pub messages: Vec<MessageSummary>,
    pub selected_message: Option<usize>,
    pub status: Status,
    pub last_sync: Option<chrono::DateTime<chrono::Local>>,
    pub body: BodyView,
    /// While set, the list shows search results from all folders instead of one folder.
    pub search: Option<String>,
    /// Pictures of the open message by their `src` (cid: or web address).
    pub pictures: std::collections::HashMap<String, Picture>,
    /// The pictures that came inside the open message, unpacked once when it was opened.
    sent_pictures: std::collections::HashMap<String, Picture>,
    /// The own HTML of the mail in `body` as a safe page (for the original look), with
    /// the pictures that page shows. `None` for a mail without an HTML part.
    original: Option<(std::sync::Arc<str>, Vec<String>)>,
    /// The original look is in use: the pictures of the page are loaded as well.
    page_pictures: bool,
    /// Web pictures are not loaded for mail in Junk until asked, so spammers can't see it was opened.
    pub pictures_blocked: bool,
    pictures_unblocked: Option<MessageId>,
    /// Web pictures wait for a click, unless the sender is on the "always show" list.
    pub ask_before_web_pictures: bool,
    /// An unread message that was opened: it becomes read once it stayed open for
    /// a moment (see `mark_read_if_still_open`), not while arrowing past it.
    pub read_later: Option<MessageId>,
    pub update: Update,
    /// Deleting from Trash is for good, so the first Delete press only asks.
    confirm_delete: Option<Vec<MessageId>>,
    /// The rows picked with Ctrl or Shift, when there is more than one.
    /// Empty means: only the open row (`selected_message`) is selected.
    marked: HashSet<MessageId>,
    /// The row a Shift selection stretches from.
    anchor: Option<MessageId>,
    /// Emptying Trash or Junk is for good, so the first click only asks.
    confirm_empty: Option<FolderId>,
    /// Commands that came out of handling an engine event; the view sends them.
    pending: Vec<Command>,
    syncing: HashSet<AccountId>,
    /// How many messages the list may hold right now. Grows a page at a time.
    limit: u32,
    /// The store holds more messages for this list than `limit` let in.
    has_more: bool,
    /// Older messages of the open folder that are only on the server.
    older_on_server: u32,
    /// The folder a "load older mail" request is running for.
    loading_older: Option<FolderId>,
    /// Show mail that answers each other as one row (the newest), like Outlook's
    /// conversation view. Search results are never grouped.
    pub conversations: bool,
    /// The conversations that are shown opened, with every mail on its own row.
    opened: HashSet<i64>,
    /// The older mail of each closed conversation, by the id of the row that stands for it.
    folded: HashMap<MessageId, Vec<MessageSummary>>,
}

/// What groups messages into one conversation. Mail without a number is on its own.
fn thread_key(m: &MessageSummary) -> i64 {
    if m.thread == 0 { -m.id.0 } else { m.thread }
}

impl MailState {
    #[cfg(test)]
    pub fn new(store: Store) -> Self {
        Self::arranged(store, Collapsed::default(), Order::default())
    }

    /// The state behind a window that shows one mail. The message is selected; `open_selected`
    /// shows it. When it is deleted or moved away the list is empty and nothing is selected.
    pub fn single(store: Store, message: MessageId) -> Self {
        let mut s = Self::arranged(store, Collapsed::default(), Order::default());
        s.single = Some(message);
        s.conversations = false;
        s.selected_folder = s.store.message_summary(message).ok().flatten().map(|m| m.folder_id);
        s.selected_message = None;
        s.reload_messages();
        s.select_message(0);
        s
    }

    /// The mail of a one-mail window.
    pub fn single_id(&self) -> Option<MessageId> {
        self.single
    }

    /// In a one-mail window: see whether the mail is still there. Not every event reads
    /// the list again, and a mail that was deleted in another window must not stay on screen.
    /// A mail that is still there is left as shown, so a flag just set here is not undone.
    pub fn look_for_single_again(&mut self) {
        let Some(only) = self.single else { return };
        if matches!(self.store.message_summary(only), Ok(None)) {
            self.reload_messages();
        }
    }

    /// Another window deleted or moved these: they leave the list as after a delete here.
    /// False when none of them is on the list.
    pub fn removed_elsewhere(&mut self, ids: &[MessageId]) -> bool {
        if !self.loaded().any(|m| ids.contains(&m.id)) {
            return false;
        }
        self.take_out(ids);
        true
    }

    /// Is this the state of a window for one mail, and is that mail still there?
    pub fn single_is_gone(&self) -> bool {
        self.single.is_some() && self.messages.is_empty()
    }

    /// Start with what the user closed and the order they chose, so the first folder
    /// that opens is the Inbox of the account they put on top.
    pub fn arranged(store: Store, collapsed: Collapsed, order: Order) -> Self {
        let mut s = Self {
            store,
            accounts: Vec::new(),
            collapsed,
            order,
            single: None,
            selected_folder: None,
            all_inboxes: false,
            labels: HashMap::new(),
            messages: Vec::new(),
            selected_message: None,
            status: Status::Idle,
            last_sync: None,
            body: BodyView::Nothing,
            search: None,
            pictures: std::collections::HashMap::new(),
            sent_pictures: std::collections::HashMap::new(),
            original: None,
            page_pictures: false,
            pictures_blocked: false,
            pictures_unblocked: None,
            ask_before_web_pictures: true,
            confirm_delete: None,
            marked: HashSet::new(),
            anchor: None,
            confirm_empty: None,
            read_later: None,
            update: Update::None,
            pending: Vec::new(),
            syncing: HashSet::new(),
            limit: MESSAGE_PAGE,
            has_more: false,
            older_on_server: 0,
            loading_older: None,
            conversations: true,
            opened: HashSet::new(),
            folded: HashMap::new(),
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
                let folders = arrange(&account.config.email, folders, &self.order);
                let needs_sign_in = old_flags.iter().any(|(id, f)| *id == account.id && *f);
                AccountTree { account, folders, needs_sign_in }
            })
            .collect();
        // Stable: accounts without a chosen place keep the order they were added in, after the others.
        self.accounts.sort_by_key(|t| self.order.account_place(&t.account.config.email));
        self.labels = self.account_labels();

        let still_exists =
            self.selected_folder.is_some_and(|sel| self.accounts.iter().any(|t| t.folders.iter().any(|f| f.id == sel)));
        if !self.close_all_inboxes_if_gone() && !still_exists {
            self.selected_folder = self.default_folder();
            // The list of All inboxes does not depend on that folder: its open mail stays open.
            if !self.all_inboxes {
                self.selected_message = None;
            }
        }
        self.reload_messages();
    }

    /// Down to one Inbox: the row is gone, so that Inbox shows on its own. True when it closed.
    fn close_all_inboxes_if_gone(&mut self) -> bool {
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

    fn default_folder(&self) -> Option<FolderId> {
        let first = self.accounts.first()?;
        first.folders.iter().find(|f| f.role == Some(FolderRole::Inbox)).or(first.folders.first()).map(|f| f.id)
    }

    fn reload_messages(&mut self) {
        // One row more than shown tells whether there is more to load.
        let ask = self.limit.saturating_add(1);
        if let Some(only) = self.single {
            let found = self.store.message_summary(only).unwrap_or_else(|e| {
                error!(error = %e, "could not load the message");
                None
            });
            // It may have been moved by a sync: the folder follows, so Reply and Move know where it is.
            if let Some(m) = &found {
                self.selected_folder = Some(m.folder_id);
            }
            self.show_messages(found.into_iter().collect());
            return;
        }
        let found = match (&self.search, self.selected_folder) {
            (Some(q), _) => self.store.search(q, ask).unwrap_or_else(|e| {
                error!(error = %e, "search failed");
                Vec::new()
            }),
            (None, _) if self.all_inboxes => self.store.list_messages_in(&self.inbox_ids(), ask).unwrap_or_else(|e| {
                error!(error = %e, "could not load all inboxes");
                Vec::new()
            }),
            (None, Some(f)) => self.store.list_messages(f, ask, 0).unwrap_or_else(|e| {
                error!(error = %e, "could not load messages");
                Vec::new()
            }),
            (None, None) => Vec::new(),
        };
        self.show_messages(found);
    }

    /// Put a freshly read list on screen: at most `limit` messages, one more tells there are more.
    fn show_messages(&mut self, mut found: Vec<MessageSummary>) {
        let selected_uid = self.selected_message.and_then(|i| self.messages.get(i)).map(|m| m.id);
        self.has_more = found.len() > self.limit as usize;
        found.truncate(self.limit as usize);
        // The open message stays on screen: when newer mail of its conversation
        // came in and would fold it away, the conversation is shown opened.
        if let Some(open) = selected_uid.and_then(|id| found.iter().find(|m| m.id == id))
            && found.iter().find(|m| thread_key(m) == thread_key(open)).is_some_and(|newest| newest.id != open.id)
        {
            self.opened.insert(thread_key(open));
        }
        self.arrange(found);
        self.older_on_server = match (&self.search, self.selected_folder) {
            (None, Some(f)) if !self.all_inboxes => self.store.older_on_server(f).unwrap_or(0),
            _ => 0,
        };
        // Keep the same message selected after a refresh, even if its position moved.
        self.selected_message = selected_uid.and_then(|id| self.messages.iter().position(|m| m.id == id));
        if !self.marked.is_empty() {
            let present: HashSet<MessageId> = self.messages.iter().map(|m| m.id).collect();
            self.marked.retain(|id| present.contains(id));
            self.settle_marks();
        }
        if self.selected_message.is_none() {
            self.body = BodyView::Nothing;
        }
    }

    /// Mail is grouped by conversation in a folder, not in search results.
    fn grouping(&self) -> bool {
        self.conversations && self.search.is_none()
    }

    /// Turn loaded messages (newest first) into list rows: a conversation is one row,
    /// its newest mail, with the older ones folded away; an opened conversation has
    /// its mail on rows of their own, right under the newest.
    fn arrange(&mut self, found: Vec<MessageSummary>) {
        self.folded.clear();
        if !self.grouping() {
            self.messages = found;
            return;
        }
        let mut order: Vec<i64> = Vec::new();
        let mut groups: HashMap<i64, Vec<MessageSummary>> = HashMap::new();
        for m in found {
            let key = thread_key(&m);
            let group = groups.entry(key).or_default();
            if group.is_empty() {
                order.push(key);
            }
            group.push(m);
        }
        self.opened.retain(|key| groups.get(key).is_some_and(|g| g.len() > 1));
        let mut rows = Vec::new();
        for key in order {
            let mut members = groups.remove(&key).unwrap_or_default();
            if members.len() > 1 && !self.opened.contains(&key) {
                let rest = members.split_off(1);
                self.folded.insert(members[0].id, rest);
            }
            rows.append(&mut members);
        }
        self.messages = rows;
    }

    /// Every loaded message: the rows, and the mail folded under them.
    fn loaded(&self) -> impl Iterator<Item = &MessageSummary> {
        self.messages.iter().chain(self.folded.values().flatten())
    }

    fn loaded_mut(&mut self) -> impl Iterator<Item = &mut MessageSummary> {
        self.messages.iter_mut().chain(self.folded.values_mut().flatten())
    }

    /// How many messages the list holds, folded ones included.
    pub fn loaded_len(&self) -> usize {
        self.messages.len() + self.folded.values().map(Vec::len).sum::<usize>()
    }

    /// Arrange the rows again after conversations were opened, closed or lost mail,
    /// without asking the store: changes not yet confirmed by the server stay.
    fn rearrange(&mut self, keep_selected: Option<MessageId>) {
        let mut all: Vec<MessageSummary> = std::mem::take(&mut self.messages);
        all.extend(std::mem::take(&mut self.folded).into_values().flatten());
        // The same order as the store gave: search results by date and row, a list by date and uid.
        if self.search.is_some() {
            all.sort_by_key(|m| std::cmp::Reverse((m.date, m.id.0)));
        } else {
            all.sort_by_key(|m| std::cmp::Reverse((m.date, m.uid, m.id.0)));
        }
        self.arrange(all);
        self.selected_message = keep_selected.and_then(|id| self.messages.iter().position(|m| m.id == id));
    }

    /// Where row `index` stands in its conversation.
    pub fn thread_row(&self, index: usize) -> ThreadRow {
        let Some(m) = self.messages.get(index).filter(|_| self.grouping()) else { return ThreadRow::Single };
        let key = thread_key(m);
        if let Some(rest) = self.folded.get(&m.id) {
            let unread = usize::from(!m.flags.seen) + rest.iter().filter(|m| !m.flags.seen).count();
            return ThreadRow::Lead {
                count: rest.len() + 1,
                unread,
                open: false,
                flagged: m.flags.flagged || rest.iter().any(|m| m.flags.flagged),
                files: m.has_attachments || rest.iter().any(|m| m.has_attachments),
            };
        }
        if index > 0 && thread_key(&self.messages[index - 1]) == key {
            return ThreadRow::Member;
        }
        let members = self.messages[index..].iter().take_while(|m| thread_key(m) == key);
        let (count, unread) = members.fold((0, 0), |(n, u), m| (n + 1, u + usize::from(!m.flags.seen)));
        if count > 1 {
            // Opened: every mail has its own row, so this row only speaks for itself.
            let unread = unread.min(usize::from(!m.flags.seen));
            ThreadRow::Lead { count, unread, open: true, flagged: m.flags.flagged, files: m.has_attachments }
        } else {
            ThreadRow::Single
        }
    }

    /// Open the conversation of row `index`, or close it. Closing from one of its
    /// older mails selects the newest. Returns false when the row is a mail on its own.
    pub fn set_thread_open(&mut self, index: usize, open: bool) -> bool {
        let row = self.thread_row(index);
        let wanted = match row {
            ThreadRow::Single => return false,
            ThreadRow::Lead { open: is_open, .. } => is_open != open,
            ThreadRow::Member => !open,
        };
        if !wanted {
            return false;
        }
        let key = thread_key(&self.messages[index]);
        let lead = self.messages.iter().find(|m| thread_key(m) == key).map(|m| m.id);
        let selected = self.selected().map(|m| m.id);
        let in_thread = |s: &Self, id: MessageId| s.messages.iter().any(|m| m.id == id && thread_key(m) == key);
        if open {
            self.opened.insert(key);
        } else {
            self.opened.remove(&key);
            // Its rows disappear into one: marks on them go, the selection moves to that one.
            let gone: Vec<MessageId> =
                self.messages.iter().filter(|m| thread_key(m) == key && Some(m.id) != lead).map(|m| m.id).collect();
            self.marked.retain(|id| !gone.contains(id));
            if self.anchor.is_some_and(|a| gone.contains(&a)) {
                self.anchor = lead;
            }
        }
        let keep = match selected {
            Some(id) if !open && in_thread(self, id) => lead,
            other => other,
        };
        self.rearrange(keep);
        self.settle_marks();
        debug!(open, "conversation opened or closed");
        true
    }

    /// Click on the arrow of a conversation row.
    pub fn toggle_thread(&mut self, index: usize) -> bool {
        match self.thread_row(index) {
            ThreadRow::Lead { open, .. } => self.set_thread_open(index, !open),
            _ => false,
        }
    }

    /// Turn the conversation view on or off (a setting).
    pub fn set_conversations(&mut self, on: bool) {
        if self.conversations == on {
            return;
        }
        self.conversations = on;
        self.opened.clear();
        let selected = self.selected().map(|m| m.id);
        self.rearrange(selected);
        if self.selected_message.is_none() && selected.is_some() {
            // The open mail was folded away: its conversation opens so it stays in view.
            let key = self.loaded().find(|m| Some(m.id) == selected).map(thread_key);
            if let Some(key) = key {
                self.opened.insert(key);
                self.rearrange(selected);
            }
        }
        let present: HashSet<MessageId> = self.messages.iter().map(|m| m.id).collect();
        self.marked.retain(|id| present.contains(id));
        self.settle_marks();
    }

    /// Show messages from every folder that match `query`. An empty query goes back to the folder.
    pub fn set_search(&mut self, query: &str) {
        let query = query.trim();
        let next = (!query.is_empty()).then(|| query.to_string());
        if next == self.search {
            return;
        }
        if self.search.is_none() || next.is_none() {
            self.selected_message = None;
        }
        self.clear_marks();
        self.search = next;
        self.limit = MESSAGE_PAGE;
        self.reload_messages();
        debug!(searching = self.search.is_some(), results = self.messages.len(), "search changed");
    }

    /// Show the results of a search that was run somewhere else (off the UI thread):
    /// up to `MESSAGE_PAGE + 1` matches for `query`, newest first.
    pub fn show_search(&mut self, query: &str, found: Vec<MessageSummary>) {
        let query = query.trim();
        if query.is_empty() {
            return self.set_search("");
        }
        if self.search.is_none() {
            self.selected_message = None;
        }
        if self.search.as_deref() != Some(query) {
            self.clear_marks();
        }
        self.search = Some(query.to_string());
        self.limit = MESSAGE_PAGE;
        debug!(results = found.len(), "search results shown");
        self.show_messages(found);
    }

    pub fn select_folder(&mut self, folder: FolderId) {
        if self.folder(folder).is_some_and(|f| !f.selectable) {
            return;
        }
        let was_searching = self.search.take().is_some();
        let was_all_inboxes = std::mem::take(&mut self.all_inboxes);
        if self.selected_folder == Some(folder) && !was_searching && !was_all_inboxes {
            return;
        }
        debug!(%folder, "folder selected");
        self.confirm_empty = None;
        self.opened.clear();
        self.selected_folder = Some(folder);
        self.selected_message = None;
        self.clear_marks();
        self.limit = MESSAGE_PAGE;
        self.reload_messages();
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
    fn inboxes(&self) -> impl Iterator<Item = &Folder> {
        self.accounts
            .iter()
            .flat_map(|t| t.folders.iter())
            .filter(|f| f.role == Some(FolderRole::Inbox) && f.selectable)
    }

    fn inbox_ids(&self) -> Vec<FolderId> {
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

    /// What the row under the last message should offer.
    pub fn footer(&self) -> ListFooter {
        if self.has_more {
            ListFooter::MoreHere
        } else if self.search.is_some() || self.all_inboxes {
            ListFooter::None
        } else if self.loading_older.is_some() && self.loading_older == self.selected_folder {
            ListFooter::LoadingOlder
        } else if self.older_on_server > 0 {
            ListFooter::OlderOnServer(self.older_on_server)
        } else {
            ListFooter::None
        }
    }

    /// Put the next page of stored messages in the list. Returns true if the list grew.
    pub fn show_more(&mut self) -> bool {
        if !self.has_more {
            return false;
        }
        self.limit = self.limit.saturating_add(MESSAGE_PAGE);
        let before = self.loaded_len();
        self.reload_messages();
        debug!(shown = self.loaded_len(), "more messages shown");
        self.loaded_len() > before
    }

    /// Ask the server for the next batch of mail older than what the open folder holds.
    pub fn load_older(&mut self) -> Vec<Command> {
        let ListFooter::OlderOnServer(_) = self.footer() else { return Vec::new() };
        let Some(folder) = self.selected_folder else { return Vec::new() };
        info!(%folder, "older mail requested");
        self.loading_older = Some(folder);
        vec![Command::LoadOlder(folder)]
    }

    /// A plain click: this row and no other.
    pub fn select_message(&mut self, index: usize) {
        if index < self.messages.len() {
            self.selected_message = Some(index);
            self.marked.clear();
            self.anchor = Some(self.messages[index].id);
        }
    }

    /// Ctrl+click: add the row to the selection, or take it out again.
    pub fn toggle_marked(&mut self, index: usize) {
        let Some(id) = self.messages.get(index).map(|m| m.id) else { return };
        if self.marked.is_empty()
            && let Some(open) = self.selected().map(|m| m.id)
        {
            self.marked.insert(open);
        }
        if self.marked.remove(&id) {
            if self.selected_message == Some(index) {
                self.selected_message = self.messages.iter().position(|m| self.marked.contains(&m.id));
            }
        } else {
            self.marked.insert(id);
            self.selected_message = Some(index);
        }
        self.anchor = Some(id);
        self.settle_marks();
    }

    /// Shift+click: every row from where the selection started up to this one.
    pub fn select_range_to(&mut self, index: usize) {
        if index >= self.messages.len() {
            return;
        }
        let anchor = self
            .anchor
            .and_then(|id| self.messages.iter().position(|m| m.id == id))
            .or(self.selected_message)
            .unwrap_or(index);
        self.anchor = Some(self.messages[anchor].id);
        let (from, to) = (anchor.min(index), anchor.max(index));
        self.marked = self.messages[from..=to].iter().map(|m| m.id).collect();
        self.selected_message = Some(index);
        if self.marked.len() < 2 {
            self.marked.clear();
        }
    }

    /// Shift+arrow: grow or shrink the selection by `delta` rows. Returns the row now under the cursor.
    pub fn extend_selection(&mut self, delta: isize) -> Option<usize> {
        if self.messages.is_empty() {
            return None;
        }
        if delta > 0 && self.selected_message.is_some_and(|i| i + 1 == self.messages.len()) {
            self.show_more();
        }
        let last = self.messages.len() as isize - 1;
        let next = match self.selected_message {
            Some(i) => (i as isize + delta).clamp(0, last) as usize,
            None => 0,
        };
        self.select_range_to(next);
        Some(next)
    }

    /// Ctrl+A: every message in the list.
    pub fn select_all(&mut self) {
        if self.messages.is_empty() {
            return;
        }
        if self.selected_message.is_none() {
            self.selected_message = Some(0);
        }
        self.anchor = self.messages.first().map(|m| m.id);
        self.marked = self.messages.iter().map(|m| m.id).collect();
        self.settle_marks();
    }

    /// Back to one selected row. Returns true if several were selected.
    pub fn clear_marks(&mut self) -> bool {
        let had = !self.marked.is_empty();
        self.marked.clear();
        self.anchor = self.selected().map(|m| m.id);
        had
    }

    /// A selection of one is just the open row.
    fn settle_marks(&mut self) {
        if self.marked.len() == 1 {
            let only = self.marked.drain().next();
            self.selected_message = self.messages.iter().position(|m| Some(m.id) == only);
        }
    }

    pub fn is_selected(&self, index: usize) -> bool {
        self.selected_message == Some(index) || self.messages.get(index).is_some_and(|m| self.marked.contains(&m.id))
    }

    /// The messages the next action applies to, in list order: the picked rows, or
    /// just the open one. A row that stands for a closed conversation brings all
    /// the mail of that conversation along.
    pub fn selection(&self) -> Vec<MessageId> {
        let rows: Vec<MessageId> = if self.marked.is_empty() {
            self.selected().map(|m| m.id).into_iter().collect()
        } else {
            self.messages.iter().filter(|m| self.marked.contains(&m.id)).map(|m| m.id).collect()
        };
        self.with_folded(rows)
    }

    /// These rows plus the mail folded under them.
    fn with_folded(&self, rows: Vec<MessageId>) -> Vec<MessageId> {
        if self.folded.is_empty() {
            return rows;
        }
        let mut ids = Vec::with_capacity(rows.len());
        for id in rows {
            ids.push(id);
            ids.extend(self.folded.get(&id).into_iter().flatten().map(|m| m.id));
        }
        ids
    }

    /// How many rows are selected. One row shows its message in the reading pane.
    pub fn selection_len(&self) -> usize {
        if self.marked.is_empty() { usize::from(self.selected().is_some()) } else { self.marked.len() }
    }

    /// True when the selected messages are all read (or all flagged), so the buttons can say what they will do.
    pub fn selection_all(&self, test: impl Fn(&MessageSummary) -> bool) -> bool {
        let ids = self.selection();
        self.loaded().filter(|m| ids.contains(&m.id)).all(test)
    }

    /// Move the message selection by `delta` rows (negative is up). Returns the new index.
    pub fn move_selection(&mut self, delta: isize) -> Option<usize> {
        if self.messages.is_empty() {
            return None;
        }
        // Walking past the last row pulls in the next page.
        if delta > 0 && self.selected_message.is_some_and(|i| i + 1 == self.messages.len()) {
            self.show_more();
        }
        let last = self.messages.len() as isize - 1;
        let next = match self.selected_message {
            Some(i) => (i as isize + delta).clamp(0, last),
            None if delta >= 0 => 0,
            None => last,
        } as usize;
        self.select_message(next);
        Some(next)
    }

    pub fn select_first(&mut self) -> Option<usize> {
        self.selected_message = None;
        self.clear_marks();
        self.select_message(0);
        self.selected_message
    }

    pub fn select_last(&mut self) -> Option<usize> {
        self.selected_message = None;
        self.clear_marks();
        self.select_message(self.messages.len().saturating_sub(1));
        self.selected_message
    }

    /// The folders on screen in the folder list, in order: not the ones inside a closed account or folder.
    fn folder_order(&self) -> Vec<FolderId> {
        self.accounts
            .iter()
            .filter(|t| !self.collapsed.account_closed(&t.account.config.email))
            .flat_map(|t| {
                crate::sidebar::folder_lines(&t.account.config.email, &t.folders, &self.collapsed)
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
    fn place_of(&self, folder: FolderId) -> Option<(usize, String)> {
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
        self.place_of(folder)
            .is_some_and(|(ix, path)| crate::sidebar::neighbour(&self.accounts[ix].folders, &path, by).is_some())
    }

    /// Move a folder one place up (-1) or down (+1) among the folders next to it.
    pub fn step_folder(&mut self, folder: FolderId, by: isize) -> bool {
        let Some((ix, path)) = self.place_of(folder) else { return false };
        let tree = &self.accounts[ix];
        let changed = self.order.step_folder(&tree.account.config.email, &tree.folders, &path, by);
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

    fn account_emails(&self) -> Vec<String> {
        self.accounts.iter().map(|t| t.account.config.email.clone()).collect()
    }

    fn email_of(&self, account: AccountId) -> Option<String> {
        self.accounts.iter().find(|t| t.account.id == account).map(|t| t.account.config.email.clone())
    }

    /// After the account order changed: put the accounts in their new places. The open
    /// folder and the message list stay as they are.
    fn sort_accounts(&mut self) {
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

    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Show the selected message: from the local cache if we have it, otherwise
    /// ask the engine to download it. An unread message is put in `read_later`.
    /// Returns the commands to send to the engine.
    pub fn open_selected(&mut self) -> Vec<Command> {
        let Some(ix) = self.selected_message.filter(|_| self.marked.is_empty()) else {
            // Nothing or several rows selected: there is no single message to show.
            self.body = BodyView::Nothing;
            self.read_later = None;
            return Vec::new();
        };
        let (id, seen) = {
            let m = &self.messages[ix];
            (m.id, m.flags.seen)
        };
        let mut cmds = Vec::new();
        let already_shown = matches!(&self.body, BodyView::Ready(b, _) | BodyView::Loading(b) if *b == id);
        if !already_shown {
            if self.show_cached(id) {
                cmds.extend(self.load_pictures(false));
            } else {
                self.sent_pictures.clear();
                self.body = BodyView::Loading(id);
                cmds.push(Command::FetchBody(id));
            }
        }
        self.read_later = (!seen).then_some(id);
        cmds
    }

    /// The user clicked "Download" on an available update.
    pub fn download_update(&mut self) -> Vec<Command> {
        let Update::Available(v) = &self.update else { return Vec::new() };
        info!(version = %v, "update download requested");
        self.update = Update::Downloading(v.clone());
        vec![Command::DownloadUpdate]
    }

    /// Mark the message read if it is still the open one and still unread.
    pub fn mark_read_if_still_open(&mut self, id: MessageId) -> Vec<Command> {
        let Some(ix) = self.selected_message.filter(|ix| self.messages.get(*ix).is_some_and(|m| m.id == id)) else {
            return Vec::new();
        };
        if self.read_later == Some(id) {
            self.read_later = None;
        }
        if self.messages[ix].flags.seen {
            return Vec::new();
        }
        self.set_seen_locally(id, true);
        vec![Command::SetFlags { message: id, change: FlagChange { seen: Some(true), flagged: None, answered: None } }]
    }

    /// Try again after a failed download.
    pub fn retry_body(&mut self) -> Vec<Command> {
        if let BodyView::Failed(id, _) = self.body {
            self.body = BodyView::Loading(id);
            return vec![Command::FetchBody(id)];
        }
        Vec::new()
    }

    /// Mark read or unread. With several selected: all read if any is unread, otherwise all unread.
    pub fn toggle_read(&mut self) -> Vec<Command> {
        let ids = self.selection();
        if ids.len() > 1 {
            let seen = !self.selection_all(|m| m.flags.seen);
            for id in &ids {
                self.set_seen_locally(*id, seen);
            }
            info!(count = ids.len(), seen, "bulk read change requested");
            return vec![Command::SetFlagsMany {
                messages: ids,
                change: FlagChange { seen: Some(seen), flagged: None, answered: None },
            }];
        }
        let Some(ix) = self.selected_message else { return Vec::new() };
        let (id, seen) = (self.messages[ix].id, self.messages[ix].flags.seen);
        self.set_seen_locally(id, !seen);
        vec![Command::SetFlags { message: id, change: FlagChange { seen: Some(!seen), flagged: None, answered: None } }]
    }

    /// Flag or unflag. With several selected: flag all if any is unflagged, otherwise unflag all.
    pub fn toggle_flag(&mut self) -> Vec<Command> {
        let ids = self.selection();
        if ids.len() > 1 {
            let flagged = !self.selection_all(|m| m.flags.flagged);
            for m in self.loaded_mut().filter(|m| ids.contains(&m.id)) {
                m.flags.flagged = flagged;
            }
            info!(count = ids.len(), flagged, "bulk flag change requested");
            return vec![Command::SetFlagsMany {
                messages: ids,
                change: FlagChange { seen: None, flagged: Some(flagged), answered: None },
            }];
        }
        let Some(ix) = self.selected_message else { return Vec::new() };
        let m = &mut self.messages[ix];
        m.flags.flagged = !m.flags.flagged;
        vec![Command::SetFlags {
            message: m.id,
            change: FlagChange { seen: None, flagged: Some(m.flags.flagged), answered: None },
        }]
    }

    /// Delete the selected message: it leaves the list now and the next one is selected.
    pub fn delete_selected(&mut self) -> Vec<Command> {
        let ids = self.selection();
        if ids.is_empty() {
            return Vec::new();
        }
        // (message, its folder) of everything chosen.
        let chosen: Vec<(MessageId, FolderId)> =
            self.loaded().filter(|m| ids.contains(&m.id)).map(|m| (m.id, m.folder_id)).collect();
        let for_good = chosen.iter().filter(|(_, folder)| self.deletes_for_good(*folder)).count();
        if for_good > 0 && self.confirm_delete.as_ref() != Some(&ids) {
            self.status = Status::Error(match (ids.len(), for_good) {
                (1, _) => "This deletes the message for good. Press Delete again to confirm.".into(),
                (n, g) if n == g => format!("This deletes {n} messages for good. Press Delete again to confirm."),
                (n, g) => format!("This deletes {g} of the {n} messages for good. Press Delete again to confirm."),
            });
            self.confirm_delete = Some(ids);
            return Vec::new();
        }
        self.confirm_delete = None;
        // One command per account: the engine works on one mailbox at a time.
        let mut per_account: Vec<(Option<AccountId>, Vec<MessageId>)> = Vec::new();
        for (id, folder) in &chosen {
            let account = self.folder(*folder).map(|f| f.account_id);
            match per_account.iter_mut().find(|(a, _)| *a == account) {
                Some((_, list)) => list.push(*id),
                None => per_account.push((account, vec![*id])),
            }
        }
        self.take_out(&ids);
        info!(count = ids.len(), "delete requested");
        per_account.into_iter().map(|(_, list)| Command::Delete(list)).collect()
    }

    /// The open folder, when the list shows a folder and not search results.
    fn open_folder(&self) -> Option<&Folder> {
        if self.all_inboxes {
            return None;
        }
        self.search.as_ref().map_or(self.selected_folder, |_| None).and_then(|id| self.folder(id))
    }

    /// True when the open folder has unread mail, so "mark all read" makes sense.
    pub fn can_mark_all_read(&self) -> bool {
        self.open_folder().is_some_and(|f| f.unread > 0)
    }

    /// Mark every message of the open folder as read, also the ones the list has not loaded.
    pub fn mark_all_read(&mut self) -> Vec<Command> {
        let Some(folder) = self.open_folder().filter(|f| f.unread > 0).map(|f| f.id) else { return Vec::new() };
        for m in self.loaded_mut() {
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
        let Some((folder, name)) = self.open_folder().map(|f| (f.id, f.display_name())) else { return Vec::new() };
        if self.confirm_empty != Some(folder) {
            self.confirm_empty = Some(folder);
            self.status =
                Status::Error(format!("This deletes everything in {name} for good. Click Empty again to confirm."));
            return Vec::new();
        }
        self.confirm_empty = None;
        self.messages.clear();
        self.folded.clear();
        self.selected_message = None;
        self.clear_marks();
        self.body = BodyView::Nothing;
        self.older_on_server = 0;
        if let Some(f) = self.accounts.iter_mut().flat_map(|t| t.folders.iter_mut()).find(|f| f.id == folder) {
            f.unread = 0;
            f.total = 0;
        }
        info!(%folder, "empty folder requested");
        vec![Command::EmptyFolder(folder)]
    }

    /// True when Delete in this folder can't be undone: it is the Trash, or the
    /// account has no Trash at all.
    fn deletes_for_good(&self, folder: FolderId) -> bool {
        let Some(tree) = self.accounts.iter().find(|t| t.folders.iter().any(|f| f.id == folder)) else {
            return false;
        };
        tree.folders.iter().find(|f| f.role == Some(FolderRole::Trash)).is_none_or(|trash| trash.id == folder)
    }

    /// Move messages to another folder. Messages already in that folder are skipped.
    pub fn move_messages(&mut self, ids: &[MessageId], to: FolderId) -> Vec<Command> {
        let Some(target) = self.folder(to) else { return Vec::new() };
        let target_account = target.account_id;
        let moving: Vec<(MessageId, FolderId)> =
            self.loaded().filter(|m| ids.contains(&m.id) && m.folder_id != to).map(|m| (m.id, m.folder_id)).collect();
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
    fn role_target(&self, roles: &[FolderRole]) -> Option<FolderId> {
        let first = *self.selection().first()?;
        let from = self.loaded().find(|m| m.id == first)?.folder_id;
        let tree = self.accounts.iter().find(|t| t.folders.iter().any(|f| f.id == from))?;
        // Mail of several accounts (All inboxes, search) can't go to one folder.
        if !self.selection_all(|m| tree.folders.iter().any(|f| f.id == m.folder_id)) {
            return None;
        }
        let target =
            roles.iter().find_map(|role| tree.folders.iter().find(|f| f.role == Some(*role) && f.selectable))?;
        (target.id != from).then_some(target.id)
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

    /// Archive or Spam did nothing because the mail is of several accounts: say so.
    fn say_if_mixed(&mut self) {
        let ids = self.selection();
        let first = self.loaded().find(|m| ids.contains(&m.id)).map(|m| m.folder_id);
        let Some(first) = first.and_then(|f| self.folder(f)).map(|f| f.account_id) else {
            return;
        };
        if !self.selection_all(|m| self.folder(m.folder_id).map(|f| f.account_id) == Some(first)) {
            self.status = Status::Error("Messages can only move between folders of the same account".into());
        }
    }

    fn selection_in(&self, role: FolderRole) -> bool {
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
        self.accounts
            .iter()
            .find(|t| t.folders.iter().any(|f| f.id == current))
            .map(|t| t.folders.iter().filter(|f| f.id != current && f.selectable).cloned().collect())
            .unwrap_or_default()
    }

    /// Remove messages from the visible list, keeping the selection on the row that
    /// takes the place of the first removed one.
    fn take_out(&mut self, ids: &[MessageId]) {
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
            self.body = BodyView::Nothing;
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
    fn set_seen_locally(&mut self, id: MessageId, seen: bool) {
        let Some(m) = self.loaded_mut().find(|m| m.id == id) else { return };
        if m.flags.seen == seen {
            return;
        }
        m.flags.seen = seen;
        let folder = m.folder_id;
        if let Some(f) = self.accounts.iter_mut().flat_map(|t| t.folders.iter_mut()).find(|f| f.id == folder) {
            f.unread = if seen { f.unread.saturating_sub(1) } else { f.unread + 1 };
        }
    }

    /// Commands produced while handling engine events, to be sent by the view.
    pub fn take_pending(&mut self) -> Vec<Command> {
        std::mem::take(&mut self.pending)
    }

    /// The user asked to see the web pictures of the open message.
    pub fn show_blocked_pictures(&mut self) -> Vec<Command> {
        self.load_pictures(true)
    }

    /// The sender of the open message, when "always show pictures from this sender"
    /// can be offered: pictures are waiting and the mail is not in Junk.
    pub fn blocked_pictures_sender(&self) -> Option<String> {
        let BodyView::Ready(id, _) = &self.body else { return None };
        let m = self.messages.iter().find(|m| m.id == *id)?;
        if !self.pictures_blocked || self.in_junk(m) {
            return None;
        }
        m.from.as_ref().map(|a| a.email.clone()).filter(|e| !e.is_empty())
    }

    /// Show the pictures of the open message, and from now on of all mail from its sender.
    pub fn always_show_pictures_from_sender(&mut self) -> Vec<Command> {
        if let Some(email) = self.blocked_pictures_sender() {
            match self.store.allow_pictures_from(&email) {
                Ok(()) => info!("sender added to the always-show-pictures list"),
                Err(e) => error!(error = %e, "could not remember the sender"),
            }
        }
        self.load_pictures(true)
    }

    /// Change the "ask before loading web pictures" setting; the open message follows.
    pub fn set_ask_before_web_pictures(&mut self, ask: bool) -> Vec<Command> {
        if self.ask_before_web_pictures == ask {
            return Vec::new();
        }
        self.ask_before_web_pictures = ask;
        self.load_pictures(false)
    }

    /// The open mail's own HTML as a safe page, once the mail is on screen.
    pub fn original_page(&self) -> Option<(MessageId, &std::sync::Arc<str>)> {
        let BodyView::Ready(id, _) = &self.body else { return None };
        self.original.as_ref().map(|(html, _)| (*id, html))
    }

    /// The pictures the open mail's page shows, as the mail names them.
    pub fn page_picture_names(&self) -> &[String] {
        match (&self.body, &self.original) {
            (BodyView::Ready(..), Some((_, names))) => names,
            _ => &[],
        }
    }

    /// The original look goes on or off: its page can show pictures the text view leaves out.
    pub fn set_page_pictures(&mut self, on: bool) -> Vec<Command> {
        if self.page_pictures == on {
            return Vec::new();
        }
        self.page_pictures = on;
        self.load_pictures(false)
    }

    fn in_junk(&self, m: &MessageSummary) -> bool {
        self.folder(m.folder_id).is_some_and(|f| f.role == Some(FolderRole::Junk))
    }

    /// The header-only guess can be wrong; once the mail is downloaded we know for sure.
    fn correct_paperclip(&mut self, id: MessageId, body: &MessageBody) {
        let has = !body.attachments.is_empty();
        let Some(m) = self.messages.iter_mut().find(|m| m.id == id) else { return };
        if m.has_attachments == has {
            return;
        }
        m.has_attachments = has;
        if let Err(e) = self.store.set_has_attachments(id, has) {
            error!(error = %e, "could not store the paperclip mark");
        }
    }

    /// Gather the pictures of the open message: those sent with it, and web ones
    /// already downloaded. Returns a command to download the missing web ones.
    fn load_pictures(&mut self, allow_web: bool) -> Vec<Command> {
        let BodyView::Ready(id, body) = &self.body else {
            self.pictures.clear();
            return Vec::new();
        };
        let id = *id;
        let mut srcs: Vec<String> = body.lines.iter().filter_map(|l| l.image.as_ref().map(|i| i.src.clone())).collect();
        if self.page_pictures
            && let Some((_, names)) = &self.original
        {
            srcs.extend(names.iter().filter(|n| !srcs.contains(n)).cloned().collect::<Vec<_>>());
        }
        if srcs.is_empty() && self.sent_pictures.is_empty() {
            self.pictures.clear();
            self.pictures_blocked = false;
            return Vec::new();
        }
        if allow_web {
            self.pictures_unblocked = Some(id);
        }
        let web_allowed = self.pictures_unblocked == Some(id) || {
            let m = self.messages.iter().find(|m| m.id == id);
            let in_junk = m.is_some_and(|m| self.in_junk(m));
            let trusted = || {
                m.and_then(|m| m.from.as_ref())
                    .is_some_and(|a| self.store.pictures_allowed_from(&a.email).unwrap_or(false))
            };
            !in_junk && (!self.ask_before_web_pictures || trusted())
        };
        // Pictures from the mail itself (and previews of attached ones) were unpacked on opening.
        let mut pictures = self.sent_pictures.clone();
        let mut missing = Vec::new();
        let mut blocked = false;
        for src in srcs {
            if pictures.contains_key(&src) {
                continue;
            }
            let found = if src.starts_with("cid:") {
                None
            } else {
                match self.store.web_image(&src) {
                    // Already downloaded once: showing it again contacts nobody.
                    Ok(Some((mime, data))) if !data.is_empty() => Some((mime, data)),
                    Ok(Some(_)) => None,
                    Ok(None) if !web_allowed => {
                        blocked = true;
                        None
                    }
                    Ok(None) => {
                        missing.push(src.clone());
                        None
                    }
                    Err(e) => {
                        error!(error = %e, "could not read stored picture");
                        None
                    }
                }
            };
            if let Some((mime, data)) = found {
                pictures.insert(src, Picture { mime, data: std::sync::Arc::new(data) });
            }
        }
        self.pictures = pictures;
        self.pictures_blocked = blocked;
        missing.dedup();
        if missing.is_empty() {
            Vec::new()
        } else {
            debug!(count = missing.len(), "asking for web pictures");
            vec![Command::FetchImages { message: id, urls: missing }]
        }
    }

    /// Show message `id` from the local cache. The stored mail is read and unpacked
    /// once: its text, and the pictures inside it. False when it is not downloaded.
    fn show_cached(&mut self, id: MessageId) -> bool {
        let raw = match self.store.get_body(id) {
            Ok(Some(raw)) => raw,
            Ok(None) => return false,
            Err(e) => {
                error!(error = %e, "could not read cached body");
                return false;
            }
        };
        let started = std::time::Instant::now();
        let opened = rustle_protocol::mime::open_mail(&raw, MAX_PREVIEW_BYTES);
        debug!(
            bytes = raw.len(),
            lines = opened.body.lines.len(),
            ms = started.elapsed().as_millis() as u64,
            "message unpacked"
        );
        let picture = |mime: String, data: Vec<u8>| Picture { mime, data: std::sync::Arc::new(data) };
        self.sent_pictures = opened
            .inline
            .into_iter()
            .map(|(src, mime, data)| (src, picture(mime, data)))
            .chain(opened.attached.into_iter().map(|(index, mime, data)| (attachment_key(index), picture(mime, data))))
            .collect();
        self.original = opened.original.map(|page| (page.html.into(), page.pictures));
        self.correct_paperclip(id, &opened.body);
        self.body = BodyView::Ready(id, opened.body);
        true
    }

    pub fn selected(&self) -> Option<&MessageSummary> {
        self.selected_message.and_then(|i| self.messages.get(i))
    }

    pub fn folder(&self, id: FolderId) -> Option<&Folder> {
        self.accounts.iter().flat_map(|t| t.folders.iter()).find(|f| f.id == id)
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

    /// The name of the account a folder belongs to, as the folder list shows it. When
    /// another account has the same name (it is the sender name), the mail address tells them apart.
    #[cfg(test)]
    fn account_name_of(&self, folder: FolderId) -> Option<String> {
        self.account_labels().remove(&folder)
    }

    /// The account name of every folder, worked out once (the list asks for each row).
    fn account_labels(&self) -> HashMap<FolderId, String> {
        let mut labels = HashMap::new();
        for tree in &self.accounts {
            let name = &tree.account.config.display_name;
            let same = |other: &str| other.trim().to_lowercase() == name.trim().to_lowercase();
            let shared =
                self.accounts.iter().any(|t| t.account.id != tree.account.id && same(&t.account.config.display_name));
            let label = if shared || name.trim().is_empty() { tree.account.config.email.trim() } else { name.trim() };
            labels.extend(tree.folders.iter().map(|f| (f.id, label.to_string())));
        }
        labels
    }

    pub fn total_unread(&self) -> u32 {
        self.accounts
            .iter()
            .flat_map(|t| t.folders.iter())
            .filter(|f| f.role == Some(FolderRole::Inbox))
            .map(|f| f.unread)
            .sum()
    }

    /// Show one message: open its folder and select it. False when it is not there (any more).
    pub fn show_message(&mut self, folder: FolderId, message: MessageId) -> bool {
        // Where the mail is now: a sync may have moved it since the notice (out of an Inbox too:
        // then that folder opens, as the user wants to see the mail). A folder not known here yet
        // (made in the same sync) waits for the next reload: the notice's folder is used.
        let folder = match self.store.message_summary(message) {
            // Deleted or marked as spam elsewhere: say so rather than open Trash or Spam.
            Ok(Some(m))
                if self
                    .folder(m.folder_id)
                    .is_some_and(|f| matches!(f.role, Some(FolderRole::Trash | FolderRole::Junk))) =>
            {
                if self.all_inboxes {
                    self.end_search_on_all_inboxes();
                }
                self.status = Status::Ok("That mail was moved or deleted".into());
                return false;
            }
            Ok(Some(m)) if self.folder(m.folder_id).is_some() => m.folder_id,
            Ok(Some(_)) => folder,
            // Gone (a move on the server is a delete here and a new mail there): open the folder
            // the notice named, as before, and say why nothing is selected.
            Ok(None) => {
                if self.all_inboxes && self.inbox_ids().contains(&folder) {
                    // All inboxes holds that Inbox already: only a search on top goes.
                    self.end_search_on_all_inboxes();
                } else if self.folder(folder).is_some() {
                    self.select_folder(folder);
                }
                self.status = Status::Ok("That mail was moved or deleted".into());
                return false;
            }
            Err(e) => {
                error!(error = %e, message_id = message.0, %folder, "could not look up the mail of a notice");
                folder
            }
        };
        // Mail of an Inbox opens in "All inboxes" when that is on screen.
        let from_all_inboxes = self.all_inboxes && self.inbox_ids().contains(&folder);
        if from_all_inboxes {
            self.end_search_on_all_inboxes();
            let more_to_load = self.has_more;
            // An older mail may not be on the list yet: a few more pages are loaded. Too far down,
            // it opens in its own Inbox below (which reads its list anyway).
            if self.find_row(message, false) {
                return true;
            }
            if !more_to_load {
                // The whole list is there and the mail is not: it went (as far as this list knows).
                self.status = Status::Ok("That mail was moved or deleted".into());
                return false;
            }
        }
        self.select_folder(folder);
        if self.selected_folder != Some(folder) {
            return false;
        }
        // Older mail of the folder (or too far down in All inboxes): look a few pages further.
        if self.find_row(message, true) {
            return true;
        }
        if !from_all_inboxes {
            // Most likely moved to a folder this window does not know yet.
            self.status = Status::Ok("That mail was moved or deleted".into());
        }
        if from_all_inboxes {
            self.status =
                Status::Ok("That mail is too old to open from the notice: it is further down this Inbox".into());
        }
        false
    }

    /// A search on top of All inboxes ends: All inboxes shows again from its first page.
    fn end_search_on_all_inboxes(&mut self) {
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
    fn find_row(&mut self, message: MessageId, restore: bool) -> bool {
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
    fn open_row(&mut self, message: MessageId) -> bool {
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

    /// Plain words for a calendar or contacts error that is about a missing
    /// permission or a switched-off API: what is wrong and what to change.
    pub fn permission_advice(&self, account: AccountId, error: &str) -> Option<String> {
        let provider = self.accounts.iter().find(|t| t.account.id == account).map(|t| t.account.config.provider);
        let help = rustle_accounts::help::explain(error, provider)?;
        Some(format!("{} {}", help.what, help.fix.join(" ")))
    }

    pub fn account_email(&self, account: AccountId) -> String {
        self.accounts
            .iter()
            .find(|t| t.account.id == account)
            .map(|t| t.account.config.email.clone())
            .unwrap_or_default()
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
            Event::FoldersRefreshed { .. } => self.reload(),
            Event::NewMail { mail, .. } => {
                self.status = Status::Ok(match mail.as_slice() {
                    [one] if !one.from.is_empty() => format!("New mail from {}", one.from),
                    [_] => "1 new message".into(),
                    many => format!("{} new messages", many.len()),
                });
                self.reload();
            }
            Event::UpdateAvailable { version } => {
                // A newer check never undoes a download in progress or done.
                if matches!(self.update, Update::None | Update::Available(_)) {
                    self.update = Update::Available(version.clone());
                }
            }
            Event::UpdateReady { version, path } => {
                self.update = Update::Ready { version: version.clone(), path: path.clone() };
                self.status = Status::Ok(format!("Rustle {version} is downloaded. Restart to update."));
            }
            Event::UpdateFailed { error } => {
                if let Update::Downloading(v) = &self.update {
                    self.update = Update::Available(v.clone());
                }
                self.status = Status::Error(format!("Update: {error}"));
            }
            Event::CalendarSynced { .. } | Event::ContactsSynced { .. } => {}
            Event::ContactsFailed { account, error, needs_sign_in } => {
                let email = self
                    .accounts
                    .iter()
                    .find(|t| t.account.id == *account)
                    .map(|t| t.account.config.email.clone())
                    .unwrap_or_default();
                self.status = Status::Error(if let Some(advice) = self.permission_advice(*account, error) {
                    format!("{email} contacts: {advice}")
                } else if *needs_sign_in {
                    format!("{email}: contacts need you to sign in again (click the account)")
                } else {
                    format!("{email} contacts: {error}")
                });
            }
            Event::CalendarFailed { account, error, needs_sign_in } => {
                let email = self
                    .accounts
                    .iter()
                    .find(|t| t.account.id == *account)
                    .map(|t| t.account.config.email.clone())
                    .unwrap_or_default();
                self.status = Status::Error(if *needs_sign_in {
                    format!("{email}: calendar needs you to sign in again (click the account)")
                } else {
                    format!("{email} calendar: {error}")
                });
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
            Event::OlderLoaded { folder, loaded, .. } => {
                if self.loading_older == Some(*folder) {
                    self.loading_older = None;
                }
                self.status = Status::Ok(match *loaded {
                    0 => "No older messages on the server".into(),
                    1 => "Loaded 1 older message".into(),
                    n => format!("Loaded {n} older messages"),
                });
                if self.selected_folder == Some(*folder) && self.search.is_none() && !self.all_inboxes {
                    // Make room so the new rows show up right under the ones already there.
                    self.limit = self.limit.max(self.loaded_len() as u32).saturating_add(*loaded as u32);
                }
                self.reload();
            }
            Event::OlderFailed { folder, error } => {
                if self.loading_older == Some(*folder) {
                    self.loading_older = None;
                }
                self.status = Status::Error(format!("Could not load older mail: {error}"));
            }
            Event::BodyReady { message } => {
                if self.body == BodyView::Loading(*message) {
                    if !self.show_cached(*message) {
                        self.body = BodyView::Failed(*message, "downloaded message could not be read".into());
                    }
                    let cmds = self.load_pictures(false);
                    self.pending.extend(cmds);
                }
            }
            Event::BodyFailed { message, error } => {
                if self.body == BodyView::Loading(*message) {
                    self.body = BodyView::Failed(*message, error.clone());
                }
            }
            Event::FlagsUpdated { message, flags } => {
                if let Some(m) = self.loaded_mut().find(|m| m.id == *message) {
                    m.flags = *flags;
                }
                self.refresh_counts();
            }
            Event::ActionFailed { error, .. } => {
                self.status = Status::Error(error.clone());
            }
            Event::FlagsChanged { changed, error } => {
                self.status = match error {
                    Some(e) => Status::Error(format!("Some messages were not changed: {e}")),
                    None if *changed == 1 => Status::Ok("Changed 1 message".into()),
                    None => Status::Ok(format!("Changed {changed} messages")),
                };
                // The store has the truth now, also for rows the server refused.
                self.reload();
            }
            Event::AccountAdded { .. } => {
                self.status = Status::Ok("Account added".into());
                self.reload();
            }
            Event::SignedIn { account } => {
                self.set_sign_in(*account, false);
                self.status = Status::Ok("Signed in".into());
            }
            Event::AccountRemoved { .. } => {
                self.status = Status::Ok("Account removed".into());
                self.reload();
            }
            Event::AccountSetupFailed { error, .. } => {
                self.status = Status::Error(error.clone());
            }
            Event::EventSaved { deleted, .. } => {
                self.status = Status::Ok(if *deleted { "Event deleted".into() } else { "Event saved".into() });
            }
            Event::EventFailed { error, .. } => {
                self.status = Status::Error(format!("Event not saved: {error}"));
            }
            Event::MessageSent { saved_copy, .. } => {
                self.status = Status::Ok(if *saved_copy { "Sent, copy saved in Sent".into() } else { "Sent".into() });
            }
            Event::SendQueued { .. } => {
                self.status = Status::Ok("Sending…".into());
            }
            Event::OutboxChanged => {}
            Event::SendFailed { error, kept, .. } => {
                use rustle_engine::Kept;
                self.status = Status::Error(match kept {
                    Kept::No => format!("Not sent: {error}"),
                    Kept::WillRetry => {
                        format!("Not sent yet: {error}. It waits in the Outbox and Rustle tries again by itself.")
                    }
                    Kept::Stopped => format!("Not sent: {error}. It is in the Outbox, at the top of the window."),
                });
            }
            Event::FolderEmptied { count, .. } => {
                let noun = if *count == 1 { "message" } else { "messages" };
                self.status = Status::Ok(format!("Deleted {count} {noun} for good"));
                self.reload();
            }
            Event::Relocated { count, .. } => {
                let noun = if *count == 1 { "message" } else { "messages" };
                self.status = Status::Ok(format!("Moved {count} {noun}"));
                self.refresh_counts();
            }
            Event::ImagesReady { message } => {
                if matches!(&self.body, BodyView::Ready(id, _) if id == message) {
                    self.load_pictures(false);
                }
            }
            Event::RelocateFailed { error } => {
                self.status = Status::Error(format!("Could not move or delete: {error}"));
                self.reload();
            }
            Event::FolderEdited { edit, .. } => {
                self.status = Status::Ok(match edit {
                    FolderEdit::Created { name, .. } => format!("Folder \"{name}\" created"),
                    FolderEdit::Renamed { name, .. } => format!("Folder renamed to \"{name}\""),
                    FolderEdit::Deleted { name, messages: 0, .. } => format!("Folder \"{name}\" deleted"),
                    FolderEdit::Deleted { name, messages: 1, to_trash: true } => {
                        format!("Folder \"{name}\" deleted. Its message is in Trash.")
                    }
                    FolderEdit::Deleted { name, messages, to_trash: true } => {
                        format!("Folder \"{name}\" deleted. Its {messages} messages are in Trash.")
                    }
                    FolderEdit::Deleted { name, messages, to_trash: false } => {
                        let noun = if *messages == 1 { "message" } else { "messages" };
                        format!("Folder \"{name}\" and its {messages} {noun} deleted for good")
                    }
                });
                // If the open folder was the deleted one, this goes back to the Inbox.
                self.reload();
            }
            Event::FolderEditFailed { error } => {
                self.status = Status::Error(format!("Folder not changed: {error}"));
                self.reload();
            }
        }
        if !self.syncing.is_empty() {
            self.status = Status::Syncing(self.syncing.len());
        }
    }

    /// Re-read unread/total counts for the sidebar without touching the list, except that
    /// "All inboxes" lets go of the mail of an Inbox that went away (or closes when one is left).
    fn refresh_counts(&mut self) {
        // As a set: a new folder order must not count as a change.
        let mut inboxes_before = self.inbox_ids();
        inboxes_before.sort_by_key(|f| f.0);
        for t in &mut self.accounts {
            if let Ok(folders) = self.store.list_folders(t.account.id) {
                t.folders = arrange(&t.account.config.email, folders, &self.order);
            }
        }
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
            has_attachments: false,
            references: Vec::new(),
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

    /// Jeroen's design (Night refined): one "All inboxes" row with the Inbox of every account.
    #[test]
    fn all_inboxes_shows_every_inbox_together() {
        let (store, acc, inbox, sent) = store_with_mail();
        let mut s = MailState::new(store.clone());
        assert!(!s.has_all_inboxes(), "one account: its Inbox is enough");
        s.select_all_inboxes();
        assert!(!s.all_inboxes);

        let other = store.insert_account(&preset(Provider::Telenet, "you@telenet.be", "You")).unwrap();
        let other_inbox = store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let other_sent = store.upsert_folder(other, "Sent", Some("/"), Some(FolderRole::Sent)).unwrap();
        store.upsert_messages(other_inbox, &[headers(1, 15), headers(2, 25)]).unwrap();
        store.upsert_messages(other_sent, &[headers(3, 99)]).unwrap();
        store.upsert_messages(sent, &[headers(4, 98)]).unwrap();
        s.reload();
        assert!(s.has_all_inboxes());
        assert_eq!(s.all_inbox_counts(), (4, 4));

        s.select_all_inboxes();
        assert!(s.all_inboxes);
        let dates: Vec<i64> = s.messages.iter().map(|m| m.date).collect();
        assert_eq!(dates, vec![25, 20, 15, 10], "newest first, no Sent mail");
        assert_eq!(s.account_name_of(s.messages[0].folder_id).as_deref(), Some("You"));
        assert_eq!(s.footer(), ListFooter::None);
        assert!(!s.can_mark_all_read(), "not one folder");

        // New mail in any inbox shows up after a reload.
        store.upsert_messages(other_inbox, &[headers(5, 30)]).unwrap();
        s.reload();
        assert_eq!(s.messages[0].date, 30);

        // A search and back: still all inboxes.
        s.set_search("s1");
        s.set_search("");
        assert!(s.all_inboxes);
        assert_eq!(s.messages.len(), 5);

        // A folder click leaves it.
        s.select_folder(inbox);
        assert!(!s.all_inboxes);
        assert_eq!(s.messages.len(), 2);
        s.select_all_inboxes();
        s.select_folder(inbox);
        assert_eq!(s.messages.len(), 2, "also when that folder was open before");

        // New mail from All inboxes, nothing open: the account on top, not the folder from before.
        s.select_folder(other_sent);
        assert_eq!(s.sender_account(None), Some(other));
        s.select_all_inboxes();
        assert_eq!(s.sender_account(None), Some(s.accounts[0].account.id));
        s.select_folder(inbox);

        // A notice for Inbox mail opens it right here.
        s.select_all_inboxes();
        let newest = s.messages[2].clone();
        assert!(s.show_message(newest.folder_id, newest.id));
        assert!(s.all_inboxes);
        assert_eq!(s.selected().map(|m| m.id), Some(newest.id));

        // Archive, Spam and Move work on mail of one account: a mix of both is refused, nothing moves.
        store.upsert_folder(acc, "Spam", Some("/"), Some(FolderRole::Junk)).unwrap();
        store.upsert_folder(other, "Spam", Some("/"), Some(FolderRole::Junk)).unwrap();
        s.reload();
        s.select_all_inboxes();
        s.select_message(1);
        s.select_range_to(2);
        let folders: HashSet<FolderId> = s.messages[1..3].iter().map(|m| m.folder_id).collect();
        assert_eq!(folders.len(), 2, "one of each account");
        assert_eq!(s.spam_action(), None, "no Spam button for a mix");
        assert!(s.move_targets().is_empty(), "no Move menu for a mix");
        assert!(s.toggle_spam().is_empty());
        assert!(matches!(&s.status, Status::Error(e) if e.contains("same account")), "Spam says why");
        s.status = Status::Idle;
        assert!(s.move_selected(sent).is_empty());
        assert!(matches!(&s.status, Status::Error(e) if e.contains("same account")));
        assert_eq!(s.messages.len(), 5, "nothing left the list");
        s.select_folder(inbox);

        // Alt+Up from the first folder reaches the row, Alt+Down leaves it.
        s.move_folder(-1);
        assert!(s.all_inboxes);
        assert!(!s.move_folder(-1), "nothing above it");
        assert!(s.all_inboxes);
        s.move_folder(1);
        assert!(!s.all_inboxes);
        // Both accounts closed: the row is still reachable, and Alt+Down has nowhere to go.
        let ids: Vec<AccountId> = s.accounts.iter().map(|t| t.account.id).collect();
        ids.iter().for_each(|id| s.toggle_account(*id));
        s.move_folder(1);
        assert!(!s.all_inboxes, "down from a hidden folder does not go up");
        s.move_folder(-1);
        assert!(s.all_inboxes, "up from a hidden folder");
        s.move_folder(1);
        assert!(s.all_inboxes);
        ids.iter().for_each(|id| s.toggle_account(*id));
        s.select_folder(inbox);

        // The open mail stays open when the folder from before is gone.
        s.select_folder(sent);
        s.select_all_inboxes();
        s.select_message(1);
        let open = s.selected().map(|m| m.id);
        store.remove_folder(sent).unwrap();
        s.reload();
        assert!(s.all_inboxes);
        assert_eq!(s.selected().map(|m| m.id), open);

        // Down to one account again: the row goes, the list is that account's Inbox,
        // also when another folder was open before.
        s.select_folder(other_sent);
        s.select_all_inboxes();
        store.delete_account(other).unwrap();
        s.reload();
        assert!(!s.all_inboxes);
        assert_eq!(s.selected_folder, Some(inbox));
        assert_eq!(s.messages.len(), 2);
    }

    /// The first account's Inbox goes away: All inboxes closes on the Inbox that is left.
    #[test]
    fn all_inboxes_closes_on_the_inbox_that_is_left() {
        let (store, _, inbox, _) = store_with_mail();
        let other = store.insert_account(&preset(Provider::Telenet, "you@telenet.be", "You")).unwrap();
        let other_inbox = store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let mut s = MailState::new(store.clone());
        s.select_all_inboxes();
        s.select_message(0);
        s.select_range_to(1);
        store.remove_folder(inbox).unwrap();
        // A flag change re-reads the folders only: that is enough to see the row is gone.
        let first = s.messages[0].id;
        s.apply_event(&Event::FlagsUpdated { message: first, flags: Flags::default() });
        assert!(!s.all_inboxes);
        assert_eq!(s.selected_folder, Some(other_inbox));
        assert_eq!(s.selection_len(), 0, "marks of the old list are gone");
    }

    /// Three accounts, one Inbox goes: a flag refresh takes its mail off All inboxes.
    #[test]
    fn all_inboxes_drops_the_mail_of_an_inbox_that_went() {
        let (store, _, _, _) = store_with_mail();
        let mut more = Vec::new();
        for email in ["b@telenet.be", "c@telenet.be"] {
            let acc = store.insert_account(&preset(Provider::Telenet, email, email)).unwrap();
            let inbox = store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
            store.upsert_messages(inbox, &[headers(1, 50)]).unwrap();
            more.push(inbox);
        }
        let mut s = MailState::new(store.clone());
        s.select_all_inboxes();
        assert_eq!(s.messages.len(), 4);
        store.remove_folder(more[1]).unwrap();
        let first = s.messages[0].id;
        s.apply_event(&Event::FlagsUpdated { message: first, flags: Flags::default() });
        assert!(s.all_inboxes);
        assert_eq!(s.messages.len(), 3, "C's mail went");
        assert!(s.messages.iter().all(|m| m.folder_id != more[1]));
        // A new Inbox shows up the same way.
        // A known account gets a second Inbox (accounts themselves come with a full reload).
        let e_inbox =
            store.upsert_folder(s.accounts[1].account.id, "Second", Some("/"), Some(FolderRole::Inbox)).unwrap();
        store.upsert_messages(e_inbox, &[headers(9, 70)]).unwrap();
        s.apply_event(&Event::FlagsUpdated { message: first, flags: Flags::default() });
        assert_eq!(s.messages[0].folder_id, e_inbox);
    }

    /// A notice for Inbox mail too far down in All inboxes: it opens in its own Inbox.
    #[test]
    fn a_notice_too_far_down_in_all_inboxes_opens_in_its_own_inbox() {
        let (store, _, inbox, _) = store_with_mail();
        let busy: Vec<MessageHeaders> =
            (100..100 + MESSAGE_PAGE * 12).map(|uid| headers(uid, 1_000_000 + uid as i64)).collect();
        store.upsert_messages(inbox, &busy).unwrap();
        let other = store.insert_account(&preset(Provider::Telenet, "you@telenet.be", "You")).unwrap();
        let quiet = store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let old: Vec<MessageHeaders> = (1..=MESSAGE_PAGE * 2).map(|uid| headers(uid, uid as i64 + 100)).collect();
        store.upsert_messages(quiet, &old).unwrap();
        let wanted = store.list_messages(quiet, 1, MESSAGE_PAGE + MESSAGE_PAGE / 2).unwrap().remove(0);
        let mut s = MailState::new(store);
        s.select_all_inboxes();
        assert!(s.show_message(quiet, wanted.id));
        assert!(!s.all_inboxes);
        assert_eq!(s.selected_folder, Some(quiet));
        assert_eq!(s.selected().map(|m| m.id), Some(wanted.id));
    }

    /// Alt+Up/Down from a folder in a closed account, without the All inboxes row.
    #[test]
    fn folder_keys_from_a_hidden_folder_with_one_account() {
        let (store, acc, _, sent) = store_with_mail();
        let mut s = MailState::new(store);
        s.select_folder(sent);
        s.toggle_account(acc);
        assert!(!s.move_folder(-1), "nothing on screen to go to");
        assert!(!s.move_folder(1));
        assert_eq!(s.selected_folder, Some(sent));
        s.toggle_account(acc);
        assert!(s.move_folder(-1));
        assert_ne!(s.selected_folder, Some(sent));
    }

    /// Search results keep the store's order (date, then row) when a row leaves the list.
    #[test]
    fn search_results_keep_their_order_when_a_row_leaves() {
        let (store, _, inbox, sent) = store_with_mail();
        // Same date in two folders; the higher uid gets the lower row id.
        store.upsert_messages(sent, &[headers(9, 50)]).unwrap();
        store.upsert_messages(inbox, &[headers(3, 50), headers(4, 60)]).unwrap();
        let mut s = MailState::new(store.clone());
        s.set_search("s");
        let wanted: Vec<MessageId> = store.search("s", 50).unwrap().iter().map(|m| m.id).collect();
        let shown: Vec<MessageId> = s.messages.iter().map(|m| m.id).collect();
        assert_eq!(shown, wanted);
        s.select_message(0);
        s.take_out(&[wanted[0]]);
        // What opening or closing a conversation does too.
        s.rearrange(None);
        let after: Vec<MessageId> = s.messages.iter().map(|m| m.id).collect();
        assert_eq!(after, wanted[1..]);
    }

    /// A notice for mail that a sync moved since: it opens where the mail is now.
    #[test]
    fn a_notice_follows_mail_that_moved() {
        let (store, _, inbox, sent) = store_with_mail();
        store.upsert_messages(sent, &[headers(7, 5)]).unwrap();
        let mut s = MailState::new(store.clone());
        let moved = store.list_messages(sent, 1, 0).unwrap().remove(0);
        assert!(s.show_message(inbox, moved.id), "the notice still names the Inbox");
        assert_eq!(s.selected_folder, Some(sent));
        assert_eq!(s.selected().map(|m| m.id), Some(moved.id));
        // Deleted elsewhere and now in Trash: not opened there, the status says why.
        let trash = store.upsert_folder(s.accounts[0].account.id, "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
        store.upsert_messages(trash, &[headers(8, 6)]).unwrap();
        s.reload();
        let binned = store.list_messages(trash, 1, 0).unwrap().remove(0);
        assert!(!s.show_message(inbox, binned.id));
        assert_eq!(s.selected_folder, Some(sent));
        assert_eq!(s.status, Status::Ok("That mail was moved or deleted".into()));
        // A move on the server: the row is deleted and the mail is new elsewhere. The notice's
        // folder opens, as before, and the status says why nothing is selected.
        assert!(!s.show_message(inbox, MessageId(99_999)));
        assert_eq!(s.selected_folder, Some(inbox));
        assert_eq!(s.status, Status::Ok("That mail was moved or deleted".into()));
    }

    /// Two accounts with the same sender name: All inboxes tells them apart by address.
    #[test]
    fn accounts_with_the_same_name_are_told_apart_by_address() {
        let (store, _, inbox, _) = store_with_mail();
        let other = store.insert_account(&preset(Provider::Telenet, "work@telenet.be", "Me")).unwrap();
        let work = store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let s = MailState::new(store);
        assert_eq!(s.account_name_of(inbox).as_deref(), Some("me@telenet.be"));
        assert_eq!(s.account_name_of(work).as_deref(), Some("work@telenet.be"));
    }

    fn store_with_many(count: u32) -> (Store, FolderId, FolderId) {
        let (store, _, inbox, sent) = store_with_mail();
        let many: Vec<MessageHeaders> = (1..=count).map(|uid| headers(uid, uid as i64)).collect();
        store.upsert_messages(inbox, &many).unwrap();
        (store, inbox, sent)
    }

    /// Review finding: only the newest 500 messages of a folder could be seen.
    #[test]
    fn the_list_grows_a_page_at_a_time_until_everything_is_shown() {
        let (store, _, _) = store_with_many(MESSAGE_PAGE * 2 + 200);
        let mut s = MailState::new(store);
        assert_eq!(s.messages.len(), MESSAGE_PAGE as usize);
        assert_eq!(s.footer(), ListFooter::MoreHere);

        assert!(s.show_more());
        assert_eq!(s.messages.len(), MESSAGE_PAGE as usize * 2);
        assert_eq!(s.footer(), ListFooter::MoreHere);

        assert!(s.show_more());
        assert_eq!(s.messages.len(), MESSAGE_PAGE as usize * 2 + 200);
        assert_eq!(s.footer(), ListFooter::None);
        assert!(!s.show_more());
        assert_eq!(s.messages.last().unwrap().uid, 1, "the oldest message is reachable");
    }

    #[test]
    fn walking_down_past_the_last_row_shows_the_next_page() {
        let (store, _, _) = store_with_many(MESSAGE_PAGE + 10);
        let mut s = MailState::new(store);
        s.select_last();
        assert_eq!(s.selected_message, Some(MESSAGE_PAGE as usize - 1));
        assert_eq!(s.move_selection(1), Some(MESSAGE_PAGE as usize));
        assert_eq!(s.messages.len(), MESSAGE_PAGE as usize + 10);
    }

    #[test]
    fn a_grown_list_survives_a_sync_and_shrinks_again_in_another_folder() {
        let (store, inbox, sent) = store_with_many(MESSAGE_PAGE + 10);
        let mut s = MailState::new(store);
        s.show_more();
        s.apply_event(&Event::FoldersRefreshed { account: s.accounts[0].account.id });
        assert_eq!(s.messages.len(), MESSAGE_PAGE as usize + 10);
        s.select_folder(sent);
        s.select_folder(inbox);
        assert_eq!(s.messages.len(), MESSAGE_PAGE as usize);
    }

    #[test]
    fn older_mail_on_the_server_is_offered_and_asked_for_once() {
        let (store, _, inbox, sent) = store_with_mail();
        store.set_older_on_server(inbox, 40).unwrap();
        let mut s = MailState::new(store.clone());
        assert_eq!(s.footer(), ListFooter::OlderOnServer(40));

        assert_eq!(s.load_older(), vec![Command::LoadOlder(inbox)]);
        assert_eq!(s.footer(), ListFooter::LoadingOlder);
        assert!(s.load_older().is_empty(), "no second request while one runs");
        s.select_folder(sent);
        assert_eq!(s.footer(), ListFooter::None, "the other folder is not loading");
        s.select_folder(inbox);
        assert_eq!(s.footer(), ListFooter::LoadingOlder);

        // The engine stored 2 older messages; 38 are left.
        store.upsert_messages(inbox, &[headers(8, 1), headers(9, 2)]).unwrap();
        store.set_older_on_server(inbox, 38).unwrap();
        s.apply_event(&Event::OlderLoaded { folder: inbox, loaded: 2, remaining: 38 });
        assert_eq!(s.messages.len(), 4);
        assert_eq!(s.footer(), ListFooter::OlderOnServer(38));
        assert_eq!(s.status, Status::Ok("Loaded 2 older messages".into()));
    }

    #[test]
    fn older_mail_shows_up_even_when_the_list_was_full() {
        let (store, inbox, _) = store_with_many(MESSAGE_PAGE);
        store.set_older_on_server(inbox, 5).unwrap();
        let mut s = MailState::new(store.clone());
        assert_eq!(s.footer(), ListFooter::OlderOnServer(5));
        s.load_older();
        let older: Vec<MessageHeaders> = (1..=5).map(|i| headers(MESSAGE_PAGE + i, -(i as i64))).collect();
        store.upsert_messages(inbox, &older).unwrap();
        store.set_older_on_server(inbox, 0).unwrap();
        s.apply_event(&Event::OlderLoaded { folder: inbox, loaded: 5, remaining: 0 });
        assert_eq!(s.messages.len(), MESSAGE_PAGE as usize + 5);
        assert_eq!(s.footer(), ListFooter::None);
    }

    #[test]
    fn a_failed_older_request_can_be_tried_again() {
        let (store, _, inbox, _) = store_with_mail();
        store.set_older_on_server(inbox, 3).unwrap();
        let mut s = MailState::new(store);
        s.load_older();
        s.apply_event(&Event::OlderFailed { folder: inbox, error: "offline".into() });
        assert_eq!(s.status, Status::Error("Could not load older mail: offline".into()));
        assert_eq!(s.footer(), ListFooter::OlderOnServer(3));
        assert_eq!(s.load_older(), vec![Command::LoadOlder(inbox)]);
    }

    #[test]
    fn search_results_do_not_offer_older_mail_of_the_folder() {
        let (store, _, inbox, _) = store_with_mail();
        store.set_older_on_server(inbox, 3).unwrap();
        let mut s = MailState::new(store);
        s.set_search("s1");
        assert_eq!(s.messages.len(), 1);
        assert_eq!(s.footer(), ListFooter::None);
        assert!(s.load_older().is_empty());
        s.set_search("");
        assert_eq!(s.footer(), ListFooter::OlderOnServer(3));
    }

    // ---- Selecting several messages ----

    fn five() -> (MailState, Store, FolderId, FolderId) {
        let (store, acc, inbox, sent) = store_with_mail();
        store.upsert_folder(acc, "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
        store.upsert_messages(inbox, &[headers(3, 30), headers(4, 40), headers(5, 50)]).unwrap();
        (MailState::new(store.clone()), store, inbox, sent)
    }

    fn ids(s: &MailState, rows: &[usize]) -> Vec<MessageId> {
        rows.iter().map(|i| s.messages[*i].id).collect()
    }

    /// Review finding: only one message could be selected at a time.
    #[test]
    fn ctrl_click_adds_and_removes_rows() {
        let (mut s, ..) = five();
        s.select_message(1);
        s.toggle_marked(3);
        s.toggle_marked(0);
        assert_eq!(s.selection(), ids(&s, &[0, 1, 3]), "in list order");
        assert_eq!(s.selection_len(), 3);
        assert!(s.is_selected(0) && s.is_selected(1) && s.is_selected(3) && !s.is_selected(2));

        s.toggle_marked(0);
        assert_eq!(s.selection(), ids(&s, &[1, 3]));
        assert!(s.selected_message.is_some_and(|i| i == 1 || i == 3), "the cursor stays on a selected row");
        s.toggle_marked(3);
        assert_eq!(s.selection(), ids(&s, &[1]), "one left: back to a normal selection");
        assert_eq!(s.selected_message, Some(1));
        s.toggle_marked(1);
        assert!(s.selection().is_empty());
    }

    #[test]
    fn shift_click_and_shift_arrows_select_a_range() {
        let (mut s, ..) = five();
        s.select_message(1);
        s.select_range_to(3);
        assert_eq!(s.selection(), ids(&s, &[1, 2, 3]));
        s.select_range_to(0);
        assert_eq!(s.selection(), ids(&s, &[0, 1]), "the range always starts at the first clicked row");
        assert_eq!(s.extend_selection(1), Some(1));
        assert_eq!(s.selection(), ids(&s, &[1]));
        assert_eq!(s.extend_selection(1), Some(2));
        assert_eq!(s.extend_selection(1), Some(3));
        assert_eq!(s.selection(), ids(&s, &[1, 2, 3]));
        assert_eq!(s.extend_selection(10), Some(4), "stops at the last row");
        assert_eq!(s.selection_len(), 4);
    }

    #[test]
    fn select_all_and_what_ends_a_multi_selection() {
        let (mut s, _, inbox, sent) = five();
        s.select_all();
        assert_eq!(s.selection_len(), 5);
        s.select_message(2);
        assert_eq!(s.selection(), ids(&s, &[2]), "a plain click selects only that row");
        s.select_all();
        s.move_selection(1);
        assert_eq!(s.selection_len(), 1, "an arrow key too");
        s.select_all();
        assert!(s.clear_marks());
        assert_eq!(s.selection_len(), 1);
        s.select_all();
        s.select_folder(sent);
        s.select_folder(inbox);
        assert_eq!(s.selection_len(), 0, "another folder starts clean");
    }

    #[test]
    fn several_selected_messages_show_no_single_message() {
        let (mut s, ..) = five();
        s.select_message(0);
        assert_eq!(s.open_selected().len(), 1);
        s.toggle_marked(1);
        assert!(s.open_selected().is_empty());
        assert_eq!(s.body, BodyView::Nothing);
        assert_eq!(s.read_later, None, "nothing gets marked read by selecting it");
    }

    #[test]
    fn delete_removes_every_selected_message_with_one_command() {
        let (mut s, ..) = five();
        s.select_message(1);
        s.select_range_to(3);
        let chosen = s.selection();
        let after = s.messages[4].id;
        assert_eq!(s.delete_selected(), vec![Command::Delete(chosen)]);
        assert_eq!(s.messages.len(), 2);
        assert_eq!(s.selected().unwrap().id, after, "the row that moved into the gap is selected");
        assert_eq!(s.selection_len(), 1);
    }

    #[test]
    fn deleting_several_for_good_asks_first_and_says_how_many() {
        let (mut s, store, ..) = five();
        let trash = s.accounts[0].folders.iter().find(|f| f.role == Some(FolderRole::Trash)).unwrap().id;
        store.upsert_messages(trash, &[headers(1, 1), headers(2, 2), headers(3, 3)]).unwrap();
        s.select_folder(trash);
        s.select_all();
        assert!(s.delete_selected().is_empty());
        assert!(matches!(&s.status, Status::Error(m) if m.contains("3 messages for good")), "{:?}", s.status);
        assert_eq!(s.messages.len(), 3);
        // Changing the selection in between asks again.
        s.select_message(0);
        s.toggle_marked(1);
        assert!(s.delete_selected().is_empty());
        assert_eq!(s.delete_selected().len(), 1);
        assert_eq!(s.messages.len(), 1);
    }

    #[test]
    fn deleting_search_results_of_two_accounts_sends_one_command_each() {
        let (mut s, store, ..) = five();
        let other = store.insert_account(&preset(Provider::Custom, "two@example.com", "Two")).unwrap();
        let inbox2 = store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        store.upsert_folder(other, "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
        store.upsert_messages(inbox2, &[headers(7, 70)]).unwrap();
        s.reload();
        s.set_search("s");
        assert_eq!(s.messages.len(), 6);
        s.select_all();
        let cmds = s.delete_selected();
        assert_eq!(cmds.len(), 2);
        let sizes: Vec<usize> = cmds.iter().map(|c| if let Command::Delete(v) = c { v.len() } else { 0 }).collect();
        assert_eq!(sizes.iter().sum::<usize>(), 6);
        assert!(sizes.contains(&1) && sizes.contains(&5));
    }

    #[test]
    fn mark_read_and_flag_work_on_the_whole_selection() {
        let (mut s, ..) = five();
        s.select_message(0);
        s.toggle_read();
        assert_eq!(s.total_unread(), 4);
        s.select_range_to(2);
        let chosen = s.selection();
        // One of the three is read already: the rest follows.
        assert_eq!(
            s.toggle_read(),
            vec![Command::SetFlagsMany {
                messages: chosen.clone(),
                change: FlagChange { seen: Some(true), flagged: None, answered: None }
            }]
        );
        assert_eq!(s.total_unread(), 2);
        assert!(s.selection_all(|m| m.flags.seen));
        // All read now: the same key marks them unread.
        let cmds = s.toggle_read();
        assert!(matches!(&cmds[0], Command::SetFlagsMany { change, .. } if change.seen == Some(false)));
        assert_eq!(s.total_unread(), 5);

        assert_eq!(
            s.toggle_flag(),
            vec![Command::SetFlagsMany {
                messages: chosen,
                change: FlagChange { seen: None, flagged: Some(true), answered: None }
            }]
        );
        assert!(s.messages[..3].iter().all(|m| m.flags.flagged) && !s.messages[3].flags.flagged);
        assert_eq!(s.selection_len(), 3, "the selection stays for the next action");
    }

    #[test]
    fn move_takes_the_whole_selection_and_a_drag_takes_it_too() {
        let (mut s, _, _, sent) = five();
        s.select_message(0);
        s.toggle_marked(2);
        let chosen = s.selection();
        assert_eq!(s.drag_ids(2), chosen, "dragging a selected row drags the selection");
        assert_eq!(s.drag_ids(4), ids(&s, &[4]), "dragging another row drags only that row");
        assert_eq!(s.move_selected(sent), vec![Command::Move { messages: chosen, to: sent }]);
        assert_eq!(s.messages.len(), 3);
        assert_eq!(s.selection_len(), 1);
    }

    #[test]
    fn the_selection_survives_a_sync_and_forgets_messages_that_left() {
        let (mut s, store, inbox, _) = five();
        s.select_message(0);
        s.select_range_to(2);
        let chosen = s.selection();
        store.upsert_messages(inbox, &[headers(9, 90)]).unwrap();
        s.reload();
        assert_eq!(s.selection(), chosen, "new mail on top does not change what is selected");
        store.delete_uids(inbox, &[5, 4]).unwrap();
        s.reload();
        assert_eq!(s.selection(), vec![chosen[2]]);
        assert_eq!(s.selection_len(), 1);
    }

    #[test]
    fn the_open_message_stays_open_when_a_row_above_it_leaves() {
        let (mut s, _, _, sent) = five();
        s.select_message(2);
        let open = s.messages[2].id;
        let above = s.messages[0].id;
        s.move_messages(&[above], sent);
        assert_eq!(s.selected().unwrap().id, open);
    }

    #[test]
    fn a_finished_bulk_change_reloads_and_reports() {
        let (mut s, store, inbox, _) = five();
        s.select_all();
        s.toggle_read();
        assert_eq!(s.total_unread(), 0);
        // The server refused: the store still says unread.
        s.apply_event(&Event::FlagsChanged { changed: 0, error: Some("offline".into()) });
        assert_eq!(s.total_unread(), 5);
        assert!(matches!(&s.status, Status::Error(m) if m.contains("offline")));
        store.update_flags(inbox, &[(1, Flags { seen: true, ..Default::default() })]).unwrap();
        s.apply_event(&Event::FlagsChanged { changed: 1, error: None });
        assert_eq!(s.total_unread(), 4);
        assert_eq!(s.status, Status::Ok("Changed 1 message".into()));
    }

    #[test]
    fn mark_all_read_covers_the_whole_folder_and_not_search_results() {
        let (mut s, _, inbox, _) = five();
        assert!(s.can_mark_all_read());
        s.set_search("s1");
        assert!(!s.can_mark_all_read());
        assert!(s.mark_all_read().is_empty(), "search results are not a folder");
        s.set_search("");
        assert_eq!(s.mark_all_read(), vec![Command::MarkFolderRead(inbox)]);
        assert_eq!(s.total_unread(), 0);
        assert!(s.messages.iter().all(|m| m.flags.seen));
        assert!(!s.can_mark_all_read());
        assert!(s.mark_all_read().is_empty());
    }

    #[test]
    fn emptying_trash_asks_first_and_is_only_for_trash_and_junk() {
        let (mut s, store, ..) = five();
        assert!(!s.can_empty_folder(), "not for the Inbox");
        assert!(s.empty_folder().is_empty());
        let trash = s.accounts[0].folders.iter().find(|f| f.role == Some(FolderRole::Trash)).unwrap().id;
        s.select_folder(trash);
        assert!(!s.can_empty_folder(), "nothing in it");
        store.upsert_messages(trash, &[headers(1, 1), headers(2, 2)]).unwrap();
        s.reload();
        assert!(s.can_empty_folder());

        assert!(s.empty_folder().is_empty(), "the first click only asks");
        assert!(matches!(&s.status, Status::Error(m) if m.contains("everything in Trash for good")));
        assert_eq!(s.messages.len(), 2);
        assert_eq!(s.empty_folder(), vec![Command::EmptyFolder(trash)]);
        assert!(s.messages.is_empty());
        assert!(!s.can_empty_folder());

        store.delete_uids(trash, &[1, 2]).unwrap();
        s.apply_event(&Event::FolderEmptied { account: s.accounts[0].account.id, count: 2 });
        assert_eq!(s.status, Status::Ok("Deleted 2 messages for good".into()));
    }

    #[test]
    fn leaving_the_folder_cancels_the_empty_question() {
        let (mut s, store, inbox, _) = five();
        let trash = s.accounts[0].folders.iter().find(|f| f.role == Some(FolderRole::Trash)).unwrap().id;
        store.upsert_messages(trash, &[headers(1, 1)]).unwrap();
        s.reload();
        s.select_folder(trash);
        s.empty_folder();
        s.select_folder(inbox);
        s.select_folder(trash);
        assert!(s.empty_folder().is_empty(), "it asks again");
        assert_eq!(s.messages.len(), 1);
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
    fn new_mail_shows_in_the_list_and_the_status_line_and_can_be_opened_by_id() {
        let (store, acc, inbox, sent) = store_with_mail();
        let mut s = MailState::new(store.clone());
        s.select_folder(sent);
        let added = store.upsert_messages(inbox, &[headers(3, 30)]).unwrap();
        let mail =
            rustle_domain::NewMail { message: added[0].1, folder: inbox, from: "Anna".into(), subject: "Hi".into() };
        s.apply_event(&Event::NewMail { account: acc, mail: vec![mail.clone()] });
        assert_eq!(s.status, Status::Ok("New mail from Anna".into()));
        s.apply_event(&Event::NewMail { account: acc, mail: vec![mail.clone(), mail.clone()] });
        assert_eq!(s.status, Status::Ok("2 new messages".into()));

        assert!(s.show_message(inbox, mail.message));
        assert_eq!(s.selected_folder, Some(inbox));
        assert_eq!(s.selected().map(|m| m.id), Some(mail.message));
        assert!(!s.show_message(inbox, MessageId(9999)), "a message that is gone is not found");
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

    /// Jeroen, Dec 2026: "We should also be able to pop out mails separately by double clicking on them."
    #[test]
    fn the_state_of_a_one_mail_window_holds_only_that_mail_until_it_is_gone() {
        let (store, acc, inbox, _sent) = store_with_mail();
        let wanted = store.list_messages(inbox, 10, 0).unwrap().last().unwrap().clone();
        let mut s = MailState::single(store.clone(), wanted.id);
        assert_eq!(s.messages.len(), 1);
        assert_eq!(s.selected().map(|m| m.id), Some(wanted.id));
        assert_eq!(s.selected_folder, Some(inbox));
        assert!(!s.single_is_gone());
        assert!(!MailState::new(store.clone()).single_is_gone(), "the main window is never 'gone'");

        // A sync, new mail and a click on another folder elsewhere change nothing here.
        store.upsert_messages(inbox, &[headers(50, 5_000)]).unwrap();
        s.apply_event(&Event::SyncFinished {
            account: acc,
            report: SyncReport { new_messages: 1, ..Default::default() },
        });
        assert_eq!(s.messages.iter().map(|m| m.id).collect::<Vec<_>>(), vec![wanted.id]);
        assert_eq!(s.selected().map(|m| m.id), Some(wanted.id));

        // A flag set here is on screen before the engine has saved it. Looking whether the
        // mail is still there must not put the old flag back.
        s.toggle_flag();
        s.look_for_single_again();
        assert!(s.selected().unwrap().flags.flagged);

        // The main window has the same mail on its list. Deleted in the one-mail window:
        // the main window drops the row and goes to the next mail, as after its own delete.
        let mut main = MailState::new(store.clone());
        main.select_folder(inbox);
        let at = main.messages.iter().position(|m| m.id == wanted.id).unwrap();
        main.select_message(at);
        let rows = main.messages.len();
        assert!(!main.removed_elsewhere(&[MessageId(9_999)]), "not on the list: nothing to do");
        assert_eq!(main.messages.len(), rows);
        assert!(main.removed_elsewhere(&[wanted.id]));
        assert_eq!(main.messages.len(), rows - 1);
        assert!(main.selected().is_some_and(|m| m.id != wanted.id));

        // Deleted (here, in the main window or on the phone): nothing is left to show.
        store.delete_uids(inbox, &[wanted.uid]).unwrap();
        s.look_for_single_again();
        assert!(s.messages.is_empty() && s.selected().is_none());
        assert!(s.single_is_gone());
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

    #[test]
    fn opening_uncached_unread_message_fetches_and_marks_read() {
        let (store, ..) = store_with_mail();
        let mut s = MailState::new(store);
        s.select_message(0);
        let id = s.selected().unwrap().id;
        let cmds = s.open_selected();
        assert_eq!(cmds, vec![Command::FetchBody(id)]);
        assert_eq!(s.body, BodyView::Loading(id));
        assert_eq!(s.read_later, Some(id), "read after a moment, not right away");
        assert!(!s.selected().unwrap().flags.seen);
        let cmds = s.mark_read_if_still_open(id);
        assert!(matches!(cmds[..], [Command::SetFlags { change: FlagChange { seen: Some(true), .. }, .. }]));
        assert!(s.selected().unwrap().flags.seen);
        assert_eq!(s.total_unread(), 1, "unread count drops right away");
        // Opening it again does not fetch or mark again.
        assert!(s.open_selected().is_empty());
        assert!(s.mark_read_if_still_open(id).is_empty());
    }

    /// Test report: arrowing through the list marked every message read.
    #[test]
    fn message_left_quickly_stays_unread() {
        let (store, ..) = store_with_mail();
        let mut s = MailState::new(store);
        s.select_message(0);
        s.open_selected();
        let first = s.read_later.unwrap();
        s.select_message(1);
        s.open_selected();
        assert!(s.mark_read_if_still_open(first).is_empty(), "already moved on");
        assert!(!s.messages[0].flags.seen);
    }

    #[test]
    fn cached_body_shows_without_fetching() {
        let (store, ..) = store_with_mail();
        let mut s = MailState::new(store.clone());
        s.select_message(0);
        let id = s.selected().unwrap().id;
        store.save_body(id, b"Subject: s2\r\n\r\nHello there\r\n").unwrap();
        let cmds = s.open_selected();
        assert!(!cmds.contains(&Command::FetchBody(id)));
        match &s.body {
            BodyView::Ready(i, b) => assert!(*i == id && b.text.contains("Hello there")),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn body_events_only_apply_to_the_message_on_screen() {
        let (store, ..) = store_with_mail();
        let mut s = MailState::new(store.clone());
        s.select_message(0);
        let first = s.selected().unwrap().id;
        s.open_selected();
        s.select_message(1);
        let second = s.selected().unwrap().id;
        s.open_selected();
        store.save_body(first, b"Subject: a\r\n\r\nfirst\r\n").unwrap();
        s.apply_event(&Event::BodyReady { message: first });
        assert_eq!(s.body, BodyView::Loading(second), "late answer for the old message is ignored");
        s.apply_event(&Event::BodyFailed { message: second, error: "offline".into() });
        assert_eq!(s.body, BodyView::Failed(second, "offline".into()));
        assert_eq!(s.retry_body(), vec![Command::FetchBody(second)]);
        assert_eq!(s.body, BodyView::Loading(second));
    }

    #[test]
    fn toggles_flip_flags_and_counts() {
        let (store, ..) = store_with_mail();
        let mut s = MailState::new(store);
        s.select_message(0);
        s.toggle_read();
        assert!(s.selected().unwrap().flags.seen);
        assert_eq!(s.total_unread(), 1);
        let cmds = s.toggle_read();
        assert!(matches!(cmds[0], Command::SetFlags { change: FlagChange { seen: Some(false), .. }, .. }));
        assert_eq!(s.total_unread(), 2);
        s.toggle_flag();
        assert!(s.selected().unwrap().flags.flagged);
    }

    #[test]
    fn flags_updated_event_corrects_local_view() {
        let (store, ..) = store_with_mail();
        let mut s = MailState::new(store);
        s.select_message(0);
        let id = s.selected().unwrap().id;
        s.toggle_read();
        // The server refused: the engine reports the real flags back.
        s.apply_event(&Event::FlagsUpdated { message: id, flags: Flags::default() });
        assert!(!s.selected().unwrap().flags.seen);
        assert_eq!(s.total_unread(), 2);
    }

    #[test]
    fn delete_takes_the_message_out_and_selects_the_next() {
        let (store, _, inbox, _) = store_with_mail();
        store.upsert_messages(inbox, &[headers(3, 30)]).unwrap();
        store.upsert_folder(s_account(&store), "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
        let mut s = MailState::new(store);
        s.select_message(0);
        let first = s.messages[0].id;
        let next = s.messages[1].id;
        assert_eq!(s.delete_selected(), vec![Command::Delete(vec![first])]);
        assert_eq!(s.messages.len(), 2);
        assert_eq!(s.selected().unwrap().id, next);
        s.select_last();
        s.delete_selected();
        assert_eq!(s.selected_message, Some(0), "last row deleted: selection moves up");
        s.delete_selected();
        assert_eq!(s.selected_message, None);
        assert!(s.delete_selected().is_empty());
    }

    fn s_account(store: &Store) -> AccountId {
        store.list_accounts().unwrap()[0].id
    }

    /// Test report: deleting in Trash removed mail for good without asking.
    #[test]
    fn delete_in_trash_or_without_trash_asks_first() {
        let (store, acc, inbox, _) = store_with_mail();
        let trash = store.upsert_folder(acc, "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
        store.upsert_messages(trash, &[headers(5, 50)]).unwrap();
        let mut s = MailState::new(store);
        s.select_message(0);
        assert_eq!(s.delete_selected().len(), 1, "Inbox with a Trash: no question");
        s.select_folder(trash);
        s.select_message(0);
        let id = s.messages[0].id;
        assert!(s.delete_selected().is_empty(), "first press only asks");
        assert!(matches!(&s.status, Status::Error(m) if m.contains("for good")));
        assert_eq!(s.messages.len(), 1);
        assert_eq!(s.delete_selected(), vec![Command::Delete(vec![id])]);
        assert!(s.messages.is_empty());
        let _ = inbox;
    }

    #[test]
    fn container_folders_cannot_be_opened_or_moved_into() {
        let (store, acc, inbox, sent) = store_with_mail();
        let gmail = store.upsert_folder(acc, "[Gmail]", Some("/"), None).unwrap();
        store.set_folder_selectable(acc, "[Gmail]", false).unwrap();
        let mut s = MailState::new(store);
        s.select_folder(gmail);
        assert_eq!(s.selected_folder, Some(inbox));
        s.select_message(0);
        let targets: Vec<_> = s.move_targets().iter().map(|f| f.id).collect();
        assert_eq!(targets, vec![sent]);
        s.move_folder(1);
        s.move_folder(1);
        assert_ne!(s.selected_folder, Some(gmail), "arrow keys skip it");
    }

    #[test]
    fn deleting_the_open_message_clears_the_reading_pane() {
        let (store, acc, _, _) = store_with_mail();
        store.upsert_folder(acc, "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
        let mut s = MailState::new(store);
        s.select_message(0);
        s.open_selected();
        assert_ne!(s.body, BodyView::Nothing);
        s.delete_selected();
        assert_eq!(s.body, BodyView::Nothing);
    }

    #[test]
    fn move_targets_are_the_other_folders_of_the_account() {
        let (store, _, inbox, sent) = store_with_mail();
        let other = store.insert_account(&preset(Provider::Telenet, "you@telenet.be", "You")).unwrap();
        store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let mut s = MailState::new(store);
        s.select_folder(inbox);
        let targets: Vec<_> = s.move_targets().iter().map(|f| f.id).collect();
        assert_eq!(targets, vec![sent]);
        let elsewhere = s.accounts[1].folders[0].id;
        s.select_message(0);
        assert!(s.move_selected(elsewhere).is_empty());
        assert!(matches!(s.status, Status::Error(_)));
        assert_eq!(s.messages.len(), 2);
    }

    #[test]
    fn move_sends_command_but_not_into_the_same_folder() {
        let (store, _, inbox, sent) = store_with_mail();
        let mut s = MailState::new(store);
        s.select_message(1);
        assert!(s.move_selected(inbox).is_empty());
        let id = s.messages[1].id;
        assert_eq!(s.move_selected(sent), vec![Command::Move { messages: vec![id], to: sent }]);
        assert_eq!(s.messages.len(), 1);
        assert_eq!(s.selected_message, Some(0));
    }

    #[test]
    fn dragging_an_unselected_row_keeps_the_selection() {
        let (store, _, inbox, sent) = store_with_mail();
        store.upsert_messages(inbox, &[headers(3, 30)]).unwrap();
        let mut s = MailState::new(store);
        s.select_message(2);
        let kept = s.messages[2].id;
        let dragged = s.messages[0].id;
        s.move_messages(&[dragged], sent);
        assert_eq!(s.selected().unwrap().id, kept);
    }

    #[test]
    fn relocate_events_set_status_and_failure_restores_list() {
        let (store, acc, _, _) = store_with_mail();
        let mut s = MailState::new(store);
        s.select_message(0);
        s.delete_selected();
        s.apply_event(&Event::Relocated { account: acc, count: 1 });
        assert_eq!(s.status, Status::Ok("Moved 1 message".into()));
        // The engine never removed it locally in this test, so a failure brings it back.
        s.apply_event(&Event::RelocateFailed { error: "offline".into() });
        assert!(matches!(&s.status, Status::Error(e) if e.contains("offline")));
        assert_eq!(s.messages.len(), 2);
    }

    #[test]
    fn search_shows_matches_from_all_folders_and_clears_back() {
        let (store, _, inbox, sent) = store_with_mail();
        store.upsert_messages(sent, &[MessageHeaders { subject: "s1 reply".into(), ..headers(9, 5) }]).unwrap();
        let mut s = MailState::new(store);
        s.select_message(0);
        s.set_search("s1");
        assert_eq!(s.search.as_deref(), Some("s1"));
        let folders: Vec<_> = s.messages.iter().map(|m| m.folder_id).collect();
        assert_eq!(folders, vec![inbox, sent]);
        assert_eq!(s.selected_message, None, "entering search clears the selection");
        s.select_message(1);
        s.set_search("s1 ");
        assert_eq!(s.selected_message, Some(1), "same query keeps the selection");
        s.set_search("");
        assert_eq!(s.search, None);
        assert_eq!(s.messages.len(), 2);
        assert_eq!(s.selected_folder, Some(inbox));
    }

    #[test]
    fn picking_a_folder_ends_the_search() {
        let (store, _, inbox, _) = store_with_mail();
        let mut s = MailState::new(store);
        s.set_search("nothing-matches-this");
        assert!(s.messages.is_empty());
        s.select_folder(inbox);
        assert_eq!(s.search, None);
        assert_eq!(s.messages.len(), 2);
    }

    #[test]
    fn search_results_refresh_after_sync_and_can_be_moved() {
        let (store, acc, inbox, sent) = store_with_mail();
        let mut s = MailState::new(store.clone());
        s.set_search("s2");
        assert_eq!(s.messages.len(), 1);
        store.upsert_messages(inbox, &[MessageHeaders { subject: "s2 again".into(), ..headers(3, 30) }]).unwrap();
        s.apply_event(&Event::SyncFinished { account: acc, report: SyncReport::default() });
        assert_eq!(s.messages.len(), 2, "results follow new mail");
        s.select_message(0);
        assert_eq!(s.move_targets().iter().map(|f| f.id).collect::<Vec<_>>(), vec![sent]);
        let id = s.messages[0].id;
        assert_eq!(s.move_selected(sent), vec![Command::Move { messages: vec![id], to: sent }]);
    }

    const WITH_PICTURES: &[u8] = b"Subject: News\r\nMIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=\"R\"\r\n\r\n\
--R\r\nContent-Type: text/html\r\n\r\n<p>Hello</p><img src=\"cid:logo@x\" alt=\"Logo\"><img src=\"https://img.x.be/banner.png\">\r\n\
--R\r\nContent-Type: image/png\r\nContent-ID: <logo@x>\r\nContent-Transfer-Encoding: base64\r\n\r\naGVsbG8=\r\n--R--\r\n";

    fn open_with_pictures(store: &Store, folder: FolderId) -> (MailState, MessageId) {
        let mut s = MailState::new(store.clone());
        s.select_folder(folder);
        s.select_message(0);
        let id = s.selected().unwrap().id;
        store.save_body(id, WITH_PICTURES).unwrap();
        (s, id)
    }

    #[test]
    fn pictures_sent_with_the_mail_show_and_web_ones_are_downloaded() {
        let (store, _, inbox, _) = store_with_mail();
        let (mut s, id) = open_with_pictures(&store, inbox);
        s.ask_before_web_pictures = false;
        let cmds = s.open_selected();
        assert!(cmds.contains(&Command::FetchImages { message: id, urls: vec!["https://img.x.be/banner.png".into()] }));
        assert_eq!(s.pictures["cid:logo@x"].data.as_slice(), b"hello");
        assert!(!s.pictures.contains_key("https://img.x.be/banner.png"));
        assert!(!s.pictures_blocked);

        store.save_web_image("https://img.x.be/banner.png", "image/png", b"png").unwrap();
        s.apply_event(&Event::ImagesReady { message: id });
        assert_eq!(s.pictures["https://img.x.be/banner.png"].mime, "image/png");
        assert!(s.take_pending().is_empty());
    }

    /// Review finding: showing a mail read it from disk twice and unpacked it again
    /// for every picture, and again whenever a web picture arrived.
    #[test]
    fn a_mail_is_read_and_unpacked_once_when_it_is_opened() {
        const WITH_PHOTO: &[u8] =
            b"Subject: Photo\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"M\"\r\n\r\n\
--M\r\nContent-Type: text/html\r\n\r\n<p>Look</p><img src=\"cid:logo@x\"><img src=\"https://img.x.be/banner.png\">\r\n\
--M\r\nContent-Type: image/png\r\nContent-ID: <logo@x>\r\nContent-Transfer-Encoding: base64\r\n\r\naGVsbG8=\r\n\
--M\r\nContent-Type: image/jpeg; name=\"photo.jpg\"\r\nContent-Disposition: attachment; filename=\"photo.jpg\"\r\n\
Content-Transfer-Encoding: base64\r\n\r\nanBlZw==\r\n--M--\r\n";
        let (store, _, inbox, _) = store_with_mail();
        store.upsert_messages(inbox, &[headers(3, 30)]).unwrap();
        let mut s = MailState::new(store.clone());
        s.ask_before_web_pictures = false;
        s.select_folder(inbox);
        s.select_message(0);
        let id = s.selected().unwrap().id;
        store.save_body(id, WITH_PHOTO).unwrap();
        s.open_selected();
        let preview = attachment_key(0);
        assert_eq!(s.pictures["cid:logo@x"].data.as_slice(), b"hello");
        assert_eq!(
            (s.pictures[&preview].mime.as_str(), s.pictures[&preview].data.as_slice()),
            ("image/jpeg", &b"jpeg"[..])
        );

        // The stored mail is not needed again: a web picture arriving, or the user
        // asking for pictures, works from what was unpacked on opening.
        store.save_body(id, b"Subject: Photo\r\n\r\nsomething else").unwrap();
        store.save_web_image("https://img.x.be/banner.png", "image/png", b"png").unwrap();
        s.apply_event(&Event::ImagesReady { message: id });
        s.show_blocked_pictures();
        assert_eq!(s.pictures.len(), 3);
        assert_eq!(s.pictures["cid:logo@x"].data.as_slice(), b"hello");
        assert_eq!(s.pictures[&preview].data.as_slice(), b"jpeg");

        // Another message: nothing of the first one is shown or kept.
        s.select_message(1);
        let other = s.selected().unwrap().id;
        store.save_body(other, b"Subject: Plain\r\n\r\nJust text").unwrap();
        s.open_selected();
        assert!(matches!(&s.body, BodyView::Ready(b, _) if *b == other));
        assert!(s.pictures.is_empty() && s.sent_pictures.is_empty());

        // And a message that still has to be downloaded keeps nothing either.
        s.select_message(0);
        s.open_selected();
        s.select_message(2);
        assert!(matches!(s.open_selected()[..], [Command::FetchBody(_)]));
        assert!(s.pictures.is_empty() && s.sent_pictures.is_empty());
    }

    #[test]
    fn downloaded_body_asks_for_pictures_through_pending() {
        let (store, _, inbox, _) = store_with_mail();
        let mut s = MailState::new(store.clone());
        s.ask_before_web_pictures = false;
        s.select_folder(inbox);
        s.select_message(0);
        let id = s.selected().unwrap().id;
        assert!(s.open_selected().contains(&Command::FetchBody(id)));
        store.save_body(id, WITH_PICTURES).unwrap();
        s.apply_event(&Event::BodyReady { message: id });
        assert_eq!(
            s.take_pending(),
            vec![Command::FetchImages { message: id, urls: vec!["https://img.x.be/banner.png".into()] }]
        );
        assert!(s.take_pending().is_empty(), "sent only once");
    }

    #[test]
    fn junk_mail_does_not_load_web_pictures_until_asked() {
        let (store, acc, _, _) = store_with_mail();
        let junk = store.upsert_folder(acc, "Junk", Some("/"), Some(FolderRole::Junk)).unwrap();
        store.upsert_messages(junk, &[headers(7, 70)]).unwrap();
        let (mut s, id) = open_with_pictures(&store, junk);
        let cmds = s.open_selected();
        assert!(!cmds.iter().any(|c| matches!(c, Command::FetchImages { .. })));
        assert!(s.pictures_blocked);
        assert!(s.pictures.contains_key("cid:logo@x"), "pictures inside the mail are safe to show");
        let cmds = s.show_blocked_pictures();
        assert_eq!(cmds, vec![Command::FetchImages { message: id, urls: vec!["https://img.x.be/banner.png".into()] }]);
        assert!(!s.pictures_blocked);
    }

    fn banner(id: MessageId) -> Vec<Command> {
        vec![Command::FetchImages { message: id, urls: vec!["https://img.x.be/banner.png".into()] }]
    }

    /// Loading a web picture tells the sender the mail was opened: nothing is fetched before a click.
    #[test]
    fn web_pictures_wait_for_a_click() {
        let (store, _, inbox, _) = store_with_mail();
        let (mut s, id) = open_with_pictures(&store, inbox);
        let cmds = s.open_selected();
        assert!(!cmds.iter().any(|c| matches!(c, Command::FetchImages { .. })), "nothing asked from the web");
        assert!(s.pictures_blocked);
        assert!(s.pictures.contains_key("cid:logo@x"), "pictures inside the mail are safe to show");
        assert_eq!(s.blocked_pictures_sender().as_deref(), Some("a@b.c"));

        assert_eq!(s.show_blocked_pictures(), banner(id));
        assert!(!s.pictures_blocked);
        assert_eq!(s.blocked_pictures_sender(), None);

        // A click counts for that message only: the other mail of this sender still asks.
        s.select_message(1);
        let other = s.selected().unwrap().id;
        store.save_body(other, WITH_PICTURES).unwrap();
        assert!(!s.open_selected().iter().any(|c| matches!(c, Command::FetchImages { .. })));
        assert!(s.pictures_blocked);
    }

    /// The original look: the page of a mail can show pictures the text view leaves
    /// out (here one that the mail's own styles show on a narrow screen only). They are
    /// loaded only while the page is on screen, and with the same "ask first" rule.
    #[test]
    fn the_pictures_of_the_page_load_only_for_the_original_look() {
        const RESPONSIVE: &[u8] = b"Subject: Offer\r\nMIME-Version: 1.0\r\nContent-Type: text/html\r\n\r\n\
<html><head><style>.phone{display:none}</style></head><body><p>Hello</p>\
<img src=\"https://img.x.be/banner.png\" width=\"600\">\
<div class=\"phone\"><img src=\"https://img.x.be/small.png\" width=\"300\"></div>\
<img src=\"https://track.x.be/open.gif\" width=\"1\" height=\"1\"></body></html>\r\n";
        let small = |id| Command::FetchImages { message: id, urls: vec!["https://img.x.be/small.png".into()] };
        let (store, _, inbox, _) = store_with_mail();
        store.upsert_messages(inbox, &[headers(3, 30)]).unwrap();
        let mut s = MailState::new(store.clone());
        s.select_folder(inbox);
        s.select_message(0);
        let id = s.selected().unwrap().id;
        assert_eq!(s.original_page(), None);
        store.save_body(id, RESPONSIVE).unwrap();
        assert!(s.open_selected().is_empty(), "nothing asked from the web before a click");
        let (of, page) = s.original_page().expect("an HTML mail has a page");
        assert!(of == id && page.contains("<p>Hello</p>"));
        assert_eq!(s.page_picture_names(), ["https://img.x.be/banner.png", "https://img.x.be/small.png"]);
        assert_eq!(s.show_blocked_pictures(), banner(id), "the text view asks for the picture it shows");
        store.save_web_image("https://img.x.be/banner.png", "image/png", b"png").unwrap();
        s.apply_event(&Event::ImagesReady { message: id });
        assert!(!s.pictures_blocked && s.pictures.len() == 1);

        // The page comes on screen: its other picture is asked for, the tracking pixel never.
        assert_eq!(s.set_page_pictures(true), vec![small(id)]);
        assert!(s.set_page_pictures(true).is_empty(), "asked once");
        store.save_web_image("https://img.x.be/small.png", "image/png", b"small").unwrap();
        s.apply_event(&Event::ImagesReady { message: id });
        assert_eq!(s.pictures["https://img.x.be/small.png"].data.as_slice(), b"small");
        assert!(s.set_page_pictures(false).is_empty());
        assert_eq!(s.pictures.len(), 1, "back in the clean view: only its own picture");

        // The next mail of this sender with the page on screen: all of it waits for a click.
        s.set_page_pictures(true);
        s.select_message(1);
        let other = s.selected().unwrap().id;
        store.save_body(other, String::from_utf8_lossy(RESPONSIVE).replace("x.be", "y.be").as_bytes()).unwrap();
        assert!(s.open_selected().is_empty());
        assert!(s.pictures_blocked && s.pictures.is_empty());
        assert_eq!(s.original_page().map(|(of, _)| of), Some(other));
        let asked = s.show_blocked_pictures();
        assert_eq!(
            asked,
            vec![Command::FetchImages {
                message: other,
                urls: vec!["https://img.y.be/banner.png".into(), "https://img.y.be/small.png".into()]
            }]
        );

        // A text mail has no page.
        s.select_message(2);
        let plain = s.selected().unwrap().id;
        store.save_body(plain, b"Subject: Plain\r\n\r\nJust text").unwrap();
        s.open_selected();
        assert!(s.original_page().is_none() && s.page_picture_names().is_empty());
    }

    #[test]
    fn downloaded_body_does_not_ask_for_web_pictures_either() {
        let (store, _, inbox, _) = store_with_mail();
        let mut s = MailState::new(store.clone());
        s.select_folder(inbox);
        s.select_message(0);
        let id = s.selected().unwrap().id;
        s.open_selected();
        store.save_body(id, WITH_PICTURES).unwrap();
        s.apply_event(&Event::BodyReady { message: id });
        assert!(s.take_pending().is_empty());
        assert!(s.pictures_blocked);
    }

    #[test]
    fn a_trusted_sender_shows_pictures_without_asking_from_then_on() {
        let (store, _, inbox, _) = store_with_mail();
        let (mut s, id) = open_with_pictures(&store, inbox);
        s.open_selected();
        assert_eq!(s.always_show_pictures_from_sender(), banner(id));
        assert!(!s.pictures_blocked);
        assert!(store.pictures_allowed_from("A@B.C").unwrap(), "upper or lower case is the same sender");

        // Next time, and for the sender's other mail, nothing is asked.
        let mut again = MailState::new(store.clone());
        again.select_folder(inbox);
        again.select_message(1);
        let other = again.selected().unwrap().id;
        store.save_body(other, WITH_PICTURES).unwrap();
        assert_eq!(again.open_selected(), banner(other));
        assert!(!again.pictures_blocked);

        // The list can be emptied again in Settings.
        assert_eq!(store.forget_picture_senders().unwrap(), 1);
        let mut later = MailState::new(store.clone());
        later.select_folder(inbox);
        later.select_message(1);
        assert!(later.open_selected().is_empty());
        assert!(later.pictures_blocked);
    }

    #[test]
    fn pictures_downloaded_before_show_again_without_a_click() {
        let (store, _, inbox, _) = store_with_mail();
        let (mut s, _) = open_with_pictures(&store, inbox);
        store.save_web_image("https://img.x.be/banner.png", "image/png", b"png").unwrap();
        assert!(s.open_selected().is_empty(), "nothing to fetch");
        assert!(!s.pictures_blocked);
        assert_eq!(s.pictures["https://img.x.be/banner.png"].mime, "image/png");
    }

    #[test]
    fn the_setting_always_show_loads_web_pictures_at_once_except_in_junk() {
        let (store, acc, inbox, _) = store_with_mail();
        let (mut s, id) = open_with_pictures(&store, inbox);
        s.open_selected();
        assert!(s.pictures_blocked);
        // Changing the setting while the mail is open loads its pictures.
        assert_eq!(s.set_ask_before_web_pictures(false), banner(id));
        assert!(!s.pictures_blocked);
        assert!(s.set_ask_before_web_pictures(false).is_empty(), "no change, nothing to do");

        // Junk stays careful, whatever the setting and whoever the sender.
        let junk = store.upsert_folder(acc, "Junk", Some("/"), Some(FolderRole::Junk)).unwrap();
        store.upsert_messages(junk, &[headers(7, 70)]).unwrap();
        store.allow_pictures_from("a@b.c").unwrap();
        let (mut j, junk_id) = open_with_pictures(&store, junk);
        j.ask_before_web_pictures = false;
        assert!(j.open_selected().is_empty());
        assert!(j.pictures_blocked);
        assert_eq!(j.blocked_pictures_sender(), None, "no 'always show' offer for junk");
        assert!(j.always_show_pictures_from_sender() == banner(junk_id), "a click still shows this one message");
    }

    const WITH_FILE: &[u8] = b"Subject: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
--b\r\nContent-Type: text/plain\r\n\r\nhi\r\n\
--b\r\nContent-Type: application/pdf; name=\"a.pdf\"\r\nContent-Disposition: attachment; filename=\"a.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n--b--\r\n";
    const MIXED_WITHOUT_FILE: &[u8] = b"Subject: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
--b\r\nContent-Type: text/plain\r\n\r\nhi\r\n--b\r\nContent-Type: text/plain\r\n\r\nfooter added by a mailing list\r\n--b--\r\n";

    /// The paperclip in the list is a guess from the headers. Opening the mail settles it.
    #[test]
    fn opening_a_message_corrects_its_paperclip() {
        let (store, _, inbox, _) = store_with_mail();
        store.upsert_messages(inbox, &[MessageHeaders { has_attachments: true, ..headers(3, 30) }]).unwrap();
        let mut s = MailState::new(store.clone());
        s.select_folder(inbox);
        let clips = |s: &MailState| s.messages.iter().map(|m| m.has_attachments).collect::<Vec<_>>();
        assert_eq!(clips(&s), [true, false, false], "newest first: uid 3 was guessed to have a file");

        // Wrong guess one way: a mailing-list footer made it look like a file.
        s.select_message(0);
        store.save_body(s.selected().unwrap().id, MIXED_WITHOUT_FILE).unwrap();
        s.open_selected();
        // Wrong guess the other way: the file only shows once the mail is downloaded.
        s.select_message(1);
        let id = s.selected().unwrap().id;
        s.open_selected();
        store.save_body(id, WITH_FILE).unwrap();
        s.apply_event(&Event::BodyReady { message: id });
        assert_eq!(clips(&s), [false, true, false]);

        // Stored, and a later sync with the same header guess does not undo it.
        store
            .upsert_messages(inbox, &[MessageHeaders { has_attachments: true, ..headers(3, 30) }, headers(2, 20)])
            .unwrap();
        let fresh = MailState::new(store.clone());
        assert_eq!(clips(&fresh), [false, true, false]);
    }

    fn with_folder(store: &Store, acc: AccountId, name: &str, role: FolderRole) -> FolderId {
        store.upsert_folder(acc, name, Some("/"), Some(role)).unwrap()
    }

    #[test]
    fn archive_moves_to_the_archive_folder_or_all_mail() {
        let (store, acc, inbox, _) = store_with_mail();
        let mut s = MailState::new(store.clone());
        s.select_message(0);
        assert_eq!(s.archive_target(), None, "this account has no folder to archive into");
        assert!(s.archive_selected().is_empty());

        let all = with_folder(&store, acc, "All Mail", FolderRole::All);
        s.reload();
        assert_eq!(s.archive_target(), Some(all));
        let archive = with_folder(&store, acc, "Archive", FolderRole::Archive);
        s.reload();
        assert_eq!(s.archive_target(), Some(archive), "a real Archive folder wins");

        // The whole selection goes in one command and leaves the list.
        s.select_all();
        let ids = s.selection();
        assert_eq!(s.archive_selected(), vec![Command::Move { messages: ids, to: archive }]);
        assert!(s.messages.is_empty());

        // Mail that is already archived has nowhere to go.
        store.upsert_messages(archive, &[headers(5, 50)]).unwrap();
        store.upsert_messages(all, &[headers(6, 60)]).unwrap();
        for folder in [archive, all] {
            s.select_folder(folder);
            s.select_message(0);
            assert_eq!(s.archive_target(), None);
        }
        s.select_folder(inbox);
        assert_eq!(s.archive_target(), None, "nothing selected");
    }

    #[test]
    fn spam_moves_to_junk_and_not_spam_moves_back_to_the_inbox() {
        let (store, acc, inbox, _) = store_with_mail();
        let mut s = MailState::new(store.clone());
        s.select_message(0);
        assert_eq!(s.spam_action(), None, "no Junk folder, no button");
        assert!(s.toggle_spam().is_empty());

        let junk = with_folder(&store, acc, "Junk", FolderRole::Junk);
        s.reload();
        s.select_message(0);
        let id = s.selected().unwrap().id;
        assert_eq!(s.spam_action(), Some(SpamAction::Spam(junk)));
        assert_eq!(s.toggle_spam(), vec![Command::Move { messages: vec![id], to: junk }]);
        assert_eq!(s.messages.len(), 1, "it left the list right away");

        store.upsert_messages(junk, &[headers(9, 90)]).unwrap();
        s.select_folder(junk);
        s.select_message(0);
        let id = s.selected().unwrap().id;
        assert_eq!(s.spam_action(), Some(SpamAction::NotSpam(inbox)));
        assert_eq!(s.toggle_spam(), vec![Command::Move { messages: vec![id], to: inbox }]);
    }

    #[test]
    fn folder_changes_show_in_the_sidebar_and_the_status_line() {
        use rustle_engine::FolderEdit;
        let (store, acc, inbox, _) = store_with_mail();
        let mut s = MailState::new(store.clone());
        let status = |s: &MailState| match &s.status {
            Status::Ok(text) | Status::Error(text) => text.clone(),
            other => format!("{other:?}"),
        };
        let paths = |s: &MailState| s.accounts[0].folders.iter().map(|f| f.path.clone()).collect::<Vec<_>>();

        let work = store.upsert_folder(acc, "Work", Some("/"), None).unwrap();
        s.apply_event(&Event::FolderEdited {
            account: acc,
            edit: FolderEdit::Created { folder: work, name: "Work".into() },
        });
        assert_eq!(paths(&s), ["INBOX", "Sent", "Work"]);
        assert_eq!(status(&s), "Folder \"Work\" created");

        store.rename_folder(acc, "Work", "Clients", "/").unwrap();
        s.apply_event(&Event::FolderEdited {
            account: acc,
            edit: FolderEdit::Renamed { folder: work, name: "Clients".into() },
        });
        assert_eq!(paths(&s), ["INBOX", "Sent", "Clients"]);
        assert_eq!(status(&s), "Folder renamed to \"Clients\"");

        // Deleting the folder that is open goes back to the Inbox.
        store.upsert_messages(work, &[headers(1, 10)]).unwrap();
        s.select_folder(work);
        s.select_message(0);
        s.open_selected();
        store.remove_folder(work).unwrap();
        let deleted = |messages, to_trash| Event::FolderEdited {
            account: acc,
            edit: FolderEdit::Deleted { name: "Clients".into(), messages, to_trash },
        };
        s.apply_event(&deleted(3, true));
        assert_eq!((s.selected_folder, s.selected_message), (Some(inbox), None));
        assert_eq!(s.messages.len(), 2, "the Inbox list");
        assert_eq!(status(&s), "Folder \"Clients\" deleted. Its 3 messages are in Trash.");
        s.apply_event(&deleted(1, true));
        assert_eq!(status(&s), "Folder \"Clients\" deleted. Its message is in Trash.");
        s.apply_event(&deleted(0, true));
        assert_eq!(status(&s), "Folder \"Clients\" deleted");
        s.apply_event(&deleted(2, false));
        assert_eq!(status(&s), "Folder \"Clients\" and its 2 messages deleted for good");

        s.apply_event(&Event::FolderEditFailed { error: "There is already a folder with that name.".into() });
        assert!(
            matches!(&s.status, Status::Error(e) if e == "Folder not changed: There is already a folder with that name.")
        );
    }

    #[test]
    fn search_results_found_elsewhere_are_shown_like_a_search_done_here() {
        let (store, _, inbox, _) = store_with_mail();
        let mut s = MailState::new(store.clone());
        s.select_message(0);
        s.toggle_marked(1);
        let found = store.search("s1", MESSAGE_PAGE + 1).unwrap();
        s.show_search(" s1 ", found.clone());
        assert_eq!(s.search.as_deref(), Some("s1"));
        assert_eq!(s.messages.len(), 1);
        assert_eq!((s.selected_message, s.selection_len()), (None, 0), "a new list: nothing selected");
        assert_eq!(s.footer(), ListFooter::None, "search results never offer older mail of a folder");

        // The same results again (a refresh) keep the selection.
        s.select_message(0);
        s.show_search("s1", found);
        assert_eq!(s.selected_message, Some(0));

        // A sync while searching reads the same query again.
        store.upsert_messages(inbox, &[MessageHeaders { subject: "s1 again".into(), ..headers(7, 70) }]).unwrap();
        s.reload();
        assert_eq!(s.messages.len(), 2);

        // An empty query goes back to the folder.
        s.show_search("  ", Vec::new());
        assert_eq!((s.search.clone(), s.messages.len()), (None, 3));
    }

    /// A mail for the conversation tests: its own Message-ID and the ids it answers.
    fn talk(uid: u32, date: i64, subject: &str, own: &str, answers: &[&str]) -> MessageHeaders {
        MessageHeaders {
            subject: subject.into(),
            message_id_header: Some(own.into()),
            references: answers.iter().map(|s| s.to_string()).collect(),
            ..headers(uid, date)
        }
    }

    /// Inbox, newest first: "Re: Plan" (50), "Re: Plan" (40), "Plan" (30), s2 (20), s1 (10).
    /// The three Plan mails are one conversation.
    fn store_with_conversation() -> (Store, FolderId, FolderId) {
        let (store, _, inbox, sent) = store_with_mail();
        store
            .upsert_messages(
                inbox,
                &[
                    talk(3, 30, "Plan", "<a@x>", &[]),
                    talk(4, 40, "Re: Plan", "<b@x>", &["<a@x>"]),
                    talk(5, 50, "Re: Plan", "<c@x>", &["<a@x>", "<b@x>"]),
                ],
            )
            .unwrap();
        (store, inbox, sent)
    }

    fn subjects(s: &MailState) -> Vec<(&str, i64)> {
        s.messages.iter().map(|m| (m.subject.as_str(), m.date)).collect()
    }

    /// Review: "Conversation view. Today: every mail is its own row."
    #[test]
    fn a_conversation_is_one_row_that_opens_and_closes() {
        let (store, _, _) = store_with_conversation();
        let mut s = MailState::new(store);
        assert_eq!(subjects(&s), [("Re: Plan", 50), ("s2", 20), ("s1", 10)]);
        assert_eq!(s.loaded_len(), 5);
        assert_eq!(s.thread_row(0), ThreadRow::Lead { count: 3, unread: 3, open: false, flagged: false, files: false });
        assert_eq!(s.thread_row(1), ThreadRow::Single);
        assert_eq!(s.thread_row(9), ThreadRow::Single);

        // Opened: every mail on its own row, right under the newest.
        s.select_message(1);
        assert!(s.set_thread_open(0, true));
        assert_eq!(subjects(&s), [("Re: Plan", 50), ("Re: Plan", 40), ("Plan", 30), ("s2", 20), ("s1", 10)]);
        assert_eq!(s.thread_row(0), ThreadRow::Lead { count: 3, unread: 1, open: true, flagged: false, files: false });
        assert_eq!(
            (s.thread_row(1), s.thread_row(2), s.thread_row(3)),
            (ThreadRow::Member, ThreadRow::Member, ThreadRow::Single)
        );
        assert_eq!(s.selected().unwrap().subject, "s2", "the selected mail stays selected");
        assert!(!s.set_thread_open(0, true), "already open");
        assert!(!s.set_thread_open(3, true), "a mail on its own has nothing to open");

        // Closed from one of its older mails: the selection goes to the row that is left.
        s.select_message(2);
        assert!(s.set_thread_open(2, false));
        assert_eq!(subjects(&s), [("Re: Plan", 50), ("s2", 20), ("s1", 10)]);
        assert_eq!(s.selected_message, Some(0));
        assert!(s.toggle_thread(0) && s.messages.len() == 5);
        assert!(s.toggle_thread(0) && s.messages.len() == 3);
        assert!(!s.toggle_thread(1));

        // Another folder and back: conversations start closed again.
        s.toggle_thread(0);
        let (inbox, sent) =
            (s.selected_folder.unwrap(), s.accounts[0].folders.iter().find(|f| f.path == "Sent").unwrap().id);
        s.select_folder(sent);
        s.select_folder(inbox);
        assert_eq!(s.messages.len(), 3);
    }

    #[test]
    fn what_you_do_to_a_closed_conversation_is_done_to_all_its_mail() {
        let (store, inbox, sent) = store_with_conversation();
        let all_ids = |s: &MailState| -> Vec<MessageId> {
            let mut v: Vec<&MessageSummary> = s.loaded().filter(|m| m.subject.contains("Plan")).collect();
            v.sort_by_key(|m| std::cmp::Reverse(m.date));
            v.into_iter().map(|m| m.id).collect()
        };
        let unread = |s: &MailState| s.folder(inbox).unwrap().unread;

        // Mark read: all three, and the folder count follows.
        let mut s = MailState::new(store.clone());
        let plan = all_ids(&s);
        s.select_message(0);
        assert_eq!(s.selection(), plan);
        assert_eq!(s.selection_len(), 1, "one row: the reading pane shows its newest mail");
        assert_eq!(unread(&s), 5);
        assert_eq!(
            s.toggle_read(),
            vec![Command::SetFlagsMany {
                messages: plan.clone(),
                change: FlagChange { seen: Some(true), flagged: None, answered: None }
            }]
        );
        assert_eq!(unread(&s), 2);
        assert!(matches!(s.thread_row(0), ThreadRow::Lead { unread: 0, .. }));
        // Flag: all three; the row shows the flag.
        assert!(matches!(&s.toggle_flag()[..], [Command::SetFlagsMany { messages, .. }] if *messages == plan));
        assert!(matches!(s.thread_row(0), ThreadRow::Lead { flagged: true, .. }));
        // The server answers for an older, folded mail: the row follows.
        s.apply_event(&Event::FlagsUpdated { message: plan[2], flags: Flags::default() });
        assert!(matches!(s.thread_row(0), ThreadRow::Lead { unread: 1, flagged: true, .. }));

        // Move and drag take the whole conversation.
        assert_eq!(s.drag_ids(0), plan);
        assert_eq!(s.drag_ids(1).len(), 1);
        assert_eq!(s.move_selected(sent), vec![Command::Move { messages: plan.clone(), to: sent }]);
        assert_eq!(subjects(&s), [("s2", 20), ("s1", 10)]);
        assert_eq!(s.loaded_len(), 2);

        // Delete: one command with all three, and the next row is selected. There is
        // no Trash here, so it asks first, and says how many mails it is about.
        let mut s = MailState::new(store.clone());
        s.select_message(0);
        assert!(s.delete_selected().is_empty());
        assert_eq!(s.status, Status::Error("This deletes 3 messages for good. Press Delete again to confirm.".into()));
        assert_eq!(s.delete_selected(), vec![Command::Delete(plan.clone())]);
        assert_eq!(subjects(&s), [("s2", 20), ("s1", 10)]);
        assert_eq!(s.selected_message, Some(0));

        // Picked together with another row: both rows, four messages.
        let mut s = MailState::new(store.clone());
        s.select_message(0);
        s.toggle_marked(1);
        assert_eq!((s.selection_len(), s.selection().len()), (2, 4));

        // An opened conversation: each row is one mail again.
        let mut s = MailState::new(store);
        s.set_thread_open(0, true);
        s.select_message(1);
        assert_eq!(s.selection(), vec![plan[1]]);
        assert!(s.delete_selected().is_empty());
        assert_eq!(s.delete_selected(), vec![Command::Delete(vec![plan[1]])]);
        assert_eq!(subjects(&s), [("Re: Plan", 50), ("Plan", 30), ("s2", 20), ("s1", 10)]);
        assert!(matches!(s.thread_row(0), ThreadRow::Lead { count: 2, open: true, .. }));
    }

    #[test]
    fn the_newest_mail_of_a_conversation_opens_and_only_that_one_becomes_read() {
        let (store, _, _) = store_with_conversation();
        let mut s = MailState::new(store);
        s.select_message(0);
        let newest = s.selected().unwrap().id;
        assert_eq!(s.selected().unwrap().date, 50);
        assert_eq!(s.open_selected(), vec![Command::FetchBody(newest)]);
        assert!(
            matches!(&s.mark_read_if_still_open(newest)[..], [Command::SetFlags { message, .. }] if *message == newest)
        );
        assert!(matches!(s.thread_row(0), ThreadRow::Lead { unread: 2, .. }), "the older two are still unread");
    }

    #[test]
    fn a_conversation_that_loses_its_newest_mail_is_led_by_the_next() {
        let (store, _, sent) = store_with_conversation();
        let mut s = MailState::new(store);
        let newest = s.messages[0].id;
        s.select_message(1);
        // Only the newest is moved away (as a rule or another device would).
        assert_eq!(s.move_messages(&[newest], sent).len(), 1);
        assert_eq!(subjects(&s), [("Re: Plan", 40), ("s2", 20), ("s1", 10)]);
        assert!(matches!(s.thread_row(0), ThreadRow::Lead { count: 2, open: false, .. }));
        assert_eq!(s.selected().unwrap().subject, "s2");
    }

    #[test]
    fn new_mail_in_the_conversation_you_are_reading_does_not_take_it_away() {
        let (store, inbox, _) = store_with_conversation();
        let mut s = MailState::new(store.clone());
        s.select_message(0);
        let reading = s.selected().unwrap().id;
        store.upsert_messages(inbox, &[talk(6, 60, "RE: Plan", "<d@x>", &["<c@x>"])]).unwrap();
        s.reload();
        // The conversation is shown opened: the new mail on top, the one being read still selected.
        assert_eq!(s.messages[0].date, 60);
        assert_eq!(s.selected().unwrap().id, reading);
        assert_eq!(s.selected_message, Some(1));
        assert!(matches!(s.thread_row(0), ThreadRow::Lead { count: 4, open: true, .. }));

        // A notification click on a mail that sits folded opens its conversation too.
        let mut s = MailState::new(store.clone());
        let oldest = s.loaded().find(|m| m.date == 30).unwrap().id;
        assert!(s.show_message(inbox, oldest));
        assert_eq!(s.selected().unwrap().id, oldest);
        assert_eq!(s.thread_row(s.selected_message.unwrap()), ThreadRow::Member);
    }

    #[test]
    fn search_results_and_the_setting_off_show_one_row_per_mail() {
        let (store, _, _) = store_with_conversation();
        let mut s = MailState::new(store);
        s.set_search("plan");
        assert_eq!(s.messages.len(), 3);
        assert!((0..3).all(|ix| s.thread_row(ix) == ThreadRow::Single));
        s.set_search("");
        assert_eq!(s.messages.len(), 3, "back in the folder: one row for the conversation, two single mails");
        assert!(matches!(s.thread_row(0), ThreadRow::Lead { .. }));

        // The setting: one row per mail. What was selected stays selected, both ways.
        s.select_message(1);
        s.set_conversations(false);
        assert_eq!(s.messages.len(), 5);
        assert_eq!(s.selected().unwrap().subject, "s2");
        assert!((0..5).all(|ix| s.thread_row(ix) == ThreadRow::Single));
        s.select_message(2);
        let oldest = s.selected().unwrap().id;
        assert_eq!(s.selection(), vec![oldest], "no mail rides along when rows are not grouped");
        s.set_conversations(true);
        assert_eq!(s.selected().unwrap().id, oldest, "its conversation opens so it stays in view");
        assert_eq!(s.messages.len(), 5);
        assert_eq!(s.thread_row(2), ThreadRow::Member);
    }

    #[test]
    fn paging_counts_messages_not_rows() {
        let (store, inbox, _) = store_with_conversation();
        // A page and a bit more mails in the same conversation, older than everything else.
        let extra = MESSAGE_PAGE + 100;
        let many: Vec<MessageHeaders> = (10..10 + extra)
            .map(|uid| talk(uid, -(uid as i64), "Re: Plan", &format!("<m{uid}@x>"), &["<a@x>"]))
            .collect();
        store.upsert_messages(inbox, &many).unwrap();
        let mut s = MailState::new(store);
        assert_eq!(s.loaded_len(), MESSAGE_PAGE as usize);
        assert_eq!(s.messages.len(), 3);
        assert_eq!(s.footer(), ListFooter::MoreHere);
        assert!(s.show_more(), "the conversation grew, though no row was added");
        assert_eq!(s.messages.len(), 3);
        assert_eq!(s.loaded_len(), extra as usize + 5);
        assert!(matches!(s.thread_row(0), ThreadRow::Lead { count, .. } if count == extra as usize + 3));
        assert_eq!(s.footer(), ListFooter::None);
    }
}
