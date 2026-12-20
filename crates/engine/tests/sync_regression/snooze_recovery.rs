//! Snoozes and undelivered Inbox actions across deletions and UIDVALIDITY changes.

use super::*;
use rustle_domain::{Rule, RuleAction, RuleField};

fn copy(s: &Setup, folder: &str, cc: &str) -> u32 {
    let source = format!(
        "From: sender@example.org\r\nTo: me@example.com\r\nCc: {cc}@example.org\r\n\
         Subject: Copy\r\nMessage-ID: <copy@example.org>\r\n\r\nFor {cc}\r\n"
    );
    let uid = s.server.deliver_with_raw(folder, "Copy", "sender@example.org", 100, source.into_bytes());
    s.server.set_flags(folder, uid, Flags { seen: true, ..Default::default() });
    uid
}

#[tokio::test]
async fn stale_back_now_after_deletion_leaves_the_other_timer_alone() {
    let s = setup();
    copy(&s, "INBOX", "a");
    copy(&s, "INBOX", "a");
    s.sync().await;
    let mail = s.store.list_messages(s.inbox().id, 2, 0).unwrap();
    s.store.snooze(&[mail[0].id, mail[1].id], 500).unwrap();
    let (row, until) = s.store.snoozed().unwrap().remove(0);
    s.server.expunge("INBOX", row.uid);
    assert_eq!(s.sync().await.removed_messages, 1);
    let remaining = s.store.snoozed().unwrap().remove(0).0.id;

    assert_eq!(s.store.unsnooze_row(&row, until).unwrap(), None);
    assert!(s.store.message_flags(remaining).unwrap().seen);
    assert_eq!(s.store.take_due_snoozes(until).unwrap(), [remaining]);
}

#[tokio::test]
async fn renumbering_restores_a_wake_still_waiting_for_store() {
    let s = setup();
    let uid = s.server.deliver("INBOX", "Offline", "a@example.org", 100);
    s.server.set_flags("INBOX", uid, Flags { seen: true, ..Default::default() });
    s.sync().await;
    let old = s.first_inbox_message().id;
    s.store.snooze(&[old], 500).unwrap();
    assert_eq!(s.store.take_due_snoozes(500).unwrap(), [old]);
    assert!(s.store.has_pending_wake(old).unwrap());

    s.server.reset_uid_validity("INBOX");
    assert!(s.sync().await.new_mail.is_empty());
    let restored = s.first_inbox_message();
    assert_ne!(restored.id, old);
    assert_eq!(s.store.pending_wakes(s.account.id).unwrap(), [restored.id]);
    assert!(!restored.flags.seen);
    assert!(s.store.take_due_snoozes(501).unwrap().is_empty());
}

#[tokio::test]
async fn renumbering_after_interrupted_sync_keeps_one_rule_and_notice() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.sync().await;
    s.store
        .save_rule(&Rule {
            id: None,
            account: s.account.id,
            field: RuleField::Subject,
            contains: "Invoice".into(),
            action: RuleAction::Flag,
            enabled: true,
        })
        .unwrap();
    s.server.deliver("INBOX", "Invoice", "a@example.org", 1);
    let server = s.server.clone();
    s.server.after_next_uid_list(move || server.reject_login(true));
    s.server.lose_connection_on("Sent", 1);
    let err =
        sync_account(&s.store, &s.server, s.creds.as_ref(), &s.account, &SyncOptions::default()).await.unwrap_err();
    assert!(err.is_auth());
    let old = s.first_inbox_message().id;

    s.server.reject_login(false);
    s.server.reset_uid_validity("INBOX");
    let arrivals = s.sync().await.new_mail;
    let restored = s.first_inbox_message();
    assert_ne!(restored.id, old);
    let (notices, report) = rustle_engine::rules::on_new_mail(&s.store, &s.pool(), s.account.id, arrivals).await;
    assert_eq!(report.acted, 1);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].message, restored.id);
    assert!(s.server.flags("INBOX", restored.uid).unwrap().flagged);
    assert!(s.sync().await.new_mail.is_empty());
}

#[tokio::test]
async fn a_different_cc_cannot_take_a_timer_or_confirm_its_wake() {
    let s = setup();
    copy(&s, "INBOX", "b");
    let original = copy(&s, "INBOX", "a");
    copy(&s, "Sent", "b");
    s.sync().await;
    let mail = s.store.list_messages(s.inbox().id, 2, 0).unwrap();
    let row = mail.iter().find(|m| m.uid == original).unwrap();
    s.store.snooze(&[row.id], 500).unwrap();

    // UID order is preserved here, so the copy with a different Cc arrives first.
    s.server.reset_uid_validity("INBOX");
    s.sync().await;
    let (restored, until) = s.store.snoozed().unwrap().remove(0);
    assert_eq!(restored.uid, original);
    assert_eq!(s.store.unsnooze_row(row, until).unwrap(), Some(restored.id));
    let other = s.store.list_messages(folder_id(&s, "Sent"), 1, 0).unwrap()[0].id;
    s.store.apply_label_flags(&[other], 1, 0).unwrap();
    assert!(s.store.has_pending_wake(restored.id).unwrap());
    assert!(!s.store.message_flags(restored.id).unwrap().seen);
}

