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
fn a_postscript_below_the_signature_can_trigger_the_attachment_warning(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    store.set_signature(account, "Kind regards,\nJan").unwrap();
    let (view, rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let compose = compose_of(&view, cx).unwrap();
    let signature = compose.read_with(cx, |c, cx| c.fields(cx).3);
    let body = format!("Tot morgen!{signature}\n\nP.S. Zie bijlage.");
    compose.update(cx, |c, cx| c.set_body_for_test(&body, cx));
    cx.simulate_keystrokes("ctrl-enter");
    assert!(rec.take().is_empty());
    assert_eq!(compose.read_with(cx, |c, _| c.error.clone()).as_deref(), Some(FORGOT_ATTACHMENT));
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
        cc: Vec::new(),
        date: 1_798_000_000,
        flags: Flags::default(),
        size: 100,
        message_id_header: None,
        has_attachments: false,
        references: Vec::new(),
    };
    let id = store.upsert_messages(inbox, &[invoice]).unwrap()[0].1;
    store.save_body(id, b"From: shop@example.be\r\n\r\nInvoice").unwrap();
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

/// Feature list: "Send later at a set time".
#[gpui::test]
fn send_later_puts_a_time_on_the_message(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| c.set_body_for_test("See you.", cx));
    let later = center(cx, "compose-later");
    cx.simulate_click(later, Modifiers::none());
    assert!(cx.debug_bounds("compose-later-row").is_some());

    // A typed time that is wrong says so and sends nothing.
    cx.simulate_input("yesterday");
    cx.simulate_keystrokes("enter");
    assert!(rec.take().is_empty());
    assert!(compose.read_with(cx, |c, _| c.error.clone()).unwrap().contains("not a time"));

    // "Tomorrow 08:00".
    let before = chrono::Utc::now().timestamp_millis();
    let tomorrow = center(cx, "compose-later-1");
    cx.simulate_click(tomorrow, Modifiers::none());
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => {
            let at = draft.send_at.expect("a time");
            assert!(at > before + 60_000 && at < before + 2 * 86_400_000, "{at}");
        }
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn changing_a_legacy_message_keeps_the_time_missing_from_its_editor(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let at = chrono::Utc::now().timestamp_millis() + 86_400_000;
    // 0.3.0 saved the new time on the outgoing message alone.
    let to = "later@example.org";
    let draft = rustle_domain::OutgoingDraft { to: vec![to.into()], send_at: Some(at), ..Default::default() };
    let source = rustle_domain::DraftContent { kind: "new".into(), to: to.into(), ..Default::default() };
    store.outbox_add(account, &draft, Some(&source)).unwrap();

    let (view, rec, cx) = open_with(cx, store.clone());
    click(cx, "outbox-button");
    click(cx, "outbox-edit-0");
    assert_eq!(store.list_drafts().unwrap()[0].content.send_at, Some(at));
    assert!(cx.debug_bounds("compose-scheduled").is_some());

    cx.simulate_keystrokes("ctrl-enter");
    assert_eq!(queue_sent(&view, &rec, cx).send_at, Some(at));
    assert!(store.outbox_due(at - 1).unwrap().is_empty());
    assert!(cx.debug_bounds("undo-send").is_none());
}

/// Review: "Change" on a message set for later must not make Send send it at once.
#[gpui::test]
fn a_scheduled_message_taken_back_keeps_its_time(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    let store = view.read_with(cx, |v, _| v.state.store().clone());
    let at = chrono::Utc::now().timestamp_millis() + 86_400_000;
    let draft = rustle_domain::OutgoingDraft {
        to: vec!["anna@example.be".into()],
        subject: "Later".into(),
        body: "See you.".into(),
        send_at: Some(at),
        ..Default::default()
    };
    let id = store.outbox_add(account, &draft, None).unwrap();
    view.update(cx, |v, cx| {
        v.refresh_outbox(cx);
        v.outbox_edit(id, cx)
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("compose-scheduled").is_some());
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => assert_eq!(draft.send_at, Some(at)),
        other => panic!("{other:?}"),
    }
    // The engine answers, so the next message may go.
    rec.events.try_send(Event::SendQueued { account, id }).unwrap();
    cx.run_until_parked();
    view.update(cx, |v, cx| v.close_compose(cx));

    // "Send now" sends it at once.
    let id = store.outbox_add(account, &draft, None).unwrap();
    view.update(cx, |v, cx| {
        v.refresh_outbox(cx);
        v.outbox_edit(id, cx)
    });
    cx.run_until_parked();
    let now = center(cx, "compose-send-now");
    cx.simulate_click(now, Modifiers::none());
    match &rec.take()[..] {
        // At once: only the few seconds to undo it.
        [Command::Send { draft, .. }] => {
            assert!(draft.undo_delay);
            assert!(draft.send_at.is_some_and(|t| t < chrono::Utc::now().timestamp_millis() + 11_000));
        }
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn a_typed_time_schedules_with_enter(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| c.set_body_for_test("See you.", cx));
    let later = center(cx, "compose-later");
    cx.simulate_click(later, Modifiers::none());
    let day = chrono::Local::now().date_naive() + chrono::Duration::days(30);
    cx.simulate_input(&format!("{} 09:15", day.format("%Y-%m-%d")));
    cx.simulate_keystrokes("enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => {
            let at = chrono::DateTime::from_timestamp_millis(draft.send_at.unwrap()).unwrap();
            assert_eq!(
                at.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string(),
                format!("{} 09:15", day.format("%Y-%m-%d"))
            );
        }
        other => panic!("{other:?}"),
    }
    // The status line says when it goes.
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    let store = view.read_with(cx, |v, _| v.state.store().clone());
    let draft = rustle_domain::OutgoingDraft {
        to: vec!["anna@example.be".into()],
        send_at: Some(chrono::Utc::now().timestamp_millis() + 86_400_000),
        ..Default::default()
    };
    let id = store.outbox_add(account, &draft, None).unwrap();
    rec.events.try_send(Event::SendQueued { account, id }).unwrap();
    cx.run_until_parked();
    let status = view.read_with(cx, |v, _| format!("{:?}", v.state.status));
    assert!(status.contains("In the Outbox, sends "), "{status}");
}

/// The engine's part in a test: put the sent message in the outbox and say so.
fn queue_sent(
    view: &Entity<MailView>,
    rec: &crate::link::Recorder,
    cx: &mut VisualTestContext,
) -> rustle_domain::OutgoingDraft {
    let (account, draft, source) = match rec.take().pop() {
        Some(Command::Send { account, draft, source }) => (account, draft, source),
        other => panic!("{other:?}"),
    };
    let store = view.read_with(cx, |v, _| v.state.store().clone());
    let id = store.outbox_add(account, &draft, source.as_deref()).unwrap();
    rec.events.try_send(Event::SendQueued { account, id }).unwrap();
    cx.run_until_parked();
    draft
}

/// Feature list: "Undo send".
#[gpui::test]
fn undo_send_takes_the_message_back_into_the_compose_screen(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| c.set_body_for_test("Oops, wrong person.", cx));
    let before = chrono::Utc::now().timestamp_millis();
    cx.simulate_keystrokes("ctrl-enter");
    let draft = queue_sent(&view, &rec, cx);
    let wait = draft.send_at.expect("it waits") - before;
    assert!((9_000..=11_000).contains(&wait), "the standard 10 seconds: {wait}");
    assert!(compose_of(&view, cx).is_none());
    assert!(cx.debug_bounds("undo-send").is_some());

    let undo = center(cx, "undo-send-button");
    cx.simulate_click(undo, Modifiers::none());
    let compose = compose_of(&view, cx).expect("open again");
    assert_eq!(compose.read_with(cx, |c, cx| c.fields(cx).3), "Oops, wrong person.");
    assert_eq!(view.read_with(cx, |v, _| v.state.store().outbox_count().unwrap()), 0, "it left the outbox");
    assert!(cx.debug_bounds("undo-send").is_none());
    assert!(cx.debug_bounds("compose-scheduled").is_none(), "the wait is not a time it was set for");
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => {
            assert!(draft.send_at.unwrap() < chrono::Utc::now().timestamp_millis() + 11_000)
        }
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn the_undo_bar_expires_at_the_deadline_recorded_after_checks(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (view, rec, cx) = open_with(cx, store.clone());
    view.update(cx, |v, _| v.settings.undo_send_seconds = 5);
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("ctrl-enter");

    // Model an acknowledgement with a later deadline, without sleeping in the test.
    let (account, mut draft, source) = match rec.take().pop() {
        Some(Command::Send { account, draft, source }) => (account, draft, source),
        other => panic!("{other:?}"),
    };
    draft.send_at = Some(chrono::Utc::now().timestamp_millis() + 15_000);
    let id = store.outbox_add(account, &draft, source.as_deref()).unwrap();
    rec.events.try_send(Event::SendQueued { account, id }).unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_secs(6));
    cx.run_until_parked();
    assert!(cx.debug_bounds("undo-send").is_some());
    cx.executor().advance_clock(std::time::Duration::from_secs(10));
    cx.run_until_parked();
    assert!(cx.debug_bounds("undo-send").is_none());
}

