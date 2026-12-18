//! Calendar reminders that were dismissed. Kept so a reminder the user clicked
//! away does not come back when the program starts again.

use std::collections::HashSet;

use rusqlite::params;

use crate::{Result, Store};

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

    /// Forget reminders dismissed before `before` (Unix seconds). Returns how many.
    pub fn reminders_forget_before(&self, before: i64) -> Result<usize> {
        Ok(self.conn().execute("DELETE FROM reminders_done WHERE done_at < ?1", params![before])?)
    }
}
