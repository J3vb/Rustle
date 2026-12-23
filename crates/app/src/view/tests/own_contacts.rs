//! Contacts and groups made in Rustle.

use super::*;

#[gpui::test]
fn a_contact_is_made_changed_and_deleted(cx: &mut TestAppContext) {
    let (view, store, _rec, cx) = open_contacts(cx);
    let new = center(cx, "contacts-new");
    cx.simulate_click(new, Modifiers::none());
    assert!(cx.debug_bounds("contact-form").is_some());

    // Up and Down and Enter belong to the form now, not to the list.
    cx.simulate_input("Dirk Smet");
    cx.simulate_keystrokes("down tab");
    cx.simulate_input("dirk@example.org, not-an-address");
    cx.simulate_keystrokes("enter");
    assert!(cx.debug_bounds("contact-form-error").is_some(), "a wrong address is named, nothing saved");
    assert!(compose_of(&view, cx).is_none(), "Enter did not write a mail");
    assert!(store.list_people().unwrap().iter().all(|p| p.own.is_none()));

    let emails = center(cx, "contact-form-emails");
    cx.simulate_click(emails, Modifiers::none());
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("Dirk@Example.org, dirk@home.example");
    cx.simulate_keystrokes("enter");
    assert!(cx.debug_bounds("contact-form").is_none());
    assert_eq!(selected_contact(&view, cx).as_deref(), Some("Dirk Smet"), "the new contact is selected");
    let dirk = store.list_people().unwrap().into_iter().find(|p| p.own.is_some()).unwrap();
    assert_eq!(dirk.emails, ["dirk@example.org", "dirk@home.example"]);
    assert!(cx.debug_bounds("contact-source").is_some());

    // Change: the form comes back filled in.
    let change = center(cx, "contact-edit");
    cx.simulate_click(change, Modifiers::none());
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("Dirk Smet-Peeters");
    let save = center(cx, "contact-form-save");
    cx.simulate_click(save, Modifiers::none());
    assert_eq!(store.own_contact(dirk.own.unwrap()).unwrap().unwrap().0, "Dirk Smet-Peeters");
    assert_eq!(selected_contact(&view, cx).as_deref(), Some("Dirk Smet-Peeters"));

    // Esc closes the form without saving.
    let change = center(cx, "contact-edit");
    cx.simulate_click(change, Modifiers::none());
    cx.simulate_input("x");
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("contact-form").is_none());
    assert_eq!(store.own_contact(dirk.own.unwrap()).unwrap().unwrap().0, "Dirk Smet-Peeters");

    // Delete asks for a second click.
    let delete = center(cx, "contact-delete");
    cx.simulate_click(delete, Modifiers::none());
    assert!(store.own_contact(dirk.own.unwrap()).unwrap().is_some());
    let delete = center(cx, "contact-delete");
    cx.simulate_click(delete, Modifiers::none());
    assert!(store.own_contact(dirk.own.unwrap()).unwrap().is_none());
}

#[gpui::test]
fn address_book_people_cannot_be_changed_here(cx: &mut TestAppContext) {
    let (_view, _store, _rec, cx) = open_contacts(cx);
    assert!(cx.debug_bounds("contact-pane").is_some());
    assert!(cx.debug_bounds("contact-edit").is_none());
    assert!(cx.debug_bounds("contact-delete").is_none());
}

