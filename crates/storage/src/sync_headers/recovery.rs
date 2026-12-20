//! Carry local mail actions across a UIDVALIDITY reset in the same folder.
//! A normal deletion never reaches this path, even if an identical mail remains.

use rusqlite::{Transaction, params};
use rustle_domain::{FolderId, MessageId};

use crate::{Result, Store, snooze, write_tx};

const PENDING: &str = "SELECT EXISTS(SELECT 1 FROM snoozed_kept WHERE folder_id = ?1)";
// Existing recovery records use 0 for no delivery and 1 for an ordinary delivery.
const AMBIGUOUS_ARRIVAL: u8 = 2;

/// Run under the same writer lock as the deletion. Do not guess which delivery
/// survived when the old folder already contained indistinguishable copies.
pub(super) fn preserve(tx: &Transaction<'_>, folder: FolderId) -> Result<()> {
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
    header: String,
    fields: String,
    until: Option<i64>,
    origins: String,
    wake: bool,
    arrival: u8,
}

/// Inspect the entire committed batch before matching. Old timers missing Cc
/// or all delivery fields, and messages without a Message-ID, need a complete
/// refetch to establish uniqueness.
pub(super) fn restore(tx: &Transaction<'_>, folder: FolderId, complete: bool) -> Result<()> {
    if !tx.query_row(PENDING, [folder.0], |r| r.get::<_, bool>(0))? {
        return Ok(());
    }
    let mut find = tx.prepare(
        "SELECT min(m.id), k.message_id_header, k.headers, k.until, k.origins, k.wake, k.arrival
         FROM messages m JOIN snoozed_kept k
           ON k.folder_id = m.folder_id AND k.message_id_header = coalesce(m.message_id_header, '')
         JOIN folders f ON f.id = m.folder_id
         WHERE m.folder_id = ?1 AND f.role IS NOT 'trash' AND f.role IS NOT 'junk'
           AND (?2 OR trim(k.message_id_header) != '')
           AND (k.headers = json_array(m.subject, m.from_name, m.from_email, m.to_json, m.date, m.size, m.cc_json)
                OR (?2 AND (k.headers = '' OR
                    k.headers = json_array(m.subject, m.from_name, m.from_email, m.to_json, m.date, m.size))))
         GROUP BY k.message_id_header, k.headers HAVING count(*) = 1",
    )?;
    let rows = find.query_map(params![folder.0, complete], |r| {
        Ok(Match {
            id: MessageId(r.get(0)?),
            header: r.get(1)?,
            fields: r.get(2)?,
            until: r.get(3)?,
            origins: r.get(4)?,
            wake: r.get(5)?,
            arrival: r.get(6)?,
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
        tx.execute(
            "DELETE FROM snoozed_kept WHERE folder_id = ?1 AND message_id_header = ?2 AND headers = ?3",
            params![folder.0, m.header, m.fields],
        )?;
    }
    if !wakes.is_empty() {
        snooze::wake(tx, &wakes)?;
    }
    if complete {
        // No later delivery in this generation can be the missing original.
        tx.execute("DELETE FROM snoozed_kept WHERE folder_id = ?1", [folder.0])?;
    }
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
            restore(&tx, folder, true)?;
        }
        tx.commit()?;
        Ok(())
    }
}
