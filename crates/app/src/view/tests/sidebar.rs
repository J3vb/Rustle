//! The folder list (see `view/sidebar.rs`): the "All inboxes" row, closing folders and accounts,
//! and their own order.

use super::*;

fn list_title(view: &Entity<MailView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |v, _| v.folder_title())
}

/// Jeroen's design (Night refined): one row above the accounts with the Inbox of every account.
#[gpui::test]
fn all_inboxes_shows_the_mail_of_every_inbox(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_folder_tree());
    assert!(cx.debug_bounds("all-inboxes").is_some(), "two accounts: the row is there");
    assert_eq!(drawn(cx, &["all-inboxes-unread"]), ["all-inboxes-unread"], "unread mail of both inboxes");

    click(cx, "all-inboxes");
    view.read_with(cx, |v, _| {
        assert!(v.state.all_inboxes);
        assert_eq!(v.state.messages.len(), 4, "3 in Home's Inbox, 1 in Work");
        assert_eq!(v.state.all_inbox_counts(), (3, 4));
    });
    assert_eq!(list_title(&view, cx), "All inboxes");

    click(cx, "folder-INBOX");
    view.read_with(cx, |v, _| {
        assert!(!v.state.all_inboxes);
        assert_eq!(v.state.messages.len(), 3);
    });
    assert_eq!(list_title(&view, cx), "INBOX");
}

#[gpui::test]
fn one_account_has_no_all_inboxes_row(cx: &mut TestAppContext) {
    let store = Store::open_in_memory().unwrap();
    let acc = store.insert_account(&preset(Provider::Custom, "me@example.com", "Home")).unwrap();
    store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let (_view, _rec, cx) = open_with(cx, store);
    assert!(cx.debug_bounds("sidebar").is_some());
    assert!(cx.debug_bounds("all-inboxes").is_none());
}

/// Review finding: Alt+Up/Down ended the search but left the words in the box.
#[gpui::test]
fn a_folder_key_empties_the_search_box(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_folder_tree());
    view.update_in(cx, |v, window, cx| {
        v.search.update(cx, |input, cx| input.set_text("Subject", cx));
        v.state.set_search("Subject");
        v.next_folder(&NextFolder, window, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert!(v.search.read(cx).text().is_empty());
        assert!(v.state.search.is_none());
    });
}

/// All inboxes is no folder: after a restart it opens again, not the folder from before it.
#[gpui::test]
fn all_inboxes_opens_again_after_a_restart(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("layout.json");
    let (_view, _rec, cx) = open_with_layout(cx, store_with_folder_tree(), LayoutFile(Some(file.clone())));
    click(cx, "folder-Sent");
    click(cx, "all-inboxes");
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert!(Layout::load(&file).all_inboxes);

    let (link, _rec) = EngineLink::recording();
    let again = cx.update(|_, cx| {
        cx.new(|cx| {
            let mut v =
                MailView::new(store_with_folder_tree(), link, LogBuffer::new(50), LayoutFile(Some(file.clone())), cx);
            v.open_last_folder();
            v
        })
    });
    again.read_with(cx, |v, _| assert!(v.state.all_inboxes));
}

/// A notice whose mail is gone opens nothing: the list starts at its top, not where it was.
#[gpui::test]
fn a_notice_for_gone_mail_starts_the_list_at_the_top(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    let mail = deliver_new(&store, 31, "Bart", "Quote");
    rec.events.try_send(Event::NewMail { account, mail: vec![mail.clone()] }).unwrap();
    cx.run_until_parked();
    let tag = cx.shown_system_notifications()[0].tag.to_string();
    store.delete_uids(mail.folder, &[31]).unwrap();
    view.update(cx, |v, _| v.list_scroll.0.borrow_mut().deferred_scroll_to_item = None);
    let scroll = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_from_notice(&tag, None, window, cx);
            // Read before the next frame uses it up.
            v.list_scroll.0.borrow().deferred_scroll_to_item.map(|d| d.item_index)
        })
    });
    assert_eq!(scroll, Some(0));
    view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("That mail was moved or deleted".into())));
}

