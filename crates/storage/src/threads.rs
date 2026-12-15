//! Conversations: mail that answers each other gets the same `thread` number.
//!
//! `thread_ids` remembers, per account, which Message-ID belongs to which
//! conversation: a mail's own id and the ids it answers (References, In-Reply-To).
//! A new mail joins the conversation one of its ids already belongs to, when the
//! subject without "Re:"/"Fwd:" is the same; otherwise it starts its own.

use rusqlite::{OptionalExtension, Transaction, params};
use rustle_domain::{AccountId, FolderId, MessageId, MessageSummary, subject_key};

use crate::{Result, SUMMARY_COLUMNS, Store, StoreError, summary_row, write_tx};

/// Put message `row` in the conversation its ids point to, joining conversations
/// that turn out to be one. Returns the conversation number.
pub(crate) fn join_thread(
    tx: &Transaction<'_>,
    account: i64,
    row: i64,
    subject: &str,
    own: Option<&str>,
    references: &[String],
) -> rusqlite::Result<i64> {
    let current: i64 = tx.query_row("SELECT thread FROM messages WHERE id = ?1", [row], |r| r.get(0))?;
    let current = if current == 0 { row } else { current };
    let ids: Vec<&str> =
        own.into_iter().chain(references.iter().map(String::as_str)).filter(|id| !id.trim().is_empty()).collect();
    let key = subject_key(subject);

    let mut same = vec![current];
    {
        let mut find = tx.prepare_cached("SELECT thread FROM thread_ids WHERE account_id = ?1 AND msg_id = ?2")?;
        let mut subject_of =
            tx.prepare_cached("SELECT subject FROM messages WHERE thread = ?1 AND id <> ?2 ORDER BY id LIMIT 1")?;
        for id in &ids {
            let Some(thread) = find.query_row(params![account, id], |r| r.get::<_, i64>(0)).optional()? else {
                continue;
            };
            if same.contains(&thread) {
                continue;
            }
            // A conversation whose mail is all gone has no subject left to compare.
            let other: Option<String> = subject_of.query_row(params![thread, row], |r| r.get(0)).optional()?;
            if other.is_none_or(|s| subject_key(&s) == key) {
                same.push(thread);
            }
        }
    }
    let thread = same.iter().copied().min().unwrap_or(row);
    for other in same.into_iter().filter(|t| *t != thread) {
        tx.prepare_cached("UPDATE messages SET thread = ?1 WHERE thread = ?2")?.execute(params![thread, other])?;
        tx.prepare_cached("UPDATE thread_ids SET thread = ?1 WHERE thread = ?2")?.execute(params![thread, other])?;
    }
    tx.prepare_cached("UPDATE messages SET thread = ?1 WHERE id = ?2 AND thread <> ?1")?
        .execute(params![thread, row])?;
    // The mail's own id always points to where the mail is now. An id it only
    // names keeps the conversation it already had.
    if let Some(own) = own.filter(|id| !id.trim().is_empty()) {
        tx.prepare_cached(
            "INSERT INTO thread_ids (account_id, msg_id, thread) VALUES (?1, ?2, ?3)
             ON CONFLICT (account_id, msg_id) DO UPDATE SET thread = excluded.thread",
        )?
        .execute(params![account, own, thread])?;
    }
    let mut remember = tx.prepare_cached(
        "INSERT INTO thread_ids (account_id, msg_id, thread) VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
    )?;
    for id in ids {
        remember.execute(params![account, id, thread])?;
    }
    Ok(thread)
}

impl Store {
    /// Whether the mail stored in this folder before conversations existed was linked up.
    pub fn threads_checked(&self, folder: FolderId) -> Result<bool> {
        let checked: Option<bool> = self
            .conn()
            .query_row("SELECT threads_checked FROM folders WHERE id = ?1", [folder.0], |r| r.get(0))
            .optional()?;
        checked.ok_or_else(|| StoreError::NotFound(folder.to_string()))
    }

    /// Link mail already in the folder into conversations, from headers fetched
    /// again: (UID, own Message-ID, the ids it answers). Remembers that the folder
    /// is done. Returns how many messages ended up in a conversation with others.
    pub fn set_thread_links(&self, folder: FolderId, links: &[(u32, Option<String>, Vec<String>)]) -> Result<usize> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        let mut joined = 0;
        {
            let account: i64 = tx
                .query_row("SELECT account_id FROM folders WHERE id = ?1", [folder.0], |r| r.get(0))
                .optional()?
                .ok_or_else(|| StoreError::NotFound(folder.to_string()))?;
            let mut find = tx.prepare("SELECT id, subject FROM messages WHERE folder_id = ?1 AND uid = ?2")?;
            for (uid, own, references) in links {
                let Some((row, subject)) = find
                    .query_row(params![folder.0, *uid as i64], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                    .optional()?
                else {
                    continue;
                };
                let thread = join_thread(&tx, account, row, &subject, own.as_deref(), references)?;
                joined += usize::from(thread != row);
            }
        }
        tx.execute("UPDATE folders SET threads_checked = 1 WHERE id = ?1", [folder.0])?;
        tx.commit()?;
        Ok(joined)
    }

    /// The conversation number of a message.
    pub fn thread_of(&self, id: MessageId) -> Result<i64> {
        self.conn()
            .query_row("SELECT thread FROM messages WHERE id = ?1", [id.0], |r| r.get(0))
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("message {}", id.0)))
    }

    /// The account's own sent mail in these conversations, newest first, so a
    /// conversation in another folder can show the answers that were sent.
    pub fn sent_in_threads(&self, account: AccountId, threads: &[i64]) -> Result<Vec<MessageSummary>> {
        let mut threads: Vec<i64> = threads.iter().copied().filter(|t| *t != 0).collect();
        threads.sort_unstable();
        threads.dedup();
        if threads.is_empty() {
            return Ok(Vec::new());
        }
        let mut found = Vec::new();
        let conn = self.conn();
        // A few hundred at a time stays far under SQLite's limit on `?` places.
        for part in threads.chunks(500) {
            let places = vec!["?"; part.len()].join(", ");
            let mut stmt = conn.prepare(&format!(
                "SELECT {SUMMARY_COLUMNS} FROM messages
                 WHERE folder_id IN (SELECT id FROM folders WHERE account_id = ? AND role = 'sent')
                   AND thread IN ({places})"
            ))?;
            let params = std::iter::once(account.0).chain(part.iter().copied());
            let rows = stmt.query_map(rusqlite::params_from_iter(params), summary_row)?;
            found.extend(rows.collect::<std::result::Result<Vec<_>, _>>()?);
        }
        found.sort_by_key(|m| std::cmp::Reverse((m.date, m.uid)));
        Ok(found)
    }
}
