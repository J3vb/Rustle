//! Things the user does to one message: open it, mark it read, flag it.
//!
//! Connections are kept open per account in a [`SessionPool`], so clicking
//! through messages doesn't log in every time.

use std::collections::HashMap;
use std::sync::Arc;

use rustle_accounts::CredentialSource;
use rustle_domain::{
    AccountId, Flags, FolderId, FolderRole, MessageId, MessageLocation, OutgoingAttachment, OutgoingDraft, Provider,
};
use rustle_storage::Store;
use tokio::sync::Mutex;
use tracing::{Instrument, debug, info, info_span, warn};

use crate::EngineError;
use crate::backend::{MailBackend, MailSession};

pub struct SessionPool {
    store: Store,
    backend: Arc<dyn MailBackend>,
    credentials: Arc<dyn CredentialSource>,
    waiting: Mutex<Waiting>,
    /// Who may use a connection now. With both in use the next one waits its turn instead
    /// of logging in again: a run of quick logins looks like an attack to a mail server.
    turns: std::sync::Mutex<HashMap<AccountId, Arc<tokio::sync::Semaphore>>>,
    /// Flag changes on their way to the server.
    flag_changes: std::sync::Mutex<FlagChanges>,
    /// Wakes the flag changes that wait for their turn.
    flag_turn: tokio::sync::Notify,
}

/// Per mail, the flag changes on their way, each with a number of its own.
#[derive(Default)]
struct FlagChanges {
    next: u64,
    per_mail: HashMap<MessageId, Vec<InFlight>>,
    /// The changes not yet sent, by number, each with the accounts it is for (`None`: not
    /// known yet). They go to the server in the order they were asked for: over two
    /// connections "read" then "unread" could arrive the other way round.
    sending: std::collections::BTreeMap<u64, Option<Vec<AccountId>>>,
}

struct InFlight {
    number: u64,
    change: FlagChange,
    /// The flags the mail goes back to when this change fails.
    before: Flags,
}

/// Keeps a flag change listed as on its way until it ends, however it ends.
struct OnItsWay<'a> {
    all: &'a std::sync::Mutex<FlagChanges>,
    turn: &'a tokio::sync::Notify,
    number: u64,
    change: FlagChange,
    messages: Vec<MessageId>,
}

impl OnItsWay<'_> {
    /// The accounts this change is for are known now.
    fn goes_to(&self, accounts: Vec<AccountId>) {
        if let Some(entry) = self.all.lock().unwrap().sending.get_mut(&self.number) {
            *entry = Some(accounts);
        }
        self.turn.notify_waiters();
    }

    /// Wait until every older change for one of this change's accounts was sent.
    async fn my_turn(&self) {
        loop {
            let woken = self.turn.notified();
            tokio::pin!(woken);
            // Listening before looking, so a wake-up in between is not missed.
            woken.as_mut().enable();
            let may_go = {
                let all = self.all.lock().unwrap();
                let mine = all.sending.get(&self.number).cloned().flatten().unwrap_or_default();
                all.sending.range(..self.number).all(|(_, older)| match older {
                    Some(theirs) => !theirs.iter().any(|a| mine.contains(a)),
                    None => false,
                })
            };
            if may_go {
                return;
            }
            woken.await;
        }
    }

    /// This change was sent (or gave up): the next one may go.
    fn sent(&self) {
        self.all.lock().unwrap().sending.remove(&self.number);
        self.turn.notify_waiters();
    }

    /// The part of `change` that no other change on its way for this mail sets too. That
    /// other one is newer or still coming: what is stored for its flags is left alone.
    fn mine_alone(&self, message: MessageId, mut change: FlagChange) -> FlagChange {
        let all = self.all.lock().unwrap();
        for other in all.per_mail.get(&message).map(Vec::as_slice).unwrap_or_default() {
            if other.number != self.number {
                change = change.without(&other.change);
            }
        }
        change
    }

    /// This mail's change starts: `before` is what it goes back to should the server say no.
    fn add(&mut self, message: MessageId, before: Flags) {
        let entry = InFlight { number: self.number, change: self.change, before };
        self.all.lock().unwrap().per_mail.entry(message).or_default().push(entry);
        self.messages.push(message);
    }

    /// The server said no: what the mail's flags are now, given what is stored (`now`).
    /// A flag goes back to what it was before this change. But when a newer change for
    /// the same flag is still on its way, what is stored is that one's and stays; the
    /// newer one then goes back to *our* "before" should it fail too (its own "before"
    /// was our change, which the server never had).
    fn take_back(&self, message: MessageId, mut now: Flags) -> Flags {
        let mut all = self.all.lock().unwrap();
        let Some(list) = all.per_mail.get_mut(&message) else { return now };
        let Some(before) = list.iter().find(|c| c.number == self.number).map(|c| c.before) else { return now };
        macro_rules! flag {
            ($name:ident) => {
                if self.change.$name.is_some() {
                    let newer = list.iter_mut().find(|c| c.number > self.number && c.change.$name.is_some());
                    match newer {
                        Some(newer) => newer.before.$name = before.$name,
                        None => now.$name = before.$name,
                    }
                }
            };
        }
        flag!(seen);
        flag!(flagged);
        flag!(answered);
        now
    }

    /// These mails are done: their change is no longer on its way.
    fn done(&mut self, messages: &[MessageId]) {
        let mut all = self.all.lock().unwrap();
        for message in messages {
            if let Some(list) = all.per_mail.get_mut(message) {
                list.retain(|c| c.number != self.number);
                if list.is_empty() {
                    all.per_mail.remove(message);
                }
            }
        }
        self.messages.retain(|m| !messages.contains(m));
    }
}

impl Drop for OnItsWay<'_> {
    fn drop(&mut self) {
        let left = std::mem::take(&mut self.messages);
        self.done(&left);
        self.sent();
    }
}