#[gpui::test]
fn a_group_is_made_filled_and_written_to(cx: &mut TestAppContext) {
    let (view, store, _rec, cx) = open_contacts(cx);
    assert!(cx.debug_bounds("contacts-group-0").is_none(), "no groups yet");
    let new = center(cx, "contacts-new-group");
    cx.simulate_click(new, Modifiers::none());
    assert!(cx.debug_bounds("group-new").is_some(), "the name box opens, with the keys in it");
    cx.simulate_input("Family");
    cx.simulate_keystrokes("enter");
    assert_eq!(store.groups().unwrap().len(), 1);
    assert!(cx.debug_bounds("group-pane").is_some());
    assert!(cx.debug_bounds("group-new").is_none(), "the name box closes again");
    assert!(cx.debug_bounds("contacts-group-0").is_some(), "the group is listed on the left");

    // The keys go to the add box next: type addresses, Enter after each.
    cx.simulate_input("Ann Janssens <ann@home.example>");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("nonsense");
    cx.simulate_keystrokes("enter");
    assert!(cx.debug_bounds("groups-error").is_some());
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("carl@example.org");
    cx.simulate_keystrokes("enter");
    assert_eq!(store.groups().unwrap()[0].members.len(), 2);
    assert!(cx.debug_bounds("group-member-1").is_some());

    // A second group with the same name is refused.
    let new = center(cx, "contacts-new-group");
    cx.simulate_click(new, Modifiers::none());
    cx.simulate_input("family");
    cx.simulate_keystrokes("enter");
    assert_eq!(store.groups().unwrap().len(), 1);
    assert!(cx.debug_bounds("groups-error").is_some());
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("group-new").is_none(), "Esc closes the name box");

    let write = center(cx, "group-write");
    cx.simulate_click(write, Modifiers::none());
    cx.run_until_parked();
    let compose = compose_of(&view, cx).expect("a new message is open");
    assert_eq!(compose.read_with(cx, |c, cx| c.to_text(cx)), "Ann Janssens <ann@home.example>, carl@example.org");
    cx.simulate_keystrokes("escape");

    // From a person: the group button puts them in or takes them out.
    cx.simulate_keystrokes("ctrl-3");
    let book = center(cx, "contacts-show-book");
    cx.simulate_click(book, Modifiers::none());
    let row = center(cx, "contact-1");
    cx.simulate_click(row, Modifiers::none());
    let family = center(cx, "contact-group-0");
    cx.simulate_click(family, Modifiers::none());
    assert_eq!(store.groups().unwrap()[0].members.len(), 3, "Bob is in");
    let family = center(cx, "contact-group-0");
    cx.simulate_click(family, Modifiers::none());
    assert_eq!(store.groups().unwrap()[0].members.len(), 2, "and out again");

    // Remove a member and delete the group (a second click).
    let family = center(cx, "contacts-group-0");
    cx.simulate_click(family, Modifiers::none());
    let remove = center(cx, "group-remove-0");
    cx.simulate_click(remove, Modifiers::none());
    assert_eq!(store.groups().unwrap()[0].members, [(String::new(), "carl@example.org".to_string())]);
    let delete = center(cx, "group-delete");
    cx.simulate_click(delete, Modifiers::none());
    let delete = center(cx, "group-delete");
    cx.simulate_click(delete, Modifiers::none());
    assert!(store.groups().unwrap().is_empty());
    assert!(cx.debug_bounds("groups-empty").is_some());
}

/// Groups are listed on the left: a click opens one, Enter writes to it, typing searches people again.
#[gpui::test]
fn a_group_on_the_left_opens_and_typing_goes_back_to_people(cx: &mut TestAppContext) {
    let (view, store, _rec, cx) = open_contacts(cx);
    let family = store.add_group("Family").unwrap().unwrap();
    store.add_to_group(family, "", "ann@home.example").unwrap();
    let work = store.add_group("Work").unwrap().unwrap();
    store.add_to_group(work, "", "bob@example.org").unwrap();
    view.update(cx, |v, cx| v.contacts.update(cx, |c, cx| c.reload(&store, cx)));
    let selected = |cx: &mut VisualTestContext| {
        view.read_with(cx, |v, cx| v.contacts.read(cx).own.group().map(|g| g.name.clone()))
    };
    let work_row = center(cx, "contacts-group-1");
    cx.simulate_click(work_row, Modifiers::none());
    assert_eq!(selected(cx).as_deref(), Some("Work"));
    assert!(cx.debug_bounds("group-member-0").is_some(), "the middle shows who is in it");
    cx.simulate_keystrokes("up");
    assert_eq!(selected(cx).as_deref(), Some("Family"));
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    let compose = compose_of(&view, cx).expect("a new message is open");
    assert_eq!(compose.read_with(cx, |c, cx| c.to_text(cx)), "bob@example.org");
    cx.simulate_keystrokes("escape");

    cx.simulate_keystrokes("ctrl-3");
    cx.simulate_input("bob");
    assert!(cx.debug_bounds("group-pane").is_none());
    assert_eq!(selected_contact(&view, cx).as_deref(), Some("Bob Peeters"), "the address books, searched");
}

