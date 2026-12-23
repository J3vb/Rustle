//! Paging the mail list and asking the server for older mail.

use super::*;

fn store_with_many(count: u32) -> (Store, FolderId, FolderId) {
    let (store, _, inbox, sent) = store_with_mail();
    let many: Vec<MessageHeaders> = (1..=count).map(|uid| headers(uid, uid as i64)).collect();
    store.upsert_messages(inbox, &many).unwrap();
    (store, inbox, sent)
}

/// Review finding: only the newest 500 messages of a folder could be seen.
#[test]
fn the_list_grows_a_page_at_a_time_until_everything_is_shown() {
    let (store, _, _) = store_with_many(MESSAGE_PAGE * 2 + 200);
    let mut s = MailState::new(store);
    assert_eq!(s.messages.len(), MESSAGE_PAGE as usize);
    assert_eq!(s.footer(), ListFooter::MoreHere);

    assert!(s.show_more());
    assert_eq!(s.messages.len(), MESSAGE_PAGE as usize * 2);
    assert_eq!(s.footer(), ListFooter::MoreHere);

    assert!(s.show_more());
    assert_eq!(s.messages.len(), MESSAGE_PAGE as usize * 2 + 200);
    assert_eq!(s.footer(), ListFooter::None);
    assert!(!s.show_more());
    assert_eq!(s.messages.last().unwrap().uid, 1, "the oldest message is reachable");
}

#[test]
fn walking_down_past_the_last_row_shows_the_next_page() {
    let (store, _, _) = store_with_many(MESSAGE_PAGE + 10);
    let mut s = MailState::new(store);
    s.select_last();
    assert_eq!(s.selected_message, Some(MESSAGE_PAGE as usize - 1));
    assert_eq!(s.move_selection(1), Some(MESSAGE_PAGE as usize));
    assert_eq!(s.messages.len(), MESSAGE_PAGE as usize + 10);
}

#[test]
fn arrows_stop_if_paging_reloads_an_empty_folder() {
    let count = MESSAGE_PAGE + 1;
    let (store, inbox, _) = store_with_many(count);
    let mut shift = MailState::new(store.clone());
    let mut plain = MailState::new(store.clone());
    shift.select_last();
    plain.select_last();
    assert_eq!(shift.footer(), ListFooter::MoreHere);

    store.delete_uids(inbox, &(1..=count).collect::<Vec<_>>()).unwrap();
    assert_eq!(shift.extend_selection(1), None);
    assert!(shift.messages.is_empty());
    assert!(shift.selection().is_empty());
    assert_eq!(plain.move_selection(1), None);
}

#[test]
fn a_grown_list_survives_a_sync_and_shrinks_again_in_another_folder() {
    let (store, inbox, sent) = store_with_many(MESSAGE_PAGE + 10);
    let mut s = MailState::new(store);
    s.show_more();
    s.apply_event(&Event::FoldersRefreshed { account: s.accounts[0].account.id });
    assert_eq!(s.messages.len(), MESSAGE_PAGE as usize + 10);
    s.select_folder(sent);
    s.select_folder(inbox);
    assert_eq!(s.messages.len(), MESSAGE_PAGE as usize);
}

#[test]
fn older_mail_on_the_server_is_offered_and_asked_for_once() {
    let (store, _, inbox, sent) = store_with_mail();
    store.set_older_on_server(inbox, 40).unwrap();
    let mut s = MailState::new(store.clone());
    assert_eq!(s.footer(), ListFooter::OlderOnServer(40));

    assert_eq!(s.load_older(), vec![Command::LoadOlder(inbox)]);
    assert_eq!(s.footer(), ListFooter::LoadingOlder);
    assert!(s.load_older().is_empty(), "no second request while one runs");
    s.select_folder(sent);
    assert_eq!(s.footer(), ListFooter::None, "the other folder is not loading");
    s.select_folder(inbox);
    assert_eq!(s.footer(), ListFooter::LoadingOlder);

    // The engine stored 2 older messages; 38 are left.
    store.upsert_messages(inbox, &[headers(8, 1), headers(9, 2)]).unwrap();
    store.set_older_on_server(inbox, 38).unwrap();
    s.apply_event(&Event::OlderLoaded { folder: inbox, loaded: 2, remaining: 38 });
    assert_eq!(s.messages.len(), 4);
    assert_eq!(s.footer(), ListFooter::OlderOnServer(38));
    assert_eq!(s.status, Status::Ok("Loaded 2 older messages".into()));
}

#[test]
fn older_mail_shows_up_even_when_the_list_was_full() {
    let (store, inbox, _) = store_with_many(MESSAGE_PAGE);
    store.set_older_on_server(inbox, 5).unwrap();
    let mut s = MailState::new(store.clone());
    assert_eq!(s.footer(), ListFooter::OlderOnServer(5));
    s.load_older();
    let older: Vec<MessageHeaders> = (1..=5).map(|i| headers(MESSAGE_PAGE + i, -(i as i64))).collect();
    store.upsert_messages(inbox, &older).unwrap();
    store.set_older_on_server(inbox, 0).unwrap();
    s.apply_event(&Event::OlderLoaded { folder: inbox, loaded: 5, remaining: 0 });
    assert_eq!(s.messages.len(), MESSAGE_PAGE as usize + 5);
    assert_eq!(s.footer(), ListFooter::None);
}

