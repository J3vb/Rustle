//! Deleting and moving mail, and what the list shows while that runs.

use super::*;

#[test]
fn delete_takes_the_message_out_and_selects_the_next() {
    let (store, _, inbox, _) = store_with_mail();
    store.upsert_messages(inbox, &[headers(3, 30)]).unwrap();
    store.upsert_folder(s_account(&store), "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
    let mut s = MailState::new(store);
    s.select_message(0);
    let first = s.messages[0].id;
    let next = s.messages[1].id;
    assert_eq!(s.delete_selected(), vec![Command::Delete(vec![first])]);
    assert_eq!(s.messages.len(), 2);
    assert_eq!(s.selected().unwrap().id, next);
    s.select_last();
    s.delete_selected();
    assert_eq!(s.selected_message, Some(0), "last row deleted: selection moves up");
    s.delete_selected();
    assert_eq!(s.selected_message, None);
    assert!(s.delete_selected().is_empty());
}

fn s_account(store: &Store) -> AccountId {
    store.list_accounts().unwrap()[0].id
}

/// Test report: deleting in Trash removed mail for good without asking.
#[test]
fn delete_in_trash_or_without_trash_asks_first() {
    let (store, acc, inbox, _) = store_with_mail();
    let trash = store.upsert_folder(acc, "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
    store.upsert_messages(trash, &[headers(5, 50)]).unwrap();
    let mut s = MailState::new(store);
    s.select_message(0);
    assert_eq!(s.delete_selected().len(), 1, "Inbox with a Trash: no question");
    s.select_folder(trash);
    s.select_message(0);
    let id = s.messages[0].id;
    assert!(s.delete_selected().is_empty(), "first press only asks");
    assert!(matches!(&s.status, Status::Ok(m) if m.contains("for good")));
    assert_eq!(s.messages.len(), 1);
    assert_eq!(s.delete_selected(), vec![Command::Expunge(vec![id])]);
    assert!(s.messages.is_empty());
    let _ = inbox;
}

#[test]
fn container_folders_cannot_be_opened_or_moved_into() {
    let (store, acc, inbox, sent) = store_with_mail();
    let gmail = store.upsert_folder(acc, "[Gmail]", Some("/"), None).unwrap();
    store.set_folder_selectable(acc, "[Gmail]", false).unwrap();
    let mut s = MailState::new(store);
    s.select_folder(gmail);
    assert_eq!(s.selected_folder, Some(inbox));
    s.select_message(0);
    let targets: Vec<_> = s.move_targets().iter().map(|f| f.id).collect();
    assert_eq!(targets, vec![sent]);
    s.move_folder(1);
    s.move_folder(1);
    assert_ne!(s.selected_folder, Some(gmail), "arrow keys skip it");
}

#[test]
fn deleting_the_open_message_clears_the_reading_pane() {
    let (store, acc, _, _) = store_with_mail();
    store.upsert_folder(acc, "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
    let mut s = MailState::new(store);
    s.select_message(0);
    s.open_selected();
    assert_ne!(s.body, BodyView::Nothing);
    s.delete_selected();
    assert_eq!(s.body, BodyView::Nothing);
}

#[test]
fn move_targets_are_the_other_folders_of_the_account() {
    let (store, _, inbox, sent) = store_with_mail();
    let other = store.insert_account(&preset(Provider::Telenet, "you@telenet.be", "You")).unwrap();
    store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let mut s = MailState::new(store);
    s.select_folder(inbox);
    let targets: Vec<_> = s.move_targets().iter().map(|f| f.id).collect();
    assert_eq!(targets, vec![sent]);
    let elsewhere = s.accounts[1].folders[0].id;
    s.select_message(0);
    assert!(s.move_selected(elsewhere).is_empty());
    assert!(matches!(s.status, Status::Error(_)));
    assert_eq!(s.messages.len(), 2);
}

#[test]
fn move_sends_command_but_not_into_the_same_folder() {
    let (store, _, inbox, sent) = store_with_mail();
    let mut s = MailState::new(store);
    s.select_message(1);
    assert!(s.move_selected(inbox).is_empty());
    let id = s.messages[1].id;
    assert_eq!(s.move_selected(sent), vec![Command::Move { messages: vec![id], to: sent }]);
    assert_eq!(s.messages.len(), 1);
    assert_eq!(s.selected_message, Some(0));
}

#[test]
fn dragging_an_unselected_row_keeps_the_selection() {
    let (store, _, inbox, sent) = store_with_mail();
    store.upsert_messages(inbox, &[headers(3, 30)]).unwrap();
    let mut s = MailState::new(store);
    s.select_message(2);
    let kept = s.messages[2].id;
    let dragged = s.messages[0].id;
    s.move_messages(&[dragged], sent);
    assert_eq!(s.selected().unwrap().id, kept);
}

#[test]
fn relocate_events_set_status_and_failure_restores_list() {
    let (store, acc, _, _) = store_with_mail();
    let mut s = MailState::new(store);
    s.select_message(0);
    s.delete_selected();
    s.apply_event(&Event::Relocated { account: acc, count: 1 });
    assert_eq!(s.status, Status::Ok("Moved 1 message".into()));
    // The engine never removed it locally in this test, so a failure brings it back.
    s.apply_event(&Event::RelocateFailed { error: "offline".into(), messages: Vec::new() });
    assert!(matches!(&s.status, Status::Error(e) if e.contains("offline")));
    assert_eq!(s.messages.len(), 2);
}

#[test]
fn an_unselectable_trash_needs_confirmation_and_a_notice_cannot_expunge() {
    let (store, acc, _, _) = store_with_mail();
    store.upsert_folder(acc, "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
    store.set_folder_selectable(acc, "Trash", false).unwrap();
    let mut s = MailState::new(store);
    s.select_message(0);
    let id = s.messages[0].id;
    assert!(s.delete_one(id).is_empty());
    assert!(s.delete_selected().is_empty());
    assert!(s.delete_question().is_some());
    assert_eq!(s.delete_selected(), vec![Command::Expunge(vec![id])]);
}

#[test]
fn an_undo_timer_does_not_hide_a_replacement_with_the_same_uid() {
    let (store, _, inbox, _) = store_with_mail();
    store.set_uid_validity(inbox, 1).unwrap();
    let mut s = MailState::new(store.clone());
    let old = s.messages[0].clone();
    s.hold_back(&[old.id]);
    store.set_uid_validity(inbox, 2).unwrap();
    store.upsert_messages(inbox, &[headers(old.uid, 30)]).unwrap();
    s.reload();
    assert_eq!(s.messages.len(), 1);
    assert_ne!(s.messages[0].id, old.id);
    assert_eq!(s.folder(inbox).unwrap().total, 1);
    assert!(s.still_held(&[old.id]).is_empty());
}
