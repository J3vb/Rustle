//! Messages that are still being written. They live on this computer only.

use rusqlite::{OptionalExtension, params};
use rustle_domain::{AccountId, DraftAttachment, DraftContent, DraftId, OutgoingAttachment, OutgoingDraft, SavedDraft};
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

/// An account id survives an IMAP switch. Its marks and queued work must not.
/// Keep any immutable attachment snapshots with the local draft until the user
/// replaces or discards it. Run under the same writer lock as the server edit.
pub(crate) fn detach_server_drafts(conn: &rusqlite::Connection, account: AccountId) -> Result<()> {
    conn.execute(
        "UPDATE server_draft_jobs SET retired_for = (
            SELECT id FROM drafts WHERE CASE WHEN json_valid(data) THEN
                json_extract(data, '$.server_token') = server_draft_jobs.token AND
                coalesce(json_extract(data, '$.server_account'), account_id) = ?1
            ELSE 0 END
         ) WHERE account_id = ?1 AND retired_for IS NULL AND (raw IS NOT NULL OR pending_forward IS NOT NULL)",
        [account.0],
    )?;
    // Delete requests and orphaned jobs have no owner. Never replay them on the new server.
    conn.execute("DELETE FROM server_draft_jobs WHERE account_id = ?1 AND retired_for IS NULL", [account.0])?;
    conn.execute(
        "UPDATE drafts SET local_only = 1, retired_token = json_extract(data, '$.server_token'),
                           data = json_remove(data, '$.server_token', '$.server_account')
         WHERE CASE WHEN json_valid(data) THEN
            json_type(data, '$.server_token') = 'text' AND
            coalesce(json_extract(data, '$.server_account'), account_id) = ?1
         ELSE 0 END",
        [account.0],
    )?;
    Ok(())
}

pub(crate) fn write_draft(
    conn: &rusqlite::Connection,
    id: Option<DraftId>,
    account: AccountId,
    content: &DraftContent,
) -> Result<DraftId> {
    let data = serde_json::to_string(content)
        .map_err(|e| StoreError::Corrupt { column: "drafts.data", value: e.to_string() })?;
    // Even when a missing file prevents a new upload, never replay a
    // superseded version after a restart. Leave offline deletes untouched.
    if let (Some(previous), Some(token)) = (id, &content.server_token) {
        conn.execute(
            "DELETE FROM server_draft_jobs WHERE account_id = ?1 AND token = ?2
              AND retired_for IS NULL AND (raw IS NOT NULL OR pending_forward IS NOT NULL)
              AND EXISTS (SELECT 1 FROM drafts WHERE id = ?3 AND data <> ?4)",
            params![content.server_account.unwrap_or(account).0, token, previous.0, data],
        )?;
    }
    let row = conn.query_row(
        "INSERT INTO drafts (id, account_id, data, updated_at)
         VALUES (coalesce(?1, (SELECT max(coalesce((SELECT max(id) FROM drafts), 0), last) + 1
                               FROM id_floors WHERE name = 'drafts')), ?2, ?3, unixepoch())
         ON CONFLICT (id) DO UPDATE SET
            account_id = excluded.account_id, updated_at = excluded.updated_at,
            -- An editor still open during a server change must not restore its previous mark.
            data = CASE WHEN retired_token = json_extract(excluded.data, '$.server_token')
                   THEN json_remove(excluded.data, '$.server_token', '$.server_account')
                   ELSE excluded.data END
         RETURNING id",
        params![id.map(|d| d.0), account.0, data],
        |r| r.get(0),
    )?;
    Ok(DraftId(row))
}

/// A retained MIME contains forwarded files first, followed by saved copies and disk
/// files. Recover the whole set once, only when it matches the editor's inventory.
fn matches_snapshot(content: &DraftContent, parts: &[OutgoingAttachment]) -> bool {
    if content.attachment_names.is_empty() {
        return false;
    }
    let names = content
        .attachment_names
        .iter()
        .map(String::as_str)
        .chain(content.saved_attachments.iter().map(|a| a.filename.as_str()))
        .chain(content.files.iter().map(|path| path.file_name().and_then(|n| n.to_str()).unwrap_or_default()));
    parts.iter().map(|a| a.filename.as_str()).eq(names)
}