#[test]
fn a_failed_older_request_can_be_tried_again() {
    let (store, _, inbox, _) = store_with_mail();
    store.set_older_on_server(inbox, 3).unwrap();
    let mut s = MailState::new(store);
    s.load_older();
    s.apply_event(&Event::OlderFailed { folder: inbox, error: "offline".into() });
    assert_eq!(s.status, Status::Error("Could not load older mail: offline".into()));
    assert_eq!(s.footer(), ListFooter::OlderOnServer(3));
    assert_eq!(s.load_older(), vec![Command::LoadOlder(inbox)]);
}

#[test]
fn search_results_do_not_offer_older_mail_of_the_folder() {
    let (store, _, inbox, _) = store_with_mail();
    store.set_older_on_server(inbox, 3).unwrap();
    let mut s = MailState::new(store);
    s.set_search("s1");
    assert_eq!(s.messages.len(), 1);
    assert_eq!(s.footer(), ListFooter::None);
    assert!(s.load_older().is_empty());
    s.set_search("");
    assert_eq!(s.footer(), ListFooter::OlderOnServer(3));
}

// ---- Selecting several messages ----

#[test]
fn next_unread_loads_the_next_page_before_wrapping() {
    let (store, inbox, _) = store_with_many(MESSAGE_PAGE + 1);
    let read = Flags { seen: true, ..Default::default() };
    let flags: Vec<_> = (2..=MESSAGE_PAGE + 1).map(|uid| (uid, read)).collect();
    store.update_flags(inbox, &flags, i64::MAX).unwrap();
    let mut s = MailState::new(store);
    assert!(s.select_next_unread().is_some());
    assert_eq!(s.selected().unwrap().uid, 1);
}

/// SWEEP-1: N with nothing unread read the whole folder on the window thread.
#[test]
fn next_unread_with_nothing_unread_does_not_load_the_whole_folder() {
    let (store, inbox, _) = store_with_many(MESSAGE_PAGE * 3);
    let read = Flags { seen: true, ..Default::default() };
    let flags: Vec<_> = (1..=MESSAGE_PAGE * 3).map(|uid| (uid, read)).collect();
    store.update_flags(inbox, &flags, i64::MAX).unwrap();
    let mut s = MailState::new(store);
    assert_eq!(s.select_next_unread(), None);
    assert_eq!(s.limit, MESSAGE_PAGE);
}

#[test]
fn the_open_mail_at_the_extra_row_is_kept() {
    let (store, _, _) = store_with_many(MESSAGE_PAGE + 1);
    let mut s = MailState::new(store.clone());
    s.sort_by(rustle_storage::SortBy::Read);
    s.select_message(0);
    let message = s.selected().unwrap().id;
    let flags = Flags { seen: true, ..Default::default() };
    store.set_message_flags(message, flags).unwrap();
    s.apply_event(&Event::FlagsUpdated { message, flags });
    assert_eq!(s.selected().unwrap().id, message);
    assert_eq!(s.selected_message, Some(MESSAGE_PAGE as usize - 1));
}

#[test]
fn the_open_mail_past_a_filtered_page_must_still_match_the_filter() {
    let (store, _, _) = store_with_many(MESSAGE_PAGE + 3);
    let mut s = MailState::new(store.clone());
    s.set_quick_filter(rustle_storage::QuickFilter { text: "a@b.c".into(), ..Default::default() });
    s.sort_by(rustle_storage::SortBy::Read);
    s.select_message(0);
    let message = s.selected().unwrap().id;
    let flags = Flags { seen: true, ..Default::default() };
    store.set_message_flags(message, flags).unwrap();
    s.apply_event(&Event::FlagsUpdated { message, flags });
    assert_eq!(s.selected().unwrap().id, message);
    assert_eq!(s.selected_message, Some(MESSAGE_PAGE as usize - 1));

    s.set_quick_filter(rustle_storage::QuickFilter { unread: true, text: "a@b.c".into(), ..Default::default() });
    assert_eq!(s.messages.len(), MESSAGE_PAGE as usize);
    assert!(s.messages.iter().all(|m| m.id != message));
    assert!(s.selected().is_none());
}

