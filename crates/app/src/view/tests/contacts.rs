//! The contacts screen: the list, search, writing to a contact.

use super::*;

fn contact_names(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |v, cx| {
        let state = &v.contacts.read(cx).state;
        (0..state.len()).map(|ix| state.row(ix).unwrap().label().to_string()).collect()
    })
}

/// Review: "Contacts screen: contacts are only used for suggestions."
#[gpui::test]
fn the_contacts_screen_lists_people_and_typing_searches(cx: &mut TestAppContext) {
    let (view, _store, _rec, cx) = open_contacts(cx);
    assert_eq!(view.read_with(cx, |v, _| v.screen), Screen::Contacts);
    assert_eq!(contact_names(&view, cx), ["Ann Janssens", "Bob Peeters"], "the address book first");
    assert!(cx.debug_bounds("contact-0").is_some() && cx.debug_bounds("contact-1").is_some());
    assert!(cx.debug_bounds("contact-2").is_none());
    assert_eq!(selected_contact(&view, cx).as_deref(), Some("Ann Janssens"));
    assert!(cx.debug_bounds("contact-address-1").is_some(), "both of Ann's addresses are shown");
    assert!(cx.debug_bounds("sidebar").is_none(), "the mail screen is gone");

    // The other lists.
    let mail = center(cx, "contacts-show-mail");
    cx.simulate_click(mail, Modifiers::none());
    assert_eq!(contact_names(&view, cx), ["Zoe Maes", "Shop News", "Carl"]);
    let all = center(cx, "contacts-show-all");
    cx.simulate_click(all, Modifiers::none());
    assert_eq!(contact_names(&view, cx).len(), 5);

    // Typing goes straight to the search box; the arrows move through what is left.
    cx.simulate_input("example.org");
    assert_eq!(contact_names(&view, cx), ["Bob Peeters", "Carl", "Zoe Maes"]);
    cx.simulate_keystrokes("down down down");
    assert_eq!(selected_contact(&view, cx).as_deref(), Some("Zoe Maes"), "stops at the last one");
    cx.simulate_keystrokes("up");
    assert_eq!(selected_contact(&view, cx).as_deref(), Some("Carl"));
    let row = center(cx, "contact-0");
    cx.simulate_click(row, Modifiers::none());
    assert_eq!(selected_contact(&view, cx).as_deref(), Some("Bob Peeters"));

    // A click on plain text does not take the keyboard away from the search box.
    let name = center(cx, "contact-name");
    cx.simulate_click(name, Modifiers::none());
    cx.simulate_input(" nobody");
    assert!(cx.debug_bounds("contacts-empty").is_some());
    assert!(cx.debug_bounds("contact-pane").is_none(), "nobody selected, nothing on the right");

    // Ctrl+1 and Ctrl+3 switch screens from the keyboard.
    cx.simulate_keystrokes("ctrl-1");
    assert_eq!(view.read_with(cx, |v, _| v.screen), Screen::Mail);
    cx.simulate_keystrokes("ctrl-3");
    assert_eq!(view.read_with(cx, |v, _| v.screen), Screen::Contacts);
}

#[gpui::test]
fn from_a_contact_you_can_write_mail_see_your_mail_and_copy_the_address(cx: &mut TestAppContext) {
    let (view, _store, _rec, cx) = open_contacts(cx);
    // Copy the second address of Ann.
    let copy = center(cx, "contact-copy-1");
    cx.simulate_click(copy, Modifiers::none());
    assert_eq!(clipboard(cx).as_deref(), Some("ann@home.example"));

    // Write mail: the mail screen with a new message to her, name and all.
    let write = center(cx, "contact-write-1");
    cx.simulate_click(write, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.screen), Screen::Mail);
    let compose = compose_of(&view, cx).expect("a new message is open");
    assert_eq!(compose.read_with(cx, |c, cx| c.to_text(cx)), "Ann Janssens <ann@home.example>");
    cx.simulate_keystrokes("escape");

    // Enter on the selected person writes to the first address.
    cx.simulate_keystrokes("ctrl-3");
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    let compose = compose_of(&view, cx).expect("a new message is open");
    assert_eq!(compose.read_with(cx, |c, cx| c.to_text(cx)), "Bob Peeters <bob@example.org>");
    cx.simulate_keystrokes("escape");

    // Show mail: the mail screen, searching for the address.
    cx.simulate_keystrokes("ctrl-3");
    let all = center(cx, "contacts-show-mail");
    cx.simulate_click(all, Modifiers::none());
    cx.simulate_input("carl");
    view.update(cx, |v, _| v.state.set_search_place(crate::state::SearchPlace::Folder));
    let show = center(cx, "contact-mail-0");
    cx.simulate_click(show, Modifiers::none());
    cx.executor().advance_clock(SEARCH_DELAY + Duration::from_millis(50));
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert_eq!(v.screen, Screen::Mail);
        assert_eq!(v.search.read(cx).text(), "with:carl@example.org");
        assert_eq!(v.state.search_place(), crate::state::SearchPlace::All);
        let subjects: Vec<&str> = v.state.messages.iter().map(|m| m.subject.as_str()).collect();
        assert_eq!(subjects, ["Subject 3"], "the one mail Carl sent");
    });
}

