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
