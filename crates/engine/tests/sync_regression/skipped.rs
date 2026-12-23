//! Regression tests for paperclips, conversation linking, and skipping unchanged folders.

use super::*;

const MAIL_WITH_FILE: &[u8] = b"From: billing@example.com\r\nSubject: Invoice\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nSee attached\r\n--b\r\nContent-Type: application/pdf; name=\"inv.pdf\"\r\nContent-Disposition: attachment; filename=\"inv.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n--b--\r\n";

fn paperclips(s: &Setup) -> Vec<(String, bool)> {
    s.store.list_messages(s.inbox().id, 10, 0).unwrap().into_iter().map(|m| (m.subject, m.has_attachments)).collect()
}

/// Review finding: the message list did not show which mail has a file attached.
#[tokio::test]
async fn mail_with_a_file_gets_a_paperclip_from_its_headers_alone() {
    let s = setup();
    s.server.deliver("INBOX", "Plain", "a@example.com", 100);
    s.server.deliver_with_raw("INBOX", "Invoice", "billing@example.com", 200, MAIL_WITH_FILE.to_vec());
    s.sync().await;
    assert_eq!(paperclips(&s), [("Invoice".to_string(), true), ("Plain".to_string(), false)]);
    assert_eq!(s.server.raw_fetch_count(), 0, "no message was downloaded for it");
}

