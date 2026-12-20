//! Unsubscribe: the bar on list mail, the card, and what each way sends.

use super::*;

fn list_mail(headers: &str) -> String {
    format!(
        "From: News <news@shop.example>\r\nSubject: Subject 30\r\n{headers}Content-Type: text/plain\r\n\r\nSale today.\r\n"
    )
}

const ONE_CLICK: &str = "List-Unsubscribe: <mailto:leave@shop.example>, <https://list.shop.example/u/9>\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n";

fn unsubscribes(rec: &crate::link::Recorder) -> Vec<Command> {
    rec.take().into_iter().filter(|c| matches!(c, Command::Unsubscribe { .. } | Command::Send { .. })).collect()
}

#[gpui::test]
fn one_click_asks_first_then_sends_one_request(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let id = open_first_with_body(&view, cx, list_mail(ONE_CLICK).as_bytes());
    assert!(cx.debug_bounds("unsubscribe-bar").is_some(), "list mail gets the bar");

    let at = center(cx, "unsubscribe");
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("unsubscribe-card").is_some());
    assert!(unsubscribes(&rec).is_empty(), "nothing before the user agrees");

    let at = center(cx, "unsubscribe-go");
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    match &unsubscribes(&rec)[..] {
        [Command::Unsubscribe { message, url }] => {
            assert_eq!(*message, id);
            assert_eq!(url, "https://list.shop.example/u/9");
        }
        other => panic!("{other:?}"),
    }
    assert!(cx.debug_bounds("unsubscribe-card").is_none());

    rec.events.try_send(rustle_engine::Event::Unsubscribed { message: id, error: None }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(matches!(&v.state.status, Status::Ok(t) if t.starts_with("Unsubscribed"))));
}

#[gpui::test]
fn cancel_and_escape_send_nothing(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, list_mail(ONE_CLICK).as_bytes());
    let at = center(cx, "unsubscribe");
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    let at = center(cx, "unsubscribe-cancel");
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    let at = center(cx, "unsubscribe");
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.unsubscribe_ask.is_none()));
    assert!(unsubscribes(&rec).is_empty());
}

#[gpui::test]
fn the_unsubscribe_card_takes_the_keyboard_from_search(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, list_mail(ONE_CLICK).as_bytes());
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("Subject");
    // A normal mouse-down focuses the pane. Keep search focused when the click completes.
    let search = view.read_with(cx, |v, cx| v.search.read(cx).focus_handle(cx));
    let at = center(cx, "unsubscribe");
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    cx.update(|window, cx| window.focus(&search, cx));
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.unsubscribe_ask.is_some()));
    cx.simulate_keystrokes("escape");
    assert!(view.read_with(cx, |v, _| v.unsubscribe_ask.is_none()));
    assert_eq!(search_text(&view, cx), "Subject");
    assert!(unsubscribes(&rec).is_empty());
}

#[gpui::test]
fn a_mail_address_only_list_gets_a_short_mail_from_the_account(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(
        &view,
        cx,
        list_mail("List-Unsubscribe: <mailto:leave@shop.example?subject=Stop%20please&body=Pay%20bill%2042>\r\n")
            .as_bytes(),
    );
    let at = center(cx, "unsubscribe");
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    let shown = view.read_with(cx, |v, _| v.unsubscribe_ask.as_ref().map(|(_, w)| format!("{w:?}")));
    assert!(
        shown.is_some_and(|w| w.contains("Stop please") && !w.contains("Pay bill")),
        "the mail's own text is not used"
    );
    let at = center(cx, "unsubscribe-go");
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    match &unsubscribes(&rec)[..] {
        [Command::Send { draft, source: None, .. }] => {
            assert_eq!(draft.to, vec!["leave@shop.example"]);
            assert_eq!(draft.subject, "Stop please");
            assert_eq!(draft.body, "unsubscribe", "never the text the mail asked for");
        }
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn mail_without_a_list_gets_no_bar(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, list_mail("").as_bytes());
    assert!(cx.debug_bounds("unsubscribe-bar").is_none());
}

#[test]
fn the_best_way_comes_first_and_unsafe_one_click_is_not_offered() {
    use crate::view::unsubscribe::{Way, way_of};
    let body = |u: rustle_domain::Unsubscribe| MessageBody { unsubscribe: Some(u), ..Default::default() };
    let all = rustle_domain::Unsubscribe {
        one_click: Some("https://list.shop.example/u".into()),
        web: Some("https://list.shop.example/u".into()),
        mail: Some("mailto:leave@shop.example".into()),
    };
    assert!(matches!(way_of(&body(all.clone())), Some(Way::OneClick { site, .. }) if site == "list.shop.example"));
    let local = rustle_domain::Unsubscribe { one_click: Some("https://192.168.1.1/u".into()), ..all.clone() };
    assert!(matches!(way_of(&body(local)), Some(Way::Mail(_))));
    let web = rustle_domain::Unsubscribe { one_click: None, mail: None, ..all };
    assert!(matches!(way_of(&body(web)), Some(Way::Web { site, .. }) if site == "list.shop.example"));
    assert_eq!(way_of(&MessageBody::default()), None);
}

#[gpui::test]
fn a_late_unsubscribe_cannot_replace_another_messages_status(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let id = open_first_with_body(&view, cx, list_mail(ONE_CLICK).as_bytes());
    click(cx, "unsubscribe");
    click(cx, "unsubscribe-go");
    assert!(cx.debug_bounds("unsubscribe-wait").is_some());
    click(cx, "message-1");
    assert!(cx.debug_bounds("unsubscribe-wait").is_none());
    view.read_with(cx, |v, _| assert!(!matches!(&v.state.status, Status::Ok(t) if t.starts_with("Asking"))));
    view.update(cx, |v, _| v.state.status = Status::Ok("Different message".into()));
    rec.events.try_send(rustle_engine::Event::Unsubscribed { message: id, error: Some("late".into()) }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.status, Status::Ok("Different message".into()));
        assert!(v.state.notices.iter().any(|n| n.text.contains("Could not unsubscribe (late)")));
        assert!(!v.state.pending_unsubscribe.contains(&id));
    });
}

