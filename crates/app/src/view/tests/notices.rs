//! New mail notices and the unread count in the title.

use super::*;

/// Review finding: new mail made no sound and showed nowhere unless the window was in front.
#[gpui::test]
fn new_mail_shows_a_system_notice_and_the_unread_count_in_the_title(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    cx.update(crate::notify::identify);
    let (_view, rec, cx) = open_with(cx, store.clone());
    assert_eq!(cx.window_title().as_deref(), Some("(15) Rustle"), "15 of the 30 test messages are unread");

    let mail = deliver_new(&store, 31, "Bart", "Quote for the new shelves");
    rec.events.try_send(Event::NewMail { account, mail: vec![mail] }).unwrap();
    cx.run_until_parked();
    let shown = cx.shown_system_notifications();
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!((shown[0].title.as_ref(), shown[0].body.as_ref()), ("Bart", "Quote for the new shelves"));
    assert_eq!(cx.window_title().as_deref(), Some("(16) Rustle"));

    // Two more at once: one notice for both, and it replaces the first one on screen.
    let more = vec![deliver_new(&store, 32, "Anna", "Lunch?"), deliver_new(&store, 33, "Shop", "Your order")];
    rec.events.try_send(Event::NewMail { account, mail: more }).unwrap();
    cx.run_until_parked();
    let shown = cx.shown_system_notifications();
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[1].title.as_ref(), "2 new messages");
    assert_eq!(shown[1].body.as_ref(), "Shop: Your order\nAnna: Lunch?");
    assert_eq!(cx.delivered_system_notifications().len(), 1, "same account, so the newer notice replaces the older");
    assert_eq!(cx.window_title().as_deref(), Some("(18) Rustle"));

    // Everything read: the count leaves the title.
    let button = center(cx, "mark-all-read");
    cx.simulate_click(button, Modifiers::none());
    assert_eq!(cx.window_title().as_deref(), Some("Rustle"));
}

#[gpui::test]
fn clicking_a_new_mail_notice_opens_that_mail(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.update(|window, cx| crate::notify::open_on_click(window, &view, cx));

    // The user is somewhere else in the app: on the calendar, with a search still typed in.
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("Subject 3");
    cx.run_until_parked();
    view.update(cx, |v, cx| v.show_screen(Screen::Calendar, cx));
    rec.take();

    let mail = deliver_new(&store, 31, "Bart", "Quote for the new shelves");
    let id = mail.message;
    rec.events.try_send(Event::NewMail { account, mail: vec![mail] }).unwrap();
    cx.run_until_parked();
    let tag = cx.shown_system_notifications()[0].tag.clone();
    cx.simulate_system_notification_response(gpui::SystemNotificationResponse { tag: tag.clone(), action_id: None });
    cx.run_until_parked();

    view.read_with(cx, |v, _| {
        assert_eq!(v.screen, Screen::Mail);
        assert!(v.state.search.is_none(), "the search is cleared so the inbox shows");
        assert_eq!(v.state.selected().map(|m| m.id), Some(id));
    });
    assert!(rec.take().contains(&Command::FetchBody(id)), "the mail is opened, not only selected");

    // A second click on a notice that is already handled does nothing (and does not crash).
    view.update(cx, |v, _| v.state.select_message(5));
    cx.simulate_system_notification_response(gpui::SystemNotificationResponse { tag, action_id: None });
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(5)));
}

#[gpui::test]
fn a_notice_for_mail_that_is_gone_again_still_brings_the_inbox(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.update(|window, cx| crate::notify::open_on_click(window, &view, cx));
    let mail = deliver_new(&store, 31, "Bart", "Deleted on the phone a second later");
    let inbox = mail.folder;
    rec.events.try_send(Event::NewMail { account, mail: vec![mail] }).unwrap();
    cx.run_until_parked();
    store.delete_uids(inbox, &[31]).unwrap();
    view.update(cx, |v, cx| v.show_screen(Screen::Calendar, cx));

    let tag = cx.shown_system_notifications()[0].tag.clone();
    cx.simulate_system_notification_response(gpui::SystemNotificationResponse { tag, action_id: None });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.screen, Screen::Mail);
        assert_eq!(v.state.selected_folder, Some(inbox));
        assert_eq!(v.state.messages.len(), 30);
    });
}