/// The connections nobody uses right now.
#[derive(Default)]
struct Waiting {
    idle: HashMap<AccountId, Vec<Pooled>>,
    /// Counts [`SessionPool::forget`] per account, so a connection that was in use then is not kept.
    forgotten: HashMap<AccountId, u64>,
    /// The program is closing: a connection that comes back now is logged out.
    closed: bool,
}

struct Pooled {
    session: Box<dyn MailSession>,
    since: tokio::time::Instant,
    /// Uses in a row that ended in an error although the connection still answered.
    strikes: u8,
}

/// A connection that keeps answering "are you there" but fails this many uses in a row
/// is not kept: some servers leave a session half alive.
const STRIKES_BEFORE_DROP: u8 = 2;

/// A connection taken from the pool, or made for it.
struct Taken {
    session: Box<dyn MailSession>,
    /// It was used before, so the server may have closed it since.
    reused: bool,
    /// How often the account was forgotten when it was taken.
    taken_at: u64,
    strikes: u8,
    /// It sat unused for a while before this. A server can let such a session go stale:
    /// it still answers "are you there", and says BAD to everything else.
    quiet: bool,
}

/// Connections the pool keeps per account. Two, so that a slow step (a big download, the
/// look at Trash after a delete) does not hold up the next click.
const CONNECTIONS_PER_ACCOUNT: u32 = 2;

/// A connection that sat unused for longer is asked "are you there" before it is used.
/// After the computer slept, a dead one would otherwise hold up a click until it times out.
const QUIET_BEFORE_ASKING: std::time::Duration = std::time::Duration::from_secs(30);

/// Which flags to change. `None` leaves a flag as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FlagChange {
    pub seen: Option<bool>,
    pub flagged: Option<bool>,
    pub answered: Option<bool>,
}

impl FlagChange {
    pub fn apply(&self, mut f: Flags) -> Flags {
        if let Some(v) = self.seen {
            f.seen = v;
        }
        if let Some(v) = self.flagged {
            f.flagged = v;
        }
        if let Some(v) = self.answered {
            f.answered = v;
        }
        f
    }

    /// This change without the flags that `other` sets too.
    fn without(mut self, other: &FlagChange) -> FlagChange {
        if other.seen.is_some() {
            self.seen = None;
        }
        if other.flagged.is_some() {
            self.flagged = None;
        }
        if other.answered.is_some() {
            self.answered = None;
        }
        self
    }

    /// Take this change back: the flags it touched go back to what they were in `before`,
    /// the others stay as they are in `now` (another change may have set them since).
    pub fn undo(&self, before: Flags, mut now: Flags) -> Flags {
        if self.seen.is_some() {
            now.seen = before.seen;
        }
        if self.flagged.is_some() {
            now.flagged = before.flagged;
        }
        if self.answered.is_some() {
            now.answered = before.answered;
        }
        now
    }

    fn imap_lists(&self) -> (Vec<&'static str>, Vec<&'static str>) {
        let (mut add, mut remove) = (Vec::new(), Vec::new());
        for (change, name) in [(self.seen, "\\Seen"), (self.flagged, "\\Flagged"), (self.answered, "\\Answered")] {
            match change {
                Some(true) => add.push(name),
                Some(false) => remove.push(name),
                None => {}
            }
        }
        (add, remove)
    }
}

impl SessionPool {
    pub fn new(store: Store, backend: Arc<dyn MailBackend>, credentials: Arc<dyn CredentialSource>) -> Self {
        Self {
            store,
            backend,
            credentials,
            waiting: Default::default(),
            turns: Default::default(),
            flag_changes: Default::default(),
            flag_turn: Default::default(),
        }
    }

