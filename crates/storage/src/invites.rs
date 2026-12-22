//! Answers the user gave to meeting invitations, and a look-up of whether a
//! meeting is already in one of the account's calendars.

use rusqlite::{OptionalExtension, params};
use rustle_domain::{AccountId, CalendarId, OutboxId};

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

/// The original request and validated sender, retained until the calendar write
/// following SMTP acceptance. An old Outbox entry has no such data.
pub struct CalendarReply {
    pub account: AccountId,
    pub key: String,
    pub sender: String,
    pub invite: String,
    pub answer: String,
    pub started: bool,
    /// Unix seconds: when the user answered.
    pub answered_at: i64,
}

impl InviteAnswer {
    /// Keep the original meeting/occurrence key for the primary address. An alias
    /// answers as a separate attendee, even on the same account and occurrence.
    pub fn key_for(uid: &str, alias: Option<&rustle_domain::Address>) -> String {
        match alias {
            Some(a) => format!("{uid}\0ATTENDEE:{}", a.email.trim().to_ascii_lowercase()),
            None => uid.to_string(),
        }
    }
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
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn)?;
        tx.execute(
            "INSERT INTO invite_answers (account_id, uid, sequence, answer, answered_at)
             SELECT ?1, ?2, ?3, ?4, ?5 WHERE NOT EXISTS (
                 SELECT 1 FROM current_invite_answers WHERE account_id = ?1 AND uid = ?2 AND sequence > ?3
             )
             ON CONFLICT (account_id, uid) DO UPDATE SET
                 sequence = ?3, answer = ?4, answered_at = ?5, reply_id = NULL,
                 calendar_request = NULL, calendar_sender = NULL, calendar_started = 0",
            params![account.0, uid, sequence, answer, now],
        )?;
        tx.execute(
            "DELETE FROM pending_invite_answers WHERE account_id = ?1 AND uid = ?2 AND sequence <= ?3",
            params![account.0, uid, sequence],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn invite_answer(&self, account: AccountId, uid: &str) -> Result<Option<InviteAnswer>> {
        Ok(self.invite_answer_status(account, uid)?.map(|(choice, _)| choice))
    }

    /// The choice to show on the card and whether it is still in the Outbox.
    pub fn invite_answer_status(&self, account: AccountId, uid: &str) -> Result<Option<(InviteAnswer, bool)>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT answer, sequence, answered_at,
                        EXISTS(SELECT 1 FROM pending_invite_answers p WHERE p.reply_id = a.reply_id)
                 FROM current_invite_answers a WHERE account_id = ?1 AND uid = ?2",
                params![account.0, uid],
                |r| {
                    let choice = InviteAnswer { answer: r.get(0)?, sequence: r.get(1)?, answered_at: r.get(2)? };
                    Ok((choice, r.get(3)?))
                },
            )
            .optional()?)
    }

    /// Only confirmed replies can cause a calendar write. An unsent replacement
    /// can still be cancelled, so it must not discard this work.
    pub fn delivered_calendar_replies(&self) -> Result<Vec<OutboxId>> {
        let conn = self.conn();
        let sql = "SELECT reply_id FROM invite_answers WHERE calendar_request IS NOT NULL ORDER BY reply_id";
        let mut query = conn.prepare(sql)?;
        let ids = query.query_map([], |r| Ok(OutboxId(r.get(0)?)))?;
        Ok(ids.collect::<rusqlite::Result<_>>()?)
    }

    pub fn calendar_reply(&self, id: OutboxId) -> Result<Option<CalendarReply>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT account_id, uid, calendar_sender, calendar_request, answer, calendar_started, answered_at
                 FROM invite_answers WHERE reply_id = ?1 AND calendar_request IS NOT NULL",
                [id.0],
                |r| {
                    Ok(CalendarReply {
                        account: AccountId(r.get(0)?),
                        key: r.get(1)?,
                        sender: r.get(2)?,
                        invite: r.get(3)?,
                        answer: r.get(4)?,
                        started: r.get(5)?,
                        answered_at: r.get(6)?,
                    })
                },
            )
            .optional()?)
    }

    /// Claim immediately before PUT. If the process dies afterwards, the server
    /// may have accepted the write. Never replay that PUT blindly on restart.
    pub fn start_calendar_reply(&self, account: AccountId, uid: &str, id: OutboxId) -> Result<bool> {
        self.durable(|conn| {
            let changed = conn.execute(
                "UPDATE invite_answers SET calendar_started = 1
                 WHERE account_id = ?1 AND uid = ?2 AND reply_id = ?3
                   AND calendar_request IS NOT NULL AND calendar_started = 0",
                params![account.0, uid, id.0],
            )?;
            Ok(changed == 1)
        })
    }

    /// A decline can be reconsidered once a complete server read has checked
    /// for the effects of any earlier PUT. Never reopen another answer's claim.
    pub fn resume_calendar_decline(&self, id: OutboxId) -> Result<bool> {
        self.durable(|conn| {
            let changed = conn.execute(
                "UPDATE invite_answers SET calendar_started = 0
                 WHERE reply_id = ?1 AND answer = 'declined' AND calendar_request IS NOT NULL AND calendar_started = 1",
                [id.0],
            )?;
            Ok(changed == 1)
        })
    }

    pub fn pending_calendar_declines(&self, account: AccountId) -> Result<Vec<OutboxId>> {
        let conn = self.conn();
        let mut query = conn.prepare(
            "SELECT reply_id FROM invite_answers WHERE account_id = ?1 AND answer = 'declined'
             AND calendar_request IS NOT NULL AND calendar_started = 1 ORDER BY reply_id",
        )?;
        let ids = query.query_map([account.0], |r| Ok(OutboxId(r.get(0)?)))?;
        Ok(ids.collect::<rusqlite::Result<_>>()?)
    }

    /// A newer delivered reply might have replaced this one during the PUT.
    pub fn finish_calendar_reply(&self, id: OutboxId) -> Result<bool> {
        self.durable(|conn| {
            let changed = conn.execute(
                "UPDATE invite_answers SET calendar_request = NULL, calendar_sender = NULL, calendar_started = 0
                 WHERE reply_id = ?1 AND calendar_request IS NOT NULL",
                [id.0],
            )?;
            Ok(changed == 1)
        })
    }

    /// Was calendar work deferred until delivery? Older versions may have
    /// already written to the calendar before this Outbox entry is deleted.
    pub fn calendar_reply_deferred(&self, id: OutboxId) -> Result<bool> {
        Ok(self.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM pending_invite_answers WHERE reply_id = ?1 AND calendar_request IS NOT NULL)",
            [id.0],
            |r| r.get(0),
        )?)
    }

    /// True when one of the account's calendars holds an event with this UID.
    pub fn calendar_has_uid(&self, account: AccountId, uid: &str) -> Result<bool> {
        Ok(self.event_by_uid(account, uid)?.is_some())
    }

    /// The stored event file with this UID in one of the account's calendars:
    /// calendar, file address, etag and text.
    pub fn event_by_uid(&self, account: AccountId, uid: &str) -> Result<Option<(CalendarId, String, String, String)>> {
        self.event_by_uid_where(account, uid, |_, _, _| true)
    }

    /// The first stored event file with this UID that passes a caller's snapshot and meeting checks.
    /// The predicate runs while the store connection is held.
    pub fn event_by_uid_where(
        &self,
        account: AccountId,
        uid: &str,
        mut eligible: impl FnMut(CalendarId, &str, &str) -> bool,
    ) -> Result<Option<(CalendarId, String, String, String)>> {
        let uid = uid.trim();
        if uid.is_empty() || uid == MULTI_UID_SENTINEL {
            return Ok(None);
        }
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT o.calendar_id, o.url, o.etag, o.ics FROM calendar_objects o JOIN calendars c ON c.id = o.calendar_id
             WHERE c.account_id = ?1 AND c.source = 'dav' AND o.uid = ?2 ORDER BY c.id, o.url",
        )?;
        // Normally a file holds one UID. Check bundled files only after the indexed matches.
        for (indexed_uid, bundled) in [(uid, false), (MULTI_UID_SENTINEL, true)] {
            let rows = stmt.query_map(params![account.0, indexed_uid], |r| {
                Ok((CalendarId(r.get(0)?), r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))
            })?;
            for row in rows {
                let row = row?;
                if (!bundled || ics_has_uid(&row.3, uid)) && eligible(row.0, &row.1, &row.3) {
                    return Ok(Some(row));
                }
            }
        }
        Ok(None)
    }
}