#[gpui::test]
fn the_contacts_screen_follows_the_address_book_and_new_mail(cx: &mut TestAppContext) {
    let (view, store, rec, cx) = open_contacts(cx);
    let account = store.list_accounts().unwrap()[0].id;
    cx.simulate_keystrokes("down");
    assert_eq!(selected_contact(&view, cx).as_deref(), Some("Bob Peeters"));

    // A contact sync brings somebody new: the list shows it, the selection stays on Bob.
    store.upsert_contact(account, "c0", "e", "Aaron Smet", &["aaron@example.org".into()]).unwrap();
    rec.events.try_send(Event::ContactsSynced { account, changed: true }).unwrap();
    cx.run_until_parked();
    assert_eq!(contact_names(&view, cx), ["Aaron Smet", "Ann Janssens", "Bob Peeters"]);
    assert_eq!(selected_contact(&view, cx).as_deref(), Some("Bob Peeters"));

    // Mail from somebody new arrives while on the mail screen: coming back, they are there.
    cx.simulate_keystrokes("ctrl-1");
    let inbox = store.list_folders(account).unwrap().into_iter().find(|f| f.path == "INBOX").unwrap().id;
    let mut headers = store_headers(1).remove(0);
    headers.uid = 50;
    headers.from = Some(Address { name: Some("Dirk".into()), email: "dirk@example.org".into() });
    store.upsert_messages(inbox, &[headers]).unwrap();
    cx.simulate_keystrokes("ctrl-3");
    let mail = center(cx, "contacts-show-mail");
    cx.simulate_click(mail, Modifiers::none());
    assert!(contact_names(&view, cx).contains(&"Dirk".to_string()));
}

/// Jeroen, Dec 2026: "I see that they are syncing, but I think most of them are duplicates."
#[gpui::test]
fn a_second_entry_for_the_same_person_does_not_show_up_twice(cx: &mut TestAppContext) {
    let (view, store, rec, cx) = open_contacts(cx);
    let account = store.list_accounts().unwrap()[0].id;
    assert!(cx.debug_bounds("contact-address-2").is_none(), "Ann starts with two addresses");

    // The same Ann again, written the other way round and with one more address.
    store
        .upsert_contact(account, "c9", "e", "Janssens, Ann", &["ANN@home.example".into(), "ann@work.example".into()])
        .unwrap();
    // And Bob once more with only his first name on the same address.
    store.upsert_contact(account, "c8", "e", "Bob", &["bob@example.org".into()]).unwrap();
    rec.events.try_send(Event::ContactsSynced { account, changed: true }).unwrap();
    cx.run_until_parked();

    assert_eq!(contact_names(&view, cx), ["Ann Janssens", "Bob Peeters"], "still one row each");
    assert_eq!(selected_contact(&view, cx).as_deref(), Some("Ann Janssens"));
    assert!(cx.debug_bounds("contact-address-2").is_some(), "her card has the new address too");
    assert!(cx.debug_bounds("contact-source").is_some());
    let (entries, emails) = view.read_with(cx, |v, cx| {
        let p = v.contacts.read(cx).state.selected().unwrap().clone();
        (p.entries, p.emails)
    });
    assert_eq!(entries, 2);
    assert_eq!(emails, ["ann.j@example.net", "ann@home.example", "ann@work.example"]);
}

