//! Tests for hiding folders from the folder list (`state/hidden.rs`).

use super::*;

/// Review finding: hiding the open folder left the list on a folder that is not on screen.
#[test]
fn hiding_the_open_folder_opens_the_inbox() {
    let (store, _, inbox, sent) = store_with_mail();
    let mut s = MailState::new(store);
    s.select_folder(sent);
    assert!(s.hide_folder(sent, true));
    assert_eq!(s.selected_folder, Some(inbox));
    assert!(!s.on_screen(sent) && s.is_hidden(sent));

    // Shown for a while, opened, and left out again: back to the Inbox too.
    s.toggle_reveal(s.accounts[0].account.id);
    s.select_folder(sent);
    s.toggle_reveal(s.accounts[0].account.id);
    assert_eq!(s.selected_folder, Some(inbox));
}

/// Review finding: Move down swapped a folder with the hidden one under it, so nothing moved on screen.
#[test]
fn move_up_and_down_pass_over_hidden_folders() {
    let (store, acc, _, _) = store_with_mail();
    let parent = store.upsert_folder(acc, "[Gmail]", Some("/"), None).unwrap();
    let drafts = store.upsert_folder(acc, "[Gmail]/Drafts", Some("/"), Some(FolderRole::Drafts)).unwrap();
    store.upsert_folder(acc, "[Gmail]/Important", Some("/"), None).unwrap();
    let starred = store.upsert_folder(acc, "[Gmail]/Starred", Some("/"), None).unwrap();
    let mut s = MailState::new(store);
    s.reload();
    assert!(s.folder(parent).is_some());
    let under = |s: &MailState| -> Vec<String> {
        s.accounts[0].folders.iter().filter(|f| f.path.starts_with("[Gmail]/")).map(|f| f.path.clone()).collect()
    };
    assert_eq!(under(&s), ["[Gmail]/Drafts", "[Gmail]/Important", "[Gmail]/Starred"]);
    assert!(s.can_step_folder(drafts, 1));
    assert!(s.step_folder(drafts, 1));
    assert_eq!(under(&s), ["[Gmail]/Important", "[Gmail]/Starred", "[Gmail]/Drafts"], "past the hidden one");
    assert!(!s.can_step_folder(drafts, 1), "the last one on screen");
    assert!(s.step_folder(starred, 1));
    assert_eq!(under(&s), ["[Gmail]/Important", "[Gmail]/Drafts", "[Gmail]/Starred"]);
}

/// Review finding: a hidden Inbox opened at the next start, before what was hidden was known.
#[test]
fn rustle_does_not_start_on_a_hidden_folder() {
    let (store, _, inbox, sent) = store_with_mail();
    let mut s = MailState::new(store.clone());
    assert!(s.hide_folder(inbox, true));
    let again = MailState::arranged(store, Collapsed::default(), Order::default(), s.hidden.clone());
    assert_eq!(again.selected_folder, Some(sent));
}

/// Review findings: leaving hidden folders out while the account is closed, or hiding the
/// open folder during a search, must not leave a hidden folder behind the list.
#[test]
fn a_closed_account_or_a_search_still_lets_go_of_a_hidden_folder() {
    let (store, acc, inbox, sent) = store_with_mail();
    let mut s = MailState::new(store);
    assert!(s.hide_folder(sent, true));
    s.toggle_reveal(acc);
    s.select_folder(sent);
    s.toggle_account(acc);
    s.toggle_reveal(acc);
    assert_eq!(s.selected_folder, Some(inbox), "the account's Inbox, though the account is closed");

    s.toggle_account(acc);
    assert!(s.hide_folder(sent, false));
    s.select_folder(sent);
    s.set_search_place(SearchPlace::Folder);
    s.set_search("s1");
    assert!(s.messages.is_empty());
    assert!(s.hide_folder(sent, true));
    assert_eq!(s.messages.len(), 1);
    assert_eq!(s.messages[0].folder_id, inbox);
    assert!(s.search.is_some(), "the search stays");
    assert_eq!(s.selected_folder, Some(inbox), "the folder that shows when it ends");
}