/// Jeroen, Dec 2026: "We also need to add the ability to minimize… collapse the folder.
/// Because now you have certain folders in the mail that I don't really want to see."
#[gpui::test]
fn folders_and_accounts_close_and_open_and_that_is_remembered(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("layout.json");
    let (view, rec, cx) = open_with_layout(cx, store_with_folder_tree(), LayoutFile(Some(file.clone())));
    rec.take();
    let selected = |view: &Entity<MailView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |v, _| v.state.selected_folder.and_then(|id| v.state.folder(id)).map(|f| f.path.clone()))
    };
    assert_eq!(selected(&view, cx).as_deref(), Some("INBOX"));

    // The arrow of Jobs hides Old; the folder itself stays and now counts Old's unread mail.
    click(cx, "folder-toggle-INBOX/Jobs");
    assert_eq!(drawn(cx, &["folder-INBOX/Jobs", "folder-INBOX/Jobs/Old"]), ["folder-INBOX/Jobs"]);
    assert_eq!(selected(&view, cx).as_deref(), Some("INBOX"), "the arrow does not select the folder");
    let jobs = view.read_with(cx, |v, _| {
        let tree = &v.state.accounts[0];
        let lines =
            crate::sidebar::folder_lines("me@example.com", &tree.folders, &v.state.collapsed, &v.state.hidden, false);
        lines.iter().find(|l| l.folder.path == "INBOX/Jobs").map(|l| (l.unread, l.total)).unwrap()
    });
    assert_eq!(jobs, (5, 6), "1 of its own and 4 inside");

    // The arrow of the Inbox hides every level under it. Alt+↓ walks over what is on screen.
    click(cx, "folder-toggle-INBOX");
    assert_eq!(drawn(cx, &["folder-INBOX", "folder-INBOX/Jobs", "folder-Sent"]), ["folder-INBOX", "folder-Sent"]);
    cx.simulate_keystrokes("alt-down");
    assert_eq!(selected(&view, cx).as_deref(), Some("Sent"));

    // A click on the account's name closes the whole account and shows its numbers.
    click(cx, "account-1");
    assert_eq!(drawn(cx, &["folder-INBOX", "folder-Sent", "folder-Trash", "folder-Work"]), ["folder-Work"]);
    assert_eq!(drawn(cx, &["account-unread-1", "account-unread-2"]), ["account-unread-1"]);
    assert!(view.read_with(cx, |v, _| v.form.is_none()), "the name no longer opens the account window");
    cx.simulate_keystrokes("alt-up alt-down alt-down");
    assert_eq!(selected(&view, cx).as_deref(), Some("Work"), "the keys skip a closed account");
    assert!(rec.take().is_empty(), "nothing of this goes to the mail server");

    // It is written down at once...
    let saved = saved_folder_list(&view, cx).collapsed;
    assert!(saved.account_closed("me@example.com"));
    assert!(saved.folder_closed("me@example.com", "INBOX") && saved.folder_closed("me@example.com", "INBOX/Jobs"));
    assert!(!saved.account_closed("work@example.com"));

    // ...and opening the account again brings the folders back as they were: Inbox still closed.
    click(cx, "account-1");
    assert_eq!(drawn(cx, &["folder-INBOX", "folder-INBOX/Jobs", "folder-Sent"]), ["folder-INBOX", "folder-Sent"]);
    click(cx, "folder-toggle-INBOX");
    assert_eq!(drawn(cx, &["folder-INBOX/Jobs", "folder-INBOX/Jobs/Old"]), ["folder-INBOX/Jobs"]);
    assert!(!saved_folder_list(&view, cx).collapsed.folder_closed("me@example.com", "INBOX"));
}

