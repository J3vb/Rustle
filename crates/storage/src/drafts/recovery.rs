//! Recover draft copies while keeping disk selections and forwarded parts distinct.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use rustle_domain::{
    AccountId, DraftAttachment, DraftContent, DraftId, FilePlacement, MessageId, OutgoingAttachment, OutgoingDraft,
    SavedDraft,
};
use serde::{Deserialize, Serialize};
use tracing::debug;

use crate::{Result, Store, StoreError};

#[derive(Serialize, Deserialize)]
struct Layout {
    source: Option<MessageId>,
    saved: Vec<DraftAttachment>,
    files: Vec<PathBuf>,
    selection: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    file_tokens: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    placements: Vec<FilePlacement>,
    // A previous upload means disk snapshots need review, including after offline recloses.
    #[serde(default, rename = "uploaded", skip_serializing)]
    review_disk: u8,
}

pub(super) fn layout(draft: &OutgoingDraft) -> Result<Option<String>> {
    let source = draft.attachments_from;
    if source.is_none() && draft.files.is_empty() {
        return Ok(None);
    }
    let layout = Layout {
        source,
        saved: draft.saved_attachments.clone(),
        files: draft.files.clone(),
        selection: draft.file_selection,
        file_tokens: draft.file_tokens.clone(),
        placements: draft.file_placements.clone(),
        review_disk: 0,
    };
    serde_json::to_string(&layout).map(Some).map_err(|_| StoreError::InvalidInput("Invalid draft attachments."))
}

