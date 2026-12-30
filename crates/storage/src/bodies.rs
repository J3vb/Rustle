//! Message body, web image cache, and search body indexing on [`Store`].

use std::collections::HashMap;

use rusqlite::{OptionalExtension, params};
use rustle_domain::{AccountId, MessageId};

use super::{Result, Store};

/// `ui_state` names of the bodies that are being read for the search index right now.
const READING: &str = "search.reading.";

// CROSS JOIN keeps `o` outermost, so the copy is found by its Message-ID instead of
// reading every other mail of the account for every candidate.
const WITHOUT_BODY: &str = "SELECT m.id, f.account_id, m.size FROM messages m JOIN folders f ON f.id = m.folder_id
     WHERE m.size <= ?1
       AND f.role IS NOT 'junk'
       AND m.id NOT IN (SELECT message_id FROM message_bodies)
       AND m.id NOT IN (SELECT message_id FROM hidden_messages)
       AND NOT (f.role IS 'all' AND m.message_id_header IS NOT NULL AND EXISTS (
           SELECT 1 FROM messages o CROSS JOIN folders g ON g.id = o.folder_id
           WHERE o.message_id_header = m.message_id_header
             AND g.account_id = f.account_id AND g.role IS NOT 'all' AND g.role IS NOT 'junk'))
     ORDER BY m.date DESC, m.id DESC";

impl Store {
    pub fn save_body(&self, id: MessageId, raw: &[u8]) -> Result<()> {
        self.conn().execute(
            "INSERT INTO message_bodies (message_id, raw) VALUES (?1, ?2)
             ON CONFLICT (message_id) DO UPDATE SET raw = excluded.raw, fetched_at = unixepoch(), indexed = 0",
            params![id.0, raw],
        )?;
        Ok(())
    }