#[gpui::test]
fn after_a_restart_the_same_accounts_and_folders_are_closed(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("layout.json");
    let store = store_with_folder_tree();
    let mut prefs = FolderPrefs::default();
    prefs.collapsed.toggle_folder("me@example.com", "INBOX");
    prefs.collapsed.toggle_account("work@example.com");
    prefs.save(&store).unwrap();

    let (_view, _rec, cx) = open_with_layout(cx, store, LayoutFile(Some(file)));
    assert_eq!(
        drawn(cx, &["folder-INBOX", "folder-INBOX/Jobs", "folder-Sent", "folder-Work", "account-unread-2"]),
        ["folder-INBOX", "folder-Sent", "account-unread-2"]
    );
}

/// The account window moved from a click on the name to the small wheel and the "sign in" note.
#[gpui::test]
fn the_sign_in_note_and_the_wheel_open_the_account_window(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_folder_tree());
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    assert!(cx.debug_bounds("account-sign-in-1").is_none());
    rec.events.try_send(Event::SyncFailed { account, error: "bad password".into(), needs_sign_in: true }).unwrap();
    cx.run_until_parked();
    click(cx, "account-sign-in-1");
    assert!(view.read_with(cx, |v, _| v.form.is_some()));
    assert_eq!(drawn(cx, &["folder-INBOX"]), ["folder-INBOX"], "the account did not close by that click");
    cx.simulate_keystrokes("escape");
    assert!(view.read_with(cx, |v, _| v.form.is_none()));
    click(cx, "account-settings-2");
    assert!(view.read_with(cx, |v, _| v.form.is_some()));
}

/// The folders of the first account as they stand in the folder list.
fn folder_paths(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |v, _| v.state.accounts[0].folders.iter().map(|f| f.path.clone()).collect())
}

