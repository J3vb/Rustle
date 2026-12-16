//! Sorting the mail list by a click on the name of a column (see `view/columns_row.rs`;
//! the order itself is the quick filter's: `state/quick.rs`, `storage/src/listing.rs`).

use super::*;
use crate::columns::ListColumns;
use rustle_storage::{ListOrder, SortBy};

fn subjects(view: &Entity<MailView>, cx: &mut VisualTestContext, rows: usize) -> Vec<String> {
    view.read_with(cx, |v, _| v.state.messages.iter().take(rows).map(|m| m.subject.clone()).collect())
}

fn order(view: &Entity<MailView>, cx: &mut VisualTestContext) -> (SortBy, bool) {
    view.read_with(cx, |v, _| (v.state.list_order().by, v.state.list_order().ascending))
}

/// A big window with a list 900 wide that shows every column.
fn open_wide(cx: &mut TestAppContext, store: Store) -> (Entity<MailView>, &mut VisualTestContext) {
    let (view, _rec, cx) = open_with(cx, store);
    cx.simulate_resize(gpui::size(px(1900.), px(700.)));
    view.update(cx, |v, cx| {
        v.layout.list_w = 900.;
        v.layout.columns = ListColumns {
            flag: true,
            files: true,
            to: true,
            who: true,
            read: true,
            junk: true,
            size: true,
            ..ListColumns::default()
        };
        cx.notify();
    });
    cx.run_until_parked();
    (view, cx)
}

/// Jeroen: "need to add more columns like these so you can sort on them".
#[gpui::test]
fn a_click_on_a_column_name_sorts_and_a_second_click_turns_it_around(cx: &mut TestAppContext) {
    let (view, cx) = open_wide(cx, store_with_mail());
    assert_eq!(subjects(&view, cx, 2), ["Subject 30", "Subject 29"], "newest first");
    assert_eq!(drawn(cx, &["column-sorted-up", "column-sorted-down"]), ["column-sorted-down"]);
    let date = bounds_of(cx, "column-date");
    assert!(date.contains(&center(cx, "column-sorted-down")), "the arrow is behind Date");

    // One click is one step: A to Z. (A click used to count twice.)
    click(cx, "column-subject");
    assert_eq!(order(&view, cx), (SortBy::Subject, true));
    assert_eq!(subjects(&view, cx, 3), ["Subject 1", "Subject 10", "Subject 11"]);
    assert_eq!(drawn(cx, &["column-sorted-up", "column-sorted-down"]), ["column-sorted-up"]);
    assert!(bounds_of(cx, "column-subject").contains(&center(cx, "column-sorted-up")));

    click(cx, "column-subject");
    assert_eq!(order(&view, cx), (SortBy::Subject, false));
    assert_eq!(subjects(&view, cx, 1), ["Subject 9"]);
    assert_eq!(drawn(cx, &["column-sorted-up", "column-sorted-down"]), ["column-sorted-down"]);
    let saved = view.read_with(cx, |v, _| v.settings.list_order);
    assert_eq!(saved, ListOrder { by: SortBy::Subject, ascending: false }, "remembered in the settings");

    // Date starts newest first; a second click shows the oldest first.
    click(cx, "column-date");
    assert_eq!(order(&view, cx), (SortBy::Date, false));
    assert_eq!(subjects(&view, cx, 1), ["Subject 30"]);
    click(cx, "column-date");
    assert_eq!(order(&view, cx), (SortBy::Date, true));
    assert_eq!(subjects(&view, cx, 1), ["Subject 1"]);
}

fn bounds_of(cx: &mut VisualTestContext, selector: &'static str) -> gpui::Bounds<gpui::Pixels> {
    cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} not drawn"))
}

#[gpui::test]
fn the_mark_columns_put_what_matters_first(cx: &mut TestAppContext) {
    // The oldest mail of the folder has a flag: sorted on the flag it comes first.
    let store = store_with_mail();
    let inbox = store.list_folders(store.list_accounts().unwrap()[0].id).unwrap()[0].id;
    let mut old = store_headers(1);
    old[0].uid = 40;
    old[0].subject = "Old and flagged".into();
    old[0].flags.flagged = true;
    store.upsert_messages(inbox, &old).unwrap();
    let (view, cx) = open_wide(cx, store);
    click(cx, "column-flag");
    assert_eq!(order(&view, cx), (SortBy::Flag, false));
    assert_eq!(subjects(&view, cx, 3), ["Old and flagged", "Subject 30", "Subject 29"]);
    assert!(bounds_of(cx, "column-flag").contains(&center(cx, "column-sorted-down")), "the flag lights up");
    click(cx, "column-flag");
    assert_eq!(subjects(&view, cx, 2), ["Subject 30", "Subject 29"], "mail without a flag first");

    // Unread first, newest first among them: the odd ones are unread.
    click(cx, "column-read");
    assert_eq!(order(&view, cx), (SortBy::Read, true));
    assert_eq!(subjects(&view, cx, 3), ["Subject 29", "Subject 27", "Subject 25"]);
    click(cx, "column-read");
    assert_eq!(subjects(&view, cx, 3), ["Subject 30", "Subject 28", "Subject 26"], "read mail first");

    for (name, by) in [
        ("column-files", SortBy::Files),
        ("column-from", SortBy::From),
        ("column-to", SortBy::To),
        ("column-who", SortBy::Who),
        ("column-size", SortBy::Size),
    ] {
        click(cx, name);
        assert_eq!(order(&view, cx), (by, by.starts_ascending()), "{name}");
        assert_eq!(view.read_with(cx, |v, _| v.state.messages.len()), 31);
    }
}

