//! Calendar reminders: which are due, what they say, snooze and dismiss.
//! Nothing is drawn here; `view/reminders.rs` shows the bar and the system notice.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, Utc};
use gpui::{SystemNotification, SystemNotificationAction};
use rustle_calendar::{Alarm, DisplayZone, VEvent};
use rustle_domain::CalendarId;
use rustle_storage::Store;
use tracing::warn;

/// How long "Snooze" hides a reminder.
pub const SNOOZE_MINUTES: i64 = 10;
/// Minimum planning horizon. Earlier alarms extend it for their own series.
const LOOK_AHEAD_DAYS: i64 = 31;
/// An event counts as going on for at least this long, so a reminder "at the start" is not lost.
const SHORTEST_EVENT: i64 = 15;
/// Keep dismissals for at least this many days after the event starts.
pub const KEEP_DONE_DAYS: i64 = 60;

pub const TAG_PREFIX: &str = "reminder-";
pub const ACTION_SNOOZE: &str = "snooze";
pub const ACTION_DISMISS: &str = "dismiss";

/// One reminder of one time an event happens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reminder {
    /// Calendar, event and start. The same for every reminder of that one time.
    pub event: String,
    /// The matching Graph resource ID, also used before the first sync after an upgrade.
    previous_event: Option<String>,
    /// A notification already delivered by Windows keeps its original tag across syncs.
    live_tag: Option<String>,
    pub calendar: CalendarId,
    pub title: String,
    pub location: String,
    pub start: NaiveDateTime,
    pub end: NaiveDateTime,
    pub all_day: bool,
    /// When it goes off.
    pub at: NaiveDateTime,
    at_utc: Option<DateTime<Utc>>,
    utc_bounds: Option<(DateTime<Utc>, DateTime<Utc>)>,
    second_pass: bool,
}

fn count(n: i64, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

fn day_name(day: NaiveDate, today: NaiveDate) -> String {
    match (day - today).num_days() {
        0 => "today".into(),
        1 => "tomorrow".into(),
        -1 => "yesterday".into(),
        _ => day.format("%a %-d %b").to_string(),
    }
}

impl Reminder {
    /// Graph also keeps its local resource aliases for sync and upgrade compatibility.
    pub fn key(&self) -> String {
        if self.previous_event.is_none()
            && let Some(key) = self.utc_key(&self.event)
        {
            return key;
        }
        self.key_for(&self.event)
    }

    // Only anchored occurrences have an absolute identity. Floating appointments and
    // all-day events must follow the local clock. Keep the start readable by cleanup.
    fn utc_key(&self, event: &str) -> Option<String> {
        let (start, _) = self.utc_bounds?;
        let at = self.at_utc?;
        let (id, _) = event.rsplit_once('|')?;
        Some(format!("{id}|{}|{}", start.format("%Y%m%dT%H%M"), at.format("%Y%m%dT%H%M%SZ")))
    }

    /// Either identifier can disappear on a later Graph sync.
    pub fn identities(&self) -> impl Iterator<Item = &str> {
        let other = self.previous_event.as_deref().filter(|id| *id != self.event.as_str());
        std::iter::once(self.event.as_str()).chain(other)
    }

    fn keys(&self) -> impl Iterator<Item = String> + '_ {
        self.identities().flat_map(move |event| {
            let utc = self.utc_key(event);
            let local = (utc.is_none() || self.previous_event.is_some()).then(|| self.key_for(event));
            utc.into_iter().chain(local)
        })
    }

    // Older versions saved display times. Graph 0.3.0 used the resource ID without
    // either autumn-hour suffix. Upgrade these keys when the same local time is seen.
    fn legacy_key(&self) -> Option<String> {
        let Some(old) = self.previous_event.as_deref() else {
            return self.utc_bounds.map(|_| self.key_for(&self.event));
        };
        let event = old.strip_suffix("#2").unwrap_or(old);
        Some(format!("{event}|{}", self.at.format("%Y%m%dT%H%M")))
    }

    fn key_for(&self, event: &str) -> String {
        // Bare Graph resource-ID keys are reserved for 0.3.0 dismissals, which
        // could refer to either pass. A new dismissal must identify the first
        // pass too, including when a later sync supplies a different iCalUId.
        let pass = if self.second_pass {
            "#2"
        } else if self.previous_event.as_deref() == Some(event) && !event.ends_with("#2") {
            "#1"
        } else {
            ""
        };
        format!("{event}|{}{pass}", self.at.format("%Y%m%dT%H%M"))
    }

    /// Short and safe for the system: Windows limits how long a tag may be.
    pub fn tag(&self) -> String {
        if let Some(tag) = &self.live_tag {
            return tag.clone();
        }
        let identity = &self.event;
        let hash =
            identity.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3));
        format!("{TAG_PREFIX}{hash:016x}")
    }

    pub fn shown_title(&self) -> &str {
        if self.title.trim().is_empty() { "(no title)" } else { self.title.trim() }
    }

    fn order_at(&self) -> NaiveDateTime {
        self.at_utc.map_or(self.at, |t| t.naive_utc())
    }

    fn over(&self, now: NaiveDateTime, instant: Option<DateTime<Utc>>) -> bool {
        if let (Some((start, end)), Some(instant)) = (self.utc_bounds, instant) {
            return instant >= end.max(start + Duration::minutes(SHORTEST_EVENT));
        }
        now >= self.end.max(self.start + Duration::minutes(SHORTEST_EVENT))
    }

    /// Like "09:30 – 09:45 · in 15 minutes" or "All day tomorrow".
    pub fn when_text(&self, zone: &DisplayZone, instant: DateTime<Utc>) -> String {
        let now = zone.show(instant);
        let today = now.date();
        if self.all_day {
            return format!("All day {}", day_name(self.start.date(), today));
        }
        let times = if self.end > self.start && self.end.date() == self.start.date() {
            format!("{} – {}", self.start.format("%H:%M"), self.end.format("%H:%M"))
        } else {
            self.start.format("%H:%M").to_string()
        };
        // Local times can repeat or skip an hour. Only floating events follow the wall clock.
        let remaining = match self.utc_bounds {
            Some((start, _)) => start - instant,
            None => self.start - now,
        };
        let seconds = remaining.num_seconds();
        let how_far = if self.start.date() != today {
            let name = day_name(self.start.date(), today);
            if seconds > 0 { name } else { format!("started {name}") }
        } else if seconds > 0 {
            // Rounded up: 14 minutes and 10 seconds to go reads "in 15 minutes".
            let minutes = (seconds + 59) / 60;
            match (minutes / 60, minutes % 60) {
                (0, m) => format!("in {}", count(m, "minute", "minutes")),
                (h, 0) => format!("in {}", count(h, "hour", "hours")),
                (h, m) => format!("in {} {}", count(h, "hour", "hours"), count(m, "minute", "minutes")),
            }
        } else {
            match -seconds / 60 {
                0 => "now".into(),
                m if m < 60 => format!("started {} ago", count(m, "minute", "minutes")),
                _ => "already started".into(),
            }
        };
        format!("{times} · {how_far}")
    }

    /// The system's notice (on Windows a toast) with Snooze and Dismiss buttons.
    /// With `private`, the event's title and place stay out: only the time is shown.
    pub fn notice(&self, zone: &DisplayZone, instant: DateTime<Utc>, private: bool) -> SystemNotification {
        let mut body = self.when_text(zone, instant);
        if !private && !self.location.trim().is_empty() {
            body.push('\n');
            body.push_str(self.location.trim());
        }
        SystemNotification {
            tag: self.tag().into(),
            title: if private { "Calendar reminder".into() } else { self.shown_title().to_string().into() },
            body: crate::notify::body_text(body),
            actions: vec![
                SystemNotificationAction {
                    id: ACTION_SNOOZE.into(),
                    label: format!("Snooze {SNOOZE_MINUTES} min").into(),
                },
                SystemNotificationAction { id: ACTION_DISMISS.into(), label: "Dismiss".into() },
            ],
        }
    }
}

