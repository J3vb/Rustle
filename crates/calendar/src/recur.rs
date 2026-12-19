//! Turn events (repeating or not) into the concrete times they happen.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, NaiveDateTime, NaiveTime, TimeZone, Utc};
use rrule::{RRule, Tz as RTz, Unvalidated};
use tracing::debug;

use crate::ics::{Alarm, EventTime, VEvent};

/// The time zone the calendar is shown in.
#[derive(Debug, Clone, Copy)]
pub enum DisplayZone {
    /// The computer's own zone.
    Local,
    Zone(chrono_tz::Tz),
}

impl DisplayZone {
    /// A wall-clock time in this zone as UTC. `None` for a time that doesn't
    /// exist (skipped by a daylight-saving jump); a doubled hour takes the first.
    pub fn to_utc(&self, t: NaiveDateTime) -> Option<DateTime<Utc>> {
        match self {
            DisplayZone::Local => chrono::Local.from_local_datetime(&t).earliest().map(|d| d.with_timezone(&Utc)),
            DisplayZone::Zone(z) => z.from_local_datetime(&t).earliest().map(|d| d.with_timezone(&Utc)),
        }
    }

    fn show(&self, t: DateTime<Utc>) -> NaiveDateTime {
        match self {
            DisplayZone::Local => t.with_timezone(&chrono::Local).naive_local(),
            DisplayZone::Zone(z) => t.with_timezone(z).naive_local(),
        }
    }
}

/// One time an event happens, in the display zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occurrence {
    pub uid: String,
    pub summary: String,
    pub location: String,
    pub description: String,
    pub start: NaiveDateTime,
    pub end: NaiveDateTime,
    pub all_day: bool,
    /// When to remind of this occurrence, in the display zone, earliest first.
    pub reminders: Vec<NaiveDateTime>,
}

/// Most times one repeating event is listed in one range. Stops runaway rules.
const MAX_PER_EVENT: u16 = 1000;

/// Times are worked out in the event's own zone. Dates, floating times and
/// zones we don't know are kept as plain clock times.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Frame {
    Real(chrono_tz::Tz),
    Clock,
}

