//! UI state without any GPUI types, so it can be tested with plain unit tests.

use std::collections::HashSet;

use rustle_domain::{Account, AccountId, Folder, FolderId, FolderRole, MessageBody, MessageId, MessageSummary};
use rustle_engine::{Command, Event, FlagChange};
use rustle_storage::Store;
use tracing::{debug, error, info};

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

pub struct MailState {
    store: Store,
    pub accounts: Vec<AccountTree>,
    pub selected_folder: Option<FolderId>,
    pub messages: Vec<MessageSummary>,
    pub selected_message: Option<usize>,
    pub status: Status,
    pub last_sync: Option<chrono::DateTime<chrono::Local>>,
    pub body: BodyView,
    /// While set, the list shows search results from all folders instead of one folder.
    pub search: Option<String>,
    /// Pictures of the open message by their `src` (cid: or web address).
    pub pictures: std::collections::HashMap<String, Picture>,
    /// Web pictures are not loaded for mail in Junk until asked, so spammers can't see it was opened.
    pub pictures_blocked: bool,
    pictures_unblocked: Option<MessageId>,
    /// An unread message that was opened: it becomes read once it stayed open for
    /// a moment (see `mark_read_if_still_open`), not while arrowing past it.
    pub read_later: Option<MessageId>,
    pub update: Update,
    /// Deleting from Trash is for good, so the first Delete press only asks.
    confirm_delete: Option<MessageId>,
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
            body: BodyView::Nothing,
            search: None,
            pictures: std::collections::HashMap::new(),
            pictures_blocked: false,
            pictures_unblocked: None,
            confirm_delete: None,
            read_later: None,
            update: Update::None,
            pending: Vec::new(),
            syncing: HashSet::new(),
            limit: MESSAGE_PAGE,
            has_more: false,
            older_on_server: 0,
            loading_older: None,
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
        // One row more than shown tells whether there is more to load.
        let ask = self.limit.saturating_add(1);
        self.messages = match (&self.search, self.selected_folder) {
            (Some(q), _) => self.store.search(q, ask).unwrap_or_else(|e| {
                error!(error = %e, "search failed");
                Vec::new()
            }),
            (None, Some(f)) => self.store.list_messages(f, ask, 0).unwrap_or_else(|e| {
                error!(error = %e, "could not load messages");
                Vec::new()
            }),
            (None, None) => Vec::new(),
        };
        self.has_more = self.messages.len() > self.limit as usize;
        self.messages.truncate(self.limit as usize);
        self.older_on_server = match (&self.search, self.selected_folder) {
            (None, Some(f)) => self.store.older_on_server(f).unwrap_or(0),
            _ => 0,
        };
        // Keep the same message selected after a refresh, even if its position moved.
        self.selected_message = selected_uid.and_then(|id| self.messages.iter().position(|m| m.id == id));
        if self.selected_message.is_none() {
            self.body = BodyView::Nothing;
        }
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
        self.search = next;
        self.limit = MESSAGE_PAGE;
        self.reload_messages();
        debug!(searching = self.search.is_some(), results = self.messages.len(), "search changed");
    }

    pub fn select_folder(&mut self, folder: FolderId) {
        if self.folder(folder).is_some_and(|f| !f.selectable) {
            return;
        }
        let was_searching = self.search.take().is_some();
        if self.selected_folder == Some(folder) && !was_searching {
            return;
        }
        debug!(%folder, "folder selected");
        self.selected_folder = Some(folder);
        self.selected_message = None;
        self.limit = MESSAGE_PAGE;
        self.reload_messages();
    }

    /// What the row under the last message should offer.
    pub fn footer(&self) -> ListFooter {
        if self.has_more {
            ListFooter::MoreHere
        } else if self.search.is_some() {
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
        let before = self.messages.len();
        self.reload_messages();
        debug!(shown = self.messages.len(), "more messages shown");
        self.messages.len() > before
    }

    /// Ask the server for the next batch of mail older than what the open folder holds.
    pub fn load_older(&mut self) -> Vec<Command> {
        let ListFooter::OlderOnServer(_) = self.footer() else { return Vec::new() };
        let Some(folder) = self.selected_folder else { return Vec::new() };
        info!(%folder, "older mail requested");
        self.loading_older = Some(folder);
        vec![Command::LoadOlder(folder)]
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
        self.accounts.iter().flat_map(|t| t.folders.iter().filter(|f| f.selectable).map(|f| f.id)).collect()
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

    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Show the selected message: from the local cache if we have it, otherwise
    /// ask the engine to download it. An unread message is put in `read_later`.
    /// Returns the commands to send to the engine.
    pub fn open_selected(&mut self) -> Vec<Command> {
        let Some(ix) = self.selected_message else {
            self.body = BodyView::Nothing;
            return Vec::new();
        };
        let (id, seen) = {
            let m = &self.messages[ix];
            (m.id, m.flags.seen)
        };
        let mut cmds = Vec::new();
        let already_shown = matches!(&self.body, BodyView::Ready(b, _) | BodyView::Loading(b) if *b == id);
        if !already_shown {
            match self.load_cached(id) {
                Some(body) => {
                    self.body = BodyView::Ready(id, body);
                    cmds.extend(self.load_pictures(false));
                }
                None => {
                    self.body = BodyView::Loading(id);
                    cmds.push(Command::FetchBody(id));
                }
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
        self.set_local_seen(ix, true);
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

    pub fn toggle_read(&mut self) -> Vec<Command> {
        let Some(ix) = self.selected_message else { return Vec::new() };
        let (id, seen) = (self.messages[ix].id, self.messages[ix].flags.seen);
        self.set_local_seen(ix, !seen);
        vec![Command::SetFlags { message: id, change: FlagChange { seen: Some(!seen), flagged: None, answered: None } }]
    }

    pub fn toggle_flag(&mut self) -> Vec<Command> {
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
        let Some(ix) = self.selected_message else { return Vec::new() };
        let id = self.messages[ix].id;
        if self.deletes_for_good(self.messages[ix].folder_id) && self.confirm_delete != Some(id) {
            self.confirm_delete = Some(id);
            self.status = Status::Error("This deletes the message for good. Press Delete again to confirm.".into());
            return Vec::new();
        }
        self.confirm_delete = None;
        self.take_out(&[id]);
        info!(message_id = id.0, "delete requested");
        vec![Command::Delete(vec![id])]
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
        let moving: Vec<&MessageSummary> =
            self.messages.iter().filter(|m| ids.contains(&m.id) && m.folder_id != to).collect();
        if moving.is_empty() {
            return Vec::new();
        }
        if moving.iter().any(|m| self.folder(m.folder_id).map(|f| f.account_id) != Some(target_account)) {
            self.status = Status::Error("Messages can only move between folders of the same account".into());
            return Vec::new();
        }
        let ids: Vec<MessageId> = moving.iter().map(|m| m.id).collect();
        let ids = &ids[..];
        self.take_out(ids);
        info!(count = ids.len(), %to, "move requested");
        vec![Command::Move { messages: ids.to_vec(), to }]
    }

    pub fn move_selected(&mut self, to: FolderId) -> Vec<Command> {
        let Some(id) = self.selected().map(|m| m.id) else { return Vec::new() };
        self.move_messages(&[id], to)
    }

    /// Folders the selected message can be moved to: the other folders of its account.
    pub fn move_targets(&self) -> Vec<Folder> {
        let Some(current) = self.selected().map(|m| m.folder_id).or(self.selected_folder) else {
            return Vec::new();
        };
        self.accounts
            .iter()
            .find(|t| t.folders.iter().any(|f| f.id == current))
            .map(|t| t.folders.iter().filter(|f| f.id != current && f.selectable).cloned().collect())
            .unwrap_or_default()
    }

    /// Remove messages from the visible list, keeping the selection on the row that
    /// takes the place of the first removed one.
    fn take_out(&mut self, ids: &[MessageId]) {
        let selected = self.selected_message;
        let first_removed = self.messages.iter().position(|m| ids.contains(&m.id));
        self.messages.retain(|m| !ids.contains(&m.id));
        let showing = match &self.body {
            BodyView::Ready(id, _) | BodyView::Loading(id) | BodyView::Failed(id, _) => Some(*id),
            BodyView::Nothing => None,
        };
        if showing.is_some_and(|id| ids.contains(&id)) {
            self.body = BodyView::Nothing;
        }
        self.selected_message = match (selected, first_removed) {
            _ if self.messages.is_empty() => None,
            (Some(sel), Some(_)) => Some(sel.min(self.messages.len() - 1)),
            (sel, _) => sel,
        };
    }

    /// Update the list and the folder's unread count right away, before the server answers.
    fn set_local_seen(&mut self, ix: usize, seen: bool) {
        let m = &mut self.messages[ix];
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

    /// The user asked to see web pictures in a Junk message.
    pub fn show_blocked_pictures(&mut self) -> Vec<Command> {
        self.load_pictures(true)
    }

    /// Gather the pictures of the open message: those sent with it, and web ones
    /// already downloaded. Returns a command to download the missing web ones.
    fn load_pictures(&mut self, allow_web: bool) -> Vec<Command> {
        let BodyView::Ready(id, body) = &self.body else {
            self.pictures.clear();
            return Vec::new();
        };
        let id = *id;
        let srcs: Vec<String> = body.lines.iter().filter_map(|l| l.image.as_ref().map(|i| i.src.clone())).collect();
        // Attached pictures get a preview under the attachment list.
        let attached: Vec<(usize, String)> = body
            .attachments
            .iter()
            .filter(|a| a.mime.starts_with("image/") && a.size <= MAX_PREVIEW_BYTES)
            .map(|a| (a.index, a.mime.clone()))
            .collect();
        if srcs.is_empty() && attached.is_empty() {
            self.pictures.clear();
            self.pictures_blocked = false;
            return Vec::new();
        }
        let raw = if !attached.is_empty() || srcs.iter().any(|s| s.starts_with("cid:")) {
            self.store.get_body(id).ok().flatten()
        } else {
            None
        };
        let in_junk = self
            .messages
            .iter()
            .find(|m| m.id == id)
            .and_then(|m| self.folder(m.folder_id))
            .is_some_and(|f| f.role == Some(FolderRole::Junk));
        if allow_web {
            self.pictures_unblocked = Some(id);
        }
        let web_allowed = !in_junk || self.pictures_unblocked == Some(id);
        let mut pictures = std::collections::HashMap::new();
        let mut missing = Vec::new();
        let mut blocked = false;
        for src in srcs {
            if pictures.contains_key(&src) {
                continue;
            }
            let found = if src.starts_with("cid:") {
                raw.as_deref().and_then(|r| rustle_protocol::mime::inline_image(r, &src))
            } else if !web_allowed {
                blocked = true;
                None
            } else {
                match self.store.web_image(&src) {
                    Ok(Some((mime, data))) if !data.is_empty() => Some((mime, data)),
                    Ok(Some(_)) => None,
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
        for (index, mime) in attached {
            if let Some(data) = raw.as_deref().and_then(|r| rustle_protocol::mime::attachment_bytes(r, index)) {
                pictures.insert(attachment_key(index), Picture { mime, data: std::sync::Arc::new(data) });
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

    fn load_cached(&self, id: MessageId) -> Option<MessageBody> {
        match self.store.get_body(id) {
            Ok(Some(raw)) => Some(rustle_protocol::mime::parse_body(&raw)),
            Ok(None) => None,
            Err(e) => {
                error!(error = %e, "could not read cached body");
                None
            }
        }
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
                self.status = Status::Error(if *needs_sign_in {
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
                if self.selected_folder == Some(*folder) && self.search.is_none() {
                    // Make room so the new rows show up right under the ones already there.
                    self.limit = self.limit.max(self.messages.len() as u32).saturating_add(*loaded as u32);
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
                    self.body = match self.load_cached(*message) {
                        Some(b) => BodyView::Ready(*message, b),
                        None => BodyView::Failed(*message, "downloaded message could not be read".into()),
                    };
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
                if let Some(m) = self.messages.iter_mut().find(|m| m.id == *message) {
                    m.flags = *flags;
                }
                self.refresh_counts();
            }
            Event::ActionFailed { error, .. } => {
                self.status = Status::Error(error.clone());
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
            Event::SendFailed { error, .. } => {
                self.status = Status::Error(format!("Not sent: {error}"));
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
        }
        if !self.syncing.is_empty() {
            self.status = Status::Syncing(self.syncing.len());
        }
    }

    /// Re-read unread/total counts for the sidebar without touching the list.
    fn refresh_counts(&mut self) {
        for t in &mut self.accounts {
            if let Ok(folders) = self.store.list_folders(t.account.id) {
                t.folders = folders;
            }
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

    #[test]
    fn downloaded_body_asks_for_pictures_through_pending() {
        let (store, _, inbox, _) = store_with_mail();
        let mut s = MailState::new(store.clone());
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
}
