//! [`Mailbox`], the one object the app holds: opening the encrypted store, running the
//! engine while the app is open, the lists, and what can be done with mail.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use rustle_accounts::{
    BrowserAuthorizer, OAuthSource, SecretStore, StoredCredentials, preset, presets::guess_provider,
};
use rustle_domain::{AccountId, AuthKind, FolderId, FolderRole, MessageId, Provider, Secret};
use rustle_engine::setup::SetupAttempt;
use rustle_engine::{
    Command, Engine, EngineConfig, EngineHandle, FlagChange, ImapBackend, MailBackend, SyncOptions, WatchOptions,
};
use rustle_storage::paths::AppPaths;
use rustle_storage::{ListOrder, QuickFilter, Store, Vault};
use rustle_telemetry::{Telemetry, TelemetryOptions};
use tracing::{info, instrument, warn};

use crate::CoreError;
use crate::events::{CoreListener, Events, SYNC_EVERY};
use crate::reading::Opened;
use crate::secrets::{Keystore, PhoneSecrets};
use crate::types::{AccountInfo, Filter, FolderInfo, MailList, MailRow, NewAccount, Servers, SyncStatus};

/// How many of the newest messages of a folder the first sync fetches.
const FIRST_SYNC_WINDOW: usize = 500;

#[derive(uniffi::Object)]
pub struct Mailbox {
    /// The app's own connection, so lists do not wait for a sync.
    pub(crate) store: Store,
    engine: Mutex<Option<EngineHandle>>,
    pub(crate) events: Arc<Events>,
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
        Self::open_with(&paths, secrets, listener, Arc::new(ImapBackend))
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
        Ok(self.store.list_accounts()?.iter().map(AccountInfo::from).collect())
    }

    pub fn folders(&self, account: i64) -> Result<Vec<FolderInfo>, CoreError> {
        Ok(self.store.list_folders(AccountId(account))?.iter().map(FolderInfo::from).collect())
    }

    /// The newest `limit` mails of a folder, or of every Inbox together without one.
    pub fn mails(&self, folder: Option<i64>, filter: Filter, limit: u32) -> Result<MailList, CoreError> {
        let folders = match folder {
            Some(id) => vec![self.store.folder(FolderId(id))?],
            None => self.inboxes()?,
        };
        let quick = QuickFilter {
            unread: filter == Filter::Unread,
            flagged: filter == Filter::Flagged,
            attachments: filter == Filter::HasFiles,
            ..Default::default()
        };
        let ids: Vec<FolderId> = folders.iter().map(|f| f.id).collect();
        let found = self.store.list_messages_in(&ids, &quick, ListOrder::default(), limit.saturating_add(1))?;
        let more_here = found.len() > limit as usize;
        let more_on_server = match folder {
            Some(id) => self.store.older_on_server(FolderId(id))? > 0,
            None => false,
        };
        let role = |id: FolderId| folders.iter().find(|f| f.id == id).and_then(|f| f.role);
        Ok(MailList {
            rows: found.iter().take(limit as usize).map(|m| MailRow::new(m, role(m.folder_id))).collect(),
            unread: folders.iter().map(|f| f.unread).sum(),
            has_more: more_here || more_on_server,
        })
    }

    pub fn sync_now(&self) -> Result<(), CoreError> {
        self.send(Command::SyncAll)
    }

    /// Fetch the next batch of mail older than what the folder holds.
    pub fn load_older(&self, folder: i64) -> Result<(), CoreError> {
        self.send(Command::LoadOlder(FolderId(folder)))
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

    /// Move each mail to its account's Archive (Gmail: All Mail). Nothing moves when
    /// one of the accounts has no such folder.
    pub fn archive(&self, ids: Vec<i64>) -> Result<(), CoreError> {
        let mut moves: Vec<(FolderId, Vec<MessageId>)> = Vec::new();
        for id in ids.into_iter().map(MessageId) {
            let Some(mail) = self.store.message_summary(id)? else { continue };
            let from = self.store.folder(mail.folder_id)?;
            if matches!(from.role, Some(FolderRole::Archive | FolderRole::All)) {
                continue;
            }
            let folders = self.store.list_folders(from.account_id)?;
            let to = [FolderRole::Archive, FolderRole::All]
                .iter()
                .find_map(|role| folders.iter().find(|f| f.role == Some(*role)))
                .ok_or_else(|| CoreError::new("This account has no Archive folder."))?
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

    /// Check the login, save the account and start its first sync. Returns its id.
    #[instrument(skip_all)]
    pub async fn add_account(&self, account: NewAccount) -> Result<i64, CoreError> {
        let email = account.email.trim().to_string();
        let provider = guess_provider(&email);
        if provider == Provider::Custom && (account.imap.is_none() || account.smtp.is_none()) {
            return Err(CoreError::new("Enter the incoming and outgoing server for this address."));
        }
        let mut config = preset(provider, &email, account.name.trim());
        // A password was typed: for Gmail that is an app password.
        config.auth = AuthKind::Password;
        if let Some(imap) = account.imap {
            config.imap = imap.into();
        }
        if let Some(smtp) = account.smtp {
            config.smtp = smtp.into();
        }
        let attempt = SetupAttempt::default();
        let watched = attempt.clone();
        let answer = self.events.wait_for_setup(attempt.clone());
        let command = Command::AddAccount { config, password: Some(Secret::new(account.password)) };
        let taken = self.with_engine(|engine| engine.offer_with_attempt(command, Some(attempt)))?;
        if !taken {
            return Err(closed());
        }
        // Kotlin gives up on the call (the back button): the sign-in stops too.
        let cancel = CancelOnDrop(Some(watched));
        let id = answer.await.map_err(|_| closed())?.map_err(CoreError::new)?;
        cancel.done();
        info!(account = %id, "account added");
        Ok(id.0)
    }

    pub fn remove_account(&self, account: i64) -> Result<(), CoreError> {
        self.send(Command::RemoveAccount(AccountId(account)))
    }
}

struct CancelOnDrop(Option<SetupAttempt>);

impl CancelOnDrop {
    fn done(mut self) {
        self.0 = None;
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(attempt) = self.0.take() {
            // Too late when the account is being saved already; it then stays.
            let stopped = attempt.cancel();
            info!(stopped, "sign-in given up");
        }
    }
}

pub(crate) fn closed() -> CoreError {
    CoreError::new("Rustle is closing.")
}

impl Mailbox {
    pub(crate) fn open_with(
        paths: &AppPaths,
        secrets: Arc<dyn PhoneSecrets>,
        listener: Arc<dyn CoreListener>,
        backend: Arc<dyn MailBackend>,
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
        let oauth = OAuthSource::File(paths.oauth_clients());
        let engine = Engine::start(EngineConfig {
            store: engine_store,
            backend,
            credentials: Arc::new(StoredCredentials::new(secrets.clone(), oauth.clone())),
            secrets,
            // Browser sign-in comes later: Kotlin has to open the page.
            authorizer: Arc::new(BrowserAuthorizer::new(oauth)),
            sync_interval: Some(SYNC_EVERY),
            sync_options: SyncOptions { initial_window: FIRST_SYNC_WINDOW, ..Default::default() },
            updates: None,
            watch: Some(WatchOptions::default()),
            outbox: Default::default(),
        });
        let events = Arc::new(Events::new(listener));
        let incoming = engine.events.clone();
        let pump = events.clone();
        std::thread::Builder::new()
            .name("rustle-events".into())
            .spawn(move || {
                while let Ok(event) = incoming.recv_blocking() {
                    pump.handle(event);
                }
                pump.close();
            })
            .map_err(CoreError::new)?;
        engine.send(Command::SyncAll);
        info!("mailbox open");
        Ok(Arc::new(Self { store, engine: Mutex::new(Some(engine)), events, opened: Mutex::default() }))
    }

    fn with_engine<T>(&self, use_it: impl FnOnce(&EngineHandle) -> T) -> Result<T, CoreError> {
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

    fn set_flags(&self, ids: Vec<i64>, change: FlagChange) -> Result<(), CoreError> {
        let messages = ids.into_iter().map(MessageId).collect();
        self.send(Command::SetFlagsMany { messages, change })
    }

    fn inboxes(&self) -> Result<Vec<rustle_domain::Folder>, CoreError> {
        let mut inboxes = Vec::new();
        for account in self.store.list_accounts()? {
            let folders = self.store.list_folders(account.id)?;
            inboxes.extend(folders.into_iter().filter(|f| f.role == Some(FolderRole::Inbox)));
        }
        Ok(inboxes)
    }
}
