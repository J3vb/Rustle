//! Outbox safety across retries, stale windows, broken rows and upgrades.

use super::*;
use rustle_domain::{DraftAttachment, DraftContent, OutboxId, OutboxState, OutgoingAttachment, OutgoingDraft};

/// Hold the other connection's WAL write lock until our operation has started.
fn with_busy_writer(other: &Store, write: impl FnOnce()) {
    let (ready, wait) = std::sync::mpsc::sync_channel(0);
    std::thread::scope(|scope| {
        scope.spawn(move || {
            let mut conn = other.conn();
            let tx = write_tx(&mut conn).unwrap();
            ready.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(60));
            tx.commit().unwrap();
        });
        wait.recv().unwrap();
        write();
    });
}

#[test]
fn durable_writes_wait_for_the_other_connection_before_reading() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rustle.db");
    let store = Store::open(&path, &test_key()).unwrap();
    let other = Store::open(&path, &test_key()).unwrap();
    store.conn().busy_timeout(std::time::Duration::from_secs(2)).unwrap();
    let account = store.insert_account(&sample_config("me@example.org")).unwrap();
    let queued = store.outbox_add(account, &OutgoingDraft::default(), None).unwrap();
    with_busy_writer(&other, || {
        assert_eq!(store.outbox_take(queued).unwrap().unwrap().id, queued);
    });
    let mut draft =
        DraftContent { server_token: Some("example".into()), files: vec!["report.pdf".into()], ..Default::default() };
    let id = store.save_draft(None, account, &draft).unwrap();
    draft.subject = "Updated".into();
    with_busy_writer(&other, || {
        store.save_draft_with_revision(Some(id), account, &draft, Some("revision")).unwrap();
    });
    assert_eq!(store.get_draft(id).unwrap().unwrap().content, draft);
}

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
    assert_eq!(store.outbox_attachments(id).unwrap().unwrap(), std::slice::from_ref(&part));
    store.conn().execute_batch("DROP TRIGGER reject_draft").unwrap();

    let fail = "CREATE TRIGGER reject_copy BEFORE INSERT ON draft_attachments BEGIN SELECT raise(ABORT, 'full'); END;";
    store.conn().execute_batch(fail).unwrap();
    assert!(store.outbox_to_draft(id, |_| DraftContent::default()).is_err());
    assert!(store.list_drafts().unwrap().is_empty());
    assert_eq!(store.outbox_attachments(id).unwrap().unwrap(), std::slice::from_ref(&part));
    store.conn().execute_batch("DROP TRIGGER reject_copy").unwrap();

    let mut content = DraftContent { subject: "Returned".into(), ..Default::default() };
    let saved = store.outbox_to_draft(id, |_| content.clone()).unwrap().unwrap();
    let copy = DraftAttachment { draft: saved, position: 0, filename: part.filename.clone(), source_path: None };
    content.saved_attachments.push(copy);
    assert_eq!(store.get_draft(saved).unwrap().unwrap().content, content);
    assert_eq!(store.draft_attachments(&content.saved_attachments).unwrap(), [part]);
    store.delete_draft(saved).unwrap();
    assert!(store.draft_attachments(&content.saved_attachments).is_err());
    assert!(store.outbox_get(id).unwrap().is_none());
    let remaining: i64 = store.conn().query_row("SELECT count(*) FROM outbox_attachments", [], |r| r.get(0)).unwrap();
    assert_eq!(remaining, 0);
}

#[test]
fn writing_attachment_copies_does_not_spend_the_undo_delay() {
    let (store, account, _) = setup();
    {
        let conn = store.conn();
        conn.create_scalar_function("slow_write", 0, FunctionFlags::SQLITE_UTF8, |_| {
            std::thread::sleep(std::time::Duration::from_millis(75));
            Ok(0)
        })
        .unwrap();
        conn.execute_batch(
            "CREATE TEMP TRIGGER slow_attachment AFTER INSERT ON outbox_attachments
             BEGIN SELECT slow_write(); END;",
        )
        .unwrap();
    }
    let part = OutgoingAttachment { filename: "note.pdf".into(), mime: "application/pdf".into(), data: vec![1] };
    let deadline = chrono::Utc::now().timestamp_millis() + 5_000;
    let mut draft = outgoing("Undo");
    draft.files = vec!["note.pdf".into()];
    draft.undo_delay = true;
    draft.send_at = Some(deadline);
    let id = store.outbox_add_with_attachments(account, &draft, None, &[part]).unwrap();
    let queued = store.outbox_get(id).unwrap().unwrap();
    assert!(store.outbox_due(deadline + 50).unwrap().is_empty());
    assert_eq!(queued.draft.send_at, Some(queued.send_at));
    assert_eq!(store.outbox_due(queued.send_at).unwrap()[0].id, id);
}

