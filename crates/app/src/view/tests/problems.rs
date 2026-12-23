//! Review 22 Dec 2026, fix 6: unsent mail, mail waiting at quit and lock, and hidden
//! recipients are on screen (C4, D3, B2).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use rustle_domain::{FolderRole, OutboxId, OutboxState, OutgoingDraft};
use rustle_engine::{Event, RuleTrouble};
use rustle_storage::{KeySlot, MemorySlot, Vault};

use super::*;
use crate::away::Why;
use crate::lock::Security;
use crate::view::Locked;

fn queue(store: &Store, subject: &str) -> OutboxId {
    let account = store.list_accounts().unwrap()[0].id;
    let mail = OutgoingDraft { to: vec!["anna@example.be".into()], subject: subject.into(), ..Default::default() };
    store.outbox_add(account, &mail, None).unwrap()
}

/// A mail set to be sent in an hour.
pub(super) fn queue_later(store: &Store) -> OutboxId {
    let account = store.list_accounts().unwrap()[0].id;
    let mail = OutgoingDraft {
        to: vec!["anna@example.be".into()],
        subject: "Offer".into(),
        send_at: Some(chrono::Utc::now().timestamp_millis() + 3_600_000),
        ..Default::default()
    };
    store.outbox_add(account, &mail, None).unwrap()
}

#[gpui::test]
fn mail_that_stopped_shows_a_card_and_marks_the_outbox(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let id = queue(&store, "Offer");
    store.outbox_failed(id, OutboxState::Stopped, "add the attachment again", 0).unwrap();
    let (view, _rec, cx) = open_with(cx, store);
    assert!(cx.debug_bounds("unsent-card").is_some(), "told at start, not only behind the Outbox button");

    click(cx, "unsent-later");
    assert!(cx.debug_bounds("unsent-card").is_none());
    assert!(cx.debug_bounds("outbox-button").is_some());

    // Sent again and refused again: told again.
    view.update(cx, |v, cx| {
        v.state.store().outbox_retry_now(id).unwrap();
        v.refresh_outbox(cx);
        v.state.store().outbox_failed(id, OutboxState::Stopped, "refused", 0).unwrap();
        v.refresh_outbox(cx);
    });
    cx.run_until_parked();
    click(cx, "unsent-open");
    assert!(cx.debug_bounds("outbox").is_some());
    assert!(cx.debug_bounds("unsent-card").is_none());
}

#[gpui::test]
fn a_rule_that_gave_up_is_on_screen_once(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    let (account, trash) = view.read_with(cx, |v, _| {
        let tree = &v.state.accounts[0];
        let trash = tree.folders.iter().find(|f| f.role == Some(FolderRole::Trash)).unwrap();
        (tree.account.id, trash.id)
    });
    assert!(cx.debug_bounds("rule-card").is_none());
    let trouble = RuleTrouble::GaveUp(trash);
    rec.events.try_send(Event::RuleFailed { account, trouble }).unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("rule-card").is_some());
    view.read_with(cx, |v, _| {
        let line = v.state.rule_card().unwrap().1;
        assert_eq!(line, "A rule could not move a mail to \"Trash\". It is still in your Inbox.");
        assert_eq!(v.state.notices.len(), 1, "kept in the problem list too");
    });

    click(cx, "rule-later");
    assert!(cx.debug_bounds("rule-card").is_none());
    rec.events.try_send(Event::RuleFailed { account, trouble }).unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("rule-card").is_none(), "the next mail hits the same trouble");

    rec.events.try_send(Event::RuleFailed { account, trouble: RuleTrouble::Unavailable(trash) }).unwrap();
    cx.run_until_parked();
    click(cx, "rule-show");
    assert!(cx.debug_bounds("rules-dialog").is_some());
    assert!(cx.debug_bounds("rule-card").is_none());
}

#[gpui::test]
fn the_card_of_a_rule_goes_with_its_account(cx: &mut TestAppContext) {
    let store = store_with_mail_and_trash();
    let other = preset(Provider::Custom, "work@example.com", "Work");
    let other = store.insert_account(&other).unwrap();
    let (view, rec, cx) = open_with(cx, store);
    let (account, trash) = view.read_with(cx, |v, _| {
        let tree = &v.state.accounts[0];
        (tree.account.id, tree.folders.iter().find(|f| f.role == Some(FolderRole::Trash)).unwrap().id)
    });
    assert_ne!(account, other);
    rec.events.try_send(Event::RuleFailed { account, trouble: RuleTrouble::GaveUp(trash) }).unwrap();
    rec.events.try_send(Event::AccountRemoved { account: other }).unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("rule-card").is_some(), "another account was removed");
    rec.events.try_send(Event::AccountRemoved { account }).unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("rule-card").is_none(), "its button would open the rules of an account that is gone");
}

