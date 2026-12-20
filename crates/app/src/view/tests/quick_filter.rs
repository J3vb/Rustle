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
    let shown =
        view.read_with(cx, |v, _| v.state.messages.iter().all(|m| !m.flags.seen) && v.state.messages.len() == 15);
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
    assert_eq!(subjects(&view, cx).len(), 30, "typing is debounced instead of querying on every keystroke");
    cx.executor().advance_clock(crate::view::quick_filter::QUICK_FILTER_DELAY);
    cx.run_until_parked();
    let found = subjects(&view, cx);
    // Every word must be there, anywhere: "Subject 12" has a 2 too.
    assert!(found.len() == 12 && found.iter().all(|s| s.contains('2')), "{found:?}");
    cx.simulate_input("9");
    cx.executor().advance_clock(crate::view::quick_filter::QUICK_FILTER_DELAY);
    cx.run_until_parked();
    assert_eq!(subjects(&view, cx), ["Subject 29"]);
}

#[gpui::test]
fn next_unread_during_the_filter_delay_keeps_the_second_page_open(cx: &mut TestAppContext) {
    let store = Store::open_in_memory().unwrap();
    let account = store.insert_account(&preset(Provider::Telenet, "me@telenet.be", "Me")).unwrap();
    let inbox = store.upsert_folder(account, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let page = crate::state::MESSAGE_PAGE;
    let mut mail = store_headers(page + 1);
    mail[0].flags.seen = false; // Oldest, just beyond the first page.
    store.upsert_messages(inbox, &mail).unwrap();
    let last = store.list_messages(inbox, 1, page).unwrap()[0].id;
    store.save_body(last, b"Subject: Deleted 1\r\n\r\nStill here.").unwrap();
    let (view, _rec, cx) = open_with(cx, store);

    cx.simulate_keystrokes("ctrl-shift-k");
    cx.simulate_input("Deleted");
    cx.run_until_parked();
    click(cx, "message-0");
    assert_eq!(subjects(&view, cx).len(), page as usize);
    cx.simulate_keystrokes("n");
    view.read_with(cx, |v, _| assert_eq!(v.state.selected().unwrap().id, last));

    cx.executor().advance_clock(crate::view::quick_filter::QUICK_FILTER_DELAY);
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.quick_filter().text, "Deleted");
        assert_eq!(v.state.messages.len(), page as usize + 1);
        assert_eq!(v.state.selected_message, Some(page as usize));
        assert!(matches!(&v.state.body, BodyView::Ready(id, _) if *id == last));
    });
    assert!(cx.debug_bounds("body").is_some());
}

#[gpui::test]
fn delete_during_the_filter_delay_only_takes_the_mail_shown(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_conversation());
    click(cx, "message-0");
    let lead = view.read_with(cx, |v, _| v.state.messages[0].id);
    assert!(cx.debug_bounds("thread-note").is_some());

    cx.simulate_keystrokes("ctrl-shift-k");
    cx.simulate_input("Plan");
    cx.run_until_parked();
    assert!(cx.debug_bounds("thread-note").is_none());
    assert_eq!(subjects(&view, cx).len(), 31, "still waiting for the filter");
    click(cx, "message-0");
    cx.simulate_keystrokes("delete");

    cx.executor().advance_clock(crate::view::quick_filter::QUICK_FILTER_DELAY);
    cx.run_until_parked();
    assert_eq!(subjects(&view, cx), ["Re: Plan", "Plan"]);
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(vec![lead])]);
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

/// Review: rows arranged again without the store (a conversation opened, mail moved
/// away) fell back to newest first while the bar still said Subject.
#[gpui::test]
fn the_order_holds_when_rows_are_arranged_again(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    click(cx, "sort-subject");
    let sorted = subjects(&view, cx);
    view.update(cx, |v, _| v.state.set_conversations(false));
    assert_eq!(subjects(&view, cx), sorted);
    view.update(cx, |v, _| v.state.set_conversations(true));
    assert_eq!(subjects(&view, cx), sorted);
}

/// Review: a click on a new-mail notice did nothing while a filter hid that mail.
#[gpui::test]
fn a_new_mail_notice_opens_its_mail_through_a_filter(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.update(|window, cx| crate::notify::open_on_click(window, &view, cx));
    click(cx, "quick-flagged");

    let mail = deliver_new(&store, 31, "Bart", "Quote for the new shelves");
    let id = mail.message;
    rec.events.try_send(Event::NewMail { account, mail: vec![mail] }).unwrap();
    cx.run_until_parked();
    let tag = cx.shown_system_notifications()[0].tag.clone();
    cx.simulate_system_notification_response(gpui::SystemNotificationResponse { tag, action_id: None });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.state.quick_filter().is_empty(), "the filter is cleared");
        assert_eq!(v.state.selected().map(|m| m.id), Some(id));
    });
}

/// Jeroen, 16 Dec: "All inboxes" needs the same options as a normal Inbox. The bar
/// is there and filters the mail of every Inbox together.
#[gpui::test]
fn the_bar_filters_all_inboxes_too(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_folder_tree());
    click(cx, "all-inboxes");
    assert!(cx.debug_bounds("quick-unread").is_some(), "the bar over All inboxes");
    assert_eq!(subjects(&view, cx).len(), 4);
    click(cx, "quick-unread");
    let (all_unread, folders) = view.read_with(cx, |v, _| {
        let rows = &v.state.messages;
        let folders: std::collections::HashSet<_> = rows.iter().map(|m| m.folder_id).collect();
        (rows.len() == 3 && rows.iter().all(|m| !m.flags.seen), folders.len())
    });
    assert!(all_unread, "{:?}", subjects(&view, cx));
    assert_eq!(folders, 2, "unread mail of both accounts");
    assert!(view.read_with(cx, |v, _| v.state.all_inboxes), "still All inboxes");
    click(cx, "quick-clear");
    assert_eq!(subjects(&view, cx).len(), 4);
}

#[gpui::test]
fn switching_folders_during_debounce_preserves_pending_filter_text(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_folder_tree());
    cx.simulate_keystrokes("ctrl-shift-k");
    cx.simulate_input("Deleted 1");
    cx.run_until_parked();
    // Switch folders BEFORE the 150ms debounce fires.
    click(cx, "all-inboxes");
    cx.executor().advance_clock(crate::view::quick_filter::QUICK_FILTER_DELAY);
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.quick_filter().text, "Deleted 1");
        assert_eq!(
            v.state.messages.len(),
            2,
            "All inboxes must filter to the 2 matching mails instead of showing all 4: {:?}",
            v.state.messages.iter().map(|m| &m.subject).collect::<Vec<_>>()
        );
        assert!(v.state.messages.iter().all(|m| m.subject == "Deleted 1"));
    });
}

#[gpui::test]
fn filtering_a_selection_down_to_one_opens_the_remaining_mail(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("down shift-down");
    let id = view.read_with(cx, |v, _| v.state.messages[1].id);
    rec.take();
    click(cx, "quick-unread");
    assert!(rec.take().contains(&Command::FetchBody(id)));
    view.read_with(cx, |v, _| assert_eq!(v.state.body, BodyView::Loading(id)));
}
