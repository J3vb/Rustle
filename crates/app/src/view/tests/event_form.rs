//! The event form: new, edit and delete events, reminders, repeats, and calendar errors.

use super::*;

fn select_day(view: &Entity<MailView>, cx: &mut VisualTestContext, day: u32) {
    let calendar = view.read_with(cx, |v, _| v.calendar.clone());
    calendar.update(cx, |c, cx| {
        c.state.select(chrono::NaiveDate::from_ymd_opt(2026, 12, day).unwrap());
        cx.notify();
    });
    cx.run_until_parked();
}

#[gpui::test]
fn new_event_from_the_day_pane(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_calendar(cx);
    select_day(&view, cx, 15);
    {
        let at = center(cx, "new-event");
        cx.simulate_click(at, Modifiers::none());
    }
    assert!(event_form_of(&view, cx).is_some());
    // Letters that are calendar shortcuts (t = today, n = new) go into the title.
    cx.simulate_input("Lunch with Tom");
    cx.simulate_keystrokes("tab tab");
    cx.simulate_input(" ");
    cx.simulate_keystrokes("enter");
    let calendar = view.read_with(cx, |v, cx| v.calendar.read(cx).state.selected);
    assert_eq!(calendar, chrono::NaiveDate::from_ymd_opt(2026, 12, 15).unwrap(), "typing moved nothing");
    let home = view.read_with(cx, |v, cx| v.calendar.read(cx).state.calendars[0].id);
    match &rec.take()[..] {
        [Command::SaveEvent(d)] => {
            assert_eq!(d.fields.summary, "Lunch with Tom");
            assert_eq!(d.calendar, home, "first calendar on screen");
            assert_eq!(d.target, None);
            assert!(d.change_times);
            assert_eq!(d.fields.reminder, rustle_calendar::ReminderChoice::Off, "none chosen, none asked");
            // The calendar's today is the 12th (see `open_calendar`), so the 15th starts at
            // 9:00, whatever the real date is.
            let nine = chrono::NaiveDate::from_ymd_opt(2026, 12, 15).unwrap().and_hms_opt(9, 0, 0).unwrap();
            let start = rustle_calendar::DisplayZone::Local.to_utc(nine).unwrap();
            assert_eq!(d.fields.when, rustle_calendar::When::Timed { start, end: start + chrono::Duration::hours(1) });
        }
        other => panic!("{other:?}"),
    }
    assert!(cx.debug_bounds("event-busy").is_some());
    assert!(cx.debug_bounds("event-reminder-30").is_none());
    assert!(cx.debug_bounds("event-all-day").is_none());
    assert!(cx.debug_bounds("event-save").is_none());
    assert!(cx.debug_bounds("event-cancel").is_some());

    let account = view.read_with(cx, |v, _| v.state.store().list_accounts().unwrap()[0].id);
    let request = event_form_of(&view, cx).unwrap().read_with(cx, |f, _| f.request.unwrap());
    rec.events.try_send(Event::EventSaved { account, deleted: false, request }).unwrap();
    cx.run_until_parked();
    assert!(event_form_of(&view, cx).is_none(), "closes once saved");

    cx.simulate_keystrokes("n");
    assert!(event_form_of(&view, cx).is_some(), "N opens it too");
    cx.simulate_keystrokes("escape");
    assert!(event_form_of(&view, cx).is_none());
    assert!(rec.take().is_empty());
}

#[gpui::test]
fn the_result_of_a_closed_form_never_closes_its_replacement(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_calendar(cx);
    let account = view.read_with(cx, |v, _| v.state.store().list_accounts().unwrap()[0].id);
    cx.simulate_keystrokes("n");
    cx.simulate_input("First");
    let request = save_event_form(&rec, cx).request;
    cx.simulate_keystrokes("escape n");
    cx.simulate_input("Second");
    let second = save_event_form(&rec, cx);
    assert_ne!(request, second.request);
    let failed = Event::EventFailed { error: "earlier form".into(), needs_sign_in: false, request };
    rec.events.try_send(failed).unwrap();
    rec.events.try_send(Event::EventSaved { account, deleted: false, request }).unwrap();
    cx.run_until_parked();
    let form = event_form_of(&view, cx).expect("still editing Second");
    form.read_with(cx, |f, cx| {
        assert!(f.error.is_none());
        assert_eq!(f.values(cx).title, "Second");
        assert_eq!(f.request, Some(second.request));
    });
}

