//! Carry local mail actions across a UIDVALIDITY reset in the same folder.
//! A normal deletion never reaches this path, even if an identical mail remains.

use rusqlite::{Transaction, params};
use rustle_domain::{FolderId, MessageId};

use crate::{Result, Store, snooze, write_tx};

const PENDING: &str = "SELECT EXISTS(SELECT 1 FROM snoozed_kept WHERE folder_id = ?1)";
// Existing recovery records use 0 for no delivery and 1 for an ordinary delivery.
const AMBIGUOUS_ARRIVAL: u8 = 2;

const SAME_DELIVERY: &str = "m.folder_id = k.folder_id
    AND coalesce(m.message_id_header, '') = k.message_id_header
    AND (k.headers = json_array(m.subject, m.from_name, m.from_email, m.to_json, m.date, m.size, m.cc_json)
         OR k.headers = json_array(m.subject, m.from_name, m.from_email, m.to_json, m.date, m.size)
         OR k.headers = '')";
const SAME_REPLACEMENT: &str = "r.message_id = m.id
    AND (r.folder_id, r.message_id_header, r.headers) = (k.folder_id, k.message_id_header, k.headers)";

/// Remember which live row the user snoozed. A matching row can disappear
/// before the last page, so leave the preserved action intact until recovery.
pub(crate) fn supersede_snooze(tx: &Transaction<'_>, id: MessageId) -> Result<()> {
    tx.execute(
        &format!(
            "INSERT OR IGNORE INTO snooze_replacements (message_id, folder_id, message_id_header, headers)
             SELECT m.id, k.folder_id, k.message_id_header, k.headers
             FROM messages m JOIN snoozed_kept k ON {SAME_DELIVERY}
             WHERE m.id = ?1 AND (k.until IS NOT NULL OR k.wake != 0)"
        ),
        [id.0],
    )?;
    Ok(())
}

/// Run under the same writer lock as the deletion. Do not guess which delivery
/// survived when the old folder already contained indistinguishable copies.
pub(super) fn preserve(tx: &Transaction<'_>, folder: FolderId) -> Result<()> {
    // A replacement on the sole current match survives a second reset.
    // Reconciliation has already removed markers for deleted rows.
    tx.execute(
        &format!(
            "UPDATE snoozed_kept AS k SET until = NULL, origins = '[]', wake = 0
             WHERE k.folder_id = ?1 AND EXISTS (
                 SELECT 1 FROM messages m LEFT JOIN snooze_replacements r ON {SAME_REPLACEMENT}
                 WHERE {SAME_DELIVERY}
                 GROUP BY m.folder_id HAVING count(*) = 1 AND count(r.message_id) = 1
             )"
        ),
        [folder.0],
    )?;
    tx.execute(
        "DELETE FROM snoozed_kept WHERE folder_id = ?1 AND until IS NULL AND wake = 0 AND arrival = 0",
        [folder.0],
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO snoozed_kept
             (folder_id, message_id_header, headers, until, origins, wake, arrival)
         SELECT m.folder_id, coalesce(m.message_id_header, ''),
                CASE WHEN m.cc_json IS NULL
                     THEN json_array(m.subject, m.from_name, m.from_email, m.to_json, m.date, m.size)
                     ELSE json_array(m.subject, m.from_name, m.from_email, m.to_json, m.date, m.size, m.cc_json) END,
                s.until, json_insert(coalesce(s.origins, '[]'), '$[#]', m.id),
                w.message_id IS NOT NULL,
                CASE WHEN a.message_id IS NULL THEN 0 WHEN ar.message_id IS NULL THEN 1 ELSE ?2 END
         FROM messages m
         LEFT JOIN snoozed s ON s.message_id = m.id
         LEFT JOIN pending_wakes w ON w.message_id = m.id AND (m.flags & 1) = 0
         LEFT JOIN pending_inbox_arrivals a ON a.message_id = m.id
         LEFT JOIN ambiguous_returns ar ON ar.message_id = m.id
         WHERE m.folder_id = ?1 AND coalesce(s.message_id, w.message_id, a.message_id) IS NOT NULL
           AND NOT EXISTS (
               SELECT 1 FROM messages d WHERE d.folder_id = m.folder_id AND d.id != m.id
                 AND d.message_id_header IS m.message_id_header
                 AND (d.subject, d.from_name, d.from_email, d.to_json, d.date, d.size) IS
                     (m.subject, m.from_name, m.from_email, m.to_json, m.date, m.size)
                 AND (d.cc_json IS NULL OR m.cc_json IS NULL OR d.cc_json = m.cc_json)
           )",
        params![folder.0, AMBIGUOUS_ARRIVAL],
    )?;
    Ok(())
}

