//! Runs the engine on its own thread with its own Tokio runtime, so the UI
//! thread never blocks on the network.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use async_channel::{Receiver, Sender};
use futures::FutureExt;
use rustle_accounts::{Authorizer, CredentialSource, SecretStore};
use rustle_domain::{
    AccountConfig, AccountId, CalendarId, DraftContent, Flags, FolderId, FolderRole, MessageId, NewMail, OutboxId,
    OutgoingDraft, Secret, ServerConfig,
};
use rustle_storage::Store;
use tracing::{debug, error, info, warn};

use crate::EngineError;
use crate::actions::{FlagChange, FolderEdit, SessionPool};
use crate::backend::MailBackend;
use crate::setup::AccountSetup;
use crate::sync::{SyncOptions, SyncReport, sync_account_kept};

// A command is sent once over a channel; the size of the biggest one (Send) costs nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    SyncAll,
    /// Download the newer version that `UpdateAvailable` announced.
    DownloadUpdate,
    SyncAccount(AccountId),
    /// Change how often every account is synced by itself. `None`: only when asked.
    SetSyncInterval(Option<Duration>),
    /// Download the next batch of mail that is older than what the folder holds.
    LoadOlder(FolderId),
    /// Download a message's full content so it can be shown.
    FetchBody(MessageId),
    SetFlags {
        message: MessageId,
        change: FlagChange,
    },
    /// The same flag change on many messages at once.
    SetFlagsMany {
        messages: Vec<MessageId>,
        change: FlagChange,
    },
    /// Mark every unread message of the folder as read.
    MarkFolderRead(FolderId),
    /// Delete everything in a Trash or Junk folder for good.
    EmptyFolder(FolderId),
    /// Make a new folder, inside `parent` or at the top of the account.
    CreateFolder {
        account: AccountId,
        parent: Option<FolderId>,
        name: String,
    },
    RenameFolder {
        folder: FolderId,
        name: String,
    },
    /// Delete a folder; its mail goes to Trash first when the account has one.
    DeleteFolder(FolderId),
    /// Sign in, check the login, save the account, then sync it.
    AddAccount {
        config: AccountConfig,
        password: Option<Secret>,
    },
    /// New password or OAuth sign-in for an existing account.
    SignIn {
        account: AccountId,
        password: Option<Secret>,
        /// New incoming and outgoing server, for an account with its own servers.
        servers: Option<(ServerConfig, ServerConfig)>,
    },
    RemoveAccount(AccountId),
    /// Check a written message and put it in the outbox; it is sent from there.
    /// `source`: the compose screen as it was, to change the message again later.
    Send {
        account: AccountId,
        draft: OutgoingDraft,
        source: Option<Box<DraftContent>>,
    },
    /// Look at the outbox now: "Send now" was pressed on something in it.
    SendOutbox,
    /// Keep this version of a draft in the server's Drafts folder, in place of the last one.
    SaveDraftOnServer {
        account: AccountId,
        draft: Box<OutgoingDraft>,
        token: String,
    },
    /// Remove a draft's copy from the server's Drafts folder.
    DeleteDraftOnServer {
        account: AccountId,
        token: String,
    },
    /// Move messages to another folder of the same account.
    Move {
        messages: Vec<MessageId>,
        to: FolderId,
    },
    /// Move to Trash, or delete for good when already in Trash.
    Delete(Vec<MessageId>),
    /// Download the web pictures an open message shows.
    FetchImages {
        message: MessageId,
        urls: Vec<String>,
    },
    /// Run the account's mail rules on everything in this folder.
    RunRules(FolderId),
    /// Leave the mailing list of this message with a one-click POST to `url`
    /// (the mail's `List-Unsubscribe` address).
    Unsubscribe {
        message: MessageId,
        url: String,
    },
    /// Create or change a calendar event.
    SaveEvent(crate::calendar::EventDraft),
    DeleteEvent {
        calendar: CalendarId,
        url: String,
    },
    Shutdown,
}

