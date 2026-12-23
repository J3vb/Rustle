//! Write events as iCalendar text: new ones, and changes to existing ones
//! that keep everything Rustle doesn't edit (alarms, attendees, ...).

use chrono::{DateTime, Duration, NaiveDate, Utc};

use crate::{DisplayZone, IcsDuration};

/// What the event form edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventFields {
    pub summary: String,
    pub location: String,
    pub description: String,
    pub when: When,
    pub reminder: ReminderChoice,
}

/// What to do with the event's reminder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReminderChoice {
    /// Leave it as it is. A new event gets what its calendar gives it.
    #[default]
    Keep,
    /// Keep a floating event's alarms when a move converts its times to UTC.
    KeepFloating(DisplayZone),
    /// No reminder.
    Off,
    /// This many minutes before the start.
    Before(u32),
    /// A deliberate day choice. Graph needs elapsed minutes, CalDAV also needs the local rule.
    BeforeDays { days: u32, minutes: u32, zone: DisplayZone },
    /// Moving an event changed the length of the local day. Update only
    /// the matching start-relative trigger, leaving other alarms intact.
    MoveDay { previous: u32, minutes: u32 },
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
    let cleaned: String =
        s.replace("\r\n", "\n").replace('\r', "\n").chars().filter(|c| *c == '\n' || !c.is_control()).collect();
    cleaned.replace('\\', "\\\\").replace(';', "\\;").replace(',', "\\,").replace('\n', "\\n")
}

