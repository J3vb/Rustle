//! Folders left out of the folder list: the ones you hid, and a few that only get in
//! the way (Gmail's "All Mail" and "Important", Outlook's "Sync Issues").

use std::collections::BTreeSet;

use rustle_domain::{Folder, FolderRole};
use serde::{Deserialize, Serialize};

use super::folder_key;

/// Gmail's folders that hold mail a second time.
const GMAIL_PARENTS: [&str; 2] = ["[Gmail]", "[Google Mail]"];
/// Gmail's "Important" in the languages Rustle is most likely used in: Gmail names its folders in the account's language.
const IMPORTANT: [&str; 4] = ["Important", "Belangrijk", "Wichtig", "Importante"];
/// Outlook's folder of sync problems, in the languages Rustle is most likely used in.
const SYNC_ISSUES: [&str; 4] =
    ["sync issues", "synchronisatieproblemen", "synchronisierungsprobleme", "problèmes de synchronisation"];

/// Which folders are left out of the folder list. Saved in the store with the rest of
/// the folder list (`folder_prefs.rs`). Folders by address plus path, like `Collapsed`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hidden {
    /// Folders you hid.
    pub folders: BTreeSet<String>,
    /// Folders hidden by default that you want to see.
    pub shown: BTreeSet<String>,
}

/// Hidden unless you show it: folders that hold mail a second time, or only sync trouble.
pub fn hidden_by_default(folder: &Folder) -> bool {
    if folder.role == Some(FolderRole::All) {
        return true;
    }
    let delimiter = folder.delimiter.as_deref().filter(|d| !d.is_empty());
    let top = match delimiter {
        Some(d) => folder.path.split(d).next().unwrap_or(&folder.path),
        None => &folder.path,
    };
    if let Some(d) = delimiter
        && let Some((parent, name)) = folder.path.split_once(d)
        && GMAIL_PARENTS.contains(&parent)
        && IMPORTANT.contains(&name)
    {
        return true;
    }
    // Only at the top of the account: its subfolders go with it. Outlook may add
    // "(This computer only)" to the name.
    top == folder.path && {
        let name = folder.path.to_lowercase();
        SYNC_ISSUES.iter().any(|s| name == *s || name.starts_with(&format!("{s} (")))
    }
}

impl Hidden {
    /// Is this folder itself left out? Its subfolders go with it (see `folder_lines`).
    pub fn is_hidden(&self, email: &str, folder: &Folder) -> bool {
        let key = folder_key(email, &folder.path);
        self.folders.contains(&key) || (!self.shown.contains(&key) && hidden_by_default(folder))
    }

    /// A folder was renamed (`new`) or deleted (`None`): the settings of it and of what
    /// sits in it follow it, or are forgotten. Says whether any did.
    pub fn rename(&mut self, email: &str, old: &str, new: Option<&str>, delimiter: &str) -> bool {
        let before = folder_key(email, old);
        let under = format!("{before}{delimiter}");
        let mut changed = false;
        for set in [&mut self.folders, &mut self.shown] {
            let moved: Vec<String> = set
                .iter()
                .filter(|k| **k == before || (!delimiter.is_empty() && k.starts_with(&under)))
                .cloned()
                .collect();
            for key in moved {
                set.remove(&key);
                if let Some(new) = new {
                    set.insert(format!("{}{}", folder_key(email, new), &key[before.len()..]));
                }
                changed = true;
            }
        }
        changed
    }