    /// A new flag change, numbered in the order they were asked for. Its mails are added
    /// one by one ([`OnItsWay::add`]).
    fn flag_change_on_its_way(&self, change: FlagChange) -> OnItsWay<'_> {
        let mut all = self.flag_changes.lock().unwrap();
        all.next += 1;
        let number = all.next;
        // In line from this moment on, so no later change can get ahead of it.
        all.sending.insert(number, None);
        OnItsWay { all: &self.flag_changes, turn: &self.flag_turn, number, change, messages: Vec::new() }
    }

    /// How many flag changes for this mail are on their way to the server (for tests).
    #[doc(hidden)]
    pub fn flag_changes_on_their_way(&self, message: MessageId) -> usize {
        self.flag_changes.lock().unwrap().per_mail.get(&message).map_or(0, Vec::len)
    }

    /// A connection for this account: one from the pool, or a new login.
    async fn checkout(&self, account: AccountId) -> Result<Taken, EngineError> {
        loop {
            let (pooled, taken_at) = {
                let mut waiting = self.waiting.lock().await;
                let taken_at = waiting.forgotten.get(&account).copied().unwrap_or(0);
                (waiting.idle.get_mut(&account).and_then(Vec::pop), taken_at)
            };
            let Some(Pooled { mut session, since, strikes }) = pooled else {
                let session = self.connect_fresh(account).await?;
                return Ok(Taken { session, reused: false, taken_at, strikes: 0, quiet: false });
            };
            let quiet = since.elapsed() >= QUIET_BEFORE_ASKING;
            if !quiet || session.is_alive().await {
                return Ok(Taken { session, reused: true, taken_at, strikes, quiet });
            }
            debug!(%account, "a pooled connection was closed while it waited");
        }
    }

    /// Log in anew, whatever is waiting in the pool.
    async fn connect_fresh(&self, account: AccountId) -> Result<Box<dyn MailSession>, EngineError> {
        let acc = self.store.get_account(account)?;
        let creds = self.credentials.credentials(&acc).await?;
        match self.backend.connect(&acc, &creds).await {
            Ok(s) => {
                debug!(%account, "new pooled connection");
                Ok(s)
            }
            Err(e) => {
                if e.is_auth() {
                    self.credentials.invalidate(account);
                }
                Err(e)
            }
        }
    }

    /// Put a connection back for the next user. One from before a `forget` (the account
    /// signed in again or was removed meanwhile) or the close is logged out instead, and
    /// so is one that failed too often in a row.
    async fn checkin(&self, account: AccountId, session: Box<dyn MailSession>, taken_at: u64, strikes: u8) {
        if strikes < STRIKES_BEFORE_DROP {
            let mut waiting = self.waiting.lock().await;
            if !waiting.closed && waiting.forgotten.get(&account).copied().unwrap_or(0) == taken_at {
                let since = tokio::time::Instant::now();
                waiting.idle.entry(account).or_default().push(Pooled { session, since, strikes });
                return;
            }
        }
        debug!(%account, strikes, "connection not kept, logged out");
        session.logout().await;
    }

    /// Run `op` on a pooled connection. A reused connection that turns out to be gone
    /// (the server may have closed it) is replaced once with a fresh one.
    ///
    /// With both connections of the account in use this waits for one. That wait ends: a
    /// read or write that makes no progress fails after the connection's time limit
    /// (`rustle_protocol::timeout::IdleTimeout`), and the turn is given back.
    async fn run<T, F>(&self, account: AccountId, op: F) -> Result<T, EngineError>
    where
        F: for<'a> Fn(&'a mut dyn MailSession) -> futures::future::BoxFuture<'a, Result<T, EngineError>>,
    {
        self.run_with(account, 1, op).await
    }

    /// Like [`Self::run`], with no other connection of this pool open for the account
    /// meanwhile. For removing or renaming a folder: a server can refuse that while another
    /// connection still has the folder open. (A sync or the inbox watch has a connection of
    /// its own; this does not wait for those.)
    ///
    /// While this waits for a connection that is in use, the account's other actions wait
    /// behind it, also when the second connection is free. That is meant: letting them
    /// pass could keep a rename waiting for ever, and the wait ends with the step that
    /// is running (a step that gets no answer times out).
    async fn run_alone<T, F>(&self, account: AccountId, op: F) -> Result<T, EngineError>
    where
        F: for<'a> Fn(&'a mut dyn MailSession) -> futures::future::BoxFuture<'a, Result<T, EngineError>>,
    {
        self.run_with(account, CONNECTIONS_PER_ACCOUNT, op).await
    }

    async fn run_with<T, F>(&self, account: AccountId, turns_needed: u32, op: F) -> Result<T, EngineError>
    where
        F: for<'a> Fn(&'a mut dyn MailSession) -> futures::future::BoxFuture<'a, Result<T, EngineError>>,
    {
        let turns = self
            .turns
            .lock()
            .unwrap()
            .entry(account)
            .or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(CONNECTIONS_PER_ACCOUNT as usize)))
            .clone();
        // Never closed, so this cannot fail; the turns are given back when this function ends.
        let _turns = turns.acquire_many_owned(turns_needed).await.ok();
        let Taken { mut session, reused, taken_at, strikes, quiet } = self.checkout(account).await?;
        if turns_needed == CONNECTIONS_PER_ACCOUNT {
            // Every turn is ours, so what still waits in the pool is all there is: close it.
            let others = self.waiting.lock().await.idle.remove(&account).unwrap_or_default();
            for other in others {
                other.session.logout().await;
            }
        }
        let error = match op(session.as_mut()).await {
            Ok(v) => {
                self.checkin(account, session, taken_at, 0).await;
                return Ok(v);
            }
            Err(e) if e.is_auth() => return Err(e),
            Err(e) => e,
        };
        // Something went wrong here (the store, a folder that changed): the connection has
        // nothing to do with it. Or the server said no: then the connection is asked whether
        // it is still there. Only "I do not understand" (BAD) counts against it: a session
        // gone stale answers everything that way, a plain no is about the request.
        let from_server = matches!(error, EngineError::Server(_) | EngineError::NotUnderstood(_));
        // "Not understood" as the first answer after a quiet spell: the session went stale
        // on the server. A new login does the work, as for a connection that is gone. On a
        // connection used a moment ago it is about the command, and costs no login.
        let stale = quiet && matches!(error, EngineError::NotUnderstood(_));
        if !stale && !error.connection_lost() && (!from_server || session.is_alive().await) {
            // "In a row": a no that made sense shows the session is in step again.
            let strikes = match error {
                EngineError::NotUnderstood(_) => strikes + 1,
                EngineError::Server(_) => 0,
                _ => strikes,
            };
            self.checkin(account, session, taken_at, strikes).await;
            return Err(error);
        }
        drop(session);
        if !reused {
            return Err(error);
        }
        debug!(%error, "pooled connection was gone, retrying on a fresh one");
        // The account may have signed in again meanwhile: the new connection is of now.
        let taken_at = self.waiting.lock().await.forgotten.get(&account).copied().unwrap_or(0);
        let mut fresh = self.connect_fresh(account).await?;
        match op(fresh.as_mut()).await {
            Ok(v) => {
                self.checkin(account, fresh, taken_at, 0).await;
                Ok(v)
            }
            Err(e) => {
                if !e.is_auth() && !e.connection_lost() && fresh.is_alive().await {
                    let strike = u8::from(matches!(e, EngineError::NotUnderstood(_)));
                    self.checkin(account, fresh, taken_at, strike).await;
                }
                Err(e)
            }
        }
    }

    /// Sync just these folders over the pooled connection. After a delete or move this
    /// looks at the folder the mail landed in; a login of its own for each one made a
    /// run of deletes look like an attack to the mail server.
    ///
    /// Each folder is a step of its own, so one that breaks its connection does not take
    /// the others with it. An error comes back only when no folder could be read.
    pub async fn refresh_folders(
        &self,
        account: AccountId,
        folders: &[rustle_domain::FolderId],
        opts: &crate::sync::SyncOptions,
    ) -> Result<crate::sync::SyncReport, EngineError> {
        let span = tracing::info_span!("refresh_folders", %account, count = folders.len());
        async {
            let mut report = crate::sync::SyncReport::default();
            let mut first_error = None;
            for folder in folders {
                let one = self
                    .run(account, |session| {
                        let (store, folder, opts) = (self.store.clone(), [*folder], opts.clone());
                        Box::pin(async move {
                            let report = crate::sync::sync_folders_on(&store, session, &folder, &opts).await?;
                            // Handed on as an error, so it counts against the connection.
                            match report.not_understood {
                                Some(text) => Err(EngineError::NotUnderstood(text)),
                                None => Ok(report),
                            }
                        })
                    })
                    .await;
                match one {
                    Ok(r) => report.merge(r),
                    Err(e) if e.is_auth() => return Err(e),
                    Err(e) => {
                        warn!(folder_id = folder.0, error = %e, "folder refresh failed");
                        if e.connection_lost() {
                            report.lost_folders.push(*folder);
                        }
                        report.folder_errors.push((format!("folder {}", folder.0), e.to_string()));
                        first_error.get_or_insert(e);
                    }
                }
            }
            match first_error {
                Some(e) if report.folders == 0 && report.folder_errors.len() == folders.len() => Err(e),
                _ => Ok(report),
            }
        }
        .instrument(span)
        .await
    }

    /// Drop the pooled connections of one account (after sign-in or removal). One that is
    /// in use right now is logged out when it comes back.
    pub async fn forget(&self, account: AccountId) {
        let sessions = {
            let mut waiting = self.waiting.lock().await;
            *waiting.forgotten.entry(account).or_default() += 1;
            waiting.idle.remove(&account).unwrap_or_default()
        };
        for pooled in sessions {
            pooled.session.logout().await;
        }
    }

    /// Close every pooled connection. One that is in use right now is logged out when it comes back.
    pub async fn close_all(&self) {
        let sessions: Vec<_> = {
            let mut waiting = self.waiting.lock().await;
            waiting.closed = true;
            waiting.idle.drain().flat_map(|(_, s)| s).collect()
        };
        for pooled in sessions {
            pooled.session.logout().await;
        }
    }

    /// Download and cache the full message. Does nothing if it is cached already.
    pub async fn fetch_body(&self, message: MessageId) -> Result<(), EngineError> {
        if self.store.get_body(message)?.is_some() {
            return Ok(());
        }
        let loc = self.store.message_location(message)?;
        let span = info_span!("fetch_body", message_id = message.0, folder = %loc.folder_path, uid = loc.uid);
        async {
            let raw = self
                .run(loc.account, |s| {
                    let loc = loc.clone();
                    Box::pin(async move {
                        let status = s.open_read(&loc.folder_path).await?;
                        check_validity(&loc, status.uid_validity)?;
                        s.fetch_raw(loc.uid).await
                    })
                })
                .await?
                .ok_or_else(|| EngineError::Server("message no longer on the server".into()))?;
            self.store.save_body(message, &raw)?;
            info!(bytes = raw.len(), "body cached");
            if let Err(e) = crate::search::index_one(&self.store, message, &raw) {
                warn!(error = %e, "could not make message searchable");
            }
            Ok(())
        }
        .instrument(span)
        .await
    }

    /// Change flags locally right away, then on the server. If the server
    /// refuses, the local change is undone. Returns the flags now in effect.
    pub async fn set_flags(&self, message: MessageId, change: FlagChange) -> Result<Flags, EngineError> {
        let before = self.store.message_flags(message)?;
        let after = change.apply(before);
        if after == before {
            return Ok(after);
        }
        let mut on_its_way = self.flag_change_on_its_way(change);
        on_its_way.add(message, before);
        self.store.set_message_flags(message, after)?;
        let loc = self.store.message_location(message)?;
        let span = info_span!("set_flags", message_id = message.0, folder = %loc.folder_path, uid = loc.uid);
        let (add, remove) = change.imap_lists();
        on_its_way.goes_to(vec![loc.account]);
        on_its_way.my_turn().await;
        let result = self
            .run(loc.account, |s| {
                let loc = loc.clone();
                let (add, remove) = (add.clone(), remove.clone());
                Box::pin(async move {
                    let status = s.open_write(&loc.folder_path).await?;
                    check_validity(&loc, status.uid_validity)?;
                    s.store_flags(&[loc.uid], &add, &remove).await
                })
            })
            .instrument(span)
            .await;
        on_its_way.sent();
        match result {
            Ok(()) => {
                // A sync that ran while this waited for a connection may have written the
                // server's old flags over the change. The server has it now: write it again,
                // but not a flag that another change on its way sets too (that one is newer
                // or still coming). A mail that is gone here needs no flags.
                let after = match self.store.message_flags(message) {
                    Ok(now) => {
                        let now = on_its_way.mine_alone(message, change).apply(now);
                        self.store.set_message_flags(message, now)?;
                        now
                    }
                    Err(_) => after,
                };
                let gmail_like = self.store.list_folders(loc.account)?.iter().any(|f| f.role == Some(FolderRole::All));
                let copies = if gmail_like { self.store.copy_flags_to_label_copies(message)? } else { 0 };
                debug!(message_id = message.0, ?after, copies, "flags updated");
                Ok(after)
            }
            Err(e) => {
                warn!(message_id = message.0, error = %e, "flag change failed, undone locally");
                if let Ok(now) = self.store.message_flags(message) {
                    self.store.set_message_flags(message, on_its_way.take_back(message, now))?;
                }
                Err(e)
            }
        }
    }
}

