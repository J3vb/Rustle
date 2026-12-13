//! What the calendar screen shows, without any GPUI types, so it is tested
//! with plain unit tests.

use std::collections::{BTreeMap, HashSet};

use chrono::{Datelike, Duration, NaiveDate, NaiveTime};
use rustle_calendar::{DisplayZone, Occurrence, VEvent};
use rustle_domain::{Calendar, CalendarId};
use rustle_storage::Store;
use tracing::warn;

/// One event on one day, with the calendar it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayEvent {
    pub calendar: CalendarId,
    pub occurrence: Occurrence,
    /// The stored event file it comes from (to change or delete it).
    pub url: Option<String>,
    /// Part of a repeating series: the form only changes its text.
    pub repeats: bool,
}

/// Where an event (by calendar and UID) is stored, and whether it repeats.
#[derive(Debug, Clone)]
struct Source {
    url: String,
    repeats: bool,
}

pub struct CalendarState {
    store: Store,
    zone: DisplayZone,
    pub today: NaiveDate,
    /// First day of the month on screen.
    pub month: NaiveDate,
    pub selected: NaiveDate,
    pub calendars: Vec<Calendar>,
    pub hidden: HashSet<CalendarId>,
    events: Vec<(CalendarId, VEvent)>,
    sources: std::collections::HashMap<(CalendarId, String), Source>,
    /// Events by day for the six weeks on screen.
    by_day: BTreeMap<NaiveDate, Vec<DayEvent>>,
}

fn first_of_month(d: NaiveDate) -> NaiveDate {
    d.with_day(1).expect("day 1 exists")
}

fn add_months(d: NaiveDate, n: i32) -> NaiveDate {
    let total = d.year() * 12 + d.month0() as i32 + n;
    NaiveDate::from_ymd_opt(total.div_euclid(12), total.rem_euclid(12) as u32 + 1, 1).expect("valid month")
}

impl CalendarState {
    pub fn new(store: Store, today: NaiveDate, zone: DisplayZone) -> Self {
        let mut s = Self {
            store,
            zone,
            today,
            month: first_of_month(today),
            selected: today,
            calendars: Vec::new(),
            hidden: HashSet::new(),
            events: Vec::new(),
            sources: Default::default(),
            by_day: BTreeMap::new(),
        };
        s.reload();
        s
    }

    /// Read calendars and events from the store again (after a sync).
    pub fn reload(&mut self) {
        self.calendars = self.store.all_calendars().unwrap_or_else(|e| {
            warn!(error = %e, "could not read calendars");
            Vec::new()
        });
        self.events.clear();
        self.sources.clear();
        for cal in &self.calendars {
            match self.store.calendar_files(cal.id) {
                Ok(files) => {
                    for (url, ics) in files {
                        let parsed = rustle_calendar::parse(&ics);
                        let repeats = parsed
                            .iter()
                            .any(|e| e.rrule.is_some() || e.recurrence_id.is_some() || !e.rdates.is_empty());
                        for e in &parsed {
                            self.sources.insert((cal.id, e.uid.clone()), Source { url: url.clone(), repeats });
                        }
                        self.events.extend(parsed.into_iter().map(|e| (cal.id, e)));
                    }
                }
                Err(e) => warn!(calendar = cal.id.0, error = %e, "could not read events"),
            }
        }
        let known: HashSet<CalendarId> = self.calendars.iter().map(|c| c.id).collect();
        self.hidden.retain(|id| known.contains(id));
        self.refresh();
    }

    /// The 42 days (six weeks, Monday first) of the month grid.
    pub fn grid(&self) -> Vec<NaiveDate> {
        let back = self.month.weekday().num_days_from_monday() as i64;
        let start = self.month - Duration::days(back);
        (0..42).map(|i| start + Duration::days(i)).collect()
    }