#[tokio::test]
async fn renumbering_finds_the_snooze_before_the_initial_window() {
    let s = setup();
    let oldest = s.server.deliver("INBOX", "Oldest", "a@example.org", 1);
    s.sync().await;
    s.store.snooze(&[s.first_inbox_message().id], 500).unwrap();
    for date in 2..=2001 {
        s.server.deliver("INBOX", "Newer", "b@example.org", date);
    }
    s.server.reset_uid_validity("INBOX");
    assert!(s.sync().await.new_mail.is_empty());
    let due = s.store.take_due_snoozes(500).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(s.store.message_summary(due[0]).unwrap().unwrap().uid, oldest);
    assert!(s.store.take_due_snoozes(501).unwrap().is_empty());
}

#[tokio::test]
async fn renumbering_restores_a_unique_delivery_without_message_id() {
    let s = setup();
    s.server.deliver_without_id("INBOX", "Receipt", "a@example.org", 100);
    s.sync().await;
    let row = s.first_inbox_message();
    assert!(row.message_id_header.is_none());
    s.store.snooze(&[row.id], 500).unwrap();

    s.server.reset_uid_validity("INBOX");
    s.sync().await;
    let due = s.store.take_due_snoozes(500).unwrap();
    assert_eq!(due.len(), 1);
    assert_ne!(due[0], row.id);
    assert_eq!(due[0], s.first_inbox_message().id);
    assert!(s.store.has_pending_wake(due[0]).unwrap());
}

#[tokio::test]
async fn an_unchanged_folder_keeps_recovering_one_older_page_at_a_time() {
    let s = setup();
    let options = SyncOptions { initial_window: 2, ..Default::default() };
    let oldest = s.server.deliver("INBOX", "Oldest", "a@example.org", 1);
    s.sync_with(&options).await;
    s.store.snooze(&[s.first_inbox_message().id], 500).unwrap();
    for date in 2..=9 {
        s.server.deliver("INBOX", "Newer", "b@example.org", date);
    }

    s.server.reset_uid_validity("INBOX");
    s.server.take_headers_fetched();
    for count in [4, 2, 2, 1] {
        assert!(s.sync_with(&options).await.new_mail.is_empty());
        assert_eq!(s.server.take_headers_fetched(), count);
    }
    let due = s.store.take_due_snoozes(500).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(s.store.message_summary(due[0]).unwrap().unwrap().uid, oldest);
}

#[tokio::test]
async fn a_missing_message_id_does_not_allow_guessing_between_copies() {
    let s = setup();
    s.server.deliver_without_id("INBOX", "Receipt", "a@example.org", 100);
    s.sync().await;
    s.store.snooze(&[s.first_inbox_message().id], 500).unwrap();
    s.server.deliver_without_id("INBOX", "Receipt", "a@example.org", 100);
    s.server.reset_uid_validity("INBOX");
    s.sync().await;
    assert!(s.store.take_due_snoozes(500).unwrap().is_empty());
    assert_eq!(s.store.count_messages(s.inbox().id).unwrap(), 2);
}

#[tokio::test]
async fn replacing_a_timer_mid_rebuild_prevents_the_old_timer_from_returning() {
    let s = setup();
    s.server.add_folder("Work", None);
    for date in 1..=2499 {
        s.server.deliver("Work", "Old mail", "a@example.org", date);
    }
    let untouched = s.server.deliver_without_id("Work", "Unchanged timer", "a@example.org", 2500);
    let replaced = s.server.deliver_without_id("Work", "Replaced timer", "a@example.org", 2501);
    s.sync().await;
    let folder = folder_id(&s, "Work");
    let mails = s.store.list_messages(folder, 2, 0).unwrap();
    let ids: Vec<_> = mails.iter().map(|m| m.id).collect();
    s.store.snooze(&ids, 500).unwrap();

    s.server.reset_uid_validity("Work");
    s.sync().await;
    assert_eq!(s.store.count_messages(folder).unwrap(), 2500);
    assert!(s.store.has_pending_folder_actions(folder).unwrap());
    let rebuilt = s.store.list_messages(folder, 2, 0).unwrap();
    let row = rebuilt.iter().find(|m| m.uid == replaced).unwrap();
    assert!(row.message_id_header.is_none());
    assert!(!ids.contains(&row.id));

    s.store.snooze(&[row.id], 1000).unwrap();
    assert_eq!(s.store.unsnooze_row(row, 1000).unwrap(), Some(row.id));
    s.sync().await;

    assert!(!s.store.has_pending_folder_actions(folder).unwrap());
    assert_eq!(s.store.message_folder_and_snooze(row.id).unwrap(), Some((folder, false)));
    let (control, until) = s.store.snoozed().unwrap().remove(0);
    assert_eq!((control.uid, until), (untouched, 500));
}

