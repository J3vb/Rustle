//! The calendar screen: month and week views, week numbers, a double click makes an event.

use super::*;

#[gpui::test]
fn calendar_tab_shows_the_month_and_the_chosen_day(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_calendar(cx);
    assert_eq!(view.read_with(cx, |v, _| v.screen), Screen::Calendar);
    assert!(cx.debug_bounds("month-title").is_some());
    assert!(cx.debug_bounds("message-0").is_none(), "mail list is hidden");
    assert!(cx.debug_bounds("calendar-0").is_some() && cx.debug_bounds("calendar-1").is_some());
    // Nothing on the 12th; click the 14th, which has the standup.
    assert!(cx.debug_bounds("day-event-0").is_none());
    let day = center(cx, "day-2026-12-14");
    cx.simulate_click(day, Modifiers::none());
    assert!(cx.debug_bounds("day-event-0").is_some(), "the 14th's event is listed");
    assert!(cx.debug_bounds("day-event-1").is_none());
    // Keyboard: ten days on lands on the 24th (holiday).
    cx.simulate_keystrokes("right right right down");
    let selected = view.read_with(cx, |v, cx| v.calendar.read(cx).state.selected);
    assert_eq!(selected, chrono::NaiveDate::from_ymd_opt(2026, 12, 24).unwrap());
    assert_eq!(day_titles(&view, cx, 2026, 12, 24), vec!["Holiday"]);
    // ctrl-2 / ctrl-1 switch screens.
    cx.simulate_keystrokes("ctrl-1");
    assert_eq!(view.read_with(cx, |v, _| v.screen), Screen::Mail);
    cx.simulate_keystrokes("ctrl-2");
    assert_eq!(view.read_with(cx, |v, _| v.screen), Screen::Calendar);
}

#[gpui::test]
fn a_dense_series_shows_a_warning_until_its_calendar_is_hidden(cx: &mut TestAppContext) {
    let (store, work, _) = crate::calendar_state::tests::store_with_events();
    let file = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:many\nSUMMARY:Pulse\nDTSTART:20261130T000000\n\
                RRULE:FREQ=MINUTELY;INTERVAL=5;COUNT=12096\nEND:VEVENT\nEND:VCALENDAR";
    store.upsert_calendar_object(work, "https://x/work/many.ics", "v1", file).unwrap();
    let (view, _rec, cx) = open_with(cx, store);
    let calendar = view.read_with(cx, |v, _| v.calendar.clone());
    calendar.update(cx, |c, cx| {
        c.state.today = chrono::NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
        c.state.go_today();
        cx.notify();
    });
    let tab = center(cx, "screen-calendar");
    cx.simulate_click(tab, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("calendar-repeat-limit").is_some());
    let work = center(cx, "calendar-1");
    cx.simulate_click(work, Modifiers::none());
    assert!(cx.debug_bounds("calendar-repeat-limit").is_none());
}

#[gpui::test]
fn month_buttons_and_hiding_a_calendar(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_calendar(cx);
    let next = center(cx, "next-month");
    cx.simulate_click(next, Modifiers::none());
    let month = view.read_with(cx, |v, cx| v.calendar.read(cx).state.month);
    assert_eq!(month, chrono::NaiveDate::from_ymd_opt(2027, 1, 1).unwrap());
    let today = center(cx, "today");
    cx.simulate_click(today, Modifiers::none());
    let month = view.read_with(cx, |v, cx| v.calendar.read(cx).state.month);
    assert_eq!(month, chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());

    assert_eq!(day_titles(&view, cx, 2026, 12, 7), vec!["Standup"]);
    // Calendars are listed by account then name: Home (0), Work (1).
    let work = center(cx, "calendar-1");
    cx.simulate_click(work, Modifiers::none());
    assert!(day_titles(&view, cx, 2026, 12, 7).is_empty(), "Work is hidden");
    cx.simulate_click(work, Modifiers::none());
    assert_eq!(day_titles(&view, cx, 2026, 12, 7), vec!["Standup"]);
}

