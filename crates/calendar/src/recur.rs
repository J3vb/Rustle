//! Turn events (repeating or not) into the concrete times they happen.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};

use chrono::{DateTime, Duration, NaiveDateTime, NaiveTime, Offset, TimeZone, Utc};
use rrule::Tz as RTz;
use tracing::debug;

use crate::ics::{Alarm, EventTime, VEvent};

#[path = "recur_interval.rs"]
mod interval;
#[path = "recur_round.rs"]
mod round;

use interval::RepeatRule;
use round::Round;

/// The time zone the calendar is shown in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

    /// Shift a local reminder by calendar dates, preserving the wall clock.
    /// A time in a gap uses the offset before the jump, like resolve_local_in_zone.
    pub fn shift_days(&self, instant: DateTime<Utc>, days: i64) -> Option<DateTime<Utc>> {
        let local = self.show(instant).checked_add_signed(Duration::try_days(days)?)?;
        self.to_utc(local).or_else(|| {
            let before = Duration::hours(6);
            self.to_utc(local.checked_sub_signed(before)?)?.checked_add_signed(before)
        })
    }

    pub fn show(&self, t: DateTime<Utc>) -> NaiveDateTime {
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
    /// The original identifier of the exception that supplied these fields.
    pub recurrence_id: Option<EventTime>,
    pub summary: String,
    pub location: String,
    pub description: String,
    pub start: NaiveDateTime,
    pub end: NaiveDateTime,
    pub all_day: bool,
    /// When to remind of this occurrence, in the display zone, earliest first.
    pub reminders: Vec<NaiveDateTime>,
    /// The original minute field when the provider uses an exact interval.
    pub exact_reminder_minutes: Option<u32>,
    /// Exact instants disambiguate the repeated local hour when daylight saving ends.
    pub utc_bounds: Option<(DateTime<Utc>, DateTime<Utc>)>,
    /// One instant per reminder. Floating times use the display zone.
    pub reminder_utc: Vec<Option<DateTime<Utc>>>,
}

/// The six-week grid must fit ten-minute repeats, including any padding for
/// offsets and earlier starts. Bound each series even for very long events.
const BASE_WINDOW_LIMIT: usize = 1_200;
const MAX_WINDOW_LIMIT: usize = 8_192;

fn window_limit(span: Duration) -> usize {
    let count = span.num_minutes() / 10 + 1;
    count.clamp(BASE_WINDOW_LIMIT as i64, MAX_WINDOW_LIMIT as i64) as usize
}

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

pub(crate) fn resolve_local_in_zone(local: NaiveDateTime, zone: impl Into<RTz>) -> DateTime<RTz> {
    let rz = zone.into();
    // A time the clock skips is read with the offset from before the jump (RFC 5545
    // §3.3.5), so it moves on by the real jump: 02:30 becomes 03:30 when 02:00 jumps to 03:00.
    rz.from_local_datetime(&local)
        .earliest()
        .or_else(|| {
            let before = rz.from_local_datetime(&local.checked_sub_signed(Duration::hours(6))?).earliest()?;
            let offset = Duration::seconds(i64::from(before.offset().fix().local_minus_utc()));
            local.checked_sub_signed(offset).map(|utc| rz.from_utc_datetime(&utc))
        })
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
                Some(own) if own != z => resolve_local_in_zone(*local, own).with_timezone(&RTz::Tz(z)),
                _ => resolve_local_in_zone(*local, z),
            },
            other => resolve_local_in_zone(other.naive(), z),
        },
    }
}

