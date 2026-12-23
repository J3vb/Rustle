//! Which time zone a `TZID` stands for: an IANA name, a Windows name, or else whatever
//! zone keeps the same clock as the file's own `VTIMEZONE` block says.

use std::collections::{HashMap, HashSet};

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, Offset, TimeZone, Weekday};
use chrono_tz::Tz;

use crate::ics::{EventTime, VEvent, name_and_value, plain_date_time};

#[path = "zones_windows.rs"]
mod windows;

/// The zone a `TZID` names by itself.
pub(crate) fn known_zone(tzid: &str) -> Option<Tz> {
    if let Ok(z) = tzid.parse::<Tz>() {
        return Some(z);
    }
    // Some programs write `/mozilla.org/20050126_1/Europe/Brussels`.
    let parts: Vec<&str> = tzid.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() >= 2
        && let Ok(z) = format!("{}/{}", parts[parts.len() - 2], parts[parts.len() - 1]).parse()
    {
        return Some(z);
    }
    if tzid == "Coordinated Universal Time" {
        return Some(chrono_tz::UTC);
    }
    let (_, iana) = windows::WINDOWS_ZONES.iter().find(|(name, _)| *name == tzid)?;
    iana.parse().ok()
}

/// Most zones of its own that one file is looked into for: a real one has a handful.
const MAX_DESCRIBED: usize = 16;
/// Most `STANDARD` and `DAYLIGHT` parts read in one `VTIMEZONE`, and most dates in one.
const MAX_PARTS: usize = 64;
/// Longest rule read in a part. A real one is under 100 letters.
const MAX_RULE: usize = 256;
/// Most changes of the clock in one year that are compared. A real clock has up to four.
const MAX_YEAR_CHANGES: usize = 16;
/// A year that stands for "now" when the block itself does not say. Fixed, so that the
/// same file always gives the same zone.
const PRESENT: i32 = 2026;

/// Events in a zone Rustle cannot tell by its name get the name of a zone that keeps the
/// clock the file describes. Without a usable description they stay as written, and are
/// shown with the sender's clock time.
pub(crate) fn resolve(lines: &[String], events: &mut [VEvent]) {
    let unknown: HashSet<String> = events
        .iter_mut()
        .flat_map(times)
        .filter_map(|t| match t {
            EventTime::Zoned { tzid, .. } if known_zone(tzid).is_none() => Some(tzid.clone()),
            _ => None,
        })
        .collect();
    if unknown.is_empty() {
        return;
    }
    let found = described(lines, &unknown);
    for ev in events {
        for t in times(ev) {
            if let EventTime::Zoned { tzid, .. } = t
                && let Some(zone) = found.get(tzid.as_str())
            {
                *tzid = zone.name().to_string();
            }
        }
        // The end was counted from the start before the zone was known.
        if let (Some(start), Some(length)) = (&ev.start, ev.duration) {
            ev.end = start.plus_ics(length);
        }
    }
}

/// The zone of one `TZID` of a file, by its name or else by its description.
pub(crate) fn zone_in_file(lines: &[String], tzid: &str) -> Option<Tz> {
    known_zone(tzid).or_else(|| described(lines, &HashSet::from([tzid.to_string()])).remove(tzid))
}

fn times(ev: &mut VEvent) -> impl Iterator<Item = &mut EventTime> {
    let periods = ev.periods.iter_mut().flat_map(|(s, e)| [s, e]);
    let single = [&mut ev.start, &mut ev.end, &mut ev.recurrence_id].into_iter().flatten();
    single.chain(&mut ev.exdates).chain(&mut ev.rdates).chain(periods)
}

/// One `STANDARD` or `DAYLIGHT` part: from these moments on the clock is `to` seconds
/// ahead of UTC.
#[derive(Default)]
struct Part {
    start: Option<NaiveDateTime>,
    from: Option<i32>,
    to: Option<i32>,
    rule: Option<String>,
    more: Vec<NaiveDateTime>,
}