struct Match {
    id: MessageId,
    until: Option<i64>,
    origins: String,
    wake: bool,
    arrival: u8,
}

/// A later page can contain another delivery with exactly the same headers.
/// Wait for the complete folder before using any match.
fn restore(tx: &Transaction<'_>, folder: FolderId) -> Result<()> {
    if !tx.query_row(PENDING, [folder.0], |r| r.get::<_, bool>(0))? {
        return Ok(());
    }
    // A replacement row still counts toward ambiguity.
    let mut find = tx.prepare(&format!(
        "SELECT min(m.id), CASE WHEN r.message_id IS NULL THEN k.until END,
                 k.origins, k.wake AND r.message_id IS NULL, k.arrival
         FROM snoozed_kept k JOIN messages m ON {SAME_DELIVERY}
         LEFT JOIN snooze_replacements r ON {SAME_REPLACEMENT}
         WHERE k.folder_id = ?1
         GROUP BY k.message_id_header, k.headers HAVING count(*) = 1"
    ))?;
    let rows = find.query_map([folder.0], |r| {
        Ok(Match {
            id: MessageId(r.get(0)?),
            until: r.get(1)?,
            origins: r.get(2)?,
            wake: r.get(3)?,
            arrival: r.get(4)?,
        })
    })?;
    let mut wakes = Vec::new();
    for m in rows.collect::<rusqlite::Result<Vec<_>>>()? {
        if let Some(until) = m.until {
            tx.execute(
                "INSERT OR IGNORE INTO snoozed (message_id, until, origins) VALUES (?1, ?2, ?3)",
                params![m.id.0, until, m.origins],
            )?;
        }
        if m.wake {
            wakes.push(m.id);
        }
        if m.arrival == AMBIGUOUS_ARRIVAL {
            tx.execute("INSERT OR IGNORE INTO ambiguous_returns (message_id) VALUES (?1)", [m.id.0])?;
        }
        if m.arrival != 0 {
            tx.execute("INSERT OR IGNORE INTO pending_inbox_arrivals (message_id) VALUES (?1)", [m.id.0])?;
        }
    }
    if !wakes.is_empty() {
        snooze::wake(tx, &wakes)?;
    }
    tx.execute("DELETE FROM snoozed_kept WHERE folder_id = ?1", [folder.0])?;
    Ok(())
}

impl Store {
    /// A sync can take another page of headers without waiting for "Load older".
    pub fn has_pending_folder_actions(&self, folder: FolderId) -> Result<bool> {
        Ok(self.conn().query_row(PENDING, [folder.0], |r| r.get(0))?)
    }