pub(crate) fn known_zone(tzid: &str) -> Option<chrono_tz::Tz> {
    if let Ok(z) = tzid.parse::<chrono_tz::Tz>() {
        return Some(z);
    }
    // Some programs write `/mozilla.org/20050126_1/Europe/Brussels`.
    let parts: Vec<&str> = tzid.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() >= 2
        && let Ok(z) = format!("{}/{}", parts[parts.len() - 2], parts[parts.len() - 1]).parse()
    {
        return Some(z);
    }
    // Outlook writes Windows zone names (CLDR windowsZones mapping).
    let iana = match tzid {
        "Romance Standard Time" => "Europe/Brussels",
        "W. Europe Standard Time" => "Europe/Berlin",
        "Central Europe Standard Time" => "Europe/Budapest",
        "Central European Standard Time" => "Europe/Warsaw",
        "GMT Standard Time" => "Europe/London",
        "Greenwich Standard Time" => "Atlantic/Reykjavik",
        "E. Europe Standard Time" => "Europe/Chisinau",
        "FLE Standard Time" => "Europe/Kiev",
        "GTB Standard Time" => "Europe/Bucharest",
        "Russian Standard Time" => "Europe/Moscow",
        "Turkey Standard Time" => "Europe/Istanbul",
        "Israel Standard Time" => "Asia/Jerusalem",
        "Egypt Standard Time" => "Africa/Cairo",
        "South Africa Standard Time" => "Africa/Johannesburg",
        "W. Central Africa Standard Time" => "Africa/Lagos",
        "E. Africa Standard Time" => "Africa/Nairobi",
        "Arab Standard Time" => "Asia/Riyadh",
        "Arabian Standard Time" => "Asia/Dubai",
        "Iran Standard Time" => "Asia/Tehran",
        "Pakistan Standard Time" => "Asia/Karachi",
        "West Asia Standard Time" => "Asia/Tashkent",
        "India Standard Time" => "Asia/Kolkata",
        "Sri Lanka Standard Time" => "Asia/Colombo",
        "Nepal Standard Time" => "Asia/Kathmandu",
        "Central Asia Standard Time" => "Asia/Almaty",
        "Bangladesh Standard Time" => "Asia/Dhaka",
        "SE Asia Standard Time" => "Asia/Bangkok",
        "China Standard Time" => "Asia/Shanghai",
        "Singapore Standard Time" => "Asia/Singapore",
        "Taipei Standard Time" => "Asia/Taipei",
        "W. Australia Standard Time" => "Australia/Perth",
        "Tokyo Standard Time" => "Asia/Tokyo",
        "Korea Standard Time" => "Asia/Seoul",
        "Cen. Australia Standard Time" => "Australia/Adelaide",
        "AUS Central Standard Time" => "Australia/Darwin",
        "E. Australia Standard Time" => "Australia/Brisbane",
        "AUS Eastern Standard Time" => "Australia/Sydney",
        "Tasmania Standard Time" => "Australia/Hobart",
        "New Zealand Standard Time" => "Pacific/Auckland",
        "Fiji Standard Time" => "Pacific/Fiji",
        "Azores Standard Time" => "Atlantic/Azores",
        "Cape Verde Standard Time" => "Atlantic/Cape_Verde",
        "Newfoundland Standard Time" => "America/St_Johns",
        "Atlantic Standard Time" => "America/Halifax",
        "Eastern Standard Time" | "US Eastern Standard Time" => "America/New_York",
        "Central Standard Time" => "America/Chicago",
        "Central Standard Time (Mexico)" => "America/Mexico_City",
        "Mountain Standard Time" => "America/Denver",
        "US Mountain Standard Time" => "America/Phoenix",
        "Mountain Standard Time (Mexico)" => "America/Mazatlan",
        "Pacific Standard Time" => "America/Los_Angeles",
        "Pacific Standard Time (Mexico)" => "America/Tijuana",
        "Alaskan Standard Time" => "America/Anchorage",
        "Hawaiian Standard Time" => "Pacific/Honolulu",
        "SA Pacific Standard Time" => "America/Bogota",
        "SA Western Standard Time" => "America/La_Paz",
        "Pacific SA Standard Time" => "America/Santiago",
        "E. South America Standard Time" => "America/Sao_Paulo",
        "Argentina Standard Time" => "America/Buenos_Aires",
        "SA Eastern Standard Time" => "America/Cayenne",
        "UTC" | "Coordinated Universal Time" => "UTC",
        _ => return None,
    };
    iana.parse().ok()
}

fn frame_of(t: &EventTime) -> Frame {
    match t {
        EventTime::Utc(_) => Frame::Real(chrono_tz::UTC),
        EventTime::Zoned { tzid, .. } => known_zone(tzid).map(Frame::Real).unwrap_or(Frame::Clock),
        EventTime::Date(_) | EventTime::Floating(_) => Frame::Clock,
    }
}

/// An event time as a point in the given frame. Clock frames use UTC as a stand-in.
fn in_frame(t: &EventTime, frame: Frame) -> DateTime<RTz> {
    let (zone, naive_in_zone) = match frame {
        Frame::Clock => (chrono_tz::UTC, t.naive()),
        Frame::Real(z) => {
            let local = match t {
                EventTime::Utc(u) => u.with_timezone(&z).naive_local(),
                EventTime::Zoned { local, tzid } => match known_zone(tzid) {
                    Some(own) if own != z => own
                        .from_local_datetime(local)
                        .earliest()
                        .map(|d| d.with_timezone(&z).naive_local())
                        .unwrap_or(*local),
                    _ => *local,
                },
                other => other.naive(),
            };
            (z, local)
        }
    };
    let rz = RTz::Tz(zone);
    rz.from_local_datetime(&naive_in_zone)
        .earliest()
        .or_else(|| {
            naive_in_zone.checked_add_signed(Duration::hours(1)).and_then(|t| rz.from_local_datetime(&t).earliest())
        })
        .unwrap_or_else(|| rz.from_utc_datetime(&naive_in_zone))
}

