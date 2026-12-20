//! Download event files and collect confirmed absences for reconciliation.

use rustle_calendar::complete_calendar_file;
use rustle_domain::{AccountId, CalendarId, folder_label};
use rustle_protocol::caldav::RemoteCalendar;
use rustle_storage::Store;
use tracing::{debug, instrument};

use super::{CalendarReport, DavSession};
use crate::EngineError;

pub(crate) struct CalendarSnapshot {
    pub(crate) report: CalendarReport,
    pub(super) read: Vec<CalendarRead>,
}

impl CalendarSnapshot {
    pub(crate) fn confirms_event(&self, calendar: CalendarId, url: &str) -> bool {
        self.read.iter().any(|read| read.id == calendar && read.gone.iter().all(|gone| gone != url))
    }
}

pub(super) struct CalendarRead {
    id: CalendarId,
    pub(super) fetched: usize,
    gone: Vec<String>,
    updated: bool,
    ctag: Option<String>,
}

impl CalendarRead {
    pub(super) fn apply(&self, store: &Store, retain: bool, may_remove: bool) -> Result<usize, EngineError> {
        if !self.updated || (!may_remove && !self.gone.is_empty()) {
            return Ok(0);
        }
        Ok(store.finish_calendar_snapshot(self.id, self.ctag.as_deref(), &self.gone, retain)?)
    }
}

/// Return the read snapshot or None when the address changed mid-sync.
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
    if cal.ctag.is_some() && store.calendar_ctag(id)? == cal.ctag {
        return Ok(Some(CalendarRead { id, fetched: 0, gone: Vec::new(), updated: false, ctag: None }));
    }
    let local = store.calendar_etags(id)?;
    let listed = dav.list_events(&cal.url).await?;
    if address_changed()? {
        return Ok(None);
    }
    let changed: Vec<String> =
        listed.iter().filter(|o| local.get(&o.url) != Some(&o.etag)).map(|o| o.url.clone()).collect();
    let listed_urls: std::collections::HashSet<&str> = listed.iter().map(|o| o.url.as_str()).collect();
    if listed_urls.len() != listed.len() || listed.iter().any(|o| o.url.is_empty() || o.etag.trim().is_empty()) {
        return Err(EngineError::Server("invalid calendar listing".into()));
    }
    let gone: Vec<String> = local.keys().filter(|url| !listed_urls.contains(url.as_str())).cloned().collect();
    let mut fetched = 0;
    if !changed.is_empty() {
        let events = dav.fetch_events(&cal.url, &changed).await?;
        if address_changed()? {
            return Ok(None);
        }
        // A missing, extra or duplicate resource makes the snapshot unsafe for removal.
        let mut wanted: std::collections::HashSet<_> = changed.iter().map(String::as_str).collect();
        if events.len() != changed.len()
            || events.iter().any(|o| {
                !wanted.remove(o.url.as_str())
                    || o.etag.trim().is_empty()
                    || !o.ics.as_deref().is_some_and(complete_calendar_file)
            })
        {
            return Err(EngineError::Server("incomplete calendar download".into()));
        }
        for obj in events {
            if let Some(ics) = &obj.ics {
                store.upsert_calendar_object(id, &obj.url, &obj.etag, ics)?;
                fetched += 1;
            }
        }
    }
    if address_changed()? {
        return Ok(None);
    }
    debug!(fetched, wanted = changed.len(), pending_removals = gone.len(), "calendar downloaded");
    Ok(Some(CalendarRead { id, fetched, gone, updated: true, ctag: cal.ctag.clone() }))
}
