//! The row of buttons above a mail (see `view/actions.rs`).

use super::*;
use crate::view::actions::Shape;

/// A window wide enough for every word, also on Windows, where the row has one button
/// more (Read aloud) than on Linux.
const WIDE: i32 = 2400;

const ALL: [&str; 12] = [
    "save-file",
    "reply",
    "reply-all",
    "forward",
    "toggle-read",
    "toggle-flag",
    "copy-text",
    "archive",
    "spam",
    "snooze",
    "move",
    "delete",
];

/// Open the first mail in a window `width` wide. The account has Archive and Junk
/// folders, so every button there is can be shown.
fn open_at(cx: &mut TestAppContext, width: f32) -> (Entity<MailView>, crate::link::Recorder, &mut VisualTestContext) {
    let (store, ..) = store_with_archive_and_junk();
    let (view, rec, cx) = open_with(cx, store);
    cx.simulate_resize(gpui::size(px(width), px(700.)));
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    rec.take();
    (view, rec, cx)
}

fn with_words(cx: &mut VisualTestContext) -> Vec<&'static str> {
    let words = [
        "save-file-words",
        "reply-words",
        "reply-all-words",
        "forward-words",
        "toggle-read-words",
        "toggle-flag-words",
        "copy-text-words",
        "archive-words",
        "spam-words",
        "snooze-words",
        "move-words",
        "delete-words",
    ];
    drawn(cx, &words)
}

/// Every button that is drawn is on the one line of the row, inside the reading pane.
fn assert_one_line(cx: &mut VisualTestContext, row: &'static str, buttons: &[&'static str]) {
    let pane = cx.debug_bounds("reading").expect("reading pane drawn");
    let row = cx.debug_bounds(row).expect("row drawn");
    assert!(row.left() >= pane.left() && row.right() <= pane.right(), "{row:?} in {pane:?}");
    let mut right = row.left();
    for name in buttons {
        let b = cx.debug_bounds(name).unwrap_or_else(|| panic!("{name} not drawn"));
        assert!(b.top() >= row.top() && b.bottom() <= row.bottom(), "{name} is on the line of the row");
        assert!(b.left() >= right, "{name} comes after the button before it");
        assert!(b.right() <= row.right(), "{name} is not cut off: {b:?} in {row:?}");
        assert!(f32::from(b.size.height) < 40., "{name} is one line high");
        right = b.right();
    }
}

/// Jeroen: "the options for reply, delete and forward ... grouped together a bit more
/// so they don't overflow to a new line if you squeeze down the window."
#[gpui::test]
fn in_a_wide_window_every_button_shows_its_icon_and_its_words(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_at(cx, WIDE as f32);
    view.read_with(cx, |v, _| assert_eq!(v.action_shape, Shape::Words(3)));
    assert_eq!(drawn(cx, &ALL), ALL);
    assert_eq!(with_words(cx).len(), 12);
    assert!(cx.debug_bounds("more-actions").is_none());
    assert_one_line(cx, "message-actions", &ALL);

    // The buttons of a group touch; between two groups there is a gap.
    let (reply, reply_all, forward, read) = (
        cx.debug_bounds("reply").unwrap(),
        cx.debug_bounds("reply-all").unwrap(),
        cx.debug_bounds("forward").unwrap(),
        cx.debug_bounds("toggle-read").unwrap(),
    );
    assert_eq!(reply.right(), reply_all.left());
    assert_eq!(reply_all.right(), forward.left());
    assert!(read.left() - forward.right() >= px(8.), "a gap before the next group");
}

#[gpui::test]
fn in_a_narrower_window_the_words_go_group_by_group_and_nothing_wraps(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_at(cx, WIDE as f32);
    let mut seen = vec![Shape::Words(3)];
    for width in (700..=WIDE).rev().step_by(20) {
        cx.simulate_resize(gpui::size(px(width as f32), px(700.)));
        cx.run_until_parked();
        let shape = view.read_with(cx, |v, _| v.action_shape);
        if seen.last() != Some(&shape) {
            seen.push(shape);
        }
        match shape {
            Shape::Words(worded) => {
                assert_one_line(cx, "message-actions", &ALL);
                let words = with_words(cx);
                let expected: &[&str] = match worded {
                    3 => &ALL,
                    2 => &["save-file", "reply", "reply-all", "forward", "archive", "spam", "snooze", "move", "delete"],
                    1 => &["save-file", "reply", "reply-all", "forward"],
                    _ => &[],
                };
                assert_eq!(words.len(), expected.len(), "at {width}: {words:?}");
                for name in expected {
                    assert!(words.iter().any(|w| w.strip_suffix("-words") == Some(name)), "{name} at {width}");
                }
            }
            Shape::Folded => {
                assert_one_line(
                    cx,
                    "message-actions",
                    &["save-file", "reply", "reply-all", "forward", "delete", "more-actions"],
                );
                assert!(with_words(cx).is_empty());
                assert!(
                    drawn(cx, &["toggle-read", "toggle-flag", "copy-text", "archive", "spam", "snooze", "move"])
                        .is_empty()
                );
            }
        }
    }
    assert_eq!(
        seen,
        [Shape::Words(3), Shape::Words(2), Shape::Words(1), Shape::Words(0), Shape::Folded],
        "every step is passed once, in this order"
    );
}

