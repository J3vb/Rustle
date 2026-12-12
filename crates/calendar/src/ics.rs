//! A small, forgiving iCalendar reader. It only keeps what Rustle shows.

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};

/// A start or end time as written in the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventTime {
    /// All-day: just a date.
    Date(NaiveDate),
    /// No time zone: the same clock time wherever you are.
    Floating(NaiveDateTime),
    Utc(DateTime<Utc>),
    /// Clock time in a named zone, like `Europe/Brussels`.
    Zoned {
        local: NaiveDateTime,
        tzid: String,
    },
}

impl EventTime {
    pub fn is_date(&self) -> bool {
        matches!(self, EventTime::Date(_))
    }

    /// The clock time as written, ignoring the zone.
    pub fn naive(&self) -> NaiveDateTime {
        match self {
            EventTime::Date(d) => d.and_time(NaiveTime::MIN),
            EventTime::Floating(t) => *t,
            EventTime::Utc(t) => t.naive_utc(),
            EventTime::Zoned { local, .. } => *local,
        }
    }

    fn plus(&self, d: Duration) -> EventTime {
        match self {
            EventTime::Date(x) => EventTime::Date(*x + d),
            EventTime::Floating(x) => EventTime::Floating(*x + d),
            EventTime::Utc(x) => EventTime::Utc(*x + d),
            EventTime::Zoned { local, tzid } => EventTime::Zoned { local: *local + d, tzid: tzid.clone() },
        }
    }
}

/// One VEVENT. A repeating event is one master plus optional changed instances
/// (same `uid`, with `recurrence_id` set).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VEvent {
    pub uid: String,
    pub recurrence_id: Option<EventTime>,
    pub summary: String,
    pub location: String,
    pub description: String,
    pub start: Option<EventTime>,
    pub end: Option<EventTime>,
    /// RRULE value, like `FREQ=WEEKLY;BYDAY=MO`.
    pub rrule: Option<String>,
    pub exdates: Vec<EventTime>,
    pub rdates: Vec<EventTime>,
    pub cancelled: bool,
}

impl VEvent {
    /// End time, from DTEND, DURATION, or the iCalendar defaults.
    pub fn end_or_default(&self) -> Option<EventTime> {
        let start = self.start.as_ref()?;
        Some(match &self.end {
            Some(e) => e.clone(),
            None if start.is_date() => start.plus(Duration::days(1)),
            None => start.clone(),
        })
    }
}

/// Read every VEVENT in an `.ics` text. Broken lines are skipped, not fatal.
pub fn parse(text: &str) -> Vec<VEvent> {
    let mut events = Vec::new();
    let mut current: Option<VEvent> = None;
    let mut duration: Option<Duration> = None;
    // Nested blocks inside a VEVENT (like VALARM) are ignored.
    let mut nested = 0usize;
    for line in unfold(text) {
        let Some((name, params, value)) = split_line(&line) else { continue };
        match (name.as_str(), value) {
            ("BEGIN", "VEVENT") if current.is_none() => {
                current = Some(VEvent::default());
                duration = None;
                nested = 0;
            }
            ("END", "VEVENT") if nested == 0 => {
                if let Some(mut ev) = current.take() {
                    if ev.end.is_none()
                        && let (Some(start), Some(d)) = (&ev.start, duration)
                    {
                        ev.end = Some(start.plus(d));
                    }
                    if ev.start.is_some() {
                        events.push(ev);
                    }
                }
            }
            ("BEGIN", _) if current.is_some() => nested += 1,
            ("END", _) if current.is_some() => nested = nested.saturating_sub(1),
            _ if nested > 0 => {}
            _ => {
                let Some(ev) = current.as_mut() else { continue };
                match name.as_str() {
                    "UID" => ev.uid = value.to_string(),
                    "SUMMARY" => ev.summary = unescape(value),
                    "LOCATION" => ev.location = unescape(value),
                    "DESCRIPTION" => ev.description = unescape(value),
                    "STATUS" => ev.cancelled = value.eq_ignore_ascii_case("CANCELLED"),
                    "DTSTART" => ev.start = parse_time(value, &params),
                    "DTEND" => ev.end = parse_time(value, &params),
                    "DURATION" => duration = parse_duration(value),
                    "RECURRENCE-ID" => ev.recurrence_id = parse_time(value, &params),
                    "RRULE" => ev.rrule = Some(value.to_string()),
                    "EXDATE" => ev.exdates.extend(value.split(',').filter_map(|v| parse_time(v, &params))),
                    "RDATE" => ev.rdates.extend(value.split(',').filter_map(|v| parse_time(v, &params))),
                    _ => {}
                }
            }
        }
    }
    events
}

/// Join folded lines (a line that starts with a space or tab continues the one before).
fn unfold(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        match raw.strip_prefix([' ', '\t']) {
            Some(rest) if !lines.is_empty() => lines.last_mut().unwrap().push_str(rest),
            _ if raw.is_empty() => {}
            _ => lines.push(raw.to_string()),
        }
    }
    lines
}

type Params = Vec<(String, String)>;

/// `NAME;P1=a;P2="b:c":value` → ("NAME", [(P1,a),(P2,b:c)], "value").
fn split_line(line: &str) -> Option<(String, Params, &str)> {
    let mut in_quotes = false;
    let colon = line.char_indices().find_map(|(i, c)| {
        if c == '"' {
            in_quotes = !in_quotes;
        }
        (c == ':' && !in_quotes).then_some(i)
    })?;
    let (head, value) = (&line[..colon], &line[colon + 1..]);
    let mut parts = head.split(';');
    let name = parts.next()?.trim().to_ascii_uppercase();
    let params = parts
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.trim().to_ascii_uppercase(), v.trim().trim_matches('"').to_string()))
        .collect();
    Some((name, params, value))
}

