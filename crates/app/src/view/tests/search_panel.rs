//! The panel under the search box: where to look, filter buttons, recent searches.

use super::*;
use crate::state::SearchPlace;

fn search_settles(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(SEARCH_DELAY);
    cx.run_until_parked();
}

fn box_text(view: &Entity<MailView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |v, cx| v.search.read(cx).text().to_string())
}

/// Ctrl+E or a click in the box opens it; Esc and a click elsewhere close it; typing
/// puts it aside so the results show.
#[gpui::test]
fn the_panel_opens_with_the_box_and_steps_aside_for_results(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    assert!(cx.debug_bounds("search-panel").is_none());
    cx.simulate_keystrokes("ctrl-e");
    cx.run_until_parked();
    assert!(cx.debug_bounds("search-panel").is_some(), "Ctrl+E opens it");
    assert!(cx.debug_bounds("search-place-all").is_some());
    assert!(cx.debug_bounds("search-place-folder").is_some());

    cx.simulate_input("Subject 2");
    search_settles(cx);
    assert!(cx.debug_bounds("search-panel").is_none(), "text in the box: the results show");
    for _ in 0..9 {
        cx.simulate_keystrokes("backspace");
    }
    search_settles(cx);
    assert!(cx.debug_bounds("search-panel").is_none(), "empty again: it does not come back by itself");
    cx.simulate_keystrokes("ctrl-e");
    cx.run_until_parked();
    assert!(cx.debug_bounds("search-panel").is_some());

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("search-panel").is_none(), "Esc closes it");

    click(cx, "search");
    assert!(cx.debug_bounds("search-panel").is_some(), "a click in the box opens it");
    click(cx, "search-backdrop");
    assert!(cx.debug_bounds("search-panel").is_none(), "a click elsewhere closes it");
    assert_eq!(view.read_with(cx, |v, _| v.state.search.clone()), None);
}

/// Review: after a search, a folder click empties the box; the panel and its backdrop
/// came back over the folder, and the mail's page hid.
#[gpui::test]
fn a_folder_click_after_a_search_does_not_bring_the_panel_back(cx: &mut TestAppContext) {
    let (_view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("Subject 2");
    search_settles(cx);
    click(cx, "message-0");
    click(cx, "folder-INBOX");
    search_settles(cx);
    assert!(cx.debug_bounds("search-panel").is_none());
    assert!(cx.debug_bounds("search-backdrop").is_none());
    // Nor does coming back to the mail screen.
    cx.simulate_keystrokes("ctrl-e");
    cx.run_until_parked();
    click(cx, "screen-calendar");
    click(cx, "screen-mail");
    assert!(cx.debug_bounds("search-panel").is_none());
}

/// "Look in": the same search in all accounts, this account, this folder.
#[gpui::test]
fn look_in_narrows_where_the_search_looks(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_folder_tree());
    let found = |view: &Entity<MailView>, cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.state.messages.len());
    cx.simulate_keystrokes("ctrl-e");
    cx.run_until_parked();
    click(cx, "search-place-folder");
    assert_eq!(view.read_with(cx, |v, _| v.state.search_place()), SearchPlace::Folder);
    assert!(cx.debug_bounds("search-panel").is_some(), "stays open for more picks");
    cx.simulate_input("deleted");
    search_settles(cx);
    assert_eq!(found(&view, cx), 3, "the open INBOX only");

    view.update(cx, |v, cx| {
        v.state.set_search_place(SearchPlace::Account);
        cx.notify();
    });
    assert_eq!(found(&view, cx), 14, "every folder of that account");
    view.update(cx, |v, cx| {
        v.state.set_search_place(SearchPlace::All);
        cx.notify();
    });
    assert_eq!(found(&view, cx), 15, "and the other account too");
}

