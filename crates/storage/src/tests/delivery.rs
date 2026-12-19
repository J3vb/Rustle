//! Outbox safety across retries, stale windows, broken rows and upgrades.

use super::*;
use rustle_domain::{DraftContent, OutboxId, OutboxState, OutgoingAttachment, OutgoingDraft};

#[test]
fn an_old_batch_and_undo_cannot_reach_a_replacement_message() {
    let (store, account, _) = setup();
    let first = store.outbox_add(account, &OutgoingDraft::default(), None).unwrap();
    let second = store.outbox_add(account, &OutgoingDraft::default(), None).unwrap();
    let batch = store.outbox_due(0).unwrap();
    assert!(store.outbox_claim(first).unwrap());
    assert_eq!(batch[1].id, second);
    store.outbox_to_draft(second, |_| DraftContent::default()).unwrap().unwrap();
    let later = OutgoingDraft { send_at: Some(999), ..Default::default() };
    let replacement = store.outbox_add(account, &later, None).unwrap();
    assert!(replacement.0 > second.0);
    assert!(!store.outbox_claim(batch[1].id).unwrap());
    assert!(store.outbox_to_draft(second, |_| panic!("stale undo")).unwrap().is_none());
    assert!(store.outbox_take(second).unwrap().is_none());
    assert_eq!(store.outbox_get(replacement).unwrap().unwrap().draft, later);
    assert!(store.outbox_due(0).unwrap().is_empty());
}

#[test]
fn old_draft_folder_and_calendar_ids_never_reach_a_new_account() {
    let (store, account, old_folder) = setup();
    let old_draft = store.save_draft(None, account, &DraftContent::default()).unwrap();
    let old_calendar = store.upsert_calendar(account, "https://a/cal/", "Work", None).unwrap();
    store.delete_account(account).unwrap();
    let other = store.insert_account(&sample_config("other@example.org")).unwrap();
    let new_draft = store.save_draft(None, other, &DraftContent::default()).unwrap();
    assert_ne!(old_draft, new_draft);
    store.delete_draft(old_draft).unwrap();
    assert!(store.get_draft(new_draft).unwrap().is_some());
    let folder = store.upsert_folder(other, "INBOX", None, None).unwrap();
    assert_ne!(old_folder, folder);
    assert!(store.upsert_messages(old_folder, &[msg(1, 100, false)]).is_err());
    let web = store.add_web_calendar(other, "https://b/feed.ics", "Home").unwrap();
    assert_ne!(old_calendar, web);
    assert!(store.remove_web_calendar(web).unwrap());
    let dav = store.upsert_calendar(other, "https://b/cal/", "Work", None).unwrap();
    assert!(dav.0 > web.0);
    assert_eq!(store.upsert_calendar(other, "https://b/cal/", "Office", None).unwrap(), dav);
}

#[test]
fn failed_draft_insert_keeps_the_message_and_its_attachment_snapshot() {
    let (store, account, _) = setup();
    let part = OutgoingAttachment { filename: "a.pdf".into(), mime: "application/pdf".into(), data: vec![1, 2] };
    let draft = outgoing("Original");
    let id = store.outbox_add_with_attachments(account, &draft, None, std::slice::from_ref(&part)).unwrap();
    let reject = "CREATE TRIGGER reject_draft BEFORE INSERT ON drafts BEGIN SELECT raise(ABORT, 'no room'); END;";
    store.conn().execute_batch(reject).unwrap();
    assert!(store.outbox_to_draft(id, |_| DraftContent::default()).is_err());
    assert!(store.list_drafts().unwrap().is_empty());
    assert_eq!(store.outbox_get(id).unwrap().unwrap().draft, draft);
    assert_eq!(store.outbox_attachments(id).unwrap().unwrap(), [part]);
    store.conn().execute_batch("DROP TRIGGER reject_draft").unwrap();
    let content = DraftContent { subject: "Returned".into(), ..Default::default() };
    let saved = store.outbox_to_draft(id, |_| content.clone()).unwrap().unwrap();
    assert_eq!(store.get_draft(saved).unwrap().unwrap().content, content);
    assert!(store.outbox_get(id).unwrap().is_none());
    let remaining: i64 = store.conn().query_row("SELECT count(*) FROM outbox_attachments", [], |r| r.get(0)).unwrap();
    assert_eq!(remaining, 0);
}

#[test]
fn unreadable_mail_stays_on_disk_without_hiding_healthy_rows_or_spinning() {
    let (store, account, _) = setup();
    let bad = store.outbox_add(account, &OutgoingDraft::default(), None).unwrap();
    let bad_draft = store.save_draft(None, account, &DraftContent::default()).unwrap();
    store.conn().execute_batch("UPDATE outbox SET draft = '{'; UPDATE drafts SET data = '{';").unwrap();
    let good = store.outbox_add(account, &OutgoingDraft::default(), None).unwrap();
    let good_draft = store.save_draft(None, account, &DraftContent::default()).unwrap();
    let due = store.outbox_due(0).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].id, good);
    assert_eq!(store.outbox_list().unwrap(), due);
    assert!(store.outbox_claim(good).unwrap());
    assert_eq!(store.outbox_next_due().unwrap(), None);
    assert!(store.outbox_take(bad).is_err());
    assert_eq!(store.outbox_count().unwrap(), 2);
    assert_eq!(store.list_drafts().unwrap()[0].id, good_draft);
    assert!(store.get_draft(bad_draft).is_err());
}