/// Compare a period on its own clock, including durations that cross a repeated hour.
pub(crate) fn positive_period(start: &EventTime, end: &EventTime) -> bool {
    let frame = frame_of(start);
    in_frame(end, frame) > in_frame(start, frame)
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

/// Nominal days in a named zone can last longer than the first occurrence.
fn repeat_lookback(ev: &VEvent, frame: Frame, length: Duration) -> Duration {
    if matches!(frame, Frame::Real(_)) && ev.duration.is_some_and(|d| d.nominal_days != 0) {
        length + Duration::days(1)
    } else {
        length
    }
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

fn alarm_time(
    alarm: &Alarm,
    start: DateTime<RTz>,
    end: DateTime<RTz>,
    frame: Frame,
    zone: &DisplayZone,
    repeats: bool,
    local_days: bool,
) -> Option<(NaiveDateTime, Option<DateTime<Utc>>)> {
    let time = match alarm {
        Alarm::FromStart(d) => start.checked_add_signed(*d)?,
        Alarm::FromEnd(d) => end.checked_add_signed(*d)?,
        Alarm::CalendarDays { offset, from_end } => {
            let base = if *from_end { end } else { start };
            if local_days {
                let day = zone.shift_days(base.with_timezone(&Utc), offset.nominal_days)?;
                let at = day.checked_add_signed(Duration::try_seconds(offset.exact_secs)?)?;
                return Some((zone.show(at), Some(at)));
            }
            let days = Duration::try_days(offset.nominal_days)?;
            let shifted = match frame {
                Frame::Real(z) => resolve_local_in_zone(base.naive_local().checked_add_signed(days)?, z),
                Frame::Clock => base.checked_add_signed(days)?,
            };
            shifted.checked_add_signed(Duration::try_seconds(offset.exact_secs)?)?
        }
        // One fixed moment cannot belong to every time a repeating event happens.
        Alarm::At(t) => return (!repeats).then(|| (zone.show(*t), Some(*t))),
    };
    let shown = to_display(time, frame, zone);
    let instant = match frame {
        Frame::Real(_) => Some(time.with_timezone(&Utc)),
        Frame::Clock => zone.to_utc(shown),
    };
    Some((shown, instant))
}

fn to_display(t: DateTime<RTz>, frame: Frame, zone: &DisplayZone) -> NaiveDateTime {
    match frame {
        Frame::Clock => t.naive_local(),
        Frame::Real(_) => zone.show(t.with_timezone(&Utc)),
    }
}

/// A display-zone time in the event's frame (to limit how far rules run).
fn window_in_frame(t: NaiveDateTime, frame: Frame) -> DateTime<RTz> {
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
    /// The override's own frame, when it is not the master's (an all-day series that
    /// becomes timed in a zone, a timed one that becomes all-day, another zone).
    own_frame: Option<Frame>,
    /// Wall-clock shift from the master's time to the override's own clock, in `own_frame`.
    own_shift: Duration,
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
                own_frame: None,
                own_shift: Duration::zero(),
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
        let own = frame_of(start);
        let own_frame = (own != master_frame).then_some(own);
        let own_shift = in_frame(start, own).naive_local().signed_duration_since(rid_f.naive_local());
        FutureRule { ev, local_shift, utc_shift, length, all_day: Some(start.is_date()), own_frame, own_shift }
    }

    /// Where a master time `s` goes, and the frame it is then in.
    fn shift(&self, s: DateTime<RTz>, frame: Frame) -> Option<(DateTime<RTz>, Frame)> {
        match self.own_frame {
            // The master's clock time, moved as the override moved its own, read on the
            // override's clock (RFC 5545 §3.8.4.4: later times take the override's form).
            Some(own) => {
                let local = s.naive_local().checked_add_signed(self.own_shift)?;
                let zone = match own {
                    Frame::Clock => chrono_tz::UTC,
                    Frame::Real(z) => z,
                };
                Some((resolve_local_in_zone(local, zone), own))
            }
            None => Some((self.shift_start(s, frame)?, frame)),
        }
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

    fn unshift(&self, target: DateTime<RTz>, frame: Frame) -> Option<DateTime<RTz>> {
        let shift = if self.own_frame.is_some() {
            self.own_shift
        } else if self.local_shift == Duration::zero() {
            return target.checked_sub_signed(self.utc_shift);
        } else {
            self.local_shift
        };
        let local = target.naive_local().checked_sub_signed(shift)?;
        let zone = match frame {
            Frame::Clock => chrono_tz::UTC,
            Frame::Real(z) => z,
        };
        Some(resolve_local_in_zone(local, zone))
    }

    fn shift_bounds(&self) -> (Duration, Duration) {
        let (low, high) = (self.local_shift.min(self.utc_shift), self.local_shift.max(self.utc_shift));
        // Another clock can be up to a day off the master's, on top of its own move.
        match self.own_frame {
            Some(_) => (low.min(self.own_shift) - Duration::days(1), high.max(self.own_shift) + Duration::days(1)),
            None => (low, high),
        }
    }
}

fn make_repeat_window(
    from: NaiveDateTime,
    to: NaiveDateTime,
    min_shift: Duration,
    max_shift: Duration,
    len: Duration,
    frame: Frame,
    zone: &DisplayZone,
) -> Option<(DateTime<RTz>, DateTime<RTz>)> {
    let min_dt = chrono::NaiveDate::from_ymd_opt(1, 1, 1)?.and_time(NaiveTime::MIN);
    let max_dt = chrono::NaiveDate::from_ymd_opt(9999, 12, 31)?.and_hms_opt(23, 59, 59)?;
    // Spend the allowance on the requested display day. Real times use the
    // first pass of a repeated hour at the start and the last pass at the end.
    let bounds = match frame {
        Frame::Clock => Some((from, to)),
        Frame::Real(_) => zone.to_utc(from).zip(zone.to_utc_latest(to)).map(|(a, b)| (a.naive_utc(), b.naive_utc())),
    };
    // A shifted override can change clocks, and a boundary in a gap has no instant.
    let exact = min_shift == Duration::zero() && max_shift == Duration::zero();
    let (base_after, base_before) = bounds.filter(|_| exact).unwrap_or_else(|| {
        let after = from.checked_sub_signed(Duration::days(1)).unwrap_or(min_dt);
        let before = to.checked_add_signed(Duration::days(1)).unwrap_or(max_dt);
        (after, before)
    });
    let after_naive = match base_after.checked_sub_signed(max_shift) {
        Some(t) => t.clamp(min_dt, max_dt),
        None if max_shift > Duration::zero() => min_dt,
        None => return None,
    };
    let after = window_in_frame(after_naive, frame);
    let after = after.checked_sub_signed(len).unwrap_or(after);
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

    /// Original-time windows for overlaps and scheduled alarms, including shifted overrides.
    fn repeat_windows(
        &self,
        frame: Frame,
        master: &VEvent,
        length: Duration,
        (from, to): (NaiveDateTime, NaiveDateTime),
        zone: &DisplayZone,
        selection: Selection,
    ) -> Vec<(DateTime<RTz>, DateTime<RTz>)> {
        let mut windows = Vec::new();
        let master_len = repeat_lookback(master, frame, length);
        let mut push = |(min, max), len, event: &VEvent, duration, rule: Option<&FutureRule<'_>>| {
            if let Some(window) = make_repeat_window(from, to, min, max, len, frame, zone) {
                windows.push(window);
                if let Selection::Earliest(now) = selection {
                    alarm_windows(&mut windows, window, event, duration, (frame, rule), zone, now);
                }
            }
        };
        push((Duration::zero(), Duration::zero()), master_len, master, length, None);

        let mut push_rule = |rule: &FutureRule<'a>| {
            if !rule.ev.cancelled {
                let own = rule.own_frame.unwrap_or(frame);
                let len = rule.length.map_or(master_len, |d| repeat_lookback(rule.ev, own, d));
                push(rule.shift_bounds(), len, rule.ev, rule.length.unwrap_or(length), Some(rule));
            }
        };
        let uid = master.uid.as_str();
        match frame {
            Frame::Real(_) => {
                for (_, rule) in self.future_utc.get(uid).into_iter().flatten() {
                    push_rule(rule);
                }
            }
            Frame::Clock => {
                for (_, rule) in self.future_clock.get(uid).into_iter().flatten() {
                    push_rule(rule);
                }
            }
        }
        windows
    }
}

