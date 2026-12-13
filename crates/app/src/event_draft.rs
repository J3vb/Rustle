//! What the event form holds, as plain text, and turning it into an event.
//! No GPUI types, so it is tested with plain unit tests.

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, Timelike, Utc};
use rustle_calendar::{DisplayZone, EventFields, Occurrence, When};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FormValues {
    pub title: String,
    pub start_date: String,
    pub start_time: String,
    pub end_date: String,
    pub end_time: String,
    pub all_day: bool,
    pub location: String,
    pub notes: String,
}

pub fn show_date(d: NaiveDate) -> String {
    d.format("%d/%m/%Y").to_string()
}

pub fn show_time(t: NaiveTime) -> String {
    t.format("%H:%M").to_string()
}

/// `15/12/2026`, `15-12-2026`, `15.12.2026`, `2026-12-15`, or `15/12` (this
/// year, from `today`).
pub fn parse_date(s: &str, today: NaiveDate) -> Option<NaiveDate> {
    let s = s.trim();
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return Some(d);
    }
    let parts: Vec<&str> = s.split(['/', '-', '.']).map(str::trim).collect();
    let num = |p: &str| p.parse::<u32>().ok();
    match parts.as_slice() {
        [d, m] => NaiveDate::from_ymd_opt(today.year(), num(m)?, num(d)?),
        [d, m, y] => {
            let y = num(y)? as i32;
            let y = if y < 100 { 2000 + y } else { y };
            NaiveDate::from_ymd_opt(y, num(m)?, num(d)?)
        }
        _ => None,
    }
}

/// `9`, `09:30`, `9.30`, `9u30`, `0930`.
pub fn parse_time(s: &str) -> Option<NaiveTime> {
    let s = s.trim().to_ascii_lowercase();
    let (h, m) = match s.split_once([':', '.', 'u', 'h']) {
        Some((h, m)) => (h.to_string(), if m.is_empty() { "0".to_string() } else { m.to_string() }),
        None if s.len() == 4 => (s[..2].to_string(), s[2..].to_string()),
        None if s.len() == 3 => (s[..1].to_string(), s[1..].to_string()),
        None => (s.clone(), "0".to_string()),
    };
    NaiveTime::from_hms_opt(h.trim().parse().ok()?, m.trim().parse().ok()?, 0)
}

impl FormValues {
    /// A new one-hour event on `day`: at the next full hour when that is
    /// today, else at 9:00.
    pub fn for_new(day: NaiveDate, now: NaiveDateTime) -> Self {
        let start_hour = if day == now.date() && now.hour() < 23 { now.hour() + 1 } else { 9 };
        Self::for_new_at(day, start_hour)
    }

    /// A new one-hour event on `day` that starts at `hour`.
    pub fn for_new_at(day: NaiveDate, hour: u32) -> Self {
        let start = day.and_hms_opt(hour.min(23), 0, 0).expect("valid hour");
        let end = start + Duration::hours(1);
        Self {
            start_date: show_date(start.date()),
            start_time: show_time(start.time()),
            end_date: show_date(end.date()),
            end_time: show_time(end.time()),
            ..Default::default()
        }
    }

    pub fn for_event(o: &Occurrence) -> Self {
        // All-day events end on the morning after their last day.
        let last_day =
            if o.all_day && o.end.date() > o.start.date() { o.end.date() - Duration::days(1) } else { o.end.date() };
        Self {
            title: o.summary.clone(),
            start_date: show_date(o.start.date()),
            start_time: show_time(o.start.time()),
            end_date: show_date(last_day),
            end_time: show_time(o.end.time()),
            all_day: o.all_day,
            location: o.location.clone(),
            notes: o.description.clone(),
        }
    }

    /// The event to save, or what to tell the user.
    pub fn to_fields(&self, zone: &DisplayZone, today: NaiveDate) -> Result<EventFields, String> {
        const DATE_HELP: &str = "use day/month/year, like 15/12/2026";
        let title = self.title.trim();
        if title.is_empty() {
            return Err("Give the event a title.".into());
        }
        let start_date =
            parse_date(&self.start_date, today).ok_or_else(|| format!("Start date not understood: {DATE_HELP}."))?;
        let end_date = if self.end_date.trim().is_empty() {
            start_date
        } else {
            parse_date(&self.end_date, today).ok_or_else(|| format!("End date not understood: {DATE_HELP}."))?
        };
        let when = if self.all_day {
            if end_date < start_date {
                return Err("The event ends before it starts.".into());
            }
            When::AllDay { start: start_date, end: end_date + Duration::days(1) }
        } else {
            let start_time =
                parse_time(&self.start_time).ok_or("Start time not understood: use hours:minutes, like 14:30.")?;
            let end_time =
                parse_time(&self.end_time).ok_or("End time not understood: use hours:minutes, like 15:30.")?;
            let utc = |t: NaiveDateTime| zone.to_utc(t).ok_or("That time doesn't exist (the clocks change then).");
            let start = utc(start_date.and_time(start_time))?;
            let end = utc(end_date.and_time(end_time))?;
            if end < start {
                return Err("The event ends before it starts.".into());
            }
            When::Timed { start, end }
        };
        Ok(EventFields {
            summary: title.to_string(),
            location: self.location.trim().to_string(),
            description: self.notes.trim_end().to_string(),
            when,
        })
    }
}

