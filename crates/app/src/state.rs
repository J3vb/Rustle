//! UI state without any GPUI types, so it can be tested with plain unit tests.

use std::collections::{HashMap, HashSet};

use rustle_domain::{Account, AccountId, Folder, FolderId, FolderRole, MessageBody, MessageId, MessageSummary};
use rustle_engine::{Command, Event, FlagChange, FolderEdit};
use rustle_storage::Store;
use tracing::{debug, error, info};

pub use search_place::SearchPlace;

use crate::sidebar::{Collapsed, Hidden, Order, arrange};

mod all_inboxes;
mod body;
mod delete;
mod events;
mod filing;
mod folders;
mod hidden;
mod list;
mod marks;
mod notice;
mod outbox;
mod own_replies;
mod quick;
mod rules;
mod search_place;
mod selection;
mod snooze;
mod tags;
mod unread_below;
mod unsubscribe;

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
    aliases: Vec<rustle_domain::Address>,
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

/// How the last look for a newer Rustle went, for Settings › About and the update card.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpdateCheck {
    /// "Check for updates" was clicked and no answer came yet.
    pub checking: bool,
    /// When the last answer came (newer or newest).
    pub last: Option<chrono::DateTime<chrono::Local>>,
    /// Why the last look got no answer.
    pub error: Option<String>,
    /// The card in the corner was closed with Later: for this version, and whether it was ready.
    pub card_closed: Option<(String, bool)>,
}

/// How a row of the message list stands in its conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadRow {
    /// A mail on its own.
    Single,
    /// The newest mail of a conversation of `count` mails in this list. `flagged`
    /// and `files`: what the row should show, for a closed conversation any of its mail.
    /// `size`: the bytes the row stands for, for a closed conversation all its mail.
    Lead { count: usize, unread: usize, open: bool, flagged: bool, files: bool, size: usize },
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
    /// The colours chosen for accounts.
    pub colours: crate::account_colour::AccountColours,
    /// The folders left out of the folder list.
    pub hidden: Hidden,
    /// The accounts that show their hidden folders for now (not saved).
    revealed: HashSet<AccountId>,
    /// Folders being renamed or deleted, as they were: what was hidden follows them.
    folder_edits: HashMap<FolderId, hidden::EditNote>,
    /// A window for one mail: the list holds only this message, whatever folder or search is open elsewhere.
    single: Option<MessageId>,
    pub selected_folder: Option<FolderId>,
    /// The list shows the Inbox of every account together ("All inboxes").
    pub all_inboxes: bool,
    /// The account name of every folder, as the rows of All inboxes show it.
    pub labels: HashMap<FolderId, String>,
    pub messages: Vec<MessageSummary>,
    pub list_error: Option<String>,
    pub selected_message: Option<usize>,
    pub status: Status,
    /// What was wrong with the settings file at start, as shown on the status line.
    settings_problem: Option<Status>,
    /// The row, optional Send later time and exact text behind this window's Outbox status.
    outbox_status: Option<(rustle_domain::OutboxId, Option<i64>, Status)>,
    /// Only the window requesting an unsubscribe may display its result.
    pub pending_unsubscribe: HashSet<MessageId>,
    /// A retry can clear this specific failure while preserving a newer problem.
    unsubscribe_error: Option<(MessageId, String)>,
    pub last_sync: Option<chrono::DateTime<chrono::Local>>,
    pub body: BodyView,
    /// The mail that reading took out of this window's unread results.
    auto_read: Option<body::AutoRead>,
    /// Which list the rows on screen are, to tell a refresh from another list.
    shown: Option<list::ListKey>,
    /// A refresh took the selected row away (read mail under the Unread filter): the rows
    /// above its old place, where Down, Up and N go on from.
    left_gap: Option<usize>,
    /// While set, the list shows search results from all folders instead of one folder.
    pub search: Option<String>,
    quick: rustle_storage::QuickFilter, // see state/quick.rs
    /// The filter text changed but the rows still belong to the previous query.
    quick_pending: bool,
    search_place: search_place::SearchPlace,
    search_order: rustle_storage::SearchOrder,
    list_order: rustle_storage::ListOrder,
    /// Pictures of the open message by their `src` (cid: or web address).
    pub pictures: std::collections::HashMap<String, Picture>,
    /// The pictures that came inside the open message, unpacked once when it was opened.
    sent_pictures: std::collections::HashMap<String, Picture>,
    /// The own HTML of the mail in `body` as a safe page (for the original look), with
    /// the pictures and pre-extracted link texts that page holds. `None` without an HTML part.
    original: Option<body::OriginalMail>,
    /// The mail in `body` has HTML that could not be made safe, so only its text is shown.
    original_refused: bool,
    /// The mail server checked the sender of the mail in `body` and could not confirm it.
    sender_unconfirmed: bool,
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
    /// The open mail, when the user marked it unread by hand: it is not marked read by itself.
    left_unread: Option<MessageId>,
    pub update: Update,
    pub update_check: UpdateCheck,
    /// Deleting from Trash is for good, so the first Delete press only asks.
    confirm_delete: Option<(Vec<MessageId>, Vec<MessageId>, String)>,
    /// The rows picked with Ctrl or Shift, when there is more than one.
    /// Empty means: only the open row (`selected_message`) is selected.
    marked: HashSet<MessageId>,
    /// Mail the user just deleted. The delete is held back for a few seconds so it can be
    /// undone; meanwhile these stay out of the list, whatever a reload reads from the store.
    held: HashMap<delete::HeldPlace, MessageId>,
    /// Read or not on screen, of the mail the last delete took out of the list.
    taken_seen: HashMap<MessageId, bool>,
    /// The row a Shift selection stretches from.
    anchor: Option<MessageId>,
    /// Emptying Trash or Junk is for good, so the first click only asks.
    confirm_empty: Option<(Folder, Status)>,
    /// Commands that came out of handling an engine event; the view sends them.
    pending: Vec<Command>,
    syncing: HashSet<AccountId>,
    /// Recent problems, so one is not lost when the status line moves on.
    pub notices: crate::notices::Notices,
    /// The "Rule did not run" card on screen: the account and what to say.
    rule_card: Option<(AccountId, String)>,
    /// Rule troubles already told since Rustle started. The next mail hits the same one.
    rules_told: HashSet<(AccountId, rustle_engine::RuleTrouble)>,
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
    /// Tests only: how many mails each read of the list took from the store.
    #[cfg(test)]
    list_reads: Vec<usize>,
}

