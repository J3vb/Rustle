//! Opening folders, new mail, sync status, keys, and the state of a one-mail window.

use super::*;

#[test]
fn empty_store_has_no_selection() {
    let s = MailState::new(Store::open_in_memory().unwrap());
    assert!(s.accounts.is_empty());
    assert_eq!(s.selected_folder, None);
}

#[test]
fn switching_folder_clears_message_selection() {
    let (store, _, _, sent) = store_with_mail();
    let mut s = MailState::new(store);
    s.select_message(0);
    s.select_folder(sent);
    assert!(s.messages.is_empty());
    assert_eq!(s.selected_message, None);
}

#[test]
fn selection_follows_message_after_new_mail_arrives() {
    let (store, acc, inbox, _) = store_with_mail();
    let mut s = MailState::new(store.clone());
    s.select_message(0);
    let before = s.selected().unwrap().id;
    store.upsert_messages(inbox, &[headers(3, 30)]).unwrap();
    s.apply_event(&Event::SyncFinished { account: acc, report: SyncReport { new_messages: 1, ..Default::default() } });
    assert_eq!(s.selected().unwrap().id, before);
    assert_eq!(s.selected_message, Some(1));
    assert_eq!(s.status, Status::Ok("Synced: 1 new".into()));
    assert!(s.last_sync.is_some());
}

#[test]
fn new_mail_shows_in_the_list_and_the_status_line_and_can_be_opened_by_id() {
    let (store, acc, inbox, sent) = store_with_mail();
    let mut s = MailState::new(store.clone());
    s.select_folder(sent);
    let added = store.upsert_messages(inbox, &[headers(3, 30)]).unwrap();
    let mail = rustle_domain::NewMail { message: added[0].1, folder: inbox, from: "Anna".into(), subject: "Hi".into() };
    s.apply_event(&Event::NewMail { account: acc, mail: vec![mail.clone()] });
    assert_eq!(s.status, Status::Ok("New mail from Anna".into()));
    s.apply_event(&Event::NewMail { account: acc, mail: vec![mail.clone(), mail.clone()] });
    assert_eq!(s.status, Status::Ok("2 new messages".into()));

    assert!(s.show_message(inbox, mail.message));
    assert_eq!(s.selected_folder, Some(inbox));
    assert_eq!(s.selected().map(|m| m.id), Some(mail.message));
    assert!(!s.show_message(inbox, MessageId(9999)), "a message that is gone is not found");
}

#[test]
fn sync_events_drive_status_and_sign_in_flag() {
    let (store, acc, _, _) = store_with_mail();
    let mut s = MailState::new(store);
    s.apply_event(&Event::SyncStarted { account: acc });
    assert!(s.is_syncing(acc));
    assert_eq!(s.status, Status::Syncing(1));
    s.apply_event(&Event::SyncFailed { account: acc, error: "bad password".into(), needs_sign_in: true });
    assert!(!s.is_syncing(acc));
    assert!(s.accounts[0].needs_sign_in);
    assert!(matches!(&s.status, Status::Error(m) if m.contains("bad password")));
    s.apply_event(&Event::SyncFinished { account: acc, report: SyncReport::default() });
    assert!(!s.accounts[0].needs_sign_in);
}

/// Architecture review: an error that came while another account was still
/// syncing was replaced by "Syncing 1 account(s)" in the same call, unseen.
#[test]
fn a_problem_stays_visible_while_another_account_syncs_and_is_kept_in_the_list() {
    let (store, acc, _, _) = store_with_mail();
    let other = store.insert_account(&preset(Provider::Custom, "two@example.com", "Two")).unwrap();
    let mut s = MailState::new(store);
    s.apply_event(&Event::SyncStarted { account: acc });
    s.apply_event(&Event::SyncStarted { account: other });
    s.apply_event(&Event::SyncFailed { account: other, error: "server said no".into(), needs_sign_in: false });
    assert!(matches!(&s.status, Status::Error(m) if m.contains("server said no")), "{:?}", s.status);
    assert_eq!(s.syncing_accounts(), 1, "the bar still says one account syncs");
    assert_eq!(s.notices.len(), 1);
    s.apply_event(&Event::SyncStarted { account: other });
    assert!(matches!(&s.status, Status::Error(_)), "a sync starting does not hide it");
    s.apply_event(&Event::SyncFinished { account: acc, report: SyncReport::default() });
    assert_eq!(s.notices.iter().next().unwrap().text, "two@example.com: server said no");
    assert_eq!(s.notices.len(), 1, "noted once");
}

#[test]
fn keyboard_selection_moves_and_clamps() {
    let (store, ..) = store_with_mail();
    let mut s = MailState::new(store);
    assert_eq!(s.move_selection(1), Some(0));
    assert_eq!(s.move_selection(1), Some(1));
    assert_eq!(s.move_selection(1), Some(1));
    assert_eq!(s.move_selection(-5), Some(0));
    assert_eq!(s.select_last(), Some(1));
    assert_eq!(s.select_first(), Some(0));
}

