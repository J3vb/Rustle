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
