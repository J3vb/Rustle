//! One round of calendar sync for an account: find the calendars, read each
//! one, then settle what was removed.

use std::collections::HashMap;

use rustle_accounts::CredentialSource;
use rustle_domain::{Account, AccountId, AuthKind, folder_label};
use rustle_storage::Store;
use tracing::{debug, info, warn};

use super::{
    CALDAV, CalendarReport, CalendarSnapshot, RETRY_MISSING_SECS, calendar_address, download, is_oauth_sign_in_error,
    start_url_with, takes_calendar_address, trusted_hosts_with,
};
use crate::EngineError;
use crate::backend::MailBackend;

pub(super) enum Round {
    Done(Option<CalendarSnapshot>),
    AddressChanged,
}

/// Where the start of an unbroken run of incomplete rounds is kept.
pub(super) const INCOMPLETE_SINCE: &str = "caldav-incomplete-since";

/// While a calendar cannot be read, Rustle holds removals back or keeps a
/// read-only copy of what it removes: the event may have moved into that
/// calendar. After this long without one complete round it stops waiting and
/// follows what the server lists, so a deleted meeting cannot stay for ever.
pub const INCOMPLETE_HOLD_SECS: i64 = 7 * 24 * 60 * 60;

/// True once the account's rounds have been incomplete for `INCOMPLETE_HOLD_SECS`
/// without a break. A complete round ends the run. `kind` is where the start
/// of the run is kept, so calendars and contacts each have their own.
pub(crate) fn waited_long_enough(
    store: &Store,
    account: AccountId,
    kind: &str,
    incomplete: bool,
    now: i64,
) -> Result<bool, EngineError> {
    if !incomplete {
        store.forget_dav_endpoint(account, kind)?;
        return Ok(false);
    }
    match store.dav_endpoint(account, kind)? {
        Some(since) if since.checked_at <= now => Ok(now - since.checked_at >= INCOMPLETE_HOLD_SECS),
        // First incomplete round, or a clock that was set back: the run starts now.
        _ => {
            store.set_dav_endpoint(account, kind, None, now)?;
            Ok(false)
        }
    }
}

/// Apply what this round confirmed. A readable source confirms that its file
/// is gone. An unreadable destination can still hold a moved event, so
/// recoverable copies are kept through partial rounds, for a week at most.
fn settle(
    store: &Store,
    account: AccountId,
    report: &mut CalendarReport,
    read: &[super::download::CalendarRead],
    listed: &[&str],
    (known_listed, may_hide): (bool, bool),
    now: i64,
) -> Result<(), EngineError> {
    let all_read = report.all_read();
    // A saved home that still lists every calendar Rustle knows, all of them read:
    // a moved event cannot be hiding in one of them, even though discovery failed.
    let known_read = report.failed == 0 && known_listed;
    let waited = waited_long_enough(store, account, INCOMPLETE_SINCE, !(all_read || known_read), now)?;
    if waited {
        info!("calendar sync incomplete for too long; no longer holding removals back");
    }
    let settled = all_read || known_read || waited;
    for snapshot in read {
        report.removed += snapshot.apply(store, !settled, settled || may_hide)?;
    }
    if settled {
        // Only a complete calendar list can say that a calendar is gone.
        if !report.discovery_failed {
            store.remove_calendars_except(account, listed)?;
        }
        report.calendars_changed = store.clear_calendar_pending_removals(account)? > 0;
    }
    Ok(())
}