/// Click a choice in the event form's reminder row.
fn pick_reminder(cx: &mut VisualTestContext, key: &'static str) {
    let at = center(cx, key);
    cx.simulate_click(at, Modifiers::none());
}

fn save_event_form(rec: &crate::link::Recorder, cx: &mut VisualTestContext) -> rustle_engine::EventDraft {
    let at = center(cx, "event-save");
    cx.simulate_click(at, Modifiers::none());
    match rec.take().as_slice() {
        [Command::SaveEvent(d)] => d.clone(),
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn a_new_event_can_get_a_reminder(cx: &mut TestAppContext) {
    use rustle_calendar::ReminderChoice;
    let (view, rec, cx) = open_calendar(cx);
    select_day(&view, cx, 15);
    cx.simulate_keystrokes("n");
    let form = event_form_of(&view, cx).expect("N opens the form");
    assert_eq!(form.read_with(cx, |f, _| f.reminder), None, "a new event starts without one");
    for key in [
        "event-reminder-none",
        "event-reminder-0",
        "event-reminder-5",
        "event-reminder-15",
        "event-reminder-30",
        "event-reminder-60",
        "event-reminder-1440",
    ] {
        assert!(cx.debug_bounds(key).is_some(), "{key}");
    }
    cx.simulate_input("Dentist");
    pick_reminder(cx, "event-reminder-30");
    assert_eq!(form.read_with(cx, |f, _| f.reminder), Some(30));
    // The keyboard still works after the click: Enter saves.
    cx.simulate_keystrokes("enter");
    match rec.take().as_slice() {
        [Command::SaveEvent(d)] => {
            assert_eq!(d.fields.summary, "Dentist");
            assert_eq!(d.fields.reminder, ReminderChoice::Before(30));
        }
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn an_event_shows_its_reminder_and_only_a_changed_one_is_sent(cx: &mut TestAppContext) {
    use rustle_calendar::ReminderChoice;
    let store = crate::reminders::tests::store_with_dentist();
    crate::reminders::tests::add_event(
        &store,
        "late",
        "Late",
        "20261217T100000",
        "20261217T110000",
        "BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER;RELATED=END:-PT10M\r\nEND:VALARM\r\n",
    );
    // One with a reminder time that is not in the usual row.
    crate::reminders::tests::add_event(
        &store,
        "walk",
        "Walk",
        "20261216T100000",
        "20261216T103000",
        "BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT10M\r\nEND:VALARM\r\n",
    );
    let (view, rec, cx) = open_with(cx, store);
    let account = view.read_with(cx, |v, _| v.state.store().list_accounts().unwrap()[0].id);
    let open = |cx: &mut VisualTestContext, day: u32, title: &str| {
        let calendar = view.read_with(cx, |v, _| v.calendar.clone());
        let event = calendar.update(cx, |c, cx| {
            c.state.today = chrono::NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
            c.state.go_today();
            cx.notify();
            let day = chrono::NaiveDate::from_ymd_opt(2026, 12, day).unwrap();
            c.state.day(day).iter().find(|e| e.occurrence.summary == title).cloned().expect("event on that day")
        });
        view.update(cx, |v, cx| v.open_event_form(crate::event_form::Target::Existing(Box::new(event)), cx));
        cx.run_until_parked();
        view.read_with(cx, |v, _| v.event_form.as_deref().cloned()).expect("form open")
    };
    let saved = |cx: &mut VisualTestContext| {
        let request = event_form_of(&view, cx).unwrap().read_with(cx, |f, _| f.request.unwrap());
        rec.events.try_send(Event::EventSaved { account, deleted: false, request }).unwrap();
        cx.run_until_parked();
    };

    let form = open(cx, 14, "Dentist");
    assert_eq!(form.read_with(cx, |f, _| f.reminder), Some(15), "the form shows what the event has");
    assert_eq!(save_event_form(&rec, cx).fields.reminder, ReminderChoice::Keep, "untouched: left as it is");
    saved(cx);

    let form = open(cx, 14, "Dentist");
    pick_reminder(cx, "event-reminder-60");
    assert_eq!(form.read_with(cx, |f, _| f.reminder), Some(60));
    let draft = save_event_form(&rec, cx);
    assert_eq!(draft.fields.reminder, ReminderChoice::Before(60));
    assert_eq!(draft.fields.summary, "Dentist", "the rest of the event is sent as it was");
    saved(cx);

    open(cx, 14, "Dentist");
    pick_reminder(cx, "event-reminder-none");
    assert_eq!(save_event_form(&rec, cx).fields.reminder, ReminderChoice::Off);
    saved(cx);

    // Ten minutes is not a usual choice: the event's own time gets a place in the row.
    let form = open(cx, 16, "Walk");
    assert_eq!(form.read_with(cx, |f, _| f.reminder), Some(10));
    assert!(cx.debug_bounds("event-reminder-10").is_some());
    pick_reminder(cx, "event-reminder-5");
    assert!(cx.debug_bounds("event-reminder-10").is_some(), "still there to go back to");
    pick_reminder(cx, "event-reminder-10");
    assert_eq!(save_event_form(&rec, cx).fields.reminder, ReminderChoice::Keep);
    saved(cx);

    open(cx, 17, "Late");
    assert!(cx.debug_bounds("event-reminder-custom").is_some());
    let draft = save_event_form(&rec, cx);
    assert_eq!(draft.fields.reminder, ReminderChoice::Keep);
    assert!(!draft.change_times);
    saved(cx);

    open(cx, 17, "Late");
    pick_reminder(cx, "event-reminder-none");
    assert_eq!(save_event_form(&rec, cx).fields.reminder, ReminderChoice::Off);
    saved(cx);

    // An event without one does not offer the odd choice.
    let form = open(cx, 24, "Holiday");
    assert_eq!(form.read_with(cx, |f, _| f.reminder), None);
    assert!(cx.debug_bounds("event-reminder-10").is_none());
}

#[gpui::test]
fn reselecting_one_day_overrides_outlooks_exact_minutes(cx: &mut TestAppContext) {
    use crate::calendar_state::{CalendarState, tests::store_with_events};
    use rustle_calendar::DisplayZone;
    use rustle_protocol::graph::{event_json, event_to_ics};

    let (store, work, _) = store_with_events();
    let original = serde_json::json!({
        "id": "appointment", "subject": "Visit",
        "start": {"dateTime": "2026-03-29T08:00:00"},
        "end": {"dateTime": "2026-03-29T09:00:00"},
        "isReminderOn": true, "reminderMinutesBeforeStart": 1440,
    });
    let ics = event_to_ics(&original).unwrap();
    store.upsert_calendar_object(work, "appointment", "e", &ics).unwrap();
    let day = chrono::NaiveDate::from_ymd_opt(2026, 3, 29).unwrap();
    let zone = DisplayZone::Zone(chrono_tz::Europe::Brussels);
    let state = CalendarState::new(store.clone(), day, zone);
    let event = state.day(day)[0].clone();
    assert_eq!(event.occurrence.exact_reminder_minutes, Some(1440));
    let (view, rec, cx) = open_with(cx, store);
    view.update(cx, |v, cx| {
        v.calendar.update(cx, |c, _| c.state = state);
        v.open_event_form(crate::event_form::Target::Existing(Box::new(event)), cx);
    });
    cx.run_until_parked();
    pick_reminder(cx, "event-reminder-15");
    pick_reminder(cx, "event-reminder-1440");
    let draft = save_event_form(&rec, cx);
    let patch = event_json(&draft.fields, draft.change_times);
    assert_eq!(patch["reminderMinutesBeforeStart"], 1380);
}

#[gpui::test]
fn edit_and_delete_an_event(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_calendar(cx);
    select_day(&view, cx, 24);
    {
        let at = center(cx, "day-event-0");
        cx.simulate_click(at, Modifiers::none());
    }
    let form = event_form_of(&view, cx).expect("click opens the event");
    let values = form.read_with(cx, |f, cx| f.values(cx));
    assert_eq!((values.title.as_str(), values.all_day), ("Holiday", true));
    assert_eq!((values.start_date.as_str(), values.end_date.as_str()), ("24/12/2026", "26/12/2026"));

    {
        let at = center(cx, "event-delete");
        cx.simulate_click(at, Modifiers::none());
    }
    assert!(rec.take().is_empty(), "first click only asks");
    {
        let at = center(cx, "event-delete");
        cx.simulate_click(at, Modifiers::none());
    }
    match &rec.take()[..] {
        [Command::DeleteEvent { target, series: false, .. }] => assert_eq!(target.url, "https://x/home/2.ics"),
        other => panic!("{other:?}"),
    }

    let request = form.read_with(cx, |f, _| f.request.unwrap());
    let failure = Event::EventFailed { error: "server said 500".into(), needs_sign_in: false, request };
    rec.events.try_send(failure).unwrap();
    cx.run_until_parked();
    assert!(event_form_of(&view, cx).is_some(), "stays open to retry");
    assert!(cx.debug_bounds("event-error").is_some());
    assert!(cx.debug_bounds("event-busy").is_none());
    assert!(cx.debug_bounds("event-save").is_some());
    assert!(cx.debug_bounds("event-all-day").is_some());
    assert_eq!(form.read_with(cx, |f, cx| f.values(cx).title), "Holiday");
}

#[gpui::test]
fn a_repeating_event_keeps_its_times(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_calendar(cx);
    select_day(&view, cx, 14);
    {
        let at = center(cx, "day-event-0");
        cx.simulate_click(at, Modifiers::none());
    }
    assert!(cx.debug_bounds("event-repeats").is_some());
    assert!(cx.debug_bounds("event-all-day").is_none());
    cx.simulate_input(" (weekly)");
    {
        let at = center(cx, "event-save");
        cx.simulate_click(at, Modifiers::none());
    }
    match &rec.take()[..] {
        [Command::SaveEvent(d)] => {
            let target = d.target.as_ref().unwrap();
            assert_eq!(target.url, "https://x/work/1.ics");
            assert_eq!(target.etag, "e");
            assert!(!d.change_times);
            assert!(
                d.fields.summary.starts_with("Standup") && d.fields.summary.ends_with("(weekly)"),
                "{}",
                d.fields.summary
            );
        }
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn a_bad_date_is_explained_before_sending(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_calendar(cx);
    {
        let at = center(cx, "new-event");
        cx.simulate_click(at, Modifiers::none());
    }
    cx.simulate_input("Dentist");
    let form = event_form_of(&view, cx).unwrap();
    form.update(cx, |f, cx| f.set_all_day(true, cx));
    cx.simulate_keystrokes("tab");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("someday");
    cx.simulate_keystrokes("enter");
    assert!(rec.take().is_empty());
    let err = form.read_with(cx, |f, _| f.error.clone()).unwrap_or_default();
    assert!(err.contains("Start date"), "{err}");
}

#[gpui::test]
fn calendar_reloads_after_sync_and_shows_sign_in_problems(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_calendar(cx);
    let store = view.read_with(cx, |v, _| v.state.store().clone());
    let account = store.list_accounts().unwrap()[0].id;
    let work = store.all_calendars().unwrap().into_iter().find(|c| c.name == "Work").unwrap().id;
    store
        .upsert_calendar_object(
            work,
            "https://x/work/new.ics",
            "e",
            "BEGIN:VEVENT\nUID:n\nSUMMARY:Dentist\nDTSTART:20261215T130000Z\nDTEND:20261215T133000Z\nEND:VEVENT",
        )
        .unwrap();
    assert!(day_titles(&view, cx, 2026, 12, 15).is_empty());
    rec.events.try_send(Event::CalendarSynced { account, changed: true }).unwrap();
    cx.run_until_parked();
    assert_eq!(day_titles(&view, cx, 2026, 12, 15), vec!["Dentist"]);

    rec.events.try_send(Event::CalendarFailed { account, error: "403".into(), needs_sign_in: true }).unwrap();
    cx.run_until_parked();
    let problems = view.read_with(cx, |v, cx| v.calendar.read(cx).problems.clone());
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[&account], "me@example.org: sign in again to allow calendar access.");

    let second = store.insert_account(&preset(Provider::Custom, "other@example.org", "Other")).unwrap();
    rec.events.try_send(Event::CalendarSynced { account: second, changed: false }).unwrap();
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, cx| v.calendar.read(cx).problems.clone()), problems);

    let web = store.add_web_calendar(account, "https://x/dates.ics", "Holidays").unwrap();
    let ics = "BEGIN:VEVENT\nUID:w\nSUMMARY:Web\nDTSTART;VALUE=DATE:20261216\nEND:VEVENT";
    store.replace_web_calendar(web, ics, 42).unwrap();
    rec.events.try_send(Event::WebCalendarAdded { account, name: "Holidays".into(), request: 1 }).unwrap();
    cx.run_until_parked();
    assert_eq!(day_titles(&view, cx, 2026, 12, 16), vec!["Web"]);
    assert_eq!(view.read_with(cx, |v, cx| v.calendar.read(cx).problems.clone()), problems);

    assert!(store.remove_web_calendar(web).unwrap());
    rec.events.try_send(Event::WebCalendarsChanged { account }).unwrap();
    cx.run_until_parked();
    assert!(day_titles(&view, cx, 2026, 12, 16).is_empty());
    assert_eq!(view.read_with(cx, |v, cx| v.calendar.read(cx).problems.clone()), problems);

    let web = store.add_web_calendar(account, "https://x/dates.ics", "Holidays").unwrap();
    store.replace_web_calendar(web, ics, 42).unwrap();
    let failed = Event::CalendarFailed { account, error: "503".into(), needs_sign_in: false };
    rec.events.try_send(failed).unwrap();
    cx.run_until_parked();
    assert_eq!(day_titles(&view, cx, 2026, 12, 16), vec!["Web"]);
    rec.events.try_send(Event::CalendarSynced { account, changed: false }).unwrap();
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, cx| v.calendar.read(cx).problems.is_empty()));
}

/// R8CHECK-1: a sync that ran into the account's removal left a line with no address.
#[gpui::test]
fn a_calendar_error_about_a_removed_account_is_not_shown(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let gone = rustle_domain::AccountId(999);
    let error = "database error: FOREIGN KEY constraint failed".to_string();
    rec.events.try_send(Event::CalendarFailed { account: gone, error, needs_sign_in: false }).unwrap();
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, cx| v.calendar.read(cx).problems.is_empty()));
}

