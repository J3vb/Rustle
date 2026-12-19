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

    fn to_utc_latest(self, t: NaiveDateTime) -> Option<DateTime<Utc>> {
        match self {
            DisplayZone::Local => chrono::Local.from_local_datetime(&t).latest().map(|d| d.with_timezone(&Utc)),
            DisplayZone::Zone(z) => z.from_local_datetime(&t).latest().map(|d| d.with_timezone(&Utc)),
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

fn resolve_local_in_zone(local: NaiveDateTime, zone: chrono_tz::Tz) -> DateTime<RTz> {
    let rz = RTz::Tz(zone);
    rz.from_local_datetime(&local)
        .earliest()
        .or_else(|| local.checked_add_signed(Duration::hours(1)).and_then(|t| rz.from_local_datetime(&t).earliest()))
        .unwrap_or_else(|| rz.from_utc_datetime(&local))
}

/// An event time as a point in the given frame. Clock frames use UTC as a stand-in.
/// Preserves exact UTC instants (including the second pass of a repeated DST hour).
fn in_frame(t: &EventTime, frame: Frame) -> DateTime<RTz> {
    match frame {
        Frame::Clock => resolve_local_in_zone(t.naive(), chrono_tz::UTC),
        Frame::Real(z) => match t {
            EventTime::Utc(u) => u.with_timezone(&RTz::Tz(z)),
            EventTime::Zoned { local, tzid } => match known_zone(tzid) {
                Some(own) if own != z => {
                    let resolved = own.from_local_datetime(local).earliest().or_else(|| {
                        local
                            .checked_add_signed(Duration::hours(1))
                            .and_then(|t| own.from_local_datetime(&t).earliest())
                    });
                    match resolved {
                        Some(d) => d.with_timezone(&RTz::Tz(z)),
                        None => resolve_local_in_zone(*local, z),
                    }
                }
                _ => resolve_local_in_zone(*local, z),
            },
            other => resolve_local_in_zone(other.naive(), z),
        },
    }
}

fn event_length(ev: &VEvent, start: &EventTime, start_f: DateTime<RTz>, end: &EventTime, frame: Frame) -> Duration {
    if let Some(d) = ev.duration
        && !start.is_date()
        && d.nominal_days == 0
    {
        return Duration::seconds(d.exact_secs).max(Duration::zero());
    }
    in_frame(end, frame).signed_duration_since(start_f).max(Duration::zero())
}

/// End time for one concrete occurrence `s`, applying nominal days in wall-clock time before
/// exact seconds in UTC per RFC 5545 §3.3.6 so repeating events spanning DST stay exact.
fn end_for_occurrence(ev: &VEvent, s: DateTime<RTz>, fallback_len: Duration, frame: Frame) -> Option<DateTime<RTz>> {
    if let Some(d) = ev.duration
        && d.nominal_days != 0
        && let Frame::Real(z) = frame
    {
        let after_days = s.naive_local().checked_add_signed(Duration::days(d.nominal_days))?;
        let base = resolve_local_in_zone(after_days, z);
        let end = base.checked_add_signed(Duration::seconds(d.exact_secs))?;
        return Some(end.max(s));
    }
    s.checked_add_signed(fallback_len)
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

/// A `RECURRENCE-ID;RANGE=THISANDFUTURE` rule affecting all master instances after `cutoff`.
struct FutureRule<'a> {
    ev: &'a VEvent,
    /// Wall-clock shift (`override_start.naive_local() - rid.naive_local()`) in the master frame.
    local_shift: Duration,
    /// Instant shift (`override_start - rid`), used when local wall-clock stayed the same (e.g. DST fold shift).
    utc_shift: Duration,
    /// Override duration for shifted instances, if the override has a start/end.
    length: Option<Duration>,
    all_day: Option<bool>,
}

impl FutureRule<'_> {
    fn from_override<'a>(ev: &'a VEvent, rid_f: DateTime<RTz>, master_frame: Frame) -> FutureRule<'a> {
        let Some(start) = ev.start.as_ref() else {
            return FutureRule {
                ev,
                local_shift: Duration::zero(),
                utc_shift: Duration::zero(),
                length: None,
                all_day: None,
            };
        };
        let start_f = in_frame(start, master_frame);
        let local_shift = start_f.naive_local().signed_duration_since(rid_f.naive_local());
        let utc_shift = start_f.signed_duration_since(rid_f);
        let length = ev.end_or_default().map(|end| {
            let own_frame = frame_of(start);
            let own_start = in_frame(start, own_frame);
            event_length(ev, start, own_start, &end, own_frame)
        });
        FutureRule { ev, local_shift, utc_shift, length, all_day: Some(start.is_date()) }
    }

    fn shift_start(&self, s: DateTime<RTz>, frame: Frame) -> Option<DateTime<RTz>> {
        if self.local_shift == Duration::zero() {
            return s.checked_add_signed(self.utc_shift);
        }
        let shifted_local = s.naive_local().checked_add_signed(self.local_shift)?;
        Some(match frame {
            Frame::Clock => resolve_local_in_zone(shifted_local, chrono_tz::UTC),
            Frame::Real(z) => resolve_local_in_zone(shifted_local, z),
        })
    }

    fn shift_bounds(&self) -> (Duration, Duration) {
        (self.local_shift.min(self.utc_shift), self.local_shift.max(self.utc_shift))
    }
}

