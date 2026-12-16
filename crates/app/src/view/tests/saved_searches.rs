//! Saved searches in the folder list (see `view/saved_searches.rs`).

use super::*;

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = center(cx, selector);
    cx.simulate_click(at, Modifiers::none());
}

/// Type a search and let it run: Save sits in the bar over the results.
fn type_search(cx: &mut VisualTestContext, text: &str) {
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input(text);
    cx.executor().advance_clock(SEARCH_DELAY);
    cx.run_until_parked();
}

#[gpui::test]
fn a_search_is_saved_run_again_with_one_click_and_removed(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (view, _rec, cx) = open_with(cx, store.clone());
    assert!(cx.debug_bounds("save-search").is_none(), "nothing to save with an empty box");
    type_search(cx, "Subject 2");
    click(cx, "save-search");
    assert!(cx.debug_bounds("save-search").is_none(), "saved already");
    assert!(cx.debug_bounds("saved-search-0").is_some(), "it shows in the folder list");
    assert_eq!(store.list_saved_searches().unwrap()[0].query, "Subject 2", "kept in the store");

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.state.search, None, "back to the folder"));
    click(cx, "saved-search-0");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.search.as_deref(), Some("Subject 2"));
        assert!(!v.state.messages.is_empty() && v.state.messages.iter().all(|m| m.subject.contains("Subject 2")));
    });
    assert_eq!(search_text(&view, cx), "Subject 2", "the box shows what runs");

    cx.simulate_keystrokes("ctrl-e escape");
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.state.search, None));
    click(cx, "saved-search-remove-0");
    cx.run_until_parked();
    assert!(cx.debug_bounds("saved-search-0").is_none());
    assert!(store.list_saved_searches().unwrap().is_empty());
    view.read_with(cx, |v, _| assert_eq!(v.state.search, None, "removing does not run it"));
}

/// Review: a search longer than can be kept showed Save for ever, and was saved cut off.
#[gpui::test]
fn a_search_too_long_to_keep_gets_no_save_button(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (_view, _rec, cx) = open_with(cx, store.clone());
    type_search(cx, &"subject ".repeat(30));
    assert!(cx.debug_bounds("save-search").is_none());
    assert!(store.list_saved_searches().unwrap().is_empty());
}

#[gpui::test]
fn saved_searches_come_back_after_a_restart(cx: &mut TestAppContext) {
    let store = store_with_mail();
    store.save_search("is:unread from:sender").unwrap();
    let (_view, _rec, cx) = open_with(cx, store);
    assert!(cx.debug_bounds("saved-search-0").is_some());
}
