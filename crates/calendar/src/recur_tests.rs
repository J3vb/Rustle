//! Tests for repeating events (`recur.rs`).

use super::*;
use crate::ics::parse;
use chrono::NaiveDate;

const BRUSSELS: DisplayZone = DisplayZone::Zone(chrono_tz::Europe::Brussels);

fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(y, m, d).unwrap().and_hms_opt(h, min, 0).unwrap()
}

fn month(y: i32, m: u32) -> (NaiveDateTime, NaiveDateTime) {
    let next = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    (at(y, m, 1, 0, 0), at(next.0, next.1, 1, 0, 0))
}

fn cal(body: &str) -> Vec<VEvent> {
    parse(&format!("BEGIN:VCALENDAR\n{body}\nEND:VCALENDAR"))
}

#[test]
fn each_time_a_repeating_event_happens_has_its_own_reminder() {
    let evs = cal("BEGIN:VEVENT\nUID:w\nSUMMARY:Standup\nDTSTART;TZID=Europe/Brussels:20261207T093000\n\
DTEND;TZID=Europe/Brussels:20261207T100000\nRRULE:FREQ=WEEKLY;COUNT=3\n\
BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER:-PT15M\nEND:VALARM\n\
BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER;RELATED=END:-PT5M\nEND:VALARM\n\
BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER;VALUE=DATE-TIME:20261207T070000Z\nEND:VALARM\nEND:VEVENT");
    let (from, to) = month(2026, 12);
    let found = expand(&evs, from, to, &BRUSSELS);
    let reminders: Vec<_> = found.iter().map(|o| o.reminders.clone()).collect();
    assert_eq!(
        reminders,
        vec![
            vec![at(2026, 12, 7, 9, 15), at(2026, 12, 7, 9, 55)],
            vec![at(2026, 12, 14, 9, 15), at(2026, 12, 14, 9, 55)],
            vec![at(2026, 12, 21, 9, 15), at(2026, 12, 21, 9, 55)],
        ],
        "the fixed moment is left out: it cannot belong to all three"
    );
}

#[test]
fn a_reminder_is_shown_in_the_zone_of_the_screen() {
    // 09:00 in New York is 15:00 in Brussels. One day before an all-day event is the day before at midnight.
    let evs = cal("BEGIN:VEVENT\nUID:ny\nSUMMARY:Call\nDTSTART;TZID=America/New_York:20261210T090000\n\
DTEND;TZID=America/New_York:20261210T100000\nBEGIN:VALARM\nACTION:DISPLAY\nTRIGGER:-PT30M\nEND:VALARM\n\
BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER;VALUE=DATE-TIME:20261210T120000Z\nEND:VALARM\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:day\nSUMMARY:Birthday\nDTSTART;VALUE=DATE:20261220\n\
BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER:-PT9H\nEND:VALARM\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:none\nSUMMARY:Quiet\nDTSTART:20261222T100000Z\nEND:VEVENT");
    let (from, to) = month(2026, 12);
    let found = expand(&evs, from, to, &BRUSSELS);
    let of = |name: &str| found.iter().find(|o| o.summary == name).unwrap().reminders.clone();
    assert_eq!(of("Call"), vec![at(2026, 12, 10, 13, 0), at(2026, 12, 10, 14, 30)]);
    assert_eq!(of("Birthday"), vec![at(2026, 12, 19, 15, 0)]);
    assert!(of("Quiet").is_empty());
}

#[test]
fn weekly_meeting_with_a_skipped_week() {
    let evs = cal("BEGIN:VEVENT\nUID:w\nSUMMARY:Standup\nDTSTART;TZID=Europe/Brussels:20261207T093000\n\
DTEND;TZID=Europe/Brussels:20261207T100000\nRRULE:FREQ=WEEKLY;COUNT=4\n\
EXDATE;TZID=Europe/Brussels:20261214T093000\nEND:VEVENT");
    let (from, to) = month(2026, 12);
    let days: Vec<u32> = expand(&evs, from, to, &BRUSSELS).iter().map(|o| chrono::Datelike::day(&o.start)).collect();
    assert_eq!(days, vec![7, 21, 28]);
    let first = &expand(&evs, from, to, &BRUSSELS)[0];
    assert_eq!((first.start, first.end), (at(2026, 12, 7, 9, 30), at(2026, 12, 7, 10, 0)));
}

#[test]
fn times_move_to_the_display_zone_and_follow_summer_time() {
    // 09:00 in New York is 15:00 in Brussels in winter...
    let evs = cal(
        "BEGIN:VEVENT\nUID:ny\nDTSTART;TZID=America/New_York:20261201T090000\nDTEND;TZID=America/New_York:20261201T100000\nEND:VEVENT",
    );
    let (from, to) = month(2026, 12);
    assert_eq!(expand(&evs, from, to, &BRUSSELS)[0].start, at(2026, 12, 1, 15, 0));
    // ...and a weekly Brussels event stays at 09:00 across the switch to summer time.
    let evs = cal(
        "BEGIN:VEVENT\nUID:b\nDTSTART;TZID=Europe/Brussels:20270322T090000\nDTEND;TZID=Europe/Brussels:20270322T093000\nRRULE:FREQ=WEEKLY;COUNT=3\nEND:VEVENT",
    );
    let (from, to) = month(2027, 3);
    let mut got = expand(&evs, from, to, &BRUSSELS);
    got.extend(expand(&evs, month(2027, 4).0, month(2027, 4).1, &BRUSSELS));
    assert!(got.iter().all(|o| o.start.format("%H:%M").to_string() == "09:00"), "{got:?}");
    assert_eq!(got.len(), 3);
}

