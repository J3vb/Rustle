//! Removing an account while a message is being written from it (review 23 Dec 2026,
//! ENGINE-SEND-2): ask first, and no editor is left that cannot save.

use rustle_domain::AccountId;
use rustle_engine::Event;

use super::*;
use crate::compose::ComposeView;

/// The usual mail, and a second account to stay behind.
fn two_accounts() -> (Store, AccountId, AccountId) {
    let store = store_with_mail();
    let home = store.list_accounts().unwrap()[0].id;
    let work = store.insert_account(&preset(Provider::Custom, "work@example.com", "Work")).unwrap();
    (store, home, work)
}

/// The account's own dialog, and both clicks on its "Remove account" button.
fn click_remove_twice(view: &Entity<MailView>, account: AccountId, cx: &mut VisualTestContext) {
    if view.read_with(cx, |v, _| v.form.is_none()) {
        view.update(cx, |v, cx| v.open_account(account, cx));
        cx.run_until_parked();
    }
    click(cx, "form-remove");
    click(cx, "form-remove");
}

/// What the engine does when it has removed the account.
fn engine_removes(store: &Store, account: AccountId, rec: &crate::link::Recorder, cx: &mut VisualTestContext) {
    store.delete_account(account).unwrap();
    rec.events.try_send(Event::AccountRemoved { account }).unwrap();
    cx.run_until_parked();
}

fn removals(rec: &crate::link::Recorder) -> usize {
    rec.take().iter().filter(|c| matches!(c, Command::RemoveAccount(_))).count()
}

fn sender_of(compose: &Entity<ComposeView>, cx: &mut VisualTestContext) -> Option<AccountId> {
    compose.read_with(cx, |c, _| c.sender().map(|s| s.account))
}

fn can_close(view: &Entity<MailView>, cx: &mut VisualTestContext) -> bool {
    view.update(cx, |v, cx| v.keep_drafts_before_closing(cx))
}

#[gpui::test]
fn removing_the_account_of_a_message_being_written_asks_first(cx: &mut TestAppContext) {
    let (store, home, _) = two_accounts();
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let compose = compose_of(&view, cx).unwrap();
    assert_eq!(sender_of(&compose, cx), Some(home));
    rec.take();

    click_remove_twice(&view, home, cx);
    assert!(cx.debug_bounds("remove-question").is_some());
    assert!(cx.debug_bounds("remove-question-also").is_some(), "it says that the message goes too");
    assert_eq!(removals(&rec), 0, "nothing is removed before the answer");

    // Escape and Enter keep the account: the dialog is as before, the message too.
    for key in ["escape", "enter"] {
        cx.simulate_keystrokes(key);
        assert!(cx.debug_bounds("remove-question").is_none(), "{key}");
        assert!(view.read_with(cx, |v, _| v.form.is_some()), "{key} closed only the question");
        assert_eq!(removals(&rec), 0, "{key}");
        // One click asks again for a confirm, as at the start.
        click(cx, "form-remove");
        assert!(cx.debug_bounds("remove-question").is_none());
        click(cx, "form-remove");
        assert!(cx.debug_bounds("remove-question").is_some());
    }
    click(cx, "remove-keep");
    assert!(cx.debug_bounds("remove-question").is_none());
    assert_eq!(removals(&rec), 0);
    assert_eq!(compose_of(&view, cx), Some(compose));

    click_remove_twice(&view, home, cx);
    click(cx, "remove-anyway");
    assert_eq!(removals(&rec), 1);
    assert!(compose_of(&view, cx).is_some(), "not thrown away before the account is gone");
    engine_removes(&store, home, &rec, cx);
    assert!(compose_of(&view, cx).is_none(), "the message goes with its account");
    assert!(store.list_drafts().unwrap().is_empty());
    assert!(can_close(&view, cx));
}

#[gpui::test]
fn a_message_in_its_own_window_is_asked_about_and_closed(cx: &mut TestAppContext) {
    let (store, home, _) = two_accounts();
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    view.update(cx, |v, cx| v.pop_out_compose(cx));
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2);

    click_remove_twice(&view, home, cx);
    click(cx, "remove-anyway");
    engine_removes(&store, home, &rec, cx);
    assert!(view.read_with(cx, |v, _| v.popped_windows()).is_empty());
    assert_eq!(cx.windows().len(), 1, "its window closed");
    assert!(can_close(&view, cx));
}