/// Review: a click on a label of the form sent Enter to the list.
#[gpui::test]
fn a_click_on_the_form_keeps_enter_in_the_form(cx: &mut TestAppContext) {
    let (view, store, _rec, cx) = open_contacts(cx);
    let open = center(cx, "contacts-new");
    cx.simulate_click(open, Modifiers::none());
    cx.simulate_input("Eva");
    let emails = center(cx, "contact-form-emails");
    cx.simulate_click(emails, Modifiers::none());
    cx.simulate_input("eva@example.org");
    let form = cx.debug_bounds("contact-form").unwrap();
    // The top left corner of the form: its title, no text box.
    cx.simulate_click(form.origin + gpui::point(gpui::px(30.), gpui::px(24.)), Modifiers::none());
    cx.simulate_keystrokes("enter");
    assert!(compose_of(&view, cx).is_none(), "no mail was started");
    assert!(store.list_people().unwrap().iter().any(|p| p.label() == "Eva"), "the form was saved");
}

/// Review: a group made while the search box filtered the list got none of the addresses typed next.
#[gpui::test]
fn a_new_group_gets_the_addresses_typed_next_even_while_searching(cx: &mut TestAppContext) {
    let (_view, store, _rec, cx) = open_contacts(cx);
    store.add_group("Work").unwrap().unwrap();
    cx.simulate_input("work");
    let new = center(cx, "contacts-new-group");
    cx.simulate_click(new, Modifiers::none());
    cx.simulate_input("Family");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("ann@home.example");
    cx.simulate_keystrokes("enter");
    let groups = store.groups().unwrap();
    let family = groups.iter().find(|g| g.name == "Family").unwrap();
    assert_eq!(family.members.len(), 1, "the address went into the new group");
    assert!(groups.iter().find(|g| g.name == "Work").unwrap().members.is_empty());
}

#[gpui::test]
fn an_open_form_survives_address_book_and_new_buttons(cx: &mut TestAppContext) {
    let (_view, store, _rec, cx) = open_contacts(cx);
    click(cx, "contacts-new");
    cx.simulate_input("Alex");
    for action in ["contacts-show-mail", "contacts-new", "contacts-new-group"] {
        click(cx, action);
        assert!(cx.debug_bounds("contact-form-error").is_some());
    }
    click(cx, "contact-form-emails");
    cx.simulate_input("alex@example.org");
    cx.simulate_keystrokes("enter");
    assert!(store.list_people().unwrap().iter().any(|p| p.label() == "Alex" && p.own.is_some()));
}

#[gpui::test]
fn an_unsent_member_cannot_move_to_another_group(cx: &mut TestAppContext) {
    let (view, store, _rec, cx) = open_contacts(cx);
    store.add_group("Family").unwrap().unwrap();
    store.add_group("Work").unwrap().unwrap();
    view.update(cx, |v, cx| v.contacts.update(cx, |c, cx| c.reload(&store, cx)));
    cx.run_until_parked();
    click(cx, "contacts-group-0");
    click(cx, "group-add");
    cx.simulate_input("family@example.org");
    click(cx, "contacts-group-1");
    click(cx, "group-add");
    cx.simulate_keystrokes("enter");
    assert!(store.groups().unwrap().iter().all(|g| g.members.is_empty()));
}