#[test]
fn utc_and_windows_zone_names() {
    let evs = cal("BEGIN:VEVENT\nUID:u\nDTSTART:20261201T080000Z\nDTEND:20261201T090000Z\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:o\nDTSTART;TZID=Romance Standard Time:20261202T140000\nDTEND;TZID=Romance Standard Time:20261202T150000\nEND:VEVENT");
    let (from, to) = month(2026, 12);
    let got = expand(&evs, from, to, &BRUSSELS);
    assert_eq!(got[0].start, at(2026, 12, 1, 9, 0));
    assert_eq!(got[1].start, at(2026, 12, 2, 14, 0));
}

#[test]
fn all_day_events_come_first_and_span_days() {
    let evs =
        cal("BEGIN:VEVENT\nUID:t\nSUMMARY:Trip\nDTSTART;VALUE=DATE:20261230\nDTEND;VALUE=DATE:20270102\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:m\nSUMMARY:Morning\nDTSTART:20261231T070000Z\nDTEND:20261231T080000Z\nEND:VEVENT");
    let got = expand(&evs, at(2026, 12, 31, 0, 0), at(2027, 1, 1, 0, 0), &BRUSSELS);
    assert_eq!(got.iter().map(|o| o.summary.as_str()).collect::<Vec<_>>(), vec!["Trip", "Morning"]);
    assert!(got[0].all_day);
    assert!(expand(&evs, at(2027, 1, 2, 0, 0), at(2027, 1, 3, 0, 0), &BRUSSELS).is_empty(), "end date is not included");
}

#[test]
fn a_moved_instance_replaces_the_original() {
    let evs = cal(
        "BEGIN:VEVENT\nUID:r\nSUMMARY:Gym\nDTSTART;TZID=Europe/Brussels:20261201T180000\nDTEND;TZID=Europe/Brussels:20261201T190000\nRRULE:FREQ=DAILY;COUNT=3\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:r\nRECURRENCE-ID;TZID=Europe/Brussels:20261202T180000\nSUMMARY:Gym (late)\nDTSTART;TZID=Europe/Brussels:20261202T200000\nDTEND;TZID=Europe/Brussels:20261202T210000\nEND:VEVENT",
    );
    let (from, to) = month(2026, 12);
    let got: Vec<(String, NaiveDateTime)> =
        expand(&evs, from, to, &BRUSSELS).into_iter().map(|o| (o.summary, o.start)).collect();
    assert_eq!(
        got,
        vec![
            ("Gym".into(), at(2026, 12, 1, 18, 0)),
            ("Gym (late)".into(), at(2026, 12, 2, 20, 0)),
            ("Gym".into(), at(2026, 12, 3, 18, 0)),
        ]
    );
}

#[test]
fn a_lord_howe_duration_applies_exact_hours_after_the_half_hour_jump() {
    let events =
        cal("BEGIN:VEVENT\nUID:x\nDTSTART;TZID=Australia/Lord_Howe:20261003T020000\nDURATION:P1DT1H\nEND:VEVENT");
    assert_eq!(events[0].end.as_ref().unwrap().naive(), at(2026, 10, 4, 3, 30));
}

#[test]
fn a_lord_howe_exdate_in_the_gap_removes_the_corresponding_utc_occurrence() {
    let events = cal("BEGIN:VEVENT\nUID:x\nDTSTART:20261002T153000Z\nRRULE:FREQ=DAILY;COUNT=2\n\
                      EXDATE;TZID=Australia/Lord_Howe:20261004T020000\nEND:VEVENT");
    let (from, to) = month(2026, 10);
    let got = expand(&events, from, to, &DisplayZone::Zone(chrono_tz::UTC));
    assert_eq!(got.iter().map(|o| o.start).collect::<Vec<_>>(), [at(2026, 10, 2, 15, 30)]);
}

#[test]
fn a_lord_howe_until_in_the_gap_ends_at_0230() {
    let events = cal("BEGIN:VEVENT\nUID:x\nDTSTART;TZID=Australia/Lord_Howe:20261003T024500\n\
                      RRULE:FREQ=DAILY;UNTIL=20261004T020000\nEND:VEVENT");
    let (from, to) = month(2026, 10);
    let got = expand(&events, from, to, &DisplayZone::Zone(chrono_tz::Australia::Lord_Howe));
    assert_eq!(got.iter().map(|o| o.start).collect::<Vec<_>>(), [at(2026, 10, 3, 2, 45)]);
}

#[test]
fn a_large_interval_landing_in_the_lord_howe_gap_still_counts() {
    // 10,001 minutes after the first local start is October 4 at 02:00.
    let events = cal("BEGIN:VEVENT\nUID:x\nDTSTART;TZID=Australia/Lord_Howe:20260927T031900\n\
                      RRULE:FREQ=MINUTELY;INTERVAL=10001;COUNT=2\nEND:VEVENT");
    let (from, to) = month(2026, 10);
    let got = expand(&events, from, to, &DisplayZone::Zone(chrono_tz::Australia::Lord_Howe));
    assert_eq!(got.iter().map(|o| o.start).collect::<Vec<_>>(), [at(2026, 10, 4, 2, 30)]);
}

#[test]
fn until_and_long_running_rules() {
    let evs = cal(
        "BEGIN:VEVENT\nUID:d\nDTSTART;TZID=Europe/Brussels:20200101T080000\nDTEND;TZID=Europe/Brussels:20200101T081500\nRRULE:FREQ=DAILY;UNTIL=20261203T225959Z\nEND:VEVENT",
    );
    let (from, to) = month(2026, 12);
    assert_eq!(expand(&evs, from, to, &BRUSSELS).len(), 3, "daily since 2020, ends on the 3rd");
    let evs = cal("BEGIN:VEVENT\nUID:y\nSUMMARY:Birthday\nDTSTART;VALUE=DATE:19900315\nRRULE:FREQ=YEARLY\nEND:VEVENT");
    let got = expand(&evs, month(2027, 3).0, month(2027, 3).1, &BRUSSELS);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].start, at(2027, 3, 15, 0, 0));
}

