//! Suggestions under the search box while typing.

use super::*;

fn search_settles(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(SEARCH_DELAY);
    cx.run_until_parked();
}

fn box_text(view: &Entity<MailView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |v, cx| v.search.read(cx).text().to_string())
}

/// Typing a name shows the person; ↓ picks, Enter puts `from:` and the address in the box.
#[gpui::test]
fn a_typed_name_suggests_the_person(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("an");
    search_settles(cx);
    assert!(cx.debug_bounds("search-suggestions").is_some());
    assert!(cx.debug_bounds("search-suggestion-0").is_some(), "Anna");
    assert!(cx.debug_bounds("search-suggestion-1").is_some(), "the subject only");
    let id = view.update(cx, |v, _| {
        v.state.select_message(0);
        v.state.selected().unwrap().id
    });
    assert!(view.read_with(cx, |v, _| v.page_is_covered(id)), "the mail's page hides under the list");

    cx.simulate_keystrokes("down enter");
    search_settles(cx);
    assert_eq!(box_text(&view, cx), "from:anna@example.be ");
    assert!(cx.debug_bounds("search-suggestions").is_none(), "used: the list goes");
    assert_eq!(view.read_with(cx, |v, _| v.state.messages.len()), 30, "all mail is from Anna");
}

/// A click works the same; `to:` stays `to:`; Up goes back to nothing picked.
#[gpui::test]
fn a_click_and_to_and_up(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("factuur to:me");
    search_settles(cx);
    // Only other people are suggested: me@telenet.be is the account itself.
    assert!(cx.debug_bounds("search-suggestions").is_none());

    view.update(cx, |v, cx| v.search.update(cx, |input, cx| input.set_text("to:an", cx)));
    search_settles(cx);
    cx.simulate_keystrokes("down up enter");
    cx.run_until_parked();
    assert_eq!(box_text(&view, cx), "to:an", "nothing picked: Enter searches");
    assert!(cx.debug_bounds("search-suggestions").is_none());

    view.update(cx, |v, cx| v.search.update(cx, |input, cx| input.set_text("to:ann", cx)));
    search_settles(cx);
    click(cx, "search-suggestion-0");
    assert_eq!(box_text(&view, cx), "to:anna@example.be ");
}

/// A folder name suggests `in:` with that folder; ↓ past the last one goes to the results.
#[gpui::test]
fn a_folder_name_suggests_in_and_down_goes_on_to_the_list(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_folder_tree());
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("deleted jo");
    search_settles(cx);
    assert!(cx.debug_bounds("search-suggestion-0").is_some(), "Jobs");
    cx.simulate_keystrokes("down down down");
    cx.run_until_parked();
    assert!(cx.debug_bounds("search-suggestions").is_none(), "past the last: the results");
    let list = view.read_with(cx, |v, _| v.focus.clone());
    assert!(cx.update(|window, _| list.is_focused(window)), "the list has the keyboard");

    cx.simulate_keystrokes("ctrl-e");
    view.update(cx, |v, cx| v.search.update(cx, |input, cx| input.set_text("deleted jo", cx)));
    search_settles(cx);
    cx.simulate_keystrokes("down enter");
    search_settles(cx);
    assert_eq!(box_text(&view, cx), "deleted in:Jobs ");
    assert_eq!(view.read_with(cx, |v, _| v.state.messages.len()), 2, "the mail in Jobs");
}

/// Review: Enter right after more typing used the pick from the old list.
#[gpui::test]
fn enter_after_more_typing_searches_the_new_word(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("an");
    search_settles(cx);
    cx.simulate_keystrokes("down");
    cx.simulate_input("dr");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(box_text(&view, cx), "andr");
}

/// Review: a click on a mail before the list came; the list then popped up over it.
#[gpui::test]
fn a_click_on_a_mail_before_the_list_comes_keeps_it_away(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("an");
    click(cx, "message-1");
    search_settles(cx);
    assert!(cx.debug_bounds("search-suggestions").is_none());
    assert_eq!(view.read_with(cx, |v, _| v.state.search.clone()), Some("an".into()), "the search still ran");
}

/// Review: with "Look in" on one folder, other folders were offered for `in:`.
#[gpui::test]
fn only_folders_where_the_search_looks_are_offered(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_folder_tree());
    view.update(cx, |v, _| v.state.set_search_place(crate::state::SearchPlace::Folder));
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("deleted jo");
    search_settles(cx);
    assert!(cx.debug_bounds("search-suggestions").is_none(), "Jobs is not in the open INBOX");
}

#[gpui::test]
fn old_suggestions_are_not_available_while_a_new_search_is_pending(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("an");
    search_settles(cx);
    assert!(cx.debug_bounds("search-suggestions").is_some());
    cx.simulate_input("other");
    cx.simulate_keystrokes("down enter");
    assert_eq!(box_text(&view, cx), "another");
}

/// A saved search or a chip fills the box, but nobody is typing: no list over the results.
/// Typing the same words afterwards does suggest.
#[gpui::test]
fn text_put_in_the_box_by_a_click_gets_no_suggestions(cx: &mut TestAppContext) {
    let store = store_with_mail();
    store.save_search("from:anna").unwrap();
    let (view, _rec, cx) = open_with(cx, store);
    click(cx, "saved-search-0");
    search_settles(cx);
    assert_eq!(box_text(&view, cx), "from:anna");
    assert!(cx.debug_bounds("search-suggestions").is_none(), "saved search");

    click(cx, "narrow-unread");
    search_settles(cx);
    click(cx, "narrow-unread");
    search_settles(cx);
    assert_eq!(box_text(&view, cx), "from:anna");
    assert!(cx.debug_bounds("search-suggestions").is_none(), "chip switched off again");

    view.update(cx, |v, cx| v.search.update(cx, |input, cx| input.set_text("from:an", cx)));
    search_settles(cx);
    assert!(cx.debug_bounds("search-suggestions").is_some(), "typed text still gets them");
}
