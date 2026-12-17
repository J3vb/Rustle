//! Message body, web image cache, and search body indexing on [`Store`].

use rusqlite::{OptionalExtension, params};
use rustle_domain::MessageId;

use super::{Result, Store};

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
        let conn = self.conn();
        conn.execute("UPDATE message_search SET body = ?2 WHERE rowid = ?1", params![id.0, text])?;
        conn.execute("UPDATE message_bodies SET indexed = 1 WHERE message_id = ?1", [id.0])?;
        Ok(())
    }

    /// Mark a message body indexed without updating FTS (for corrupt/unindexable bodies).
    pub fn mark_body_indexed(&self, id: MessageId) -> Result<()> {
        self.conn().execute("UPDATE message_bodies SET indexed = 1 WHERE message_id = ?1", [id.0])?;
        Ok(())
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

    /// Downloaded messages whose text is not searchable yet.
    pub fn unindexed_bodies(&self, limit: u32) -> Result<Vec<(MessageId, Vec<u8>)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT message_id, raw FROM message_bodies WHERE indexed = 0 LIMIT ?1")?;
        let rows = stmt.query_map([limit], |r| Ok((MessageId(r.get(0)?), r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}
