//! A small, forgiving iCalendar reader. It only keeps what Rustle shows.

use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};

/// A start or end time as written in the file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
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

/// An iCalendar `DURATION` keeping nominal weeks/days separate from exact hours/minutes/seconds
/// per RFC 5545 §3.3.6 (nominal days advance wall-clock dates before exact time advances in UTC).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IcsDuration {
    pub nominal_days: i64,
    pub exact_secs: i64,
}

impl IcsDuration {
    /// Total length as a flat `chrono::Duration` (used for alarms and non-zoned times).
    pub(crate) fn as_chrono_duration(self) -> Option<Duration> {
        let total = self.nominal_days.checked_mul(86_400)?.checked_add(self.exact_secs)?;
        Some(Duration::seconds(total))
    }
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

    pub(crate) fn plus_ics(&self, d: IcsDuration) -> Option<EventTime> {
        let flat = d.as_chrono_duration()?;
        match self {
            EventTime::Date(x) => x.checked_add_signed(flat).map(EventTime::Date),
            EventTime::Floating(x) => x.checked_add_signed(flat).map(EventTime::Floating),
            EventTime::Utc(x) => x.checked_add_signed(flat).map(EventTime::Utc),
            EventTime::Zoned { local, tzid } => {
                // RFC 5545 §3.3.6: apply nominal days/weeks in wall-clock time first, then
                // apply exact hours/minutes/seconds in real elapsed time across DST transitions.
                let after_days = local.checked_add_signed(Duration::days(d.nominal_days))?;
                if d.exact_secs == 0 {
                    return Some(EventTime::Zoned { local: after_days, tzid: tzid.clone() });
                }
                if let Some(z) = crate::zones::known_zone(tzid) {
                    let base = crate::recur::resolve_local_in_zone(after_days, z);
                    let end = base.with_timezone(&Utc).checked_add_signed(Duration::seconds(d.exact_secs))?;
                    let in_zone = end.with_timezone(&z);
                    let end_local = in_zone.naive_local();
                    // If `end_local` falls in the second pass of a repeated DST hour,
                    // `.earliest()` would snap it back an hour; keep the exact UTC instant.
                    return Some(if z.from_local_datetime(&end_local).earliest() == Some(in_zone) {
                        EventTime::Zoned { local: end_local, tzid: tzid.clone() }
                    } else {
                        EventTime::Utc(end)
                    });
                }
                after_days
                    .checked_add_signed(Duration::seconds(d.exact_secs))
                    .map(|local| EventTime::Zoned { local, tzid: tzid.clone() })
            }
        }
    }
}

/// When a reminder (VALARM) for an event goes off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Alarm {
    /// This long after the start. Negative means before it, like 15 minutes before.
    FromStart(Duration),
    /// This long after the end (negative: before the end).
    FromEnd(Duration),
    /// Calendar days advance in wall-clock time, followed by exact elapsed seconds.
    CalendarDays { offset: IcsDuration, from_end: bool },
    /// At one fixed moment.
    At(DateTime<Utc>),
}

/// Someone named on an event: the organizer or a guest.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Person {
    /// Lower case, without `mailto:`.
    pub email: String,
    pub name: String,
}

/// What a guest answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PartStat {
    #[default]
    NeedsAction,
    Accepted,
    Tentative,
    Declined,
}

