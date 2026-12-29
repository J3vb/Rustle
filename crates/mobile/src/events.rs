//! Reads what the engine says on its own thread: answers the calls that wait for it,
//! keeps the sync status and tells the app when to read the store again.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustle_domain::{AccountId, FolderId, MessageId};
use rustle_engine::setup::SetupAttempt;
use rustle_engine::{Event, Kept};
use tokio::sync::oneshot;
use tracing::debug;

use crate::types::{NewMailInfo, SyncStatus};

pub(crate) const SYNC_EVERY: Duration = Duration::from_secs(5 * 60);

/// Implemented in Kotlin. Called on a Rust thread: hand over and return.
#[uniffi::export(with_foreign)]
pub trait CoreListener: Send + Sync {
    /// Accounts, folders or mail changed: read them again.
    fn changed(&self);
    fn sync(&self, status: SyncStatus);
    fn new_mail(&self, mail: Vec<NewMailInfo>);
    /// Something the user asked for did not work; `reason` can be shown.
    fn failed(&self, reason: String);
    /// Show this sign-in page in the phone's browser. False when there is none.
    fn open_browser(&self, url: String) -> bool;
}

type Answer<T> = oneshot::Sender<Result<T, String>>;

#[derive(Default)]
struct State {
    bodies: HashMap<MessageId, Vec<Answer<()>>>,
    /// Bodies fetched ahead of time.
    quiet: HashSet<MessageId>,
    pictures: HashMap<MessageId, Vec<Answer<()>>>,
    send: Option<Answer<i64>>,
    setups: Vec<(SetupAttempt, Answer<AccountId>)>,
    /// Who waits for a look at these accounts to be over.
    checks: Vec<(HashSet<AccountId>, oneshot::Sender<()>)>,
    syncing: HashSet<AccountId>,
    /// Folders whose older mail is on its way.
    older: HashSet<FolderId>,
    /// Accounts whose last sync failed, and whether they need signing in.
    errors: HashMap<AccountId, (String, bool)>,
    last_check: Option<i64>,
}

impl State {
    fn status(&self) -> SyncStatus {
        // One that needs signing in is what the user has to act on, so it goes first.
        let error = self.errors.values().max_by_key(|(_, sign_in)| *sign_in);
        SyncStatus {
            running: !self.syncing.is_empty(),
            last_check: self.last_check,
            next_check: self.last_check.map(|t| t + SYNC_EVERY.as_secs() as i64),
            error: error.map(|(text, _)| text.clone()),
            needs_sign_in: error.is_some_and(|(_, sign_in)| *sign_in),
        }
    }
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

pub(crate) struct Events {
    state: Mutex<State>,
    listener: Arc<dyn CoreListener>,
}

impl Events {
    pub(crate) fn new(listener: Arc<dyn CoreListener>) -> Self {
        Self { state: Mutex::default(), listener }
    }

    pub(crate) fn needs_sign_in(&self, account: AccountId) -> bool {
        self.state().errors.get(&account).is_some_and(|(_, sign_in)| *sign_in)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn status(&self) -> SyncStatus {
        self.state().status()
    }

    pub(crate) fn changed(&self) {
        self.listener.changed();
    }

    pub(crate) fn failed(&self, what: String) {
        self.listener.failed(what);
    }

    pub(crate) fn wait_for_send(&self) -> oneshot::Receiver<Result<i64, String>> {
        let (tx, rx) = oneshot::channel();
        self.state().send = Some(tx);
        rx
    }

    pub(crate) fn wait_for_body(&self, message: MessageId) -> oneshot::Receiver<Result<(), String>> {
        let (tx, rx) = oneshot::channel();
        self.state().bodies.entry(message).or_default().push(tx);
        rx
    }

    /// Like [`Self::wait_for_body`], without telling the screen to read its lists again:
    /// for fetching many mails in a row.
    pub(crate) fn wait_quietly_for_body(&self, message: MessageId) -> oneshot::Receiver<Result<(), String>> {
        let answer = self.wait_for_body(message);
        self.state().quiet.insert(message);
        answer
    }

    pub(crate) fn wait_for_pictures(&self, message: MessageId) -> oneshot::Receiver<Result<(), String>> {
        let (tx, rx) = oneshot::channel();
        self.state().pictures.entry(message).or_default().push(tx);
        rx
    }

    pub(crate) fn wait_for_setup(&self, attempt: SetupAttempt) -> oneshot::Receiver<Result<AccountId, String>> {
        let (tx, rx) = oneshot::channel();
        self.state().setups.push((attempt, tx));
        rx
    }

    /// Answers once every one of `accounts` was synced and its new mail told.
    pub(crate) fn wait_for_check(&self, accounts: HashSet<AccountId>) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        self.state().checks.push((accounts, tx));
        rx
    }

    fn checked(&self, account: AccountId) {
        let done: Vec<_> = self
            .state()
            .checks
            .extract_if(.., |(waiting, _)| {
                waiting.remove(&account);
                waiting.is_empty()
            })
            .collect();
        for (_, tx) in done {
            // Nobody left waiting is fine: the phone stopped the check.
            let _ = tx.send(());
        }
    }

    /// False when that folder's older mail is already being fetched.
    pub(crate) fn start_older(&self, folder: FolderId) -> bool {
        self.state().older.insert(folder)
    }