    /// Either the last batch of older headers or the first successful sync
    /// can finish a rebuild. Resolve outstanding actions in the same transaction.
    pub(crate) fn sync_progress(&self, folder: FolderId, older: Option<u32>) -> Result<()> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        if let Some(count) = older {
            tx.execute("UPDATE folders SET older_on_server = ?2 WHERE id = ?1", params![folder.0, count])?;
        } else {
            tx.execute("UPDATE folders SET last_synced = unixepoch() WHERE id = ?1", [folder.0])?;
        }
        let done = "SELECT EXISTS(SELECT 1 FROM folders WHERE id = ?1
                    AND last_synced IS NOT NULL AND older_on_server = 0)";
        if tx.query_row(done, [folder.0], |r| r.get::<_, bool>(0))? {
            restore(&tx, folder)?;
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use rustle_domain::{Flags, FolderRole, MessageHeaders};

    use super::*;
    use crate::{DbKey, tests::sample_config, vault::KEY_LEN};

    fn delivery(uid: u32) -> MessageHeaders {
        MessageHeaders {
            uid,
            subject: "Receipt".into(),
            from: None,
            to: Vec::new(),
            cc: Vec::new(),
            date: 100,
            flags: Flags { seen: true, ..Default::default() },
            size: 23,
            message_id_header: None,
            has_attachments: false,
            references: Vec::new(),
        }
    }

    fn start_rebuild(store: &Store, wake: bool) -> (FolderId, MessageId) {
        let account = store.insert_account(&sample_config("me@example.com")).unwrap();
        let folder = store.upsert_folder(account, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        store.set_uid_validity(folder, 1).unwrap();
        let original = store.upsert_messages(folder, &[delivery(1)]).unwrap()[0].1;
        store.save_body(original, b"Subject: Receipt\r\n\r\nA\r\n").unwrap();
        store.snooze(&[original], 500).unwrap();
        if wake {
            assert_eq!(store.take_due_snoozes(500).unwrap(), [original]);
        }

        assert!(store.set_uid_validity(folder, 2).unwrap());
        store.set_older_on_server(folder, 1).unwrap();
        store.mark_folder_synced(folder).unwrap();
        assert!(store.has_pending_folder_actions(folder).unwrap());
        (folder, original)
    }

    #[test]
    fn snoozing_a_deleted_copy_during_rebuild_preserves_the_original_timer() {
        let store = Store::open_in_memory().unwrap();
        let (folder, original) = start_rebuild(&store, false);
        let copy = store.upsert_messages(folder, &[delivery(12)]).unwrap()[0].1;
        store.save_body(copy, b"Subject: Receipt\r\n\r\nB\r\n").unwrap();
        store.snooze(&[copy], 1000).unwrap();
        assert_eq!(store.delete_uids(folder, &[12]).unwrap(), 1);
        assert!(store.snoozed().unwrap().is_empty());

        let restored = store.upsert_messages(folder, &[delivery(11)]).unwrap()[0].1;
        store.save_body(restored, b"Subject: Receipt\r\n\r\nA\r\n").unwrap();
        store.set_older_on_server(folder, 0).unwrap();

        assert_ne!(restored, original);
        assert_eq!(store.take_due_snoozes(500).unwrap(), [restored]);
        assert!(store.take_due_snoozes(1000).unwrap().is_empty());
    }

    #[test]
    fn replacing_an_action_on_the_only_match_during_rebuild_cancels_the_old_action() {
        for (wake, cancel) in [(false, true), (true, true), (true, false)] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("rustle.db");
            let key = DbKey::from_bytes([7; KEY_LEN]);
            let store = Store::open(&path, &key).unwrap();
            let (folder, _) = start_rebuild(&store, wake);
            let restored = store.upsert_messages(folder, &[delivery(12)]).unwrap()[0].1;
            store.snooze(&[restored], 1000).unwrap();
            if cancel {
                assert_eq!(store.unsnooze(&[restored]).unwrap(), 1);
                store.finish_wakes(&[restored]).unwrap();
            }
            drop(store);

            let store = Store::open(&path, &key).unwrap();
            let mut older = delivery(11);
            older.subject = "Other mail".into();
            store.upsert_messages(folder, &[older]).unwrap();
            store.set_older_on_server(folder, 0).unwrap();

            assert!(!store.has_pending_wake(restored).unwrap());
            assert!(store.take_due_snoozes(500).unwrap().is_empty());
            let due = if cancel { vec![] } else { vec![restored] };
            assert_eq!(store.take_due_snoozes(1000).unwrap(), due);
        }
    }

    #[test]
    fn a_second_reset_during_rebuild_does_not_restore_a_canceled_replacement() {
        for wake in [false, true] {
            let store = Store::open_in_memory().unwrap();
            let (folder, _) = start_rebuild(&store, wake);
            let restored = store.upsert_messages(folder, &[delivery(12)]).unwrap()[0].1;
            store.snooze(&[restored], 1000).unwrap();
            assert_eq!(store.unsnooze(&[restored]).unwrap(), 1);
            store.finish_wakes(&[restored]).unwrap();

            assert!(store.set_uid_validity(folder, 3).unwrap());
            let mut older = delivery(21);
            older.subject = "Other mail".into();
            let rebuilt = store.upsert_messages(folder, &[older, delivery(22)]).unwrap()[1].1;
            store.mark_folder_synced(folder).unwrap();

            assert!(!store.has_pending_wake(rebuilt).unwrap());
            assert!(store.take_due_snoozes(1000).unwrap().is_empty());
        }
    }

    #[test]
    fn a_snoozed_match_still_counts_when_another_match_arrives_late() {
        let store = Store::open_in_memory().unwrap();
        let (folder, _) = start_rebuild(&store, false);
        let copy = store.upsert_messages(folder, &[delivery(12)]).unwrap()[0].1;
        store.snooze(&[copy], 1000).unwrap();

        store.upsert_messages(folder, &[delivery(11)]).unwrap();
        store.set_older_on_server(folder, 0).unwrap();

        assert!(store.take_due_snoozes(500).unwrap().is_empty());
        assert_eq!(store.take_due_snoozes(1000).unwrap(), [copy]);
    }
}