/// In All inboxes, "This folder" means every Inbox and there is no one account.
#[gpui::test]
fn look_in_over_all_inboxes(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_folder_tree());
    click(cx, "all-inboxes");
    cx.simulate_keystrokes("ctrl-e");
    cx.run_until_parked();
    assert!(cx.debug_bounds("search-place-account").is_none());
    click(cx, "search-place-folder");
    cx.simulate_input("deleted");
    search_settles(cx);
    assert_eq!(view.read_with(cx, |v, _| v.state.messages.len()), 4, "the Inbox of both accounts");
}

/// A filter button adds its words to the box; Date and Tag fold open a row first.
#[gpui::test]
fn filter_buttons_add_their_words(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-e");
    cx.run_until_parked();
    click(cx, "search-filter-unread");
    assert_eq!(box_text(&view, cx), "is:unread ");
    search_settles(cx);
    let all_unread =
        view.read_with(cx, |v, _| v.state.messages.len() == 15 && v.state.messages.iter().all(|m| !m.flags.seen));
    assert!(all_unread);
    cx.simulate_input("Subject 1");
    search_settles(cx);
    assert_eq!(view.read_with(cx, |v, _| v.state.messages.len()), 6, "1, 11, 13, 15, 17, 19");

    cx.simulate_keystrokes("escape");
    cx.simulate_keystrokes("ctrl-e");
    cx.run_until_parked();
    click(cx, "search-filter-date");
    assert!(cx.debug_bounds("search-date-0").is_some());
    click(cx, "search-filter-tag");
    assert!(cx.debug_bounds("search-date-0").is_none(), "one row open at a time");
    click(cx, "search-tag-1");
    assert_eq!(box_text(&view, cx), "tag:Work ");
    // Typed on: the next filter goes after a space.
    view.update(cx, |v, cx| v.search.update(cx, |input, cx| input.set_text("factuur", cx)));
    view.update(cx, |v, cx| {
        v.add_filter_for_test("from:", cx);
    });
    assert_eq!(box_text(&view, cx), "factuur from:");
}

/// Enter keeps a search as a recent one; the panel lists it, one click runs it, × forgets it.
#[gpui::test]
fn recent_searches_come_back_in_the_panel(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("Subject 2");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.state.store().recent_searches().unwrap()), ["Subject 2"]);

    cx.simulate_keystrokes("ctrl-e backspace");
    search_settles(cx);
    cx.simulate_keystrokes("ctrl-e");
    cx.run_until_parked();
    assert!(cx.debug_bounds("search-recent-0").is_some());
    click(cx, "search-recent-0");
    search_settles(cx);
    assert_eq!(view.read_with(cx, |v, _| v.state.search.clone()), Some("Subject 2".into()));
    assert!(cx.debug_bounds("search-panel").is_none(), "picked: the results show");

    cx.simulate_keystrokes("ctrl-e backspace");
    search_settles(cx);
    cx.simulate_keystrokes("ctrl-e");
    cx.run_until_parked();
    click(cx, "search-recent-forget-0");
    assert!(cx.debug_bounds("search-recent-0").is_none());
    assert!(view.read_with(cx, |v, _| v.state.store().recent_searches().unwrap().is_empty()));
}

/// The panel lies over the reading pane: the mail's own web page must hide under it.
#[gpui::test]
fn the_web_page_hides_under_the_panel(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    let id = view.update(cx, |v, _| {
        v.state.select_message(0);
        v.state.selected().unwrap().id
    });
    assert!(!view.read_with(cx, |v, _| v.page_is_covered(id)));
    cx.simulate_keystrokes("ctrl-e");
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.page_is_covered(id)));
}

/// A click on a mail while the panel is open closes the panel and opens the mail:
/// one click, not two.
#[gpui::test]
fn a_click_on_a_mail_closes_the_panel_and_opens_it(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-e");
    cx.run_until_parked();
    assert!(cx.debug_bounds("search-panel").is_some());
    click(cx, "message-2");
    assert!(cx.debug_bounds("search-panel").is_none());
    assert_eq!(view.read_with(cx, |v, _| v.state.selected_message), Some(2));
}