#[gpui::test]
fn junk_and_the_edge_of_a_column_do_not_sort(cx: &mut TestAppContext) {
    let (view, cx) = open_wide(cx, store_with_mail());
    click(cx, "column-junk");
    click(cx, "column-edge-from");
    assert_eq!(order(&view, cx), (SortBy::Date, false));

    // Dragging the edge makes the column wider and leaves the order alone.
    let before = view.read_with(cx, |v, _| v.layout.columns.from_w);
    let start = center(cx, "column-edge-from");
    let end = gpui::point(start.x + px(40.), start.y);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(gpui::point(start.x + px(6.), start.y), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.layout.columns.from_w) > before);
    assert_eq!(order(&view, cx), (SortBy::Date, false));
    assert_eq!(subjects(&view, cx, 1), ["Subject 30"]);
}

/// Search results come newest first: there a click on a name changes nothing and no
/// column shows an arrow.
#[gpui::test]
fn search_results_are_not_sorted_by_a_click(cx: &mut TestAppContext) {
    let (view, cx) = open_wide(cx, store_with_mail());
    click(cx, "column-subject");
    view.update(cx, |v, cx| {
        v.state.set_search("Subject");
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(drawn(cx, &["column-sorted-up", "column-sorted-down"]), [] as [&str; 0]);
    let found = subjects(&view, cx, 3);
    click(cx, "column-date");
    click(cx, "column-subject");
    assert_eq!(subjects(&view, cx, 3), found);
    assert_eq!(order(&view, cx), (SortBy::Subject, true), "the folder keeps its order for later");
}

/// Jeroen, 16 Dec: "All inboxes" sorts like a folder, by a click on a column name or
/// a sort chip, and the order is the same one the folders use.
#[gpui::test]
fn all_inboxes_is_sorted_like_a_folder(cx: &mut TestAppContext) {
    let (view, cx) = open_wide(cx, store_with_folder_tree());
    click(cx, "all-inboxes");
    assert_eq!(subjects(&view, cx, 4), ["Deleted 3", "Deleted 2", "Deleted 1", "Deleted 1"]);
    assert_eq!(drawn(cx, &["column-sorted-down"]), ["column-sorted-down"], "newest first, shown on Date");
    click(cx, "column-subject");
    assert_eq!(drawn(cx, &["column-sorted-up"]), ["column-sorted-up"]);
    assert_eq!(subjects(&view, cx, 4), ["Deleted 1", "Deleted 1", "Deleted 2", "Deleted 3"]);
    assert_eq!(order(&view, cx), (SortBy::Subject, true));
    assert!(view.read_with(cx, |v, _| v.state.all_inboxes), "still All inboxes");
    click(cx, "sort-date");
    assert_eq!(subjects(&view, cx, 1), ["Deleted 3"]);
    click(cx, "column-subject");
    click(cx, "folder-INBOX");
    assert_eq!(drawn(cx, &["column-sorted-up"]), ["column-sorted-up"], "a folder keeps the same order");
}

/// The choice of columns and the order are two things: "Restore default columns"
/// leaves the order, and a column that is switched off can still be sorted on.
#[gpui::test]
fn the_order_stays_when_its_column_is_switched_off(cx: &mut TestAppContext) {
    let (view, cx) = open_wide(cx, store_with_mail());
    click(cx, "column-size");
    click(cx, "choose-columns");
    click(cx, "menu-columns-default");
    assert!(cx.debug_bounds("column-size").is_none());
    assert_eq!(order(&view, cx), (SortBy::Size, true));
    assert_eq!(drawn(cx, &["column-sorted-up", "column-sorted-down"]), [] as [&str; 0]);
    // The quick filter bar still shows it and can put it back.
    click(cx, "sort-date");
    assert_eq!(order(&view, cx), (SortBy::Date, false));
}

/// Review: sorted on a column that the bar has no chip for (the flag, To...), nothing
/// said how the list was sorted once that column was not shown.
#[gpui::test]
fn the_bar_always_says_how_the_list_is_sorted(cx: &mut TestAppContext) {
    let (view, cx) = open_wide(cx, store_with_mail());
    assert!(cx.debug_bounds("sort-other").is_none());
    click(cx, "column-flag");
    assert!(cx.debug_bounds("sort-other").is_some(), "a chip for the flag order");
    click(cx, "choose-columns");
    click(cx, "menu-columns-default");
    assert!(cx.debug_bounds("column-flag").is_none() && cx.debug_bounds("sort-other").is_some());

    // The chip turns the order around like the others; another order takes it away.
    click(cx, "sort-other");
    assert_eq!(order(&view, cx), (SortBy::Flag, true));
    click(cx, "sort-subject");
    assert_eq!(order(&view, cx), (SortBy::Subject, true));
    assert!(cx.debug_bounds("sort-other").is_none());
}

/// Review: in a narrow name column the arrow was cut away with the end of the name.
#[gpui::test]
fn a_narrow_column_keeps_its_arrow(cx: &mut TestAppContext) {
    let (view, cx) = open_wide(cx, store_with_mail());
    view.update(cx, |v, cx| {
        v.layout.columns.set_width(Column::Who, crate::columns::MIN_NAME);
        cx.notify();
    });
    click(cx, "column-who");
    assert_eq!(order(&view, cx), (SortBy::Who, true));
    let (name, arrow) = (bounds_of(cx, "column-who"), bounds_of(cx, "column-sorted-up"));
    assert_eq!(name.size.width, px(crate::columns::MIN_NAME));
    assert!(arrow.size.width > px(0.) && arrow.left() >= name.left() && arrow.right() <= name.right(), "{arrow:?}");
}
