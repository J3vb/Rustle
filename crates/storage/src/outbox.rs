//! Messages on their way out. A message is put here when Send is pressed and
//! taken out when the mail server has it, so nothing is lost when the
//! connection is down or the program is closed.

use rusqlite::{OptionalExtension, params};
use rustle_domain::{AccountId, DraftContent, OutboxId, OutboxItem, OutboxState, OutgoingDraft};
use tracing::debug;

use crate::{Result, Store, StoreError};

const COLUMNS: &str = "id, account_id, draft, source, state, attempts, last_error, next_try_at, created_at, send_at";

/// What a message that was being sent when the program stopped is told.
pub const INTERRUPTED: &str =
    "Rustle was closed while this was being sent. It may have gone out: look in Sent before you send it again.";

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

impl Store {
    /// Put a message in the outbox, to be sent right away or at `draft.send_at`.
    pub fn outbox_add(
        &self,
        account: AccountId,
        draft: &OutgoingDraft,
        source: Option<&DraftContent>,
    ) -> Result<OutboxId> {
        let json = |e: serde_json::Error| StoreError::Corrupt { column: "outbox.draft", value: e.to_string() };
        let send_at = draft.send_at.unwrap_or(0).max(0);
        let draft = serde_json::to_string(draft).map_err(json)?;
        let source = source.map(serde_json::to_string).transpose().map_err(json)?;
        let id = self.durable(|conn| {
            conn.execute(
                "INSERT INTO outbox (account_id, draft, source, send_at) VALUES (?1, ?2, ?3, ?4)",
                params![account.0, draft, source, send_at],
            )?;
            Ok(OutboxId(conn.last_insert_rowid()))
        })?;
        debug!(outbox = id.0, "message put in the outbox");
        Ok(id)
    }

    /// Everything in the outbox, oldest first.
    pub fn outbox_list(&self) -> Result<Vec<OutboxItem>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM outbox ORDER BY id"))?;
        let rows = stmt.query_map([], read_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter().map(to_item).collect()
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
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM outbox WHERE state = 'waiting' AND max(next_try_at, send_at) <= ?1 ORDER BY id"
        ))?;
        let rows = stmt.query_map([now], read_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter().map(to_item).collect()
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
            conn.execute("DELETE FROM outbox WHERE id = ?1", [id.0])?;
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
        let row = self.durable(|conn| {
            Ok(conn
                .query_row(
                    &format!("DELETE FROM outbox WHERE id = ?1 AND state <> 'sending' RETURNING {COLUMNS}"),
                    [id.0],
                    read_row,
                )
                .optional()?)
        })?;
        row.map(to_item).transpose()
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
