//! What the event form holds, as plain text, and turning it into an event.
//! No GPUI types, so it is tested with plain unit tests.

use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, Timelike, Utc};
use rustle_calendar::{DisplayZone, EventFields, Occurrence, ReminderChoice, When};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FormValues {
    pub title: String,
    pub start_date: String,
    pub start_time: String,
    pub end_date: String,
    pub end_time: String,
    pub all_day: bool,
    /// Repeating events need their nominal day trigger on every occurrence.
    pub repeats: bool,
    pub location: String,
    pub notes: String,
    /// Minutes before the start; `None` is no reminder.
    pub reminder: Option<u32>,
    /// What the event had when the form opened. `None` for a new event.
    /// A day before can require a new elapsed time after moving an event.
    pub reminder_was: Option<Option<u32>>,
    /// A provider's exact interval must survive a move, even at 1,440 minutes.
    pub exact_reminder: bool,
    /// Preserve seconds on untouched endpoints and the UTC offset within a repeated hour.
    pub original_utc: Option<(DateTime<Utc>, DateTime<Utc>)>,
    /// Moving a floating appointment writes UTC and needs the clock its day alarms were using.
    pub original_floating: Option<(NaiveDateTime, NaiveDateTime)>,
}

/// The choices the form offers, in minutes before the start.
pub const REMINDER_CHOICES: [u32; 6] = [0, 5, 15, 30, 60, 1440];

/// "At the start", "15 minutes before", "1 hour before", "2 days before".
pub fn reminder_label(minutes: u32) -> String {
    let count = |n: u32, unit: &str| format!("{n} {unit}{} before", if n == 1 { "" } else { "s" });
    match minutes {
        0 => "At the start".to_string(),
        m if m.is_multiple_of(1440) => count(m / 1440, "day"),
        m if m.is_multiple_of(60) => count(m / 60, "hour"),
        m => count(m, "minute"),
    }
}

/// The reminder closest to the start, as minutes before it.
fn reminder_of(o: &Occurrence) -> Option<u32> {
    let at = o.reminders.iter().filter(|r| **r <= o.start).max()?;
    u32::try_from((o.start - *at).num_minutes()).ok()
}

pub fn show_date(d: NaiveDate) -> String {
    d.format("%d/%m/%Y").to_string()
}

pub fn show_time(t: NaiveTime) -> String {
    t.format("%H:%M").to_string()
}

/// `15/12/2026`, `15-12-2026`, `15.12.2026`, `15/12/26`, `2026-12-15`, or `15/12` (this
/// year from `today`, or the next when that day is more than 60 days back).
pub fn parse_date(s: &str, today: NaiveDate) -> Option<NaiveDate> {
    read_date(s, today, today.year())
}

/// An end date. Without a year it goes with `start`: the first such day from 60 days before
/// the start on, so "2/1" after "30/12" is in the next year.
fn parse_end_date(s: &str, start: NaiveDate) -> Option<NaiveDate> {
    read_date(s, start, start.year() - 1)
}

/// Without a year: the first one from `first_year` on that is at most 60 days before `anchor`.
fn read_date(s: &str, anchor: NaiveDate, first_year: i32) -> Option<NaiveDate> {
    let s = s.trim();
    // Year first only with the year in full: `24-12-26` is 24 December.
    if s.split('-').next().is_some_and(|year| year.len() == 4)
        && let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d")
    {
        return (1..=9999).contains(&d.year()).then_some(d);
    }
    let parts: Vec<&str> = s.split(['/', '-', '.']).map(str::trim).collect();
    let num = |p: &str| p.parse::<u32>().ok();
    match parts.as_slice() {
        [d, m] => {
            let (d, m) = (num(d)?, num(m)?);
            (first_year..=anchor.year() + 1)
                .filter_map(|y| NaiveDate::from_ymd_opt(y, m, d))
                .find(|date| anchor - *date <= Duration::days(60))
        }
        [d, m, y] => {
            let y_num = i32::try_from(num(y)?).ok()?;
            let year = match y.len() {
                1 | 2 => 2000 + y_num,
                4 => y_num,
                _ => return None,
            };
            if !(1..=9999).contains(&year) {
                return None;
            }
            NaiveDate::from_ymd_opt(year, num(m)?, num(d)?)
        }
        _ => None,
    }
}

