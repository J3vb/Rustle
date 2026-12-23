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
    let current = if current == 0 {
        // Never reuse a deleted message's id when older `thread_ids` or other messages already use it.
        let max_thread: i64 = tx.query_row(
            "SELECT max(coalesce((SELECT MAX(thread) FROM thread_ids), 0), coalesce((SELECT MAX(thread) FROM messages), 0))",
            [],
            |r| r.get(0),
        )?;
        row.max(max_thread + 1)
    } else {
        current
    };
    let ids: Vec<&str> =
        own.into_iter().chain(references.iter().map(String::as_str)).filter(|id| !id.trim().is_empty()).collect();
    let key = subject_key(subject);

    let mut same = vec![current];
    {
        let mut find = tx.prepare_cached("SELECT thread FROM thread_ids WHERE account_id = ?1 AND msg_id = ?2")?;
        let mut subject_of = tx.prepare_cached(
            "SELECT m.subject FROM messages m JOIN folders f ON f.id = m.folder_id
             WHERE f.account_id = ?1 AND m.thread = ?2 AND m.id <> ?3 ORDER BY m.id LIMIT 1",
        )?;
        for id in &ids {
            let Some(thread) = find.query_row(params![account, id], |r| r.get::<_, i64>(0)).optional()? else {
                continue;
            };
            if same.contains(&thread) {
                continue;
            }
            // A conversation whose mail is all gone has no subject left to compare.
            let other: Option<String> = subject_of.query_row(params![account, thread, row], |r| r.get(0)).optional()?;
            if other.is_none_or(|s| subject_key(&s) == key) {
                same.push(thread);
            }
        }
    }
    let thread = same.iter().copied().min().unwrap_or(current);
    for other in same.into_iter().filter(|t| *t != thread) {
        tx.prepare_cached(
            "UPDATE messages SET thread = ?1
             WHERE thread = ?2 AND folder_id IN (SELECT id FROM folders WHERE account_id = ?3)",
        )?
        .execute(params![thread, other, account])?;
        tx.prepare_cached("UPDATE thread_ids SET thread = ?1 WHERE account_id = ?3 AND thread = ?2")?
            .execute(params![thread, other, account])?;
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
        self.thread_mail(SENT_SCOPE, account.0, threads)
    }

    /// Include older mail folded into conversations that cross a page boundary.
    pub fn folder_in_threads(&self, folder: FolderId, threads: &[i64]) -> Result<Vec<MessageSummary>> {
        self.thread_mail(FOLDER_SCOPE, folder.0, threads)
    }

    fn thread_mail(&self, scope: &str, id: i64, threads: &[i64]) -> Result<Vec<MessageSummary>> {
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
            let mut stmt = conn.prepare(&thread_mail_sql(scope, &places))?;
            let params = std::iter::once(id).chain(part.iter().copied());
            let rows = stmt.query_map(rusqlite::params_from_iter(params), summary_row)?;
            found.extend(rows.collect::<std::result::Result<Vec<_>, _>>()?);
        }
        found.sort_by_key(|m| std::cmp::Reverse((m.date, m.uid)));
        Ok(found)
    }
}

fn thread_mail_sql(scope: &str, places: &str) -> String {
    format!(
        "SELECT {SUMMARY_COLUMNS} FROM messages
         WHERE {scope} AND id NOT IN (SELECT message_id FROM snoozed)
           AND id NOT IN (SELECT message_id FROM hidden_messages)
           AND thread IN ({places})"
    )
}

/// `+` keeps SQLite off the folder indexes: walking a whole folder for every batch
/// of conversations made a big folder freeze the window.
const SENT_SCOPE: &str = "+folder_id IN (SELECT id FROM folders WHERE account_id = ? AND role = 'sent')";
const FOLDER_SCOPE: &str = "+folder_id = ?";

#[cfg(test)]
mod tests {
    use rustle_domain::{Flags, FolderRole, MessageHeaders};

    use crate::Store;
    use crate::tests::sample_config;

    fn hdr(uid: u32, subject: &str, msg_id: &str, refs: &[&str]) -> MessageHeaders {
        MessageHeaders {
            uid,
            subject: subject.into(),
            from: None,
            to: Vec::new(),
            cc: Vec::new(),
            date: uid as i64 * 100,
            flags: Flags::default(),
            size: 100,
            message_id_header: Some(msg_id.into()),
            has_attachments: false,
            references: refs.iter().map(|s| (*s).into()).collect(),
        }
    }

    #[test]
    fn conversation_mail_is_found_by_conversation_not_by_walking_the_folder() {
        let store = Store::open_in_memory().unwrap();
        let conn = store.conn();
        for scope in [super::FOLDER_SCOPE, super::SENT_SCOPE] {
            let sql = format!("EXPLAIN QUERY PLAN {}", super::thread_mail_sql(scope, "?, ?"));
            let mut stmt = conn.prepare(&sql).unwrap();
            let steps: Vec<String> =
                stmt.query_map([1, 2, 3], |r| r.get::<_, String>(3)).unwrap().collect::<Result<_, _>>().unwrap();
            assert!(steps.iter().any(|s| s.contains("messages_thread")), "{scope}: {steps:?}");
        }
    }

    #[test]
    fn deleting_latest_message_never_collides_with_old_thread_or_other_account() {
        let store = Store::open_in_memory().unwrap();
        let a = store.insert_account(&sample_config("a@example.com")).unwrap();
        let b = store.insert_account(&sample_config("b@example.com")).unwrap();
        let inbox_a = store.upsert_folder(a, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let inbox_b = store.upsert_folder(b, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();

        // Account A creates thread 1 (row id = 1), then deletes it (thread_ids still remembers thread=1).
        store.upsert_messages(inbox_a, &[hdr(1, "Invoice", "<m1@a>", &[])]).unwrap();
        let m1 = store.list_messages(inbox_a, 10, 0).unwrap()[0].id;
        let t1 = store.thread_of(m1).unwrap();
        store.delete_uids(inbox_a, &[1]).unwrap();

        // Account B inserts a brand-new message that reuses SQLite rowid 1: it must NOT get thread t1.
        store.upsert_messages(inbox_b, &[hdr(1, "Holiday", "<m1@b>", &[])]).unwrap();
        let mb = store.list_messages(inbox_b, 10, 0).unwrap()[0].id;
        let tb = store.thread_of(mb).unwrap();
        assert_ne!(tb, t1, "new message must allocate above MAX(thread_ids.thread)");

        // Even if Account A now receives a reply referencing <m1@a> and merging threads, Account B stays untouched.
        store.upsert_messages(inbox_a, &[hdr(2, "Re: Invoice", "<m2@a>", &["<m1@a>"])]).unwrap();
        let ma2 = store.list_messages(inbox_a, 10, 0).unwrap()[0].id;
        assert_eq!(store.thread_of(ma2).unwrap(), t1);
        assert_eq!(store.thread_of(mb).unwrap(), tb, "Account B's thread must not be touched by Account A");
    }
}