#[test]
fn the_write_starting_undo_does_not_spend_its_five_seconds() {
    let (store, account, _) = setup();
    {
        let conn = store.conn();
        conn.create_scalar_function("slow_start", 0, FunctionFlags::SQLITE_UTF8, |_| {
            std::thread::sleep(std::time::Duration::from_millis(5_600));
            Ok(0)
        })
        .unwrap();
        conn.execute_batch(
            "CREATE TEMP TRIGGER slow_undo BEFORE UPDATE OF state ON outbox
             WHEN OLD.state = 'stopped' AND NEW.state = 'waiting'
             BEGIN SELECT slow_start(); END;",
        )
        .unwrap();
    }
    let scheduled_at = chrono::Utc::now().timestamp_millis() + 5_000;
    let scheduled = OutgoingDraft { send_at: Some(scheduled_at), ..outgoing("Scheduled") };
    let scheduled_id = store.outbox_add(account, &scheduled, None).unwrap();
    assert_eq!(store.outbox_get(scheduled_id).unwrap().unwrap().send_at, scheduled_at);

    let deadline = chrono::Utc::now().timestamp_millis() + 5_000;
    let undo = OutgoingDraft { send_at: Some(deadline), undo_delay: true, ..outgoing("Undo") };
    let id = store.outbox_add(account, &undo, None).unwrap();
    let returned = chrono::Utc::now().timestamp_millis();
    assert!(returned > deadline, "the release write really outlasted the original deadline");
    let item = store.outbox_get(id).unwrap().unwrap();
    assert_eq!(item.state, OutboxState::Waiting);
    assert_eq!(item.draft.send_at, Some(item.send_at));
    let due = store.outbox_due(returned + 4_900).unwrap();
    assert_eq!(due.iter().map(|item| item.id).collect::<Vec<_>>(), [scheduled_id]);
    assert_eq!(store.outbox_due(item.send_at).unwrap()[1].id, id);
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
fn upgrading_a_waiting_forward_restores_the_local_only_warning() {
    let conn = old_database(50);
    conn.execute_batch(
        r#"INSERT INTO drafts (id, account_id, data, updated_at) VALUES
               (1, 1, '{"server_token":"pending1","attachments_from":42}', 1),
               (2, 1, '{"server_token":"complete"}', 1),
               (3, 1, '{', 1);
           INSERT INTO server_draft_jobs (account_id, token, pending_forward) VALUES (1, 'pending1', '[{},0]');
           INSERT INTO server_draft_jobs (account_id, token, raw) VALUES (1, 'complete', x'01');"#,
    )
    .unwrap();
    let store = Store::init(conn).unwrap();
    let warned = store.local_only_drafts().unwrap();
    assert_eq!(warned.len(), 1);
    assert!(warned.contains(&rustle_domain::DraftId(1)));
}

#[test]
fn upgrading_a_legacy_schedule_keeps_the_queue_time_until_send_now() {
    let conn = old_database(35);
    let at = 4_102_444_800_000_i64;
    conn.execute(
        r#"INSERT INTO outbox (account_id, draft, source, send_at)
           VALUES (1, json_object('to', json_array('later@example.org'), 'send_at', ?1),
                   '{"kind":"new","to":"later@example.org","send_at":null}', ?1)"#,
        [at],
    )
    .unwrap();
    let store = Store::init(conn).unwrap();
    let id = OutboxId(1);
    let item = store.outbox_get(id).unwrap().unwrap();
    assert_eq!(item.scheduled_at(), Some(at));
    assert_eq!(item.source.unwrap().send_at, None);
    assert_eq!(store.outbox_attachments(id).unwrap(), Some(vec![]));
    assert!(store.outbox_due(at - 1).unwrap().is_empty());

    assert!(store.outbox_retry_now(id).unwrap());
    assert_eq!(store.outbox_get(id).unwrap().unwrap().scheduled_at(), None);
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
fn legacy_forwards_never_resolve_an_id_reused_before_the_upgrade() {
    let conn = old_database(30);
    conn.execute_batch(
        r#"INSERT INTO messages (id, folder_id, uid, subject, date) VALUES (42, 1, 1, 'Invoice', 1);
           INSERT INTO outbox (account_id, draft, source) VALUES
               (1, '{"attachments_from":42}', '{"attachments_from":42,"attachment_names":["invoice.pdf"]}'),
               (1, '{"files":["quote.pdf"]}', NULL);
           INSERT INTO drafts (account_id, data, updated_at) VALUES
               (1, '{"attachments_from":42,"attachment_names":["invoice.pdf"]}', 1),
               (1, '{"attachments_from":42}', 1),
               (1, '{', 1);
           DELETE FROM messages WHERE id = 42;
           INSERT INTO messages (id, folder_id, uid, subject, date) VALUES (42, 1, 2, 'Unrelated', 2);"#,
    )
    .unwrap();
    let store = Store::init(conn).unwrap();
    let drafts = store.list_drafts().unwrap();
    assert_eq!(drafts.len(), 2);
    for draft in drafts {
        assert!(draft.content.attachments_from.is_none());
        assert!(!draft.content.attachment_names.is_empty());
    }
    let id = OutboxId(1);
    let stale = store.outbox_get(id).unwrap().unwrap();
    assert_eq!(stale.state, OutboxState::Stopped);
    assert!(stale.draft.attachments_from.is_none());
    assert!(stale.source.unwrap().attachments_from.is_none());
    assert!(store.outbox_retry_now(id).unwrap());
    assert!(store.outbox_attachments(id).unwrap().is_none());
    let saved = store.outbox_to_draft(id, |item| item.source.clone().unwrap()).unwrap().unwrap();
    let edited = store.get_draft(saved).unwrap().unwrap().content;
    assert!(edited.attachments_from.is_none());
    assert_eq!(edited.attachment_names, ["invoice.pdf"]);
    let local = store.outbox_to_draft(OutboxId(2), |_| DraftContent::default()).unwrap().unwrap();
    let files = store.get_draft(local).unwrap().unwrap().content;
    assert!(files.files.is_empty());
    assert_eq!(files.attachment_names, ["quote.pdf"]);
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

#[test]
fn taking_a_queued_version_back_cannot_delete_the_edited_versions_server_copy() {
    let (store, account, _) = setup();
    let mut source = DraftContent {
        body: "Queued".into(),
        server_token: Some("original".into()),
        server_account: Some(account),
        ..Default::default()
    };
    let edited = store.save_draft(None, account, &source).unwrap();
    let queued = store.outbox_add(account, &OutgoingDraft::default(), Some(&source)).unwrap();
    source.body = "Later edits".into();
    store.save_draft(Some(edited), account, &source).unwrap();
    let job = store.queue_server_draft(account, "original", Some(b"Later edits")).unwrap().unwrap();

    let taken = store.outbox_to_draft(queued, |item| item.source.clone().unwrap()).unwrap().unwrap();
    let returned = store.get_draft(taken).unwrap().unwrap().content;
    assert_eq!(returned.body, "Queued");
    assert_eq!(returned.server_token, None);
    assert_eq!(returned.server_account, None);
    store.delete_draft(taken).unwrap();
    assert_eq!(store.get_draft(edited).unwrap().unwrap().content, source);
    assert_eq!(store.server_draft_jobs(account).unwrap(), [job]);
}

#[test]
fn switching_the_source_account_preserves_another_accounts_forward_even_after_upload() {
    for completed in [false, true] {
        let (store, a, inbox) = setup();
        let b = store.insert_account(&sample_config("other@example.org")).unwrap();
        let src = store.upsert_messages(inbox, &[msg(1, 100, false)]).unwrap()[0].1;
        let content = DraftContent {
            attachments_from: Some(src),
            attachment_names: vec!["a.pdf".into()],
            server_account: Some(b),
            server_token: Some("forward1".into()),
            ..Default::default()
        };
        let local = store.save_draft(None, b, &content).unwrap();
        let draft = OutgoingDraft { attachments_from: Some(src), ..Default::default() };
        let job = store.queue_draft_copy(b, "forward1", &draft, b"complete").unwrap().unwrap();
        let mut cfg = store.get_account(a).unwrap().config;
        cfg.imap.port += 1;
        store.set_servers(a, &cfg.imap, &cfg.smtp).unwrap();
        assert_eq!(store.server_draft_jobs(b).unwrap(), [job]);
        if completed {
            store.finish_server_draft_job(b, job).unwrap();
        }
        let opened = store
            .resume_draft(local, |raw| {
                assert_eq!(raw, b"complete");
                vec![OutgoingAttachment { filename: "a.pdf".into(), mime: "application/pdf".into(), data: vec![5] }]
            })
            .unwrap()
            .unwrap();
        assert_eq!(opened.content.kind, "forward");
        assert!(opened.content.attachments_from.is_none());
        assert_eq!(opened.content.server_account, Some(b));
        assert_eq!(opened.content.server_token.as_deref(), Some("forward1"));
        assert!(store.server_draft_jobs(a).unwrap().is_empty());
        assert_eq!(store.server_draft_job(b, job).unwrap().is_some(), !completed);
        store.cancel_server_upload(b, "forward1").unwrap();
        assert_eq!(store.draft_attachments(&opened.content.saved_attachments).unwrap()[0].data, [5]);
        store.delete_draft(local).unwrap();
        assert!(store.queued_server_delete(b, "forward1").unwrap().is_some());
    }
}

#[test]
fn a_downloaded_forward_restores_only_the_source_after_a_change_of_files() {
    let (store, account, inbox) = setup();
    let src = store.upsert_messages(inbox, &[msg(1, 100, false)]).unwrap()[0].1;
    let mut content = DraftContent {
        attachments_from: Some(src),
        attachment_names: vec!["quote.pdf".into()],
        server_token: Some("forward1".into()),
        files: vec!["old/quote.pdf".into()],
        ..Default::default()
    };
    let id = store.save_draft(None, account, &content).unwrap();
    let draft = OutgoingDraft { attachments_from: Some(src), files: content.files.clone(), ..Default::default() };
    let part = |n| OutgoingAttachment { filename: "quote.pdf".into(), mime: "application/pdf".into(), data: vec![n] };
    let job = store.queue_server_forward(account, "forward1", draft, &[part(2)]).unwrap().unwrap();
    store.finish_server_forward(account, job, b"complete").unwrap();
    let mut cfg = store.get_account(account).unwrap().config;
    cfg.imap.port += 1;
    store.set_servers(account, &cfg.imap, &cfg.smtp).unwrap();
    content.files = vec!["new/quote.pdf".into(), "extra.pdf".into()];
    store.save_draft(Some(id), account, &content).unwrap();
    let opened = store.resume_draft(id, |_| vec![part(1), part(2)]).unwrap().unwrap();
    assert_eq!(opened.content.files, content.files);
    assert_eq!(store.draft_attachments(&opened.content.saved_attachments).unwrap(), [part(1)]);
    assert!(store.server_draft_jobs(account).unwrap().is_empty());
}

#[test]
fn an_unchanged_pre_upgrade_draft_keeps_its_complete_upload() {
    let conn = old_database(52);
    let content = DraftContent {
        server_token: Some("pending1".into()),
        server_account: Some(AccountId(1)),
        files: vec!["missing.pdf".into()],
        ..Default::default()
    };
    let old = serde_json::to_string(&content).unwrap();
    assert!(!old.contains("file_selection"));
    conn.execute("INSERT INTO drafts (id, account_id, data, updated_at) VALUES (1, 1, ?1, 1)", [old]).unwrap();
    conn.execute("INSERT INTO server_draft_jobs (account_id, token, raw) VALUES (1, 'pending1', x'01')", []).unwrap();
    let store = Store::init(conn).unwrap();
    let draft = store.list_drafts().unwrap().remove(0);
    store.save_draft(Some(draft.id), draft.account, &draft.content).unwrap();
    let job = store.server_draft_jobs(draft.account).unwrap()[0];
    assert_eq!(store.server_draft_job(draft.account, job).unwrap().unwrap().1, Some(vec![1]));
}

#[test]
fn a_pre_upgrade_copy_with_duplicate_names_can_only_supply_the_original() {
    let conn = old_database(52);
    conn.execute_batch(
        r#"INSERT INTO drafts (id, account_id, data, updated_at, local_only) VALUES
               (1, 1, '{"attachments_from":42,"attachment_names":["quote.pdf"],"files":["new/quote.pdf"]}', 1, 1);
           INSERT INTO server_draft_jobs (account_id, token, raw, retired_for) VALUES (1, 'pending1', x'01', 1);"#,
    )
    .unwrap();
    let store = Store::init(conn).unwrap();
    let id = store.list_drafts().unwrap()[0].id;
    let part = |n| OutgoingAttachment { filename: "quote.pdf".into(), mime: "application/pdf".into(), data: vec![n] };
    let opened = store.resume_draft(id, |_| vec![part(1), part(2)]).unwrap().unwrap();
    assert_eq!(opened.content.files, [std::path::PathBuf::from("new/quote.pdf")]);
    assert_eq!(store.draft_attachments(&opened.content.saved_attachments).unwrap(), [part(1)]);
    assert!(store.local_only_drafts().unwrap().contains(&id));
    assert!(store.server_draft_jobs(opened.account).unwrap().is_empty());
}

#[test]
fn recovering_a_forward_keeps_saved_references_between_original_and_disk_parts() {
    let (store, account, inbox) = setup();
    let source = store.upsert_messages(inbox, &[msg(1, 100, false)]).unwrap()[0].1;
    let mut content = DraftContent {
        attachments_from: Some(source),
        attachment_names: vec!["same.pdf".into()],
        server_token: Some("mixed123".into()),
        files: vec!["same.pdf".into()],
        ..Default::default()
    };
    let id = store.save_draft(None, account, &content).unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO draft_attachments (draft_id, position, filename, mime, data)
             VALUES (?1, 0, 'same.pdf', 'application/pdf', x'02')",
            [id.0],
        )
        .unwrap();
    let saved = DraftAttachment { draft: id, position: 0, filename: "same.pdf".into(), source_path: None };
    content.saved_attachments.push(saved.clone());
    store.save_draft(Some(id), account, &content).unwrap();
    let draft = OutgoingDraft {
        attachments_from: Some(source),
        saved_attachments: content.saved_attachments,
        files: content.files,
        ..Default::default()
    };
    store.queue_draft_copy(account, "mixed123", &draft, b"complete").unwrap().unwrap();
    let mut cfg = store.get_account(account).unwrap().config;
    cfg.imap.port += 1;
    store.set_servers(account, &cfg.imap, &cfg.smtp).unwrap();
    let part = |n| OutgoingAttachment { filename: "same.pdf".into(), mime: "application/pdf".into(), data: vec![n] };
    let parts = vec![part(1), part(2), part(3)];
    let opened = store.resume_draft(id, |_| parts.clone()).unwrap().unwrap();
    assert!(opened.content.files.is_empty());
    assert_eq!(opened.content.saved_attachments[1], saved);
    assert_eq!(store.draft_attachments(&opened.content.saved_attachments).unwrap(), parts);
}

#[test]
fn appending_after_schema_52_preserves_the_original_and_offers_the_old_file_for_review() {
    check_schema_52_append(true);
}

#[test]
fn schema_52_offers_a_missing_file_for_review_while_the_original_is_present() {
    check_schema_52_append(false);
}

fn check_schema_52_append(change_server: bool) {
    let dir = tempfile::tempdir().unwrap();
    let extra = dir.path().join("extra.pdf");
    std::fs::write(&extra, [3]).unwrap();
    let conn = old_database(52);
    conn.execute_batch("INSERT INTO messages (id, folder_id, uid, subject, date) VALUES (42, 1, 1, 'A', 1)").unwrap();
    let content = DraftContent {
        kind: "forward".into(),
        attachments_from: Some(rustle_domain::MessageId(42)),
        attachment_names: vec!["original.pdf".into()],
        server_token: Some("pending1".into()),
        files: vec![dir.path().join("missing.pdf")],
        ..Default::default()
    };
    let old = serde_json::to_string(&content).unwrap();
    conn.execute("INSERT INTO drafts (id, account_id, data, updated_at) VALUES (1, 1, ?1, 1)", [old]).unwrap();
    conn.execute("INSERT INTO server_draft_jobs (account_id, token, raw) VALUES (1, 'pending1', x'01')", []).unwrap();
    let store = Store::init(conn).unwrap();
    let draft = store.list_drafts().unwrap().remove(0);
    let mut editor = draft.content;
    editor.file_tokens = rustle_domain::legacy_file_tokens(editor.file_selection, editor.files.len());
    editor.file_selection += 1;
    editor.files.push(extra);
    editor.file_tokens.push("newpick".into());
    store.save_draft_with_revision(Some(draft.id), draft.account, &editor, Some("append")).unwrap();
    if change_server {
        let mut cfg = store.get_account(draft.account).unwrap().config;
        cfg.imap.port += 1;
        store.set_servers(draft.account, &cfg.imap, &cfg.smtp).unwrap();
    }

    let part = |s: &str, n| OutgoingAttachment { filename: s.into(), mime: "application/pdf".into(), data: vec![n] };
    let original = part("original.pdf", 1);
    let older = part("missing.pdf", 2);
    let opened = store.resume_draft(draft.id, |_| vec![original.clone(), older.clone()]).unwrap().unwrap().content;
    assert_eq!(opened.files, editor.files);
    assert_eq!(store.draft_attachments(&opened.saved_attachments).unwrap(), [original]);
    let choice = opened.file_placements[0].older_copy.as_ref().expect("older selection must be available for review");
    assert_eq!(store.draft_attachments(std::slice::from_ref(choice)).unwrap(), [older]);
    assert!(opened.file_placements[1].older_copy.is_none());
    assert_eq!(store.resume_draft(draft.id, |_| unreachable!()).unwrap().unwrap().content, opened);
}

#[test]
fn a_failed_undo_release_keeps_one_stopped_copy_for_manual_retry() {
    let (store, account, _) = setup();
    {
        let conn = store.conn();
        conn.create_scalar_function("slow_first_write", 0, FunctionFlags::SQLITE_UTF8, |_| {
            std::thread::sleep(std::time::Duration::from_millis(75));
            Ok(0)
        })
        .unwrap();
        conn.execute_batch(
            "CREATE TEMP TRIGGER slow_outbox AFTER INSERT ON outbox BEGIN SELECT slow_first_write(); END;
             CREATE TEMP TRIGGER reject_undo BEFORE UPDATE OF state ON outbox
             WHEN OLD.state = 'stopped' AND NEW.state = 'waiting'
             BEGIN SELECT raise(ABORT, 'no room'); END;",
        )
        .unwrap();
    }
    for subject in ["First", "Second"] {
        let draft = OutgoingDraft {
            send_at: Some(chrono::Utc::now().timestamp_millis() + 5_000),
            undo_delay: true,
            ..outgoing(subject)
        };
        let id = store.outbox_add(account, &draft, None).unwrap();
        let item = store.outbox_get(id).unwrap().unwrap();
        assert_eq!(item.state, OutboxState::Stopped);
        assert_eq!(item.draft.subject, subject);
        assert!(item.last_error.as_deref().unwrap().contains("undo timer"));
    }
    assert_eq!(store.outbox_count().unwrap(), 2);
    assert!(store.outbox_due(i64::MAX).unwrap().is_empty());

    store.conn().execute_batch("DROP TRIGGER reject_undo").unwrap();
    let id = store.outbox_list().unwrap()[0].id;
    assert!(store.outbox_retry_now(id).unwrap());
    assert_eq!(store.outbox_due(0).unwrap()[0].id, id);
}

#[test]
fn an_undo_deadline_is_shared_and_survives_reopening_the_outbox() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("undo.db");
    let store = Store::open(&path, &test_key()).unwrap();
    let window = Store::open(&path, &test_key()).unwrap();
    assert!(!store.same_connection(&window));
    let account = store.insert_account(&sample_config("undo@example.org")).unwrap();
    let draft = OutgoingDraft {
        send_at: Some(chrono::Utc::now().timestamp_millis() + 5_000),
        undo_delay: true,
        ..outgoing("Undo")
    };
    let id = store.outbox_add(account, &draft, None).unwrap();
    let deadline = store.outbox_get(id).unwrap().unwrap().send_at;
    assert_eq!(window.outbox_get(id).unwrap().unwrap().send_at, deadline);
    assert!(!window.outbox_claim(id).unwrap(), "the parked row cannot be claimed");
    assert_eq!(store.outbox_hurry(account, true).unwrap(), 1);
    assert_eq!(window.outbox_next_due().unwrap(), Some(deadline));
    assert!(window.outbox_due(deadline - 1).unwrap().is_empty());
    drop(window);
    drop(store);

    // Reopening between release and recording the deadline must still give
    // the message time for Undo, rather than make it due at startup.
    let store = Store::open(&path, &test_key()).unwrap();
    let reopened = chrono::Utc::now().timestamp_millis();
    let until = store.outbox_next_due().unwrap().unwrap();
    assert!(until >= reopened + 4_900);
    assert!(store.outbox_due(until - 1).unwrap().is_empty());
    store.outbox_persist_undo_delays().unwrap();
    drop(store);

    let store = Store::open(&path, &test_key()).unwrap();
    assert_eq!(store.outbox_next_due().unwrap(), Some(until));
    assert_eq!(store.outbox_due(until).unwrap()[0].id, id);
}
