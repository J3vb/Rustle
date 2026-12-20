//! Snoozed mail: hidden from its folder's list until a chosen moment. Only on
//! this PC; the server and other mail programs still show it.

use rusqlite::{OptionalExtension, params};
use rustle_domain::{AccountId, FolderId, MessageId, MessageSummary};

use crate::{Result, Store, write_tx};

/// Make the wake visible and durable in the same transaction that consumes
/// the timer. A failed STORE will restore this unread state.
pub(crate) fn wake(tx: &rusqlite::Transaction<'_>, ids: &[MessageId]) -> Result<()> {
    let mut pending = tx.prepare("INSERT OR IGNORE INTO pending_wakes (message_id) VALUES (?1)")?;
    let mut unread =
        tx.prepare("UPDATE messages SET flags = flags & ~1, flags_changed_at = unixepoch() WHERE id = ?1")?;
    for id in ids {
        pending.execute([id.0])?;
        unread.execute([id.0])?;
    }
    Ok(())
}

impl Store {
    /// Messages waiting for the server to confirm that they came back unread.
    pub fn pending_wakes(&self, account: AccountId) -> Result<Vec<MessageId>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT p.message_id FROM pending_wakes p JOIN messages m ON m.id = p.message_id
             JOIN folders f ON m.folder_id = f.id WHERE f.account_id = ?1 AND (m.flags & 1) = 0",
        )?;
        let rows = stmt.query_map([account.0], |r| r.get(0).map(MessageId))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn has_pending_wake(&self, id: MessageId) -> Result<bool> {
        let sql = "SELECT EXISTS(SELECT 1 FROM pending_wakes WHERE message_id = ?1)";
        Ok(self.conn().query_row(sql, [id.0], |r| r.get(0))?)
    }

    /// Either the wake succeeded or the user explicitly marked this mail read.
    pub fn finish_wakes(&self, ids: &[MessageId]) -> Result<()> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        {
            let mut stmt = tx.prepare("DELETE FROM pending_wakes WHERE message_id = ?1")?;
            for id in ids {
                stmt.execute([id.0])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// A notice can still point to a snoozed message. Check its current folder
    /// and whether it is hidden in the same snapshot, without reading the whole list.
    pub fn message_folder_and_snooze(&self, id: MessageId) -> Result<Option<(FolderId, bool)>> {
        let sql = "SELECT folder_id, EXISTS(SELECT 1 FROM snoozed WHERE message_id = m.id)
                   FROM messages m WHERE m.id = ?1";
        Ok(self.conn().query_row(sql, [id.0], |r| Ok((FolderId(r.get(0)?), r.get(1)?))).optional()?)
    }

    /// Hide these messages until `until` (Unix seconds). Snoozing again moves the time.
    pub fn snooze(&self, ids: &[MessageId], until: i64) -> Result<()> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO snoozed (message_id, until) VALUES (?1, ?2)
                 ON CONFLICT (message_id) DO UPDATE SET until = ?2, origins = '[]'",
            )?;
            let mut cancel = tx.prepare("DELETE FROM pending_wakes WHERE message_id = ?1")?;
            for id in ids {
                crate::sync_headers::supersede_snooze(&tx, *id)?;
                cancel.execute([id.0])?;
                stmt.execute(params![id.0, until])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// A stale button can only follow the same timer through a recorded reset.
    /// An ordinary deletion or a new timer cannot transfer that right to another copy.
    pub fn unsnooze_row(&self, mail: &MessageSummary, until: i64) -> Result<Option<MessageId>> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        let id = tx
            .query_row(
                "DELETE FROM snoozed WHERE until = ?1
                 AND (message_id = ?2 OR EXISTS (SELECT 1 FROM json_each(origins) WHERE value = ?2))
                 AND EXISTS (SELECT 1 FROM messages WHERE id = snoozed.message_id AND folder_id = ?3)
                 RETURNING message_id",
                params![until, mail.id.0, mail.folder_id.0],
                |r| r.get(0).map(MessageId),
            )
            .optional()?;
        if let Some(id) = id {
            wake(&tx, &[id])?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// Show these messages again now. Returns how many were snoozed.
    pub fn unsnooze(&self, ids: &[MessageId]) -> Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        let mut done = Vec::new();
        {
            let mut stmt = tx.prepare("DELETE FROM snoozed WHERE message_id = ?1")?;
            for id in ids {
                if stmt.execute([id.0])? > 0 {
                    done.push(*id);
                }
            }
        }
        wake(&tx, &done)?;
        tx.commit()?;
        Ok(done.len())
    }

    /// The snoozed messages whose time has come (at `now`, Unix seconds), oldest
    /// time first. They are no longer snoozed afterwards.
    pub fn take_due_snoozes(&self, now: i64) -> Result<Vec<MessageId>> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        let due: Vec<MessageId> = {
            let mut stmt = tx.prepare("SELECT message_id FROM snoozed WHERE until <= ?1 ORDER BY until, message_id")?;
            let rows = stmt.query_map([now], |r| r.get(0).map(MessageId))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        if !due.is_empty() {
            wake(&tx, &due)?;
        }
        tx.execute("DELETE FROM snoozed WHERE until <= ?1", [now])?;
        tx.commit()?;
        Ok(due)
    }

    /// Every snoozed message with the moment it comes back, soonest first.
    pub fn snoozed(&self) -> Result<Vec<(MessageSummary, i64)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT m.id, m.uid, m.subject, m.from_name, m.from_email, m.to_json, m.date, m.flags, m.size,
                    m.message_id_header, m.has_attachments, m.thread, m.folder_id, s.until
             FROM snoozed s
             JOIN messages m ON m.id = s.message_id
             ORDER BY s.until, s.message_id",
        )?;
        let rows = stmt.query_map([], |r| Ok((crate::summary_row(r)?, r.get(13)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use rustle_domain::{Address, Flags, FolderRole, MessageHeaders};

    use super::*;
    use crate::tests::sample_config;

    fn store_with_three() -> (Store, rustle_domain::FolderId, Vec<MessageId>) {
        let store = Store::open_in_memory().unwrap();
        let acc = store.insert_account(&sample_config("me@example.com")).unwrap();
        let inbox = store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let mails: Vec<MessageHeaders> = (1..=3)
            .map(|uid| MessageHeaders {
                uid,
                subject: format!("Mail {uid}"),
                from: Some(Address { name: None, email: "a@example.com".into() }),
                to: Vec::new(),
                cc: Vec::new(),
                date: i64::from(uid) * 100,
                flags: Flags::default(),
                size: 10,
                message_id_header: Some(format!("<{uid}@example.com>")),
                has_attachments: false,
                references: Vec::new(),
            })
            .collect();
        store.upsert_messages(inbox, &mails).unwrap();
        let ids = store.list_messages(inbox, 10, 0).unwrap().into_iter().map(|m| m.id).collect();
        (store, inbox, ids)
    }

    fn subjects(store: &Store, folder: rustle_domain::FolderId) -> Vec<String> {
        store.list_messages(folder, 10, 0).unwrap().into_iter().map(|m| m.subject).collect()
    }

    #[test]
    fn snoozed_mail_is_hidden_until_its_time() {
        let (store, inbox, ids) = store_with_three();
        store.snooze(&[ids[0]], 5_000).unwrap();
        store.snooze(&[ids[1]], 9_000).unwrap();
        assert_eq!(subjects(&store, inbox), vec!["Mail 1"]);
        let listed: Vec<_> = store.snoozed().unwrap().into_iter().map(|(m, t)| (m.subject, t)).collect();
        assert_eq!(listed, vec![("Mail 3".to_string(), 5_000), ("Mail 2".to_string(), 9_000)]);

        assert!(store.take_due_snoozes(4_999).unwrap().is_empty());
        assert_eq!(store.take_due_snoozes(5_000).unwrap(), vec![ids[0]]);
        assert!(store.take_due_snoozes(5_000).unwrap().is_empty(), "taken once");
        assert_eq!(subjects(&store, inbox), vec!["Mail 3", "Mail 1"]);

        // Snoozing again moves the time; "back now" ends it.
        store.snooze(&[ids[1]], 20_000).unwrap();
        assert!(store.take_due_snoozes(9_000).unwrap().is_empty());
        assert_eq!(store.unsnooze(&[ids[1], ids[2]]).unwrap(), 1);
        assert_eq!(subjects(&store, inbox).len(), 3);
    }

    #[test]
    fn a_deleted_message_leaves_no_snooze_behind() {
        let (store, inbox, ids) = store_with_three();
        store.snooze(&ids, 5_000).unwrap();
        store.delete_uids(inbox, &[3]).unwrap();
        assert_eq!(store.snoozed().unwrap().len(), 2);
        assert_eq!(store.take_due_snoozes(5_000).unwrap().len(), 2);
    }

    fn later() -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64 + 3_600
    }

    fn mail(uid: u32, n: u32) -> MessageHeaders {
        MessageHeaders {
            uid,
            subject: format!("Mail {n}"),
            from: Some(Address { name: None, email: "a@example.com".into() }),
            to: Vec::new(),
            cc: Vec::new(),
            date: i64::from(n) * 100,
            flags: Flags::default(),
            size: 10,
            message_id_header: Some(format!("<{n}@example.com>")),
            has_attachments: false,
            references: Vec::new(),
        }
    }

    /// Audit M7: a server that renumbered the folder took every snooze in it along.
    #[test]
    fn a_snooze_comes_back_with_its_mail_after_the_folder_is_renumbered() {
        let (store, inbox, ids) = store_with_three();
        store.set_uid_validity(inbox, 1).unwrap();
        let until = later();
        store.snooze(&[ids[0]], until).unwrap();
        assert!(store.set_uid_validity(inbox, 2).unwrap(), "the folder starts over");
        assert!(store.snoozed().unwrap().is_empty());
        let acc = store.folder(inbox).unwrap().account_id;
        let copy = store.upsert_folder(acc, "Copy", Some("/"), None).unwrap();
        store.upsert_messages(copy, &[mail(1, 3)]).unwrap();
        assert_eq!(subjects(&store, copy), vec!["Mail 3"]);
        store.upsert_messages(inbox, &[mail(12, 2), mail(13, 3)]).unwrap();
        store.set_older_on_server(inbox, 1).unwrap();
        store.mark_folder_synced(inbox).unwrap();
        assert!(store.snoozed().unwrap().is_empty());
        assert_eq!(subjects(&store, inbox), vec!["Mail 3", "Mail 2"]);
        store.upsert_messages(inbox, &[mail(11, 1)]).unwrap();
        store.set_older_on_server(inbox, 0).unwrap();
        let back: Vec<_> = store.snoozed().unwrap().into_iter().map(|(m, t)| (m.subject, t)).collect();
        assert_eq!(back, vec![("Mail 3".to_string(), until)]);
        assert_eq!(subjects(&store, inbox), vec!["Mail 2", "Mail 1"]);
    }

    #[test]
    fn changing_the_incoming_server_clears_snoozes_awaiting_a_refetch() {
        let (store, inbox, ids) = store_with_three();
        let account = store.folder(inbox).unwrap().account_id;
        let mut cfg = store.get_account(account).unwrap().config;
        store.set_uid_validity(inbox, 1).unwrap();
        store.snooze(&[ids[0]], later()).unwrap();
        store.set_uid_validity(inbox, 2).unwrap();
        let kept = || store.conn().query_row("SELECT count(*) FROM snoozed_kept", [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(kept(), 1);
        cfg.imap.host = "other.example.com".into();
        store.set_servers(account, &cfg.imap, &cfg.smtp).unwrap();
        assert!(store.list_folders(account).unwrap().is_empty());
        assert_eq!(kept(), 0);
        assert_eq!(store.get_account(account).unwrap().config.imap, cfg.imap);
    }

    #[test]
    fn a_move_ends_a_snooze_in_either_sync_order() {
        for destination_first in [false, true] {
            let (store, inbox, ids) = store_with_three();
            let acc = store.folder(inbox).unwrap().account_id;
            let archive = store.upsert_folder(acc, "Archive", Some("/"), Some(FolderRole::Archive)).unwrap();
            store.snooze(&[ids[0]], later()).unwrap();
            if destination_first {
                store.upsert_messages(archive, &[mail(1, 3)]).unwrap();
            }
            store.delete_uids(inbox, &[3]).unwrap();
            if !destination_first {
                store.upsert_messages(archive, &[mail(1, 3)]).unwrap();
            }
            assert_eq!(subjects(&store, archive), vec!["Mail 3"]);
            assert!(store.snoozed().unwrap().is_empty());
            // Moving it back later must not revive the snooze either.
            store.delete_uids(archive, &[1]).unwrap();
            store.upsert_messages(inbox, &[mail(4, 3)]).unwrap();
            assert!(store.snoozed().unwrap().is_empty());
        }
    }

    #[test]
    fn an_overdue_snooze_waits_for_the_renumbered_mail_even_in_an_older_batch() {
        let (store, inbox, ids) = store_with_three();
        store.set_uid_validity(inbox, 1).unwrap();
        store.mark_folder_synced(inbox).unwrap();
        store.snooze(&[ids[0]], 5_000).unwrap();
        store.set_uid_validity(inbox, 2).unwrap();
        assert!(store.take_due_snoozes(5_000).unwrap().is_empty());

        store.upsert_messages(inbox, &[mail(31, 4)]).unwrap();
        store.set_older_on_server(inbox, 1).unwrap();
        store.mark_folder_synced(inbox).unwrap();
        assert!(store.take_due_snoozes(5_001).unwrap().is_empty());

        let mut header = mail(30, 3);
        header.flags.seen = true;
        let new_id = store.upsert_messages(inbox, &[header]).unwrap()[0].1;
        store.set_older_on_server(inbox, 0).unwrap();
        assert_ne!(new_id, ids[0]);
        assert_eq!(store.take_due_snoozes(5_002).unwrap(), [new_id]);
        assert!(store.has_pending_wake(new_id).unwrap());
        assert!(!store.message_summary(new_id).unwrap().unwrap().flags.seen);
        assert!(store.take_due_snoozes(5_003).unwrap().is_empty());
        assert!(store.snoozed().unwrap().is_empty());
        let kept: i64 = store.conn().query_row("SELECT count(*) FROM snoozed_kept", [], |r| r.get(0)).unwrap();
        assert_eq!(kept, 0);
    }

    #[test]
    fn an_expired_snooze_without_a_match_is_forgotten_after_the_full_refetch() {
        let (store, inbox, ids) = store_with_three();
        store.set_uid_validity(inbox, 1).unwrap();
        store.snooze(&[ids[0]], 5_000).unwrap();
        store.set_uid_validity(inbox, 2).unwrap();
        store.upsert_messages(inbox, &[mail(31, 4)]).unwrap();
        store.mark_folder_synced(inbox).unwrap();
        assert!(store.take_due_snoozes(5_000).unwrap().is_empty());
        store.upsert_messages(inbox, &[mail(32, 3)]).unwrap();
        assert!(store.snoozed().unwrap().is_empty());
        assert!(store.take_due_snoozes(5_001).unwrap().is_empty());
    }

    #[test]
    fn an_overdue_snooze_waits_for_the_original_recipient_after_renumbering() {
        let (store, inbox, _) = store_with_three();
        store.set_uid_validity(inbox, 1).unwrap();
        let delivery = |uid, recipient: &str| {
            let mut header = mail(uid, 4);
            header.to.push(Address { name: None, email: recipient.into() });
            header.flags.seen = true;
            store.upsert_messages(inbox, &[header]).unwrap()[0].1
        };
        let original = delivery(4, "one@example.org");
        delivery(5, "two@example.org");
        store.snooze(&[original], 100).unwrap();
        store.set_uid_validity(inbox, 2).unwrap();
        assert!(store.take_due_snoozes(100).unwrap().is_empty());

        let other = delivery(15, "two@example.org");
        assert!(store.take_due_snoozes(101).unwrap().is_empty());
        assert!(store.message_flags(other).unwrap().seen);
        let restored = delivery(14, "one@example.org");
        store.mark_folder_synced(inbox).unwrap();
        assert_eq!(store.take_due_snoozes(102).unwrap(), [restored]);
        assert!(store.has_pending_wake(restored).unwrap());
        assert!(!store.message_flags(restored).unwrap().seen);
        assert!(store.take_due_snoozes(103).unwrap().is_empty());
    }

    #[test]
    fn back_now_skips_changed_timers_and_ambiguous_or_different_deliveries() {
        let (store, inbox, ids) = store_with_three();
        store.set_uid_validity(inbox, 1).unwrap();
        let old = store.message_summary(ids[0]).unwrap().unwrap();
        store.snooze(&[old.id], 200).unwrap();
        assert_eq!(store.unsnooze_row(&old, 100).unwrap(), None);
        store.set_uid_validity(inbox, 2).unwrap();

        let mut other = mail(13, 3);
        other.to.push(Address { name: None, email: "other@example.org".into() });
        let unrelated = store.upsert_messages(inbox, &[other]).unwrap()[0].1;
        store.snooze(&[unrelated], 200).unwrap();
        assert_eq!(store.unsnooze_row(&old, 200).unwrap(), None);
        assert!(!store.has_pending_wake(unrelated).unwrap());

        let rows = store.upsert_messages(inbox, &[mail(14, 3), mail(15, 3)]).unwrap();
        store.snooze(&[rows[0].1], 200).unwrap();
        assert_eq!(store.unsnooze_row(&old, 200).unwrap(), None);
        assert!(!store.has_pending_wake(rows[0].1).unwrap());
    }

    #[test]
    fn pre_cc_timers_wait_for_a_complete_and_unambiguous_refetch() {
        let (store, inbox, _) = store_with_three();
        // These are the six fields kept by migration 60. There was no Cc in the cache.
        store
            .conn()
            .execute(
                "INSERT INTO snoozed_kept (folder_id, message_id_header, headers, until)
                 SELECT folder_id, message_id_header,
                        json_array(subject, from_name, from_email, to_json, date, size), 500
                 FROM messages WHERE folder_id = ?1 AND uid IN (1, 2)",
                [inbox.0],
            )
            .unwrap();
        store.delete_uids(inbox, &[1, 2]).unwrap();
        let unique = store.upsert_messages(inbox, &[mail(11, 1), mail(12, 2)]).unwrap()[0].1;
        store.set_older_on_server(inbox, 1).unwrap();
        store.mark_folder_synced(inbox).unwrap();
        assert!(store.snoozed().unwrap().is_empty());
        let mut copy = mail(10, 2);
        copy.cc.push(Address { name: None, email: "copy@example.org".into() });
        store.upsert_messages(inbox, &[copy]).unwrap();
        store.set_older_on_server(inbox, 0).unwrap();
        assert_eq!(store.take_due_snoozes(500).unwrap(), [unique]);
    }

    #[test]
    fn snoozed_mail_is_excluded_from_folder_counts() {
        let (store, inbox, ids) = store_with_three();
        assert_eq!((store.folder(inbox).unwrap().unread, store.folder(inbox).unwrap().total), (3, 3));
        assert_eq!((store.unread_messages(inbox).unwrap().len(), store.count_messages(inbox).unwrap()), (3, 3));

        store.snooze(&[ids[0], ids[1]], 5_000).unwrap();
        assert_eq!((store.folder(inbox).unwrap().unread, store.folder(inbox).unwrap().total), (1, 1));
        assert_eq!((store.unread_messages(inbox).unwrap().len(), store.count_messages(inbox).unwrap()), (1, 1));

        store.unsnooze(&[ids[0]]).unwrap();
        assert_eq!((store.folder(inbox).unwrap().unread, store.folder(inbox).unwrap().total), (2, 2));
        assert_eq!((store.unread_messages(inbox).unwrap().len(), store.count_messages(inbox).unwrap()), (2, 2));
    }
}
