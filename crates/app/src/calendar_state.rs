//! What the calendar screen shows, without any GPUI types, so it is tested
//! with plain unit tests.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{Datelike, Duration, NaiveDate, NaiveTime};
use rustle_calendar::{DisplayZone, EventTime, Occurrence, VEvent};
use rustle_domain::{AccountId, Calendar, CalendarId};
use rustle_engine::calendar::EventTarget;
use rustle_storage::Store;
use tracing::warn;

/// What the middle of the calendar screen shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalendarMode {
    /// Six weeks, a few event titles per day.
    #[default]
    Month,
    /// Seven days side by side with the hours down the side.
    Week,
}

/// A timed event as the week view draws it in the column of one day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Block {
    /// Which event of that day ([`CalendarState::day`]).
    pub index: usize,
    /// Minutes after midnight where it starts and ends on this day.
    pub start_min: u32,
    pub end_min: u32,
    /// Events at the same time share the width: this one is in `column` of `columns`.
    pub column: usize,
    pub columns: usize,
}

/// The shortest a block is drawn, so its title can be read.
const MIN_BLOCK: u32 = 30;
const DAY_MINUTES: u32 = 24 * 60;

/// One event on one day, with the calendar it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayEvent {
    pub calendar: CalendarId,
    pub occurrence: Occurrence,
    /// The stored event file it comes from (to change or delete it).
    pub target: Option<Box<EventTarget>>,
    /// Part of a repeating series: the form only changes its text.
    pub repeats: bool,
}

type Component = (CalendarId, String, Option<EventTime>);

/// A duplicate component in two resources is ambiguous. Leave both read-only.
type Sources = std::collections::HashMap<Component, Option<(EventTarget, bool)>>;

/// One fallback series per account and UID. A live DAV copy always wins,
/// even if its calendar comes later in the list or is hidden.
#[derive(Default)]
pub(crate) struct PendingSeries {
    seen: HashSet<(AccountId, String)>,
}

impl PendingSeries {
    pub(crate) fn read(
        &mut self,
        store: &Store,
        cal: &Calendar,
    ) -> rustle_storage::Result<Vec<(VEvent, Option<String>)>> {
        // A series can span several files. Retain its exceptions and cancellations
        // and prefer a newer sequence if the same component disappeared twice.
        let mut series = HashMap::new();
        for (file, ics) in store.pending_calendar_removals(cal.id)? {
            let old = rustle_protocol::graph::previous_uid(&file, &ics);
            for event in rustle_calendar::parse(&ics) {
                let components =
                    series.entry(event.uid.clone()).or_insert_with(HashMap::<_, (VEvent, Option<String>)>::new);
                let key = event.recurrence_id.clone();
                if components.get(&key).is_none_or(|(saved, _)| saved.sequence < event.sequence) {
                    components.insert(key, (event, old.clone()));
                }
            }
        }
        let mut events = Vec::new();
        for (uid, components) in series {
            if self.seen.insert((cal.account_id, uid.clone())) && !store.calendar_has_uid(cal.account_id, &uid)? {
                events.extend(components.into_values());
            }
        }
        Ok(events)
    }
}

/// One stored event file, read once. Kept until its etag or text changes.
struct ParsedFile {
    etag: String,
    ics_hash: u64,
    events: Vec<VEvent>,
    repeats: bool,
}

fn text_hash(ics: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    ics.hash(&mut h);
    h.finish()
}

pub struct CalendarState {
    store: Store,
    zone: DisplayZone,
    pub today: NaiveDate,
    /// First day of the month on screen.
    pub month: NaiveDate,
    pub selected: NaiveDate,
    pub mode: CalendarMode,
    pub calendars: Vec<Calendar>,
    pub hidden: HashSet<CalendarId>,
    events: Vec<(CalendarId, VEvent)>,
    sources: Sources,
    /// Parsed event files by calendar and url, so a reload only reads changed files.
    parsed: std::collections::HashMap<(CalendarId, String), ParsedFile>,
    /// How many files the last reload had to read (for tests and the log).
    files_read: usize,
    /// At least one visible calendar hit its recurrence limit in the current grid.
    pub truncated: bool,
    /// Events by day for the six weeks on screen.
    by_day: BTreeMap<NaiveDate, Vec<DayEvent>>,
    /// The agenda next to the mail: one day's events, worked out once per
    /// day and calendar change (not on every frame).
    agenda: std::cell::RefCell<Option<(NaiveDate, AgendaList)>>,
}

