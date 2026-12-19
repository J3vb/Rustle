//! Archive, spam, and folder changes shown in the sidebar.

use super::*;

fn with_folder(store: &Store, acc: AccountId, name: &str, role: FolderRole) -> FolderId {
    store.upsert_folder(acc, name, Some("/"), Some(role)).unwrap()
}

#[test]
fn archive_moves_to_the_archive_folder_or_all_mail() {
    let (store, acc, inbox, _) = store_with_mail();
    let mut s = MailState::new(store.clone());
    s.select_message(0);
    assert_eq!(s.archive_target(), None, "this account has no folder to archive into");
    assert!(s.archive_selected().is_empty());

    let all = with_folder(&store, acc, "All Mail", FolderRole::All);
    s.reload();
    assert_eq!(s.archive_target(), Some(all));
    let archive = with_folder(&store, acc, "Archive", FolderRole::Archive);
    s.reload();
    assert_eq!(s.archive_target(), Some(archive), "a real Archive folder wins");

    // The whole selection goes in one command and leaves the list.
    s.select_all();
    let ids = s.selection();
    assert_eq!(s.archive_selected(), vec![Command::Move { messages: ids, to: archive }]);
    assert!(s.messages.is_empty());

    // Mail that is already archived has nowhere to go.
    store.upsert_messages(archive, &[headers(5, 50)]).unwrap();
    store.upsert_messages(all, &[headers(6, 60)]).unwrap();
    for folder in [archive, all] {
        s.select_folder(folder);
        s.select_message(0);
        assert_eq!(s.archive_target(), None);
    }
    s.select_folder(inbox);
    assert_eq!(s.archive_target(), None, "nothing selected");
}

#[test]
fn spam_moves_to_junk_and_not_spam_moves_back_to_the_inbox() {
    let (store, acc, inbox, _) = store_with_mail();
    let mut s = MailState::new(store.clone());
    s.select_message(0);
    assert_eq!(s.spam_action(), None, "no Junk folder, no button");
    assert!(s.toggle_spam().is_empty());

    let junk = with_folder(&store, acc, "Junk", FolderRole::Junk);
    s.reload();
    s.select_message(0);
    let id = s.selected().unwrap().id;
    assert_eq!(s.spam_action(), Some(SpamAction::Spam(junk)));
    assert_eq!(s.toggle_spam(), vec![Command::Move { messages: vec![id], to: junk }]);
    assert_eq!(s.messages.len(), 1, "it left the list right away");

    store.upsert_messages(junk, &[headers(9, 90)]).unwrap();
    s.select_folder(junk);
    s.select_message(0);
    let id = s.selected().unwrap().id;
    assert_eq!(s.spam_action(), Some(SpamAction::NotSpam(inbox)));
    assert_eq!(s.toggle_spam(), vec![Command::Move { messages: vec![id], to: inbox }]);
}

#[test]
fn folder_changes_show_in_the_sidebar_and_the_status_line() {
    use rustle_engine::FolderEdit;
    let (store, acc, inbox, _) = store_with_mail();
    let mut s = MailState::new(store.clone());
    let status = |s: &MailState| match &s.status {
        Status::Ok(text) | Status::Error(text) => text.clone(),
        other => format!("{other:?}"),
    };
    let paths = |s: &MailState| s.accounts[0].folders.iter().map(|f| f.path.clone()).collect::<Vec<_>>();

    let work = store.upsert_folder(acc, "Work", Some("/"), None).unwrap();
    s.apply_event(&Event::FolderEdited {
        account: acc,
        edit: FolderEdit::Created { folder: work, name: "Work".into() },
    });
    assert_eq!(paths(&s), ["INBOX", "Sent", "Work"]);
    assert_eq!(status(&s), "Folder \"Work\" created");

    store.rename_folder(acc, "Work", "Clients", "/").unwrap();
    s.apply_event(&Event::FolderEdited {
        account: acc,
        edit: FolderEdit::Renamed { folder: work, name: "Clients".into() },
    });
    assert_eq!(paths(&s), ["INBOX", "Sent", "Clients"]);
    assert_eq!(status(&s), "Folder renamed to \"Clients\"");

    // Deleting the folder that is open goes back to the Inbox.
    store.upsert_messages(work, &[headers(1, 10)]).unwrap();
    s.select_folder(work);
    s.select_message(0);
    s.open_selected();
    store.remove_folder(work).unwrap();
    let deleted = |messages, to_trash| Event::FolderEdited {
        account: acc,
        edit: FolderEdit::Deleted { name: "Clients".into(), messages, to_trash },
    };
    s.apply_event(&deleted(3, true));
    assert_eq!((s.selected_folder, s.selected_message), (Some(inbox), None));
    assert_eq!(s.messages.len(), 2, "the Inbox list");
    assert_eq!(status(&s), "Folder \"Clients\" deleted. Its 3 messages are in Trash.");
    s.apply_event(&deleted(1, true));
    assert_eq!(status(&s), "Folder \"Clients\" deleted. Its message is in Trash.");
    s.apply_event(&deleted(0, true));
    assert_eq!(status(&s), "Folder \"Clients\" deleted");
    s.apply_event(&deleted(2, false));
    assert_eq!(status(&s), "Folder \"Clients\" and its 2 messages deleted for good");

    s.apply_event(&Event::FolderEditFailed { folder: None, error: "There is already a folder with that name.".into() });
    assert!(
        matches!(&s.status, Status::Error(e) if e == "Folder not changed: There is already a folder with that name.")
    );
}