#[test]
fn bad_rules_and_cancelled_events() {
    let evs = cal("BEGIN:VEVENT\nUID:x\nSUMMARY:Odd\nDTSTART:20261205T100000Z\nRRULE:FREQ=SOMETIMES\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:c\nSTATUS:CANCELLED\nDTSTART:20261206T100000Z\nEND:VEVENT");
    let (from, to) = month(2026, 12);
    let got = expand(&evs, from, to, &BRUSSELS);
    assert_eq!(got.len(), 1, "a rule we can't read still shows the first time");
    assert_eq!(got[0].summary, "Odd");
}

#[test]
fn extreme_dates_and_huge_intervals_do_not_panic() {
    let evs = cal("BEGIN:VEVENT\nUID:max\nSUMMARY:HugeInterval\nDTSTART:20261205T100000Z\n\
RRULE:FREQ=DAILY;INTERVAL=999999999\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:y9999\nSUMMARY:LastDay\nDTSTART;VALUE=DATE:99991231\nEND:VEVENT");
    let (from, to) = month(2026, 12);
    let got = expand(&evs, from, to, &BRUSSELS);
    assert_eq!(got.len(), 1, "only the first occurrence of this long interval falls inside the month");
    let far = expand(&evs, at(9999, 12, 1, 0, 0), at(9999, 12, 31, 23, 59), &BRUSSELS);
    assert_eq!(far.len(), 1);
}

#[test]
fn simple_intervals_beyond_the_rrule_range_keep_count_and_exclusions() {
    let events = cal("BEGIN:VEVENT\nUID:long-seconds\nDTSTART:20261205T100000Z\n\
         RRULE:FREQ=SECONDLY;INTERVAL=604801;COUNT=3\n\
         EXDATE:20261212T100001Z\nEND:VEVENT");
    let (from, to) = month(2026, 12);
    let zone = DisplayZone::Zone(chrono_tz::UTC);
    let full = expand_with_status(&events, from, to, &zone);
    let starts: Vec<_> = full.occurrences.iter().map(|event| event.start).collect();
    let last = at(2026, 12, 19, 10, 0) + Duration::seconds(2);
    assert_eq!(starts, [at(2026, 12, 5, 10, 0), last]);
    assert!(!full.truncated);

    let later = expand_with_status(&events, at(2026, 12, 19, 9, 0), at(2026, 12, 19, 11, 0), &zone);
    assert_eq!(later.occurrences, full.occurrences[1..]);
    assert!(!later.truncated);
}

#[test]
fn large_monthly_intervals_keep_the_second_occurrence() {
    let events = cal("BEGIN:VEVENT\nUID:long-months\nDTSTART:20260115T100000Z\n\
         RRULE:FREQ=MONTHLY;INTERVAL=65535;COUNT=2\nEND:VEVENT");
    let (from, to) = month(7487, 4);
    let found = expand_with_status(&events, from, to, &DisplayZone::Zone(chrono_tz::UTC));
    assert_eq!(found.occurrences.len(), 1);
    assert_eq!(found.occurrences[0].start, at(7487, 4, 15, 10, 0));
    assert!(!found.truncated);
}

#[test]
fn unsupported_large_intervals_report_incomplete_expansion() {
    let events = cal("BEGIN:VEVENT\nUID:filtered-long-seconds\nDTSTART:20261205T100000Z\n\
         RRULE:FREQ=SECONDLY;INTERVAL=65537;BYSECOND=0;COUNT=2\nEND:VEVENT");
    let (from, to) = month(2026, 12);
    let found = expand_with_status(&events, from, to, &DisplayZone::Zone(chrono_tz::UTC));
    assert!(found.truncated);
    assert_eq!(found.occurrences.len(), 1);
    assert_eq!(found.occurrences[0].start, at(2026, 12, 5, 10, 0));
}

#[test]
fn utc_recurrence_id_suppresses_zoned_instance() {
    let evs = cal(
        "BEGIN:VEVENT\nUID:series\nSUMMARY:Weekly\nDTSTART;TZID=Europe/Brussels:20261208T093000\nDTEND;TZID=Europe/Brussels:20261208T100000\nRRULE:FREQ=WEEKLY;COUNT=3\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:series\nRECURRENCE-ID:20261215T083000Z\nSUMMARY:Weekly (moved)\nDTSTART;TZID=Europe/Brussels:20261215T110000\nDTEND;TZID=Europe/Brussels:20261215T113000\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:series\nRECURRENCE-ID:20261222T083000Z\nDTSTART:20261222T083000Z\nSTATUS:CANCELLED\nEND:VEVENT",
    );
    let (from, to) = month(2026, 12);
    let got: Vec<(String, NaiveDateTime)> =
        expand(&evs, from, to, &BRUSSELS).into_iter().map(|o| (o.summary, o.start)).collect();
    assert_eq!(
        got,
        vec![("Weekly".into(), at(2026, 12, 8, 9, 30)), ("Weekly (moved)".into(), at(2026, 12, 15, 11, 0)),]
    );
}