    fn refresh(&mut self) {
        let grid = self.grid();
        let (first, last) = (grid[0], grid[41]);
        let from = first.and_time(NaiveTime::MIN);
        let to = (last + Duration::days(1)).and_time(NaiveTime::MIN);
        self.by_day.clear();
        let mut by_calendar: BTreeMap<CalendarId, Vec<VEvent>> = BTreeMap::new();
        for (cal, ev) in &self.events {
            if !self.hidden.contains(cal) {
                by_calendar.entry(*cal).or_default().push(ev.clone());
            }
        }
        for (cal, events) in by_calendar {
            for occ in rustle_calendar::expand(&events, from, to, &self.zone) {
                // An event shows on every day it covers. One that ends at midnight
                // doesn't spill into the next day.
                let last_moment = if occ.end > occ.start { occ.end - Duration::seconds(1) } else { occ.start };
                let mut day = occ.start.date().max(first);
                while day <= last_moment.date().min(last) {
                    let source = self.sources.get(&(cal, occ.uid.clone()));
                    self.by_day.entry(day).or_default().push(DayEvent {
                        calendar: cal,
                        occurrence: occ.clone(),
                        url: source.map(|s| s.url.clone()),
                        repeats: source.is_some_and(|s| s.repeats),
                    });
                    day += Duration::days(1);
                }
            }
        }
        for list in self.by_day.values_mut() {
            list.sort_by(|a, b| {
                let (a, b) = (&a.occurrence, &b.occurrence);
                (!a.all_day, a.start, &a.summary).cmp(&(!b.all_day, b.start, &b.summary))
            });
        }
    }