#[gpui::test]
fn notice_click_reveals_the_message_and_replacing_its_pane_stops_speech(cx: &mut TestAppContext) {
    use rustle_domain::{DraftContent, OutgoingDraft};

    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    store.save_draft(None, account, &DraftContent { subject: "Draft".into(), ..Default::default() }).unwrap();
    let queued = OutgoingDraft { to: vec!["test@example.org".into()], subject: "Queued".into(), ..Default::default() };
    store.outbox_add(account, &queued, None).unwrap();
    let later = deliver_new(&store, 31, "Test", "Later");
    store.snooze(&[later.message], 4_102_444_800).unwrap();
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.update(|window, cx| crate::notify::open_on_click(window, &view, cx));
    let panes = [(32, "drafts-button", "drafts"), (33, "outbox-button", "outbox"), (34, "snoozed-button", "snoozed")];
    for (uid, button, pane) in panes {
        let mail = deliver_new(&store, uid, "Bart", "Quote");
        let id = mail.message;
        store.save_body(id, b"Subject: Quote\r\n\r\nHello").unwrap();
        rec.events.try_send(Event::NewMail { account, mail: vec![mail] }).unwrap();
        cx.run_until_parked();
        let tag = cx.shown_system_notifications().last().unwrap().tag.clone();
        click(cx, button);
        assert!(cx.debug_bounds(pane).is_some());
        cx.simulate_system_notification_response(gpui::SystemNotificationResponse { tag, action_id: None });
        cx.run_until_parked();
        assert!(cx.debug_bounds("body").is_some());
        let text = view.read_with(cx, |v, _| {
            assert_eq!(v.state.selected().map(|m| m.id), Some(id));
            v.voice_text().unwrap()
        });
        assert!(text.contains("Hello"));
        view.update(cx, MailView::toggle_read_aloud);
        cx.run_until_parked();
        read_aloud::assert_reading(id, &text);

        click(cx, button);
        assert!(cx.debug_bounds(pane).is_some());
        assert!(cx.debug_bounds("body").is_none());
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.reading().unwrap().id, id);
            assert!(!v.voice_can_read(id));
        });
        read_aloud::assert_stopped(&text);
    }
}

#[gpui::test]
fn a_notice_opens_a_reader_without_replacing_the_unfinished_message(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.update(|window, cx| crate::notify::open_on_click(window, &view, cx));
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("draft@example.org");
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| c.set_body_for_test("Still editing", cx));

    let mail = deliver_new(&store, 31, "Test", "Incoming message");
    let id = mail.message;
    store.save_body(id, b"Subject: Incoming message\r\n\r\nNew body").unwrap();
    rec.events.try_send(Event::NewMail { account, mail: vec![mail] }).unwrap();
    cx.run_until_parked();
    let tag = cx.shown_system_notifications()[0].tag.clone();
    cx.simulate_system_notification_response(gpui::SystemNotificationResponse { tag, action_id: None });
    cx.run_until_parked();

    let mut windows = own_windows(&view, cx);
    assert_eq!(windows.len(), 1);
    let (opened, reader, own) = &mut windows[0];
    assert_eq!(*opened, id);
    assert!(own.debug_bounds("body").is_some());
    reader.read_with(own, |r, _| assert_eq!(r.state.reading().unwrap().id, id));
    assert_eq!(compose_of(&view, cx).as_ref(), Some(&compose));
    compose.read_with(cx, |c, cx| {
        assert_eq!(c.to_text(cx), "draft@example.org");
        assert_eq!(c.fields(cx).3, "Still editing");
    });
}

fn incoming_notice(store: &Store, rec: &crate::link::Recorder, cx: &mut VisualTestContext) -> MessageId {
    let account = store.list_accounts().unwrap()[0].id;
    let mail = deliver_new(store, 31, "Bart", "Incoming message");
    let id = mail.message;
    rec.events.try_send(Event::NewMail { account, mail: vec![mail] }).unwrap();
    cx.run_until_parked();
    id
}

fn click_notice(cx: &mut VisualTestContext) {
    let tag = cx.shown_system_notifications().last().unwrap().tag.clone();
    cx.simulate_system_notification_response(gpui::SystemNotificationResponse { tag, action_id: None });
    cx.run_until_parked();
}