fn drag(cx: &mut VisualTestContext, from: &'static str, to: &'static str) {
    let (start, end) = (center(cx, from), center(cx, to));
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(gpui::point(start.x + px(4.), start.y + px(6.)), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
}

/// Jeroen, Dec 2026: "we also need to be able to move around the order of which folders they are."
#[gpui::test]
fn a_folder_dragged_onto_one_next_to_it_takes_that_place_and_that_is_remembered(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("layout.json");
    let (view, rec, cx) = open_with_layout(cx, store_with_folder_tree(), LayoutFile(Some(file.clone())));
    rec.take();
    assert_eq!(folder_paths(&view, cx), ["INBOX", "INBOX/Jobs", "INBOX/Jobs/Old", "Sent", "Trash"]);

    // Trash up onto the Inbox: Trash is first, the Inbox keeps its subfolders under it.
    drag(cx, "folder-Trash", "folder-INBOX");
    assert_eq!(folder_paths(&view, cx), ["Trash", "INBOX", "INBOX/Jobs", "INBOX/Jobs/Old", "Sent"]);
    let top = |cx: &mut VisualTestContext, s: &'static str| f32::from(cx.debug_bounds(s).unwrap().top());
    assert!(top(cx, "folder-Trash") < top(cx, "folder-INBOX"), "and it is drawn that way");
    // The Inbox down onto Sent: it lands behind Sent.
    drag(cx, "folder-INBOX", "folder-Sent");
    assert_eq!(folder_paths(&view, cx), ["Trash", "Sent", "INBOX", "INBOX/Jobs", "INBOX/Jobs/Old"]);

    // Onto a folder that sits somewhere else nothing happens: that would be moving it on the server.
    drag(cx, "folder-Sent", "folder-INBOX/Jobs");
    drag(cx, "folder-INBOX/Jobs", "folder-Work");
    assert_eq!(folder_paths(&view, cx), ["Trash", "Sent", "INBOX", "INBOX/Jobs", "INBOX/Jobs/Old"]);
    let selected =
        view.read_with(cx, |v, _| v.state.selected_folder.and_then(|id| v.state.folder(id)).map(|f| f.path.clone()));
    assert_eq!(selected.as_deref(), Some("INBOX"), "dragging selects nothing");
    assert!(rec.take().is_empty(), "the order is Rustle's own: nothing goes to the mail server");

    // Written down at once, and a sync keeps it.
    let saved = saved_folder_list(&view, cx).order;
    assert_eq!(
        saved.folders.get("me@example.com\n").map(Vec::as_slice),
        Some(&["Trash".to_string(), "Sent".into(), "INBOX".into()][..])
    );
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    rec.events.try_send(Event::SyncFinished { account, report: Default::default() }).unwrap();
    cx.run_until_parked();
    assert_eq!(folder_paths(&view, cx), ["Trash", "Sent", "INBOX", "INBOX/Jobs", "INBOX/Jobs/Old"]);
}

#[gpui::test]
fn the_folder_order_is_the_same_after_a_restart_and_settings_bring_the_standard_back(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("layout.json");
    let store = store_with_folder_tree();
    let mut prefs = FolderPrefs::default();
    prefs.order.folders.insert("me@example.com\n".into(), vec!["Sent".into(), "Trash".into(), "INBOX".into()]);
    prefs.save(&store).unwrap();
    let (view, _rec, cx) = open_with_layout(cx, store, LayoutFile(Some(file)));
    assert_eq!(folder_paths(&view, cx), ["Sent", "Trash", "INBOX", "INBOX/Jobs", "INBOX/Jobs/Old"]);

    open_settings_dialog(&view, cx);
    assert!(cx.debug_bounds("folder-order-is-standard").is_none());
    pick(cx, "folder-order-standard");
    assert_eq!(folder_paths(&view, cx), ["INBOX", "INBOX/Jobs", "INBOX/Jobs/Old", "Sent", "Trash"]);
    assert!(saved_folder_list(&view, cx).order.folders.is_empty());
    assert_eq!(drawn(cx, &["folder-order-standard", "folder-order-is-standard"]), ["folder-order-is-standard"]);
}

#[gpui::test]
fn right_click_moves_a_folder_one_place_up_or_down(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_folder_tree());
    rec.take();
    right_click(cx, "folder-INBOX");
    assert_eq!(drawn(cx, &["menu-folder-up", "menu-folder-down"]), ["menu-folder-down"], "the first cannot go up");
    pick(cx, "menu-folder-down");
    assert_eq!(folder_paths(&view, cx), ["Sent", "INBOX", "INBOX/Jobs", "INBOX/Jobs/Old", "Trash"]);
    right_click(cx, "folder-Trash");
    assert_eq!(drawn(cx, &["menu-folder-up", "menu-folder-down"]), ["menu-folder-up"], "the last cannot go down");
    pick(cx, "menu-folder-up");
    assert_eq!(folder_paths(&view, cx), ["Sent", "Trash", "INBOX", "INBOX/Jobs", "INBOX/Jobs/Old"]);
    // The only folder inside another has nowhere to go.
    right_click(cx, "folder-INBOX/Jobs");
    assert!(drawn(cx, &["menu-folder-up", "menu-folder-down"]).is_empty());
    assert!(rec.take().is_empty());
}

fn account_names(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |v, _| v.state.accounts.iter().map(|t| t.account.config.display_name.clone()).collect())
}

