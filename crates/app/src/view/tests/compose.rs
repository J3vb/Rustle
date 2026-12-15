//! Writing mail: checks the compose screen makes before a message goes out.

use super::*;
use crate::compose::FORGOT_ATTACHMENT;

/// Feature list: "Forgotten attachment warning".
#[gpui::test]
fn send_waits_once_when_the_text_mentions_a_missing_attachment(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| c.set_body_for_test("The plan is attached.", cx));
    cx.simulate_keystrokes("ctrl-enter");
    assert!(rec.take().is_empty(), "held back the first time");
    assert_eq!(compose.read_with(cx, |c, _| c.error.clone()).as_deref(), Some(FORGOT_ATTACHMENT));
    assert!(cx.debug_bounds("compose-error").is_some());

    // Adding a file takes the warning away; the mail then goes out at once.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("plan.pdf");
    std::fs::write(&file, b"%PDF").unwrap();
    compose.update(cx, |c, cx| c.add_files([file.clone()], cx));
    assert_eq!(compose.read_with(cx, |c, _| c.error.clone()), None);
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => assert_eq!(draft.files, [file]),
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn a_second_send_goes_out_without_the_attachment(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| c.set_body_for_test("Zie bijlage.", cx));
    cx.simulate_keystrokes("ctrl-enter");
    assert!(rec.take().is_empty());
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => assert_eq!(draft.body, "Zie bijlage."),
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn mail_without_attachment_words_is_sent_at_once(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| c.set_body_for_test("See you at noon.", cx));
    cx.simulate_keystrokes("ctrl-enter");
    assert_eq!(rec.take().len(), 1);
}

#[gpui::test]
fn a_reply_to_a_subject_about_an_attachment_is_not_held(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let acc = store.list_accounts().unwrap()[0].id;
    let inbox = store.list_folders(acc).unwrap().into_iter().find(|f| f.role == Some(FolderRole::Inbox)).unwrap().id;
    let invoice = MessageHeaders {
        uid: 99,
        subject: "Invoice attached".into(),
        from: Some(Address { name: None, email: "shop@example.be".into() }),
        to: Vec::new(),
        date: 1_798_000_000,
        flags: Flags::default(),
        size: 100,
        message_id_header: None,
        has_attachments: false,
        references: Vec::new(),
    };
    store.upsert_messages(inbox, &[invoice]).unwrap();
    let (view, rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("down");
    rec.take();
    cx.simulate_keystrokes("ctrl-r");
    let compose = compose_of(&view, cx).expect("reply opened");
    assert_eq!(compose.read_with(cx, |c, cx| c.fields(cx).2), "Re: Invoice attached");
    cx.simulate_input("Paid, thanks.");
    cx.simulate_keystrokes("ctrl-enter");
    assert!(matches!(&rec.take()[..], [Command::Send { .. }]));
}

#[gpui::test]
fn a_change_after_the_warning_checks_again(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| c.set_body_for_test("Plan attached.", cx));
    cx.simulate_keystrokes("ctrl-enter");
    assert!(rec.take().is_empty());
    // The text changes: the old warning goes, and the next Send checks again.
    compose.update(cx, |c, cx| c.set_body_for_test("Plan attached!", cx));
    assert_eq!(compose.read_with(cx, |c, _| c.error.clone()), None);
    cx.simulate_keystrokes("ctrl-enter");
    assert!(rec.take().is_empty(), "warned again");
}
