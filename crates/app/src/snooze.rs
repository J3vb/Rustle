//! When snoozed mail comes back: the choices of the Snooze menu. No drawing.

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike, Weekday};

/// Mornings start here.
const MORNING: u32 = 8;
/// "Later today" is not offered after this hour.
const LAST_LATER: u32 = 20;

/// One line of the Snooze menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub label: &'static str,
    pub at: NaiveDateTime,
}

fn morning(day: NaiveDate) -> NaiveDateTime {
    day.and_time(NaiveTime::from_hms_opt(MORNING, 0, 0).expect("valid hour"))
}

/// The choices for `now` (local time), soonest first.
pub fn choices(now: NaiveDateTime) -> Vec<Choice> {
    let mut out = Vec::new();
    // Three hours on, at the full hour after that.
    let later = now + Duration::hours(3);
    let later = later.date().and_hms_opt(later.hour(), 0, 0).expect("valid hour") + Duration::hours(1);
    if later.date() == now.date() && later.hour() <= LAST_LATER {
        out.push(Choice { label: "Later today", at: later });
    }
    let today = now.date();
    out.push(Choice { label: "Tomorrow", at: morning(today + Duration::days(1)) });
    let to_saturday = (Weekday::Sat.num_days_from_monday() + 7 - today.weekday().num_days_from_monday()) % 7;
    if (2..=5).contains(&to_saturday) {
        out.push(Choice { label: "This weekend", at: morning(today + Duration::days(i64::from(to_saturday))) });
    }
    let to_monday = 7 - today.weekday().num_days_from_monday();
    let next_week = morning(today + Duration::days(i64::from(to_monday)));
    // On Sunday next week is tomorrow: one line is enough.
    if out.iter().all(|c| c.at != next_week) {
        out.push(Choice { label: "Next week", at: next_week });
    }
    out
}

/// A local time as Unix seconds. A time that does not exist (clock change) takes the next one that does.
pub fn to_unix(at: NaiveDateTime) -> i64 {
    Local
        .from_local_datetime(&at)
        .earliest()
        .or_else(|| Local.from_local_datetime(&(at + Duration::hours(1))).earliest())
        .map_or_else(|| at.and_utc().timestamp(), |t| t.timestamp())
}

/// Unix seconds as local time.
pub fn from_unix(t: i64) -> NaiveDateTime {
    Local.timestamp_opt(t, 0).single().map_or_else(|| chrono::DateTime::UNIX_EPOCH.naive_utc(), |d| d.naive_local())
}

/// "Tomorrow 08:00", "Saturday 08:00", "Mon 22 Dec 08:00": when a mail comes back, seen from `now`.
pub fn when(at: NaiveDateTime, now: NaiveDateTime) -> String {
    let time = at.format("%H:%M");
    let days = (at.date() - now.date()).num_days();
    match days {
        ..=0 => format!("Today {time}"),
        1 => format!("Tomorrow {time}"),
        2..=6 => format!("{} {time}", at.format("%A")),
        _ => format!("{} {time}", at.format("%a %-d %b")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, m, d).unwrap().and_hms_opt(h, min, 0).unwrap()
    }

    fn labels(now: NaiveDateTime) -> Vec<(&'static str, NaiveDateTime)> {
        choices(now).into_iter().map(|c| (c.label, c.at)).collect()
    }

    #[test]
    fn a_tuesday_morning_offers_all_four() {
        // 15 Dec 2026 is a Tuesday.
        assert_eq!(
            labels(at(2026, 12, 15, 9, 20)),
            vec![
                ("Later today", at(2026, 12, 15, 13, 0)),
                ("Tomorrow", at(2026, 12, 16, 8, 0)),
                ("This weekend", at(2026, 12, 19, 8, 0)),
                ("Next week", at(2026, 12, 21, 8, 0)),
            ]
        );
    }

    #[test]
    fn late_friday_and_sunday() {
        // Friday evening: no "later today", and tomorrow already is the weekend.
        assert_eq!(
            labels(at(2026, 12, 18, 19, 0)),
            vec![("Tomorrow", at(2026, 12, 19, 8, 0)), ("Next week", at(2026, 12, 21, 8, 0))]
        );
        // Sunday: next week is tomorrow, shown once.
        assert_eq!(
            labels(at(2026, 12, 20, 10, 0)),
            vec![("Later today", at(2026, 12, 20, 14, 0)), ("Tomorrow", at(2026, 12, 21, 8, 0))]
        );
        // Near midnight "later" would be tomorrow: not offered.
        assert_eq!(labels(at(2026, 12, 15, 23, 30))[0].0, "Tomorrow");
    }

    #[test]
    fn when_reads_short() {
        let now = at(2026, 12, 15, 9, 0);
        assert_eq!(when(at(2026, 12, 15, 13, 0), now), "Today 13:00");
        assert_eq!(when(at(2026, 12, 16, 8, 0), now), "Tomorrow 08:00");
        assert_eq!(when(at(2026, 12, 19, 8, 0), now), "Saturday 08:00");
        assert_eq!(when(at(2026, 12, 28, 8, 0), now), "Mon 28 Dec 08:00");
    }

    #[test]
    fn unix_and_back() {
        let t = at(2026, 12, 16, 8, 0);
        assert_eq!(from_unix(to_unix(t)), t);
    }
}