    pub fn get_body(&self, id: MessageId) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn()
            .query_row("SELECT raw FROM message_bodies WHERE message_id = ?1", [id.0], |r| r.get(0))
            .optional()?)
    }

    /// True when the full raw message source is already cached locally, without loading its BLOB.
    pub fn has_body(&self, id: MessageId) -> Result<bool> {
        Ok(self
            .conn()
            .query_row("SELECT EXISTS(SELECT 1 FROM message_bodies WHERE message_id = ?1)", [id.0], |r| r.get(0))?)
    }

    /// Mail of at most `max_size` bytes (as the server counts it) that is not downloaded
    /// yet, newest first, with its account and size. Left out: Junk, mail that was moved
    /// or deleted here, and the "All Mail" copy of a mail that is in another folder too.
    pub fn messages_without_body(&self, max_size: u32) -> Result<Vec<(MessageId, AccountId, u32)>> {
        let conn = self.conn();
        let mut query = conn.prepare(WITHOUT_BODY)?;
        let found = query.query_map([max_size], |r| Ok((MessageId(r.get(0)?), AccountId(r.get(1)?), r.get(2)?)))?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }

    /// Remember a downloaded picture. An empty `data` marks one that should not be
    /// shown (failed, too big, or a tracking pixel), so it is not downloaded again.
    pub fn save_web_image(&self, url: &str, mime: &str, data: &[u8]) -> Result<()> {
        self.conn().execute(
            "INSERT INTO web_images (url, mime, data) VALUES (?1, ?2, ?3)
             ON CONFLICT (url) DO UPDATE SET mime = excluded.mime, data = excluded.data, fetched_at = unixepoch()",
            params![url, mime, data],
        )?;
        Ok(())
    }

    /// Forget pictures downloaded before `before` (Unix seconds), so the cache does not
    /// grow forever. A mail opened later downloads its pictures again. Returns how many.
    pub fn web_images_forget_before(&self, before: i64) -> Result<usize> {
        Ok(self.conn().execute("DELETE FROM web_images WHERE fetched_at < ?1", params![before])?)
    }

    /// A stored picture as (mime type, bytes). Bytes are empty for one that is not shown.
    pub fn web_image(&self, url: &str) -> Result<Option<(String, Vec<u8>)>> {
        Ok(self
            .conn()
            .query_row("SELECT mime, data FROM web_images WHERE url = ?1", [url], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?)
    }

    /// Make the readable text of a downloaded message searchable.
    pub fn index_body_text(&self, id: MessageId, text: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn)?;
        tx.execute("UPDATE message_search SET body = ?2 WHERE rowid = ?1", params![id.0, text])?;
        tx.execute("UPDATE message_bodies SET indexed = 1 WHERE message_id = ?1", [id.0])?;
        tx.commit()?;
        Ok(())
    }

    /// Mark a message body indexed without updating FTS (for corrupt/unindexable bodies).
    pub fn mark_body_indexed(&self, id: MessageId) -> Result<()> {
        self.conn().execute("UPDATE message_bodies SET indexed = 1 WHERE message_id = ?1", [id.0])?;
        Ok(())
    }

    /// Note that these bodies are about to be read for the search index; `alone` for one
    /// that is read on its own. The notes go when the reading is done. One that is still
    /// there at the next start means the program stopped while that body was read.
    pub fn note_bodies_reading(&self, ids: &[MessageId], alone: bool) -> Result<()> {
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn)?;
        {
            let mut note = tx.prepare(
                "INSERT INTO ui_state (name, value) VALUES (?1, ?2) ON CONFLICT (name) DO UPDATE SET value = ?2",
            )?;
            for id in ids {
                note.execute(params![format!("{READING}{}", id.0), if alone { "alone" } else { "batch" }])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Take the notes of [`Self::note_bodies_reading`] away again.
    pub fn forget_bodies_reading(&self, ids: &[MessageId]) -> Result<()> {
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn)?;
        {
            let mut forget = tx.prepare("DELETE FROM ui_state WHERE name = ?1")?;
            for id in ids {
                forget.execute([format!("{READING}{}", id.0)])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The bodies whose reading never finished, and whether each was read on its own.
    pub fn bodies_left_reading(&self) -> Result<Vec<(MessageId, bool)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT name, value FROM ui_state WHERE name GLOB ?1 ORDER BY name")?;
        let rows = stmt.query_map([format!("{READING}*")], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (name, value) = row?;
            if let Some(id) = name.strip_prefix(READING).and_then(|id| id.parse().ok()) {
                out.push((MessageId(id), value == "alone"));
            }
        }
        Ok(out)
    }

    /// Index a batch of downloaded message texts in a single transaction.
    pub fn index_body_texts(&self, items: &[(MessageId, String)]) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn)?;
        {
            let mut fts = tx.prepare("UPDATE message_search SET body = ?2 WHERE rowid = ?1")?;
            let mut body = tx.prepare("UPDATE message_bodies SET indexed = 1 WHERE message_id = ?1")?;
            for (id, text) in items {
                fts.execute(params![id.0, text])?;
                body.execute([id.0])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The start of the readable text of those mails that are indexed. The rest is left out.
    pub fn body_starts(&self, ids: &[MessageId]) -> Result<HashMap<MessageId, String>> {
        let conn = self.conn();
        let mut start = conn.prepare_cached("SELECT substr(body, 1, 1000) FROM message_search WHERE rowid = ?1")?;
        let mut out = HashMap::new();
        for id in ids {
            let text: Option<String> = start.query_row([id.0], |r| r.get(0)).optional()?;
            if let Some(text) = text.filter(|t| !t.is_empty()) {
                out.insert(*id, text);
            }
        }
        Ok(out)
    }

    /// Downloaded messages whose text is not searchable yet, capped by both row count
    /// and total raw bytes so indexing a burst of huge mails does not spike RAM.
    pub fn unindexed_bodies(&self, limit: u32) -> Result<Vec<(MessageId, Vec<u8>)>> {
        const MAX_BATCH_BYTES: usize = 16 * 1024 * 1024;
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT message_id, raw FROM message_bodies WHERE indexed = 0 LIMIT ?1")?;
        let mut rows = stmt.query([limit])?;
        let mut out = Vec::new();
        let mut total = 0usize;
        while let Some(r) = rows.next()? {
            let id = MessageId(r.get(0)?);
            let raw: Vec<u8> = r.get(1)?;
            let next = total.saturating_add(raw.len());
            if !out.is_empty() && next > MAX_BATCH_BYTES {
                break;
            }
            total = next;
            out.push((id, raw));
        }
        Ok(out)
    }
}

/// Stands between the text of a mail and the names of its files in the search index.
/// Search treats it as a space.
pub const ATTACHMENT_NAMES: char = '\u{1e}';

#[cfg(test)]
mod tests {
    use rustle_domain::MessageId;

    use crate::Store;

    /// Review 22 Dec 2026 (A1): the search index notes which bodies it is reading, so a body
    /// that stops the program is known at the next start.
    #[test]
    fn the_all_mail_copy_is_looked_up_by_its_message_id() {
        let store = Store::open_in_memory().unwrap();
        let conn = store.conn();
        let mut plan = conn.prepare(&format!("EXPLAIN QUERY PLAN {}", super::WITHOUT_BODY)).unwrap();
        let steps: Vec<String> = plan.query_map([1], |r| r.get(3)).unwrap().map(|r| r.unwrap()).collect();
        assert!(steps.iter().any(|s| s.contains("o USING INDEX messages_message_id")), "{steps:?}");
    }

    #[test]
    fn bodies_being_read_for_search_are_noted_until_the_reading_is_done() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.bodies_left_reading().unwrap().is_empty());
        store.note_bodies_reading(&[MessageId(7), MessageId(9)], false).unwrap();
        store.note_bodies_reading(&[MessageId(9)], true).unwrap();
        // Another setting whose name only looks like a note is not one.
        store.set_ui_state("search.reading.soon", "batch").unwrap();
        store.set_ui_state("search.read", "alone").unwrap();
        assert_eq!(store.bodies_left_reading().unwrap(), vec![(MessageId(7), false), (MessageId(9), true)]);
        store.forget_bodies_reading(&[MessageId(7), MessageId(8)]).unwrap();
        assert_eq!(store.bodies_left_reading().unwrap(), vec![(MessageId(9), true)]);
        store.forget_bodies_reading(&[MessageId(9)]).unwrap();
        assert!(store.bodies_left_reading().unwrap().is_empty());
        assert_eq!(store.ui_state("search.read").unwrap().as_deref(), Some("alone"), "other settings stay");
    }
}
