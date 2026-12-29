//! [`Mailbox`], the one object the app holds: opening the encrypted store, running the
//! engine while the app is open, the lists, and what can be done with mail.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use rustle_accounts::{
    BrowserAuthorizer, OAuthSource, SecretStore, StoredCredentials, oauth::OpenBrowser, preset, presets::guess_provider,
};
use rustle_domain::{AccountId, FolderId, FolderRole, MessageId, Provider};
use rustle_engine::{
    Command, Engine, EngineConfig, EngineHandle, Event, FlagChange, ImapBackend, Kept, MailBackend, SyncOptions,
    WatchOptions,
};
use rustle_storage::ATTACHMENT_NAMES;
use rustle_storage::paths::AppPaths;
use rustle_storage::{ListOrder, QuickFilter, Store, Vault};
use rustle_telemetry::{Telemetry, TelemetryOptions};
use tracing::{info, warn};

use crate::CoreError;
use crate::events::{CoreListener, Events, SYNC_EVERY};
use crate::prefetch;
use crate::reading::Opened;
use crate::secrets::{Keystore, PhoneSecrets};
use crate::types::{AccountInfo, Filter, FolderInfo, MailList, MailRow, Servers, SyncStatus};

/// How many of the newest messages of a folder the first sync fetches.
const FIRST_SYNC_WINDOW: usize = 500;

#[derive(uniffi::Object)]
pub struct Mailbox {
    /// The app's own connection, so lists do not wait for a sync.
    pub(crate) store: Store,
    engine: Mutex<Option<EngineHandle>>,
    pub(crate) events: Arc<Events>,
    pub(crate) sending: tokio::sync::Mutex<()>,
    pub(crate) secrets: Arc<dyn SecretStore>,
    pub(crate) oauth_file: PathBuf,
    /// The pictures of the mail that was opened last.
    pub(crate) opened: Mutex<Option<Opened>>,
}

static TELEMETRY: Mutex<Option<Telemetry>> = Mutex::new(None);

/// The same log files as on the desktop, started once per process.
fn start_logs(paths: &AppPaths) {
    let mut slot = TELEMETRY.lock().unwrap_or_else(PoisonError::into_inner);
    if slot.is_none() {
        *slot = Some(rustle_telemetry::init(TelemetryOptions {
            log_dir: Some(paths.log_dir()),
            file_prefix: "rustle-android".into(),
            console: false,
            ..Default::default()
        }));
    }
}

fn phone_browser(listener: Arc<dyn CoreListener>) -> OpenBrowser {
    Arc::new(move |url| match listener.open_browser(url.to_owned()) {
        true => Ok(()),
        false => Err("this phone has no browser Rustle can open".into()),
    })
}

#[uniffi::export]
impl Mailbox {
    /// Open the mailbox kept in `data_dir` (the app's private files folder) and start
    /// syncing. Call `shutdown` when the app leaves the screen.
    #[uniffi::constructor]
    pub fn open(
        data_dir: String,
        secrets: Arc<dyn PhoneSecrets>,
        listener: Arc<dyn CoreListener>,
    ) -> Result<Arc<Self>, CoreError> {
        let paths = AppPaths::in_dir(PathBuf::from(data_dir));
        start_logs(&paths);
        Self::open_with(&paths, secrets, listener, Arc::new(ImapBackend), FIRST_SYNC_WINDOW)
    }

    /// Stop the engine; waiting calls end with an error. To sync again, open a new one.
    /// (Not called `close`: a Kotlin object already has that.)
    pub fn shutdown(&self) {
        let engine = self.engine.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(engine) = engine {
            engine.shutdown();
            info!("mailbox closed");
        }
        self.events.close();
    }

    pub fn status(&self) -> SyncStatus {
        self.events.status()
    }

    pub fn accounts(&self) -> Result<Vec<AccountInfo>, CoreError> {
        let colours = self.colours()?;
        let mut accounts: Vec<AccountInfo> = self.store.list_accounts()?.iter().map(AccountInfo::from).collect();
        for account in &mut accounts {
            account.colour = colours.get(&account.email).cloned();
            account.signature = self.store.signature(AccountId(account.id))?;
            account.needs_sign_in = self.events.needs_sign_in(AccountId(account.id));
        }
        Ok(accounts)
    }

    pub fn folders(&self, account: i64) -> Result<Vec<FolderInfo>, CoreError> {
        Ok(self.store.list_folders(AccountId(account))?.iter().map(FolderInfo::from).collect())
    }

