//! Messages that are still being written. They live on this computer only.

use rusqlite::{OptionalExtension, params};
use rustle_domain::{AccountId, DraftAttachment, DraftContent, DraftId, OutgoingAttachment, SavedDraft};
use tracing::debug;

use crate::{Result, Store, StoreError};

fn read_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(i64, i64, i64, String)> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
}

fn to_draft((id, account, updated_at, data): (i64, i64, i64, String)) -> Result<SavedDraft> {
    let content =
        serde_json::from_str(&data).map_err(|_| StoreError::Corrupt { column: "drafts.data", value: String::new() })?;
    Ok(SavedDraft { id: DraftId(id), account: AccountId(account), updated_at, content })
}

pub(crate) fn write_draft(
    conn: &rusqlite::Connection,
    id: Option<DraftId>,
    account: AccountId,
    content: &DraftContent,
) -> Result<DraftId> {
    let data = serde_json::to_string(content)
        .map_err(|e| StoreError::Corrupt { column: "drafts.data", value: e.to_string() })?;
    let row = conn.query_row(
        "INSERT INTO drafts (id, account_id, data, updated_at)
         VALUES (coalesce(?1, (SELECT max(coalesce((SELECT max(id) FROM drafts), 0), last) + 1
                               FROM id_floors WHERE name = 'drafts')), ?2, ?3, unixepoch())
         ON CONFLICT (id) DO UPDATE SET
            account_id = excluded.account_id, data = excluded.data, updated_at = excluded.updated_at
         RETURNING id",
        params![id.map(|d| d.0), account.0, data],
        |r| r.get(0),
    )?;
    Ok(DraftId(row))
}

impl Store {
    /// Keep a draft. Without an id a new one is made; with an id that one is
    /// replaced (or made again, if it was deleted in the meantime).
    pub fn save_draft(&self, id: Option<DraftId>, account: AccountId, content: &DraftContent) -> Result<DraftId> {
        let id = self.durable(|conn| write_draft(conn, id, account, content))?;
        debug!(draft = id.0, "draft saved");
        Ok(id)
    }

    /// All drafts, the one changed last first.
    pub fn list_drafts(&self) -> Result<Vec<SavedDraft>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT id, account_id, updated_at, data FROM drafts ORDER BY updated_at DESC, id DESC")?;
        let mut rows = stmt.query([])?;
        let mut drafts = Vec::new();
        while let Some(row) = rows.next()? {
            match read_row(row).map_err(StoreError::from).and_then(to_draft) {
                Ok(draft) => drafts.push(draft),
                Err(_) => {
                    let id = row.get::<_, i64>(0)?;
                    tracing::error!(draft = id, "unreadable draft kept for recovery");
                }
            }
        }
        Ok(drafts)
    }

    pub fn get_draft(&self, id: DraftId) -> Result<Option<SavedDraft>> {
        let row = self
            .conn()
            .query_row("SELECT id, account_id, updated_at, data FROM drafts WHERE id = ?1", [id.0], read_row)
            .optional()?;
        row.map(to_draft).transpose()
    }

    /// Resolve only the retained parts, in compose order. Never fall back to
    /// reading a path or the body of a possibly unrelated message.
    pub fn draft_attachments(&self, saved: &[DraftAttachment]) -> Result<Vec<OutgoingAttachment>> {
        if saved.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT mime, data FROM draft_attachments WHERE draft_id = ?1 AND position = ?2 AND filename = ?3",
        )?;
        let mut parts = Vec::with_capacity(saved.len());
        for part in saved {
            let params = params![part.draft.0, part.position, part.filename];
            let found = stmt.query_row(params, |r| {
                Ok(OutgoingAttachment { filename: part.filename.clone(), mime: r.get(0)?, data: r.get(1)? })
            });
            parts.push(found.optional()?.ok_or(StoreError::InvalidInput(
                "Missing draft attachment copy. Remove the unavailable attachment and attach it again.",
            ))?);
        }
        Ok(parts)
    }

    /// Deleting a draft that is already gone is fine.
    pub fn delete_draft(&self, id: DraftId) -> Result<()> {
        // The trigger records the server delete before the local mark is lost.
        self.durable(|conn| {
            conn.execute("DELETE FROM drafts WHERE id = ?1", [id.0])?;
            Ok(())
        })?;
        debug!(draft = id.0, "draft deleted");
        Ok(())
    }
}

/// A pending server copy holds the exact MIME message. A delete needs only its mark.
impl Store {
    /// A delayed upload must not resurrect a deleted draft. Check ownership in
    /// the same statement that queues the bytes, including a change of sender.
    pub fn queue_server_draft(&self, account: AccountId, token: &str, raw: Option<&[u8]>) -> Result<Option<i64>> {
        self.durable(|conn| {
            Ok(conn
                .query_row(
                    "INSERT OR REPLACE INTO server_draft_jobs (account_id, token, raw)
                     SELECT id, ?2, ?3 FROM accounts WHERE id = ?1 AND (?3 IS NULL OR EXISTS (
                        SELECT 1 FROM drafts WHERE CASE WHEN json_valid(data) THEN
                            json_extract(data, '$.server_token') = ?2 AND
                            coalesce(json_extract(data, '$.server_account'), account_id) = ?1
                        ELSE 0 END
                     )) RETURNING id",
                    params![account.0, token, raw],
                    |r| r.get(0),
                )
                .optional()?)
        })
    }

    /// Keep large attachments out of the list. Only one job is loaded at a time.
    pub fn server_draft_jobs(&self, account: AccountId) -> Result<Vec<i64>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT id FROM server_draft_jobs WHERE account_id = ?1 ORDER BY id")?;
        Ok(stmt.query_map([account.0], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn server_draft_job(&self, account: AccountId, id: i64) -> Result<Option<(String, Option<Vec<u8>>)>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT token, raw FROM server_draft_jobs WHERE account_id = ?1 AND id = ?2",
                params![account.0, id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// A newer request for the same draft has another id and must survive.
    pub fn finish_server_draft_job(&self, account: AccountId, id: i64) -> Result<()> {
        self.durable(|conn| {
            conn.execute("DELETE FROM server_draft_jobs WHERE account_id = ?1 AND id = ?2", params![account.0, id])?;
            Ok(())
        })
    }
}
