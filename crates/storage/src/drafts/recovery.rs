//! Recover a forward without confusing files from the original message with
//! files the user attached to the draft, even if they have the same names.

use std::path::PathBuf;

use rusqlite::{Connection, OptionalExtension, params};
use rustle_domain::{
    AccountId, DraftAttachment, DraftContent, DraftId, MessageId, OutgoingAttachment, OutgoingDraft, SavedDraft,
};
use serde::{Deserialize, Serialize};
use tracing::debug;

use crate::{Result, Store, StoreError};

#[derive(Serialize, Deserialize)]
struct Layout {
    source: MessageId,
    saved: Vec<DraftAttachment>,
    files: Vec<PathBuf>,
    selection: u64,
}

pub(super) fn layout(draft: &OutgoingDraft) -> Result<Option<String>> {
    let Some(source) = draft.attachments_from else { return Ok(None) };
    let layout = Layout {
        source,
        saved: draft.saved_attachments.clone(),
        files: draft.files.clone(),
        selection: draft.file_selection,
    };
    serde_json::to_string(&layout).map(Some).map_err(|_| StoreError::InvalidInput("Invalid forward attachments."))
}

/// Changing A's IMAP server drops the original even if the draft belongs to B.
/// Preserve the local copy before B can finish or supersede its upload. Its
/// token still belongs to B and must continue to work for updates and deletes.
pub(super) fn keep_cross_account_copies(conn: &Connection, account: AccountId) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO draft_forward_copies (draft_id, raw, forward_layout)
         SELECT d.id, j.raw, j.forward_layout FROM drafts d
         JOIN messages m ON m.id = CASE WHEN json_valid(d.data) THEN json_extract(d.data, '$.attachments_from') END
         JOIN folders f ON f.id = m.folder_id
         JOIN queued_server_drafts j ON CASE WHEN json_valid(d.data) THEN
           j.token = json_extract(d.data, '$.server_token') AND
           j.account_id = coalesce(json_extract(d.data, '$.server_account'), d.account_id)
         ELSE 0 END
         WHERE f.account_id = ?1 AND j.account_id <> ?1 AND j.raw IS NOT NULL",
        [account.0],
    )?;
    Ok(())
}

/// The MIME order is original, saved copies, then files. Always keep existing
/// immutable references. A disk file can become a saved copy only when the
/// complete selection still matches, including an explicit same-path reattach.
fn recoverable(content: &DraftContent, parts: &[OutgoingAttachment], encoded: Option<&str>) -> Option<usize> {
    let count = content.attachment_names.len();
    let (original, tail) = parts.split_at_checked(count)?;
    if count == 0 || !original.iter().map(|a| &a.filename).eq(&content.attachment_names) {
        return None;
    }
    let Some(encoded) = encoded else {
        // Older jobs have no path or selection evidence. Never infer a disk
        // attachment's identity from its basename.
        return tail.is_empty().then_some(count);
    };
    let layout: Layout = serde_json::from_str(encoded).ok()?;
    if Some(layout.source) != content.attachments_from {
        return None;
    }
    let names = layout
        .saved
        .iter()
        .map(|a| a.filename.as_str())
        .chain(layout.files.iter().map(|p| p.file_name().and_then(|n| n.to_str()).unwrap_or_default()));
    if !tail.iter().map(|a| a.filename.as_str()).eq(names) {
        return None;
    }
    if layout.saved.is_empty()
        && content.saved_attachments.is_empty()
        && layout.files == content.files
        && layout.selection == content.file_selection
    {
        Some(parts.len())
    } else {
        Some(count)
    }
}

fn restore_parts(conn: &Connection, draft: &mut SavedDraft, parts: &[OutgoingAttachment]) -> Result<()> {
    let id = draft.id;
    let content = &mut draft.content;
    // Open editors may still refer to older positions. Never reuse them for different bytes.
    let first: i64 = conn.query_row(
        "SELECT coalesce(max(position), -1) + 1 FROM draft_attachments WHERE draft_id = ?1",
        [id.0],
        |r| r.get(0),
    )?;
    let mut restored = Vec::with_capacity(parts.len());
    let mut insert = conn.prepare(
        "INSERT INTO draft_attachments (draft_id, position, filename, mime, data) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for (offset, part) in parts.iter().enumerate() {
        let position = first + offset as i64;
        insert.execute(params![id.0, position, part.filename, part.mime, part.data])?;
        restored.push(DraftAttachment { draft: id, position, filename: part.filename.clone() });
    }
    if parts.len() > content.attachment_names.len() {
        content.files.clear();
    }
    restored.append(&mut content.saved_attachments);
    content.saved_attachments = restored;
    content.attachment_names.clear();
    content.attachments_from = None;
    content.kind = "forward".into();
    // Materializing the same content is not a new edit. Saving via write_draft
    // would cancel a still-valid upload on the other account.
    let data = serde_json::to_string(content).map_err(|_| StoreError::InvalidInput("Invalid draft."))?;
    conn.execute("UPDATE drafts SET data = ?2 WHERE id = ?1", params![id.0, data])?;
    conn.execute("DELETE FROM draft_forward_copies WHERE draft_id = ?1", [id.0])?;
    Ok(())
}

impl Store {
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
                .query_row("SELECT id, account_id, updated_at, data FROM drafts WHERE id = ?1", [id.0], super::read_row)
                .optional()?;
            let Some(mut draft) = row.map(super::to_draft).transpose()? else { return Ok(None) };
            let Some(src) = draft.content.attachments_from else { return Ok(Some(draft)) };
            let present: bool =
                tx.query_row("SELECT EXISTS(SELECT 1 FROM messages WHERE id = ?1)", [src.0], |r| r.get(0))?;
            if present {
                return Ok(Some(draft));
            }
            let owner = draft.content.server_account.unwrap_or(draft.account);
            let copy: Option<(Vec<u8>, Option<String>)> = tx
                .query_row(
                    "SELECT raw, forward_layout FROM draft_forward_copies WHERE draft_id = ?1
                     UNION ALL
                     SELECT raw, forward_layout FROM server_draft_jobs
                      WHERE raw IS NOT NULL AND (retired_for = ?1 OR
                         (retired_for IS NULL AND account_id = ?2 AND token = ?3))
                     LIMIT 1",
                    params![id.0, owner.0, draft.content.server_token],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((raw, layout)) = copy {
                let parts = decode(&raw);
                if let Some(n) = recoverable(&draft.content, &parts, layout.as_deref()) {
                    restore_parts(&tx, &mut draft, &parts[..n])?;
                    tx.commit()?;
                    debug!(draft = id.0, count = n, "restored forwarded attachments from local draft");
                    return Ok(Some(draft));
                }
            }
            // Keep the snapshot. The user must remove unavailable entries
            // explicitly before sending or replacing the server copy.
            draft.content.attachments_from = None;
            if draft.content.attachment_names.is_empty() {
                draft.content.attachment_names.push("Forwarded attachment".into());
            }
            tracing::warn!(draft = id.0, "could not match the retained draft attachments");
            Ok(Some(draft))
        })
    }
}