/// Sentinel stored in `calendar_objects.uid` when one `.ics` resource holds multiple distinct UIDs.
const MULTI_UID_SENTINEL: &str = "\0";

/// Extract the stored index key for `calendar_objects.uid` from an `.ics` payload:
/// `""` if no `UID` property exists, the single unfolded `UID` if all match, or `"\0"` if
/// multiple distinct UIDs appear in the same resource.
pub(crate) fn extract_ics_uid(ics: &str) -> String {
    let mut found: Option<String> = None;
    for uid in ics_uids(ics) {
        match &found {
            None => found = Some(uid),
            Some(prev) if prev == &uid => {}
            Some(_) => return MULTI_UID_SENTINEL.to_string(),
        }
    }
    found.unwrap_or_default()
}

/// Backfill in the migration transaction so a crash cannot advance the schema
/// version without its index data. Bound memory even on a large calendar.
pub(crate) fn backfill_calendar_uids(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    let query = "SELECT id, ics FROM calendar_objects WHERE uid IS NULL AND id > ?1 ORDER BY id LIMIT 128";
    let mut read = tx.prepare(query)?;
    let mut update = tx.prepare("UPDATE calendar_objects SET uid = ?2 WHERE id = ?1")?;
    let mut last = i64::MIN;
    loop {
        let batch: Vec<(i64, String)> =
            read.query_map([last], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        if batch.is_empty() {
            break;
        }
        for (id, ics) in batch {
            update.execute(params![id, extract_ics_uid(&ics)])?;
            last = id;
        }
    }
    Ok(())
}

/// Unfolded `UID` property values in `ics` (handling CRLF, LF, and bare CR line endings).
fn ics_uids(ics: &str) -> Vec<String> {
    ics_values(ics, "UID")
}

/// Unfold properties and skip quoted parameters, including colons in names.
pub(crate) fn ics_values(ics: &str, property: &str) -> Vec<String> {
    let normalized = ics.replace("\r\n", "\n").replace('\r', "\n");
    // Components open around each line: a reminder (VALARM, RFC 9074) and the time zone
    // parts can have a UID of their own, which is not the event's.
    let mut open: Vec<String> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    for line in normalized.split('\n') {
        if let Some(cont) = line.strip_prefix([' ', '\t']) {
            if let Some(prev) = lines.last_mut() {
                prev.push_str(cont);
            }
        } else {
            lines.push(line.to_string());
        }
    }
    lines
        .iter()
        .filter_map(|line| {
            let upper = line.trim().to_ascii_uppercase();
            if let Some(name) = upper.strip_prefix("BEGIN:") {
                open.push(name.to_string());
                return None;
            }
            if upper.starts_with("END:") {
                open.pop();
                return None;
            }
            if open.last().is_some_and(|c| matches!(c.as_str(), "VALARM" | "VTIMEZONE" | "STANDARD" | "DAYLIGHT")) {
                return None;
            }
            let mut in_quotes = false;
            let colon = line.bytes().enumerate().find_map(|(i, b)| match b {
                b'"' => {
                    in_quotes = !in_quotes;
                    None
                }
                b':' if !in_quotes => Some(i),
                _ => None,
            })?;
            let head = &line[..colon];
            let name = head.split(';').next().unwrap_or("").trim();
            if name.eq_ignore_ascii_case(property) {
                let value = line[colon + 1..].trim();
                (!value.is_empty()).then(|| value.to_string())
            } else {
                None
            }
        })
        .collect()
}

/// True when the unfolded iCalendar text has a `UID` property matching `uid`.
fn ics_has_uid(ics: &str, uid: &str) -> bool {
    ics_uids(ics).iter().any(|u| u == uid)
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

    /// Audit M15: a reminder with a UID of its own made every such event look like a file
    /// with several events, so each invitation lookup read all of them.
    #[test]
    fn a_reminders_uid_is_not_the_events() {
        let ics = "BEGIN:VCALENDAR\r\nBEGIN:VTIMEZONE\r\nTZID:X\r\nBEGIN:STANDARD\r\nUID:tz\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n\
BEGIN:VEVENT\r\nUID:meeting@example.com\r\nBEGIN:VALARM\r\nUID:alarm-1\r\nACTION:DISPLAY\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        assert_eq!(extract_ics_uid(ics), "meeting@example.com");
        let two = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:b\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        assert_eq!(extract_ics_uid(two), MULTI_UID_SENTINEL);
        let store = Store::open_in_memory().unwrap();
        let acc = store.insert_account(&sample_config("me@example.com")).unwrap();
        let cal = store.upsert_calendar(acc, "https://dav.example/cal/", "Cal", None).unwrap();
        store.upsert_calendar_object(cal, "https://dav.example/cal/1.ics", "\"e1\"", ics).unwrap();
        store.upsert_calendar_object(cal, "https://dav.example/cal/2.ics", "\"e2\"", two).unwrap();
        assert!(store.event_by_uid(acc, "meeting@example.com").unwrap().is_some());
        assert!(store.event_by_uid(acc, "b").unwrap().is_some(), "a file with two events is still read");
        assert!(store.event_by_uid(acc, "alarm-1").unwrap().is_none());
    }

    /// Audit M15: the lookup for a missing invitation read every stored event, also those
    /// with a known UID of their own.
    #[test]
    fn a_missed_lookup_uses_the_uid_index() {
        let store = Store::open_in_memory().unwrap();
        let conn = store.conn();
        let mut stmt = conn
            .prepare(
                "EXPLAIN QUERY PLAN SELECT o.calendar_id FROM calendar_objects o JOIN calendars c ON c.id = o.calendar_id
                 WHERE c.account_id = 1 AND c.source = 'dav' AND o.uid = char(0) ORDER BY c.id, o.url",
            )
            .unwrap();
        let plan: Vec<String> =
            stmt.query_map([], |r| r.get::<_, String>(3)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        assert!(plan.iter().any(|p| p.contains("calendar_objects_cal_uid")), "{plan:?}");
    }
}