#[gpui::test]
fn a_reader_unsubscribe_error_is_kept_in_the_main_notice_list(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let id = open_first_with_body(&view, cx, list_mail(ONE_CLICK).as_bytes());
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (_, reader, own) = &mut windows[0];
    click(own, "unsubscribe");
    click(own, "unsubscribe-go");
    rec.events.try_send(Event::Unsubscribed { message: id, error: Some("offline".into()) }).unwrap();
    cx.run_until_parked();
    reader.read_with(own, |r, _| assert!(matches!(&r.state.status, Status::Error(t) if t.contains("offline"))));
    view.read_with(cx, |v, _| {
        assert!(!matches!(v.state.status, Status::Error(_)));
        assert!(v.state.notices.iter().any(|n| n.text.contains("Could not unsubscribe (offline)")));
    });
}

#[gpui::test]
fn a_reader_keeps_the_unsubscribe_confirmation_during_sync(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    let id = open_first_with_body(&view, cx, list_mail(ONE_CLICK).as_bytes());
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (_, reader, own) = &mut windows[0];
    click(own, "unsubscribe");
    click(own, "unsubscribe-go");
    assert_eq!(unsubscribes(&rec).len(), 1);
    rec.events.try_send(Event::SyncStarted { account }).unwrap();
    rec.events.try_send(Event::Unsubscribed { message: id, error: None }).unwrap();
    cx.run_until_parked();

    view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Syncing(1)));
    assert!(own.debug_bounds("unsubscribe-wait").is_none());
    assert!(own.debug_bounds("reader-status").is_some());
    let confirmation = reader.read_with(own, |r, _| r.state.status.clone());
    assert!(matches!(&confirmation, Status::Ok(text) if text.starts_with("Unsubscribed")));

    rec.events.try_send(Event::SyncFinished { account, report: Default::default() }).unwrap();
    cx.run_until_parked();
    reader.read_with(own, |r, _| assert_eq!(r.state.status, confirmation));
}

#[gpui::test]
fn retrying_unsubscribe_replaces_only_the_same_messages_failure(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let id = open_first_with_body(&view, cx, list_mail(ONE_CLICK).as_bytes());
    click(cx, "unsubscribe");
    click(cx, "unsubscribe-go");
    rec.events.try_send(Event::Unsubscribed { message: id, error: Some("offline".into()) }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(matches!(&v.state.status, Status::Error(t) if t.contains("offline"))));

    click(cx, "unsubscribe");
    click(cx, "unsubscribe-go");
    view.read_with(cx, |v, _| assert!(!matches!(v.state.status, Status::Error(_))));
    rec.events.try_send(Event::Unsubscribed { message: id, error: None }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(matches!(&v.state.status, Status::Ok(t) if t.starts_with("Unsubscribed")));
        assert!(v.state.notices.iter().any(|n| n.text.contains("offline")));
    });

    click(cx, "unsubscribe");
    click(cx, "unsubscribe-go");
    rec.events.try_send(Event::Unsubscribed { message: id, error: Some("offline".into()) }).unwrap();
    cx.run_until_parked();
    view.update(cx, |v, _| v.state.status = Status::Error("Draft not saved".into()));
    click(cx, "unsubscribe");
    click(cx, "unsubscribe-go");
    rec.events.try_send(Event::Unsubscribed { message: id, error: None }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Error("Draft not saved".into())));
}