/// Review: "Calendar week view. Today: month view only."
/// Jeroen: a click on 1 January, shown grey in December, jumped to January.
#[gpui::test]
fn a_click_on_a_day_of_the_next_month_shows_that_day_and_keeps_the_month(cx: &mut TestAppContext) {
    let (store, ..) = crate::calendar_state::tests::store_with_events();
    crate::reminders::tests::add_event(&store, "ny", "New Year lunch", "20270101T120000", "20270101T140000", "");
    let (view, _rec, cx) = open_with(cx, store);
    cx.update(|_, cx| cx.bind_keys(crate::calendar_view::key_bindings()));
    let calendar = view.read_with(cx, |v, _| v.calendar.clone());
    calendar.update(cx, |c, cx| {
        c.state.today = chrono::NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
        c.state.go_today();
        cx.notify();
    });
    let tab = center(cx, "screen-calendar");
    cx.simulate_click(tab, Modifiers::none());
    let shown = |cx: &mut VisualTestContext| calendar.read_with(cx, |c, _| (c.title(), c.state.selected));
    let day = |y, m, d| chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap();

    let new_year = center(cx, "day-2027-01-01");
    cx.simulate_click(new_year, Modifiers::none());
    assert_eq!(shown(cx), ("December 2026".to_string(), day(2027, 1, 1)), "the day is chosen, December stays");
    assert!(cx.debug_bounds("day-2026-12-07").is_some(), "the same six weeks are on screen");
    assert!(cx.debug_bounds("day-event-0").is_some(), "the day's events are listed");
    assert!(day_titles(&view, cx, 2027, 1, 1).contains(&"New Year lunch".to_string()));

    let november = center(cx, "day-2026-11-30");
    cx.simulate_click(november, Modifiers::none());
    assert_eq!(shown(cx), ("December 2026".to_string(), day(2026, 11, 30)));

    // The arrows at the top and the arrow keys still change the month.
    let new_year = center(cx, "day-2027-01-01");
    cx.simulate_click(new_year, Modifiers::none());
    cx.simulate_keystrokes("right");
    assert_eq!(shown(cx), ("January 2027".to_string(), day(2027, 1, 2)));
}

