//! The question before closing with mail waiting: it has the keyboard, whatever is under it
//! (review 22 Dec 2026, second round).

use super::problems::queue_later;
use super::*;

/// "Close Rustle?" is on screen, over what was there.
fn asked_to_close(view: &Entity<MailView>, cx: &mut VisualTestContext) {
    view.update(cx, |v, cx| assert!(!v.prepare_main_close(cx), "the window stays"));
    cx.run_until_parked();
    assert!(cx.debug_bounds("close-question").is_some());
}

#[gpui::test]
fn over_a_message_being_written_the_keys_go_to_the_question(cx: &mut TestAppContext) {
    let store = store_with_mail();
    queue_later(&store);
    let (view, rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    asked_to_close(&view, cx);
    rec.take();

    cx.simulate_input("typed blind");
    cx.simulate_keystrokes("ctrl-enter");
    assert!(rec.take().is_empty(), "nothing is sent from under the question");
    let compose = compose_of(&view, cx).unwrap();
    assert_eq!(compose.read_with(cx, |c, cx| c.fields(cx).0), "anna@example.be");

    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("close-question").is_none());
    assert_eq!(compose_of(&view, cx), Some(compose.clone()), "Escape closed only the question");
    cx.simulate_input(", bob@example.be");
    let to = compose.read_with(cx, |c, cx| c.fields(cx).0);
    assert_eq!(to, "anna@example.be, bob@example.be", "the keyboard is back where it was");
}

#[gpui::test]
fn over_contacts_and_a_dialog_escape_closes_only_the_question(cx: &mut TestAppContext) {
    let (view, store, _rec, cx) = open_contacts(cx);
    queue_later(&store);
    let before = selected_contact(&view, cx);
    asked_to_close(&view, cx);
    cx.simulate_keystrokes("down");
    assert_eq!(selected_contact(&view, cx), before, "the list under it does not move");
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("close-question").is_none());
    cx.simulate_keystrokes("down");
    assert_ne!(selected_contact(&view, cx), before, "the keyboard is back in the list");

    open_settings_dialog(&view, cx);
    cx.run_until_parked();
    asked_to_close(&view, cx);
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("close-question").is_none());
    assert!(view.read_with(cx, |v, _| v.settings_view.is_some()), "the dialog is still open");
    cx.simulate_keystrokes("escape");
    assert!(view.read_with(cx, |v, _| v.settings_view.is_none()), "and the next Escape is for the dialog");
}

/// A dialog that waits for the server took the keyboard back in every frame, so Escape closed
/// the dialog and left the question.
#[gpui::test]
fn over_a_dialog_that_waits_escape_closes_only_the_question(cx: &mut TestAppContext) {
    let (store, ..) = crate::calendar_state::tests::store_with_events();
    queue_later(&store);
    let (view, rec, cx) = open_calendar_of(cx, store);
    click(cx, "new-event");
    cx.simulate_input("Lunch");
    cx.simulate_keystrokes("enter");
    assert!(cx.debug_bounds("event-busy").is_some());
    asked_to_close(&view, cx);
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("close-question").is_none());
    let form = event_form_of(&view, cx).expect("the event is still there");

    // The answer comes back while the question is up: the fields have the keyboard after it.
    asked_to_close(&view, cx);
    let request = form.read_with(cx, |f, _| f.request.unwrap());
    rec.events.try_send(Event::EventFailed { error: "server said 500".into(), needs_sign_in: false, request }).unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("close-question").is_some());
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("close-question").is_none());
    cx.simulate_input("!");
    assert_eq!(form.read_with(cx, |f, cx| f.values(cx).title), "Lunch!");
    cx.simulate_keystrokes("escape");
    assert!(event_form_of(&view, cx).is_none(), "and the next Escape is for the dialog");

    click(cx, "calendar-subscribe");
    let web = view.read_with(cx, |v, _| v.web_form.as_deref().cloned()).expect("dialog open");
    web.update(cx, |f, cx| {
        f.set_link("webcal://holidays.example.org/be.ics", cx);
        f.subscribe(cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("webcal-busy").is_some());
    asked_to_close(&view, cx);
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("close-question").is_none());
    assert!(view.read_with(cx, |v, _| v.web_form.is_some()), "the web calendar dialog is still open");
}

#[gpui::test]
fn a_mail_notice_leaves_the_question_alone(cx: &mut TestAppContext) {
    let store = store_with_mail();
    queue_later(&store);
    let account = store.list_accounts().unwrap()[0].id;
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    let mail = deliver_new(&store, 31, "Bart", "New");
    rec.events.try_send(Event::NewMail { account, mail: vec![mail] }).unwrap();
    cx.run_until_parked();
    let tag = cx.shown_system_notifications()[0].tag.clone();
    asked_to_close(&view, cx);
    cx.update(|window, cx| view.update(cx, |v, cx| v.open_from_notice(&tag, None, window, cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("close-question").is_some());
    view.read_with(cx, |v, _| assert_eq!(v.readers.len(), 1, "the new mail opens in its own window"));
}

#[gpui::test]
fn the_outbox_moves_a_message_being_written_to_its_own_window(cx: &mut TestAppContext) {
    let store = store_with_mail();
    queue_later(&store);
    let (view, _rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let compose = compose_of(&view, cx).unwrap();
    click(cx, "outbox-button");
    assert!(cx.debug_bounds("outbox").is_some(), "the list is on screen, not behind the message");
    assert!(compose_of(&view, cx).is_none());
    let windows = view.read_with(cx, |v, _| v.popped_windows());
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].0, compose, "the same message goes on in its own window");
    assert_eq!(compose.read_with(cx, |c, cx| c.fields(cx).0), "anna@example.be");
}