fn make_repeat_window(
    from: NaiveDateTime,
    to: NaiveDateTime,
    min_shift: Duration,
    max_shift: Duration,
    len: Duration,
    frame: Frame,
) -> Option<(DateTime<RTz>, DateTime<RTz>)> {
    let min_dt = chrono::NaiveDate::from_ymd_opt(1, 1, 1)?.and_time(NaiveTime::MIN);
    let max_dt = chrono::NaiveDate::from_ymd_opt(9999, 12, 31)?.and_hms_opt(23, 59, 59)?;
    let base_after = from.checked_sub_signed(Duration::days(1)).unwrap_or(min_dt);
    let after_naive = match base_after.checked_sub_signed(max_shift) {
        Some(t) => t.clamp(min_dt, max_dt),
        None if max_shift > Duration::zero() => min_dt,
        None => return None,
    };
    let after = window_in_frame(after_naive, frame);
    let after = after.checked_sub_signed(len).unwrap_or(after);
    let base_before = to.checked_add_signed(Duration::days(1)).unwrap_or(max_dt);
    let before_naive = match base_before.checked_sub_signed(min_shift) {
        Some(t) => t.clamp(min_dt, max_dt),
        None if min_shift < Duration::zero() => max_dt,
        None => return None,
    };
    let before = window_in_frame(before_naive, frame);
    (after <= before).then_some((after, before))
}

struct Overrides<'a> {
    utc: HashMap<&'a str, HashSet<DateTime<Utc>>>,
    clock: HashMap<&'a str, HashSet<NaiveDateTime>>,
    future_utc: HashMap<&'a str, Vec<(DateTime<Utc>, FutureRule<'a>)>>,
    future_clock: HashMap<&'a str, Vec<(NaiveDateTime, FutureRule<'a>)>>,
}

