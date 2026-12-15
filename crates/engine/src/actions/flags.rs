//! Flag changes (read, starred, answered): shown here at once, sent to the server in the
//! order they were asked for, and taken back when the server says no.

use std::collections::HashMap;

use rustle_domain::folder_label;
use rustle_domain::{AccountId, Flags, FolderRole, MessageId, MessageLocation};
use tracing::{Instrument, debug, info_span, warn};

use super::{SessionPool, UIDS_PER_COMMAND, check_validity};
use crate::EngineError;

/// Per mail, the flag changes on their way, each with a number of its own.
#[derive(Default)]
pub(super) struct FlagChanges {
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
        if let Some((ix, _)) = self.change.tag {
            let (ix, was) = (ix as usize, before.has_tag(ix as usize));
            let same_tag = |c: &InFlight| c.change.tag.is_some_and(|(t, _)| t as usize == ix);
            match list.iter_mut().find(|c| c.number > self.number && same_tag(c)) {
                Some(newer) => newer.before = newer.before.with_tag(ix, was),
                None => now = now.with_tag(ix, was),
            }
        }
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
        let span =
            info_span!("set_flags", message_id = message.0, folder = %folder_label(&loc.folder_path), uid = loc.uid);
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
        // The turn is kept until what follows is written here too (it ends with this
        // function): a newer change must not finish in between and be written over.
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

/// A message whose flags were changed locally: its id and UID.
type Changed = (MessageId, u32);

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
                        debug!(folder = %folder_label(&loc.folder_path), count = list.len(), "flags updated");
                    }
                    Err(e) => {
                        warn!(folder = %folder_label(&loc.folder_path), error = %e, "flag change failed, undone locally");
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