fn param<'a>(params: &'a Params, name: &str) -> Option<&'a str> {
    params.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

fn parse_time(value: &str, params: &Params) -> Option<EventTime> {
    let value = value.trim();
    if param(params, "VALUE") == Some("DATE") || (value.len() == 8 && value.bytes().all(|b| b.is_ascii_digit())) {
        return NaiveDate::parse_from_str(value, "%Y%m%d").ok().map(EventTime::Date);
    }
    if let Some(utc) = value.strip_suffix(['Z', 'z']) {
        let t = NaiveDateTime::parse_from_str(utc, "%Y%m%dT%H%M%S").ok()?;
        return Some(EventTime::Utc(Utc.from_utc_datetime(&t)));
    }
    let local = NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%S").ok()?;
    Some(match param(params, "TZID") {
        Some(tzid) if !tzid.is_empty() => EventTime::Zoned { local, tzid: tzid.to_string() },
        _ => EventTime::Floating(local),
    })
}

/// `P1D`, `PT1H30M`, `P2W`, `-PT15M`.
fn parse_duration(value: &str) -> Option<Duration> {
    let value = value.trim();
    let (negative, rest) = match value.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, value.strip_prefix('+').unwrap_or(value)),
    };
    let rest = rest.strip_prefix('P')?;
    let mut total = Duration::zero();
    let mut number = String::new();
    let mut in_time = false;
    for c in rest.chars() {
        match c {
            'T' => in_time = true,
            '0'..='9' => number.push(c),
            unit => {
                let n: i64 = number.parse().ok()?;
                number.clear();
                total += match (unit, in_time) {
                    ('W', false) => Duration::weeks(n),
                    ('D', false) => Duration::days(n),
                    ('H', true) => Duration::hours(n),
                    ('M', true) => Duration::minutes(n),
                    ('S', true) => Duration::seconds(n),
                    _ => return None,
                };
            }
        }
    }
    Some(if negative { -total } else { total })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:abc@example.org\r\n\
DTSTART;TZID=Europe/Brussels:20261214T093000\r\nDTEND;TZID=Europe/Brussels:20261214T103000\r\n\
SUMMARY:Team meeting\\, weekly\r\nLOCATION:Room 2\r\nDESCRIPTION:Line one\\nLine two that is folded\r\n  onto the next line\r\n\
RRULE:FREQ=WEEKLY;BYDAY=MO;COUNT=4\r\nEXDATE;TZID=Europe/Brussels:20261221T093000\r\n\
BEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:Not the event text\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    #[test]
    fn reads_the_fields_rustle_shows() {
        let ev = &parse(SAMPLE)[0];
        assert_eq!(ev.uid, "abc@example.org");
        assert_eq!(ev.summary, "Team meeting, weekly");
        assert_eq!(ev.location, "Room 2");
        assert_eq!(ev.description, "Line one\nLine two that is folded onto the next line");
        assert_eq!(ev.rrule.as_deref(), Some("FREQ=WEEKLY;BYDAY=MO;COUNT=4"));
        let start = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap().and_hms_opt(9, 30, 0).unwrap();
        assert_eq!(ev.start, Some(EventTime::Zoned { local: start, tzid: "Europe/Brussels".into() }));
        assert_eq!(ev.exdates.len(), 1);
    }

    #[test]
    fn all_day_and_utc_and_duration() {
        let text = "BEGIN:VEVENT\nUID:1\nDTSTART;VALUE=DATE:20261225\nSUMMARY:Christmas\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:2\nDTSTART:20261201T080000Z\nDURATION:PT1H30M\nEND:VEVENT\n";
        let evs = parse(text);
        assert_eq!(evs.len(), 2);
        let day = NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
        assert_eq!(evs[0].start, Some(EventTime::Date(day)));
        assert_eq!(evs[0].end_or_default(), Some(EventTime::Date(day.succ_opt().unwrap())));
        let EventTime::Utc(end) = evs[1].end.clone().unwrap() else { panic!() };
        assert_eq!(end.format("%H:%M").to_string(), "09:30");
    }

    #[test]
    fn broken_input_is_skipped() {
        assert!(parse("garbage\nBEGIN:VEVENT\nUID:x\nEND:VEVENT").is_empty(), "no start means no event");
        assert!(parse("").is_empty());
        assert_eq!(parse_duration("-PT15M"), Some(-Duration::minutes(15)));
        assert_eq!(parse_duration("P1W2D"), Some(Duration::days(9)));
        assert_eq!(parse_duration("nonsense"), None);
    }

    #[test]
    fn cancelled_and_quoted_params() {
        let text = "BEGIN:VEVENT\nUID:q\nDTSTART;TZID=\"Europe/Brussels\":20261201T100000\nSTATUS:CANCELLED\n\
ORGANIZER;CN=\"Doe: John\":mailto:john@example.org\nEND:VEVENT";
        let ev = &parse(text)[0];
        assert!(ev.cancelled);
        assert!(matches!(&ev.start, Some(EventTime::Zoned { tzid, .. }) if tzid == "Europe/Brussels"));
    }
}
