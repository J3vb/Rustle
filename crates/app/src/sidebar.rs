//! The folder list without the drawing: which accounts and folders are closed,
//! which folder lines are on screen, and the numbers behind them.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rustle_domain::{Folder, FolderRole};
use serde::{Deserialize, Serialize};

mod hidden;
pub use hidden::Hidden;

/// What is closed in the folder list. Saved in the store (`folder_prefs.rs`), so it survives a restart.
/// Accounts are known by their mail address and folders by address plus path: folder ids
/// change when the mail is downloaded again, these do not.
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
pub fn is_under(child: &Folder, parent: &Folder) -> bool {
    match parent.delimiter.as_deref().filter(|d| !d.is_empty()) {
        Some(d) => {
            child.path.len() > parent.path.len() + d.len()
                && child.path.starts_with(parent.path.as_str())
                && child.path[parent.path.len()..].starts_with(d)
        }
        None => false,
    }
}

/// The folder that `f` sits in, as a path: the nearest folder above it that exists.
/// Empty for a folder at the top of the account.
fn home_of<'a>(f: &'a Folder, paths: &HashSet<&str>) -> &'a str {
    let Some(d) = f.delimiter.as_deref().filter(|d| !d.is_empty()) else { return "" };
    let mut rest = f.path.as_str();
    while let Some(cut) = rest.rfind(d) {
        rest = &rest[..cut];
        if paths.contains(rest) {
            return rest;
        }
    }
    ""
}

/// Your own order of the folder list. Saved in the store (`folder_prefs.rs`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Order {
    /// Per place in the tree (mail address plus the path of the folder they sit in,
    /// empty for the top of the account): the folders there, in the chosen order.
    pub folders: BTreeMap<String, Vec<String>>,
    /// The accounts (by mail address) in the chosen order. Empty: the order they were added in.
    pub accounts: Vec<String>,
}

impl Order {
    /// Put the account `moved` on the place of `target`. `on_screen` is the list of
    /// accounts as it stands now. Says whether anything changed.
    pub fn move_account(&mut self, on_screen: &[String], moved: &str, target: &str) -> bool {
        let (Some(from), Some(to)) =
            (on_screen.iter().position(|a| a == moved), on_screen.iter().position(|a| a == target))
        else {
            return false;
        };
        if from == to {
            return false;
        }
        let mut accounts = on_screen.to_vec();
        let account = accounts.remove(from);
        accounts.insert(to, account);
        self.accounts = accounts;
        true
    }

    /// Move an account one place up (-1) or down (+1).
    pub fn step_account(&mut self, on_screen: &[String], moved: &str, by: isize) -> bool {
        let target = on_screen
            .iter()
            .position(|a| a == moved)
            .and_then(|at| usize::try_from(at as isize + by).ok())
            .and_then(|at| on_screen.get(at));
        match target {
            Some(target) => self.move_account(on_screen, moved, &target.clone()),
            None => false,
        }
    }

    /// Forget the chosen order of the accounts.
    pub fn reset_accounts(&mut self) -> bool {
        let had = !self.accounts.is_empty();
        self.accounts.clear();
        had
    }

    /// Where an account stands in the chosen order. Accounts the order does not know
    /// (added later) come after the others.
    pub fn account_place(&self, email: &str) -> usize {
        self.accounts.iter().position(|a| a == email).unwrap_or(usize::MAX)
    }

    /// Put the folder `moved` on the place of `target`. Both must sit in the same folder
    /// (or both at the top of the account); `folders` is the account's list as it is on
    /// screen. Says whether anything changed.
    pub fn move_folder(&mut self, email: &str, folders: &[Folder], moved: &str, target: &str) -> bool {
        let paths: HashSet<&str> = folders.iter().map(|f| f.path.as_str()).collect();
        let home = |path: &str| folders.iter().find(|f| f.path == path).map(|f| home_of(f, &paths));
        let (Some(from_home), Some(to_home)) = (home(moved), home(target)) else { return false };
        if from_home != to_home || moved == target {
            return false;
        }
        let mut together: Vec<String> =
            folders.iter().filter(|f| home_of(f, &paths) == from_home).map(|f| f.path.clone()).collect();
        let (Some(from), Some(to)) =
            (together.iter().position(|p| p == moved), together.iter().position(|p| p == target))
        else {
            return false;
        };
        let folder = together.remove(from);
        together.insert(to, folder);
        self.folders.insert(folder_key(email, from_home), together);
        true
    }