#[gpui::test]
fn week_numbers_show_in_the_month_and_the_week_view_and_can_be_switched_off(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = SettingsFile(Some(dir.path().join("settings.json")));
    let (view, _rec, cx) = open_calendar(cx);
    view.update(cx, |v, cx| v.use_settings(file.clone(), cx));
    cx.run_until_parked();
    let calendar = view.read_with(cx, |v, _| v.calendar.clone());
    // December 2026 on screen: six weeks, from Monday 30 November (week 49).
    for monday in ["week-number-2026-11-30", "week-number-2026-12-07", "week-number-2027-01-04"] {
        assert!(cx.debug_bounds(monday).is_some(), "{monday}");
    }
    let number = cx.debug_bounds("week-number-2026-12-07").unwrap();
    let monday = cx.debug_bounds("day-2026-12-07").unwrap();
    assert!(number.right() <= monday.left() && number.top() == monday.top(), "in front of its week");
    let week = center(cx, "mode-week");
    cx.simulate_click(week, Modifiers::none());
    assert_eq!(calendar.read_with(cx, |c, _| c.title()), "7 – 13 December 2026 · week 50");

    open_settings_dialog(&view, cx);
    pick(cx, "week-numbers-off");
    assert!(!file.load().calendar_week_numbers, "saved");
    cx.simulate_keystrokes("escape");
    assert_eq!(calendar.read_with(cx, |c, _| c.title()), "7 – 13 December 2026");
    let month = center(cx, "mode-month");
    cx.simulate_click(month, Modifiers::none());
    assert!(cx.debug_bounds("week-number-2026-12-07").is_none());
    assert!(cx.debug_bounds("day-2026-12-07").is_some());

    // It is on again after a restart only if the setting says so.
    view.update(cx, |v, cx| v.use_settings(file.clone(), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("week-number-2026-12-07").is_none());
}

#[gpui::test]
fn the_week_view_shows_seven_days_with_events_at_their_hours(cx: &mut TestAppContext) {
    use crate::calendar_state::CalendarMode;
    let (view, _rec, cx) = open_calendar(cx);
    let calendar = view.read_with(cx, |v, _| v.calendar.clone());
    let title = |cx: &mut VisualTestContext| calendar.read_with(cx, |c, _| c.state.title());
    assert!(cx.debug_bounds("day-2026-12-07").is_some(), "the month to begin with");
    // A window too low for all 24 hours, as on a laptop.
    cx.simulate_resize(gpui::size(px(1300.), px(700.)));
    let week = center(cx, "mode-week");
    cx.simulate_click(week, Modifiers::none());
    assert!(cx.debug_bounds("week-hours").is_some());
    assert!(cx.debug_bounds("day-2026-12-07").is_none(), "the month grid is gone");
    assert_eq!(title(cx), "7 – 13 December 2026", "the week of Saturday the 12th");
    for day in 7..=13 {
        assert!(cx.debug_bounds(Box::leak(format!("week-day-2026-12-{day:02}").into_boxed_str())).is_some());
    }

    // The standup sits in Monday's column, at the height of its own hour
    // (09:30 in Brussels; the hour here follows the clock of this computer).
    let monday = chrono::NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();
    let block = calendar.read_with(cx, |c, _| c.state.blocks(monday)[0]);
    let col = cx.debug_bounds("week-col-2026-12-07").unwrap();
    let ev = cx.debug_bounds("week-event-2026-12-07-0").unwrap();
    assert!(ev.left() >= col.left() && ev.right() <= col.right(), "{ev:?} in {col:?}");
    let hour = Box::leak(format!("week-slot-2026-12-07-{:02}", block.start_min / 60).into_boxed_str());
    let slot = cx.debug_bounds(hour).unwrap();
    let into_hour = px((block.start_min % 60) as f32 / 60. * slot.size.height.as_f32());
    assert!((ev.top() - slot.top() - into_hour).abs() < px(3.), "{ev:?} starts {into_hour:?} into {slot:?}");
    assert!(ev.size.height < slot.size.height, "a quarter of an hour is shorter than an hour");
    // It opens on the morning, not on midnight.
    let hours = cx.debug_bounds("week-hours").unwrap();
    let seven = cx.debug_bounds("week-slot-2026-12-07-07").unwrap();
    assert!((seven.top() - hours.top()).abs() < px(2.), "07:00 is at the top: {seven:?} in {hours:?}");

    // The line for "now" is in today's column, and only in the week that has today.
    let now = cx.debug_bounds("week-now").expect("today is in this week");
    let saturday = cx.debug_bounds("week-col-2026-12-12").unwrap();
    assert!(now.left() >= saturday.left() && now.right() <= saturday.right(), "{now:?} in {saturday:?}");

    // Back and on go by week here; a click on a day picks it for the pane on the right.
    let next = center(cx, "next-month");
    cx.simulate_click(next, Modifiers::none());
    assert_eq!(title(cx), "14 – 20 December 2026");
    assert!(cx.debug_bounds("week-now").is_none());
    let monday = center(cx, "week-day-2026-12-14");
    cx.simulate_click(monday, Modifiers::none());
    assert!(cx.debug_bounds("day-event-0").is_some(), "the standup of the 14th is listed on the right");
    cx.simulate_keystrokes("pageup pageup");
    assert_eq!(title(cx), "30 November – 6 December 2026");

    // The choice is remembered; M and W switch too.
    view.read_with(cx, |v, _| assert_eq!(v.settings.calendar_mode, CalendarMode::Week));
    cx.simulate_keystrokes("m");
    assert!(cx.debug_bounds("week-hours").is_none());
    view.read_with(cx, |v, _| assert_eq!(v.settings.calendar_mode, CalendarMode::Month));
    cx.simulate_keystrokes("w");
    assert!(cx.debug_bounds("week-hours").is_some());
}

#[gpui::test]
fn week_view_events_at_the_same_time_share_the_width_and_all_day_events_sit_on_top(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_calendar(cx);
    let calendar = view.read_with(cx, |v, _| v.calendar.clone());
    let store = view.read_with(cx, |v, _| v.state.store().clone());
    let work = store.all_calendars().unwrap().into_iter().find(|c| c.name == "Work").unwrap().id;
    for (uid, start, end) in [("a", "100000", "120000"), ("b", "110000", "113000")] {
        let ics = format!(
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nSUMMARY:{uid}\r\nDTSTART;TZID=Europe/Brussels:20261223T{start}\r\n\
                 DTEND;TZID=Europe/Brussels:20261223T{end}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        store.upsert_calendar_object(work, &format!("https://x/work/{uid}.ics"), "e", &ics).unwrap();
    }
    calendar.update(cx, |c, cx| {
        c.state.reload();
        c.state.select(chrono::NaiveDate::from_ymd_opt(2026, 12, 23).unwrap());
        c.set_mode(crate::calendar_state::CalendarMode::Week, cx);
    });
    cx.run_until_parked();
    let a = cx.debug_bounds("week-event-2026-12-23-0").unwrap();
    let b = cx.debug_bounds("week-event-2026-12-23-1").unwrap();
    assert!(a.right() <= b.left() + px(1.), "side by side: {a:?} {b:?}");
    assert!(b.top() > a.top() && b.bottom() < a.bottom(), "the short one starts later and ends sooner");
    assert!((a.size.width - b.size.width).abs() < px(2.), "each gets half the day's width");

    // The holiday (24 to 26 December, all day) is above the hours, on each of its days.
    let hours = cx.debug_bounds("week-hours").unwrap();
    for day in ["week-all-day-2026-12-24-0", "week-all-day-2026-12-25-0", "week-all-day-2026-12-26-0"] {
        let chip = cx.debug_bounds(day).unwrap_or_else(|| panic!("{day} not drawn"));
        assert!(chip.bottom() <= hours.top() + px(1.), "{chip:?} above {hours:?}");
    }
    assert!(cx.debug_bounds("week-event-2026-12-24-0").is_none(), "an all-day event has no block in the hours");
}

#[gpui::test]
fn a_double_click_in_the_week_makes_an_event_at_that_hour_and_a_click_opens_one(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_calendar(cx);
    cx.simulate_keystrokes("w");
    let slot = center(cx, "week-slot-2026-12-09-08");
    for count in [1, 2] {
        cx.simulate_event(gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position: slot,
            modifiers: Modifiers::none(),
            click_count: count,
            first_mouse: false,
        });
        cx.simulate_event(gpui::MouseUpEvent {
            button: gpui::MouseButton::Left,
            position: slot,
            modifiers: Modifiers::none(),
            click_count: count,
        });
        cx.run_until_parked();
        if count == 1 {
            assert!(event_form_of(&view, cx).is_none(), "one click only picks the day");
            let picked = view.read_with(cx, |v, cx| v.calendar.read(cx).state.selected);
            assert_eq!(picked, chrono::NaiveDate::from_ymd_opt(2026, 12, 9).unwrap());
        }
    }
    let form = event_form_of(&view, cx).expect("a new event opens");
    let values = form.read_with(cx, |f, cx| f.values(cx));
    assert_eq!((values.start_date.as_str(), values.start_time.as_str()), ("09/12/2026", "08:00"));
    assert_eq!(values.end_time, "09:00");
    assert!(form.read_with(cx, |f, _| f.is_new()));
    cx.simulate_keystrokes("escape");
    assert!(event_form_of(&view, cx).is_none());

    // A single click on an event opens that event, and does not start a new one.
    let standup = center(cx, "week-event-2026-12-07-0");
    cx.simulate_click(standup, Modifiers::none());
    let form = event_form_of(&view, cx).expect("the standup opens");
    assert!(!form.read_with(cx, |f, _| f.is_new()));
    assert_eq!(form.read_with(cx, |f, cx| f.values(cx).title), "Standup");
}