    pub fn day(&self, day: NaiveDate) -> &[DayEvent] {
        self.by_day.get(&day).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn calendar(&self, id: CalendarId) -> Option<&Calendar> {
        self.calendars.iter().find(|c| c.id == id)
    }

    pub fn shift_month(&mut self, n: i32) {
        self.month = add_months(self.month, n);
        // Keep the selected day inside the month on screen.
        let wanted = self.selected.day();
        let days_in_month = (add_months(self.month, 1) - self.month).num_days() as u32;
        self.selected = self.month.with_day(wanted.min(days_in_month)).unwrap_or(self.month);
        self.refresh();
    }

    pub fn go_today(&mut self) {
        self.month = first_of_month(self.today);
        self.selected = self.today;
        self.refresh();
    }

    pub fn select(&mut self, day: NaiveDate) {
        self.selected = day;
        if first_of_month(day) != self.month {
            self.month = first_of_month(day);
            self.refresh();
        }
    }

    /// Move the selection by days (arrow keys).
    pub fn move_selection(&mut self, days: i64) {
        self.select(self.selected + Duration::days(days));
    }

    pub fn toggle_calendar(&mut self, id: CalendarId) {
        if !self.hidden.remove(&id) {
            self.hidden.insert(id);
        }
        self.refresh();
    }

    pub fn zone(&self) -> DisplayZone {
        self.zone
    }

    pub fn has_calendars(&self) -> bool {
        !self.calendars.is_empty()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use rustle_domain::{AccountConfig, AuthKind, Provider, Security, ServerConfig};

    const BRUSSELS: DisplayZone = DisplayZone::Zone(chrono_tz::Europe::Brussels);

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    pub(crate) fn store_with_events() -> (Store, CalendarId, CalendarId) {
        let store = Store::open_in_memory().unwrap();
        let server = ServerConfig { host: "h".into(), port: 993, security: Security::Tls };
        let acc = store
            .insert_account(&AccountConfig {
                display_name: "Me".into(),
                email: "me@example.org".into(),
                provider: Provider::Custom,
                username: "me".into(),
                auth: AuthKind::Password,
                imap: server.clone(),
                smtp: server,
            })
            .unwrap();
        let work = store.upsert_calendar(acc, "https://x/work/", "Work", Some("#3A87ADFF")).unwrap();
        let home = store.upsert_calendar(acc, "https://x/home/", "Home", None).unwrap();
        let ev = |uid: &str, summary: &str, start: &str, end: &str, extra: &str| {
            format!(
                "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nSUMMARY:{summary}\r\n{start}\r\n{end}\r\n{extra}END:VEVENT\r\nEND:VCALENDAR\r\n"
            )
        };
        store
            .upsert_calendar_object(
                work,
                "https://x/work/1.ics",
                "e",
                &ev(
                    "1",
                    "Standup",
                    "DTSTART;TZID=Europe/Brussels:20261207T093000",
                    "DTEND;TZID=Europe/Brussels:20261207T094500",
                    "RRULE:FREQ=WEEKLY;COUNT=3\r\n",
                ),
            )
            .unwrap();
        store
            .upsert_calendar_object(
                home,
                "https://x/home/2.ics",
                "e",
                &ev("2", "Holiday", "DTSTART;VALUE=DATE:20261224", "DTEND;VALUE=DATE:20261227", ""),
            )
            .unwrap();
        store
            .upsert_calendar_object(
                home,
                "https://x/home/3.ics",
                "e",
                &ev(
                    "3",
                    "Party",
                    "DTSTART;TZID=Europe/Brussels:20261231T200000",
                    "DTEND;TZID=Europe/Brussels:20270101T020000",
                    "",
                ),
            )
            .unwrap();
        (store, work, home)
    }

    #[test]
    fn grid_starts_on_monday_and_covers_the_month() {
        let (store, ..) = store_with_events();
        let s = CalendarState::new(store, d(2026, 12, 12), BRUSSELS);
        let g = s.grid();
        assert_eq!(g.len(), 42);
        assert_eq!(g[0], d(2026, 11, 30), "1 December 2026 is a Tuesday");
        assert_eq!(g[0].weekday(), chrono::Weekday::Mon);
        assert!(g.contains(&d(2026, 12, 31)));
    }

    #[test]
    fn events_land_on_their_days() {
        let (store, work, home) = store_with_events();
        let s = CalendarState::new(store, d(2026, 12, 12), BRUSSELS);
        let titles = |day| s.day(day).iter().map(|e| e.occurrence.summary.clone()).collect::<Vec<_>>();
        assert_eq!(titles(d(2026, 12, 7)), vec!["Standup"]);
        assert_eq!(titles(d(2026, 12, 14)), vec!["Standup"]);
        assert_eq!(titles(d(2026, 12, 21)), vec!["Standup"]);
        assert!(titles(d(2026, 12, 28)).is_empty(), "only 3 times");
        for day in [24, 25, 26] {
            assert_eq!(titles(d(2026, 12, day)), vec!["Holiday"], "all-day event covers day {day}");
        }
        assert!(titles(d(2026, 12, 27)).is_empty());
        assert_eq!(titles(d(2026, 12, 31)), vec!["Party"]);
        assert_eq!(titles(d(2027, 1, 1)), vec!["Party"], "runs past midnight");
        assert_eq!(s.day(d(2026, 12, 7))[0].calendar, work);
        assert_eq!(s.day(d(2026, 12, 24))[0].calendar, home);
        let standup = &s.day(d(2026, 12, 14))[0];
        assert_eq!(standup.url.as_deref(), Some("https://x/work/1.ics"));
        assert!(standup.repeats);
        let holiday = &s.day(d(2026, 12, 24))[0];
        assert_eq!(holiday.url.as_deref(), Some("https://x/home/2.ics"));
        assert!(!holiday.repeats);
    }

    #[test]
    fn hiding_a_calendar_and_moving_between_months() {
        let (store, work, _) = store_with_events();
        let mut s = CalendarState::new(store, d(2026, 12, 12), BRUSSELS);
        s.toggle_calendar(work);
        assert!(s.day(d(2026, 12, 7)).is_empty());
        s.toggle_calendar(work);
        assert_eq!(s.day(d(2026, 12, 7)).len(), 1);

        s.select(d(2026, 12, 31));
        s.shift_month(2);
        assert_eq!(s.month, d(2027, 2, 1));
        assert_eq!(s.selected, d(2027, 2, 28), "31 February becomes the last day");
        s.shift_month(-14);
        assert_eq!(s.month, d(2025, 12, 1));
        s.go_today();
        assert_eq!((s.month, s.selected), (d(2026, 12, 1), d(2026, 12, 12)));
        s.move_selection(21);
        assert_eq!(s.month, d(2027, 1, 1), "arrowing past the month turns the page");
    }

    #[test]
    fn reload_picks_up_new_events() {
        let (store, work, _) = store_with_events();
        let mut s = CalendarState::new(store.clone(), d(2026, 12, 12), BRUSSELS);
        assert!(s.day(d(2026, 12, 15)).is_empty());
        store
            .upsert_calendar_object(
                work,
                "https://x/work/9.ics",
                "e",
                "BEGIN:VEVENT\nUID:9\nSUMMARY:Dentist\nDTSTART:20261215T130000Z\nDTEND:20261215T133000Z\nEND:VEVENT",
            )
            .unwrap();
        s.reload();
        assert_eq!(s.day(d(2026, 12, 15))[0].occurrence.summary, "Dentist");
        assert_eq!(s.day(d(2026, 12, 15))[0].occurrence.start.format("%H:%M").to_string(), "14:00");
    }
}
