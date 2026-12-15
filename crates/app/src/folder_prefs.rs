//! How you arranged the folder list: closed accounts and folders, your own order,
//! and the folder that was open. These name mail addresses and folders, so they are
//! kept in the encrypted store, not in the plain `layout.json` next to it.
//!
//! Copies from before kept them in `layout.json`; the first start moves them over.

use std::path::Path;

use rustle_storage::Store;
use serde::{Deserialize, Serialize};
use tracing::{debug, info, warn};

use crate::sidebar::{Collapsed, Order};

/// Their name in the store.
const NAME: &str = "folder_list";
/// Where older copies kept them in `layout.json`.
const OLD_KEYS: [&str; 3] = ["collapsed", "order", "last_folder"];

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
    /// `layout.json` has and save it in the store. Once the store has it, the
    /// file is written again without it (everything else in the file stays).
    pub fn load(store: &Store, layout_file: Option<&Path>) -> Self {
        let old = layout_file.map(Self::from_old_layout).unwrap_or_default();
        let stored = match store.ui_state(NAME) {
            Ok(Some(json)) => serde_json::from_str(&json).map_err(|e| {
                // Only where it broke: the error text would quote the addresses and folder names.
                warn!(kind = ?e.classify(), line = e.line(), column = e.column(), "folder list arrangement unreadable");
            }),
            Ok(None) => Err(()),
            Err(e) => {
                // Use the file's copy for now and leave the file as it is: the store does not have it yet.
                warn!(error = %e, "could not read the folder list arrangement");
                return old;
            }
        };
        let prefs = match stored {
            Ok(prefs) => prefs,
            // Nothing usable in the store: the file's copy goes there before the file loses it.
            Err(()) if old == Self::default() || old.save(store) => old,
            Err(()) => return old,
        };
        if let Some(path) = layout_file
            && remove_old_keys(path)
        {
            info!("moved the folder list arrangement out of layout.json into the encrypted store");
        }
        prefs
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

/// Take the arrangement out of an older `layout.json` and keep the rest of it as it
/// was. True when the file was written again; a file that is missing, unreadable or
/// already clean is left alone.
fn remove_old_keys(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else { return false };
    let Ok(serde_json::Value::Object(mut fields)) = serde_json::from_str(&text) else { return false };
    if !OLD_KEYS.iter().any(|key| fields.contains_key(*key)) {
        return false;
    }
    OLD_KEYS.iter().for_each(|key| _ = fields.remove(*key));
    let partial = path.with_extension("json.part");
    let written = serde_json::to_string_pretty(&fields).map_err(|e| e.to_string()).and_then(|json| {
        std::fs::write(&partial, json).and_then(|()| std::fs::rename(&partial, path)).map_err(|e| {
            let _ = std::fs::remove_file(&partial);
            e.to_string()
        })
    });
    match written {
        Ok(()) => true,
        Err(e) => {
            warn!(error = %e, "could not write layout.json without the folder list arrangement");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Layout;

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
    fn the_store_wins_over_an_old_file_and_the_file_is_still_cleaned() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("layout.json");
        let old = serde_json::json!({ "list_w": 500.0, "order": { "accounts": ["old@example.com"] } });
        std::fs::write(&path, old.to_string()).unwrap();
        let store = Store::open_in_memory().unwrap();
        assert!(arranged().save(&store));
        assert_eq!(FolderPrefs::load(&store, Some(&path)), arranged());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("example.com"), "{text}");
        assert_eq!(Layout::load(&path).list_w, 500.0);
    }

    #[test]
    fn the_rest_of_the_file_is_kept_even_when_this_version_cannot_read_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("layout.json");
        let old = serde_json::json!({
            "sidebar_w": 300.0,
            "columns": "from a newer or older Rustle",
            "collapsed": arranged().collapsed,
        });
        std::fs::write(&path, old.to_string()).unwrap();
        let store = Store::open_in_memory().unwrap();
        assert_eq!(FolderPrefs::load(&store, Some(&path)).collapsed, arranged().collapsed);
        let kept: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(kept, serde_json::json!({ "sidebar_w": 300.0, "columns": "from a newer or older Rustle" }));
    }

    #[test]
    fn a_broken_stored_value_is_replaced_by_the_file_copy_before_the_file_is_cleaned() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("layout.json");
        let old = serde_json::json!({ "collapsed": arranged().collapsed, "order": arranged().order });
        std::fs::write(&path, old.to_string()).unwrap();
        let store = Store::open_in_memory().unwrap();
        assert!(store.set_ui_state(NAME, "{\"collapsed\": \"me@example.com\"}").unwrap());
        let first = FolderPrefs::load(&store, Some(&path));
        assert_eq!((first.collapsed.clone(), first.order.clone()), (arranged().collapsed, arranged().order));
        assert!(!std::fs::read_to_string(&path).unwrap().contains("example.com"));
        assert_eq!(FolderPrefs::load(&store, Some(&path)), first, "the next start reads it from the store");
    }

    #[test]
    fn an_unreadable_file_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("layout.json");
        std::fs::write(&path, "not json").unwrap();
        let store = Store::open_in_memory().unwrap();
        assert_eq!(FolderPrefs::load(&store, Some(&path)), FolderPrefs::default());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not json");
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
