//! The read and flagged state of mail as a sync finds it on the server, and how
//! a change made here shortly before wins over it.

use rusqlite::params;
use rustle_domain::{Flags, FolderId};

use crate::{Result, Store, write_tx};

/// How long (seconds) a flag changed here wins over what a sync read from the
/// server: long enough for the change to reach the server, short enough that a
/// change made in another mail app still arrives with the next sync.
pub const LOCAL_FLAGS_WIN: i64 = 60;

impl Store {
    /// Make "read" and "flagged" of the folder's mail match the server's lists of
    /// unread and flagged UIDs. Other flags stay. Returns how many messages changed.
    /// `keep_after`: see [`Store::update_flags`].
    pub fn apply_unseen_and_flagged(
        &self,
        folder: FolderId,
        unseen: &[u32],
        flagged: &[u32],
        keep_after: i64,
    ) -> Result<usize> {
        let unseen: std::collections::HashSet<u32> = unseen.iter().copied().collect();
        let flagged: std::collections::HashSet<u32> = flagged.iter().copied().collect();
        let rows: Vec<(u32, i64)> = {
            let conn = self.conn();
            let mut stmt = conn.prepare("SELECT uid, flags FROM messages WHERE folder_id = ?1")?;
            stmt.query_map([folder.0], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?
        };
        let changes: Vec<(u32, Flags)> = rows
            .into_iter()
            .filter_map(|(uid, bits)| {
                let old = Flags::from_bits(bits);
                let new = Flags { seen: !unseen.contains(&uid), flagged: flagged.contains(&uid), ..old };
                (new != old).then_some((uid, new))
            })
            .collect();
        if changes.is_empty() { Ok(0) } else { self.update_flags(folder, &changes, keep_after) }
    }

    /// Update flags for existing messages. Unknown UIDs are ignored.
    /// Store the flags a sync read from the server. A message whose flags were changed
    /// here after `keep_after` (Unix seconds) keeps them: the change may not have
    /// reached the server yet when it answered. Returns how many messages changed.
    pub fn update_flags(&self, folder: FolderId, flags: &[(u32, Flags)], keep_after: i64) -> Result<usize> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        let mut changed = 0;
        {
            let mut stmt = tx.prepare(
                "UPDATE messages SET flags = ?3
                 WHERE folder_id = ?1 AND uid = ?2 AND flags != ?3 AND flags_changed_at <= ?4",
            )?;
            for (uid, f) in flags {
                changed += stmt.execute(params![folder.0, *uid as i64, f.to_bits(), keep_after])?;
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Were flags of this folder's mail changed here after `after` (Unix seconds)?
    pub fn flags_changed_here_after(&self, folder: FolderId, after: i64) -> Result<bool> {
        Ok(self.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM messages WHERE folder_id = ?1 AND flags_changed_at > ?2)",
            params![folder.0, after],
            |r| r.get(0),
        )?)
    }
}