impl Command {
    /// A short description for logs. Never holds mail content or web addresses.
    pub fn summary(&self) -> String {
        match self {
            Command::SyncAll => "SyncAll".into(),
            Command::DownloadUpdate => "DownloadUpdate".into(),
            Command::SyncAccount(a) => format!("SyncAccount {a}"),
            Command::SetSyncInterval(d) => format!("SetSyncInterval {:?}", d.map(|d| d.as_secs())),
            Command::LoadOlder(f) => format!("LoadOlder folder={f}"),
            Command::FetchBody(m) => format!("FetchBody message={}", m.0),
            Command::SetFlags { message, change } => format!("SetFlags message={} {change:?}", message.0),
            Command::SetFlagsMany { messages, change } => format!("SetFlagsMany count={} {change:?}", messages.len()),
            Command::MarkFolderRead(f) => format!("MarkFolderRead folder={f}"),
            Command::EmptyFolder(f) => format!("EmptyFolder folder={f}"),
            Command::CreateFolder { account, parent, .. } => {
                format!("CreateFolder account={account} inside={}", parent.map_or("-".to_string(), |p| p.to_string()))
            }
            Command::RenameFolder { folder, .. } => format!("RenameFolder folder={folder}"),
            Command::DeleteFolder(f) => format!("DeleteFolder folder={f}"),
            Command::AddAccount { .. } => "AddAccount".into(),
            Command::SignIn { account, servers, .. } => format!("SignIn {account} new_servers={}", servers.is_some()),
            Command::RemoveAccount(a) => format!("RemoveAccount {a}"),
            Command::SendOutbox => "SendOutbox".into(),
            Command::SaveDraftOnServer { account, draft, .. } => {
                format!("SaveDraftOnServer {account} files={}", draft.files.len())
            }
            Command::DeleteDraftOnServer { account, .. } => format!("DeleteDraftOnServer {account}"),
            Command::Send { account, draft, .. } => {
                format!(
                    "Send {account} recipients={} attachments_from={:?} files={}",
                    draft.to.len() + draft.cc.len() + draft.bcc.len(),
                    draft.attachments_from.map(|m| m.0),
                    draft.files.len()
                )
            }
            Command::Move { messages, to } => format!("Move count={} to={to}", messages.len()),
            Command::Delete(messages) => format!("Delete count={}", messages.len()),
            Command::FetchImages { message, urls } => format!("FetchImages message={} count={}", message.0, urls.len()),
            Command::RunRules(folder) => format!("RunRules folder={}", folder.0),
            Command::Unsubscribe { message, .. } => format!("Unsubscribe message={}", message.0),
            Command::SaveEvent(d) => format!("SaveEvent calendar={} new={}", d.calendar.0, d.url.is_none()),
            Command::DeleteEvent { calendar, .. } => format!("DeleteEvent calendar={}", calendar.0),
            Command::Shutdown => "Shutdown".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    SyncStarted {
        account: AccountId,
    },
    SyncFinished {
        account: AccountId,
        report: SyncReport,
    },
    SyncFailed {
        account: AccountId,
        error: String,
        needs_sign_in: bool,
    },
    /// A newer Rustle is published. Nothing is downloaded until `DownloadUpdate`.
    UpdateAvailable {
        version: String,
    },
    /// The newer Rustle is downloaded and checked; it installs on restart.
    UpdateReady {
        version: String,
        path: std::path::PathBuf,
    },
    UpdateFailed {
        error: String,
    },
    /// Some folders of the account were synced: after a move, delete or send,
    /// or because the server reported a change in the Inbox.
    FoldersRefreshed {
        account: AccountId,
    },
    /// Unread mail just arrived in the account's Inbox.
    NewMail {
        account: AccountId,
        mail: Vec<NewMail>,
    },
    /// A batch of older mail was downloaded. `remaining` is still only on the server.
    OlderLoaded {
        folder: FolderId,
        loaded: usize,
        remaining: usize,
    },
    OlderFailed {
        folder: FolderId,
        error: String,
    },
    BodyReady {
        message: MessageId,
    },
    BodyFailed {
        message: MessageId,
        error: String,
    },
    /// Flags now in effect. Sent after success, and after a failed change was undone.
    FlagsUpdated {
        message: MessageId,
        flags: Flags,
    },
    ActionFailed {
        message: MessageId,
        error: String,
    },
    /// A flag change on many messages is done. `error`: some of them kept their old flags.
    FlagsChanged {
        changed: usize,
        error: Option<String>,
    },
    AccountAdded {
        account: AccountId,
    },
    SignedIn {
        account: AccountId,
    },
    AccountRemoved {
        account: AccountId,
    },
    /// Adding an account or signing in did not work. `error` is meant for the user.
    AccountSetupFailed {
        account: Option<AccountId>,
        error: String,
    },
    /// The message passed the checks and is in the outbox. It is sent in the background.
    SendQueued {
        account: AccountId,
        id: OutboxId,
    },
    /// Something in the outbox changed state (a try started, or a message
    /// turned out to be cut off by closing the program).
    OutboxChanged,
    /// The mail server took a message; it left the outbox.
    MessageSent {
        account: AccountId,
        saved_copy: bool,
    },
    /// Sending did not work. `error` is for the user, `kept` says where the message is now.
    SendFailed {
        account: AccountId,
        error: String,
        kept: Kept,
    },
    /// Messages were moved or deleted on the server.
    Relocated {
        account: AccountId,
        count: usize,
    },
    /// A Trash or Junk folder was emptied on the server.
    FolderEmptied {
        account: AccountId,
        count: usize,
    },
    /// A move or delete failed; the account is resynced so the messages come back.
    RelocateFailed {
        error: String,
    },
    /// A folder was made, renamed or deleted on the server and in the store.
    FolderEdited {
        account: AccountId,
        edit: FolderEdit,
    },
    /// The server (or a check before it) said no; nothing changed.
    FolderEditFailed {
        error: String,
    },
    /// `RunRules` is done: how many mails a rule did something with.
    RulesRan {
        folder: FolderId,
        acted: usize,
        error: Option<String>,
    },
    /// The pictures asked for with `FetchImages` are stored (or known not to load).
    ImagesReady {
        message: MessageId,
    },
    /// The answer to `Command::Unsubscribe`. `error`: why it did not work.
    Unsubscribed {
        message: MessageId,
        error: Option<String>,
    },
    /// The account's calendars were synced. `changed`: events were added, changed or removed.
    CalendarSynced {
        account: AccountId,
        changed: bool,
    },
    /// Calendar sync failed. Mail is not affected.
    CalendarFailed {
        account: AccountId,
        error: String,
        needs_sign_in: bool,
    },
    /// The account's address book was synced.
    ContactsSynced {
        account: AccountId,
        changed: bool,
    },
    /// Contact sync failed. Mail and calendars are not affected.
    ContactsFailed {
        account: AccountId,
        error: String,
        needs_sign_in: bool,
    },
    /// An event was saved or deleted (on the server and in the store).
    EventSaved {
        account: AccountId,
        deleted: bool,
    },
    /// Saving or deleting an event failed; nothing changed. `error` is for the user.
    EventFailed {
        error: String,
        needs_sign_in: bool,
    },
}

/// Where a message is after sending failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// It did not pass the checks and never got into the outbox: the compose screen still has it.
    No,
    /// In the outbox. It is tried again by itself.
    WillRetry,
    /// In the outbox. It waits for the user: change it, delete it, or sign in again.
    Stopped,
}

/// Pictures from the web in mail are kept this long, then downloaded again when needed.
const WEB_IMAGE_KEEP_DAYS: i64 = 30;

pub struct EngineConfig {
    pub store: Store,
    pub backend: Arc<dyn MailBackend>,
    pub credentials: Arc<dyn CredentialSource>,
    pub secrets: Arc<dyn SecretStore>,
    pub authorizer: Arc<dyn Authorizer>,
    /// Sync every account on this interval. `None` means only on request.
    pub sync_interval: Option<Duration>,
    pub sync_options: SyncOptions,
    /// Look for new Rustle versions. `None` turns auto-update off (tests, demo, dev builds).
    pub updates: Option<crate::update::UpdateConfig>,
    /// Keep a connection open on each Inbox so new mail arrives by itself. `None`: only timed syncs.
    pub watch: Option<crate::watch::WatchOptions>,
    /// How long the outbox waits between tries.
    pub outbox: crate::outbox::OutboxOptions,
}

pub struct EngineHandle {
    commands: Sender<Command>,
    pub events: Receiver<Event>,
    thread: Option<JoinHandle<()>>,
}

impl EngineHandle {
    pub fn send(&self, cmd: Command) {
        self.offer(cmd);
    }

