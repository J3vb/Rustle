//! The bar above search results.

use super::*;
use crate::state::SearchPlace;
use rustle_storage::SearchOrder;

fn search_settles(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(SEARCH_DELAY);
    cx.run_until_parked();
}

fn box_text(view: &Entity<MailView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |v, cx| v.search.read(cx).text().to_string())
}

/// The bar says where the search looked; a click looks elsewhere.
#[gpui::test]
fn the_bar_says_where_it_looked_and_looks_elsewhere(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_folder_tree());
    assert!(cx.debug_bounds("search-bar").is_none(), "only over search results");
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("deleted");
    search_settles(cx);
    assert!(cx.debug_bounds("search-bar").is_some());
    assert!(cx.debug_bounds("quick-filter").is_none());
    assert_eq!(view.read_with(cx, |v, _| v.state.messages.len()), 15);
    click(cx, "look-folder");
    assert_eq!(view.read_with(cx, |v, _| (v.state.search_place(), v.state.messages.len())), (SearchPlace::Folder, 3));
    assert!(cx.debug_bounds("look-folder").is_none(), "no link to where it is");
    click(cx, "look-all");
    assert_eq!(view.read_with(cx, |v, _| v.state.messages.len()), 15);
}

/// Narrow down: a chip adds its word to the box and searches; again takes it away.
#[gpui::test]
fn narrow_down_chips_change_the_search_text(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("subject");
    search_settles(cx);
    assert_eq!(view.read_with(cx, |v, _| v.state.messages.len()), 30);
    click(cx, "narrow-unread");
    assert_eq!(box_text(&view, cx), "subject is:unread");
    assert_eq!(view.read_with(cx, |v, _| v.state.messages.len()), 15);
    search_settles(cx);
    assert!(cx.debug_bounds("search-suggestions").is_none());
    click(cx, "narrow-unread");
    assert_eq!(box_text(&view, cx), "subject");
    assert_eq!(view.read_with(cx, |v, _| v.state.messages.len()), 30);
}

/// The Sort chips switch between best match and newest first.
#[gpui::test]
fn best_match_and_back_to_newest(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("subject");
    search_settles(cx);
    click(cx, "results-best");
    assert_eq!(view.read_with(cx, |v, _| v.state.search_order()), SearchOrder::BestMatch);
    click(cx, "results-newest");
    assert_eq!(view.read_with(cx, |v, _| v.state.messages[0].subject.clone()), "Subject 30");
}

/// Review: a Sort or Looked-in click right after typing used the words from before the last key.
#[gpui::test]
fn a_click_in_the_bar_right_after_typing_uses_the_new_words(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("subject");
    search_settles(cx);
    cx.simulate_input(" 29");
    click(cx, "results-best");
    assert_eq!(view.read_with(cx, |v, _| v.state.search.clone()), Some("subject 29".into()));
    assert_eq!(view.read_with(cx, |v, _| v.state.messages.len()), 1);
}
