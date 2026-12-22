//! A web calendar keeps the last good version of an event whose date cannot be read,
//! and still takes in the rest of the feed.

use super::{FEED, feed, setup};

#[tokio::test]
async fn an_unreadable_event_cannot_replace_the_last_good_web_calendar() {
    use rustle_engine::webcal::{REFRESH_SECS, refresh, subscribe};
    let s = setup();
    let good = String::from_utf8(feed("Kerstmis")).unwrap();
    let good = good.replace("END:VEVENT", "DTEND;VALUE=DATE:20261228\r\nEND:VEVENT");
    s.server.serve_web(FEED, "text/calendar", good.as_bytes());
    let account = s.account.id;
    let (id, ..) = subscribe(&s.store, &s.server, account, FEED, 1000).await.unwrap();
    let before = s.store.calendar_objects(id).unwrap();
    let mut now = 1000;
    for broken in [
        good.replace("20261225", "20260230"),
        good.replace("20261228", "20260230"),
        good.replace("END:VEVENT", "RECURRENCE-ID;VALUE=DATE:20260230\r\nEND:VEVENT"),
    ] {
        s.server.serve_web(FEED, "text/calendar", broken.as_bytes());
        now += REFRESH_SECS;
        assert!(!refresh(&s.store, &s.server, account, now).await.unwrap().changed);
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
    let (id, ..) = subscribe(&s.store, &s.server, account, FEED, 1000).await.unwrap();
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
        assert!(!refresh(&s.store, &s.server, account, now).await.unwrap().changed);
        assert_eq!(s.store.calendar_objects(id).unwrap(), before);
    }
    assert_eq!(s.server.web_fetch_count(), 7);

    let repaired = good.replace("20260210", "20260212");
    s.server.serve_web(FEED, "text/calendar", repaired.as_bytes());
    assert!(refresh(&s.store, &s.server, account, now + REFRESH_SECS).await.unwrap().changed);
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
    let (id, ..) = subscribe(&s.store, &s.server, account, FEED, 1000).await.unwrap();
    let before = s.store.calendar_objects(id).unwrap();
    let broken = good.replace("20260207", "20260230");
    s.server.serve_web(FEED, "text/calendar", broken.as_bytes());
    assert!(!refresh(&s.store, &s.server, account, 1000 + REFRESH_SECS).await.unwrap().changed);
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
    let (id, ..) = subscribe(&s.store, &s.server, account, FEED, 1000).await.unwrap();
    let before = s.store.calendar_objects(id).unwrap();
    let broken = good.replace("DAILY", "DAILY;INTERVAL=0");
    s.server.serve_web(FEED, "text/calendar", broken.as_bytes());
    assert!(!refresh(&s.store, &s.server, account, 1000 + REFRESH_SECS).await.unwrap().changed);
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
    let (id, ..) = subscribe(&s.store, &s.server, account, FEED, 1000).await.unwrap();
    let before = s.store.calendar_objects(id).unwrap();

    let broken = good.replace("DAILY", "SOMETIMES");
    s.server.serve_web(FEED, "text/calendar", broken.as_bytes());
    assert!(!refresh(&s.store, &s.server, account, 1000 + REFRESH_SECS).await.unwrap().changed);
    assert_eq!(s.store.calendar_objects(id).unwrap(), before);

    let repaired = good.replace("DAILY", "WEEKLY");
    s.server.serve_web(FEED, "text/calendar", repaired.as_bytes());
    assert!(refresh(&s.store, &s.server, account, 1000 + 2 * REFRESH_SECS).await.unwrap().changed);
    assert_ne!(s.store.calendar_objects(id).unwrap(), before);
}

/// The events of the stored feed as (UID, title, first line of the start).
fn stored_feed(s: &super::Setup, id: rustle_domain::CalendarId) -> Vec<(String, String)> {
    let text = s.store.calendar_objects(id).unwrap().join("");
    let mut events: Vec<_> = rustle_calendar::parse(&text).into_iter().map(|e| (e.uid, e.summary)).collect();
    events.sort();
    events
}

fn event(uid: &str, title: &str, day: &str) -> String {
    format!("BEGIN:VEVENT\r\nUID:{uid}\r\nSUMMARY:{title}\r\nDTSTART;VALUE=DATE:{day}\r\nEND:VEVENT\r\n")
}

fn calendar(events: &[String]) -> Vec<u8> {
    format!("BEGIN:VCALENDAR\r\nX-WR-CALNAME:Feestdagen\r\n{}END:VCALENDAR\r\n", events.concat()).into_bytes()
}