fn old_database(version: usize) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    for sql in &MIGRATIONS[..version] {
        conn.execute_batch(sql).unwrap();
    }
    conn.pragma_update(None, "user_version", version as i64).unwrap();
    conn.execute_batch(
        "INSERT INTO accounts (id, display_name, email, provider, username, auth, imap_host, imap_port,
            imap_security, smtp_host, smtp_port, smtp_security)
         VALUES (1, 'T', 'me@x.be', 'telenet', 'me', 'password', 'h', 993, 'tls', 'h', 587, 'starttls');
         INSERT INTO folders (id, account_id, path) VALUES (1, 1, 'INBOX');",
    )
    .unwrap();
    conn
}

#[test]
fn upgrade_reserves_missing_forward_sources_and_assigns_stable_message_ids() {
    let conn = old_database(30);
    conn.execute_batch(
        r#"INSERT INTO messages (id, folder_id, uid, subject, date) VALUES (41, 1, 1, 'before', 1);
           INSERT INTO outbox (account_id, draft, source) VALUES
               (1, '{"attachments_from":42}', '{"attachments_from":42}'),
               (1, '{"subject":"later"}', NULL),
               (1, '{"message_id":"<fixed@example.org>"}', NULL),
               (1, '{', NULL);
           INSERT INTO drafts (account_id, data, updated_at) VALUES (1, '{"replying_to":43}', 1);"#,
    )
    .unwrap();
    let store = Store::init(conn).unwrap();
    let added = store.upsert_messages(FolderId(1), &[msg(2, 100, false)]).unwrap();
    let (_, id) = added[0];
    assert!(id.0 > 43);
    let forward = store.outbox_get(OutboxId(1)).unwrap().unwrap();
    assert_eq!(forward.state, OutboxState::Stopped);
    assert_eq!(store.outbox_attachments(forward.id).unwrap(), None);
    let queued = store.outbox_get(OutboxId(2)).unwrap().unwrap();
    let stable = queued.draft.message_id.unwrap();
    assert!(stable.starts_with('<') && stable.ends_with('>'));
    assert!(store.outbox_claim(queued.id).unwrap());
    store.outbox_failed(queued.id, OutboxState::Waiting, "offline", 0).unwrap();
    let retry = store.outbox_due(0).unwrap();
    assert_eq!(retry[0].draft.message_id.as_ref(), Some(&stable));
    assert_eq!(retry[1].draft.message_id.as_deref(), Some("<fixed@example.org>"));
}

#[test]
fn interrupted_calendar_indexing_recovers_and_cannot_commit_a_partial_upgrade() {
    let mut conn = old_database(35);
    conn.execute_batch(
        "INSERT INTO calendars (id, account_id, url, name) VALUES (1, 1, 'https://example.org/', 'Work');
         INSERT INTO calendar_objects (calendar_id, url, etag, ics) VALUES
            (1, '1.ics', 'e', 'BEGIN:VEVENT\nUID:recover@example.org\nEND:VEVENT');
         CREATE TRIGGER reject_update BEFORE UPDATE OF uid ON calendar_objects
         BEGIN SELECT raise(ABORT, 'no room'); END;",
    )
    .unwrap();
    assert!(migrate(&mut conn).is_err());
    let version: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
    assert_eq!(version, 35);
    conn.execute_batch("DROP TRIGGER reject_update").unwrap();
    let store = Store::init(conn).unwrap();
    assert!(store.calendar_has_uid(AccountId(1), "recover@example.org").unwrap());
}

#[test]
fn a_pending_move_hides_the_row_without_deleting_it() {
    let (store, account, inbox) = setup();
    let mut message = msg(1, 100, false);
    message.subject = "Invoice".into();
    let (_, id) = store.upsert_messages(inbox, &[message]).unwrap()[0];
    store.conn().execute("INSERT INTO pending_moves (message_id) VALUES (?1)", [id.0]).unwrap();
    assert!(store.message_location(id).is_ok());
    assert!(store.search("Invoice", 10).unwrap().is_empty());
    assert!(store.unread_messages(inbox).unwrap().is_empty());
    assert_eq!(store.count_messages(inbox).unwrap(), 0);
    assert_eq!(store.folder(inbox).unwrap().total, 0);
    assert_eq!(store.list_folders(account).unwrap()[0].unread, 0);

    store.conn().execute("DELETE FROM pending_moves", []).unwrap();
    assert_eq!(store.search("Invoice", 10).unwrap()[0].id, id);
    assert_eq!(store.unread_messages(inbox).unwrap(), [id]);
    assert_eq!(store.count_messages(inbox).unwrap(), 1);
}
