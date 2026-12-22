//! What can be left to do after Send: the copy in Sent, and the draft the mail was written in.
//! Both are written down with the mail, so closing or locking cannot lose them.

use rusqlite::{Connection, OptionalExtension, params};
use rustle_domain::{AccountId, DraftContent, DraftId};
use tracing::info;

use crate::{Result, Store, StoreError};

/// A sent mail whose copy is not in the Sent folder yet.
pub struct SentCopy {
    pub id: i64,
    pub account: AccountId,
    /// The message as it went out, with its Bcc line.
    pub raw: Vec<u8>,
    /// Times the server said no to it.
    pub refused: u32,
    /// Unix time in seconds.
    pub created_at: i64,
}

/// The message written in `draft` is in the outbox as `sent`.
pub(crate) fn remember_sent_draft(conn: &Connection, draft: DraftId, sent: &DraftContent) -> Result<()> {
    let data = serde_json::to_string(sent)
        .map_err(|e| StoreError::Corrupt { column: "sent_drafts.data", value: e.to_string() })?;
    conn.execute(
        "INSERT OR REPLACE INTO sent_drafts (draft_id, data) SELECT id, ?2 FROM drafts WHERE id = ?1",
        params![draft.0, data],
    )?;
    Ok(())
}

/// The words of a draft. Its server copy marks can change without the user touching it.
fn written(data: &str) -> Option<DraftContent> {
    let mut content: DraftContent = serde_json::from_str(data).ok()?;
    content.server_token = None;
    content.server_account = None;
    Some(content)
}

impl Store {
    /// At start: remove the drafts whose message went into the outbox, when the program
    /// closed before the window could. A draft changed since then is kept.
    pub fn drop_sent_drafts(&self) -> Result<usize> {
        let dropped = self.durable(|conn| {
            let tx = crate::durable_write_tx(conn)?;
            let rows: Vec<(i64, String, String)> = tx
                .prepare("SELECT d.id, d.data, s.data FROM sent_drafts s JOIN drafts d ON d.id = s.draft_id")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let mut dropped = 0;
            for (id, now, sent) in rows {
                if written(&now).is_some_and(|now| Some(now) == written(&sent)) {
                    dropped += tx.execute("DELETE FROM drafts WHERE id = ?1", [id])?;
                }
            }
            tx.execute("DELETE FROM sent_drafts", [])?;
            tx.commit()?;
            Ok(dropped)
        })?;
        if dropped != 0 {
            info!(drafts = dropped, "removed drafts of mail that was already sent");
        }
        Ok(dropped)
    }

    /// The copies whose turn it is at `now` (Unix milliseconds), oldest first.
    pub fn sent_copies_due(&self, now: i64) -> Result<Vec<i64>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT id FROM sent_copies WHERE next_try_at <= ?1 ORDER BY id")?;
        let ids = stmt.query_map([now], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(ids)
    }

    pub fn sent_copy_next_due(&self) -> Result<Option<i64>> {
        Ok(self.conn().query_row("SELECT min(next_try_at) FROM sent_copies", [], |r| r.get(0))?)
    }

    pub fn sent_copy(&self, id: i64) -> Result<Option<SentCopy>> {
        Ok(self
            .conn()
            .query_row("SELECT account_id, raw, refused, created_at FROM sent_copies WHERE id = ?1", [id], |r| {
                Ok(SentCopy {
                    id,
                    account: AccountId(r.get(0)?),
                    raw: r.get(1)?,
                    refused: r.get(2)?,
                    created_at: r.get(3)?,
                })
            })
            .optional()?)
    }

    /// The copy is in Sent, or will never get there.
    pub fn sent_copy_done(&self, id: i64) -> Result<()> {
        self.conn().execute("DELETE FROM sent_copies WHERE id = ?1", [id])?;
        Ok(())
    }

    /// A try did not work. `refused`: the server answered and said no.
    pub fn sent_copy_failed(&self, id: i64, refused: bool, next_try_at: i64) -> Result<()> {
        self.conn().execute(
            "UPDATE sent_copies SET refused = refused + ?2, next_try_at = ?3 WHERE id = ?1",
            params![id, refused, next_try_at],
        )?;
        Ok(())
    }

    /// The account's server answered: its waiting copies are due now. One that was refused
    /// a few times keeps its own pace, so a full mailbox does not get it with every sync.
    pub fn sent_copies_hurry(&self, account: AccountId) -> Result<usize> {
        let sql = "UPDATE sent_copies SET next_try_at = 0 WHERE account_id = ?1 AND refused < 3";
        Ok(self.conn().execute(sql, [account.0])?)
    }
}
