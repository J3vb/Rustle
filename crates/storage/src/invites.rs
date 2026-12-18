//! Answers the user gave to meeting invitations, and a look-up of whether a
//! meeting is already in one of the account's calendars.

use rusqlite::{OptionalExtension, params};
use rustle_domain::{AccountId, CalendarId};

use crate::{Result, Store};

/// What was answered to one meeting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteAnswer {
    /// `accepted`, `tentative` or `declined`.
    pub answer: String,
    /// The version of the meeting that was answered. A changed meeting has a higher one.
    pub sequence: u32,
    /// Unix seconds.
    pub answered_at: i64,
}

impl Store {
    /// Remember the answer to the meeting with this UID. A newer answer replaces the old one.
    pub fn set_invite_answer(
        &self,
        account: AccountId,
        uid: &str,
        sequence: u32,
        answer: &str,
        now: i64,
    ) -> Result<()> {
        self.conn().execute(
            "INSERT INTO invite_answers (account_id, uid, sequence, answer, answered_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (account_id, uid) DO UPDATE SET sequence = ?3, answer = ?4, answered_at = ?5",
            params![account.0, uid, sequence, answer, now],
        )?;
        Ok(())
    }

    pub fn invite_answer(&self, account: AccountId, uid: &str) -> Result<Option<InviteAnswer>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT answer, sequence, answered_at FROM invite_answers WHERE account_id = ?1 AND uid = ?2",
                params![account.0, uid],
                |r| Ok(InviteAnswer { answer: r.get(0)?, sequence: r.get(1)?, answered_at: r.get(2)? }),
            )
            .optional()?)
    }

    /// True when one of the account's calendars holds an event with this UID.
    pub fn calendar_has_uid(&self, account: AccountId, uid: &str) -> Result<bool> {
        Ok(self.event_by_uid(account, uid)?.is_some())
    }

    /// The stored event file with this UID in one of the account's calendars:
    /// calendar, file address, etag and text.
    pub fn event_by_uid(&self, account: AccountId, uid: &str) -> Result<Option<(CalendarId, String, String, String)>> {
        let uid = uid.trim();
        if uid.is_empty() {
            return Ok(None);
        }
        // RFC 5545 lets long UID lines fold across CRLF + SP/HTAB, so we inspect stored
        // DAV objects of this account with proper unfolding rather than a literal `instr()`.
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT o.calendar_id, o.url, o.etag, o.ics FROM calendar_objects o JOIN calendars c ON c.id = o.calendar_id
             WHERE c.account_id = ?1 AND c.source = 'dav' ORDER BY c.id, o.url",
        )?;
        let rows = stmt.query_map(params![account.0], |r| {
            Ok((CalendarId(r.get(0)?), r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))
        })?;
        for row in rows {
            let row = row?;
            if ics_has_uid(&row.3, uid) {
                return Ok(Some(row));
            }
        }
        Ok(None)
    }
}

/// True when the unfolded iCalendar text has a `UID` property matching `uid`.
fn ics_has_uid(ics: &str, uid: &str) -> bool {
    let mut lines: Vec<String> = Vec::new();
    for raw in ics.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(cont) = line.strip_prefix([' ', '\t']) {
            if let Some(prev) = lines.last_mut() {
                prev.push_str(cont);
            }
        } else {
            lines.push(line.to_string());
        }
    }
    lines.iter().any(|line| {
        let mut in_quotes = false;
        let colon = line.bytes().enumerate().find_map(|(i, b)| match b {
            b'"' => {
                in_quotes = !in_quotes;
                None
            }
            b':' if !in_quotes => Some(i),
            _ => None,
        });
        let Some(colon) = colon else { return false };
        let head = &line[..colon];
        let name = head.split(';').next().unwrap_or("").trim();
        name.eq_ignore_ascii_case("UID") && line[colon + 1..].trim() == uid
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::sample_config;

    #[test]
    fn event_by_uid_matches_folded_and_parameterized_uids() {
        let store = Store::open_in_memory().unwrap();
        let acc = store.insert_account(&sample_config("me@example.com")).unwrap();
        let cal = store.upsert_calendar(acc, "https://dav.example/cal/", "Cal", None).unwrap();
        let uid = "very-long-exchange-meeting-identifier-0123456789abcdef@example.com";
        let ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID;X-TAG=\"a:b\":very-long-exchange-meeting-ident\r\n ifier-0123456789abcdef@example.com\r\nSUMMARY:Sync\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        store.upsert_calendar_object(cal, "https://dav.example/cal/1.ics", "\"e1\"", ics).unwrap();
        let found = store.event_by_uid(acc, uid).unwrap();
        assert!(found.is_some());
    }
}