fn restore_parts(conn: &rusqlite::Connection, draft: &mut SavedDraft, parts: &[OutgoingAttachment]) -> Result<()> {
    let id = draft.id;
    let content = &mut draft.content;
    // Open editors may still refer to older positions. Never reuse them for different bytes.
    let first: i64 = conn.query_row(
        "SELECT coalesce(max(position), -1) + 1 FROM draft_attachments WHERE draft_id = ?1",
        [id.0],
        |r| r.get(0),
    )?;
    content.saved_attachments.clear();
    let mut insert = conn.prepare(
        "INSERT INTO draft_attachments (draft_id, position, filename, mime, data) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for (offset, part) in parts.iter().enumerate() {
        let position = first + offset as i64;
        insert.execute(params![id.0, position, part.filename, part.mime, part.data])?;
        content.saved_attachments.push(DraftAttachment { draft: id, position, filename: part.filename.clone() });
    }
    content.attachment_names.clear();
    content.files.clear();
    content.kind = "forward".into();
    write_draft(conn, Some(id), draft.account, content)?;
    Ok(())
}

impl Store {
    /// Keep a draft. Without an id a new one is made; with an id that one is
    /// replaced (or made again, if it was deleted in the meantime).
    pub fn save_draft(&self, id: Option<DraftId>, account: AccountId, content: &DraftContent) -> Result<DraftId> {
        let id = self.durable(|conn| {
            let tx = conn.unchecked_transaction()?;
            let saved = write_draft(&tx, id, account, content)?;
            tx.commit()?;
            Ok(saved)
        })?;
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

    /// Opening a detached forward never schedules an upload. Resolve its parts while
    /// the editor, snapshot and source still belong to the same database transaction.
    pub fn resume_draft(
        &self,
        id: DraftId,
        decode: impl FnOnce(&[u8]) -> Vec<OutgoingAttachment>,
    ) -> Result<Option<SavedDraft>> {
        self.durable(|conn| {
            let tx = conn.unchecked_transaction()?;
            let row = tx
                .query_row("SELECT id, account_id, updated_at, data FROM drafts WHERE id = ?1", [id.0], read_row)
                .optional()?;
            let Some(mut draft) = row.map(to_draft).transpose()? else { return Ok(None) };
            let Some(src) = draft.content.attachments_from else { return Ok(Some(draft)) };
            // A live original in another account can still be fetched normally.
            let snapshot: Option<Option<Vec<u8>>> = tx
                .query_row(
                    "SELECT (SELECT raw FROM server_draft_jobs WHERE retired_for = drafts.id AND raw IS NOT NULL
                             ORDER BY id DESC LIMIT 1)
                       FROM drafts WHERE id = ?1 AND local_only = 1
                        AND NOT EXISTS (SELECT 1 FROM messages WHERE id = ?2)",
                    params![id.0, src.0],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(raw) = snapshot else { return Ok(Some(draft)) };
            let parts = raw.as_deref().map(decode).unwrap_or_default();
            draft.content.attachments_from = None;
            if matches_snapshot(&draft.content, &parts) {
                restore_parts(&tx, &mut draft, &parts)?;
                tx.commit()?;
                debug!(draft = id.0, count = parts.len(), "restored forwarded attachments from local draft");
            } else {
                // Keep the original snapshot. The editor requires explicit removal
                // of unavailable entries before either sending or uploading.
                if draft.content.attachment_names.is_empty() {
                    draft.content.attachment_names.push("Forwarded attachment".into());
                }
                tracing::warn!(draft = id.0, "could not match the retained draft attachments");
            }
            Ok(Some(draft))
        })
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

type PendingForward = (String, OutgoingDraft, Vec<OutgoingAttachment>);

/// A delete needs only its mark. Uploads require an owner, including a change
/// of sender. A late save must never revive a draft that was discarded.
fn queue_job(
    conn: &rusqlite::Connection,
    account: AccountId,
    token: &str,
    raw: Option<&[u8]>,
    pending: Option<&str>,
) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "INSERT OR REPLACE INTO server_draft_jobs (account_id, token, raw, pending_forward)
             SELECT id, ?2, ?3, ?4 FROM accounts WHERE id = ?1 AND NOT EXISTS (
                SELECT 1 FROM server_draft_jobs WHERE account_id = ?1 AND token = ?2 AND retired_for IS NOT NULL
             ) AND ((?3 IS NULL AND ?4 IS NULL) OR EXISTS (
                SELECT 1 FROM drafts WHERE CASE WHEN json_valid(data) THEN
                    json_extract(data, '$.server_token') = ?2 AND
                    coalesce(json_extract(data, '$.server_account'), account_id) = ?1
                ELSE 0 END
             )) RETURNING id",
            params![account.0, token, raw, pending],
            |r| r.get(0),
        )
        .optional()?)
}