/// A switched-off Google API was reported as "sign in again", which cannot fix it.
#[gpui::test]
fn a_calendar_or_contacts_error_about_a_switched_off_api_says_what_to_switch_on(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let gmail = store.insert_account(&preset(Provider::Gmail, "me@gmail.com", "Me")).unwrap();
    let (view, rec, cx) = open_with(cx, store);
    let error = "calendar server: calendar server said 403: the API is switched off".to_string();
    rec.events.try_send(Event::CalendarFailed { account: gmail, error, needs_sign_in: false }).unwrap();
    cx.run_until_parked();
    let problems = view.read_with(cx, |v, cx| v.calendar.read(cx).problems.clone());
    assert_eq!(problems.len(), 1);
    assert!(problems[&gmail].starts_with("me@gmail.com: An API that Rustle needs is switched off"), "{problems:?}");
    assert!(problems[&gmail].contains("CalDAV API") && problems[&gmail].contains("APIs & Services"), "{problems:?}");
    assert!(!problems[&gmail].contains("403"), "no raw error: {problems:?}");

    let error = "login failed: Google contacts said 403: a permission is missing".to_string();
    rec.events.try_send(Event::ContactsFailed { account: gmail, error, needs_sign_in: true }).unwrap();
    cx.run_until_parked();
    let status = view.read_with(cx, |v, _| v.state.status.clone());
    match status {
        crate::state::Status::Error(text) => {
            assert!(text.starts_with("me@gmail.com contacts: Rustle did not get all the permissions"), "{text}");
            assert!(text.contains("tick every box"), "{text}");
        }
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn the_original_two_day_outlook_option_survives_repeated_changes(cx: &mut TestAppContext) {
    use crate::calendar_state::{CalendarState, tests::store_with_events};
    use rustle_calendar::DisplayZone;
    use rustle_protocol::graph::event_to_ics;

    let (store, work, _) = store_with_events();
    let original = serde_json::json!({
        "id": "appointment", "subject": "Visit",
        "start": {"dateTime": "2026-03-29T08:00:00"},
        "end": {"dateTime": "2026-03-29T09:00:00"},
        "isReminderOn": true, "reminderMinutesBeforeStart": 2880,
    });
    let ics = event_to_ics(&original).unwrap();
    store.upsert_calendar_object(work, "appointment", "e", &ics).unwrap();
    let day = chrono::NaiveDate::from_ymd_opt(2026, 3, 29).unwrap();
    let state = CalendarState::new(store.clone(), day, DisplayZone::Zone(chrono_tz::Europe::Brussels));
    let event = state.day(day)[0].clone();
    assert_eq!(event.occurrence.exact_reminder_minutes, Some(2880));
    let (view, rec, cx) = open_with(cx, store);
    view.update(cx, |v, cx| {
        v.calendar.update(cx, |c, _| c.state = state);
        v.open_event_form(crate::event_form::Target::Existing(Box::new(event)), cx);
    });
    cx.run_until_parked();
    pick_reminder(cx, "event-reminder-15");
    pick_reminder(cx, "event-reminder-2880");
    pick_reminder(cx, "event-reminder-15");
    assert!(cx.debug_bounds("event-reminder-2880").is_some());
    assert_eq!(save_event_form(&rec, cx).fields.reminder, rustle_calendar::ReminderChoice::Before(15));
}

/// EVERYDAY-1: on Outlook "New event" started in the holidays calendar, the first by name,
/// where saving fails. It starts in the default calendar, never in a read-only one.
#[gpui::test]
fn everyday1_a_new_event_starts_in_the_default_calendar(cx: &mut TestAppContext) {
    let store = store_with_mail();
    store.insert_account(&preset(Provider::Gmail, "me@gmail.com", "Me")).unwrap();
    let accounts = store.list_accounts().unwrap();
    let add = |account: usize, name: &str, can_edit: bool, is_default: bool| {
        let url = format!("https://graph.example/{account}/{name}");
        let id = store.upsert_calendar(accounts[account].id, &url, name, None).unwrap();
        store.set_calendar_rights(id, can_edit, is_default).unwrap();
        id
    };
    let holidays = add(0, "Belgium holidays", false, false);
    let extra = add(0, "Birthdays", true, false);
    let own = add(0, "Calendar", true, true);
    // The default of a later account does not pull new events over to it.
    add(1, "Agenda", true, true);
    let (view, _rec, cx) = open_calendar_of(cx, store);
    let starts_in = |cx: &mut VisualTestContext| {
        cx.simulate_keystrokes("n");
        let form = event_form_of(&view, cx).expect("form open");
        let id = form.read_with(cx, |f, _| f.calendar);
        cx.simulate_keystrokes("escape");
        id
    };
    assert_eq!(starts_in(cx), own);
    // The default is not on screen: the next one that is, not the read-only one.
    let calendar = view.read_with(cx, |v, _| v.calendar.clone());
    calendar.update(cx, |c, _| c.state.toggle_calendar(own));
    assert!(!calendar.read_with(cx, |c, _| c.state.hidden.contains(&holidays)));
    assert_eq!(starts_in(cx), extra);
}

/// The bounds of `selector`, which has to be drawn.
fn shown(cx: &mut VisualTestContext, selector: &'static str) -> gpui::Bounds<gpui::Pixels> {
    cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} not drawn"))
}

/// The field `name` is wholly inside the part of the dialog that scrolls.
fn in_view(cx: &mut VisualTestContext, name: &'static str) -> bool {
    let (area, field) = (shown(cx, "event-body"), shown(cx, name));
    field.top() >= area.top() && field.bottom() <= area.bottom()
}

/// The title and the buttons are on screen, and the fields lie between them.
fn frame_stays(cx: &mut VisualTestContext, window_h: f32, buttons: &[&'static str]) {
    let form = shown(cx, "event-form");
    assert!(form.top() >= px(0.) && form.bottom() <= px(window_h), "the dialog fits: {form:?}");
    let (heading, area) = (shown(cx, "event-heading"), shown(cx, "event-body"));
    assert!(heading.top() >= form.top() && heading.bottom() <= area.top(), "the title stays on top");
    for name in buttons {
        let button = shown(cx, name);
        assert!(button.top() >= area.bottom() && button.bottom() <= form.bottom(), "{name} stays below the fields");
    }
}

/// APP-1 (pick 4A): in a short window Save and Cancel fell below the bottom edge. The
/// fields now scroll between the title and the buttons, and Tab scrolls them into view.
#[gpui::test]
fn app1_the_event_dialog_fits_a_short_window_and_tab_scrolls(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_calendar(cx);
    cx.simulate_resize(gpui::size(px(900.), px(420.)));
    click(cx, "new-event");
    frame_stays(cx, 420., &["event-save", "event-cancel"]);
    assert!(in_view(cx, "event-title"));
    assert!(!in_view(cx, "event-notes"), "the window is too short for all fields at once");
    // What scrolls also cuts off at its sides: the end time must not stick out.
    assert!(shown(cx, "event-ends").right() <= shown(cx, "event-body").right() - px(20.), "start and end fit");

    // Title, start date and time, end date and time, location, notes.
    cx.simulate_keystrokes("tab tab tab tab tab");
    assert!(in_view(cx, "event-location"), "Tab scrolls to the location");
    cx.simulate_keystrokes("tab");
    assert!(in_view(cx, "event-notes"), "and on to the notes");
    assert_eq!(f32::from(shown(cx, "event-notes").size.height), 90., "the notes box is not squeezed");
    frame_stays(cx, 420., &["event-save", "event-cancel"]);
    let form = event_form_of(&view, cx).unwrap();
    let dialog = form.read_with(cx, gpui::Focusable::focus_handle);
    cx.update(|window, cx| assert!(dialog.contains_focused(window, cx), "Tab stays in the dialog"));
    cx.simulate_keystrokes("tab");
    assert!(in_view(cx, "event-title"), "round again to the title");
    cx.simulate_keystrokes("shift-tab");
    assert!(in_view(cx, "event-notes"), "and back");

    // What went wrong is in sight wherever the fields were scrolled to.
    cx.simulate_keystrokes("tab");
    cx.simulate_keystrokes("tab");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("nonsense");
    cx.simulate_keystrokes("enter");
    assert!(rec.take().is_empty());
    let (error, save) = (shown(cx, "event-error"), shown(cx, "event-save"));
    assert!(error.top() >= shown(cx, "event-body").bottom() && error.bottom() <= save.top(), "above the buttons");
    frame_stays(cx, 420., &["event-save", "event-cancel"]);
}

/// Typing in a field that was scrolled away brings it back: a click on a choice further
/// down gives the keys to the title again.
#[gpui::test]
fn app1_typing_in_a_field_out_of_sight_shows_it(cx: &mut TestAppContext) {
    let (_view, _rec, cx) = open_calendar(cx);
    cx.simulate_resize(gpui::size(px(900.), px(420.)));
    click(cx, "new-event");
    cx.simulate_keystrokes("tab tab tab tab tab tab");
    assert!(!in_view(cx, "event-title"));
    let reminder = center(cx, "event-reminder-60");
    cx.simulate_click(reminder, Modifiers::none());
    cx.run_until_parked();
    assert!(!in_view(cx, "event-title"), "picking a reminder does not jump");
    cx.simulate_input("Dentist");
    assert!(in_view(cx, "event-title"));
}

/// An event that exists has Delete in the same row, and the server's refusal shows too.
#[gpui::test]
fn app1_delete_stays_with_save_and_cancel(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_calendar(cx);
    select_day(&view, cx, 24);
    cx.simulate_resize(gpui::size(px(900.), px(420.)));
    cx.run_until_parked();
    let day = view.read_with(cx, |v, cx| v.calendar.read(cx).state.day(v.calendar.read(cx).state.selected)[0].clone());
    view.update(cx, |v, cx| v.open_event_form(crate::event_form::Target::Existing(Box::new(day)), cx));
    cx.run_until_parked();
    let buttons = ["event-delete", "event-save", "event-cancel"];
    frame_stays(cx, 420., &buttons);

    cx.simulate_keystrokes("shift-tab");
    assert!(in_view(cx, "event-notes"));
    let request = save_event_form(&rec, cx).request;
    let failed = Event::EventFailed { error: "the server said no".into(), needs_sign_in: false, request };
    rec.events.try_send(failed).unwrap();
    cx.run_until_parked();
    let (error, save) = (shown(cx, "event-error"), shown(cx, "event-save"));
    assert!(error.bottom() <= save.top());
    assert!(in_view(cx, "event-title"), "the keys went back to the title, so it shows");
    frame_stays(cx, 420., &buttons);
}
