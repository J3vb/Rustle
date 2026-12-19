//! Consume a move's destination UIDs atomically with the corresponding Inbox headers.

use std::collections::{HashMap, HashSet};

use aws_lc_rs::digest::{SHA256, digest};
use rusqlite::{Transaction, params};
use rustle_domain::{Address, Folder, FolderId, MessageHeaders, MessageId, MessageSummary};

use crate::{Result, Store, write_tx};

impl Store {
    /// Record a single MOVE or COPY response. A changed destination invalidates its UIDs.
    pub fn record_inbox_returns(&self, dest: &Folder, copied: &[(u32, u32)], rows: &[MessageSummary]) -> Result<()> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM folders WHERE id = ?1 AND account_id = ?2
             AND path = ?3 AND uid_validity = ?4 AND role = 'inbox')",
            params![dest.id.0, dest.account_id.0, dest.path, dest.uid_validity],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(());
        }
        if copied.is_empty() {
            // No COPYUID. Only try matching once, when we first see newer mail.
            let mut add = tx.prepare(
                "INSERT INTO inbox_returns (folder_id, signature, after_uid)
                 SELECT id, ?2, coalesce(highest_seen_uid, 0) FROM folders WHERE id = ?1",
            )?;
            for m in rows {
                let key = signature(m.message_id_header.as_deref(), &m.subject, m.from.as_ref(), m.date, m.size);
                add.execute(params![dest.id.0, key])?;
            }
        } else {
            let mut add = tx.prepare("INSERT OR IGNORE INTO inbox_returns (folder_id, uid) VALUES (?1, ?2)")?;
            for &(validity, uid) in copied {
                if Some(validity) == dest.uid_validity {
                    add.execute(params![dest.id.0, uid])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }
}

fn signature(id: Option<&str>, subject: &str, from: Option<&Address>, date: i64, size: u32) -> Vec<u8> {
    let fields = (id, subject, from.map(|a| &a.email), date, size);
    let bytes = serde_json::to_vec(&fields).expect("serializable headers");
    digest(&SHA256, &bytes).as_ref().to_vec()
}

pub(super) fn exclude(
    tx: &Transaction<'_>,
    folder: FolderId,
    last: u32,
    msgs: &[MessageHeaders],
    added: &mut Vec<(u32, MessageId)>,
) -> Result<()> {
    // Drop exact UIDs we passed too. An expunged UID cannot be reused in this mailbox generation.
    let mut take = tx.prepare(
        "DELETE FROM inbox_returns WHERE folder_id = ?1 AND (uid <= ?2 OR after_uid < ?2)
         RETURNING uid, signature, after_uid",
    )?;
    let mut rows = take.query(params![folder.0, last])?;
    let mut returned = HashSet::new();
    let mut pending = HashMap::new();
    while let Some(row) = rows.next()? {
        if let Some(uid) = row.get::<_, Option<u32>>(0)? {
            returned.insert(uid);
        } else {
            let key = row.get::<_, Vec<u8>>(1)?;
            let after = row.get::<_, u32>(2)?;
            *pending.entry((key, after)).or_insert(0usize) += 1;
        }
    }
    if !pending.is_empty() {
        let mut candidates: HashMap<_, Vec<_>> = HashMap::new();
        for m in msgs.iter().filter(|m| !returned.contains(&m.uid)) {
            let key = signature(m.message_id_header.as_deref(), &m.subject, m.from.as_ref(), m.date, m.size);
            candidates.entry(key).or_default().push(m.uid);
        }
        for ((key, after), count) in pending {
            let Some(uids) = candidates.get_mut(&key) else { continue };
            uids.retain(|uid| *uid > after);
            // Without a mapping, never pick an arbitrary winner over another identical delivery.
            if uids.len() == count {
                returned.extend(uids.iter().copied());
            }
        }
    }
    added.retain(|(uid, _)| !returned.contains(uid));
    Ok(())
}