impl PartStat {
    pub fn as_ics(&self) -> &'static str {
        match self {
            PartStat::NeedsAction => "NEEDS-ACTION",
            PartStat::Accepted => "ACCEPTED",
            PartStat::Tentative => "TENTATIVE",
            PartStat::Declined => "DECLINED",
        }
    }

    fn from_ics(value: &str) -> Self {
        match value.trim().to_ascii_uppercase().as_str() {
            "ACCEPTED" => PartStat::Accepted,
            "TENTATIVE" => PartStat::Tentative,
            "DECLINED" => PartStat::Declined,
            _ => PartStat::NeedsAction,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attendee {
    pub who: Person,
    pub status: PartStat,
}

/// One VEVENT. A repeating event is one master plus optional changed instances
/// (same `uid`, with `recurrence_id` set).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VEvent {
    pub uid: String,
    pub recurrence_id: Option<EventTime>,
    /// True when `RECURRENCE-ID;RANGE=THISANDFUTURE` is set on this override.
    pub recurrence_this_and_future: bool,
    pub summary: String,
    pub location: String,
    pub description: String,
    pub start: Option<EventTime>,
    pub end: Option<EventTime>,
    /// Explicit `DURATION` when `DTEND` was not given, keeping nominal days and exact time separate.
    pub duration: Option<IcsDuration>,
    /// RRULE value, like `FREQ=WEEKLY;BYDAY=MO`.
    pub rrule: Option<String>,
    pub exdates: Vec<EventTime>,
    pub rdates: Vec<EventTime>,
    /// Explicit PERIOD bounds, whose starts are also listed in rdates.
    pub periods: Vec<(EventTime, EventTime)>,
    pub cancelled: bool,
    /// Reminders to show. Email reminders and switched-off ones are left out.
    pub alarms: Vec<Alarm>,
    /// Graph supplies one exact lead time, even if it happens to span a local day.
    pub exact_reminder_minutes: Option<u32>,
    /// Older Rustle files saved wall-clock day reminders against UTC start times.
    pub local_day_alarms: bool,
    /// Who sent the invitation, if the event is a meeting.
    pub organizer: Option<Person>,
    pub attendees: Vec<Attendee>,
    /// Goes up each time the organizer changes the meeting.
    pub sequence: u32,
}

impl VEvent {
    /// End time, from DTEND, DURATION, or the iCalendar defaults.
    pub fn end_or_default(&self) -> Option<EventTime> {
        let start = self.start.as_ref()?;
        Some(match &self.end {
            Some(e) => e.clone(),
            None if start.is_date() => {
                start.plus_ics(IcsDuration { nominal_days: 1, exact_secs: 0 }).unwrap_or_else(|| start.clone())
            }
            None => start.clone(),
        })
    }
}

fn is_event_date(name: &str) -> bool {
    matches!(name.to_ascii_uppercase().as_str(), "DTSTART" | "DTEND" | "RECURRENCE-ID" | "EXDATE" | "RDATE" | "RRULE")
}

/// What a downloaded event file is worth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileCheck {
    /// The normal reader can read every event in it.
    Complete,
    /// A whole calendar file, but with an event Rustle cannot read (an odd date,
    /// repeat rule or missing UID). Asking the server again gives the same file.
    Unreadable,
    /// Not a whole calendar file: empty, cut off, or something else entirely.
    /// The download may have gone wrong, so it is worth asking again.
    Damaged,
}

/// Check a downloaded resource before replacing the cached copy. A complete
/// calendar may include tasks or undated cancellations, but the normal reader
/// must be able to read every other event, including individual overrides.
pub fn complete_calendar_file(ics: &str) -> bool {
    check_calendar_file(ics) == FileCheck::Complete
}

