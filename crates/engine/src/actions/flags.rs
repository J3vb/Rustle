//! Flag changes (read, starred, answered): shown here at once, sent to the server in the
//! order they were asked for, and taken back when the server says no.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use rustle_domain::folder_label;
use rustle_domain::{AccountId, Flags, FolderId, FolderRole, MessageId, MessageLocation, ServerConfig};
use rustle_storage::Store;
use tracing::{Instrument, debug, info_span, warn};

use super::{SessionPool, UIDS_PER_COMMAND};
use crate::{EngineError, MailSession};

/// A queued change can outlive a server switch or a rename. Check the original
/// folder against the actual connection before SELECT and again before each STORE.
struct FlagTarget<'a> {
    store: &'a Store,
    server: &'a ServerConfig,
    account: AccountId,
    folder: FolderId,
    path: &'a str,
    validity: Option<u32>,
}

impl<'a> FlagTarget<'a> {
    fn message(store: &'a Store, server: &'a ServerConfig, loc: &'a MessageLocation) -> Self {
        Self {
            store,
            server,
            account: loc.account,
            folder: loc.folder,
            path: &loc.folder_path,
            validity: loc.uid_validity,
        }
    }

    fn check(&self) -> Result<(), EngineError> {
        if !self.store.flag_folder_matches(self.server, self.account, self.folder, self.path, self.validity)? {
            return Err(EngineError::Invalid("The folder changed while waiting. Sync and try again.".into()));
        }
        Ok(())
    }

    // A refused folder DELETE can return mail from Trash under a fresh UID
    // while this change waits in line. STORE of an absent UID also reports OK.
    fn current_uids(&self, ids: &[MessageId]) -> Result<Vec<u32>, EngineError> {
        self.check()?;
        let current = self.store.message_flags_and_locations(ids)?;
        let mut uids = Vec::with_capacity(ids.len());
        for id in ids {
            let Some((_, loc)) = current.get(id) else {
                // An expunge does not invalidate the other rows in this mailbox.
                continue;
            };
            if loc.folder != self.folder || loc.uid_validity != self.validity || loc.folder_path != self.path {
                return Err(EngineError::Invalid("Message changed folders. Sync and try again.".into()));
            }
            uids.push(loc.uid);
        }
        Ok(uids)
    }

    async fn open(&self, s: &mut dyn MailSession) -> Result<(), EngineError> {
        self.check()?;
        let status = s.open_write(self.path).await?;
        if status.uid_validity == 0 || self.validity != Some(status.uid_validity) {
            return Err(EngineError::Invalid("The folder changed on the server. Sync and try again.".into()));
        }
        Ok(())
    }
}

/// The flag changes on their way, and what wakes those that wait for their turn.
#[derive(Default)]
pub(super) struct FlagQueue {
    changes: Mutex<FlagChanges>,
    turn: tokio::sync::Notify,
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
    /// The changes not yet shown here. Each is shown in its task, in the order they were
    /// asked for, so the engine does not wait for a big selection to be written.
    not_shown: std::collections::BTreeSet<u64>,
    /// Per account, the last time the server could not be reached for a flag change.
    /// The changes that were waiting behind it then are taken back at once, together,
    /// instead of each waiting for a time-out of its own.
    unreachable: HashMap<AccountId, Unreachable>,
    /// Per account, how often it was signed in again. A try that began before a new
    /// sign-in says nothing about the clicks made after it.
    sign_ins: HashMap<AccountId, u64>,
}

/// A flag change for this account failed because the server could not be reached (or
/// signing in failed): every change numbered `from..=through` gives up without trying.
struct Unreachable {
    from: u64,
    through: u64,
    error: EngineError,
}

struct InFlight {
    number: u64,
    /// The folder the mail is in.
    folder: rustle_domain::FolderId,
    change: FlagChange,
    /// The flags the mail goes back to when this change fails.
    before: Flags,
}

/// Keeps a flag change listed as on its way until it ends, however it ends.
struct OnItsWay {
    queue: Arc<FlagQueue>,
    number: u64,
    change: FlagChange,
    messages: Vec<MessageId>,
}

impl OnItsWay {
    fn all(&self) -> std::sync::MutexGuard<'_, FlagChanges> {
        self.queue.changes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The accounts this change is for are known now.
    fn goes_to(&self, accounts: Vec<AccountId>) {
        if let Some(entry) = self.all().sending.get_mut(&self.number) {
            *entry = Some(accounts);
        }
        self.queue.turn.notify_waiters();
    }

