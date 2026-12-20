//! Recover a forward without confusing files from the original message with
//! files the user attached to the draft, even if they have the same names.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    file_tokens: Vec<String>,
}

pub(super) fn layout(draft: &OutgoingDraft) -> Result<Option<String>> {
    let Some(source) = draft.attachments_from else { return Ok(None) };
    let layout = Layout {
        source,
        saved: draft.saved_attachments.clone(),
        files: draft.files.clone(),
        selection: draft.file_selection,
        file_tokens: draft.file_tokens.clone(),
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

impl Layout {
    /// Pairs of current editor index and original MIME index, in editor order.
    /// Neither an equal basename nor an equal path proves a file wasn't replaced.
    fn matching_files(mut self, content: &DraftContent, first: usize) -> Vec<(usize, usize)> {
        if !content.file_tokens.is_empty() && content.file_tokens.len() != content.files.len() {
            return Vec::new();
        }
        if self.file_tokens.is_empty() {
            // Old editors incremented the counter once for every add, remove
            // and same-path pick. Only pure appends can grow by that many files.
            let added = content.files.len().saturating_sub(self.files.len());
            if self.saved == content.saved_attachments
                && content.files.starts_with(&self.files)
                && content.file_selection.checked_sub(self.selection) == Some(added as u64)
            {
                if content.file_tokens.is_empty() {
                    return (0..self.files.len()).map(|i| (i, first + i)).collect();
                }
                // Files added before upgrading share the first edit's legacy
                // prefix. New picks have alphanumeric tokens. Advance only
                // for the proven appends made before the first per-file edit.
                let legacy = content.file_tokens.iter().take_while(|t| t.contains(':')).count();
                self.selection += legacy.saturating_sub(self.files.len()) as u64;
            }
            self.file_tokens = rustle_domain::legacy_file_tokens(self.selection, self.files.len());
        }
        let mut offsets = HashMap::new();
        let mut seen = HashSet::new();
        if self.file_tokens.len() != self.files.len()
            || self.file_tokens.iter().enumerate().any(|(i, t)| t.is_empty() || offsets.insert(t, i).is_some())
            || content.file_tokens.iter().any(|t| !seen.insert(t))
        {
            return Vec::new();
        }
        content
            .file_tokens
            .iter()
            .enumerate()
            .filter_map(|(i, token)| {
                let &old = offsets.get(token)?;
                (self.files[old] == content.files[i]).then_some((i, first + old))
            })
            .collect()
    }
}

/// Validate the full MIME layout before using offsets, even for files the
/// user removed. The MIME order is original, saved copies, then disk files.
fn recoverable(
    content: &DraftContent,
    parts: &[OutgoingAttachment],
    encoded: Option<&str>,
) -> Option<Vec<(usize, usize)>> {
    let count = content.attachment_names.len();
    let (original, tail) = parts.split_at_checked(count)?;
    if count == 0 || !original.iter().map(|a| &a.filename).eq(&content.attachment_names) {
        return None;
    }
    let layout = encoded.map(serde_json::from_str::<Layout>).transpose().ok()?;
    let (saved, files) = match &layout {
        Some(layout) if Some(layout.source) == content.attachments_from => (&layout.saved, &layout.files),
        Some(_) => return None,
        // A pre-upgrade job can validate the original prefix, but cannot
        // prove a disk file is still the one the user selected.
        None => (&content.saved_attachments, &content.files),
    };
    let names = saved
        .iter()
        .map(|a| a.filename.as_str())
        .chain(files.iter().map(|p| p.file_name().and_then(|n| n.to_str()).unwrap_or_default()));
    if !tail.iter().map(|a| a.filename.as_str()).eq(names) {
        return None;
    }
    let first = count + saved.len();
    Some(layout.map(|l| l.matching_files(content, first)).unwrap_or_default())
}

fn restore_parts(
    conn: &Connection,
    draft: &mut SavedDraft,
    parts: &[OutgoingAttachment],
    disk: &[(usize, usize)],
) -> Result<()> {
    let id = draft.id;
    let content = &mut draft.content;
    // Open editors may still refer to older positions. Never reuse them for different bytes.
    let first: i64 = conn.query_row(
        "SELECT coalesce(max(position), -1) + 1 FROM draft_attachments WHERE draft_id = ?1",
        [id.0],
        |r| r.get(0),
    )?;
    let originals = content.attachment_names.len();
    let mut restored = Vec::with_capacity(originals + content.saved_attachments.len() + disk.len());
    let mut insert = conn.prepare(
        "INSERT INTO draft_attachments (draft_id, position, filename, mime, data) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let selected = parts[..originals].iter().chain(disk.iter().map(|&(_, i)| &parts[i]));
    for (offset, part) in selected.enumerate() {
        let position = first + offset as i64;
        insert.execute(params![id.0, position, part.filename, part.mime, part.data])?;
        restored.push(DraftAttachment { draft: id, position, filename: part.filename.clone() });
    }
    for &(i, _) in disk.iter().rev() {
        content.files.remove(i);
        if !content.file_tokens.is_empty() {
            content.file_tokens.remove(i);
        }
    }
    restored.splice(originals..originals, content.saved_attachments.drain(..));
    content.saved_attachments = restored;
    content.attachment_names.clear();
    content.attachments_from = None;
    content.kind = "forward".into();
    // Materializing the same content is not a new edit. Saving via write_draft
    // would cancel a still-valid upload on the other account.
    let data = serde_json::to_string(content).map_err(|_| StoreError::InvalidInput("Invalid draft."))?;
    conn.execute("UPDATE drafts SET data = ?2 WHERE id = ?1", params![id.0, data])?;
    // An ambiguous legacy selection may still need the old bytes. A new
    // complete snapshot or discarding the draft will release the backup.
    if content.files.is_empty() {
        conn.execute("DELETE FROM draft_forward_copies WHERE draft_id = ?1", [id.0])?;
    }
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
            // An upload can finish on a different connection during MIME decoding.
            let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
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
                     SELECT raw, forward_layout FROM (
                         SELECT raw, forward_layout FROM server_draft_jobs
                          WHERE raw IS NOT NULL AND (retired_for = ?1 OR
                             (retired_for IS NULL AND account_id = ?2 AND token = ?3))
                          ORDER BY id DESC LIMIT 1
                     ) LIMIT 1",
                    params![id.0, owner.0, draft.content.server_token],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((raw, layout)) = copy {
                let parts = decode(&raw);
                if let Some(disk) = recoverable(&draft.content, &parts, layout.as_deref()) {
                    restore_parts(&tx, &mut draft, &parts, &disk)?;
                    tx.commit()?;
                    debug!(draft = id.0, disk_count = disk.len(), "restored forwarded attachments from local draft");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unchanged_picks_match_even_for_duplicate_paths_and_names() {
        let draft = OutgoingDraft {
            attachments_from: Some(MessageId(42)),
            files: vec!["a/x.pdf".into(), "b/x.pdf".into(), "b/x.pdf".into()],
            file_tokens: vec!["removed".into(), "replaced".into(), "kept".into()],
            file_selection: 3,
            ..Default::default()
        };
        let encoded = layout(&draft).unwrap();
        let mut content = DraftContent {
            attachments_from: draft.attachments_from,
            attachment_names: vec!["x.pdf".into()],
            files: vec!["b/x.pdf".into(), "b/x.pdf".into(), "c/x.pdf".into()],
            file_tokens: vec!["new".into(), "kept".into(), "extra".into()],
            file_selection: 6,
            ..Default::default()
        };
        let parts: Vec<_> = (0..4)
            .map(|n| OutgoingAttachment { filename: "x.pdf".into(), mime: "application/pdf".into(), data: vec![n] })
            .collect();
        let matched = |c: &DraftContent| recoverable(c, &parts, encoded.as_deref()).unwrap();
        assert_eq!(matched(&content), [(1, 3)]);
        content.file_tokens[0] = "kept".into();
        assert!(matched(&content).is_empty(), "ambiguous token");
        content.file_tokens[0] = "removed".into();
        assert_eq!(matched(&content), [(1, 3)], "a different path cannot reuse an old pick");
        content.file_tokens.pop();
        assert!(matched(&content).is_empty(), "incomplete token list");
        assert!(recoverable(&content, &parts, None).unwrap().is_empty(), "no layout");
    }

    #[test]
    fn older_layouts_distinguish_append_from_reselecting_the_same_path() {
        let draft = OutgoingDraft {
            attachments_from: Some(MessageId(42)),
            files: vec!["note.pdf".into()],
            file_selection: 1,
            ..Default::default()
        };
        let encoded = layout(&draft).unwrap();
        let mut content = DraftContent {
            attachments_from: draft.attachments_from,
            attachment_names: vec!["note.pdf".into()],
            files: vec!["note.pdf".into(), "extra.txt".into()],
            file_selection: 2,
            ..Default::default()
        };
        let part = OutgoingAttachment { filename: "note.pdf".into(), mime: "application/pdf".into(), data: vec![1] };
        let parts = [part.clone(), part];
        let matched = |c: &DraftContent| recoverable(c, &parts, encoded.as_deref()).unwrap();
        assert_eq!(matched(&content), [(0, 1)], "append in an old editor");
        content.file_selection += 1;
        assert!(matched(&content).is_empty(), "also reselected a file");
        content.file_tokens = rustle_domain::legacy_file_tokens(1, 1);
        content.file_tokens.push("extra".into());
        assert_eq!(matched(&content), [(0, 1)], "unchanged pick after upgrading");
        content.file_tokens[0] = "replacement".into();
        assert!(matched(&content).is_empty());

        // One append before the upgrade and one after it. The first edit
        // assigned the old files tokens 2:0 and 2:1, not 1:0.
        content.files.push("more.txt".into());
        content.file_tokens = rustle_domain::legacy_file_tokens(2, 2);
        content.file_tokens.push("more".into());
        assert_eq!(matched(&content), [(0, 1)], "pure appends across the upgrade");

        content.file_selection += 1;
        content.file_tokens = rustle_domain::legacy_file_tokens(3, 2);
        content.file_tokens.push("more".into());
        assert!(matched(&content).is_empty(), "reselected before the upgrade");
        content.file_tokens[0] = "again".into();
        assert!(matched(&content).is_empty(), "reselected after the upgrade");
    }
}