fn described(lines: &[String], wanted: &HashSet<String>) -> HashMap<String, Tz> {
    let mut found = HashMap::new();
    let (mut in_zone, mut tzid, mut parts) = (false, String::new(), Vec::new());
    let mut part: Option<Part> = None;
    let mut looked = 0;
    for line in lines {
        let Some((name, value)) = name_and_value(line) else { continue };
        let value = value.trim();
        match name.as_str() {
            "BEGIN" if value.eq_ignore_ascii_case("VTIMEZONE") => {
                (in_zone, part) = (true, None);
                tzid.clear();
                parts.clear();
            }
            "END" if value.eq_ignore_ascii_case("VTIMEZONE") => {
                in_zone = false;
                if wanted.contains(&tzid) && !found.contains_key(&tzid) && looked < MAX_DESCRIBED {
                    looked += 1;
                    if let Some(zone) = same_clock(&parts) {
                        found.insert(tzid.clone(), zone);
                    }
                }
            }
            _ if !in_zone => {}
            "BEGIN" => part = Some(Part::default()),
            "END" => {
                if let Some(done) = part.take()
                    && parts.len() < MAX_PARTS
                {
                    parts.push(done);
                }
            }
            // A text value: the parameter that points here has no backslashes.
            "TZID" if part.is_none() => tzid = value.replace("\\,", ",").replace("\\;", ";"),
            _ => {
                let Some(part) = part.as_mut() else { continue };
                match name.as_str() {
                    "DTSTART" => part.start = plain_date_time(value),
                    "TZOFFSETFROM" => part.from = offset_seconds(value),
                    "TZOFFSETTO" => part.to = offset_seconds(value),
                    // A longer one is padding: the part then counts from its start only.
                    "RRULE" if value.len() <= MAX_RULE => part.rule = Some(value.to_ascii_uppercase()),
                    "RDATE" => {
                        let room = MAX_PARTS.saturating_sub(part.more.len());
                        part.more.extend(value.split(',').filter_map(plain_date_time).take(room));
                    }
                    _ => {}
                }
            }
        }
    }
    found
}

/// `+0100`, `-0330`, `+053000` as seconds.
fn offset_seconds(value: &str) -> Option<i32> {
    let (sign, digits) = match value.split_at_checked(1)? {
        ("+", rest) => (1, rest),
        ("-", rest) => (-1, rest),
        _ => return None,
    };
    if !matches!(digits.len(), 4 | 6) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number = |at: usize| digits.get(at..at + 2).and_then(|d| d.parse::<i32>().ok()).unwrap_or(0);
    let seconds = number(0) * 3600 + number(2) * 60 + number(4);
    (seconds < 86_400).then_some(sign * seconds)
}

/// The zone that keeps the clock these parts describe.
fn same_clock(parts: &[Part]) -> Option<Tz> {
    let usable: Vec<&Part> = parts.iter().filter(|p| p.start.is_some() && p.to.is_some()).collect();
    let first = usable.first()?.to?;
    if usable.iter().all(|p| p.to == Some(first)) {
        return fixed_zone(first);
    }
    let latest = usable.iter().filter_map(|p| p.start).map(|s| s.year()).max()?;
    let repeats = usable.iter().any(|p| p.rule.as_deref().is_some_and(|r| !r.contains("UNTIL=")));
    let year = if repeats {
        latest.clamp(PRESENT, 9000)
    } else if (1970..=9000).contains(&latest) {
        latest
    } else {
        PRESENT
    };
    // The moments to compare: the middle of winter and summer, and just before and after
    // every change of the clock in that year.
    let noon = |month| NaiveDate::from_ymd_opt(year, month, 15).and_then(|d| d.and_hms_opt(12, 0, 0));
    let mut moments = vec![noon(1)?, noon(7)?];
    // Worked out once: a file can ask for thousands of moments.
    let table = change_table(&usable, year);
    for change in table.iter().filter(|c| c.in_year).take(MAX_YEAR_CHANGES) {
        moments.push(change.utc.checked_sub_signed(Duration::minutes(30))?);
        moments.push(change.utc.checked_add_signed(Duration::minutes(30))?);
    }
    // Before the first change the clock was what that change moved away from.
    let before = usable.iter().min_by_key(|p| p.start).and_then(|p| p.from);
    let wanted: Vec<(NaiveDateTime, i32)> =
        moments.iter().map(|&at| Some((at, offset_at(&table, before, at)?))).collect::<Option<_>>()?;
    let mut best: Option<(usize, Tz)> = None;
    for (_, iana) in windows::WINDOWS_ZONES {
        let Ok(zone) = iana.parse::<Tz>() else { continue };
        let same =
            |&(at, offset): &(NaiveDateTime, i32)| zone.offset_from_utc_datetime(&at).fix().local_minus_utc() == offset;
        // Winter and summer must both be right. Of those, the one with the most changes
        // on the same days.
        if wanted.iter().take(2).all(same) {
            let score = wanted.iter().filter(|w| same(w)).count();
            if best.is_none_or(|(top, _)| score > top) {
                best = Some((score, zone));
            }
        }
    }
    best.map(|(_, zone)| zone)
}