    /// Leave a folder out of the folder list (true) or put it back (false). Says whether anything changed.
    pub fn set(&mut self, email: &str, folder: &Folder, hide: bool) -> bool {
        if self.is_hidden(email, folder) == hide {
            return false;
        }
        let key = folder_key(email, &folder.path);
        let by_default = hidden_by_default(folder);
        if hide {
            self.shown.remove(&key);
            if !by_default {
                self.folders.insert(key);
            }
        } else {
            self.folders.remove(&key);
            if by_default {
                self.shown.insert(key);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use rustle_domain::{AccountId, FolderId};

    use super::*;

    fn folder(path: &str, role: Option<FolderRole>) -> Folder {
        Folder {
            id: FolderId(1),
            account_id: AccountId(1),
            path: path.into(),
            delimiter: Some("/".into()),
            role,
            uid_validity: None,
            unread: 0,
            total: 0,
            selectable: true,
        }
    }

    /// Jeroen: Gmail's "All Mail" and "Important" and Outlook's "Sync Issues" are hidden at first.
    #[test]
    fn a_few_folders_are_hidden_from_the_start() {
        assert!(hidden_by_default(&folder("[Gmail]/All Mail", Some(FolderRole::All))));
        assert!(hidden_by_default(&folder("[Gmail]/Important", None)));
        assert!(hidden_by_default(&folder("[Google Mail]/Important", None)));
        assert!(hidden_by_default(&folder("Sync Issues", None)));
        assert!(hidden_by_default(&folder("Synchronisatieproblemen", None)));
        assert!(hidden_by_default(&folder("Sync Issues (This computer only)", None)));
        assert!(hidden_by_default(&folder("[Gmail]/Belangrijk", None)), "Gmail in Dutch");
        assert!(!hidden_by_default(&folder("Sync issues backlog", None)), "a folder of your own");
        assert!(!hidden_by_default(&folder("Sync Issues/Conflicts", None)), "goes with its parent instead");
        assert!(!hidden_by_default(&folder("Projects/Important", None)));
        assert!(!hidden_by_default(&folder("INBOX", Some(FolderRole::Inbox))));
        assert!(!hidden_by_default(&folder("Work/Sync Issues", None)));
    }

    #[test]
    fn hiding_and_showing_again_remembers_only_what_differs_from_the_start() {
        let mut hidden = Hidden::default();
        let jobs = folder("Jobs", None);
        let all = folder("[Gmail]/All Mail", Some(FolderRole::All));
        assert!(!hidden.is_hidden("me@x", &jobs) && hidden.is_hidden("me@x", &all));

        assert!(hidden.set("me@x", &jobs, true));
        assert!(!hidden.set("me@x", &jobs, true), "already hidden");
        assert!(hidden.is_hidden("me@x", &jobs) && !hidden.is_hidden("other@x", &jobs), "one account only");
        assert!(hidden.set("me@x", &all, false));
        assert!(!hidden.is_hidden("me@x", &all));
        assert_eq!(hidden.folders.len() + hidden.shown.len(), 2);

        assert!(hidden.set("me@x", &jobs, false) && hidden.set("me@x", &all, true));
        assert_eq!(hidden, Hidden::default(), "back to the start: nothing to remember");

        // Review finding: a rename keeps the folder (and what is in it) hidden.
        assert!(hidden.set("me@x", &jobs, true));
        hidden.folders.insert(folder_key("me@x", "Jobs/Old"));
        hidden.folders.insert(folder_key("me@x", "Jobsite"));
        assert!(hidden.rename("me@x", "Jobs", Some("Work"), "/"));
        assert!(hidden.is_hidden("me@x", &folder("Work", None)) && !hidden.is_hidden("me@x", &jobs));
        assert!(hidden.folders.contains(&folder_key("me@x", "Work/Old")));
        assert!(hidden.folders.contains(&folder_key("me@x", "Jobsite")), "only what sits in it");
        assert!(!hidden.rename("other@x", "Work", Some("Jobs"), "/"));
        assert!(hidden.rename("me@x", "Work", None, "/"));
        assert!(
            !hidden.is_hidden("me@x", &folder("Work", None))
                && !hidden.folders.contains(&folder_key("me@x", "Work/Old"))
        );
        hidden.folders.clear();

        let text = serde_json::to_string(&hidden).unwrap();
        assert_eq!(serde_json::from_str::<Hidden>(&text).unwrap(), hidden);
    }
}