/// Lines longer than 75 bytes are folded, as iCalendar asks.
pub(crate) fn fold(line: &str) -> String {
    let mut out = String::new();
    let mut width = 0;
    for c in line.chars().filter(|c| !c.is_control() || *c == '\t') {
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

/// `-PT15M`, `-P1D`, or `PT0S` for "at the start".
fn trigger(minutes: u32) -> String {
    match minutes {
        0 => "PT0S".to_string(),
        m if m.is_multiple_of(1440) => format!("-P{}D", m / 1440),
        m => format!("-PT{m}M"),
    }
}

fn alarm_lines(f: &EventFields, floating: bool) -> Vec<String> {
    let elapsed = match f.reminder {
        // A floating DTSTART has no offset change. Preserve the nominal day until a move writes UTC.
        ReminderChoice::BeforeDays { days, .. } if floating => format!("-P{days}D"),
        ReminderChoice::Before(minutes) | ReminderChoice::BeforeDays { minutes, .. } => trigger(minutes),
        _ => return Vec::new(),
    };
    let mut lines = vec![
        "BEGIN:VALARM".to_string(),
        "ACTION:DISPLAY".to_string(),
        format!("DESCRIPTION:{}", escape(&f.summary)),
        format!("TRIGGER:{elapsed}"),
    ];
    if let ReminderChoice::BeforeDays { days, zone, .. } = f.reminder {
        lines.push(day_marker(zone, IcsDuration { nominal_days: -i64::from(days), exact_secs: 0 }, &elapsed));
    }
    lines.push("END:VALARM".to_string());
    lines
}

// DTSTART is saved in UTC. Keep the original day count and zone on each
// converted VALARM, even on dates where the day happens to be 24 hours.
// Other clients can use the standard TRIGGER without knowing this property.
const DAY_ALARM: &str = "X-RUSTLE-DAY-ALARM:";

fn day_marker(zone: DisplayZone, offset: IcsDuration, elapsed: &str) -> String {
    let name = match zone {
        DisplayZone::Local => "LOCAL",
        DisplayZone::Zone(tz) => tz.name(),
    };
    let IcsDuration { nominal_days: days, exact_secs: seconds } = offset;
    if seconds == 0 {
        format!("{DAY_ALARM}{name} {days} {elapsed}")
    } else {
        format!("{DAY_ALARM}{name} {days} {elapsed} {seconds}")
    }
}

fn saved_day(value: &str, trigger: &str) -> Option<(DisplayZone, IcsDuration)> {
    let mut parts = value.split_ascii_whitespace();
    let zone = match parts.next()? {
        "LOCAL" => DisplayZone::Local,
        name => DisplayZone::Zone(name.parse().ok()?),
    };
    let days = parts.next()?.parse::<i64>().ok()?;
    // Another client can replace P1D with PT24H without removing the marker.
    let unchanged = parts.next()? == trigger.trim();
    let seconds = parts.next().map(str::parse::<i64>).transpose().ok()?.unwrap_or(0);
    (unchanged && days < 0 && seconds <= 0 && parts.next().is_none())
        .then_some((zone, IcsDuration { nominal_days: days, exact_secs: seconds }))
}

fn retime_alarm(block: &mut Vec<String>, fields: &EventFields, zone: Option<DisplayZone>, rustle: bool) {
    let saved = block.iter().find_map(|l| l.strip_prefix(DAY_ALARM)).map(str::to_owned);
    block.retain(|l| !l.starts_with(DAY_ALARM));
    let found = block.iter().enumerate().find_map(|(i, line)| crate::ics::relative_trigger(line).map(|t| (i, t)));
    let Some((index, (prefix, offset, from_end))) = found else { return };
    let value = &block[index][prefix.len()..];
    let day = match saved.as_deref() {
        Some(marker) => saved_day(marker, value),
        None if offset.nominal_days < 0 => zone.map(|z| (z, offset)),
        None => None,
    };
    if let Some((tz, offset)) = day {
        let days = offset.nominal_days;
        match fields.when {
            When::Timed { start, end } => {
                let base = if from_end { end } else { start };
                let Some(at) = tz
                    .shift_days(base, days)
                    .and_then(|at| at.checked_add_signed(Duration::try_seconds(offset.exact_secs)?))
                else {
                    return;
                };
                let seconds = (base - at).num_seconds();
                let elapsed = match u32::try_from(seconds / 60) {
                    Ok(minutes) if seconds % 60 == 0 => trigger(minutes),
                    _ => format!("-PT{seconds}S"),
                };
                block[index] = format!("{prefix}{elapsed}");
                block.insert(block.len() - 1, day_marker(tz, offset, &elapsed));
            }
            When::AllDay { .. } => {
                let exact = offset.exact_secs.unsigned_abs();
                block[index] = if exact == 0 {
                    format!("{prefix}-P{}D", days.unsigned_abs())
                } else {
                    format!("{prefix}-P{}DT{exact}S", days.unsigned_abs())
                };
            }
        }
        return;
    }
    // Only Rustle's older files encoded a local day as its elapsed minutes.
    // An imported PT23H or PT25H can look exactly like a day in the form.
    if rustle
        && !from_end
        && zone.is_none()
        && let ReminderChoice::MoveDay { previous, minutes } = fields.reminder
        && saved.is_none()
        && (offset.nominal_days != 0 || !previous.is_multiple_of(1440))
        && offset.as_chrono_duration() == Some(-Duration::minutes(i64::from(previous)))
    {
        block[index] = format!("{prefix}{}", trigger(minutes));
    }
}

/// A move must preserve extra reminders, alarm actions and server metadata.
fn keep_alarm(
    mut block: Vec<String>,
    fields: &EventFields,
    change_times: bool,
    zone: Option<DisplayZone>,
    rustle: bool,
) -> Vec<String> {
    let silent = block.iter().any(|l| {
        crate::ics::name_and_value(l).is_some_and(|(n, v)| {
            let a = v.trim();
            n == "ACTION" && (a.eq_ignore_ascii_case("EMAIL") || a.eq_ignore_ascii_case("NONE"))
        })
    });
    if silent {
        return block;
    }
    if !matches!(
        fields.reminder,
        ReminderChoice::Keep | ReminderChoice::KeepFloating(_) | ReminderChoice::MoveDay { .. }
    ) {
        return Vec::new();
    }
    if change_times {
        retime_alarm(&mut block, fields, zone, rustle);
    }
    block
}

/// A complete new calendar file with one event.
pub fn new_event_ics(uid: &str, fields: &EventFields, now: DateTime<Utc>) -> String {
    let clean_uid: String = uid.chars().filter(|c| !c.is_control()).collect();
    let mut out = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Rustle//Rustle//EN\r\nBEGIN:VEVENT\r\n");
    out.push_str(&fold(&format!("UID:{clean_uid}")));
    out.push_str(&format!("DTSTAMP:{}\r\n", now.format("%Y%m%dT%H%M%SZ")));
    for l in time_lines(&fields.when) {
        out.push_str(&fold(&l));
    }
    for l in text_lines(fields).into_iter().chain(alarm_lines(fields, false)) {
        out.push_str(&fold(&l));
    }
    out.push_str("END:VEVENT\r\nEND:VCALENDAR\r\n");
    out
}

/// Edit exactly one moved instance. Match the original RECURRENCE-ID, never
/// its displayed start, which can move to another day or even coincide with a sibling.
pub fn update_exception_ics(
    existing: &str,
    uid: &str,
    recurrence: &crate::EventTime,
    fields: &EventFields,
    now: DateTime<Utc>,
) -> Option<String> {
    let lines = crate::ics::unfold(existing);
    let mut components = Vec::new();
    let mut days = Vec::new();
    let mut events = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let Some((name, value)) = crate::ics::name_and_value(line) else { continue };
        if name == "BEGIN" {
            components.push((value.trim(), i));
        }
        if name != "END" {
            continue;
        }
        let (kind, begin) = components.pop()?;
        if !kind.eq_ignore_ascii_case(value.trim()) {
            return None;
        }
        // Only a standalone VEVENT or a direct child of VCALENDAR can be edited.
        let top_level = components.is_empty()
            || matches!(components.as_slice(), [(parent, _)] if parent.eq_ignore_ascii_case("VCALENDAR"));
        if !top_level || !kind.eq_ignore_ascii_case("VEVENT") {
            continue;
        }
        let block = lines[begin..=i].join("\r\n");
        let Some(event) = crate::parse(&block).into_iter().next() else { continue };
        if event.uid == uid {
            days.push((begin, i, block));
            events.push(event);
        }
    }
    // The zone descriptions are outside the blocks: name their zones as `parse` does, all
    // at once, because each time this reads the whole file.
    crate::zones::resolve(&lines, &mut events);
    let mut found = None;
    for ((begin, i, block), event) in days.into_iter().zip(events) {
        if event.recurrence_id.as_ref() == Some(recurrence) {
            if found.is_some() || event.recurrence_this_and_future || event.cancelled {
                return None;
            }
            found = Some((begin, i, update_event_ics(&block, fields, false, now)));
        }
    }
    let (begin, end, changed) = found?;
    let mut out = String::new();
    for line in &lines[..begin] {
        out.push_str(&fold(line));
    }
    out.push_str(&changed);
    for line in &lines[end + 1..] {
        out.push_str(&fold(line));
    }
    Some(out)
}

/// Change the main event (the one without RECURRENCE-ID) of an existing file.
/// With `change_times` false the start and end stay as they are (repeating
/// events, whose times Rustle doesn't edit). An explicit reminder change
/// replaces the reminders Rustle shows. A date move can instead adjust each
/// day trigger in place. Server mail alarms and unrelated properties stay.
pub fn update_event_ics(existing: &str, fields: &EventFields, change_times: bool, now: DateTime<Utc>) -> String {
    // Work on unfolded lines, write folded ones.
    let lines = crate::ics::unfold(existing);
    let name_of = |l: &str| {
        crate::ics::name_and_value(l)
            .map(|(n, _)| n)
            .unwrap_or_else(|| l.split([':', ';']).next().unwrap_or("").trim().to_ascii_uppercase())
    };
    let is_tag = |l: &str, tag: &str, val: &str| {
        crate::ics::name_and_value(l).is_some_and(|(n, v)| n == tag && v.trim().eq_ignore_ascii_case(val))
    };

    // Find the main VEVENT block.
    let mut start = None;
    let mut i = 0;
    while i < lines.len() {
        if is_tag(&lines[i], "BEGIN", "VEVENT") {
            let end = (i..lines.len()).find(|&j| is_tag(&lines[j], "END", "VEVENT")).unwrap_or(lines.len());
            let is_override = lines[i..end].iter().any(|l| name_of(l) == "RECURRENCE-ID");
            if !is_override {
                start = Some((i, end));
                break;
            }
            i = end;
        }
        i += 1;
    }
    // A file with only one changed time of a repeating meeting (an invitation to that one
    // time) has no main event: then that one event is the one to change.
    let start = start.or_else(|| {
        let begins: Vec<usize> = (0..lines.len()).filter(|&j| is_tag(&lines[j], "BEGIN", "VEVENT")).collect();
        let [only] = begins[..] else { return None };
        let end = (only..lines.len()).find(|&j| is_tag(&lines[j], "END", "VEVENT"))?;
        Some((only, end))
    });
    let Some((b, e)) = start else {
        return existing.to_string();
    };

    let mut replace: Vec<&str> = vec!["SUMMARY", "LOCATION", "DESCRIPTION", "DTSTAMP", "SEQUENCE", "LAST-MODIFIED"];
    if change_times {
        replace.extend(["DTSTART", "DTEND", "DURATION"]);
    }
    let sequence = lines[b..e]
        .iter()
        .find_map(|l| crate::ics::name_and_value(l).filter(|(n, _)| n == "SEQUENCE").map(|(_, v)| v))
        .and_then(|n| n.trim().parse::<u32>().ok())
        .unwrap_or(0);
    let start = crate::ics::start_time(&lines[b + 1..e]);
    let floating = !change_times && matches!(start, Some(crate::EventTime::Floating(_)));
    let zone = match start {
        Some(crate::EventTime::Floating(_)) => match fields.reminder {
            ReminderChoice::KeepFloating(zone) => Some(zone),
            _ => None,
        },
        Some(crate::EventTime::Zoned { tzid, .. }) if change_times && matches!(fields.when, When::Timed { .. }) => {
            crate::zones::zone_in_file(&lines, &tzid).map(DisplayZone::Zone)
        }
        _ => None,
    };
    let rustle = lines[..b].iter().any(|l| {
        crate::ics::name_and_value(l).is_some_and(|(n, v)| n == "PRODID" && v.trim() == "-//Rustle//Rustle//EN")
    });
    let edit_alarms = fields.reminder != ReminderChoice::Keep || change_times;
    let mut depth = 0usize;
    let mut kept: Vec<String> = Vec::new();
    // The lines of the alarm being read, until its end says if it stays.
    let mut alarm: Option<Vec<String>> = None;
    for l in &lines[b + 1..e] {
        let name = name_of(l);
        if name == "BEGIN" {
            depth = depth.saturating_add(1);
            if depth == 1 && edit_alarms && is_tag(l, "BEGIN", "VALARM") {
                alarm = Some(Vec::new());
            }
        } else if name == "END" {
            depth = depth.saturating_sub(1);
        } else if depth == 0 && replace.contains(&name.as_str()) {
            continue;
        }
        match &mut alarm {
            Some(block) => {
                block.push(l.clone());
                if depth == 0 {
                    let block = alarm.take().unwrap_or_default();
                    kept.extend(keep_alarm(block, fields, change_times, zone, rustle));
                }
            }
            None => kept.push(l.clone()),
        }
    }
    kept.extend(alarm.take().unwrap_or_default());
    let mut fresh: Vec<String> = Vec::new();
    fresh.push(format!("DTSTAMP:{}", now.format("%Y%m%dT%H%M%SZ")));
    fresh.push(format!("LAST-MODIFIED:{}", now.format("%Y%m%dT%H%M%SZ")));
    fresh.push(format!("SEQUENCE:{}", sequence.saturating_add(1)));
    if change_times {
        fresh.extend(time_lines(&fields.when));
    }
    fresh.extend(text_lines(fields));
    // New properties go before any nested block (like VALARM).
    let nested_at = kept.iter().position(|l| name_of(l) == "BEGIN").unwrap_or(kept.len());
    let body: Vec<String> = kept[..nested_at]
        .iter()
        .cloned()
        .chain(fresh)
        .chain(kept[nested_at..].iter().cloned())
        .chain(alarm_lines(fields, floating))
        .collect();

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
            reminder: ReminderChoice::Keep,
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
    fn moving_a_zoned_event_keeps_a_day_alarm_before_dtstart() {
        let old = "BEGIN:VEVENT\nUID:a\nBEGIN:VALARM\nACTION:DISPLAY\nTRIGGER:-P1D\nEND:VALARM\n\
                   DTSTART;TZID=Europe/Brussels:20261214T100000\nEND:VEVENT";
        let moved = update_event_ics(old, &fields("Moved"), true, now());
        assert!(moved.contains("X-RUSTLE-DAY-ALARM:Europe/Brussels -1 -P1D"), "{moved}");
    }

    #[test]
    fn replacing_an_alarm_before_a_floating_dtstart_keeps_nominal_days() {
        let old = "BEGIN:VEVENT\nUID:a\nBEGIN:VALARM\nACTION:DISPLAY\nTRIGGER:-PT15M\nEND:VALARM\n\
                   DTSTART:20260329T100000\nRRULE:FREQ=WEEKLY\nEND:VEVENT";
        let mut edit = fields("Weekly");
        edit.reminder =
            ReminderChoice::BeforeDays { days: 1, minutes: 1380, zone: DisplayZone::Zone(chrono_tz::Europe::Brussels) };
        let changed = update_event_ics(old, &edit, false, now());
        assert!(changed.contains("TRIGGER:-P1D\r\n"), "{changed}");
    }

    #[test]
    fn changing_an_exception_skips_an_earlier_undated_event() {
        let old = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:other\nSUMMARY:Untouched\nEND:VEVENT\n\
                   BEGIN:VEVENT\nUID:one\nRECURRENCE-ID:20261215T090000Z\nDTSTART:20261215T100000Z\n\
                   SUMMARY:Old\nEND:VEVENT\nEND:VCALENDAR";
        let id = EventTime::Utc(Utc.with_ymd_and_hms(2026, 12, 15, 9, 0, 0).unwrap());
        let changed = update_exception_ics(old, "one", &id, &fields("Edited"), now()).unwrap();
        assert!(changed.contains("UID:other\r\nSUMMARY:Untouched\r\nEND:VEVENT"));
        assert_eq!(parse(&changed)[0].summary, "Edited");
    }

    #[test]
    fn changing_an_exception_ignores_nested_event_blocks() {
        let event = "BEGIN:VEVENT\nUID:one\nRECURRENCE-ID:20261215T090000Z\nDTSTART:20261215T100000Z\n\
                     SUMMARY:Old\nEND:VEVENT";
        let old = format!("BEGIN:VCALENDAR\nBEGIN:X-DATA\n{event}\nEND:X-DATA\n{event}\nEND:VCALENDAR");
        let id = EventTime::Utc(Utc.with_ymd_and_hms(2026, 12, 15, 9, 0, 0).unwrap());
        let changed = update_exception_ics(&old, "one", &id, &fields("Edited"), now()).unwrap();
        assert!(changed.contains("SUMMARY:Old\r\nEND:VEVENT\r\nEND:X-DATA"));
        assert!(changed.contains("SUMMARY:Edited"));
    }

    #[test]
    fn changing_an_exception_recognizes_parameterized_event_boundaries() {
        let old = "BEGIN:VCALENDAR\nBEGIN;X=\"a:b\":VEVENT\nUID:one\nRECURRENCE-ID:20261215T090000Z\n\
                   DTSTART:20261215T100000Z\nSUMMARY:Old\nEND;X=\"a:b\":VEVENT\nEND:VCALENDAR";
        let id = EventTime::Utc(Utc.with_ymd_and_hms(2026, 12, 15, 9, 0, 0).unwrap());
        let changed = update_exception_ics(old, "one", &id, &fields("Edited"), now()).unwrap();
        assert_eq!(parse(&changed)[0].summary, "Edited");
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

    #[test]
    fn a_new_event_gets_the_chosen_reminder() {
        use crate::Alarm;
        use chrono::Duration;
        let with = |reminder| EventFields { reminder, ..fields("Dentist, 2nd floor") };
        let offset = crate::IcsDuration { nominal_days: -1, exact_secs: 0 };
        for (choice, want) in [
            (ReminderChoice::Before(15), Some(Alarm::FromStart(-Duration::minutes(15)))),
            (ReminderChoice::Before(0), Some(Alarm::FromStart(Duration::zero()))),
            (ReminderChoice::Before(1440), Some(Alarm::CalendarDays { offset, from_end: false })),
            (ReminderChoice::Before(90), Some(Alarm::FromStart(-Duration::minutes(90)))),
            (ReminderChoice::Off, None),
            (ReminderChoice::Keep, None),
        ] {
            let ics = new_event_ics("abc", &with(choice), now());
            let ev = &parse(&ics)[0];
            assert_eq!(ev.alarms, want.into_iter().collect::<Vec<_>>(), "{choice:?}");
            assert_eq!(ev.summary, "Dentist, 2nd floor");
        }
        let ics = new_event_ics("abc", &with(ReminderChoice::Before(1440)), now());
        assert!(ics.contains("TRIGGER:-P1D\r\n"), "whole days are written as days");
    }

    #[test]
    fn older_rustle_day_reminders_follow_the_local_clock_only_for_rustle_events() {
        use crate::{DisplayZone, expand};
        let zone = DisplayZone::Zone(chrono_tz::Europe::Brussels);
        for (month, day, prior_hour) in [(3, 29, 9), (10, 25, 11)] {
            let date = NaiveDate::from_ymd_opt(2026, month, day).unwrap();
            let from = date.and_hms_opt(0, 0, 0).unwrap();
            let start = zone.to_utc(date.and_hms_opt(10, 0, 0).unwrap()).unwrap();
            let mut event = fields("Dentist");
            event.when = When::Timed { start, end: start + chrono::Duration::hours(1) };
            event.reminder = ReminderChoice::Before(1440);
            let ics = new_event_ics("day", &event, now());
            let read = |s: &str| expand(&parse(s), from, from + chrono::Duration::days(1), &zone).remove(0);
            let prior = date.pred_opt().unwrap();
            let alarm = prior.and_hms_opt(10, 0, 0).unwrap();
            assert_eq!(read(&ics).reminders, [alarm]);
            assert_eq!(read(&ics).reminder_utc, [zone.to_utc(alarm)]);
            let external = ics.replace("-//Rustle//Rustle//EN", "-//Other//Calendar//EN");
            assert_eq!(read(&external).reminders, [prior.and_hms_opt(prior_hour, 0, 0).unwrap()]);
            assert_eq!(read(&ics.replace("-P1D", "-PT24H")).reminders, read(&external).reminders);
        }
    }

    #[test]
    fn moving_a_day_reminder_changes_only_its_start_trigger() {
        let old = "BEGIN:VCALENDAR\nPRODID:-//Rustle//Rustle//EN\nBEGIN:VEVENT\nUID:u\nDTSTART:20260329T080000Z\n\
                   BEGIN:VALARM\nACTION:DISPLAY\nDESCRIPTION:Custom\nTRIGGER;RELATED=START:-PT23H\nEND:VALARM\n\
                   BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER;RELATED=END:-PT23H\nEND:VALARM\n\
                   BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER:-P2D\nEND:VALARM\n\
                   BEGIN:VALARM\nACTION:EMAIL\nTRIGGER:-PT23H\nEND:VALARM\nEND:VEVENT\nEND:VCALENDAR\n";
        let mut moved = fields("Moved");
        moved.reminder = ReminderChoice::MoveDay { previous: 1380, minutes: 1440 };
        let new = update_event_ics(old, &moved, true, now());
        assert_eq!(new.matches("BEGIN:VALARM").count(), 4);
        assert!(new.contains("DESCRIPTION:Custom\r\nTRIGGER;RELATED=START:-P1D"));
        assert!(new.contains("TRIGGER;RELATED=END:-PT23H"));
        assert!(new.contains("TRIGGER:-P2D"));
        assert!(new.contains("ACTION:EMAIL\r\nTRIGGER:-PT23H"));
    }

    #[test]
    fn changing_the_reminder_replaces_the_ones_rustle_shows_and_keeps_the_rest() {
        use crate::Alarm;
        use chrono::Duration;
        let old = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:u1\r\nSUMMARY:Old\r\nDTSTART:20261215T090000Z\r\n\
BEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:First\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\n\
BEGIN:VALARM\r\nACTION:EMAIL\r\nSUMMARY:Mail me\r\nTRIGGER:-PT30M\r\nEND:VALARM\r\n\
BEGIN:VALARM\r\nACTION:AUDIO\r\nTRIGGER:-PT5M\r\nEND:VALARM\r\n\
ATTENDEE:mailto:anna@example.org\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:u1\r\nRECURRENCE-ID:20261222T090000Z\r\nSUMMARY:Moved one\r\nDTSTART:20261222T100000Z\r\n\
BEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:Its own\r\nTRIGGER:-PT45M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let with = |reminder| EventFields { reminder, ..fields("New") };

        let kept = update_event_ics(old, &with(ReminderChoice::Keep), true, now());
        assert_eq!(kept.matches("BEGIN:VALARM").count(), 4, "nothing touched");
        assert_eq!(parse(&kept)[0].alarms.len(), 2);

        let hour = update_event_ics(old, &with(ReminderChoice::Before(60)), true, now());
        let evs = parse(&hour);
        assert_eq!(evs[0].alarms, vec![Alarm::FromStart(-Duration::minutes(60))]);
        assert!(hour.contains("SUMMARY:Mail me"), "the mail alarm is not Rustle's to remove");
        assert!(!hour.contains("DESCRIPTION:First") && !hour.contains("ACTION:AUDIO"));
        assert!(hour.contains("ATTENDEE:mailto:anna@example.org"), "a line after the alarms is kept");
        assert_eq!(evs[1].alarms, vec![Alarm::FromStart(-Duration::minutes(45))], "the changed instance keeps its own");
        assert_eq!(hour.matches("BEGIN:VALARM").count(), hour.matches("END:VALARM").count());
        assert_eq!(hour.matches("BEGIN:VEVENT").count(), 2);

        let off = update_event_ics(old, &with(ReminderChoice::Off), true, now());
        assert!(parse(&off)[0].alarms.is_empty());
        assert!(off.contains("SUMMARY:Mail me"));
        assert_eq!(parse(&off)[1].alarms.len(), 1);

        // Saving the same choice twice does not pile up alarms.
        let again = update_event_ics(&hour, &with(ReminderChoice::Before(60)), true, now());
        assert_eq!(parse(&again)[0].alarms, vec![Alarm::FromStart(-Duration::minutes(60))]);
        assert_eq!(again.matches("BEGIN:VALARM").count(), 3);
    }

    #[test]
    fn uid_control_characters_are_stripped() {
        let ics = new_event_ics("abc\r\nATTENDEE:mailto:evil@example.org", &fields("Safe"), now());
        assert!(!ics.contains("\nATTENDEE:") && !ics.contains("\rATTENDEE:"));
        let ev = &parse(&ics)[0];
        assert!(ev.attendees.is_empty());
        assert_eq!(ev.uid, "abcATTENDEE:mailto:evil@example.org");
    }

    #[test]
    fn bare_cr_and_max_sequence_do_not_inject_or_overflow() {
        let mut f = fields("Hi\rATTENDEE:mailto:evil@example.org");
        f.description = "a\rb".into();
        let ics = new_event_ics("u1", &f, now());
        assert!(!ics.contains("\rATTENDEE:"), "{ics}");
        let old = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:u1\r\nSEQUENCE:4294967295\r\n\
            DTSTART:20261215T090000Z\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let updated = update_event_ics(old, &fields("Safe"), true, now());
        assert!(updated.contains("SEQUENCE:4294967295"));
    }

    /// Audit: an invitation to one time of a repeating meeting has only that one event (with
    /// RECURRENCE-ID). Changing it returned the file unchanged, so the edit was lost.
    #[test]
    fn changing_a_lone_changed_time_of_a_repeating_meeting_is_kept() {
        let existing = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:one\r\n\
RECURRENCE-ID:20261215T090000Z\r\nDTSTART:20261215T090000Z\r\nDTEND:20261215T100000Z\r\n\
SUMMARY:Old\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let ics = update_event_ics(existing, &fields("New"), false, now());
        let ev = &parse(&ics)[0];
        assert_eq!(ev.summary, "New");
        assert!(ev.recurrence_id.is_some(), "still that one time");
    }
}