#[gpui::test]
fn in_the_narrowest_window_more_opens_everything_that_can_be_done(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_at(cx, 700.);
    view.read_with(cx, |v, _| assert_eq!(v.action_shape, Shape::Folded));
    let (store_id, archive) = view.read_with(cx, |v, _| (v.state.selected().unwrap().id, v.state.archive_target()));
    click(cx, "more-actions");
    let all = [
        "menu-reply",
        "menu-reply-all",
        "menu-forward",
        "menu-read",
        "menu-flag",
        "menu-archive",
        "menu-spam",
        "menu-move",
    ];
    assert_eq!(drawn(cx, &all), all);
    let (print, aloud) = view.read_with(cx, |v, _| (v.print_button().is_some(), v.read_aloud_button().is_some()));
    assert_eq!(cx.debug_bounds("menu-print").is_some(), print);
    assert_eq!(cx.debug_bounds("menu-read-aloud").is_some(), aloud);
    click(cx, "menu-archive");
    assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: vec![store_id], to: archive.unwrap() }]);

    // The buttons that stay do their work.
    let next = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    click(cx, "delete");
    click(cx, "delete-question-yes");
    undo_time_passes(cx);
    let sent = moves_and_deletes(&rec);
    assert_eq!(sent, vec![Command::Expunge(vec![next])], "this account has no Trash: it asks first");
}

#[gpui::test]
fn copy_text_is_in_the_menu_of_an_open_mail(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_resize(gpui::size(px(700.), px(700.)));
    click(cx, "message-1");
    click(cx, "more-actions");
    assert!(cx.debug_bounds("menu-copy-text").is_none(), "no text yet: nothing to copy");
    cx.simulate_keystrokes("escape");

    open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
    click(cx, "more-actions");
    click(cx, "menu-copy-text");
    assert_eq!(clipboard(cx).as_deref(), Some("Hello Jeroen,\n\nSee attached."));
}

#[gpui::test]
fn the_buttons_do_what_they_did_before(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_at(cx, WIDE as f32);
    let id = view.read_with(cx, |v, _| v.state.selected().unwrap().id);

    click(cx, "toggle-flag");
    assert!(view.read_with(cx, |v, _| v.state.selected().unwrap().flags.flagged));
    assert!(
        rec.take().iter().any(|c| matches!(c, Command::SetFlags { .. } | Command::SetFlagsMany { .. })),
        "the flag is sent to the server"
    );
    let groups = view.read_with(cx, |v, _| v.action_groups());
    let flag = groups.iter().flat_map(|g| &g.buttons).find(|b| b.name == "toggle-flag").unwrap();
    assert_eq!((flag.label, flag.lit), ("Unflag", true), "a flagged mail has a lit flag");
    assert_eq!(flag.icon, crate::icons::Icon::FlagOn, "and it is filled");

    click(cx, "move");
    assert!(view.read_with(cx, |v, _| v.move_menu));
    click(cx, "move");
    assert!(!view.read_with(cx, |v, _| v.move_menu));

    view.read_with(cx, |v, _| v.state.store().save_body(id, RAW_WITH_ATTACHMENT).unwrap());
    click(cx, "forward");
    assert!(view.read_with(cx, |v, _| v.compose.is_some()), "Forward opens the writing window");
}

#[gpui::test]
fn the_buttons_have_the_colours_of_the_right_click_menu(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_at(cx, WIDE as f32);
    let groups = view.read_with(cx, |v, _| v.action_groups());
    let buttons: Vec<_> = groups.iter().flat_map(|g| &g.buttons).collect();
    let menu = view.read_with(cx, |v, _| v.menu_items(MenuAbout::Messages));
    let mut compared = 0;
    for (item, _, text) in menu {
        let look = crate::view::menu_look::Look::of(item, text);
        let Some((icon, colour)) = look.icon else { continue };
        let Some(button) = buttons.iter().find(|b| b.icon == icon) else { continue };
        assert_eq!(button.icon_color(), colour, "{}", button.name);
        assert_eq!(button.word_color() == Theme::error(), look.danger, "{}", button.name);
        compared += 1;
    }
    assert!(compared >= 9, "only {compared} buttons were found in the menu");
    assert!(buttons.iter().all(|b| b.icon_color() != Theme::text()), "every button has a colour");
}

