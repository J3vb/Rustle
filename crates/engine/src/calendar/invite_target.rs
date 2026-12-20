//! Match a mailed invitation reply to a meeting in a calendar read during this sync.

use rustle_calendar::{VEvent, parse};
use rustle_domain::{AccountId, CalendarId};
use rustle_storage::Store;

use super::CalendarSnapshot;
use crate::EngineError;

pub(super) fn find_confirmed(
    store: &Store,
    account: AccountId,
    snapshot: &CalendarSnapshot,
    invite: &VEvent,
    organizer: &str,
    sender: &str,
) -> Result<Option<(CalendarId, String, String, String)>, EngineError> {
    Ok(store.event_by_uid_where(account, &invite.uid, |calendar, url, ics| {
        if !snapshot.confirms_event(calendar, url) {
            return false;
        }
        let events = parse(ics);
        matches_invitation(&events, invite, organizer)
            && events.iter().flat_map(|e| &e.attendees).any(|a| a.who.email.eq_ignore_ascii_case(sender))
    })?)
}

pub(super) fn matches_invitation(events: &[VEvent], invite: &VEvent, organizer: &str) -> bool {
    let stored = events.iter().find(|e| e.recurrence_id.is_none());
    stored.is_some_and(|e| {
        e.organizer.as_ref().map(|o| o.email.trim().to_lowercase()).as_deref() == Some(organizer)
            && e.start == invite.start
            && invite.sequence >= e.sequence
            // A PUT must never change scheduling for another meeting in a bundled file.
            && events.iter().all(|other| other.uid == invite.uid)
    })
}