/// Review of 22 December 2026, C2: one event Rustle cannot read froze the
/// whole web calendar. Now only that event keeps its last good version.
#[tokio::test]
async fn one_unreadable_event_does_not_stop_the_rest_of_a_web_calendar() {
    use rustle_engine::webcal::{REFRESH_SECS, refresh, subscribe};
    let s = setup();
    let account = s.account.id;
    let first = [event("a", "Kerstmis", "20261225"), event("b", "Nieuwjaar", "20270101")];
    s.server.serve_web(FEED, "text/calendar", &calendar(&first));
    let (id, ..) = subscribe(&s.store, &s.server, account, FEED, 1000).await.unwrap();

    let second =
        [event("a", "Kerstdag", "20261225"), event("b", "Nieuwjaarsdag", "20270230"), event("c", "Pasen", "20270328")];
    s.server.serve_web(FEED, "text/calendar", &calendar(&second));
    assert!(
        refresh(&s.store, &s.server, account, 1000 + REFRESH_SECS).await.unwrap().changed,
        "the good events changed"
    );
    let pairs = |list: &[(&str, &str)]| list.iter().map(|(u, t)| (u.to_string(), t.to_string())).collect::<Vec<_>>();
    assert_eq!(stored_feed(&s, id), pairs(&[("a", "Kerstdag"), ("b", "Nieuwjaar"), ("c", "Pasen")]));

    // The same answer again changes nothing; the repaired event comes in later.
    assert!(!refresh(&s.store, &s.server, account, 1000 + 2 * REFRESH_SECS).await.unwrap().changed);
    let third = [second[0].clone(), event("b", "Nieuwjaarsdag", "20270101"), second[2].clone()];
    s.server.serve_web(FEED, "text/calendar", &calendar(&third));
    assert!(refresh(&s.store, &s.server, account, 1000 + 3 * REFRESH_SECS).await.unwrap().changed);
    assert_eq!(stored_feed(&s, id), pairs(&[("a", "Kerstdag"), ("b", "Nieuwjaarsdag"), ("c", "Pasen")]));

    // An event the feed no longer has goes, also while another one is unreadable.
    let fourth = [event("a", "Kerstdag", "20261332"), third[2].clone()];
    s.server.serve_web(FEED, "text/calendar", &calendar(&fourth));
    assert!(refresh(&s.store, &s.server, account, 1000 + 4 * REFRESH_SECS).await.unwrap().changed);
    assert_eq!(stored_feed(&s, id), pairs(&[("a", "Kerstdag"), ("c", "Pasen")]));
}

/// A change Rustle cannot read in one part of a repeating event keeps the
/// whole old series: half old and half new could show a wrong day.
#[tokio::test]
async fn an_unreadable_change_keeps_the_whole_old_series() {
    use rustle_engine::webcal::{REFRESH_SECS, refresh, subscribe};
    let s = setup();
    let account = s.account.id;
    let series = "BEGIN:VEVENT\r\nUID:w\r\nSUMMARY:Training\r\nDTSTART:20260201T090000Z\r\nRRULE:FREQ=WEEKLY;COUNT=4\r\n\
                  END:VEVENT\r\nBEGIN:VEVENT\r\nUID:w\r\nSUMMARY:Training (zaal 2)\r\n\
                  RECURRENCE-ID:20260208T090000Z\r\nDTSTART:20260208T100000Z\r\nEND:VEVENT\r\n";
    let first = [series.to_string(), event("x", "Match", "20260214")];
    s.server.serve_web(FEED, "text/calendar", &calendar(&first));
    let (id, ..) = subscribe(&s.store, &s.server, account, FEED, 1000).await.unwrap();
    let before = stored_feed(&s, id);

    let changed = series.replace("COUNT=4", "COUNT=8").replace("20260208T100000Z", "20260230T100000Z");
    let second = [changed, event("x", "Wedstrijd", "20260214")];
    s.server.serve_web(FEED, "text/calendar", &calendar(&second));
    assert!(refresh(&s.store, &s.server, account, 1000 + REFRESH_SECS).await.unwrap().changed);
    let text = s.store.calendar_objects(id).unwrap().join("");
    assert!(text.contains("COUNT=4") && !text.contains("COUNT=8"), "the old series stays whole: {text}");
    assert!(text.contains("20260208T100000Z") && text.contains("SUMMARY:Wedstrijd"), "{text}");
    assert_eq!(stored_feed(&s, id).len(), before.len());
}

/// A new web calendar is added with the events Rustle can read; one with
/// nothing readable is refused, so the user hears about it at once.
#[tokio::test]
async fn a_new_web_calendar_is_added_without_its_unreadable_events() {
    use rustle_engine::webcal::subscribe;
    let s = setup();
    let account = s.account.id;
    let mixed = [event("a", "Kerstmis", "20261225"), event("b", "Nieuwjaar", "20270230")];
    s.server.serve_web(FEED, "text/calendar", &calendar(&mixed));
    let (id, ..) = subscribe(&s.store, &s.server, account, FEED, 1000).await.unwrap();
    assert_eq!(stored_feed(&s, id), vec![("a".to_string(), "Kerstmis".to_string())]);

    let other = "https://holidays.example.org/nl.ics";
    s.server.serve_web(other, "text/calendar", &calendar(&[event("b", "Nieuwjaar", "20270230")]));
    assert!(subscribe(&s.store, &s.server, account, other, 1000).await.is_err());
}

/// Some feeds leave the UID out. Each such event gets a made-up one that
/// stays the same from one download to the next.
#[tokio::test]
async fn events_without_an_id_are_kept() {
    use rustle_engine::webcal::{REFRESH_SECS, refresh, subscribe};
    let s = setup();
    let account = s.account.id;
    let no_id = |title: &str| event("x", title, "20261225").replace("UID:x\r\n", "");
    let empty_id = event("", "Tweede kerstdag", "20261226");
    let feed = [no_id("Kerstmis"), no_id("Kerstmis"), empty_id, event("b", "Nieuwjaar", "20270101")];
    s.server.serve_web(FEED, "text/calendar", &calendar(&feed));
    let (id, ..) = subscribe(&s.store, &s.server, account, FEED, 1000).await.unwrap();
    let stored = stored_feed(&s, id);
    assert_eq!(stored.len(), 4, "{stored:?}");
    let ids: std::collections::BTreeSet<_> = stored.iter().map(|(uid, _)| uid.clone()).collect();
    assert_eq!(ids.len(), 4, "every event has its own id: {stored:?}");
    assert!(ids.iter().all(|uid| !uid.is_empty()));
    assert!(
        !refresh(&s.store, &s.server, account, 1000 + REFRESH_SECS).await.unwrap().changed,
        "the ids did not change"
    );
    assert_eq!(stored_feed(&s, id), stored);
}
