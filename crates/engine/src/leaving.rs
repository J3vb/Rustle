//! Mail on its way out of a folder: already gone here, not yet moved or deleted on the server.
//!
//! A move or delete hides its rows in the store first, so the list updates at once,
//! and then waits for a connection. A sync of that folder in the meantime still sees the
//! mail on the server and would add it back: the deleted mail jumped back into the list.
//! The move marks its mail here until the server step ends, and a sync leaves marked mail out.
//!
//! A sync watches its folder from before it asks the server for the folder's mail. Every
//! mail that starts leaving while it watches stays left out for that sync, also when the
//! move is done before the sync compares lists: the server's list is older than the move,
//! and the sync's own connection may not have heard of the move yet either.
//!
//! Folders made, renamed or deleted here are marked the same way: a sync that listed the
//! server's folders before such an edit ended must not apply that older list, or it would
//! take the renamed folder (with its rules, snoozes and kept mail) out of the store.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use rustle_domain::{AccountId, Folder, FolderId, MessageHeaders, MessageId, MessageSummary};

/// Shared between the moves and deletes ([`crate::SessionPool`]) and the syncs
/// ([`crate::SyncOptions`]) of one engine.
#[derive(Debug, Default)]
pub struct Leaving {
    inner: Mutex<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    /// Mail leaving now, with how many moves are taking it out (a second click can race the first).
    moving: HashMap<(FolderId, u32), usize>,
    /// Syncs going on: the folder each one looks at, and the mail it must leave out.
    watches: HashMap<u64, (FolderId, HashSet<u32>)>,
    next_watch: u64,
    /// Per account: how many folder edits started or ended so far, and how many go on now.
    folder_edits: HashMap<AccountId, (u64, usize)>,
    returning: HashMap<ReturnKey, Vec<(MessageId, std::time::Instant)>>,
}

/// Moving into the Inbox creates a new UID. A move refresh and IDLE can see it
/// in either order. Match only that message, once, in the intended mailbox.
#[derive(Debug, PartialEq, Eq, Hash)]
struct ReturnKey {
    folder: FolderId,
    validity: Option<u32>,
    header: Option<String>,
    subject: String,
    from: Option<String>,
    date: i64,
    size: u32,
}

const RETURN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15 * 60);

impl Leaving {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        // Only sets and counters behind the lock: a panic elsewhere cannot leave them half done.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Register before MOVE, so even IDLE that beats the reply recognises a return.
    pub(crate) fn returning(&self, dest: &Folder, rows: Vec<MessageSummary>) {
        let mut inner = self.lock();
        inner.returning.retain(|_, pending| {
            pending.retain(|(_, at)| at.elapsed() < RETURN_TIMEOUT);
            !pending.is_empty()
        });
        for m in rows {
            if m.folder_id == dest.id {
                continue;
            }
            let key = ReturnKey {
                folder: dest.id,
                validity: dest.uid_validity,
                header: m.message_id_header,
                subject: m.subject,
                from: m.from.map(|a| a.email),
                date: m.date,
                size: m.size,
            };
            inner.returning.entry(key).or_default().push((m.id, std::time::Instant::now()));
        }
    }

    pub(crate) fn cancel_returns(&self, ids: &[MessageId]) {
        let ids: HashSet<_> = ids.iter().copied().collect();
        self.lock().returning.retain(|_, pending| {
            pending.retain(|(id, _)| !ids.contains(id));
            !pending.is_empty()
        });
    }

    pub(crate) fn was_returned(&self, dest: &Folder, h: &MessageHeaders) -> bool {
        let mut inner = self.lock();
        if inner.returning.is_empty() {
            return false;
        }
        let key = ReturnKey {
            folder: dest.id,
            validity: dest.uid_validity,
            header: h.message_id_header.clone(),
            subject: h.subject.clone(),
            from: h.from.as_ref().map(|a| a.email.clone()),
            date: h.date,
            size: h.size,
        };
        let Some(pending) = inner.returning.get_mut(&key) else { return false };
        let matched = pending.pop().is_some_and(|(_, at)| at.elapsed() < RETURN_TIMEOUT);
        if pending.is_empty() {
            inner.returning.remove(&key);
        }
        matched
    }

    /// Mark mail as leaving `folder`, before its rows are taken out of the store.
    /// It stays marked until the returned guard is dropped (the server step ended).
    pub fn start(self: &Arc<Self>, folder: FolderId, uids: &[u32]) -> LeavingGuard {
        let mut inner = self.lock();
        for &uid in uids {
            *inner.moving.entry((folder, uid)).or_default() += 1;
        }
        for (watched, out) in inner.watches.values_mut() {
            if *watched == folder {
                out.extend(uids.iter().copied());
            }
        }
        LeavingGuard { leaving: self.clone(), folder, uids: uids.to_vec() }
    }

    /// A folder of `account` is being made, renamed or deleted, from before the server is
    /// asked until the store is updated: hold the returned guard for that whole time.
    pub fn folder_edit(self: &Arc<Self>, account: AccountId) -> FolderEditGuard {
        let mut inner = self.lock();
        let edits = inner.folder_edits.entry(account).or_default();
        edits.0 += 1;
        edits.1 += 1;
        FolderEditGuard { leaving: self.clone(), account }
    }