#[gpui::test]
fn a_long_line_on_a_card_keeps_clear_of_the_mail_page(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    let long =
        "A folder with a name that is so long that it needs far more than two rows on such a small card ".repeat(3);
    let folder = view.read_with(cx, |v, _| v.state.store().upsert_folder(account, &long, Some("/"), None).unwrap());
    view.update(cx, |v, _| v.state.reload());
    rec.events.try_send(Event::RuleFailed { account, trouble: RuleTrouble::GaveUp(folder) }).unwrap();
    cx.run_until_parked();
    let card = cx.debug_bounds("rule-card").unwrap();
    let room = view.read_with(cx, |v, _| {
        let pane = if v.layout.show_activity { v.layout.activity_h + crate::view::HANDLE } else { 0. };
        v.corner_card_room() + pane
    });
    let status_top = cx.update(|window, _| window.viewport_size().height) - px(crate::view::STATUS_BAR_H);
    assert!(card.top() >= status_top - px(room), "the card {card:?} stays in its {room} pixels above {status_top:?}");
}

#[gpui::test]
fn closing_with_mail_waiting_asks_first(cx: &mut TestAppContext) {
    let store = store_with_mail();
    queue_later(&store);
    let (view, _rec, cx) = open_with(cx, store);
    view.update(cx, |v, cx| assert!(!v.prepare_main_close(cx), "the window stays"));
    cx.run_until_parked();
    assert!(cx.debug_bounds("close-question").is_some());

    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("close-question").is_none());

    view.update(cx, |v, cx| v.quit_app(cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(!v.has_quit, "Ctrl+Q asks too"));
    click(cx, "close-keep");
    view.read_with(cx, |v, _| assert!(!v.has_quit));

    view.update(cx, |v, cx| v.quit_app(cx));
    cx.run_until_parked();
    click(cx, "close-anyway");
    view.read_with(cx, |v, _| assert!(v.has_quit));
}

#[gpui::test]
fn the_restart_for_an_update_asks_about_waiting_mail_too(cx: &mut TestAppContext) {
    let store = store_with_mail();
    queue_later(&store);
    let (view, _rec, cx) = open_with(cx, store);
    let ready = crate::state::Update::Ready { version: "9.9.9".into(), path: "download".into() };
    let restart = |view: &Entity<MailView>, cx: &mut VisualTestContext| {
        view.update(cx, |v, cx| {
            v.installing.replaced = Some(("rustle-new".into(), "9.9.9".into()));
            v.state.update = ready.clone();
            v.update_clicked(&ready, cx);
        });
        cx.run_until_parked();
    };
    restart(&view, cx);
    assert!(cx.debug_bounds("close-question").is_some(), "asked, not restarted at once");
    view.read_with(cx, |v, _| assert!(!v.has_quit));

    click(cx, "close-keep");
    view.read_with(cx, |v, _| {
        assert!(!v.has_quit);
        assert!(!v.updating && !v.installing.restarting, "the button works again");
    });

    restart(&view, cx);
    click(cx, "close-anyway");
    view.read_with(cx, |v, _| {
        assert!(v.has_quit);
        assert!(v.installing.restarting, "Close anyway goes on with the restart");
    });
    crate::installer::cancel_restart();
}

#[gpui::test]
fn quitting_while_the_restart_question_is_open_does_not_restart(cx: &mut TestAppContext) {
    let store = store_with_mail();
    queue_later(&store);
    let (view, _rec, cx) = open_with(cx, store);
    let ready = crate::state::Update::Ready { version: "9.9.9".into(), path: "download".into() };
    view.update(cx, |v, cx| {
        v.installing.replaced = Some(("rustle-new".into(), "9.9.9".into()));
        v.state.update = ready.clone();
        v.update_clicked(&ready, cx);
        v.quit_app(cx);
    });
    cx.run_until_parked();
    click(cx, "close-anyway");
    view.read_with(cx, |v, _| {
        assert!(v.has_quit);
        assert!(!v.installing.restarting, "the last thing asked was to quit");
    });
}

/// A mail that is going out now, and one that waits behind it (review 23 Dec 2026, ENGINE-SEND-1).
fn queue_going_out(store: &Store) -> (OutboxId, OutboxId) {
    let sending = queue(store, "Offer for Friday");
    assert!(store.outbox_claim(sending).unwrap());
    (sending, queue(store, "Happy birthday"))
}

