//! Calendar files whose time zone lines are padded to keep the reader busy (review
//! 23 Dec 2026, CAL2-1). The card of an invitation is read while the mail is drawn, so
//! each of these froze the window. A file of their own, like `reminder_limits`.

use std::time::{Duration as Wait, Instant};

use chrono::{DateTime, NaiveDate, Utc};
use rustle_calendar::{EventFields, EventTime, ReminderChoice, When, parse, read_invite, update_exception_ics};

/// Far more than any of these needs, and far less than they took before.
const QUICK: Wait = Wait::from_secs(20);

fn invitation(zones: &str, event: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\n{zones}BEGIN:VEVENT\r\nUID:a\r\nORGANIZER:mailto:o@x.org\r\n\
         {event}END:VEVENT\r\nEND:VCALENDAR\r\n"
    )
}

/// A `VTIMEZONE` of `parts` parts that switch between one and two hours ahead.
fn zone(tzid: &str, parts: usize, lines: impl Fn(usize) -> String) -> String {
    let body: String = (0..parts)
        .map(|i| {
            let (from, to) = if i % 2 == 0 { ("+0100", "+0200") } else { ("+0200", "+0100") };
            format!("BEGIN:STANDARD\r\n{}TZOFFSETFROM:{from}\r\nTZOFFSETTO:{to}\r\nEND:STANDARD\r\n", lines(i))
        })
        .collect();
    format!("BEGIN:VTIMEZONE\r\nTZID:{tzid}\r\n{body}END:VTIMEZONE\r\n")
}

fn read_quickly(text: &str) -> rustle_calendar::Invite {
    let start = Instant::now();
    let invite = read_invite(text).expect("an invitation");
    assert!(start.elapsed() < QUICK, "took {:?}", start.elapsed());
    invite
}

#[test]
fn very_long_rules_of_a_zone_are_not_read_again_and_again() {
    let pad = "X=1;".repeat(16_000);
    let rules = zone("Custom", 64, |i| {
        format!("DTSTART:20000101T030000\r\nRRULE:{pad}FREQ=YEARLY;BYMONTH={};BYDAY=1SU\r\n", i % 12 + 1)
    });
    read_quickly(&invitation(&rules, "DTSTART;TZID=Custom:20270104T090000\r\n"));
}

#[test]
fn many_zones_with_long_lists_of_dates_stay_quick() {
    let zones: String = (0..16)
        .map(|z| {
            zone(&format!("C{z}"), 64, |i| {
                let dates: Vec<String> =
                    (0..64).map(|d| format!("2027{:02}{:02}T030000", d % 12 + 1, (d + i) % 28 + 1)).collect();
                format!("DTSTART:20270101T030000\r\nRDATE:{}\r\n", dates.join(","))
            })
        })
        .collect();
    let skipped: String = (1..16).map(|z| format!("EXDATE;TZID=C{z}:20270104T090000\r\n")).collect();
    let invite = read_quickly(&invitation(&zones, &format!("DTSTART;TZID=C0:20270104T090000\r\n{skipped}")));
    assert!(matches!(invite.event.start, Some(EventTime::Zoned { .. })), "{:?}", invite.event.start);
}

/// Every date of a list got its own copy of the zone's name: 4 MB of name and 4 MB of
/// dates asked for a terabyte.
#[test]
fn a_zone_name_of_a_great_length_is_not_copied_for_every_date() {
    let name = "Z".repeat(64 * 1024);
    let dates = vec!["20270111T090000"; 2_000].join(",");
    let event = format!("DTSTART;TZID={name}:20270104T090000\r\nEXDATE;TZID={name}:{dates}\r\n");
    let invite = read_quickly(&invitation("", &event));
    // No time zone has a name that long: the clock time counts, as for any unknown one.
    assert!(matches!(invite.event.start, Some(EventTime::Floating(_))));
    assert!(invite.event.exdates.iter().all(|d| matches!(d, EventTime::Floating(_))));
    // A long name that a program does write is still a zone.
    let name = "(UTC+01:00) Brussels, Copenhagen, Madrid, Paris";
    let events = parse(&invitation("", &format!("DTSTART;TZID=\"{name}\":20270104T090000\r\n")));
    assert!(matches!(&events[0].start, Some(EventTime::Zoned { tzid, .. }) if tzid == name));
}

#[test]
fn a_list_of_dates_behind_very_many_parameters_stays_quick() {
    let params = ";X=1".repeat(100_000);
    let dates = vec!["20270111T090000"; 50_000].join(",");
    let event = format!("DTSTART:20270104T090000\r\nEXDATE{params}:{dates}\r\n");
    assert_eq!(read_quickly(&invitation("", &event)).event.exdates.len(), 50_000);
}

/// Editing one moved day looked through the whole file's zones again for every other
/// moved day of that series.
#[test]
fn editing_a_series_with_very_many_moved_days_stays_quick() {
    let zones = zone("Custom", 2, |i| format!("DTSTART:20000{}01T030000\r\n", i + 3));
    let day = |n: i64| {
        let first = NaiveDate::from_ymd_opt(2027, 1, 4).expect("a date");
        format!("{}T090000", (first + chrono::Duration::days(n)).format("%Y%m%d"))
    };
    let moved: String = (0..4_000)
        .map(|n| {
            let day = day(n);
            format!("BEGIN:VEVENT\r\nUID:a\r\nRECURRENCE-ID;TZID=Custom:{day}\r\nDTSTART;TZID=Custom:{day}\r\nEND:VEVENT\r\n")
        })
        .collect();
    let ics = format!("BEGIN:VCALENDAR\r\n{zones}{moved}END:VCALENDAR\r\n");
    let wanted = parse(&ics).last().and_then(|e| e.recurrence_id.clone()).expect("a moved day");
    let now: DateTime<Utc> = "2027-01-01T00:00:00Z".parse().expect("a time");
    let fields = EventFields {
        summary: "Later".into(),
        location: String::new(),
        description: String::new(),
        when: When::Timed { start: now, end: now + chrono::Duration::hours(1) },
        reminder: ReminderChoice::Keep,
    };
    let start = Instant::now();
    let changed = update_exception_ics(&ics, "a", &wanted, &fields, now).expect("the day is found");
    assert!(start.elapsed() < QUICK, "took {:?}", start.elapsed());
    assert!(changed.contains("SUMMARY:Later"));
}