/// Occurrences overlapping `[from, to)` in the display zone, sorted by start.
pub fn expand(events: &[VEvent], from: NaiveDateTime, to: NaiveDateTime, zone: &DisplayZone) -> Vec<Occurrence> {
    expand_with_status(events, from, to, zone).occurrences
}

/// A bounded result so a calendar can warn when it cannot show every repeat.
pub struct Expansion {
    pub occurrences: Vec<Occurrence>,
    pub truncated: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Selection {
    Grid,
    Earliest(NaiveDateTime),
    Agenda,
}

impl Selection {
    fn limit(self, span: Duration) -> usize {
        match self {
            // The agenda counts every minute, including the repeated hour and
            // earlier starts that may overlap midnight. Both window ends are inclusive.
            Self::Agenda => {
                let count = span.num_minutes() + 1;
                count.clamp(BASE_WINDOW_LIMIT as i64, MAX_WINDOW_LIMIT as i64) as usize
            }
            Self::Grid | Self::Earliest(_) => window_limit(span),
        }
    }
}

pub fn expand_with_status(events: &[VEvent], from: NaiveDateTime, to: NaiveDateTime, zone: &DisplayZone) -> Expansion {
    expand_selected(events, from, to, zone, Selection::Grid)
}

/// Expand a local day for the agenda, independently of the visible month.
pub fn expand_day(events: &[VEvent], day: chrono::NaiveDate, zone: &DisplayZone) -> Expansion {
    let from = day.and_time(NaiveTime::MIN);
    let to = from.checked_add_signed(Duration::days(1)).unwrap_or(NaiveDateTime::MAX);
    expand_selected(events, from, to, zone, Selection::Agenda)
}

/// A rolling plan needs consecutive upcoming reminders even when the full horizon cannot fit.
pub fn expand_for_reminders(
    events: &[VEvent],
    plan_at: NaiveDateTime,
    to: NaiveDateTime,
    zone: &DisplayZone,
) -> Expansion {
    let from = plan_at.checked_sub_signed(Duration::days(1)).unwrap_or(NaiveDateTime::MIN);
    expand_selected(events, from, to, zone, Selection::Earliest(plan_at))
}

/// A dense series can fill its quota before reaching a start whose alarm is due now.
/// Reserve a short run of starts around each lead time in the same recurrence scan.
/// Allow for clock changes between the alarm and the meeting and the next planning tick.
fn alarm_windows(
    windows: &mut Vec<(DateTime<RTz>, DateTime<RTz>)>,
    (first, last): (DateTime<RTz>, DateTime<RTz>),
    ev: &VEvent,
    length: Duration,
    (frame, rule): (Frame, Option<&FutureRule<'_>>),
    zone: &DisplayZone,
    now: NaiveDateTime,
) {
    let own = rule.and_then(|r| r.own_frame).unwrap_or(frame);
    let clock = match own {
        Frame::Clock => now,
        Frame::Real(_) => zone.to_utc(now).map_or(now, |t| t.naive_utc()),
    };
    let current = window_in_frame(clock, own);
    let margin = Duration::hours(6);
    for alarm in &ev.alarms {
        let (offset, from_end) = match alarm {
            Alarm::FromStart(d) => (*d, false),
            Alarm::FromEnd(d) => (*d, true),
            Alarm::CalendarDays { offset, from_end } => {
                let Some(d) = offset.as_chrono_duration() else { continue };
                (d, *from_end)
            }
            Alarm::At(_) => continue,
        };
        let Some(target) = current
            .checked_sub_signed(offset)
            .and_then(|t| t.checked_sub_signed(if from_end { length } else { Duration::zero() }))
            .and_then(|t| match rule {
                Some(r) => r.unshift(t, frame),
                None => Some(t),
            })
        else {
            continue;
        };
        let after = target.checked_sub_signed(margin).unwrap_or(first).max(first);
        let before = target.checked_add_signed(margin).unwrap_or(last).min(last);
        if after <= before {
            windows.push((after, before));
        }
    }
}

fn expand_selected(
    events: &[VEvent],
    from: NaiveDateTime,
    to: NaiveDateTime,
    zone: &DisplayZone,
    selection: Selection,
) -> Expansion {
    let overrides = Overrides::collect(events);
    let round = Round::new(selection);
    let mut truncated = false;
    let mut out = Vec::new();
    'events: for ev in events {
        if ev.cancelled {
            continue;
        }
        let (Some(start), Some(end)) = (ev.start.clone(), ev.end_or_default()) else { continue };
        let frame = frame_of(&start);
        let start_f = in_frame(&start, frame);
        let length = event_length(ev, &start, start_f, &end, frame);
        let all_day = start.is_date();
        truncated |= ev.periods.len() > MAX_STEPS || ev.rdates.len() > MAX_STEPS;
        let periods: HashMap<_, _> = ev
            .periods
            .iter()
            .take(MAX_STEPS)
            .map(|(s, e)| (in_frame(s, frame), in_frame(e, frame)))
            .filter(|(s, e)| e > s)
            .collect();

        let starts: Vec<DateTime<RTz>> = match (&ev.rrule, &ev.recurrence_id) {
            (Some(rule), None) => {
                let windows = overrides.repeat_windows(frame, ev, length, (from, to), zone, selection);
                // The repeat library is not ours. If it trips over a rule, that event shows
                // its first time only, and the calendar and the program go on.
                let found =
                    catch_unwind(AssertUnwindSafe(|| repeat(ev, rule, start_f, frame, &windows, &periods, &round)))
                        .unwrap_or_else(|_| Err("working out the repeat rule failed".to_string()));
                match found {
                    Ok((dates, limited)) => {
                        truncated |= limited;
                        dates
                    }
                    Err(e) => {
                        debug!(uid = %ev.uid, error = %e, "repeat rule not understood; showing the first time only");
                        truncated = true;
                        vec![start_f]
                    }
                }
            }
            _ => {
                let mut seen: HashSet<_> = ev.exdates.iter().map(|d| in_frame(d, frame)).collect();
                std::iter::once(start_f)
                    .chain(ev.rdates.iter().take(MAX_STEPS).map(|d| in_frame(d, frame)))
                    .filter(|dt| seen.insert(*dt))
                    .collect()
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
            let (eff_s, eff_len, eff_all_day, eff_ev, frame) = if let Some(rule) = active_future {
                if rule.ev.cancelled {
                    continue;
                }
                let Some((shifted, own)) = rule.shift(s, frame) else { continue };
                (shifted, rule.length.unwrap_or(length), rule.all_day.unwrap_or(all_day), rule.ev, own)
            } else {
                (s, length, all_day, ev, frame)
            };
            let shown_start = to_display(eff_s, frame, zone);
            let period_end = periods.get(&s).copied().filter(|_| active_future.is_none());
            let Some(end_f) = period_end.or_else(|| end_for_occurrence(eff_ev, eff_s, eff_len, frame)) else {
                continue;
            };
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
                let days = shown_end.max(shown_start).min(to).signed_duration_since(shown_start.max(from)).num_days();
                let days = usize::try_from(days).unwrap_or(0) + 1;
                let text = eff_ev.uid.len() + eff_ev.summary.len() + eff_ev.location.len() + eff_ev.description.len();
                let reminding = eff_ev.alarms.len() * size_of::<(NaiveDateTime, Option<DateTime<Utc>>)>();
                if !Round::take(&round.text, (text + reminding + size_of::<Occurrence>()).saturating_mul(days)) {
                    debug!(shown = out.len(), "too much event text for one calendar view: the rest is left out");
                    truncated = true;
                    break 'events;
                }
                let repeats = ev.rrule.is_some() || !ev.rdates.is_empty();
                let local_days = eff_ev.local_day_alarms;
                let mut alarms: Vec<_> = eff_ev
                    .alarms
                    .iter()
                    .filter_map(|a| alarm_time(a, eff_s, end_f, frame, zone, repeats, local_days))
                    .collect();
                alarms.sort_unstable();
                alarms.dedup();
                let (reminders, reminder_utc) = alarms.into_iter().unzip();
                let utc_bounds = match frame {
                    Frame::Real(_) => Some((eff_s.with_timezone(&Utc), end_f.with_timezone(&Utc))),
                    Frame::Clock => None,
                };
                out.push(Occurrence {
                    uid: eff_ev.uid.clone(),
                    recurrence_id: eff_ev.recurrence_id.clone(),
                    summary: eff_ev.summary.clone(),
                    location: eff_ev.location.clone(),
                    description: eff_ev.description.clone(),
                    start: shown_start,
                    end: shown_end,
                    all_day: eff_all_day,
                    reminders,
                    exact_reminder_minutes: eff_ev.exact_reminder_minutes,
                    reminder_utc,
                    utc_bounds,
                });
            }
        }
    }
    out.sort_by(|a, b| (!a.all_day, a.start, &a.summary).cmp(&(!b.all_day, b.start, &b.summary)));
    Expansion { occurrences: out, truncated }
}

/// Hard cap on total recurrence steps evaluated (including pre-window occurrences), so an
/// ancient DTSTART or sub-daily rule can never freeze the UI thread.
const MAX_STEPS: usize = 100_000;

fn repeat(
    ev: &VEvent,
    rule: &str,
    start: DateTime<RTz>,
    frame: Frame,
    windows: &[(DateTime<RTz>, DateTime<RTz>)],
    periods: &HashMap<DateTime<RTz>, DateTime<RTz>>,
    round: &Round,
) -> Result<(Vec<DateTime<RTz>>, bool), String> {
    let selection = round.selection;
    let rule = RepeatRule::parse(rule, frame)?;
    let exdates: HashSet<DateTime<RTz>> = ev.exdates.iter().map(|d| in_frame(d, frame)).collect();
    let Some(max_before) = windows.iter().map(|&(_, b)| b).max() else {
        return Ok((Vec::new(), false));
    };
    let rule_before = rule.until.map_or(max_before, |u| u.min(max_before));
    // Each inverse-shifted window keeps its own quota. A long explicit PERIOD never
    // expands the rule's lookback or spends the quota needed for ordinary occurrences.
    let mut explicit_slots: Vec<_> = windows.iter().map(|&(a, b)| selection.limit(b - a)).collect();
    let (mut dates, mut truncated) = rule.dates(start, windows, rule_before, round, &exdates)?;

    // UNTIL limits RRULE only. Check each RDATE with its own end, including periods
    // starting before all regular windows. The final overlap check also applies overrides.
    for d in ev.rdates.iter().take(MAX_STEPS) {
        // Each extra date is held against every window.
        if !Round::take(&round.steps, windows.len()) {
            truncated = true;
            break;
        }
        let dt = in_frame(d, frame);
        if exdates.contains(&dt) || dates.contains(&dt) {
            continue;
        }
        let end = periods.get(&dt).copied().unwrap_or(dt);
        if reserve(windows, &mut explicit_slots, dt, end) {
            dates.insert(dt);
        } else if windows.iter().any(|&(after, before)| after <= end && dt <= before) {
            truncated = true;
        }
    }
    Ok((dates.into_iter().collect(), truncated))
}

/// Keep at most MAX_STEPS timestamps before allocating any occurrence text.
/// For a dense grid spread each window's allowance over its whole range, so
/// later weeks remain visible. Short queries retain the first events in order.
fn rule_dates(
    iter: impl Iterator<Item = DateTime<RTz>>,
    windows: &[(DateTime<RTz>, DateTime<RTz>)],
    until: DateTime<RTz>,
    round: &Round,
) -> (BTreeSet<DateTime<RTz>>, bool) {
    let selection = round.selection;
    let first = windows.iter().map(|&(a, _)| a).min().unwrap_or(until);
    let first_only = match windows {
        [(a, b)] if selection != Selection::Grid => Some(selection.limit(*b - *a)),
        [(a, b)] if window_limit(*b - *a) == BASE_WINDOW_LIMIT => Some(BASE_WINDOW_LIMIT),
        _ => None,
    };
    let mut candidates = Vec::new();
    // What this event may take: its own limit, or less when the calendar's is nearly used up.
    let allowed = if round.out_of_time() { 0 } else { MAX_STEPS.min(round.steps.get()) };
    let mut truncated = allowed == 0;
    let mut taken = 0;
    for (index, dt) in iter.take(allowed).enumerate() {
        taken = index + 1;
        if round.out_of_time() {
            truncated = true;
            break;
        }
        if dt > until {
            break;
        }
        if index + 1 == allowed && dt < until {
            truncated = true;
        }
        if dt >= first {
            if first_only == Some(candidates.len()) {
                truncated = true;
                break;
            }
            candidates.push(dt);
        }
    }
    round.steps.set(round.steps.get().saturating_sub(taken));
    candidates.sort_unstable();
    candidates.dedup();
    let mut dates = BTreeSet::new();
    for &(after, before) in windows {
        let start = candidates.partition_point(|&dt| dt < after);
        let end = candidates.partition_point(|&dt| dt <= before);
        let times = &candidates[start..end];
        let limit = selection.limit(before - after);
        if times.len() <= limit || selection != Selection::Grid {
            truncated |= times.len() > limit;
            dates.extend(times.iter().take(limit).copied());
        } else {
            truncated = true;
            for slot in 0..limit {
                dates.insert(times[slot * (times.len() - 1) / (limit - 1)]);
            }
        }
    }
    (dates, truncated)
}

/// Admit the date once, charging every matching window with space left.
fn reserve(
    windows: &[(DateTime<RTz>, DateTime<RTz>)],
    remaining: &mut [usize],
    start: DateTime<RTz>,
    end: DateTime<RTz>,
) -> bool {
    let mut admitted = false;
    for (&(after, before), slots) in windows.iter().zip(remaining) {
        if *slots > 0 && after <= end && start <= before {
            *slots -= 1;
            admitted = true;
        }
    }
    admitted
}

/// Validate recurrence input independently of the local expansion budget.
pub(crate) fn valid_downloaded_rule(rule: &str) -> bool {
    let mut frequency = false;
    rule.split(';').all(|part| {
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        match key.trim().to_ascii_uppercase().as_str() {
            "FREQ" => {
                !std::mem::replace(&mut frequency, true)
                    && matches!(
                        value.trim().to_ascii_uppercase().as_str(),
                        "SECONDLY" | "MINUTELY" | "HOURLY" | "DAILY" | "WEEKLY" | "MONTHLY" | "YEARLY"
                    )
            }
            "UNTIL" => parse_until(value, Frame::Clock).is_some(),
            "INTERVAL" => value.trim().parse::<i32>().is_ok_and(|n| n > 0),
            _ => true,
        }
    }) && frequency
}

fn parse_until(value: &str, frame: Frame) -> Option<DateTime<RTz>> {
    let value = value.trim();
    let rz = match frame {
        Frame::Clock => RTz::Tz(chrono_tz::UTC),
        Frame::Real(z) => RTz::Tz(z),
    };
    if value.len() == 8 {
        let d = crate::ics::plain_date(value)?;
        return Some(resolve_local_in_zone(d.and_time(NaiveTime::from_hms_opt(23, 59, 59)?), rz));
    }
    if let Some(utc) = value.strip_suffix(['Z', 'z']) {
        let t = crate::ics::plain_date_time(utc)?;
        return Some(match frame {
            Frame::Clock => rz.from_utc_datetime(&t),
            Frame::Real(_) => Utc.from_utc_datetime(&t).with_timezone(&rz),
        });
    }
    let t = crate::ics::plain_date_time(value)?;
    Some(resolve_local_in_zone(t, rz))
}

#[cfg(test)]
#[path = "recur_tests.rs"]
mod tests;
