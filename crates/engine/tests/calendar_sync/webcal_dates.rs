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