impl Store {
    pub fn queue_server_draft(&self, account: AccountId, token: &str, raw: Option<&[u8]>) -> Result<Option<i64>> {
        self.durable(|conn| queue_job(conn, account, token, raw, None))
    }

    /// A delayed command after an IMAP change must not recreate a cancelled delete.
    pub fn queued_server_delete(&self, account: AccountId, token: &str) -> Result<Option<i64>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id FROM queued_server_drafts
                  WHERE account_id = ?1 AND token = ?2 AND raw IS NULL AND pending_forward IS NULL",
                params![account.0, token],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// The original of an offline forward may still need downloading. Keep
    /// the editor fields and all other attachment bytes together until then.
    pub fn queue_server_forward(
        &self,
        account: AccountId,
        token: &str,
        mut draft: OutgoingDraft,
        parts: &[OutgoingAttachment],
    ) -> Result<Option<i64>> {
        draft.files.clear();
        draft.saved_attachments.clear();
        let data =
            serde_json::to_string(&(draft, parts.len())).map_err(|_| StoreError::InvalidInput("Invalid forward."))?;
        self.durable(|conn| {
            let tx = conn.unchecked_transaction()?;
            let Some(id) = queue_job(&tx, account, token, None, Some(&data))? else { return Ok(None) };
            for (position, part) in parts.iter().enumerate() {
                tx.execute(
                    "INSERT INTO server_draft_parts (job, position, filename, mime, data) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![id, position as i64, part.filename, part.mime, part.data],
                )?;
            }
            tx.commit()?;
            Ok(Some(id))
        })
    }