    /// The server of `account` could not be reached by a change that was asked for before
    /// this one ended, while this one waited: the same error, without trying again.
    fn unreachable(&self, account: AccountId) -> Option<EngineError> {
        let all = self.all();
        let u = all.unreachable.get(&account)?;
        (u.from..=u.through).contains(&self.number).then(|| u.error.clone_reason())
    }

    /// This change could not reach the server of `account`: the changes for it that wait
    /// now give up too. One asked for after this moment tries again.
    ///
    /// `login_failed`: this change's own try to log in failed. A connection that breaks
    /// once is not this: the next change gets a new one.
    /// `sign_ins`: [`Self::sign_ins`] when the try began.
    fn could_not_reach(&self, account: AccountId, error: &EngineError, login_failed: bool, sign_ins: u64) {
        if !error.needs_sign_in() && !(login_failed && error.connection_lost()) {
            return;
        }
        let mut all = self.all();
        if all.sign_ins.get(&account).copied().unwrap_or(0) != sign_ins {
            return;
        }
        let through = all.next;
        let error = error.clone_reason();
        all.unreachable.insert(account, Unreachable { from: self.number, through, error });
    }

    /// How often the account was signed in again so far.
    fn sign_ins(&self, account: AccountId) -> u64 {
        self.all().sign_ins.get(&account).copied().unwrap_or(0)
    }