/// Prior versions omitted the layout on jobs containing only disk picks.
/// Only a live, revision-bound job still has its original selection in the
/// stored draft. Capture it before any replacement changes those tokens.
pub(super) fn bind_disk_snapshot(conn: &Connection, id: DraftId) -> Result<()> {
    let row: Option<(i64, String)> = conn
        .query_row(
            "SELECT j.id, d.data FROM drafts d JOIN queued_server_drafts j ON CASE WHEN json_valid(d.data) THEN
                j.account_id = coalesce(json_extract(d.data, '$.server_account'), d.account_id)
                AND j.token = json_extract(d.data, '$.server_token')
             ELSE 0 END
             WHERE d.id = ?1 AND d.upload_revision IS NOT NULL AND d.local_only = 0
               AND j.raw IS NOT NULL AND j.forward_layout IS NULL",
            [id.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((job, data)) = row else { return Ok(()) };
    let Ok(pick) = serde_json::from_str::<DraftContent>(&data) else { return Ok(()) };
    if pick.files.is_empty()
        || pick.attachments_from.is_some()
        || !pick.attachment_names.is_empty()
        || !pick.saved_attachments.is_empty()
        || !pick.file_placements.is_empty()
    {
        return Ok(());
    }
    let disk = OutgoingDraft {
        files: pick.files,
        file_selection: pick.file_selection,
        file_tokens: pick.file_tokens,
        ..Default::default()
    };
    conn.execute("UPDATE server_draft_jobs SET forward_layout = ?2 WHERE id = ?1", params![job, layout(&disk)?])?;
    Ok(())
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

/// Advancing the server copy must also advance the local recovery bytes.
/// Keep only snapshots with disk selections that can later become unavailable.
pub(super) fn keep_uploaded_files(conn: &Connection, account: AccountId, job: i64) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO draft_forward_copies (draft_id, raw, forward_layout)
         SELECT d.id, j.raw, json_set(j.forward_layout, '$.uploaded', 1) FROM server_draft_jobs j
         JOIN drafts d ON CASE WHEN json_valid(d.data) THEN
             j.token = json_extract(d.data, '$.server_token')
             AND j.account_id = coalesce(json_extract(d.data, '$.server_account'), d.account_id)
         ELSE 0 END
         WHERE j.account_id = ?1 AND j.id = ?2 AND j.retired_for IS NULL AND j.raw IS NOT NULL
           AND CASE WHEN json_valid(j.forward_layout) THEN json_array_length(j.forward_layout, '$.files') > 0
                    ELSE 0 END",
        params![account.0, job],
    )?;
    Ok(())
}

struct Recovery {
    disk: Vec<(usize, usize)>,
    choices: Vec<(usize, usize)>,
}

impl Layout {
    /// Each legacy add, removal or replacement incremented the same counter.
    /// The growth in file count must account for *every* edit before upgrade.
    fn appended_selection(&self, content: &DraftContent) -> Option<u64> {
        if self.saved != content.saved_attachments {
            return None;
        }
        let mut legacy = content.file_tokens.iter().filter_map(|token| token.split_once(':'));
        let (version, _) = legacy.next()?;
        let selection = version.parse::<u64>().ok()?;
        let edits = content.file_selection.checked_sub(selection)?;
        let mut retained = 1;
        for (other, _) in legacy {
            if other != version {
                return None;
            }
            retained += 1;
        }
        let new_picks = content.files.len().checked_sub(retained)?;
        if edits < new_picks as u64 {
            return None;
        }
        // Every pick since the upgrade gets a fresh token. With exactly one
        // edit and only legacy tokens left, that edit could only remove a file.
        let removed = usize::from(edits == 1 && new_picks == 0);
        let added = (retained + removed).checked_sub(self.files.len())?;
        (selection.checked_sub(self.selection) == Some(added as u64)).then_some(selection)
    }

    /// Keep a legacy part accessible for review even if the counter history
    /// cannot rule out a replacement. A modern pick never inherits a choice.
    fn older_copies(&self, content: &DraftContent, first: usize) -> Vec<(usize, usize)> {
        if !self.file_tokens.is_empty() {
            return Vec::new();
        }
        content
            .files
            .iter()
            .enumerate()
            .filter_map(|(i, path)| {
                let old = if content.file_tokens.is_empty() {
                    i
                } else {
                    content.file_tokens.get(i)?.split_once(':')?.1.parse().ok()?
                };
                (self.files.get(old) == Some(path)).then_some((i, first + old))
            })
            .collect()
    }

    /// Pairs of current editor index and original MIME index, in editor order.
    /// Neither an equal basename nor an equal path proves a file wasn't replaced.
    fn matching_files(mut self, content: &DraftContent, first: usize) -> Vec<(usize, usize)> {
        if !content.file_tokens.is_empty() && content.file_tokens.len() != content.files.len() {
            return Vec::new();
        }
        if self.file_tokens.is_empty() {
            if content.file_tokens.is_empty() {
                let added = content.files.len().saturating_sub(self.files.len());
                if self.saved == content.saved_attachments
                    && content.files.starts_with(&self.files)
                    && content.file_selection.checked_sub(self.selection) == Some(added as u64)
                {
                    return (0..self.files.len()).map(|i| (i, first + i)).collect();
                }
                return Vec::new();
            }
            if let Some(selection) = self.appended_selection(content) {
                self.selection = selection;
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

/// Jobs from schema 52 have no layout or selection counter. A post-upgrade
/// append gives the old prefix positional tokens and the new picks fresh
/// identities. Never offer an old MIME part for any of the new picks.
fn legacy_prefix(content: &DraftContent, tail: usize) -> Option<&[PathBuf]> {
    let count = tail.checked_sub(content.saved_attachments.len())?;
    let (files, added) = content.files.split_at_checked(count)?;
    if !added.is_empty() {
        let (old, new) = content.file_tokens.split_at_checked(count)?;
        if old != rustle_domain::legacy_file_tokens(0, count)
            || new.len() != added.len()
            || new.iter().any(|token| token.is_empty() || token.contains(':'))
            || content.file_selection < added.len() as u64
        {
            return None;
        }
    }
    Some(files)
}

/// The post-upgrade editor preserves the old positions when removing files.
/// With only removals in the history, the retained tokens identify the MIME
/// offsets. The bytes are still offered for review.
fn legacy_remaining_files(content: &DraftContent, old: &[OutgoingAttachment], first: usize) -> Option<Recovery> {
    let removed = old.len().checked_sub(content.files.len())?;
    if removed == 0 || content.file_selection != removed as u64 || content.file_tokens.len() != content.files.len() {
        return None;
    }
    let tokens = rustle_domain::legacy_file_tokens(0, old.len());
    let mut parts = tokens.iter().zip(old).enumerate();
    let mut choices = Vec::new();
    for (i, (token, path)) in content.file_tokens.iter().zip(&content.files).enumerate() {
        let (offset, (_, part)) = parts.find(|(_, (old_token, _))| *old_token == token)?;
        if path.file_name()?.to_str()? != part.filename {
            return None;
        }
        choices.push((i, first + offset));
    }
    Some(Recovery { disk: Vec::new(), choices })
}

/// Validate the full MIME layout before using offsets. The MIME order is
/// original, saved copies, then disk files.
fn recoverable(content: &DraftContent, parts: &[OutgoingAttachment], encoded: Option<&str>) -> Option<Recovery> {
    let count = content.attachment_names.len();
    let (original, tail) = parts.split_at_checked(count)?;
    if count == 0 || !original.iter().map(|a| &a.filename).eq(&content.attachment_names) {
        return None;
    }
    let layout = encoded.map(serde_json::from_str::<Layout>).transpose().ok()?;
    let (saved, files) = match &layout {
        Some(layout) if layout.source == content.attachments_from => (&layout.saved, layout.files.as_slice()),
        Some(_) => return None,
        // A pre-upgrade job can validate the original prefix, but cannot
        // prove a disk file is still the one the user selected.
        None => {
            let (saved, old_files) = tail.split_at_checked(content.saved_attachments.len())?;
            if !saved.iter().map(|a| &a.filename).eq(content.saved_attachments.iter().map(|a| &a.filename)) {
                return None;
            }
            if let Some(recovery) = legacy_remaining_files(content, old_files, count + saved.len()) {
                return Some(recovery);
            }
            (&content.saved_attachments, legacy_prefix(content, tail.len())?)
        }
    };
    let names = saved
        .iter()
        .map(|a| a.filename.as_str())
        .chain(files.iter().map(|p| p.file_name().and_then(|n| n.to_str()).unwrap_or_default()));
    if !tail.iter().map(|a| a.filename.as_str()).eq(names) {
        return None;
    }
    let first = count + saved.len();
    let old_count = files.len();
    let Some(layout) = layout else {
        let choices = (0..old_count)
            .filter(|&i| content.file_tokens.get(i).is_none_or(|token| token.contains(':')))
            .map(|i| (i, first + i))
            .collect();
        return Some(Recovery { disk: Vec::new(), choices });
    };
    let review_disk = layout.review_disk == 1;
    let mut choices = layout.older_copies(content, first);
    let mut disk = layout.matching_files(content, first);
    if review_disk {
        // A path may have changed on disk since this copy reached the server.
        choices.append(&mut disk);
    }
    Some(Recovery { disk, choices })
}

/// After partial recovery a disk file can sit *between* saved attachments.
/// Use the same ordering as the uploader and bind each part to its original
/// selection. A draft might have added, removed or replaced paths since then.
fn recovered_picks(layout: Layout, content: &DraftContent, parts: &[OutgoingAttachment]) -> Vec<(usize, usize)> {
    let saved = layout.saved.iter().map(|a| (a.filename.as_str(), false)).collect();
    let files =
        layout.files.iter().map(|p| (p.file_name().and_then(|n| n.to_str()).unwrap_or_default(), true)).collect();
    let ordered = rustle_domain::merge_attachments(saved, files, &layout.placements);
    if !ordered.iter().map(|(name, _)| *name).eq(parts.iter().map(|a| a.filename.as_str())) {
        return Vec::new();
    }
    let positions: Vec<_> = ordered.iter().enumerate().filter(|(_, (_, file))| *file).map(|(i, _)| i).collect();
    layout.matching_files(content, 0).into_iter().map(|(i, old)| (i, positions[old])).collect()
}

fn restore_parts(
    conn: &Connection,
    draft: &mut SavedDraft,
    parts: &[OutgoingAttachment],
    recovery: &Recovery,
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
    let disk = &recovery.disk;
    let mut restored = Vec::with_capacity(originals + content.saved_attachments.len() + disk.len());
    let mut insert = conn.prepare(
        "INSERT INTO draft_attachments (draft_id, position, filename, mime, data) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut position = first;
    let mut keep = |part: &OutgoingAttachment| -> Result<DraftAttachment> {
        insert.execute(params![id.0, position, part.filename, part.mime, part.data])?;
        let copy = DraftAttachment { draft: id, position, filename: part.filename.clone(), source_path: None };
        position += 1;
        Ok(copy)
    };
    for part in &parts[..originals] {
        restored.push(keep(part)?);
    }
    restored.append(&mut content.saved_attachments);
    let mut matches = disk.iter().copied().peekable();
    let choices: HashMap<_, _> = recovery.choices.iter().copied().collect();
    let mut previous = std::mem::take(&mut content.file_placements).into_iter();
    for i in 0..content.files.len() {
        if let Some((_, index)) = matches.next_if(|&(file, _)| file == i) {
            let mut copy = keep(&parts[index])?;
            copy.source_path = Some(content.files[i].clone());
            restored.push(copy);
        } else {
            let mut slot = FilePlacement { saved_before: restored.len(), older_copy: None };
            if originals == 0 {
                slot = previous.next().unwrap_or(slot);
            }
            if let Some(&index) = choices.get(&i) {
                let part = &parts[index];
                // Opening the same retained copy repeatedly must be idempotent.
                let current = slot.older_copy.as_ref().map(|a| a.position);
                let same = current.is_some()
                    && conn.query_row(
                        "SELECT EXISTS(SELECT 1 FROM draft_attachments WHERE draft_id = ?1 AND position = ?2
                                      AND filename = ?3 AND mime = ?4 AND data = ?5)",
                        params![id.0, current, part.filename, part.mime, part.data],
                        |r| r.get(0),
                    )?;
                if !same {
                    slot.older_copy = Some(keep(part)?);
                }
            }
            content.file_placements.push(slot);
        }
    }
    for &(i, _) in disk.iter().rev() {
        content.files.remove(i);
        if !content.file_tokens.is_empty() {
            content.file_tokens.remove(i);
        }
    }
    content.saved_attachments = restored;
    content.attachment_names.clear();
    content.attachments_from = None;
    if originals > 0 {
        content.kind = "forward".into();
    }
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
    /// Check paths outside the writer transaction. After partial recovery a
    /// live or completed upload can be newer than the editor's optional copies.
    /// A retained backup from an unfinished edit still follows the local-only
    /// gate while the forwarded source is available.
    fn unavailable_files(&self, id: DraftId) -> Result<Option<(DraftContent, HashSet<usize>)>> {
        let row = self
            .conn()
            .query_row(
                "SELECT id, account_id, updated_at, data FROM drafts d
                 WHERE id = ?1 AND (
                    EXISTS (
                        SELECT 1 FROM draft_forward_copies WHERE draft_id = ?1
                          AND (d.local_only = 1 OR CASE WHEN json_valid(forward_layout) THEN
                              json_extract(forward_layout, '$.uploaded') = 1 ELSE 0 END)
                    ) OR (local_only = 1 AND EXISTS (
                        SELECT 1 FROM server_draft_jobs WHERE retired_for = ?1 AND raw IS NOT NULL
                    )) OR CASE WHEN json_valid(d.data) THEN EXISTS (
                        SELECT 1 FROM queued_server_drafts j
                         WHERE j.account_id = coalesce(json_extract(d.data, '$.server_account'), d.account_id)
                           AND j.token = json_extract(d.data, '$.server_token')
                           AND j.raw IS NOT NULL
                           AND CASE WHEN json_extract(d.data, '$.attachments_from') IS NULL THEN
                               j.forward_layout IS NOT NULL OR d.upload_revision IS NOT NULL
                           WHEN json_valid(j.forward_layout) THEN json_extract(j.forward_layout, '$.uploaded') = 1
                           ELSE 0 END
                    ) ELSE 0 END
                 )",
                [id.0],
                super::read_row,
            )
            .optional()?;
        let Some(row) = row else { return Ok(None) };
        let content = super::to_draft(row)?.content;
        let mut missing = HashSet::new();
        for (i, path) in content.files.iter().enumerate() {
            if !path.is_file() {
                missing.insert(i);
            }
        }
        Ok((!missing.is_empty()).then_some((content, missing)))
    }

    /// Resolve attachment snapshots against the saved selection without scheduling an upload.
    pub fn resume_draft(
        &self,
        id: DraftId,
        decode: impl FnOnce(&[u8]) -> Vec<OutgoingAttachment>,
    ) -> Result<Option<SavedDraft>> {
        let unavailable = self.unavailable_files(id)?;
        self.durable(|conn| {
            // An upload can finish on a different connection during MIME decoding.
            let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            let row = tx
                .query_row("SELECT id, account_id, updated_at, data FROM drafts WHERE id = ?1", [id.0], super::read_row)
                .optional()?;
            let Some(mut draft) = row.map(super::to_draft).transpose()? else { return Ok(None) };
            let source = draft.content.attachments_from;
            let present = match source {
                Some(src) => {
                    tx.query_row("SELECT EXISTS(SELECT 1 FROM messages WHERE id = ?1)", [src.0], |r| r.get(0))?
                }
                None => false,
            };
            let missing = unavailable.as_ref().filter(|(before, _)| before == &draft.content).map(|(_, files)| files);
            if (present || source.is_none()) && missing.is_none() {
                return Ok(Some(draft));
            }
            if source.is_none() {
                bind_disk_snapshot(&tx, id)?;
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
            if source.is_none() {
                // Never attach a disk snapshot without asking the user first.
                if let Some((raw, Some(json))) = copy
                    && let Ok(layout) = serde_json::from_str::<Layout>(&json)
                    && layout.source.is_none()
                    && draft.content.attachment_names.is_empty()
                {
                    let parts = decode(&raw);
                    let choices: Vec<_> = recovered_picks(layout, &draft.content, &parts)
                        .into_iter()
                        .filter(|(index, _)| missing.is_some_and(|files| files.contains(index)))
                        .collect();
                    if !choices.is_empty() {
                        restore_parts(&tx, &mut draft, &parts, &Recovery { disk: Vec::new(), choices })?;
                        tx.commit()?;
                    }
                }
                return Ok(Some(draft));
            }
            if let Some((raw, layout)) = copy {
                let parts = decode(&raw);
                if let Some(mut recovery) = recoverable(&draft.content, &parts, layout.as_deref()) {
                    if present {
                        // Keep accessible paths editable. Once restore_parts detaches the
                        // source, a later sender change may replace the whole upload.
                        // Offer these bytes only on explicit request if a path goes missing.
                        recovery.choices.extend_from_slice(&recovery.disk);
                        let unavailable = |(i, _): &(usize, usize)| missing.is_some_and(|files| files.contains(i));
                        recovery.disk.retain(unavailable);
                        // Only detach the source when a missing path has a fallback.
                        if !recovery.choices.iter().any(unavailable) {
                            return Ok(Some(draft));
                        }
                    }
                    let disk_count = recovery.disk.len();
                    restore_parts(&tx, &mut draft, &parts, &recovery)?;
                    tx.commit()?;
                    debug!(draft = id.0, disk_count, "restored forwarded attachments from local draft");
                    return Ok(Some(draft));
                }
            }
            // The copy kept when the original moved while this forward was written.
            let kept = match source {
                Some(src) => tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM forward_sources WHERE message_id = ?1 AND raw IS NOT NULL)",
                    [src.0],
                    |r| r.get(0),
                )?,
                None => false,
            };
            if present || kept {
                return Ok(Some(draft));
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
        let matched = |c: &DraftContent| recoverable(c, &parts, encoded.as_deref()).unwrap().disk;
        assert_eq!(matched(&content), [(1, 3)]);
        content.file_tokens[0] = "kept".into();
        assert!(matched(&content).is_empty(), "ambiguous token");
        content.file_tokens[0] = "removed".into();
        assert_eq!(matched(&content), [(1, 3)], "a different path cannot reuse an old pick");
        content.file_tokens.pop();
        assert!(matched(&content).is_empty(), "incomplete token list");
        assert!(recoverable(&content, &parts, None).unwrap().disk.is_empty(), "no layout");
    }

    #[test]
    fn removing_an_attachment_from_a_schema_52_forward_keeps_the_other_as_a_choice() {
        let conn = Connection::open_in_memory().unwrap();
        for sql in &crate::migrations::MIGRATIONS[..52] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 52).unwrap();
        conn.execute_batch(
            "INSERT INTO accounts (id, display_name, email, provider, username, auth, imap_host, imap_port,
                imap_security, smtp_host, smtp_port, smtp_security)
             VALUES (1, 'T', 'me@x.be', 'telenet', 'me', 'password', 'h', 993, 'tls', 'h', 587, 'starttls');
             INSERT INTO folders (id, account_id, path) VALUES (1, 1, 'INBOX');
             INSERT INTO messages (id, folder_id, uid, subject, date) VALUES (42, 1, 1, 'A', 1);
             INSERT INTO server_draft_jobs (account_id, token, raw) VALUES (1, 'pending1', x'01');",
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("kept.pdf");
        let removed = dir.path().join("removed.pdf");
        std::fs::write(&removed, [3]).unwrap();
        let content = DraftContent {
            kind: "forward".into(),
            attachments_from: Some(MessageId(42)),
            attachment_names: vec!["original.pdf".into()],
            server_token: Some("pending1".into()),
            files: vec![keep.clone(), removed],
            ..Default::default()
        };
        let old = serde_json::to_string(&content).unwrap();
        conn.execute("INSERT INTO drafts (id, account_id, data, updated_at) VALUES (1, 1, ?1, 1)", [old]).unwrap();
        let store = Store::init(conn).unwrap();
        let draft = store.list_drafts().unwrap().remove(0);
        let mut editor = draft.content;
        editor.file_tokens = rustle_domain::legacy_file_tokens(editor.file_selection, editor.files.len());
        editor.file_selection += 1;
        editor.files.remove(1);
        editor.file_tokens.remove(1);
        store.save_draft_with_revision(Some(draft.id), draft.account, &editor, Some("removed")).unwrap();

        let part =
            |name: &str, n| OutgoingAttachment { filename: name.into(), mime: "application/pdf".into(), data: vec![n] };
        let parts = [part("original.pdf", 1), part("kept.pdf", 2), part("removed.pdf", 3)];
        let mut reselected = editor.clone();
        reselected.file_tokens[0] = "independent".into();
        reselected.file_selection += 1;
        store.save_draft_with_revision(Some(draft.id), draft.account, &reselected, Some("independent")).unwrap();
        let other = store.resume_draft(draft.id, |_| parts.to_vec()).unwrap().unwrap().content;
        assert!(other.file_placements.is_empty(), "a fresh selection cannot borrow a removed pick");
        store.save_draft_with_revision(Some(draft.id), draft.account, &editor, Some("removed")).unwrap();
        let reopened = store.resume_draft(draft.id, |_| parts.to_vec()).unwrap().unwrap().content;
        assert_eq!(reopened.files, [keep]);
        assert_eq!(store.draft_attachments(&reopened.saved_attachments).unwrap(), parts[..1]);
        let choice = reopened.file_placements[0].older_copy.as_ref().expect("the remaining pick needs review");
        assert_eq!(store.draft_attachments(std::slice::from_ref(choice)).unwrap(), parts[1..2]);
        assert_eq!(store.resume_draft(draft.id, |_| parts.to_vec()).unwrap().unwrap().content, reopened);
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
        let matched = |c: &DraftContent| recoverable(c, &parts, encoded.as_deref()).unwrap().disk;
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
