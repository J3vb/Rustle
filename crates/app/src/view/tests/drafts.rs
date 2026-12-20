//! Drafts and the outbox: keeping, saving by itself, discarding, changing, deleting.

use super::*;

/// Review finding: there were no drafts. Closing the compose screen lost the message.
#[gpui::test]
fn closing_compose_keeps_a_draft_that_can_be_opened_again_and_sent(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    assert!(cx.debug_bounds("drafts-button").is_none(), "no drafts, no button");
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("tab tab");
    cx.simulate_input("Plans");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("Half a message");
    cx.simulate_keystrokes("escape");
    assert!(compose_of(&view, cx).is_none(), "Esc closes at once, nothing is lost");
    view.read_with(cx, |v, _| assert!(matches!(&v.state.status, Status::Ok(m) if m.starts_with("Kept as a draft"))));
    let drafts = stored_drafts(&view, cx);
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].content.to, "anna@example.be");
    assert_eq!(drafts[0].content.subject, "Plans");
    assert_eq!(drafts[0].content.body, "Half a message");

    // The Drafts button shows the list; a click on the draft opens it as it was.
    let button = center(cx, "drafts-button");
    cx.simulate_click(button, Modifiers::none());
    assert!(cx.debug_bounds("drafts").is_some());
    let row = center(cx, "draft-0");
    cx.simulate_click(row, Modifiers::none());
    let compose = compose_of(&view, cx).expect("draft opened");
    assert_eq!(
        compose.read_with(cx, |c, cx| c.fields(cx)),
        ("anna@example.be".to_string(), String::new(), "Plans".to_string(), "Half a message".to_string())
    );
    assert_eq!(compose.read_with(cx, |c, _| c.draft_id()), Some(drafts[0].id));

    // Closing it again without a change keeps the same single draft.
    cx.simulate_keystrokes("escape");
    assert_eq!(stored_drafts(&view, cx).len(), 1);

    // Open, finish and send: the draft is gone once the mail is sent.
    view.update(cx, |v, cx| v.resume_draft(drafts[0].id, cx));
    cx.run_until_parked();
    let compose = compose_of(&view, cx).expect("draft opened");
    compose.update(cx, |c, cx| c.set_body_for_test("The whole message", cx));
    rec.take(); // the copy for the server's Drafts folder, made on closing
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => {
            assert_eq!(draft.to, vec!["anna@example.be"]);
            assert_eq!(draft.body, "The whole message");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(stored_drafts(&view, cx).len(), 1, "still there while the send is under way");
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(1) }).unwrap();
    cx.run_until_parked();
    assert!(compose_of(&view, cx).is_none());
    assert!(stored_drafts(&view, cx).is_empty());
    assert!(cx.debug_bounds("drafts-button").is_none());
}