/// Every event of a group gets the same share of the width.
fn close_group(group: &mut [Block]) {
    let columns = group.iter().map(|b| b.column + 1).max().unwrap_or(1);
    for b in group {
        b.columns = columns;
    }
}

/// One day's events with their calendar, for the agenda.
type AgendaList = Vec<(CalendarId, Occurrence)>;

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
            mode: CalendarMode::default(),
            calendars: Vec::new(),
            hidden: HashSet::new(),
            events: Vec::new(),
            sources: Default::default(),
            parsed: Default::default(),
            files_read: 0,
            truncated: false,
            by_day: BTreeMap::new(),
            agenda: Default::default(),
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
        self.files_read = 0;
        let mut pending = PendingSeries::default();
        let mut seen: HashSet<(CalendarId, String)> = HashSet::new();
        for cal in &self.calendars {
            match self.store.calendar_file_etags(cal.id) {
                Ok(files) => {
                    for (url, etag) in files {
                        let key = (cal.id, url.clone());
                        let skip_blob = !etag.is_empty() && self.parsed.get(&key).is_some_and(|f| f.etag == etag);
                        if !skip_blob {
                            let (etag, ics) = match self.store.calendar_object(cal.id, &url) {
                                Ok(Some(file)) => file,
                                Ok(None) => continue,
                                Err(e) => {
                                    warn!(calendar = cal.id.0, error = %e, "could not read event");
                                    continue;
                                }
                            };
                            let hash = text_hash(&ics);
                            if let Some(cached) = self.parsed.get_mut(&key).filter(|f| f.ics_hash == hash) {
                                cached.etag = etag;
                            } else {
                                let events = rustle_calendar::parse(&ics);
                                let repeats = events
                                    .iter()
                                    .any(|e| e.rrule.is_some() || e.recurrence_id.is_some() || !e.rdates.is_empty());
                                self.files_read += 1;
                                self.parsed.insert(key.clone(), ParsedFile { etag, ics_hash: hash, events, repeats });
                            }
                        }
                        let file = &self.parsed[&key];
                        if !cal.web {
                            for e in &file.events {
                                let key = (cal.id, e.uid.clone(), e.recurrence_id.clone());
                                let target = EventTarget {
                                    url: url.clone(),
                                    etag: file.etag.clone(),
                                    uid: e.uid.clone(),
                                    recurrence_id: e.recurrence_id.clone(),
                                };
                                let source = Some((target, file.repeats));
                                self.sources.entry(key).and_modify(|s| *s = None).or_insert(source);
                            }
                        }
                        self.events.extend(file.events.iter().map(|e| (cal.id, e.clone())));
                        seen.insert(key);
                    }
                }
                Err(e) => warn!(calendar = cal.id.0, error = %e, "could not read events"),
            }
            if !cal.web {
                // Deliberately omit these from sources: there is no live URL to edit.
                match pending.read(&self.store, cal) {
                    Ok(events) => self.events.extend(events.into_iter().map(|(event, _)| (cal.id, event))),
                    Err(e) => warn!(calendar = cal.id.0, error = %e, "could not read retained events"),
                }
            }
        }
        self.parsed.retain(|k, _| seen.contains(k));
        tracing::debug!(files_read = self.files_read, files = self.parsed.len(), "calendar read");
        let known: HashSet<CalendarId> = self.calendars.iter().map(|c| c.id).collect();
        self.hidden.retain(|id| known.contains(id));
        self.agenda.take();
        self.refresh();
    }

    /// Every event on `day` in the calendars that are shown, all-day ones
    /// first, then by start. For the agenda next to the mail, whatever month
    /// the calendar screen shows.
    pub fn agenda(&self, day: NaiveDate) -> Vec<(CalendarId, Occurrence)> {
        if let Some((cached, list)) = self.agenda.borrow().as_ref()
            && *cached == day
        {
            return list.clone();
        }
        let from = day.and_time(NaiveTime::MIN);
        let to = from + Duration::days(1);
        let mut by_calendar: BTreeMap<CalendarId, Vec<VEvent>> = BTreeMap::new();
        for (cal, ev) in &self.events {
            if !self.hidden.contains(cal) {
                by_calendar.entry(*cal).or_default().push(ev.clone());
            }
        }
        let mut list: Vec<(CalendarId, Occurrence)> = Vec::new();
        for (cal, events) in by_calendar {
            for occ in rustle_calendar::expand_day(&events, day, &self.zone).occurrences {
                // Ends exactly at midnight: belongs to the day before.
                let last_moment = if occ.end > occ.start { occ.end - Duration::seconds(1) } else { occ.start };
                if occ.start < to && last_moment >= from {
                    list.push((cal, occ));
                }
            }
        }
        list.sort_by(|(_, a), (_, b)| (!a.all_day, a.start, &a.summary).cmp(&(!b.all_day, b.start, &b.summary)));
        *self.agenda.borrow_mut() = Some((day, list.clone()));
        list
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
        self.truncated = false;
        let mut by_calendar: BTreeMap<CalendarId, Vec<VEvent>> = BTreeMap::new();
        for (cal, ev) in &self.events {
            if !self.hidden.contains(cal) {
                by_calendar.entry(*cal).or_default().push(ev.clone());
            }
        }
        for (cal, events) in by_calendar {
            let grid = rustle_calendar::expand_with_status(&events, from, to, &self.zone);
            self.truncated |= grid.truncated;
            for occ in grid.occurrences {
                // An event shows on every day it covers. One that ends at midnight
                // doesn't spill into the next day.
                let last_moment = if occ.end > occ.start { occ.end - Duration::seconds(1) } else { occ.start };
                let mut day = occ.start.date().max(first);
                while day <= last_moment.date().min(last) {
                    let key = (cal, occ.uid.clone(), occ.recurrence_id.clone());
                    let source = self.sources.get(&key).and_then(Option::as_ref);
                    self.by_day.entry(day).or_default().push(DayEvent {
                        calendar: cal,
                        occurrence: occ.clone(),
                        target: source.map(|(target, _)| Box::new(target.clone())),
                        repeats: source.is_some_and(|(_, repeats)| *repeats),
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

    /// The seven days, Monday first, of the week of the chosen day.
    pub fn week(&self) -> Vec<NaiveDate> {
        let monday = self.selected - Duration::days(self.selected.weekday().num_days_from_monday() as i64);
        (0..7).map(|i| monday + Duration::days(i)).collect()
    }

    /// A page back (-1) or on (1): a month in the month view, a week in the week view.
    pub fn page(&mut self, n: i32) {
        match self.mode {
            CalendarMode::Month => self.shift_month(n),
            CalendarMode::Week => self.move_selection(7 * n as i64),
        }
    }

    /// What is on screen, in words: "December 2026" or "7 – 13 December 2026".
    pub fn title(&self) -> String {
        if self.mode == CalendarMode::Month {
            return self.month.format("%B %Y").to_string();
        }
        let week = self.week();
        let (first, last) = (week[0], week[6]);
        if first.year() != last.year() {
            format!("{} – {}", first.format("%-d %B %Y"), last.format("%-d %B %Y"))
        } else if first.month() != last.month() {
            format!("{} – {}", first.format("%-d %B"), last.format("%-d %B %Y"))
        } else {
            format!("{} – {}", first.format("%-d"), last.format("%-d %B %Y"))
        }
    }

    /// The timed events of a day as the week view draws them: where each starts
    /// and ends on that day, and how events at the same time share the width.
    /// All-day events are not in here; the week view lists them above the hours.
    pub fn blocks(&self, day: NaiveDate) -> Vec<Block> {
        let midnight = day.and_time(NaiveTime::MIN);
        let minutes = |t: chrono::NaiveDateTime| (t - midnight).num_minutes().clamp(0, DAY_MINUTES as i64) as u32;
        let mut blocks: Vec<Block> = self
            .day(day)
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.occurrence.all_day)
            .map(|(index, e)| {
                let start = minutes(e.occurrence.start).min(DAY_MINUTES - MIN_BLOCK);
                let end = minutes(e.occurrence.end).max(start + MIN_BLOCK).min(DAY_MINUTES);
                Block { index, start_min: start, end_min: end, column: 0, columns: 1 }
            })
            .collect();
        blocks.sort_by_key(|b| (b.start_min, std::cmp::Reverse(b.end_min), b.index));
        // Events that touch in time form a group; inside a group each event takes
        // the first column that is free when it starts.
        let mut group_start = 0;
        let mut group_end = 0;
        for i in 0..blocks.len() {
            if blocks[i].start_min >= group_end {
                close_group(&mut blocks[group_start..i]);
                group_start = i;
            }
            let taken: Vec<usize> =
                blocks[group_start..i].iter().filter(|b| b.end_min > blocks[i].start_min).map(|b| b.column).collect();
            blocks[i].column = (0..).find(|c| !taken.contains(c)).unwrap_or(0);
            group_end = group_end.max(blocks[i].end_min);
        }
        close_group(&mut blocks[group_start..]);
        blocks
    }

    pub fn set_mode(&mut self, mode: CalendarMode) {
        self.mode = mode;
    }

    pub fn go_today(&mut self) {
        self.month = first_of_month(self.today);
        self.selected = self.today;
        self.refresh();
    }

    /// Go to a day: the month follows (arrow keys, "show in calendar").
    pub fn select(&mut self, day: NaiveDate) {
        self.selected = day;
        if first_of_month(day) != self.month {
            self.month = first_of_month(day);
            self.refresh();
        }
    }

    /// A click on a day in the month view. The grey days of the month before
    /// or after are only selected, so their events show: the month stays.
    pub fn select_shown(&mut self, day: NaiveDate) {
        if self.grid().contains(&day) {
            self.selected = day;
        } else {
            self.select(day);
        }
    }

    /// The week number of a day as Belgium and most of Europe count it (ISO
    /// 8601: weeks start on Monday, week 1 holds the first Thursday of the year).
    pub fn week_number(day: NaiveDate) -> u32 {
        day.iso_week().week()
    }

    /// Move the selection by days (arrow keys).
    pub fn move_selection(&mut self, days: i64) {
        self.select(self.selected + Duration::days(days));
    }

    pub fn toggle_calendar(&mut self, id: CalendarId) {
        if !self.hidden.remove(&id) {
            self.hidden.insert(id);
        }
        self.agenda.take();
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
    fn pending_files_keep_separate_overrides_and_ignore_other_accounts() {
        let (store, work, _) = store_with_events();
        let day = d(2026, 12, 14);
        let url = "https://x/work/1.ics";
        let (_, master) = store.calendar_object(work, url).unwrap().unwrap();
        let other = store.insert_account(&rustle_accounts::preset(Provider::Custom, "other@x.org", "Other")).unwrap();
        let calendar = store.upsert_calendar(other, "https://x/other/", "Other", None).unwrap();
        store.upsert_calendar_object(calendar, "other.ics", "v1", &master).unwrap();
        let moved = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:1\r\nSUMMARY:Later\r\n\
            RECURRENCE-ID;TZID=Europe/Brussels:20261214T093000\r\n\
            DTSTART;TZID=Europe/Brussels:20261214T123000\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        store.upsert_calendar_object(work, "later.ics", "v2", moved).unwrap();
        store.finish_calendar_snapshot(work, None, &[url.into(), "later.ics".into()], true).unwrap();
        let state = CalendarState::new(store, day, BRUSSELS);
        assert_eq!(state.day(day).len(), 2);
        let retained = state.day(day).iter().find(|e| e.calendar == work).unwrap();
        assert_eq!(retained.occurrence.summary, "Later");
        assert!(retained.target.is_none());
    }

    #[test]
    fn pending_files_show_read_only_until_a_live_copy_or_a_complete_sync() {
        let (store, work, home) = store_with_events();
        let day = d(2026, 12, 14);
        let account = store.calendar(work).unwrap().unwrap().account_id;
        let mut state = CalendarState::new(store.clone(), day, BRUSSELS);
        let url = "https://x/work/1.ics";
        let (_, ics) = store.calendar_object(work, url).unwrap().unwrap();
        store.finish_calendar_snapshot(work, None, &[url.into()], true).unwrap();
        state.reload();
        assert_eq!(state.day(day).len(), 1);
        assert!(state.day(day)[0].target.is_none());
        assert_eq!(state.agenda(day).len(), 1);

        let moved = "https://x/home/moved.ics";
        store.upsert_calendar_object(home, moved, "e2", &ics).unwrap();
        state.reload();
        assert_eq!(state.day(day).len(), 1);
        assert_eq!(state.day(day)[0].calendar, home);
        assert_eq!(state.day(day)[0].target.as_ref().unwrap().url, moved);
        store.finish_calendar_snapshot(home, None, &[moved.into()], true).unwrap();
        state.reload();
        assert_eq!(state.day(day).len(), 1);
        store.clear_calendar_pending_removals(account).unwrap();
        state.reload();
        assert!(state.day(day).is_empty());
    }

    #[test]
    fn a_moved_instance_carries_its_own_original_id_and_file_version() {
        let (store, work, _) = store_with_events();
        let file = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:u\r\nDTSTART:20261214T090000Z\r\nSUMMARY:Daily\r\n\
            RRULE:FREQ=DAILY;COUNT=3\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:u\r\nRECURRENCE-ID:20261215T090000Z\r\n\
            DTSTART:20261215T110000Z\r\nSUMMARY:Moved\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        store.upsert_calendar_object(work, "https://x/work/moved.ics", "v1", file).unwrap();
        let mut state = CalendarState::new(store.clone(), d(2026, 12, 12), BRUSSELS);
        let saved = state.day(d(2026, 12, 15))[0].clone();
        store.upsert_calendar_object(work, "https://x/work/moved.ics", "v2", file).unwrap();
        state.reload();
        let target = saved.target.unwrap();
        assert_eq!(target.etag, "v1");
        assert_eq!(target.recurrence_id, rustle_calendar::parse(file)[1].recurrence_id);
        assert!(target.recurrence_id.is_some());
        assert_eq!(state.day(d(2026, 12, 15))[0].target.as_ref().unwrap().etag, "v2");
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
        assert_eq!(standup.target.as_ref().unwrap().url, "https://x/work/1.ics");
        assert_eq!(standup.target.as_ref().unwrap().etag, "e");
        assert!(standup.repeats);
        let holiday = &s.day(d(2026, 12, 24))[0];
        assert_eq!(holiday.target.as_ref().unwrap().url, "https://x/home/2.ics");
        assert!(!holiday.repeats);
    }

    fn store_with_dense_utc_repeats() -> Store {
        let (store, work, _) = store_with_events();
        let file = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:dense\r\nDTSTART:20261213T000000Z\r\n\
                    RRULE:FREQ=MINUTELY;COUNT=2880\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        store.upsert_calendar_object(work, "https://x/work/dense.ics", "e", file).unwrap();
        store
    }

    #[test]
    fn the_agenda_counts_dense_utc_repeats_from_local_midnight() {
        let store = store_with_dense_utc_repeats();
        let day = d(2026, 12, 14);
        let state = CalendarState::new(store, day, BRUSSELS);
        let grid = state.day(day).iter().filter(|e| e.occurrence.uid == "dense").count();
        assert_eq!(grid, 1440);
        let agenda = state.agenda(day);
        let mut times = agenda.iter().filter(|(_, o)| o.uid == "dense").map(|(_, o)| o.start);
        let midnight = day.and_time(NaiveTime::MIN);
        assert_eq!(times.next(), Some(midnight));
        assert_eq!(times.next(), Some(midnight + Duration::minutes(1)));
    }

    #[test]
    fn the_agenda_counts_every_minute_of_today_even_outside_the_visible_month() {
        let store = store_with_dense_utc_repeats();
        let day = d(2026, 12, 14);
        let midnight = day.and_time(NaiveTime::MIN);
        for selected in [d(2027, 2, 1), day] {
            let mut state = CalendarState::new(store.clone(), day, BRUSSELS);
            state.select(selected);
            let agenda = state.agenda(day);
            let times = agenda.iter().filter(|(_, o)| o.uid == "dense").map(|(_, o)| o.start);
            assert_eq!(times.clone().count(), 1440, "selected {selected}");
            assert!(times.eq((0..1440).map(|minute| midnight + Duration::minutes(minute))));
        }
    }

    #[test]
    fn the_agenda_lists_a_day_whatever_month_is_on_screen() {
        let (store, _, home) = store_with_events();
        let mut s = CalendarState::new(store, d(2026, 12, 12), BRUSSELS);
        let titles = |s: &CalendarState, day| s.agenda(day).iter().map(|(_, o)| o.summary.clone()).collect::<Vec<_>>();
        assert_eq!(titles(&s, d(2026, 12, 14)), vec!["Standup"]);
        assert_eq!(titles(&s, d(2027, 1, 1)), vec!["Party"], "outside the month on screen, past midnight");
        assert!(titles(&s, d(2027, 1, 2)).is_empty());
        assert_eq!(titles(&s, d(2026, 12, 26)), vec!["Holiday"]);
        assert!(titles(&s, d(2026, 12, 27)).is_empty(), "an all-day event ends at midnight");
        s.toggle_calendar(home);
        assert!(titles(&s, d(2026, 12, 26)).is_empty(), "hidden calendars are left out");
        s.toggle_calendar(home);

        // A new event after a sync shows once the calendar is read again.
        let ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:9\r\nSUMMARY:Late\r\nDTSTART;VALUE=DATE:20261226\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        s.store.upsert_calendar_object(home, "https://x/home/9.ics", "e", ics).unwrap();
        assert_eq!(titles(&s, d(2026, 12, 26)), vec!["Holiday"], "kept until read again");
        s.reload();
        assert_eq!(titles(&s, d(2026, 12, 26)), vec!["Holiday", "Late"]);
    }

    /// Jeroen: a click on 1 January, shown grey in December, jumped to January.
    #[test]
    fn a_click_on_a_grey_day_selects_it_and_the_month_stays() {
        let (store, ..) = store_with_events();
        let mut s = CalendarState::new(store, d(2026, 12, 12), BRUSSELS);
        assert!(s.grid().contains(&d(2027, 1, 1)) && s.grid().contains(&d(2026, 11, 30)));
        s.select_shown(d(2027, 1, 1));
        assert_eq!((s.month, s.selected), (d(2026, 12, 1), d(2027, 1, 1)), "selected, December stays");
        s.select_shown(d(2026, 11, 30));
        assert_eq!((s.month, s.selected), (d(2026, 12, 1), d(2026, 11, 30)));
        // The arrow keys still turn the page, and so does a day that is not on screen.
        s.select_shown(d(2027, 1, 1));
        s.move_selection(1);
        assert_eq!((s.month, s.selected), (d(2027, 1, 1), d(2027, 1, 2)));
        s.select_shown(d(2027, 6, 15));
        assert_eq!(s.month, d(2027, 6, 1));
    }

    #[test]
    fn week_numbers_are_counted_the_european_way() {
        for (day, week) in [
            (d(2026, 12, 7), 50),
            (d(2026, 12, 13), 50),
            (d(2026, 12, 14), 51),
            (d(2026, 12, 28), 53),
            (d(2027, 1, 1), 53),
            (d(2027, 1, 3), 53),
            (d(2027, 1, 4), 1),
            (d(2025, 12, 29), 1),
        ] {
            assert_eq!(CalendarState::week_number(day), week, "{day}");
        }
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

    /// Review: "Calendar week view. Today: month view only."
    #[test]
    fn the_week_is_monday_to_sunday_and_pages_go_by_week() {
        let (store, ..) = store_with_events();
        let mut s = CalendarState::new(store, d(2026, 12, 12), BRUSSELS);
        assert_eq!(s.title(), "December 2026");
        s.set_mode(CalendarMode::Week);
        assert_eq!(s.week(), (7..=13).map(|day| d(2026, 12, day)).collect::<Vec<_>>(), "the 12th is a Saturday");
        assert_eq!(s.title(), "7 – 13 December 2026");
        s.page(1);
        assert_eq!(s.selected, d(2026, 12, 19));
        s.page(2);
        assert_eq!(s.week()[0], d(2026, 12, 28));
        assert_eq!(s.title(), "28 December 2026 – 3 January 2027");
        assert_eq!(s.day(d(2027, 1, 1))[0].occurrence.summary, "Party", "the week past the month's end has its events");
        s.page(-4);
        assert_eq!(s.title(), "30 November – 6 December 2026");
        // In the month view a page is a month again.
        s.set_mode(CalendarMode::Month);
        assert_eq!(s.title(), "December 2026");
        s.page(1);
        assert_eq!(s.month, d(2027, 1, 1));
    }

    fn timed(store: &Store, cal: CalendarId, uid: &str, start: &str, end: &str) {
        let ics = format!(
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nSUMMARY:{uid}\r\n\
             DTSTART;TZID=Europe/Brussels:{start}\r\nDTEND;TZID=Europe/Brussels:{end}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        store.upsert_calendar_object(cal, &format!("https://x/work/{uid}.ics"), "e", &ics).unwrap();
    }

    #[test]
    fn events_at_the_same_time_stand_side_by_side_in_the_week_view() {
        let (store, work, _) = store_with_events();
        timed(&store, work, "long", "20261215T090000", "20261215T120000");
        timed(&store, work, "early", "20261215T093000", "20261215T100000");
        timed(&store, work, "late", "20261215T103000", "20261215T113000");
        timed(&store, work, "alone", "20261215T140000", "20261215T141000");
        let s = CalendarState::new(store, d(2026, 12, 15), BRUSSELS);
        let day = s.day(d(2026, 12, 15));
        let found: Vec<(&str, u32, u32, usize, usize)> = s
            .blocks(d(2026, 12, 15))
            .iter()
            .map(|b| (day[b.index].occurrence.summary.as_str(), b.start_min, b.end_min, b.column, b.columns))
            .collect();
        assert_eq!(
            found,
            vec![
                ("long", 540, 720, 0, 2),
                // "late" starts when "early" is over: it takes the same column.
                ("early", 570, 600, 1, 2),
                ("late", 630, 690, 1, 2),
                // Ten minutes are drawn as half an hour, and it has the full width.
                ("alone", 840, 870, 0, 1),
            ]
        );
    }

    #[test]
    fn an_event_past_midnight_is_cut_at_the_day_and_all_day_events_are_left_out() {
        let (store, ..) = store_with_events();
        let s = CalendarState::new(store, d(2026, 12, 31), BRUSSELS);
        let span = |day| s.blocks(day).iter().map(|b| (b.start_min, b.end_min)).collect::<Vec<_>>();
        assert_eq!(span(d(2026, 12, 31)), vec![(20 * 60, 24 * 60)], "the party until midnight");
        assert_eq!(span(d(2027, 1, 1)), vec![(0, 120)], "and from midnight to two");
        assert_eq!(s.day(d(2026, 12, 24)).len(), 1);
        assert!(span(d(2026, 12, 24)).is_empty(), "the holiday is an all-day event");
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

    /// Speed: every reload parsed every stored event file again.
    #[test]
    fn reload_reads_only_changed_event_files() {
        let (store, work, _) = store_with_events();
        let mut s = CalendarState::new(store.clone(), d(2026, 12, 12), BRUSSELS);
        assert!(s.files_read > 0);
        s.reload();
        assert_eq!(s.files_read, 0, "nothing changed");
        let ics = "BEGIN:VEVENT\nUID:9\nSUMMARY:Dentist\nDTSTART:20261215T130000Z\nDTEND:20261215T133000Z\nEND:VEVENT";
        store.upsert_calendar_object(work, "https://x/work/9.ics", "e", ics).unwrap();
        s.reload();
        assert_eq!(s.files_read, 1);
        let moved = ics.replace("T13", "T15");
        store.upsert_calendar_object(work, "https://x/work/9.ics", "f", &moved).unwrap();
        s.reload();
        assert_eq!(s.files_read, 1);
        assert_eq!(s.day(d(2026, 12, 15))[0].occurrence.start.format("%H:%M").to_string(), "16:00");
        store.delete_calendar_objects(work, &["https://x/work/9.ics".into()]).unwrap();
        s.reload();
        assert_eq!(s.files_read, 0);
        assert!(s.day(d(2026, 12, 15)).is_empty(), "a removed file leaves the screen");
        assert!(!s.parsed.keys().any(|(_, url)| url.ends_with("/9.ics")), "and the memory");
    }
}