#[test]
fn exdate_without_rrule_invalid_until_rdate_past_until_and_step_cap() {
    let evs = cal("BEGIN:VEVENT\nUID:e1\nDTSTART:20261205T100000Z\nEXDATE:20261205T100000Z\nEND:VEVENT");
    assert!(expand(&evs, month(2026, 12).0, month(2026, 12).1, &BRUSSELS).is_empty());

    let bad_until = cal("BEGIN:VEVENT\nUID:e2\nDTSTART:20261201T100000Z\nRRULE:FREQ=DAILY;UNTIL=notadate\nEND:VEVENT");
    assert_eq!(
        expand(&bad_until, month(2026, 12).0, month(2026, 12).1, &BRUSSELS).len(),
        1,
        "unparseable UNTIL falls back to single instance rather than infinite series"
    );

    let rdate_after_until = cal(
        "BEGIN:VEVENT\nUID:e3\nDTSTART:20261201T100000Z\nRRULE:FREQ=DAILY;UNTIL=20261202T100000Z\nRDATE:20261210T100000Z\nEND:VEVENT",
    );
    assert_eq!(expand(&rdate_after_until, month(2026, 12).0, month(2026, 12).1, &BRUSSELS).len(), 3);

    let ancient = cal("BEGIN:VEVENT\nUID:e4\nDTSTART:00010101T000000Z\nRRULE:FREQ=DAILY\nEND:VEVENT");
    let _ = expand(&ancient, month(2026, 12).0, month(2026, 12).1, &BRUSSELS);
}