/// Chosen mail as a set. Asking a list once per mail takes seconds for a very big selection.
fn as_set(ids: &[MessageId]) -> HashSet<MessageId> {
    ids.iter().copied().collect()
}

/// What groups messages into one conversation. Mail without a number is on its own.
fn thread_key(m: &MessageSummary) -> i64 {
    if m.thread == 0 { -m.id.0 } else { m.thread }
}

impl MailState {
    #[cfg(test)]
    pub fn new(store: Store) -> Self {
        Self::arranged(store, Collapsed::default(), Order::default(), Hidden::default())
    }

    /// The state behind a window that shows one mail. The message is selected; `open_selected`
    /// shows it. When it is deleted or moved away the list is empty and nothing is selected.
    pub fn single(store: Store, message: MessageId) -> Self {
        let mut s = Self::arranged(store, Collapsed::default(), Order::default(), Hidden::default());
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
        let set = as_set(ids);
        if !self.loaded().chain(self.reading()).any(|m| set.contains(&m.id)) {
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
    pub fn arranged(store: Store, collapsed: Collapsed, order: Order, hidden: Hidden) -> Self {
        let mut s = Self {
            store,
            accounts: Vec::new(),
            collapsed,
            order,
            colours: Default::default(),
            hidden,
            revealed: HashSet::new(),
            folder_edits: HashMap::new(),
            single: None,
            selected_folder: None,
            all_inboxes: false,
            labels: HashMap::new(),
            messages: Vec::new(),
            list_error: None,
            selected_message: None,
            status: Status::Idle,
            settings_problem: None,
            outbox_status: None,
            pending_unsubscribe: HashSet::new(),
            unsubscribe_error: None,
            last_sync: None,
            body: BodyView::Nothing,
            auto_read: None,
            shown: None,
            left_gap: None,
            search: None,
            quick: Default::default(),
            quick_pending: false,
            search_place: Default::default(),
            search_order: Default::default(),
            list_order: Default::default(),
            pictures: std::collections::HashMap::new(),
            sent_pictures: std::collections::HashMap::new(),
            original: None,
            original_refused: false,
            sender_unconfirmed: false,
            page_pictures: false,
            pictures_blocked: false,
            pictures_unblocked: None,
            ask_before_web_pictures: true,
            confirm_delete: None,
            marked: HashSet::new(),
            held: HashMap::new(),
            taken_seen: HashMap::new(),
            anchor: None,
            confirm_empty: None,
            read_later: None,
            left_unread: None,
            update: Update::None,
            update_check: UpdateCheck::default(),
            pending: Vec::new(),
            syncing: HashSet::new(),
            notices: Default::default(),
            rule_card: None,
            rules_told: HashSet::new(),
            limit: MESSAGE_PAGE,
            has_more: false,
            older_on_server: 0,
            loading_older: None,
            conversations: true,
            opened: HashSet::new(),
            folded: HashMap::new(),
            #[cfg(test)]
            list_reads: Vec::new(),
        };
        s.reload();
        s
    }

    pub fn store(&self) -> &Store {
        &self.store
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
}

#[cfg(test)]
mod tests;