#[gpui::test]
fn changing_an_immediate_send_starts_a_fresh_undo_delay(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("ctrl-enter");
    let first = queue_sent(&view, &rec, cx).send_at.unwrap();
    assert_eq!(store.outbox_list().unwrap()[0].scheduled_at(), None);
    assert!(cx.debug_bounds("undo-send").is_some());
    view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("Sending…".into())));

    click(cx, "outbox-button");
    click(cx, "outbox-edit-0");
    assert!(cx.debug_bounds("undo-send").is_none());
    assert!(cx.debug_bounds("compose-scheduled").is_none());
    assert_eq!(store.list_drafts().unwrap()[0].content.send_at, None);
    view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("Ready".into())));

    // Make the second deadline distinguishable without sleeping.
    view.update(cx, |v, _| v.settings.undo_send_seconds = 20);
    let before = chrono::Utc::now().timestamp_millis();
    cx.simulate_keystrokes("ctrl-enter");
    let next = queue_sent(&view, &rec, cx).send_at.unwrap();
    assert!(next > first && next >= before + 20_000);
    assert!(cx.debug_bounds("undo-send").is_some());
    click(cx, "undo-send-button");
    assert_eq!(store.outbox_count().unwrap(), 0);
}

#[gpui::test]
fn two_accepted_sends_can_both_be_undone(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (view, rec, cx) = open_with(cx, store.clone());
    let send = |cx: &mut VisualTestContext, to: &str| {
        cx.simulate_keystrokes("ctrl-n");
        cx.simulate_input(to);
        cx.simulate_keystrokes("ctrl-enter");
        queue_sent(&view, &rec, cx);
    };
    send(cx, "first@example.be");
    let height = cx.debug_bounds("undo-send").unwrap().size.height;
    send(cx, "second@example.be");
    let bars = cx.debug_bounds("undo-send").unwrap();
    assert_eq!(bars.size.height, height * 2.);
    assert_eq!(store.outbox_count().unwrap(), 2);

    // Both rows use the same Undo button. Click the top one first.
    let first = gpui::point(center(cx, "undo-send-button").x, bars.top() + height / 2.);
    cx.simulate_click(first, Modifiers::none());
    let compose = compose_of(&view, cx).unwrap();
    assert_eq!(compose.read_with(cx, |c, cx| c.to_text(cx)), "first@example.be");
    assert_eq!(store.outbox_count().unwrap(), 1);
    cx.simulate_keystrokes("escape");
    click(cx, "undo-send-button");
    let compose = compose_of(&view, cx).unwrap();
    assert_eq!(compose.read_with(cx, |c, cx| c.to_text(cx)), "second@example.be");
    assert_eq!(store.outbox_count().unwrap(), 0);
    assert!(cx.debug_bounds("undo-send").is_none());
}