#[test]
fn all_day_and_thisandfuture_overrides_and_dst_duration_work() {
    // All-day master suppressed by a RECURRENCE-ID override on one date.
    let all_day = cal(
        "BEGIN:VEVENT\nUID:ad\nSUMMARY:Standup\nDTSTART;VALUE=DATE:20261201\nRRULE:FREQ=DAILY;COUNT=3\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:ad\nRECURRENCE-ID;VALUE=DATE:20261202\nSUMMARY:Moved\nDTSTART;VALUE=DATE:20261202\nEND:VEVENT",
    );
    let got: Vec<String> =
        expand(&all_day, month(2026, 12).0, month(2026, 12).1, &BRUSSELS).into_iter().map(|o| o.summary).collect();
    assert_eq!(got, vec!["Standup", "Moved", "Standup"]);

    // Non-cancelled RANGE=THISANDFUTURE reschedules the target date AND subsequent master instances.
    let future = cal(
        "BEGIN:VEVENT\nUID:fut\nSUMMARY:Old\nDTSTART:20261201T090000Z\nDTEND:20261201T100000Z\nRRULE:FREQ=DAILY;COUNT=4\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:fut\nRECURRENCE-ID;RANGE=THISANDFUTURE:20261203T090000Z\nSUMMARY:New\nDTSTART:20261203T110000Z\nDTEND:20261203T123000Z\nEND:VEVENT",
    );
    let got: Vec<(String, NaiveDateTime, NaiveDateTime)> =
        expand(&future, month(2026, 12).0, month(2026, 12).1, &BRUSSELS)
            .into_iter()
            .map(|o| (o.summary, o.start, o.end))
            .collect();
    assert_eq!(
        got,
        vec![
            ("Old".into(), at(2026, 12, 1, 10, 0), at(2026, 12, 1, 11, 0)),
            ("Old".into(), at(2026, 12, 2, 10, 0), at(2026, 12, 2, 11, 0)),
            ("New".into(), at(2026, 12, 3, 12, 0), at(2026, 12, 3, 13, 30)),
            ("New".into(), at(2026, 12, 4, 12, 0), at(2026, 12, 4, 13, 30)),
        ]
    );

    // Backward RANGE=THISANDFUTURE shift: moving Dec 3 -> Dec 2 must also move Dec 4 -> Dec 3
    // without dropping Dec 4 just because Dec 3 was the original RECURRENCE-ID.
    let backward_future = cal(
        "BEGIN:VEVENT\nUID:bfut\nSUMMARY:Old\nDTSTART:20261201T090000Z\nDTEND:20261201T100000Z\nRRULE:FREQ=DAILY;COUNT=4\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:bfut\nRECURRENCE-ID;RANGE=THISANDFUTURE:20261203T090000Z\nSUMMARY:Earlier\nDTSTART:20261202T090000Z\nDTEND:20261202T100000Z\nEND:VEVENT",
    );
    let got: Vec<(String, NaiveDateTime)> = expand(&backward_future, month(2026, 12).0, month(2026, 12).1, &BRUSSELS)
        .into_iter()
        .map(|o| (o.summary, o.start))
        .collect();
    assert_eq!(
        got,
        vec![
            ("Old".into(), at(2026, 12, 1, 10, 0)),
            ("Earlier".into(), at(2026, 12, 2, 10, 0)),
            ("Old".into(), at(2026, 12, 2, 10, 0)),
            ("Earlier".into(), at(2026, 12, 3, 10, 0)),
        ]
    );

    // Large (> 31 day) forward RANGE=THISANDFUTURE shift: Jan 1-4 with Jan 2 moved +60d to Mar 3
    // must still emit Mar 3, Mar 4, and Mar 5 when expanding March.
    let far_forward = cal(
        "BEGIN:VEVENT\nUID:ff60\nSUMMARY:Jan\nDTSTART:20260101T090000Z\nDTEND:20260101T100000Z\nRRULE:FREQ=DAILY;COUNT=4\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:ff60\nRECURRENCE-ID;RANGE=THISANDFUTURE:20260102T090000Z\nSUMMARY:Mar\nDTSTART:20260303T090000Z\nDTEND:20260303T100000Z\nEND:VEVENT",
    );
    let got: Vec<(String, NaiveDateTime)> = expand(&far_forward, month(2026, 3).0, month(2026, 3).1, &BRUSSELS)
        .into_iter()
        .map(|o| (o.summary, o.start))
        .collect();
    assert_eq!(
        got,
        vec![
            ("Mar".into(), at(2026, 3, 3, 10, 0)),
            ("Mar".into(), at(2026, 3, 4, 10, 0)),
            ("Mar".into(), at(2026, 3, 5, 10, 0)),
        ]
    );

    // Large (> 31 day) backward RANGE=THISANDFUTURE shift: Mar 1-4 with Mar 2 moved -60d to Jan 1
    // must emit Jan 1, Jan 2, and Jan 3 when expanding January.
    let far_backward = cal(
        "BEGIN:VEVENT\nUID:fb60\nSUMMARY:Mar\nDTSTART:20260301T090000Z\nDTEND:20260301T100000Z\nRRULE:FREQ=DAILY;COUNT=4\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:fb60\nRECURRENCE-ID;RANGE=THISANDFUTURE:20260302T090000Z\nSUMMARY:Jan\nDTSTART:20260101T090000Z\nDTEND:20260101T100000Z\nEND:VEVENT",
    );
    let got: Vec<(String, NaiveDateTime)> = expand(&far_backward, month(2026, 1).0, month(2026, 1).1, &BRUSSELS)
        .into_iter()
        .map(|o| (o.summary, o.start))
        .collect();
    assert_eq!(
        got,
        vec![
            ("Jan".into(), at(2026, 1, 1, 10, 0)),
            ("Jan".into(), at(2026, 1, 2, 10, 0)),
            ("Jan".into(), at(2026, 1, 3, 10, 0)),
        ]
    );

    // Cancelled RANGE=THISANDFUTURE suppresses the target date and all later master instances.
    let cancelled_future = cal(
        "BEGIN:VEVENT\nUID:cfut\nSUMMARY:Old\nDTSTART:20261201T090000Z\nRRULE:FREQ=DAILY;COUNT=4\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:cfut\nRECURRENCE-ID;RANGE=THISANDFUTURE:20261203T090000Z\nDTSTART:20261203T090000Z\nSTATUS:CANCELLED\nEND:VEVENT",
    );
    let got: Vec<NaiveDateTime> = expand(&cancelled_future, month(2026, 12).0, month(2026, 12).1, &BRUSSELS)
        .into_iter()
        .map(|o| o.start)
        .collect();
    assert_eq!(got, vec![at(2026, 12, 1, 10, 0), at(2026, 12, 2, 10, 0)]);

    // Sub-day DURATION across Europe/Brussels DST fall-back:
    // 1) PT2H ends outside the ambiguous hour (02:30 CEST + 2h = 03:30 CET).
    let dst2 = cal(
        "BEGIN:VEVENT\nUID:dst2\nSUMMARY:FallBack2h\nDTSTART;TZID=Europe/Brussels:20261025T023000\nDURATION:PT2H\nEND:VEVENT",
    );
    let got = expand(&dst2, at(2026, 10, 25, 0, 0), at(2026, 10, 25, 23, 59), &BRUSSELS);
    assert_eq!(got.len(), 1);
    assert_eq!((got[0].start, got[0].end), (at(2026, 10, 25, 2, 30), at(2026, 10, 25, 3, 30)));

    // 2) PT1H ends in the SECOND occurrence of the ambiguous hour (02:30 CEST + 1h = 02:30 CET).
    // Must preserve 1h real duration so overlap with [02:45, 03:00] and end-relative alarms work.
    let dst1 = cal(
        "BEGIN:VEVENT\nUID:dst1\nSUMMARY:FallBack1h\nDTSTART;TZID=Europe/Brussels:20261025T023000\nDURATION:PT1H\n\
BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER;RELATED=END:-PT45M\nEND:VALARM\nEND:VEVENT",
    );
    let got = expand(&dst1, at(2026, 10, 25, 2, 45), at(2026, 10, 25, 3, 0), &BRUSSELS);
    assert_eq!(got.len(), 1, "1-hour event from 02:30 CEST to 02:30 CET must overlap [02:45, 03:00]");
    assert_eq!((got[0].start, got[0].end), (at(2026, 10, 25, 2, 30), at(2026, 10, 25, 2, 30)));
    assert_eq!(got[0].reminders, vec![at(2026, 10, 25, 2, 45)], "45m before 02:30 CET (01:30Z) is 02:45 CEST (00:45Z)");
    let utc_zone = DisplayZone::Zone(chrono_tz::UTC);
    let got_utc = expand(&dst1, at(2026, 10, 25, 0, 0), at(2026, 10, 25, 6, 0), &utc_zone);
    assert_eq!((got_utc[0].start, got_utc[0].end), (at(2026, 10, 25, 0, 30), at(2026, 10, 25, 1, 30)));
    // Verify the UTC event stored by EventTime::plus_ics itself also keeps 1h when duration is cleared.
    let mut without_dur = dst1.clone();
    without_dur[0].duration = None;
    let got_via_end = expand(&without_dur, at(2026, 10, 25, 2, 45), at(2026, 10, 25, 3, 0), &BRUSSELS);
    assert_eq!(got_via_end.len(), 1, "EventTime::plus_ics preserves the second-fold UTC instant even without duration");
    assert_eq!(got_via_end[0].reminders, vec![at(2026, 10, 25, 2, 45)]);

    // 3) Mixed nominal-day + hour duration across Europe/Brussels spring-forward (2026-03-29):
    // RFC 5545 §3.3.6 adds 1 nominal day first (Mar 28 12:00 -> Mar 29 12:00 CEST), then +1 exact hour -> 13:00 CEST.
    let mixed =
        cal("BEGIN:VEVENT\nUID:mix\nSUMMARY:Mixed\nDTSTART;TZID=Europe/Brussels:20260328T120000\nDURATION:P1DT1H\n\
BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER;RELATED=END:-PT15M\nEND:VALARM\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:p1d\nSUMMARY:OneDay\nDTSTART;TZID=Europe/Brussels:20260328T120000\nDURATION:P1D\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:pt24h\nSUMMARY:Exact24h\nDTSTART;TZID=Europe/Brussels:20260328T120000\nDURATION:PT24H\nEND:VEVENT");
    let got = expand(&mixed, at(2026, 3, 28, 0, 0), at(2026, 3, 30, 0, 0), &BRUSSELS);
    let by_name = |n: &str| got.iter().find(|o| o.summary == n).unwrap();
    assert_eq!(by_name("Mixed").end, at(2026, 3, 29, 13, 0), "P1DT1H ends at 13:00 CEST, not 14:00");
    assert_eq!(by_name("Mixed").reminders, vec![at(2026, 3, 29, 12, 45)]);
    assert_eq!(by_name("OneDay").end, at(2026, 3, 29, 12, 0), "P1D ends at nominal 12:00 CEST");
    assert_eq!(by_name("Exact24h").end, at(2026, 3, 29, 13, 0), "PT24H is 24 exact hours -> 13:00 CEST");
}

