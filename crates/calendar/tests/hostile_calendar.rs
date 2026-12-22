//! Calendar text built to crash or stall the program (review 22 Dec 2026, A3 to A5).
//! Events come from feeds, calendar servers and invitations in mail, and what is stored
//! is worked out again at every start: before the fix each of these ended or froze
//! Rustle every time it opened.

use std::time::{Duration as Wait, Instant};

use chrono::{Duration, NaiveDate, NaiveDateTime};
use rustle_calendar::{DisplayZone, complete_calendar_file, expand, expand_with_status, parse};

const BRUSSELS: DisplayZone = DisplayZone::Zone(chrono_tz::Europe::Brussels);
const NEW_YORK: DisplayZone = DisplayZone::Zone(chrono_tz::America::New_York);

fn calendar(events: &str) -> String {
    format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{events}END:VCALENDAR\r\n")
}

fn event(uid: &str, lines: &str) -> String {
    format!("BEGIN:VEVENT\r\nUID:{uid}@example.org\r\nSUMMARY:Meeting\r\n{lines}END:VEVENT\r\n")
}

/// The six weeks the month view of December 2026 shows.
fn december() -> (NaiveDateTime, NaiveDateTime) {
    let from = NaiveDate::from_ymd_opt(2026, 11, 30).and_then(|d| d.and_hms_opt(0, 0, 0)).expect("a date");
    (from, from + Duration::days(42))
}

#[test]
fn a_date_in_a_year_no_calendar_reaches_is_not_read() {
    // The date library takes a sign, spaces and a year of any length. It can hold year
    // 262142, but not that date plus an hour for the time zone, or plus three days.
    for start in [
        "DTSTART:+262142 12 31T235959Z",
        "DTSTART:-262143 1 1T000000Z",
        "DTSTART;VALUE=DATE:+262142 1231",
        "DTSTART:+2621421231T235959",
        "DTSTART:100000101T000000Z",
        "DTSTART:00000101T000000Z",
        "DTSTART: 20261214T090000Z ",
        "DTSTART:2026 214T090000Z",
        "DTSTART:20261214T09000Z",
        "DTSTART:20261214T0900000Z",
        "DTSTART;VALUE=DATE:2026121",
    ] {
        let text = calendar(&event("a", &format!("{start}\r\n")));
        let events = parse(&text);
        let odd = start.ends_with(' ');
        assert_eq!(
            events.iter().all(|e| e.start.is_none()),
            !odd,
            "{start}: only spaces around a date are let through"
        );
        assert_eq!(complete_calendar_file(&text), odd, "{start}");
        for zone in [&BRUSSELS, &NEW_YORK] {
            let (from, to) = december();
            assert_eq!(expand(&events, from, to, zone).len(), usize::from(odd), "{start}");
        }
    }
}

#[test]
fn the_first_and_the_last_year_still_work_in_every_zone() {
    for (start, zone) in [("00010101T000000Z", &NEW_YORK), ("99991231T235959Z", &BRUSSELS)] {
        let events = parse(&calendar(&event("a", &format!("DTSTART:{start}\r\nRRULE:FREQ=YEARLY\r\n"))));
        let first = events[0].start.as_ref().map(|s| s.naive()).expect("the date is read");
        let found = expand(&events, first - Duration::days(2), first + Duration::days(3), zone);
        assert_eq!(found.len(), 1, "{start}");
    }
}

#[test]
fn an_end_date_of_a_rule_in_such_a_year_is_refused_too() {
    let text = calendar(&event("a", "DTSTART:20261201T100000Z\r\nRRULE:FREQ=DAILY;UNTIL=+262142 1231T235959Z\r\n"));
    assert!(!complete_calendar_file(&text));
    let (from, to) = december();
    assert_eq!(
        expand(&parse(&text), from, to, &BRUSSELS).len(),
        1,
        "the first time only, as for any rule not understood"
    );
}