/// `9`, `09:30`, `9.30`, `9u30`, `0930`.
pub fn parse_time(s: &str) -> Option<NaiveTime> {
    let s = s.trim().to_ascii_lowercase();
    let all_digits = s.bytes().all(|b| b.is_ascii_digit());
    let (h, m) = match s.split_once([':', '.', 'u', 'h']) {
        Some((h, m)) => (h.to_string(), if m.is_empty() { "0".to_string() } else { m.to_string() }),
        None if all_digits && s.len() == 4 => (s[..2].to_string(), s[2..].to_string()),
        None if all_digits && s.len() == 3 => (s[..1].to_string(), s[1..].to_string()),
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
        let reminder = o.exact_reminder_minutes.or_else(|| reminder_of(o));
        Self {
            title: o.summary.clone(),
            start_date: show_date(o.start.date()),
            start_time: show_time(o.start.time()),
            end_date: show_date(last_day),
            end_time: show_time(o.end.time()),
            all_day: o.all_day,
            repeats: false,
            location: o.location.clone(),
            notes: o.description.clone(),
            reminder,
            reminder_was: Some(reminder),
            exact_reminder: o.exact_reminder_minutes.is_some(),
            original_utc: o.utc_bounds,
            original_floating: (o.utc_bounds.is_none() && !o.all_day).then_some((o.start, o.end)),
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
            parse_end_date(&self.end_date, start_date)
                .ok_or_else(|| format!("End date not understood: {DATE_HELP}."))?
        };
        let when = if self.all_day {
            if end_date < start_date {
                return Err("The event ends before it starts.".into());
            }
            let end = end_date.checked_add_days(chrono::Days::new(1)).ok_or("End date is out of range.")?;
            When::AllDay { start: start_date, end }
        } else {
            let start_time =
                parse_time(&self.start_time).ok_or("Start time not understood: use hours:minutes, like 14:30.")?;
            let end_time =
                parse_time(&self.end_time).ok_or("End time not understood: use hours:minutes, like 15:30.")?;
            let utc = |t: NaiveDateTime, original: Option<DateTime<Utc>>| {
                original
                    .and_then(|old| {
                        let shown = zone.show(old);
                        if shown.date() != t.date() {
                            return None;
                        }
                        if show_time(shown.time()) == show_time(t.time()) {
                            return Some(old);
                        }
                        // Try the same offset first. Crossing a clock change can invalidate
                        // it, in which case resolve the new wall time normally.
                        old.checked_add_signed(t - shown).filter(|candidate| zone.show(*candidate) == t)
                    })
                    .or_else(|| zone.to_utc(t))
                    .ok_or("That time doesn't exist (the clocks change then).")
            };
            let start = utc(start_date.and_time(start_time), self.original_utc.map(|(s, _)| s))?;
            let end = utc(end_date.and_time(end_time), self.original_utc.map(|(_, e)| e))?;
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
            reminder: self.reminder_choice(when, zone),
        })
    }

    fn reminder_choice(&self, when: When, zone: &DisplayZone) -> ReminderChoice {
        let unchanged = self.reminder_was == Some(self.reminder);
        if unchanged && self.exact_reminder {
            return ReminderChoice::Keep;
        }
        // Untouched alarms still need their calendar days when floating times are saved in UTC.
        if unchanged
            && let Some(original) = self.original_floating
            && let When::Timed { start, end } = when
            && (zone.show(start), zone.show(end)) != original
        {
            return ReminderChoice::KeepFloating(*zone);
        }
        let Some(shown) = self.reminder else {
            return if unchanged { ReminderChoice::Keep } else { ReminderChoice::Off };
        };
        let minutes = self.reminder_before(when, zone, shown);
        if !unchanged {
            if matches!(when, When::Timed { .. }) && !self.repeats && shown > 0 && shown.is_multiple_of(1440) {
                return ReminderChoice::BeforeDays { days: shown / 1440, minutes, zone: *zone };
            }
            return ReminderChoice::Before(minutes);
        }
        // Keep custom alarms intact. Only retime the displayed day reminder
        // if the move changed the number of minutes between local dates.
        if let Some((start, end)) = self.original_utc {
            let previous = self.reminder_before(When::Timed { start, end }, zone, shown);
            if previous != minutes {
                return ReminderChoice::MoveDay { previous, minutes };
            }
        }
        ReminderChoice::Keep
    }

    /// The form offers local days. A UTC event and Graph's minute field need
    /// the actual elapsed time between the two clock readings for this date.
    fn reminder_before(&self, when: When, zone: &DisplayZone, minutes: u32) -> u32 {
        if let When::Timed { start, .. } = when
            && !self.repeats
            && minutes > 0
            && minutes.is_multiple_of(1440)
            && let Some(at) = zone.shift_days(start, -i64::from(minutes / 1440))
            && let Ok(elapsed) = u32::try_from((start - at).num_minutes())
        {
            return elapsed;
        }
        minutes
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
    fn a_date_without_a_year_is_not_read_a_year_off() {
        use crate::compose_logic::parse_send_time;
        let today = d(2026, 12, 23);
        assert_eq!(parse_date("5/1", today), Some(d(2027, 1, 5)));
        assert_eq!(parse_date("15/12", today), Some(d(2026, 12, 15)));
        assert_eq!(parse_date("29/2", d(2027, 3, 1)), Some(d(2028, 2, 29)));
        let now = chrono_tz::Europe::Brussels.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap();
        for slip in ["23/12 09:00", "22/12 14:00", "1/11 08:00"] {
            let err = parse_send_time(slip, &now).unwrap_err();
            assert!(err.contains("passed"), "{slip}: {err}");
        }
        assert_eq!(parse_send_time("2/1 09:00", &now).unwrap().to_rfc3339(), "2027-01-02T09:00:00+01:00");
    }

    /// EVERYDAY-2: `24-12-26` was read year first and saved in the year 24.
    #[test]
    fn everyday2_a_short_year_is_never_read_as_the_year_first() {
        use crate::compose_logic::parse_send_time;
        let today = d(2026, 12, 23);
        for s in ["24-12-26", "24/12/26", "24.12.26", "2026-12-24"] {
            assert_eq!(parse_date(s, today), Some(d(2026, 12, 24)), "{s}");
        }
        assert_eq!(parse_date("5-1-27", today), Some(d(2027, 1, 5)));
        // A year of three digits is a typing slip, not the year 202.
        assert_eq!(parse_date("24-12-202", today), None);
        let now = chrono_tz::Europe::Brussels.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap();
        for s in ["24/12/26 14:00", "24-12-26 14:00", "24/12/2026 14:00", "2026-12-24 14:00"] {
            let at = parse_send_time(s, &now).map(|t| t.to_rfc3339());
            assert_eq!(at.as_deref(), Ok("2026-12-24T14:00:00+01:00"), "{s}");
        }
    }

    /// An all-day event typed into the two date boxes, as `(start, day after the end)`.
    fn days(start: &str, end: &str, today: NaiveDate) -> Result<(NaiveDate, NaiveDate), String> {
        let form = FormValues {
            title: "Holiday".into(),
            start_date: start.into(),
            end_date: end.into(),
            all_day: true,
            ..Default::default()
        };
        match form.to_fields(&BRUSSELS, today)?.when {
            When::AllDay { start, end } => Ok((start, end)),
            when => panic!("{when:?}"),
        }
    }

    #[test]
    fn a_day_more_than_sixty_days_back_is_next_year() {
        let today = d(2026, 12, 23);
        assert_eq!(parse_date("24/10", today), Some(d(2026, 10, 24)), "60 days back");
        assert_eq!(parse_date("23/10", today), Some(d(2027, 10, 23)), "61 days back");
        assert_eq!(parse_date("15/7", today), Some(d(2027, 7, 15)));
    }

    #[test]
    fn an_end_without_a_year_is_read_from_the_start() {
        let today = d(2026, 12, 23);
        assert_eq!(days("20/6", "5/7", today), Ok((d(2027, 6, 20), d(2027, 7, 6))));
        assert_eq!(days("30/12", "2/1", today), Ok((d(2026, 12, 30), d(2027, 1, 3))));
        assert_eq!(days("15/12/2027", "20/12", today), Ok((d(2027, 12, 15), d(2027, 12, 21))));
        assert_eq!(days("27/2/2028", "29/2", today), Ok((d(2028, 2, 27), d(2028, 3, 1))));
        // A few days before the start is a slip, also over new year.
        for (start, end) in [("20/6", "17/6"), ("2/1", "30/12"), ("20/6", "1/5")] {
            assert_eq!(days(start, end, today), Err("The event ends before it starts.".into()), "{start} {end}");
        }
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
    fn one_day_before_survives_saving_a_utc_event_on_both_clock_changes() {
        for (day, hours) in [(d(2026, 3, 29), 23), (d(2026, 10, 25), 25)] {
            let mut values = FormValues::for_new_at(day, 10);
            values.title = "Brussels".into();
            values.reminder = Some(1440);
            let fields = values.to_fields(&BRUSSELS, day).unwrap();
            assert_eq!(fields.reminder, ReminderChoice::BeforeDays { days: 1, minutes: hours * 60, zone: BRUSSELS });
            let ics = rustle_calendar::new_event_ics("day", &fields, Utc::now());
            let from = day.and_time(NaiveTime::MIN);
            let events = rustle_calendar::parse(&ics);
            let found = rustle_calendar::expand(&events, from, from + Duration::days(1), &BRUSSELS);
            let prior = day.pred_opt().unwrap().and_hms_opt(10, 0, 0).unwrap();
            assert_eq!(found[0].reminders, [prior]);
            assert_eq!(found[0].reminder_utc, [BRUSSELS.to_utc(prior)]);
            assert_eq!(FormValues::for_event(&found[0]).reminder, Some(1440));

            values.repeats = true;
            assert_eq!(values.to_fields(&BRUSSELS, day).unwrap().reminder, ReminderChoice::Before(1440));
        }
    }

    #[test]
    fn moving_an_event_keeps_its_day_reminder_at_the_same_clock_time_in_both_directions() {
        let normal = d(2026, 4, 4);
        let read = |ics: &str, day: NaiveDate| {
            let from = day.and_time(NaiveTime::MIN);
            let events = rustle_calendar::parse(ics);
            rustle_calendar::expand(&events, from, from + Duration::days(1), &BRUSSELS).remove(0)
        };
        for (change, hours) in [(d(2026, 3, 29), 23), (d(2026, 10, 25), 25)] {
            let mut values = FormValues::for_new_at(change, 10);
            values.title = "Brussels".into();
            values.reminder = Some(1440);
            let fields = values.to_fields(&BRUSSELS, change).unwrap();
            let mut ics = rustle_calendar::new_event_ics("day", &fields, Utc::now());
            for (from, to, elapsed) in [(change, normal, 1440), (normal, change, hours * 60)] {
                let mut form = FormValues::for_event(&read(&ics, from));
                assert_eq!(form.to_fields(&BRUSSELS, from).unwrap().reminder, ReminderChoice::Keep);
                form.start_date = show_date(to);
                form.end_date = show_date(to);
                let moved = form.to_fields(&BRUSSELS, from).unwrap();
                let graph = rustle_protocol::graph::event_json(&moved, true);
                assert_eq!(graph["reminderMinutesBeforeStart"], elapsed);
                ics = rustle_calendar::update_event_ics(&ics, &moved, true, Utc::now());
                let prior = to.pred_opt().unwrap().and_hms_opt(10, 0, 0).unwrap();
                assert_eq!(read(&ics, to).reminders, [prior]);
                let external = ics.replace("-//Rustle//Rustle//EN", "-//Other//Calendar//EN");
                assert_eq!(read(&external, to).reminder_utc, [BRUSSELS.to_utc(prior)]);
            }
        }
    }

    #[test]
    fn editing_a_zoned_day_alarm_keeps_its_clock_time_when_saved_as_utc() {
        for (day, minutes) in [(d(2026, 3, 29), 1380), (d(2026, 10, 25), 1500)] {
            let date = day.format("%Y%m%d");
            let ics = format!(
                "BEGIN:VCALENDAR\nPRODID:-//Other//Calendar//EN\nBEGIN:VEVENT\nUID:u\nSUMMARY:Late\n\
                 DTSTART;TZID=Europe/Brussels:{date}T100000\nDTEND;TZID=Europe/Brussels:{date}T120000\n\
                 BEGIN:VALARM\nACTION:DISPLAY\nDESCRIPTION:Custom\nTRIGGER;RELATED=START:-P1D\nEND:VALARM\n\
                 BEGIN:VALARM\nACTION:EMAIL\nTRIGGER:-P1D\nEND:VALARM\nEND:VEVENT\nEND:VCALENDAR"
            );
            let from = day.and_time(NaiveTime::MIN);
            let read = |s: &str| {
                let events = rustle_calendar::parse(s);
                rustle_calendar::expand(&events, from, from + Duration::days(1), &BRUSSELS).remove(0)
            };
            let mut values = FormValues::for_event(&read(&ics));
            assert_eq!(values.reminder, Some(1440));
            values.start_time = "11:00".into();
            let moved = values.to_fields(&BRUSSELS, day).unwrap();
            let saved = rustle_calendar::update_event_ics(&ics, &moved, true, Utc::now());
            assert!(saved.contains(&format!("DTSTART:{date}T")));
            assert!(saved.contains(&format!("DESCRIPTION:Custom\r\nTRIGGER;RELATED=START:-PT{minutes}M")));
            assert!(saved.contains("ACTION:EMAIL\r\nTRIGGER:-P1D"));
            let prior = day.pred_opt().unwrap().and_hms_opt(11, 0, 0).unwrap();
            assert_eq!(read(&saved).reminders, [prior]);
            assert_eq!(read(&saved).reminder_utc, [BRUSSELS.to_utc(prior)]);
        }
    }

    fn read_occurrence(ics: &str, date: NaiveDate) -> Occurrence {
        let from = date.and_time(NaiveTime::MIN);
        let events = rustle_calendar::parse(ics);
        rustle_calendar::expand(&events, from, from + Duration::days(1), &BRUSSELS).remove(0)
    }

    #[test]
    fn moving_a_graph_event_keeps_exact_minutes_through_both_clock_changes() {
        use rustle_protocol::graph::{event_json, event_to_ics};

        let normal = d(2026, 4, 4);
        for (day, target, minutes) in [
            (d(2026, 3, 29), normal, 1380),
            (d(2026, 10, 25), normal, 1500),
            (normal, d(2026, 3, 29), 1440),
            (normal, d(2026, 10, 25), 1440),
        ] {
            let at = |day: NaiveDate| day.and_hms_opt(11, 0, 0).unwrap();
            let start = BRUSSELS.to_utc(at(day)).unwrap();
            let end = start + Duration::hours(1);
            let mut original = serde_json::json!({
                "id": "appointment", "subject": "Visit",
                "start": {"dateTime": start.format("%Y-%m-%dT%H:%M:%S").to_string()},
                "end": {"dateTime": end.format("%Y-%m-%dT%H:%M:%S").to_string()},
                "isReminderOn": true, "reminderMinutesBeforeStart": minutes,
            });
            let ics = event_to_ics(&original).unwrap();
            let mut form = FormValues::for_event(&read_occurrence(&ics, day));
            assert_eq!(form.reminder, Some(minutes));
            form.start_date = show_date(target);
            form.end_date = show_date(target);
            let patch = event_json(&form.to_fields(&BRUSSELS, day).unwrap(), true);
            assert!(patch.get("isReminderOn").is_none());
            assert!(patch.get("reminderMinutesBeforeStart").is_none());
            original.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
            let moved = read_occurrence(&event_to_ics(&original).unwrap(), target);
            let prior = BRUSSELS.to_utc(at(target)).unwrap() - Duration::minutes(i64::from(minutes));
            assert_eq!(moved.start, at(target));
            assert_eq!(moved.reminder_utc, [Some(prior)]);

            form.reminder = Some(15);
            let patch = event_json(&form.to_fields(&BRUSSELS, day).unwrap(), true);
            assert_eq!(patch["reminderMinutesBeforeStart"], 15);
        }
    }

    #[test]
    fn moving_an_imported_floating_event_keeps_its_day_alarm_on_the_local_clock() {
        let ics = "BEGIN:VCALENDAR\nPRODID:-//Other//Calendar//EN\nBEGIN:VEVENT\nUID:u\nSUMMARY:Visit\n\
                   DTSTART:20260404T100000\nDTEND:20260404T110000\n\
                   BEGIN:VALARM\nACTION:DISPLAY\nDESCRIPTION:Custom\nTRIGGER:-P1D\nEND:VALARM\n\
                   END:VEVENT\nEND:VCALENDAR";
        let from = d(2026, 4, 4);
        let to = d(2026, 3, 29);
        let mut form = FormValues::for_event(&read_occurrence(ics, from));
        assert_eq!(form.reminder, Some(1440));
        form.start_date = show_date(to);
        form.end_date = show_date(to);
        let fields = form.to_fields(&BRUSSELS, from).unwrap();
        let saved = rustle_calendar::update_event_ics(ics, &fields, true, Utc::now());
        assert!(saved.contains("DESCRIPTION:Custom"));
        let moved = read_occurrence(&saved, to);
        let prior = d(2026, 3, 28).and_hms_opt(10, 0, 0).unwrap();
        assert_eq!(moved.reminders, [prior]);
        assert_eq!(moved.reminder_utc, [BRUSSELS.to_utc(prior)]);
    }

    #[test]
    fn changing_only_a_floating_alarm_keeps_the_same_clock_time_on_the_previous_day() {
        for day in [d(2026, 3, 29), d(2026, 10, 25)] {
            let date = day.format("%Y%m%d");
            let ics = format!(
                "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:u\nSUMMARY:Visit\n\
                 DTSTART:{date}T100000\nDTEND:{date}T110000\nEND:VEVENT\nEND:VCALENDAR"
            );
            let mut form = FormValues::for_event(&read_occurrence(&ics, day));
            form.reminder = Some(1440);
            let fields = form.to_fields(&BRUSSELS, day).unwrap();
            let saved = rustle_calendar::update_event_ics(&ics, &fields, false, Utc::now());
            assert!(saved.contains(&format!("DTSTART:{date}T100000\r\n")));
            assert!(saved.contains("TRIGGER:-P1D\r\n"));
            let event = read_occurrence(&saved, day);
            let prior = day.pred_opt().unwrap().and_hms_opt(10, 0, 0).unwrap();
            assert_eq!(event.reminders, [prior]);
            assert_eq!(event.reminder_utc, [BRUSSELS.to_utc(prior)]);
            assert_eq!(FormValues::for_event(&event).reminder, Some(1440));
        }
    }

    #[test]
    fn two_moves_retime_the_day_alarm_even_when_the_form_shows_fifteen_minutes() {
        let day = d(2026, 3, 29);
        let normal = d(2026, 4, 4);
        let mut ics = String::from(
            "BEGIN:VCALENDAR\nPRODID:-//Other//Calendar//EN\nBEGIN:VEVENT\nUID:u\nSUMMARY:Visit\n\
             DTSTART;TZID=Europe/Brussels:20260329T100000\nDTEND;TZID=Europe/Brussels:20260329T120000\n\
             BEGIN:VALARM\nACTION:DISPLAY\nDESCRIPTION:Day\nTRIGGER;RELATED=START:-P1D\nEND:VALARM\n\
             BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER:-PT15M\nEND:VALARM\nEND:VEVENT\nEND:VCALENDAR",
        );
        for (from, to) in [(day, day), (day, normal), (normal, day)] {
            let mut values = FormValues::for_event(&read_occurrence(&ics, from));
            assert_eq!(values.reminder, Some(15));
            values.start_time = "11:00".into();
            values.start_date = show_date(to);
            values.end_date = show_date(to);
            let fields = values.to_fields(&BRUSSELS, from).unwrap();
            assert_eq!(fields.reminder, ReminderChoice::Keep);
            ics = rustle_calendar::update_event_ics(&ics, &fields, true, Utc::now());
            let prior = to.pred_opt().unwrap().and_hms_opt(11, 0, 0).unwrap();
            let quarter = to.and_hms_opt(10, 45, 0).unwrap();
            let saved = read_occurrence(&ics, to);
            assert_eq!(saved.reminders, [prior, quarter]);
            assert_eq!(saved.reminder_utc, [BRUSSELS.to_utc(prior), BRUSSELS.to_utc(quarter)]);
            assert_eq!(ics.matches("BEGIN:VALARM").count(), 2);
            assert!(ics.contains("DESCRIPTION:Day\r\nTRIGGER;RELATED=START:"));
        }
    }

    #[test]
    fn choosing_one_day_on_an_imported_utc_event_keeps_the_local_clock_after_moves() {
        let spring = d(2026, 3, 29);
        let normal = d(2026, 4, 4);
        let autumn = d(2026, 10, 25);
        let mut ics = String::from(
            "BEGIN:VCALENDAR\nPRODID:-//Other//Calendar//EN\nBEGIN:VEVENT\nUID:u\nSUMMARY:Visit\n\
             DTSTART:20260329T090000Z\nDTEND:20260329T100000Z\nEND:VEVENT\nEND:VCALENDAR",
        );
        let mut form = FormValues::for_event(&read_occurrence(&ics, spring));
        assert_eq!(form.reminder, None);
        form.reminder = Some(1440);
        let fields = form.to_fields(&BRUSSELS, spring).unwrap();
        ics = rustle_calendar::update_event_ics(&ics, &fields, false, Utc::now());
        assert!(ics.contains("X-RUSTLE-DAY-ALARM:Europe/Brussels -1 -PT1380M"));
        assert_eq!(rustle_protocol::graph::event_json(&fields, true)["reminderMinutesBeforeStart"], 1380);
        for (from, to) in [(spring, normal), (normal, autumn), (autumn, normal)] {
            let mut reopened = FormValues::for_event(&read_occurrence(&ics, from));
            assert_eq!(reopened.reminder, Some(1440));
            reopened.start_date = show_date(to);
            reopened.end_date = show_date(to);
            let fields = reopened.to_fields(&BRUSSELS, from).unwrap();
            ics = rustle_calendar::update_event_ics(&ics, &fields, true, Utc::now());
            assert!(ics.contains("PRODID:-//Other//Calendar//EN"));
            assert_eq!(ics.matches("X-RUSTLE-DAY-ALARM:").count(), 1);
            let prior = to.pred_opt().unwrap().and_hms_opt(11, 0, 0).unwrap();
            let moved = read_occurrence(&ics, to);
            assert_eq!(moved.reminders, [prior]);
            assert_eq!(moved.reminder_utc, [BRUSSELS.to_utc(prior)]);
        }
    }

    #[test]
    fn moving_imported_utc_alarms_preserves_exact_hours_that_look_like_a_local_day() {
        let normal = d(2026, 4, 4);
        for (day, start, hours, prior_hour) in [(d(2026, 3, 29), 9, 23, 12), (d(2026, 10, 25), 10, 25, 10)] {
            let date = day.format("%Y%m%d");
            let ics = format!(
                "BEGIN:VCALENDAR\nPRODID:-//Other//Calendar//EN\nBEGIN:VEVENT\nUID:u\nSUMMARY:Visit\n\
                 DTSTART:{date}T{start:02}0000Z\nDTEND:{date}T120000Z\n\
                 BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER:-PT{hours}H\nEND:VALARM\nEND:VEVENT\nEND:VCALENDAR"
            );
            let mut values = FormValues::for_event(&read_occurrence(&ics, day));
            assert_eq!(values.reminder, Some(1440));
            values.start_date = show_date(normal);
            values.end_date = show_date(normal);
            let fields = values.to_fields(&BRUSSELS, day).unwrap();
            let saved = rustle_calendar::update_event_ics(&ics, &fields, true, Utc::now());
            assert!(saved.contains(&format!("TRIGGER:-PT{hours}H\r\n")));
            let prior = normal.pred_opt().unwrap().and_hms_opt(prior_hour, 0, 0).unwrap();
            let moved = read_occurrence(&saved, normal);
            assert_eq!(moved.reminders, [prior]);
            assert_eq!(moved.reminder_utc, [BRUSSELS.to_utc(prior)]);
        }
    }

    #[test]
    fn an_exact_twenty_four_hour_alarm_stays_exact_across_clock_changes() {
        let normal = d(2026, 4, 4);
        for trigger in ["-PT24H", "-PT1440M"] {
            let ics = format!(
                "BEGIN:VCALENDAR\nPRODID:-//Other//Calendar//EN\nBEGIN:VEVENT\nUID:u\nSUMMARY:Visit\n\
                 DTSTART:20260404T090000Z\nDTEND:20260404T100000Z\n\
                 BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER:{trigger}\nEND:VALARM\nEND:VEVENT\nEND:VCALENDAR"
            );
            for day in [d(2026, 3, 29), d(2026, 10, 25)] {
                let mut values = FormValues::for_event(&read_occurrence(&ics, normal));
                values.start_date = show_date(day);
                values.end_date = show_date(day);
                let fields = values.to_fields(&BRUSSELS, normal).unwrap();
                let saved = rustle_calendar::update_event_ics(&ics, &fields, true, Utc::now());
                assert!(saved.contains(&format!("TRIGGER:{trigger}\r\n")));
                let event = read_occurrence(&saved, day);
                let start = event.utc_bounds.unwrap().0;
                assert_eq!(event.reminder_utc, [Some(start - Duration::hours(24))]);
            }
        }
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
    fn a_title_edit_keeps_seconds_and_the_second_pass_of_the_autumn_hour() {
        let events =
            rustle_calendar::parse("BEGIN:VEVENT\nUID:a\nDTSTART:20261025T013023Z\nDTEND:20261025T014524Z\nEND:VEVENT");
        let day = d(2026, 10, 25);
        let from = day.and_time(NaiveTime::MIN);
        let found = rustle_calendar::expand(&events, from, from + Duration::days(1), &BRUSSELS);
        let mut values = FormValues::for_event(&found[0]);
        values.title = "Renamed".into();
        let start = Utc.with_ymd_and_hms(2026, 10, 25, 1, 30, 23).unwrap();
        let end = Utc.with_ymd_and_hms(2026, 10, 25, 1, 45, 24).unwrap();
        assert_eq!(values.to_fields(&BRUSSELS, day).unwrap().when, When::Timed { start, end });
    }

    #[test]
    fn editing_either_endpoint_keeps_the_second_pass_of_the_autumn_hour() {
        let events = rustle_calendar::parse(
            "BEGIN:VEVENT\nUID:a\nSUMMARY:Late\nDTSTART:20261025T013000Z\nDTEND:20261025T014500Z\nEND:VEVENT",
        );
        let day = d(2026, 10, 25);
        let from = day.and_time(NaiveTime::MIN);
        let found = rustle_calendar::expand(&events, from, from + Duration::days(1), &BRUSSELS);
        let utc = |m| Utc.with_ymd_and_hms(2026, 10, 25, 1, m, 0).unwrap();
        for (start, end) in [(35, 45), (30, 50)] {
            let mut values = FormValues::for_event(&found[0]);
            values.start_time = format!("02:{start}");
            values.end_time = format!("02:{end}");
            let when = values.to_fields(&BRUSSELS, day).unwrap().when;
            assert_eq!(when, When::Timed { start: utc(start), end: utc(end) });
        }
    }

    #[test]
    fn an_event_round_trips_through_the_form() {
        let o = Occurrence {
            recurrence_id: None,
            uid: "2".into(),
            summary: "Holiday".into(),
            location: "Home".into(),
            description: "Line one\nLine two".into(),
            start: d(2026, 12, 24).and_hms_opt(0, 0, 0).unwrap(),
            end: d(2026, 12, 27).and_hms_opt(0, 0, 0).unwrap(),
            all_day: true,
            reminders: Vec::new(),
            exact_reminder_minutes: None,
            reminder_utc: Vec::new(),
            utc_bounds: None,
        };
        let v = FormValues::for_event(&o);
        assert_eq!((v.start_date.as_str(), v.end_date.as_str()), ("24/12/2026", "26/12/2026"));
        let f = v.to_fields(&BRUSSELS, d(2026, 12, 12)).unwrap();
        assert_eq!(f.when, When::AllDay { start: d(2026, 12, 24), end: d(2026, 12, 27) });
        assert_eq!(f.description, "Line one\nLine two");
    }

    #[test]
    fn the_reminder_is_only_sent_when_it_was_changed() {
        let today = d(2026, 12, 12);
        let start = d(2026, 12, 15).and_hms_opt(9, 0, 0).unwrap();
        let event = |reminders: Vec<NaiveDateTime>| Occurrence {
            recurrence_id: None,
            uid: "1".into(),
            summary: "Dentist".into(),
            location: String::new(),
            description: String::new(),
            start,
            end: start + Duration::hours(1),
            all_day: false,
            reminders,
            exact_reminder_minutes: None,
            reminder_utc: Vec::new(),
            utc_bounds: None,
        };
        let choice = |v: &FormValues| v.to_fields(&BRUSSELS, today).unwrap().reminder;

        // A new event: what the form shows is what is sent.
        let mut new = FormValues {
            title: "x".into(),
            ..FormValues::for_new(d(2026, 12, 15), today.and_hms_opt(8, 0, 0).unwrap())
        };
        assert_eq!((new.reminder, choice(&new)), (None, ReminderChoice::Off));
        new.reminder = Some(15);
        assert_eq!(choice(&new), ReminderChoice::Before(15));

        // An event with two reminders shows the one closest to the start.
        let mut v = FormValues::for_event(&event(vec![start - Duration::days(1), start - Duration::minutes(10)]));
        assert_eq!(v.reminder, Some(10));
        assert_eq!(choice(&v), ReminderChoice::Keep, "untouched: both reminders stay");
        v.reminder = Some(30);
        assert_eq!(choice(&v), ReminderChoice::Before(30));
        v.reminder = None;
        assert_eq!(choice(&v), ReminderChoice::Off);
        v.reminder = Some(10);
        assert_eq!(choice(&v), ReminderChoice::Keep, "back to what it was");

        let mut none = FormValues::for_event(&event(Vec::new()));
        assert_eq!((none.reminder, choice(&none)), (None, ReminderChoice::Keep));
        none.reminder = Some(0);
        assert_eq!(choice(&none), ReminderChoice::Before(0));
    }

    #[test]
    fn reminder_choices_read_plainly() {
        let labels: Vec<String> = REMINDER_CHOICES.iter().map(|m| reminder_label(*m)).collect();
        assert_eq!(
            labels,
            [
                "At the start",
                "5 minutes before",
                "15 minutes before",
                "30 minutes before",
                "1 hour before",
                "1 day before"
            ]
        );
        assert_eq!(reminder_label(10), "10 minutes before");
        assert_eq!(reminder_label(120), "2 hours before");
        assert_eq!(reminder_label(90), "90 minutes before");
        assert_eq!(reminder_label(2880), "2 days before");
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

    #[test]
    fn non_ascii_time_and_extreme_dates_never_panic() {
        let today = d(2026, 12, 12);
        for bad in ["é1", "あ", "€12", "éé", "12€", "😀"] {
            assert_eq!(parse_time(bad), None, "bad time {bad:?}");
        }
        assert_eq!(parse_date("31/12/262142", today), None);
        assert_eq!(parse_date("262142-12-31", today), None);
        assert_eq!(parse_date("01/01/0000", today), None);
        assert!(parse_date("31/12/9999", today).is_some());
        let max_day = FormValues {
            title: "Future".into(),
            start_date: "31/12/9999".into(),
            end_date: "31/12/9999".into(),
            all_day: true,
            ..Default::default()
        };
        assert!(max_day.to_fields(&BRUSSELS, today).is_ok());
    }

    #[test]
    fn moving_a_floating_end_alarm_across_dst_keeps_the_previous_days_end_hour() {
        let ics = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:visit\nSUMMARY:Visit\n\
                   DTSTART:20260404T100000\nDTEND:20260404T110000\n\
                   BEGIN:VALARM\nACTION:DISPLAY\nDESCRIPTION:Custom\nTRIGGER;RELATED=END:-P1D\nEND:VALARM\n\
                   END:VEVENT\nEND:VCALENDAR";
        let from = d(2026, 4, 4);
        let to = d(2026, 3, 29);
        let mut form = FormValues::for_event(&read_occurrence(ics, from));
        form.start_date = show_date(to);
        form.end_date = show_date(to);
        let fields = form.to_fields(&BRUSSELS, from).unwrap();
        let saved = rustle_calendar::update_event_ics(ics, &fields, true, Utc::now());
        assert!(saved.contains("DESCRIPTION:Custom"));
        let moved = read_occurrence(&saved, to);
        let prior = d(2026, 3, 28).and_hms_opt(11, 0, 0).unwrap();
        assert_eq!(moved.reminders, [prior]);
        assert_eq!(moved.reminder_utc, [BRUSSELS.to_utc(prior)]);
    }

    #[test]
    fn moving_imported_multiday_end_alarms_preserves_days_and_exact_hours() {
        let start = d(2026, 4, 3);
        let moved_start = d(2026, 3, 28);
        let moved_end = d(2026, 3, 29);
        for (trigger, hour) in [("-P1D", 11), ("-P1DT1H", 10), ("-PT25H", 9)] {
            let ics = format!(
                "BEGIN:VCALENDAR\nPRODID:-//Other//Calendar//EN\nBEGIN:VEVENT\nUID:visit\nSUMMARY:Visit\n\
                 DTSTART:20260403T100000\nDTEND:20260404T110000\n\
                 BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER;RELATED=END:{trigger}\nEND:VALARM\n\
                 END:VEVENT\nEND:VCALENDAR"
            );
            let mut form = FormValues::for_event(&read_occurrence(&ics, start));
            form.start_date = show_date(moved_start);
            form.end_date = show_date(moved_end);
            let fields = form.to_fields(&BRUSSELS, start).unwrap();
            let saved = rustle_calendar::update_event_ics(&ics, &fields, true, Utc::now());
            let moved = read_occurrence(&saved, moved_start);
            let expected = moved_start.and_hms_opt(hour, 0, 0).unwrap();
            assert_eq!(moved.reminders, [expected], "{trigger}");
            assert_eq!(moved.reminder_utc, [BRUSSELS.to_utc(expected)], "{trigger}");
        }
    }
}