#[gpui::test]
fn a_rejected_unsubscribe_request_can_be_retried(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let id = open_first_with_body(&view, cx, list_mail(ONE_CLICK).as_bytes());
    rec.refuse.store(true, std::sync::atomic::Ordering::SeqCst);
    click(cx, "unsubscribe");
    click(cx, "unsubscribe-go");
    view.read_with(cx, |v, _| {
        assert!(!v.state.pending_unsubscribe.contains(&id));
        assert!(matches!(&v.state.status, Status::Error(t) if t.contains("could not start")));
    });
    rec.refuse.store(false, std::sync::atomic::Ordering::SeqCst);
    click(cx, "unsubscribe");
    click(cx, "unsubscribe-go");
    assert_eq!(unsubscribes(&rec).len(), 1);
}

#[gpui::test]
fn refused_unsubscribe_mail_in_a_reader_can_be_retried(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let raw = list_mail("List-Unsubscribe: <mailto:leave@shop.example>\r\n");
    open_first_with_body(&view, cx, raw.as_bytes());
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (_, reader, own) = &mut windows[0];
    rec.refuse.store(true, std::sync::atomic::Ordering::SeqCst);
    click(own, "unsubscribe");
    click(own, "unsubscribe-go");
    assert!(unsubscribes(&rec).is_empty());
    reader.read_with(own, |r, _| assert!(matches!(&r.state.status, Status::Error(s) if s.contains("did not accept"))));
    rec.refuse.store(false, std::sync::atomic::Ordering::SeqCst);
    click(own, "unsubscribe");
    click(own, "unsubscribe-go");
    assert!(matches!(unsubscribes(&rec).as_slice(), [Command::Send { .. }]));
    reader.read_with(own, |r, _| assert!(matches!(&r.state.status, Status::Ok(s) if s.contains("outbox"))));
}

#[gpui::test]
fn two_windows_share_one_unsubscribe_and_a_retry_clears_both_failures(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let id = open_first_with_body(&view, cx, list_mail(ONE_CLICK).as_bytes());
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (_, reader, own) = &mut windows[0];
    click(own, "unsubscribe");
    click(cx, "unsubscribe");
    click(own, "unsubscribe-go");
    click(cx, "unsubscribe-go");
    assert_eq!(unsubscribes(&rec).len(), 1);
    assert!(cx.debug_bounds("unsubscribe-wait").is_some());
    assert!(own.debug_bounds("unsubscribe-wait").is_some());

    rec.events.try_send(Event::Unsubscribed { message: id, error: Some("offline".into()) }).unwrap();
    cx.run_until_parked();
    reader.read_with(own, |r, _| assert!(matches!(&r.state.status, Status::Error(s) if s.contains("offline"))));
    view.read_with(cx, |v, _| assert!(matches!(&v.state.status, Status::Error(s) if s.contains("offline"))));

    click(own, "unsubscribe");
    click(own, "unsubscribe-go");
    assert_eq!(unsubscribes(&rec).len(), 1);
    rec.events.try_send(Event::Unsubscribed { message: id, error: None }).unwrap();
    cx.run_until_parked();
    reader.read_with(own, |r, _| assert!(matches!(&r.state.status, Status::Ok(s) if s.starts_with("Unsubscribed"))));
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.status, Status::Ok("Ready".into()));
        assert!(v.state.notices.iter().any(|n| n.text.contains("offline")));
    });
}

#[gpui::test]
fn leaving_a_retried_unsubscribe_for_cached_mail_does_not_restore_starting(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let id = open_first_with_body(&view, cx, list_mail(ONE_CLICK).as_bytes());
    cache_for_reading(&view, cx, 2);
    click(cx, "unsubscribe");
    click(cx, "unsubscribe-go");
    rec.events.try_send(Event::Unsubscribed { message: id, error: Some("offline".into()) }).unwrap();
    cx.run_until_parked();
    click(cx, "unsubscribe");
    click(cx, "unsubscribe-go");
    click(cx, "message-2");
    rec.events.try_send(Event::Unsubscribed { message: id, error: None }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.status, Status::Ok("Ready".into()));
        assert!(!v.state.pending_unsubscribe.contains(&id));
    });
}

#[gpui::test]
fn confirming_unsubscribe_after_a_mail_switch_cannot_use_the_primary_address(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let alias = Address { name: None, email: "alias@example.org".into() };
    store.set_aliases(account, std::slice::from_ref(&alias)).unwrap();
    let (view, rec, cx) = open_with(cx, store);
    let list = list_mail("Cc: alias@example.org\r\nList-Unsubscribe: <mailto:leave@shop.example>\r\n");
    let original = open_first_with_body(&view, cx, list.as_bytes());
    click(cx, "unsubscribe");
    view.update(cx, |v, cx| {
        assert!(v.unsubscribe_ask.is_some());
        v.state.select_message(1);
        assert_ne!(v.state.selected().unwrap().id, original);
        v.after_selection(Some(1), cx);
        v.close_unsubscribe(true, cx);
    });
    cx.run_until_parked();
    for cmd in unsubscribes(&rec) {
        let Command::Send { draft, .. } = cmd else { panic!("unexpected unsubscribe method") };
        assert_eq!(draft.from.as_ref(), Some(&alias));
    }
}