/// What a flag change on many messages did.
#[derive(Debug, Default)]
pub struct BulkFlagReport {
    /// Messages whose flags are now different.
    pub changed: usize,
    /// The first folder that failed, if any. Its messages keep their old flags.
    pub error: Option<EngineError>,
    pub accounts: Vec<AccountId>,
}

/// A message whose flags were changed locally: its id, UID and the flags it had before.
type Changed = (MessageId, u32);

/// So one command to the server never gets too long.
const UIDS_PER_COMMAND: usize = 500;

impl SessionPool {
    /// Change the same flags on many messages: locally right away, then on the
    /// server with one command per folder. A folder the server refuses is undone locally.
    pub async fn set_flags_many(&self, messages: &[MessageId], change: FlagChange) -> BulkFlagReport {
        let mut report = BulkFlagReport::default();
        // Each mail is listed just before it is written here, and taken off when its folder is done.
        let mut on_its_way = self.flag_change_on_its_way(change);
        let mut groups: Vec<(MessageLocation, Vec<Changed>)> = Vec::new();
        for id in messages {
            let (before, loc) = match (self.store.message_flags(*id), self.store.message_location(*id)) {
                (Ok(f), Ok(l)) => (f, l),
                // Gone in the meantime (moved or deleted): nothing to change.
                _ => continue,
            };
            let after = change.apply(before);
            if after == before {
                continue;
            }
            on_its_way.add(*id, before);
            if let Err(e) = self.store.set_message_flags(*id, after) {
                report.error.get_or_insert(e.into());
                on_its_way.done(&[*id]);
                continue;
            }
            let entry = (*id, loc.uid);
            match groups.iter_mut().find(|(l, _)| l.folder == loc.folder) {
                Some((_, list)) => list.push(entry),
                None => groups.push((loc, vec![entry])),
            }
        }
        let (add, remove) = change.imap_lists();
        let span = info_span!("set_flags_many", count = messages.len(), folders = groups.len());
        async {
            // The turn is kept for the whole change, so a later click on one of these mails
            // cannot get in between two folders.
            on_its_way.goes_to(groups.iter().map(|(loc, _)| loc.account).collect());
            on_its_way.my_turn().await;
            for (loc, list) in groups {
                let uids: Vec<u32> = list.iter().map(|(_, uid)| *uid).collect();
                let result = self
                    .run(loc.account, |s| {
                        let (loc, uids) = (loc.clone(), uids.clone());
                        let (add, remove) = (add.clone(), remove.clone());
                        Box::pin(async move {
                            let status = s.open_write(&loc.folder_path).await?;
                            check_validity(&loc, status.uid_validity)?;
                            for chunk in uids.chunks(UIDS_PER_COMMAND) {
                                s.store_flags(chunk, &add, &remove).await?;
                            }
                            Ok(())
                        })
                    })
                    .await;
                if !report.accounts.contains(&loc.account) {
                    report.accounts.push(loc.account);
                }
                let ids: Vec<MessageId> = list.iter().map(|c| c.0).collect();
                match result {
                    Ok(()) => {
                        report.changed += list.len();
                        // As for one mail: the change goes on what is stored now.
                        for (id, _) in &list {
                            if let Ok(now) = self.store.message_flags(*id) {
                                let mine = on_its_way.mine_alone(*id, change);
                                let _ = self.store.set_message_flags(*id, mine.apply(now));
                            }
                        }
                        let gmail_like = self
                            .store
                            .list_folders(loc.account)
                            .is_ok_and(|fs| fs.iter().any(|f| f.role == Some(FolderRole::All)));
                        if gmail_like {
                            for (id, _) in &list {
                                let _ = self.store.copy_flags_to_label_copies(*id);
                            }
                        }
                        debug!(folder = %loc.folder_path, count = list.len(), "flags updated");
                    }
                    Err(e) => {
                        warn!(folder = %loc.folder_path, error = %e, "flag change failed, undone locally");
                        for (id, _) in &list {
                            if let Ok(now) = self.store.message_flags(*id) {
                                let _ = self.store.set_message_flags(*id, on_its_way.take_back(*id, now));
                            }
                        }
                        report.error.get_or_insert(e);
                    }
                }
                on_its_way.done(&ids);
            }
            on_its_way.sent();
        }
        .instrument(span)
        .await;
        report
    }
}

