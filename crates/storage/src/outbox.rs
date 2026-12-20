//! Messages on their way out. A message is put here when Send is pressed and
//! taken out when the mail server has it, so nothing is lost when the
//! connection is down or the program is closed.

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use rustle_domain::{
    AccountId, DraftAttachment, DraftContent, DraftId, OutboxId, OutboxItem, OutboxState, OutgoingAttachment,
    OutgoingDraft,
};
use tracing::debug;

use crate::{Result, Store, StoreError};

const COLUMNS: &str = "id, account_id, draft, source, state, attempts, last_error, next_try_at, created_at, send_at";

/// What a message that was being sent when the program stopped is told.
pub const INTERRUPTED: &str =
    "Rustle was closed while this was being sent. It may have gone out: look in Sent before you send it again.";

const UNDO_PENDING: &str = "The undo timer could not start. Choose Send now or Change.";

type Row = (i64, i64, String, Option<String>, String, u32, Option<String>, i64, i64, i64);

fn read_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?))
}

fn to_item(
    (id, account, draft, source, state, attempts, last_error, next_try_at, created_at, send_at): Row,
) -> Result<OutboxItem> {
    let draft: OutgoingDraft = serde_json::from_str(&draft)
        .map_err(|_| StoreError::Corrupt { column: "outbox.draft", value: String::new() })?;
    // The compose fields are a help for editing: a row without them still sends.
    let source: Option<DraftContent> = source.and_then(|s| serde_json::from_str(&s).ok());
    Ok(OutboxItem {
        id: OutboxId(id),
        account: AccountId(account),
        draft,
        source,
        state: OutboxState::from_name(&state),
        attempts,
        last_error,
        next_try_at,
        created_at,
        send_at,
    })
}

/// The caller commits the message and all its parts together.
pub(crate) fn insert_outbox(
    conn: &Connection,
    account: AccountId,
    draft: &OutgoingDraft,
    source: Option<&DraftContent>,
    attachments: &[OutgoingAttachment],
) -> Result<OutboxId> {
    let json = |e: serde_json::Error| StoreError::Corrupt { column: "outbox.draft", value: e.to_string() };
    let send_at = draft.send_at.unwrap_or(0).max(0);
    let draft = serde_json::to_string(draft).map_err(json)?;
    let source = source.map(serde_json::to_string).transpose().map_err(json)?;
    conn.execute(
        "INSERT INTO outbox (id, account_id, draft, source, send_at, attachment_count)
         VALUES ((SELECT max(coalesce((SELECT max(id) FROM outbox), 0), last) + 1
                  FROM id_floors WHERE name = 'outbox'), ?1, ?2, ?3, ?4, ?5)",
        params![account.0, draft, source, send_at, attachments.len() as i64],
    )?;
    let id = OutboxId(conn.last_insert_rowid());
    if !attachments.is_empty() {
        let mut stmt = conn.prepare(
            "INSERT INTO outbox_attachments (outbox_id, position, filename, mime, data) VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for (i, part) in attachments.iter().enumerate() {
            stmt.execute(params![id.0, i as i64, part.filename, part.mime, part.data])?;
        }
    }
    Ok(id)
}

fn take(conn: &Connection, id: OutboxId) -> Result<Option<OutboxItem>> {
    conn.query_row(
        &format!("DELETE FROM outbox WHERE id = ?1 AND state <> 'sending' RETURNING {COLUMNS}"),
        [id.0],
        read_row,
    )
    .optional()?
    .map(to_item)
    .transpose()
}

/// Undo freezes the bytes but keeps the identity used by the editor for an
/// explicit re-pick. Match by the same order as prepare_outgoing, since even
/// the original message may contain several parts with identical filenames.
fn restore_source_paths(item: &OutboxItem, parts: &mut [DraftAttachment]) {
    let draft = &item.draft;
    let placements = match &item.source {
        Some(editor) if editor.files == draft.files && editor.saved_attachments == draft.saved_attachments => {
            editor.file_placements.as_slice()
        }
        // Without the editor fields, a mixed layout cannot be reconstructed.
        _ if draft.files.is_empty() || draft.saved_attachments.is_empty() => &[],
        _ => return,
    };
    let saved: Vec<_> = draft.saved_attachments.iter().map(|a| a.source_path.clone()).collect();
    let files = draft.files.iter().cloned().map(Some).collect();
    let paths = rustle_domain::merge_attachments(saved, files, placements);
    // transfer_parts has verified the minimum part count. The remaining
    // prefix came from the forwarded message and has no path on disk.
    let originals = parts.len() - paths.len();
    for (part, path) in parts[originals..].iter_mut().zip(paths) {
        part.source_path = path.filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy() == part.filename));
    }
}

