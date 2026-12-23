//! The read and flagged state of mail as a sync finds it on the server, and how
//! a change made here shortly before wins over it.

use rusqlite::params;
use rustle_domain::{AccountId, Flags, FolderId, MessageId, ServerConfig};

use crate::{Result, Store, write_tx};

/// How long (seconds) a flag changed here wins over what a sync read from the
/// server: long enough for the change to reach the server, short enough that a
/// change made in another mail app still arrives with the next sync.
pub const LOCAL_FLAGS_WIN: i64 = 60;

// While offline a snooze can already have returned unread locally. Keep
// its read bit until STORE succeeds, while syncing all the other bits.
const SYNC_FLAGS: &str = "UPDATE messages SET flags = CASE
    WHEN id IN (SELECT message_id FROM pending_wakes) THEN (?3 & ~1) | (flags & 1)
    ELSE ?3 END WHERE folder_id = ?1 AND uid = ?2 AND flags != ?3 AND flags_changed_at <= ?4
    AND ((flags & ~1) != (?3 & ~1) OR id NOT IN (SELECT message_id FROM pending_wakes))";

impl Store {
    /// Check the mailbox and the connection's endpoint together. A server change
    /// removes the old folder id even when the new server uses identical UIDs.
    pub fn flag_folder_matches(
        &self,
        server: &ServerConfig,
        account: AccountId,
        folder: FolderId,
        path: &str,
        validity: Option<u32>,
    ) -> Result<bool> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM folders f JOIN accounts a ON a.id = f.account_id
             WHERE f.id = ?1 AND a.id = ?2 AND f.path = ?3 AND f.selectable = 1
               AND f.uid_validity = ?4 AND f.uid_validity > 0
               AND a.imap_host = ?5 COLLATE NOCASE AND a.imap_port = ?6 AND a.imap_security = ?7
               AND NOT EXISTS (SELECT 1 FROM pending_folder_renames WHERE folder_id = f.id))",
        )?;
        let security = server.security.as_str();
        let args = params![folder.0, account.0, path, validity, server.host, server.port, security];
        Ok(stmt.query_row(args, |r| r.get(0))?)
    }

    /// Upper bound for the mail deliberately left on the server by the first
    /// sync. Never include a delivery made after the last known UID.
    pub fn older_uid_limit(&self, folder: FolderId) -> Result<Option<u32>> {
        Ok(self.conn().query_row(
            "SELECT CASE WHEN older_on_server > 0
                THEN coalesce((SELECT min(uid) - 1 FROM messages WHERE folder_id = ?1), highest_seen_uid)
             END FROM folders WHERE id = ?1",
            [folder.0],
            |r| r.get(0),
        )?)
    }

    /// Make "read" and "flagged" of the folder's mail match the server's lists of
    /// unread and flagged UIDs. Other flags stay. Returns how many messages changed.
    /// `keep_after`: see [`Store::update_flags`].
    pub fn apply_unseen_and_flagged(
        &self,
        folder: FolderId,
        unseen: &[u32],
        flagged: &[u32],
        keep_after: i64,
    ) -> Result<usize> {
        let unseen: std::collections::HashSet<u32> = unseen.iter().copied().collect();
        let flagged: std::collections::HashSet<u32> = flagged.iter().copied().collect();
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        let mut changed = 0;
        {
            let rows: Vec<(u32, i64)> = {
                let mut stmt =
                    tx.prepare("SELECT uid, flags FROM messages WHERE folder_id = ?1 AND flags_changed_at <= ?2")?;
                stmt.query_map(params![folder.0, keep_after], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()?
            };
            let mut upd = tx.prepare(SYNC_FLAGS)?;
            for (uid, bits) in rows {
                let old = Flags::from_bits(bits);
                let new = Flags { seen: !unseen.contains(&uid), flagged: flagged.contains(&uid), ..old };
                if new != old {
                    changed += upd.execute(params![folder.0, uid as i64, new.to_bits(), keep_after])?;
                }
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Update flags for existing messages. Unknown UIDs are ignored.
    /// Store the flags a sync read from the server. A message whose flags were changed
    /// here after `keep_after` (Unix seconds) keeps them: the change may not have
    /// reached the server yet when it answered. Returns how many messages changed.
    pub fn update_flags(&self, folder: FolderId, flags: &[(u32, Flags)], keep_after: i64) -> Result<usize> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        let mut changed = 0;
        {
            // Tags the server cannot keep are not in what it says.
            let kept = crate::kept_tags::in_folder(&tx, folder)?;
            let mut stmt = tx.prepare(SYNC_FLAGS)?;
            for (uid, f) in flags {
                let bits = f.to_bits() | kept.get(uid).copied().unwrap_or(0);
                changed += stmt.execute(params![folder.0, *uid as i64, bits, keep_after])?;
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Set flags on many messages by id in a single transaction.
    pub fn set_messages_flags(&self, updates: &[(MessageId, Flags)]) -> Result<()> {
        if updates.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        {
            let mut stmt =
                tx.prepare("UPDATE messages SET flags = ?2, flags_changed_at = unixepoch() WHERE id = ?1")?;
            for (id, flags) in updates {
                stmt.execute(params![id.0, flags.to_bits()])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Propagate only flags the server acknowledged, preserving independent
    /// changes already visible on the source message and on its label copies.
    pub fn apply_label_flags(&self, ids: &[MessageId], set: i64, clear: i64) -> Result<usize> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        let mut changed = 0;
        {
            // A shared Message-ID alone can identify different deliveries. Include
            // the same headers as Inbox returns before sharing flags or confirming a wake.
            // Mail cached before Cc was stored has no Cc on either side: share only when
            // the other headers pick one delivery per folder.
            const COPIES: &str = "id IN (
                SELECT copy.id FROM messages src
                  JOIN messages copy ON copy.message_id_header = src.message_id_header
                  JOIN folders cf ON cf.id = copy.folder_id
                  JOIN folders sf ON sf.id = src.folder_id
                 WHERE src.id = ?1 AND copy.id != src.id
                   AND cf.account_id = sf.account_id AND cf.id != sf.id
                   AND (copy.subject, copy.from_name, copy.from_email, copy.to_json, copy.date, copy.size) IS
                       (src.subject, src.from_name, src.from_email, src.to_json, src.date, src.size)
                   AND (copy.cc_json = src.cc_json OR (
                       copy.cc_json IS NULL AND src.cc_json IS NULL AND trim(src.message_id_header) != ''
                       AND NOT EXISTS (
                           SELECT 1 FROM messages d
                            WHERE d.folder_id IN (src.folder_id, copy.folder_id) AND d.id NOT IN (src.id, copy.id)
                              AND d.message_id_header = src.message_id_header
                              AND (d.subject, d.from_name, d.from_email, d.to_json, d.date, d.size) IS
                                  (src.subject, src.from_name, src.from_email, src.to_json, src.date, src.size)
                       ))))";
            let mut stmt = tx.prepare(&format!(
                "UPDATE messages SET flags = (flags & ~?3) | ?2, flags_changed_at = unixepoch()
                 WHERE {COPIES} AND flags != ((flags & ~?3) | ?2)"
            ))?;
            // A confirmed Seen change also settles a wake on another label,
            // even if that copy already shows the acknowledged read bit.
            let mut finish = tx.prepare(&format!(
                "DELETE FROM pending_wakes
                 WHERE message_id IN (SELECT id FROM messages WHERE {COPIES})"
            ))?;
            for id in ids {
                changed += stmt.execute(params![id.0, set, clear])?;
                if (set | clear) & 1 != 0 {
                    finish.execute([id.0])?;
                }
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Copy flags across Gmail label copies for many messages in one transaction.
    pub fn copy_flags_to_label_copies_many(&self, ids: &[MessageId]) -> Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        let mut changed = 0;
        {
            let mut stmt = tx.prepare(crate::COPY_FLAGS_SQL)?;
            for id in ids {
                changed += stmt.execute([id.0])?;
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Were flags of this folder's mail changed here after `after` (Unix seconds)?
    pub fn flags_changed_here_after(&self, folder: FolderId, after: i64) -> Result<bool> {
        Ok(self.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM messages WHERE folder_id = ?1 AND flags_changed_at > 0 AND flags_changed_at > ?2)",
            params![folder.0, after],
            |r| r.get(0),
        )?)
    }

    /// Atomically set `sync_mark` to `mark` only if the stored mark still matches
    /// `expected_mark` (when provided) and no message flags changed locally after `keep_after`
    /// (when provided); otherwise clears `sync_mark` to `NULL` so the next sync re-checks.
    pub fn set_sync_mark_if_unchanged(
        &self,
        folder: FolderId,
        mark: Option<&str>,
        expected_mark: Option<Option<&str>>,
        keep_after: Option<i64>,
    ) -> Result<bool> {
        use rusqlite::OptionalExtension;
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        let mark_matches = match expected_mark {
            None => true,
            Some(expected) => {
                let current: Option<String> = tx
                    .query_row("SELECT sync_mark FROM folders WHERE id = ?1", [folder.0], |r| r.get(0))
                    .optional()?
                    .flatten();
                current.as_deref() == expected
            }
        };
        let local_changed = match keep_after {
            None => false,
            Some(after) => tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM messages WHERE folder_id = ?1 AND flags_changed_at > 0 AND flags_changed_at > ?2)",
                params![folder.0, after],
                |r| r.get(0),
            )?,
        };
        let can_set = mark_matches && !local_changed;
        let written = if can_set { mark } else { None };
        tx.execute("UPDATE folders SET sync_mark = ?2 WHERE id = ?1", params![folder.0, written])?;
        tx.commit()?;
        Ok(can_set && mark.is_some())
    }

    /// Read flags and locations for many messages under a single connection lock and prepared statement.
    pub fn message_flags_and_locations(
        &self,
        ids: &[MessageId],
    ) -> Result<std::collections::HashMap<MessageId, (Flags, rustle_domain::MessageLocation)>> {
        use rusqlite::OptionalExtension;
        let mut out = std::collections::HashMap::with_capacity(ids.len());
        if ids.is_empty() {
            return Ok(out);
        }
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT m.flags, f.account_id, f.id, f.path, f.uid_validity, m.uid
             FROM messages m JOIN folders f ON f.id = m.folder_id
             WHERE m.id = ?1",
        )?;
        for &id in ids {
            if let Some(row) = stmt
                .query_row([id.0], |r| {
                    let flags = Flags::from_bits(r.get(0)?);
                    let loc = rustle_domain::MessageLocation {
                        account: rustle_domain::AccountId(r.get(1)?),
                        folder: FolderId(r.get(2)?),
                        folder_path: r.get(3)?,
                        uid_validity: r.get::<_, Option<i64>>(4)?.map(|v| v as u32),
                        uid: r.get::<_, i64>(5)? as u32,
                    };
                    Ok((flags, loc))
                })
                .optional()?
            {
                out.insert(id, row);
            }
        }
        Ok(out)
    }

    /// Read flags for many messages under a single connection lock and prepared statement.
    pub fn messages_flags(&self, ids: &[MessageId]) -> Result<std::collections::HashMap<MessageId, Flags>> {
        use rusqlite::OptionalExtension;
        let mut out = std::collections::HashMap::with_capacity(ids.len());
        if ids.is_empty() {
            return Ok(out);
        }
        let conn = self.conn();
        let mut stmt = conn.prepare_cached("SELECT flags FROM messages WHERE id = ?1")?;
        for &id in ids {
            if let Some(bits) = stmt.query_row([id.0], |r| r.get::<_, i64>(0)).optional()? {
                out.insert(id, Flags::from_bits(bits));
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use rustle_domain::{Address, FolderRole, MessageHeaders};

    use super::*;
    use crate::tests::sample_config;

    #[test]
    fn reading_a_different_cc_delivery_does_not_settle_an_offline_wake() {
        for legacy_copy in [None, Some("INBOX"), Some("All")] {
            let store = Store::open_in_memory().unwrap();
            let account = store.insert_account(&sample_config("me@example.org")).unwrap();
            let inbox = store.upsert_folder(account, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
            let all = store.upsert_folder(account, "All", Some("/"), Some(FolderRole::All)).unwrap();
            let recipient = |email: &str| Address { name: None, email: email.into() };
            let first = MessageHeaders {
                uid: 1,
                subject: "Notice".into(),
                from: Some(recipient("sender@example.org")),
                to: vec![recipient("shared@example.org")],
                cc: vec![recipient("first@example.org")],
                date: 100,
                flags: Flags { seen: true, ..Default::default() },
                size: 1024,
                message_id_header: Some("<collision@example.org>".into()),
                has_attachments: false,
                references: Vec::new(),
            };
            let other = MessageHeaders { cc: vec![recipient("other@example.org")], ..first.clone() };
            let inbox_id = store.upsert_messages(inbox, &[first]).unwrap()[0].1;
            let all_id = store.upsert_messages(all, &[other]).unwrap()[0].1;
            if let Some(path) = legacy_copy {
                let legacy_id = if path == "INBOX" { inbox_id } else { all_id };
                // A cached header from before Cc was stored.
                store.conn().execute("UPDATE messages SET cc_json = NULL WHERE id = ?1", [legacy_id.0]).unwrap();
            }
            store.snooze(&[inbox_id], 500).unwrap();
            assert_eq!(store.take_due_snoozes(500).unwrap(), [inbox_id]);
            assert!(store.has_pending_wake(inbox_id).unwrap());
            assert!(!store.message_flags(inbox_id).unwrap().seen);

            store.apply_label_flags(&[all_id], 1, 0).unwrap();

            assert_eq!(
                (store.pending_wakes(account).unwrap(), store.message_flags(inbox_id).unwrap().seen),
                (vec![inbox_id], false),
                "legacy cache in {legacy_copy:?}",
            );
        }
    }

    #[test]
    fn reading_legacy_label_copies_supersedes_an_offline_wake() {
        for bulk in [false, true] {
            let store = Store::open_in_memory().unwrap();
            let account = store.insert_account(&sample_config("me@example.org")).unwrap();
            let inbox = store.upsert_folder(account, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
            let all = store.upsert_folder(account, "All", Some("/"), Some(FolderRole::All)).unwrap();
            let header = MessageHeaders {
                uid: 1,
                subject: "Old delivery".into(),
                from: Some(Address { name: None, email: "sender@example.org".into() }),
                to: Vec::new(),
                cc: Vec::new(),
                date: 100,
                flags: Flags::default(),
                size: 1024,
                message_id_header: Some("<old@example.org>".into()),
                has_attachments: false,
                references: Vec::new(),
            };
            let inbox_id = store.upsert_messages(inbox, std::slice::from_ref(&header)).unwrap()[0].1;
            let all_id = store.upsert_messages(all, std::slice::from_ref(&header)).unwrap()[0].1;
            // The state left by migration 62 for headers already cached before Cc was stored.
            store.conn().execute("UPDATE messages SET cc_json = NULL", []).unwrap();
            let duplicate = MessageHeaders { uid: 2, ..header.clone() };
            let second = MessageHeaders { uid: 2, message_id_header: Some("<second@example.org>".into()), ..header };
            let second_id = store.upsert_messages(all, &[second]).unwrap()[0].1;
            store.snooze(&[inbox_id], 500).unwrap();
            assert_eq!(store.take_due_snoozes(500).unwrap(), [inbox_id]);
            assert!(store.has_pending_wake(inbox_id).unwrap());

            let ids = if bulk { vec![all_id, second_id] } else { vec![all_id] };
            store.apply_label_flags(&ids, 2, 0).unwrap();
            assert!(store.has_pending_wake(inbox_id).unwrap(), "starring does not supersede a wake");
            store.apply_label_flags(&ids, 1, 0).unwrap();

            assert!(store.message_flags(inbox_id).unwrap().seen);
            assert!(store.pending_wakes(account).unwrap().is_empty());

            store.upsert_messages(inbox, &[duplicate]).unwrap();
            store.snooze(&[inbox_id], 600).unwrap();
            assert_eq!(store.take_due_snoozes(600).unwrap(), [inbox_id]);
            store.apply_label_flags(&ids, 1, 0).unwrap();
            assert!(store.has_pending_wake(inbox_id).unwrap(), "two matching Inbox deliveries are ambiguous");
            assert!(!store.message_flags(inbox_id).unwrap().seen);
        }
    }

    #[test]
    fn marking_old_mail_updates_its_label_copy_at_once() {
        let store = Store::open_in_memory().unwrap();
        let account = store.insert_account(&sample_config("me@example.org")).unwrap();
        let inbox = store.upsert_folder(account, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let all = store.upsert_folder(account, "All", Some("/"), Some(FolderRole::All)).unwrap();
        let header = MessageHeaders {
            uid: 1,
            subject: "Old delivery".into(),
            from: Some(Address { name: None, email: "sender@example.org".into() }),
            to: Vec::new(),
            cc: Vec::new(),
            date: 100,
            flags: Flags::default(),
            size: 1024,
            message_id_header: Some("<old@example.org>".into()),
            has_attachments: false,
            references: Vec::new(),
        };
        let inbox_id = store.upsert_messages(inbox, std::slice::from_ref(&header)).unwrap()[0].1;
        let all_id = store.upsert_messages(all, std::slice::from_ref(&header)).unwrap()[0].1;
        store.conn().execute("UPDATE messages SET cc_json = NULL", []).unwrap();

        // Read and starred, with no snooze or wake waiting.
        assert_eq!(store.apply_label_flags(&[all_id], 3, 0).unwrap(), 1);
        assert!(store.message_flags(inbox_id).unwrap().seen);
        assert!(store.message_flags(inbox_id).unwrap().flagged);

        // Two deliveries in one folder with the same headers: nobody knows which copy is meant.
        store.upsert_messages(inbox, &[MessageHeaders { uid: 2, ..header }]).unwrap();
        store.conn().execute("UPDATE messages SET cc_json = NULL", []).unwrap();
        assert_eq!(store.apply_label_flags(&[all_id], 0, 3).unwrap(), 0);
        assert!(store.message_flags(inbox_id).unwrap().seen);
    }
}
