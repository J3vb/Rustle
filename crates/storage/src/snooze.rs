//! Snoozed mail: hidden from its folder's list until a chosen moment. Only on
//! this PC; the server and other mail programs still show it.

use rusqlite::params;
use rustle_domain::{MessageId, MessageSummary};

use crate::{Result, Store, write_tx};

impl Store {
    /// Hide these messages until `until` (Unix seconds). Snoozing again moves the time.
    pub fn snooze(&self, ids: &[MessageId], until: i64) -> Result<()> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO snoozed (message_id, until) VALUES (?1, ?2)
                 ON CONFLICT (message_id) DO UPDATE SET until = ?2",
            )?;
            for id in ids {
                stmt.execute(params![id.0, until])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Show these messages again now. Returns how many were snoozed.
    pub fn unsnooze(&self, ids: &[MessageId]) -> Result<usize> {
        let conn = self.conn();
        let mut done = 0;
        for id in ids {
            done += conn.execute("DELETE FROM snoozed WHERE message_id = ?1", [id.0])?;
        }
        Ok(done)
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
        tx.execute("DELETE FROM snoozed WHERE until <= ?1", [now])?;
        tx.commit()?;
        Ok(due)
    }

    /// Every snoozed message with the moment it comes back, soonest first.
    pub fn snoozed(&self) -> Result<Vec<(MessageSummary, i64)>> {
        let list: Vec<(MessageId, i64)> = {
            let conn = self.conn();
            let mut stmt = conn.prepare("SELECT message_id, until FROM snoozed ORDER BY until, message_id")?;
            let rows = stmt.query_map([], |r| Ok((MessageId(r.get(0)?), r.get(1)?)))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        let mut out = Vec::with_capacity(list.len());
        for (id, until) in list {
            if let Some(m) = self.message_summary(id)? {
                out.push((m, until));
            }
        }
        Ok(out)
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
}