impl SessionPool {
    /// Mark every unread message of a folder as read.
    pub async fn mark_folder_read(&self, folder: FolderId) -> BulkFlagReport {
        match self.store.unread_messages(folder) {
            Ok(ids) => self.set_flags_many(&ids, FlagChange { seen: Some(true), ..Default::default() }).await,
            Err(e) => BulkFlagReport { error: Some(e.into()), ..Default::default() },
        }
    }

    /// Delete everything in Trash or Junk for good, also mail that was never
    /// downloaded. Returns the account and how many messages the server held.
    pub async fn empty_folder(&self, folder: FolderId) -> Result<(AccountId, usize), EngineError> {
        let f = self.store.folder(folder)?;
        if !matches!(f.role, Some(FolderRole::Trash | FolderRole::Junk)) {
            return Err(EngineError::Invalid("Only Trash and Junk can be emptied.".into()));
        }
        let span = info_span!("empty_folder", account = %f.account_id, folder = %f.path);
        async {
            let local = self.store.list_uids(folder)?;
            self.store.delete_uids(folder, &local)?;
            let count = self
                .run(f.account_id, |s| {
                    let path = f.path.clone();
                    Box::pin(async move {
                        s.select(&path).await?;
                        let uids = s.all_uids().await?;
                        for chunk in uids.chunks(UIDS_PER_COMMAND) {
                            s.expunge_messages(chunk).await?;
                        }
                        Ok(uids.len())
                    })
                })
                .await?;
            self.store.set_older_on_server(folder, 0)?;
            info!(count, "folder emptied");
            Ok((f.account_id, count))
        }
        .instrument(span)
        .await
    }
}

/// What a folder change did, for the status line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderEdit {
    Created {
        folder: FolderId,
        name: String,
    },
    Renamed {
        folder: FolderId,
        name: String,
    },
    /// `messages` were in it; they went to Trash, or were deleted for good without one.
    Deleted {
        name: String,
        messages: usize,
        to_trash: bool,
    },
}

