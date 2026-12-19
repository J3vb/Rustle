//! Messages that are still being written. They live on this computer only.

use rusqlite::{OptionalExtension, params};
use rustle_domain::{AccountId, DraftContent, DraftId, SavedDraft};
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

    /// Deleting a draft that is already gone is fine.
    pub fn delete_draft(&self, id: DraftId) -> Result<()> {
        self.conn().execute("DELETE FROM drafts WHERE id = ?1", [id.0])?;
        debug!(draft = id.0, "draft deleted");
        Ok(())
    }
}
