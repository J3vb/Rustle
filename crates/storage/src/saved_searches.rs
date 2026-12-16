//! Saved searches: search texts (with filters like `from:` or `is:unread`) the user
//! keeps in the folder list to run again with one click.

use crate::{Result, Store};

/// Longest search text we keep. A longer one is not saved: cut off, it would search
/// for something else.
pub const SAVED_SEARCH_MAX: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedSearch {
    pub id: i64,
    pub query: String,
}

impl Store {
    /// All saved searches, oldest first (the order they were saved in).
    pub fn list_saved_searches(&self) -> Result<Vec<SavedSearch>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT id, query FROM saved_searches ORDER BY id")?;
        let rows = stmt.query_map([], |r| Ok(SavedSearch { id: r.get(0)?, query: r.get(1)? }))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Save a search. The same text (any case) is kept once. Returns its id, or `None`
    /// for an empty text or one longer than [`SAVED_SEARCH_MAX`].
    pub fn save_search(&self, query: &str) -> Result<Option<i64>> {
        let query = saved_search_text(query);
        if query.is_empty() || query.len() > SAVED_SEARCH_MAX {
            return Ok(None);
        }
        let id = self.conn().query_row(
            "INSERT INTO saved_searches (query) VALUES (?1)
             ON CONFLICT (query) DO UPDATE SET query = query
             RETURNING id",
            [&query],
            |r| r.get(0),
        )?;
        Ok(Some(id))
    }

    pub fn delete_saved_search(&self, id: i64) -> Result<bool> {
        Ok(self.conn().execute("DELETE FROM saved_searches WHERE id = ?1", [id])? > 0)
    }
}

/// The search text as it is saved: words with one space between them.
pub fn saved_search_text(query: &str) -> String {
    query.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_are_saved_once_listed_and_deleted() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.list_saved_searches().unwrap().is_empty());
        let a = store.save_search("  from:anna   is:unread ").unwrap().unwrap();
        let b = store.save_search("has:attachment invoice").unwrap().unwrap();
        assert_eq!(store.save_search("FROM:anna is:unread").unwrap(), Some(a), "same text, other case");
        assert_eq!(store.save_search("   ").unwrap(), None);
        let list = store.list_saved_searches().unwrap();
        assert_eq!(
            list.iter().map(|s| s.query.as_str()).collect::<Vec<_>>(),
            ["from:anna is:unread", "has:attachment invoice"]
        );
        assert!(store.delete_saved_search(b).unwrap());
        assert_eq!(store.list_saved_searches().unwrap().len(), 1);

        assert_eq!(store.save_search(&"é".repeat(150)).unwrap(), None, "too long is not cut, it is not saved");
        assert!(store.save_search(&"a".repeat(SAVED_SEARCH_MAX)).unwrap().is_some());
    }
}
