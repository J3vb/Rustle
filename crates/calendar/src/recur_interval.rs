//! Parse RRULEs and expand large intervals with checked date arithmetic.

use std::collections::{BTreeSet, HashSet};

use chrono::{DateTime, Datelike, Duration, Months, NaiveDateTime, TimeZone};
use rrule::{Frequency, RRule, Tz as RTz, Unvalidated};

use super::{Frame, MAX_STEPS, Selection, parse_until, rule_dates};

const CHECKED_INTERVAL_THRESHOLD: i64 = 10_000;

pub(super) struct RepeatRule {
    parsed: RRule<Unvalidated>,
    pub(super) until: Option<DateTime<RTz>>,
    interval: i64,
    simple: bool,
}

impl RepeatRule {
    pub(super) fn parse(rule: &str, frame: Frame) -> Result<Self, String> {
        let mut until = None;
        let mut interval = 1;
        let mut simple = true;
        let mut kept = Vec::new();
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
                _ => {
                    simple = false;
                    kept.push(part);
                }
            }
        }
        let parsed = kept.join(";").parse().map_err(|e: rrule::RRuleError| e.to_string())?;
        Ok(Self { parsed, until, interval: i64::from(interval), simple })
    }

    pub(super) fn dates(
        self,
        start: DateTime<RTz>,
        windows: &[(DateTime<RTz>, DateTime<RTz>)],
        until: DateTime<RTz>,
        selection: Selection,
        exdates: &HashSet<DateTime<RTz>>,
    ) -> Result<(BTreeSet<DateTime<RTz>>, bool), String> {
        let freq = self.parsed.get_freq();
        let count = self.parsed.get_count().unwrap_or(u32::MAX);
        let set = self.parsed.build(start).map_err(|e| e.to_string())?;
        // The library adds the current month before converting to u16.
        let monthly_padding = if freq == Frequency::Monthly { 12 } else { 0 };
        let library_max = i64::from(u16::MAX) - monthly_padding;
        if self.interval <= CHECKED_INTERVAL_THRESHOLD || (!self.simple && self.interval <= library_max) {
            // The library bounds work inside next(). The caller also caps yielded dates.
            let set = exdates.iter().fold(set.limit(), |set, &date| set.exdate(date));
            return Ok(rule_dates(set.into_iter(), windows, until, selection));
        }
        if !self.simple {
            let initial = (count != 0 && !exdates.contains(&start)).then_some(start);
            let (dates, _) = rule_dates(initial.into_iter(), windows, until, selection);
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
                    // Month arithmetic clamps invalid dates. Skip them and gaps in the local clock.
                    if matches!(step, Step::Months(_)) && local.day() != local_start.day() {
                        continue;
                    }
                    let Some(date) = start.timezone().from_local_datetime(&local).earliest() else { continue };
                    date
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
        let (dates, truncated) = rule_dates(dates, windows, until, selection);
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