/// Like `complete_calendar_file`, and for a file that is not complete it tells a
/// whole file with an unreadable event from a damaged download.
pub fn check_calendar_file(ics: &str) -> FileCheck {
    let mut blocks: Vec<String> = Vec::new();
    let mut has_component = false;
    let mut event_count = 0;
    let mut readable = true;
    let lines = unfold(ics);
    for line in &lines {
        let event = blocks.last().is_some_and(|kind| kind == "VEVENT");
        let Some((name, params, value)) = split_line(line) else {
            if event && line.split(';').next().is_some_and(|n| is_event_date(n.trim())) {
                readable = false;
            }
            continue;
        };
        // Losing any one member of a list can restore a skipped meeting or erase an extra one.
        if event {
            readable &= match name.as_str() {
                "DTSTART" | "DTEND" | "RECURRENCE-ID" => parse_time(value, &params).is_some(),
                "EXDATE" => value.split(',').all(|entry| parse_time(entry, &params).is_some()),
                "RDATE" => value.split(',').all(|entry| parse_rdate(entry, &params).is_some()),
                "RRULE" => crate::recur::valid_downloaded_rule(value),
                _ => true,
            };
        }
        match name.as_str() {
            "BEGIN" => {
                let kind = value.trim().to_ascii_uppercase();
                if kind.is_empty() || blocks.is_empty() != (kind == "VCALENDAR") {
                    return FileCheck::Damaged;
                }
                if blocks.len() == 1 && kind != "VTIMEZONE" {
                    has_component = true;
                }
                if kind == "VEVENT" {
                    if blocks.len() != 1 {
                        return FileCheck::Damaged;
                    }
                    event_count += 1;
                }
                blocks.push(kind);
            }
            "END" => {
                let Some(kind) = blocks.pop() else { return FileCheck::Damaged };
                if !kind.eq_ignore_ascii_case(value.trim()) {
                    return FileCheck::Damaged;
                }
            }
            _ if blocks.is_empty() => return FileCheck::Damaged,
            _ => {}
        }
    }
    if !has_component || !blocks.is_empty() {
        return FileCheck::Damaged;
    }
    // Include undated components so a cancellation can be distinguished from
    // an ordinary event with an absent or invalid DTSTART.
    let events = parse_event_lines(lines, true);
    let all_read = events.len() == event_count
        && events.iter().all(|ev| !ev.uid.trim().is_empty() && (ev.start.is_some() || ev.cancelled));
    if readable && all_read { FileCheck::Complete } else { FileCheck::Unreadable }
}

/// Most reminders kept per event. Every one is compared with the others and worked out
/// again for every repeat, so a file with a great many froze the window.
const MAX_ALARMS: usize = 20;

/// Read every VEVENT in an `.ics` text. Broken lines are skipped, not fatal.
pub fn parse(text: &str) -> Vec<VEvent> {
    parse_events(text, false)
}

pub(crate) fn parse_events(text: &str, allow_undated: bool) -> Vec<VEvent> {
    parse_event_lines(unfold(text), allow_undated)
}

