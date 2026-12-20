//! A web calendar refresh must retain the previous file when a date cannot be read.

use super::{FEED, feed, setup};

#[tokio::test]
async fn an_unreadable_event_cannot_replace_the_last_good_web_calendar() {
    use rustle_engine::webcal::{REFRESH_SECS, refresh, subscribe};
    let s = setup();
    let good = String::from_utf8(feed("Kerstmis")).unwrap();
    let good = good.replace("END:VEVENT", "DTEND;VALUE=DATE:20261228\r\nEND:VEVENT");
    s.server.serve_web(FEED, "text/calendar", good.as_bytes());
    let account = s.account.id;
    let (id, _) = subscribe(&s.store, &s.server, account, FEED, 1000).await.unwrap();
    let before = s.store.calendar_objects(id).unwrap();
    let mut now = 1000;
    for broken in [
        good.replace("20261225", "20260230"),
        good.replace("20261228", "20260230"),
        good.replace("END:VEVENT", "RECURRENCE-ID;VALUE=DATE:20260230\r\nEND:VEVENT"),
    ] {
        s.server.serve_web(FEED, "text/calendar", broken.as_bytes());
        now += REFRESH_SECS;
        assert!(!refresh(&s.store, &s.server, account, now).await.unwrap());
        assert_eq!(s.store.calendar_objects(id).unwrap(), before);
    }
    assert_eq!(s.server.web_fetch_count(), 4);
}

#[tokio::test]
async fn invalid_exception_dates_cannot_replace_the_cached_series() {
    use rustle_engine::webcal::{REFRESH_SECS, refresh, subscribe};

    let s = setup();
    let good = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:u\r\nDTSTART:20260201T090000Z\r\n\
                RRULE:FREQ=DAILY;COUNT=7\r\nEXDATE:20260202T090000Z\r\nRDATE:20260210T090000Z\r\n\
                RDATE;VALUE=PERIOD:20260211T090000Z/PT1H\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    s.server.serve_web(FEED, "text/calendar", good.as_bytes());
    let account = s.account.id;
    let (id, _) = subscribe(&s.store, &s.server, account, FEED, 1000).await.unwrap();
    let before = s.store.calendar_objects(id).unwrap();
    let mut now = 1000;
    for broken in [
        good.replace("20260202", "20260230"),
        good.replace("20260210", "20260230"),
        good.replace("20260202T090000Z", "20260202T090000Z,\r\n 20260230T090000Z"),
        good.replace("20260210T090000Z", "20260210T090000Z,20260230T090000Z"),
        good.replace("PT1H", "20260230T090000Z"),
        good.replace("PT1H", "-PT1H"),
    ] {
        s.server.serve_web(FEED, "text/calendar", broken.as_bytes());
        now += REFRESH_SECS;
        assert!(!refresh(&s.store, &s.server, account, now).await.unwrap());
        assert_eq!(s.store.calendar_objects(id).unwrap(), before);
    }
    assert_eq!(s.server.web_fetch_count(), 7);

    let repaired = good.replace("20260210", "20260212");
    s.server.serve_web(FEED, "text/calendar", repaired.as_bytes());
    assert!(refresh(&s.store, &s.server, account, now + REFRESH_SECS).await.unwrap());
    assert_ne!(s.store.calendar_objects(id).unwrap(), before);
}

#[tokio::test]
async fn an_impossible_until_cannot_replace_the_cached_series() {
    use rustle_engine::webcal::{REFRESH_SECS, refresh, subscribe};

    let s = setup();
    let good = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:u\r\nDTSTART:20260201T090000Z\r\n\
                RRULE:FREQ=DAILY;UNTIL=20260207T090000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    s.server.serve_web(FEED, "text/calendar", good.as_bytes());
    let account = s.account.id;
    let (id, _) = subscribe(&s.store, &s.server, account, FEED, 1000).await.unwrap();
    let before = s.store.calendar_objects(id).unwrap();
    let broken = good.replace("20260207", "20260230");
    s.server.serve_web(FEED, "text/calendar", broken.as_bytes());
    assert!(!refresh(&s.store, &s.server, account, 1000 + REFRESH_SECS).await.unwrap());
    assert_eq!(s.server.web_fetch_count(), 2);
    assert_eq!(s.store.calendar_objects(id).unwrap(), before);
}

#[tokio::test]
async fn a_zero_interval_cannot_replace_the_cached_series() {
    use rustle_engine::webcal::{REFRESH_SECS, refresh, subscribe};

    let s = setup();
    let good = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:u\r\nDTSTART:20260201T090000Z\r\n\
                RRULE:FREQ=DAILY;COUNT=7\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    s.server.serve_web(FEED, "text/calendar", good.as_bytes());
    let account = s.account.id;
    let (id, _) = subscribe(&s.store, &s.server, account, FEED, 1000).await.unwrap();
    let before = s.store.calendar_objects(id).unwrap();
    let broken = good.replace("DAILY", "DAILY;INTERVAL=0");
    s.server.serve_web(FEED, "text/calendar", broken.as_bytes());
    assert!(!refresh(&s.store, &s.server, account, 1000 + REFRESH_SECS).await.unwrap());
    assert_eq!(s.server.web_fetch_count(), 2);
    assert_eq!(s.store.calendar_objects(id).unwrap(), before);
}

#[tokio::test]
async fn an_unknown_frequency_cannot_replace_the_cached_series() {
    use rustle_engine::webcal::{REFRESH_SECS, refresh, subscribe};

    let s = setup();
    let good = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:u\r\nDTSTART:20260201T090000Z\r\n\
                RRULE:FREQ=DAILY;COUNT=7\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    s.server.serve_web(FEED, "text/calendar", good.as_bytes());
    let account = s.account.id;
    let (id, _) = subscribe(&s.store, &s.server, account, FEED, 1000).await.unwrap();
    let before = s.store.calendar_objects(id).unwrap();

    let broken = good.replace("DAILY", "SOMETIMES");
    s.server.serve_web(FEED, "text/calendar", broken.as_bytes());
    assert!(!refresh(&s.store, &s.server, account, 1000 + REFRESH_SECS).await.unwrap());
    assert_eq!(s.store.calendar_objects(id).unwrap(), before);

    let repaired = good.replace("DAILY", "WEEKLY");
    s.server.serve_web(FEED, "text/calendar", repaired.as_bytes());
    assert!(refresh(&s.store, &s.server, account, 1000 + 2 * REFRESH_SECS).await.unwrap());
    assert_ne!(s.store.calendar_objects(id).unwrap(), before);
}