/// Audit: one window full of times (a far-moved "this and following" change) used up the
/// whole budget, so the other window showed nothing.
#[test]
fn each_window_has_its_own_budget() {
    let evs = cal("BEGIN:VEVENT\nUID:m\nSUMMARY:Tick\nDTSTART:20261201T000000Z\nDTEND:20261201T000100Z\n\
RRULE:FREQ=MINUTELY\nRDATE:20261203T003030Z\nEND:VEVENT");
    let ev = &evs[0];
    let start = ev.start.clone().unwrap();
    let frame = frame_of(&start);
    let start_f = in_frame(&start, frame);
    let day = |d: u32, h: u32, m: u32| start_f + (at(2026, 12, d, h, m) - at(2026, 12, 1, 0, 0));
    let windows = [(day(1, 0, 0), day(1, 23, 59)), (day(3, 0, 0), day(3, 1, 0))];
    let rule = ev.rrule.as_deref().unwrap();
    let (found, limited) =
        repeat(ev, rule, start_f, frame, &windows, &HashMap::new(), &Round::new(Selection::Grid)).unwrap();
    assert!(limited);
    assert_eq!(found.iter().filter(|t| **t <= windows[0].1).count(), BASE_WINDOW_LIMIT);
    assert_eq!(found.iter().filter(|t| **t >= windows[1].0).count(), 62, "the later window still gets its times");
}

/// Audit: a time the clock skips was always moved by one hour. It is read with the offset
/// from before the jump (RFC 5545), so it moves by the real jump: half an hour on Lord Howe.
#[test]
fn a_skipped_time_moves_by_the_real_jump() {
    let one = |zone: &str, day: &str, time: &str, shown: DisplayZone| {
        let evs = cal(&format!(
            "BEGIN:VEVENT\nUID:x\nSUMMARY:Early\nDTSTART;TZID={zone}:{day}T{time}\nDURATION:PT10M\nEND:VEVENT"
        ));
        expand(&evs, at(2026, 3, 1, 0, 0), at(2026, 11, 1, 0, 0), &shown).iter().map(|o| o.start).collect::<Vec<_>>()
    };
    let lord_howe = || DisplayZone::Zone(chrono_tz::Australia::Lord_Howe);
    assert_eq!(one("Australia/Lord_Howe", "20261004", "020000", lord_howe()), vec![at(2026, 10, 4, 2, 30)]);
    assert_eq!(one("Australia/Lord_Howe", "20261004", "021500", lord_howe()), vec![at(2026, 10, 4, 2, 45)]);
    assert_eq!(one("Europe/Brussels", "20260329", "023000", BRUSSELS), vec![at(2026, 3, 29, 3, 30)]);
}

/// Audit H16: a "this and later" change that made an all-day series timed in a zone (or
/// a timed one all-day) showed the later days in the old form: hours off, or 06:00 to 06:00.
#[test]
fn a_this_and_later_change_of_form_reaches_the_later_days() {
    let timed =
        cal("BEGIN:VEVENT\nUID:f1\nSUMMARY:Day\nDTSTART;VALUE=DATE:20261201\nRRULE:FREQ=DAILY;COUNT=4\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:f1\nRECURRENCE-ID;RANGE=THISANDFUTURE;VALUE=DATE:20261203\nSUMMARY:Call\n\
DTSTART;TZID=America/New_York:20261203T090000\nDTEND;TZID=America/New_York:20261203T100000\nEND:VEVENT");
    let got: Vec<(String, NaiveDateTime, bool)> = expand(&timed, month(2026, 12).0, month(2026, 12).1, &BRUSSELS)
        .into_iter()
        .map(|o| (o.summary, o.start, o.all_day))
        .collect();
    assert_eq!(
        got,
        vec![
            ("Day".into(), at(2026, 12, 1, 0, 0), true),
            ("Day".into(), at(2026, 12, 2, 0, 0), true),
            ("Call".into(), at(2026, 12, 3, 15, 0), false),
            ("Call".into(), at(2026, 12, 4, 15, 0), false),
        ]
    );

    let all_day = cal("BEGIN:VEVENT\nUID:f2\nSUMMARY:Call\nDTSTART;TZID=America/New_York:20261201T090000\n\
DTEND;TZID=America/New_York:20261201T100000\nRRULE:FREQ=DAILY;COUNT=4\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:f2\nRECURRENCE-ID;RANGE=THISANDFUTURE;TZID=America/New_York:20261203T090000\nSUMMARY:Day\n\
DTSTART;VALUE=DATE:20261203\nEND:VEVENT");
    let got: Vec<(String, NaiveDateTime, NaiveDateTime, bool)> =
        expand(&all_day, month(2026, 12).0, month(2026, 12).1, &BRUSSELS)
            .into_iter()
            .filter(|o| o.all_day)
            .map(|o| (o.summary, o.start, o.end, o.all_day))
            .collect();
    assert_eq!(
        got,
        vec![
            ("Day".into(), at(2026, 12, 3, 0, 0), at(2026, 12, 4, 0, 0), true),
            ("Day".into(), at(2026, 12, 4, 0, 0), at(2026, 12, 5, 0, 0), true),
        ]
    );
}