fn parse_event_lines(lines: Vec<String>, allow_undated: bool) -> Vec<VEvent> {
    let mut events = Vec::new();
    let mut current: Option<VEvent> = None;
    let (mut rustle, mut graph) = (false, false);
    let mut duration: Option<IcsDuration> = None;
    // Blocks inside a VEVENT. Only a VALARM is read; anything else is skipped.
    let mut nested = 0usize;
    let mut alarm: Option<AlarmDraft> = None;
    for line in &lines {
        let Some((name, params, value)) = split_line(line) else {
            if nested == 0 && line.split(';').next().is_some_and(|n| n.trim().eq_ignore_ascii_case("RECURRENCE-ID")) {
                current = None;
            }
            continue;
        };
        match (name.as_str(), value.trim()) {
            ("BEGIN", kind) if current.is_none() && kind.eq_ignore_ascii_case("VCALENDAR") => {
                rustle = false;
                graph = false;
            }
            ("PRODID", value) if current.is_none() => {
                rustle = value == "-//Rustle//Rustle//EN";
                graph = value == "-//Rustle//Graph//EN";
            }
            ("BEGIN", kind) if current.is_none() && kind.eq_ignore_ascii_case("VEVENT") => {
                current = Some(VEvent::default());
                duration = None;
                nested = 0;
                alarm = None;
            }
            ("END", kind) if nested == 0 && kind.eq_ignore_ascii_case("VEVENT") => {
                if let Some(mut ev) = current.take() {
                    if graph {
                        ev.exact_reminder_minutes = match ev.alarms.as_slice() {
                            [Alarm::FromStart(offset)] => u32::try_from(-offset.num_minutes()).ok(),
                            _ => None,
                        };
                    }
                    ev.local_day_alarms = rustle
                        && matches!(ev.start, Some(EventTime::Utc(_)))
                        && ev.alarms.iter().any(|a| matches!(a, Alarm::CalendarDays { .. }));
                    if ev.end.is_none()
                        && let (Some(start), Some(d)) = (&ev.start, duration)
                    {
                        ev.duration = Some(d);
                        ev.end = start.plus_ics(d);
                    }
                    if ev.start.is_some()
                        || (ev.cancelled && ev.recurrence_id.is_some())
                        || (allow_undated && !ev.uid.trim().is_empty())
                    {
                        events.push(ev);
                    }
                }
            }
            ("BEGIN", kind) if current.is_some() => {
                if nested == 0 && kind.eq_ignore_ascii_case("VALARM") {
                    alarm = Some(AlarmDraft::default());
                }
                nested += 1;
            }
            ("END", _) if current.is_some() => {
                nested = nested.saturating_sub(1);
                if nested == 0
                    && let (Some(draft), Some(ev)) = (alarm.take(), current.as_mut())
                    && let Some(a) = draft.finish()
                    && ev.alarms.len() < MAX_ALARMS
                    && !ev.alarms.contains(&a)
                {
                    ev.alarms.push(a);
                }
            }
            _ if nested > 0 => {
                if nested == 1
                    && let Some(draft) = alarm.as_mut()
                {
                    match name.as_str() {
                        "ACTION" => {
                            draft.shown = !matches!(value.trim().to_ascii_uppercase().as_str(), "EMAIL" | "NONE")
                        }
                        "TRIGGER" => draft.when = parse_trigger(value, &params),
                        _ => {}
                    }
                }
            }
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
                    "DURATION" => duration = parse_duration_parts(value),
                    "RECURRENCE-ID" => {
                        // An unreadable instance must never acquire the identity of the entire series.
                        let Some(id) = parse_time(value, &params).filter(|_| ev.recurrence_id.is_none()) else {
                            current = None;
                            continue;
                        };
                        ev.recurrence_id = Some(id);
                        ev.recurrence_this_and_future =
                            param(&params, "RANGE").is_some_and(|r| r.eq_ignore_ascii_case("THISANDFUTURE"));
                    }
                    "RRULE" => ev.rrule = Some(value.to_string()),
                    "EXDATE" => ev.exdates.extend(value.split(',').filter_map(|v| parse_time(v, &params))),
                    "RDATE" => read_rdates(ev, value, &params),
                    "SEQUENCE" => ev.sequence = value.trim().parse().unwrap_or(0),
                    "ORGANIZER" => ev.organizer = parse_person(value, &params),
                    "ATTENDEE" => {
                        if let Some(who) = parse_person(value, &params) {
                            let status = param(&params, "PARTSTAT").map(PartStat::from_ics).unwrap_or_default();
                            ev.attendees.push(Attendee { who, status });
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    crate::zones::resolve(&lines, &mut events);
    events
}

/// A VALARM while it is being read.
struct AlarmDraft {
    when: Option<Alarm>,
    shown: bool,
}

impl Default for AlarmDraft {
    fn default() -> Self {
        Self { when: None, shown: true }
    }
}

impl AlarmDraft {
    fn finish(self) -> Option<Alarm> {
        self.when.filter(|_| self.shown)
    }
}

/// Use the same parser for each list member in the cache check and the ordinary reader.
fn parse_rdate(entry: &str, params: &Params) -> Option<(EventTime, Option<EventTime>)> {
    let Some((start, end)) = entry.split_once('/') else {
        if param(params, "VALUE").is_some_and(|kind| kind.eq_ignore_ascii_case("PERIOD")) {
            return None;
        }
        return Some((parse_time(entry, params)?, None));
    };
    let start = parse_time(start, params)?;
    let end = parse_time(end, params).or_else(|| start.plus_ics(parse_duration_parts(end)?))?;
    if start.is_date() || end.is_date() || !crate::recur::positive_period(&start, &end) {
        return None;
    }
    Some((start, Some(end)))
}

fn read_rdates(event: &mut VEvent, value: &str, params: &Params) {
    for (time, end) in value.split(',').filter_map(|entry| parse_rdate(entry, params)) {
        if let Some(end) = end {
            event.periods.push((time.clone(), end));
        }
        event.rdates.push(time);
    }
}

/// `-PT15M`, `PT0S`, `;RELATED=END:-PT5M` or `;VALUE=DATE-TIME:20261214T080000Z`.
fn parse_trigger(value: &str, params: &Params) -> Option<Alarm> {
    let value = value.trim();
    if let Some(offset) = parse_duration_parts(value) {
        let from_end = param(params, "RELATED").is_some_and(|r| r.eq_ignore_ascii_case("END"));
        if offset.nominal_days != 0 {
            return Some(Alarm::CalendarDays { offset, from_end });
        }
        let d = offset.as_chrono_duration()?;
        return Some(if from_end { Alarm::FromEnd(d) } else { Alarm::FromStart(d) });
    }
    match parse_time(value, params)? {
        EventTime::Utc(t) => Some(Alarm::At(t)),
        _ => None,
    }
}

/// Find the event's own DTSTART, even when a nested component like VALARM precedes it.
pub(crate) fn start_time(lines: &[String]) -> Option<EventTime> {
    let mut depth = 0usize;
    lines.iter().find_map(|line| {
        let (name, params, value) = split_line(line)?;
        match name.as_str() {
            "BEGIN" => depth += 1,
            "END" => depth = depth.saturating_sub(1),
            "DTSTART" if depth == 0 => return parse_time(value, &params),
            _ => {}
        }
        None
    })
}

/// Keep the parameters and distinguish calendar days from exact hours.
pub(crate) fn relative_trigger(line: &str) -> Option<(&str, IcsDuration, bool)> {
    let (name, params, value) = split_line(line)?;
    if name != "TRIGGER" {
        return None;
    }
    let from_end = param(&params, "RELATED").is_some_and(|r| r.eq_ignore_ascii_case("END"));
    Some((line.strip_suffix(value)?, parse_duration_parts(value)?, from_end))
}

/// The original header and value for rewriting, with the same identity as the reader.
pub(crate) fn attendee_line(line: &str) -> Option<(&str, &str, Person)> {
    let (name, params, value) = split_line(line)?;
    if name != "ATTENDEE" {
        return None;
    }
    let head = line.strip_suffix(value)?.strip_suffix(':')?;
    Some((head, value, parse_person(value, &params)?))
}

/// `;CN=Ann Peeters:mailto:ann@example.org`. `None` without a mail address.
fn parse_person(value: &str, params: &Params) -> Option<Person> {
    let value = value.trim();
    let address = match value.get(..7) {
        Some(scheme) if scheme.eq_ignore_ascii_case("mailto:") => &value[7..],
        // Some servers put a made-up address in the value and the real one in EMAIL.
        _ => param(params, "EMAIL").unwrap_or(value),
    };
    let email = address.trim().to_ascii_lowercase();
    if !email.contains('@') || email.contains(char::is_whitespace) {
        return None;
    }
    Some(Person { email, name: param(params, "CN").unwrap_or("").trim().to_string() })
}

/// The METHOD of a calendar text: what the sender wants done with it (`REQUEST`, `REPLY`, `CANCEL`).
pub fn method(text: &str) -> Option<String> {
    unfold(text).iter().find_map(|line| {
        let (name, _, value) = split_line(line)?;
        (name == "METHOD").then(|| value.trim().to_ascii_uppercase())
    })
}

/// The lines of a calendar text as this reader sees them: folded lines
/// joined, empty ones left out. For code that must read a text exactly the
/// way `parse` does (to check it before it is stored).
pub fn unfold_lines(text: &str) -> Vec<String> {
    unfold(text)
}

/// A line's name (in capitals) and value, split the way `parse` splits it
/// (a `:` inside quoted parameters does not count).
pub fn name_and_value(line: &str) -> Option<(String, &str)> {
    split_line(line).map(|(name, _, value)| (name, value))
}

/// Join folded lines (a line that starts with a space or tab continues the one before).
/// Treats `\r\n`, `\n`, and bare `\r` as line breaks so bare `\r` cannot smuggle properties.
pub(crate) fn unfold(text: &str) -> Vec<String> {
    let normalized = text.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<String> = Vec::new();
    for raw in normalized.split('\n') {
        if let (Some(rest), Some(last)) = (raw.strip_prefix([' ', '\t']), lines.last_mut()) {
            last.push_str(rest);
        } else if !raw.is_empty() {
            lines.push(raw.to_string());
        }
    }
    lines
}

type Params = Vec<(String, String)>;

/// Most parameters read on one line. A real line has a handful, and every date of a list
/// looks through them again.
const MAX_PARAMS: usize = 64;

/// Longest `TZID` taken as the name of a zone. Every date of a list gets its own copy.
const MAX_TZID: usize = 255;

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
    let mut parts = split_outside_quotes(head, ';').into_iter();
    let name = parts.next()?.trim().to_ascii_uppercase();
    let params = parts
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.trim().to_ascii_uppercase(), v.trim().trim_matches('"').to_string()))
        .take(MAX_PARAMS)
        .collect();
    Some((name, params, value))
}

pub(crate) fn split_outside_quotes(s: &str, sep: char) -> Vec<&str> {
    let mut out = Vec::new();
    let mut in_quotes = false;
    let mut start = 0;
    for (i, c) in s.char_indices() {
        if c == '"' {
            in_quotes = !in_quotes;
        } else if c == sep && !in_quotes {
            out.push(&s[start..i]);
            start = i + c.len_utf8();
        }
    }
    out.push(&s[start..]);
    out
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

/// A date as a calendar file writes it: eight digits, `20261224`. Left to itself the date
/// library also takes spaces, a sign and a year of any length. Year 262142 is a date it
/// can hold, but adding a day or a time zone to it is not, and that ends the program.
pub(crate) fn plain_date(value: &str) -> Option<NaiveDate> {
    let plain = value.len() == 8 && value.bytes().all(|b| b.is_ascii_digit());
    let date = NaiveDate::parse_from_str(value, "%Y%m%d").ok().filter(|_| plain)?;
    (1..=9999).contains(&date.year()).then_some(date)
}

/// A date and time as a calendar file writes it: `20261224T183000`, with the same limits.
pub(crate) fn plain_date_time(value: &str) -> Option<NaiveDateTime> {
    let (date, time) = value.split_once(['T', 't'])?;
    let plain = time.len() == 6 && time.bytes().all(|b| b.is_ascii_digit());
    let time = NaiveTime::parse_from_str(time, "%H%M%S").ok().filter(|_| plain)?;
    Some(plain_date(date)?.and_time(time))
}

fn parse_time(value: &str, params: &Params) -> Option<EventTime> {
    let value = value.trim();
    if param(params, "VALUE") == Some("DATE") || (value.len() == 8 && value.bytes().all(|b| b.is_ascii_digit())) {
        return plain_date(value).map(EventTime::Date);
    }
    if let Some(utc) = value.strip_suffix(['Z', 'z']) {
        let t = plain_date_time(utc)?;
        return Some(EventTime::Utc(Utc.from_utc_datetime(&t)));
    }
    let local = plain_date_time(value)?;
    Some(match param(params, "TZID") {
        Some(tzid) if !tzid.is_empty() && tzid.len() <= MAX_TZID => EventTime::Zoned { local, tzid: tzid.to_string() },
        _ => EventTime::Floating(local),
    })
}

/// `P1D`, `P1DT1H`, `PT1H30M`, `P2W`, `-PT15M`, keeping nominal weeks/days separate
/// from exact hours/minutes/seconds per RFC 5545 §3.3.6.
fn parse_duration_parts(value: &str) -> Option<IcsDuration> {
    const MAX_SECONDS: i64 = 10_000 * 366 * 86_400;
    let value = value.trim();
    let (negative, rest) = match value.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, value.strip_prefix('+').unwrap_or(value)),
    };
    let rest = rest.strip_prefix('P')?;
    let mut days = 0i64;
    let mut exact_secs = 0i64;
    let mut number = String::new();
    let mut in_time = false;
    let mut parts = 0usize;
    for c in rest.chars() {
        match c {
            'T' => {
                if in_time || !number.is_empty() {
                    return None;
                }
                in_time = true;
            }
            '0'..='9' => {
                if number.len() >= 15 {
                    return None;
                }
                number.push(c);
            }
            unit => {
                if number.is_empty() {
                    return None;
                }
                let n: i64 = number.parse().ok()?;
                number.clear();
                match (unit, in_time) {
                    ('W', false) => days = days.checked_add(n.checked_mul(7)?)?,
                    ('D', false) => days = days.checked_add(n)?,
                    ('H', true) => exact_secs = exact_secs.checked_add(n.checked_mul(3600)?)?,
                    ('M', true) => exact_secs = exact_secs.checked_add(n.checked_mul(60)?)?,
                    ('S', true) => exact_secs = exact_secs.checked_add(n)?,
                    _ => return None,
                }
                let total_secs = days.checked_mul(86_400)?.checked_add(exact_secs)?;
                if total_secs > MAX_SECONDS {
                    return None;
                }
                parts += 1;
            }
        }
    }
    if !number.is_empty() || parts == 0 {
        return None;
    }
    let (nominal_days, exact_secs) =
        if negative { (days.checked_neg()?, exact_secs.checked_neg()?) } else { (days, exact_secs) };
    Some(IcsDuration { nominal_days, exact_secs })
}

