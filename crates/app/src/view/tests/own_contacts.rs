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
    let groups = center(cx, "contacts-show-groups");
    cx.simulate_click(groups, Modifiers::none());
    assert!(cx.debug_bounds("groups-empty").is_some());

    let name = center(cx, "group-new");
    cx.simulate_click(name, Modifiers::none());
    cx.simulate_input("Family");
    cx.simulate_keystrokes("enter");
    assert_eq!(store.groups().unwrap().len(), 1);
    assert!(cx.debug_bounds("group-pane").is_some());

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
    let name = center(cx, "group-new");
    cx.simulate_click(name, Modifiers::none());
    cx.simulate_input("family");
    cx.simulate_keystrokes("enter");
    assert_eq!(store.groups().unwrap().len(), 1);
    assert!(cx.debug_bounds("groups-error").is_some());
    cx.simulate_keystrokes("escape");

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
    let groups = center(cx, "contacts-show-groups");
    cx.simulate_click(groups, Modifiers::none());
    let remove = center(cx, "group-remove-0");
    cx.simulate_click(remove, Modifiers::none());
    assert_eq!(store.groups().unwrap()[0].members, [(String::new(), "carl@example.org".to_string())]);
    let delete = center(cx, "group-delete");
    cx.simulate_click(delete, Modifiers::none());
    let delete = center(cx, "group-delete");
    cx.simulate_click(delete, Modifiers::none());
    assert!(store.groups().unwrap().is_empty());
}

/// Review: the search box hid the selected group, and Enter still mailed it.
#[gpui::test]
fn the_search_box_moves_the_selection_to_a_group_it_shows(cx: &mut TestAppContext) {
    let (view, store, _rec, cx) = open_contacts(cx);
    let family = store.add_group("Family").unwrap().unwrap();
    store.add_to_group(family, "", "ann@home.example").unwrap();
    let work = store.add_group("Work").unwrap().unwrap();
    store.add_to_group(work, "", "bob@example.org").unwrap();
    let groups = center(cx, "contacts-show-groups");
    cx.simulate_click(groups, Modifiers::none());
    let selected = |cx: &mut VisualTestContext| {
        view.read_with(cx, |v, cx| v.contacts.read(cx).own.group().map(|g| g.name.clone()))
    };
    assert_eq!(selected(cx).as_deref(), Some("Family"));
    cx.simulate_input("work");
    assert_eq!(selected(cx).as_deref(), Some("Work"));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let compose = compose_of(&view, cx).expect("a new message is open");
    assert_eq!(compose.read_with(cx, |c, cx| c.to_text(cx)), "bob@example.org");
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
fn a_new_group_is_selected_even_when_the_search_box_hides_it(cx: &mut TestAppContext) {
    let (_view, store, _rec, cx) = open_contacts(cx);
    store.add_group("Work").unwrap().unwrap();
    let groups = center(cx, "contacts-show-groups");
    cx.simulate_click(groups, Modifiers::none());
    cx.simulate_input("work");
    let name = center(cx, "group-new");
    cx.simulate_click(name, Modifiers::none());
    cx.simulate_input("Family");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("ann@home.example");
    cx.simulate_keystrokes("enter");
    let groups = store.groups().unwrap();
    let family = groups.iter().find(|g| g.name == "Family").unwrap();
    assert_eq!(family.members.len(), 1, "the address went into the new group");
    assert!(groups.iter().find(|g| g.name == "Work").unwrap().members.is_empty());
}