/// Review: "Rich text compose. Today: plain text only."
#[gpui::test]
fn bold_text_is_sent_as_html_next_to_the_plain_text_and_a_draft_keeps_it(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("tab tab");
    cx.simulate_input("Plans");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("Hello world");
    cx.simulate_keystrokes("shift-left shift-left shift-left shift-left shift-left");
    assert!(cx.debug_bounds("format-bar").is_some());
    let bold = center(cx, "format-bold");
    cx.simulate_click(bold, Modifiers::none());
    // The cursor is back in the text after the click: typing goes on there.
    cx.simulate_keystrokes("end");
    cx.simulate_input("!");
    cx.simulate_keystrokes("enter");
    let list = center(cx, "format-list");
    cx.simulate_click(list, Modifiers::none());
    cx.simulate_input("milk");

    // Closed and opened again: the draft has the bold part.
    cx.simulate_keystrokes("escape");
    let drafts = stored_drafts(&view, cx);
    assert_eq!(drafts[0].content.body, "Hello world!\n• milk");
    assert_eq!(drafts[0].content.marks, vec![(6, 13, 1)], "\"world!\" and the line end behind it");
    view.update(cx, |v, cx| v.resume_draft(drafts[0].id, cx));
    cx.run_until_parked();
    let compose = compose_of(&view, cx).expect("draft opened");
    assert_eq!(compose.read_with(cx, |c, cx| c.typed(cx).marks.to_saved()), vec![(6, 13, 1)]);

    rec.take(); // the copy for the server's Drafts folder, made on closing
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => {
            assert_eq!(draft.body, "Hello world!\n• milk", "the plain text is what was typed");
            let html = draft.html.as_deref().expect("an HTML version goes along");
            assert!(html.contains("<div>Hello <b>world!</b></div><ul><li>milk</li></ul>"), "{html}");
        }
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn a_mail_without_formatting_is_still_sent_as_plain_text_only(cx: &mut TestAppContext) {
    let (_view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("tab tab tab");
    cx.simulate_input("Just text");
    // Bold switched on and off again without typing leaves no mark.
    cx.simulate_keystrokes("ctrl-b ctrl-b");
    cx.simulate_input(".");
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => {
            assert_eq!(draft.body, "Just text.");
            assert_eq!(draft.html, None);
        }
        other => panic!("{other:?}"),
    }
}

/// Review: "Outbox. Today: a mail that cannot be sent keeps the compose screen busy."
#[gpui::test]
fn sent_mail_waits_in_the_outbox_and_the_window_shows_it(cx: &mut TestAppContext) {
    use rustle_domain::OutboxState;
    use rustle_engine::Kept;
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let store = view.read_with(cx, |v, _| v.state.store().clone());
    assert!(cx.debug_bounds("outbox-button").is_none(), "nothing waits, no button");
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("tab tab");
    cx.simulate_input("Plans");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("See you");
    cx.simulate_keystrokes("ctrl-enter");
    // What the engine does with it: into the outbox, and say so.
    let (account, id) = match &rec.take()[..] {
        [Command::Send { account, draft, source }] => {
            let source = source.as_deref().expect("the compose screen goes along, to change it later");
            assert_eq!((source.to.as_str(), source.subject.as_str()), ("anna@example.be", "Plans"));
            (*account, store.outbox_add(*account, draft, Some(source)).unwrap())
        }
        other => panic!("{other:?}"),
    };
    rec.events.try_send(Event::SendQueued { account, id }).unwrap();
    cx.run_until_parked();
    assert!(compose_of(&view, cx).is_none(), "the screen is free again at once");
    assert!(stored_drafts(&view, cx).is_empty(), "it is in the outbox now, not also a draft");
    view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("Sending…".into())));
    assert!(cx.debug_bounds("outbox-button").is_some());

    // Follow the worker's admission step before advancing to the send attempt.
    let due = store.outbox_next_due().unwrap().unwrap();
    assert!(store.outbox_due(due - 1).unwrap().is_empty());
    assert!(!store.outbox_claim(id).unwrap());
    store.outbox_persist_undo_delays().unwrap();
    assert_eq!(store.outbox_due(due).unwrap()[0].id, id);

    // The server cannot be reached: it stays, and the window says so.
    assert!(store.outbox_claim(id).unwrap());
    store.outbox_failed(id, OutboxState::Waiting, "server: no connection", i64::MAX / 2).unwrap();
    let ev = Event::SendFailed { account, error: "server: no connection".into(), kept: Kept::WillRetry };
    rec.events.try_send(ev).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(
            matches!(&v.state.status, Status::Error(m) if m.contains("waits in the Outbox")),
            "{:?}",
            v.state.status
        )
    });
    let button = center(cx, "outbox-button");
    cx.simulate_click(button, Modifiers::none());
    assert!(cx.debug_bounds("outbox").is_some());
    assert!(cx.debug_bounds("outbox-0").is_some());
    view.read_with(cx, |v, _| {
        assert!(outbox::state_line(&v.outbox[0]).starts_with("Not sent yet: server: no connection."))
    });

    // "Send now" does not wait for the next try.
    let now = center(cx, "outbox-send-0");
    cx.simulate_click(now, Modifiers::none());
    assert_eq!(rec.take(), vec![Command::SendOutbox]);
    assert_eq!(store.outbox_due(0).unwrap().len(), 1);

    // While it is being sent it cannot be changed or deleted.
    assert!(store.outbox_claim(id).unwrap());
    rec.events.try_send(Event::OutboxChanged).unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("outbox-send-0").is_none());
    assert!(cx.debug_bounds("outbox-delete-0").is_none());

    // Out: the list and the button go away.
    store.outbox_sent(id).unwrap();
    rec.events.try_send(Event::MessageSent { account, saved_copy: true, copy_failed: false }).unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("outbox").is_none());
    assert!(cx.debug_bounds("outbox-button").is_none());
    view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("Sent, copy saved in Sent".into())));
}