/// Jeroen, Dec 2026: the search box was a box inside a box, cut to "Se" with a stray orange edge.
#[gpui::test]
fn the_search_box_is_one_box_that_can_be_emptied(cx: &mut TestAppContext) {
    let (view, _store, _rec, cx) = open_contacts(cx);
    let outer = cx.debug_bounds("contacts-search").unwrap();
    let text = cx.debug_bounds("contacts-search-text").unwrap();
    assert!(text.size.width > outer.size.width * 0.6, "the text gets the room of the box: {text:?} in {outer:?}");
    assert!(text.size.height <= outer.size.height, "and is not taller than it");
    assert!(cx.debug_bounds("contacts-found").is_none());

    cx.simulate_input("bob");
    assert_eq!(contact_names(&view, cx), ["Bob Peeters"]);
    assert!(cx.debug_bounds("contacts-found").is_some(), "how many were found shows while typing");
    cx.simulate_keystrokes("escape");
    assert_eq!(contact_names(&view, cx).len(), 2, "Esc empties the search box");
    assert_eq!(view.read_with(cx, |v, _| v.screen), Screen::Contacts, "and stays on this screen");

    cx.simulate_input("ann");
    let clear = center(cx, "contacts-search-clear");
    cx.simulate_click(clear, Modifiers::none());
    assert_eq!(contact_names(&view, cx).len(), 2, "the x empties it too");
    cx.simulate_input("bob");
    assert_eq!(contact_names(&view, cx), ["Bob Peeters"], "and the keys stay in it");

    // Ctrl+E on this screen goes to this search box, with the text selected.
    let card = center(cx, "contact-name");
    cx.simulate_click(card, Modifiers::none());
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("ann");
    assert_eq!(contact_names(&view, cx), ["Ann Janssens"], "typing replaced the text");
    view.read_with(cx, |v, cx| assert_eq!(v.search.read(cx).text(), "", "the mail search is untouched"));
}

#[gpui::test]
fn the_left_column_splits_the_address_books_when_there_is_more_than_one(cx: &mut TestAppContext) {
    let (view, store, rec, cx) = open_contacts(cx);
    assert!(cx.debug_bounds("contacts-show-book").is_some());
    assert!(cx.debug_bounds("contacts-show-account-0").is_none(), "one address book: no split");
    assert!(cx.debug_bounds("contacts-show-own").is_none());

    store.save_own_contact(None, "Dirk", &["dirk@example.org".into()], 1).unwrap();
    let account = store.list_accounts().unwrap()[0].id;
    rec.events.try_send(Event::ContactsSynced { account, changed: true }).unwrap();
    cx.run_until_parked();
    let own = center(cx, "contacts-show-own");
    cx.simulate_click(own, Modifiers::none());
    assert_eq!(contact_names(&view, cx), ["Dirk"]);
    let account_row = center(cx, "contacts-show-account-0");
    cx.simulate_click(account_row, Modifiers::none());
    assert_eq!(contact_names(&view, cx), ["Ann Janssens", "Bob Peeters"]);
    let all_books = center(cx, "contacts-show-book");
    cx.simulate_click(all_books, Modifiers::none());
    assert_eq!(contact_names(&view, cx), ["Ann Janssens", "Bob Peeters", "Dirk"]);
}