#[gpui::test]
fn a_reply_in_a_mail_window_is_asked_about_and_closed(cx: &mut TestAppContext) {
    let (store, home, _) = two_accounts();
    let (view, rec, cx) = open_with(cx, store.clone());
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    store.save_body(first, b"Subject: Hi\r\nFrom: anna@example.be\r\n\r\nHello").unwrap();
    view.update(cx, |v, cx| v.pop_out(first, cx));
    cx.run_until_parked();
    let window = view.read_with(cx, |v, _| v.reader_windows()[0].1);
    window.update(cx, |reader, _, cx| reader.start_compose(ComposeKind::Reply, cx)).unwrap();
    cx.run_until_parked();
    let compose = window.update(cx, |reader, _, _| reader.compose.as_deref().cloned()).unwrap().unwrap();
    compose.update(cx, |c, cx| c.set_body_for_test("Yes", cx));

    click_remove_twice(&view, home, cx);
    assert!(cx.debug_bounds("remove-question").is_some());
    click(cx, "remove-anyway");
    engine_removes(&store, home, &rec, cx);
    assert!(can_close(&view, cx));
    assert!(view.update(cx, |v, cx| v.draft_editors(cx)).is_empty());
}

#[gpui::test]
fn a_message_with_nothing_typed_closes_without_a_question(cx: &mut TestAppContext) {
    let (store, home, _) = two_accounts();
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.simulate_keystrokes("ctrl-n");
    assert!(compose_of(&view, cx).is_some());
    rec.take();
    click_remove_twice(&view, home, cx);
    assert!(cx.debug_bounds("remove-question").is_none());
    assert_eq!(removals(&rec), 1);
    engine_removes(&store, home, &rec, cx);
    assert!(compose_of(&view, cx).is_none());
    assert!(can_close(&view, cx));
}

/// The message is from the other account: no question, and From no longer offers the one
/// that is gone (saving under it failed, and the window would not close).
#[gpui::test]
fn a_message_of_another_account_stays_and_cannot_pick_the_removed_one(cx: &mut TestAppContext) {
    let (store, home, work) = two_accounts();
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.simulate_keystrokes("ctrl-n");
    click(cx, "compose-from");
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| c.set_to_for_test("anna@example.be", cx));
    assert_eq!(sender_of(&compose, cx), Some(work));

    click_remove_twice(&view, home, cx);
    assert!(cx.debug_bounds("remove-question").is_none());
    engine_removes(&store, home, &rec, cx);
    assert_eq!(compose_of(&view, cx), Some(compose.clone()));
    click(cx, "compose-from");
    assert_eq!(sender_of(&compose, cx), Some(work), "one address left: From stays on it");
    assert!(can_close(&view, cx));
    assert_eq!(store.list_drafts().unwrap()[0].account, work);
}

/// The engine takes a moment to remove an account. Text typed in that time was not asked
/// about, so it is kept: under another account, which must be picked before sending.
#[gpui::test]
fn text_typed_while_the_account_is_being_removed_is_kept(cx: &mut TestAppContext) {
    let (store, home, work) = two_accounts();
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.simulate_keystrokes("ctrl-n");
    click_remove_twice(&view, home, cx);
    assert_eq!(removals(&rec), 1);
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| c.set_to_for_test("anna@example.be", cx));
    engine_removes(&store, home, &rec, cx);

    assert_eq!(compose_of(&view, cx), Some(compose.clone()));
    assert_eq!(sender_of(&compose, cx), None, "no address is picked for the user");
    assert!(compose.read_with(cx, |c, _| c.error.as_deref().is_some_and(|e| e.contains("From"))));
    assert!(can_close(&view, cx), "it can be saved");
    let draft = store.list_drafts().unwrap().remove(0);
    assert_eq!((draft.account, draft.content.to.as_str()), (work, "anna@example.be"));
    assert_eq!(draft.content.from.map(|a| a.email), Some("me@telenet.be".into()), "asks again when opened");
}

#[gpui::test]
fn removing_the_only_account_leaves_no_editor(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let home = store.list_accounts().unwrap()[0].id;
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.simulate_keystrokes("ctrl-n");
    click_remove_twice(&view, home, cx);
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| c.set_to_for_test("anna@example.be", cx));
    engine_removes(&store, home, &rec, cx);
    assert!(compose_of(&view, cx).is_none(), "there is nowhere left to keep it");
    assert!(can_close(&view, cx));
}

/// Quit (tray, Ctrl+Q) while the question is open and mail waits: both questions can be
/// answered with the keyboard, and it still works afterwards.
#[gpui::test]
fn the_close_question_on_top_leaves_the_keyboard_working(cx: &mut TestAppContext) {
    let (store, home, _) = two_accounts();
    super::problems::queue_later(&store);
    let (view, _rec, cx) = open_with(cx, store.clone());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    click_remove_twice(&view, home, cx);
    view.update(cx, |v, cx| v.quit_app(cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("close-question").is_some());
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("close-question").is_none());
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("remove-question").is_none(), "Escape answers the second one too");
    cx.simulate_keystrokes("escape");
    assert!(view.read_with(cx, |v, _| v.form.is_none()), "Escape still closes the account dialog");
}