/// A clock that never changes.
fn fixed_zone(offset: i32) -> Option<Tz> {
    if offset % 3600 == 0 {
        // `Etc/GMT` names count the other way round: six hours behind is `Etc/GMT+6`.
        return format!("Etc/GMT{:+}", -offset / 3600).parse().ok();
    }
    let at = NaiveDate::from_ymd_opt(PRESENT, 1, 15)?.and_hms_opt(12, 0, 0)?;
    let summer = NaiveDate::from_ymd_opt(PRESENT, 7, 15)?.and_hms_opt(12, 0, 0)?;
    windows::WINDOWS_ZONES
        .iter()
        .filter_map(|(_, iana)| iana.parse::<Tz>().ok())
        .find(|z| [at, summer].iter().all(|t| z.offset_from_utc_datetime(t).fix().local_minus_utc() == offset))
}

/// One change of the clock: from `utc` on it is `offset` seconds ahead.
struct Change {
    utc: NaiveDateTime,
    offset: i32,
    /// Whether it falls in the year that is compared, on the local clock.
    in_year: bool,
}

/// Every change these parts make around `year`, in the order of time. Where two parts
/// change at the same moment, the first one in the file counts.
fn change_table(parts: &[&Part], year: i32) -> Vec<Change> {
    let mut table = Vec::new();
    for p in parts {
        let Some((from, offset)) = p.from.or(p.to).zip(p.to) else { continue };
        let from = Duration::seconds(i64::from(from));
        table.extend(
            changes(p, year).into_iter().filter_map(|at| {
                Some(Change { utc: at.checked_sub_signed(from)?, offset, in_year: at.year() == year })
            }),
        );
    }
    table.sort_by_key(|c| c.utc);
    table.dedup_by_key(|c| c.utc);
    table
}

/// The offset at a moment in UTC.
fn offset_at(table: &[Change], before: Option<i32>, at: NaiveDateTime) -> Option<i32> {
    let past = table.partition_point(|c| c.utc <= at);
    past.checked_sub(1).and_then(|i| table.get(i)).map(|c| c.offset).or(before)
}

/// The local moments this part starts, up to and around `year`.
fn changes(p: &Part, year: i32) -> Vec<NaiveDateTime> {
    let Some(start) = p.start else { return Vec::new() };
    let Some(rule) = p.rule.as_deref() else {
        return std::iter::once(start).chain(p.more.iter().copied()).collect();
    };
    let value = |key: &str| rule.split(';').find_map(|part| part.strip_prefix(key)?.strip_prefix('='));
    if value("FREQ") != Some("YEARLY") {
        return vec![start];
    }
    let until = value("UNTIL").and_then(|u| u.get(..8)).and_then(crate::ics::plain_date);
    let month = value("BYMONTH").and_then(|m| m.parse().ok()).unwrap_or(start.month());
    // A rule that ended still says what the clock was left at: look at its last years too.
    let end = until.map_or(year, |u| u.year().min(year));
    // The year after: a moment just past New Year in UTC can follow a change of that year.
    [end - 1, end, year - 1, year, year + 1]
        .into_iter()
        .filter_map(|y| Some(day_in(y, month, value("BYDAY"), value("BYMONTHDAY"), start)?.and_time(start.time())))
        .filter(|at| *at >= start && until.is_none_or(|u| at.date() <= u))
        .chain([start])
        .collect()
}

/// The day of a yearly change: `BYDAY=-1SU` (last Sunday), `BYDAY=2SU`, or
/// `BYDAY=SU` with a list of days of the month.
fn day_in(
    year: i32,
    month: u32,
    by_day: Option<&str>,
    month_days: Option<&str>,
    start: NaiveDateTime,
) -> Option<NaiveDate> {
    let numbers = month_days.map(|d| d.split(',').filter_map(|n| n.parse::<u32>().ok()));
    let Some(by_day) = by_day else {
        return NaiveDate::from_ymd_opt(year, month, numbers.and_then(|mut n| n.next()).unwrap_or(start.day()));
    };
    let (number, name) = by_day.split_at_checked(by_day.len().checked_sub(2)?)?;
    let weekday = match name {
        "MO" => Weekday::Mon,
        "TU" => Weekday::Tue,
        "WE" => Weekday::Wed,
        "TH" => Weekday::Thu,
        "FR" => Weekday::Fri,
        "SA" => Weekday::Sat,
        "SU" => Weekday::Sun,
        _ => return None,
    };
    if let Some(mut days) = numbers {
        return days.find_map(|d| NaiveDate::from_ymd_opt(year, month, d).filter(|d| d.weekday() == weekday));
    }
    let number: i32 = if number.is_empty() { 1 } else { number.parse().ok()? };
    if number > 0 {
        return NaiveDate::from_weekday_of_month_opt(year, month, weekday, u8::try_from(number).ok()?);
    }
    // Counted from the end: -1 is the last one.
    let back = u32::try_from(number.checked_neg()?.checked_sub(1)?).ok()?;
    (1..=5u8)
        .rev()
        .filter_map(|n| NaiveDate::from_weekday_of_month_opt(year, month, weekday, n))
        .nth(usize::try_from(back).ok()?)
}
