//! How you arranged the folder list: closed accounts and folders, your own order,
//! and the folder that was open. These name mail addresses and folders, so they are
//! kept in the encrypted store, not in the plain `layout.json` next to it.
//!
//! Copies from before kept them in `layout.json`; the first start moves them over.

use std::path::Path;

use rustle_storage::Store;
use serde::{Deserialize, Serialize};
use tracing::{debug, info, warn};

use crate::layout::Layout;
use crate::sidebar::{Collapsed, Order};

/// Their name in the store.
const NAME: &str = "folder_list";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FolderPrefs {
    /// The accounts and folders that are closed in the folder list.
    pub collapsed: Collapsed,
    /// Your own order of the folder list.
    pub order: Order,
    /// The folder that was open, so it opens again at the next start.
    pub last_folder: Option<FolderKey>,
}

/// A folder by account address and path: folder ids change when the mail is downloaded again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderKey {
    pub account: String,
    pub path: String,
}

impl FolderPrefs {
    /// What the store holds. When it holds nothing yet, take what an older
    /// `layout.json` has, save it in the store, and write the file again without it.
    pub fn load(store: &Store, layout_file: Option<&Path>) -> Self {
        match store.ui_state(NAME) {
            Ok(Some(json)) => {
                return serde_json::from_str(&json).unwrap_or_else(|e| {
                    warn!(error = %e, "folder list arrangement unreadable, using the default");
                    Self::default()
                });
            }
            Ok(None) => {}
            Err(e) => {
                warn!(error = %e, "could not read the folder list arrangement");
                return Self::default();
            }
        }
        let Some(path) = layout_file else { return Self::default() };
        let old = Self::from_old_layout(path);
        if old != Self::default() && old.save(store) {
            Layout::load(path).save(path);
            info!("moved the folder list arrangement from layout.json into the encrypted store");
        }
        old
    }

    /// The arrangement an older `layout.json` kept, or the default.
    fn from_old_layout(path: &Path) -> Self {
        std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
    }

    /// Save in the store. False when it could not be saved.
    pub fn save(&self, store: &Store) -> bool {
        let saved = serde_json::to_string(self)
            .map_err(|e| e.to_string())
            .and_then(|json| store.set_ui_state(NAME, &json).map_err(|e| e.to_string()));
        match saved {
            Ok(true) => {
                debug!("folder list arrangement saved");
                true
            }
            Ok(false) => {
                warn!("folder list arrangement too big, not saved");
                false
            }
            Err(e) => {
                warn!(error = %e, "could not save the folder list arrangement");
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arranged() -> FolderPrefs {
        let mut prefs = FolderPrefs::default();
        prefs.collapsed.toggle_folder("me@example.com", "INBOX");
        prefs.order.accounts = vec!["work@example.com".into(), "me@example.com".into()];
        prefs.last_folder = Some(FolderKey { account: "me@example.com".into(), path: "Sent".into() });
        prefs
    }

    #[test]
    fn saved_in_the_store_and_read_back() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(FolderPrefs::load(&store, None), FolderPrefs::default());
        assert!(arranged().save(&store));
        assert_eq!(FolderPrefs::load(&store, None), arranged());
    }

    #[test]
    fn an_old_layout_file_is_moved_into_the_store_and_left_without_addresses() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("layout.json");
        let old = serde_json::json!({
            "sidebar_w": 300.0,
            "collapsed": arranged().collapsed,
            "order": arranged().order,
            "last_folder": arranged().last_folder,
        });
        std::fs::write(&path, old.to_string()).unwrap();
        let store = Store::open_in_memory().unwrap();

        assert_eq!(FolderPrefs::load(&store, Some(&path)), arranged());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("example.com") && !text.contains("INBOX"), "{text}");
        assert_eq!(Layout::load(&path).sidebar_w, 300.0, "the rest of the layout stays");
        assert_eq!(FolderPrefs::load(&store, Some(&path)), arranged(), "now from the store");
    }

    #[test]
    fn the_store_wins_over_an_old_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("layout.json");
        let old = serde_json::json!({ "order": { "accounts": ["old@example.com"] } });
        std::fs::write(&path, old.to_string()).unwrap();
        let store = Store::open_in_memory().unwrap();
        assert!(arranged().save(&store));
        assert_eq!(FolderPrefs::load(&store, Some(&path)), arranged());
    }

    #[test]
    fn a_new_layout_file_has_no_arrangement_to_move() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("layout.json");
        Layout { sidebar_w: 280.0, ..Layout::default() }.save(&path);
        let before = std::fs::read_to_string(&path).unwrap();
        let store = Store::open_in_memory().unwrap();
        assert_eq!(FolderPrefs::load(&store, Some(&path)), FolderPrefs::default());
        assert_eq!(store.ui_state(NAME).unwrap(), None, "nothing stored");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before, "file untouched");
    }
}