    /// Move a folder one place up (-1) or down (+1) among the folders next to it.
    #[cfg(test)]
    pub fn step_folder(&mut self, email: &str, folders: &[Folder], moved: &str, by: isize) -> bool {
        match neighbour(folders, moved, by) {
            Some(target) => self.move_folder(email, folders, moved, &target),
            None => false,
        }
    }

    /// Forget the chosen folder order of every account.
    pub fn reset_folders(&mut self) -> bool {
        let had = !self.folders.is_empty();
        self.folders.clear();
        had
    }
}

/// The folder one place above (-1) or below (+1) `path` among the folders that sit in the same folder.
pub fn neighbour(folders: &[Folder], path: &str, by: isize) -> Option<String> {
    let paths: HashSet<&str> = folders.iter().map(|f| f.path.as_str()).collect();
    let home = folders.iter().find(|f| f.path == path).map(|f| home_of(f, &paths))?;
    let together: Vec<&str> = folders.iter().filter(|f| home_of(f, &paths) == home).map(|f| f.path.as_str()).collect();
    let at = together.iter().position(|p| *p == path)? as isize + by;
    usize::try_from(at).ok().and_then(|at| together.get(at)).map(|p| p.to_string())
}

/// Put an account's folders in your own order. `folders` comes in the standard tree order;
/// the result is still a tree (every folder right after the one it sits in). Folders that
/// are not in the saved order (new ones) come after the ones that are.
pub fn arrange(email: &str, folders: Vec<Folder>, order: &Order) -> Vec<Folder> {
    let prefix = folder_key(email, "");
    if !order.folders.keys().any(|k| k.starts_with(&prefix)) {
        return folders;
    }
    let mut walk: Vec<usize> = Vec::with_capacity(folders.len());
    {
        let paths: HashSet<&str> = folders.iter().map(|f| f.path.as_str()).collect();
        let mut inside: HashMap<&str, Vec<usize>> = HashMap::new();
        for (ix, f) in folders.iter().enumerate() {
            inside.entry(home_of(f, &paths)).or_default().push(ix);
        }
        for (home, list) in inside.iter_mut() {
            if let Some(wanted) = order.folders.get(&folder_key(email, home)) {
                // Stable: folders the saved order does not know keep their standard order, at the end.
                list.sort_by_key(|ix| wanted.iter().position(|p| *p == folders[*ix].path).unwrap_or(usize::MAX));
            }
        }
        let mut todo: Vec<usize> = inside.get("").map(|top| top.iter().rev().copied().collect()).unwrap_or_default();
        let mut seen = vec![false; folders.len()];
        while let Some(ix) = todo.pop() {
            // Each folder once. One with an empty name would sit inside itself, without end.
            if std::mem::replace(&mut seen[ix], true) {
                continue;
            }
            walk.push(ix);
            if let Some(list) = inside.get(folders[ix].path.as_str()) {
                todo.extend(list.iter().rev());
            }
        }
    }
    let mut slots: Vec<Option<Folder>> = folders.into_iter().map(Some).collect();
    let mut arranged: Vec<Folder> = walk.into_iter().filter_map(|ix| slots[ix].take()).collect();
    // Nothing may get lost, whatever the saved order says.
    arranged.extend(slots.into_iter().flatten());
    arranged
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
    /// Left out of the folder list (by you, or by default), on screen only while the
    /// account shows its hidden folders. Its subfolders count as hidden too.
    pub hidden: bool,
    /// The folder it sits in (a path, empty at the top) and its place among the folders there.
    /// Folders can only change places with the ones next to them.
    pub home: &'a str,
    pub place: usize,
}

