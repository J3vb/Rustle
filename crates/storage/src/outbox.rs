//! Messages on their way out. A message is put here when Send is pressed and
//! taken out when the mail server has it, so nothing is lost when the
//! connection is down or the program is closed.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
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
// A release that has committed, with its grace period encoded as a negative
// next_try_at. It is unclaimable until the actual deadline has been recorded.
const UNDO_UNTIMED: i64 = i64::MAX;

pub(crate) type UndoDeadlines = Mutex<HashMap<OutboxId, i64>>;
type OpenUndoDeadlines = Mutex<HashMap<PathBuf, Weak<UndoDeadlines>>>;

pub(crate) fn undo_deadlines(conn: &Connection) -> Arc<UndoDeadlines> {
    static OPEN: OnceLock<OpenUndoDeadlines> = OnceLock::new();
    let Some(path) = conn.path().filter(|p| !p.is_empty()).and_then(|p| std::fs::canonicalize(p).ok()) else {
        return Arc::default();
    };
    let mut open = OPEN.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner());
    open.retain(|_, deadlines| deadlines.strong_count() > 0);
    if let Some(deadlines) = open.get(&path).and_then(Weak::upgrade) {
        return deadlines;
    }
    let deadlines = Arc::default();
    open.insert(path, Arc::downgrade(&deadlines));
    deadlines
}

fn now_ms() -> i64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    as_millis(elapsed)
}

fn as_millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

fn undo_deadline(deadlines: &mut HashMap<OutboxId, i64>, id: OutboxId, parked_retry: i64) -> i64 {
    let grace = -(parked_retry + 1);
    // A restart before the deadline was recorded gives the message a fresh
    // grace period. A persisted deadline stays fixed across restarts.
    *deadlines.entry(id).or_insert_with(|| now_ms().saturating_add(grace))
}

