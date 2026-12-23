//! Meetings in time zones that `chrono-tz` does not know by name (review 23 Dec 2026,
//! CAL-2): Windows names, and names only the file's `VTIMEZONE` block explains. They
//! showed with the sender's clock time as if it were local time.

use chrono::{Duration, NaiveDate, NaiveDateTime};
use rustle_calendar::{DisplayZone, EventFields, ReminderChoice, When, expand, parse, update_exception_ics};

const BRUSSELS: DisplayZone = DisplayZone::Zone(chrono_tz::Europe::Brussels);

fn at(month: u32, day: u32, hour: u32, minute: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2027, month, day).and_then(|d| d.and_hms_opt(hour, minute, 0)).expect("a time")
}

/// The starts, in Brussels, of what the file holds in 2027.
fn shown(ics: &str) -> Vec<NaiveDateTime> {
    expand(&parse(ics), at(1, 1, 0, 0), at(12, 31, 0, 0), &BRUSSELS).iter().map(|o| o.start).collect()
}

fn part(kind: &str, start: &str, from: &str, to: &str, rule: &str) -> String {
    let rule = if rule.is_empty() { String::new() } else { format!("RRULE:{rule}\r\n") };
    format!("BEGIN:{kind}\r\nDTSTART:{start}\r\n{rule}TZOFFSETFROM:{from}\r\nTZOFFSETTO:{to}\r\nEND:{kind}\r\n")
}

fn meeting(tzid: &str, zone_parts: &str, lines: &str) -> String {
    let zone = if zone_parts.is_empty() {
        String::new()
    } else {
        // In the block the name is a text value, with its commas escaped.
        format!("BEGIN:VTIMEZONE\r\nTZID:{}\r\n{zone_parts}END:VTIMEZONE\r\n", tzid.replace(',', "\\,"))
    };
    format!("BEGIN:VCALENDAR\r\n{zone}BEGIN:VEVENT\r\nUID:a\r\n{lines}END:VEVENT\r\nEND:VCALENDAR\r\n")
}

fn starting(tzid: &str, local: &str) -> String {
    format!("DTSTART;TZID=\"{tzid}\":{local}\r\nDURATION:PT1H\r\n")
}

fn fixed(offset: &str) -> String {
    part("STANDARD", "16010101T000000", offset, offset, "")
}

/// Outlook's way of writing the rules of the European Union, around a standard offset.
fn european(standard: &str, summer: &str) -> String {
    part("STANDARD", "16010101T030000", summer, standard, "FREQ=YEARLY;BYDAY=-1SU;BYMONTH=10")
        + &part("DAYLIGHT", "16010101T020000", standard, summer, "FREQ=YEARLY;BYDAY=-1SU;BYMONTH=3")
}

#[test]
fn windows_names_are_all_known() {
    for (tzid, expected) in [
        ("Central America Standard Time", at(1, 4, 17, 0)),
        ("Canada Central Standard Time", at(1, 4, 17, 0)),
        ("Cuba Standard Time", at(1, 4, 16, 0)),
        ("Magallanes Standard Time", at(1, 4, 14, 0)),
        ("Afghanistan Standard Time", at(1, 4, 6, 30)),
        ("Line Islands Standard Time", at(1, 3, 21, 0)),
    ] {
        assert_eq!(shown(&meeting(tzid, "", &starting(tzid, "20270104T100000"))), [expected], "{tzid}");
    }
}

#[test]
fn a_fixed_zone_of_its_own_is_read_from_the_file() {
    for (offset, expected) in [("-0600", at(1, 4, 17, 0)), ("+0530", at(1, 4, 5, 30)), ("+0000", at(1, 4, 11, 0))] {
        let tzid = "(UTC) Somewhere, Elsewhere";
        let ics = meeting(tzid, &fixed(offset), &starting(tzid, "20270104T100000"));
        assert_eq!(shown(&ics), [expected], "{offset}");
    }
}

#[test]
fn daylight_saving_of_its_own_is_read_from_the_file() {
    let tzid = "Customized Time Zone";
    let weekly = |local: &str| format!("{}RRULE:FREQ=WEEKLY;COUNT=3\r\n", starting(tzid, local));
    // British rules: an hour behind Brussels all year.
    let ics = meeting(tzid, &european("+0000", "+0100"), &weekly("20270322T100000"));
    assert_eq!(shown(&ics), [at(3, 22, 11, 0), at(3, 29, 11, 0), at(4, 5, 11, 0)]);
    // American rules: summer time starts two weeks before the European one.
    let american = part("STANDARD", "16010101T020000", "-0400", "-0500", "FREQ=YEARLY;BYDAY=1SU;BYMONTH=11")
        + &part("DAYLIGHT", "16010101T020000", "-0500", "-0400", "FREQ=YEARLY;BYDAY=2SU;BYMONTH=3");
    let ics = meeting(tzid, &american, &weekly("20270308T100000"));
    assert_eq!(shown(&ics), [at(3, 8, 16, 0), at(3, 15, 15, 0), at(3, 22, 15, 0)]);
    // South of the equator, with the days of the month written out.
    let sydney = part("STANDARD", "19700405T030000", "+1100", "+1000", "FREQ=YEARLY;BYMONTH=4;BYDAY=1SU")
        + &part(
            "DAYLIGHT",
            "19701004T020000",
            "+1000",
            "+1100",
            "FREQ=YEARLY;BYMONTH=10;BYDAY=SU;BYMONTHDAY=1,2,3,4,5,6,7",
        );
    for (local, expected) in [("20270104T100000", at(1, 4, 0, 0)), ("20270705T100000", at(7, 5, 2, 0))] {
        assert_eq!(shown(&meeting(tzid, &sydney, &starting(tzid, local))), [expected], "{local}");
    }
}

#[test]
fn a_description_that_says_nothing_leaves_the_clock_time() {
    let tzid = "Nowhere";
    for parts in ["", "BEGIN:STANDARD\r\nEND:STANDARD\r\n", &fixed("+9999"), &fixed("+€€")] {
        let ics = meeting(tzid, parts, &starting(tzid, "20270104T100000"));
        assert_eq!(shown(&ics), [at(1, 4, 10, 0)], "{parts}");
    }
}

#[test]
fn one_moved_day_of_such_a_series_can_still_be_edited() {
    let tzid = "Customized Time Zone";
    let lines = format!(
        "{}RRULE:FREQ=WEEKLY;COUNT=3\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:a\r\n\
         RECURRENCE-ID;TZID=\"{tzid}\":20270111T100000\r\n{}",
        starting(tzid, "20270104T100000"),
        starting(tzid, "20270112T100000"),
    );
    let ics = meeting(tzid, &fixed("-0600"), &lines);
    let events = parse(&ics);
    let moved = events.iter().find_map(|e| e.recurrence_id.clone()).expect("the moved day");
    let start = at(1, 12, 18, 0).and_utc();
    let fields = EventFields {
        summary: "Later".into(),
        location: String::new(),
        description: String::new(),
        when: When::Timed { start, end: start + Duration::hours(1) },
        reminder: ReminderChoice::Keep,
    };
    let changed = update_exception_ics(&ics, "a", &moved, &fields, start).expect("the day is found");
    assert!(changed.contains("SUMMARY:Later"), "{changed}");
}