    /// Like [`Self::send`], and says if the engine took the command. `false`: it was
    /// dropped (the engine stopped or is swamped).
    pub fn offer(&self, cmd: Command) -> bool {
        let taken = self.commands.try_send(cmd).is_ok();
        if !taken {
            warn!("engine is not running; command dropped");
        }
        taken
    }

    /// Stop the engine and wait for it to finish.
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        let _ = self.commands.try_send(Command::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for EngineHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A look at a folder that lost its connection is tried again after this long.
const REFRESH_AGAIN_AFTER: Duration = Duration::from_secs(2);

pub struct Engine {
    pub(crate) cfg: EngineConfig,
    running: Mutex<HashSet<AccountId>>,
    pub(crate) events: Sender<Event>,
    pub(crate) pool: Arc<SessionPool>,
    /// Wakes the outbox worker, see [`crate::outbox`].
    pub(crate) outbox_wake: tokio::sync::Notify,
    /// Held while a message is being sent, so closing the program can wait for it.
    pub(crate) outbox_busy: tokio::sync::Mutex<()>,
    /// Read-held while a move or delete is at the mail server, so closing the program can
    /// wait for it: cut off, the mail is gone here and comes back at the next sync.
    relocating: Arc<tokio::sync::RwLock<()>>,
    /// The engine is closing: the outbox starts nothing new.
    pub(crate) stopping: std::sync::atomic::AtomicBool,
    /// When each Outlook account's calendars were last read in full, see [`outlook_calendar_due`].
    outlook_calendar_at: Mutex<HashMap<AccountId, std::time::Instant>>,
    /// One inbox watch per account, see [`crate::watch`].
    watchers: Mutex<HashMap<AccountId, tokio::task::JoinHandle<()>>>,
    /// Folders waiting for a look after a delete, move or send. A folder that waits already
    /// is not queued again: ten quick deletes are one look at Trash, not ten.
    refresh_waiting: Mutex<HashSet<(AccountId, FolderId)>>,
    /// One look at a time per account, so a connection stays free for what the user clicks.
    refresh_turn: Mutex<HashMap<AccountId, Arc<tokio::sync::Mutex<()>>>>,
    /// Counts sign-in attempts. A browser sign-in can wait five minutes; when
    /// the user has started a newer attempt, the old one's failure is not news.
    setup_attempt: std::sync::atomic::AtomicU64,
}

impl Engine {
    pub fn start(cfg: EngineConfig) -> EngineHandle {
        let (cmd_tx, cmd_rx) = async_channel::unbounded();
        let (ev_tx, ev_rx) = async_channel::unbounded();
        let thread = std::thread::Builder::new()
            .name("rustle-engine".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .thread_name("rustle-engine-worker")
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        error!(error = %e, "could not start engine runtime");
                        return;
                    }
                };
                let pool = Arc::new(SessionPool::new(cfg.store.clone(), cfg.backend.clone(), cfg.credentials.clone()));
                let engine = Arc::new(Engine {
                    cfg,
                    running: Mutex::new(HashSet::new()),
                    events: ev_tx,
                    pool,
                    outbox_wake: tokio::sync::Notify::new(),
                    outbox_busy: tokio::sync::Mutex::new(()),
                    relocating: Arc::new(tokio::sync::RwLock::new(())),
                    stopping: std::sync::atomic::AtomicBool::new(false),
                    outlook_calendar_at: Mutex::new(HashMap::new()),
                    watchers: Mutex::new(HashMap::new()),
                    refresh_waiting: Mutex::new(HashSet::new()),
                    refresh_turn: Mutex::new(HashMap::new()),
                    setup_attempt: std::sync::atomic::AtomicU64::new(0),
                });
                rt.block_on(engine.run(cmd_rx));
                rt.shutdown_timeout(Duration::from_secs(5));
                info!("engine stopped");
            })
            .expect("spawn engine thread");
        EngineHandle { commands: cmd_tx, events: ev_rx, thread: Some(thread) }
    }

