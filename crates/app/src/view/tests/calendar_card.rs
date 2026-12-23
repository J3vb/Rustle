//! The card about a web calendar that has stopped updating (review 23 Dec 2026, CAL-5).

use chrono::Utc;
use rustle_domain::CalendarId;
use rustle_engine::Event;
use rustle_engine::webcal::STALE_FAILURES;

use super::problems::queue_later;
use super::*;

const DAY: i64 = 86_400;
const FEED: &str = "https://holidays.example.org/be.ics";
const EMPTY: &str = "BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n";
/// Failed tries from which the card shows.
const TRIES: i64 = STALE_FAILURES as i64;

fn now() -> i64 {
    Utc::now().timestamp()
}

/// A web calendar that last downloaded four days ago and failed `tries` times since.
fn web_calendar(store: &Store, url: &str, name: &str, tries: i64) -> CalendarId {
    let account = store.list_accounts().unwrap()[0].id;
    let id = store.add_web_calendar(account, url, name).unwrap();
    store.replace_web_calendar(id, EMPTY, now() - 4 * DAY).unwrap();
    for n in (0..tries).rev() {
        store.web_calendar_tried(id, now() - n * DAY / 8).unwrap();
    }
    id
}

fn calendars_changed(store: &Store, rec: &crate::link::Recorder, cx: &mut VisualTestContext) {
    let account = store.list_accounts().unwrap()[0].id;
    rec.events.try_send(Event::WebCalendarsChanged { account }).unwrap();
    cx.run_until_parked();
}

#[gpui::test]
fn a_web_calendar_that_stopped_updating_shows_a_card(cx: &mut TestAppContext) {
    let store = store_with_mail();
    web_calendar(&store, FEED, "Football", TRIES);
    let (view, _rec, cx) = open_with(cx, store);
    assert!(cx.debug_bounds("calendar-card").is_some(), "also after a restart");

    click(cx, "calendar-open");
    assert!(view.read_with(cx, |v, _| v.screen == Screen::Calendar));
    assert!(cx.debug_bounds("calendar-remove-0").is_some(), "where it can be removed");
    assert!(cx.debug_bounds("calendar-card").is_none());
}

#[gpui::test]
fn a_week_without_rustle_is_not_a_calendar_that_failed(cx: &mut TestAppContext) {
    let store = store_with_mail();
    // Four days since the last download: none tried, or one (the network was not up yet).
    web_calendar(&store, FEED, "Football", 0);
    web_calendar(&store, "https://club.example.org/a.ics", "Club", 1);
    let (_view, _rec, cx) = open_with(cx, store);
    assert!(cx.debug_bounds("calendar-card").is_none());
}

#[gpui::test]
fn later_holds_until_the_calendar_has_updated_and_fails_again(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let id = web_calendar(&store, FEED, "Football", TRIES - 1);
    let (_view, rec, cx) = open_with(cx, store.clone());
    assert!(cx.debug_bounds("calendar-card").is_none(), "not yet");

    // The last failure needed comes while Rustle runs.
    store.web_calendar_tried(id, now()).unwrap();
    calendars_changed(&store, &rec, cx);
    assert!(cx.debug_bounds("calendar-card").is_some());
    click(cx, "calendar-later");
    store.web_calendar_tried(id, now()).unwrap();
    calendars_changed(&store, &rec, cx);
    assert!(cx.debug_bounds("calendar-card").is_none(), "the next failure is the same trouble");

    store.replace_web_calendar(id, EMPTY, now() - 5 * DAY).unwrap();
    calendars_changed(&store, &rec, cx);
    for _ in 0..TRIES {
        store.web_calendar_tried(id, now()).unwrap();
    }
    calendars_changed(&store, &rec, cx);
    assert!(cx.debug_bounds("calendar-card").is_some(), "a new spell is told again");

    store.replace_web_calendar(id, EMPTY, now()).unwrap();
    calendars_changed(&store, &rec, cx);
    assert!(cx.debug_bounds("calendar-card").is_none(), "it updates again");
}

#[gpui::test]
fn the_card_goes_with_the_calendar_and_waits_behind_mail(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let id = web_calendar(&store, FEED, "Football", TRIES);
    let mail = queue_later(&store);
    store.outbox_failed(mail, rustle_domain::OutboxState::Stopped, "refused", 0).unwrap();
    let (_view, rec, cx) = open_with(cx, store.clone());
    assert!(cx.debug_bounds("unsent-card").is_some(), "one card at a time: mail first");
    assert!(cx.debug_bounds("calendar-card").is_none());
    click(cx, "unsent-later");
    assert!(cx.debug_bounds("calendar-card").is_some());

    store.remove_web_calendar(id).unwrap();
    calendars_changed(&store, &rec, cx);
    assert!(cx.debug_bounds("calendar-card").is_none());
}

#[gpui::test]
fn open_calendar_scrolls_to_it_in_a_long_list(cx: &mut TestAppContext) {
    let store = store_with_mail();
    for n in 0..60 {
        web_calendar(&store, &format!("https://club.example.org/{n}.ics"), &format!("Club {n:02}"), 0);
    }
    web_calendar(&store, FEED, "Zz Football", TRIES);
    let (_view, _rec, cx) = open_with(cx, store);
    click(cx, "calendar-open");
    let row = cx.debug_bounds("calendar-60").expect("drawn");
    let window = cx.update(|window, _| window.viewport_size());
    assert!(row.top() >= px(0.) && row.bottom() <= window.height, "{row:?} in {window:?}");
}
