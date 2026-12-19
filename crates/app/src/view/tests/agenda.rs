//! Today's agenda under the folder list.

use super::*;

fn store_with_today(events: &[(&str, &str)]) -> Store {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let cal = store.upsert_calendar(account, "https://x/cal/", "Work", None).unwrap();
    let today = chrono::Local::now().date_naive().format("%Y%m%d");
    for (ix, (summary, time)) in events.iter().enumerate() {
        let start = if time.is_empty() {
            format!("DTSTART;VALUE=DATE:{today}")
        } else {
            format!("DTSTART:{today}T{time}00\r\nDTEND:{today}T{time}30")
        };
        let ics = format!(
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a{ix}\r\nSUMMARY:{summary}\r\n{start}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        store.upsert_calendar_object(cal, &format!("https://x/cal/{ix}.ics"), "e", &ics).unwrap();
    }
    store
}

#[gpui::test]
fn todays_events_show_under_the_folders_and_open_the_calendar(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_today(&[("Standup", "0930"), ("Birthday", "")]));
    assert!(cx.debug_bounds("agenda").is_some());
    let titles = view.read_with(cx, |v, cx| {
        let today = chrono::Local::now().date_naive();
        v.calendar.read(cx).state.agenda(today).into_iter().map(|(_, o)| o.summary).collect::<Vec<_>>()
    });
    assert_eq!(titles, vec!["Birthday", "Standup"], "all day first");
    assert!(cx.debug_bounds("agenda-item-1").is_some());
    let item = center(cx, "agenda-item-1");
    cx.simulate_click(item, Modifiers::none());
    view.read_with(cx, |v, cx| {
        assert_eq!(v.screen, Screen::Calendar);
        assert_eq!(v.calendar.read(cx).state.selected, chrono::Local::now().date_naive());
    });
}

#[gpui::test]
fn an_empty_day_says_so_and_the_setting_hides_it(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_today(&[]));
    assert!(cx.debug_bounds("agenda-empty").is_some());
    view.update(cx, |v, cx| v.apply_settings(Settings { show_agenda: false, ..Settings::default() }, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("agenda").is_none());
}

#[gpui::test]
fn no_agenda_without_calendars(cx: &mut TestAppContext) {
    let (_view, _rec, cx) = open_with(cx, store_with_mail());
    assert!(cx.debug_bounds("agenda").is_none());
}

#[gpui::test]
fn the_clock_refreshes_todays_agenda_even_with_reminders_off(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_today(&[("Today", "")]));
    assert!(cx.debug_bounds("agenda-item-0").is_some());
    view.update(cx, |v, cx| {
        v.settings.calendar_reminders = false;
        v.fixed_now = Some((chrono::Local::now() + chrono::Duration::days(1)).naive_local());
        v.reminder_beat(cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("agenda-empty").is_some());
}