/// Review: Undo while another message is open must not drop the bar and still send.
#[gpui::test]
fn undo_with_another_message_open_says_to_close_it_first(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("ctrl-enter");
    queue_sent(&view, &rec, cx);
    cx.simulate_keystrokes("ctrl-n");
    assert!(compose_of(&view, cx).is_some());
    let undo = center(cx, "undo-send-button");
    cx.simulate_click(undo, Modifiers::none());
    assert!(cx.debug_bounds("undo-send").is_some(), "the bar stays");
    assert_eq!(view.read_with(cx, |v, _| v.state.store().outbox_count().unwrap()), 1);
    view.read_with(cx, |v, _| assert!(matches!(&v.state.status, Status::Error(m) if m.contains("Close"))));
}

#[gpui::test]
fn the_undo_bar_goes_away_when_the_time_is_up_and_off_means_at_once(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("ctrl-enter");
    queue_sent(&view, &rec, cx);
    assert!(cx.debug_bounds("undo-send").is_some());
    cx.executor().advance_clock(std::time::Duration::from_secs(11));
    cx.run_until_parked();
    assert!(cx.debug_bounds("undo-send").is_none());

    // Off in Settings: no wait, no bar. Sent for later: no bar either.
    view.update(cx, |v, _| v.settings.undo_send_seconds = 0);
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("ctrl-enter");
    assert_eq!(queue_sent(&view, &rec, cx).send_at, None);
    assert!(cx.debug_bounds("undo-send").is_none());
    view.update(cx, |v, _| v.settings.undo_send_seconds = 10);
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let later = center(cx, "compose-later");
    cx.simulate_click(later, Modifiers::none());
    let tomorrow = center(cx, "compose-later-1");
    cx.simulate_click(tomorrow, Modifiers::none());
    assert!(queue_sent(&view, &rec, cx).send_at.unwrap() > chrono::Utc::now().timestamp_millis() + 3_600_000);
    assert!(cx.debug_bounds("undo-send").is_none());
}

