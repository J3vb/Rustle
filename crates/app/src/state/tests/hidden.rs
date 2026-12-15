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
    s.set_search("s1");
    assert!(s.hide_folder(sent, true));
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

/// Review finding: a hidden folder came back under its new name after a rename.
#[test]
fn a_renamed_folder_stays_hidden() {
    use rustle_engine::FolderEdit;
    let (store, acc, _, _) = store_with_mail();
    let jobs = store.upsert_folder(acc, "Jobs", Some("/"), None).unwrap();
    let mut s = MailState::new(store.clone());
    s.reload();
    assert!(s.hide_folder(jobs, true));
    store.rename_folder(acc, "Jobs", "Work", "/").unwrap();
    s.apply_event(&Event::FolderEdited {
        account: acc,
        edit: FolderEdit::Renamed { folder: jobs, name: "Work".into() },
    });
    assert_eq!(s.folder(jobs).map(|f| f.path.as_str()), Some("Work"));
    assert!(s.is_hidden(jobs));
    assert!(s.hidden.folders.iter().all(|k| !k.ends_with("\nJobs")), "the old name is forgotten");
}