#[gpui::test]
fn a_notice_reader_shows_a_late_download_after_an_earlier_failure(cx: &mut TestAppContext) {
    let store = store_with_mail();
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.update(|window, cx| crate::notify::open_on_click(window, &view, cx));
    cx.simulate_keystrokes("ctrl-n");
    let message = incoming_notice(&store, &rec, cx);
    click_notice(cx);
    let mut windows = own_windows(&view, cx);
    let (opened, reader, own) = &mut windows[0];
    assert_eq!(*opened, message);
    let downloads = rec.take().into_iter().filter(|cmd| *cmd == Command::FetchBody(message)).count();
    assert_eq!(downloads, 1, "the reader joins the main window's download");

    rec.events.try_send(Event::BodyFailed { message, error: "timeout".into() }).unwrap();
    cx.run_until_parked();
    reader.read_with(own, |r, _| assert_eq!(r.state.body, BodyView::Failed(message, "timeout".into())));

    // Another request already in flight can still finish after this one timed out.
    store.save_body(message, b"Subject: Incoming message\r\n\r\nArrived").unwrap();
    rec.events.try_send(Event::BodyReady { message }).unwrap();
    cx.run_until_parked();
    assert!(own.debug_bounds("body").is_some());
    reader.read_with(own, |r, _| {
        assert!(matches!(&r.state.body, BodyView::Ready(id, b) if *id == message && b.text.contains("Arrived")));
    });
    view.read_with(cx, |v, _| assert!(matches!(&v.state.body, BodyView::Ready(id, _) if *id == message)));
}

#[gpui::test]
fn typing_after_closing_a_notice_reader_keeps_editing_instead_of_archiving(cx: &mut TestAppContext) {
    let (store, ..) = store_with_archive_and_junk();
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.update(|window, cx| crate::notify::open_on_click(window, &view, cx));
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("ann");
    let draft = compose_of(&view, cx).unwrap();
    let message = incoming_notice(&store, &rec, cx);
    click_notice(cx);
    let mut windows = own_windows(&view, cx);
    let (opened, _, own) = &mut windows[0];
    assert_eq!(*opened, message);
    own.simulate_keystrokes("escape");
    own.run_until_parked();
    assert_eq!(cx.windows().len(), 1);

    rec.take();
    cx.simulate_keystrokes("a e");
    assert!(moves_and_deletes(&rec).is_empty(), "typing in the recipient field must not archive mail");
    cx.simulate_input("@example.org");
    draft.read_with(cx, |d, cx| assert!(d.to_text(cx).ends_with("@example.org")));
}

#[gpui::test]
fn a_notice_reveals_mail_even_when_both_windows_have_an_editor(cx: &mut TestAppContext) {
    let store = store_with_mail();
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.update(|window, cx| crate::notify::open_on_click(window, &view, cx));
    let message = incoming_notice(&store, &rec, cx);
    store.save_body(message, b"From: Bart <sender@example.org>\r\nSubject: Incoming message\r\n\r\nHello").unwrap();
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (opened, reader, own) = &mut windows[0];
    assert_eq!(*opened, message);
    own.simulate_keystrokes("ctrl-r");
    own.simulate_input("Thanks!");
    let reply = compose_of(reader, own).unwrap();
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("other@example.org");
    let draft = compose_of(&view, cx).unwrap();

    click_notice(cx);
    assert_eq!(compose_of(&view, cx).as_ref(), Some(&draft));
    assert_eq!(compose_of(reader, own).as_ref(), Some(&reply));
    draft.read_with(cx, |d, cx| assert_eq!(d.to_text(cx), "other@example.org"));
    reply.read_with(own, |r, cx| assert!(r.fields(cx).3.starts_with("Thanks!")));
    let visible = own_windows(&view, cx)
        .iter_mut()
        .any(|(id, _, window)| *id == message && window.debug_bounds("body").is_some());
    assert!(visible, "the notice must show the mail outside both editors");
}

