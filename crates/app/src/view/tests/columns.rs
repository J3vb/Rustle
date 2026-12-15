//! The columns of the mail list and the row with their names (see `view/columns_row.rs`).

use super::*;
use crate::columns::{ListColumns, MIN_NAME};

fn left(cx: &mut VisualTestContext, selector: &'static str) -> f32 {
    f32::from(cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} not drawn")).left())
}

fn right(cx: &mut VisualTestContext, selector: &'static str) -> f32 {
    f32::from(cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} not drawn")).right())
}

fn width(cx: &mut VisualTestContext, selector: &'static str) -> f32 {
    f32::from(cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} not drawn")).size.width)
}

const NAMES: [&str; 5] = ["column-from", "column-to", "column-subject", "column-size", "column-date"];
const CELLS: [&str; 4] = ["from-0", "to-0", "size-0", "date-0"];

/// Jeroen: "for the emails in the folder that you're looking at, I also want to be able
/// to add sections for from who is the mail, what is the subject, and other nice to
/// have features there."
#[gpui::test]
fn the_list_has_a_row_with_the_names_of_its_columns(cx: &mut TestAppContext) {
    let (_view, _rec, cx) = open_with(cx, store_with_mail());
    assert_eq!(drawn(cx, &NAMES), ["column-from", "column-subject", "column-date"]);
    assert_eq!(drawn(cx, &CELLS), ["from-0", "date-0"]);

    // Every name stands above its column.
    assert_eq!(left(cx, "column-from"), left(cx, "from-0"));
    assert_eq!(width(cx, "column-from"), width(cx, "from-0"));
    assert_eq!(right(cx, "column-date"), right(cx, "date-0"));
    assert!(left(cx, "column-subject") > right(cx, "column-from"));
    assert!(right(cx, "column-subject") < left(cx, "column-date"));

    // The row sits between the title of the folder and the first mail.
    let (names, first) = (cx.debug_bounds("list-columns").unwrap(), cx.debug_bounds("message-0").unwrap());
    assert_eq!(names.bottom(), first.top());
    assert_eq!(names.size.width, first.size.width);
}

#[gpui::test]
fn the_button_chooses_the_columns_and_the_choice_is_remembered(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("layout.json");
    let (view, rec, cx) = open_with_layout(cx, store_with_mail(), LayoutFile(Some(file.clone())));
    rec.take();

    click(cx, "choose-columns");
    let lines = ["menu-column-from", "menu-column-to", "menu-column-size", "menu-column-date"];
    assert_eq!(drawn(cx, &lines), lines);
    let marks = ["menu-column-from-on", "menu-column-to-on", "menu-column-size-on", "menu-column-date-on"];
    assert_eq!(drawn(cx, &marks), ["menu-column-from-on", "menu-column-date-on"], "what is shown has a check mark");

    click(cx, "menu-column-to");
    assert!(cx.debug_bounds("context-menu").is_none(), "the menu closes after a choice");
    assert_eq!(drawn(cx, &CELLS), ["from-0", "to-0", "date-0"]);
    assert_eq!(left(cx, "column-to"), left(cx, "to-0"));
    assert!(left(cx, "to-0") > right(cx, "from-0"), "To comes after From");
    assert!(left(cx, "column-subject") > right(cx, "column-to"));

    click(cx, "choose-columns");
    click(cx, "menu-column-size");
    assert_eq!(drawn(cx, &CELLS), CELLS);
    assert_eq!(right(cx, "column-size"), right(cx, "size-0"));
    assert!(right(cx, "size-0") < left(cx, "date-0"), "Size stands before Date");

    click(cx, "choose-columns");
    click(cx, "menu-column-from");
    click(cx, "choose-columns");
    click(cx, "menu-column-date");
    assert_eq!(drawn(cx, &NAMES), ["column-to", "column-subject", "column-size"]);
    assert_eq!(drawn(cx, &CELLS), ["to-0", "size-0"]);
    assert!(rec.take().is_empty(), "choosing columns asks nothing of the mail server");

    // The choice is written by the same timer that saves the pane sizes.
    cx.executor().advance_clock(Duration::from_millis(900));
    cx.run_until_parked();
    let saved = Layout::load(&file).columns;
    assert_eq!(saved, ListColumns { from: false, to: true, size: true, date: false, ..ListColumns::default() });
    assert_eq!(view.read_with(cx, |v, _| v.layout.columns.clone()), saved);
}

#[gpui::test]
fn after_a_restart_the_same_columns_are_shown(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("layout.json");
    let layout = Layout {
        columns: ListColumns { to: true, date: false, from_w: 180., ..Default::default() },
        ..Default::default()
    };
    layout.save(&file);
    let (_view, _rec, cx) = open_with_layout(cx, store_with_mail(), LayoutFile(Some(file)));
    assert_eq!(drawn(cx, &CELLS), ["from-0", "to-0"]);
    assert_eq!(width(cx, "from-0"), 180.);
}