/// The folder lines of one account that are on screen, in order. `folders` is in tree
/// order (every folder right after its parent), as the store gives it. Hidden folders
/// (and what sits in them) are left out, unless `reveal` asks to see them.
pub fn folder_lines<'a>(
    email: &str,
    folders: &'a [Folder],
    collapsed: &Collapsed,
    hidden: &Hidden,
    reveal: bool,
) -> Vec<FolderLine<'a>> {
    let mut lines: Vec<FolderLine<'a>> = Vec::new();
    let paths: HashSet<&str> = folders.iter().map(|f| f.path.as_str()).collect();
    let mut places: HashMap<&str, usize> = HashMap::new();
    // The closed folder whose subfolders are being skipped right now.
    let mut hiding: Option<usize> = None;
    // The hidden folder whose subfolders are hidden with it.
    let mut left_out: Option<&Folder> = None;
    for (ix, folder) in folders.iter().enumerate() {
        let home = home_of(folder, &paths);
        let place = {
            let next = places.entry(home).or_insert(0);
            *next += 1;
            *next - 1
        };
        if left_out.is_some_and(|parent| !is_under(folder, parent)) {
            left_out = None;
        }
        let is_hidden = left_out.is_some() || hidden.is_hidden(email, folder);
        if is_hidden && left_out.is_none() {
            left_out = Some(folder);
        }
        if is_hidden && !reveal {
            continue;
        }
        if let Some(line) = hiding {
            if is_under(folder, lines[line].folder) {
                lines[line].unread += folder.unread;
                lines[line].total += folder.total;
                continue;
            }
            hiding = None;
        }
        // Subfolders that are all hidden (or sit in hidden ones) give nothing to open.
        let has_children = {
            let mut gone: Option<&Folder> = None;
            folders[ix + 1..].iter().take_while(|next| is_under(next, folder)).any(|next| {
                if reveal {
                    return true;
                }
                if gone.is_some_and(|g| is_under(next, g)) {
                    return false;
                }
                gone = hidden.is_hidden(email, next).then_some(next);
                gone.is_none()
            })
        };
        let closed = has_children && collapsed.folder_closed(email, &folder.path);
        if closed {
            hiding = Some(lines.len());
        }
        lines.push(FolderLine {
            folder,
            has_children,
            closed,
            hidden: is_hidden,
            unread: folder.unread,
            total: folder.total,
            home,
            place,
        });
    }
    lines
}