#[gpui::test]
fn an_unreviewed_group_cannot_start_mail_until_its_address_is_confirmed(cx: &mut TestAppContext) {
    let (view, store, _rec, cx) = open_contacts(cx);
    let id = store.save_own_contact(None, "Alex", &["old@example.org".into()], 1).unwrap();
    let group = store.add_group("Family").unwrap().unwrap();
    store.add_to_group(group, "", "old@example.org").unwrap();
    view.update(cx, |v, cx| v.contacts.update(cx, |c, cx| c.reload(&store, cx)));
    cx.run_until_parked();
    click(cx, "contacts-group-0");
    view.update(cx, |v, cx| {
        v.contacts.update(cx, |c, cx| {
            // Show the same review state as the storage upgrade test.
            c.own.groups[0].unconfirmed.push("old@example.org".into());
            cx.notify();
        });
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("group-write").is_none());
    assert!(cx.debug_bounds("group-keep-0").is_some());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(compose_of(&view, cx).is_none());
    click(cx, "group-follow-0-0");
    assert!(cx.debug_bounds("group-write").is_some());
    store.save_own_contact(Some(id), "Alex", &["new@example.org".into()], 2).unwrap();
    assert_eq!(store.groups().unwrap()[0].members[0].1, "new@example.org");
}

#[gpui::test]
fn a_group_button_only_toggles_the_selected_card_when_two_contacts_share_an_address(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let shared = "team@example.org";
    let ann = store.save_own_contact(None, "Ann", &[shared.into()], 1).unwrap();
    store.save_own_contact(None, "Bob", &[shared.into(), "bob@example.org".into()], 2).unwrap();
    let group = store.add_group("Team").unwrap().unwrap();
    assert!(store.add_contact_to_group(group, ann, shared).unwrap());
    let (view, _rec, cx) = open_with(cx, store.clone());
    cx.simulate_keystrokes("ctrl-3");
    cx.simulate_input("bob@example.org");
    assert_eq!(selected_contact(&view, cx).as_deref(), Some("Bob"));

    click(cx, "contact-group-0");
    let groups = store.groups().unwrap();
    assert_eq!(groups[0].members, [("Bob".into(), "bob@example.org".into()), ("Ann".into(), shared.into())]);
    click(cx, "contact-group-0");
    store.save_own_contact(Some(ann), "Ann", &["ann@example.org".into()], 3).unwrap();
    assert_eq!(store.groups().unwrap()[0].members, [("Ann".into(), "ann@example.org".into())]);
}

#[gpui::test]
fn the_contacts_filter_follows_local_additions_and_deletions_before_sync(cx: &mut TestAppContext) {
    let store = crate::contacts_state::tests::store_with_people();
    let (view, _rec, cx) = open_with(cx, store);
    click(cx, "quick-contacts");
    assert!(view.read_with(cx, |v, _| v.state.messages.is_empty()));

    cx.simulate_keystrokes("ctrl-3");
    click(cx, "contacts-new");
    cx.simulate_input("Carl");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("carl@example.org");
    cx.simulate_keystrokes("enter ctrl-1");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.screen, Screen::Mail);
        assert!(v.state.quick_filter().contacts);
        assert_eq!(v.state.messages.len(), 1);
        assert_eq!(v.state.messages[0].subject, "Subject 3");
    });

    cx.simulate_keystrokes("ctrl-3");
    click(cx, "contact-delete");
    click(cx, "contact-delete");
    cx.simulate_keystrokes("ctrl-1");
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.state.messages.is_empty()));
}

/// "Quit Rustle" in the tray with a contact half typed: the window must come forward, or
/// nothing seems to happen (review 23 Dec 2026, WIN-3).
#[gpui::test]
fn a_quit_held_by_a_half_typed_contact_brings_the_window_forward(cx: &mut TestAppContext) {
    let (view, _store, _rec, cx) = open_contacts(cx);
    click(cx, "contacts-new");
    cx.simulate_input("Dirk Smet");
    // Hidden or behind another program.
    cx.deactivate_window();
    assert!(!cx.update(|window, _| window.is_window_active()));
    view.update(cx, |v, cx| v.quit_app(cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(!v.has_quit, "the typed contact is not lost"));
    assert!(cx.update(|window, _| window.is_window_active()), "the window that says why is on screen");
}