fn to_display(t: DateTime<RTz>, frame: Frame, zone: &DisplayZone) -> NaiveDateTime {
    match frame {
        Frame::Clock => t.naive_local(),
        Frame::Real(_) => zone.show(t.with_timezone(&Utc)),
    }
}

/// A display-zone time in the event's frame (to limit how far rules run).
fn window_in_frame(t: NaiveDateTime, frame: Frame) -> DateTime<RTz> {
    // A day of slack on both sides covers every zone offset.
    let rz = match frame {
        Frame::Clock => RTz::Tz(chrono_tz::UTC),
        Frame::Real(z) => RTz::Tz(z),
    };
    rz.from_utc_datetime(&t)
}

/// Every occurrence that overlaps `[from, to)` in the display zone, sorted by start.
pub fn expand(events: &[VEvent], from: NaiveDateTime, to: NaiveDateTime, zone: &DisplayZone) -> Vec<Occurrence> {
    let master_info: HashMap<&str, (Frame, bool)> = events
        .iter()
        .filter(|ev| ev.recurrence_id.is_none())
        .filter_map(|ev| ev.start.as_ref().map(|s| (ev.uid.as_str(), (frame_of(s), s.is_date()))))
        .collect();
    // Changed instances of repeating events, by UTC instant (for zoned/UTC series)
    // or local wall-clock time (for floating/all-day series), plus THISANDFUTURE cutoffs.
    let mut overridden_utc: HashMap<&str, HashSet<DateTime<Utc>>> = HashMap::new();
    let mut overridden_clock: HashMap<&str, HashSet<NaiveDateTime>> = HashMap::new();
    let mut cutoff_utc: HashMap<&str, DateTime<Utc>> = HashMap::new();
    let mut cutoff_clock: HashMap<&str, NaiveDateTime> = HashMap::new();
    for ev in events {
        if let Some(rid) = &ev.recurrence_id {
            let uid = ev.uid.as_str();
            let master = master_info.get(uid).copied();
            match master {
                Some((Frame::Clock, master_all_day)) => {
                    let clock = if master_all_day { rid.naive().date().and_time(NaiveTime::MIN) } else { rid.naive() };
                    overridden_clock.entry(uid).or_default().insert(clock);
                    if ev.recurrence_this_and_future {
                        cutoff_clock.entry(uid).and_modify(|c| *c = (*c).min(clock)).or_insert(clock);
                    }
                }
                Some((f @ Frame::Real(_), _)) => {
                    let instant = in_frame(rid, f).with_timezone(&Utc);
                    overridden_utc.entry(uid).or_default().insert(instant);
                    if ev.recurrence_this_and_future {
                        cutoff_utc.entry(uid).and_modify(|c| *c = (*c).min(instant)).or_insert(instant);
                    }
                }
                None => match (frame_of(rid), ev.start.as_ref().map(frame_of)) {
                    (f @ Frame::Real(_), _) | (Frame::Clock, Some(f @ Frame::Real(_))) => {
                        let instant = in_frame(rid, f).with_timezone(&Utc);
                        overridden_utc.entry(uid).or_default().insert(instant);
                    }
                    _ => {
                        overridden_clock.entry(uid).or_default().insert(rid.naive());
                    }
                },
            }
        }
    }

    let mut out = Vec::new();
    for ev in events {
        if ev.cancelled {
            continue;
        }
        let (Some(start), Some(end)) = (ev.start.clone(), ev.end_or_default()) else { continue };
        let frame = frame_of(&start);
        let start_f = in_frame(&start, frame);
        let length = in_frame(&end, frame).signed_duration_since(start_f).max(Duration::zero());
        let all_day = start.is_date();

        let starts: Vec<DateTime<RTz>> = match (&ev.rrule, &ev.recurrence_id) {
            (Some(rule), None) => repeat(ev, rule, start_f, length, frame, from, to).unwrap_or_else(|e| {
                debug!(uid = %ev.uid, error = %e, "repeat rule not understood; showing the first time only");
                vec![start_f]
            }),
            _ => {
                let exdates: HashSet<DateTime<RTz>> = ev.exdates.iter().map(|d| in_frame(d, frame)).collect();
                let mut v = Vec::with_capacity(1 + ev.rdates.len());
                if !exdates.contains(&start_f) {
                    v.push(start_f);
                }
                for d in &ev.rdates {
                    let dt = in_frame(d, frame);
                    if !exdates.contains(&dt) && !v.contains(&dt) {
                        v.push(dt);
                    }
                }
                v
            }
        };
        let skip_utc = if ev.recurrence_id.is_none() { overridden_utc.get(ev.uid.as_str()) } else { None };
        let skip_clock = if ev.recurrence_id.is_none() { overridden_clock.get(ev.uid.as_str()) } else { None };
        let cut_utc = if ev.recurrence_id.is_none() { cutoff_utc.get(ev.uid.as_str()).copied() } else { None };
        let cut_clock = if ev.recurrence_id.is_none() { cutoff_clock.get(ev.uid.as_str()).copied() } else { None };
        for s in starts {
            let overridden = match frame {
                Frame::Real(_) => {
                    let u = s.with_timezone(&Utc);
                    skip_utc.is_some_and(|set| set.contains(&u)) || cut_utc.is_some_and(|cut| u >= cut)
                }
                Frame::Clock => {
                    let l = s.naive_local();
                    skip_clock.is_some_and(|set| set.contains(&l)) || cut_clock.is_some_and(|cut| l >= cut)
                }
            };
            if overridden {
                continue;
            }
            let shown_start = to_display(s, frame, zone);
            let Some(end_f) = s.checked_add_signed(length) else { continue };
            let shown_end = to_display(end_f, frame, zone);
            let overlaps = if shown_end > shown_start {
                shown_start < to && shown_end > from
            } else {
                shown_start >= from && shown_start < to
            };
            if overlaps {
                let mut reminders: Vec<NaiveDateTime> = ev
                    .alarms
                    .iter()
                    .filter_map(|a| match a {
                        Alarm::FromStart(d) => s.checked_add_signed(*d).map(|t| to_display(t, frame, zone)),
                        Alarm::FromEnd(d) => end_f.checked_add_signed(*d).map(|t| to_display(t, frame, zone)),
                        // One fixed moment cannot belong to every time a repeating event happens.
                        Alarm::At(t) if ev.rrule.is_none() && ev.rdates.is_empty() => Some(zone.show(*t)),
                        Alarm::At(_) => None,
                    })
                    .collect();
                reminders.sort();
                reminders.dedup();
                out.push(Occurrence {
                    uid: ev.uid.clone(),
                    summary: ev.summary.clone(),
                    location: ev.location.clone(),
                    description: ev.description.clone(),
                    start: shown_start,
                    end: shown_end,
                    all_day,
                    reminders,
                });
            }
        }
    }
    out.sort_by(|a, b| (!a.all_day, a.start, &a.summary).cmp(&(!b.all_day, b.start, &b.summary)));
    out
}

