//! Saved searches: search texts (with filters like `from:` or `is:unread`) the user
//! keeps in the folder list to run again with one click.

use crate::{Result, Store};

/// Longest search text we keep; more is cut off when saving.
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
    /// for an empty text.
    pub fn save_search(&self, query: &str) -> Result<Option<i64>> {
        let query: String = query.split_whitespace().collect::<Vec<_>>().join(" ");
        let query = cut(&query, SAVED_SEARCH_MAX);
        if query.is_empty() {
            return Ok(None);
        }
        let id = self.conn().query_row(
            "INSERT INTO saved_searches (query) VALUES (?1)
             ON CONFLICT (query) DO UPDATE SET query = query
             RETURNING id",
            [query],
            |r| r.get(0),
        )?;
        Ok(Some(id))
    }

    pub fn delete_saved_search(&self, id: i64) -> Result<bool> {
        Ok(self.conn().execute("DELETE FROM saved_searches WHERE id = ?1", [id])? > 0)
    }
}

/// At most `max` bytes, cut at a character boundary.
fn cut(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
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

        let long = "é".repeat(150);
        let id = store.save_search(&long).unwrap().unwrap();
        let kept = store.list_saved_searches().unwrap().into_iter().find(|s| s.id == id).unwrap();
        assert_eq!(kept.query.len(), SAVED_SEARCH_MAX, "cut at a character boundary");
    }
}