impl<'a> Overrides<'a> {
    fn collect(events: &'a [VEvent]) -> Self {
        let master_info: HashMap<&str, (Frame, bool)> = events
            .iter()
            .filter(|ev| ev.recurrence_id.is_none())
            .filter_map(|ev| ev.start.as_ref().map(|s| (ev.uid.as_str(), (frame_of(s), s.is_date()))))
            .collect();
        let mut out = Self {
            utc: HashMap::new(),
            clock: HashMap::new(),
            future_utc: HashMap::new(),
            future_clock: HashMap::new(),
        };
        for ev in events {
            let Some(rid) = &ev.recurrence_id else { continue };
            let uid = ev.uid.as_str();
            match master_info.get(uid).copied() {
                Some((Frame::Clock, master_all_day)) => {
                    let clock = if master_all_day { rid.naive().date().and_time(NaiveTime::MIN) } else { rid.naive() };
                    out.clock.entry(uid).or_default().insert(clock);
                    if ev.recurrence_this_and_future {
                        let rid_f = resolve_local_in_zone(clock, chrono_tz::UTC);
                        out.future_clock
                            .entry(uid)
                            .or_default()
                            .push((clock, FutureRule::from_override(ev, rid_f, Frame::Clock)));
                    }
                }
                Some((f @ Frame::Real(_), _)) => {
                    let rid_f = in_frame(rid, f);
                    let instant = rid_f.with_timezone(&Utc);
                    out.utc.entry(uid).or_default().insert(instant);
                    if ev.recurrence_this_and_future {
                        out.future_utc.entry(uid).or_default().push((instant, FutureRule::from_override(ev, rid_f, f)));
                    }
                }
                None => match (frame_of(rid), ev.start.as_ref().map(frame_of)) {
                    (f @ Frame::Real(_), _) | (Frame::Clock, Some(f @ Frame::Real(_))) => {
                        out.utc.entry(uid).or_default().insert(in_frame(rid, f).with_timezone(&Utc));
                    }
                    _ => {
                        out.clock.entry(uid).or_default().insert(rid.naive());
                    }
                },
            }
        }
        for list in out.future_utc.values_mut() {
            list.sort_by_key(|(k, _)| *k);
        }
        for list in out.future_clock.values_mut() {
            list.sort_by_key(|(k, _)| *k);
        }
        out
    }

    /// Original-time windows that can produce occurrences overlapping `[from, to)`:
    /// the unshifted window plus one inverse-shifted window per non-cancelled `THISANDFUTURE` rule.
    fn repeat_windows(
        &self,
        uid: &str,
        frame: Frame,
        master_len: Duration,
        from: NaiveDateTime,
        to: NaiveDateTime,
    ) -> Vec<(DateTime<RTz>, DateTime<RTz>)> {
        let mut windows = Vec::new();
        if let Some(w) = make_repeat_window(from, to, Duration::zero(), Duration::zero(), master_len, frame) {
            windows.push(w);
        }
        let push_rule = |windows: &mut Vec<_>, rule: &FutureRule<'_>| {
            if !rule.ev.cancelled {
                let (min_s, max_s) = rule.shift_bounds();
                let len = rule.length.unwrap_or(master_len);
                if let Some(w) = make_repeat_window(from, to, min_s, max_s, len, frame) {
                    windows.push(w);
                }
            }
        };
        match frame {
            Frame::Real(_) => {
                if let Some(list) = self.future_utc.get(uid) {
                    for (_, rule) in list {
                        push_rule(&mut windows, rule);
                    }
                }
            }
            Frame::Clock => {
                if let Some(list) = self.future_clock.get(uid) {
                    for (_, rule) in list {
                        push_rule(&mut windows, rule);
                    }
                }
            }
        }
        windows
    }
}

