//! Right-click menus on mail, folders and accounts.

use super::*;

/// Review finding: there were no right-click menus.
#[gpui::test]
fn right_click_on_a_message_selects_it_and_offers_what_can_be_done(cx: &mut TestAppContext) {
    let (store, _, archive, _) = store_with_archive_and_junk();
    let (view, rec, cx) = open_with(cx, store);
    assert!(cx.debug_bounds("context-menu").is_none());
    right_click(cx, "message-2");
    view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(2)));
    let all = [
        "menu-reply",
        "menu-reply-all",
        "menu-forward",
        "menu-read",
        "menu-flag",
        "menu-archive",
        "menu-spam",
        "menu-move",
        "menu-delete",
    ];
    assert_eq!(drawn(cx, &all), all);
    rec.take();

    let id = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    pick(cx, "menu-archive");
    assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: vec![id], to: archive }]);
    assert!(cx.debug_bounds("context-menu").is_none(), "the menu closes after a choice");

    // "Move to…" opens the folder list.
    right_click(cx, "message-0");
    pick(cx, "menu-move");
    view.read_with(cx, |v, _| assert!(v.move_menu && v.menu.is_none()));
}

#[gpui::test]
fn right_click_inside_a_selection_keeps_it_and_acts_on_all_of_it(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let first = center(cx, "message-0");
    cx.simulate_click(first, Modifiers::none());
    let third = center(cx, "message-2");
    cx.simulate_click(third, Modifiers::shift());
    right_click(cx, "message-1");
    let ids = view.read_with(cx, |v, _| v.state.selection());
    assert_eq!(ids.len(), 3);
    assert_eq!(
        drawn(
            cx,
            &["menu-reply", "menu-forward", "menu-read", "menu-flag", "menu-archive", "menu-spam", "menu-delete"]
        ),
        ["menu-read", "menu-flag", "menu-delete"],
        "no reply for several messages, and this account has no Archive or Junk folder"
    );
    rec.take();
    pick(cx, "menu-flag");
    let sent = rec.take();
    assert!(sent.iter().any(|c| matches!(c, Command::SetFlagsMany { messages, .. } if *messages == ids)), "{sent:?}");
}

#[gpui::test]
fn a_menu_closes_with_esc_or_a_click_next_to_it_and_stays_inside_the_window(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    right_click(cx, "message-0");
    rec.take();
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("context-menu").is_none());

    right_click(cx, "message-0");
    let menu = cx.debug_bounds("context-menu").unwrap();
    let beside = gpui::point(menu.right() + px(40.), menu.bottom() + px(40.));
    cx.simulate_click(beside, Modifiers::none());
    assert!(cx.debug_bounds("context-menu").is_none());
    assert!(rec.take().is_empty(), "closing a menu does nothing else");
    view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(0), "and the click went nowhere"));

    // Opened at the very bottom, the menu moves up so every line can be reached.
    let window = cx.update(|window, _| window.viewport_size());
    let lowest = (0..30usize)
        .rev()
        .find_map(|ix| {
            let row = cx.debug_bounds(Box::leak(format!("message-{ix}").into_boxed_str()))?;
            // Clear of the status bar under the list.
            (row.bottom() <= window.height - px(40.)).then_some(row)
        })
        .expect("some row is on screen");
    let at = gpui::point(lowest.center().x, lowest.bottom() - px(2.));
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    let menu = cx.debug_bounds("context-menu").expect("menu drawn");
    assert!(menu.bottom() <= window.height && menu.right() <= window.width, "{menu:?} in {window:?}");
}

