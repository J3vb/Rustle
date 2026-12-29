//! Search results: all folders, refresh after sync, results found elsewhere.

use super::*;

#[test]
fn search_shows_matches_from_all_folders_and_clears_back() {
    let (store, _, inbox, sent) = store_with_mail();
    store.upsert_messages(sent, &[MessageHeaders { subject: "s1 reply".into(), ..headers(9, 5) }]).unwrap();
    let mut s = MailState::new(store);
    s.select_message(0);
    s.set_search("s1");
    assert_eq!(s.search.as_deref(), Some("s1"));
    let folders: Vec<_> = s.messages.iter().map(|m| m.folder_id).collect();
    assert_eq!(folders, vec![inbox, sent]);
    assert_eq!(s.selected_message, None, "entering search clears the selection");
    s.select_message(1);
    s.set_search("s1 ");
    assert_eq!(s.selected_message, Some(1), "same query keeps the selection");
    s.set_search("");
    assert_eq!(s.search, None);
    assert_eq!(s.messages.len(), 2);
    assert_eq!(s.selected_folder, Some(inbox));
}

#[test]
fn picking_a_folder_ends_the_search() {
    let (store, _, inbox, _) = store_with_mail();
    let mut s = MailState::new(store);
    s.set_search("nothing-matches-this");
    assert!(s.messages.is_empty());
    s.select_folder(inbox);
    assert_eq!(s.search, None);
    assert_eq!(s.messages.len(), 2);
}

#[test]
fn search_results_refresh_after_sync_and_can_be_moved() {
    let (store, acc, inbox, sent) = store_with_mail();
    let mut s = MailState::new(store.clone());
    s.set_search("s2");
    assert_eq!(s.messages.len(), 1);
    store.upsert_messages(inbox, &[MessageHeaders { subject: "s2 again".into(), ..headers(3, 30) }]).unwrap();
    s.apply_event(&Event::SyncFinished { account: acc, report: SyncReport::default() });
    assert_eq!(s.messages.len(), 2, "results follow new mail");
    s.select_message(0);
    assert_eq!(s.move_targets().iter().map(|f| f.id).collect::<Vec<_>>(), vec![sent]);
    let id = s.messages[0].id;
    assert_eq!(s.move_selected(sent), vec![Command::Move { messages: vec![id], to: sent }]);
}

#[test]
fn search_results_found_elsewhere_are_shown_like_a_search_done_here() {
    let (store, _, inbox, _) = store_with_mail();
    let mut s = MailState::new(store.clone());
    s.select_message(0);
    s.toggle_marked(1);
    let found = store.search("s1", MESSAGE_PAGE + 1).unwrap();
    s.show_search(" s1 ", found.clone());
    assert_eq!(s.search.as_deref(), Some("s1"));
    assert_eq!(s.messages.len(), 1);
    assert_eq!((s.selected_message, s.selection_len()), (None, 0), "a new list: nothing selected");
    assert_eq!(s.footer(), ListFooter::None, "search results never offer older mail of a folder");

    // The same results again (a refresh) keep the selection.
    s.select_message(0);
    s.show_search("s1", found);
    assert_eq!(s.selected_message, Some(0));

    // A sync while searching reads the same query again.
    store.upsert_messages(inbox, &[MessageHeaders { subject: "s1 again".into(), ..headers(7, 70) }]).unwrap();
    s.reload();
    assert_eq!(s.messages.len(), 2);

    // An empty query goes back to the folder.
    s.show_search("  ", Vec::new());
    assert_eq!((s.search.clone(), s.messages.len()), (None, 3));
}

#[test]
fn search_results_follow_mail_fetched_ahead() {
    let (store, _, inbox, _) = store_with_mail();
    let mut s = MailState::new(store.clone());
    s.set_search("zebra");
    assert!(s.messages.is_empty());
    let id = store.list_messages(inbox, 1, 0).unwrap()[0].id;
    store.save_body(id, b"Subject: s2\r\n\r\nA zebra\r\n").unwrap();
    store.index_body_texts(&[(id, "A zebra".into())]).unwrap();
    s.apply_event(&Event::FetchedAhead);
    assert_eq!(s.messages.len(), 1);
}