    pub(crate) fn end_older(&self, folder: FolderId) {
        self.state().older.remove(&folder);
    }

    /// The engine is gone: every waiting call ends with "closed".
    pub(crate) fn close(&self) {
        let mut state = self.state();
        state.bodies.clear();
        state.quiet.clear();
        state.pictures.clear();
        state.setups.clear();
        state.checks.clear();
        state.send = None;
    }

    fn tell_status(&self) {
        let status = self.status();
        self.listener.sync(status);
    }

    /// The account is gone: nothing about it is left in the status.
    fn forget(&self, account: AccountId) {
        {
            let mut state = self.state();
            state.syncing.remove(&account);
            state.errors.remove(&account);
        }
        self.tell_status();
    }

    fn answer(waiting: Option<Vec<Answer<()>>>, result: &Result<(), String>) {
        for tx in waiting.into_iter().flatten() {
            // Nobody left waiting is fine: the screen was closed.
            let _ = tx.send(result.clone());
        }
    }

    pub(crate) fn handle(&self, event: Event) {
        match event {
            Event::SyncStarted { account } => {
                self.state().syncing.insert(account);
                self.tell_status();
            }
            Event::SyncFinished { account, .. } => {
                {
                    let mut state = self.state();
                    state.syncing.remove(&account);
                    state.errors.remove(&account);
                    state.last_check = Some(now());
                }
                self.tell_status();
                self.changed();
            }
            Event::SyncFailed { account, error, needs_sign_in } => {
                {
                    let mut state = self.state();
                    state.syncing.remove(&account);
                    state.errors.insert(account, (error, needs_sign_in));
                }
                self.tell_status();
                self.changed();
            }
            Event::BodyReady { message } => {
                let (waiting, quiet) = {
                    let mut state = self.state();
                    (state.bodies.remove(&message), state.quiet.remove(&message))
                };
                // Someone who opened this mail while it came in waits as well.
                let opened = waiting.as_ref().is_some_and(|w| w.len() > 1);
                Self::answer(waiting, &Ok(()));
                if !quiet || opened {
                    self.changed();
                }
            }
            Event::BodyFailed { message, error } => {
                let waiting = {
                    let mut state = self.state();
                    state.quiet.remove(&message);
                    state.bodies.remove(&message)
                };
                Self::answer(waiting, &Err(error));
            }
            Event::ImagesReady { message } => {
                let waiting = self.state().pictures.remove(&message);
                Self::answer(waiting, &Ok(()));
            }
            Event::SetupFinished { attempt, result } => {
                let waiting = {
                    let mut state = self.state();
                    let at = state.setups.iter().position(|(a, _)| *a == attempt);
                    at.map(|i| state.setups.swap_remove(i).1)
                };
                if let Event::AccountRemoved { account } = result.as_ref() {
                    self.forget(*account);
                }
                if let Event::SignedIn { account } = result.as_ref() {
                    self.state().errors.remove(account);
                    self.tell_status();
                }
                let answer = match result.as_ref() {
                    Event::AccountAdded { account }
                    | Event::SignedIn { account }
                    | Event::AccountRemoved { account } => Some(Ok(*account)),
                    Event::AccountSetupFailed { error, .. } => Some(Err(error.clone())),
                    _ => None,
                };
                if let (Some(tx), Some(answer)) = (waiting, answer) {
                    let _ = tx.send(answer);
                }
                self.changed();
            }
            Event::AccountRemoved { account } => {
                self.forget(account);
                self.changed();
            }
            Event::MailAnnounced { account } => self.checked(account),
            Event::NewMail { account, mail } => {
                let mail = mail
                    .into_iter()
                    .map(|m| NewMailInfo { id: m.message.0, account: account.0, from: m.from, subject: m.subject })
                    .collect();
                self.listener.new_mail(mail);
                self.changed();
            }
            Event::ActionFailed { error, .. } => {
                self.listener.failed(error);
                self.changed();
            }
            Event::OlderLoaded { folder, .. } => {
                self.end_older(folder);
                self.changed();
            }
            Event::OlderFailed { folder, error } => {
                self.end_older(folder);
                self.listener.failed(error);
                self.changed();
            }
            Event::FlagsChanged { error, .. } => {
                if let Some(error) = error {
                    self.listener.failed(error);
                }
                self.changed();
            }
            Event::FlagsUpdated { .. }
            | Event::FoldersRefreshed { .. }
            | Event::AccountAdded { .. }
            | Event::SignedIn { .. } => self.changed(),
            Event::SendQueued { id, .. } => {
                if let Some(tx) = self.state().send.take() {
                    let _ = tx.send(Ok(id.0));
                }
            }
            Event::SendFailed { error, kept, .. } => match kept {
                Kept::No => {
                    if let Some(tx) = self.state().send.take() {
                        let _ = tx.send(Err(error));
                    }
                }
                Kept::WillRetry => self.listener.failed(format!("Not sent yet, Rustle tries again: {error}")),
                // Comes back as a draft, see `Mailbox::bring_back_stopped`.
                Kept::Stopped => {}
            },
            Event::MessageSent { .. } | Event::OutboxChanged | Event::DraftCopyChanged => self.changed(),
            Event::DraftCopyFailed => self.listener.failed("The draft could not be put on the server.".into()),
            // Calendar, contacts and updates are not part of the phone app.
            _ => debug!("engine event not used on the phone"),
        }
    }
}
