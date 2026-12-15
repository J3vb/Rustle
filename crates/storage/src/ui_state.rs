//! Small named texts the window keeps between starts, where they name mail
//! addresses or folders (like the folder list's own order). They live in the
//! encrypted store instead of the plain `layout.json`.

use rusqlite::{OptionalExtension, params};

use crate::{Result, Store};

/// Longest value kept. A longer one is refused, so a half-cut JSON text is never stored.
pub const UI_STATE_MAX: usize = 1_048_576;

impl Store {
    /// The value saved under `name`, if any.
    pub fn ui_state(&self, name: &str) -> Result<Option<String>> {
        Ok(self.conn().query_row("SELECT value FROM ui_state WHERE name = ?1", [name], |r| r.get(0)).optional()?)
    }

    /// Save `value` under `name`, replacing what was there. Returns false (and
    /// keeps the old value) when it is longer than [`UI_STATE_MAX`].
    pub fn set_ui_state(&self, name: &str, value: &str) -> Result<bool> {
        if value.len() > UI_STATE_MAX {
            return Ok(false);
        }
        self.conn().execute(
            "INSERT INTO ui_state (name, value) VALUES (?1, ?2)
             ON CONFLICT (name) DO UPDATE SET value = ?2",
            params![name, value],
        )?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use crate::{Store, UI_STATE_MAX};

    #[test]
    fn a_value_is_kept_replaced_and_never_cut() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.ui_state("folders").unwrap(), None);
        assert!(store.set_ui_state("folders", "{\"a\":1}").unwrap());
        assert!(store.set_ui_state("other", "x").unwrap());
        assert_eq!(store.ui_state("folders").unwrap().as_deref(), Some("{\"a\":1}"));
        assert!(store.set_ui_state("folders", "{\"a\":2}").unwrap());
        assert_eq!(store.ui_state("folders").unwrap().as_deref(), Some("{\"a\":2}"));
        let too_long = "x".repeat(UI_STATE_MAX + 1);
        assert!(!store.set_ui_state("folders", &too_long).unwrap());
        assert_eq!(store.ui_state("folders").unwrap().as_deref(), Some("{\"a\":2}"), "the old value stays");
        assert_eq!(store.ui_state("other").unwrap().as_deref(), Some("x"));
    }
}
