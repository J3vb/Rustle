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
        if uid.trim().is_empty() {
            return Ok(None);
        }
        // A UID line can be folded or have other text after it on the next line,
        // so the rows that mention the UID are read and checked properly.
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT o.calendar_id, o.url, o.etag, o.ics FROM calendar_objects o JOIN calendars c ON c.id = o.calendar_id
             WHERE c.account_id = ?1 AND c.source = 'dav' AND instr(o.ics, ?2) > 0 ORDER BY c.id, o.url",
        )?;
        let rows = stmt.query_map(params![account.0, uid], |r| {
            Ok((CalendarId(r.get(0)?), r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))
        })?;
        for row in rows {
            let row = row?;
            let found = row.3.lines().any(|l| l.trim_end().strip_prefix("UID:").is_some_and(|v| v.trim() == uid));
            if found {
                return Ok(Some(row));
            }
        }
        Ok(None)
    }
}