    /// Where the folder edits of `account` stand: take it before asking the server for its folders.
    pub fn folder_edits_seen(&self, account: AccountId) -> u64 {
        self.lock().folder_edits.get(&account).map_or(0, |e| e.0)
    }

    /// Runs `apply` (writing the server's folder list to the store) only when no folder
    /// edit of `account` started since `seen` or goes on now. None can start while it runs.
    pub fn apply_folder_list<R>(&self, account: AccountId, seen: u64, apply: impl FnOnce() -> R) -> Option<R> {
        let inner = self.lock();
        let calm = inner.folder_edits.get(&account).is_none_or(|e| e.0 == seen && e.1 == 0);
        let out = calm.then(apply);
        drop(inner);
        out
    }

    /// Start watching `folder` for a sync: call before asking the server for its mail.
    pub fn watch(self: &Arc<Self>, folder: FolderId) -> LeavingWatch {
        let mut inner = self.lock();
        let now: HashSet<u32> = inner.moving.keys().filter(|(f, _)| *f == folder).map(|(_, uid)| *uid).collect();
        let id = inner.next_watch;
        inner.next_watch += 1;
        inner.watches.insert(id, (folder, now));
        LeavingWatch { leaving: self.clone(), id }
    }
}

/// Keeps mail marked as leaving; dropping it ends the mark, however the server step ended.
#[must_use = "the mail is only marked while the guard lives"]
pub struct LeavingGuard {
    leaving: Arc<Leaving>,
    folder: FolderId,
    uids: Vec<u32>,
}

/// Keeps a folder edit marked; dropping it ends the mark, however the edit ended.
#[must_use]
pub struct FolderEditGuard {
    leaving: Arc<Leaving>,
    account: AccountId,
}

impl Drop for FolderEditGuard {
    fn drop(&mut self) {
        let mut inner = self.leaving.lock();
        if let Some(edits) = inner.folder_edits.get_mut(&self.account) {
            edits.0 += 1;
            edits.1 = edits.1.saturating_sub(1);
        }
    }
}

impl Drop for LeavingGuard {
    fn drop(&mut self) {
        let mut inner = self.leaving.lock();
        for &uid in &self.uids {
            let key = (self.folder, uid);
            if let Some(count) = inner.moving.get_mut(&key) {
                *count -= 1;
                if *count == 0 {
                    inner.moving.remove(&key);
                }
            }
        }
    }
}

/// What one sync of one folder must leave out.
pub struct LeavingWatch {
    leaving: Arc<Leaving>,
    id: u64,
}

impl LeavingWatch {
    /// Mail that left (or is leaving) the folder since this watch started.
    pub fn left_out(&self) -> HashSet<u32> {
        self.leaving.lock().watches.get(&self.id).map(|(_, out)| out.clone()).unwrap_or_default()
    }
}

impl Drop for LeavingWatch {
    fn drop(&mut self) {
        self.leaving.lock().watches.remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_watch_keeps_mail_that_left_while_it_watched_and_forgets_it_after() {
        let leaving = Arc::new(Leaving::default());
        let (inbox, other) = (FolderId(1), FolderId(2));
        let before = leaving.start(inbox, &[1]);
        let watch = leaving.watch(inbox);
        assert_eq!(watch.left_out(), HashSet::from([1]), "leaving when the watch started");
        let during = leaving.start(inbox, &[2]);
        let _elsewhere = leaving.start(other, &[3]);
        drop(during);
        drop(before);
        assert_eq!(watch.left_out(), HashSet::from([1, 2]), "done meanwhile: still left out");
        drop(watch);
        assert!(leaving.watch(inbox).left_out().is_empty(), "a new sync sees the server's word again");
        let inner = leaving.lock();
        assert!(inner.watches.is_empty(), "every watch removed itself");
        assert_eq!(inner.moving.len(), 1, "only the other folder's mail is still leaving");
    }

    #[test]
    fn two_moves_of_the_same_mail_keep_it_marked_until_both_end() {
        let leaving = Arc::new(Leaving::default());
        let inbox = FolderId(1);
        let first = leaving.start(inbox, &[7]);
        let second = leaving.start(inbox, &[7]);
        drop(first);
        assert_eq!(leaving.watch(inbox).left_out(), HashSet::from([7]));
        drop(second);
        assert!(leaving.watch(inbox).left_out().is_empty());
    }

    /// Audit H11: a sync listed the folders, a rename went through meanwhile, and the sync
    /// then took the renamed folder out of the store with everything that hung on it.
    #[test]
    fn a_folder_list_from_before_or_during_a_folder_edit_is_not_applied() {
        let leaving = Arc::new(Leaving::default());
        let (me, other) = (AccountId(1), AccountId(2));
        let seen = leaving.folder_edits_seen(me);
        let edit = leaving.folder_edit(me);
        assert_eq!(leaving.apply_folder_list(me, seen, || ()), None, "an edit goes on");
        assert_eq!(leaving.apply_folder_list(other, leaving.folder_edits_seen(other), || 1), Some(1));
        drop(edit);
        assert_eq!(leaving.apply_folder_list(me, seen, || ()), None, "the list is older than the edit");
        let fresh = leaving.folder_edits_seen(me);
        assert_eq!(leaving.apply_folder_list(me, fresh, || 2), Some(2), "a list asked for after it is fine");
    }
}
