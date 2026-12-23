//! Download event files and collect confirmed absences for reconciliation.

use std::collections::{HashMap, HashSet};

use rustle_calendar::{FileCheck, check_calendar_file};
use rustle_domain::{AccountId, CalendarId, folder_label};
use rustle_protocol::caldav::RemoteCalendar;
use rustle_storage::Store;
use tracing::{debug, instrument, warn};

use super::{CalendarReport, DavSession};
use crate::EngineError;

pub(crate) struct CalendarSnapshot {
    pub(crate) report: CalendarReport,
    pub(super) read: Vec<CalendarRead>,
}

impl CalendarSnapshot {
    /// The stored copy of this file is what the server has now: its calendar was
    /// read this round, the file is still listed, and its newest version was stored.
    pub(crate) fn confirms_event(&self, calendar: CalendarId, url: &str) -> bool {
        self.read.iter().any(|read| {
            read.id == calendar && read.gone.iter().all(|gone| gone != url) && read.stale.iter().all(|old| old != url)
        })
    }
}

pub(super) struct CalendarRead {
    id: CalendarId,
    pub(super) fetched: usize,
    /// Files that arrived whole but hold an event Rustle cannot read.
    pub(super) unreadable: usize,
    /// A file did not arrive whole, so this is not the whole calendar yet.
    pub(super) partial: bool,
    gone: Vec<String>,
    /// Listed files whose newest version was not stored: the copy Rustle has is an older one.
    stale: Vec<String>,
    updated: bool,
    ctag: Option<String>,
}

impl CalendarRead {
    /// `retain` is true while the account's calendars are not all read: a partly
    /// downloaded calendar then removes nothing, and the others keep a copy of what they remove.
    pub(super) fn apply(&self, store: &Store, retain: bool, may_remove: bool) -> Result<usize, EngineError> {
        if !self.updated || (self.partial && retain) || (!may_remove && !self.gone.is_empty()) {
            return Ok(0);
        }
        Ok(store.finish_calendar_snapshot(self.id, self.ctag.as_deref(), &self.gone, retain)?)
    }
}

/// Return the read snapshot or None when the address changed mid-sync.
///
/// Each downloaded file is judged on its own. One that Rustle cannot read, or
/// that did not arrive whole, is skipped and its last good copy stays; the
/// other files are stored.
#[instrument(skip_all, fields(calendar = %folder_label(&cal.name)))]
pub(super) async fn sync_one(
    store: &Store,
    dav: &dyn DavSession,
    account: AccountId,
    cal: &RemoteCalendar,
    address_changed: &(dyn Fn() -> Result<bool, EngineError> + Sync),
) -> Result<Option<CalendarRead>, EngineError> {
    if address_changed()? {
        return Ok(None);
    }
    let id = store.upsert_calendar(account, &cal.url, &cal.name, cal.color.as_deref())?;
    store.set_calendar_rights(id, cal.can_edit, cal.is_default)?;
    if cal.ctag.is_some() && store.calendar_ctag(id)? == cal.ctag {
        let unchanged = CalendarRead {
            id,
            fetched: 0,
            unreadable: 0,
            partial: false,
            gone: Vec::new(),
            stale: Vec::new(),
            updated: false,
            ctag: None,
        };
        return Ok(Some(unchanged));
    }
    let local = store.calendar_etags(id)?;
    let listed = dav.list_events(&cal.url).await?;
    if address_changed()? {
        return Ok(None);
    }
    let changed: Vec<String> =
        listed.iter().filter(|o| local.get(&o.url) != Some(&o.etag)).map(|o| o.url.clone()).collect();
    let listed_urls: HashSet<&str> = listed.iter().map(|o| o.url.as_str()).collect();
    if listed_urls.len() != listed.len() || listed.iter().any(|o| o.url.is_empty() || o.etag.trim().is_empty()) {
        return Err(EngineError::Server("invalid calendar listing".into()));
    }
    let gone: Vec<String> = local.keys().filter(|url| !listed_urls.contains(url.as_str())).cloned().collect();
    let (mut fetched, mut unreadable, mut damaged) = (0, 0, 0);
    let mut unasked = false;
    let mut stale = Vec::new();
    if !changed.is_empty() {
        let events = dav.fetch_events(&cal.url, &changed).await?;
        if address_changed()? {
            return Ok(None);
        }
        let mut copies: HashMap<&str, usize> = HashMap::new();
        for obj in &events {
            *copies.entry(obj.url.as_str()).or_default() += 1;
        }
        let mut wanted: HashSet<&str> = changed.iter().map(String::as_str).collect();
        for obj in &events {
            // A file that came twice says nothing certain: it counts as not delivered.
            if copies.get(obj.url.as_str()) != Some(&1) {
                continue;
            }
            // Nor does a file nobody asked for.
            if !wanted.remove(obj.url.as_str()) {
                unasked = true;
                continue;
            }
            let check = match obj.ics.as_deref() {
                Some(ics) if !obj.etag.trim().is_empty() => check_calendar_file(ics),
                _ => FileCheck::Damaged,
            };
            match (check, obj.ics.as_deref()) {
                (FileCheck::Complete, Some(ics)) => {
                    store.upsert_calendar_object(id, &obj.url, &obj.etag, ics)?;
                    fetched += 1;
                    continue;
                }
                (FileCheck::Unreadable, _) => unreadable += 1,
                _ => damaged += 1,
            }
            stale.push(obj.url.clone());
        }
        // Listed, but not (or twice) in the answer.
        damaged += wanted.len();
        stale.extend(wanted.into_iter().map(str::to_owned));
    }
    if address_changed()? {
        return Ok(None);
    }
    // A damaged download is asked for again next round, so its change mark is not kept.
    let partial = damaged > 0 || unasked;
    if unreadable > 0 || partial {
        warn!(fetched, unreadable, damaged, unasked, "event files skipped; their last good copies stay");
    }
    debug!(fetched, wanted = changed.len(), pending_removals = gone.len(), "calendar downloaded");
    let ctag = cal.ctag.clone().filter(|_| !partial);
    Ok(Some(CalendarRead { id, fetched, unreadable, partial, gone, stale, updated: true, ctag }))
}
