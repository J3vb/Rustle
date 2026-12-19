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
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    for uid in 31..=33 {
        let mail = deliver_new(&store, uid, "Bart", "Quote");
        let id = mail.message;
        store.save_body(id, b"Subject: Quote\r\n\r\nHello").unwrap();
        rec.events.try_send(Event::NewMail { account, mail: vec![mail] }).unwrap();
        cx.run_until_parked();
        let tag = cx.shown_system_notifications().last().unwrap().tag.clone();
        let cover = |v: &mut MailView| {
            v.show_drafts = uid == 31;
            v.show_outbox = uid == 32;
            v.show_snoozed = uid == 33;
        };
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                cover(v);
                v.open_from_notice(&tag, None, window, cx);
            });
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("body").is_some());
        view.update(cx, |v, _| {
            assert_eq!(v.state.selected().map(|m| m.id), Some(id));
            assert!(v.voice_can_read(id));
            cover(v);
            assert!(!v.voice_can_read(id));
        });
    }
}
