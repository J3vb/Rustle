//! The quick filter bar and the order of the list.

use super::*;
use rustle_storage::{ListOrder, SortBy};

fn subjects(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |v, _| v.state.messages.iter().map(|m| m.subject.clone()).collect())
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = center(cx, selector);
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

#[gpui::test]
fn unread_chip_shows_only_unread_mail_and_clear_brings_all_back(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    assert_eq!(subjects(&view, cx).len(), 30);
    click(cx, "quick-unread");
    let shown = view.read_with(cx, |v, _| v.state.messages.iter().all(|m| !m.flags.seen) && v.state.messages.len() == 15);
    assert!(shown, "{:?}", subjects(&view, cx));
    click(cx, "quick-clear");
    assert_eq!(subjects(&view, cx).len(), 30);
    assert!(cx.debug_bounds("quick-clear").is_none(), "nothing to clear");
}

#[gpui::test]
fn typed_words_filter_and_ctrl_shift_k_goes_to_the_box(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-shift-k");
    cx.simulate_input("Subject 2");
    cx.run_until_parked();
    let found = subjects(&view, cx);
    // Every word must be there, anywhere: "Subject 12" has a 2 too.
    assert!(found.len() == 12 && found.iter().all(|s| s.contains('2')), "{found:?}");
    cx.simulate_input("9");
    cx.run_until_parked();
    assert_eq!(subjects(&view, cx), ["Subject 29"]);
}

#[gpui::test]
fn nothing_matching_says_so(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    click(cx, "quick-flagged");
    assert!(subjects(&view, cx).is_empty());
    assert!(view.read_with(cx, |v, _| !v.state.quick_filter().is_empty()));
}

#[gpui::test]
fn sort_chips_sort_and_a_second_click_turns_the_order_around(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    assert_eq!(subjects(&view, cx)[0], "Subject 30", "newest first");
    click(cx, "sort-subject");
    assert_eq!(subjects(&view, cx)[..3], ["Subject 1", "Subject 10", "Subject 11"]);
    click(cx, "sort-subject");
    assert_eq!(subjects(&view, cx)[0], "Subject 9");
    let saved = view.read_with(cx, |v, _| v.settings.list_order);
    assert_eq!(saved, ListOrder { by: SortBy::Subject, ascending: false }, "remembered in the settings");
    click(cx, "sort-date");
    assert_eq!(subjects(&view, cx)[0], "Subject 30");
}

#[gpui::test]
fn the_bar_is_not_there_for_search_results(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    assert!(cx.debug_bounds("quick-filter").is_some());
    view.update(cx, |v, cx| {
        v.state.set_search("Subject");
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("quick-filter").is_none());
}