#[test]
fn an_alarm_one_day_before_uses_the_same_clock_time_across_spring_forward() {
    let events = cal("BEGIN:VEVENT\nUID:a\nDTSTART;TZID=Europe/Brussels:20260329T100000\n\
BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER:-P1D\nEND:VALARM\nEND:VEVENT");
    let (from, to) = month(2026, 3);
    let found = expand(&events, from, to, &BRUSSELS);
    assert_eq!(found[0].reminders, vec![at(2026, 3, 28, 10, 0)]);
}

#[test]
fn extra_periods_supply_their_own_end_times() {
    let events = cal("BEGIN:VEVENT\nUID:p\nDTSTART:20261201T090000\nDURATION:PT30M\n\
RDATE;VALUE=PERIOD:20261202T090000/20261202T110000,20261203T090000/PT45M\nEND:VEVENT");
    let (from, to) = month(2026, 12);
    let found = expand(&events, from, to, &BRUSSELS);
    assert_eq!(found.len(), 3);
    assert_eq!(found[1].end, at(2026, 12, 2, 11, 0));
    assert_eq!(found[2].end, at(2026, 12, 3, 9, 45));
}

#[test]
fn an_hourly_series_fills_the_last_day_of_a_six_week_grid() {
    let events = cal("BEGIN:VEVENT\nUID:h\nDTSTART:20261101T000000\nRRULE:FREQ=HOURLY\nEND:VEVENT");
    let from = at(2026, 12, 1, 0, 0);
    let to = from + Duration::days(42);
    let grid = expand(&events, from, to, &BRUSSELS);
    let last = expand(&events, to - Duration::days(1), to, &BRUSSELS);
    assert_eq!(grid.len(), 42 * 24);
    assert_eq!(&grid[41 * 24..], last);
}

#[test]
fn one_long_period_cannot_hide_a_later_day_of_hourly_events_or_alarms() {
    let events = cal("BEGIN:VEVENT\nUID:long\nDTSTART:20260101T000000\nDURATION:PT30M\nRRULE:FREQ=HOURLY\n\
RDATE;VALUE=PERIOD:20260101T001500/P60D\n\
BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER;RELATED=END:-PT5M\nEND:VALARM\nEND:VEVENT");
    let june = at(2026, 6, 15, 0, 0);
    let day = expand(&events, june, june + Duration::days(1), &BRUSSELS);
    assert_eq!(day.len(), 24);
    for (hour, event) in day.iter().enumerate() {
        let start = june + Duration::hours(hour as i64);
        assert_eq!(event.start, start);
        assert_eq!(event.end, start + Duration::minutes(30));
        assert_eq!(event.reminders, [start + Duration::minutes(25)]);
    }

    // The extra period must still be found when it starts well before the normal search window.
    let february = at(2026, 2, 15, 0, 0);
    let day = expand(&events, february, february + Duration::days(1), &BRUSSELS);
    assert_eq!(day.len(), 25);
    assert_eq!(day[0].start, at(2026, 1, 1, 0, 15));
    assert_eq!(day[0].end, at(2026, 3, 2, 0, 15));
    assert_eq!(day[0].reminders, [at(2026, 3, 2, 0, 10)]);
}

#[test]
fn explicit_periods_after_until_respect_exclusions_overrides_duplicates_and_end_bounds() {
    let events = cal("BEGIN:VEVENT\nUID:p\nDTSTART:20260101T080000\nDURATION:PT30M\n\
RRULE:FREQ=DAILY;UNTIL=20260102T080000\nRDATE:20260103T080000\n\
RDATE;VALUE=PERIOD:20260103T080000/20260203T100000,20260104T080000/P60D,20260105T080000/P60D\n\
EXDATE:20260104T080000\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:p\nRECURRENCE-ID:20260105T080000\nSTATUS:CANCELLED\nEND:VEVENT");
    let end = at(2026, 2, 3, 10, 0);
    let found = expand(&events, end - Duration::minutes(1), end, &BRUSSELS);
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].start, found[0].end), (at(2026, 1, 3, 8, 0), end));
    assert!(expand(&events, end, end + Duration::hours(1), &BRUSSELS).is_empty());
}

#[test]
fn half_hourly_occurrences_match_the_day_view_through_the_last_day_of_the_grid() {
    let from = at(2026, 12, 1, 0, 0);
    let to = from + Duration::days(42);
    for rule in ["FREQ=MINUTELY;INTERVAL=30", "FREQ=HOURLY;BYMINUTE=0,30"] {
        let events =
            cal(&format!("BEGIN:VEVENT\nUID:h\nDTSTART:20261101T000000\nDURATION:PT15M\nRRULE:{rule}\nEND:VEVENT"));
        let grid = expand(&events, from, to, &BRUSSELS);
        assert_eq!(grid.len(), 42 * 48, "{rule}");
        for (slot, event) in grid.iter().enumerate() {
            assert_eq!(event.start, from + Duration::minutes(30 * slot as i64));
        }
        let last = expand(&events, to - Duration::days(1), to, &BRUSSELS);
        assert_eq!(&grid[41 * 48..], last);
    }
}

