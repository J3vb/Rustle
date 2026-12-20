//! Several mails at once: ctrl/shift clicks, select all, bulk delete, mark, move, empty trash.

use super::*;

fn five() -> (MailState, Store, FolderId, FolderId) {
    let (store, acc, inbox, sent) = store_with_mail();
    store.upsert_folder(acc, "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
    store.upsert_messages(inbox, &[headers(3, 30), headers(4, 40), headers(5, 50)]).unwrap();
    (MailState::new(store.clone()), store, inbox, sent)
}

/// Review finding: only one message could be selected at a time.
#[test]
fn ctrl_click_adds_and_removes_rows() {
    let (mut s, ..) = five();
    s.select_message(1);
    s.toggle_marked(3);
    s.toggle_marked(0);
    assert_eq!(s.selection(), ids(&s, &[0, 1, 3]), "in list order");
    assert_eq!(s.selection_len(), 3);
    assert!(s.is_selected(0) && s.is_selected(1) && s.is_selected(3) && !s.is_selected(2));

    s.toggle_marked(0);
    assert_eq!(s.selection(), ids(&s, &[1, 3]));
    assert!(s.selected_message.is_some_and(|i| i == 1 || i == 3), "the cursor stays on a selected row");
    s.toggle_marked(3);
    assert_eq!(s.selection(), ids(&s, &[1]), "one left: back to a normal selection");
    assert_eq!(s.selected_message, Some(1));
    s.toggle_marked(1);
    assert!(s.selection().is_empty());
}

#[test]
fn shift_click_and_shift_arrows_select_a_range() {
    let (mut s, ..) = five();
    s.select_message(1);
    s.select_range_to(3);
    assert_eq!(s.selection(), ids(&s, &[1, 2, 3]));
    s.select_range_to(0);
    assert_eq!(s.selection(), ids(&s, &[0, 1]), "the range always starts at the first clicked row");
    assert_eq!(s.extend_selection(1), Some(1));
    assert_eq!(s.selection(), ids(&s, &[1]));
    assert_eq!(s.extend_selection(1), Some(2));
    assert_eq!(s.extend_selection(1), Some(3));
    assert_eq!(s.selection(), ids(&s, &[1, 2, 3]));
    assert_eq!(s.extend_selection(10), Some(4), "stops at the last row");
    assert_eq!(s.selection_len(), 4);
}

#[test]
fn select_all_and_what_ends_a_multi_selection() {
    let (mut s, _, inbox, sent) = five();
    s.select_all();
    assert_eq!(s.selection_len(), 5);
    s.select_message(2);
    assert_eq!(s.selection(), ids(&s, &[2]), "a plain click selects only that row");
    s.select_all();
    s.move_selection(1);
    assert_eq!(s.selection_len(), 1, "an arrow key too");
    s.select_all();
    assert!(s.clear_marks());
    assert_eq!(s.selection_len(), 1);
    s.select_all();
    s.select_folder(sent);
    s.select_folder(inbox);
    assert_eq!(s.selection_len(), 0, "another folder starts clean");
}

#[test]
fn several_selected_messages_show_no_single_message() {
    let (mut s, ..) = five();
    s.select_message(0);
    assert_eq!(s.open_selected().len(), 1);
    s.toggle_marked(1);
    assert!(s.open_selected().is_empty());
    assert_eq!(s.body, BodyView::Nothing);
    assert_eq!(s.read_later, None, "nothing gets marked read by selecting it");
}

#[test]
fn delete_removes_every_selected_message_with_one_command() {
    let (mut s, ..) = five();
    s.select_message(1);
    s.select_range_to(3);
    let chosen = s.selection();
    let after = s.messages[4].id;
    assert_eq!(s.delete_selected(), vec![Command::Delete(chosen)]);
    assert_eq!(s.messages.len(), 2);
    assert_eq!(s.selected().unwrap().id, after, "the row that moved into the gap is selected");
    assert_eq!(s.selection_len(), 1);
}

#[test]
fn deleting_several_for_good_asks_first_and_says_how_many() {
    let (mut s, store, ..) = five();
    let trash = s.accounts[0].folders.iter().find(|f| f.role == Some(FolderRole::Trash)).unwrap().id;
    store.upsert_messages(trash, &[headers(1, 1), headers(2, 2), headers(3, 3)]).unwrap();
    s.select_folder(trash);
    s.select_all();
    assert!(s.delete_selected().is_empty());
    assert!(matches!(&s.status, Status::Ok(m) if m.contains("3 messages for good")), "{:?}", s.status);
    assert_eq!(s.messages.len(), 3);
    // Changing the selection in between asks again.
    s.select_message(0);
    s.toggle_marked(1);
    assert!(s.delete_selected().is_empty());
    assert_eq!(s.delete_selected().len(), 1);
    assert_eq!(s.messages.len(), 1);
}

#[test]
fn deleting_search_results_of_two_accounts_sends_one_command_each() {
    let (mut s, store, ..) = five();
    let other = store.insert_account(&preset(Provider::Custom, "two@example.com", "Two")).unwrap();
    let inbox2 = store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    store.upsert_folder(other, "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
    store.upsert_messages(inbox2, &[headers(7, 70)]).unwrap();
    s.reload();
    s.set_search("s");
    assert_eq!(s.messages.len(), 6);
    s.select_all();
    let cmds = s.delete_selected();
    assert_eq!(cmds.len(), 2);
    let sizes: Vec<usize> = cmds.iter().map(|c| if let Command::Delete(v) = c { v.len() } else { 0 }).collect();
    assert_eq!(sizes.iter().sum::<usize>(), 6);
    assert!(sizes.contains(&1) && sizes.contains(&5));
}

#[test]
fn mark_read_and_flag_work_on_the_whole_selection() {
    let (mut s, ..) = five();
    s.select_message(0);
    s.toggle_read();
    assert_eq!(s.total_unread(), 4);
    s.select_range_to(2);
    let chosen = s.selection();
    // One of the three is read already: the rest follows.
    assert_eq!(
        s.toggle_read(),
        vec![Command::SetFlagsMany {
            messages: chosen.clone(),
            change: FlagChange { seen: Some(true), ..Default::default() }
        }]
    );
    assert_eq!(s.total_unread(), 2);
    assert!(s.selection_all(|m| m.flags.seen));
    // All read now: the same key marks them unread.
    let cmds = s.toggle_read();
    assert!(matches!(&cmds[0], Command::SetFlagsMany { change, .. } if change.seen == Some(false)));
    assert_eq!(s.total_unread(), 5);

    assert_eq!(
        s.toggle_flag(),
        vec![Command::SetFlagsMany {
            messages: chosen,
            change: FlagChange { flagged: Some(true), ..Default::default() }
        }]
    );
    assert!(s.messages[..3].iter().all(|m| m.flags.flagged) && !s.messages[3].flags.flagged);
    assert_eq!(s.selection_len(), 3, "the selection stays for the next action");
}

#[test]
fn move_takes_the_whole_selection_and_a_drag_takes_it_too() {
    let (mut s, _, _, sent) = five();
    s.select_message(0);
    s.toggle_marked(2);
    let chosen = s.selection();
    assert_eq!(s.drag_ids(2), chosen, "dragging a selected row drags the selection");
    assert_eq!(s.drag_ids(4), ids(&s, &[4]), "dragging another row drags only that row");
    assert_eq!(s.move_selected(sent), vec![Command::Move { messages: chosen, to: sent }]);
    assert_eq!(s.messages.len(), 3);
    assert_eq!(s.selection_len(), 1);
}

#[test]
fn the_selection_survives_a_sync_and_forgets_messages_that_left() {
    let (mut s, store, inbox, _) = five();
    s.select_message(0);
    s.select_range_to(2);
    let chosen = s.selection();
    store.upsert_messages(inbox, &[headers(9, 90)]).unwrap();
    s.reload();
    assert_eq!(s.selection(), chosen, "new mail on top does not change what is selected");
    store.delete_uids(inbox, &[5, 4]).unwrap();
    s.reload();
    assert_eq!(s.selection(), vec![chosen[2]]);
    assert_eq!(s.selection_len(), 1);
}

#[test]
fn the_open_message_stays_open_when_a_row_above_it_leaves() {
    let (mut s, _, _, sent) = five();
    s.select_message(2);
    let open = s.messages[2].id;
    let above = s.messages[0].id;
    s.move_messages(&[above], sent);
    assert_eq!(s.selected().unwrap().id, open);
}

#[test]
fn a_finished_bulk_change_reloads_and_reports() {
    let (mut s, store, inbox, _) = five();
    s.select_all();
    s.toggle_read();
    assert_eq!(s.total_unread(), 0);
    // The server refused: the store still says unread.
    s.apply_event(&Event::FlagsChanged { changed: 0, error: Some("offline".into()) });
    assert_eq!(s.total_unread(), 5);
    assert!(matches!(&s.status, Status::Error(m) if m.contains("offline")));
    store.update_flags(inbox, &[(1, Flags { seen: true, ..Default::default() })], i64::MAX).unwrap();
    s.apply_event(&Event::FlagsChanged { changed: 1, error: None });
    assert_eq!(s.total_unread(), 4);
    assert_eq!(s.status, Status::Ok("Changed 1 message".into()));
}

#[test]
fn mark_all_read_covers_the_whole_folder_and_not_search_results() {
    let (mut s, _, inbox, _) = five();
    assert!(s.can_mark_all_read());
    s.set_search("s1");
    assert!(!s.can_mark_all_read());
    assert!(s.mark_all_read().is_empty(), "search results are not a folder");
    s.set_search("");
    assert_eq!(s.mark_all_read(), vec![Command::MarkFolderRead(inbox)]);
    assert_eq!(s.total_unread(), 0);
    assert!(s.messages.iter().all(|m| m.flags.seen));
    assert!(!s.can_mark_all_read());
    assert!(s.mark_all_read().is_empty());
}

#[test]
fn emptying_trash_asks_first_and_is_only_for_trash_and_junk() {
    let (mut s, store, ..) = five();
    assert!(!s.can_empty_folder(), "not for the Inbox");
    assert!(s.empty_folder().is_empty());
    let trash = s.accounts[0].folders.iter().find(|f| f.role == Some(FolderRole::Trash)).unwrap().id;
    s.select_folder(trash);
    assert!(!s.can_empty_folder(), "nothing in it");
    store.upsert_messages(trash, &[headers(1, 1), headers(2, 2)]).unwrap();
    s.reload();
    assert!(s.can_empty_folder());

    assert!(s.empty_folder().is_empty(), "the first click only asks");
    assert!(matches!(&s.status, Status::Error(m) if m.contains("everything in Trash for good")));
    assert_eq!(s.messages.len(), 2);
    assert_eq!(s.empty_folder(), vec![Command::EmptyFolder(store.folder(trash).unwrap())]);
    assert!(s.messages.is_empty());
    assert!(!s.can_empty_folder());

    store.delete_uids(trash, &[1, 2]).unwrap();
    s.apply_event(&Event::FolderEmptied { account: s.accounts[0].account.id, count: 2 });
    assert_eq!(s.status, Status::Ok("Deleted 2 messages for good".into()));
}

#[test]
fn replacing_trash_between_clicks_requires_a_new_confirmation() {
    let (mut s, store, ..) = five();
    let trash = s.accounts[0].folders.iter().find(|f| f.role == Some(FolderRole::Trash)).unwrap().id;
    store.set_uid_validity(trash, 1).unwrap();
    store.upsert_messages(trash, &[headers(1, 1)]).unwrap();
    s.reload();
    s.select_folder(trash);
    assert!(s.empty_folder().is_empty());
    let current = s.accounts[0].folders.iter_mut().find(|f| f.id == trash).unwrap();
    current.uid_validity = Some(2);
    let replacement = current.clone();
    assert!(s.empty_folder().is_empty(), "the old warning cannot authorize a different Trash");
    assert_eq!(s.empty_folder(), vec![Command::EmptyFolder(replacement)]);
}

#[test]
fn leaving_the_folder_cancels_the_empty_question() {
    let (mut s, store, inbox, _) = five();
    let trash = s.accounts[0].folders.iter().find(|f| f.role == Some(FolderRole::Trash)).unwrap().id;
    store.upsert_messages(trash, &[headers(1, 1)]).unwrap();
    s.reload();
    s.select_folder(trash);
    s.empty_folder();
    s.select_folder(inbox);
    s.select_folder(trash);
    assert!(s.empty_folder().is_empty(), "it asks again");
    assert_eq!(s.messages.len(), 1);
}

#[test]
fn changing_a_single_flag_refreshes_a_filtered_list_and_search() {
    let (mut s, store, ..) = five();
    let message = s.messages[0].id;
    let marked = Flags { flagged: true, ..Default::default() };
    store.set_message_flags(message, marked).unwrap();
    s.set_quick_filter(rustle_storage::QuickFilter { flagged: true, ..Default::default() });
    assert_eq!(s.messages.len(), 1);
    let flags = Flags::default();
    store.set_message_flags(message, flags).unwrap();
    s.apply_event(&Event::FlagsUpdated { message, flags });
    assert!(s.messages.is_empty());
    s.set_search("is:flagged");
    store.set_message_flags(message, marked).unwrap();
    s.apply_event(&Event::FlagsUpdated { message, flags: marked });
    assert_eq!(s.messages[0].id, message);
}
