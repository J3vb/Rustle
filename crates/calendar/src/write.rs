//! Write events as iCalendar text: new ones, and changes to existing ones
//! that keep everything Rustle doesn't edit (alarms, attendees, ...).

use chrono::{DateTime, NaiveDate, Utc};

/// What the event form edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventFields {
    pub summary: String,
    pub location: String,
    pub description: String,
    pub when: When,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    /// From the first day up to, not including, `end` (iCalendar style).
    AllDay {
        start: NaiveDate,
        end: NaiveDate,
    },
    Timed {
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    },
}

pub(crate) fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace(';', "\\;").replace(',', "\\,").replace("\r\n", "\\n").replace('\n', "\\n")
}

/// Lines longer than 75 bytes are folded, as iCalendar asks.
pub(crate) fn fold(line: &str) -> String {
    let mut out = String::new();
    let mut width = 0;
    for c in line.chars() {
        let len = c.len_utf8();
        if width + len > 75 {
            out.push_str("\r\n ");
            width = 1;
        }
        out.push(c);
        width += len;
    }
    out.push_str("\r\n");
    out
}

fn time_lines(when: &When) -> [String; 2] {
    match when {
        When::AllDay { start, end } => [
            format!("DTSTART;VALUE=DATE:{}", start.format("%Y%m%d")),
            format!("DTEND;VALUE=DATE:{}", end.format("%Y%m%d")),
        ],
        When::Timed { start, end } => {
            [format!("DTSTART:{}", start.format("%Y%m%dT%H%M%SZ")), format!("DTEND:{}", end.format("%Y%m%dT%H%M%SZ"))]
        }
    }
}

fn text_lines(f: &EventFields) -> Vec<String> {
    let mut v = vec![format!("SUMMARY:{}", escape(&f.summary))];
    if !f.location.trim().is_empty() {
        v.push(format!("LOCATION:{}", escape(f.location.trim())));
    }
    if !f.description.trim().is_empty() {
        v.push(format!("DESCRIPTION:{}", escape(f.description.trim())));
    }
    v
}

/// A complete new calendar file with one event.
pub fn new_event_ics(uid: &str, fields: &EventFields, now: DateTime<Utc>) -> String {
    let mut out = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Rustle//Rustle//EN\r\nBEGIN:VEVENT\r\n");
    out.push_str(&fold(&format!("UID:{uid}")));
    out.push_str(&format!("DTSTAMP:{}\r\n", now.format("%Y%m%dT%H%M%SZ")));
    for l in time_lines(&fields.when) {
        out.push_str(&fold(&l));
    }
    for l in text_lines(fields) {
        out.push_str(&fold(&l));
    }
    out.push_str("END:VEVENT\r\nEND:VCALENDAR\r\n");
    out
}

