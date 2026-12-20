//! Filing mail: the move menu, several mails at once, the list header, dragging.

use super::*;

/// Test report: in a small window the reading pane vanished, buttons were cut
/// off, and the date column didn't line up because rows weren't full width.
#[gpui::test]
fn small_window_keeps_reading_pane_buttons_and_dates_visible(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_resize(gpui::size(px(820.), px(600.)));
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    let list_w = view.read_with(cx, |v, _| v.fitted.1);
    let reading = cx.debug_bounds("reading").expect("reading pane drawn");
    assert!(f32::from(reading.size.width) >= crate::layout::MIN_READING - 1.0, "{reading:?}");
    assert!(f32::from(reading.right()) <= 821.0);
    for ix in [0, 1] {
        let row = cx.debug_bounds(Box::leak(format!("message-{ix}").into_boxed_str())).expect("row drawn");
        let date = cx.debug_bounds(Box::leak(format!("date-{ix}").into_boxed_str())).expect("date drawn");
        assert!((f32::from(row.size.width) - list_w).abs() < 1.0, "row is as wide as the list");
        assert!(date.right() <= row.right(), "date fits in the row");
    }
    let d0 = cx.debug_bounds("date-0").unwrap();
    let d1 = cx.debug_bounds("date-1").unwrap();
    assert_eq!(d0.right(), d1.right(), "dates line up in one column");
    let actions = cx.debug_bounds("message-actions").expect("actions drawn");
    let delete = cx.debug_bounds("delete").expect("delete drawn");
    assert!(delete.right() <= actions.right() && delete.right() <= reading.right(), "delete button not cut off");
}

#[gpui::test]
fn move_menu_moves_to_the_chosen_folder(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("down m");
    view.read_with(cx, |v, _| assert!(v.move_menu));
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |v, _| assert!(!v.move_menu));
    let button = center(cx, "move");
    cx.simulate_click(button, Modifiers::none());
    let id = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    let archive = view.read_with(cx, |v, _| v.state.move_targets()[0].id);
    let target = center(cx, "move-to-Archive/2026");
    cx.simulate_click(target, Modifiers::none());
    assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: vec![id], to: archive }]);
    view.read_with(cx, |v, _| {
        assert!(!v.move_menu);
        assert_eq!(v.state.messages.len(), 29);
    });
}

/// Review finding: only one message could be selected at a time.
#[gpui::test]
fn several_messages_can_be_selected_and_handled_together(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    let first = center(cx, "message-0");
    let third = center(cx, "message-2");
    let fifth = center(cx, "message-4");
    cx.simulate_click(first, Modifiers::none());
    cx.simulate_click(third, Modifiers::control());
    view.read_with(cx, |v, _| assert_eq!(v.state.selection_len(), 2));
    cx.simulate_click(fifth, Modifiers::shift());
    view.read_with(cx, |v, _| assert_eq!(v.state.selection_len(), 3, "rows 3 to 5"));
    assert!(cx.debug_bounds("selection-count").is_some(), "the reading pane says how many are selected");
    assert!(cx.debug_bounds("reply").is_none(), "no reply for several messages");

    // Mark all three read with the button, then delete them with the key.
    rec.take();
    let chosen = view.read_with(cx, |v, _| v.state.selection());
    let button = center(cx, "toggle-read");
    cx.simulate_click(button, Modifiers::none());
    assert!(rec.take().iter().any(|c| matches!(c, Command::SetFlagsMany { messages, change }
            if *messages == chosen && change.seen == Some(true))));
    cx.simulate_keystrokes("delete");
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(chosen)]);
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), 27);
        assert_eq!(v.state.selection_len(), 1);
    });
}

#[gpui::test]
fn keyboard_selects_ranges_and_everything(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("down shift-down shift-down");
    view.read_with(cx, |v, _| assert_eq!(v.state.selection_len(), 3));
    cx.simulate_keystrokes("shift-up");
    view.read_with(cx, |v, _| assert_eq!(v.state.selection_len(), 2));
    cx.simulate_keystrokes("ctrl-a");
    view.read_with(cx, |v, _| assert_eq!(v.state.selection_len(), 30));
    // Ctrl+R does nothing while several are selected.
    cx.simulate_keystrokes("ctrl-r");
    assert!(compose_of(&view, cx).is_none());
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |v, _| assert_eq!(v.state.selection_len(), 1));

    // Move a range with the move list.
    cx.simulate_keystrokes("shift-down m");
    let chosen = view.read_with(cx, |v, _| v.state.selection());
    assert_eq!(chosen.len(), 2);
    let archive = view.read_with(cx, |v, _| v.state.move_targets()[0].id);
    let target = center(cx, "move-to-Archive/2026");
    cx.simulate_click(target, Modifiers::none());
    assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: chosen, to: archive }]);
}

#[gpui::test]
fn the_list_header_marks_all_read_and_empties_trash(cx: &mut TestAppContext) {
    let store = store_with_mail_and_trash();
    let acc = store.list_accounts().unwrap()[0].id;
    let folders = store.list_folders(acc).unwrap();
    let inbox = folders.iter().find(|f| f.role == Some(FolderRole::Inbox)).unwrap().id;
    let trash = folders.iter().find(|f| f.role == Some(FolderRole::Trash)).unwrap().id;
    store.upsert_messages(trash, &store_headers(3)).unwrap();
    let expected = Command::EmptyFolder(store.folder(trash).unwrap());
    let (view, rec, cx) = open_with(cx, store);
    assert!(cx.debug_bounds("empty-folder").is_none(), "the Inbox can't be emptied");

    let button = center(cx, "mark-all-read");
    cx.simulate_click(button, Modifiers::none());
    assert!(rec.take().contains(&Command::MarkFolderRead(inbox)));
    view.read_with(cx, |v, _| assert_eq!(v.state.total_unread(), 0));
    assert!(cx.debug_bounds("mark-all-read").is_none(), "nothing unread left");

    view.update(cx, |v, cx| {
        v.state.select_folder(trash);
        cx.notify();
    });
    cx.run_until_parked();
    let empty = center(cx, "empty-folder");
    cx.simulate_click(empty, Modifiers::none());
    assert!(!rec.take().contains(&expected), "the first click only asks");
    cx.simulate_click(empty, Modifiers::none());
    assert!(rec.take().contains(&expected));
    view.read_with(cx, |v, _| assert!(v.state.messages.is_empty()));
}

#[gpui::test]
fn dragging_one_of_several_selected_rows_moves_them_all(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let first = center(cx, "message-0");
    let second = center(cx, "message-1");
    cx.simulate_click(first, Modifiers::none());
    cx.simulate_click(second, Modifiers::control());
    let chosen = view.read_with(cx, |v, _| v.state.selection());
    let archive = view.read_with(cx, |v, _| v.state.move_targets()[0].id);
    let end = center(cx, "folder-Archive/2026");
    cx.simulate_mouse_down(second, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: chosen, to: archive }]);
}

#[gpui::test]
fn dragging_a_message_onto_a_folder_moves_it(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let id = view.read_with(cx, |v, _| v.state.messages[1].id);
    let start = center(cx, "message-1");
    let end = center(cx, "folder-Archive/2026");
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(gpui::point(start.x + px(10.), start.y + px(4.)), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    let archive = view.read_with(cx, |v, _| v.state.move_targets()[0].id);
    assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: vec![id], to: archive }]);
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), 29);
        assert!(v.state.messages.iter().all(|m| m.id != id));
    });
}