const MAX_INTERVAL: u32 = 10_000;
/// Hard cap on total recurrence steps evaluated (including pre-window occurrences), so an
/// ancient DTSTART or sub-daily rule can never freeze the UI thread.
const MAX_STEPS: usize = 100_000;

fn repeat(
    ev: &VEvent,
    rule: &str,
    start: DateTime<RTz>,
    length: Duration,
    frame: Frame,
    from: NaiveDateTime,
    to: NaiveDateTime,
) -> Result<Vec<DateTime<RTz>>, String> {
    // UNTIL is applied here, so its zone can never clash with DTSTART's.
    let mut until = None;
    let mut kept = Vec::new();
    for part in rule.split(';').filter(|p| !p.is_empty()) {
        match part.split_once('=') {
            Some((k, v)) if k.eq_ignore_ascii_case("UNTIL") => {
                until = Some(parse_until(v, frame).ok_or_else(|| "invalid UNTIL".to_string())?);
            }
            Some((k, v)) if k.eq_ignore_ascii_case("INTERVAL") => {
                let n: u32 = v.trim().parse().map_err(|_| "invalid INTERVAL".to_string())?;
                if n == 0 || n > MAX_INTERVAL {
                    return Err("INTERVAL out of range".to_string());
                }
                kept.push(part);
            }
            _ => kept.push(part),
        }
    }
    let parsed: RRule<Unvalidated> = kept.join(";").parse().map_err(|e: rrule::RRuleError| e.to_string())?;
    let exdates: HashSet<DateTime<RTz>> = ev.exdates.iter().map(|d| in_frame(d, frame)).collect();
    let mut set = parsed.build(start).map_err(|e| e.to_string())?;
    for d in &exdates {
        set = set.exdate(*d);
    }
    let after_naive = from.checked_sub_signed(Duration::days(1)).unwrap_or(from);
    let after = window_in_frame(after_naive, frame);
    let after = after.checked_sub_signed(length).unwrap_or(after);
    let before_naive = to.checked_add_signed(Duration::days(1)).unwrap_or(to);
    let before = window_in_frame(before_naive, frame);
    let rule_before = until.map_or(before, |u| u.min(before));

    let mut dates = Vec::new();
    if rule_before >= start {
        for dt in set.into_iter().take(MAX_STEPS) {
            if dt > rule_before {
                break;
            }
            if dt >= after {
                dates.push(dt);
                if dates.len() >= usize::from(MAX_PER_EVENT) {
                    break;
                }
            }
        }
    }
    // RFC 5545 §3.8.5.2: UNTIL bounds RRULE only, never explicit RDATE entries.
    for d in &ev.rdates {
        if dates.len() >= usize::from(MAX_PER_EVENT) {
            break;
        }
        let dt = in_frame(d, frame);
        if dt >= after && dt <= before && !exdates.contains(&dt) && !dates.contains(&dt) {
            dates.push(dt);
        }
    }
    dates.sort();
    Ok(dates)
}