#[gpui::test]
fn several_selected_mails_get_the_same_row_without_reply(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_at(cx, WIDE as f32);
    let third = center(cx, "message-2");
    cx.simulate_click(third, Modifiers::shift());
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.state.selection_len()), 3);
    let shown = ["toggle-read", "toggle-flag", "archive", "spam", "snooze", "move", "delete"];
    assert_eq!(drawn(cx, &ALL), shown);
    assert_one_line(cx, "selection-actions", &shown);
    assert_eq!(with_words(cx).len(), 7, "all words in a wide window");

    cx.simulate_resize(gpui::size(px(1100.), px(700.)));
    cx.run_until_parked();
    assert_one_line(cx, "selection-actions", &shown);
    assert!(with_words(cx).is_empty(), "icons only in a narrower one; all seven still fit");
}

#[gpui::test]
fn bigger_text_folds_the_row_sooner(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_at(cx, WIDE as f32);
    let width_where_words_end = |cx: &mut VisualTestContext| {
        (700..=WIDE)
            .rev()
            .step_by(20)
            .find(|width| {
                cx.simulate_resize(gpui::size(px(*width as f32), px(700.)));
                cx.run_until_parked();
                view.read_with(cx, |v, _| v.action_shape != Shape::Words(3))
            })
            .expect("somewhere the words of a group go")
    };
    let normal = width_where_words_end(cx);
    view.update(cx, |v, cx| {
        let mut settings = v.settings.clone();
        settings.text_size = crate::settings::TextSize::Large;
        v.apply_settings(settings, cx);
    });
    cx.run_until_parked();
    let large = width_where_words_end(cx);
    assert!(large > normal, "large text: {large}, normal: {normal}");
}

/// Review: in a window too narrow even for the folded row, Delete and More were cut off.
#[gpui::test]
fn in_a_tiny_window_the_folded_row_wraps_and_no_button_is_out_of_reach(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_at(cx, 540.);
    view.read_with(cx, |v, _| assert_eq!(v.action_shape, Shape::Folded));
    let pane = cx.debug_bounds("reading").expect("reading pane drawn");
    let row = cx.debug_bounds("message-actions").expect("row drawn");
    assert!(f32::from(row.size.width) < 179., "the pane is narrower than the folded row: {row:?}");
    let mut tops = Vec::new();
    for name in ["save-file", "reply", "reply-all", "forward", "delete", "more-actions"] {
        let b = cx.debug_bounds(name).unwrap_or_else(|| panic!("{name} not drawn"));
        assert!(b.left() >= row.left() && b.right() <= row.right(), "{name} is whole: {b:?} in {row:?}");
        assert!(b.right() <= pane.right());
        tops.push(b.top());
    }
    assert!(tops.iter().any(|top| *top > tops[0]), "the row took a second line");

    let id = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    click(cx, "delete");
    click(cx, "delete-question-yes");
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec), vec![Command::Expunge(vec![id])], "and the button on that line works");
}

/// Review: a tip under the mouse would lie on the mail, where the web view of an HTML
/// mail is drawn over everything. The tip shows above its button.
#[gpui::test]
fn a_tip_names_the_button_after_a_short_rest_and_stands_above_it(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_at(cx, 1400.);
    assert!(with_words(cx).len() < 10, "some buttons are icons only at this width");
    let flag = cx.debug_bounds("toggle-flag").unwrap();
    cx.simulate_mouse_move(flag.center(), None, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("action-tip").is_none(), "not at once");
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    let tip = cx.debug_bounds("action-tip").expect("the tip shows");
    assert!(tip.bottom() <= flag.top(), "above the button, not on the mail: {tip:?} over {flag:?}");
    assert!(tip.left() >= cx.debug_bounds("reading").unwrap().left());
    assert_eq!(view.read_with(cx, |v, _| v.action_tip), Some("toggle-flag"));

    // On to another button: the old tip goes, the new one needs its own rest.
    let delete = cx.debug_bounds("delete").unwrap();
    cx.simulate_mouse_move(delete.center(), None, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("action-tip").is_none());
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.action_tip), Some("delete"));

    // Away from the row: no tip, also not later.
    let elsewhere = cx.debug_bounds("reading").unwrap().center();
    cx.simulate_mouse_move(elsewhere, None, Modifiers::none());
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    assert!(cx.debug_bounds("action-tip").is_none());
    assert_eq!(view.read_with(cx, |v, _| (v.action_hover, v.action_tip)), (None, None));
}