    /// Wait until every older change for one of this change's accounts was sent.
    async fn my_turn(&self) {
        loop {
            let woken = self.queue.turn.notified();
            tokio::pin!(woken);
            // Listening before looking, so a wake-up in between is not missed.
            woken.as_mut().enable();
            let may_go = {
                let all = self.all();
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

    /// Wait until every older change was shown here, so this one is written after them.
    async fn show_turn(&self) {
        loop {
            let woken = self.queue.turn.notified();
            tokio::pin!(woken);
            woken.as_mut().enable();
            if self.all().not_shown.range(..self.number).next().is_none() {
                return;
            }
            woken.await;
        }
    }

    /// This change is shown here: the next one may be shown.
    fn shown(&self) {
        self.all().not_shown.remove(&self.number);
        self.queue.turn.notify_waiters();
    }

    /// This change was sent (or gave up): the next one may go.
    fn sent(&self) {
        let mut all = self.all();
        all.sending.remove(&self.number);
        all.not_shown.remove(&self.number);
        drop(all);
        self.queue.turn.notify_waiters();
    }

    /// An older change for this mail that sets one of these flags is still on its way. What
    /// is shown is that one's: should it fail, this one must still be sent (and stay).
    fn same_flag_on_its_way_locked(all: &FlagChanges, number: u64, message: MessageId, change: FlagChange) -> bool {
        let list = all.per_mail.get(&message).map(Vec::as_slice).unwrap_or_default();
        list.iter().any(|c| c.number != number && change.without(&c.change) != change)
    }

    /// The unread mails of `folder`, plus those with an older change on its way that sets
    /// "read" or "unread". Both are read under one lock: a change that fails in between
    /// puts its mail back to unread and leaves the list in the same step, so no mail is missed.
    fn unread_with_pending(
        &self,
        store: &rustle_storage::Store,
        folder: rustle_domain::FolderId,
    ) -> rustle_storage::Result<Vec<MessageId>> {
        let all = self.all();
        let mut ids = store.unread_messages(folder)?;
        let unread: std::collections::HashSet<MessageId> = ids.iter().copied().collect();
        let older = |c: &InFlight| c.number < self.number && c.folder == folder && c.change.seen.is_some();
        let pending = all.per_mail.iter().filter(|(_, list)| list.iter().any(older)).map(|(id, _)| *id);
        ids.extend(pending.filter(|id| !unread.contains(id)));
        Ok(ids)
    }

    /// Clicks made while the sync waited have already been shown. Leave their
    /// wake pending until STORE confirms the click, even for a non-optimistic rule.
    fn wakes_without_clicks(&self, store: &Store, account: AccountId) -> rustle_storage::Result<Vec<MessageId>> {
        let all = self.all();
        let mut ids = store.pending_wakes(account)?;
        ids.retain(|id| !all.per_mail.get(id).is_some_and(|list| list.iter().any(|c| c.change.seen.is_some())));
        Ok(ids)
    }

    /// Settle the flags from one STORE under the queue lock. A later click
    /// keeps its displayed flags and inherits the server's value for rollback.
    fn settle_locked(
        all: &mut FlagChanges,
        number: u64,
        change: FlagChange,
        message: MessageId,
        mut now: Flags,
        confirmed: bool,
    ) -> Flags {
        let Some(list) = all.per_mail.get_mut(&message) else { return now };
        let Some(before) = list.iter().find(|c| c.number == number).map(|c| c.before) else { return now };
        let settled = if confirmed { change.apply(before) } else { before };
        macro_rules! flag {
            ($name:ident) => {
                if change.$name.is_some() {
                    let newer = list.iter_mut().find(|c| c.number > number && c.change.$name.is_some());
                    match newer {
                        Some(newer) => newer.before.$name = settled.$name,
                        None => now.$name = settled.$name,
                    }
                }
            };
        }
        flag!(seen);
        flag!(flagged);
        flag!(answered);
        if let Some((ix, _)) = change.tag {
            let (ix, set) = (ix as usize, settled.has_tag(ix as usize));
            let same_tag = |c: &InFlight| c.change.tag.is_some_and(|(t, _)| t as usize == ix);
            match list.iter_mut().find(|c| c.number > number && same_tag(c)) {
                Some(newer) => newer.before = newer.before.with_tag(ix, set),
                None => now = now.with_tag(ix, set),
            }
        }
        now
    }

    fn remove_in_flight_locked(all: &mut FlagChanges, number: u64, messages: &[MessageId]) {
        for message in messages {
            if let Some(list) = all.per_mail.get_mut(message) {
                list.retain(|c| c.number != number);
                if list.is_empty() {
                    all.per_mail.remove(message);
                }
            }
        }
    }

    fn forget_local(&mut self, messages: &[MessageId]) {
        if messages.len() > 8 {
            let done_set: std::collections::HashSet<MessageId> = messages.iter().copied().collect();
            self.messages.retain(|m| !done_set.contains(m));
        } else {
            self.messages.retain(|m| !messages.contains(m));
        }
    }

    /// These mails are done: their change is no longer on its way.
    fn done(&mut self, messages: &[MessageId]) {
        {
            let mut all = self.queue.changes.lock().unwrap_or_else(PoisonError::into_inner);
            Self::remove_in_flight_locked(&mut all, self.number, messages);
        }
        self.forget_local(messages);
    }
}

// A change that never got its turn (the program closed first) stays shown here only for a
// while: a sync after `SyncOptions::local_flags_seconds` writes the server's flags again.
impl Drop for OnItsWay {
    fn drop(&mut self) {
        let left = std::mem::take(&mut self.messages);
        self.done(&left);
        self.sent();
    }
}

/// Which flags to change. `None` leaves a flag as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FlagChange {
    pub seen: Option<bool>,
    pub flagged: Option<bool>,
    pub answered: Option<bool>,
    /// Set (`true`) or take off a colour tag, by its place in `TAGS`.
    pub tag: Option<(u8, bool)>,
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
        if let Some((ix, on)) = self.tag {
            f = f.with_tag(ix as usize, on);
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
        if let (Some((mine, _)), Some((theirs, _))) = (self.tag, other.tag)
            && mine == theirs
        {
            self.tag = None;
        }
        self
    }

    /// A later click can already be visible locally. Only share the bits
    /// confirmed by this STORE with other copies of the same Gmail message.
    fn share(&self, store: &rustle_storage::Store, ids: &[MessageId]) -> rustle_storage::Result<usize> {
        let all = Flags::from_bits(-1);
        let clear = all.to_bits() & !self.apply(all).to_bits();
        store.apply_label_flags(ids, self.apply(Flags::default()).to_bits(), clear)
    }

    /// STORE this change on `uids` (the mails `ids`). A colour tag the server cannot keep
    /// is not sent: it is only kept on this PC.
    async fn send(
        self,
        s: &mut dyn MailSession,
        store: &Store,
        ids: &[MessageId],
        uids: &[u32],
    ) -> Result<(), EngineError> {
        let (mut add, mut remove) = self.imap_lists();
        let mut keep_here = false;
        if let Some((ix, on)) = self.tag
            && !Flags::default().with_tag(ix as usize, true).has_tags_in(s.tags_kept().await?)
            && let Some(tag) = rustle_domain::TAGS.get(ix as usize)
        {
            add.retain(|name| *name != tag.name);
            remove.retain(|name| *name != tag.name);
            keep_here = on;
            debug!(tag = tag.name, on, "the server keeps no such tag; kept on this PC only");
        }
        if !add.is_empty() || !remove.is_empty() {
            s.store_flags(uids, &add, &remove).await?;
        }
        if let Some((ix, _)) = self.tag {
            store.keep_tag_here(ids, ix as usize, keep_here)?;
        }
        Ok(())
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
        if let Some((ix, on)) = self.tag
            && let Some(tag) = rustle_domain::TAGS.get(ix as usize)
        {
            if on { add.push(tag.name) } else { remove.push(tag.name) }
        }
        (add, remove)
    }
}

impl SessionPool {
    /// Before moving a message, finish the account's earlier flag changes while
    /// its source UID still exists. Keep the queue lock out of the network wait.
    pub(super) async fn wait_for_flags(&self, account: AccountId) {
        let barrier = self.flag_change_on_its_way(FlagChange::default());
        barrier.goes_to(vec![account]);
        barrier.shown();
        barrier.my_turn().await;
    }

    /// A new flag change, numbered in the order they were asked for. Its mails are added
    /// one by one.
    fn flag_change_on_its_way(&self, change: FlagChange) -> OnItsWay {
        let mut all = self.flags.changes.lock().unwrap_or_else(PoisonError::into_inner);
        all.next += 1;
        let number = all.next;
        // In line from this moment on, so no later change can get ahead of it.
        all.sending.insert(number, None);
        all.not_shown.insert(number);
        OnItsWay { queue: self.flags.clone(), number, change, messages: Vec::new() }
    }

    /// The server of this account could not be reached or would not let us in: the flag
    /// changes waiting for it now are taken back without trying (after a new sign-in).
    pub(super) fn forget_unreachable(&self, account: AccountId) {
        let mut all = self.flags.changes.lock().unwrap_or_else(PoisonError::into_inner);
        all.unreachable.remove(&account);
        *all.sign_ins.entry(account).or_default() += 1;
    }

    /// How many flag changes for this mail are on their way to the server (for tests).
    #[doc(hidden)]
    pub fn flag_changes_on_their_way(&self, message: MessageId) -> usize {
        self.flags.changes.lock().unwrap_or_else(PoisonError::into_inner).per_mail.get(&message).map_or(0, Vec::len)
    }

    /// Change flags locally right away, then on the server. If the server
    /// refuses, the local change is undone. Returns the flags now in effect.
    pub async fn set_flags(&self, message: MessageId, change: FlagChange) -> Result<Flags, EngineError> {
        let started = self.start_flags(message, change);
        self.send_flags(started).await
    }

    /// The first half of [`Self::set_flags`], without waiting: the change gets its place in
    /// line. Call it in the order of the clicks, before handing the rest
    /// ([`Self::send_flags`]) to a task of its own: tasks can start in any order.
    pub fn start_flags(&self, message: MessageId, change: FlagChange) -> StartedFlags {
        StartedFlags { on_its_way: self.flag_change_on_its_way(change), message }
    }

    /// The second half of [`Self::set_flags`]: show the change here (after the changes
    /// asked for before it), send it, and take it back here should the server say no.
    pub async fn send_flags(&self, started: StartedFlags) -> Result<Flags, EngineError> {
        let StartedFlags { mut on_its_way, message } = started;
        on_its_way.show_turn().await;
        let shown = self.show_flags(&mut on_its_way, message);
        on_its_way.shown();
        let Some((after, loc)) = shown? else {
            return self.store.message_flags(message).map_err(Into::into);
        };
        let change = on_its_way.change;
        let span =
            info_span!("set_flags", message_id = message.0, folder = %folder_label(&loc.folder_path), uid = loc.uid);
        on_its_way.my_turn().await;
        let result = match on_its_way.unreachable(loc.account) {
            Some(e) => {
                debug!(message_id = message.0, "not tried: the server could not be reached for an earlier change");
                Err(e)
            }
            None => {
                let sign_ins = on_its_way.sign_ins(loc.account);
                let (result, login_failed) = self
                    .run_pooled(loc.account, 1, super::Again::Yes, |s, server| {
                        let (store, loc) = (self.store.clone(), loc.clone());
                        Box::pin(async move {
                            let target = FlagTarget::message(&store, server, &loc);
                            target.open(s).await?;
                            let uids = target.current_uids(&[message])?;
                            if uids.is_empty() {
                                return Err(EngineError::Invalid(
                                    "Message disappeared while waiting for STORE.".into(),
                                ));
                            }
                            change.send(s, &store, &[message], &uids).await
                        })
                    })
                    .instrument(span)
                    .await;
                if let Err(e) = &result {
                    on_its_way.could_not_reach(loc.account, e, login_failed, sign_ins);
                }
                result
            }
        };
        // Hold `FlagQueue.changes` across Store read+write+in-flight removal (strict
        // lock order: FlagQueue -> Store) so a concurrent click can never observe stale
        // flags or get overwritten by a rollback.
        match result {
            Ok(()) => {
                let after = {
                    let mut all = on_its_way.all();
                    let after = match self.store.message_flags(message) {
                        Ok(now) => {
                            let now = OnItsWay::settle_locked(&mut all, on_its_way.number, change, message, now, true);
                            self.store.set_message_flags(message, now)?;
                            now
                        }
                        Err(_) => after,
                    };
                    OnItsWay::remove_in_flight_locked(&mut all, on_its_way.number, &[message]);
                    after
                };
                on_its_way.forget_local(&[message]);
                let gmail_like = self.store.has_folder_with_role(loc.account, FolderRole::All)?;
                if change.seen.is_some() {
                    self.store.finish_wakes(&[message])?;
                }
                let copies = if gmail_like { change.share(&self.store, &[message])? } else { 0 };
                debug!(message_id = message.0, ?after, copies, "flags updated");
                Ok(after)
            }
            Err(e) => {
                warn!(message_id = message.0, error = %e, "flag change failed, undone locally");
                {
                    let mut all = on_its_way.all();
                    if let Ok(now) = self.store.message_flags(message) {
                        let back = OnItsWay::settle_locked(&mut all, on_its_way.number, change, message, now, false);
                        self.store.set_message_flags(message, back)?;
                    }
                    OnItsWay::remove_in_flight_locked(&mut all, on_its_way.number, &[message]);
                }
                on_its_way.forget_local(&[message]);
                Err(e)
            }
        }
    }
}

/// A flag change on one mail that has its place in line ([`SessionPool::start_flags`]).
pub struct StartedFlags {
    on_its_way: OnItsWay,
    message: MessageId,
}

impl SessionPool {
    /// Write the change here. `None`: the mail has these flags already.
    fn show_flags(
        &self,
        on_its_way: &mut OnItsWay,
        message: MessageId,
    ) -> Result<Option<(Flags, MessageLocation)>, EngineError> {
        let change = on_its_way.change;
        let number = on_its_way.number;
        let outcome = {
            let mut all = on_its_way.all();
            let before = self.store.message_flags(message)?;
            let after = change.apply(before);
            if after == before && !OnItsWay::same_flag_on_its_way_locked(&all, number, message, change) {
                return Ok(None);
            }
            let loc = self.store.message_location(message)?;
            self.store.set_message_flags(message, after)?;
            if let Some(entry) = all.sending.get_mut(&number) {
                *entry = Some(vec![loc.account]);
            }
            all.per_mail.entry(message).or_default().push(InFlight { number, folder: loc.folder, change, before });
            (after, loc)
        };
        on_its_way.messages.push(message);
        on_its_way.queue.turn.notify_waiters();
        Ok(Some(outcome))
    }
}

/// What a flag change on many messages did.
#[derive(Debug, Default)]
pub struct BulkFlagReport {
    /// Messages whose flags are now different.
    pub changed: usize,
    /// Cached rows actually changed, for counting rule matches across several actions.
    pub(crate) changed_ids: Vec<MessageId>,
    /// The first folder that failed, if any. Its messages keep their old flags.
    pub error: Option<EngineError>,
    pub accounts: Vec<AccountId>,
}

/// A message whose flags were changed locally: its id and whether its flags differ
/// now (not: only sent again behind an older change that sets them too).
type Changed = (MessageId, bool);

/// A flag change on many mails that has its place in line ([`SessionPool::start_flags_many`]).
pub struct StartedBulkFlags {
    on_its_way: OnItsWay,
    mails: BulkMails,
}

/// Which mails a bulk change is for. Looked up when the change is shown, in line.
pub(super) enum BulkMails {
    These(Vec<MessageId>),
    Rule(Vec<MessageId>),
    Wake(AccountId),
    UnreadIn(rustle_domain::FolderId),
}

impl SessionPool {
    /// Change the same flags on many messages: locally right away, then on the
    /// server with one command per folder. A folder the server refuses is undone locally.
    pub async fn set_flags_many(&self, messages: &[MessageId], change: FlagChange) -> BulkFlagReport {
        let started = self.start_flags_many(messages, change);
        self.send_flags_many(started).await
    }

    /// A cancelled automatic rule will be retried. Until STORE succeeds, the
    /// cached flag must not make that retry look like a no-op.
    pub(crate) async fn set_rule_flags(&self, ids: Vec<MessageId>, change: FlagChange) -> BulkFlagReport {
        self.send_flags_many(self.start_bulk(BulkMails::Rule(ids), change)).await
    }

    /// The first half of [`Self::set_flags_many`], without waiting (see [`Self::start_flags`]):
    /// only the place in line. The mails are changed here in the second half, so a big
    /// selection does not hold up the engine.
    pub fn start_flags_many(&self, messages: &[MessageId], change: FlagChange) -> StartedBulkFlags {
        self.start_bulk(BulkMails::These(messages.to_vec()), change)
    }

    pub(super) fn start_bulk(&self, mails: BulkMails, change: FlagChange) -> StartedBulkFlags {
        StartedBulkFlags { on_its_way: self.flag_change_on_its_way(change), mails }
    }

    /// Show the change here, mail by mail, and group the mails by folder.
    fn show_flags_many(
        &self,
        on_its_way: &mut OnItsWay,
        messages: &[MessageId],
        optimistic: bool,
        error: &mut Option<EngineError>,
    ) -> Vec<(MessageLocation, Vec<Changed>)> {
        let took = std::time::Instant::now();
        let change = on_its_way.change;
        let number = on_its_way.number;
        let mut to_write: Vec<(MessageId, Flags)> = Vec::new();
        let mut added: Vec<(MessageId, rustle_domain::FolderId, Flags)> = Vec::new();
        let mut groups: Vec<(MessageLocation, Vec<Changed>)> = Vec::new();
        {
            let mut all = on_its_way.all();
            let fetched = match self.store.message_flags_and_locations(messages) {
                Ok(fetched) => fetched,
                Err(e) => {
                    warn!(error = %e, "could not read the mails for a bulk flag change");
                    error.get_or_insert(e.into());
                    return Vec::new();
                }
            };
            for id in messages {
                let Some((before, loc)) = fetched.get(id) else {
                    // Gone in the meantime (moved or deleted): nothing to change.
                    continue;
                };
                let (before, loc) = (*before, loc.clone());
                let after = change.apply(before);
                let differs = after != before;
                let wake = change.seen == Some(false) && self.store.has_pending_wake(*id).unwrap_or(false);
                if !differs && !wake && !OnItsWay::same_flag_on_its_way_locked(&all, number, *id, change) {
                    continue;
                }
                added.push((*id, loc.folder, before));
                if optimistic {
                    to_write.push((*id, after));
                }
                let entry = (*id, differs);
                match groups.iter_mut().find(|(l, _)| l.folder == loc.folder) {
                    Some((_, list)) => list.push(entry),
                    None => groups.push((loc, vec![entry])),
                }
            }
            if let Err(e) = self.store.set_messages_flags(&to_write) {
                error.get_or_insert(e.into());
                groups.clear();
                added.clear();
            } else {
                for &(id, folder, before) in &added {
                    all.per_mail.entry(id).or_default().push(InFlight { number, folder, change, before });
                }
            }
        }
        on_its_way.messages.extend(added.into_iter().map(|(id, ..)| id));
        debug!(count = messages.len(), took_ms = took.elapsed().as_millis() as u64, "bulk flag change shown");
        groups
    }

    /// A sync can follow an offline wake, including after a restart. Read the
    /// queue again in turn, so a newer explicit mark-read takes precedence.
    #[doc(hidden)]
    pub async fn retry_wakes(&self, account: AccountId) -> Result<(), EngineError> {
        if self.store.pending_wakes(account)?.is_empty() {
            return Ok(());
        }
        // Never hold the global display queue while waiting on this account's network.
        self.wait_for_flags(account).await;
        let change = FlagChange { seen: Some(false), ..Default::default() };
        let report = self.send_flags_many(self.start_bulk(BulkMails::Wake(account), change)).await;
        report.error.map_or(Ok(()), Err)
    }

    /// Mark mail outside the local window in the same queue slot as the cached
    /// unread messages. This excludes local snoozes and the next delivery.
    async fn mark_older_read(&self, folder: rustle_domain::Folder, limit: u32, report: &mut BulkFlagReport) {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

        let account = folder.account_id;
        if !report.accounts.contains(&account) {
            report.accounts.push(account);
        }
        let count = Arc::new(AtomicUsize::new(0));
        let (result, _) = self
            .run_pooled(account, 1, super::Again::No, |s, server| {
                let folder = folder.clone();
                let store = self.store.clone();
                let count = count.clone();
                Box::pin(async move {
                    let target = FlagTarget {
                        store: &store,
                        server,
                        account,
                        folder: folder.id,
                        path: &folder.path,
                        validity: folder.uid_validity,
                    };
                    target.open(s).await?;
                    let mut older = s.search_uids("UNSEEN").await?;
                    older.retain(|uid| *uid <= limit);
                    for chunk in older.chunks(UIDS_PER_COMMAND) {
                        target.check()?;
                        s.store_flags(chunk, &["\\Seen"], &[]).await?;
                        count.fetch_add(chunk.len(), SeqCst);
                    }
                    Ok(())
                })
            })
            .await;
        report.changed += count.load(SeqCst);
        if let Err(e) = result {
            report.error = Some(e);
        }
    }

    /// The second half of [`Self::set_flags_many`].
    pub async fn send_flags_many(&self, started: StartedBulkFlags) -> BulkFlagReport {
        let StartedBulkFlags { mut on_its_way, mails } = started;
        let empty = tracing::field::Empty;
        let span = info_span!("set_flags_many", count = empty, folders = empty, accounts = empty);
        async {
            on_its_way.show_turn().await;
            let mut error = None;
            let mut older = None;
            let optimistic = !matches!(&mails, BulkMails::Rule(_));
            let messages = match mails {
                BulkMails::These(ids) | BulkMails::Rule(ids) => ids,
                BulkMails::Wake(account) => on_its_way.wakes_without_clicks(&self.store, account).unwrap_or_else(|e| {
                    error = Some(e.into());
                    Vec::new()
                }),
                // A mail shown read only because a "read" is still on its way is in it
                // too: should that one fail, this one still makes it read.
                BulkMails::UnreadIn(folder) => {
                    let read = self.store.older_uid_limit(folder).and_then(|limit| {
                        if let Some(limit) = limit {
                            older = Some((self.store.folder(folder)?, limit));
                        }
                        on_its_way.unread_with_pending(&self.store, folder)
                    });
                    read.unwrap_or_else(|e| {
                        error = Some(e.into());
                        Vec::new()
                    })
                }
            };
            let groups = self.show_flags_many(&mut on_its_way, &messages, optimistic, &mut error);
            on_its_way.shown();
            let mut accounts: Vec<AccountId> = groups.iter().map(|(loc, _)| loc.account).collect();
            if let Some((folder, _)) = &older {
                accounts.push(folder.account_id);
            }
            accounts.sort_unstable();
            accounts.dedup();
            let here = tracing::Span::current();
            here.record("count", messages.len()).record("folders", groups.len());
            here.record("accounts", tracing::field::debug(&accounts));
            // Newer changes for other accounts wait for this line until now.
            on_its_way.goes_to(accounts);
            let mut report = BulkFlagReport { error, ..Default::default() };
            let change = on_its_way.change;
            // The turn is kept for the whole change, so a later click on one of these mails
            // cannot get in between two folders.
            on_its_way.my_turn().await;
            for (loc, list) in groups {
                let ids: Vec<MessageId> = list.iter().map(|c| c.0).collect();
                // The acknowledged prefix survives replacing a lost connection.
                let sent_uids = Arc::new(std::sync::atomic::AtomicUsize::new(0));
                let result = match on_its_way.unreachable(loc.account) {
                    // An earlier folder of this account (or a change before this one) found
                    // the server gone: this folder is not tried, and waits no time-out.
                    Some(e) => {
                        debug!(folder = %folder_label(&loc.folder_path), "not tried: the server could not be reached");
                        Err(e)
                    }
                    None => {
                        let sign_ins = on_its_way.sign_ins(loc.account);
                        let (result, login_failed) = self
                            .run_pooled(loc.account, 1, super::Again::Yes, |s, server| {
                                let store = self.store.clone();
                                let (loc, ids) = (loc.clone(), ids.clone());
                                let sent_uids = sent_uids.clone();
                                Box::pin(async move {
                                    use std::sync::atomic::Ordering::SeqCst;
                                    let target = FlagTarget::message(&store, server, &loc);
                                    target.open(s).await?;
                                    for chunk in ids[sent_uids.load(SeqCst)..].chunks(UIDS_PER_COMMAND) {
                                        let uids = target.current_uids(chunk)?;
                                        if !uids.is_empty() {
                                            change.send(s, &store, chunk, &uids).await?;
                                        }
                                        // Advance by input rows, including those expunged while we waited.
                                        sent_uids.fetch_add(chunk.len(), SeqCst);
                                    }
                                    Ok(())
                                })
                            })
                            .await;
                        if let Err(e) = &result {
                            on_its_way.could_not_reach(loc.account, e, login_failed, sign_ins);
                        }
                        result
                    }
                };
                if !report.accounts.contains(&loc.account) {
                    report.accounts.push(loc.account);
                }
                match result {
                    Ok(()) => self.keep_taken(&on_its_way, &loc, &list, &mut report),
                    Err(e) => {
                        // Commands that went through before the failure stay: taking those
                        // back here would only hide the server's state until the next sync.
                        let sent = sent_uids.load(std::sync::atomic::Ordering::SeqCst).min(list.len());
                        let (taken, not_taken) = list.split_at(sent);
                        warn!(
                            folder = %folder_label(&loc.folder_path),
                            taken = taken.len(),
                            error = %e,
                            "flag change failed, undone locally"
                        );
                        if !taken.is_empty() {
                            self.keep_taken(&on_its_way, &loc, taken, &mut report);
                        }
                        self.take_back(&on_its_way, not_taken);
                        report.error.get_or_insert(e);
                    }
                }
                on_its_way.forget_local(&ids);
            }
            if report.error.is_none()
                && let Some((folder, limit)) = older
            {
                if let Some(error) = on_its_way.unreachable(folder.account_id) {
                    report.error = Some(error);
                } else {
                    self.mark_older_read(folder, limit, &mut report).await;
                }
            }
            on_its_way.sent();
            report
        }
        .instrument(span)
        .await
    }

    /// The server took the change for `list` (in `loc`): store it here as it is now.
    fn keep_taken(&self, on_its_way: &OnItsWay, loc: &MessageLocation, list: &[Changed], report: &mut BulkFlagReport) {
        let ids: Vec<MessageId> = list.iter().map(|c| c.0).collect();
        {
            let mut all = on_its_way.all();
            let current = self.store.messages_flags(&ids).unwrap_or_else(|e| {
                warn!(error = %e, "could not read flags after the server took them");
                Default::default()
            });
            let mut updates = Vec::with_capacity(list.len());
            for (id, changed) in list {
                if let Some(&now) = current.get(id) {
                    if *changed {
                        report.changed += 1;
                        report.changed_ids.push(*id);
                    }
                    let flags = OnItsWay::settle_locked(&mut all, on_its_way.number, on_its_way.change, *id, now, true);
                    updates.push((*id, flags));
                }
            }
            if let Err(e) = self.store.set_messages_flags(&updates) {
                // The server has them; the next sync brings them here.
                warn!(error = %e, "could not store flags the server took");
            }
            OnItsWay::remove_in_flight_locked(&mut all, on_its_way.number, &ids);
        }
        if on_its_way.change.seen.is_some()
            && let Err(e) = self.store.finish_wakes(&ids)
        {
            warn!(error = %e, "could not confirm snooze return");
        }
        let gmail_like = self.store.has_folder_with_role(loc.account, FolderRole::All).unwrap_or(false);
        if gmail_like {
            let _ = on_its_way.change.share(&self.store, &ids);
        }
        debug!(folder = %folder_label(&loc.folder_path), count = list.len(), "flags updated");
    }

    /// The server did not take the change for `list`: put those mails back as they were.
    fn take_back(&self, on_its_way: &OnItsWay, list: &[Changed]) {
        if list.is_empty() {
            return;
        }
        let ids: Vec<MessageId> = list.iter().map(|c| c.0).collect();
        let mut all = on_its_way.all();
        let current = match self.store.messages_flags(&ids) {
            Ok(current) => current,
            Err(e) => {
                warn!(error = %e, "could not read flags to undo them");
                Default::default()
            }
        };
        let mut rollbacks = Vec::with_capacity(list.len());
        for (id, ..) in list {
            if let Some(&now) = current.get(id) {
                let flags = OnItsWay::settle_locked(&mut all, on_its_way.number, on_its_way.change, *id, now, false);
                rollbacks.push((*id, flags));
            }
        }
        if let Err(e) = self.store.set_messages_flags(&rollbacks) {
            warn!(error = %e, "could not undo flags here; the next sync puts them right");
        }
        OnItsWay::remove_in_flight_locked(&mut all, on_its_way.number, &ids);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_change_lists() {
        let c = FlagChange { seen: Some(true), flagged: Some(false), answered: None, tag: None };
        assert_eq!(c.imap_lists(), (vec!["\\Seen"], vec!["\\Flagged"]));
        let f = c.apply(Flags { flagged: true, ..Default::default() });
        assert!(f.seen && !f.flagged);
        assert_eq!(FlagChange::default().imap_lists(), (vec![], vec![]));
    }
}
