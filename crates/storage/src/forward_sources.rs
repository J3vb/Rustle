//! The mail a forward takes its attachments from, kept while the forward is written.
//! A move, here or on another device, takes the mail's row away and its body with it;
//! a trigger then keeps the body for the forward (`migrations/forward_sources.sql`).

use rusqlite::{OptionalExtension, params};
use rustle_domain::MessageId;
use tracing::debug;

use crate::{Result, Store};

/// A draft here still forwards this mail.
const DRAFT_NEEDS_IT: &str = "EXISTS (SELECT 1 FROM drafts WHERE
    (CASE WHEN json_valid(data) THEN forward_sources.message_id IN
        (json_extract(data, '$.attachments_from'), json_extract(data, '$.quoted')) ELSE 0 END))";

impl Store {
    /// A forward of `message` is open. Nothing is copied while the mail stays.
    pub fn keep_forward_source(&self, message: MessageId) -> Result<()> {
        self.conn().execute(
            "INSERT OR IGNORE INTO forward_sources (message_id, account_id)
             SELECT m.id, f.account_id FROM messages m JOIN folders f ON f.id = m.folder_id WHERE m.id = ?1",
            [message.0],
        )?;
        Ok(())
    }

    /// The full source of a forward's original: the stored mail, or the copy kept when
    /// its row went.
    pub fn forward_source(&self, message: MessageId) -> Result<Option<Vec<u8>>> {
        if let Some(raw) = self.get_body(message)? {
            return Ok(Some(raw));
        }
        let kept: Option<Option<Vec<u8>>> = self
            .conn()
            .query_row("SELECT raw FROM forward_sources WHERE message_id = ?1", [message.0], |r| r.get(0))
            .optional()?;
        Ok(kept.flatten())
    }

    /// Like [`Self::forward_source`], without loading the mail.
    pub fn has_forward_source(&self, message: MessageId) -> Result<bool> {
        Ok(self.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM message_bodies WHERE message_id = ?1)
                 OR EXISTS(SELECT 1 FROM forward_sources WHERE message_id = ?1 AND raw IS NOT NULL)",
            [message.0],
            |r| r.get(0),
        )?)
    }

    /// The forward of `message` was closed. A saved draft of it still keeps the copy.
    pub fn release_forward_source(&self, message: MessageId) -> Result<()> {
        let sql = format!("DELETE FROM forward_sources WHERE message_id = ?1 AND NOT {DRAFT_NEEDS_IT}");
        self.conn().execute(&sql, params![message.0])?;
        Ok(())
    }

    /// At start: forwards that were open when Rustle closed and left no draft.
    pub fn release_unused_forward_sources(&self) -> Result<()> {
        let sql = format!("DELETE FROM forward_sources WHERE NOT {DRAFT_NEEDS_IT}");
        let n = self.conn().execute(&sql, [])?;
        if n > 0 {
            debug!(removed = n, "copies for closed forwards removed");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use rustle_domain::{AccountId, DraftContent, FolderRole, MessageHeaders};

    use super::*;
    use crate::tests::sample_config;

    /// A store with a forward open for each of two downloaded mails.
    fn two_forwards() -> (Store, AccountId, [MessageId; 2]) {
        let store = Store::open_in_memory().unwrap();
        let account = store.insert_account(&sample_config("me@example.com")).unwrap();
        let inbox = store.upsert_folder(account, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let headers = |uid| MessageHeaders {
            uid,
            subject: "Invoice".into(),
            from: None,
            to: Vec::new(),
            cc: Vec::new(),
            date: 1,
            flags: Default::default(),
            size: 3,
            message_id_header: None,
            has_attachments: true,
            references: Vec::new(),
        };
        let added = store.upsert_messages(inbox, &[headers(1), headers(2)]).unwrap();
        let ids = [added[0].1, added[1].1];
        for id in ids {
            store.save_body(id, b"raw").unwrap();
            store.keep_forward_source(id).unwrap();
        }
        (store, account, ids)
    }

    fn rows(store: &Store) -> i64 {
        store.conn().query_row("SELECT count(*) FROM forward_sources", [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn the_copy_is_made_when_the_mail_goes_and_lasts_as_long_as_a_forward_needs_it() {
        let (store, account, [drafted, closed]) = two_forwards();
        let draft = DraftContent { attachments_from: Some(drafted), ..Default::default() };
        let draft = store.save_draft(None, account, &draft).unwrap();
        store.delete_uids(store.list_folders(account).unwrap()[0].id, &[1, 2]).unwrap();
        for id in [drafted, closed] {
            assert_eq!(store.forward_source(id).unwrap().as_deref(), Some(&b"raw"[..]));
            assert!(store.has_forward_source(id).unwrap());
        }
        // Closed without a draft, and left over at the next start.
        store.release_unused_forward_sources().unwrap();
        assert_eq!((store.forward_source(closed).unwrap(), rows(&store)), (None, 1));
        // Closing a forward leaves the saved draft its copy.
        store.release_forward_source(drafted).unwrap();
        assert!(store.has_forward_source(drafted).unwrap());
        // The reopened draft still names the original.
        let reopened = store.resume_draft(draft, |_| Vec::new()).unwrap().unwrap();
        assert_eq!(reopened.content.attachments_from, Some(drafted));
        store.delete_draft(draft).unwrap();
        assert_eq!(rows(&store), 0, "sent or thrown away");
    }

    #[test]
    fn a_replys_draft_holds_the_copy_and_lets_go_of_it() {
        let (store, account, [replied, _]) = two_forwards();
        let reply = DraftContent { quoted: Some(replied), ..Default::default() };
        let reply = store.save_draft(None, account, &reply).unwrap();
        store.delete_uids(store.list_folders(account).unwrap()[0].id, &[1, 2]).unwrap();
        store.release_unused_forward_sources().unwrap();
        assert_eq!(rows(&store), 1);
        store.delete_draft(reply).unwrap();
        assert_eq!(rows(&store), 0, "sent or thrown away");
    }

    #[test]
    fn removing_the_account_removes_its_copies() {
        let (store, account, _) = two_forwards();
        store.delete_account(account).unwrap();
        assert_eq!(rows(&store), 0);
    }
}