fn horizon(events: &[VEvent], now: NaiveDateTime) -> NaiveDateTime {
    let mut days = LOOK_AHEAD_DAYS;
    for event in events {
        for alarm in &event.alarms {
            let ahead = match alarm {
                Alarm::FromStart(d) | Alarm::FromEnd(d) => -d.num_days(),
                Alarm::CalendarDays { offset, .. } => -offset.nominal_days - offset.exact_secs / 86_400,
                Alarm::At(_) => event.start.as_ref().map_or(0, |t| (t.naive() - now).num_days()),
            };
            // Include partial days and the difference between event and display zones.
            days = days.max(ahead + 3);
        }
    }
    Duration::try_days(days).and_then(|d| now.checked_add_signed(d)).unwrap_or(NaiveDateTime::MAX)
}

#[cfg(test)]
pub(crate) fn find(store: &Store, zone: &DisplayZone, now: NaiveDateTime) -> Vec<Reminder> {
    find_for_plan(store, zone, now, false)
}

/// Every reminder of an event that is not over yet, earliest first.
pub fn find_for_plan(store: &Store, zone: &DisplayZone, now: NaiveDateTime, mut tidy: bool) -> Vec<Reminder> {
    let calendars = store.all_calendars().unwrap_or_else(|e| {
        tidy = false;
        warn!(error = %e, "could not read calendars for the reminders");
        Vec::new()
    });
    let instant = zone.to_utc(now);
    let mut out = Vec::new();
    let mut pending = crate::calendar_state::PendingSeries::default();
    // Web calendars never remind: their text comes from someone else's web server.
    for cal in calendars.into_iter().filter(|c| !c.web) {
        let files = match store.calendar_files(cal.id) {
            Ok(files) => files,
            Err(e) => {
                tidy = false;
                warn!(calendar = cal.id.0, error = %e, "could not read events for the reminders");
                continue;
            }
        };
        // Keep cancellations and alarm-less overrides with their series when expanding it.
        let mut series: HashMap<_, Vec<VEvent>> = HashMap::new();
        for (file, ics) in &files {
            for event in rustle_calendar::parse(ics) {
                // Graph expands each occurrence into a separate resource.
                let old = rustle_protocol::graph::previous_uid(file, ics);
                series.entry((event.uid.clone(), old)).or_default().push(event);
            }
        }
        match pending.read(store, &cal) {
            Ok(events) => {
                for (event, old) in events {
                    series.entry((event.uid.clone(), old)).or_default().push(event);
                }
            }
            Err(e) => {
                tidy = false;
                warn!(calendar = cal.id.0, error = %e, "could not read retained events for reminders");
            }
        }
        let alarmed = series.iter().filter(|(_, events)| events.iter().any(|e| !e.alarms.is_empty()));
        for (old, occ) in alarmed.flat_map(|((_, old), events)| {
            let plan = rustle_calendar::expand_for_reminders(events, now, horizon(events, now), zone);
            tidy &= !plan.truncated;
            plan.occurrences.into_iter().map(move |occ| (old, occ))
        }) {
            let second = occ.utc_bounds.is_some_and(|(start, _)| Some(start) != zone.to_utc(occ.start));
            let pass = if second { "#2" } else { "" };
            let key = |uid: &str| format!("{}|{uid}|{}{pass}", cal.id.0, occ.start.format("%Y%m%dT%H%M"));
            let event = key(&occ.uid);
            let previous_event = old.as_deref().map(key);
            for (at, at_utc) in occ.reminders.into_iter().zip(occ.reminder_utc) {
                let r = Reminder {
                    event: event.clone(),
                    previous_event: previous_event.clone(),
                    live_tag: None,
                    calendar: cal.id,
                    title: occ.summary.clone(),
                    location: occ.location.clone(),
                    start: occ.start,
                    end: occ.end,
                    all_day: occ.all_day,
                    at,
                    at_utc,
                    utc_bounds: occ.utc_bounds,
                    second_pass: at_utc.is_some() && at_utc != zone.to_utc(at),
                };
                if !r.over(now, instant) {
                    out.push(r);
                }
            }
        }
    }
    // Old keys have the start but no end. Wait for a complete scan before retiring them.
    if tidy {
        let instant = instant.unwrap_or_else(|| now.and_utc());
        let before = instant - Duration::days(KEEP_DONE_DAYS);
        let active = out
            .iter()
            .filter(|r| {
                r.start.date() <= before.date_naive()
                    || r.utc_bounds.is_some_and(|(start, _)| start.date_naive() <= before.date_naive())
            })
            .flat_map(|r| r.keys().chain(r.legacy_key()))
            .collect();
        if let Err(e) = store.reminders_forget_before_except(before.timestamp(), &active) {
            warn!(error = %e, "could not tidy the dismissed reminders");
        }
    }
    out.sort_by(|a, b| (a.order_at(), &a.event).cmp(&(b.order_at(), &b.event)));
    out
}

