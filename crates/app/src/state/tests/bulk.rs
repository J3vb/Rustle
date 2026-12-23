//! A very big selection: mark, flag, tag, delete, undo and move go over the list once,
//! and do the same as for a few mails.

use super::*;

const COUNT: u32 = MESSAGE_PAGE * 2;

/// An Inbox of `COUNT` mails, the odd ones read, with a Trash and an Archive. All loaded.
fn big() -> (MailState, Store, FolderId, FolderId) {
    let (store, account, inbox, _) = store_with_mail();
    store.upsert_folder(account, "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
    let archive = store.upsert_folder(account, "Archive", Some("/"), Some(FolderRole::Archive)).unwrap();
    store.delete_uids(inbox, &[1, 2]).unwrap();
    let mail: Vec<_> = (1..=COUNT)
        .map(|uid| MessageHeaders {
            flags: Flags { seen: uid % 2 == 1, ..Default::default() },
            ..headers(uid, i64::from(uid))
        })
        .collect();
    store.upsert_messages(inbox, &mail).unwrap();
    let mut s = MailState::new(store.clone());
    assert!(s.show_more());
    assert_eq!(s.messages.len(), COUNT as usize);
    (s, store, inbox, archive)
}

fn counts(s: &MailState, folder: FolderId) -> (u32, u32) {
    let f = s.folder(folder).unwrap();
    (f.unread, f.total)
}

#[test]
fn a_big_selection_is_marked_flagged_and_tagged() {
    let (mut s, _, inbox, _) = big();
    s.select_all();
    assert_eq!(s.toggle_read().len(), 1);
    assert!(s.messages.iter().all(|m| m.flags.seen));
    assert_eq!(counts(&s, inbox), (0, COUNT));
    s.toggle_read();
    assert!(s.messages.iter().all(|m| !m.flags.seen));
    assert_eq!(counts(&s, inbox), (COUNT, COUNT));
    s.toggle_flag();
    assert!(s.messages.iter().all(|m| m.flags.flagged));
    s.toggle_tag(0);
    assert!(s.messages.iter().all(|m| m.flags.has_tag(0)));
}

#[test]
fn a_big_selection_is_deleted_and_brought_back() {
    let (mut s, _, inbox, _) = big();
    s.select_message(1);
    s.select_range_to(COUNT as usize - 2);
    let ids = s.selection();
    assert_eq!(ids.len(), COUNT as usize - 2);
    assert_eq!(s.delete_selected(), vec![Command::Delete(ids.clone())]);
    assert_eq!(s.messages.len(), 2);
    assert_eq!(s.selected_message, Some(1), "the row that took the place of the first removed one");
    s.hold_back(&ids);
    assert_eq!(counts(&s, inbox), (1, 2));

    // A move that ends elsewhere leaves mail that still waits for Undo alone.
    s.a_delete_ended(&[], &ids);
    assert_eq!(s.hidden_for_a_delete(), ids.len());

    s.bring_back(&ids);
    assert_eq!(s.status, Status::Ok(format!("{} messages are back", ids.len())));
    assert_eq!(counts(&s, inbox), (COUNT / 2, COUNT));
    assert_eq!(s.selected().map(|m| m.id), Some(ids[0]));

    // Refused by the engine: they show again.
    s.hold_back(&ids);
    s.show_again(&ids);
    assert_eq!(s.hidden_for_a_delete(), 0);
    assert_eq!(counts(&s, inbox), (COUNT / 2, COUNT));
    s.hold_back(&ids);
    s.a_delete_ended(&ids, &[]);
    assert_eq!(s.hidden_for_a_delete(), 0);
}

#[test]
fn a_big_selection_is_moved() {
    let (mut s, _, _, archive) = big();
    s.select_all();
    let ids = s.selection();
    assert_eq!(s.move_selected(archive), vec![Command::Move { messages: ids, to: archive }]);
    assert!(s.messages.is_empty());
    assert_eq!(s.selected_message, None);
}