    async fn run(self: Arc<Self>, commands: Receiver<Command>) {
        info!(interval = ?self.cfg.sync_interval, "engine started");
        let store = self.cfg.store.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(e) = crate::search::index_pending(&store) {
                warn!(error = %e, "search indexing stopped");
            }
            let before = chrono::Utc::now().timestamp() - WEB_IMAGE_KEEP_DAYS * 86_400;
            match store.web_images_forget_before(before) {
                Ok(n) => debug!(removed = n, "old web pictures forgotten"),
                Err(e) => warn!(error = %e, "could not forget old web pictures"),
            }
        });
        if let Some(updates) = self.cfg.updates.clone() {
            let events = self.events.clone();
            tokio::spawn(async move {
                loop {
                    match crate::update::find(&crate::update::WebGet, &updates).await {
                        Ok(Some(offer)) => {
                            let _ = events.send(Event::UpdateAvailable { version: offer.version }).await;
                        }
                        Ok(None) => {}
                        Err(e) => warn!(error = %e, "update check failed"),
                    }
                    tokio::time::sleep(updates.interval).await;
                }
            });
        }
        let outbox = tokio::spawn(self.clone().run_outbox());
        // The app asks for a sync at startup itself, so the first tick waits a full period.
        let timer = |every: Duration| {
            let mut t = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
            t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            t
        };
        let mut ticker = self.cfg.sync_interval.map(timer);
        loop {
            let cmd = match &mut ticker {
                Some(t) => tokio::select! {
                    _ = t.tick() => Command::SyncAll,
                    c = commands.recv() => c.unwrap_or(Command::Shutdown),
                },
                None => commands.recv().await.unwrap_or(Command::Shutdown),
            };
            debug!(cmd = %cmd.summary(), "engine command");
            match cmd {
                Command::Shutdown => {
                    // A message that is going out right now gets time to finish:
                    // cut off, it would wait for the user at the next start.
                    self.stopping.store(true, std::sync::atomic::Ordering::SeqCst);
                    // The same for a move or delete that is at the mail server right now:
                    // cut off, the mail is gone here and comes back at the next sync.
                    // Both share one wait, so closing never takes longer than before.
                    let finish = async {
                        let _sent = self.outbox_busy.lock().await;
                        let _moved = self.relocating.write().await;
                    };
                    if tokio::time::timeout(self.cfg.outbox.finish_on_close, finish).await.is_err() {
                        warn!("closing while a message, a move or a delete is still on its way");
                    }
                    outbox.abort();
                    for (_, watch) in self.watchers.lock().unwrap().drain() {
                        watch.abort();
                    }
                    self.pool.close_all().await;
                    break;
                }
                Command::SyncAll => match self.cfg.store.list_accounts() {
                    Ok(accounts) => {
                        for a in accounts {
                            self.clone().spawn_sync(a.id);
                        }
                    }
                    Err(e) => error!(error = %e, "could not list accounts"),
                },
                Command::SyncAccount(id) => {
                    // Asked for by the user: Outlook calendars are read too, however recent.
                    self.outlook_calendar_at.lock().unwrap().remove(&id);
                    self.clone().spawn_sync(id)
                }
                Command::SetSyncInterval(every) => {
                    info!(interval = ?every, "sync interval changed");
                    ticker = every.filter(|d| !d.is_zero()).map(timer);
                }
                Command::DownloadUpdate => {
                    let me = self.clone();
                    tokio::spawn(async move {
                        let ev = match &me.cfg.updates {
                            None => Event::UpdateFailed { error: "updates are off in this build".into() },
                            Some(cfg) => match crate::update::download(&crate::update::WebGet, cfg).await {
                                Ok(r) => Event::UpdateReady { version: r.version, path: r.path },
                                Err(e) => {
                                    warn!(error = %e, "update download failed");
                                    Event::UpdateFailed { error: e.to_string() }
                                }
                            },
                        };
                        let _ = me.events.send(ev).await;
                    });
                }
                Command::AddAccount { config, password } => {
                    let me = self.clone();
                    let attempt = self.next_setup_attempt();
                    tokio::spawn(async move {
                        let result = me.setup().add(config, password).await;
                        match result {
                            Ok(account) => {
                                let _ = me.events.send(Event::AccountAdded { account }).await;
                                me.clone().spawn_sync(account);
                            }
                            Err(e) if !me.is_newest_setup_attempt(attempt) => {
                                info!(error = %e, "an older sign-in attempt ended; a newer one is running");
                            }
                            Err(e) => {
                                warn!(error = %e, "adding account failed");
                                let _ = me
                                    .events
                                    .send(Event::AccountSetupFailed { account: None, error: e.to_string() })
                                    .await;
                            }
                        }
                    });
                }
                Command::SignIn { account, password, servers } => {
                    let me = self.clone();
                    let attempt = self.next_setup_attempt();
                    tokio::spawn(async move {
                        let result = me.setup().sign_in(account, password, servers).await;
                        match result {
                            Ok(()) => {
                                me.forget_connections(account).await;
                                // The watch may have given up on the old sign-in; the sync below starts a new one.
                                me.stop_watching(account);
                                let _ = me.events.send(Event::SignedIn { account }).await;
                                me.hurry_outbox(account, true);
                                me.clone().spawn_sync(account);
                            }
                            Err(e) if !me.is_newest_setup_attempt(attempt) => {
                                info!(%account, error = %e, "an older sign-in attempt ended; a newer one is running");
                            }
                            Err(e) => {
                                warn!(%account, error = %e, "sign-in failed");
                                let _ = me
                                    .events
                                    .send(Event::AccountSetupFailed { account: Some(account), error: e.to_string() })
                                    .await;
                            }
                        }
                    });
                }
                Command::RemoveAccount(account) => {
                    self.stop_watching(account);
                    self.forget_connections(account).await;
                    let ev = match self.setup().remove(account) {
                        Ok(()) => Event::AccountRemoved { account },
                        Err(e) => Event::AccountSetupFailed { account: Some(account), error: e.to_string() },
                    };
                    let _ = self.events.send(ev).await;
                }
                Command::Send { account, draft, source } => {
                    let me = self.clone();
                    tokio::spawn(async move {
                        let queued = match me.check_sender(account, &draft) {
                            Err(e) => Err(e),
                            Ok(()) => me.pool.check_outgoing(account, &draft).await,
                        };
                        let queued = match queued {
                            Ok(()) => me.cfg.store.outbox_add(account, &draft, source.as_deref()).map_err(Into::into),
                            Err(e) => Err(e),
                        };
                        match queued {
                            Ok(id) => {
                                let _ = me.events.send(Event::SendQueued { account, id }).await;
                                me.outbox_wake.notify_one();
                            }
                            Err(e) => {
                                let e: crate::EngineError = e;
                                warn!(%account, error = %e, "message not accepted for sending");
                                let ev = Event::SendFailed { account, error: e.to_string(), kept: Kept::No };
                                let _ = me.events.send(ev).await;
                            }
                        }
                    });
                }
                Command::SendOutbox => self.outbox_wake.notify_one(),
                Command::SaveDraftOnServer { account, draft, token } => self.clone().keep_draft(account, *draft, token),
                Command::DeleteDraftOnServer { account, token } => self.clone().drop_draft(account, token),
                Command::Move { messages, to } => {
                    let account = self.cfg.store.folder(to).map(|f| f.account_id).ok();
                    let me = self.clone();
                    let busy = self.relocating.clone().read_owned().await;
                    tokio::spawn(async move {
                        let result = me.pool.move_messages(&messages, to).await;
                        drop(busy);
                        me.after_relocate(account, messages.len(), vec![to], result).await;
                    });
                }
                Command::Delete(messages) => {
                    let from = messages.first().and_then(|m| self.cfg.store.message_location(*m).ok());
                    let account = from.as_ref().map(|l| l.account);
                    // Mail lands in Trash, unless it was deleted from Trash itself.
                    let trash = account
                        .and_then(|a| self.folder_with_role(a, FolderRole::Trash))
                        .filter(|t| from.as_ref().is_none_or(|l| l.folder != *t));
                    let me = self.clone();
                    let busy = self.relocating.clone().read_owned().await;
                    tokio::spawn(async move {
                        let result = me.pool.delete_messages(&messages).await;
                        drop(busy);
                        me.after_relocate(account, messages.len(), trash.into_iter().collect(), result).await;
                    });
                }
                Command::SaveEvent(draft) => {
                    let me = self.clone();
                    tokio::spawn(async move {
                        let cfg = &me.cfg;
                        let result = crate::calendar::save_event(
                            &cfg.store,
                            cfg.backend.as_ref(),
                            cfg.credentials.as_ref(),
                            &draft,
                        )
                        .await;
                        me.after_event_write(result, false).await;
                    });
                }
                Command::DeleteEvent { calendar, url } => {
                    let me = self.clone();
                    tokio::spawn(async move {
                        let cfg = &me.cfg;
                        let result = crate::calendar::delete_event(
                            &cfg.store,
                            cfg.backend.as_ref(),
                            cfg.credentials.as_ref(),
                            calendar,
                            &url,
                        )
                        .await;
                        me.after_event_write(result, true).await;
                    });
                }
                Command::RunRules(folder) => {
                    let me = self.clone();
                    tokio::spawn(async move {
                        let ev = match crate::rules::on_folder(&me.cfg.store, &me.pool, folder).await {
                            Ok(r) => {
                                if let Ok(f) = me.cfg.store.folder(folder) {
                                    me.clone().spawn_refresh(f.account_id, r.refresh);
                                }
                                Event::RulesRan { folder, acted: r.acted, error: None }
                            }
                            Err(e) => {
                                warn!(%folder, error = %e, "running the rules failed");
                                Event::RulesRan { folder, acted: 0, error: Some(e.to_string()) }
                            }
                        };
                        let _ = me.events.send(ev).await;
                    });
                }
                Command::Unsubscribe { message, url } => {
                    let me = self.clone();
                    tokio::spawn(async move {
                        let error = match me.cfg.backend.unsubscribe_one_click(&url).await {
                            Ok(()) => {
                                info!(message_id = message.0, "one-click unsubscribe sent");
                                None
                            }
                            Err(e) => {
                                warn!(message_id = message.0, error = %e, "one-click unsubscribe failed");
                                Some(e.to_string())
                            }
                        };
                        let _ = me.events.send(Event::Unsubscribed { message, error }).await;
                    });
                }
                Command::FetchImages { message, urls } => {
                    let me = self.clone();
                    tokio::spawn(async move {
                        crate::images::fetch_all(&me.cfg.store, me.cfg.backend.as_ref(), &urls).await;
                        let _ = me.events.send(Event::ImagesReady { message }).await;
                    });
                }
                Command::LoadOlder(folder) => {
                    let me = self.clone();
                    tokio::spawn(async move {
                        let cfg = &me.cfg;
                        let result = match cfg.store.folder(folder).and_then(|f| cfg.store.get_account(f.account_id)) {
                            Ok(acc) => {
                                crate::sync::load_older(
                                    &cfg.store,
                                    cfg.backend.as_ref(),
                                    cfg.credentials.as_ref(),
                                    &acc,
                                    folder,
                                    &cfg.sync_options,
                                )
                                .await
                            }
                            Err(e) => Err(e.into()),
                        };
                        let ev = match result {
                            Ok(r) => Event::OlderLoaded { folder, loaded: r.loaded, remaining: r.remaining },
                            Err(e) => {
                                warn!(%folder, error = %e, "loading older mail failed");
                                Event::OlderFailed { folder, error: e.to_string() }
                            }
                        };
                        let _ = me.events.send(ev).await;
                    });
                }
                Command::FetchBody(message) => {
                    let me = self.clone();
                    tokio::spawn(async move {
                        let ev = match me.pool.fetch_body(message).await {
                            Ok(()) => Event::BodyReady { message },
                            Err(e) => {
                                warn!(message_id = message.0, error = %e, "body fetch failed");
                                Event::BodyFailed { message, error: e.to_string() }
                            }
                        };
                        let _ = me.events.send(ev).await;
                    });
                }
                Command::SetFlagsMany { messages, change } => {
                    let me = self.clone();
                    tokio::spawn(async move {
                        let report = me.pool.set_flags_many(&messages, change).await;
                        let error = report.error.map(|e| e.to_string());
                        let _ = me.events.send(Event::FlagsChanged { changed: report.changed, error }).await;
                    });
                }
                Command::MarkFolderRead(folder) => {
                    let me = self.clone();
                    tokio::spawn(async move {
                        let report = me.pool.mark_folder_read(folder).await;
                        let error = report.error.map(|e| e.to_string());
                        let _ = me.events.send(Event::FlagsChanged { changed: report.changed, error }).await;
                    });
                }
                Command::EmptyFolder(folder) => {
                    let account = self.cfg.store.folder(folder).map(|f| f.account_id).ok();
                    let me = self.clone();
                    tokio::spawn(async move {
                        match me.pool.empty_folder(folder).await {
                            Ok((account, count)) => {
                                let _ = me.events.send(Event::FolderEmptied { account, count }).await;
                            }
                            Err(e) => {
                                warn!(%folder, error = %e, "emptying the folder failed");
                                let _ = me.events.send(Event::RelocateFailed { error: e.to_string() }).await;
                                // The list was cleared before the server said no: a sync brings the mail back.
                                if let Some(account) = account {
                                    me.spawn_sync(account);
                                }
                            }
                        }
                    });
                }
                Command::CreateFolder { account, parent, name } => {
                    let me = self.clone();
                    tokio::spawn(async move {
                        let result = me.pool.create_folder(account, parent, &name).await;
                        me.after_folder_edit(result.map(|edit| (account, edit, None))).await;
                    });
                }
                Command::RenameFolder { folder, name } => {
                    let me = self.clone();
                    tokio::spawn(async move {
                        let result = me.pool.rename_folder(folder, &name).await;
                        me.after_folder_edit(result.map(|(account, edit)| (account, edit, None))).await;
                    });
                }
                Command::DeleteFolder(folder) => {
                    let me = self.clone();
                    tokio::spawn(async move {
                        let result = me.pool.delete_folder(folder).await;
                        me.after_folder_edit(result).await;
                    });
                }
                Command::SetFlags { message, change } => {
                    let me = self.clone();
                    tokio::spawn(async move {
                        match me.pool.set_flags(message, change).await {
                            Ok(flags) => {
                                let _ = me.events.send(Event::FlagsUpdated { message, flags }).await;
                            }
                            Err(e) => {
                                if let Ok(flags) = me.cfg.store.message_flags(message) {
                                    let _ = me.events.send(Event::FlagsUpdated { message, flags }).await;
                                }
                                let _ = me.events.send(Event::ActionFailed { message, error: e.to_string() }).await;
                            }
                        }
                    });
                }
            }
        }
    }

    async fn after_folder_edit(
        self: Arc<Self>,
        result: Result<(AccountId, FolderEdit, Option<FolderId>), crate::EngineError>,
    ) {
        match result {
            Ok((account, edit, landed_in)) => {
                let _ = self.events.send(Event::FolderEdited { account, edit }).await;
                // Mail of a deleted folder went to Trash: show it there.
                self.spawn_refresh(account, landed_in.into_iter().collect());
            }
            Err(e) => {
                warn!(error = %e, "folder change failed");
                let _ = self.events.send(Event::FolderEditFailed { error: e.to_string() }).await;
            }
        }
    }

    async fn after_relocate(
        self: Arc<Self>,
        account: Option<AccountId>,
        count: usize,
        landed_in: Vec<FolderId>,
        result: Result<AccountId, crate::EngineError>,
    ) {
        match result {
            Ok(account) => {
                let _ = self.events.send(Event::Relocated { account, count }).await;
                // The source folders are already right locally; only the folder the
                // mail landed in needs a look.
                self.spawn_refresh(account, landed_in);
            }
            Err(e) => {
                warn!(error = %e, "move/delete failed");
                let _ = self.events.send(Event::RelocateFailed { error: e.to_string() }).await;
                // The mail left the list before the server said no: a full sync brings it back.
                if let Some(account) = account {
                    self.spawn_sync(account);
                }
            }
        }
    }

    pub(crate) fn folder_with_role(&self, account: AccountId, role: FolderRole) -> Option<FolderId> {
        self.cfg.store.list_folders(account).ok()?.into_iter().find(|f| f.role == Some(role)).map(|f| f.id)
    }

    /// Sync just these folders in the background, then tell the UI to reload.
    pub(crate) fn spawn_refresh(self: Arc<Self>, account: AccountId, folders: Vec<FolderId>) {
        self.spawn_refresh_try(account, folders, true);
    }

    fn spawn_refresh_try(self: Arc<Self>, account: AccountId, folders: Vec<FolderId>, first_try: bool) {
        // A folder that already waits for its look will show this change too.
        let folders: Vec<FolderId> = {
            let mut waiting = self.refresh_waiting.lock().unwrap();
            folders.into_iter().filter(|f| waiting.insert((account, *f))).collect()
        };
        if folders.is_empty() {
            return;
        }
        tokio::spawn(async move {
            if !first_try {
                tokio::time::sleep(REFRESH_AGAIN_AFTER).await;
            }
            let turn = self.refresh_turn.lock().unwrap().entry(account).or_default().clone();
            let turn = turn.lock().await;
            // From here on a new change to these folders needs a look of its own.
            {
                let mut waiting = self.refresh_waiting.lock().unwrap();
                for folder in &folders {
                    waiting.remove(&(account, *folder));
                }
            }
            // A single folder that failed is logged where it happened.
            let looked = self.pool.refresh_folders(account, &folders, &self.cfg.sync_options).await;
            drop(turn);
            let _ = self.events.send(Event::FoldersRefreshed { account }).await;
            // Several deletes may count on this one look: the folders that lost their
            // connection are tried once more a little later. Quietly; the next sync shows
            // them anyway.
            let again = match looked {
                // `report.new_mail` is left alone on purpose: what is new in the folder is
                // mostly the mail the user just moved there, and that is no news. A mail
                // that arrived in the same moment is in the list, only without a notice.
                Ok(report) => report.lost_folders,
                Err(e) if e.connection_lost() => {
                    warn!(%account, error = %e, "folder refresh failed");
                    folders
                }
                Err(e) => {
                    warn!(%account, error = %e, "folder refresh failed, the next sync will show it");
                    Vec::new()
                }
            };
            if first_try && !again.is_empty() {
                debug!(%account, count = again.len(), "trying the look at these folders once more");
                self.spawn_refresh_try(account, again, false);
            }
        });
    }

    /// Start the account's inbox watch unless one is running.
    fn ensure_watching(&self, account: AccountId) {
        let Some(options) = self.cfg.watch.clone() else { return };
        let mut watchers = self.watchers.lock().unwrap();
        if watchers.get(&account).is_some_and(|w| !w.is_finished()) {
            return;
        }
        let watcher = crate::watch::Watcher {
            store: self.cfg.store.clone(),
            backend: self.cfg.backend.clone(),
            credentials: self.cfg.credentials.clone(),
            sync_options: self.cfg.sync_options.clone(),
            options,
            events: self.events.clone(),
            rules: self.pool.clone(),
        };
        watchers.insert(account, tokio::spawn(watcher.run(account)));
    }

    fn stop_watching(&self, account: AccountId) {
        if let Some(watch) = self.watchers.lock().unwrap().remove(&account) {
            watch.abort();
            debug!(%account, "inbox watch ended");
        }
    }

    fn next_setup_attempt(&self) -> u64 {
        self.setup_attempt.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
    }

    fn is_newest_setup_attempt(&self, attempt: u64) -> bool {
        self.setup_attempt.load(std::sync::atomic::Ordering::SeqCst) == attempt
    }

    fn setup(&self) -> AccountSetup<'_> {
        AccountSetup {
            store: &self.cfg.store,
            backend: self.cfg.backend.as_ref(),
            secrets: self.cfg.secrets.as_ref(),
            authorizer: self.cfg.authorizer.as_ref(),
            credentials: self.cfg.credentials.as_ref(),
        }
    }

    /// Tell the UI, then sync the calendar so it holds the server's copy.
    async fn after_event_write(&self, result: Result<AccountId, EngineError>, deleted: bool) {
        match result {
            Ok(account) => {
                let _ = self.events.send(Event::EventSaved { account, deleted }).await;
                if let Some(ev) = self.sync_calendars(account).await {
                    let _ = self.events.send(ev).await;
                }
            }
            Err(e) => {
                let needs_sign_in = e.needs_sign_in();
                warn!(error = %e, needs_sign_in, "event change failed");
                let _ = self.events.send(Event::EventFailed { error: e.to_string(), needs_sign_in }).await;
            }
        }
    }

    /// Contacts sync after calendars, at most every half hour.
    async fn sync_contacts(&self, account: AccountId) -> Option<Event> {
        let acc = self.cfg.store.get_account(account).ok()?;
        let now =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        match crate::contacts::sync_contacts_at(
            &self.cfg.store,
            self.cfg.backend.as_ref(),
            self.cfg.credentials.as_ref(),
            &acc,
            now,
        )
        .await
        {
            Ok(Some(report)) => Some(Event::ContactsSynced { account, changed: report.fetched + report.removed > 0 }),
            Ok(None) => None,
            Err(e) => {
                let needs_sign_in = e.needs_sign_in();
                warn!(%account, error = %e, needs_sign_in, "contact sync failed");
                Some(Event::ContactsFailed { account, error: e.to_string(), needs_sign_in })
            }
        }
    }

    /// Calendars sync right after mail, on the same schedule.
    async fn sync_calendars(&self, account: AccountId) -> Option<Event> {
        let acc = self.cfg.store.get_account(account).ok()?;
        match crate::calendar::sync_calendars(
            &self.cfg.store,
            self.cfg.backend.as_ref(),
            self.cfg.credentials.as_ref(),
            &acc,
        )
        .await
        {
            Ok(Some(report)) => Some(Event::CalendarSynced { account, changed: report.changed() }),
            Ok(None) => None,
            Err(e) => {
                let needs_sign_in = e.needs_sign_in();
                warn!(%account, error = %e, needs_sign_in, "calendar sync failed");
                Some(Event::CalendarFailed { account, error: e.to_string(), needs_sign_in })
            }
        }
    }

    /// Close the account's connections and forget what the engine knew about its
    /// last sign-in (after a new sign-in or removal).
    async fn forget_connections(&self, account: AccountId) {
        self.pool.forget(account).await;
        self.outlook_calendar_at.lock().unwrap().remove(&account);
    }

    pub(crate) fn spawn_sync(self: Arc<Self>, account: AccountId) {
        if !self.running.lock().unwrap().insert(account) {
            debug!(%account, "sync already running, skipped");
            return;
        }
        tokio::spawn(async move {
            // Frees the account's slot however this task ends, so one bad sync
            // can never block all later syncs of the account.
            let slot = SyncSlot { running: &self.running, account };
            let _ = self.events.send(Event::SyncStarted { account }).await;
            let crashed = std::panic::AssertUnwindSafe(self.sync_once(account)).catch_unwind().await.is_err();
            // Free the slot before telling anyone, so "try again" right after the report is not skipped.
            drop(slot);
            if crashed {
                error!(%account, "sync crashed");
                let error = "sync stopped unexpectedly; the log has the details".to_string();
                let _ = self.events.send(Event::SyncFailed { account, error, needs_sign_in: false }).await;
            }
        });
    }

    /// One full round for an account: mail, then calendars and contacts.
    async fn sync_once(self: &Arc<Self>, account: AccountId) {
        let mut new_mail = Vec::new();
        let event = match self.cfg.store.get_account(account) {
            Ok(acc) => {
                let mut ticket = self.pool.take_for_sync(account).await;
                let kept = ticket.session.take();
                let (result, session) = sync_account_kept(
                    &self.cfg.store,
                    self.cfg.backend.as_ref(),
                    self.cfg.credentials.as_ref(),
                    &acc,
                    &self.cfg.sync_options,
                    kept,
                )
                .await;
                if let Some(s) = session {
                    self.pool.keep_for_sync(account, ticket, s).await;
                }
                match result {
                    Ok(mut report) => {
                        new_mail = std::mem::take(&mut report.new_mail);
                        Event::SyncFinished { account, report }
                    }
                    Err(e) => {
                        let needs_sign_in = e.needs_sign_in();
                        error!(%account, error = %e, needs_sign_in, "sync failed");
                        Event::SyncFailed { account, error: e.to_string(), needs_sign_in }
                    }
                }
            }
            Err(e) => Event::SyncFailed { account, error: e.to_string(), needs_sign_in: false },
        };
        let mail_ok = matches!(event, Event::SyncFinished { .. });
        let _ = self.events.send(event).await;
        if !new_mail.is_empty() {
            let (keep, report) = crate::rules::on_new_mail(&self.cfg.store, &self.pool, account, new_mail).await;
            if report.acted > 0 {
                let _ = self.events.send(Event::FoldersRefreshed { account }).await;
            }
            self.clone().spawn_refresh(account, report.refresh);
            new_mail = keep;
        }
        if !new_mail.is_empty() {
            let _ = self.events.send(Event::NewMail { account, mail: new_mail }).await;
        }
        if mail_ok {
            // The server can be reached: mail that waited for a connection goes out now.
            self.hurry_outbox(account, false);
            self.ensure_watching(account);
            let outlook = self
                .cfg
                .store
                .get_account(account)
                .is_ok_and(|a| a.config.provider == rustle_domain::Provider::Microsoft);
            let last = self.outlook_calendar_at.lock().unwrap().get(&account).copied();
            if outlook_calendar_due(outlook, last, std::time::Instant::now()) {
                if let Some(ev) = self.sync_calendars(account).await {
                    if outlook && matches!(ev, Event::CalendarSynced { .. }) {
                        self.outlook_calendar_at.lock().unwrap().insert(account, std::time::Instant::now());
                    }
                    let _ = self.events.send(ev).await;
                }
            } else {
                debug!(%account, "outlook calendars read recently, skipped");
            }
            if let Some(ev) = self.sync_contacts(account).await {
                let _ = self.events.send(ev).await;
            }
        }
    }
}