/// The reminders the window knows about, and the ones on screen.
#[derive(Default)]
pub struct Reminders {
    planned: Vec<Reminder>,
    /// On screen now, oldest first. One line per event.
    pub showing: Vec<Reminder>,
    /// Event → when it may show again, stored in UTC.
    snoozed: HashMap<String, NaiveDateTime>,
    /// Keys of dismissed reminders.
    done: HashSet<String>,
    /// Event → the reminder time that was already on screen before a lock: it comes back
    /// on screen without a second notice.
    quiet: HashMap<String, (NaiveDateTime, String)>,
    /// Tags of every notice shown since the start: a line can leave `showing` (its event
    /// ended, moved or was deleted) while its notice stays in the Windows notification list.
    pub notified: HashSet<String>,
}

/// A lock keeps only event ids, times and opaque tags, never titles or places.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeptReminders {
    snoozed: HashMap<String, NaiveDateTime>,
    shown: HashMap<String, (NaiveDateTime, String)>,
}

impl Reminders {
    pub fn with_done(done: HashSet<String>) -> Self {
        Self { done, ..Default::default() }
    }

    pub fn restore_snoozes(&mut self, deadlines: HashMap<String, i64>) {
        for (event, seconds) in deadlines {
            if let Some(until) = DateTime::from_timestamp(seconds, 0) {
                self.snoozed.insert(event, until.naive_utc());
            }
        }
    }

    /// For a lock: what is snoozed and what is on screen, so neither goes off again after unlocking.
    pub fn keep_over_lock(&self) -> KeptReminders {
        KeptReminders {
            snoozed: self.snoozed.clone(),
            shown: self
                .showing
                .iter()
                .flat_map(|r| r.identities().map(move |id| (id.to_string(), (r.order_at(), r.tag()))))
                .collect(),
        }
    }

    /// After unlocking: take back what [`Self::keep_over_lock`] kept.
    pub fn restore(&mut self, kept: KeptReminders) {
        self.snoozed.extend(kept.snoozed);
        self.quiet.extend(kept.shown);
    }

    #[cfg(test)]
    pub fn plan(&mut self, found: Vec<Reminder>) {
        self.replan(found);
    }

    /// Keep a decision across successive Graph syncs even if first the resource ID
    /// changes and then the iCalUId disappears. Only save newly learned aliases.
    pub fn plan_saved(&mut self, found: Vec<Reminder>, store: &Store, now: DateTime<Utc>) {
        let (keys, deadlines) = self.replan(found);
        if let Err(e) = store.reminders_mark_done(&keys, now.timestamp()) {
            warn!(error = %e, "could not save the new identifiers of dismissed reminders");
        }
        for (id, until) in deadlines {
            if until > now.naive_utc()
                && let Err(e) = store.snooze_reminder(&id, until.and_utc().timestamp())
            {
                warn!(error = %e, "could not save the new identifier of a snoozed reminder");
            }
        }
    }

    /// Take a fresh list from the calendar. A line on screen leaves with its
    /// event when the event is over, was deleted or was moved.
    fn replan(&mut self, found: Vec<Reminder>) -> (Vec<String>, HashMap<String, NaiveDateTime>) {
        let mut keys = Vec::new();
        let mut deadlines = HashMap::new();
        for r in &found {
            if let Some(legacy) = r.legacy_key() {
                if self.done.contains(&legacy) || r.keys().any(|key| self.done.contains(&key)) {
                    for key in r.keys() {
                        if self.done.insert(key.clone()) {
                            keys.push(key);
                        }
                    }
                }
                let until = r.identities().filter_map(|id| self.snoozed.get(id)).copied().max();
                if let Some(until) = until {
                    for id in r.identities() {
                        if self.snoozed.insert(id.to_string(), until) != Some(until) {
                            deadlines.insert(id.to_string(), until);
                        }
                    }
                }
            }
        }
        self.showing.retain_mut(|shown| {
            let same = |r: &&Reminder| {
                let same_resource = r.previous_event.is_some() && r.previous_event == shown.previous_event;
                (r.event == shown.event || same_resource) && r.at == shown.at && r.at_utc == shown.at_utc
            };
            let Some(updated) = found.iter().find(same) else { return false };
            let tag = shown.tag();
            shown.clone_from(updated);
            shown.live_tag = Some(tag);
            true
        });
        self.planned = found;
        (keys, deadlines)
    }

