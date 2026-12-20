//! Stage removals until every calendar in the account has been read.

use rustle_calendar::complete_calendar_file;
use rustle_domain::{AccountId, CalendarId, folder_label};
use rustle_protocol::caldav::RemoteCalendar;
use rustle_storage::Store;
use tracing::{debug, instrument};

use super::DavSession;
use crate::EngineError;

pub(super) struct PendingRemoval {
    id: CalendarId,
    gone: Vec<String>,
    ctag: Option<String>,
}

impl PendingRemoval {
    pub(super) fn apply(self, store: &Store) -> Result<usize, EngineError> {
        let removed = store.delete_calendar_objects(self.id, &self.gone)?;
        store.set_calendar_ctag(self.id, self.ctag.as_deref())?;
        Ok(removed)
    }
}

/// Return the number of downloads or None when the address changed mid-sync.
#[instrument(skip_all, fields(calendar = %folder_label(&cal.name)))]
pub(super) async fn sync_one(
    store: &Store,
    dav: &dyn DavSession,
    account: AccountId,
    cal: &RemoteCalendar,
    pending: &mut Vec<PendingRemoval>,
    address_changed: &(dyn Fn() -> Result<bool, EngineError> + Sync),
) -> Result<Option<usize>, EngineError> {
    if address_changed()? {
        return Ok(None);
    }
    let id = store.upsert_calendar(account, &cal.url, &cal.name, cal.color.as_deref())?;
    if cal.ctag.is_some() && store.calendar_ctag(id)? == cal.ctag {
        return Ok(Some(0));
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
    pending.push(PendingRemoval { id, gone, ctag: cal.ctag.clone() });
    Ok(Some(fetched))
}