    pub fn pending_server_forward(&self, account: AccountId, id: i64) -> Result<Option<PendingForward>> {
        let conn = self.conn();
        let row: Option<(String, String)> = conn
            .query_row(
                "SELECT token, pending_forward FROM queued_server_drafts
                  WHERE account_id = ?1 AND id = ?2 AND pending_forward IS NOT NULL",
                params![account.0, id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((token, data)) = row else { return Ok(None) };
        let (draft, count): (OutgoingDraft, usize) = serde_json::from_str(&data)
            .map_err(|_| StoreError::Corrupt { column: "pending_forward", value: String::new() })?;
        let mut stmt =
            conn.prepare("SELECT filename, mime, data FROM server_draft_parts WHERE job = ?1 ORDER BY position")?;
        let parts = stmt
            .query_map([id], |r| Ok(OutgoingAttachment { filename: r.get(0)?, mime: r.get(1)?, data: r.get(2)? }))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if parts.len() != count {
            return Err(StoreError::InvalidInput("Missing draft attachment copy."));
        }
        Ok(Some((token, draft, parts)))
    }

    /// Freeze the complete MIME before APPEND. A concurrent delete or newer
    /// close has a different id, so it wins even when the download was slow.
    pub fn finish_server_forward(&self, account: AccountId, id: i64, raw: &[u8]) -> Result<()> {
        self.durable(|conn| {
            let tx = conn.unchecked_transaction()?;
            let changed = tx.execute(
                "UPDATE server_draft_jobs SET raw = ?3, pending_forward = NULL
                  WHERE account_id = ?1 AND id = ?2 AND pending_forward IS NOT NULL AND retired_for IS NULL",
                params![account.0, id, raw],
            )?;
            if changed > 0 {
                tx.execute("DELETE FROM server_draft_parts WHERE job = ?1", [id])?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// A failed local snapshot must not leave the previous version ready to replay.
    pub fn cancel_server_upload(&self, account: AccountId, token: &str) -> Result<()> {
        self.durable(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                "DELETE FROM server_draft_jobs WHERE account_id = ?1 AND token = ?2
                  AND retired_for IS NULL AND (raw IS NOT NULL OR pending_forward IS NOT NULL)",
                params![account.0, token],
            )?;
            // If reading files fails or shutdown interrupts the close, the user
            // still sees which copy needs attention after restarting.
            tx.execute(
                "UPDATE drafts SET local_only = 1 WHERE CASE WHEN json_valid(data) THEN
                    json_extract(data, '$.server_token') = ?2 AND
                    coalesce(json_extract(data, '$.server_account'), account_id) = ?1
                 ELSE 0 END",
                params![account.0, token],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    /// Local copies awaiting an explicit close to take a new snapshot.
    pub fn local_only_drafts(&self) -> Result<std::collections::HashSet<DraftId>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT id FROM drafts WHERE local_only = 1")?;
        Ok(stmt.query_map([], |r| Ok(DraftId(r.get(0)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    /// Keep large attachments out of the list. Only one job is loaded at a time.
    pub fn server_draft_jobs(&self, account: AccountId) -> Result<Vec<i64>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT id FROM queued_server_drafts WHERE account_id = ?1 ORDER BY id")?;
        Ok(stmt.query_map([account.0], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn server_draft_job(&self, account: AccountId, id: i64) -> Result<Option<(String, Option<Vec<u8>>)>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT token, raw FROM queued_server_drafts
                  WHERE account_id = ?1 AND id = ?2 AND pending_forward IS NULL",
                params![account.0, id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// Check again after waiting for IMAP, without reloading the MIME bytes.
    pub fn server_draft_job_is_current(&self, account: AccountId, id: i64, token: &str) -> Result<bool> {
        Ok(self.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM queued_server_drafts
             WHERE account_id = ?1 AND id = ?2 AND token = ?3 AND pending_forward IS NULL)",
            params![account.0, id, token],
            |r| r.get(0),
        )?)
    }

    /// A newer request for the same draft has another id and must survive.
    pub fn finish_server_draft_job(&self, account: AccountId, id: i64) -> Result<()> {
        self.durable(|conn| {
            conn.execute(
                "DELETE FROM server_draft_jobs WHERE account_id = ?1 AND id = ?2 AND retired_for IS NULL",
                params![account.0, id],
            )?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::sample_config;

    #[test]
    fn retired_snapshots_stay_local_across_restart_until_a_new_close_or_discard() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("rustle.db");
        let key = crate::DbKey::generate().unwrap();
        let store = Store::open(&db, &key).unwrap();
        let mut cfg = sample_config("me@example.org");
        let account = store.insert_account(&cfg).unwrap();
        let content = DraftContent {
            server_account: Some(account),
            server_token: Some("private1".into()),
            body: "Unfinished".into(),
            ..Default::default()
        };
        let local = store.save_draft(None, account, &content).unwrap();
        let snapshot = b"immutable";
        let job = store.queue_server_draft(account, "private1", Some(snapshot)).unwrap().unwrap();
        cfg.imap.port += 1;
        store.set_servers(account, &cfg.imap, &cfg.smtp).unwrap();
        store.finish_server_draft_job(account, job).unwrap();
        drop(store);

        let store = Store::open(&db, &key).unwrap();
        assert!(store.server_draft_jobs(account).unwrap().is_empty());
        assert!(store.local_only_drafts().unwrap().contains(&local));
        let sql = "SELECT raw FROM server_draft_jobs WHERE retired_for = ?1";
        let retained = || store.conn().query_row(sql, [local.0], |r| r.get::<_, Vec<u8>>(0)).optional().unwrap();
        assert_eq!(retained().as_deref(), Some(snapshot.as_slice()));
        let mut current = store.get_draft(local).unwrap().unwrap().content;
        assert_eq!(current.body, "Unfinished");
        assert!(current.server_token.is_none());
        current.server_token = Some("reviewed1".into());
        store.save_draft(Some(local), account, &current).unwrap();
        store.cancel_server_upload(account, "reviewed1").unwrap();
        assert!(retained().is_some(), "a failed replacement keeps the last snapshot");
        store.queue_server_draft(account, "reviewed1", Some(b"new snapshot")).unwrap();
        assert!(store.local_only_drafts().unwrap().is_empty());
        assert!(retained().is_none());
        cfg.imap.port += 1;
        store.set_servers(account, &cfg.imap, &cfg.smtp).unwrap();
        assert!(retained().is_some());
        store.delete_draft(local).unwrap();
        assert!(retained().is_none());
        assert!(store.server_draft_jobs(account).unwrap().is_empty());
    }

    #[test]
    fn only_a_complete_replacement_releases_the_last_snapshot() {
        let store = Store::open_in_memory().unwrap();
        let mut cfg = sample_config("me@example.org");
        let account = store.insert_account(&cfg).unwrap();
        let mut content = DraftContent {
            server_token: Some("private1".into()),
            attachments_from: Some(rustle_domain::MessageId(42)),
            attachment_names: vec!["a.pdf".into()],
            ..Default::default()
        };
        let local = store.save_draft(None, account, &content).unwrap();
        store.queue_server_draft(account, "private1", Some(b"complete")).unwrap();
        cfg.imap.port += 1;
        store.set_servers(account, &cfg.imap, &cfg.smtp).unwrap();
        let retained = || {
            let sql = "SELECT raw FROM server_draft_jobs WHERE retired_for = ?1";
            store.conn().query_row(sql, [local.0], |r| r.get::<_, Vec<u8>>(0)).optional().unwrap()
        };
        content.server_token = Some("reviewed1".into());
        store.save_draft(Some(local), account, &content).unwrap();
        let pending = OutgoingDraft { attachments_from: content.attachments_from, ..Default::default() };
        let queue = || store.queue_server_forward(account, "reviewed1", pending.clone(), &[]).unwrap().unwrap();
        let first = queue();
        let second = queue();
        store.finish_server_forward(account, first, b"stale").unwrap();
        assert_eq!(retained().unwrap(), b"complete");
        assert!(store.local_only_drafts().unwrap().contains(&local));
        assert_eq!(store.server_draft_jobs(account).unwrap(), [second]);

        store.finish_server_forward(account, second, b"replacement").unwrap();
        assert!(retained().is_none());
        assert!(!store.local_only_drafts().unwrap().contains(&local));
        assert_eq!(store.server_draft_job(account, second).unwrap().unwrap().1.unwrap(), b"replacement");
    }

    #[test]
    fn a_mismatched_retired_copy_keeps_its_warning_and_cannot_supply_a_different_file() {
        let store = Store::open_in_memory().unwrap();
        let mut cfg = sample_config("me@example.org");
        let account = store.insert_account(&cfg).unwrap();
        let content = DraftContent {
            server_token: Some("private1".into()),
            attachments_from: Some(rustle_domain::MessageId(42)),
            attachment_names: vec!["a.pdf".into(), "b.pdf".into()],
            ..Default::default()
        };
        let local = store.save_draft(None, account, &content).unwrap();
        store.queue_server_draft(account, "private1", Some(b"incomplete")).unwrap();
        cfg.imap.port += 1;
        store.set_servers(account, &cfg.imap, &cfg.smtp).unwrap();
        let part = OutgoingAttachment { filename: "a.pdf".into(), mime: "application/pdf".into(), data: vec![1] };
        let draft = store.resume_draft(local, |_| vec![part]).unwrap().unwrap();
        assert!(draft.content.attachments_from.is_none());
        assert_eq!(draft.content.attachment_names, ["a.pdf", "b.pdf"]);
        assert!(draft.content.saved_attachments.is_empty());
        assert!(store.local_only_drafts().unwrap().contains(&local));
        assert!(store.server_draft_jobs(account).unwrap().is_empty());
        let sql = "SELECT raw FROM server_draft_jobs WHERE retired_for = ?1";
        let retained: Vec<u8> = store.conn().query_row(sql, [local.0], |r| r.get(0)).unwrap();
        assert_eq!(retained, b"incomplete");
    }

    #[test]
    fn changing_sender_durably_replaces_the_old_upload_with_a_delete() {
        let store = Store::open_in_memory().unwrap();
        let first = store.insert_account(&sample_config("one@example.org")).unwrap();
        let other = store.insert_account(&sample_config("two@example.org")).unwrap();
        let token = "sender123";
        let mut content = DraftContent { server_token: Some(token.into()), ..Default::default() };
        let local = store.save_draft(None, first, &content).unwrap();
        let upload = store.queue_server_draft(first, token, Some(b"old")).unwrap().unwrap();
        content.server_account = Some(other);
        store.save_draft(Some(local), other, &content).unwrap();
        let delete = store.queued_server_delete(first, token).unwrap().unwrap();
        assert_ne!(delete, upload);
        assert!(store.server_draft_job(first, upload).unwrap().is_none());
        assert!(store.queue_server_draft(other, token, Some(b"new")).unwrap().is_some());
        assert_eq!(store.queued_server_delete(first, token).unwrap(), Some(delete));
    }
}
