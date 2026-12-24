//! Keeping a draft together with copies of its attached files, so the files are inside the
//! encrypted store and the originals can go. The phone works this way.

use rusqlite::params;
use rustle_domain::{AccountId, DraftAttachment, DraftContent, DraftId, OutgoingAttachment};
use tracing::debug;

use super::write_draft;
use crate::{Result, Store};

impl Store {
    /// Save a draft whose attached files are exactly `parts`, in that order. Gives the
    /// id and the content as stored, with `saved_attachments` pointing at the copies.
    pub fn save_draft_with_parts(
        &self,
        id: Option<DraftId>,
        account: AccountId,
        mut content: DraftContent,
        parts: &[OutgoingAttachment],
        revision: Option<&str>,
    ) -> Result<(DraftId, DraftContent)> {
        content.files.clear();
        content.file_tokens.clear();
        content.file_placements.clear();
        content.attachments_from = None;
        content.attachment_names.clear();
        content.saved_attachments.clear();
        let saved = self.durable(|conn| {
            let tx = crate::durable_write_tx(conn)?;
            let mut content = content.clone();
            let id = write_draft(&tx, id, account, &content, revision)?;
            tx.execute("DELETE FROM draft_attachments WHERE draft_id = ?1", [id.0])?;
            for (position, part) in (0i64..).zip(parts) {
                tx.execute(
                    "INSERT INTO draft_attachments (draft_id, position, filename, mime, data)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![id.0, position, part.filename, part.mime, part.data],
                )?;
                let filename = part.filename.clone();
                content.saved_attachments.push(DraftAttachment { draft: id, position, filename, source_path: None });
            }
            if !parts.is_empty() {
                write_draft(&tx, Some(id), account, &content, revision)?;
            }
            tx.commit()?;
            Ok((id, content))
        })?;
        debug!(draft = saved.0.0, files = parts.len(), "draft saved with its files");
        Ok(saved)
    }
}
