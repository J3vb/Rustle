//! Reply templates: short texts the user saved to put in a mail with one click.
//! They live in the encrypted store, like drafts.

use rusqlite::params;

use crate::{Result, Store};

/// Maximum lengths in UTF-8 bytes. Reject overflow before matching an existing name.
pub const TEMPLATE_NAME_MAX: usize = 80;
pub const TEMPLATE_BODY_MAX: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    pub id: i64,
    pub name: String,
    pub body: String,
}

impl Store {
    /// All templates, by name.
    pub fn list_templates(&self) -> Result<Vec<Template>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT id, name, body FROM templates ORDER BY name COLLATE NOCASE, id")?;
        let rows = stmt.query_map([], |r| Ok(Template { id: r.get(0)?, name: r.get(1)?, body: r.get(2)? }))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Save a template. A template with the same name (any case) is replaced.
    /// Returns its id, or `None` when the name or the text is empty or too long.
    pub fn save_template(&self, name: &str, body: &str) -> Result<Option<i64>> {
        let name = name.trim();
        let body = body.trim_end();
        if name.is_empty() || body.trim().is_empty() {
            return Ok(None);
        }
        if name.len() > TEMPLATE_NAME_MAX || body.len() > TEMPLATE_BODY_MAX {
            return Ok(None);
        }
        let id = self.conn().query_row(
            "INSERT INTO templates (name, body) VALUES (?1, ?2)
             ON CONFLICT (name) DO UPDATE SET name = ?1, body = ?2, updated_at = unixepoch()
             RETURNING id",
            params![name, body],
            |r| r.get(0),
        )?;
        Ok(Some(id))
    }

    pub fn delete_template(&self, id: i64) -> Result<bool> {
        Ok(self.conn().execute("DELETE FROM templates WHERE id = ?1", [id])? > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_are_saved_listed_replaced_and_deleted() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.list_templates().unwrap().is_empty());
        let thanks = store.save_template(" Thanks ", "Thank you, I got it.\n\n").unwrap().unwrap();
        store.save_template("Address", "Kerkstraat 1, Gent").unwrap();
        let names: Vec<_> = store.list_templates().unwrap().into_iter().map(|t| t.name).collect();
        assert_eq!(names, vec!["Address", "Thanks"]);

        let again = store.save_template("thanks", "Thanks!").unwrap().unwrap();
        assert_eq!(again, thanks, "same name in other case replaces");
        let list = store.list_templates().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[1], Template { id: thanks, name: "thanks".into(), body: "Thanks!".into() });

        assert!(store.delete_template(thanks).unwrap());
        assert!(!store.delete_template(thanks).unwrap());
        assert_eq!(store.list_templates().unwrap().len(), 1);
    }

    #[test]
    fn empty_or_huge_templates() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.save_template("  ", "text").unwrap(), None);
        assert_eq!(store.save_template("name", " \n ").unwrap(), None);
        let name = "é".repeat(TEMPLATE_NAME_MAX / 2);
        store.save_template(&name, "Original").unwrap().unwrap();
        assert_eq!(store.save_template(&format!("{name} other"), "Changed").unwrap(), None);
        assert_eq!(store.save_template(&name, &"x".repeat(TEMPLATE_BODY_MAX + 1)).unwrap(), None);
        let saved = store.list_templates().unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].body, "Original");
    }
}
