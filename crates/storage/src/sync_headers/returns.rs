//! Consume a move's destination UIDs atomically with the corresponding Inbox headers.

use std::collections::{HashMap, HashSet};

use aws_lc_rs::digest::{SHA256, digest};
use rusqlite::{OptionalExtension, Transaction, params};
use rustle_domain::{AccountId, Address, Folder, FolderId, MessageHeaders, MessageId, MessageSummary};

use crate::{Result, Store, StoreError, write_tx};

impl Store {
    /// Commit the fallback before sending MOVE. Cancellation may leave no reply to record.
    /// The caller holds the Inbox sync lock until finish_inbox_return completes.
    pub fn begin_inbox_return(&self, dest: &Folder, after: u32, rows: &[MessageSummary]) -> Result<Vec<i64>> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        if !same_inbox(&tx, dest)? {
            return Err(StoreError::InvalidInput("Inbox changed. Sync and try again."));
        }
        let mut markers = Vec::with_capacity(rows.len());
        {
            let mut add = tx.prepare(
                "INSERT INTO inbox_returns (folder_id, signature, after_uid, uncertain)
                 SELECT id, ?2, max(coalesce(highest_seen_uid, 0), ?3), ?4 FROM folders WHERE id = ?1
                 RETURNING rowid",
            )?;
            for m in rows {
                let id = m.message_id_header.as_deref();
                let key = signature(id, &m.subject, m.from.as_ref(), Some(&m.to), m.date, m.size);
                // Without a Message-ID even a single match needs a positive reply to silence its notice.
                let uncertain = id.is_none_or(|id| id.trim().is_empty());
                markers.push(add.query_row(params![dest.id.0, key, after, uncertain], |r| r.get(0))?);
            }
        }
        tx.commit()?;
        Ok(markers)
    }

    /// Replace this command's markers with COPYUID, confirm the fallback, or remove
    /// only these markers on refusal. On a lost reply leave the fallback untouched.
    pub fn finish_inbox_return(
        &self,
        dest: &Folder,
        markers: &[i64],
        copied: &[(u32, u32)],
        applied: bool,
    ) -> Result<()> {
        self.reconcile_inbox_return(dest, markers.iter().map(|&id| (id, applied)), copied)
    }

    /// Commit each (marker, moved) outcome together, including partial MOVE failures.
    pub fn reconcile_inbox_return(
        &self,
        dest: &Folder,
        outcomes: impl Iterator<Item = (i64, bool)>,
        copied: &[(u32, u32)],
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        if !same_inbox(&tx, dest)? {
            return Ok(());
        }
        {
            let mut confirm = tx.prepare(
                "UPDATE inbox_returns SET uncertain = 0 WHERE folder_id = ?1 AND rowid = ?2 AND uid IS NULL",
            )?;
            let mut remove =
                tx.prepare("DELETE FROM inbox_returns WHERE folder_id = ?1 AND rowid = ?2 AND uid IS NULL")?;
            for (marker, moved) in outcomes {
                let finish = if moved && copied.is_empty() { &mut confirm } else { &mut remove };
                finish.execute(params![dest.id.0, marker])?;
            }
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

    /// The rules are about to move these mails. Should one come back to the Inbox from
    /// another device, the automatic rules leave it there. Mail without a Message-ID
    /// cannot be told apart from a new one, and is not remembered.
    pub fn remember_rule_moves(&self, ids: impl Iterator<Item = MessageId>) -> Result<()> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        {
            let mut find = tx.prepare(&format!("SELECT {} FROM messages WHERE id = ?1", crate::SUMMARY_COLUMNS))?;
            let mut owner = tx.prepare("SELECT account_id FROM folders WHERE id = ?1")?;
            let mut add = tx.prepare("INSERT OR IGNORE INTO rule_moved (account_id, signature) VALUES (?1, ?2)")?;
            for id in ids {
                let Some(m) = find.query_row([id.0], crate::summary_row).optional()? else { continue };
                let Some(header) = m.message_id_header.as_deref().filter(|h| !h.trim().is_empty()) else { continue };
                let key = signature(Some(header), &m.subject, m.from.as_ref(), Some(&m.to), m.date, m.size);
                let account: i64 = owner.query_row([m.folder_id.0], |r| r.get(0))?;
                add.execute(params![account, key])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// A possible return still gets an unread notice. Only automatic rules skip it.
    pub fn ambiguous_returns(&self, account: AccountId) -> Result<HashSet<MessageId>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT a.message_id FROM ambiguous_returns a JOIN messages m ON m.id = a.message_id
             JOIN folders f ON f.id = m.folder_id WHERE f.account_id = ?1",
        )?;
        let rows = stmt.query_map([account.0], |r| Ok(MessageId(r.get(0)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

fn same_inbox(tx: &Transaction<'_>, dest: &Folder) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM folders WHERE id = ?1 AND account_id = ?2
         AND path = ?3 AND uid_validity = ?4 AND role = 'inbox' AND selectable)",
        params![dest.id.0, dest.account_id.0, dest.path, dest.uid_validity],
        |r| r.get(0),
    )?)
}

// Older pending markers are bare SHA-256 digests. Tag new ones so upgrades
// only need to compute both keys while an old move is still outstanding.
const LEGACY_KEY_LEN: usize = 32;
const SIGNATURE_VERSION: u8 = 2;

// Use all the address fields a rule can match. Even an empty recipient list
// is distinct from a marker written by a version that did not record To.
fn signature(
    id: Option<&str>,
    subject: &str,
    from: Option<&Address>,
    to: Option<&[Address]>,
    date: i64,
    size: u32,
) -> Vec<u8> {
    let bytes = match to {
        Some(to) => serde_json::to_vec(&(id, subject, from, to, date, size)),
        None => serde_json::to_vec(&(id, subject, from.map(|a| &a.email), date, size)),
    }
    .expect("serializable headers");
    let mut key = digest(&SHA256, &bytes).as_ref().to_vec();
    if to.is_some() {
        key.push(SIGNATURE_VERSION);
    }
    key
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
         RETURNING uid, signature, after_uid, uncertain",
    )?;
    let mut rows = take.query(params![folder.0, last])?;
    let mut returned = HashSet::new();
    let mut pending: HashMap<_, Vec<_>> = HashMap::new();
    while let Some(row) = rows.next()? {
        if let Some(uid) = row.get::<_, Option<u32>>(0)? {
            returned.insert(uid);
        } else {
            let key = row.get::<_, Vec<u8>>(1)?;
            let after = row.get::<_, u32>(2)?;
            pending.entry(key).or_default().push((after, row.get::<_, bool>(3)?));
        }
    }
    if !pending.is_empty() {
        let mut candidates: HashMap<_, Vec<_>> = HashMap::new();
        let legacy = pending.keys().any(|key| key.len() == LEGACY_KEY_LEN);
        for m in msgs.iter().filter(|m| !returned.contains(&m.uid)) {
            let id = m.message_id_header.as_deref();
            let key = signature(id, &m.subject, m.from.as_ref(), Some(&m.to), m.date, m.size);
            candidates.entry(key).or_default().push(m.uid);
            if legacy {
                let key = signature(id, &m.subject, m.from.as_ref(), None, m.date, m.size);
                candidates.entry(key).or_default().push(m.uid);
            }
        }
        let mut ambiguous = HashSet::new();
        for (key, mut moves) in pending {
            let Some(uids) = candidates.get_mut(&key) else { continue };
            // Different batches can have different UIDNEXT bounds. Match them in order.
            moves.sort_unstable();
            uids.retain(|uid| *uid > moves[0].0);
            uids.sort_unstable();
            let certain = uids.len() == moves.len()
                && uids.iter().zip(moves).all(|(&uid, (after, uncertain))| uid > after && !uncertain);
            if certain {
                returned.extend(uids.iter().copied());
            } else {
                ambiguous.extend(uids.iter().copied());
            }
        }
        let mut protect = tx.prepare("INSERT OR IGNORE INTO ambiguous_returns (message_id) VALUES (?1)")?;
        for (uid, id) in added.iter() {
            if ambiguous.contains(uid) {
                protect.execute([id.0])?;
            }
        }
    }
    added.retain(|(uid, _)| !returned.contains(uid));
    Ok(())
}

/// New rows in the Inbox that a rule moved away before: the automatic rules skip them,
/// as they do a possible return. The new-mail notice still comes.
pub(super) fn protect_rule_moved(
    tx: &Transaction<'_>,
    folder: FolderId,
    msgs: &[MessageHeaders],
    added: &[(u32, MessageId)],
) -> Result<()> {
    let account: i64 = tx.query_row("SELECT account_id FROM folders WHERE id = ?1", [folder.0], |r| r.get(0))?;
    let any = "SELECT EXISTS(SELECT 1 FROM rule_moved WHERE account_id = ?1)";
    if added.is_empty() || !tx.query_row(any, [account], |r| r.get::<_, bool>(0))? {
        return Ok(());
    }
    let new: HashMap<u32, MessageId> = added.iter().copied().collect();
    let mut moved = tx.prepare("SELECT 1 FROM rule_moved WHERE account_id = ?1 AND signature = ?2")?;
    let mut protect = tx.prepare("INSERT OR IGNORE INTO ambiguous_returns (message_id) VALUES (?1)")?;
    for m in msgs {
        let Some(id) = new.get(&m.uid) else { continue };
        let header = m.message_id_header.as_deref();
        let key = signature(header, &m.subject, m.from.as_ref(), Some(&m.to), m.date, m.size);
        if moved.exists(params![account, key])? {
            protect.execute([id.0])?;
        }
    }
    Ok(())
}

#[test]
fn old_return_markers_use_the_original_header_tuple() {
    let from = Address { name: Some("Shop".into()), email: "shop@example.org".into() };
    let legacy = signature(None, "Offer", Some(&from), None, 1, 1024);
    let bytes = br#"[null,"Offer","shop@example.org",1,1024]"#;
    assert_eq!(legacy, digest(&SHA256, bytes).as_ref());
    assert_eq!(legacy.len(), LEGACY_KEY_LEN);
    let current = signature(None, "Offer", Some(&from), Some(&[]), 1, 1024);
    assert_ne!(current.len(), LEGACY_KEY_LEN);
}
