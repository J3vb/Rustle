//! Calendar reminders: the notice, snooze, dismiss, and turning them off.

use super::*;

/// A window on the fixture calendar plus a dentist visit (14 December, 10:00,
/// reminder a quarter before), with the clock set by the test.
fn open_with_dentist(cx: &mut TestAppContext) -> (Entity<MailView>, Store, &mut VisualTestContext) {
    let store = crate::reminders::tests::store_with_dentist();
    cx.update(crate::notify::identify);
    let (view, _rec, cx) = open_with(cx, store.clone());
    cx.update(|window, cx| crate::notify::open_on_click(window, &view, cx));
    (view, store, cx)
}

/// Set the clock and let the reminders look at it, as the timer does every 20 seconds.
fn at_time(view: &Entity<MailView>, cx: &mut VisualTestContext, day: u32, h: u32, m: u32) {
    view.update(cx, |v, cx| {
        v.fixed_now = Some(crate::reminders::tests::at(day, h, m));
        v.plan_reminders(cx);
        v.check_reminders(cx);
    });
    cx.run_until_parked();
}

/// Review: "Reminders: VALARM is ignored today."
#[gpui::test]
fn a_calendar_reminder_shows_a_notice_and_a_line_and_dismiss_is_remembered(cx: &mut TestAppContext) {
    let (view, store, cx) = open_with_dentist(cx);
    at_time(&view, cx, 14, 9, 44);
    assert!(cx.shown_system_notifications().is_empty(), "a minute too early");
    assert!(cx.debug_bounds("reminder-bar").is_none());

    at_time(&view, cx, 14, 9, 45);
    let shown = cx.shown_system_notifications();
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(shown[0].title.as_ref(), "Dentist");
    assert_eq!(shown[0].body.as_ref(), "10:00 – 10:30 · in 15 minutes\nMain street 5");
    assert_eq!(shown[0].actions.len(), 2, "snooze and dismiss");
    assert!(cx.debug_bounds("reminder-0").is_some(), "and a line in the window, also on the mail screen");
    assert!(cx.debug_bounds("reminder-dismiss-all").is_none(), "one line needs no dismiss-all");

    // Time goes on: the line stays, no second notice.
    at_time(&view, cx, 14, 9, 50);
    assert_eq!(cx.shown_system_notifications().len(), 1);
    assert!(cx.debug_bounds("reminder-0").is_some());

    let dismiss = center(cx, "reminder-dismiss-0");
    cx.simulate_click(dismiss, Modifiers::none());
    assert!(cx.debug_bounds("reminder-bar").is_none());
    assert!(cx.delivered_system_notifications().is_empty(), "the system's notice goes away with it");
    at_time(&view, cx, 14, 9, 51);
    assert_eq!(cx.shown_system_notifications().len(), 1, "it does not come back");
    // Saved, so it also stays away after closing and opening Rustle.
    assert_eq!(store.reminders_done().unwrap().len(), 1);
    let (again, _rec, cx) = open_with(cx, store);
    at_time(&again, cx, 14, 9, 52);
    assert!(cx.debug_bounds("reminder-bar").is_none());
}

#[gpui::test]
fn snooze_hides_a_reminder_for_ten_minutes(cx: &mut TestAppContext) {
    let (view, store, cx) = open_with_dentist(cx);
    at_time(&view, cx, 14, 9, 45);
    let snooze = center(cx, "reminder-snooze-0");
    cx.simulate_click(snooze, Modifiers::none());
    assert!(cx.debug_bounds("reminder-bar").is_none());
    assert!(store.reminders_done().unwrap().is_empty(), "snoozed is not dismissed");
    at_time(&view, cx, 14, 9, 54);
    assert!(cx.debug_bounds("reminder-bar").is_none(), "nine minutes later");
    assert_eq!(cx.shown_system_notifications().len(), 1);
    at_time(&view, cx, 14, 9, 55);
    assert!(cx.debug_bounds("reminder-0").is_some(), "back after ten minutes");
    let shown = cx.shown_system_notifications();
    assert_eq!(shown.len(), 2, "with a new notice");
    assert_eq!(shown[1].body.as_ref(), "10:00 – 10:30 · in 5 minutes\nMain street 5");
}

