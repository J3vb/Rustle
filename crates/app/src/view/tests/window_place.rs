//! The main window opens on the folder that was open, and its place is saved (see `view/window_place.rs`).

use super::*;
use crate::folder_prefs::{FolderKey, FolderPrefs};
use crate::window_place::WindowPlace;

fn open_path(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |v, _| v.state.selected_folder.and_then(|id| v.state.folder(id)).map(|f| f.path.clone()))
}

fn saved_after_a_moment(file: &std::path::Path, cx: &mut VisualTestContext) -> Layout {
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    Layout::load(file)
}

/// Thunderbird comparison, Dec 2026: Rustle always started on the Inbox of the first account.
#[gpui::test]
fn the_folder_that_was_open_opens_again_after_a_restart(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("layout.json");
    let (view, _rec, cx) = open_with_layout(cx, store_with_folder_tree(), LayoutFile(Some(file.clone())));
    click(cx, "folder-Sent");
    assert_eq!(open_path(&view, cx).as_deref(), Some("Sent"));
    click(cx, "folder-toggle-INBOX");
    view.update(cx, |v, _| v.window_moved(Some(WindowPlace { x: 1.0, y: 2.0, w: 900.0, h: 600.0, maximized: false })));
    saved_after_a_moment(&file, cx);
    let saved = saved_folder_list(&view, cx).last_folder;
    assert_eq!(saved, Some(FolderKey { account: "me@example.com".into(), path: "Sent".into() }));
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("\"window\""), "the layout was written: {text}");
    assert!(
        !text.contains("example.com") && !text.contains("Sent") && !text.contains("INBOX"),
        "names nothing: {text}"
    );

    // A restart: the same store, a new window.
    let store = view.read_with(cx, |v, _| v.state.store().clone());
    let (link, _rec) = EngineLink::recording();
    let again = cx.update(|_, cx| {
        cx.new(|cx| {
            let mut v = MailView::new(store, link, LogBuffer::new(50), LayoutFile(Some(file.clone())), cx);
            v.open_last_folder();
            v
        })
    });
    assert_eq!(open_path(&again, cx).as_deref(), Some("Sent"));
}

#[gpui::test]
fn a_folder_that_is_gone_leaves_the_inbox_open(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("layout.json");
    let store = store_with_folder_tree();
    let prefs = FolderPrefs {
        last_folder: Some(FolderKey { account: "me@example.com".into(), path: "Old projects".into() }),
        ..FolderPrefs::default()
    };
    prefs.save(&store).unwrap();
    let (view, _rec, cx) = open_with_layout(cx, store, LayoutFile(Some(file)));
    view.update(cx, |v, _| v.open_last_folder());
    assert_eq!(open_path(&view, cx).as_deref(), Some("INBOX"));
}

#[gpui::test]
fn a_moved_window_is_written_down(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("layout.json");
    let (view, _rec, cx) = open_with_layout(cx, store_with_folder_tree(), LayoutFile(Some(file.clone())));
    let place = WindowPlace { x: 40.0, y: 30.0, w: 1100.0, h: 700.0, maximized: true };
    view.update(cx, |v, _| {
        v.window_moved(None);
        v.window_moved(Some(place));
    });
    assert_eq!(saved_after_a_moment(&file, cx).window, Some(place));
}

#[gpui::test]
fn without_a_layout_file_no_folder_is_written_down(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with_layout(cx, store_with_folder_tree(), LayoutFile(None));
    click(cx, "folder-Sent");
    view.update(cx, |v, _| v.note_open_folder());
    view.read_with(cx, |v, _| assert!(v.last_folder.is_none()));
    assert_eq!(saved_folder_list(&view, cx), FolderPrefs::default());
}

/// Review, Dec 2026: a save that failed once was never tried again.
#[gpui::test]
fn a_folder_list_save_that_failed_is_tried_again(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("layout.json");
    let (view, _rec, cx) = open_with_layout(cx, store_with_folder_tree(), LayoutFile(Some(file)));
    // Far too big for the store: the save fails.
    let huge = "x".repeat(rustle_storage::UI_STATE_MAX);
    view.update(cx, |v, _| _ = v.state.collapsed.folders.insert(huge.clone()));
    click(cx, "folder-toggle-INBOX");
    assert!(!saved_folder_list(&view, cx).collapsed.folder_closed("me@example.com", "INBOX"), "not saved");
    // The timer does not hammer the store with it...
    view.update(cx, |v, _| v.save_layout_now());
    assert!(!saved_folder_list(&view, cx).collapsed.folder_closed("me@example.com", "INBOX"));
    // ...but once it fits again, closing the window saves it without another click.
    view.update(cx, |v, _| {
        v.state.collapsed.folders.remove(&huge);
        v.save_before_closing();
    });
    assert!(saved_folder_list(&view, cx).collapsed.folder_closed("me@example.com", "INBOX"));
}

#[gpui::test]
fn closing_writes_down_a_change_the_timer_has_not_saved_yet(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("layout.json");
    let (view, _rec, cx) = open_with_layout(cx, store_with_folder_tree(), LayoutFile(Some(file.clone())));
    click(cx, "folder-Sent");
    view.update(cx, |v, _| v.save_layout_now());
    assert_eq!(saved_folder_list(&view, cx).last_folder.map(|k| k.path).as_deref(), Some("Sent"));
}

#[gpui::test]
fn minimizing_interrupts_reading_until_a_full_interval_after_restore(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cache_for_reading(&view, cx, 1);
    click(cx, "message-1");
    view.read_with(cx, |v, _| assert!(v.read_timer.is_some()));
    cx.executor().advance_clock(READ_DELAY / 2);
    view.update(cx, |v, cx| v.set_minimized(true, cx));
    view.read_with(cx, |v, _| assert!(v.read_timer.is_none()));
    cx.run_until_parked();
    cx.executor().advance_clock(READ_DELAY);
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(!v.state.messages[1].flags.seen));
    view.update(cx, |v, cx| v.set_minimized(false, cx));
    cx.run_until_parked();
    cx.executor().advance_clock(READ_DELAY / 2);
    cx.run_until_parked();
    assert!(rec.take().iter().all(|cmd| !matches!(cmd, Command::SetFlags { .. })));
    cx.executor().advance_clock(READ_DELAY / 2);
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(v.state.messages[1].flags.seen));
}