#[gpui::test]
fn a_message_in_the_outbox_can_be_changed_or_deleted(cx: &mut TestAppContext) {
    use rustle_domain::{OutboxState, OutgoingDraft};
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let mail = |to: &str, subject: &str| OutgoingDraft {
        to: vec![to.into()],
        subject: subject.into(),
        body: "Text".into(),
        ..Default::default()
    };
    let source = rustle_domain::DraftContent {
        kind: "new".into(),
        to: "wrong@example".into(),
        subject: "Typo".into(),
        body: "Bold text".into(),
        marks: vec![(0, 4, 1)],
        ..Default::default()
    };
    let refused = store.outbox_add(account, &mail("wrong@example", "Typo"), Some(&source)).unwrap();
    store.outbox_add(account, &mail("anna@example.be", "Never mind"), None).unwrap();
    assert!(store.outbox_claim(refused).unwrap());
    store.outbox_failed(refused, OutboxState::Stopped, "the mail server refused the message", 0).unwrap();

    // Mail left from the last time shows up when the window opens.
    let (view, _rec, cx) = open_with(cx, store.clone());
    let button = center(cx, "outbox-button");
    cx.simulate_click(button, Modifiers::none());
    assert!(cx.debug_bounds("outbox-1").is_some());

    // Change: it leaves the outbox and opens as it was written, bold and all.
    let change = center(cx, "outbox-edit-0");
    cx.simulate_click(change, Modifiers::none());
    let compose = compose_of(&view, cx).expect("opened to change it");
    assert_eq!(compose.read_with(cx, |c, cx| c.fields(cx).0), "wrong@example");
    assert_eq!(compose.read_with(cx, |c, cx| c.typed(cx).marks.to_saved()), vec![(0, 4, 1)]);
    assert_eq!(store.outbox_list().unwrap().len(), 1);
    assert_eq!(stored_drafts(&view, cx).len(), 1, "it is a draft again, so closing loses nothing");
    cx.simulate_keystrokes("escape");

    // Delete asks first.
    cx.simulate_click(button, Modifiers::none());
    let delete = center(cx, "outbox-delete-0");
    cx.simulate_click(delete, Modifiers::none());
    assert_eq!(store.outbox_list().unwrap().len(), 1, "the first click only asks");
    cx.simulate_click(delete, Modifiers::none());
    assert!(store.outbox_list().unwrap().is_empty());
    assert!(cx.debug_bounds("outbox-button").is_none());
    view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("Deleted. It was not sent.".into())));
}

#[gpui::test]
fn a_draft_is_saved_by_itself_while_typing(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.executor().advance_clock(crate::compose::AUTOSAVE_DELAY * 2);
    cx.run_until_parked();
    assert!(stored_drafts(&view, cx).is_empty(), "an empty new message is not worth a draft");

    cx.simulate_input("anna@example.be");
    assert!(stored_drafts(&view, cx).is_empty(), "not on every key");
    assert!(cx.debug_bounds("compose-draft-saved").is_none());
    cx.executor().advance_clock(crate::compose::AUTOSAVE_DELAY);
    cx.run_until_parked();
    let first = stored_drafts(&view, cx);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].content.to, "anna@example.be");
    assert!(cx.debug_bounds("compose-draft-saved").is_some());
    assert!(cx.debug_bounds("drafts-button").is_some(), "the count at the top follows");

    cx.simulate_keystrokes("tab tab");
    cx.simulate_input("Plans");
    cx.executor().advance_clock(crate::compose::AUTOSAVE_DELAY);
    cx.run_until_parked();
    let second = stored_drafts(&view, cx);
    assert_eq!(second.len(), 1, "the same draft is updated");
    assert_eq!(second[0].id, first[0].id);
    assert_eq!(second[0].content.subject, "Plans");
}