/// Check a folder name the user typed and pack it the way IMAP wants it.
fn folder_segment(name: &str, delimiter: &str) -> Result<String, EngineError> {
    let name = name.trim();
    let problem = if name.is_empty() {
        Some("Type a name for the folder.".to_string())
    } else if name.chars().count() > 80 {
        Some("That name is too long (80 letters at most).".to_string())
    } else if name.chars().any(char::is_control) || name.contains(['%', '*']) {
        Some("A folder name cannot contain % or *.".to_string())
    } else if !delimiter.is_empty() && name.contains(delimiter) {
        Some(format!("A folder name cannot contain \"{delimiter}\"."))
    } else {
        None
    };
    match problem {
        Some(text) => Err(EngineError::Invalid(text)),
        None => Ok(rustle_domain::encode_folder_name(name)),
    }
}

/// Some servers keep every folder inside the Inbox ("INBOX.Work"). There a new
/// top-level folder has to go inside it too.
fn top_level_prefix(folders: &[rustle_domain::Folder], delimiter: &str) -> String {
    let inside_inbox = format!("INBOX{delimiter}");
    let mut others = folders.iter().filter(|f| !f.path.eq_ignore_ascii_case("INBOX")).peekable();
    if !delimiter.is_empty() && others.peek().is_some() && others.all(|f| f.path.starts_with(&inside_inbox)) {
        inside_inbox
    } else {
        String::new()
    }
}

impl SessionPool {
    /// Make a new folder on the server, inside `parent` or at the top.
    pub async fn create_folder(
        &self,
        account: AccountId,
        parent: Option<FolderId>,
        name: &str,
    ) -> Result<FolderEdit, EngineError> {
        let folders = self.store.list_folders(account)?;
        let parent = match parent {
            Some(id) => Some(
                folders
                    .iter()
                    .find(|f| f.id == id)
                    .ok_or_else(|| EngineError::Invalid("The folder to put it in is gone.".into()))?,
            ),
            None => None,
        };
        let delimiter = parent
            .and_then(|p| p.delimiter.clone())
            .or_else(|| folders.iter().find_map(|f| f.delimiter.clone()))
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| "/".into());
        let segment = folder_segment(name, &delimiter)?;
        let prefix = match parent {
            Some(p) => format!("{}{delimiter}", p.path),
            None => top_level_prefix(&folders, &delimiter),
        };
        let path = format!("{prefix}{segment}");
        if folders.iter().any(|f| f.path == path) || path.eq_ignore_ascii_case("INBOX") {
            return Err(EngineError::Invalid("There is already a folder with that name.".into()));
        }
        let span = info_span!("create_folder", %account);
        async {
            self.run(account, |s| {
                let path = path.clone();
                Box::pin(async move { s.create_folder(&path).await })
            })
            .await?;
            let folder = self.store.upsert_folder(account, &path, Some(&delimiter), None)?;
            info!(%folder, inside = parent.is_some(), "folder created");
            Ok(FolderEdit::Created { folder, name: name.trim().to_string() })
        }
        .instrument(span)
        .await
    }

    /// Give a folder another name. It stays where it is, and its mail and subfolders stay with it.
    pub async fn rename_folder(&self, folder: FolderId, name: &str) -> Result<(AccountId, FolderEdit), EngineError> {
        let f = self.store.folder(folder)?;
        if f.role.is_some() {
            return Err(EngineError::Invalid(
                "The mail account uses this folder itself, so it cannot be renamed.".into(),
            ));
        }
        let delimiter = f.delimiter.clone().unwrap_or_default();
        let segment = folder_segment(name, &delimiter)?;
        let parent = match f.path.rfind(&delimiter) {
            Some(i) if !delimiter.is_empty() => &f.path[..i + delimiter.len()],
            _ => "",
        };
        let path = format!("{parent}{segment}");
        let edit = FolderEdit::Renamed { folder, name: name.trim().to_string() };
        if path == f.path {
            return Ok((f.account_id, edit));
        }
        if self.store.list_folders(f.account_id)?.iter().any(|o| o.path == path) {
            return Err(EngineError::Invalid("There is already a folder with that name.".into()));
        }
        let span = info_span!("rename_folder", account = %f.account_id, %folder);
        async {
            let inbox = self
                .store
                .list_folders(f.account_id)?
                .iter()
                .find(|i| i.role == Some(FolderRole::Inbox))
                .map_or_else(|| "INBOX".to_string(), |i| i.path.clone());
            let asked = Arc::new(std::sync::atomic::AtomicBool::new(false));
            self.run_alone(f.account_id, |s| {
                let (from, to, inbox, asked) = (f.path.clone(), path.clone(), inbox.clone(), asked.clone());
                Box::pin(async move {
                    // A second try after the rename was sent and its connection lost: it
                    // may have got through. Only then; a first try that never got that far
                    // says nothing about a folder with the new name on the server.
                    if asked.load(std::sync::atomic::Ordering::SeqCst) {
                        let there = s.list_folders().await?;
                        if !there.iter().any(|f| f.path == from) && there.iter().any(|f| f.path == to) {
                            return Ok(());
                        }
                    }
                    // Servers refuse to rename the folder a connection has open.
                    s.examine(&inbox).await?;
                    asked.store(true, std::sync::atomic::Ordering::SeqCst);
                    s.rename_folder(&from, &to).await
                })
            })
            .await?;
            let moved = self.store.rename_folder(f.account_id, &f.path, &path, &delimiter)?;
            info!(folders = moved, "folder renamed");
            Ok((f.account_id, edit))
        }
        .instrument(span)
        .await
    }

    /// Delete a folder. The mail in it goes to Trash first when the account has one.
    /// Returns the account, what happened, and the Trash folder if mail landed there.
    pub async fn delete_folder(
        &self,
        folder: FolderId,
    ) -> Result<(AccountId, FolderEdit, Option<FolderId>), EngineError> {
        let f = self.store.folder(folder)?;
        if f.role.is_some() {
            return Err(EngineError::Invalid(
                "The mail account uses this folder itself, so it cannot be deleted.".into(),
            ));
        }
        let folders = self.store.list_folders(f.account_id)?;
        let delimiter = f.delimiter.clone().unwrap_or_default();
        let inside = |parent: &rustle_domain::Folder, child: &rustle_domain::Folder| {
            !delimiter.is_empty() && child.path.starts_with(&format!("{}{delimiter}", parent.path))
        };
        if folders.iter().any(|o| inside(&f, o)) {
            return Err(EngineError::Invalid("Delete or move the folders inside it first.".into()));
        }
        // Mail in a folder that already sits inside Trash is not moved up into Trash.
        let trash = folders.iter().find(|t| t.role == Some(FolderRole::Trash)).filter(|t| !inside(t, &f));
        let inbox = folders
            .iter()
            .find(|i| i.role == Some(FolderRole::Inbox))
            .map_or_else(|| "INBOX".to_string(), |i| i.path.clone());
        let span = info_span!("delete_folder", account = %f.account_id, %folder);
        async {
            // A second try on a new connection finds the mail already moved: the first count stands.
            let moved = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let asked = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let messages = self
                .run_alone(f.account_id, |s| {
                    let (path, inbox, moved, asked) = (f.path.clone(), inbox.clone(), moved.clone(), asked.clone());
                    let trash = trash.map(|t| t.path.clone());
                    let selectable = f.selectable;
                    Box::pin(async move {
                        // A second try after the delete was sent and its connection lost: it
                        // may have got through. Only then; a folder that is gone for another
                        // reason (renamed elsewhere) is not our work, and the server says so.
                        if asked.load(std::sync::atomic::Ordering::SeqCst)
                            && !s.list_folders().await?.iter().any(|f| f.path == path)
                        {
                            return Ok(moved.load(std::sync::atomic::Ordering::SeqCst));
                        }
                        let mut count = 0;
                        if selectable {
                            s.select(&path).await?;
                            let uids = s.all_uids().await?;
                            if let Some(trash) = &trash {
                                for chunk in uids.chunks(UIDS_PER_COMMAND) {
                                    s.move_messages(chunk, trash).await?;
                                    moved.fetch_add(chunk.len(), std::sync::atomic::Ordering::SeqCst);
                                }
                                count = moved.load(std::sync::atomic::Ordering::SeqCst);
                            } else {
                                count = uids.len();
                                moved.store(count, std::sync::atomic::Ordering::SeqCst);
                            }
                            // Servers refuse to delete the folder a connection has open.
                            s.examine(&inbox).await?;
                        }
                        asked.store(true, std::sync::atomic::Ordering::SeqCst);
                        s.delete_folder(&path).await?;
                        Ok(count)
                    })
                })
                .await?;
            self.store.remove_folder(folder)?;
            info!(messages, to_trash = trash.is_some(), "folder deleted");
            let edit = FolderEdit::Deleted { name: f.display_name(), messages, to_trash: trash.is_some() };
            Ok((f.account_id, edit, trash.filter(|_| messages > 0).map(|t| t.id)))
        }
        .instrument(span)
        .await
    }
}