/// Every occurrence that overlaps `[from, to)` in the display zone, sorted by start.
pub fn expand(events: &[VEvent], from: NaiveDateTime, to: NaiveDateTime, zone: &DisplayZone) -> Vec<Occurrence> {
    let overrides = Overrides::collect(events);
    let mut out = Vec::new();
    for ev in events {
        if ev.cancelled {
            continue;
        }
        let (Some(start), Some(end)) = (ev.start.clone(), ev.end_or_default()) else { continue };
        let frame = frame_of(&start);
        let start_f = in_frame(&start, frame);
        let length = event_length(ev, &start, start_f, &end, frame);
        let all_day = start.is_date();

        let starts: Vec<DateTime<RTz>> = match (&ev.rrule, &ev.recurrence_id) {
            (Some(rule), None) => {
                let windows = overrides.repeat_windows(ev.uid.as_str(), frame, length, from, to);
                repeat(ev, rule, start_f, frame, &windows).unwrap_or_else(|e| {
                    debug!(uid = %ev.uid, error = %e, "repeat rule not understood; showing the first time only");
                    vec![start_f]
                })
            }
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
        let skip_utc = if ev.recurrence_id.is_none() { overrides.utc.get(ev.uid.as_str()) } else { None };
        let skip_clock = if ev.recurrence_id.is_none() { overrides.clock.get(ev.uid.as_str()) } else { None };
        let fut_utc = if ev.recurrence_id.is_none() { overrides.future_utc.get(ev.uid.as_str()) } else { None };
        let fut_clock = if ev.recurrence_id.is_none() { overrides.future_clock.get(ev.uid.as_str()) } else { None };
        for s in starts {
            let exact_override = match frame {
                Frame::Real(_) => skip_utc.is_some_and(|set| set.contains(&s.with_timezone(&Utc))),
                Frame::Clock => skip_clock.is_some_and(|set| set.contains(&s.naive_local())),
            };
            if exact_override {
                continue;
            }
            // RFC 5545 §3.8.4.4: apply the latest THISANDFUTURE override strictly before this
            // master instance (the override's own target instant is handled by the override VEvent).
            let active_future = match frame {
                Frame::Real(_) => {
                    let u = s.with_timezone(&Utc);
                    fut_utc.and_then(|list| list.iter().rev().find(|(cut, _)| *cut < u).map(|(_, r)| r))
                }
                Frame::Clock => {
                    let l = s.naive_local();
                    fut_clock.and_then(|list| list.iter().rev().find(|(cut, _)| *cut < l).map(|(_, r)| r))
                }
            };
            let (eff_s, eff_len, eff_all_day, eff_ev) = if let Some(rule) = active_future {
                if rule.ev.cancelled {
                    continue;
                }
                let Some(shifted) = rule.shift_start(s, frame) else { continue };
                (shifted, rule.length.unwrap_or(length), rule.all_day.unwrap_or(all_day), rule.ev)
            } else {
                (s, length, all_day, ev)
            };
            let shown_start = to_display(eff_s, frame, zone);
            let Some(end_f) = end_for_occurrence(eff_ev, eff_s, eff_len, frame) else { continue };
            let shown_end = to_display(end_f, frame, zone);
            let overlaps = if end_f > eff_s {
                match frame {
                    Frame::Real(_) => match (zone.to_utc(from), zone.to_utc_latest(to)) {
                        (Some(from_u), Some(to_u)) => {
                            eff_s.with_timezone(&Utc) < to_u && end_f.with_timezone(&Utc) > from_u
                        }
                        _ => shown_start < to && shown_end.max(shown_start) > from,
                    },
                    Frame::Clock => shown_start < to && shown_end > from,
                }
            } else {
                shown_start >= from && shown_start < to
            };
            if overlaps {
                let mut reminders: Vec<NaiveDateTime> = eff_ev
                    .alarms
                    .iter()
                    .filter_map(|a| match a {
                        Alarm::FromStart(d) => eff_s.checked_add_signed(*d).map(|t| to_display(t, frame, zone)),
                        Alarm::FromEnd(d) => end_f.checked_add_signed(*d).map(|t| to_display(t, frame, zone)),
                        // One fixed moment cannot belong to every time a repeating event happens.
                        Alarm::At(t) if ev.rrule.is_none() && ev.rdates.is_empty() => Some(zone.show(*t)),
                        Alarm::At(_) => None,
                    })
                    .collect();
                reminders.sort();
                reminders.dedup();
                out.push(Occurrence {
                    uid: eff_ev.uid.clone(),
                    summary: eff_ev.summary.clone(),
                    location: eff_ev.location.clone(),
                    description: eff_ev.description.clone(),
                    start: shown_start,
                    end: shown_end,
                    all_day: eff_all_day,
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
    frame: Frame,
    windows: &[(DateTime<RTz>, DateTime<RTz>)],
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
    let Some(max_before) = windows.iter().map(|&(_, b)| b).max() else {
        return Ok(Vec::new());
    };
    let rule_before = until.map_or(max_before, |u| u.min(max_before));
    let in_any_window = |dt: DateTime<RTz>| windows.iter().any(|&(after, before)| dt >= after && dt <= before);

    let mut dates = Vec::new();
    if rule_before >= start {
        for dt in set.into_iter().take(MAX_STEPS) {
            if dt > rule_before {
                break;
            }
            if in_any_window(dt) {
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
        if in_any_window(dt) && !exdates.contains(&dt) && !dates.contains(&dt) {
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
        let got: Vec<(String, NaiveDateTime)> =
            expand(&backward_future, month(2026, 12).0, month(2026, 12).1, &BRUSSELS)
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
        assert_eq!(
            got[0].reminders,
            vec![at(2026, 10, 25, 2, 45)],
            "45m before 02:30 CET (01:30Z) is 02:45 CEST (00:45Z)"
        );
        let utc_zone = DisplayZone::Zone(chrono_tz::UTC);
        let got_utc = expand(&dst1, at(2026, 10, 25, 0, 0), at(2026, 10, 25, 6, 0), &utc_zone);
        assert_eq!((got_utc[0].start, got_utc[0].end), (at(2026, 10, 25, 0, 30), at(2026, 10, 25, 1, 30)));
        // Verify the UTC event stored by EventTime::plus_ics itself also keeps 1h when duration is cleared.
        let mut without_dur = dst1.clone();
        without_dur[0].duration = None;
        let got_via_end = expand(&without_dur, at(2026, 10, 25, 2, 45), at(2026, 10, 25, 3, 0), &BRUSSELS);
        assert_eq!(
            got_via_end.len(),
            1,
            "EventTime::plus_ics preserves the second-fold UTC instant even without duration"
        );
        assert_eq!(got_via_end[0].reminders, vec![at(2026, 10, 25, 2, 45)]);

        // 3) Mixed nominal-day + hour duration across Europe/Brussels spring-forward (2026-03-29):
        // RFC 5545 §3.3.6 adds 1 nominal day first (Mar 28 12:00 -> Mar 29 12:00 CEST), then +1 exact hour -> 13:00 CEST.
        let mixed = cal(
            "BEGIN:VEVENT\nUID:mix\nSUMMARY:Mixed\nDTSTART;TZID=Europe/Brussels:20260328T120000\nDURATION:P1DT1H\n\
BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER;RELATED=END:-PT15M\nEND:VALARM\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:p1d\nSUMMARY:OneDay\nDTSTART;TZID=Europe/Brussels:20260328T120000\nDURATION:P1D\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:pt24h\nSUMMARY:Exact24h\nDTSTART;TZID=Europe/Brussels:20260328T120000\nDURATION:PT24H\nEND:VEVENT",
        );
        let got = expand(&mixed, at(2026, 3, 28, 0, 0), at(2026, 3, 30, 0, 0), &BRUSSELS);
        let by_name = |n: &str| got.iter().find(|o| o.summary == n).unwrap();
        assert_eq!(by_name("Mixed").end, at(2026, 3, 29, 13, 0), "P1DT1H ends at 13:00 CEST, not 14:00");
        assert_eq!(by_name("Mixed").reminders, vec![at(2026, 3, 29, 12, 45)]);
        assert_eq!(by_name("OneDay").end, at(2026, 3, 29, 12, 0), "P1D ends at nominal 12:00 CEST");
        assert_eq!(by_name("Exact24h").end, at(2026, 3, 29, 13, 0), "PT24H is 24 exact hours -> 13:00 CEST");
    }
}