/// Mail stored by a version without paperclips gets its marks on the next sync:
/// one look at the headers per folder, and never again.
#[tokio::test]
async fn mail_stored_before_paperclips_existed_is_marked_once() {
    let s = setup();
    s.server.deliver("INBOX", "Plain", "a@example.com", 100);
    s.server.deliver_with_raw("INBOX", "Invoice", "billing@example.com", 200, MAIL_WITH_FILE.to_vec());
    // The store as the older version left it: the mail is there, without marks.
    let inbox = s.store.upsert_folder(s.account.id, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let old = |uid, subject: &str, date| rustle_domain::MessageHeaders {
        uid,
        subject: subject.into(),
        from: None,
        to: vec![],
        cc: Vec::new(),
        date,
        flags: Flags::default(),
        size: 1,
        message_id_header: None,
        has_attachments: false,
        references: Vec::new(),
    };
    s.store.upsert_messages(inbox, &[old(1, "Plain", 100), old(2, "Invoice", 200)]).unwrap();
    assert_eq!(paperclips(&s), [("Invoice".to_string(), false), ("Plain".to_string(), false)]);

    s.sync().await;
    assert_eq!(paperclips(&s), [("Invoice".to_string(), true), ("Plain".to_string(), false)]);
    assert_eq!(s.server.take_headers_fetched(), 2, "the two stored messages, once");

    // The marks are our own notes: the folder still counts as unchanged, and nothing is asked again.
    let again = s.sync().await;
    assert_eq!(again.unchanged_folders, 2);
    assert_eq!(s.server.take_headers_fetched(), 0);

    // New mail only costs its own headers.
    s.server.deliver("INBOX", "New", "a@example.com", 300);
    s.sync().await;
    assert_eq!(s.server.take_headers_fetched(), 1);
}

fn reply_raw(subject: &str, own: &str, answers: &str) -> Vec<u8> {
    let links = if answers.is_empty() { String::new() } else { format!("References: {answers}\r\n") };
    format!("From: a@example.com\r\nSubject: {subject}\r\nMessage-ID: {own}\r\n{links}\r\nHello\r\n").into_bytes()
}

/// (subject, conversation number) of the Inbox mail, oldest first.
fn conversations(s: &Setup) -> Vec<(String, i64)> {
    let mut all = s.store.list_messages(s.inbox().id, 50, 0).unwrap();
    all.sort_by_key(|m| m.uid);
    all.into_iter().map(|m| (m.subject, m.thread)).collect()
}

/// Review: no conversation view. Mail that answers each other gets the same
/// conversation number, from the headers the sync reads anyway.
#[tokio::test]
async fn replies_end_up_in_the_conversation_of_the_mail_they_answer() {
    let s = setup();
    s.server.deliver_with_raw("INBOX", "Offerte", "a@example.com", 100, reply_raw("Offerte", "<a@x>", ""));
    s.server.deliver("INBOX", "Other", "b@example.com", 150);
    s.server.deliver_with_raw("INBOX", "Re: Offerte", "a@example.com", 200, reply_raw("Re: Offerte", "<b@x>", "<a@x>"));
    s.sync().await;
    let c = conversations(&s);
    assert_eq!(c[0].1, c[2].1, "{c:?}");
    assert_ne!(c[1].1, c[0].1);

    // A later answer joins on the next sync.
    s.server.deliver_with_raw(
        "INBOX",
        "RE: Offerte",
        "a@example.com",
        300,
        reply_raw("RE: Offerte", "<c@x>", "<a@x> <b@x>"),
    );
    s.sync().await;
    let c = conversations(&s);
    assert_eq!(c[3].1, c[0].1);
}

/// Mail stored by a version without conversations is linked on the next sync, with
/// the same single look at the headers that adds the paperclip marks.
#[tokio::test]
async fn mail_stored_before_conversations_existed_is_linked_once() {
    let s = setup();
    s.server.deliver_with_raw("INBOX", "Plan", "a@example.com", 100, reply_raw("Plan", "<a@x>", ""));
    s.server.deliver_with_raw("INBOX", "Re: Plan", "a@example.com", 200, reply_raw("Re: Plan", "<b@x>", "<a@x>"));
    // The store as the older version left it: the mail is there, nothing known about replies.
    let inbox = s.store.upsert_folder(s.account.id, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let old = |uid, subject: &str, date| rustle_domain::MessageHeaders {
        uid,
        subject: subject.into(),
        from: None,
        to: vec![],
        cc: Vec::new(),
        date,
        flags: Flags::default(),
        size: 1,
        message_id_header: None,
        has_attachments: false,
        references: Vec::new(),
    };
    s.store.upsert_messages(inbox, &[old(1, "Plan", 100), old(2, "Re: Plan", 200)]).unwrap();
    let before = conversations(&s);
    assert_ne!(before[0].1, before[1].1);

    s.sync().await;
    let after = conversations(&s);
    assert_eq!(after[0].1, after[1].1);
    assert_eq!(s.server.take_headers_fetched(), 2, "the two stored messages, once, for paperclips and links together");

    let again = s.sync().await;
    assert_eq!(again.unchanged_folders, 2, "linking is no change on the server");
    assert_eq!(s.server.take_headers_fetched(), 0);
    assert_eq!(conversations(&s), after);
}

/// Review finding: every sync asked the server for all UIDs and all flags of
/// every folder, also when nothing had changed.
#[tokio::test]
async fn a_folder_where_nothing_changed_is_not_read_again() {
    let s = setup();
    for i in 0..3 {
        s.server.deliver("INBOX", "Hello", "a@example.com", 100 + i);
    }
    let first = s.sync().await;
    assert_eq!((first.folders, first.unchanged_folders, first.new_messages), (2, 0, 3));
    s.server.take_sync_work();

    let second = s.sync().await;
    assert_eq!((second.folders, second.unchanged_folders), (2, 2));
    assert_eq!(s.server.take_sync_work(), (0, 0, 0), "no UID list, no flags, no searches");

    // New mail in one folder: only that folder is read.
    s.server.deliver("INBOX", "New", "a@example.com", 500);
    let third = s.sync().await;
    assert_eq!((third.unchanged_folders, third.new_messages), (1, 1));
    assert_eq!(s.server.take_sync_work(), (1, 1, 0));
    assert_eq!(s.store.count_messages(s.inbox().id).unwrap(), 4);

    // Mail deleted on the server is noticed too.
    let gone = s.server.uids("INBOX")[0];
    s.server.expunge("INBOX", gone);
    assert_eq!(s.sync().await.removed_messages, 1);
}

#[tokio::test]
async fn a_flag_changed_on_another_device_is_still_picked_up() {
    let s = setup();
    let uid = s.server.deliver("INBOX", "Hello", "a@example.com", 100);
    s.sync().await;
    s.sync().await;
    s.server.set_flags("INBOX", uid, Flags { seen: true, ..Default::default() });
    let r = s.sync().await;
    assert_eq!((r.flag_changes, r.unchanged_folders), (1, 1), "INBOX is read again, Sent is skipped");
    assert_eq!(s.inbox().unread, 0);
}

/// Servers without CONDSTORE (Outlook) cannot say whether flags changed. The
/// sync then asks which mail is unread and which is flagged instead of
/// fetching the flags of every message.
#[tokio::test]
async fn without_modseq_read_and_flagged_follow_the_server_cheaply() {
    let s = setup();
    s.server.without_modseq(true);
    let a = s.server.deliver("INBOX", "A", "a@example.com", 100);
    let b = s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    s.server.take_sync_work();

    s.server.set_flags("INBOX", a, Flags { seen: true, ..Default::default() });
    s.server.set_flags("INBOX", b, Flags { flagged: true, ..Default::default() });
    let r = s.sync().await;
    assert_eq!((r.unchanged_folders, r.flag_changes), (2, 2));
    assert_eq!(s.server.take_sync_work(), (0, 1, 0), "one flags question for INBOX, nothing for the empty Sent");
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let flags = |subject: &str| msgs.iter().find(|m| m.subject == subject).unwrap().flags;
    assert!(flags("A").seen && !flags("A").flagged);
    assert!(!flags("B").seen && flags("B").flagged);

    // And back again.
    s.server.set_flags("INBOX", a, Flags::default());
    assert_eq!(s.sync().await.flag_changes, 1);
    assert_eq!(s.inbox().unread, 2);
    // Nothing changed: nothing is written.
    assert_eq!(s.sync().await.flag_changes, 0);
}

/// The mark only holds while this computer's copy is untouched. A change made
/// here (for example a delete that the server then refused) must be checked
/// against the server on the next sync, even if the server itself did not change.
#[tokio::test]
async fn a_change_made_here_makes_the_next_sync_look_again() {
    let s = setup();
    let uid = s.server.deliver("INBOX", "Hello", "a@example.com", 100);
    s.sync().await;
    assert_eq!(s.sync().await.unchanged_folders, 2);

    s.store.delete_uids(s.inbox().id, &[uid]).unwrap();
    let r = s.sync().await;
    assert_eq!((r.unchanged_folders, r.new_messages), (1, 1), "the message comes back");

    let id = s.first_inbox_message().id;
    s.store.set_message_flags(id, Flags { seen: true, ..Default::default() }).unwrap();
    let r = s.sync().await;
    assert_eq!(r.unchanged_folders, 1, "INBOX is read again");
    // For a short while a flag set here wins over the server: the change may still
    // be on its way there (see a_flag_set_here_is_not_flipped_back_by_a_sync_that_read_the_old_flags).
    assert_eq!((r.flag_changes, s.inbox().unread), (0, 0));

    // That while over (here: no while at all), the server's flags count again. The
    // sync before must not have marked INBOX as seen, or it would be skipped now.
    let later = SyncOptions { local_flags_seconds: 0, ..Default::default() };
    let r = s.sync_with(&later).await;
    assert_eq!((r.unchanged_folders, r.flag_changes, s.inbox().unread), (1, 1, 1), "the server's unread counts");
    assert_eq!(s.sync().await.unchanged_folders, 2, "and then INBOX is skipped again");
}

/// Review finding: a flag kept from a change made here must not leave the folder
/// marked as seen, also on servers that cannot report flag changes (no CONDSTORE).
#[tokio::test]
async fn a_kept_local_flag_is_looked_at_again_without_condstore() {
    let s = setup();
    s.server.without_modseq(true);
    s.server.deliver("INBOX", "Hello", "a@example.com", 100);
    s.sync().await;
    let id = s.first_inbox_message().id;
    s.store.set_message_flags(id, Flags { seen: true, ..Default::default() }).unwrap();
    s.sync().await;
    assert_eq!(s.inbox().unread, 0, "kept for a short while");
    let later = SyncOptions { local_flags_seconds: 0, ..Default::default() };
    s.sync_with(&later).await;
    assert_eq!(s.inbox().unread, 1, "then the server's unread counts");
}

#[tokio::test]
async fn skipping_unchanged_folders_can_be_turned_off() {
    let s = setup();
    s.server.deliver("INBOX", "Hello", "a@example.com", 100);
    let opts = SyncOptions { skip_unchanged: false, ..Default::default() };
    s.sync_with(&opts).await;
    s.server.take_sync_work();
    let r = s.sync_with(&opts).await;
    assert_eq!(r.unchanged_folders, 0);
    assert_eq!(s.server.take_sync_work(), (2, 1, 0), "both folders listed, INBOX flags fetched");
    // Turning it on later starts with one full look, then skips.
    assert_eq!(s.sync().await.unchanged_folders, 0);
    assert_eq!(s.sync().await.unchanged_folders, 2);
}

#[tokio::test]
async fn a_large_drafts_folder_without_modseq_tracks_late_deletions_and_restores() {
    let s = setup();
    s.server.add_folder("Drafts", Some(FolderRole::Drafts));
    s.server.without_modseq(true);
    s.server.without_uidplus(true);
    let old = s.server.deliver("Drafts", "Old copy", "me@example.com", 0);
    for date in 1..=500 {
        s.server.deliver("Drafts", "Other draft", "me@example.com", date);
    }
    s.sync().await;
    let drafts = folder_id(&s, "Drafts");
    assert_eq!(s.store.count_messages(drafts).unwrap(), 501);
    s.server.take_sync_work();

    s.server.set_flags("Drafts", old, Flags { deleted: true, ..Default::default() });
    assert_eq!(s.sync().await.flag_changes, 1);
    assert_eq!(s.store.count_messages(drafts).unwrap(), 500);
    assert!(s.store.list_uids(drafts).unwrap().contains(&old), "keep tracking the UID");
    assert_eq!(s.server.take_sync_work().0, 0, "no UID rescan");

    s.server.set_flags("Drafts", old, Flags::default());
    assert_eq!(s.sync().await.flag_changes, 1);
    assert_eq!(s.store.count_messages(drafts).unwrap(), 501);
}

/// Review 23 Dec 2026 (PROTOCOL-R3-1): subjects stored by a version that could not read
/// their character set stayed garbled, also once the program could. They are read again,
/// once, and only those.
#[tokio::test]
async fn garbled_subjects_stored_earlier_are_read_again_once() {
    let s = setup();
    s.server.deliver("INBOX", "Plain", "a@example.com", 100);
    s.server.deliver("INBOX", "请看发票", "a@example.com", 200);
    s.server.deliver("INBOX", "請求書", "a@example.com", 300);
    // The store as the older version left it.
    let inbox = s.store.upsert_folder(s.account.id, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let old = |uid, subject: &str, date| rustle_domain::MessageHeaders {
        uid,
        subject: subject.into(),
        from: Some(rustle_domain::Address { name: None, email: "a@example.com".into() }),
        to: vec![],
        cc: Vec::new(),
        date,
        flags: Flags::default(),
        size: 1,
        message_id_header: None,
        has_attachments: false,
        references: Vec::new(),
    };
    let garbled = [old(1, "Plain", 100), old(2, "\u{fffd}\u{fffd}", 200), old(3, "$@ASNa= (B", 300)];
    s.store.upsert_messages(inbox, &garbled).unwrap();
    // Paperclips and conversations are old news here: only the subjects are left to do.
    s.store.set_attachment_marks(inbox, &[]).unwrap();
    s.store.set_thread_links(inbox, &[]).unwrap();
    let subjects =
        || s.store.list_messages(s.inbox().id, 10, 0).unwrap().into_iter().map(|m| m.subject).collect::<Vec<_>>();

    s.sync().await;
    assert_eq!(subjects(), ["請求書", "请看发票", "Plain"]);
    assert_eq!(s.server.take_headers_fetched(), 2, "only the garbled ones");
    assert_eq!(s.store.garbled_headers(inbox).unwrap(), None, "the folder is done");

    s.server.deliver("INBOX", "A mark \u{fffd} that the sender wrote", "a@example.com", 400);
    s.sync().await;
    s.server.take_headers_fetched();
    s.sync().await;
    assert_eq!(s.server.take_headers_fetched(), 0, "not asked again and again");
}