/// What happened after a message went out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SendReport {
    /// A copy was put in the Sent folder by Rustle (Gmail and Outlook do this themselves).
    pub saved_copy: bool,
}

/// Most providers (Gmail, Outlook, Telenet) refuse mail over about 25 MB, and
/// attachments grow by a third when encoded, so stop well before that.
pub const MAX_ATTACHMENTS: usize = 18 * 1_048_576;

/// Read the files picked in the compose screen.
async fn read_files(paths: &[std::path::PathBuf]) -> Result<Vec<OutgoingAttachment>, EngineError> {
    let mut out = Vec::new();
    for path in paths {
        let filename =
            path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "attachment".into());
        let data =
            tokio::fs::read(path).await.map_err(|e| EngineError::Invalid(format!("Could not read {filename}: {e}")))?;
        let mime = rustle_protocol::mime::mime_for_name(&filename).to_string();
        out.push(OutgoingAttachment { filename, mime, data });
    }
    Ok(out)
}

impl SessionPool {
    /// The checks that need no network, done before a message goes into the
    /// outbox: the addresses can be read, the files are there and not too big.
    pub async fn check_outgoing(&self, account: AccountId, draft: &OutgoingDraft) -> Result<(), EngineError> {
        let acc = self.store.get_account(account)?;
        rustle_protocol::smtp::compose(&acc.config.display_name, &acc.config.email, draft, &[])
            .map_err(|e| EngineError::Invalid(e.to_string().replace("smtp: ", "")))?;
        let mut total = 0u64;
        for path in &draft.files {
            let name =
                path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "attachment".into());
            let meta = tokio::fs::metadata(path)
                .await
                .map_err(|e| EngineError::Invalid(format!("Could not read {name}: {e}")))?;
            total += meta.len();
        }
        if total > MAX_ATTACHMENTS as u64 {
            return Err(EngineError::Invalid(format!(
                "The attachments are {} MB together. Most mail servers take at most 25 MB.",
                total.div_ceil(1_048_576)
            )));
        }
        Ok(())
    }

    /// Send a message, keep a copy in Sent, and mark the original as answered.
    pub async fn send(&self, account: AccountId, draft: OutgoingDraft) -> Result<SendReport, EngineError> {
        let span = info_span!("send", %account, to = draft.to.len(), cc = draft.cc.len(), bcc = draft.bcc.len());
        async {
            let acc = self.store.get_account(account)?;
            let mut attachments = match draft.attachments_from {
                Some(src) => {
                    self.fetch_body(src).await?;
                    let raw = self.store.get_body(src)?.unwrap_or_default();
                    rustle_protocol::mime::all_attachments(&raw)
                }
                None => Vec::new(),
            };
            attachments.extend(read_files(&draft.files).await?);
            let total: usize = attachments.iter().map(|a| a.data.len()).sum();
            if total > MAX_ATTACHMENTS {
                return Err(EngineError::Invalid(format!(
                    "The attachments are {} MB together. Most mail servers take at most 25 MB.",
                    total.div_ceil(1_048_576)
                )));
            }
            let composed =
                rustle_protocol::smtp::compose(&acc.config.display_name, &acc.config.email, &draft, &attachments)
                    .map_err(|e| EngineError::Invalid(e.to_string().replace("smtp: ", "")))?;
            let (message, raw) = (composed.message, composed.sent_copy);
            let creds = self.credentials.credentials(&acc).await?;
            if let Err(e) = self.backend.send(&acc, &creds, message).await {
                if e.is_auth() {
                    self.credentials.invalidate(account);
                }
                return Err(e);
            }
            info!(bytes = raw.len(), attachments = attachments.len(), "message sent");

            let provider_saves = matches!(acc.config.provider, Provider::Gmail | Provider::Microsoft);
            let sent_folder = self
                .store
                .list_folders(account)?
                .into_iter()
                .find(|f| f.role == Some(FolderRole::Sent))
                .map(|f| f.path);
            let saved_copy = match (provider_saves, sent_folder) {
                (false, Some(path)) => {
                    let result = self
                        .run(account, |s| {
                            let (path, raw) = (path.clone(), raw.clone());
                            Box::pin(async move { s.append(&path, &raw, &["\\Seen"]).await })
                        })
                        .await;
                    match result {
                        Ok(()) => true,
                        Err(e) => {
                            warn!(error = %e, "sent, but could not save a copy in Sent");
                            false
                        }
                    }
                }
                (false, None) => {
                    warn!("no Sent folder found; no copy saved");
                    false
                }
                (true, _) => false,
            };

            if let Some(original) = draft.replying_to
                && let Err(e) =
                    self.set_flags(original, FlagChange { answered: Some(true), ..Default::default() }).await
            {
                warn!(error = %e, "could not mark the original as answered");
            }
            Ok(SendReport { saved_copy })
        }
        .instrument(span)
        .await
    }
}