/// Review finding: folders could not be made, renamed or deleted from Rustle.
#[gpui::test]
fn right_click_on_a_folder_makes_renames_and_deletes_folders(cx: &mut TestAppContext) {
    let store = store_with_mail_and_trash();
    let acc = store.list_accounts().unwrap()[0].id;
    let folders = store.list_folders(acc).unwrap();
    let id = |path: &str| folders.iter().find(|f| f.path == path).unwrap().id;
    let (inbox, old) = (id("INBOX"), id("Archive/2026"));
    store.set_uid_validity(old, 23).unwrap();
    let shown = store.folder(old).unwrap();
    let (view, rec, cx) = open_with(cx, store);
    rec.take();
    let folder_items = ["menu-mark-all-read", "menu-new-folder", "menu-rename-folder", "menu-delete-folder"];

    // The Inbox belongs to the mail account: no rename, no delete.
    right_click(cx, "folder-INBOX");
    assert_eq!(drawn(cx, &folder_items), ["menu-mark-all-read", "menu-new-folder"]);
    pick(cx, "menu-mark-all-read");
    assert_eq!(rec.take(), vec![Command::MarkFolderRead(inbox)]);

    // New folder inside the Inbox. An empty name is not sent.
    right_click(cx, "folder-INBOX");
    pick(cx, "menu-new-folder");
    assert_eq!(asked(&view, cx), Some(FolderAsk::New { account: acc, parent: Some((inbox, "INBOX".into())) }));
    cx.simulate_keystrokes("enter");
    assert!(cx.debug_bounds("folder-dialog-problem").is_some());
    assert!(rec.take().is_empty());
    cx.simulate_input("Bills");
    cx.simulate_keystrokes("enter");
    assert_eq!(rec.take(), vec![Command::CreateFolder { account: acc, parent: Some(inbox), name: "Bills".into() }]);
    assert!(cx.debug_bounds("folder-dialog").is_none());

    // Rename: the old name is filled in and marked, so typing replaces it.
    right_click(cx, "folder-Archive/2026");
    assert_eq!(drawn(cx, &folder_items), ["menu-new-folder", "menu-rename-folder", "menu-delete-folder"]);
    pick(cx, "menu-rename-folder");
    let typed = view.read_with(cx, |v, cx| v.folder_dialog.as_ref().unwrap().read(cx).typed(cx));
    assert_eq!(typed, "2026");
    cx.simulate_input("Last year");
    pick(cx, "folder-dialog-ok");
    assert_eq!(rec.take(), vec![Command::RenameFolder { folder: shown.clone(), name: "Last year".into() }]);

    // Delete asks first and says where the mail goes.
    right_click(cx, "folder-Archive/2026");
    pick(cx, "menu-delete-folder");
    assert_eq!(asked(&view, cx), Some(FolderAsk::Delete { folder: shown.clone(), to_trash: true }));
    pick(cx, "folder-dialog-cancel");
    assert!(rec.take().is_empty() && cx.debug_bounds("folder-dialog").is_none());
    right_click(cx, "folder-Archive/2026");
    pick(cx, "menu-delete-folder");
    cx.simulate_keystrokes("escape");
    assert!(rec.take().is_empty() && cx.debug_bounds("folder-dialog").is_none(), "Esc cancels too");
    right_click(cx, "folder-Archive/2026");
    pick(cx, "menu-delete-folder");
    // A sync replaced the mailbox while the question was on screen.
    view.update(cx, |v, _| {
        v.state.store().set_uid_validity(old, 24).unwrap();
        v.state.reload();
    });
    pick(cx, "folder-dialog-ok");
    assert_eq!(rec.take(), vec![Command::DeleteFolder(shown)]);

    // What the engine answers shows in the sidebar and the status line.
    view.read_with(cx, |v, _| v.state.store().remove_folder(old).unwrap());
    let edit = rustle_engine::FolderEdit::Deleted { name: "2026".into(), messages: 0, to_trash: true };
    rec.events.try_send(Event::FolderEdited { account: acc, edit }).unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("folder-Archive/2026").is_none());
    view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("Folder \"2026\" deleted".into())));
}

#[gpui::test]
fn without_a_trash_deleting_a_folder_warns_that_its_mail_is_gone_for_good(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    right_click(cx, "folder-Archive/2026");
    pick(cx, "menu-delete-folder");
    assert!(matches!(asked(&view, cx), Some(FolderAsk::Delete { to_trash: false, .. })));
}

#[gpui::test]
fn right_click_on_an_account_offers_a_new_folder_and_a_sync(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let acc = store.list_accounts().unwrap()[0].id;
    let (view, rec, cx) = open_with(cx, store);
    rec.take();
    let name: &'static str = Box::leak(format!("account-{}", acc.0).into_boxed_str());
    right_click(cx, name);
    assert_eq!(drawn(cx, &["menu-new-folder", "menu-sync", "menu-account"]).len(), 3);
    pick(cx, "menu-sync");
    assert_eq!(rec.take(), vec![Command::SyncAccount(acc)]);

    right_click(cx, name);
    pick(cx, "menu-new-folder");
    assert_eq!(asked(&view, cx), Some(FolderAsk::New { account: acc, parent: None }));
    cx.simulate_input("Projects");
    cx.simulate_keystrokes("enter");
    assert_eq!(rec.take(), vec![Command::CreateFolder { account: acc, parent: None, name: "Projects".into() }]);

    // After the dialog the keyboard works in the list again.
    cx.simulate_keystrokes("down");
    view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(0)));
}