#[gpui::test]
fn writing_from_a_work_address_book_uses_its_sender_and_the_matched_address(cx: &mut TestAppContext) {
    let store = crate::contacts_state::tests::store_with_people();
    let work = store.insert_account(&preset(Provider::Custom, "work@example.org", "Work")).unwrap();
    store.upsert_folder(work, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    store.upsert_contact(work, "c1", "e", "Ann Janssens", &["ann@work.example".into()]).unwrap();
    let (view, _rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("down ctrl-3");
    let book = center(cx, "contacts-show-account-1");
    cx.simulate_click(book, Modifiers::none());
    cx.simulate_input("ann@work.example");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let compose = compose_of(&view, cx).unwrap();
    compose.read_with(cx, |c, cx| {
        assert_eq!(c.sender().unwrap().account, work);
        assert_eq!(c.to_text(cx), "Ann Janssens <ann@work.example>");
    });
}

#[gpui::test]
fn the_only_populated_book_supplies_the_sender_even_from_the_combined_list(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let work = store.insert_account(&preset(Provider::Custom, "work@example.org", "Work")).unwrap();
    store.upsert_folder(work, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    store.upsert_contact(work, "c1", "e", "Ann Janssens", &["ann@work.example".into()]).unwrap();
    let (view, _rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("down ctrl-3");
    assert!(cx.debug_bounds("contacts-show-account-0").is_some());
    assert!(cx.debug_bounds("contacts-show-own").is_none());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let compose = compose_of(&view, cx).unwrap();
    assert_eq!(compose.read_with(cx, |c, _| c.sender().unwrap().account), work);
    cx.simulate_keystrokes("escape ctrl-3");
    click(cx, "contacts-show-all");
    cx.simulate_input("ann@work.example");
    click(cx, "contact-write-0");
    cx.run_until_parked();
    let compose = compose_of(&view, cx).unwrap();
    assert_eq!(compose.read_with(cx, |c, _| c.sender().unwrap().account), work);
}

#[gpui::test]
fn a_merged_contact_uses_the_book_of_the_chosen_address(cx: &mut TestAppContext) {
    let store = crate::contacts_state::tests::store_with_people();
    let home = store.list_accounts().unwrap()[0].id;
    let work = store.insert_account(&preset(Provider::Custom, "work@example.org", "Work")).unwrap();
    store.upsert_folder(work, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    store.upsert_contact(work, "c1", "e", "Ann Janssens", &["ann@work.example".into()]).unwrap();
    let (view, _rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("down ctrl-3");
    view.read_with(cx, |v, _| assert_eq!(v.state.sender_account(v.state.selected()), Some(home)));
    click(cx, "contacts-show-all");
    cx.simulate_input("ann@work.example");
    view.read_with(cx, |v, cx| assert_eq!(v.contacts.read(cx).state.selected().unwrap().entries, 2));
    click(cx, "contact-write-0");
    let compose = compose_of(&view, cx).unwrap();
    compose.read_with(cx, |c, cx| {
        assert_eq!(c.to_text(cx), "Ann Janssens <ann@work.example>");
        assert_eq!(c.sender().unwrap().account, work);
    });

    // Enter uses the same address after the search put it first.
    cx.simulate_keystrokes("escape ctrl-3 enter");
    cx.run_until_parked();
    let compose = compose_of(&view, cx).unwrap();
    assert_eq!(compose.read_with(cx, |c, _| c.sender().unwrap().account), work);
}

#[gpui::test]
fn returning_to_contacts_keeps_the_selected_book_and_sender_for_a_shared_address(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let home = store.list_accounts().unwrap()[0].id;
    let work = store.insert_account(&preset(Provider::Custom, "work@example.org", "Work")).unwrap();
    store.upsert_folder(work, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let shared = ["team@example.org".into()];
    store.upsert_contact(home, "c1", "e", "Ann Janssens", &shared).unwrap();
    store.upsert_contact(work, "c2", "e", "Bob Peeters", &shared).unwrap();
    let (view, _rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("down ctrl-3 down");
    assert_eq!(selected_contact(&view, cx).as_deref(), Some("Bob Peeters"));

    cx.simulate_keystrokes("ctrl-1 ctrl-3 enter");
    cx.run_until_parked();
    let compose = compose_of(&view, cx).unwrap();
    compose.read_with(cx, |c, cx| {
        assert_eq!(c.sender().unwrap().account, work);
        assert_eq!(c.to_text(cx), "Bob Peeters <team@example.org>");
    });
}

#[gpui::test]
fn enter_after_a_merge_keeps_the_selected_recipient_and_sender(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let home = store.list_accounts().unwrap()[0].id;
    let work = store.insert_account(&preset(Provider::Custom, "work@example.org", "Work")).unwrap();
    store.upsert_folder(work, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let addresses = ["zoe@example.org".into(), "team@example.org".into()];
    store.upsert_contact(home, "c1", "e", "Zoe", &addresses).unwrap();
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.simulate_keystrokes("down ctrl-3");
    assert_eq!(selected_contact(&view, cx).as_deref(), Some("Zoe"));

    store.upsert_contact(work, "c2", "e", "Ada", &["ada@example.org".into()]).unwrap();
    store.upsert_contact(work, "c3", "e", "Zoe", &addresses[1..]).unwrap();
    rec.events.try_send(Event::ContactsSynced { account: work, changed: true }).unwrap();
    cx.run_until_parked();
    assert_eq!(contact_names(&view, cx), ["Ada", "Zoe"]);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    compose_of(&view, cx).unwrap().read_with(cx, |c, cx| {
        assert_eq!(c.to_text(cx), "Zoe <zoe@example.org>");
        assert_eq!(c.sender().unwrap().account, home);
    });
}

#[gpui::test]
fn writing_from_contacts_explains_why_an_open_draft_blocks_a_new_message(cx: &mut TestAppContext) {
    let (view, store, _rec, cx) = open_contacts(cx);
    let group = store.add_group("Team").unwrap().unwrap();
    store.add_to_group(group, "Alex", "alex@example.org").unwrap();
    click(cx, "contact-write-1");
    let draft = compose_of(&view, cx).unwrap();
    click(cx, "screen-contacts");
    cx.simulate_keystrokes("down");
    assert_eq!(selected_contact(&view, cx).as_deref(), Some("Bob Peeters"));
    click(cx, "contact-write-0");
    assert_eq!(view.read_with(cx, |v, _| v.screen), Screen::Contacts);
    assert!(cx.debug_bounds("contact-error").is_some());

    click(cx, "contacts-group-0");
    click(cx, "group-write");
    assert_eq!(view.read_with(cx, |v, _| v.screen), Screen::Contacts);
    assert!(cx.debug_bounds("groups-error").is_some());
    let current = compose_of(&view, cx).unwrap();
    assert_eq!(current.entity_id(), draft.entity_id());
    assert_eq!(current.read_with(cx, |c, cx| c.to_text(cx)), "Ann Janssens <ann@home.example>");
}

#[gpui::test]
fn enter_after_an_address_change_stays_with_the_selected_server_card(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let shared = "team@example.org";
    store.upsert_contact(account, "ada", "1", "Ada", &["ada@example.org".into(), shared.into()]).unwrap();
    store.upsert_contact(account, "zoe", "1", "Zoe", &[shared.into()]).unwrap();
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.simulate_keystrokes("ctrl-3 down");
    assert_eq!(contact_names(&view, cx), ["Ada", "Zoe"]);
    assert_eq!(selected_contact(&view, cx).as_deref(), Some("Zoe"));

    store.upsert_contact(account, "zoe", "2", "Zoe", &["zoe@example.org".into()]).unwrap();
    store.upsert_contact(account, "ben", "1", "Ben", &["ben@example.org".into()]).unwrap();
    rec.events.try_send(Event::ContactsSynced { account, changed: true }).unwrap();
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    compose_of(&view, cx).unwrap().read_with(cx, |c, cx| {
        assert_eq!(c.to_text(cx), "Zoe <zoe@example.org>");
        assert_eq!(c.sender().unwrap().account, account);
    });
}

#[gpui::test]
fn closing_the_draft_clears_the_contact_write_warning(cx: &mut TestAppContext) {
    let (view, _store, _rec, cx) = open_contacts(cx);
    click(cx, "contact-write-1");
    assert!(compose_of(&view, cx).is_some());
    click(cx, "screen-contacts");
    cx.simulate_keystrokes("down");
    assert_eq!(selected_contact(&view, cx).as_deref(), Some("Bob Peeters"));
    click(cx, "contact-write-0");
    assert!(cx.debug_bounds("contact-error").is_some());

    cx.simulate_keystrokes("ctrl-1");
    click(cx, "compose-close");
    cx.simulate_keystrokes("ctrl-3");
    assert!(compose_of(&view, cx).is_none());
    assert!(cx.debug_bounds("contact-error").is_none());
    click(cx, "contact-write-0");
    assert_eq!(
        compose_of(&view, cx).unwrap().read_with(cx, |c, cx| c.to_text(cx)),
        "Bob Peeters <bob@example.org>"
    );
    cx.simulate_keystrokes("ctrl-3");
    assert!(cx.debug_bounds("contact-error").is_none());
}
