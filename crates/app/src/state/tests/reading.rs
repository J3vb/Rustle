//! Opening a mail: fetching the body, read marks, flags, and the paperclip.

use super::*;

#[test]
fn opening_uncached_unread_message_fetches_and_marks_read() {
    let (store, ..) = store_with_mail();
    let mut s = MailState::new(store);
    s.select_message(0);
    let id = s.selected().unwrap().id;
    let cmds = s.open_selected();
    assert_eq!(cmds, vec![Command::FetchBody(id)]);
    assert_eq!(s.body, BodyView::Loading(id));
    assert_eq!(s.read_later, Some(id), "read after a moment, not right away");
    assert!(!s.selected().unwrap().flags.seen);
    assert!(s.mark_read_if_still_open(id).is_empty(), "still downloading");
    s.store().save_body(id, b"Subject: s2\r\n\r\nHello there\r\n").unwrap();
    s.apply_event(&Event::BodyReady { message: id });
    let cmds = s.mark_read_if_still_open(id);
    assert!(matches!(cmds[..], [Command::SetFlags { change: FlagChange { seen: Some(true), .. }, .. }]));
    assert!(s.selected().unwrap().flags.seen);
    assert_eq!(s.total_unread(), 1, "unread count drops right away");
    // Opening it again does not fetch or mark again.
    assert!(s.open_selected().is_empty());
    assert!(s.mark_read_if_still_open(id).is_empty());
}

/// Test report: arrowing through the list marked every message read.
#[test]
fn message_left_quickly_stays_unread() {
    let (store, ..) = store_with_mail();
    let mut s = MailState::new(store);
    s.select_message(0);
    s.open_selected();
    let first = s.read_later.unwrap();
    s.select_message(1);
    s.open_selected();
    assert!(s.mark_read_if_still_open(first).is_empty(), "already moved on");
    assert!(!s.messages[0].flags.seen);
}

#[test]
fn cached_body_shows_without_fetching() {
    let (store, ..) = store_with_mail();
    let mut s = MailState::new(store.clone());
    s.select_message(0);
    let id = s.selected().unwrap().id;
    store.save_body(id, b"Subject: s2\r\n\r\nHello there\r\n").unwrap();
    let cmds = s.open_selected();
    assert!(!cmds.contains(&Command::FetchBody(id)));
    match &s.body {
        BodyView::Ready(i, b) => assert!(*i == id && b.text.contains("Hello there")),
        other => panic!("{other:?}"),
    }
}

#[test]
fn body_events_only_apply_to_the_message_on_screen() {
    let (store, ..) = store_with_mail();
    let mut s = MailState::new(store.clone());
    s.select_message(0);
    let first = s.selected().unwrap().id;
    s.open_selected();
    s.select_message(1);
    let second = s.selected().unwrap().id;
    s.open_selected();
    store.save_body(first, b"Subject: a\r\n\r\nfirst\r\n").unwrap();
    s.apply_event(&Event::BodyReady { message: first });
    assert_eq!(s.body, BodyView::Loading(second), "late answer for the old message is ignored");
    s.apply_event(&Event::BodyFailed { message: second, error: "offline".into() });
    assert_eq!(s.body, BodyView::Failed(second, "offline".into()));
    assert_eq!(s.retry_body(), vec![Command::FetchBody(second)]);
    assert_eq!(s.body, BodyView::Loading(second));
}

#[test]
fn toggles_flip_flags_and_counts() {
    let (store, ..) = store_with_mail();
    let mut s = MailState::new(store);
    s.select_message(0);
    s.toggle_read();
    assert!(s.selected().unwrap().flags.seen);
    assert_eq!(s.total_unread(), 1);
    let cmds = s.toggle_read();
    assert!(matches!(cmds[0], Command::SetFlags { change: FlagChange { seen: Some(false), .. }, .. }));
    assert_eq!(s.total_unread(), 2);
    s.toggle_flag();
    assert!(s.selected().unwrap().flags.flagged);
}

#[test]
fn flags_updated_event_corrects_local_view() {
    let (store, ..) = store_with_mail();
    let mut s = MailState::new(store);
    s.select_message(0);
    let id = s.selected().unwrap().id;
    s.toggle_read();
    // The server refused: the engine reports the real flags back.
    s.apply_event(&Event::FlagsUpdated { message: id, flags: Flags::default() });
    assert!(!s.selected().unwrap().flags.seen);
    assert_eq!(s.total_unread(), 2);
}

const WITH_FILE: &[u8] = b"Subject: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
--b\r\nContent-Type: text/plain\r\n\r\nhi\r\n\
--b\r\nContent-Type: application/pdf; name=\"a.pdf\"\r\nContent-Disposition: attachment; filename=\"a.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n--b--\r\n";
const MIXED_WITHOUT_FILE: &[u8] = b"Subject: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
--b\r\nContent-Type: text/plain\r\n\r\nhi\r\n--b\r\nContent-Type: text/plain\r\n\r\nfooter added by a mailing list\r\n--b--\r\n";

