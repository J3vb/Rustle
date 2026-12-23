//! Calendars and their event files.

use std::collections::HashMap;

use rusqlite::{OptionalExtension, params};
use rustle_domain::{AccountId, Calendar, CalendarId};
use tracing::{debug, instrument};

use crate::{Result, Store};

/// What we know about where an account's calendar server is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DavEndpoint {
    /// `None`: we looked and found none.
    pub url: Option<String>,
    /// Unix seconds of the last look.
    pub checked_at: i64,
}

/// `calendars.source` of a subscribed web calendar.
const WEB: &str = "web";
const COLUMNS: &str = "id, account_id, url, name, color, source, can_edit, is_default";

fn read_calendar(r: &rusqlite::Row) -> rusqlite::Result<Calendar> {
    Ok(Calendar {
        id: CalendarId(r.get(0)?),
        account_id: AccountId(r.get(1)?),
        url: r.get(2)?,
        name: r.get(3)?,
        color: r.get(4)?,
        web: r.get::<_, String>(5)? == WEB,
        can_edit: r.get(6)?,
        is_default: r.get(7)?,
    })
}

impl Store {
    /// Insert the calendar or update its name and color. Returns its id.
    pub fn upsert_calendar(
        &self,
        account: AccountId,
        url: &str,
        name: &str,
        color: Option<&str>,
    ) -> Result<CalendarId> {
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn)?;
        tx.execute(
            "INSERT INTO calendars (id, account_id, url, name, color)
             VALUES ((SELECT max(coalesce((SELECT max(id) FROM calendars), 0), last) + 1
                      FROM id_floors WHERE name = 'calendars'), ?1, ?2, ?3, ?4)
             ON CONFLICT (account_id, url) DO UPDATE SET name = excluded.name, color = excluded.color
             WHERE calendars.source = 'dav'",
            params![account.0, url, name, color],
        )?;
        let id = tx
            .query_row(
                "SELECT id FROM calendars WHERE account_id = ?1 AND url = ?2 AND source = 'dav'",
                params![account.0, url],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| crate::StoreError::NotFound("calendar address is already used by a web calendar".into()))?;
        tx.commit()?;
        Ok(CalendarId(id))
    }

    /// Store what the server allows: can the events be changed, and is this its default calendar.
    pub fn set_calendar_rights(&self, id: CalendarId, can_edit: bool, is_default: bool) -> Result<()> {
        self.conn().execute(
            "UPDATE calendars SET can_edit = ?2, is_default = ?3 WHERE id = ?1",
            params![id.0, can_edit, is_default],
        )?;
        Ok(())
    }

    /// Forget calendars that are gone from the server (their events go too).
    #[instrument(skip(self, keep))]
    pub fn remove_calendars_except(&self, account: AccountId, keep: &[&str]) -> Result<usize> {
        let keep: std::collections::HashSet<&str> = keep.iter().copied().collect();
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn)?;
        let gone: Vec<i64> = {
            let mut stmt = tx.prepare("SELECT id, url FROM calendars WHERE account_id = ?1 AND source = 'dav'")?;
            let rows = stmt
                .query_map([account.0], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows.into_iter().filter(|(_, url)| !keep.contains(url.as_str())).map(|(id, _)| id).collect()
        };
        if !gone.is_empty() {
            let mut del = tx.prepare("DELETE FROM calendars WHERE id = ?1")?;
            for id in &gone {
                del.execute([id])?;
            }
            debug!(count = gone.len(), "calendars removed");
        }
        tx.commit()?;
        Ok(gone.len())
    }

    pub fn list_calendars(&self, account: AccountId) -> Result<Vec<Calendar>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(&format!("SELECT {COLUMNS} FROM calendars WHERE account_id = ?1 ORDER BY name COLLATE NOCASE"))?;
        let rows = stmt.query_map([account.0], read_calendar)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Every calendar of every account, accounts in order.
    pub fn all_calendars(&self) -> Result<Vec<Calendar>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare(&format!("SELECT {COLUMNS} FROM calendars ORDER BY account_id, name COLLATE NOCASE"))?;
        let rows = stmt.query_map([], read_calendar)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn calendar_ctag(&self, id: CalendarId) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row("SELECT ctag FROM calendars WHERE id = ?1", [id.0], |r| r.get(0))
            .optional()?
            .flatten())
    }

    pub fn set_calendar_ctag(&self, id: CalendarId, ctag: Option<&str>) -> Result<()> {
        self.conn().execute("UPDATE calendars SET ctag = ?2 WHERE id = ?1", params![id.0, ctag])?;
        Ok(())
    }

    /// Whether this calendar has supplied a complete snapshot before.
    pub fn calendar_has_snapshot(&self, id: CalendarId) -> Result<bool> {
        Ok(self.conn().query_row("SELECT has_snapshot FROM calendars WHERE id = ?1", [id.0], |r| r.get(0))?)
    }

    /// Reconcile confirmed absences in one calendar and record the tag atomically.
    /// Keep a copy of the removed files until an unreadable calendar can be checked for moves.
    pub fn finish_calendar_snapshot(
        &self,
        id: CalendarId,
        ctag: Option<&str>,
        gone: &[String],
        retain: bool,
    ) -> Result<usize> {
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn)?;
        let mut removed = 0;
        {
            let mut retain_object = tx.prepare(
                "INSERT INTO calendar_pending_removals (calendar_id, url, etag, ics)
                 SELECT calendar_id, url, etag, ics FROM calendar_objects WHERE calendar_id = ?1 AND url = ?2
                 ON CONFLICT DO NOTHING",
            )?;
            let mut delete_object = tx.prepare("DELETE FROM calendar_objects WHERE calendar_id = ?1 AND url = ?2")?;
            for url in gone {
                if retain {
                    retain_object.execute(params![id.0, url])?;
                }
                removed += delete_object.execute(params![id.0, url])?;
            }
        }
        tx.execute("UPDATE calendars SET ctag = ?2, has_snapshot = 1 WHERE id = ?1", params![id.0, ctag])?;
        tx.commit()?;
        Ok(removed)
    }

    /// (URL, ICS) of files held through an incomplete sync. These are never write targets.
    pub fn pending_calendar_removals(&self, id: CalendarId) -> Result<Vec<(String, String)>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT url, ics FROM calendar_pending_removals WHERE calendar_id = ?1 ORDER BY url, etag")?;
        let rows = stmt.query_map([id.0], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Every calendar was readable, so any moved events are present at their current location.
    pub fn clear_calendar_pending_removals(&self, account: AccountId) -> Result<usize> {
        Ok(self.conn().execute(
            "DELETE FROM calendar_pending_removals
             WHERE calendar_id IN (SELECT id FROM calendars WHERE account_id = ?1)",
            [account.0],
        )?)
    }

    /// Event file URL → version tag, for what is stored locally.
    pub fn calendar_etags(&self, id: CalendarId) -> Result<HashMap<String, String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT url, etag FROM calendar_objects WHERE calendar_id = ?1")?;
        let rows = stmt.query_map([id.0], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    pub fn upsert_calendar_object(&self, id: CalendarId, url: &str, etag: &str, ics: &str) -> Result<()> {
        let uid = crate::invites::extract_ics_uid(ics);
        self.conn().execute(
            "INSERT INTO calendar_objects (calendar_id, url, etag, ics, uid) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (calendar_id, url) DO UPDATE SET etag = excluded.etag, ics = excluded.ics, uid = excluded.uid",
            params![id.0, url, etag, ics, uid],
        )?;
        Ok(())
    }

    pub fn delete_calendar_objects(&self, id: CalendarId, urls: &[String]) -> Result<usize> {
        if urls.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn)?;
        let mut n = 0;
        {
            let mut stmt = tx.prepare("DELETE FROM calendar_objects WHERE calendar_id = ?1 AND url = ?2")?;
            for url in urls {
                n += stmt.execute(params![id.0, url])?;
            }
        }
        tx.commit()?;
        Ok(n)
    }

    pub fn calendar(&self, id: CalendarId) -> Result<Option<Calendar>> {
        let conn = self.conn();
        let cal = conn
            .query_row(&format!("SELECT {COLUMNS} FROM calendars WHERE id = ?1"), [id.0], read_calendar)
            .optional()?;
        Ok(cal)
    }

    /// One stored event file: (etag, ics).
    pub fn calendar_object(&self, id: CalendarId, url: &str) -> Result<Option<(String, String)>> {
        let conn = self.conn();
        let row = conn
            .query_row(
                "SELECT etag, ics FROM calendar_objects WHERE calendar_id = ?1 AND url = ?2",
                params![id.0, url],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(row)
    }

    /// (URL, etag) of every event file in the calendar.
    pub fn calendar_file_etags(&self, id: CalendarId) -> Result<Vec<(String, String)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT url, etag FROM calendar_objects WHERE calendar_id = ?1 ORDER BY id")?;
        let rows = stmt.query_map([id.0], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// (URL, `.ics` text) of every event file in the calendar.
    pub fn calendar_files(&self, id: CalendarId) -> Result<Vec<(String, String)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT url, ics FROM calendar_objects WHERE calendar_id = ?1 ORDER BY id")?;
        let rows = stmt.query_map([id.0], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// The `.ics` text of every event file in the calendar.
    pub fn calendar_objects(&self, id: CalendarId) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT ics FROM calendar_objects WHERE calendar_id = ?1 ORDER BY id")?;
        let rows = stmt.query_map([id.0], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Add a web calendar (an `.ics` link) to the account. Fails when the
    /// account already has a calendar at that address.
    pub fn add_web_calendar(&self, account: AccountId, url: &str, name: &str) -> Result<CalendarId> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO calendars (id, account_id, url, name, source)
             VALUES ((SELECT max(coalesce((SELECT max(id) FROM calendars), 0), last) + 1
                      FROM id_floors WHERE name = 'calendars'), ?1, ?2, ?3, 'web')",
            params![account.0, url, name],
        )?;
        Ok(CalendarId(conn.last_insert_rowid()))
    }

    /// The account's web calendars, with when each was last tried and how many tries failed since
    /// the last download.
    pub fn web_calendars(&self, account: AccountId) -> Result<Vec<(Calendar, Option<i64>, u32)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS}, ctag, web_failures FROM calendars WHERE account_id = ?1 AND source = 'web' ORDER BY id"
        ))?;
        let rows = stmt
            .query_map([account.0], |r| {
                let fetched: Option<String> = r.get("ctag")?;
                Ok((read_calendar(r)?, fetched.and_then(|t| t.parse().ok()), r.get("web_failures")?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Put the whole downloaded feed in place of the old one.
    pub fn replace_web_calendar(&self, id: CalendarId, ics: &str, fetched_at: i64) -> Result<()> {
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn)?;
        let url: String =
            tx.query_row("SELECT url FROM calendars WHERE id = ?1 AND source = 'web'", [id.0], |r| r.get(0))?;
        tx.execute("DELETE FROM calendar_objects WHERE calendar_id = ?1", [id.0])?;
        // No UID read from the feed: invitations are only looked up in server calendars.
        tx.execute(
            "INSERT INTO calendar_objects (calendar_id, url, etag, ics, uid) VALUES (?1, ?2, '', ?3, '')",
            params![id.0, url, ics],
        )?;
        tx.execute(
            "UPDATE calendars SET ctag = ?2, web_ok_at = ?3, web_failures = 0 WHERE id = ?1",
            params![id.0, fetched_at.to_string(), fetched_at],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Mark a web calendar as looked at, without new content (download failed).
    pub fn web_calendar_tried(&self, id: CalendarId, at: i64) -> Result<()> {
        self.conn().execute(
            "UPDATE calendars SET ctag = ?2, web_failures = web_failures + 1 WHERE id = ?1 AND source = 'web'",
            params![id.0, at.to_string()],
        )?;
        Ok(())
    }

    /// Web calendars that have stopped updating, with when each last downloaded, the longest
    /// ago first: at least `failures` tries failed since, and the last of them came `age`
    /// seconds or more after it. Only tries count, so time without Rustle running does not.
    pub fn stale_web_calendars(&self, age: i64, failures: u32) -> Result<Vec<(Calendar, i64)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS}, web_ok_at FROM calendars
             WHERE source = 'web' AND web_failures >= ?2 AND CAST(ctag AS INTEGER) - web_ok_at >= ?1
             ORDER BY web_ok_at, id"
        ))?;
        let rows = stmt
            .query_map(params![age, failures], |r| Ok((read_calendar(r)?, r.get("web_ok_at")?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Remove a web calendar and its events. Calendars from a server are not touched.
    pub fn remove_web_calendar(&self, id: CalendarId) -> Result<bool> {
        Ok(self.conn().execute("DELETE FROM calendars WHERE id = ?1 AND source = 'web'", [id.0])? > 0)
    }

    pub fn dav_endpoint(&self, account: AccountId, kind: &str) -> Result<Option<DavEndpoint>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT url, checked_at FROM dav_endpoints WHERE account_id = ?1 AND kind = ?2",
                params![account.0, kind],
                |r| Ok(DavEndpoint { url: r.get(0)?, checked_at: r.get(1)? }),
            )
            .optional()?)
    }

    pub fn set_dav_endpoint(&self, account: AccountId, kind: &str, url: Option<&str>, checked_at: i64) -> Result<()> {
        self.conn().execute(
            "INSERT INTO dav_endpoints (account_id, kind, url, checked_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (account_id, kind) DO UPDATE SET url = excluded.url, checked_at = excluded.checked_at",
            params![account.0, kind, url, checked_at],
        )?;
        Ok(())
    }

    /// Forget what was found (or not found), so the next sync looks again.
    pub fn forget_dav_endpoint(&self, account: AccountId, kind: &str) -> Result<()> {
        self.conn()
            .execute("DELETE FROM dav_endpoints WHERE account_id = ?1 AND kind = ?2", params![account.0, kind])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustle_domain::{AccountConfig, AuthKind, Provider, Security, ServerConfig};

    fn store_with_account() -> (Store, AccountId) {
        let s = Store::open_in_memory().unwrap();
        let server = ServerConfig { host: "h".into(), port: 993, security: Security::Tls };
        let id = s
            .insert_account(&AccountConfig {
                display_name: "Me".into(),
                email: "me@example.org".into(),
                provider: Provider::Custom,
                username: "me".into(),
                auth: AuthKind::Password,
                imap: server.clone(),
                smtp: server,
            })
            .unwrap();
        (s, id)
    }

    #[test]
    fn calendars_and_events_round_trip() {
        let (s, acc) = store_with_account();
        let work = s.upsert_calendar(acc, "https://x/work/", "Work", Some("#ff0000")).unwrap();
        let again = s.upsert_calendar(acc, "https://x/work/", "Work (renamed)", None).unwrap();
        assert_eq!(work, again);
        let home = s.upsert_calendar(acc, "https://x/home/", "home", None).unwrap();
        let names: Vec<String> = s.list_calendars(acc).unwrap().into_iter().map(|c| c.name).collect();
        assert_eq!(names, vec!["home", "Work (renamed)"]);

        s.upsert_calendar_object(work, "https://x/work/1.ics", "e1", "ICS1").unwrap();
        s.upsert_calendar_object(work, "https://x/work/1.ics", "e2", "ICS1b").unwrap();
        s.upsert_calendar_object(work, "https://x/work/2.ics", "e1", "ICS2").unwrap();
        assert_eq!(s.calendar_etags(work).unwrap().get("https://x/work/1.ics").map(String::as_str), Some("e2"));
        assert_eq!(s.calendar_objects(work).unwrap(), vec!["ICS1b", "ICS2"]);
        assert_eq!(s.delete_calendar_objects(work, &["https://x/work/2.ics".into()]).unwrap(), 1);

        s.set_calendar_ctag(work, Some("c1")).unwrap();
        assert_eq!(s.calendar_ctag(work).unwrap().as_deref(), Some("c1"));

        assert_eq!(s.remove_calendars_except(acc, &["https://x/home/"]).unwrap(), 1);
        assert!(s.calendar_objects(work).unwrap().is_empty(), "events go with their calendar");
        assert_eq!(s.all_calendars().unwrap().len(), 1);
        let _ = home;
    }

    #[test]
    fn upgrading_preserves_snapshot_evidence_for_a_populated_tagless_calendar() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        let tx = conn.transaction().unwrap();
        for migration in &crate::MIGRATIONS[..63] {
            tx.execute_batch(migration).unwrap();
        }
        tx.pragma_update(None, "user_version", 63).unwrap();
        tx.execute_batch(
            "INSERT INTO accounts (id, display_name, email, provider, username, auth, imap_host, imap_port,
                imap_security, smtp_host, smtp_port, smtp_security)
             VALUES (1, 'Me', 'me@example.org', 'other', 'me', 'password', 'h', 993, 'tls', 'h', 587, 'starttls');
             INSERT INTO calendars (id, account_id, url, name, ctag) VALUES
                (1, 1, 'https://x/other/work/', 'Work', NULL),
                (2, 1, 'https://x/home/new/', 'Newly discovered', NULL),
                (3, 1, 'https://x/home/empty/', 'Empty but read', 'c1');",
        )
        .unwrap();
        let ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:meeting\r\n\
                   DTSTART:20261214T090000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        tx.execute(
            "INSERT INTO calendar_objects (calendar_id, url, etag, ics, uid)
             VALUES (1, 'https://x/other/work/meeting.ics', 'e1', ?1, 'meeting')",
            [ics],
        )
        .unwrap();
        tx.commit().unwrap();

        let s = Store::init(conn).unwrap();
        assert_eq!(s.calendar_ctag(CalendarId(1)).unwrap(), None);
        assert_eq!(s.calendar_objects(CalendarId(1)).unwrap(), [ics]);
        assert!(!s.calendar_has_snapshot(CalendarId(2)).unwrap(), "an unseen calendar has no proof");
        assert!(s.calendar_has_snapshot(CalendarId(3)).unwrap(), "a ctag proves even an empty snapshot");
        assert!(s.calendar_has_snapshot(CalendarId(1)).unwrap(), "cached DAV files prove the calendar was read");
    }

    #[test]
    fn pending_files_are_readable_until_all_calendars_have_synced() {
        let (store, account) = store_with_account();
        let work = store.upsert_calendar(account, "https://x/work/", "Work", None).unwrap();
        let url = "https://x/work/meeting.ics";
        let ics = "BEGIN:VEVENT\r\nUID:meeting\r\nDTSTART:20261214T100000\r\nEND:VEVENT\r\n";
        store.upsert_calendar_object(work, url, "e1", ics).unwrap();
        store.finish_calendar_snapshot(work, None, &[url.into()], true).unwrap();
        assert!(store.calendar_files(work).unwrap().is_empty());
        assert_eq!(store.pending_calendar_removals(work).unwrap(), [(url.into(), ics.into())]);
        store.clear_calendar_pending_removals(account).unwrap();
        assert!(store.pending_calendar_removals(work).unwrap().is_empty());
    }

    #[test]
    fn a_partial_snapshot_keeps_a_recoverable_copy_across_url_reuse() {
        let (s, account) = store_with_account();
        let id = s.upsert_calendar(account, "https://x/work/", "Work", None).unwrap();
        let url = "https://x/work/meeting.ics";
        let gone = [url.to_owned()];
        assert!(!s.calendar_has_snapshot(id).unwrap());
        s.upsert_calendar_object(id, url, "e1", "original").unwrap();
        assert_eq!(s.finish_calendar_snapshot(id, Some("c2"), &gone, true).unwrap(), 1);
        assert!(s.calendar_has_snapshot(id).unwrap());
        assert_eq!(s.calendar_ctag(id).unwrap().as_deref(), Some("c2"));
        assert!(s.calendar_objects(id).unwrap().is_empty());

        let retained = || {
            s.conn()
                .query_row(
                    "SELECT ics FROM calendar_pending_removals WHERE calendar_id = ?1 AND url = ?2 AND etag = 'e1'",
                    params![id.0, url],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .unwrap()
        };
        s.upsert_calendar_object(id, url, "e2", "replacement").unwrap();
        assert_eq!(retained().as_deref(), Some("original"));
        assert_eq!(s.calendar_objects(id).unwrap(), ["replacement"]);

        let mut other_config = s.get_account(account).unwrap().config;
        other_config.email = "other@example.org".into();
        let other = s.insert_account(&other_config).unwrap();
        s.clear_calendar_pending_removals(other).unwrap();
        assert_eq!(retained().as_deref(), Some("original"));

        s.clear_calendar_pending_removals(account).unwrap();
        assert_eq!(retained(), None);
        assert_eq!(s.calendar_objects(id).unwrap(), ["replacement"]);
    }

    #[test]
    fn endpoints_and_account_removal() {
        let (s, acc) = store_with_account();
        assert_eq!(s.dav_endpoint(acc, "caldav").unwrap(), None);
        s.set_dav_endpoint(acc, "caldav", None, 100).unwrap();
        assert_eq!(s.dav_endpoint(acc, "caldav").unwrap(), Some(DavEndpoint { url: None, checked_at: 100 }));
        s.set_dav_endpoint(acc, "caldav", Some("https://x/"), 200).unwrap();
        assert_eq!(s.dav_endpoint(acc, "caldav").unwrap().unwrap().url.as_deref(), Some("https://x/"));
        s.forget_dav_endpoint(acc, "caldav").unwrap();
        assert_eq!(s.dav_endpoint(acc, "caldav").unwrap(), None);
        s.upsert_calendar(acc, "https://x/work/", "Work", None).unwrap();
        s.delete_account(acc).unwrap();
        assert!(s.all_calendars().unwrap().is_empty());
        assert_eq!(s.dav_endpoint(acc, "caldav").unwrap(), None);
    }
}