/// Change the main event (the one without RECURRENCE-ID) of an existing file.
/// With `change_times` false the start and end stay as they are (repeating
/// events, whose times Rustle doesn't edit). Everything else is kept.
pub fn update_event_ics(existing: &str, fields: &EventFields, change_times: bool, now: DateTime<Utc>) -> String {
    // Work on unfolded lines, write folded ones.
    let mut lines: Vec<String> = Vec::new();
    for raw in existing.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        match raw.strip_prefix([' ', '\t']) {
            Some(rest) if !lines.is_empty() => lines.last_mut().unwrap().push_str(rest),
            _ if raw.is_empty() => {}
            _ => lines.push(raw.to_string()),
        }
    }
    let name_of = |l: &str| l.split([':', ';']).next().unwrap_or("").trim().to_ascii_uppercase();

    // Find the main VEVENT block.
    let mut start = None;
    let mut i = 0;
    while i < lines.len() {
        if lines[i].eq_ignore_ascii_case("BEGIN:VEVENT") {
            let end = (i..lines.len()).find(|&j| lines[j].eq_ignore_ascii_case("END:VEVENT")).unwrap_or(lines.len());
            let is_override = lines[i..end].iter().any(|l| name_of(l) == "RECURRENCE-ID");
            if !is_override {
                start = Some((i, end));
                break;
            }
            i = end;
        }
        i += 1;
    }
    let Some((b, e)) = start else {
        return existing.to_string();
    };

    let mut replace: Vec<&str> = vec!["SUMMARY", "LOCATION", "DESCRIPTION", "DTSTAMP", "SEQUENCE", "LAST-MODIFIED"];
    if change_times {
        replace.extend(["DTSTART", "DTEND", "DURATION"]);
    }
    let sequence = lines[b..e]
        .iter()
        .find(|l| name_of(l) == "SEQUENCE")
        .and_then(|l| l.split(':').nth(1))
        .and_then(|n| n.trim().parse::<u32>().ok())
        .unwrap_or(0);
    // Only lines at the top level of the event, not inside an alarm.
    let mut depth = 0;
    let mut kept: Vec<String> = Vec::new();
    for l in &lines[b + 1..e] {
        let name = name_of(l);
        if name == "BEGIN" {
            depth += 1;
        } else if name == "END" {
            depth -= 1;
        } else if depth == 0 && replace.contains(&name.as_str()) {
            continue;
        }
        kept.push(l.clone());
    }
    let mut fresh: Vec<String> = Vec::new();
    fresh.push(format!("DTSTAMP:{}", now.format("%Y%m%dT%H%M%SZ")));
    fresh.push(format!("LAST-MODIFIED:{}", now.format("%Y%m%dT%H%M%SZ")));
    fresh.push(format!("SEQUENCE:{}", sequence + 1));
    if change_times {
        fresh.extend(time_lines(&fields.when));
    }
    fresh.extend(text_lines(fields));
    // New properties go before any nested block (like VALARM).
    let nested_at = kept.iter().position(|l| name_of(l) == "BEGIN").unwrap_or(kept.len());
    let body: Vec<String> =
        kept[..nested_at].iter().cloned().chain(fresh).chain(kept[nested_at..].iter().cloned()).collect();

    let mut out = String::new();
    for l in lines[..=b].iter().chain(body.iter()).chain(lines[e..].iter()) {
        out.push_str(&fold(l));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EventTime, parse};
    use chrono::TimeZone;

    fn fields(summary: &str) -> EventFields {
        EventFields {
            summary: summary.into(),
            location: "Room 1, floor 2".into(),
            description: "Bring:\nlaptop".into(),
            when: When::Timed {
                start: Utc.with_ymd_and_hms(2026, 12, 15, 9, 0, 0).unwrap(),
                end: Utc.with_ymd_and_hms(2026, 12, 15, 10, 0, 0).unwrap(),
            },
        }
    }

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 12, 12, 0, 0).unwrap()
    }

    #[test]
    fn new_event_reads_back() {
        let ics = new_event_ics("abc", &fields("Planning; Q1"), now());
        let ev = &parse(&ics)[0];
        assert_eq!(ev.uid, "abc");
        assert_eq!(ev.summary, "Planning; Q1");
        assert_eq!(ev.location, "Room 1, floor 2");
        assert_eq!(ev.description, "Bring:\nlaptop");
        assert!(matches!(ev.start, Some(EventTime::Utc(_))));
        assert!(ics.lines().all(|l| l.len() <= 76), "folded");
    }

    #[test]
    fn all_day_event() {
        let f = EventFields {
            when: When::AllDay {
                start: NaiveDate::from_ymd_opt(2026, 12, 24).unwrap(),
                end: NaiveDate::from_ymd_opt(2026, 12, 25).unwrap(),
            },
            ..fields("Christmas Eve")
        };
        let ev = &parse(&new_event_ics("x", &f, now()))[0];
        assert!(ev.start.as_ref().unwrap().is_date());
    }

    #[test]
    fn update_keeps_alarms_attendees_and_repeats() {
        let old = "BEGIN:VCALENDAR\r\nPRODID:other\r\nBEGIN:VEVENT\r\nUID:u1\r\nSEQUENCE:3\r\nSUMMARY:Old\r\n\
DTSTART;TZID=Europe/Brussels:20261207T093000\r\nDTEND;TZID=Europe/Brussels:20261207T100000\r\n\
RRULE:FREQ=WEEKLY\r\nATTENDEE;CN=Anna:mailto:anna@example.org\r\n\
BEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:Reminder\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:u1\r\nRECURRENCE-ID;TZID=Europe/Brussels:20261214T093000\r\nSUMMARY:Moved one\r\n\
DTSTART;TZID=Europe/Brussels:20261214T110000\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let new = update_event_ics(old, &fields("New title"), false, now());
        let evs = parse(&new);
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[0].summary, "New title");
        assert_eq!(evs[0].rrule.as_deref(), Some("FREQ=WEEKLY"));
        assert!(
            matches!(&evs[0].start, Some(EventTime::Zoned { tzid, .. }) if tzid == "Europe/Brussels"),
            "times kept"
        );
        assert_eq!(evs[1].summary, "Moved one", "changed instance untouched");
        assert!(new.contains("ATTENDEE;CN=Anna:mailto:anna@example.org"));
        assert!(new.contains("DESCRIPTION:Reminder"), "alarm text kept");
        assert!(new.contains("SEQUENCE:4"));
        assert_eq!(new.matches("SUMMARY:").count(), 2);

        let moved = update_event_ics(old, &fields("New title"), true, now());
        assert!(matches!(parse(&moved)[0].start, Some(EventTime::Utc(_))), "times replaced");
        assert!(!moved.contains("DTSTART;TZID=Europe/Brussels:20261207"));
    }
}