    #[cfg(test)]
    fn tick(&mut self, now: NaiveDateTime) -> Vec<Reminder> {
        self.tick_at(now, None)
    }

    /// Put what became due on screen and return it, so a notice can be shown for each.
    pub fn tick_at(&mut self, now: NaiveDateTime, instant: Option<DateTime<Utc>>) -> Vec<Reminder> {
        let clock = instant.map_or(now, |t| t.naive_utc());
        // Drop reminders whose events have ended without waiting for the next calendar reload.
        self.showing.retain(|r| !r.over(now, instant));
        self.snoozed.retain(|_, until| *until > clock);
        // Several reminders of one event can be due together (a day before and
        // a quarter before, after a weekend): only the latest one is shown.
        let mut due: Vec<&Reminder> = Vec::new();
        for r in &self.planned {
            let early = r.at_utc.zip(instant).map_or(r.at > now, |(at, current)| at > current);
            if early || r.over(now, instant) || self.done.contains(&r.key()) {
                continue;
            }
            match due.iter_mut().find(|d| d.event == r.event) {
                Some(d) if d.order_at() < r.order_at() => *d = r,
                Some(_) => {}
                None => due.push(r),
            }
        }
        let mut fresh = Vec::new();
        for r in due {
            if self.snoozed.contains_key(&r.event) {
                continue;
            }
            let current = self.showing.iter().position(|s| s.event == r.event);
            if current.is_some_and(|ix| self.showing[ix].order_at() >= r.order_at()) {
                continue;
            }
            let mut line = r.clone();
            for id in r.identities() {
                if let Some(previous) = self.quiet.remove(id) {
                    // A Graph resource ID may have changed while locked. Consume
                    // every alias of this notice, even one absent from this sync.
                    self.quiet.retain(|_, other| *other != previous);
                    let (at, tag) = previous;
                    if at == r.order_at() {
                        line.live_tag = Some(tag);
                    }
                }
            }
            let silent = line.live_tag.is_some();
            match current {
                Some(ix) => {
                    line.live_tag = Some(self.showing[ix].tag());
                    self.showing[ix] = line.clone();
                }
                None => self.showing.push(line.clone()),
            }
            if !silent {
                self.notified.insert(line.tag());
                fresh.push(line);
            }
        }
        fresh
    }

    /// Hide the line for a while. It comes back with a new notice.
    pub fn snooze(&mut self, event: &str, now: NaiveDateTime) {
        if let Some(ix) = self.showing.iter().position(|r| r.event == event) {
            let shown = self.showing.remove(ix);
            let until = now + Duration::minutes(SNOOZE_MINUTES);
            self.snoozed.extend(shown.identities().map(|id| (id.to_string(), until)));
        }
    }

    /// Take the line away for good. Returns the keys to remember: this reminder
    /// and earlier ones of the same event. A later one still goes off.
    pub fn dismiss(&mut self, event: &str) -> Vec<String> {
        let Some(ix) = self.showing.iter().position(|r| r.event == event) else { return Vec::new() };
        let shown = self.showing.remove(ix);
        self.snoozed.remove(event);
        let mut keys: Vec<String> = self
            .planned
            .iter()
            .filter(|r| r.event == event && r.order_at() <= shown.order_at())
            .flat_map(Reminder::keys)
            .collect();
        keys.extend(shown.keys());
        keys.sort();
        keys.dedup();
        self.done.extend(keys.iter().cloned());
        keys
    }

    pub fn dismiss_all(&mut self) -> Vec<String> {
        let events: Vec<String> = self.showing.iter().map(|r| r.event.clone()).collect();
        events.iter().flat_map(|e| self.dismiss(e)).collect()
    }

    pub fn by_tag(&self, tag: &str) -> Option<&Reminder> {
        self.showing.iter().find(|r| r.tag() == tag)
    }

    /// The next moment something goes off, for the log.
    pub fn next(&self, now: NaiveDateTime) -> Option<NaiveDateTime> {
        self.planned.iter().filter(|r| r.at > now && !self.done.contains(&r.key())).map(|r| r.at).min()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    mod dense_and_long;
    pub(crate) mod graph;
    mod pending;

    const BRUSSELS: DisplayZone = DisplayZone::Zone(chrono_tz::Europe::Brussels);

    /// Review finding (lock when away): after unlocking, a snoozed reminder came back at once
    /// and one already on screen sent a second notice.
    #[test]
    fn a_lock_keeps_snoozed_and_shown_reminders_quiet() {
        let store = store_with_dentist();
        let planned = || crate::reminders::find(&store, &BRUSSELS, at(14, 0, 0));
        let mut before = Reminders::default();
        before.plan(planned());
        assert_eq!(before.tick(at(14, 9, 46)).len(), 1, "the notice goes off once");

        let mut after = Reminders::default();
        after.restore(before.keep_over_lock());
        after.plan(planned());
        assert!(after.tick(at(14, 9, 50)).is_empty(), "no second notice");
        assert_eq!(after.showing.len(), 1, "but the line is back on screen");

        before.snooze(&before.showing[0].event.clone(), at(14, 9, 50));
        let mut after = Reminders::default();
        after.restore(before.keep_over_lock());
        after.plan(planned());
        assert!(after.tick(at(14, 9, 52)).is_empty(), "still snoozed");
        assert!(after.showing.is_empty());
    }

    pub(crate) fn at(day: u32, h: u32, m: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, day).unwrap().and_hms_opt(h, m, 0).unwrap()
    }

