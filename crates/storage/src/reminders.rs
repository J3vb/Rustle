//! Calendar reminders that were dismissed. Kept so a reminder the user clicked
//! away does not come back when the program starts again.

use std::collections::{HashMap, HashSet};

use rusqlite::params;

use crate::{Result, Store};

#[test]
fn a_long_snooze_cleans_up_only_expired_deadlines() {
    let store = Store::open_in_memory().unwrap();
    let now = chrono::Utc::now().timestamp();
    store.snooze_reminder("expired", now - 90_000).unwrap();
    store.snooze_reminder("soon", now + 3_600).unwrap();
    store.snooze_reminder("later", now + 172_800).unwrap();
    let saved = store.reminder_snoozes().unwrap();
    assert_eq!(saved.get("soon"), Some(&(now + 3_600)));
    assert_eq!(saved.get("later"), Some(&(now + 172_800)));
    assert!(!saved.contains_key("expired"));
}

impl Store {
    /// Remember that these reminders are dealt with. `now` is Unix seconds.
    pub fn reminders_mark_done(&self, keys: &[String], now: i64) -> Result<()> {
        if keys.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn)?;
        {
            let mut stmt = tx.prepare("INSERT OR REPLACE INTO reminders_done (key, done_at) VALUES (?1, ?2)")?;
            for key in keys {
                stmt.execute(params![key, now])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn reminders_done(&self) -> Result<HashSet<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT key FROM reminders_done")?;
        let keys = stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<HashSet<_>>>()?;
        Ok(keys)
    }

    /// Persist the UTC deadline so a restart or clock change does not shorten a snooze.
    pub fn snooze_reminder(&self, event: &str, until_at: i64) -> Result<()> {
        self.snooze_reminders(&[event], until_at)
    }

    /// Save a single deadline under all known identifiers of the occurrence.
    pub fn snooze_reminders(&self, events: &[&str], until_at: i64) -> Result<()> {
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn)?;
        tx.execute("DELETE FROM reminder_snooze WHERE until_at < unixepoch() - 86400", [])?;
        for event in events {
            tx.execute(
                "INSERT OR REPLACE INTO reminder_snooze (event, until_at) VALUES (?1, ?2)",
                params![event, until_at],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn reminder_snoozes(&self) -> Result<HashMap<String, i64>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT event, until_at FROM reminder_snooze")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<HashMap<_, _>>>()?;
        Ok(rows)
    }

    /// Forget a dismissal only after both it and its occurrence have aged out.
    /// Older installations already recorded the local start in the key, including
    /// reminders dismissed months before the event. The UID itself can contain '|'.
    pub fn reminders_forget_before(&self, before: i64) -> Result<usize> {
        self.reminders_forget_before_except(before, &HashSet::new())
    }

    /// Include the caller's calendar scan so long-running occurrences keep their dismissals.
    pub fn reminders_forget_before_except(&self, before: i64, active: &HashSet<String>) -> Result<usize> {
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn)?;
        let expired = {
            let mut query = tx.prepare("SELECT key FROM reminders_done WHERE done_at < ?1")?;
            let rows = query.query_map([before], |r| r.get::<_, String>(0))?;
            let mut keys = Vec::new();
            for row in rows {
                let key = row?;
                let start = key.rsplit('|').nth(1).and_then(|s| {
                    let local = s.strip_suffix("#2").unwrap_or(s);
                    chrono::NaiveDateTime::parse_from_str(local, "%Y%m%dT%H%M").ok()
                });
                if !active.contains(&key) && start.is_none_or(|t| t.and_utc().timestamp() < before) {
                    keys.push(key);
                }
            }
            keys
        };
        {
            let mut delete = tx.prepare("DELETE FROM reminders_done WHERE key = ?1")?;
            for key in &expired {
                delete.execute([key])?;
            }
        }
        tx.commit()?;
        Ok(expired.len())
    }
}