pub(super) async fn sync_calendars_round(
    store: &Store,
    backend: &dyn MailBackend,
    credentials: &dyn CredentialSource,
    account: &Account,
    now: i64,
) -> Result<Round, EngineError> {
    let manual = calendar_address(store, account.id)?;
    let known = store.dav_endpoint(account.id, CALDAV)?;
    if let Some(e) = &known
        && e.url.is_none()
        && now - e.checked_at < RETRY_MISSING_SECS
    {
        return Ok(Round::Done(None));
    }
    let Some(start) = start_url_with(account, manual.as_deref()) else { return Ok(Round::Done(None)) };
    let manual = manual.filter(|_| takes_calendar_address(account));
    // The user may save another address while this sync waits on the network:
    // then nothing this sync found may be stored.
    let address_changed = || -> Result<bool, EngineError> {
        Ok(takes_calendar_address(account) && calendar_address(store, account.id)? != manual)
    };
    let oauth = account.config.auth == AuthKind::OAuth2;
    let creds = match credentials.calendar_credentials(account).await {
        Ok(c) => c,
        // Only missing/expired OAuth credentials require signing in again; transient network
        // errors propagate as ordinary failures without falsely prompting re-sign-in.
        Err(e) if oauth && is_oauth_sign_in_error(&e) => {
            return Err(EngineError::Auth(format!("no calendar access: {e}")));
        }
        Err(e) => return Err(e.into()),
    };
    let dav = backend.dav(account, creds, trusted_hosts_with(account, manual.as_deref())).await?;

    let cached = known.as_ref().and_then(|e| e.url.as_deref());
    let mut complete = true;
    let homes = match dav.find_calendar_homes(&start, cached).await {
        _ if address_changed()? => return Ok(Round::AddressChanged),
        Ok(homes) if !homes.is_empty() => homes,
        _ if cached.is_some() => {
            // Discovery can have its own access rules. Only a rejection by the
            // known endpoint itself should invalidate this session.
            // A cached home can supply updates, but cannot confirm what was removed elsewhere.
            complete = false;
            cached.into_iter().map(str::to_owned).collect()
        }
        Ok(_) if manual.is_some() => {
            return Err(EngineError::Server("no calendars found at the calendar address you typed".into()));
        }
        Ok(_) if !takes_calendar_address(account) => return Ok(Round::Done(None)),
        Err(e) if oauth || manual.is_some() => {
            if e.is_auth() {
                credentials.invalidate(account.id);
            }
            return Err(e);
        }
        Err(e) if !e.is_auth() => {
            debug!(error = %e, "calendar server discovery failed temporarily; will retry");
            return Ok(Round::Done(None));
        }
        _ => {
            debug!("no calendar server");
            store.set_dav_endpoint(account.id, CALDAV, None, now)?;
            return Ok(Round::Done(None));
        }
    };
    let mut remote = Vec::new();
    let mut seen = HashMap::new();
    for home in &homes {
        let listing = dav.list_calendars(home).await.inspect_err(|e| {
            if e.is_auth() {
                credentials.invalidate(account.id);
            }
        })?;
        if address_changed()? {
            return Ok(Round::AddressChanged);
        }
        for cal in listing {
            if let Some(index) = seen.get(&cal.url) {
                if remote[*index] != cal {
                    return Err(EngineError::Server("conflicting calendar listings".into()));
                }
                continue;
            }
            seen.insert(cal.url.clone(), remote.len());
            remote.push(cal);
        }
    }
    let first = homes.first().map(String::as_str);
    if first != cached {
        store.set_dav_endpoint(account.id, CALDAV, first, now)?;
        if address_changed()? {
            store.forget_dav_endpoint(account.id, CALDAV)?;
            return Ok(Round::AddressChanged);
        }
    }
    let before = store.list_calendars(account.id)?;
    let mut read = Vec::new();
    // Every calendar Rustle knows is in this listing, so no known calendar is out of sight.
    let known_listed = before.iter().filter(|cal| !cal.web).all(|cal| seen.contains_key(&cal.url));
    // Discovery must account for the original calendars before a partial round
    // can publish per-calendar removals. Across multiple homes, preserve visible
    // copies until each unreadable calendar has supplied an initial snapshot.
    let mut may_hide = complete && known_listed;
    let mut report = CalendarReport { calendars: remote.len(), discovery_failed: !complete, ..Default::default() };
    for cal in &remote {
        if address_changed()? {
            return Ok(Round::AddressChanged);
        }
        // One broken calendar must not stop the others; it is tried again next round.
        let mut not_read = |report: &mut CalendarReport| -> Result<(), EngineError> {
            report.failed += 1;
            if may_hide && homes.len() > 1 {
                may_hide = match before.iter().find(|old| !old.web && old.url == cal.url) {
                    Some(old) => store.calendar_has_snapshot(old.id)?,
                    None => false,
                };
            }
            Ok(())
        };
        match download::sync_one(store, dav.as_ref(), account.id, cal, &address_changed).await {
            Ok(None) => return Ok(Round::AddressChanged),
            Ok(Some(snapshot)) => {
                report.fetched += snapshot.fetched;
                report.unreadable += snapshot.unreadable;
                // What arrived whole is stored, but the calendar still counts as not read.
                if snapshot.partial {
                    not_read(&mut report)?;
                    warn!(calendar = %folder_label(&cal.name), "calendar only partly downloaded");
                }
                read.push(snapshot);
            }
            // The login is the same for every calendar: stop and ask to sign in again.
            Err(e) if e.is_auth() => {
                credentials.invalidate(account.id);
                return Err(e);
            }
            Err(e) => {
                not_read(&mut report)?;
                warn!(calendar = %folder_label(&cal.name), error = %e, "calendar skipped");
            }
        }
    }
    if address_changed()? {
        return Ok(Round::AddressChanged);
    }
    let listed: Vec<&str> = remote.iter().map(|c| c.url.as_str()).collect();
    settle(store, account.id, &mut report, &read, &listed, (known_listed, may_hide), now)?;
    report.calendars_changed |= before != store.list_calendars(account.id)?;
    info!(
        calendars = report.calendars,
        fetched = report.fetched,
        removed = report.removed,
        failed = report.failed,
        unreadable = report.unreadable,
        discovery_failed = report.discovery_failed,
        "calendars synced"
    );
    Ok(Round::Done(Some(CalendarSnapshot { report, read })))
}