#[gpui::test]
fn a_message_menu_cannot_delete_a_different_selection(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    right_click(cx, "message-0");
    rec.take();
    view.update(cx, |v, cx| {
        v.state.select_all();
        cx.notify();
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(v.state.selection_len() > 1));
    pick(cx, "menu-delete");
    assert!(moves_and_deletes(&rec).is_empty());
    view.read_with(cx, |v, _| assert!(v.menu.is_none() && v.state.selection_len() > 1));
}

#[gpui::test]
fn a_nonselectable_parent_offers_creation_but_no_rename_or_delete(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let parent = store.upsert_folder(account, "Archive", Some("/"), None).unwrap();
    store.set_folder_selectable(account, "Archive", false).unwrap();
    let (view, _rec, cx) = open_with(cx, store);
    view.read_with(cx, |v, _| {
        let items: Vec<_> = v.menu_items(MenuAbout::Folder(parent)).into_iter().map(|(_, key, _)| key).collect();
        assert!(items.contains(&"menu-new-folder"));
        assert!(!items.contains(&"menu-rename-folder"));
        assert!(!items.contains(&"menu-delete-folder"));
        assert!(!items.contains(&"menu-mark-all-read"));
    });
}

#[gpui::test]
fn a_folder_picker_cannot_move_a_new_selection(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (id, _, own) = &mut windows[0];
    right_click(cx, "message-0");
    pick(cx, "menu-move");
    assert!(cx.debug_bounds("move-to-Archive/2026").is_some());
    own.simulate_keystrokes("delete");
    cx.run_until_parked();
    assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(vec![*id])]);
    view.read_with(cx, |v, _| assert_ne!(v.state.selected().unwrap().id, *id));
    if cx.debug_bounds("move-to-Archive/2026").is_some() {
        click(cx, "move-to-Archive/2026");
    }
    assert!(moves_and_deletes(&rec).is_empty());
}

/// Jeroen picked look D: an icon on every line, lines between the groups, the keys on the right.
#[gpui::test]
fn a_message_menu_has_icons_keys_and_lines_between_its_groups(cx: &mut TestAppContext) {
    let (store, ..) = store_with_archive_and_junk();
    let (_view, _rec, cx) = open_with(cx, store);
    right_click(cx, "message-0");
    // The last line of a group and the first of the next have the dividing line between them.
    let gap = |cx: &mut VisualTestContext, above: &'static str, below: &'static str| {
        cx.debug_bounds(below).unwrap().top() - cx.debug_bounds(above).unwrap().bottom()
    };
    assert_eq!(gap(cx, "menu-reply", "menu-reply-all"), px(0.));
    for (above, below) in
        [("menu-forward", "menu-read"), ("menu-snooze", "menu-archive"), ("menu-delete", "menu-save-eml")]
    {
        assert!(gap(cx, above, below) >= px(9.), "no line between {above} and {below}");
    }
    let lines = ["menu-reply", "menu-read", "menu-archive", "menu-delete", "menu-save-eml", "menu-view-source"];
    for line in lines {
        let icon: &'static str = Box::leak(format!("{line}-icon").into_boxed_str());
        assert!(cx.debug_bounds(icon).is_some(), "{line} has no icon");
    }
    assert_eq!(
        drawn(cx, &["menu-reply-key", "menu-delete-key", "menu-view-source-key", "menu-save-eml-key"]),
        ["menu-reply-key", "menu-delete-key", "menu-view-source-key"]
    );
}

#[gpui::test]
fn folder_and_account_menus_have_icons_too(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let acc = store.list_accounts().unwrap()[0].id;
    let (_view, _rec, cx) = open_with(cx, store);
    right_click(cx, "folder-Archive/2026");
    assert_eq!(drawn(cx, &["menu-new-folder-icon", "menu-delete-folder-icon"]).len(), 2);
    cx.simulate_keystrokes("escape");
    right_click(cx, Box::leak(format!("account-{}", acc.0).into_boxed_str()));
    assert_eq!(drawn(cx, &["menu-new-folder-icon", "menu-sync-icon", "menu-account-icon"]).len(), 3);
}