/// Now, in the display zone.
pub fn now_in(zone: &DisplayZone) -> NaiveDateTime {
    match zone {
        DisplayZone::Local => chrono::Local::now().naive_local(),
        DisplayZone::Zone(z) => Utc::now().with_timezone(z).naive_local(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    const BRUSSELS: DisplayZone = DisplayZone::Zone(chrono_tz::Europe::Brussels);

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn dates_and_times_the_way_people_type_them() {
        let today = d(2026, 12, 12);
        for s in ["15/12/2026", "15-12-2026", "15.12.2026", "2026-12-15", "15/12", "15/12/26", " 15/12/2026 "] {
            assert_eq!(parse_date(s, today), Some(d(2026, 12, 15)), "{s}");
        }
        assert_eq!(parse_date("31/02/2026", today), None);
        assert_eq!(parse_date("tomorrow", today), None);
        let t = |h, m| NaiveTime::from_hms_opt(h, m, 0);
        for (s, want) in [
            ("9", t(9, 0)),
            ("09:30", t(9, 30)),
            ("9.30", t(9, 30)),
            ("9u30", t(9, 30)),
            ("0930", t(9, 30)),
            ("930", t(9, 30)),
            ("14h", t(14, 0)),
        ] {
            assert_eq!(parse_time(s), want, "{s}");
        }
        assert_eq!(parse_time("25:00"), None);
        assert_eq!(parse_time("noon"), None);
    }

    #[test]
    fn new_event_starts_at_the_next_hour_today_or_nine_otherwise() {
        let now = d(2026, 12, 12).and_hms_opt(14, 20, 0).unwrap();
        let today = FormValues::for_new(d(2026, 12, 12), now);
        assert_eq!((today.start_time.as_str(), today.end_time.as_str()), ("15:00", "16:00"));
        let later = FormValues::for_new(d(2026, 12, 20), now);
        assert_eq!((later.start_date.as_str(), later.start_time.as_str()), ("20/12/2026", "09:00"));
        let late = FormValues::for_new(d(2026, 12, 12), d(2026, 12, 12).and_hms_opt(22, 10, 0).unwrap());
        assert_eq!(
            (late.start_time.as_str(), late.end_date.as_str(), late.end_time.as_str()),
            ("23:00", "13/12/2026", "00:00")
        );
    }

    #[test]
    fn times_are_read_in_the_calendar_zone() {
        let mut v = FormValues::for_new(d(2026, 12, 15), d(2026, 12, 12).and_hms_opt(8, 0, 0).unwrap());
        v.title = "Lunch".into();
        v.start_time = "12".into();
        v.end_time = "13:30".into();
        let f = v.to_fields(&BRUSSELS, d(2026, 12, 12)).unwrap();
        assert_eq!(
            f.when,
            When::Timed {
                start: Utc.with_ymd_and_hms(2026, 12, 15, 11, 0, 0).unwrap(),
                end: Utc.with_ymd_and_hms(2026, 12, 15, 12, 30, 0).unwrap(),
            },
            "Brussels is UTC+1 in winter"
        );
    }

    #[test]
    fn all_day_events_include_their_last_day() {
        let v = FormValues {
            title: "Holiday".into(),
            start_date: "24/12/2026".into(),
            end_date: "26/12/2026".into(),
            all_day: true,
            ..Default::default()
        };
        let f = v.to_fields(&BRUSSELS, d(2026, 12, 12)).unwrap();
        assert_eq!(f.when, When::AllDay { start: d(2026, 12, 24), end: d(2026, 12, 27) });
    }

    #[test]
    fn an_event_round_trips_through_the_form() {
        let o = Occurrence {
            uid: "2".into(),
            summary: "Holiday".into(),
            location: "Home".into(),
            description: "Line one\nLine two".into(),
            start: d(2026, 12, 24).and_hms_opt(0, 0, 0).unwrap(),
            end: d(2026, 12, 27).and_hms_opt(0, 0, 0).unwrap(),
            all_day: true,
            reminders: Vec::new(),
        };
        let v = FormValues::for_event(&o);
        assert_eq!((v.start_date.as_str(), v.end_date.as_str()), ("24/12/2026", "26/12/2026"));
        let f = v.to_fields(&BRUSSELS, d(2026, 12, 12)).unwrap();
        assert_eq!(f.when, When::AllDay { start: d(2026, 12, 24), end: d(2026, 12, 27) });
        assert_eq!(f.description, "Line one\nLine two");
    }

    #[test]
    fn mistakes_get_a_plain_message() {
        let today = d(2026, 12, 12);
        let ok = FormValues {
            title: "x".into(),
            ..FormValues::for_new(d(2026, 12, 15), today.and_hms_opt(8, 0, 0).unwrap())
        };
        assert!(ok.to_fields(&BRUSSELS, today).is_ok());
        let err = |v: FormValues| v.to_fields(&BRUSSELS, today).unwrap_err();
        assert!(err(FormValues { title: " ".into(), ..ok.clone() }).contains("title"));
        assert!(err(FormValues { start_date: "soon".into(), ..ok.clone() }).contains("Start date"));
        assert!(err(FormValues { end_time: "late".into(), ..ok.clone() }).contains("End time"));
        assert!(err(FormValues { end_time: "08:00".into(), ..ok.clone() }).contains("ends before"));
        // 29 March 2026, 2:30 does not exist in Brussels.
        let gap = FormValues {
            start_date: "29/03/2026".into(),
            end_date: "29/03/2026".into(),
            start_time: "2:30".into(),
            end_time: "4:00".into(),
            ..ok.clone()
        };
        assert!(err(gap).contains("doesn't exist"));
    }
}