/// The numbers behind a closed account: unread and all mail of its folders. Spam, Trash,
/// Drafts and Sent are left out, and so is Gmail's "All Mail", which holds every mail a
/// second time, and every hidden folder.
pub fn account_counts(email: &str, folders: &[Folder], hidden: &Hidden) -> (u32, u32) {
    folder_lines(email, folders, &Collapsed::default(), hidden, false)
        .iter()
        .map(|l| l.folder)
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
        let open = folder_lines("me@example.com", &folders, &collapsed, &Hidden::default(), false);
        assert_eq!(open.len(), 7, "everything is open to start with");
        assert_eq!(shown(&open)[0], ("INBOX", true, false, 3, 11));
        assert_eq!(shown(&open)[1], ("INBOX/Jobs", true, false, 2, 82));
        assert_eq!(shown(&open)[4], ("INBOX-old", false, false, 4, 4));

        assert!(collapsed.toggle_folder("me@example.com", "INBOX/Jobs"));
        let lines = folder_lines("me@example.com", &folders, &collapsed, &Hidden::default(), false);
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
        let lines = folder_lines("me@example.com", &folders, &collapsed, &Hidden::default(), false);
        assert_eq!(shown(&lines)[0], ("INBOX", true, true, 6, 135));
        assert_eq!(shown(&lines)[1], ("INBOX-old", false, false, 4, 4), "a look-alike name is not a subfolder");
        assert_eq!(lines.len(), 4);

        // Another account with the same folder names is not touched.
        assert_eq!(folder_lines("other@example.com", &folders, &collapsed, &Hidden::default(), false).len(), 7);

        assert!(!collapsed.toggle_folder("me@example.com", "INBOX"), "open again");
        assert_eq!(folder_lines("me@example.com", &folders, &collapsed, &Hidden::default(), false).len(), 6);
    }

    fn paths(folders: &[Folder]) -> Vec<&str> {
        folders.iter().map(|f| f.path.as_str()).collect()
    }

    /// Jeroen, Dec 2026: "we also need to be able to move around the order of which folders they are."
    #[test]
    fn folders_take_the_place_you_give_them_and_stay_a_tree() {
        let mut order = Order::default();
        let standard = tree();
        assert_eq!(paths(&arrange("me@example.com", tree(), &order)), paths(&standard), "nothing chosen yet");

        // Spam onto the Inbox: Spam is first now, the Inbox and everything in it follows.
        assert!(order.move_folder("me@example.com", &standard, "Spam", "INBOX"));
        let now = arrange("me@example.com", tree(), &order);
        assert_eq!(
            paths(&now),
            vec!["Spam", "INBOX", "INBOX/Jobs", "INBOX/Jobs/Old", "INBOX/Receipts", "INBOX-old", "Sent"]
        );
        // The Inbox down onto Sent: it lands behind Sent, with its subfolders.
        assert!(order.move_folder("me@example.com", &now, "INBOX", "Sent"));
        let now = arrange("me@example.com", tree(), &order);
        assert_eq!(
            paths(&now),
            vec!["Spam", "INBOX-old", "Sent", "INBOX", "INBOX/Jobs", "INBOX/Jobs/Old", "INBOX/Receipts"]
        );
        // Inside the Inbox: Receipts above Jobs.
        assert!(order.move_folder("me@example.com", &now, "INBOX/Receipts", "INBOX/Jobs"));
        let now = arrange("me@example.com", tree(), &order);
        assert_eq!(&paths(&now)[3..], ["INBOX", "INBOX/Receipts", "INBOX/Jobs", "INBOX/Jobs/Old"]);

        // Not onto a folder that sits somewhere else, not onto itself, not a folder that is not there.
        assert!(!order.move_folder("me@example.com", &now, "INBOX/Jobs", "Sent"));
        assert!(!order.move_folder("me@example.com", &now, "Sent", "Sent"));
        assert!(!order.move_folder("me@example.com", &now, "Sent", "Nowhere"));
        // Another account with the same folders keeps the standard order.
        assert_eq!(paths(&arrange("other@example.com", tree(), &order)), paths(&standard));

        // A folder made later is not in the saved order: it comes after the others and is not lost.
        let mut more = tree();
        more.push(folder(8, "Archive", Some(FolderRole::Archive), 0, 1));
        more.push(folder(9, "INBOX/Aaa", None, 0, 0));
        let now = arrange("me@example.com", more, &order);
        assert_eq!(
            paths(&now),
            vec![
                "Spam",
                "INBOX-old",
                "Sent",
                "INBOX",
                "INBOX/Receipts",
                "INBOX/Jobs",
                "INBOX/Jobs/Old",
                "INBOX/Aaa",
                "Archive"
            ]
        );

        assert!(order.reset_folders());
        assert!(!order.reset_folders(), "nothing left to forget");
        assert_eq!(paths(&arrange("me@example.com", tree(), &order)), paths(&standard));
    }

    /// Review 22 Dec 2026 (A6): a folder with an empty name counted as the folder it sits
    /// in itself, and putting the list in your own order then never ended.
    #[test]
    fn a_folder_with_an_empty_name_does_not_make_the_order_run_forever() {
        let mut order = Order::default();
        assert!(order.move_folder("me@example.com", &tree(), "Spam", "INBOX"));
        let mut odd = tree();
        odd.push(folder(8, "", None, 0, 0));
        odd.push(folder(9, "/", None, 0, 0));
        let arranged = arrange("me@example.com", odd, &order);
        let mut now = paths(&arranged);
        assert_eq!(now.len(), 9, "every folder once: {now:?}");
        now.sort_unstable();
        now.dedup();
        assert_eq!(now.len(), 9);
    }

    /// Jeroen, Dec 2026: "if I want the Outlook email at the top, then I want to be able to do that."
    #[test]
    fn accounts_take_the_place_you_give_them() {
        let on_screen = |order: &Order| {
            let mut all =
                vec!["home@example.com".to_string(), "gmail@example.com".into(), "outlook@example.com".into()];
            // Stable: accounts the order does not know keep the order they were added in.
            all.sort_by_key(|a| order.account_place(a));
            all
        };
        let mut order = Order::default();
        assert_eq!(on_screen(&order)[0], "home@example.com", "nothing chosen: as they were added");

        assert!(order.move_account(&on_screen(&order), "outlook@example.com", "home@example.com"));
        assert_eq!(on_screen(&order), ["outlook@example.com", "home@example.com", "gmail@example.com"]);
        assert!(order.step_account(&on_screen(&order), "outlook@example.com", 1));
        assert_eq!(on_screen(&order), ["home@example.com", "outlook@example.com", "gmail@example.com"]);
        assert!(!order.step_account(&on_screen(&order), "home@example.com", -1), "already on top");
        assert!(!order.step_account(&on_screen(&order), "gmail@example.com", 1), "already last");
        assert!(!order.move_account(&on_screen(&order), "gmail@example.com", "gmail@example.com"));
        assert!(!order.move_account(&on_screen(&order), "gmail@example.com", "gone@example.com"));

        // An account added later is not in the saved order: it comes last.
        assert_eq!(order.account_place("new@example.com"), usize::MAX);
        let text = serde_json::to_string(&order).unwrap();
        assert_eq!(serde_json::from_str::<Order>(&text).unwrap(), order);

        assert!(order.reset_accounts());
        assert!(!order.reset_accounts());
        assert_eq!(on_screen(&order)[0], "home@example.com");
    }

    #[test]
    fn a_folder_moves_one_place_up_or_down_and_stops_at_the_ends() {
        let mut order = Order::default();
        let standard = tree();
        assert_eq!(neighbour(&standard, "Sent", -1).as_deref(), Some("INBOX-old"));
        assert_eq!(neighbour(&standard, "Sent", 1).as_deref(), Some("Spam"));
        assert_eq!(neighbour(&standard, "INBOX", -1), None);
        assert_eq!(neighbour(&standard, "Spam", 1), None);
        assert_eq!(neighbour(&standard, "INBOX/Jobs", -1), None, "the Inbox itself is not next to it");
        assert_eq!(neighbour(&standard, "INBOX/Jobs", 1).as_deref(), Some("INBOX/Receipts"));

        assert!(order.step_folder("me@example.com", &standard, "Sent", -1));
        let now = arrange("me@example.com", tree(), &order);
        assert_eq!(&paths(&now)[4..], ["Sent", "INBOX-old", "Spam"]);
        assert!(!order.step_folder("me@example.com", &now, "Spam", 1), "already the last one");
        let lines = folder_lines("me@example.com", &now, &Collapsed::default(), &Hidden::default(), false);
        let places: Vec<(&str, &str, usize)> =
            lines.iter().map(|l| (l.folder.path.as_str(), l.home, l.place)).collect();
        assert_eq!(places[0], ("INBOX", "", 0));
        assert_eq!(places[1], ("INBOX/Jobs", "INBOX", 0));
        assert_eq!(places[2], ("INBOX/Jobs/Old", "INBOX/Jobs", 0));
        assert_eq!(places[3], ("INBOX/Receipts", "INBOX", 1));
        assert_eq!(places[4], ("Sent", "", 1));
    }

    /// A folder whose parent is not a folder itself (some servers do this) still has a place.
    #[test]
    fn a_folder_without_its_parent_counts_as_one_level_up() {
        let folders = vec![
            folder(1, "INBOX", Some(FolderRole::Inbox), 0, 0),
            folder(2, "Lists/Rust", None, 0, 0),
            folder(3, "Sent", Some(FolderRole::Sent), 0, 0),
        ];
        let mut order = Order::default();
        assert!(order.move_folder("me@example.com", &folders, "Lists/Rust", "INBOX"));
        let now = arrange("me@example.com", folders, &order);
        assert_eq!(paths(&now), vec!["Lists/Rust", "INBOX", "Sent"]);
    }

    /// Jeroen: folders he does not want to see can be hidden, with what sits in them.
    #[test]
    fn a_hidden_folder_leaves_the_list_with_its_subfolders_and_its_mail() {
        let folders = tree();
        let mut hidden = Hidden::default();
        assert!(hidden.set("me@example.com", &folders[1], true));
        let none = Collapsed::default();
        let lines = folder_lines("me@example.com", &folders, &none, &hidden, false);
        assert_eq!(
            shown(&lines),
            vec![
                ("INBOX", true, false, 3, 11),
                ("INBOX/Receipts", false, false, 0, 37),
                ("INBOX-old", false, false, 4, 4),
                ("Sent", false, false, 0, 293),
                ("Spam", false, false, 22, 23),
            ]
        );
        assert_eq!(account_counts("me@example.com", &folders, &hidden), (7, 52), "Jobs and Jobs/Old left out");

        let mut collapsed = Collapsed::default();
        collapsed.toggle_folder("me@example.com", "INBOX");
        let lines = folder_lines("me@example.com", &folders, &collapsed, &hidden, false);
        assert_eq!(shown(&lines)[0], ("INBOX", true, true, 3, 48), "a closed folder does not count hidden mail");

        let lines = folder_lines("me@example.com", &folders, &none, &hidden, true);
        assert_eq!(lines.len(), 7, "shown again on request");
        let marked: Vec<&str> = lines.iter().filter(|l| l.hidden).map(|l| l.folder.path.as_str()).collect();
        assert_eq!(marked, vec!["INBOX/Jobs", "INBOX/Jobs/Old"]);

        assert!(hidden.set("me@example.com", &folders[2], true) && hidden.set("me@example.com", &folders[1], false));
        let lines = folder_lines("me@example.com", &folders, &none, &hidden, false);
        let jobs = lines.iter().find(|l| l.folder.path == "INBOX/Jobs").unwrap();
        assert!(!jobs.has_children, "its only subfolder is hidden: no arrow");

        // Review finding: a subfolder inside a hidden one is no reason for an arrow either.
        let mut hidden = Hidden::default();
        assert!(hidden.set("me@example.com", &folders[1], true) && hidden.set("me@example.com", &folders[3], true));
        let lines = folder_lines("me@example.com", &folders, &none, &hidden, false);
        assert!(!lines[0].has_children, "INBOX keeps only hidden folders");
    }

    #[test]
    fn a_folder_without_subfolders_cannot_be_closed() {
        let folders = tree();
        let mut collapsed = Collapsed::default();
        collapsed.toggle_folder("me@example.com", "Sent");
        let lines = folder_lines("me@example.com", &folders, &collapsed, &Hidden::default(), false);
        assert_eq!(lines.len(), 7);
        assert!(lines.iter().all(|l| !l.closed));
    }

    #[test]
    fn a_closed_account_shows_the_mail_that_matters() {
        assert_eq!(account_counts("me@example.com", &tree(), &Hidden::default()), (10, 139), "without Sent and Spam");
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

        let mut order = Order::default();
        order.move_folder("me@example.com", &tree(), "Spam", "INBOX");
        let text = serde_json::to_string(&order).unwrap();
        assert_eq!(serde_json::from_str::<Order>(&text).unwrap(), order);
        assert_eq!(serde_json::from_str::<Order>("{}").unwrap(), Order::default());
    }
}