/// Outlook calendars have no cheap "anything changed?" mark, so each look downloads
/// every event of 545 days. The timed sync does that at most this often; a change
/// made in Rustle still reads the calendar at once.
const OUTLOOK_CALENDAR_EVERY: Duration = Duration::from_secs(30 * 60);

/// Should this mail sync also read the account's calendars? CalDAV servers say
/// cheaply whether anything changed, so they are always asked.
fn outlook_calendar_due(outlook: bool, last: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    !outlook || last.is_none_or(|t| now.saturating_duration_since(t) >= OUTLOOK_CALENDAR_EVERY)
}

/// Marks an account as "sync running" until dropped.
struct SyncSlot<'a> {
    running: &'a Mutex<HashSet<AccountId>>,
    account: AccountId,
}

impl Drop for SyncSlot<'_> {
    fn drop(&mut self) {
        self.running.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.account);
    }
}

#[cfg(test)]
mod calendar_pace_tests {
    use super::*;

    /// Speed: Outlook calendars were downloaded in full (545 days) every 5 minutes.
    #[test]
    fn outlook_calendars_are_read_at_most_every_half_hour() {
        let start = std::time::Instant::now();
        let minutes = |m: u64| start + Duration::from_secs(m * 60);
        assert!(outlook_calendar_due(true, None, start), "the first sync reads them");
        assert!(!outlook_calendar_due(true, Some(start), minutes(5)));
        assert!(!outlook_calendar_due(true, Some(start), minutes(29)));
        assert!(outlook_calendar_due(true, Some(start), minutes(30)));
        assert!(outlook_calendar_due(false, Some(start), minutes(5)), "CalDAV is cheap to ask");
    }
}
