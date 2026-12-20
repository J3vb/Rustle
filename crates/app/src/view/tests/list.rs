//! The mail list and the window: clicks, resizing panes, keys, paging, problems, links.

use super::*;

#[gpui::test]
fn clicking_a_folder_and_a_message_selects_them(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let archive = center(cx, "folder-Archive/2026");
    cx.simulate_click(archive, Modifiers::none());
    view.read_with(cx, |v, _| {
        let f = v.state.folder(v.state.selected_folder.unwrap()).unwrap();
        assert_eq!(f.path, "Archive/2026");
        assert!(v.state.messages.is_empty());
    });

    let inbox = center(cx, "folder-INBOX");
    cx.simulate_click(inbox, Modifiers::none());
    let row = center(cx, "message-2");
    cx.simulate_click(row, Modifiers::none());
    view.read_with(cx, |v, _| assert_eq!(v.state.selected().unwrap().subject, "Subject 28"));
}

#[gpui::test]
fn dragging_the_sidebar_edge_resizes_it(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let before = view.read_with(cx, |v, _| v.layout.sidebar_w);
    let start = center(cx, "sidebar-handle");
    let end = gpui::point(start.x + px(80.), start.y);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(gpui::point(start.x + px(10.), start.y), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    let after = view.read_with(cx, |v, _| v.layout.sidebar_w);
    assert!((after - (before + 80.)).abs() < 4.0, "before {before}, after {after}");
    view.read_with(cx, |v, _| assert!(v.layout_dirty));
}

#[gpui::test]
fn dragging_the_list_edge_resizes_the_list(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let before = view.read_with(cx, |v, _| v.layout.list_w);
    let start = center(cx, "list-handle");
    let end = gpui::point(start.x - px(60.), start.y);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(gpui::point(start.x - px(10.), start.y), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    let after = view.read_with(cx, |v, _| v.layout.list_w);
    assert!((after - (before - 60.)).abs() < 4.0, "before {before}, after {after}");
}

#[gpui::test]
fn arrow_keys_move_through_messages_and_folders(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("down down");
    view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(1)));
    cx.simulate_keystrokes("up");
    view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(0)));
    cx.simulate_keystrokes("end");
    view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(29)));
    cx.simulate_keystrokes("home");
    view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(0)));
    cx.simulate_keystrokes("alt-down");
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.folder(v.state.selected_folder.unwrap()).unwrap().path, "Archive/2026");
    });
}

/// Review finding: only the newest 500 messages of a folder could be seen, and
/// mail older than the first sync window could not be fetched at all.
#[gpui::test]
fn the_end_of_the_list_shows_more_and_offers_older_mail(cx: &mut TestAppContext) {
    use crate::state::MESSAGE_PAGE;
    let store = store_with_mail();
    let acc = store.list_accounts().unwrap()[0].id;
    let inbox = store.list_folders(acc).unwrap()[0].id;
    let more: Vec<_> = (100..100 + MESSAGE_PAGE)
        .map(|uid| MessageHeaders {
            uid,
            subject: format!("Old {uid}"),
            from: None,
            to: vec![],
            cc: Vec::new(),
            date: uid as i64,
            flags: Flags::default(),
            size: 1,
            message_id_header: None,
            has_attachments: false,
            references: Vec::new(),
        })
        .collect();
    store.upsert_messages(inbox, &more).unwrap();
    store.set_older_on_server(inbox, 7).unwrap();
    let all = MESSAGE_PAGE as usize + 30;

    let (view, rec, cx) = open_with(cx, store);
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), MESSAGE_PAGE as usize));

    // Scrolling the row after the last message into view loads the next page.
    view.update(cx, |v, cx| {
        v.list_scroll.scroll_to_item(MESSAGE_PAGE as usize, ScrollStrategy::Top);
        cx.notify();
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), all);
        assert_eq!(v.state.footer(), ListFooter::OlderOnServer(7));
    });

    // At the very end, the last row asks the server for older mail.
    view.update(cx, |v, cx| {
        v.list_scroll.scroll_to_item(all, ScrollStrategy::Top);
        cx.notify();
    });
    cx.run_until_parked();
    let footer = center(cx, "list-footer");
    cx.simulate_click(footer, Modifiers::none());
    assert!(rec.take().contains(&Command::LoadOlder(inbox)));
    view.read_with(cx, |v, _| assert_eq!(v.state.footer(), ListFooter::LoadingOlder));
    cx.simulate_click(footer, Modifiers::none());
    assert!(!rec.take().contains(&Command::LoadOlder(inbox)), "one request at a time");
}

