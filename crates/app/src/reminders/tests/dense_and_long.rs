//! Alarm windows for shifted recurrences and the lifetime of dismissal records.

use super::*;

const UTC: DisplayZone = DisplayZone::Zone(chrono_tz::UTC);

fn add_series(store: &Store, events: &str) {
    let cal = store.all_calendars().unwrap()[0].id;
    let ics = format!("BEGIN:VCALENDAR\r\n{events}END:VCALENDAR\r\n");
    store.upsert_calendar_object(cal, "https://x/work/minute.ics", "e", &ics).unwrap();
}

#[test]
fn a_dense_shifted_day_event_keeps_its_start_alarm() {
    let (store, ..) = crate::calendar_state::tests::store_with_events();
    let now = at(8, 0, 0);
    for rule in ["INTERVAL=5;COUNT=2017", "COUNT=10081"] {
        add_series(
            &store,
            &format!(
                "BEGIN:VEVENT\r\nUID:minute\r\nSUMMARY:Check\r\n\
                 DTSTART:20261201T000000Z\r\nDURATION:PT1M\r\nRRULE:FREQ=MINUTELY;{rule}\r\nEND:VEVENT\r\n\
                 BEGIN:VEVENT\r\nUID:minute\r\nSUMMARY:Check\r\n\
                 RECURRENCE-ID;RANGE=THISANDFUTURE:20261202T000000Z\r\nDTSTART:20261204T000000Z\r\nDURATION:P1D\r\n\
                 BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:PT0S\r\nEND:VALARM\r\nEND:VEVENT\r\n"
            ),
        );
        let plan = find(&store, &UTC, now);
        assert!(plan.iter().any(|r| r.start == now && r.at == now && r.end == now + Duration::days(1)), "{rule}");
    }
}

#[test]
fn a_week_ahead_alarm_on_future_overrides_reaches_the_last_dense_minute() {
    let (store, ..) = crate::calendar_state::tests::store_with_events();
    add_series(
        &store,
        "BEGIN:VEVENT\r\nUID:minute\r\nSUMMARY:Check\r\n\
         DTSTART:20261130T090000\r\nDURATION:PT1M\r\nRRULE:FREQ=MINUTELY;COUNT=10081\r\nEND:VEVENT\r\n\
         BEGIN:VEVENT\r\nUID:minute\r\nSUMMARY:Check\r\n\
         RECURRENCE-ID;RANGE=THISANDFUTURE:20261130T090100\r\nDTSTART:20261130T090100\r\nDURATION:PT1M\r\n\
         BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-P7D\r\nEND:VALARM\r\nEND:VEVENT\r\n",
    );
    let last = at(7, 9, 0);
    let now = last - Duration::days(7);
    let plan = find(&store, &BRUSSELS, now);
    assert!(!plan.iter().any(|r| r.start == now), "the master has no alarm");
    assert!(plan.iter().any(|r| r.start == now + Duration::minutes(1)));
    assert!(plan.iter().any(|r| r.start == last && r.at == now));
}

#[test]
fn startup_keeps_a_utc_dismissal_when_the_local_start_date_is_newer() {
    let (store, ..) = crate::calendar_state::tests::store_with_events();
    let utc = |stamp: &str| DateTime::parse_from_rfc3339(stamp).unwrap().with_timezone(&Utc);
    let start = utc("2026-01-01T23:10:00Z");
    let restart = utc("2026-03-02T23:30:00Z");
    let end = start + Duration::days(90);
    let end_stamp = end.format("%Y%m%dT%H%M%SZ").to_string();
    let alarm = ALARM_15.replace("-PT15M", "PT0S");
    add_event(&store, "trip", "Trip", "20260101T231000Z", &end_stamp, &alarm);
    let mut live = Reminders::default();
    let now = BRUSSELS.show(start);
    live.plan(find(&store, &BRUSSELS, now));
    let event = live.tick_at(now, Some(start))[0].event.clone();
    let keys = live.dismiss(&event);
    assert!(keys.iter().any(|key| key.ends_with("|20260101T2310|20260101T231000Z")));
    store.reminders_mark_done(&keys, start.timestamp()).unwrap();

    let now = BRUSSELS.show(restart);
    let found = find_for_plan(&store, &BRUSSELS, now, true);
    assert_eq!(titles(&found), ["Trip"]);
    let mut again = Reminders::with_done(store.reminders_done().unwrap());
    again.plan(found);
    assert!(again.tick_at(now, Some(restart)).is_empty());
    assert!(find_for_plan(&store, &BRUSSELS, BRUSSELS.show(end), true).is_empty());
    assert!(store.reminders_done().unwrap().is_empty());
}