#[gpui::test]
fn closing_while_mail_is_going_out_asks_first(cx: &mut TestAppContext) {
    let store = store_with_mail();
    queue_going_out(&store);
    let (view, _rec, cx) = open_with(cx, store);
    view.update(cx, |v, cx| assert!(!v.prepare_main_close(cx), "the window stays"));
    cx.run_until_parked();
    assert!(cx.debug_bounds("close-question").is_some());
    let first = cx.debug_bounds("close-row-Offer for Friday-sending now").expect("the one going out");
    let second = cx.debug_bounds("close-row-Happy birthday-waiting").expect("the one behind it");
    assert!(first.top() < second.top(), "the one going out comes first");

    cx.simulate_keystrokes("escape");
    view.update(cx, |v, cx| v.quit_app(cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(!v.has_quit, "Ctrl+Q asks too"));
}

#[gpui::test]
fn the_close_question_drops_mail_that_has_gone_out(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (sending, waiting) = queue_going_out(&store);
    let (view, rec, cx) = open_with(cx, store.clone());
    view.update(cx, |v, cx| assert!(!v.prepare_main_close(cx)));
    cx.run_until_parked();

    store.outbox_sent(sending).unwrap();
    assert!(store.outbox_claim(waiting).unwrap());
    rec.events.try_send(Event::OutboxChanged).unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("close-question").is_some());
    assert!(cx.debug_bounds("close-row-Offer for Friday-sending now").is_none(), "it went out");
    assert!(cx.debug_bounds("close-row-Happy birthday-sending now").is_some(), "the next one goes now");

    store.outbox_sent(waiting).unwrap();
    rec.events.try_send(Event::OutboxChanged).unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("close-question").is_none(), "nothing left to ask about");
    view.read_with(cx, |v, _| assert!(!v.has_quit, "Rustle does not close by itself"));
    cx.simulate_keystrokes("ctrl-n");
    assert!(compose_of(&view, cx).is_some(), "the keyboard is back");
}

#[gpui::test]
fn closing_right_after_send_lists_the_mail_not_yet_in_the_outbox(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("ctrl-enter");
    assert!(compose_of(&view, cx).unwrap().read_with(cx, |c, _| c.busy), "the engine has not answered");
    view.update(cx, |v, cx| assert!(!v.prepare_main_close(cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("close-row-(no subject)-waiting").is_some());
}

#[gpui::test]
fn the_lock_counts_mail_that_is_going_out(cx: &mut TestAppContext) {
    let store = store_with_mail();
    queue_going_out(&store);
    let line = lock_line_of(cx, store);
    assert_eq!(line, "1 mail was still being sent. 1 mail waits until you unlock (due now).");
}

fn lock_line_of(cx: &mut TestAppContext, store: Store) -> String {
    let (view, _rec, cx) = open_with(cx, store);
    let slot: Arc<dyn KeySlot> = Arc::new(MemorySlot::default());
    let key = Vault::new(&*slot).open_without_password().unwrap().unwrap();
    let password = format!("{}-made-up", std::process::id()).repeat(2);
    Vault::new(&*slot).set_password(&key, &password).unwrap();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let into = seen.clone();
    cx.update(|_, cx| cx.subscribe(&view, move |_, l: &Locked, _| into.borrow_mut().push(l.clone())).detach());
    view.update(cx, |v, cx| {
        v.away.away.probes = crate::away::Probes::NONE;
        v.use_security(Some(Security { slot, key }), cx);
        v.lock_now(Why::Asked, cx);
    });
    cx.run_until_parked();
    seen.borrow()[0].mail_waits.clone().expect("the unlock screen is told")
}

#[gpui::test]
fn the_lock_says_that_mail_waits(cx: &mut TestAppContext) {
    let store = store_with_mail();
    queue_later(&store);
    let line = lock_line_of(cx, store);
    assert!(line.starts_with("1 mail waits until you unlock"), "{line}");
    assert!(!line.contains("Offer") && !line.contains("anna"), "no names or subjects: {line}");
}

#[gpui::test]
fn more_than_one_recipient_is_listed_under_the_field(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("a@evil.example");
    assert!(cx.debug_bounds("chips-to").is_none(), "one address shows in the field itself");
    cx.simulate_input(", anna@example.be");
    cx.run_until_parked();
    assert!(cx.debug_bounds("chips-to").is_some());

    click(cx, "chip-to-0");
    let compose = compose_of(&view, cx).unwrap();
    assert_eq!(compose.read_with(cx, |c, cx| c.fields(cx)).0, "anna@example.be");
    assert!(cx.debug_bounds("chips-to").is_none());
}