/// Replace every mutable input with a reference to bytes owned by this draft.
/// A migrated row with no snapshot needs an explicit choice in the editor.
fn transfer_parts(
    tx: &Connection,
    item: &OutboxItem,
    count: Option<i64>,
    mut content: DraftContent,
) -> Result<DraftId> {
    // Undo and Change create a new local draft. The editor may still own the
    // old server copy, or its deletion may already be in progress. Closing the
    // returned draft will assign its own token.
    content.server_token = None;
    content.server_account = None;
    content.attachments_from = None;
    content.saved_attachments.clear();
    content.files.clear();
    content.file_tokens.clear();
    content.file_placements.clear();
    if count.is_none() {
        for path in &item.draft.files {
            if let Some(name) = path.file_name() {
                content.attachment_names.push(name.to_string_lossy().into_owned());
            }
        }
        if content.attachment_names.is_empty() {
            content.attachment_names.push("Original attachment".into());
        }
    } else {
        content.attachment_names.clear();
    }

    let id = crate::drafts::write_draft(tx, None, item.account, &content, None)?;
    let copied = tx.execute(
        "INSERT INTO draft_attachments (draft_id, position, filename, mime, data)
         SELECT ?1, position, filename, mime, data FROM outbox_attachments WHERE outbox_id = ?2",
        params![id.0, item.id.0],
    )?;
    if copied as i64 != count.unwrap_or(0) || (count.is_some() && copied < item.draft.minimum_attachments()) {
        return Err(StoreError::InvalidInput("Incomplete attachment copies. The message remains in the Outbox."));
    }
    if copied != 0 {
        let sql = "SELECT position, filename FROM draft_attachments WHERE draft_id = ?1 ORDER BY position";
        let mut stmt = tx.prepare(sql)?;
        content.saved_attachments = stmt
            .query_map([id.0], |r| {
                Ok(DraftAttachment { draft: id, position: r.get(0)?, filename: r.get(1)?, source_path: None })
            })?
            .collect::<rusqlite::Result<_>>()?;
        restore_source_paths(item, &mut content.saved_attachments);
        crate::drafts::write_draft(tx, Some(id), item.account, &content, None)?;
    }
    Ok(id)
}

impl Store {
    /// Queue a message without attachment copies. Never send mutable references.
    pub fn outbox_add(
        &self,
        account: AccountId,
        draft: &OutgoingDraft,
        source: Option<&DraftContent>,
    ) -> Result<OutboxId> {
        self.outbox_add_with_attachments(account, draft, source, &[])
    }

    /// The files and forwarded parts are stored in the encrypted database.
    pub fn outbox_add_with_attachments(
        &self,
        account: AccountId,
        draft: &OutgoingDraft,
        source: Option<&DraftContent>,
        attachments: &[OutgoingAttachment],
    ) -> Result<OutboxId> {
        let started = std::time::Instant::now();
        let undo = draft.send_at.filter(|_| draft.undo_delay);
        let id = self.durable(|conn| {
            let tx = conn.unchecked_transaction()?;
            let id = insert_outbox(&tx, account, draft, source, attachments)?;
            // A slow commit can outlast the entire grace period. No worker,
            // including one on another connection, may claim this row yet.
            if undo.is_some() {
                tx.execute(
                    "UPDATE outbox SET state = 'stopped', last_error = ?2 WHERE id = ?1",
                    params![id.0, UNDO_PENDING],
                )?;
            }
            tx.commit()?;
            Ok(id)
        })?;
        if let Some(deadline) = undo
            && let Err(error) = self.start_undo_delay(id, deadline, started)
        {
            // The message is already durable. Keep it stopped for manual retry
            // instead of asking the editor to submit a second copy.
            tracing::error!(outbox = id.0, %error, "could not start undo delay");
        }
        debug!(outbox = id.0, "message put in the outbox");
        Ok(id)
    }