#[test]
fn empty_needs_a_fresh_warning_after_refresh_or_status_change() {
    let (store, acc, _, _) = store_with_mail();
    let junk = with_folder(&store, acc, "Junk", FolderRole::Junk);
    store.upsert_messages(junk, &[headers(1, 10)]).unwrap();
    let mut s = MailState::new(store.clone());
    s.select_folder(junk);
    assert!(s.empty_folder().is_empty());
    store.upsert_messages(junk, &[headers(2, 20)]).unwrap();
    s.reload();
    assert!(s.empty_folder().is_empty());
    s.status = Status::Ok("Updated".into());
    assert!(s.empty_folder().is_empty());
    assert_eq!(s.messages.len(), 2);
    assert_eq!(s.empty_folder(), [Command::EmptyFolder(store.folder(junk).unwrap())]);
}

#[test]
fn mixed_search_results_offer_actions_in_both_orders_and_skip_mail_already_there() {
    for role in [FolderRole::Archive, FolderRole::Junk] {
        for date in [5, 50] {
            let (store, acc, inbox, _) = store_with_mail();
            let target = with_folder(&store, acc, "Target", role);
            store.upsert_messages(target, &[headers(1, date)]).unwrap();
            let mut s = MailState::new(store);
            s.set_search("s1");
            s.select_all();
            assert_eq!(s.selection_len(), 2);
            assert_eq!(s.messages[0].folder_id, if date > 10 { target } else { inbox });
            let id = s.messages.iter().find(|m| m.folder_id == inbox).unwrap().id;
            let targets = s.move_targets();
            assert!(targets.iter().any(|f| f.id == inbox));
            assert!(targets.iter().any(|f| f.id == target));
            let commands = if role == FolderRole::Archive {
                assert_eq!(s.archive_target(), Some(target));
                s.archive_selected()
            } else {
                assert_eq!(s.spam_action(), Some(SpamAction::Spam(target)));
                s.toggle_spam()
            };
            assert_eq!(commands, vec![Command::Move { messages: vec![id], to: target }]);
            assert_eq!(s.messages.len(), 1);
            assert_eq!(s.messages[0].folder_id, target);
        }
    }
}

#[test]
fn aliases_show_the_recipient_only_outside_incoming_folders() {
    let (store, acc, inbox, _) = store_with_mail();
    let archive = with_folder(&store, acc, "Archive", FolderRole::Archive);
    let junk = with_folder(&store, acc, "Junk", FolderRole::Junk);
    let custom = store.upsert_folder(acc, "Custom", Some("/"), None).unwrap();
    let mut s = MailState::new(store.clone());
    let mut mail = s.messages[0].clone();
    mail.folder_id = archive;
    assert!(!s.is_outgoing(&mail));
    store.set_aliases(acc, &[Address { name: None, email: "A@B.C".into() }]).unwrap();
    s.reload();
    for folder in [archive, custom] {
        mail.folder_id = folder;
        assert!(s.is_outgoing(&mail));
    }
    for folder in [inbox, junk] {
        mail.folder_id = folder;
        assert!(!s.is_outgoing(&mail));
    }
}