#[test]
fn a_rule_with_a_letter_the_repeat_library_cuts_in_half_shows_the_first_time() {
    // `BYDAY=€`: the library took the last two bytes of a three-byte letter as the day name.
    for rule in
        ["FREQ=WEEKLY;BYDAY=€", "FREQ=WEEKLY;BYDAY=1€", "FREQ=DAILY;WKST=é", "FREQ=MONTHLY;BYDAY=MO,€U", "FREQ=€"]
    {
        let events = parse(&calendar(&event("a", &format!("DTSTART:20261201T100000Z\r\nRRULE:{rule}\r\n"))));
        let (from, to) = december();
        let found = expand(&events, from, to, &BRUSSELS);
        assert_eq!(found.len(), 1, "{rule}");
        assert_eq!(found[0].start.date(), NaiveDate::from_ymd_opt(2026, 12, 1).expect("a date"));
    }
}

#[test]
fn a_rule_that_names_every_second_of_a_year_shows_the_first_time() {
    let list = |count: u32| (0..count).map(|n| n.to_string()).collect::<Vec<_>>().join(",");
    let rule = format!("FREQ=YEARLY;BYHOUR={};BYMINUTE={};BYSECOND={}", list(24), list(60), list(60));
    let events = parse(&calendar(&event("a", &format!("DTSTART:20261201T100000Z\r\nRRULE:{rule}\r\n"))));
    let (from, to) = december();
    let start = Instant::now();
    assert_eq!(expand(&events, from, to, &BRUSSELS).len(), 1);
    assert!(start.elapsed() < Wait::from_secs(5), "took {:?}", start.elapsed());
    // A rule with a few times a day is not caught by this.
    let events =
        parse(&calendar(&event("a", "DTSTART:20261201T080000Z\r\nRRULE:FREQ=WEEKLY;BYDAY=MO,TH;BYHOUR=8,13\r\n")));
    assert_eq!(expand(&events, from, to, &BRUSSELS).len(), 22, "11 Mondays and Thursdays, twice a day");
}

#[test]
fn three_thousand_events_that_repeat_since_year_one_do_not_freeze_the_window() {
    // A feed may hold 3,000 events. Each got its own hundred thousand steps: a minute.
    let events: String =
        (0..3_000).map(|n| event(&n.to_string(), "DTSTART:00010101T000000Z\r\nRRULE:FREQ=DAILY\r\n")).collect();
    let events = parse(&calendar(&events));
    assert_eq!(events.len(), 3_000);
    let (from, to) = december();
    let start = Instant::now();
    let found = expand_with_status(&events, from, to, &BRUSSELS);
    assert!(start.elapsed() < Wait::from_secs(20), "took {:?}", start.elapsed());
    assert!(found.truncated, "the calendar says that it does not show everything");
}

#[test]
fn rules_for_a_date_that_hardly_or_never_comes_do_not_freeze_the_window() {
    // 30 February never comes, and a Monday 29 February once in 28 years. The repeat library
    // looks at every day in between, and only the dates that came out were counted.
    for (rule, day) in [
        ("FREQ=DAILY;BYMONTH=2;BYMONTHDAY=30", "20261201"),
        ("FREQ=DAILY;COUNT=5;BYMONTH=2;BYMONTHDAY=30", "20261201"),
        ("FREQ=DAILY;BYMONTH=2;BYMONTHDAY=29;BYDAY=MO", "00010101"),
        ("FREQ=SECONDLY;BYMONTH=2;BYMONTHDAY=30", "20261201"),
    ] {
        let lines = format!("DTSTART:{day}T090000Z\r\nRRULE:{rule}\r\n");
        let all: String = (0..3_000).map(|n| event(&n.to_string(), &lines)).collect();
        let events = parse(&calendar(&all));
        assert_eq!(events.len(), 3_000);
        let (from, to) = december();
        let start = Instant::now();
        let found = expand_with_status(&events, from, to, &BRUSSELS);
        assert!(start.elapsed() < Wait::from_secs(10), "{rule} took {:?}", start.elapsed());
        assert!(found.truncated, "{rule}: the calendar says that it does not show everything");
    }
}

