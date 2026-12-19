//! Snooze (see `view/snooze.rs`): hide a mail until a time, then it comes back unread.

use super::*;

fn on_tuesday_morning(view: &Entity<MailView>, cx: &mut VisualTestContext) {
    // 15 Dec 2026, a Tuesday, 09:20.
    let now = chrono::NaiveDate::from_ymd_opt(2026, 12, 15).unwrap().and_hms_opt(9, 20, 0).unwrap();
    view.update(cx, |v, _| v.fixed_now = Some(now));
}

fn set_clock(view: &Entity<MailView>, cx: &mut VisualTestContext, day: u32, h: u32) {
    let now = chrono::NaiveDate::from_ymd_opt(2026, 12, day).unwrap().and_hms_opt(h, 0, 0).unwrap();
    view.update(cx, |v, _| v.fixed_now = Some(now));
}

/// Jeroen's list, item 15: "snooze (mail comes back later)".
#[gpui::test]
fn snoozed_mail_hides_and_comes_back_unread(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (view, rec, cx) = open_with(cx, store.clone());
    on_tuesday_morning(&view, cx);
    let row = center(cx, "message-0");
    cx.simulate_click(row, Modifiers::none());
    let first = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    let before = view.read_with(cx, |v, _| v.state.messages.len());
    assert!(cx.debug_bounds("snoozed-button").is_none(), "nothing snoozed yet");

    cx.simulate_keystrokes("b");
    assert!(cx.debug_bounds("snooze-menu").is_some());
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("snooze-menu").is_none(), "Esc closes the menu");
    let button = center(cx, "snooze");
    cx.simulate_click(button, Modifiers::none());
    // "Later today" is 13:00.
    let later = center(cx, "snooze-choice-0");
    cx.simulate_click(later, Modifiers::none());
    assert!(cx.debug_bounds("snooze-menu").is_none());
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), before - 1);
        assert!(v.state.messages.iter().all(|m| m.id != first));
    });
    assert!(cx.debug_bounds("snoozed-button").is_some());
    assert_eq!(store.snoozed().unwrap().len(), 1);

    // The clock passes 13:00: at the next beat the mail is back, unread.
    rec.take();
    set_clock(&view, cx, 15, 12);
    cx.executor().advance_clock(Duration::from_secs(21));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.state.messages.len()), before - 1, "not yet");
    set_clock(&view, cx, 15, 13);
    cx.executor().advance_clock(Duration::from_secs(21));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.state.messages.len()), before);
    assert!(rec.take().iter().any(|c| matches!(c, Command::SetFlagsMany { messages, change }
        if *messages == vec![first] && change.seen == Some(false))));
    assert!(store.snoozed().unwrap().is_empty());
    assert!(cx.debug_bounds("snoozed-button").is_none());
}

#[gpui::test]
fn the_snoozed_list_brings_mail_back_at_once(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (view, _rec, cx) = open_with(cx, store.clone());
    on_tuesday_morning(&view, cx);
    cx.simulate_keystrokes("shift-down");
    let row = center(cx, "message-0");
    cx.simulate_click(row, Modifiers::none());
    cx.simulate_keystrokes("shift-down");
    assert_eq!(view.read_with(cx, |v, _| v.state.selection().len()), 2);
    let button = center(cx, "snooze");
    cx.simulate_click(button, Modifiers::none());
    // Tomorrow 08:00.
    let tomorrow = center(cx, "snooze-choice-1");
    cx.simulate_click(tomorrow, Modifiers::none());
    assert_eq!(store.snoozed().unwrap().len(), 2);

    let open = center(cx, "snoozed-button");
    cx.simulate_click(open, Modifiers::none());
    assert!(cx.debug_bounds("snoozed-0").is_some() && cx.debug_bounds("snoozed-1").is_some());
    let back = center(cx, "snoozed-back-0");
    cx.simulate_click(back, Modifiers::none());
    assert_eq!(store.snoozed().unwrap().len(), 1);
    assert!(cx.debug_bounds("snoozed-1").is_none());
    let back = center(cx, "snoozed-back-0");
    cx.simulate_click(back, Modifiers::none());
    assert!(store.snoozed().unwrap().is_empty());
    assert!(cx.debug_bounds("snoozed").is_none(), "the empty list closes");
    assert_eq!(view.read_with(cx, |v, _| v.state.messages.len()), 30.min(crate::state::MESSAGE_PAGE as usize));
}

/// Security review finding 12 also holds for mail coming back from snooze.
#[gpui::test]
fn the_back_notice_hides_sender_and_subject_when_details_are_hidden(cx: &mut TestAppContext) {
    let store = store_with_mail();
    cx.update(crate::notify::identify);
    let (view, _rec, cx) = open_with(cx, store.clone());
    view.update(cx, |v, cx| {
        let settings = Settings { notice_details: crate::settings::NoticeDetails::Hide, ..v.settings.clone() };
        v.apply_settings(settings, cx);
    });
    on_tuesday_morning(&view, cx);
    let row = center(cx, "message-0");
    cx.simulate_click(row, Modifiers::none());
    let subject = view.read_with(cx, |v, _| v.state.selected().unwrap().subject.clone());
    cx.simulate_keystrokes("b");
    let later = center(cx, "snooze-choice-0");
    cx.simulate_click(later, Modifiers::none());

    // A sync can replace the cached id before the reminder fires.
    view.update(cx, |v, _| v.snoozed.clear());
    set_clock(&view, cx, 15, 13);
    cx.executor().advance_clock(Duration::from_secs(21));
    cx.run_until_parked();
    let shown = cx.shown_system_notifications();
    let back = shown.iter().find(|n| n.title.as_ref() == "Snoozed mail is back").expect("a notice");
    assert_eq!(back.body.as_ref(), "1 message");
    assert!(!back.body.contains(&subject));
}
