//! Parse RRULEs and expand large intervals with checked date arithmetic.

use std::collections::{BTreeSet, HashSet};

use chrono::{DateTime, Datelike, Duration, Months, NaiveDateTime, TimeZone};
use rrule::{Frequency, RRule, Tz as RTz, Unvalidated};

use super::{Frame, MAX_STEPS, Round, parse_until, resolve_local_in_zone, rule_dates};

const CHECKED_INTERVAL_THRESHOLD: i64 = 10_000;

/// The most times one step of a rule may hold. The repeat library works out a whole
/// year, month, week or day in one go: a yearly rule that names every hour, minute and
/// second asks for 31 million times before the first one comes out.
const MAX_TIMES_A_STEP: usize = 100_000;

/// For each day it looks at, the library tries every second or minute of the rule until one
/// has the hour, minute and second that the rule names. With days that never come it looks
/// at a hundred thousand of them in one go, and nothing can stop it: up to 9 seconds. Every
/// five minutes is 288 steps. For an hourly rule it works out all minutes and seconds the rule
/// names instead.
const MAX_STEPS_A_DAY: u32 = 300;

fn steps_a_day(freq: Frequency, interval: i32, times: usize) -> u32 {
    let day: u32 = match freq {
        Frequency::Secondly => 86_400,
        Frequency::Minutely => 1_440,
        Frequency::Hourly => return u32::try_from(times).unwrap_or(u32::MAX),
        _ => return 1,
    };
    // The same time of day comes back after this many steps.
    let (mut a, mut b) = (day, interval.unsigned_abs());
    while b != 0 {
        (a, b) = (b, a % b);
    }
    day / a
}

pub(super) struct RepeatRule {
    parsed: RRule<Unvalidated>,
    pub(super) until: Option<DateTime<RTz>>,
    interval: i64,
    simple: bool,
}

impl RepeatRule {
    pub(super) fn parse(rule: &str, frame: Frame) -> Result<Self, String> {
        // The repeat library cuts day names by bytes: `BYDAY=€` ended the program.
        if !rule.is_ascii() {
            return Err("letters a repeat rule cannot hold".to_string());
        }
        let mut until = None;
        let mut interval = 1;
        let mut simple = true;
        let mut kept = Vec::new();
        let mut times_a_day = 1usize;
        let (mut names_times, mut names_days) = (false, false);
        for part in rule.split(';').filter(|part| !part.is_empty()) {
            let Some((key, value)) = part.split_once('=') else {
                kept.push(part);
                continue;
            };
            match key.to_ascii_uppercase().as_str() {
                // Apply UNTIL in the event frame independently of the library's zone rules.
                "UNTIL" => until = Some(parse_until(value, frame).ok_or_else(|| "invalid UNTIL".to_string())?),
                "INTERVAL" => {
                    interval = value
                        .trim()
                        .parse::<i32>()
                        .ok()
                        .filter(|&n| n > 0)
                        .ok_or_else(|| "INTERVAL out of range".to_string())?;
                    if u16::try_from(interval).is_ok() {
                        kept.push(part);
                    } else {
                        // Validate the remaining properties with the dependency, then use the real interval here.
                        kept.push("INTERVAL=1");
                    }
                }
                "FREQ" | "COUNT" | "WKST" => kept.push(part),
                key => {
                    if matches!(key, "BYHOUR" | "BYMINUTE" | "BYSECOND") {
                        times_a_day = times_a_day.saturating_mul(value.split(',').count());
                        names_times = true;
                    } else if key != "BYDAY" {
                        // A day of the week always comes, within a week.
                        names_days = true;
                    }
                    simple = false;
                    kept.push(part);
                }
            }
        }
        let parsed: RRule<Unvalidated> = kept.join(";").parse().map_err(|e: rrule::RRuleError| e.to_string())?;
        let days = match parsed.get_freq() {
            Frequency::Yearly => 366,
            Frequency::Monthly => 31,
            Frequency::Weekly => 7,
            _ => 1,
        };
        if times_a_day.saturating_mul(days) > MAX_TIMES_A_STEP {
            return Err("more times in one step than a calendar can show".to_string());
        }
        let steps = steps_a_day(parsed.get_freq(), interval, times_a_day);
        if names_times && names_days && steps > MAX_STEPS_A_DAY {
            return Err("too many steps for each day it looks at".to_string());
        }
        Ok(Self { parsed, until, interval: i64::from(interval), simple })
    }