#[test]
fn a_rule_that_tries_every_second_of_days_that_never_come_shows_the_first_time() {
    // One such search took the repeat library 9 seconds, and no limit gets in between.
    let sixty = (0..60).map(|n| n.to_string()).collect::<Vec<_>>().join(",");
    for rule in [
        "FREQ=SECONDLY;INTERVAL=59;BYMONTH=2;BYMONTHDAY=30;BYHOUR=23;BYMINUTE=59;BYSECOND=59",
        "FREQ=MINUTELY;INTERVAL=7;BYMONTH=2;BYMONTHDAY=30;BYHOUR=23;BYMINUTE=59",
        &format!("FREQ=HOURLY;BYMINUTE={sixty};BYSECOND={sixty};BYMONTH=2;BYMONTHDAY=30"),
    ] {
        let events = parse(&calendar(&event("a", &format!("DTSTART:20261201T235959Z\r\nRRULE:{rule}\r\n"))));
        let (from, to) = december();
        let start = Instant::now();
        let found = expand_with_status(&events, from, to, &BRUSSELS);
        assert!(start.elapsed() < Wait::from_secs(2), "{rule} took {:?}", start.elapsed());
        assert_eq!((found.occurrences.len(), found.truncated), (1, true), "{rule}");
    }
    // Rules that people could make keep working.
    for (rule, count) in [
        ("FREQ=MINUTELY;INTERVAL=20;BYHOUR=9,10;COUNT=12", 12),
        ("FREQ=MINUTELY;INTERVAL=1;BYHOUR=9;COUNT=30", 30),
        ("FREQ=MINUTELY;INTERVAL=1;BYHOUR=9;BYDAY=MO,TU,WE,TH,FR;COUNT=30", 30),
        ("FREQ=HOURLY;BYHOUR=9,17;BYDAY=TU", 5 * 2),
    ] {
        let events = parse(&calendar(&event("a", &format!("DTSTART:20261201T090000Z\r\nRRULE:{rule}\r\n"))));
        let (from, _) = december();
        let to = NaiveDate::from_ymd_opt(2027, 1, 5).and_then(|d| d.and_hms_opt(0, 0, 0)).expect("a date");
        let found = expand_with_status(&events, from, to, &BRUSSELS);
        assert_eq!((found.occurrences.len(), found.truncated), (count, false), "{rule}");
    }
}

#[test]
fn a_rule_that_ended_does_not_use_up_the_calendar() {
    // Forty rules that are finished, and one that goes on. A finished one costs what it yields.
    let done = "DTSTART:20200101T090000Z\r\nRRULE:FREQ=DAILY;COUNT=10\r\nEXDATE:20200103T090000Z\r\n";
    let mut all: String = (0..40).map(|n| event(&n.to_string(), done)).collect();
    all.push_str(&event("goes-on", "DTSTART:20200101T090000Z\r\nRRULE:FREQ=DAILY\r\n"));
    let (from, to) = december();
    let found = expand_with_status(&parse(&calendar(&all)), from, to, &BRUSSELS);
    assert_eq!((found.occurrences.len(), found.truncated), (42, false));
}

#[test]
fn a_lot_of_notes_on_an_event_that_repeats_is_not_copied_without_end() {
    // Every one of up to 8,192 repeats in view got its own copy of the notes, and the
    // month view keeps one more for each day a repeat covers: 4.9 MB of notes took 40 GB.
    let notes = "x".repeat(100 * 1024);
    let lines =
        format!("DTSTART:19900101T000000Z\r\nDTEND:20990101T000000Z\r\nRRULE:FREQ=DAILY\r\nDESCRIPTION:{notes}\r\n");
    let events = parse(&calendar(&event("a", &lines)));
    let (from, to) = december();
    let found = expand_with_status(&events, from, to, &BRUSSELS);
    assert!(found.truncated, "the calendar says that it does not show everything");
    assert!((1..20).contains(&found.occurrences.len()), "{} repeats shown", found.occurrences.len());
}

#[test]
fn a_full_ordinary_calendar_stays_inside_the_limits() {
    // 500 daily events that started ten years ago: far more than a real calendar holds.
    let events: String =
        (0..500).map(|n| event(&n.to_string(), "DTSTART:20161201T090000Z\r\nRRULE:FREQ=DAILY\r\n")).collect();
    let (from, to) = december();
    let found = expand_with_status(&parse(&calendar(&events)), from, to, &BRUSSELS);
    assert!(!found.truncated);
    assert_eq!(found.occurrences.len(), 500 * 42);
}