#[gpui::test]
fn a_click_takes_the_tip_away(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_at(cx, 1400.);
    let flag = cx.debug_bounds("toggle-flag").unwrap();
    cx.simulate_mouse_move(flag.center(), None, Modifiers::none());
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    assert!(cx.debug_bounds("action-tip").is_some());
    click(cx, "toggle-flag");
    assert!(cx.debug_bounds("action-tip").is_none());
    assert!(view.read_with(cx, |v, _| v.state.selected().unwrap().flags.flagged), "and the click did its work");
}

/// Review: the row was built and measured on every frame, also when it is not on screen.
#[gpui::test]
fn the_row_is_not_built_when_it_is_not_on_screen(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_at(cx, 1400.);
    assert_eq!(view.read_with(cx, |v, _| v.action_row.len()), 4);
    cx.simulate_keystrokes("ctrl-2");
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.action_row.is_empty()), "nothing to build on the calendar screen");
    cx.simulate_keystrokes("ctrl-1");
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.action_row.len()), 4);
}

/// Review: a button that went away under the mouse kept its tip for when it came back.
#[gpui::test]
fn the_tip_goes_with_its_button(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_at(cx, 1400.);
    let flag = cx.debug_bounds("toggle-flag").unwrap();
    cx.simulate_mouse_move(flag.center(), None, Modifiers::none());
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    assert!(cx.debug_bounds("action-tip").is_some());

    let id = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    view.read_with(cx, |v, _| v.state.store().save_body(id, RAW_WITH_ATTACHMENT).unwrap());
    // A key opens the writing window: the row is gone, and no "mouse left" was told.
    cx.simulate_keystrokes("ctrl-r");
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.compose.is_some()));
    assert_eq!(view.read_with(cx, |v, _| (v.action_hover, v.action_tip)), (None, None));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("toggle-flag").is_some(), "the row is back");
    assert!(cx.debug_bounds("action-tip").is_none(), "without a tip nobody asked for");

    // The same when the row folds and the button moves behind More.
    let flag = cx.debug_bounds("toggle-flag").unwrap();
    cx.simulate_mouse_move(flag.center(), None, Modifiers::none());
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.action_tip), Some("toggle-flag"));
    cx.simulate_resize(gpui::size(px(700.), px(700.)));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| (v.action_shape, v.action_tip)), (Shape::Folded, None));
}

/// Review: leaving a button and coming back within the wait showed the tip too soon.
#[gpui::test]
fn coming_back_to_a_button_starts_the_wait_again(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_at(cx, 1400.);
    let flag = cx.debug_bounds("toggle-flag").unwrap().center();
    let elsewhere = cx.debug_bounds("reading").unwrap().center();
    cx.simulate_mouse_move(flag, None, Modifiers::none());
    cx.executor().advance_clock(Duration::from_millis(300));
    cx.simulate_mouse_move(elsewhere, None, Modifiers::none());
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.simulate_mouse_move(flag, None, Modifiers::none());
    cx.executor().advance_clock(Duration::from_millis(300));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.action_tip), None, "700 ms after the first visit, 300 after the second");
    cx.executor().advance_clock(Duration::from_millis(300));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.action_tip), Some("toggle-flag"));
}

/// Jeroen: the buttons showed their words and then went to icons only, with no change
/// of window width. Mark read becomes Mark unread (and Flag becomes Unflag) when the
/// mail changes, and that wider word must not cost the row its words.
#[gpui::test]
fn a_word_that_changes_does_not_change_the_row(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_at(cx, WIDE as f32);
    let shape_at = |cx: &mut VisualTestContext, width: i32| {
        cx.simulate_resize(gpui::size(px(width as f32), px(700.)));
        cx.run_until_parked();
        view.read_with(cx, |v, _| v.action_shape)
    };
    // The narrowest window where all the words still show.
    let mut width = WIDE;
    while shape_at(cx, width - 20) == Shape::Words(3) {
        width -= 20;
    }
    while shape_at(cx, width - 1) == Shape::Words(3) {
        width -= 1;
    }
    assert_eq!(shape_at(cx, width), Shape::Words(3));
    for key in ["u", "u", "f", "f"] {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert_eq!(v.action_shape, Shape::Words(3), "after {key}"));
        assert_one_line(cx, "message-actions", &ALL);
    }
}
