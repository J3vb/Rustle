//! The folder list without the drawing: which accounts and folders are closed,
//! which folder lines are on screen, and the numbers behind them.

use std::collections::BTreeSet;

use rustle_domain::{Folder, FolderRole};
use serde::{Deserialize, Serialize};

/// What is closed in the folder list. Saved with the layout, so it survives a restart.
/// Accounts are known by their mail address and folders by address plus path: those stay
/// the same when the local database is made again.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Collapsed {
    pub accounts: BTreeSet<String>,
    pub folders: BTreeSet<String>,
}

fn folder_key(email: &str, path: &str) -> String {
    format!("{email}\n{path}")
}

fn toggle(set: &mut BTreeSet<String>, key: String) -> bool {
    if set.remove(&key) {
        false
    } else {
        set.insert(key);
        true
    }
}

impl Collapsed {
    pub fn account_closed(&self, email: &str) -> bool {
        self.accounts.contains(email)
    }

    pub fn folder_closed(&self, email: &str, path: &str) -> bool {
        self.folders.contains(&folder_key(email, path))
    }

    /// Close an open account or open a closed one. Says whether it is closed now.
    pub fn toggle_account(&mut self, email: &str) -> bool {
        toggle(&mut self.accounts, email.to_string())
    }

    /// Close an open folder (hide its subfolders) or open a closed one. Says whether it is closed now.
    pub fn toggle_folder(&mut self, email: &str, path: &str) -> bool {
        toggle(&mut self.folders, folder_key(email, path))
    }
}

/// Is `child` somewhere below `parent` in the folder tree?
fn is_under(child: &Folder, parent: &Folder) -> bool {
    match parent.delimiter.as_deref().filter(|d| !d.is_empty()) {
        Some(d) => {
            child.path.len() > parent.path.len() + d.len() && child.path.starts_with(&format!("{}{d}", parent.path))
        }
        None => false,
    }
}

/// One folder line on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderLine<'a> {
    pub folder: &'a Folder,
    /// It has subfolders, so it gets an arrow.
    pub has_children: bool,
    /// Its subfolders are hidden.
    pub closed: bool,
    /// Unread and all mail. A closed folder also counts its hidden subfolders,
    /// so new mail in there is not missed.
    pub unread: u32,
    pub total: u32,
}

/// The folder lines of one account that are on screen, in order. `folders` is in tree
/// order (every folder right after its parent), as the store gives it.
pub fn folder_lines<'a>(email: &str, folders: &'a [Folder], collapsed: &Collapsed) -> Vec<FolderLine<'a>> {
    let mut lines: Vec<FolderLine<'a>> = Vec::new();
    // The closed folder whose subfolders are being skipped right now.
    let mut hiding: Option<usize> = None;
    for (ix, folder) in folders.iter().enumerate() {
        if let Some(line) = hiding {
            if is_under(folder, lines[line].folder) {
                lines[line].unread += folder.unread;
                lines[line].total += folder.total;
                continue;
            }
            hiding = None;
        }
        let has_children = folders.get(ix + 1).is_some_and(|next| is_under(next, folder));
        let closed = has_children && collapsed.folder_closed(email, &folder.path);
        if closed {
            hiding = Some(lines.len());
        }
        lines.push(FolderLine { folder, has_children, closed, unread: folder.unread, total: folder.total });
    }
    lines
}

/// The numbers behind a closed account: unread and all mail of its folders. Spam, Trash,
/// Drafts and Sent are left out, and so is Gmail's "All Mail", which holds every mail a second time.
pub fn account_counts(folders: &[Folder]) -> (u32, u32) {
    folders
        .iter()
        .filter(|f| {
            !matches!(
                f.role,
                Some(FolderRole::Junk | FolderRole::Trash | FolderRole::Drafts | FolderRole::Sent | FolderRole::All)
            )
        })
        .fold((0, 0), |(unread, total), f| (unread + f.unread, total + f.total))
}

#[cfg(test)]
mod tests {
    use rustle_domain::{AccountId, FolderId};

    use super::*;

    fn folder(id: i64, path: &str, role: Option<FolderRole>, unread: u32, total: u32) -> Folder {
        Folder {
            id: FolderId(id),
            account_id: AccountId(1),
            path: path.into(),
            delimiter: Some("/".into()),
            role,
            uid_validity: None,
            unread,
            total,
            selectable: true,
        }
    }