    fn start_undo_delay(&self, id: OutboxId, deadline: i64, started: std::time::Instant) -> Result<()> {
        let conn = self.conn();
        let tx = Transaction::new_unchecked(&conn, TransactionBehavior::Immediate)?;
        let elapsed = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
        let until = deadline.saturating_add(elapsed).max(0);
        tx.execute(
            "UPDATE outbox SET state = 'waiting', last_error = NULL, send_at = ?2,
                               draft = json_set(draft, '$.send_at', ?2)
             WHERE id = ?1 AND state = 'stopped' AND last_error = ?3",
            params![id.0, until, UNDO_PENDING],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Read only the claimed message's bytes. A missing or incomplete snapshot
    /// must stop the send instead of falling back to the original path or mail.
    pub fn outbox_attachments(&self, id: OutboxId) -> Result<Option<Vec<OutgoingAttachment>>> {
        let conn = self.conn();
        let count: Option<i64> = conn
            .query_row("SELECT attachment_count FROM outbox WHERE id = ?1", [id.0], |r| r.get(0))
            .optional()?
            .flatten();
        let Some(count) = count else { return Ok(None) };
        let query = "SELECT filename, mime, data FROM outbox_attachments WHERE outbox_id = ?1 ORDER BY position";
        let mut stmt = conn.prepare(query)?;
        let parts = stmt
            .query_map([id.0], |r| Ok(OutgoingAttachment { filename: r.get(0)?, mime: r.get(1)?, data: r.get(2)? }))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok((count == parts.len() as i64).then_some(parts))
    }

    /// Everything in the outbox, oldest first.
    pub fn outbox_list(&self) -> Result<Vec<OutboxItem>> {
        self.outbox_items(None)
    }

    fn outbox_items(&self, due: Option<i64>) -> Result<Vec<OutboxItem>> {
        let conn = self.conn();
        let mut items = Vec::new();
        let mut bad = Vec::new();
        {
            let mut stmt = conn.prepare(&format!(
                "SELECT {COLUMNS} FROM outbox
                 WHERE ?1 IS NULL OR (state = 'waiting' AND max(next_try_at, send_at) <= ?1) ORDER BY id"
            ))?;
            let mut rows = stmt.query([due])?;
            while let Some(row) = rows.next()? {
                match read_row(row).map_err(StoreError::from).and_then(to_item) {
                    Ok(item) => items.push(item),
                    Err(_) => bad.push(row.get::<_, i64>(0)?),
                }
            }
        }
        for id in bad {
            tracing::error!(outbox = id, "unreadable message kept for recovery");
            if due.is_some() {
                conn.execute(
                    "UPDATE outbox SET state = 'stopped', last_error = 'Unreadable message'
                     WHERE id = ?1 AND state = 'waiting'",
                    [id],
                )?;
            }
        }
        Ok(items)
    }

    pub fn outbox_get(&self, id: OutboxId) -> Result<Option<OutboxItem>> {
        let row = self
            .conn()
            .query_row(&format!("SELECT {COLUMNS} FROM outbox WHERE id = ?1"), [id.0], read_row)
            .optional()?;
        row.map(to_item).transpose()
    }

    pub fn outbox_count(&self) -> Result<usize> {
        Ok(self.conn().query_row("SELECT count(*) FROM outbox", [], |r| r.get::<_, i64>(0))? as usize)
    }

    /// The messages whose turn it is at `now` (Unix time), oldest first.
    pub fn outbox_due(&self, now: i64) -> Result<Vec<OutboxItem>> {
        self.outbox_items(Some(now))
    }

    /// When the next waiting message is due, if any.
    pub fn outbox_next_due(&self) -> Result<Option<i64>> {
        Ok(self.conn().query_row(
            "SELECT min(max(next_try_at, send_at)) FROM outbox WHERE state = 'waiting'",
            [],
            |r| r.get(0),
        )?)
    }

    /// Mark a waiting message as being sent. False when it is gone or not
    /// waiting any more (deleted, or taken back to change it): do not send it.
    pub fn outbox_claim(&self, id: OutboxId) -> Result<bool> {
        let changed = self.durable(|conn| {
            Ok(conn.execute(
                "UPDATE outbox SET state = 'sending', attempts = attempts + 1 WHERE id = ?1 AND state = 'waiting'",
                [id.0],
            )?)
        })?;
        Ok(changed == 1)
    }

    /// The mail server has the message: it leaves the outbox.
    pub fn outbox_sent(&self, id: OutboxId) -> Result<()> {
        self.durable(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                "INSERT INTO invite_answers
                    (account_id, uid, sequence, answer, answered_at, reply_id, calendar_request, calendar_sender)
                 SELECT account_id, uid, sequence, answer, answered_at, reply_id, calendar_request, calendar_sender
                 FROM pending_invite_answers WHERE reply_id = ?1
                 ON CONFLICT (account_id, uid) DO UPDATE SET
                    sequence = excluded.sequence, answer = excluded.answer,
                    answered_at = excluded.answered_at, reply_id = excluded.reply_id,
                    calendar_request = excluded.calendar_request, calendar_sender = excluded.calendar_sender,
                    calendar_started = 0
                 WHERE invite_answers.sequence <= excluded.sequence",
                [id.0],
            )?;
            tx.execute("DELETE FROM outbox WHERE id = ?1", [id.0])?;
            tx.commit()?;
            Ok(())
        })?;
        debug!(outbox = id.0, "message left the outbox");
        Ok(())
    }