#[test]
fn the_filtered_extra_row_is_unique_even_with_a_pending_delete() {
    let (store, _, _) = store_with_many(MESSAGE_PAGE + 1);
    let mut s = MailState::new(store.clone());
    s.set_quick_filter(rustle_storage::QuickFilter { text: "a@b.c".into(), ..Default::default() });
    s.sort_by(rustle_storage::SortBy::Read);
    s.select_message(0);
    let message = s.selected().unwrap().id;
    let held = s.messages[1].id;
    let first_unread = s.messages[2].id;
    s.hold_back(&[held]);
    let flags = Flags { seen: true, ..Default::default() };
    store.set_message_flags(message, flags).unwrap();
    s.apply_event(&Event::FlagsUpdated { message, flags });
    assert_eq!(s.selected().unwrap().id, message);
    assert_eq!(s.messages.iter().filter(|m| m.id == message).count(), 1);
    assert_eq!(s.messages.len(), MESSAGE_PAGE as usize);
    assert!(s.messages.iter().all(|m| m.id != held));
    assert_eq!(s.selected_message, Some(MESSAGE_PAGE as usize - 1));
    assert!(s.messages[..MESSAGE_PAGE as usize - 1].iter().all(|m| !m.flags.seen));
    assert_eq!(s.select_next_unread(), Some(0), "N wraps after the last visible row");
    assert_eq!(s.selected().unwrap().id, first_unread);
}

#[test]
fn a_mail_beyond_the_filtered_page_stays_last_during_a_pending_delete() {
    let (store, inbox, _) = store_with_many(MESSAGE_PAGE + 2);
    let mut s = MailState::new(store.clone());
    s.sort_by(rustle_storage::SortBy::Read);
    let held = s.messages[1].id;
    s.hold_back(&[held]);
    s.select_message(0);
    let message = s.selected().unwrap().id;
    store.set_message_flags(message, Flags { seen: true, ..Default::default() }).unwrap();

    // The background quick filter returns a full page and one extra unread mail.
    let filter = rustle_storage::QuickFilter { text: "a@b.c".into(), ..Default::default() };
    let found = store.list_messages_filtered(inbox, &filter, s.list_order(), MESSAGE_PAGE + 1, 0).unwrap();
    assert!(found.iter().all(|m| !m.flags.seen));
    let before_last = found[MESSAGE_PAGE as usize - 1].id;
    s.show_quick_filtered(filter, found);
    assert_eq!(s.messages.len(), MESSAGE_PAGE as usize);
    assert!(s.messages.iter().all(|m| m.id != held));
    assert_eq!(s.messages[MESSAGE_PAGE as usize - 2].id, before_last);
    assert_eq!(s.selected_message, Some(MESSAGE_PAGE as usize - 1));
    assert_eq!(s.selected().unwrap().id, message);
}

#[test]
fn a_notice_can_reach_beyond_ten_pages_in_its_own_folder() {
    let (store, inbox, _) = store_with_many(MESSAGE_PAGE * 12);
    let wanted = store.list_messages(inbox, 1, 0).unwrap()[0].id;
    let mut s = MailState::new(store);
    s.sort_by(rustle_storage::SortBy::Date);
    assert!(s.show_message(inbox, wanted));
    assert_eq!(s.selected().unwrap().id, wanted);
}

#[test]
fn an_arrival_keeps_the_open_last_message_on_a_date_sorted_page() {
    let (store, inbox, _) = store_with_many(MESSAGE_PAGE);
    let mut s = MailState::new(store.clone());
    s.select_last();
    let open = s.selected().unwrap().id;
    store.set_message_flags(open, Flags { seen: true, ..Default::default() }).unwrap();
    store.upsert_messages(inbox, &[headers(MESSAGE_PAGE + 1, i64::from(MESSAGE_PAGE) + 1)]).unwrap();
    s.reload();
    assert_eq!(s.selected().map(|m| m.id), Some(open));
    assert_eq!(s.messages[0].uid, MESSAGE_PAGE + 1);
    assert!(s.show_more());
    assert_eq!(s.messages.iter().filter(|m| m.id == open).count(), 1);
}

#[test]
fn the_last_inbox_mail_is_kept_below_an_expanded_sent_reply() {
    let (store, inbox, sent) = store_with_many(MESSAGE_PAGE - 1);
    let lead = talk(MESSAGE_PAGE, 1000, "Plan", "<plan@x>", &[]);
    store.upsert_messages(inbox, &[lead]).unwrap();
    let reply = talk(1, 1001, "Re: Plan", "<reply@x>", &["<plan@x>"]);
    store.upsert_messages(sent, &[reply]).unwrap();
    let mut s = MailState::new(store.clone());
    s.set_thread_open(0, true);
    assert_eq!(s.messages.len(), MESSAGE_PAGE as usize + 1);
    s.select_last();
    let open = s.selected().unwrap().id;
    store.set_message_flags(open, Flags { seen: true, ..Default::default() }).unwrap();
    store.upsert_messages(inbox, &[headers(MESSAGE_PAGE + 1, 1002)]).unwrap();
    s.reload();
    assert_eq!(s.selected().map(|m| m.id), Some(open));
    assert_eq!(s.messages[0].uid, MESSAGE_PAGE + 1);
    assert!(s.show_more());
    assert_eq!(s.messages.iter().filter(|m| m.id == open).count(), 1);
}