/// The paperclip in the list is a guess from the headers. Opening the mail settles it.
#[test]
fn opening_a_message_corrects_its_paperclip() {
    let (store, _, inbox, _) = store_with_mail();
    store.upsert_messages(inbox, &[MessageHeaders { has_attachments: true, ..headers(3, 30) }]).unwrap();
    let mut s = MailState::new(store.clone());
    s.select_folder(inbox);
    let clips = |s: &MailState| s.messages.iter().map(|m| m.has_attachments).collect::<Vec<_>>();
    assert_eq!(clips(&s), [true, false, false], "newest first: uid 3 was guessed to have a file");

    // Wrong guess one way: a mailing-list footer made it look like a file.
    s.select_message(0);
    store.save_body(s.selected().unwrap().id, MIXED_WITHOUT_FILE).unwrap();
    s.open_selected();
    // Wrong guess the other way: the file only shows once the mail is downloaded.
    s.select_message(1);
    let id = s.selected().unwrap().id;
    s.open_selected();
    store.save_body(id, WITH_FILE).unwrap();
    s.apply_event(&Event::BodyReady { message: id });
    assert_eq!(clips(&s), [false, true, false]);

    // Stored, and a later sync with the same header guess does not undo it.
    store
        .upsert_messages(inbox, &[MessageHeaders { has_attachments: true, ..headers(3, 30) }, headers(2, 20)])
        .unwrap();
    let fresh = MailState::new(store.clone());
    assert_eq!(clips(&fresh), [false, true, false]);
}

#[test]
fn an_auto_read_search_result_stays_open_without_selecting_its_neighbour() {
    let (store, ..) = store_with_mail();
    let mut s = MailState::new(store.clone());
    s.set_search("is:unread");
    let message = s.messages[0].id;
    let next = s.messages[1].id;
    store.save_body(message, b"Subject: test\r\n\r\nKeep this text").unwrap();
    s.select_message(0);
    s.open_selected();
    s.mark_read_if_still_open(message);
    let flags = Flags { seen: true, ..Default::default() };
    store.set_message_flags(message, flags).unwrap();
    s.apply_event(&Event::FlagsUpdated { message, flags });
    s.reload();
    assert_eq!(s.messages[0].id, next);
    assert_eq!(s.selected_message, None);
    assert!(s.toggle_flag().is_empty());
    assert!(s.delete_selected().is_empty());
    assert!(matches!(&s.body, BodyView::Ready(id, b) if *id == message && b.text.contains("Keep this text")));
    s.set_search("is:unread other");
    assert_eq!(s.body, BodyView::Nothing);
}

#[test]
fn a_mail_kept_after_auto_read_leaves_when_deleted() {
    let (store, _, inbox, _) = store_with_mail();
    let mut s = MailState::new(store.clone());
    s.set_quick_filter(rustle_storage::QuickFilter { unread: true, ..Default::default() });
    let message = s.messages[0].id;
    let uid = s.messages[0].uid;
    store.save_body(message, b"Subject: test\r\n\r\nKeep this text").unwrap();
    s.select_message(0);
    s.open_selected();
    s.mark_read_if_still_open(message);
    store.set_message_flags(message, Flags { seen: true, ..Default::default() }).unwrap();
    s.reload();
    assert_eq!(s.reading().unwrap().id, message);
    store.delete_uids(inbox, &[uid]).unwrap();
    s.reload();
    assert_eq!(s.body, BodyView::Nothing);
    assert!(s.reading().is_none());
}

#[test]
fn explicitly_marking_an_unread_result_read_does_not_keep_its_body() {
    for row_button in [false, true] {
        let (store, ..) = store_with_mail();
        let mut s = MailState::new(store.clone());
        s.set_quick_filter(rustle_storage::QuickFilter { unread: true, ..Default::default() });
        let message = s.messages[0].id;
        store.save_body(message, b"Subject: test\r\n\r\nManual").unwrap();
        s.select_message(0);
        s.open_selected();
        let cmds = if row_button { s.toggle_read_at(0) } else { s.toggle_read() };
        assert!(matches!(cmds.as_slice(), [Command::SetFlags { message: id, .. }] if *id == message));
        let flags = Flags { seen: true, ..Default::default() };
        store.set_message_flags(message, flags).unwrap();
        s.reload();
        assert_eq!(s.body, BodyView::Nothing);
        s.apply_event(&Event::FlagsUpdated { message, flags });
        assert!(s.reading().is_none());
        assert!(s.selection().is_empty());
    }
}

#[test]
fn changing_an_unread_query_before_the_read_is_confirmed_drops_the_body() {
    let (store, ..) = store_with_mail();
    let mut s = MailState::new(store.clone());
    s.set_search("is:unread");
    let message = s.messages[0].id;
    store.save_body(message, b"Subject: test\r\n\r\nOld query").unwrap();
    s.select_message(0);
    s.open_selected();
    let flags = Flags { seen: true, ..Default::default() };
    store.set_message_flags(message, flags).unwrap();
    s.set_search("is:unread other");
    assert_eq!(s.body, BodyView::Nothing);
    s.apply_event(&Event::FlagsUpdated { message, flags });
    assert!(s.reading().is_none());
}

#[test]
fn the_read_confirmation_can_also_be_the_first_refresh() {
    let (store, ..) = store_with_mail();
    let mut s = MailState::new(store.clone());
    s.select_message(0);
    let message = s.selected().unwrap().id;
    store.save_body(message, b"Subject: test\r\n\r\nStill here").unwrap();
    s.open_selected();
    s.set_quick_filter(rustle_storage::QuickFilter { unread: true, ..Default::default() });
    let flags = Flags { seen: true, ..Default::default() };
    store.set_message_flags(message, flags).unwrap();
    s.apply_event(&Event::FlagsUpdated { message, flags });
    assert!(s.selection().is_empty());
    assert_eq!(s.reading().map(|m| (m.id, m.flags.seen)), Some((message, true)));
    assert!(s.mark_read_if_still_open(message).is_empty());
}