fn parse_until(value: &str, frame: Frame) -> Option<DateTime<RTz>> {
    let value = value.trim();
    let rz = match frame {
        Frame::Clock => RTz::Tz(chrono_tz::UTC),
        Frame::Real(z) => RTz::Tz(z),
    };
    let resolve_local = |t: NaiveDateTime| {
        rz.from_local_datetime(&t)
            .earliest()
            .or_else(|| t.checked_add_signed(Duration::hours(1)).and_then(|t| rz.from_local_datetime(&t).earliest()))
    };
    if value.len() == 8 {
        let d = chrono::NaiveDate::parse_from_str(value, "%Y%m%d").ok()?;
        return resolve_local(d.and_time(NaiveTime::from_hms_opt(23, 59, 59)?));
    }
    if let Some(utc) = value.strip_suffix(['Z', 'z']) {
        let t = NaiveDateTime::parse_from_str(utc, "%Y%m%dT%H%M%S").ok()?;
        return Some(match frame {
            Frame::Clock => rz.from_utc_datetime(&t),
            Frame::Real(_) => Utc.from_utc_datetime(&t).with_timezone(&rz),
        });
    }
    let t = NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%S").ok()?;
    resolve_local(t)
}

#[cfg(test)]
mod tests {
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
        let days: Vec<u32> =
            expand(&evs, from, to, &BRUSSELS).iter().map(|o| chrono::Datelike::day(&o.start)).collect();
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
        let evs = cal(
            "BEGIN:VEVENT\nUID:t\nSUMMARY:Trip\nDTSTART;VALUE=DATE:20261230\nDTEND;VALUE=DATE:20270102\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:m\nSUMMARY:Morning\nDTSTART:20261231T070000Z\nDTEND:20261231T080000Z\nEND:VEVENT",
        );
        let got = expand(&evs, at(2026, 12, 31, 0, 0), at(2027, 1, 1, 0, 0), &BRUSSELS);
        assert_eq!(got.iter().map(|o| o.summary.as_str()).collect::<Vec<_>>(), vec!["Trip", "Morning"]);
        assert!(got[0].all_day);
        assert!(
            expand(&evs, at(2027, 1, 2, 0, 0), at(2027, 1, 3, 0, 0), &BRUSSELS).is_empty(),
            "end date is not included"
        );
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
    fn until_and_long_running_rules() {
        let evs = cal(
            "BEGIN:VEVENT\nUID:d\nDTSTART;TZID=Europe/Brussels:20200101T080000\nDTEND;TZID=Europe/Brussels:20200101T081500\nRRULE:FREQ=DAILY;UNTIL=20261203T225959Z\nEND:VEVENT",
        );
        let (from, to) = month(2026, 12);
        assert_eq!(expand(&evs, from, to, &BRUSSELS).len(), 3, "daily since 2020, ends on the 3rd");
        let evs =
            cal("BEGIN:VEVENT\nUID:y\nSUMMARY:Birthday\nDTSTART;VALUE=DATE:19900315\nRRULE:FREQ=YEARLY\nEND:VEVENT");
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
        assert_eq!(got.len(), 1, "huge INTERVAL falls back safely to the first instance");
        let far = expand(&evs, at(9999, 12, 1, 0, 0), at(9999, 12, 31, 23, 59), &BRUSSELS);
        assert_eq!(far.len(), 1);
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

        let bad_until =
            cal("BEGIN:VEVENT\nUID:e2\nDTSTART:20261201T100000Z\nRRULE:FREQ=DAILY;UNTIL=notadate\nEND:VEVENT");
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

        // RANGE=THISANDFUTURE suppresses the target date and all later master instances.
        let future = cal(
            "BEGIN:VEVENT\nUID:fut\nSUMMARY:Old\nDTSTART:20261201T090000Z\nRRULE:FREQ=DAILY;COUNT=4\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:fut\nRECURRENCE-ID;RANGE=THISANDFUTURE:20261203T090000Z\nSUMMARY:New\nDTSTART:20261203T110000Z\nEND:VEVENT",
        );
        let got: Vec<(String, NaiveDateTime)> = expand(&future, month(2026, 12).0, month(2026, 12).1, &BRUSSELS)
            .into_iter()
            .map(|o| (o.summary, o.start))
            .collect();
        assert_eq!(
            got,
            vec![
                ("Old".into(), at(2026, 12, 1, 10, 0)),
                ("Old".into(), at(2026, 12, 2, 10, 0)),
                ("New".into(), at(2026, 12, 3, 12, 0)),
            ]
        );

        // Sub-day DURATION across Europe/Brussels DST fall-back (2026-10-25 02:30 CEST + PT1H = 02:30 CET, 1 real hour).
        let dst = cal(
            "BEGIN:VEVENT\nUID:dst\nSUMMARY:FallBack\nDTSTART;TZID=Europe/Brussels:20261025T023000\nDURATION:PT2H\nEND:VEVENT",
        );
        let got = expand(&dst, at(2026, 10, 25, 0, 0), at(2026, 10, 25, 23, 59), &BRUSSELS);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].start, at(2026, 10, 25, 2, 30));
        assert_eq!(got[0].end, at(2026, 10, 25, 3, 30));
    }
}