async fn recover_across_a_page_boundary(wake: bool) {
    let s = setup();
    let duplicate = |body: &str| {
        let raw = format!(
            "From: sender@example.org\r\nTo: me@example.com\r\nCc: audit@example.org\r\n\
             Subject: Copy\r\nMessage-ID: <copy@example.org>\r\n\r\n{body}\r\n"
        );
        let uid = s.server.deliver_with_raw("INBOX", "Copy", "sender@example.org", 100, raw.into_bytes());
        s.server.set_flags("INBOX", uid, Flags { seen: true, ..Default::default() });
        uid
    };
    let original = duplicate("Body A");
    s.sync().await;
    let old = s.first_inbox_message().id;
    s.store.snooze(&[old], 500).unwrap();
    if wake {
        assert_eq!(s.store.take_due_snoozes(500).unwrap(), [old]);
    }
    // A lands below the initial and extra recovery pages, B in the first page.
    for date in 101..=2599 {
        s.server.deliver("INBOX", "Other mail", "a@example.org", date);
    }
    let other = duplicate("Body B");

    s.server.reset_uid_validity("INBOX");
    s.sync().await;
    let inbox = s.inbox().id;
    let mut rows = s.store.list_messages(inbox, 2500, 0).unwrap();
    assert!(!rows.iter().any(|m| m.uid == original));
    // A wrongly attached timer hides the copy, so also look in the Snoozed view.
    rows.extend(s.store.snoozed().unwrap().into_iter().map(|(m, _)| m));
    let b = rows.iter().find(|m| m.uid == other).unwrap();
    let pool = s.pool();
    pool.fetch_body(b.id).await.unwrap();
    let body = s.store.get_body(b.id).unwrap().unwrap();
    assert!(String::from_utf8_lossy(&body).contains("Body B"));
    assert_eq!(s.store.message_folder_and_snooze(b.id).unwrap(), Some((inbox, false)));
    assert!(s.store.message_flags(b.id).unwrap().seen);
    assert!(!s.store.has_pending_wake(b.id).unwrap());

    s.sync().await;
    let rows = s.store.list_messages(inbox, 2501, 0).unwrap();
    let a = rows.iter().find(|m| m.uid == original).unwrap();
    pool.fetch_body(a.id).await.unwrap();
    let body = s.store.get_body(a.id).unwrap().unwrap();
    assert!(String::from_utf8_lossy(&body).contains("Body A"));
    assert!(s.store.snoozed().unwrap().is_empty());
    assert!(s.store.pending_wakes(s.account.id).unwrap().is_empty());
    assert!(s.store.message_flags(a.id).unwrap().seen);
    assert!(s.store.message_flags(b.id).unwrap().seen);
}

#[tokio::test]
async fn a_timer_waits_for_matching_deliveries_beyond_the_first_pages() {
    recover_across_a_page_boundary(false).await;
}

#[tokio::test]
async fn an_unconfirmed_wake_waits_for_matching_deliveries_beyond_the_first_pages() {
    recover_across_a_page_boundary(true).await;
}

#[tokio::test]
async fn a_timer_survives_renumbering_in_trash_and_junk() {
    let s = setup();
    for (path, role) in [("Trash", FolderRole::Trash), ("Junk", FolderRole::Junk)] {
        s.server.add_folder(path, Some(role));
        let uid = s.server.deliver(path, "Snoozed here", "a@example.org", 100);
        s.sync().await;
        let folder = folder_id(&s, path);
        let old = s.store.list_messages(folder, 1, 0).unwrap()[0].id;
        s.store.snooze(&[old], 500).unwrap();

        s.server.reset_uid_validity(path);
        s.sync().await;
        let mut restored = s.store.snoozed().unwrap();
        assert_eq!(restored.len(), 1, "expected exactly one restored timer in {path}");
        let (row, until) = restored.remove(0);
        assert_ne!(row.id, old);
        assert_eq!((row.folder_id, row.uid, until), (folder, uid, 500));
        assert_eq!(s.store.take_due_snoozes(500).unwrap(), [row.id]);
    }
}