/// APPFLOWS-3: "Move to…" and "Snooze…" did nothing while the right side showed something else.
#[gpui::test]
fn move_from_the_menu_while_writing_keeps_the_draft_and_shows_the_folders(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("plan.txt");
    std::fs::write(&file, "x").unwrap();
    let (store, _, archive, _) = store_with_archive_and_junk();
    let (view, rec, cx) = open_with(cx, store);
    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("tab tab");
    cx.simulate_input("Plans");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("Half a message");
    compose_of(&view, cx).unwrap().update(cx, |c, cx| c.add_files([file.clone()], cx));
    cx.run_until_parked();
    right_click(cx, "message-0");
    pick(cx, "menu-move");
    assert!(compose_of(&view, cx).is_none());
    let drafts = stored_drafts(&view, cx);
    let kept = &drafts[0].content;
    assert_eq!((kept.to.as_str(), kept.subject.as_str()), ("anna@example.be", "Plans"));
    assert_eq!((kept.body.as_str(), &kept.files), ("Half a message", &vec![file]));
    let id = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    rec.take();
    click(cx, "move-to-Archive");
    assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: vec![id], to: archive }]);
}

#[gpui::test]
fn move_and_snooze_from_the_menu_leave_the_drafts_outbox_and_snoozed_lists(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let content = rustle_domain::DraftContent { subject: "Later".into(), ..Default::default() };
    store.save_draft(None, account, &content).unwrap();
    let mail = rustle_domain::OutgoingDraft { to: vec!["anna@example.be".into()], ..Default::default() };
    store.outbox_add(account, &mail, None).unwrap();
    let (view, _rec, cx) = open_with(cx, store);
    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    click(cx, "message-0");
    cx.simulate_keystrokes("b");
    click(cx, "snooze-choice-1");
    for (button, list) in [("drafts-button", "drafts"), ("outbox-button", "outbox"), ("snoozed-button", "snoozed")] {
        for (item, picker) in [("menu-move", "move-to-Archive/2026"), ("menu-snooze", "snooze-menu")] {
            click(cx, button);
            assert!(cx.debug_bounds(list).is_some());
            // The keys for this stay off while the mail is not on screen.
            cx.simulate_keystrokes("m b");
            view.read_with(cx, |v, _| assert!(!v.move_menu && !v.snooze_menu, "{list}"));
            right_click(cx, "message-0");
            pick(cx, item);
            assert!(cx.debug_bounds(list).is_none() && cx.debug_bounds(picker).is_some(), "{list} {item}");
            cx.simulate_keystrokes("escape");
        }
    }
}

#[gpui::test]
fn an_open_picker_does_not_come_back_after_another_list(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let content = rustle_domain::DraftContent { subject: "Later".into(), ..Default::default() };
    store.save_draft(None, account, &content).unwrap();
    let (view, _rec, cx) = open_with(cx, store);
    for key in ["m", "b"] {
        click(cx, "message-0");
        cx.simulate_keystrokes(key);
        click(cx, "drafts-button");
        click(cx, "drafts-button");
        view.read_with(cx, |v, _| assert!(!v.move_menu && !v.snooze_menu, "{key}"));
        cx.simulate_keystrokes(key);
        cx.simulate_keystrokes("ctrl-n escape");
        view.read_with(cx, |v, _| assert!(!v.move_menu && !v.snooze_menu, "{key}, after writing"));
    }
}

/// A new message a link or a contact filled in is no draft until it is changed: closing
/// it would drop those recipients, so it stays.
#[gpui::test]
fn move_from_the_menu_leaves_a_filled_in_new_message_alone(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    view.update(cx, |v, cx| v.start_compose_to(ComposeKind::New, Some("bert@example.be".into()), cx));
    cx.run_until_parked();
    right_click(cx, "message-0");
    pick(cx, "menu-move");
    let compose = compose_of(&view, cx).expect("still writing");
    assert_eq!(compose.read_with(cx, |c, cx| c.fields(cx).0), "bert@example.be");
    assert!(stored_drafts(&view, cx).is_empty());
    view.read_with(cx, |v, _| assert!(!v.move_menu, "and no list waits to pop up later"));
}

/// Without anything in it there is nothing to keep, as with Esc.
#[gpui::test]
fn snooze_from_the_menu_closes_an_empty_new_message(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    cx.simulate_keystrokes("ctrl-n");
    cx.run_until_parked();
    right_click(cx, "message-0");
    pick(cx, "menu-snooze");
    assert!(compose_of(&view, cx).is_none() && cx.debug_bounds("snooze-menu").is_some());
    assert!(stored_drafts(&view, cx).is_empty());
}