#[test]
fn a_full_rule_window_keeps_an_independent_bounded_allowance_for_explicit_dates() {
    let events = cal("BEGIN:VEVENT\nUID:m\nDTSTART:20261201T000000\nRRULE:FREQ=MINUTELY\n\
RDATE:20261201T235930\nEND:VEVENT");
    let from = at(2026, 12, 1, 0, 0);
    let day = expand(&events, from, from + Duration::days(1), &BRUSSELS);
    assert_eq!(day.len(), BASE_WINDOW_LIMIT + 1);
    assert_eq!(day.last().unwrap().start, from + Duration::days(1) - Duration::seconds(30));
    assert_eq!(window_limit(Duration::days(1_000_000)), MAX_WINDOW_LIMIT);
}

#[test]
fn ten_minute_repeats_fill_the_december_grid_and_match_january_tenth() {
    let from = at(2026, 11, 30, 0, 0);
    let to = at(2027, 1, 11, 0, 0);
    for rule in ["FREQ=MINUTELY;INTERVAL=10", "FREQ=HOURLY;BYMINUTE=0,10,20,30,40,50"] {
        let events = cal(&format!("BEGIN:VEVENT\nUID:m\nDTSTART:20261130T000000\nRRULE:{rule}\nEND:VEVENT"));
        let grid = expand_with_status(&events, from, to, &BRUSSELS);
        let last = expand_with_status(&events, to - Duration::days(1), to, &BRUSSELS);
        assert!(!grid.truncated && !last.truncated, "{rule}");
        assert_eq!(grid.occurrences.len(), 6048, "{rule}");
        assert_eq!(last.occurrences.len(), 144, "{rule}");
        assert_eq!(&grid.occurrences[41 * 144..], last.occurrences);
    }
}

#[test]
fn the_agenda_counts_both_passes_of_the_autumn_hour() {
    let events = cal("BEGIN:VEVENT\nUID:m\nDTSTART:20261024T000000Z\nRRULE:FREQ=MINUTELY;COUNT=2880\nEND:VEVENT");
    let midnight = at(2026, 10, 25, 0, 0);
    let day = expand_day(&events, midnight.date(), &BRUSSELS);
    assert!(!day.truncated);
    assert_eq!(day.occurrences.len(), 25 * 60);
    assert_eq!(day.occurrences.last().unwrap().start, at(2026, 10, 25, 23, 59));
    let repeated = at(2026, 10, 25, 2, 30);
    let mut starts = day.occurrences.iter().filter(|o| o.start == repeated).map(|o| o.utc_bounds.unwrap().0);
    assert_eq!(starts.next(), BRUSSELS.to_utc(repeated));
    assert_eq!(starts.next(), BRUSSELS.to_utc_latest(repeated));
}

#[test]
fn dense_months_keep_both_ends_and_report_the_limit() {
    let from = at(2026, 11, 30, 0, 0);
    let to = at(2027, 1, 11, 0, 0);
    let events = cal("BEGIN:VEVENT\nUID:m\nDTSTART:20261130T000000\nRRULE:FREQ=MINUTELY\nEND:VEVENT");
    let grid = expand_with_status(&events, from, to, &BRUSSELS);
    assert!(grid.truncated);
    assert!(grid.occurrences.len() <= MAX_WINDOW_LIMIT);
    assert_eq!(grid.occurrences[0].start, from);
    assert_eq!(grid.occurrences.last().unwrap().start.date(), at(2027, 1, 10, 0, 0).date());
    let last = expand_with_status(&events, to - Duration::days(1), to, &BRUSSELS);
    assert!(last.truncated);
    assert_eq!(last.occurrences.len(), BASE_WINDOW_LIMIT);
}

#[test]
fn the_agenda_keeps_the_tail_of_a_range_override_after_fall_back() {
    let events = cal("BEGIN:VEVENT\nUID:night\nDTSTART;TZID=Europe/Brussels:20261021T003000\n\
         DURATION:PT1H\nRRULE:FREQ=DAILY;COUNT=5\nEND:VEVENT\n\
         BEGIN:VEVENT\nUID:night\nRECURRENCE-ID;RANGE=THISANDFUTURE;TZID=Europe/Brussels:20261022T003000\n\
         DTSTART;TZID=Europe/Brussels:20261022T003000\nDURATION:P1D\nEND:VEVENT");
    let (from, to) = month(2026, 10);
    let grid = expand(&events, from, to, &BRUSSELS);
    let last = grid.last().unwrap();
    assert_eq!(last.end, at(2026, 10, 26, 0, 30));
    let agenda = expand_day(&events, last.end.date(), &BRUSSELS);
    assert_eq!(agenda.occurrences.as_slice(), std::slice::from_ref(last));
}

/// Review of 22 December 2026, D12: a rule Rustle cannot work out showed only
/// the first date, and nothing said that the later ones were missing.
#[test]
fn a_rule_that_is_not_understood_reports_that_dates_are_missing() {
    for rule in ["FREQ=WEEKLY;BYDAY=XX", "FREQ=MONTHLY;BYMONTHDAY=99"] {
        let events = cal(&format!("BEGIN:VEVENT\nUID:odd\nDTSTART:20261205T100000Z\nRRULE:{rule}\nEND:VEVENT"));
        let (from, to) = month(2026, 12);
        let found = expand_with_status(&events, from, to, &DisplayZone::Zone(chrono_tz::UTC));
        assert_eq!(found.occurrences.len(), 1, "{rule}");
        assert_eq!(found.occurrences[0].start, at(2026, 12, 5, 10, 0), "{rule}");
        assert!(found.truncated, "{rule}");
    }
}
