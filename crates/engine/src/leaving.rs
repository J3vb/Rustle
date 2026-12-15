//! Mail on its way out of a folder: already gone here, not yet moved or deleted on the server.
//!
//! A move or delete takes the rows out of the store first, so the list updates at once,
//! and then waits for a connection. A sync of that folder in the meantime still sees the
//! mail on the server and would add it back: the deleted mail jumped back into the list.
//! The move marks its mail here until the server step ends, and a sync leaves marked mail out.
//! Once the step is done the server no longer has the mail; if it failed, the next sync
//! brings the mail back.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use rustle_domain::FolderId;

/// Shared between the moves and deletes ([`crate::SessionPool`]) and the syncs
/// ([`crate::SyncOptions`]) of one engine.
#[derive(Debug, Default)]
pub struct Leaving {
    /// Mail leaving now, with how many moves are taking it out (a second click can race the first).
    moving: Mutex<HashMap<(FolderId, u32), usize>>,
}

impl Leaving {
    fn lock(&self) -> MutexGuard<'_, HashMap<(FolderId, u32), usize>> {
        // Only counters behind the lock: a panic elsewhere cannot leave them half done.
        self.moving.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Mark mail as leaving `folder`, before its rows are taken out of the store.
    /// It stays marked until the returned guard is dropped (the server step ended).
    pub fn start(self: &Arc<Self>, folder: FolderId, uids: &[u32]) -> LeavingGuard {
        let mut moving = self.lock();
        for &uid in uids {
            *moving.entry((folder, uid)).or_default() += 1;
        }
        LeavingGuard { leaving: self.clone(), folder, uids: uids.to_vec() }
    }

    /// Mail of `folder` that is on its way out right now.
    pub fn now(&self, folder: FolderId) -> HashSet<u32> {
        self.lock().keys().filter(|(f, _)| *f == folder).map(|(_, uid)| *uid).collect()
    }
}

/// Keeps mail marked as leaving; dropping it ends the mark, however the server step ended.
#[must_use = "the mail is only marked while the guard lives"]
pub struct LeavingGuard {
    leaving: Arc<Leaving>,
    folder: FolderId,
    uids: Vec<u32>,
}

impl Drop for LeavingGuard {
    fn drop(&mut self) {
        let mut moving = self.leaving.lock();
        for &uid in &self.uids {
            let key = (self.folder, uid);
            if let Some(count) = moving.get_mut(&key) {
                *count -= 1;
                if *count == 0 {
                    moving.remove(&key);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mail_is_leaving_until_every_move_of_it_ended() {
        let leaving = Arc::new(Leaving::default());
        let (inbox, other) = (FolderId(1), FolderId(2));
        let first = leaving.start(inbox, &[7, 8]);
        let second = leaving.start(inbox, &[7]);
        let _elsewhere = leaving.start(other, &[9]);
        assert_eq!(leaving.now(inbox), HashSet::from([7, 8]));
        drop(first);
        assert_eq!(leaving.now(inbox), HashSet::from([7]), "the second move of 7 still runs");
        drop(second);
        assert!(leaving.now(inbox).is_empty());
        assert_eq!(leaving.now(other), HashSet::from([9]));
    }
}
