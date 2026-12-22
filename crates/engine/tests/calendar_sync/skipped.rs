//! Review 22 Dec 2026: what a sync leaves out is said on screen, not only in the log.

use std::time::Duration;

use rustle_engine::{Command, Event, Skipped};

use super::*;

const BAD_EVENT: &str = "BEGIN:VEVENT\r\nUID:bad\r\nDTSTART:20260230T090000Z\r\nEND:VEVENT\r\n";

#[test]
fn left_out_events_and_contacts_are_reported() {
    let s = setup();
    let account = s.account.id;
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.server.put_event(WORK, "https://dav.example.org/cal/me/work/1.ics", &ics("1", "Standup"));
    let bad = format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{BAD_EVENT}END:VCALENDAR\r\n");
    s.server.put_event(WORK, "https://dav.example.org/cal/me/work/2.ics", &bad);
    s.server.serve_contacts("https://dav.example.org/contacts/");
    s.server.put_contact("1", "Ann Janssens", &["ann@example.net"]);
    s.server.put_contact("2", "Bart Peeters", &["bart@example.net"]);
    s.server.spoil_contact("2", true);
    let good = String::from_utf8(feed("Kerstmis")).unwrap();
    let mixed = good.replace("END:VCALENDAR", &format!("{BAD_EVENT}END:VCALENDAR"));
    s.server.serve_web(FEED, "text/calendar", mixed.as_bytes());

    let handle = calendar_engine(&s);
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    let until = |wanted: fn(&Event) -> bool| {
        let mut skipped = Vec::new();
        loop {
            let ev = rt
                .block_on(async { tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await })
                .expect("event in time")
                .unwrap();
            let done = wanted(&ev);
            if let Event::ItemsSkipped { what, count, .. } = ev {
                skipped.push((what, count));
            }
            if done {
                return skipped;
            }
        }
    };
    handle.send(Command::SubscribeCalendar { account, url: FEED.into(), request: 1 });
    let added = until(|e| matches!(e, Event::WebCalendarAdded { .. }));
    assert_eq!(added, [(Skipped::FeedEvents { calendar: "Feestdagen".into() }, 1)]);

    handle.send(Command::SyncAll);
    let synced = until(|e| matches!(e, Event::ContactsSynced { .. }));
    assert_eq!(synced, [(Skipped::Events, 1), (Skipped::Contacts, 1)]);
    handle.shutdown();
}