#[gpui::test]
fn discard_deletes_the_draft_and_an_untouched_message_leaves_none(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n escape");
    assert!(compose_of(&view, cx).is_none());
    assert!(stored_drafts(&view, cx).is_empty());
    view.read_with(cx, |v, _| assert!(!matches!(&v.state.status, Status::Ok(m) if m.contains("draft"))));

    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.executor().advance_clock(crate::compose::AUTOSAVE_DELAY);
    cx.run_until_parked();
    assert_eq!(stored_drafts(&view, cx).len(), 1);
    let discard = center(cx, "compose-discard");
    cx.simulate_click(discard, Modifiers::none());
    assert!(compose_of(&view, cx).is_some(), "the first click only asks");
    cx.simulate_click(discard, Modifiers::none());
    assert!(compose_of(&view, cx).is_none());
    assert!(stored_drafts(&view, cx).is_empty());
    // A save that was still waiting must not bring it back.
    cx.executor().advance_clock(crate::compose::AUTOSAVE_DELAY * 2);
    cx.run_until_parked();
    assert!(stored_drafts(&view, cx).is_empty());
}

#[gpui::test]
fn a_reply_draft_keeps_its_thread_bcc_and_signature(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    store.set_signature(account, "Jeroen").unwrap();
    let (view, rec, cx) = open_with(cx, store);
    let id = open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
    cx.simulate_keystrokes("ctrl-r");
    cx.simulate_input("Thanks!");
    let show = center(cx, "compose-show-bcc");
    cx.simulate_click(show, Modifiers::none());
    cx.simulate_input("boss@example.com");
    let before = compose_of(&view, cx).unwrap().read_with(cx, |c, cx| c.typed(cx));
    let close = center(cx, "compose-close");
    cx.simulate_click(close, Modifiers::none());
    assert!(compose_of(&view, cx).is_none());

    let draft = stored_drafts(&view, cx).remove(0);
    assert_eq!(draft.content.kind, "reply");
    view.update(cx, |v, cx| v.resume_draft(draft.id, cx));
    cx.run_until_parked();
    let compose = compose_of(&view, cx).expect("draft opened");
    assert_eq!(compose.read_with(cx, |c, cx| c.typed(cx)), before, "exactly as it was left, one signature");
    assert!(cx.debug_bounds("compose-bcc").is_some(), "the Bcc line shows because it holds an address");
    assert_eq!(before.body.matches("-- \nJeroen").count(), 1);
    rec.take(); // the copy for the server's Drafts folder, made on closing
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => {
            assert_eq!(draft.replying_to, Some(id));
            assert_eq!(draft.bcc, vec!["boss@example.com"]);
            assert!(draft.body.starts_with("Thanks!"));
        }
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn the_drafts_list_mentions_a_possible_server_copy(cx: &mut TestAppContext) {
    use rustle_domain::DraftContent;

    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    store.save_draft(None, account, &DraftContent { subject: "Plans".into(), ..Default::default() }).unwrap();
    let (_view, _rec, cx) = open_with(cx, store);
    click(cx, "drafts-button");
    let note = "Saved on this computer. A copy may also be saved in your account’s Drafts folder.";
    assert_eq!(drawn(cx, &["draft-0", note]), ["draft-0", note]);
}

#[gpui::test]
fn a_draft_can_be_deleted_from_the_list_after_asking(cx: &mut TestAppContext) {
    use rustle_domain::DraftContent;
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    for subject in ["First", "Second"] {
        store.save_draft(None, account, &DraftContent { subject: subject.into(), ..Default::default() }).unwrap();
    }
    let (view, _rec, cx) = open_with(cx, store);
    let button = center(cx, "drafts-button");
    cx.simulate_click(button, Modifiers::none());
    let delete = center(cx, "draft-delete-0");
    cx.simulate_click(delete, Modifiers::none());
    assert_eq!(stored_drafts(&view, cx).len(), 2, "the first click only asks");
    assert!(compose_of(&view, cx).is_none(), "and does not open the draft");
    let delete = center(cx, "draft-delete-0");
    cx.simulate_click(delete, Modifiers::none());
    assert_eq!(stored_drafts(&view, cx).len(), 1);
    assert!(cx.debug_bounds("drafts").is_some(), "the list stays open while drafts are left");
    let delete = center(cx, "draft-delete-0");
    cx.simulate_click(delete, Modifiers::none());
    cx.simulate_click(delete, Modifiers::none());
    assert!(stored_drafts(&view, cx).is_empty());
    assert!(cx.debug_bounds("drafts").is_none(), "nothing left, so the list closes");
}

#[gpui::test]
fn unavailable_legacy_attachments_need_a_choice_before_send_or_server_copy(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let content = rustle_domain::DraftContent {
        kind: "forward".into(),
        to: "anna@example.be".into(),
        subject: "Invoice".into(),
        attachment_names: vec!["invoice.pdf".into()],
        ..Default::default()
    };
    let id = store.save_draft(None, account, &content).unwrap();
    let (view, rec, cx) = open_with(cx, store.clone());
    view.update(cx, |v, cx| v.resume_draft(id, cx));
    cx.run_until_parked();
    rec.take();
    cx.simulate_keystrokes("ctrl-enter ctrl-enter");
    assert!(rec.take().is_empty());
    cx.simulate_keystrokes("escape");
    assert!(rec.take().is_empty(), "never upload an incomplete draft");
    assert_eq!(store.get_draft(id).unwrap().unwrap().content.attachment_names, ["invoice.pdf"]);
    view.update(cx, |v, cx| v.resume_draft(id, cx));
    cx.run_until_parked();
    let remove = center(cx, "remove-unavailable");
    cx.simulate_click(remove, Modifiers::none());
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("checked.pdf");
    std::fs::write(&file, b"checked").unwrap();
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| c.add_files([file.clone()], cx));
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => {
            assert_eq!(draft.files, [file]);
            assert!(draft.attachments_from.is_none());
            assert!(draft.saved_attachments.is_empty());
        }
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn changing_and_reopening_a_message_keeps_the_saved_copy_until_removed(cx: &mut TestAppContext) {
    use rustle_domain::{OutgoingAttachment, OutgoingDraft};

    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let mail = OutgoingDraft {
        to: vec!["anna@example.be".into()],
        subject: "Plans".into(),
        files: vec!["missing.pdf".into()],
        ..Default::default()
    };
    let part = OutgoingAttachment { filename: "missing.pdf".into(), mime: "application/pdf".into(), data: vec![1] };
    let id = store.outbox_add_with_attachments(account, &mail, None, &[part]).unwrap();
    let (view, rec, cx) = open_with(cx, store.clone());
    view.update(cx, |v, cx| v.outbox_edit(id, cx));
    cx.run_until_parked();
    rec.take();
    cx.simulate_keystrokes("escape");
    let saved = store.list_drafts().unwrap().remove(0);
    assert_eq!(saved.content.saved_attachments.len(), 1);
    assert!(saved.content.files.is_empty());
    match &rec.take()[..] {
        [Command::SaveDraftOnServer { draft, .. }] => {
            assert_eq!(draft.saved_attachments, saved.content.saved_attachments);
        }
        other => panic!("{other:?}"),
    }
    view.update(cx, |v, cx| v.resume_draft(saved.id, cx));
    cx.run_until_parked();
    let remove = center(cx, "remove-copy-0");
    cx.simulate_click(remove, Modifiers::none());
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => {
            assert!(draft.files.is_empty());
            assert!(draft.saved_attachments.is_empty());
        }
        other => panic!("{other:?}"),
    }
}