    fn utc_at(day: u32, h: u32, m: u32) -> DateTime<Utc> {
        BRUSSELS.to_utc(at(day, h, m)).unwrap()
    }

    pub(crate) const ALARM_15: &str = "BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\n";
    pub(crate) const ALARM_DAY: &str = "BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-P1D\r\nEND:VALARM\r\n";

    /// Add a made-up event to the first calendar. Times are plain clock times
    /// like `20261214T100000` (no zone), so tests read the same on every computer.
    pub(crate) fn add_event(store: &Store, id: &str, title: &str, start: &str, end: &str, extra: &str) {
        let cal = store.all_calendars().unwrap()[0].id;
        let ics = format!(
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:{id}\r\nSUMMARY:{title}\r\nDTSTART:{start}\r\nDTEND:{end}\r\n\
             {extra}END:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        store.upsert_calendar_object(cal, &format!("https://x/work/{id}.ics"), "e", &ics).unwrap();
    }

    pub(crate) const DENTIST_PLACE: &str = "LOCATION:Main street 5\r\n";

    /// The calendar fixture plus a dentist visit on 14 December, 10:00 to 10:30, with a reminder 15 minutes before.
    pub(crate) fn store_with_dentist() -> Store {
        let (store, ..) = crate::calendar_state::tests::store_with_events();
        add_event(
            &store,
            "dentist",
            "Dentist",
            "20261214T100000",
            "20261214T103000",
            &format!("{DENTIST_PLACE}{ALARM_15}"),
        );
        store
    }

    fn store() -> Store {
        store_with_dentist()
    }

    fn titles(list: &[Reminder]) -> Vec<&str> {
        list.iter().map(|r| r.title.as_str()).collect()
    }

    #[test]
    fn dense_repeats_keep_every_imminent_reminder() {
        let (store, ..) = crate::calendar_state::tests::store_with_events();
        add_event(
            &store,
            "dense",
            "Check",
            "20261130T090000",
            "20261130T090500",
            "RRULE:FREQ=MINUTELY;INTERVAL=5;COUNT=12096\r\n\
             BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:PT0S\r\nEND:VALARM\r\n",
        );
        let start = at(1, 9, 0) - Duration::days(1);
        let mut plan = Reminders::default();
        plan.plan(find(&store, &BRUSSELS, start));
        for minute in [0, 5, 10, 15] {
            let at = start + Duration::minutes(minute);
            assert_eq!(titles(&plan.tick(at)), ["Check"], "{at}");
        }
    }

    /// Review: "Reminders: VALARM is ignored today."
    #[test]
    fn a_reminder_shows_when_its_time_comes_and_only_once() {
        let store = store();
        let mut r = Reminders::default();
        r.plan(find(&store, &BRUSSELS, at(14, 8, 0)));
        assert!(r.tick(at(14, 9, 44)).is_empty(), "a minute too early");
        let fresh = r.tick(at(14, 9, 45));
        assert_eq!(titles(&fresh), vec!["Dentist"]);
        assert_eq!(fresh[0].when_text(&BRUSSELS, utc_at(14, 9, 45)), "10:00 – 10:30 · in 15 minutes");
        assert_eq!(titles(&r.showing), vec!["Dentist"]);
        assert!(r.tick(at(14, 9, 46)).is_empty(), "not announced twice");
        assert_eq!(r.showing.len(), 1);
        assert_eq!(r.next(at(14, 8, 0)), Some(at(14, 9, 45)));
    }

    /// Review: a web calendar's text comes from someone else's server; it
    /// must not pop up reminders.
    #[test]
    fn web_calendars_never_remind() {
        let store = Store::open_in_memory().unwrap();
        let acc =
            store.insert_account(&rustle_accounts::preset(rustle_domain::Provider::Custom, "me@x.org", "Me")).unwrap();
        let web = store.add_web_calendar(acc, "https://x.example/f.ics", "Feed").unwrap();
        let ics = format!(
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:w\r\nSUMMARY:Call me\r\nDTSTART:20261214T100000\r\n\
             DTEND:20261214T103000\r\n{ALARM_15}END:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        store.replace_web_calendar(web, &ics, 1).unwrap();
        assert!(find(&store, &BRUSSELS, at(14, 8, 0)).is_empty());
    }

    #[test]
    fn events_without_a_reminder_and_events_that_are_over_stay_quiet() {
        let store = store();
        // The standup of the fixture has no VALARM. The dentist is over at 10:30.
        assert_eq!(titles(&find(&store, &BRUSSELS, at(14, 8, 0))), vec!["Dentist"]);
        assert!(find(&store, &BRUSSELS, at(14, 10, 30)).is_empty());
        // Started but not over: still worth showing when the program starts late.
        let mut r = Reminders::default();
        r.plan(find(&store, &BRUSSELS, at(14, 10, 5)));
        let fresh = r.tick(at(14, 10, 5));
        assert_eq!(fresh[0].when_text(&BRUSSELS, utc_at(14, 10, 5)), "10:00 – 10:30 · started 5 minutes ago");
        // When it is over the line leaves by itself.
        r.plan(find(&store, &BRUSSELS, at(14, 10, 31)));
        assert!(r.showing.is_empty());
    }

    #[test]
    fn snooze_brings_it_back_and_dismiss_does_not() {
        let store = store();
        let mut r = Reminders::default();
        r.plan(find(&store, &BRUSSELS, at(14, 9, 0)));
        let event = r.tick(at(14, 9, 45))[0].event.clone();
        r.snooze(&event, at(14, 9, 46));
        assert!(r.showing.is_empty());
        assert!(r.tick(at(14, 9, 55)).is_empty(), "nine minutes later: still snoozed");
        assert_eq!(titles(&r.tick(at(14, 9, 56))), vec!["Dentist"], "back after ten minutes, with a new notice");
        assert!(r.tick(at(14, 9, 57)).is_empty());

        let keys = r.dismiss(&event);
        assert_eq!(keys.len(), 1);
        assert!(r.showing.is_empty());
        assert!(r.tick(at(14, 9, 58)).is_empty());
        // After a restart the stored keys keep it away.
        let mut again = Reminders::with_done(keys.into_iter().collect());
        again.plan(find(&store, &BRUSSELS, at(14, 9, 59)));
        assert!(again.tick(at(14, 9, 59)).is_empty());
    }

    #[test]
    fn two_reminders_of_one_event_make_one_line() {
        let store = store();
        add_event(&store, "trip", "Trip", "20261216T080000", "20261216T180000", &format!("{ALARM_DAY}{ALARM_15}"));
        // The day before: the first reminder.
        let mut r = Reminders::default();
        r.plan(find(&store, &BRUSSELS, at(15, 8, 0)));
        let first = r.tick(at(15, 8, 0));
        assert_eq!(first[0].when_text(&BRUSSELS, utc_at(15, 8, 0)), "08:00 – 18:00 · tomorrow");
        // Left on screen until the second one: it takes the place of the first, with a new notice.
        r.plan(find(&store, &BRUSSELS, at(16, 7, 45)));
        let second = r.tick(at(16, 7, 45));
        assert_eq!(second.len(), 1);
        assert_eq!(r.showing.len(), 1, "{:?}", r.showing);
        assert_eq!(r.showing[0].at, at(16, 7, 45));
        // Dismissing the first one early must not silence the second.
        let mut r = Reminders::default();
        r.plan(find(&store, &BRUSSELS, at(15, 8, 0)));
        let event = r.tick(at(15, 8, 0))[0].event.clone();
        assert_eq!(r.dismiss(&event).len(), 1);
        assert_eq!(titles(&r.tick(at(16, 7, 45))), vec!["Trip"]);
        // Program started after both: one line, and one dismiss settles both.
        let mut late = Reminders::default();
        late.plan(find(&store, &BRUSSELS, at(16, 7, 50)));
        assert_eq!(late.tick(at(16, 7, 50)).len(), 1);
        assert_eq!(late.dismiss(&event).len(), 2);
        assert!(late.tick(at(16, 7, 51)).is_empty());
    }

    #[test]
    fn a_deleted_or_moved_event_takes_its_line_along() {
        let store = store();
        let mut r = Reminders::default();
        r.plan(find(&store, &BRUSSELS, at(14, 9, 45)));
        assert_eq!(r.tick(at(14, 9, 45)).len(), 1);
        // Moved to the afternoon on the phone.
        add_event(&store, "dentist", "Dentist", "20261214T150000", "20261214T153000", ALARM_15);
        r.plan(find(&store, &BRUSSELS, at(14, 9, 46)));
        assert!(r.showing.is_empty());
        assert!(r.tick(at(14, 9, 46)).is_empty());
        assert_eq!(titles(&r.tick(at(14, 14, 45))), vec!["Dentist"], "it reminds again for the new time");
    }

    #[test]
    fn only_the_second_pass_of_the_autumn_hour_is_due() {
        use chrono::TimeZone;
        let (store, ..) = crate::calendar_state::tests::store_with_events();
        add_event(&store, "late", "Late", "20261025T013000Z", "20261025T014500Z", ALARM_15);
        let first = Utc.with_ymd_and_hms(2026, 10, 25, 0, 15, 0).unwrap();
        let second = first + Duration::hours(1);
        let now = BRUSSELS.show(first);
        let mut reminders = Reminders::default();
        reminders.plan(find(&store, &BRUSSELS, now));
        assert!(reminders.tick_at(now, Some(first)).is_empty());
        assert_eq!(titles(&reminders.tick_at(now, Some(second))), vec!["Late"]);
    }

    #[test]
    fn the_countdown_uses_elapsed_time_across_the_repeated_autumn_hour() {
        use chrono::TimeZone;
        let (store, ..) = crate::calendar_state::tests::store_with_events();
        let alarm = ALARM_15.replace("-PT15M", "-PT30M");
        add_event(&store, "late", "Late", "20261025T011500Z", "20261025T021500Z", &alarm);

        // Brussels turns the clock back from 03:00 to 02:00 between the alarm and the start.
        let first = Utc.with_ymd_and_hms(2026, 10, 25, 0, 45, 0).unwrap();
        let second = first + Duration::hours(1);
        let now = BRUSSELS.show(first);
        assert_eq!(BRUSSELS.show(second), now);
        let mut reminders = Reminders::default();
        reminders.plan(find(&store, &BRUSSELS, now));
        let fresh = reminders.tick_at(now, Some(first));
        assert_eq!(titles(&fresh), vec!["Late"]);
        let notice = fresh[0].notice(&BRUSSELS, first, false);
        assert_eq!(notice.body.as_ref(), "02:15 – 03:15 · in 30 minutes");
        let line = &reminders.showing[0];
        assert_eq!(line.when_text(&BRUSSELS, first), "02:15 – 03:15 · in 30 minutes");
        let start = first + Duration::minutes(30);
        assert_eq!(line.when_text(&BRUSSELS, start), "02:15 – 03:15 · now");
        assert_eq!(line.when_text(&BRUSSELS, second), "02:15 – 03:15 · started 30 minutes ago");
        assert!(reminders.tick_at(now, Some(second)).is_empty(), "no second notice");
    }

    #[test]
    fn a_long_lead_time_extends_the_planning_window() {
        let (store, ..) = crate::calendar_state::tests::store_with_events();
        let alarm = "BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-P45D\r\nEND:VALARM\r\n";
        add_event(&store, "far", "Far", "20270128T100000", "20270128T103000", alarm);
        let mut reminders = Reminders::default();
        reminders.plan(find(&store, &BRUSSELS, at(14, 9, 59)));
        assert_eq!(titles(&reminders.tick(at(14, 10, 0))), vec!["Far"]);
    }

    #[test]
    fn a_dismissal_ninety_days_before_a_meeting_survives_startup_cleanup() {
        let (store, ..) = crate::calendar_state::tests::store_with_events();
        let now = at(14, 10, 0);
        let start = now + Duration::days(90);
        let stamp = |t: NaiveDateTime| t.format("%Y%m%dT%H%M%S").to_string();
        let alarm = ALARM_DAY.replace("-P1D", "-P90D");
        add_event(&store, "trip|abroad", "Trip", &stamp(start), &stamp(start + Duration::hours(1)), &alarm);
        let mut r = Reminders::default();
        r.plan(find(&store, &BRUSSELS, now));
        let event = r.tick(now)[0].event.clone();
        let done = r.dismiss(&event);
        store.reminders_mark_done(&done, now.and_utc().timestamp()).unwrap();

        let restart = now + Duration::days(61);
        let clean = |t: NaiveDateTime| {
            let cutoff = t - Duration::days(KEEP_DONE_DAYS);
            store.reminders_forget_before(cutoff.and_utc().timestamp())
        };
        assert_eq!(clean(restart).unwrap(), 0);
        let mut again = Reminders::with_done(store.reminders_done().unwrap());
        again.plan(find(&store, &BRUSSELS, restart));
        assert_eq!(again.planned.len(), 1);
        assert!(again.tick(restart).is_empty());
        assert_eq!(clean(start + Duration::days(KEEP_DONE_DAYS + 1)).unwrap(), 1);
    }

    #[test]
    fn startup_keeps_a_dismissal_until_a_ninety_day_event_ends() {
        let (store, ..) = crate::calendar_state::tests::store_with_events();
        let start = at(14, 10, 0);
        let end = start + Duration::days(90);
        let end_stamp = end.format("%Y%m%dT%H%M%S").to_string();
        add_event(&store, "trip|abroad", "Trip", "20261214T100000", &end_stamp, ALARM_15);
        let mut live = Reminders::default();
        live.plan(find(&store, &BRUSSELS, start));
        let event = live.tick(start)[0].event.clone();
        let keys = live.dismiss(&event);
        store.reminders_mark_done(&keys, start.and_utc().timestamp()).unwrap();

        let restart = start + Duration::days(61);
        let found = find_for_plan(&store, &BRUSSELS, restart, true);
        assert_eq!(titles(&found), ["Trip"]);
        let mut again = Reminders::with_done(store.reminders_done().unwrap());
        again.plan(found);
        assert!(again.tick(restart).is_empty());
        assert!(find_for_plan(&store, &BRUSSELS, end, true).is_empty());
        assert!(store.reminders_done().unwrap().is_empty());
    }

    #[test]
    fn moving_the_alarm_later_removes_the_line_until_the_new_time() {
        let store = store();
        let mut reminders = Reminders::default();
        reminders.plan(find(&store, &BRUSSELS, at(14, 9, 45)));
        assert_eq!(reminders.tick(at(14, 9, 45)).len(), 1);
        let alarm = ALARM_15.replace("-PT15M", "-PT5M");
        add_event(&store, "dentist", "Dentist", "20261214T100000", "20261214T103000", &alarm);
        reminders.plan(find(&store, &BRUSSELS, at(14, 9, 46)));
        assert!(reminders.showing.is_empty());
        assert!(reminders.tick(at(14, 9, 46)).is_empty());
        assert_eq!(reminders.tick(at(14, 9, 55)).len(), 1);
    }

    #[test]
    fn the_text_says_how_far_away_it_is() {
        let r = |start: NaiveDateTime, end: NaiveDateTime, all_day: bool| Reminder {
            event: "1|a|x".into(),
            previous_event: None,
            live_tag: None,
            calendar: CalendarId(1),
            title: "  ".into(),
            location: " Room 2 ".into(),
            start,
            end,
            all_day,
            at: start,
            at_utc: None,
            utc_bounds: None,
            second_pass: false,
        };
        let now = utc_at(14, 9, 0);
        let timed = |start: NaiveDateTime| r(start, start + Duration::minutes(30), false).when_text(&BRUSSELS, now);
        assert_eq!(timed(at(14, 9, 0)), "09:00 – 09:30 · now");
        assert_eq!(timed(at(14, 9, 1)), "09:01 – 09:31 · in 1 minute");
        assert_eq!(timed(at(14, 10, 0)), "10:00 – 10:30 · in 1 hour");
        assert_eq!(timed(at(14, 11, 30)), "11:30 – 12:00 · in 2 hours 30 minutes");
        assert_eq!(timed(at(14, 7, 30)), "07:30 – 08:00 · already started");
        assert_eq!(timed(at(15, 9, 0)), "09:00 – 09:30 · tomorrow");
        assert_eq!(timed(at(18, 9, 0)), "09:00 – 09:30 · Fri 18 Dec");
        assert_eq!(r(at(13, 22, 0), at(14, 10, 0), false).when_text(&BRUSSELS, now), "22:00 · started yesterday");
        assert_eq!(r(at(15, 0, 0), at(16, 0, 0), true).when_text(&BRUSSELS, now), "All day tomorrow");
        assert_eq!(r(at(14, 0, 0), at(15, 0, 0), true).when_text(&BRUSSELS, now), "All day today");

        let private = r(at(14, 9, 15), at(14, 9, 45), false).notice(&BRUSSELS, now, true);
        assert_eq!(private.title.as_ref(), "Calendar reminder");
        assert_eq!(private.body.as_ref(), "09:15 – 09:45 · in 15 minutes", "no place");
        let notice = r(at(14, 9, 15), at(14, 9, 45), false).notice(&BRUSSELS, now, false);
        assert_eq!(notice.title.as_ref(), "(no title)");
        assert_eq!(notice.body.as_ref(), "09:15 – 09:45 · in 15 minutes\nRoom 2");
        let buttons: Vec<&str> = notice.actions.iter().map(|a| a.label.as_ref()).collect();
        assert_eq!(buttons, vec!["Snooze 10 min", "Dismiss"]);
        assert!(notice.tag.starts_with(TAG_PREFIX) && notice.tag.len() <= 32, "{}", notice.tag);
    }

    #[test]
    fn cancelled_recurrence_override_suppresses_reminder_and_edits_and_end_prune_promptly() {
        let (store, ..) = crate::calendar_state::tests::store_with_events();
        let cal = store.all_calendars().unwrap()[0].id;
        // Daily standup on Dec 14, 15, 16 with a 15-min alarm, where Dec 15 is cancelled (no VALARM on override).
        let ics = format!(
            "BEGIN:VCALENDAR\r\n\
             BEGIN:VEVENT\r\nUID:series1\r\nSUMMARY:Daily Sync\r\n\
             DTSTART:20261214T100000\r\nDTEND:20261214T103000\r\nRRULE:FREQ=DAILY;COUNT=3\r\n\
             {ALARM_15}END:VEVENT\r\n\
             BEGIN:VEVENT\r\nUID:series1\r\nRECURRENCE-ID:20261215T100000\r\nSTATUS:CANCELLED\r\n\
             SUMMARY:Daily Sync\r\nDTSTART:20261215T100000\r\nDTEND:20261215T103000\r\n\
             END:VEVENT\r\n\
             END:VCALENDAR\r\n"
        );
        store.upsert_calendar_object(cal, "https://x/work/series1.ics", "e1", &ics).unwrap();
        let found = find(&store, &BRUSSELS, at(14, 8, 0));
        let days: Vec<NaiveDate> = found.iter().map(|r| r.start.date()).collect();
        assert_eq!(
            days,
            vec![NaiveDate::from_ymd_opt(2026, 12, 14).unwrap(), NaiveDate::from_ymd_opt(2026, 12, 16).unwrap()],
            "cancelled Dec 15 occurrence must not produce a phantom reminder"
        );

        // Shown reminder updates title/location on plan(), and prunes on tick() once the event ends.
        let mut r = Reminders::default();
        r.plan(found);
        assert_eq!(r.tick(at(14, 9, 45)).len(), 1);
        assert_eq!(r.showing[0].title, "Daily Sync");

        let renamed = ics.replace("SUMMARY:Daily Sync", "SUMMARY:Daily Standup Room B");
        store.upsert_calendar_object(cal, "https://x/work/series1.ics", "e2", &renamed).unwrap();
        r.plan(find(&store, &BRUSSELS, at(14, 9, 50)));
        assert_eq!(r.showing[0].title, "Daily Standup Room B");

        // At 10:30 the Dec 14 event is over: tick() must remove it without waiting for plan().
        assert!(r.tick(at(14, 10, 30)).is_empty());
        assert!(r.showing.is_empty(), "ended reminder must be pruned immediately in tick()");
    }

    #[test]
    fn a_week_ahead_alarm_reaches_the_last_minute_of_a_dense_series() {
        let (store, ..) = crate::calendar_state::tests::store_with_events();
        add_event(
            &store,
            "minute",
            "Check",
            "20261130T090000",
            "20261130T090100",
            "RRULE:FREQ=MINUTELY;COUNT=10081\r\n\
             BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-P7D\r\nEND:VALARM\r\n",
        );
        let last = at(7, 9, 0);
        let now = last - Duration::days(7);
        let plan = find(&store, &BRUSSELS, now);
        assert!(plan.iter().any(|r| r.start == now && r.at == now - Duration::days(7)));
        assert!(plan.iter().any(|r| r.start == last && r.at == now));
    }

    #[test]
    fn a_dismissed_utc_reminder_stays_quiet_after_changing_display_zone() {
        let (store, ..) = crate::calendar_state::tests::store_with_events();
        add_event(&store, "trip", "Trip", "20261214T090000Z", "20261214T100000Z", ALARM_DAY);
        let now = at(13, 10, 0);
        let instant = utc_at(13, 10, 0);
        let mut live = Reminders::default();
        live.plan(find(&store, &BRUSSELS, now));
        let event = live.tick_at(now, Some(instant))[0].event.clone();
        store.reminders_mark_done(&live.dismiss(&event), instant.timestamp()).unwrap();

        let london = DisplayZone::Zone(chrono_tz::Europe::London);
        let later = instant + Duration::hours(1);
        let found = find_for_plan(&store, &london, london.show(later), true);
        assert_eq!(titles(&found), ["Trip"]);
        assert_eq!(found[0].at, at(13, 9, 0));
        let mut restart = Reminders::with_done(store.reminders_done().unwrap());
        restart.plan(found);
        assert!(restart.tick_at(london.show(later), Some(later)).is_empty());
    }
}