    /// A try failed. `state` says what happens next; `next_try_at` counts for `Waiting`.
    pub fn outbox_failed(&self, id: OutboxId, state: OutboxState, error: &str, next_try_at: i64) -> Result<()> {
        self.conn().execute(
            "UPDATE outbox SET state = ?2, last_error = ?3, next_try_at = ?4 WHERE id = ?1",
            params![id.0, state.as_str(), error, next_try_at],
        )?;
        Ok(())
    }

    /// Take a message out of the outbox to delete it or to change it. Returns it,
    /// or `None` when it is gone or being sent this very moment.
    pub fn outbox_take(&self, id: OutboxId) -> Result<Option<OutboxItem>> {
        self.durable(|conn| {
            let tx = conn.unchecked_transaction()?;
            let item = take(&tx, id)?;
            tx.commit()?;
            Ok(item)
        })
    }

    /// Change and Undo transfer ownership in one write transaction. Decoding,
    /// validation or draft write failures roll back the delete and all its parts.
    pub fn outbox_to_draft(
        &self,
        id: OutboxId,
        make: impl FnOnce(&OutboxItem) -> DraftContent,
    ) -> Result<Option<DraftId>> {
        self.durable(|conn| {
            // Acquire the write lock before reading. The worker cannot claim
            // this row while we copy its parts, or observe half a transfer.
            let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            let sql = format!("SELECT {COLUMNS}, attachment_count FROM outbox WHERE id = ?1 AND state <> 'sending'");
            let row = tx.query_row(&sql, [id.0], |r| Ok((read_row(r)?, r.get(10)?))).optional()?;
            let Some((row, count)) = row else { return Ok(None) };
            let item = to_item(row)?;
            if item.draft.calendar.is_some() {
                return Ok(None);
            }
            let draft = transfer_parts(&tx, &item, count, make(&item))?;
            tx.execute("DELETE FROM outbox WHERE id = ?1", [id.0])?;
            tx.commit()?;
            Ok(Some(draft))
        })
    }

    /// "Send now": the message is due at once, also one that was stopped.
    /// False when it is gone or already being sent.
    pub fn outbox_retry_now(&self, id: OutboxId) -> Result<bool> {
        let changed = self.conn().execute(
            "UPDATE outbox SET state = 'waiting', next_try_at = 0, send_at = 0 WHERE id = ?1 AND state <> 'sending'",
            [id.0],
        )?;
        Ok(changed == 1)
    }

    /// The account's mail server could be reached (or was signed in to again):
    /// its waiting messages, and those that waited for a sign-in, are due now.
    pub fn outbox_hurry(&self, account: AccountId, signed_in: bool) -> Result<usize> {
        let states = if signed_in { "('waiting', 'sign_in')" } else { "('waiting')" };
        Ok(self.conn().execute(
            &format!(
                "UPDATE outbox SET state = 'waiting', next_try_at = 0 WHERE account_id = ?1 AND state IN {states}"
            ),
            [account.0],
        )?)
    }

    /// At start: a message that was being sent when the program stopped may or
    /// may not have gone out. It is not sent again by itself. Returns how many.
    pub fn outbox_interrupted(&self) -> Result<usize> {
        Ok(self
            .conn()
            .execute("UPDATE outbox SET state = 'stopped', last_error = ?1 WHERE state = 'sending'", [INTERRUPTED])?)
    }
}
