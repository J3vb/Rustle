//! Events with a great many reminders (review 23 Dec 2026, CAL-1). A file of their own:
//! `hostile_calendar` has tests that depend on how long a round takes.

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, Utc};
use rustle_calendar::{DisplayZone, expand_with_status, parse};

fn event(uid: &str, lines: &str) -> String {
    format!("BEGIN:VEVENT\r\nUID:{uid}@example.org\r\n{lines}END:VEVENT\r\n")
}

fn alarms(count: usize, unit: char) -> String {
    (1..=count).map(|n| format!("BEGIN:VALARM\r\nTRIGGER:-PT{n}{unit}\r\nEND:VALARM\r\n")).collect()
}

/// Every reminder was compared with every earlier one, with no limit. A mail with
/// 200,000 of them froze the window for 20 seconds.
#[test]
fn an_event_keeps_only_so_many_reminders() {
    let lines = format!("DTSTART:20261214T090000Z\r\n{}", alarms(50_000, 'S'));
    assert_eq!(parse(&event("a", &lines))[0].alarms.len(), 20);
}

/// Reminders times repeats had no budget. The text budget counts them now, so a calendar
/// of events that each remind many times stays small.
#[test]
fn reminders_of_repeats_count_towards_the_budget() {
    let lines = format!("DTSTART:20261130T000000Z\r\nRRULE:FREQ=MINUTELY;INTERVAL=10\r\n{}", alarms(20, 'M'));
    let many: String = (0..14).map(|n| event(&format!("e{n}"), &lines)).collect();
    let from = NaiveDate::from_ymd_opt(2026, 11, 30).and_then(|d| d.and_hms_opt(0, 0, 0)).expect("a date");
    let brussels = DisplayZone::Zone(chrono_tz::Europe::Brussels);
    let shown = expand_with_status(&parse(&many), from, from + Duration::days(42), &brussels);
    let reminders: usize = shown.occurrences.iter().map(|o| o.reminders.len()).sum();
    let bytes = reminders * size_of::<(NaiveDateTime, Option<DateTime<Utc>>)>();
    assert!(shown.truncated);
    assert!(bytes <= 32 * 1024 * 1024, "{reminders} reminders in one view");
}