/// `P1D`, `PT1H30M`, `P2W`, `-PT15M` as a flat `chrono::Duration` (for alarms).
#[cfg(test)]
fn parse_duration(value: &str) -> Option<Duration> {
    parse_duration_parts(value).and_then(IcsDuration::as_chrono_duration)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:abc@example.org\r\n\
DTSTART;TZID=Europe/Brussels:20261214T093000\r\nDTEND;TZID=Europe/Brussels:20261214T103000\r\n\
SUMMARY:Team meeting\\, weekly\r\nLOCATION:Room 2\r\nDESCRIPTION:Line one\\nLine two that is folded\r\n  onto the next line\r\n\
RRULE:FREQ=WEEKLY;BYDAY=MO;COUNT=4\r\nEXDATE;TZID=Europe/Brussels:20261221T093000\r\n\
BEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:Not the event text\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    /// Review 22 Dec 2026 (C2): a whole file with an odd event is told apart from a
    /// download that went wrong, so only the second is asked for again.
    #[test]
    fn an_unreadable_event_is_not_a_damaged_download() {
        assert_eq!(check_calendar_file(SAMPLE), FileCheck::Complete);
        assert!(complete_calendar_file(SAMPLE));
        for odd in [
            SAMPLE.replace("EXDATE;TZID=Europe/Brussels:20261221T093000", "EXDATE:"),
            SAMPLE.replace("COUNT=4", "INTERVAL=0"),
            SAMPLE.replace("UID:abc@example.org\r\n", ""),
            SAMPLE.replace("20261214T103000", "20261214T1030"),
        ] {
            assert_eq!(check_calendar_file(&odd), FileCheck::Unreadable, "{odd}");
            assert!(!complete_calendar_file(&odd));
        }
        let cut_off = &SAMPLE[..SAMPLE.len() - 30];
        for damaged in ["", "<html>Unavailable</html>", cut_off, "BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n"] {
            assert_eq!(check_calendar_file(damaged), FileCheck::Damaged, "{damaged}");
        }
        // Cut off in the middle of a date: the missing end decides, not the half date.
        let half_date = &SAMPLE[..SAMPLE.find("T103000").unwrap()];
        assert_eq!(check_calendar_file(half_date), FileCheck::Damaged);
    }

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
        assert_eq!(ev.alarms, vec![Alarm::FromStart(-Duration::minutes(15))]);
    }

    fn event_with(alarms: &str) -> VEvent {
        let text = format!("BEGIN:VEVENT\nUID:a\nDTSTART:20261214T090000Z\nSUMMARY:Standup\n{alarms}END:VEVENT\n");
        parse(&text).remove(0)
    }

    /// Review: "Reminders: VALARM is ignored today."
    #[test]
    fn reminders_are_read_from_the_event() {
        let ev = event_with(
            "BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER:-PT10M\nEND:VALARM\n\
             BEGIN:VALARM\nACTION:AUDIO\nTRIGGER;RELATED=END:-PT5M\nEND:VALARM\n\
             BEGIN:VALARM\nTRIGGER;VALUE=DATE-TIME:20261214T080000Z\nACTION:DISPLAY\nEND:VALARM\n\
             BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER:PT0S\nEND:VALARM\n",
        );
        let at = Utc.with_ymd_and_hms(2026, 12, 14, 8, 0, 0).unwrap();
        assert_eq!(
            ev.alarms,
            vec![
                Alarm::FromStart(-Duration::minutes(10)),
                Alarm::FromEnd(-Duration::minutes(5)),
                Alarm::At(at),
                Alarm::FromStart(Duration::zero()),
            ]
        );
        assert_eq!(ev.summary, "Standup", "text inside the reminder does not replace the event's own");
    }

    #[test]
    fn mail_reminders_switched_off_ones_and_doubles_are_left_out() {
        let ev = event_with(
            "BEGIN:VALARM\nACTION:EMAIL\nTRIGGER:-PT30M\nSUMMARY:Mail me\nEND:VALARM\n\
             BEGIN:VALARM\nACTION:NONE\nTRIGGER;VALUE=DATE-TIME:19760401T005545Z\nEND:VALARM\n\
             BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER:-PT15M\nEND:VALARM\n\
             BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER:-PT15M\nEND:VALARM\n\
             BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER:soon\nEND:VALARM\n\
             BEGIN:VALARM\nACTION:DISPLAY\nEND:VALARM\n",
        );
        assert_eq!(ev.alarms, vec![Alarm::FromStart(-Duration::minutes(15))]);
        assert_eq!(ev.summary, "Standup");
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
    fn a_leading_bom_does_not_hide_the_first_property() {
        let event = "\u{feff}BEGIN:VEVENT\r\nUID:u\r\nDTSTART:20261214T090000Z\r\nEND:VEVENT\r\n";
        assert_eq!(parse_events(event, false).len(), 1);
        assert_eq!(method("\u{feff}METHOD:REQUEST\r\n").as_deref(), Some("REQUEST"));
    }

    #[test]
    fn broken_input_is_skipped() {
        assert!(parse("garbage\nBEGIN:VEVENT\nUID:x\nEND:VEVENT").is_empty(), "no start means no event");
        assert!(parse("").is_empty());
        assert_eq!(parse_duration("-PT15M"), Some(-Duration::minutes(15)));
        assert_eq!(parse_duration("P1W2D"), Some(Duration::days(9)));
        assert_eq!(parse_duration("nonsense"), None);
        assert_eq!(parse_duration("P"), None);
        assert_eq!(parse_duration("PT"), None);
        assert_eq!(parse_duration("P99999999999999999999W"), None);
        assert_eq!(parse_duration("-P9999999999999D"), None);
    }

    #[test]
    fn a_meeting_knows_its_organizer_and_guests() {
        let text = "BEGIN:VCALENDAR\nMETHOD:REQUEST\nBEGIN:VEVENT\nUID:m1\nSEQUENCE:2\nDTSTART:20261214T090000Z\n\
ORGANIZER;CN=\"Peeters, Ann\":MAILTO:Ann@Example.org\n\
ATTENDEE;CUTYPE=INDIVIDUAL;ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=TRUE;CN=Jo:mailto:jo@example.org\n\
ATTENDEE;PARTSTAT=ACCEPTED:mailto:bea@example.org\n\
ATTENDEE;CN=Room 2;EMAIL=room2@example.org:urn:uuid:1234\n\
ATTENDEE;CN=No address:urn:uuid:5678\nEND:VEVENT\nEND:VCALENDAR";
        assert_eq!(method(text).as_deref(), Some("REQUEST"));
        let ev = &parse(text)[0];
        assert_eq!(ev.sequence, 2);
        assert_eq!(ev.organizer, Some(Person { email: "ann@example.org".into(), name: "Peeters, Ann".into() }));
        let guests: Vec<(&str, &str, PartStat)> =
            ev.attendees.iter().map(|a| (a.who.email.as_str(), a.who.name.as_str(), a.status)).collect();
        assert_eq!(
            guests,
            vec![
                ("jo@example.org", "Jo", PartStat::NeedsAction),
                ("bea@example.org", "", PartStat::Accepted),
                ("room2@example.org", "Room 2", PartStat::NeedsAction),
            ]
        );
        assert_eq!(method("BEGIN:VCALENDAR\nBEGIN:VEVENT\nEND:VEVENT"), None, "a plain event file has no method");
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