/// Feature list: "Aliases (send-as addresses)".
#[gpui::test]
fn send_as_addresses_are_set_in_the_account_and_picked_in_compose(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    let gear = cx.debug_bounds("account-settings-1").expect("account header drawn").center();
    cx.simulate_click(gear, Modifiers::none());
    let field = center(cx, "form-aliases");
    cx.simulate_click(field, Modifiers::none());
    cx.simulate_input("not an address");
    let save = center(cx, "form-save-aliases");
    cx.simulate_click(save, Modifiers::none());
    assert!(
        view.read_with(cx, |v, _| v.state.store().aliases(account).unwrap().is_empty()),
        "a wrong line saves nothing"
    );
    assert!(cx.debug_bounds("form-aliases-saved").is_none());

    view.update(cx, |v, cx| v.close_form(cx));
    cx.run_until_parked();
    cx.simulate_click(gear, Modifiers::none());
    let field = center(cx, "form-aliases");
    cx.simulate_click(field, Modifiers::none());
    cx.simulate_input("Shop <info@example.be>");
    let save = center(cx, "form-save-aliases");
    cx.simulate_click(save, Modifiers::none());
    assert!(cx.debug_bounds("form-aliases-saved").is_some());
    let info = Address { name: Some("Shop".into()), email: "info@example.be".into() };
    assert_eq!(view.read_with(cx, |v, _| v.state.store().aliases(account).unwrap()), std::slice::from_ref(&info));
    view.update(cx, |v, cx| v.close_form(cx));
    cx.run_until_parked();

    // In a new message, a click on From goes to the other address.
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let from = center(cx, "compose-from");
    cx.simulate_click(from, Modifiers::none());
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => assert_eq!(draft.from, Some(info)),
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn mail_sent_to_an_alias_is_answered_from_it_and_a_draft_remembers_it(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let acc = store.list_accounts().unwrap()[0].id;
    let info = Address { name: Some("Shop".into()), email: "info@example.be".into() };
    store.set_aliases(acc, std::slice::from_ref(&info)).unwrap();
    let inbox = store.list_folders(acc).unwrap().into_iter().find(|f| f.role == Some(FolderRole::Inbox)).unwrap().id;
    let order = MessageHeaders {
        uid: 99,
        subject: "Order".into(),
        from: Some(Address { name: None, email: "client@example.org".into() }),
        to: vec![Address { name: None, email: "INFO@example.be".into() }],
        cc: Vec::new(),
        date: 1_798_000_000,
        flags: Flags::default(),
        size: 100,
        message_id_header: None,
        has_attachments: false,
        references: Vec::new(),
    };
    let id = store.upsert_messages(inbox, &[order]).unwrap()[0].1;
    store.save_body(id, b"From: client@example.org\r\n\r\nOrder").unwrap();
    let (view, rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("down");
    rec.take();
    cx.simulate_keystrokes("ctrl-r");
    cx.simulate_input("Thanks for your order.");
    let close = center(cx, "compose-close");
    cx.simulate_click(close, Modifiers::none());
    let draft = stored_drafts(&view, cx).remove(0);
    assert_eq!(draft.content.from, Some(info.clone()));
    match &rec.take()[..] {
        [Command::SaveDraftOnServer { draft, .. }] => {
            assert_eq!(draft.from, Some(info.clone()), "in the server copy too")
        }
        other => panic!("{other:?}"),
    }
    view.update(cx, |v, cx| v.resume_draft(draft.id, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => assert_eq!(draft.from, Some(info)),
        other => panic!("{other:?}"),
    }
}

/// Codex review on PR 78: an alias in Cc picks the alias, and reply-all leaves out every address of the account.
#[gpui::test]
fn reply_all_from_an_alias_in_cc_leaves_out_all_my_addresses(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap().remove(0);
    let (acc, me) = (account.id, account.config.email.clone());
    let info = Address { name: Some("Shop".into()), email: "info@example.be".into() };
    store.set_aliases(acc, std::slice::from_ref(&info)).unwrap();
    let inbox = store.list_folders(acc).unwrap().into_iter().find(|f| f.role == Some(FolderRole::Inbox)).unwrap().id;
    let order = MessageHeaders {
        uid: 99,
        subject: "Order".into(),
        from: Some(Address { name: None, email: "client@example.org".into() }),
        to: vec![Address { name: None, email: me.clone() }],
        cc: Vec::new(),
        date: 1_798_000_000,
        flags: Flags::default(),
        size: 100,
        message_id_header: None,
        has_attachments: false,
        references: Vec::new(),
    };
    store.upsert_messages(inbox, &[order]).unwrap();
    let id = store.list_messages(inbox, 10, 0).unwrap().into_iter().find(|m| m.uid == 99).unwrap().id;
    let raw = format!(
        "From: client@example.org\r\nTo: {me}\r\nCc: info@example.be, bart@example.org\r\nSubject: Order\r\n\r\nHello\r\n"
    );
    store.save_body(id, raw.as_bytes()).unwrap();
    let (view, rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("down");
    rec.take();
    cx.simulate_keystrokes("ctrl-shift-r");
    let compose = compose_of(&view, cx).expect("reply all open");
    let (to, cc, _, _) = compose.read_with(cx, |c, cx| c.fields(cx));
    assert_eq!(to, "client@example.org");
    assert_eq!(cc, "bart@example.org", "neither my own address nor my alias");
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => assert_eq!(draft.from, Some(info)),
        other => panic!("{other:?}"),
    }
}

/// Coordinator, after PR 102: a forward carries the original attachments
/// along, so a flagged one stops the send with a clear reason.
#[gpui::test]
fn a_forward_with_a_flagged_attachment_is_not_sent(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    let mut raw = b"From: Anna <anna@example.be>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nThe invoice.\r\n--b\r\nContent-Type: application/octet-stream; name=\"invoice.zip\"\r\nContent-Disposition: attachment; filename=\"invoice.zip\"\r\nContent-Transfer-Encoding: 8bit\r\n\r\n".to_vec();
    raw.extend(crate::scan::tests::eicar());
    raw.extend_from_slice(b"\r\n--b--\r\n");
    view.read_with(cx, |v, _| v.state.store().save_body(id, &raw).unwrap());
    cx.simulate_keystrokes("down");
    rec.take();
    let fwd = center(cx, "forward");
    cx.simulate_click(fwd, Modifiers::none());
    cx.simulate_input("bookkeeper@example.be");
    cx.simulate_keystrokes("ctrl-enter");
    assert!(rec.take().is_empty(), "nothing goes to the engine");
    assert!(cx.debug_bounds("compose-error").is_some(), "the reason is shown");
    let error = view.read_with(cx, |v, cx| v.compose.as_deref().and_then(|c| c.read(cx).error.clone()));
    assert!(error.as_deref().is_some_and(|e| e.contains("\"invoice.zip\" is dangerous")), "{error:?}");
    cx.update(|_, cx| assert!(!super::super::compose_window::sending_now(cx), "a new send may start"));
}

/// Review finding: the send waited for the check in the background, so a forward
/// closed (or matched to another send's answer) in that time could go astray.
/// Now Send only goes out once the check is done; until then it says so.
#[gpui::test]
fn a_forward_still_being_checked_waits(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(id, RAW_WITH_ATTACHMENT).unwrap());
    cx.simulate_keystrokes("down");
    let fwd = center(cx, "forward");
    cx.simulate_click(fwd, Modifiers::none());
    cx.simulate_input("bookkeeper@example.be");
    rec.take();
    view.update(cx, |v, _| {
        v.forward_checks.insert(id, super::super::forward_check::ForwardCheck::Running);
    });
    cx.simulate_keystrokes("ctrl-enter");
    assert!(rec.take().is_empty(), "nothing goes out while the check runs");
    let error = view.read_with(cx, |v, cx| v.compose.as_deref().and_then(|c| c.read(cx).error.clone()));
    assert!(error.as_deref().is_some_and(|e| e.contains("still checking")), "{error:?}");
    cx.update(|_, cx| assert!(!super::super::compose_window::sending_now(cx)));
    view.update(cx, |v, _| {
        v.forward_checks.insert(id, super::super::forward_check::ForwardCheck::Passed);
    });
    cx.simulate_keystrokes("ctrl-enter");
    assert_eq!(rec.take().len(), 1, "sent once the check passed");
}

/// Audit, Dec 2026: another mail in the outbox failing again (it will be tried again) took
/// the Undo bar away before this mail was even in the outbox.
#[gpui::test]
fn a_retry_of_another_mail_failing_keeps_the_undo_bar(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, _| v.settings.undo_send_seconds = 10);
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("ctrl-enter");
    cx.run_until_parked();
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    let other = Event::SendFailed { account, error: "no connection".into(), kept: rustle_engine::Kept::WillRetry };
    rec.events.try_send(other).unwrap();
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.undo_send.is_some()), "still waiting for this mail");
    queue_sent(&view, &rec, cx);
    assert!(cx.debug_bounds("undo-send").is_some());
}