fn project_undo(item: &mut OutboxItem, deadlines: &mut HashMap<OutboxId, i64>) {
    if item.send_at == UNDO_UNTIMED && item.next_try_at < 0 {
        item.send_at = undo_deadline(deadlines, item.id, item.next_try_at);
        item.draft.send_at = Some(item.send_at);
        item.next_try_at = 0;
    }
}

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
    if let (Some(written_in), Some(source)) = (draft.local_draft, source) {
        crate::sent_leftovers::remember_sent_draft(conn, written_in, source)?;
    }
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
        let started = Instant::now();
        let undo = draft.send_at.filter(|_| draft.undo_delay).map(|deadline| {
            let grace = deadline.saturating_sub(now_ms()).max(0);
            (deadline, grace)
        });
        let id = self.durable(|conn| {
            let tx = crate::durable_write_tx(conn)?;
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
        if let Some((deadline, grace)) = undo
            && let Err(error) = self.start_undo_delay(id, deadline, grace, started)
        {
            // The message is already durable. Keep it stopped for manual retry
            // instead of asking the editor to submit a second copy.
            tracing::error!(outbox = id.0, %error, "could not start undo delay");
        }
        debug!(outbox = id.0, "message put in the outbox");
        Ok(id)
    }

    fn start_undo_delay(&self, id: OutboxId, deadline: i64, grace: i64, started: Instant) -> Result<()> {
        self.durable(|conn| {
            let tx = crate::durable_write_tx(conn)?;
            let changed = tx.execute(
                "UPDATE outbox SET state = 'waiting', last_error = NULL, send_at = ?2, next_try_at = ?3
                 WHERE id = ?1 AND state = 'stopped' AND last_error = ?4",
                params![id.0, UNDO_UNTIMED, -grace - 1, UNDO_PENDING],
            )?;
            let mut deadlines = self.undo_deadlines.lock().unwrap_or_else(|e| e.into_inner());
            tx.commit()?;
            if changed != 0 {
                let until = deadline.saturating_add(as_millis(started.elapsed())).max(0);
                deadlines.insert(id, until);
            }
            Ok(())
        })
    }

    /// The send worker records deadlines after the admission reply. Even a slow
    /// write here cannot hold up showing Undo, and the parked row cannot be claimed.
    pub fn outbox_persist_undo_delays(&self) -> Result<()> {
        let deadlines = self.undo_deadlines.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if deadlines.is_empty() {
            return Ok(());
        }
        self.durable(|conn| {
            let tx = crate::durable_write_tx(conn)?;
            {
                let mut set = tx.prepare(
                    "UPDATE outbox SET send_at = ?2, next_try_at = 0, draft = json_set(draft, '$.send_at', ?2)
                     WHERE id = ?1 AND state = 'waiting' AND send_at = ?3 AND next_try_at < 0",
                )?;
                for (id, until) in &deadlines {
                    set.execute(params![id.0, until, UNDO_UNTIMED])?;
                }
            }
            tx.commit()?;
            Ok(())
        })?;
        let mut current = self.undo_deadlines.lock().unwrap_or_else(|e| e.into_inner());
        current.retain(|id, _| !deadlines.contains_key(id));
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
        let mut deadlines = self.undo_deadlines.lock().unwrap_or_else(|e| e.into_inner());
        let mut items = Vec::new();
        let mut bad = Vec::new();
        {
            let mut stmt = conn.prepare(&format!(
                "SELECT {COLUMNS} FROM outbox
                 WHERE ?1 IS NULL OR (state = 'waiting'
                   AND ((send_at = ?2 AND next_try_at < 0) OR max(next_try_at, send_at) <= ?1)) ORDER BY id"
            ))?;
            let mut rows = stmt.query(params![due, UNDO_UNTIMED])?;
            while let Some(row) = rows.next()? {
                match read_row(row).map_err(StoreError::from).and_then(to_item) {
                    Ok(mut item) => {
                        project_undo(&mut item, &mut deadlines);
                        if due.is_none_or(|now| item.send_at.max(item.next_try_at) <= now) {
                            items.push(item);
                        }
                    }
                    Err(_) => bad.push(row.get::<_, i64>(0)?),
                }
            }
        }
        drop(deadlines);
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
        let conn = self.conn();
        let mut deadlines = self.undo_deadlines.lock().unwrap_or_else(|e| e.into_inner());
        let row =
            conn.query_row(&format!("SELECT {COLUMNS} FROM outbox WHERE id = ?1"), [id.0], read_row).optional()?;
        let mut item = row.map(to_item).transpose()?;
        if let Some(item) = &mut item {
            project_undo(item, &mut deadlines);
        }
        Ok(item)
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
        let conn = self.conn();
        let mut deadlines = self.undo_deadlines.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT NULL, min(max(next_try_at, send_at)) FROM outbox
             WHERE state = 'waiting' AND NOT (send_at = ?1 AND next_try_at < 0)
             UNION ALL
             SELECT id, next_try_at FROM outbox WHERE state = 'waiting' AND send_at = ?1 AND next_try_at < 0",
        )?;
        let mut rows = stmt.query([UNDO_UNTIMED])?;
        let mut next: Option<i64> = None;
        while let Some(row) = rows.next()? {
            let Some(at) = row.get(1)? else { continue };
            let at = match row.get::<_, Option<i64>>(0)? {
                Some(id) => undo_deadline(&mut deadlines, OutboxId(id), at),
                None => at,
            };
            next = Some(next.map_or(at, |earliest| earliest.min(at)));
        }
        Ok(next)
    }

    /// Mark a waiting message as being sent. False when it is gone or not
    /// waiting any more (deleted, or taken back to change it): do not send it.
    pub fn outbox_claim(&self, id: OutboxId) -> Result<bool> {
        let changed = self.durable(|conn| {
            Ok(conn.execute(
                "UPDATE outbox SET state = 'sending', attempts = attempts + 1
                 WHERE id = ?1 AND state = 'waiting' AND NOT (send_at = ?2 AND next_try_at < 0)",
                params![id.0, UNDO_UNTIMED],
            )?)
        })?;
        Ok(changed == 1)
    }

    /// The mail server has the message: it leaves the outbox.
    pub fn outbox_sent(&self, id: OutboxId) -> Result<()> {
        self.outbox_sent_keeping(id, None).map(|_| ())
    }

    /// [`Self::outbox_sent`], keeping `copy` to be put in Sent, in the same step: there is
    /// no moment at which the mail is gone from here and not yet written down for Sent.
    /// Gives the id of the waiting copy (see [`Self::sent_copy`]).
    pub fn outbox_sent_keeping(&self, id: OutboxId, copy: Option<&[u8]>) -> Result<Option<i64>> {
        let kept = self.durable(|conn| {
            let tx = crate::durable_write_tx(conn)?;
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
            let mut kept = None;
            if let Some(raw) = copy {
                let added = tx.execute(
                    "INSERT INTO sent_copies (account_id, raw) SELECT account_id, ?2 FROM outbox WHERE id = ?1",
                    params![id.0, raw],
                )?;
                kept = (added == 1).then(|| tx.last_insert_rowid());
            }
            tx.execute("DELETE FROM outbox WHERE id = ?1", [id.0])?;
            tx.commit()?;
            Ok(kept)
        })?;
        debug!(outbox = id.0, "message left the outbox");
        Ok(kept)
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
            let tx = crate::durable_write_tx(conn)?;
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
            let tx = crate::durable_write_tx(conn)?;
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
                "UPDATE outbox SET state = 'waiting', next_try_at =
                    CASE WHEN send_at = ?2 AND next_try_at < 0 THEN next_try_at ELSE 0 END
                 WHERE account_id = ?1 AND state IN {states}"
            ),
            params![account.0, UNDO_UNTIMED],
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
