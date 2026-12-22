//! Search: waiting for a pause, all mail, ending a search.

use super::*;

/// Let the pause after typing pass, and the background search finish.
fn search_settles(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(SEARCH_DELAY);
    cx.run_until_parked();
}

/// Review finding: every key press ran a search over all mail on the UI thread.
#[gpui::test]
fn search_waits_for_a_pause_in_typing(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    let shown = |view: &Entity<MailView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |v, _| (v.state.search.clone(), v.state.messages.len()))
    };
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("Subject 2");
    cx.run_until_parked();
    assert_eq!(shown(&view, cx), (None, 30), "nothing searched while typing");
    cx.executor().advance_clock(SEARCH_DELAY * 2 / 3);
    cx.run_until_parked();
    assert_eq!(shown(&view, cx), (None, 30));

    // Another key starts the wait again; the half-typed word is never searched.
    cx.simulate_input("9");
    cx.executor().advance_clock(SEARCH_DELAY * 2 / 3);
    cx.run_until_parked();
    assert_eq!(shown(&view, cx), (None, 30));
    cx.executor().advance_clock(SEARCH_DELAY / 2);
    cx.run_until_parked();
    assert_eq!(shown(&view, cx), (Some("Subject 29".into()), 1));

    // Enter does not wait: it searches what is in the box right now.
    cx.simulate_keystrokes("backspace enter");
    assert_eq!(shown(&view, cx), (Some("Subject 2".into()), 11));
    search_settles(cx);
    assert_eq!(shown(&view, cx), (Some("Subject 2".into()), 11), "the late search does not undo it");
    view.read_with(cx, |v, _| assert_eq!(v.state.selected().unwrap().subject, "Subject 29"));
}

#[gpui::test]
fn typing_in_search_filters_all_mail(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("Subject 2");
    search_settles(cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.search.as_deref(), Some("Subject 2"));
        // "2" matches word starts: 2, 20..29.
        assert_eq!(v.state.messages.len(), 11);
        assert!(v.state.messages.iter().all(|m| m.subject.starts_with("Subject 2")));
    });
    // Letter shortcuts are text while typing here.
    cx.simulate_input("j");
    assert_eq!(search_text(&view, cx), "Subject 2j");
    search_settles(cx);
    view.read_with(cx, |v, _| assert!(v.state.messages.is_empty()));
    cx.simulate_keystrokes("backspace enter");
    view.read_with(cx, |v, _| assert_eq!(v.state.selected().unwrap().subject, "Subject 29"));
    cx.simulate_keystrokes("j");
    view.read_with(cx, |v, _| assert_eq!(v.state.selected().unwrap().subject, "Subject 28"));
}

#[gpui::test]
fn escape_or_picking_a_folder_ends_the_search(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("/");
    cx.simulate_input("Subject 7");
    search_settles(cx);
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 1));
    cx.simulate_keystrokes("escape");
    assert_eq!(search_text(&view, cx), "");
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.search, None);
        assert_eq!(v.state.messages.len(), 30);
    });

    // Picking a folder while a search is still waiting drops that search.
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("Subject 7");
    let inbox = center(cx, "folder-INBOX");
    cx.simulate_click(inbox, Modifiers::none());
    assert_eq!(search_text(&view, cx), "");
    search_settles(cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.search, None);
        assert_eq!(v.state.messages.len(), 30);
    });
}

#[gpui::test]
fn a_rejected_search_shows_an_error_instead_of_nothing_found(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input(&"word ".repeat(129));
    search_settles(cx);
    assert!(cx.debug_bounds("list-load-error").is_some());
    view.read_with(cx, |v, _| assert!(v.state.messages.is_empty()));
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("Subject");
    search_settles(cx);
    assert!(cx.debug_bounds("list-load-error").is_none());
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 30));
}

/// The cross in the box empties it in one click: the folder is back, the panel stays
/// shut and the keys stay in the box.
#[gpui::test]
fn the_cross_empties_the_search_box(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    let shown = |view: &Entity<MailView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |v, cx| (v.search.read(cx).text().to_string(), v.state.search.clone()))
    };
    assert!(cx.debug_bounds("search-empty").is_none(), "nothing to empty");
    assert!(cx.debug_bounds("search-key").is_some());

    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("Subject 2");
    search_settles(cx);
    assert!(cx.debug_bounds("search-key").is_none(), "the cross takes the key's place");
    let field = cx.debug_bounds("search").unwrap();
    let cross = cx.debug_bounds("search-empty").expect("the cross");
    assert!(cross.right() <= field.right() && cross.left() > field.center().x, "at the right end, inside");

    click(cx, "search-empty");
    search_settles(cx);
    assert_eq!(shown(&view, cx), (String::new(), None));
    assert_eq!(view.read_with(cx, |v, _| v.state.messages.len()), 30, "the folder again");
    assert!(cx.debug_bounds("search-empty").is_none());
    assert!(cx.debug_bounds("search-panel").is_none(), "nothing drops over the folder");

    cx.simulate_input("Subject 29");
    search_settles(cx);
    assert_eq!(shown(&view, cx), ("Subject 29".into(), Some("Subject 29".into())), "typed straight on");
}

/// Also from the list, after Enter; and Ctrl+Z brings the text back.
#[gpui::test]
fn the_cross_works_from_the_results_and_can_be_undone(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("Subject 2");
    cx.simulate_keystrokes("enter");
    search_settles(cx);
    click(cx, "search-empty");
    search_settles(cx);
    assert_eq!(view.read_with(cx, |v, cx| v.search.read(cx).text().to_string()), "");
    cx.simulate_keystrokes("ctrl-z");
    search_settles(cx);
    assert_eq!(view.read_with(cx, |v, _| v.state.search.clone()), Some("Subject 2".into()));
}

/// The box draws its own edge: a click on the key hint still puts the keys in the box.
#[gpui::test]
fn a_click_on_the_key_hint_goes_into_the_box(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    click(cx, "search-key");
    cx.simulate_input("Subject 29");
    search_settles(cx);
    assert_eq!(view.read_with(cx, |v, _| v.state.search.clone()), Some("Subject 29".into()));
}