#[test]
fn up_with_nothing_selected_picks_last() {
    let (store, ..) = store_with_mail();
    let mut s = MailState::new(store);
    assert_eq!(s.move_selection(-1), Some(1));
}

/// Jeroen, Dec 2026: "We should also be able to pop out mails separately by double clicking on them."
#[test]
fn the_state_of_a_one_mail_window_holds_only_that_mail_until_it_is_gone() {
    let (store, acc, inbox, _sent) = store_with_mail();
    let wanted = store.list_messages(inbox, 10, 0).unwrap().last().unwrap().clone();
    let mut s = MailState::single(store.clone(), wanted.id);
    assert_eq!(s.messages.len(), 1);
    assert_eq!(s.selected().map(|m| m.id), Some(wanted.id));
    assert_eq!(s.selected_folder, Some(inbox));
    assert!(!s.single_is_gone());
    assert!(!MailState::new(store.clone()).single_is_gone(), "the main window is never 'gone'");

    // A sync, new mail and a click on another folder elsewhere change nothing here.
    store.upsert_messages(inbox, &[headers(50, 5_000)]).unwrap();
    s.apply_event(&Event::SyncFinished { account: acc, report: SyncReport { new_messages: 1, ..Default::default() } });
    assert_eq!(s.messages.iter().map(|m| m.id).collect::<Vec<_>>(), vec![wanted.id]);
    assert_eq!(s.selected().map(|m| m.id), Some(wanted.id));

    // A flag set here is on screen before the engine has saved it. Looking whether the
    // mail is still there must not put the old flag back.
    s.toggle_flag();
    s.look_for_single_again();
    assert!(s.selected().unwrap().flags.flagged);

    // The main window has the same mail on its list. Deleted in the one-mail window:
    // the main window drops the row and goes to the next mail, as after its own delete.
    let mut main = MailState::new(store.clone());
    main.select_folder(inbox);
    let at = main.messages.iter().position(|m| m.id == wanted.id).unwrap();
    main.select_message(at);
    let rows = main.messages.len();
    assert!(!main.removed_elsewhere(&[MessageId(9_999)]), "not on the list: nothing to do");
    assert_eq!(main.messages.len(), rows);
    assert!(main.removed_elsewhere(&[wanted.id]));
    assert_eq!(main.messages.len(), rows - 1);
    assert!(main.selected().is_some_and(|m| m.id != wanted.id));

    // Deleted (here, in the main window or on the phone): nothing is left to show.
    store.delete_uids(inbox, &[wanted.uid]).unwrap();
    s.look_for_single_again();
    assert!(s.messages.is_empty() && s.selected().is_none());
    assert!(s.single_is_gone());
}

#[test]
fn folder_navigation_walks_sidebar_order() {
    let (store, _, inbox, sent) = store_with_mail();
    let mut s = MailState::new(store);
    assert_eq!(s.selected_folder, Some(inbox));
    s.move_folder(1);
    assert_eq!(s.selected_folder, Some(sent));
    s.move_folder(1);
    assert_eq!(s.selected_folder, Some(sent));
    s.move_folder(-1);
    assert_eq!(s.selected_folder, Some(inbox));
}

#[test]
fn navigation_on_empty_store_does_nothing() {
    let mut s = MailState::new(Store::open_in_memory().unwrap());
    assert_eq!(s.move_selection(1), None);
    assert_eq!(s.select_last(), None);
    s.move_folder(1);
    assert_eq!(s.selected_folder, None);
}

#[test]
fn out_of_range_selection_is_ignored() {
    let (store, ..) = store_with_mail();
    let mut s = MailState::new(store);
    s.select_message(99);
    assert_eq!(s.selected_message, None);
}

/// Round 8 (ATONCE-2): an account removed while it synced ended in "Synced with 4 folder
/// errors" on the status line. A result can already be on its way when the account goes.
#[test]
fn a_sync_result_for_a_removed_account_says_nothing() {
    let (store, acc, _, _) = store_with_mail();
    let mut s = MailState::new(store.clone());
    s.apply_event(&Event::SyncStarted { account: acc });
    store.delete_account(acc).unwrap();
    s.apply_event(&Event::AccountRemoved { account: acc });
    let removed = Status::Ok("Account removed".into());
    assert_eq!(s.status, removed, "no longer syncing");
    let report = SyncReport { folder_errors: vec![("Junk".into(), "not found".into())], ..Default::default() };
    let error = || "not found".to_string();
    for event in [
        Event::SyncFinished { account: acc, report },
        Event::SyncFailed { account: acc, error: error(), needs_sign_in: false },
        Event::CalendarFailed { account: acc, error: error(), needs_sign_in: false },
        Event::ContactsFailed { account: acc, error: error(), needs_sign_in: false },
    ] {
        s.apply_event(&event);
        assert_eq!(s.status, removed, "{event:?}");
    }
    assert_eq!(s.notices.len(), 0);
}
