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

use rustle_domain::{AccountId, FolderId};

/// Shared between the moves and deletes ([`crate::SessionPool`]) and the syncs
/// ([`crate::SyncOptions`]) of one engine.
#[derive(Debug, Default)]
pub struct Leaving {
    inner: Mutex<Inner>,
    /// An Inbox sync must see the move's COPYUID before classifying new deliveries.
    pub(crate) returns: crate::sync::FolderLocks,
}

// A UID identifies mail only within one generation of its mailbox.
type Mail = (Option<u32>, u32);

#[derive(Debug, Default)]
struct Inner {
    /// Mail leaving now, with how many moves are taking it out (a second click can race the first).
    moving: HashMap<(FolderId, Mail), usize>,
    /// Of those, the mail one move, delete or "Empty" holds: no other one may take it.
    claimed: HashSet<(FolderId, Mail)>,
    /// Syncs going on: the folder each one looks at, and the mail it must leave out.
    watches: HashMap<u64, (FolderId, HashSet<Mail>)>,
    next_watch: u64,
    /// Per account: how many folder edits started or ended so far, and how many go on now.
    folder_edits: HashMap<AccountId, (u64, usize)>,
}

impl Leaving {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        // Only sets and counters behind the lock: a panic elsewhere cannot leave them half done.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Mark mail as leaving `folder`, before its rows are taken out of the store.
    /// It stays marked until the returned guard is dropped (the server step ended).
    pub fn start(self: &Arc<Self>, folder: FolderId, uids: &[u32]) -> LeavingGuard {
        self.start_in(folder, None, uids)
    }

    pub(crate) fn start_in(self: &Arc<Self>, folder: FolderId, validity: Option<u32>, uids: &[u32]) -> LeavingGuard {
        let mut inner = self.lock();
        for &uid in uids {
            *inner.moving.entry((folder, (validity, uid))).or_default() += 1;
        }
        for (watched, out) in inner.watches.values_mut() {
            if *watched == folder {
                out.extend(uids.iter().map(|&uid| (validity, uid)));
            }
        }
        LeavingGuard { leaving: self.clone(), folder, validity, uids: uids.to_vec(), claim: false }
    }

    /// Like [`Self::start_in`], for the mail that no other move or delete holds: gives back
    /// those UIDs. Call it before waiting for anything, so an "Empty" meanwhile knows.
    pub(crate) fn claim(
        self: &Arc<Self>,
        folder: FolderId,
        validity: Option<u32>,
        uids: &[u32],
    ) -> (LeavingGuard, Vec<u32>) {
        let mine: Vec<u32> = {
            let mut inner = self.lock();
            uids.iter().copied().filter(|&uid| inner.claimed.insert((folder, (validity, uid)))).collect()
        };
        let mut guard = self.start_in(folder, validity, &mine);
        guard.claim = true;
        (guard, mine)
    }

    /// Is a move or delete still taking mail out of `folder`?
    pub(crate) fn any_claimed(&self, folder: FolderId) -> bool {
        self.lock().claimed.iter().any(|(f, _)| *f == folder)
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
        let now = inner.moving.keys().filter(|(f, _)| *f == folder).map(|(_, mail)| *mail).collect();
        let id = inner.next_watch;
        inner.next_watch += 1;
        inner.watches.insert(id, (folder, now));
        LeavingWatch { leaving: self.clone(), id, validity: None }
    }
}

/// Keeps mail marked as leaving; dropping it ends the mark, however the server step ended.
#[must_use = "the mail is only marked while the guard lives"]
pub struct LeavingGuard {
    leaving: Arc<Leaving>,
    folder: FolderId,
    validity: Option<u32>,
    uids: Vec<u32>,
    claim: bool,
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
            let key = (self.folder, (self.validity, uid));
            if self.claim {
                inner.claimed.remove(&key);
            }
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
    validity: Option<u32>,
}

impl LeavingWatch {
    /// Start watching before EXAMINE, then select the generation in its reply.
    pub(crate) fn in_generation(mut self, validity: u32) -> Self {
        self.validity = Some(validity);
        self
    }

    /// Mail that left (or is leaving) the folder since this watch started.
    pub fn left_out(&self) -> HashSet<u32> {
        let inner = self.leaving.lock();
        let Some((_, out)) = inner.watches.get(&self.id) else { return HashSet::new() };
        out.iter()
            .filter(|(v, _)| self.validity.is_none() || v.is_none() || *v == self.validity)
            .map(|(_, uid)| *uid)
            .collect()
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
