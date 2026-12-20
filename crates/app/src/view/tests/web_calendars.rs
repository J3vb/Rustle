//! Web calendars: subscribe from the calendar screen, read-only events,
//! remove with the cross.

use super::*;

fn calendar_screen(
    cx: &mut TestAppContext,
    store: Store,
) -> (Entity<MailView>, crate::link::Recorder, &mut VisualTestContext) {
    let (view, rec, cx) = open_with(cx, store);
    view.update(cx, |v, cx| v.show_screen(Screen::Calendar, cx));
    cx.run_until_parked();
    rec.take();
    (view, rec, cx)
}

#[gpui::test]
fn a_web_calendar_link_is_checked_then_sent_and_the_dialog_closes_when_added(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let (view, rec, cx) = calendar_screen(cx, store);
    let open = center(cx, "calendar-subscribe");
    cx.simulate_click(open, Modifiers::none());
    let form = view.read_with(cx, |v, _| v.web_form.as_deref().cloned()).expect("dialog open");

    form.update(cx, |f, cx| f.set_link("http://holidays.example.org/be.ics", cx));
    let subscribe = center(cx, "webcal-subscribe");
    cx.simulate_click(subscribe, Modifiers::none());
    assert!(cx.debug_bounds("webcal-error").is_some(), "plain http is refused before anything is sent");
    assert!(rec.take().is_empty());

    form.update(cx, |f, cx| f.set_link("webcal://holidays.example.org/be.ics", cx));
    cx.simulate_click(subscribe, Modifiers::none());
    let request = form.read_with(cx, |f, _| f.request.unwrap());
    assert_eq!(
        rec.take(),
        vec![Command::SubscribeCalendar { account, url: "https://holidays.example.org/be.ics".into(), request }]
    );
    assert!(cx.debug_bounds("webcal-busy").is_some());
    assert!(cx.debug_bounds("webcal-link").is_none());
    assert!(cx.debug_bounds("webcal-subscribe").is_none());
    assert!(cx.debug_bounds("webcal-cancel").is_some());

    let error = "the link did not give a calendar".into();
    rec.events.try_send(Event::WebCalendarFailed { error, request: Some(request) }).unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("webcal-error").is_some());
    assert!(cx.debug_bounds("webcal-link").is_some());
    assert!(cx.debug_bounds("webcal-subscribe").is_some());
    assert!(view.read_with(cx, |v, _| v.web_form.is_some()), "stays open to fix the link");

    form.update(cx, |f, cx| f.subscribe(cx));
    let retry = form.read_with(cx, |f, _| f.request.unwrap());
    assert_ne!(request, retry);
    rec.events.try_send(Event::WebCalendarAdded { account, name: "Old".into(), request }).unwrap();
    rec.events.try_send(Event::WebCalendarFailed { error: "remove failed".into(), request: None }).unwrap();
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.web_form.is_some()));
    assert!(form.read_with(cx, |f, _| f.busy && f.error.is_none()));
    rec.events.try_send(Event::WebCalendarAdded { account, name: "Feestdagen".into(), request: retry }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.web_form.is_none());
        assert_eq!(v.state.status, Status::Ok("Web calendar \"Feestdagen\" added".into()));
    });
}

#[gpui::test]
fn web_calendar_events_are_read_only_and_the_calendar_can_be_removed(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let web = store.add_web_calendar(account, "https://holidays.example.org/be.ics", "Feestdagen").unwrap();
    let today = chrono::Local::now().date_naive().format("%Y%m%d");
    let ics = format!(
        "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:h1\r\nSUMMARY:Feest\r\nDTSTART;VALUE=DATE:{today}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    );
    store.replace_web_calendar(web, &ics, 1).unwrap();
    let (view, rec, cx) = calendar_screen(cx, store);

    view.read_with(cx, |v, cx| {
        let c = v.calendar.read(cx);
        let day = c.state.day(c.state.selected);
        assert_eq!(day.len(), 1, "the holiday shows");
        assert_eq!(day[0].target, None, "and has nothing to edit");
    });
    view.update(cx, |v, cx| v.calendar.update(cx, |c, cx| c.open_new(cx)));
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.event_form.is_none()), "no new events in a web calendar");

    let remove = center(cx, "calendar-remove-0");
    cx.simulate_click(remove, Modifiers::none());
    assert_eq!(rec.take(), vec![Command::RemoveWebCalendar(web)]);
}