/// Architecture review: problems that a running sync hid are kept in a list
/// that opens from the status bar.
#[gpui::test]
fn problems_are_listed_from_the_status_bar(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("notices").is_none(), "nothing to show yet");
    view.update(cx, |v, cx| {
        let account = v.state.accounts[0].account.id;
        v.state.apply_event(&Event::SyncStarted { account });
        v.state.apply_event(&Event::SyncFailed { account, error: "server said no".into(), needs_sign_in: false });
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("notices-list").is_none());
    click(cx, "notices");
    assert!(cx.debug_bounds("notices-list").is_some(), "the list opens");
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.notices.unseen(), 0, "opening it marks them seen");
        assert!(v.state.notices.iter().next().unwrap().text.ends_with("server said no"));
    });
    click(cx, "notices-clear");
    assert!(cx.debug_bounds("notices").is_none() && cx.debug_bounds("notices-list").is_none());

    view.update(cx, |v, cx| {
        v.state.status = Status::Error("Could not open the link".into());
        cx.notify();
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.state.notices.len(), 1, "the view's own problems are listed too"));
}

/// Thunderbird comparison: N goes to the next unread mail, ? lists the keys.
#[gpui::test]
fn n_goes_to_the_next_unread_mail_and_question_mark_lists_the_keys(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.run_until_parked();
    let unread: Vec<usize> =
        view.read_with(cx, |v, _| (0..v.state.messages.len()).filter(|&i| !v.state.messages[i].flags.seen).collect());
    assert!(unread.len() >= 2, "the sample has unread mail");
    cx.simulate_keystrokes("n");
    view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(unread[0])));
    cx.simulate_keystrokes("n");
    view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(unread[1])));

    assert!(cx.debug_bounds("key-list").is_none());
    cx.simulate_keystrokes("?");
    assert!(cx.debug_bounds("key-list").is_some(), "? opens the key list");
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("key-list").is_none(), "Esc closes it");
    cx.simulate_keystrokes("f1");
    assert!(cx.debug_bounds("key-list").is_some());
}

/// Every key of the main window says what it does in the key list.
#[test]
fn every_key_is_in_the_key_list() {
    let names: Vec<&str> = keys::WHAT_KEYS_DO.iter().map(|(n, _)| *n).collect();
    for b in key_bindings() {
        let name = keys::short_name(b.action().name());
        assert!(names.contains(&name), "{name} has no line in WHAT_KEYS_DO");
    }
    let lines = keys::key_lines(&key_bindings());
    let next = lines.iter().find(|(_, what)| *what == "next message").unwrap();
    assert!(next.0.contains('J') || next.0.contains('j'), "{next:?}");
}

#[gpui::test]
fn window_renders_with_mail_and_selection(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), 30);
        assert_eq!(v.state.messages[0].subject, "Subject 30");
    });
    view.update(cx, |v, cx| {
        v.state.select_message(3);
        cx.notify();
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.state.selected().unwrap().subject, "Subject 27"));
}

/// Security review: the raw link text from the mail went to the shell.
#[test]
fn only_clean_web_links_are_opened() {
    assert_eq!(
        rustle_protocol::safelink::clean_web_address(" https://example.org/a b?q=\"x\" ").as_deref(),
        Some("https://example.org/a%20b?q=%22x%22")
    );
    assert_eq!(
        rustle_protocol::safelink::clean_web_address("HTTP://Example.org").as_deref(),
        Some("http://example.org/")
    );
    for bad in ["javascript:alert(1)", "file:///C:/x.exe", "https://", "ms-settings:", "\\\\host\\share", "not a link"]
    {
        assert_eq!(rustle_protocol::safelink::clean_web_address(bad), None, "{bad}");
    }
}

#[test]
fn initials_from_names_and_addresses() {
    assert_eq!(initials("Sarah Peeters"), "SP");
    assert_eq!(initials("anna@example.be"), "AE");
    assert_eq!(initials(""), "?");
}

#[gpui::test]
fn activity_panel_toggles(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.read_with(cx, |v, _| assert!(!v.layout.show_activity));
    cx.simulate_keystrokes("ctrl-`");
    view.read_with(cx, |v, _| assert!(v.layout.show_activity));
    assert!(cx.debug_bounds("activity-handle").is_some());
}

#[gpui::test]
fn a_list_error_takes_precedence_over_the_older_mail_footer(cx: &mut TestAppContext) {
    let (store, inbox, ..) = store_with_archive_and_junk();
    store.set_older_on_server(inbox, 7).unwrap();
    let (view, _rec, cx) = open_with(cx, store);
    view.update(cx, |v, cx| {
        assert_eq!(v.state.footer(), ListFooter::OlderOnServer(7));
        v.state.list_failed(rustle_storage::StoreError::Io("offline".into()));
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("list-load-error").is_some());
    view.update(cx, |v, cx| {
        assert!(v.state.load_older().is_empty());
        v.state.reload();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("list-load-error").is_none());
    view.read_with(cx, |v, _| assert_eq!(v.state.footer(), ListFooter::OlderOnServer(7)));
}