#[gpui::test]
fn a_right_click_on_the_names_opens_the_same_menu(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    right_click(cx, "column-subject");
    assert!(cx.debug_bounds("menu-column-size").is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("context-menu").is_none());
    assert_eq!(view.read_with(cx, |v, _| v.layout.columns.clone()), ListColumns::default(), "Esc changes nothing");
}

/// A big window with a list 800 wide: room for every column at its own width.
fn open_wide(cx: &mut TestAppContext) -> (Entity<MailView>, crate::link::Recorder, &mut VisualTestContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_resize(gpui::size(px(1900.), px(700.)));
    view.update(cx, |v, cx| {
        v.layout.list_w = 800.;
        cx.notify();
    });
    cx.run_until_parked();
    (view, rec, cx)
}

fn drag_edge(cx: &mut VisualTestContext, edge: &'static str, by: f32) {
    let start = center(cx, edge);
    let end = gpui::point(start.x + px(by), start.y);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(gpui::point(start.x + px(by.signum() * 6.), start.y), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
}

#[gpui::test]
fn dragging_the_edge_of_a_name_column_changes_its_width(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_wide(cx);
    click(cx, "choose-columns");
    click(cx, "menu-column-to");
    let before = width(cx, "from-0");
    assert_eq!(before, 116.);

    drag_edge(cx, "column-edge-from", 50.);
    let after = width(cx, "from-0");
    assert!((after - (before + 50.)).abs() <= 1., "From grew by 50: {after}");
    assert_eq!(width(cx, "column-from"), after, "the name follows its column");
    assert_eq!(left(cx, "column-to"), left(cx, "to-0"), "To moved along");
    assert_eq!(width(cx, "to-0"), 116., "and kept its own width");
    assert!(view.read_with(cx, |v, _| v.layout_dirty), "the new width is saved with the pane sizes");

    drag_edge(cx, "column-edge-to", 40.);
    assert!((width(cx, "to-0") - 156.).abs() <= 1.);
    assert_eq!(width(cx, "from-0"), after, "From is not touched by To's edge");

    // Never narrower than a few letters.
    drag_edge(cx, "column-edge-from", -400.);
    assert_eq!(width(cx, "from-0"), MIN_NAME);
}

/// A narrow list: the names give way first, the subject and the date stay.
#[gpui::test]
fn in_a_narrow_list_the_subject_keeps_its_room(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_wide(cx);
    view.update(cx, |v, cx| {
        v.layout.columns = ListColumns {
            from: true,
            to: true,
            size: true,
            date: true,
            from_w: 200.,
            to_w: 200.,
            ..ListColumns::default()
        };
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(drawn(cx, &CELLS), CELLS);
    assert_eq!(width(cx, "from-0"), 200.);

    cx.simulate_resize(gpui::size(px(760.), px(700.)));
    cx.run_until_parked();
    let row = cx.debug_bounds("message-0").unwrap();
    let shown = drawn(cx, &CELLS);
    assert!(shown.contains(&"from-0") && shown.len() < 4, "something had to go: {shown:?}");
    assert!(width(cx, "from-0") < 200., "From shrank");
    assert!(width(cx, "column-subject") >= 59., "the subject keeps its room");
    for cell in shown {
        assert!(right(cx, cell) <= f32::from(row.right()), "{cell} is inside the row");
    }
    assert_eq!(
        view.read_with(cx, |v, _| v.layout.columns.from_w),
        200.,
        "the chosen width comes back in a wide window"
    );
}

#[gpui::test]
fn the_columns_grow_with_the_text_size(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_resize(gpui::size(px(1900.), px(700.)));
    view.update(cx, |v, cx| {
        let mut settings = v.settings.clone();
        settings.text_size = crate::settings::TextSize::Large;
        v.apply_settings(settings, cx);
    });
    cx.run_until_parked();
    let scale = view.read_with(cx, |v, _| v.text_scale());
    assert!(scale > 1.);
    assert!((width(cx, "from-0") - 116. * scale).abs() < 0.01);
    assert_eq!(left(cx, "column-from"), left(cx, "from-0"));
    assert_eq!(right(cx, "column-date"), right(cx, "date-0"));
}

/// Review: in a list too narrow for the chosen widths, a touch of the edge saved the
/// narrow width for good.
#[gpui::test]
fn a_drag_in_a_list_too_narrow_for_the_names_keeps_the_chosen_widths(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    let chosen = ListColumns {
        from: true,
        to: true,
        size: false,
        date: true,
        from_w: 200.,
        to_w: 200.,
        ..ListColumns::default()
    };
    view.update(cx, |v, cx| {
        v.layout.columns = chosen.clone();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(width(cx, "from-0") < 200., "the list of 470 has no room for two names of 200");
    drag_edge(cx, "column-edge-from", 2.);
    drag_edge(cx, "column-edge-to", -30.);
    assert_eq!(view.read_with(cx, |v, _| v.layout.columns.clone()), chosen);
}

/// Review: an edge dragged too far right made the names shrink; after that the edge
/// did nothing any more, also on the way back, and the too-wide width was saved.
#[gpui::test]
fn an_edge_dragged_too_far_stops_where_the_list_ends_and_can_go_back(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    let list_w = view.read_with(cx, |v, _| v.fitted.1);
    let subject_before = width(cx, "column-subject");
    assert!(subject_before > 100., "{subject_before}");

    // One drag: far to the right, then back to 30 more than at the start.
    let start = center(cx, "column-edge-from");
    let at = |by: f32| gpui::point(start.x + px(by), start.y);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(at(6.), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(at(300.), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let widest = width(cx, "from-0");
    assert!(widest > 116. && widest < 116. + 300., "From stops before the list ends: {widest}");
    assert!(width(cx, "column-subject") >= 59., "the subject keeps its room");
    assert_eq!(width(cx, "column-date"), 64.);
    view.read_with(cx, |v, _| {
        assert_eq!(v.layout.columns.from_w, widest, "what is saved is what is drawn");
        assert!(!v.layout.columns.names_are_shrunk(&v.layout.columns.fit(list_w, 1.), 1.));
    });

    cx.simulate_mouse_move(at(30.), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(at(30.), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!((width(cx, "from-0") - 146.).abs() <= 1., "the edge follows the mouse back: {}", width(cx, "from-0"));

    // And a new drag still works.
    drag_edge(cx, "column-edge-from", -20.);
    assert!((width(cx, "from-0") - 126.).abs() <= 1.);
}

/// Review: with From switched off, a narrow list with Large text showed no person at all.
#[gpui::test]
fn with_only_to_chosen_a_narrow_list_keeps_it(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| {
        let mut settings = v.settings.clone();
        settings.text_size = crate::settings::TextSize::Large;
        v.apply_settings(settings, cx);
        v.layout.columns = ListColumns { from: false, to: true, size: true, date: true, ..ListColumns::default() };
        v.layout.list_w = crate::layout::MIN_LIST;
        cx.notify();
    });
    cx.run_until_parked();
    let scale = view.read_with(cx, |v, _| v.text_scale());
    assert!(cx.debug_bounds("column-from").is_none());
    assert!(cx.debug_bounds("column-to").is_some(), "To stays");
    assert!(width(cx, "column-to") >= MIN_NAME * scale - 0.01);
    assert_eq!(width(cx, "to-0"), width(cx, "column-to"));
    assert!((width(cx, "column-date") - 64. * scale).abs() < 0.01);
}

/// Review: the older mails of an open conversation did not line up under the names.
#[gpui::test]
fn the_rows_of_an_open_conversation_stay_in_line(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_conversation());
    cx.simulate_resize(gpui::size(px(1900.), px(700.)));
    view.update(cx, |v, cx| {
        v.layout.list_w = 800.;
        v.layout.columns = ListColumns { to: true, size: true, ..ListColumns::default() };
        cx.notify();
    });
    cx.run_until_parked();
    click(cx, "thread-arrow-0");
    assert_eq!(view.read_with(cx, |v, _| v.state.thread_row(1)), ThreadRow::Member);

    assert!(left(cx, "from-1") > left(cx, "from-0"), "an older mail starts a step to the right");
    assert_eq!(right(cx, "from-1"), right(cx, "from-0"), "and its name ends where the others end");
    assert_eq!(left(cx, "to-1"), left(cx, "to-0"));
    assert_eq!(left(cx, "to-1"), left(cx, "column-to"), "To stands under its name");
    assert_eq!(right(cx, "size-1"), right(cx, "column-size"));
    assert_eq!(right(cx, "date-1"), right(cx, "column-date"));

    // Without From, the To column is the one that starts later.
    click(cx, "choose-columns");
    click(cx, "menu-column-from");
    assert!(left(cx, "to-1") > left(cx, "to-0"));
    assert_eq!(right(cx, "to-1"), right(cx, "to-0"));
}

/// Review: the tip of the columns button must not pass for the tip of a mail button.
#[gpui::test]
fn the_columns_button_has_its_own_tip(cx: &mut TestAppContext) {
    let (_view, _rec, cx) = open_with(cx, store_with_mail());
    let button = center(cx, "choose-columns");
    cx.simulate_mouse_move(button, None, Modifiers::none());
    cx.executor().advance_clock(Duration::from_millis(1200));
    cx.run_until_parked();
    assert!(cx.debug_bounds("action-tip").is_none());
}
