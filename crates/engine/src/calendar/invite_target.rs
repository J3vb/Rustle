//! Match a mailed invitation reply to its meeting and guest across calendars.

use rustle_calendar::{VEvent, parse};
use rustle_domain::{AccountId, CalendarId};
use rustle_storage::Store;

use super::CalendarSnapshot;
use crate::EngineError;

pub(super) enum Target {
    Stored((CalendarId, String, String, String)),
    Missing,
    NotMatching,
    NotGuest,
}

pub(super) fn find_matching(
    store: &Store,
    account: AccountId,
    partial: Option<&CalendarSnapshot>,
    invite: &VEvent,
    organizer: &str,
    sender: &str,
) -> Result<Target, EngineError> {
    // Track why a search failed during the same scan. Only a genuinely
    // missing UID in a complete snapshot permits creating a new file.
    let mut saw_uid = false;
    let mut saw_invite = false;
    let file = store.event_by_uid_where(account, &invite.uid, |calendar, url, ics| {
        saw_uid = true;
        if partial.is_some_and(|snapshot| !snapshot.confirms_event(calendar, url)) {
            return false;
        }
        let events = parse(ics);
        if !matches_invitation(&events, invite, organizer) {
            return false;
        }
        saw_invite = true;
        events.iter().flat_map(|e| &e.attendees).any(|a| a.who.email.eq_ignore_ascii_case(sender))
    })?;
    Ok(match file {
        Some(row) => Target::Stored(row),
        None if partial.is_some() => Target::NotMatching, // Retry after the other calendars recover.
        None if saw_invite => {
            tracing::info!("the sender is not a guest of this meeting; calendar left alone");
            Target::NotGuest
        }
        None if saw_uid => {
            tracing::info!("the stored meeting with this id does not fit the invitation; calendar left alone");
            Target::NotMatching
        }
        None => Target::Missing,
    })
}

fn matches_invitation(events: &[VEvent], invite: &VEvent, organizer: &str) -> bool {
    let stored = events.iter().find(|e| e.recurrence_id.is_none());
    stored.is_some_and(|e| {
        e.organizer.as_ref().map(|o| o.email.trim().to_lowercase()).as_deref() == Some(organizer)
            && e.start == invite.start
            && invite.sequence >= e.sequence
            // A PUT must never change scheduling for another meeting in a bundled file.
            && events.iter().all(|other| other.uid == invite.uid)
    })
}