#[gpui::test]
fn the_buttons_on_a_reminder_notice_work_and_a_click_on_it_shows_the_day(cx: &mut TestAppContext) {
    let (view, store, cx) = open_with_dentist(cx);
    at_time(&view, cx, 14, 9, 45);
    let tag = cx.shown_system_notifications()[0].tag.clone();
    let press = |cx: &mut VisualTestContext, action: Option<&'static str>| {
        cx.simulate_system_notification_response(gpui::SystemNotificationResponse {
            tag: tag.clone(),
            action_id: action.map(Into::into),
        });
        cx.run_until_parked();
    };

    // A click on the notice itself: the calendar, on that day. The line stays.
    press(cx, None);
    view.read_with(cx, |v, cx| {
        assert_eq!(v.screen, Screen::Calendar);
        assert_eq!(v.calendar.read(cx).state.selected, chrono::NaiveDate::from_ymd_opt(2026, 12, 14).unwrap());
    });
    assert!(cx.debug_bounds("reminder-0").is_some(), "the line is there on the calendar screen too");
    assert!(cx.debug_bounds("day-event-0").is_some(), "the dentist is listed for the day");

    press(cx, Some(crate::reminders::ACTION_SNOOZE));
    assert!(cx.debug_bounds("reminder-bar").is_none());
    at_time(&view, cx, 14, 9, 56);
    assert!(cx.debug_bounds("reminder-0").is_some(), "snoozed from the notice: back after ten minutes");

    press(cx, Some(crate::reminders::ACTION_DISMISS));
    assert!(cx.debug_bounds("reminder-bar").is_none());
    assert_eq!(store.reminders_done().unwrap().len(), 1);

    // "Show in calendar" on the line does the same as a click on the notice.
    let alarm = crate::reminders::tests::ALARM_15;
    crate::reminders::tests::add_event(&store, "lunch", "Lunch", "20261215T120000", "20261215T130000", alarm);
    view.update(cx, |v, cx| v.show_screen(Screen::Mail, cx));
    at_time(&view, cx, 15, 11, 45);
    let open = center(cx, "reminder-open-0");
    cx.simulate_click(open, Modifiers::none());
    view.read_with(cx, |v, cx| {
        assert_eq!(v.screen, Screen::Calendar);
        assert_eq!(v.calendar.read(cx).state.selected, chrono::NaiveDate::from_ymd_opt(2026, 12, 15).unwrap());
    });
}

#[gpui::test]
fn several_reminders_can_be_dismissed_at_once_and_a_sync_brings_new_ones(cx: &mut TestAppContext) {
    use crate::reminders::tests::add_event;
    let (store, ..) = crate::calendar_state::tests::store_with_events();
    let account = store.list_accounts().unwrap()[0].id;
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    view.update(cx, |v, _| v.fixed_now = Some(crate::reminders::tests::at(14, 9, 50)));
    // The phone added events; the sync brought them in. No waiting for the next look at the clock.
    for id in ["a", "b", "c", "d"] {
        add_event(&store, id, id, "20261214T100000", "20261214T110000", crate::reminders::tests::ALARM_15);
    }
    rec.events.try_send(Event::CalendarSynced { account, changed: true }).unwrap();
    cx.run_until_parked();
    assert_eq!(cx.shown_system_notifications().len(), 4);
    for line in ["reminder-0", "reminder-1", "reminder-2", "reminder-more", "reminder-dismiss-all"] {
        assert!(cx.debug_bounds(line).is_some(), "{line} not drawn");
    }
    assert!(cx.debug_bounds("reminder-3").is_none(), "three lines at most, then 'and 1 more'");

    let all = center(cx, "reminder-dismiss-all");
    cx.simulate_click(all, Modifiers::none());
    assert!(cx.debug_bounds("reminder-bar").is_none());
    assert_eq!(store.reminders_done().unwrap().len(), 4);
    assert!(cx.delivered_system_notifications().is_empty());
}

#[gpui::test]
fn with_reminders_off_nothing_is_shown_until_they_are_turned_on(cx: &mut TestAppContext) {
    let (view, _store, cx) = open_with_dentist(cx);
    open_settings_dialog(&view, cx);
    pick(cx, "reminders-off");
    cx.simulate_keystrokes("escape");
    assert!(!view.read_with(cx, |v, _| v.settings.calendar_reminders));
    at_time(&view, cx, 14, 9, 45);
    assert!(cx.shown_system_notifications().is_empty());
    assert!(cx.debug_bounds("reminder-bar").is_none());

    // Turned on again: what is due shows at once.
    open_settings_dialog(&view, cx);
    pick(cx, "reminders-on");
    assert_eq!(cx.shown_system_notifications().len(), 1);
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("reminder-0").is_some());
}

/// The real timer: a first look two seconds after start, then every 20 seconds.
#[gpui::test]
fn reminders_are_checked_by_the_clock_itself(cx: &mut TestAppContext) {
    let (view, _store, cx) = open_with_dentist(cx);
    view.update(cx, |v, _| v.fixed_now = Some(crate::reminders::tests::at(14, 9, 40)));
    cx.executor().advance_clock(Duration::from_secs(3));
    cx.run_until_parked();
    assert!(cx.shown_system_notifications().is_empty(), "looked, nothing due yet");
    view.update(cx, |v, _| v.fixed_now = Some(crate::reminders::tests::at(14, 9, 45)));
    cx.executor().advance_clock(Duration::from_secs(21));
    cx.run_until_parked();
    assert_eq!(cx.shown_system_notifications().len(), 1);
    assert!(cx.debug_bounds("reminder-0").is_some());
}

#[gpui::test]
fn a_snooze_keeps_its_deadline_on_restart(cx: &mut TestAppContext) {
    let (view, store, cx) = open_with_dentist(cx);
    at_time(&view, cx, 14, 9, 45);
    let snooze = center(cx, "reminder-snooze-0");
    cx.simulate_click(snooze, Modifiers::none());
    assert_eq!(store.reminder_snoozes().unwrap().len(), 1);
    let (again, _rec, cx) = open_with(cx, store);
    at_time(&again, cx, 14, 9, 47);
    assert!(cx.debug_bounds("reminder-bar").is_none());
    at_time(&again, cx, 14, 9, 55);
    assert!(cx.debug_bounds("reminder-0").is_some());
}