#[gpui::test]
fn a_notice_reveals_the_message_without_dismissing_settings(cx: &mut TestAppContext) {
    let store = store_with_mail();
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.update(|window, cx| crate::notify::open_on_click(window, &view, cx));
    let message = incoming_notice(&store, &rec, cx);
    store.save_body(message, b"From: Bart <sender@example.org>\r\nSubject: Incoming message\r\n\r\nHello").unwrap();
    open_settings_dialog(&view, cx);
    click_notice(cx);
    assert!(view.read_with(cx, |v, _| v.settings_view.is_some()));
    let visible = own_windows(&view, cx)
        .iter_mut()
        .any(|(id, _, window)| *id == message && window.debug_bounds("body").is_some());
    assert!(visible);
}

#[gpui::test]
fn a_notice_reveals_the_message_above_the_key_list(cx: &mut TestAppContext) {
    let store = store_with_mail();
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.update(|window, cx| crate::notify::open_on_click(window, &view, cx));
    let message = incoming_notice(&store, &rec, cx);
    store.save_body(message, b"From: Bart <sender@example.org>\r\nSubject: Incoming message\r\n\r\nHello").unwrap();
    cx.simulate_keystrokes("f1");
    assert!(cx.debug_bounds("key-list").is_some());
    click_notice(cx);
    assert!(cx.debug_bounds("key-list").is_some());
    let visible = own_windows(&view, cx)
        .iter_mut()
        .any(|(id, _, window)| *id == message && window.debug_bounds("body").is_some());
    assert!(visible);
}

#[gpui::test]
fn a_notice_reveals_the_message_without_confirming_unsubscribe(cx: &mut TestAppContext) {
    let store = store_with_mail();
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.update(|window, cx| crate::notify::open_on_click(window, &view, cx));
    let body = b"From: News <news@example.org>\r\nList-Unsubscribe: <mailto:leave@example.org>\r\n\r\nNews";
    open_first_with_body(&view, cx, body);
    let at = center(cx, "unsubscribe");
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("unsubscribe-card").is_some());
    let message = incoming_notice(&store, &rec, cx);
    store.save_body(message, b"From: Bart <sender@example.org>\r\nSubject: Incoming message\r\n\r\nHello").unwrap();
    click_notice(cx);
    assert!(cx.debug_bounds("unsubscribe-card").is_some());
    let visible = own_windows(&view, cx)
        .iter_mut()
        .any(|(id, _, window)| *id == message && window.debug_bounds("body").is_some());
    assert!(visible);
}

/// Q42: a clicked notice must not put another mail behind a question that is on screen.
#[gpui::test]
fn a_notice_leaves_the_link_warning_and_the_delete_question_alone(cx: &mut TestAppContext) {
    for delete_question in [false, true] {
        let store = store_with_mail();
        let account = store.list_accounts().unwrap()[0].id;
        cx.update(crate::notify::identify);
        let (view, rec, cx) = open_with(cx, store.clone());
        cx.update(|window, cx| crate::notify::open_on_click(window, &view, cx));
        cx.simulate_keystrokes("down");
        if delete_question {
            // No Trash folder: every delete asks first.
            cx.simulate_keystrokes("delete");
        } else {
            view.update(cx, |v, _| {
                v.link_warning = Some(crate::view::safe_link::LinkWarning {
                    url: "https://evil.example/".into(),
                    check: rustle_protocol::safelink::check("https://evil.example/", &["www.bank.be".into()]),
                });
            });
        }
        cx.run_until_parked();
        let open = view.read_with(cx, |v, _| v.state.selected().map(|m| m.id));

        let mail = deliver_new(&store, 31, "Bart", "Quote");
        rec.events.try_send(Event::NewMail { account, mail: vec![mail] }).unwrap();
        cx.run_until_parked();
        let tag = cx.shown_system_notifications().last().unwrap().tag.clone();
        cx.simulate_system_notification_response(gpui::SystemNotificationResponse { tag, action_id: None });
        cx.run_until_parked();

        view.read_with(cx, |v, _| {
            assert_eq!(v.state.selected().map(|m| m.id), open, "delete question: {delete_question}");
            assert_eq!(v.readers.len(), 1, "the new mail opens in its own window");
            assert_eq!(v.link_warning.is_some(), !delete_question);
            assert_eq!(v.state.delete_question().is_some(), delete_question);
        });
    }
}