/// Where a delete or move goes on the server.
enum Target {
    Folder(String),
    Expunge,
}

impl SessionPool {
    /// Move messages to another folder of the same account.
    pub async fn move_messages(&self, ids: &[MessageId], dest: FolderId) -> Result<AccountId, EngineError> {
        let dest_folder = self.store.folder(dest)?;
        self.relocate(ids, dest_folder.account_id, |_| Target::Folder(dest_folder.path.clone())).await
    }

    /// Delete messages: move them to Trash, or delete for good when they are
    /// already in Trash or the account has no Trash folder.
    pub async fn delete_messages(&self, ids: &[MessageId]) -> Result<AccountId, EngineError> {
        let Some(first) = ids.first() else { return Err(EngineError::Invalid("nothing selected".into())) };
        let account = self.store.message_location(*first)?.account;
        let trash = self.store.list_folders(account)?.into_iter().find(|f| f.role == Some(FolderRole::Trash));
        self.relocate(ids, account, |loc| match &trash {
            Some(t) if t.id != loc.folder => Target::Folder(t.path.clone()),
            _ => Target::Expunge,
        })
        .await
    }

    /// Remove the messages from the local list right away, then do the work on the server,
    /// grouped per folder. Returns the account, which needs a sync afterwards either way.
    async fn relocate(
        &self,
        ids: &[MessageId],
        account: AccountId,
        target: impl Fn(&MessageLocation) -> Target,
    ) -> Result<AccountId, EngineError> {
        let mut groups: Vec<(MessageLocation, Vec<u32>)> = Vec::new();
        for id in ids {
            let loc = self.store.message_location(*id)?;
            if loc.account != account {
                return Err(EngineError::Invalid("messages can only move within one account".into()));
            }
            match groups.iter_mut().find(|(l, _)| l.folder == loc.folder) {
                Some((_, uids)) => uids.push(loc.uid),
                None => {
                    let uid = loc.uid;
                    groups.push((loc, vec![uid]));
                }
            }
        }
        for (loc, uids) in &groups {
            if let Target::Folder(path) = target(loc)
                && path == loc.folder_path
            {
                continue;
            }
            self.store.delete_uids(loc.folder, uids)?;
        }
        let span = info_span!("relocate", %account, count = ids.len());
        async {
            for (loc, uids) in groups {
                let t = target(&loc);
                if matches!(&t, Target::Folder(p) if *p == loc.folder_path) {
                    continue;
                }
                self.run(account, |s| {
                    let (loc, uids) = (loc.clone(), uids.clone());
                    let t = match &t {
                        Target::Folder(p) => Target::Folder(p.clone()),
                        Target::Expunge => Target::Expunge,
                    };
                    Box::pin(async move {
                        let status = s.open_write(&loc.folder_path).await?;
                        check_validity(&loc, status.uid_validity)?;
                        match t {
                            Target::Folder(dest) => s.move_messages(&uids, &dest).await,
                            Target::Expunge => s.expunge_messages(&uids).await,
                        }
                    })
                })
                .await?;
                info!(from = %loc.folder_path, count = uids.len(), "messages relocated");
            }
            Ok(account)
        }
        .instrument(span)
        .await
    }
}

fn check_validity(loc: &MessageLocation, server: u32) -> Result<(), EngineError> {
    match loc.uid_validity {
        Some(v) if v != server => Err(EngineError::Server("folder changed on the server; sync first".into())),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_change_lists() {
        let c = FlagChange { seen: Some(true), flagged: Some(false), answered: None };
        assert_eq!(c.imap_lists(), (vec!["\\Seen"], vec!["\\Flagged"]));
        let f = c.apply(Flags { flagged: true, ..Default::default() });
        assert!(f.seen && !f.flagged);
        assert_eq!(FlagChange::default().imap_lists(), (vec![], vec![]));
    }
}