/// Review finding: a folder inside a hidden one offered "Show in folder list" that did nothing.
#[test]
fn a_folder_inside_a_hidden_one_is_shown_with_its_parent() {
    let (store, acc, _, _) = store_with_mail();
    let gmail = store.upsert_folder(acc, "[Gmail]", Some("/"), None).unwrap();
    let all = store.upsert_folder(acc, "[Gmail]/All Mail", Some("/"), Some(FolderRole::All)).unwrap();
    let mut s = MailState::new(store);
    s.reload();
    assert!(s.is_hidden(all) && !s.in_hidden_folder(all));
    assert!(s.hide_folder(gmail, true));
    assert!(s.in_hidden_folder(all) && !s.in_hidden_folder(gmail));
}

/// Review findings: a hidden folder came back under its new name after a rename, also
/// when the folders were read again before the rename was reported.
#[test]
fn a_renamed_folder_stays_hidden() {
    use rustle_engine::FolderEdit;
    let (store, acc, _, _) = store_with_mail();
    let jobs = store.upsert_folder(acc, "Jobs", Some("/"), None).unwrap();
    let issues = store.upsert_folder(acc, "Sync Issues", Some("/"), None).unwrap();
    let mut s = MailState::new(store.clone());
    s.reload();
    let email = "me@telenet.be";
    s.collapsed.toggle_folder(email, "Jobs");
    s.collapsed.toggle_folder(email, "Jobs/Later");
    s.order.folders.insert(format!("{email}\n"), vec!["Jobs".into(), "Sent".into()]);
    s.order.folders.insert(format!("{email}\nJobs"), vec!["Jobs/Later".into()]);
    assert!(s.hide_folder(jobs, true) && s.is_hidden(issues));
    s.note_folder_edit(jobs);
    s.note_folder_edit(issues);
    store.rename_folder(acc, "Jobs", "Work", "/").unwrap();
    // A sync of another account reads the folders again before the rename is reported.
    s.reload();
    let renamed = |folder, name: &str| Event::FolderEdited {
        account: acc,
        edit: FolderEdit::Renamed { folder, name: name.into() },
    };
    s.apply_event(&renamed(jobs, "Work"));
    assert_eq!(s.folder(jobs).map(|f| f.path.as_str()), Some("Work"));
    assert!(s.is_hidden(jobs));
    assert!(s.collapsed.folder_closed(email, "Work"));
    assert!(s.collapsed.folder_closed(email, "Work/Later"));
    assert!(!s.collapsed.folder_closed(email, "Jobs"));
    assert_eq!(s.order.folders[&format!("{email}\n")], ["Work", "Sent"]);
    assert_eq!(s.order.folders[&format!("{email}\nWork")], ["Work/Later"]);
    assert!(s.hidden.folders.iter().all(|k| !k.ends_with("\nJobs")), "the old name is forgotten");
    assert!(s.is_hidden(issues), "the other edit is still under way");

    // Hidden by default: still hidden under a name that would not be.
    store.rename_folder(acc, "Sync Issues", "Old trouble", "/").unwrap();
    s.apply_event(&renamed(issues, "Old trouble"));
    assert_eq!(s.folder(issues).map(|f| f.path.as_str()), Some("Old trouble"));
    assert!(s.is_hidden(issues));
}

/// Review finding: a new folder with the name of a deleted hidden one was hidden at once.
#[test]
fn a_deleted_hidden_folder_is_forgotten() {
    use rustle_engine::FolderEdit;
    let (store, acc, _, _) = store_with_mail();
    let jobs = store.upsert_folder(acc, "Jobs", Some("/"), None).unwrap();
    let mut s = MailState::new(store.clone());
    s.reload();
    assert!(s.hide_folder(jobs, true));
    s.note_folder_edit(jobs);
    store.remove_folder(jobs).unwrap();
    let deleted = FolderEdit::Deleted { name: "Jobs".into(), messages: 0, to_trash: false };
    s.apply_event(&Event::FolderEdited { account: acc, edit: deleted });
    assert!(s.hidden.folders.is_empty());
    let again = store.upsert_folder(acc, "Jobs", Some("/"), None).unwrap();
    s.reload();
    assert!(!s.is_hidden(again));
}