    fn tree() -> Vec<Folder> {
        vec![
            folder(1, "INBOX", Some(FolderRole::Inbox), 3, 11),
            folder(2, "INBOX/Jobs", None, 2, 82),
            folder(3, "INBOX/Jobs/Old", None, 1, 5),
            folder(4, "INBOX/Receipts", None, 0, 37),
            // Looks like a subfolder by its name, but is not one.
            folder(5, "INBOX-old", None, 4, 4),
            folder(6, "Sent", Some(FolderRole::Sent), 0, 293),
            folder(7, "Spam", Some(FolderRole::Junk), 22, 23),
        ]
    }

    fn shown<'a>(lines: &'a [FolderLine<'a>]) -> Vec<(&'a str, bool, bool, u32, u32)> {
        lines.iter().map(|l| (l.folder.path.as_str(), l.has_children, l.closed, l.unread, l.total)).collect()
    }

    /// Jeroen, Dec 2026: "now you have certain folders in the mail that I don't really want to see."
    #[test]
    fn a_closed_folder_hides_its_subfolders_and_counts_their_mail() {
        let folders = tree();
        let mut collapsed = Collapsed::default();
        let open = folder_lines("me@example.com", &folders, &collapsed);
        assert_eq!(open.len(), 7, "everything is open to start with");
        assert_eq!(shown(&open)[0], ("INBOX", true, false, 3, 11));
        assert_eq!(shown(&open)[1], ("INBOX/Jobs", true, false, 2, 82));
        assert_eq!(shown(&open)[4], ("INBOX-old", false, false, 4, 4));

        assert!(collapsed.toggle_folder("me@example.com", "INBOX/Jobs"));
        let lines = folder_lines("me@example.com", &folders, &collapsed);
        assert_eq!(
            shown(&lines),
            vec![
                ("INBOX", true, false, 3, 11),
                ("INBOX/Jobs", true, true, 3, 87),
                ("INBOX/Receipts", false, false, 0, 37),
                ("INBOX-old", false, false, 4, 4),
                ("Sent", false, false, 0, 293),
                ("Spam", false, false, 22, 23),
            ]
        );

        // Closing the Inbox hides every level below it; a folder closed inside stays closed for later.
        assert!(collapsed.toggle_folder("me@example.com", "INBOX"));
        let lines = folder_lines("me@example.com", &folders, &collapsed);
        assert_eq!(shown(&lines)[0], ("INBOX", true, true, 6, 135));
        assert_eq!(shown(&lines)[1], ("INBOX-old", false, false, 4, 4), "a look-alike name is not a subfolder");
        assert_eq!(lines.len(), 4);

        // Another account with the same folder names is not touched.
        assert_eq!(folder_lines("other@example.com", &folders, &collapsed).len(), 7);

        assert!(!collapsed.toggle_folder("me@example.com", "INBOX"), "open again");
        assert_eq!(folder_lines("me@example.com", &folders, &collapsed).len(), 6);
    }

    #[test]
    fn a_folder_without_subfolders_cannot_be_closed() {
        let folders = tree();
        let mut collapsed = Collapsed::default();
        collapsed.toggle_folder("me@example.com", "Sent");
        let lines = folder_lines("me@example.com", &folders, &collapsed);
        assert_eq!(lines.len(), 7);
        assert!(lines.iter().all(|l| !l.closed));
    }

    #[test]
    fn a_closed_account_shows_the_mail_that_matters() {
        assert_eq!(account_counts(&tree()), (10, 139), "without Sent and Spam");
        let mut collapsed = Collapsed::default();
        assert!(!collapsed.account_closed("me@example.com"));
        assert!(collapsed.toggle_account("me@example.com"));
        assert!(collapsed.account_closed("me@example.com") && !collapsed.account_closed("other@example.com"));
        assert!(!collapsed.toggle_account("me@example.com"));
    }

    #[test]
    fn what_is_closed_is_written_down_and_read_back() {
        let mut collapsed = Collapsed::default();
        collapsed.toggle_account("me@example.com");
        collapsed.toggle_folder("me@example.com", "INBOX/Jobs");
        let text = serde_json::to_string(&collapsed).unwrap();
        assert_eq!(serde_json::from_str::<Collapsed>(&text).unwrap(), collapsed);
        assert_eq!(serde_json::from_str::<Collapsed>("{}").unwrap(), Collapsed::default());
    }
}