    pub(super) fn dates(
        self,
        start: DateTime<RTz>,
        windows: &[(DateTime<RTz>, DateTime<RTz>)],
        until: DateTime<RTz>,
        round: &Round,
        exdates: &HashSet<DateTime<RTz>>,
    ) -> Result<(BTreeSet<DateTime<RTz>>, bool), String> {
        let freq = self.parsed.get_freq();
        let count = self.parsed.get_count().unwrap_or(u32::MAX);
        // The library loses a time that falls in a jump of the clock at midnight. So it
        // counts on a clock without jumps, and each time is read in the zone afterwards.
        let zone = start.timezone();
        let utc = RTz::Tz(chrono_tz::UTC);
        let clock_start = utc.from_utc_datetime(&start.naive_local());
        let set = self.parsed.build(clock_start).map_err(|e| e.to_string())?;
        // The library adds the current month before converting to u16.
        let monthly_padding = if freq == Frequency::Monthly { 12 } else { 0 };
        let library_max = i64::from(u16::MAX) - monthly_padding;
        if self.interval <= CHECKED_INTERVAL_THRESHOLD || (!self.simple && self.interval <= library_max) {
            // The library bounds work inside next(). The caller also caps yielded dates.
            let mut times = set.limit().into_iter();
            let mut left = usize::try_from(count).unwrap_or(usize::MAX);
            // UTC never jumps: spare a calendar of such events the second look.
            let (jumps, skips) = (zone != utc, !exdates.is_empty());
            let dates = std::iter::from_fn(|| {
                loop {
                    let Some(time) = times.next() else {
                        if left > 0 {
                            round.searched_in_vain();
                        }
                        return None;
                    };
                    left = left.saturating_sub(1);
                    let date = if jumps { resolve_local_in_zone(time.naive_utc(), zone) } else { time };
                    if !(skips && exdates.contains(&date)) {
                        return Some(date);
                    }
                }
            });
            return Ok(rule_dates(dates, windows, until, round));
        }
        if !self.simple {
            let initial = (count != 0 && !exdates.contains(&start)).then_some(start);
            let (dates, _) = rule_dates(initial.into_iter(), windows, until, round);
            return Ok((dates, count > 1 && start < until));
        }

        let step = Step::new(freq, self.interval);
        let mut indices = 0..MAX_STEPS as i64;
        let mut remaining = count;
        let mut limited = false;
        let local_start = start.naive_local();
        // A local clock can be ahead of UTC. Bound even candidates that won't resolve to a date.
        let latest_local = until.naive_utc().checked_add_signed(Duration::days(1)).unwrap_or(NaiveDateTime::MAX);
        let dates = std::iter::from_fn(|| {
            while remaining != 0 {
                let Some(index) = indices.next() else {
                    limited = true;
                    return None;
                };
                let date = if index == 0 {
                    start
                } else {
                    let local = step.at(local_start, index)?;
                    if local > latest_local {
                        return None;
                    }
                    // Month arithmetic clamps invalid dates. Skip those, but count a shifted time in a gap.
                    if matches!(step, Step::Months(_)) && local.day() != local_start.day() {
                        continue;
                    }
                    resolve_local_in_zone(local, start.timezone())
                };
                if date > until {
                    return None;
                }
                // A valid instance counts toward COUNT even when EXDATE hides it.
                remaining -= 1;
                if !exdates.contains(&date) {
                    return Some(date);
                }
            }
            None
        });
        let (dates, truncated) = rule_dates(dates, windows, until, round);
        Ok((dates, truncated || limited))
    }
}

enum Step {
    Seconds(i64),
    Months(i64),
}

impl Step {
    fn new(freq: Frequency, interval: i64) -> Self {
        match freq {
            Frequency::Secondly => Self::Seconds(interval),
            Frequency::Minutely => Self::Seconds(interval * 60),
            Frequency::Hourly => Self::Seconds(interval * 3_600),
            Frequency::Daily => Self::Seconds(interval * 86_400),
            Frequency::Weekly => Self::Seconds(interval * 604_800),
            Frequency::Monthly => Self::Months(interval),
            Frequency::Yearly => Self::Months(interval * 12),
        }
    }

    fn at(&self, start: NaiveDateTime, index: i64) -> Option<NaiveDateTime> {
        match self {
            Self::Seconds(seconds) => start.checked_add_signed(Duration::try_seconds(seconds.checked_mul(index)?)?),
            Self::Months(months) => {
                let offset = u32::try_from(months.checked_mul(index)?).ok()?;
                start.checked_add_months(Months::new(offset))
            }
        }
    }
}