/// Review findings: the folder that opens instead must be one that can be opened, and may
/// be of another account when this one has nothing left on screen.
#[test]
fn the_folder_that_opens_instead_can_be_opened() {
    let (store, acc, inbox, sent) = store_with_mail();
    let other = store.insert_account(&preset(Provider::Telenet, "you@telenet.be", "You")).unwrap();
    let other_inbox = store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    store.upsert_folder(acc, "[Gmail]", Some("/"), None).unwrap();
    store.set_folder_selectable(acc, "[Gmail]", false).unwrap();
    let mut s = MailState::new(store);
    s.reload();
    assert!(s.hide_folder(sent, true));
    s.select_folder(inbox);
    assert!(s.hide_folder(inbox, true));
    assert_eq!(s.selected_folder, Some(other_inbox), "[Gmail] cannot be opened, the other account's Inbox can");
    assert_eq!(s.default_folder(), Some(other_inbox));
}

/// Review findings: a folder renamed to a name hidden by default must not stay open,
/// and a failed edit leaves no note behind.
#[test]
fn a_new_name_that_is_hidden_by_default_lets_go_of_the_folder() {
    use rustle_engine::FolderEdit;
    let (store, acc, inbox, _) = store_with_mail();
    let problems = store.upsert_folder(acc, "Problems", Some("/"), None).unwrap();
    let mut s = MailState::new(store.clone());
    s.reload();
    s.select_folder(problems);
    s.note_folder_edit(problems);
    // Another folder's failed edit leaves the note; this folder's own failure takes it away.
    s.apply_event(&Event::FolderEditFailed { folder: Some(inbox), error: "no".into() });
    s.apply_event(&Event::FolderEditFailed { folder: None, error: "no".into() });
    assert_eq!(s.folder_edits.len(), 1);
    s.apply_event(&Event::FolderEditFailed { folder: Some(problems), error: "no".into() });
    assert!(s.folder_edits.is_empty());
    s.note_folder_edit(problems);

    store.rename_folder(acc, "Problems", "Sync Issues", "/").unwrap();
    s.apply_event(&Event::FolderEdited {
        account: acc,
        edit: FolderEdit::Renamed { folder: problems, name: "Sync Issues".into() },
    });
    assert!(s.is_hidden(problems));
    assert_eq!(s.selected_folder, Some(inbox));
}

/// Review findings: a rename to the same name settles its note; the very last folder
/// that can be opened cannot be hidden.
#[test]
fn notes_settle_on_their_own_answer_and_one_folder_stays() {
    use rustle_engine::FolderEdit;
    let (store, acc, inbox, sent) = store_with_mail();
    let jobs = store.upsert_folder(acc, "Jobs", Some("/"), None).unwrap();
    let mut s = MailState::new(store.clone());
    s.reload();
    s.note_folder_edit(jobs);
    s.apply_event(&Event::FolderEdited {
        account: acc,
        edit: FolderEdit::Renamed { folder: jobs, name: "Jobs".into() },
    });
    assert!(s.folder_edits.is_empty());

    // Renamed twice before the first answer: it stays hidden under the last name.
    assert!(s.hide_folder(jobs, true));
    s.note_folder_edit(jobs);
    s.note_folder_edit(jobs);
    store.rename_folder(acc, "Jobs", "Work", "/").unwrap();
    store.rename_folder(acc, "Work", "Clients", "/").unwrap();
    let renamed = |name: &str| Event::FolderEdited {
        account: acc,
        edit: FolderEdit::Renamed { folder: jobs, name: name.into() },
    };
    s.apply_event(&renamed("Work"));
    s.apply_event(&renamed("Clients"));
    assert!(s.is_hidden(jobs) && s.folder_edits.is_empty());
    assert_eq!(s.hidden.folders.iter().collect::<Vec<_>>(), ["me@telenet.be\nClients"]);

    assert!(s.hide_folder(sent, true));
    s.select_folder(inbox);
    assert!(!s.hide_folder(inbox, true), "nothing else to open");
    assert!(!s.is_hidden(inbox) && s.selected_folder == Some(inbox));
    assert!(matches!(&s.status, Status::Ok(t) if t.contains("at least one folder")));

    // Also not while hidden folders are shown for a while.
    s.toggle_reveal(acc);
    assert!(!s.hide_folder(inbox, true));
}
