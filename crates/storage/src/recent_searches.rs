//! Recent searches: the last search texts used, shown under the search box so one
//! click runs one again. Kept in the encrypted store, like saved searches: a search
//! text can name people. Logs never hold it.

use crate::saved_searches::saved_search_text;
use crate::{Result, SAVED_SEARCH_MAX, Store};

/// How many recent searches are kept. Older ones go.
pub const RECENT_SEARCHES_KEPT: usize = 8;

impl Store {
    /// The recent searches, the last one used first.
    pub fn recent_searches(&self) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT query FROM recent_searches ORDER BY used_at DESC, rowid DESC LIMIT ?1")?;
        let rows = stmt.query_map([RECENT_SEARCHES_KEPT as i64], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Put a search on top of the recent ones (the same text in any case is kept once).
    /// An empty text, or one too long to save, is not kept.
    pub fn remember_search(&self, query: &str, now: i64) -> Result<()> {
        let query = saved_search_text(query);
        if query.is_empty() || query.len() > SAVED_SEARCH_MAX {
            return Ok(());
        }
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn)?;
        // A remembered text keeps its first spelling's row: delete first, so the new spelling shows.
        tx.execute("DELETE FROM recent_searches WHERE query = ?1", [&query])?;
        tx.execute("INSERT INTO recent_searches (query, used_at) VALUES (?1, ?2)", rusqlite::params![query, now])?;
        tx.execute(
            "DELETE FROM recent_searches WHERE rowid NOT IN
                (SELECT rowid FROM recent_searches ORDER BY used_at DESC, rowid DESC LIMIT ?1)",
            [RECENT_SEARCHES_KEPT as i64],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn forget_search(&self, query: &str) -> Result<()> {
        self.conn().execute("DELETE FROM recent_searches WHERE query = ?1", [saved_search_text(query)])?;
        Ok(())
    }

    pub fn forget_all_searches(&self) -> Result<()> {
        self.conn().execute("DELETE FROM recent_searches", [])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_searches_come_first_once_each_and_only_a_few() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.recent_searches().unwrap().is_empty());
        store.remember_search("factuur", 1).unwrap();
        store.remember_search("  from:anna   is:unread ", 2).unwrap();
        store.remember_search("FACTUUR", 3).unwrap();
        store.remember_search("   ", 4).unwrap();
        store.remember_search(&"a".repeat(SAVED_SEARCH_MAX + 1), 5).unwrap();
        assert_eq!(store.recent_searches().unwrap(), ["FACTUUR", "from:anna is:unread"]);

        for i in 0..20 {
            store.remember_search(&format!("word{i}"), 10 + i).unwrap();
        }
        let kept = store.recent_searches().unwrap();
        assert_eq!(kept.len(), RECENT_SEARCHES_KEPT);
        assert_eq!(kept[0], "word19");

        store.forget_search("word19").unwrap();
        assert_eq!(store.recent_searches().unwrap()[0], "word18");
        store.forget_all_searches().unwrap();
        assert!(store.recent_searches().unwrap().is_empty());
    }
}