    /// The newest `limit` mails of a folder, or of every Inbox together without one.
    pub fn mails(&self, folder: Option<i64>, filter: Filter, limit: u32) -> Result<MailList, CoreError> {
        let folders = self.scope(folder)?;
        let quick = QuickFilter {
            unread: filter == Filter::Unread,
            flagged: filter == Filter::Flagged,
            attachments: filter == Filter::HasFiles,
            ..Default::default()
        };
        self.wake_snoozed();
        let ids: Vec<FolderId> = folders.iter().map(|f| f.id).collect();
        let found = self.store.list_messages_in(&ids, &quick, ListOrder::default(), limit.saturating_add(1))?;
        let more_here = found.len() > limit as usize;
        let mut more_on_server = false;
        for id in &ids {
            more_on_server |= self.store.older_on_server(*id)? > 0;
        }
        let role = |id: FolderId| folders.iter().find(|f| f.id == id).and_then(|f| f.role);
        let mut rows: Vec<MailRow> =
            found.iter().take(limit as usize).map(|m| MailRow::new(m, role(m.folder_id))).collect();
        self.add_previews(&mut rows)?;
        Ok(MailList { rows, unread: folders.iter().map(|f| f.unread).sum(), has_more: more_here || more_on_server })
    }

    pub fn sync_now(&self) -> Result<(), CoreError> {
        self.send(Command::SyncAll)
    }

    /// Fetch the next batch of mail older than what the folder holds, or every Inbox
    /// without one. A folder that is already being fetched is not asked again.
    pub fn load_older(&self, folder: Option<i64>) -> Result<(), CoreError> {
        for folder in self.scope(folder)? {
            if self.store.older_on_server(folder.id)? == 0 || !self.events.start_older(folder.id) {
                continue;
            }
            if let Err(e) = self.send(Command::LoadOlder(folder.id)) {
                self.events.end_older(folder.id);
                return Err(e);
            }
        }
        Ok(())
    }

    pub fn set_read(&self, ids: Vec<i64>, read: bool) -> Result<(), CoreError> {
        self.set_flags(ids, FlagChange { seen: Some(read), flagged: None, answered: None, tag: None })
    }

    pub fn set_flagged(&self, ids: Vec<i64>, flagged: bool) -> Result<(), CoreError> {
        self.set_flags(ids, FlagChange { seen: None, flagged: Some(flagged), answered: None, tag: None })
    }

    /// Move to Trash.
    pub fn delete(&self, ids: Vec<i64>) -> Result<(), CoreError> {
        self.send(Command::Delete(ids.into_iter().map(MessageId).collect()))
    }

    /// The servers that go with an address, when Rustle knows the provider.
    pub fn find_servers(&self, address: String) -> Option<Servers> {
        let address = address.trim();
        let provider = guess_provider(address);
        if provider == Provider::Custom {
            return None;
        }
        let config = preset(provider, address, "");
        Some(Servers { imap: config.imap.into(), smtp: config.smtp.into() })
    }
}

/// Enough for two lines on a wide phone.
const PREVIEW_CHARS: usize = 200;

/// The first words of a mail for the list, without what it quotes and without the names of its files.
pub(crate) fn preview_of(text: &str) -> String {
    let own = text.split(ATTACHMENT_NAMES).next().unwrap_or_default();
    let mut out = String::new();
    let mut length = 0;
    for word in own.lines().filter(|l| !l.trim_start().starts_with('>')).flat_map(str::split_whitespace) {
        if !out.is_empty() {
            out.push(' ');
            length += 1;
        }
        out.extend(word.chars().take(PREVIEW_CHARS - length.min(PREVIEW_CHARS)));
        length += word.chars().count();
        if length >= PREVIEW_CHARS {
            break;
        }
    }
    out
}

pub(crate) fn closed() -> CoreError {
    CoreError::new("Rustle is closing.")
}

impl Mailbox {
    pub(crate) fn add_previews(&self, rows: &mut [MailRow]) -> Result<(), CoreError> {
        let ids: Vec<MessageId> = rows.iter().map(|r| MessageId(r.id)).collect();
        let texts = self.store.body_starts(&ids)?;
        for row in rows {
            if let Some(text) = texts.get(&MessageId(row.id)) {
                row.preview = preview_of(text);
            }
        }
        Ok(())
    }