/// Jeroen, Dec 2026: "we also need to be able to move around which emails I want in which
/// orders. For example, if I want the Outlook email at the top, then I want to be able to do that."
#[gpui::test]
fn an_account_dragged_onto_another_takes_that_place_and_that_is_remembered(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("layout.json");
    let (view, rec, cx) = open_with_layout(cx, store_with_folder_tree(), LayoutFile(Some(file.clone())));
    rec.take();
    assert_eq!(account_names(&view, cx), ["Home", "Work mail"]);
    let tints = |view: &Entity<MailView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |v, _| {
            (v.account_tint(rustle_domain::AccountId(1)), v.account_tint(rustle_domain::AccountId(2)))
        })
    };
    let before = tints(&view, cx);

    drag(cx, "account-2", "account-1");
    assert_eq!(account_names(&view, cx), ["Work mail", "Home"]);
    let top = |cx: &mut VisualTestContext, s: &'static str| f32::from(cx.debug_bounds(s).unwrap().top());
    assert!(top(cx, "account-2") < top(cx, "account-1"), "and it is drawn that way");
    assert!(top(cx, "folder-Work") < top(cx, "folder-INBOX"), "its folders came along");
    assert_eq!(tints(&view, cx), before, "every account keeps its colour");
    assert_eq!(drawn(cx, &["folder-INBOX", "folder-Work"]).len(), 2, "a drag closes nothing");
    let selected =
        view.read_with(cx, |v, _| v.state.selected_folder.and_then(|id| v.state.folder(id)).map(|f| f.path.clone()));
    assert_eq!(selected.as_deref(), Some("INBOX"), "the open folder stays open");
    assert_eq!(saved_folder_list(&view, cx).order.accounts, ["work@example.com", "me@example.com"]);
    assert!(rec.take().is_empty());

    // A sync or a new folder reads the accounts again: the order stays.
    view.update(cx, |v, cx| {
        v.state.reload();
        cx.notify();
    });
    assert_eq!(account_names(&view, cx), ["Work mail", "Home"]);

    // Alt+↓ walks the list as it is on screen now: from Work down into Home.
    click(cx, "folder-Work");
    cx.simulate_keystrokes("alt-down");
    let selected =
        view.read_with(cx, |v, _| v.state.selected_folder.and_then(|id| v.state.folder(id)).map(|f| f.path.clone()));
    assert_eq!(selected.as_deref(), Some("INBOX"));
}

#[gpui::test]
fn the_account_order_survives_a_restart_and_the_menu_and_settings_change_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("layout.json");
    let store = store_with_folder_tree();
    let mut prefs = FolderPrefs::default();
    prefs.order.accounts = vec!["work@example.com".into(), "me@example.com".into()];
    prefs.save(&store).unwrap();
    let (view, _rec, cx) = open_with_layout(cx, store, LayoutFile(Some(file)));
    assert_eq!(account_names(&view, cx), ["Work mail", "Home"]);
    let selected =
        view.read_with(cx, |v, _| v.state.selected_folder.and_then(|id| v.state.folder(id)).map(|f| f.path.clone()));
    assert_eq!(selected.as_deref(), Some("Work"), "Rustle opens on the Inbox of the account on top");

    right_click(cx, "account-2");
    assert_eq!(drawn(cx, &["menu-account-up", "menu-account-down"]), ["menu-account-down"], "the first cannot go up");
    pick(cx, "menu-account-down");
    assert_eq!(account_names(&view, cx), ["Home", "Work mail"]);
    right_click(cx, "account-2");
    assert_eq!(drawn(cx, &["menu-account-up", "menu-account-down"]), ["menu-account-up"], "the last cannot go down");
    pick(cx, "menu-account-up");
    assert_eq!(account_names(&view, cx), ["Work mail", "Home"]);

    open_settings_dialog(&view, cx);
    pick(cx, "account-order-standard");
    assert_eq!(account_names(&view, cx), ["Home", "Work mail"]);
    assert!(saved_folder_list(&view, cx).order.accounts.is_empty());
    assert_eq!(drawn(cx, &["account-order-standard", "account-order-is-standard"]), ["account-order-is-standard"]);
}