/// Audit, Dec 2026: closing the main window (not to the tray) lost what was typed since the
/// last automatic save.
#[gpui::test]
fn closing_the_main_window_keeps_what_is_being_written(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let compose = view.read_with(cx, |v, _| v.compose.as_deref().cloned().unwrap());
    compose.update(cx, |c, cx| c.set_body_for_test("Typed just now", cx));
    view.update(cx, |v, cx| v.keep_drafts_before_closing(cx));
    let store = view.read_with(cx, |v, _| v.state.store().clone());
    let drafts = store.list_drafts().unwrap();
    assert!(drafts.iter().any(|d| d.content.body.contains("Typed just now")), "{drafts:?}");
}

#[gpui::test]
fn confirming_a_missing_attachment_keeps_the_schedule(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let editor = compose_of(&view, cx).unwrap();
    let at = chrono::Utc::now().timestamp_millis() + 86_400_000;
    editor.update(cx, |c, cx| c.set_body_for_test("See the attached plan.", cx));
    editor.update(cx, |c, cx| c.send_at(Some(at), cx));
    assert!(rec.take().is_empty());
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => assert_eq!(draft.send_at, Some(at)),
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn closing_during_send_keeps_the_latest_text(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("tab tab tab");
    cx.simulate_input("Original");
    cx.simulate_keystrokes("ctrl-enter");
    cx.simulate_input(" plus my last edits");
    assert!(view.update(cx, |v, cx| v.keep_drafts_before_closing(cx)));
    let saved = stored_drafts(&view, cx).remove(0);
    assert_eq!(saved.content.body, "Original plus my last edits");
    rec.events.try_send(Event::SendQueued { account: saved.account, id: rustle_domain::OutboxId(1) }).unwrap();
    cx.run_until_parked();
    assert!(compose_of(&view, cx).is_some());
    assert_eq!(stored_drafts(&view, cx)[0].content.body, saved.content.body);
}

#[gpui::test]
fn a_stopped_undo_send_says_the_outbox_needs_attention(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let editor = compose_of(&view, cx).unwrap();
    editor.update(cx, |c, cx| c.set_body_for_test("The retained version.", cx));
    cx.simulate_keystrokes("ctrl-enter");

    let (account, draft, source) = match rec.take().pop() {
        Some(Command::Send { account, draft, source }) => (account, draft, source),
        other => panic!("{other:?}"),
    };
    assert!(draft.undo_delay);
    let id = store.outbox_add(account, &draft, source.as_deref()).unwrap();
    // The durable first write succeeded; only starting the undo timer failed.
    store.outbox_failed(id, rustle_domain::OutboxState::Stopped, "The undo timer could not start.", 0).unwrap();
    rec.events.try_send(Event::SendQueued { account, id }).unwrap();
    cx.run_until_parked();

    assert!(compose_of(&view, cx).is_none(), "submitting the same copy again would duplicate it");
    assert_eq!(store.outbox_get(id).unwrap().unwrap().draft.body, "The retained version.");
    view.read_with(cx, |v, _| {
        assert!(matches!(&v.state.status, Status::Error(text) if text.contains("Outbox") && text.contains("Send now")));
    });
    assert!(cx.debug_bounds("undo-send").is_none());
}

/// A big address book takes tens of milliseconds to search: not between two keys.
#[gpui::test]
fn address_suggestions_are_looked_up_off_the_ui_thread(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    let compose = compose_of(&view, cx).unwrap();
    cx.update(|_, cx| compose.update(cx, |c, cx| c.set_to_for_test("an", cx)));
    assert!(compose.read_with(cx, |c, _| c.suggestions.is_empty()), "not looked up while typing");
    cx.run_until_parked();
    assert_eq!(compose.read_with(cx, |c, _| c.suggestions.len()), 1);
}

/// Keys typed faster than the lookup still act on the suggestions for what was typed.
#[gpui::test]
fn tab_and_escape_right_after_typing_still_meet_the_suggestions(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    let compose = compose_of(&view, cx).unwrap();
    cx.update(|_, cx| compose.update(cx, |c, cx| c.set_to_for_test("an", cx)));
    cx.simulate_keystrokes("escape");
    assert_eq!(compose_of(&view, cx), Some(compose.clone()), "Esc closed the list, not the message");
    assert!(compose.read_with(cx, |c, _| c.suggestions.is_empty()), "the late answer does not bring it back");

    cx.update(|_, cx| compose.update(cx, |c, cx| c.set_to_for_test("anna", cx)));
    cx.simulate_keystrokes("tab");
    assert_eq!(compose.read_with(cx, |c, cx| c.fields(cx).0), "Anna <anna@example.be>, ");
}

/// Round 8 (ATONCE-1): the original of an open forward is archived, here or on the phone,
/// and its row goes. The forward can still be checked and sent; closing it lets go.
#[gpui::test]
fn a_forward_keeps_its_original_after_the_row_is_gone(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let (id, folder, uid) =
        view.read_with(cx, |v, _| (v.state.messages[0].id, v.state.messages[0].folder_id, v.state.messages[0].uid));
    let store = view.read_with(cx, |v, _| v.state.store().clone());
    store.save_body(id, RAW_WITH_ATTACHMENT).unwrap();
    cx.simulate_keystrokes("down");
    let fwd = center(cx, "forward");
    cx.simulate_click(fwd, Modifiers::none());
    cx.simulate_input("bookkeeper@example.be");
    store.delete_uids(folder, &[uid]).unwrap();
    // A forward opened again after that checks the kept copy.
    view.update(cx, |v, _| v.forward_checks.clear());
    rec.take();
    cx.simulate_keystrokes("ctrl-enter");
    cx.run_until_parked();
    assert!(rec.take().is_empty(), "waits for the check");
    cx.simulate_keystrokes("ctrl-enter");
    assert_eq!(rec.take().len(), 1, "sent");

    let compose = view.read_with(cx, |v, _| v.compose.as_deref().cloned().unwrap());
    view.update(cx, |v, cx| v.close_compose_of(&compose, cx));
    // The draft saved as it was sent still holds on to it.
    for draft in store.list_drafts().unwrap() {
        assert!(store.has_forward_source(id).unwrap());
        store.delete_draft(draft.id).unwrap();
    }
    assert!(!store.has_forward_source(id).unwrap(), "nothing left once sent or thrown away");
}

/// A reply's original that moves while the reply is written is kept too, so the send
/// can still put its formatting under the reply.
#[gpui::test]
fn a_reply_keeps_its_original_after_the_row_is_gone(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let (id, folder, uid) =
        view.read_with(cx, |v, _| (v.state.messages[0].id, v.state.messages[0].folder_id, v.state.messages[0].uid));
    let store = view.read_with(cx, |v, _| v.state.store().clone());
    store.save_body(id, b"Subject: x\r\nContent-Type: text/html\r\n\r\n<p><b>Bold</b></p>\r\n").unwrap();
    cx.simulate_keystrokes("down ctrl-r");
    cx.run_until_parked();
    cx.simulate_input("Fine by me");
    store.delete_uids(folder, &[uid]).unwrap();
    assert!(store.forward_source(id).unwrap().is_some(), "kept for the send");
    rec.take();
    cx.simulate_keystrokes("ctrl-enter");
    assert!(matches!(&rec.take()[..], [.., Command::Send { .. }]));

    let compose = view.read_with(cx, |v, _| v.compose.as_deref().cloned().unwrap());
    view.update(cx, |v, cx| v.close_compose_of(&compose, cx));
    for draft in store.list_drafts().unwrap() {
        store.delete_draft(draft.id).unwrap();
    }
    assert!(!store.has_forward_source(id).unwrap(), "nothing left once sent or thrown away");
}