    pub(crate) fn open_with(
        paths: &AppPaths,
        secrets: Arc<dyn PhoneSecrets>,
        listener: Arc<dyn CoreListener>,
        backend: Arc<dyn MailBackend>,
        window: usize,
    ) -> Result<Arc<Self>, CoreError> {
        let keystore = Arc::new(Keystore(secrets));
        let db = paths.db_path();
        let key = Vault::new(keystore.as_ref())
            .open_without_password_for(&db)
            .map_err(CoreError::new)?
            .ok_or_else(|| CoreError::new("The mail on this phone is locked with a password."))?;
        let store = Store::open(&db, &key)?;
        let engine_store = Store::open(&db, &key)?;
        let secrets: Arc<dyn SecretStore> = keystore;
        let own_secrets = secrets.clone();
        let oauth = OAuthSource::File(paths.oauth_clients());
        let engine = Engine::start(EngineConfig {
            store: engine_store,
            backend,
            credentials: Arc::new(StoredCredentials::new(secrets.clone(), oauth.clone())),
            secrets,
            authorizer: Arc::new(BrowserAuthorizer::new(oauth).with_browser(phone_browser(listener.clone()))),
            sync_interval: Some(SYNC_EVERY),
            sync_options: SyncOptions { initial_window: window, ..Default::default() },
            updates: None,
            watch: Some(WatchOptions::default()),
            outbox: Default::default(),
        });
        let events = Arc::new(Events::new(listener));
        let incoming = engine.events.clone();
        engine.send(Command::SyncAll);
        let mailbox = Arc::new(Self {
            store,
            engine: Mutex::new(Some(engine)),
            events: events.clone(),
            sending: Default::default(),
            secrets: own_secrets,
            oauth_file: paths.oauth_clients(),
            opened: Mutex::default(),
        });
        let weak = Arc::downgrade(&mailbox);
        let (synced, rounds) = std::sync::mpsc::channel();
        let ahead = Arc::downgrade(&mailbox);
        std::thread::Builder::new()
            .name("rustle-ahead".into())
            .spawn(move || prefetch::run(ahead, rounds))
            .map_err(CoreError::new)?;
        std::thread::Builder::new()
            .name("rustle-events".into())
            .spawn(move || {
                while let Ok(event) = incoming.recv_blocking() {
                    let unsent = matches!(event, Event::OutboxChanged | Event::SendFailed { kept: Kept::Stopped, .. });
                    let new_mail = matches!(event, Event::SyncFinished { .. } | Event::OlderLoaded { .. });
                    events.handle(event);
                    if new_mail {
                        // The thread only ends when this sender is gone.
                        let _ = synced.send(());
                    }
                    if unsent
                        && let Some(mailbox) = weak.upgrade()
                        && let Err(e) = mailbox.bring_back_stopped()
                    {
                        warn!(error = %e, "could not put unsent mail back in Drafts");
                    }
                }
                events.close();
            })
            .map_err(CoreError::new)?;
        info!("mailbox open");
        Ok(mailbox)
    }

    pub(crate) fn with_engine<T>(&self, use_it: impl FnOnce(&EngineHandle) -> T) -> Result<T, CoreError> {
        self.engine.lock().unwrap_or_else(PoisonError::into_inner).as_ref().map(use_it).ok_or_else(closed)
    }

    pub(crate) fn send(&self, command: Command) -> Result<(), CoreError> {
        let what = command.summary();
        if self.with_engine(|engine| engine.offer(command))? {
            Ok(())
        } else {
            warn!(command = what, "command not taken");
            Err(closed())
        }
    }

    pub(crate) fn set_flags(&self, ids: Vec<i64>, change: FlagChange) -> Result<(), CoreError> {
        let messages = ids.into_iter().map(MessageId).collect();
        self.send(Command::SetFlagsMany { messages, change })
    }

    /// The folders a list is about: the one asked for, or every Inbox together.
    fn scope(&self, folder: Option<i64>) -> Result<Vec<rustle_domain::Folder>, CoreError> {
        Ok(match folder {
            Some(id) => vec![self.store.folder(FolderId(id))?],
            None => self.inboxes()?,
        })
    }

    pub(crate) fn inboxes(&self) -> Result<Vec<rustle_domain::Folder>, CoreError> {
        let mut inboxes = Vec::new();
        for account in self.store.list_accounts()? {
            let folders = self.store.list_folders(account.id)?;
            inboxes.extend(folders.into_iter().filter(|f| f.role == Some(FolderRole::Inbox)));
        }
        Ok(inboxes)
    }
}