/// Jeroen: folders can be hidden by choice, and Gmail's "All Mail" is hidden from the start.
#[gpui::test]
fn hidden_folders_leave_the_list_and_can_be_shown_again(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("layout.json");
    let store = store_with_folder_tree();
    store.upsert_folder(AccountId(2), "[Gmail]/All Mail", Some("/"), Some(FolderRole::All)).unwrap();
    let (view, rec, cx) = open_with_layout(cx, store, LayoutFile(Some(file.clone())));
    let folders = ["folder-INBOX/Jobs", "folder-INBOX/Jobs/Old", "folder-Sent", "folder-[Gmail]/All Mail"];
    assert_eq!(drawn(cx, &folders), ["folder-INBOX/Jobs", "folder-INBOX/Jobs/Old", "folder-Sent"]);

    right_click(cx, "folder-INBOX/Jobs");
    assert_eq!(drawn(cx, &["menu-hide-folder", "menu-show-folder"]), ["menu-hide-folder"]);
    pick(cx, "menu-hide-folder");
    assert_eq!(drawn(cx, &folders), ["folder-Sent"], "with what sits in it");
    click(cx, "folder-INBOX");
    cx.simulate_keystrokes("alt-down");
    let open =
        view.read_with(cx, |v, _| v.state.selected_folder.and_then(|f| v.state.folder(f)).map(|f| f.path.clone()));
    assert_eq!(open.as_deref(), Some("Sent"), "the folder keys skip it");
    let saved = saved_folder_list(&view, cx).hidden;
    assert!(saved.folders.contains("me@example.com\nINBOX/Jobs") && saved.shown.is_empty());

    // Shown for a while: a folder inside a hidden one offers neither, its parent is the one to show.
    right_click(cx, "account-1");
    pick(cx, "menu-reveal-hidden");
    right_click(cx, "folder-INBOX/Jobs/Old");
    assert!(drawn(cx, &["menu-hide-folder", "menu-show-folder"]).is_empty());
    cx.simulate_keystrokes("escape");
    right_click(cx, "account-1");
    pick(cx, "menu-reveal-hidden");

    // The account's menu shows them for a while, dimmed; one is put back for good.
    right_click(cx, "account-2");
    pick(cx, "menu-reveal-hidden");
    assert!(cx.debug_bounds("folder-[Gmail]/All Mail").is_some());
    right_click(cx, "folder-[Gmail]/All Mail");
    pick(cx, "menu-show-folder");
    right_click(cx, "account-2");
    pick(cx, "menu-reveal-hidden");
    assert!(cx.debug_bounds("folder-[Gmail]/All Mail").is_some(), "shown for good now");
    right_click(cx, "account-2");
    assert!(cx.debug_bounds("menu-reveal-hidden").is_none(), "nothing hidden in this account any more");
    cx.simulate_keystrokes("escape");
    assert!(rec.take().is_empty(), "nothing of this goes to the mail server");

    let saved = saved_folder_list(&view, cx).hidden;
    assert!(saved.shown.contains("work@example.com\n[Gmail]/All Mail"));
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    assert!(!text.contains("example.com"), "no addresses or folder names in layout.json: {text}");
}

#[gpui::test]
fn hidden_folders_stay_hidden_after_a_restart(cx: &mut TestAppContext) {
    let store = store_with_folder_tree();
    store.upsert_folder(AccountId(2), "[Gmail]/All Mail", Some("/"), Some(FolderRole::All)).unwrap();
    let mut prefs = FolderPrefs::default();
    prefs.hidden.folders.insert("me@example.com\nINBOX/Jobs".into());
    prefs.last_folder = Some(FolderKey { account: "me@example.com".into(), path: "INBOX/Jobs/Old".into() });
    prefs.save(&store).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (view, _rec, cx) = open_with_layout(cx, store, LayoutFile(Some(dir.path().join("layout.json"))));
    let folders = ["folder-INBOX", "folder-INBOX/Jobs", "folder-INBOX/Jobs/Old", "folder-[Gmail]/All Mail"];
    assert_eq!(drawn(cx, &folders), ["folder-INBOX"]);
    view.update(cx, |v, _| v.open_last_folder());
    let open =
        view.read_with(cx, |v, _| v.state.selected_folder.and_then(|f| v.state.folder(f)).map(|f| f.path.clone()));
    assert_eq!(open.as_deref(), Some("INBOX"), "the last folder is hidden now: not opened again");
}
