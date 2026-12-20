//! Lock when away (see `view/away.rs` and `crate::away`).

use std::time::{Duration, Instant};

use rustle_storage::{KeySlot, MemorySlot, Vault};

use super::*;
use crate::away::{CHECK_EVERY, Why};
use crate::lock::Security;
use crate::view::Locked;

/// A key with an unlock password set (made up each run), as the app has after unlocking.
fn security_with_password() -> Security {
    let slot: Arc<dyn KeySlot> = Arc::new(MemorySlot::default());
    let key = Vault::new(&*slot).open_without_password().unwrap().unwrap();
    let password = format!("{:?}", Instant::now()) + "-made-up";
    Vault::new(&*slot).set_password(&key, &password).unwrap();
    Security { slot, key }
}

fn security_without_password() -> Security {
    let slot: Arc<dyn KeySlot> = Arc::new(MemorySlot::default());
    let key = Vault::new(&*slot).open_without_password().unwrap().unwrap();
    Security { slot, key }
}

/// Every lock the main window asks for.
fn locks(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Rc<RefCell<Vec<Why>>> {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let into = seen.clone();
    cx.update(|_, cx| cx.subscribe(view, move |_, locked: &Locked, _| into.borrow_mut().push(locked.why)).detach());
    seen
}

#[gpui::test]
fn lock_now_keeps_the_draft_closes_the_mail_windows_and_lets_go_of_the_view(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail_and_trash());
    view.update(cx, |v, cx| {
        v.away.away.probes = crate::away::Probes::NONE;
        v.use_security(Some(security_with_password()), cx);
    });
    let locked = locks(&view, cx);

    // A mail in its own window, and a mail being written.
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(first, RAW_WITH_ATTACHMENT).unwrap());
    double_click(cx, "message-0");
    assert_eq!(cx.windows().len(), 2);
    let drafts_before = view.read_with(cx, |v, _| v.state.store().list_drafts().unwrap().len());
    cx.simulate_keystrokes("ctrl-n");
    assert!(compose_of(&view, cx).is_some());
    cx.simulate_input("someone@example.net");
    cx.run_until_parked();

    // Settings > Lock now.
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    pick(cx, "lock-now");
    cx.run_until_parked();

    assert_eq!(*locked.borrow(), vec![Why::Asked]);
    let drafts = view.read_with(cx, |v, _| v.state.store().list_drafts().unwrap().len());
    assert_eq!(drafts, drafts_before + 1, "what was being written is kept as a draft");
    assert!(view.read_with(cx, |v, _| v.reader_windows().is_empty()));
    assert_eq!(cx.windows().len(), 1, "the one-mail window is closed");

    // A second lock (a later timer tick) does nothing.
    view.update(cx, |v, cx| v.lock_now(Why::Idle, cx));
    cx.run_until_parked();
    assert_eq!(locked.borrow().len(), 1);

    // main.rs then closes the window. Nothing may keep the view (and its store and key) alive.
    let weak = view.downgrade();
    drop(view);
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
    assert!(weak.upgrade().is_none(), "the mail view, with the store and the key, is gone");
}

#[gpui::test]
fn a_snoozed_graph_alarm_notifies_again_after_lock_and_two_resource_changes(cx: &mut TestAppContext) {
    use crate::reminders::tests::graph::{graph_url, save_graph};

    let (store, cal, _) = crate::calendar_state::tests::store_with_events();
    save_graph(&store, cal, "A", "meeting", 15);
    cx.update(crate::notify::identify);
    let (view, _rec, cx) = open_with(cx, store.clone());
    let check = |view: &Entity<MailView>, cx: &mut VisualTestContext, minute| {
        // The Graph fixture starts at 09:00 UTC, regardless of the machine's zone.
        let instant = crate::reminders::tests::at(14, 8, minute).and_utc();
        view.update(cx, |v, cx| {
            v.fixed_now = Some(v.calendar.read(cx).state.zone().show(instant));
            v.plan_reminders(cx);
        });
        cx.run_until_parked();
    };
    check(&view, cx, 45);
    assert_eq!(cx.shown_system_notifications().len(), 1);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let into = seen.clone();
    cx.update(|_, cx| cx.subscribe(&view, move |_, l: &Locked, _| into.borrow_mut().push(l.clone())).detach());
    view.update(cx, |v, cx| {
        v.away.away.probes = crate::away::Probes::NONE;
        v.use_security(Some(security_with_password()), cx);
        v.lock_now(Why::Asked, cx);
    });
    cx.run_until_parked();
    let kept = seen.borrow()[0].reminders.clone();
    assert!(cx.delivered_system_notifications().is_empty());

    store.delete_calendar_objects(cal, &[graph_url("A")]).unwrap();
    save_graph(&store, cal, "B", "meeting", 15);
    let (again, _rec, cx) = open_with(cx, store.clone());
    again.update(cx, |v, _| v.restore_reminders(kept));
    check(&again, cx, 46);
    assert_eq!(cx.shown_system_notifications().len(), 1, "the restored line is silent");
    click(cx, "reminder-snooze-0");
    assert!(cx.debug_bounds("reminder-bar").is_none());

    store.delete_calendar_objects(cal, &[graph_url("B")]).unwrap();
    save_graph(&store, cal, "A", "meeting", 15);
    check(&again, cx, 55);
    assert!(cx.debug_bounds("reminder-bar").is_none());
    assert_eq!(cx.shown_system_notifications().len(), 1);
    check(&again, cx, 56);
    assert!(cx.debug_bounds("reminder-0").is_some());
    assert_eq!(cx.shown_system_notifications().len(), 2, "one fresh notice when the snooze ends");
    check(&again, cx, 57);
    assert_eq!(cx.shown_system_notifications().len(), 2);
}

#[gpui::test]
fn locks_after_the_idle_time(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| {
        v.settings.lock_after_minutes = 5;
        v.away.away.probes = crate::away::Probes::NONE;
        v.use_security(Some(security_with_password()), cx);
    });
    let locked = locks(&view, cx);

    cx.executor().advance_clock(CHECK_EVERY);
    cx.run_until_parked();
    assert!(locked.borrow().is_empty(), "just used");

    view.update(cx, |v, _| v.away.away.last_key = Instant::now() - Duration::from_secs(5 * 60 + 1));
    cx.executor().advance_clock(CHECK_EVERY);
    cx.run_until_parked();
    assert_eq!(*locked.borrow(), vec![Why::Idle]);
}

/// Without an unlock password the key opens by itself: there is nothing to lock with.
#[gpui::test]
fn without_a_password_nothing_locks_and_settings_does_not_offer_it(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| {
        v.settings.lock_after_minutes = 5;
        v.away.away.probes = crate::away::Probes::NONE;
        v.use_security(Some(security_without_password()), cx);
        v.away.away.last_key = Instant::now() - Duration::from_secs(3600);
    });
    let locked = locks(&view, cx);
    cx.executor().advance_clock(CHECK_EVERY * 3);
    cx.run_until_parked();
    view.update(cx, |v, cx| v.lock_now(Why::Asked, cx));
    cx.run_until_parked();
    assert!(locked.borrow().is_empty());

    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    let privacy = center(cx, "settings-tab-privacy-and-security");
    cx.simulate_click(privacy, gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("password-set").is_some());
    assert!(cx.debug_bounds("lock-now").is_none());
    assert!(cx.debug_bounds("lock-after-15").is_none());
}

/// An open folder dialog (like a calendar event form) cannot be kept; the lock still goes on, and says so.
#[gpui::test]
fn a_lock_says_what_it_could_not_keep(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| {
        v.away.away.probes = crate::away::Probes::NONE;
        v.use_security(Some(security_with_password()), cx);
    });
    let seen = Rc::new(RefCell::new(Vec::new()));
    let into = seen.clone();
    cx.update(|_, cx| cx.subscribe(&view, move |_, l: &Locked, _| into.borrow_mut().push(l.clone())).detach());
    view.update(cx, |v, cx| {
        let account = v.state.accounts[0].account.id;
        v.ask_folder(crate::folder_dialog::FolderAsk::New { account, parent: None }, cx);
        v.lock_now(Why::WindowsLocked, cx);
    });
    cx.run_until_parked();
    let seen = seen.borrow();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].why, Why::WindowsLocked);
    assert!(seen[0].not_kept.as_deref().unwrap().contains("folder name"));
}

#[gpui::test]
fn an_idle_lock_reports_unsaved_contact_changes_without_saving_or_exposing_them(cx: &mut TestAppContext) {
    recover_contact_form(cx, false);
}

#[gpui::test]
fn an_edited_contact_reopens_after_unlock_and_requires_an_explicit_save(cx: &mut TestAppContext) {
    recover_contact_form(cx, true);
}

fn recover_contact_form(app: &mut TestAppContext, existing: bool) {
    let security = security_with_password();
    let (view, store, _rec, cx) = open_contacts(app);
    view.update(cx, |v, cx| {
        v.settings.lock_after_minutes = 5;
        v.away.away.probes = crate::away::Probes::NONE;
        v.use_security(Some(security.clone()), cx);
    });
    let seen = Rc::new(RefCell::new(Vec::new()));
    let into = seen.clone();
    cx.update(|_, cx| cx.subscribe(&view, move |_, l: &Locked, _| into.borrow_mut().push(l.clone())).detach());

    click(cx, "contacts-new");
    view.read_with(cx, |v, cx| assert!(!v.contacts.read(cx).has_unsaved_contact(cx)));
    let original = if existing {
        cx.simulate_input("Original");
        cx.simulate_keystrokes("tab");
        cx.simulate_input("alex@example.org");
        click(cx, "contact-form-save");
        let id = store.list_people().unwrap().iter().find_map(|p| p.own).unwrap();
        click(cx, "contact-edit");
        cx.simulate_keystrokes("ctrl-a");
        cx.simulate_input("Alex");
        Some(id)
    } else {
        cx.simulate_input("Alex");
        cx.simulate_keystrokes("tab");
        cx.simulate_input("alex@example.org");
        None
    };
    view.update(cx, |v, _| v.away.away.last_key = Instant::now() - Duration::from_secs(5 * 60 + 1));
    cx.executor().advance_clock(CHECK_EVERY);
    cx.run_until_parked();

    let seen = seen.borrow();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].why, Why::Idle);
    assert!(seen[0].not_kept.as_deref().unwrap().contains("Contact changes are held in memory"));
    assert!(!format!("{:?}", seen[0]).contains("Alex"));
    let contact = seen[0].contact.as_ref().unwrap();
    drop(view);
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();

    let (view, _rec, cx) = open_with(app, store.clone());
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.use_security(Some(security), cx);
            v.recover_contact(contact, window, cx);
        });
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("contact-form").is_some());
    view.read_with(cx, |v, cx| assert!(v.contacts.read(cx).has_unsaved_contact(cx)));
    view.update(cx, |v, cx| {
        assert!(!v.prepare_main_close(cx));
        v.quit_app(cx);
        assert!(!v.has_quit);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("contact-form-error").is_some());
    if let Some(id) = original {
        assert_eq!(store.own_contact(id).unwrap().unwrap().0, "Original");
    } else {
        assert!(store.list_people().unwrap().iter().all(|p| p.own.is_none()));
    }
    click(cx, "contact-form-save");
    let ids = store.list_people().unwrap().iter().filter_map(|p| p.own).collect::<Vec<_>>();
    assert_eq!(ids.len(), 1);
    if let Some(id) = original {
        assert_eq!(ids[0], id);
    }
    let (name, emails) = store.own_contact(ids[0]).unwrap().unwrap();
    assert_eq!(name, "Alex");
    assert_eq!(emails, ["alex@example.org"]);
    assert!(view.update(cx, |v, cx| v.keep_drafts_before_closing(cx)));
}

#[gpui::test]
fn recovered_contact_survives_an_update_request_and_a_second_lock(cx: &mut TestAppContext) {
    let security = security_with_password();
    let contact = security.key.lock_contact(None, "Alex", "alex@example.org").unwrap();
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    let seen = Rc::new(RefCell::new(Vec::new()));
    let into = seen.clone();
    cx.update(|window, cx| {
        cx.subscribe(&view, move |_, l: &Locked, _| into.borrow_mut().push(l.clone())).detach();
        view.update(cx, |v, cx| {
            v.use_security(Some(security.clone()), cx);
            v.recover_contact(&contact, window, cx);
            let ready = crate::state::Update::Ready { version: "0.9.0".into(), path: "r.exe".into() };
            v.state.update = ready.clone();
            v.update_clicked(&ready, cx);
        });
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("contact-form-error").is_some());
    view.update(cx, |v, cx| v.lock_now(Why::Asked, cx));
    cx.run_until_parked();
    let locked = seen.borrow();
    let saved = locked[0].contact.as_ref().unwrap();
    assert_eq!(security.key.unlock_contact(saved).unwrap(), (None, "Alex".into(), "alex@example.org".into()));
}

/// Setting a password in Settings turns locking on at once, without a restart.
#[gpui::test]
fn a_password_set_later_turns_locking_on(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    let security = security_without_password();
    view.update(cx, |v, cx| {
        v.away.away.probes = crate::away::Probes::NONE;
        v.use_security(Some(security.clone()), cx);
    });
    let password = format!("{:?}", Instant::now()) + "-made-up";
    Vault::new(&*security.slot).set_password(&security.key, &password).unwrap();
    view.update(cx, |v, _| v.password_changed());
    let locked = locks(&view, cx);
    view.update(cx, |v, cx| v.lock_now(Why::Asked, cx));
    cx.run_until_parked();
    assert_eq!(*locked.borrow(), vec![Why::Asked]);
}

/// The settings row: how long, Windows lock and sleep, and Lock now.
#[gpui::test]
fn settings_change_the_lock_time_and_the_windows_switch(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| {
        v.away.away.probes = crate::away::Probes::NONE;
        v.use_security(Some(security_with_password()), cx);
    });
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    pick(cx, "lock-after-60");
    pick(cx, "lock-with-windows");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.settings.lock_after_minutes, 60);
        assert!(!v.settings.lock_with_windows);
    });
}

/// Review finding: a lock while a mail was being handed to the engine lost it. The lock now
/// waits for that. (After `SEND_WAIT` it locks anyway and keeps the mail in Drafts too.)
#[gpui::test]
fn a_lock_waits_for_a_mail_being_sent(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| {
        v.settings.lock_after_minutes = 5;
        v.away.away.probes = crate::away::Probes::NONE;
        v.use_security(Some(security_with_password()), cx);
    });
    let away_for_long = |v: &mut MailView| v.away.away.last_key = Instant::now() - Duration::from_secs(3600);
    let locked = locks(&view, cx);
    cx.simulate_keystrokes("ctrl-n");
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, _| c.busy = true);

    view.update(cx, |v, cx| {
        away_for_long(v);
        v.lock_now(Why::Idle, cx);
    });
    cx.executor().advance_clock(CHECK_EVERY);
    cx.run_until_parked();
    assert!(locked.borrow().is_empty(), "waits while the mail is being sent");

    compose.update(cx, |c, _| c.busy = false);
    cx.executor().advance_clock(CHECK_EVERY);
    cx.run_until_parked();
    assert_eq!(*locked.borrow(), vec![Why::Idle], "locks on the next check");
}

/// Review finding: where Windows cannot say how long the user was away, only key presses
/// counted, so reading with the mouse alone locked Rustle.
#[gpui::test]
fn the_mouse_counts_as_being_here(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| {
        v.settings.lock_after_minutes = 5;
        v.away.away.probes = crate::away::Probes::NONE;
        v.use_security(Some(security_with_password()), cx);
        v.away.away.last_key = Instant::now() - Duration::from_secs(3600);
    });
    let locked = locks(&view, cx);
    let at = center(cx, "message-0");
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.executor().advance_clock(CHECK_EVERY);
    cx.run_until_parked();
    assert!(locked.borrow().is_empty());
}

/// Review finding: a one-mail window still opening when the lock came was not in the list to
/// close, and stayed on screen with the mail. Every one-mail window now follows the lock itself.
#[gpui::test]
fn a_mail_window_the_lock_missed_closes_itself(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail_and_trash());
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(first, RAW_WITH_ATTACHMENT).unwrap());
    double_click(cx, "message-0");
    assert_eq!(cx.windows().len(), 2);
    // As if the window opened just after the lock took the list.
    view.update(cx, |v, _| {
        v.readers.clear();
        v.away.away.locking = true;
    });
    cx.executor().advance_clock(CHECK_EVERY);
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1, "the one-mail window closed itself");

    // A window that opens after the lock closes at once, without waiting for a check.
    let main = view.downgrade();
    let (store, engine, logs, settings) = view
        .read_with(cx, |v, _| (v.state.store().clone(), v.engine.commands_only(), v.logs.clone(), v.settings.clone()));
    cx.update(|_, cx| {
        cx.open_window(Default::default(), move |_, cx| {
            cx.new(|cx| MailView::reader(store, engine, logs, first, settings, main, cx))
        })
        .detach();
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1, "closed before the next check");
}

/// Review finding: a reply being sent from a one-mail window did not hold the lock back.
#[gpui::test]
fn a_lock_waits_for_a_reply_being_sent_from_a_mail_window(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail_and_trash());
    view.update(cx, |v, cx| {
        v.settings.lock_after_minutes = 5;
        v.away.away.probes = crate::away::Probes::NONE;
        v.use_security(Some(security_with_password()), cx);
    });
    let locked = locks(&view, cx);
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(first, RAW_WITH_ATTACHMENT).unwrap());
    double_click(cx, "message-0");
    let (_, reader, mut own) = own_windows(&view, cx).remove(0);
    own.simulate_keystrokes("ctrl-r");
    let compose = reader.read_with(&own, |r, _| r.compose.as_deref().cloned()).expect("a reply");
    compose.update(&mut own, |c, _| c.busy = true);

    view.update(cx, |v, cx| {
        v.away.away.last_key = Instant::now() - Duration::from_secs(3600);
        v.lock_now(Why::Idle, cx);
    });
    cx.run_until_parked();
    assert!(locked.borrow().is_empty(), "waits for the reply being sent");

    compose.update(&mut own, |c, _| c.busy = false);
    cx.executor().advance_clock(CHECK_EVERY);
    cx.run_until_parked();
    assert_eq!(*locked.borrow(), vec![Why::Idle]);
}

/// Review finding: after the wait, a mail still being sent was neither kept nor mentioned.
/// It is now kept in Drafts too, and the unlock screen says so.
#[gpui::test]
fn a_mail_still_sending_after_the_wait_is_kept_and_mentioned(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| {
        v.away.away.probes = crate::away::Probes::NONE;
        v.use_security(Some(security_with_password()), cx);
    });
    let seen = Rc::new(RefCell::new(Vec::new()));
    let into = seen.clone();
    cx.update(|_, cx| cx.subscribe(&view, move |_, l: &Locked, _| into.borrow_mut().push(l.clone())).detach());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("someone@example.net");
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, _| c.busy = true);
    let drafts_before = view.read_with(cx, |v, _| v.state.store().list_drafts().unwrap().len());

    view.update(cx, |v, cx| {
        v.away.waiting = Some((Why::Slept, Instant::now() - crate::view::away::SEND_WAIT));
        v.lock_now(Why::Slept, cx);
    });
    cx.run_until_parked();
    let seen = seen.borrow();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].not_kept.as_deref().unwrap().contains("Drafts"));
    let drafts = view.read_with(cx, |v, _| v.state.store().list_drafts().unwrap().len());
    assert_eq!(drafts, drafts_before + 1);
}

/// Review finding: an idle lock that waited for a send still fired after the user came back.
#[gpui::test]
fn a_waiting_idle_lock_is_dropped_when_the_user_is_back(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| {
        v.settings.lock_after_minutes = 5;
        v.away.away.probes = crate::away::Probes::NONE;
        v.use_security(Some(security_with_password()), cx);
        v.away.waiting = Some((Why::Idle, Instant::now()));
    });
    let locked = locks(&view, cx);
    cx.executor().advance_clock(CHECK_EVERY);
    cx.run_until_parked();
    assert!(locked.borrow().is_empty());
    assert!(view.read_with(cx, |v, _| v.away.waiting.is_none()));
}

/// Review finding: Lock now waited up to 30 seconds for a mail being sent, with the mail on
/// screen. It locks at once now (security first) and keeps that mail in Drafts too.
#[gpui::test]
fn lock_now_does_not_wait_for_a_mail_being_sent(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| {
        v.away.away.probes = crate::away::Probes::NONE;
        v.use_security(Some(security_with_password()), cx);
    });
    let locked = locks(&view, cx);
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("someone@example.net");
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, _| c.busy = true);
    let drafts_before = view.read_with(cx, |v, _| v.state.store().list_drafts().unwrap().len());
    view.update(cx, |v, cx| v.lock_now(Why::Asked, cx));
    cx.run_until_parked();
    assert_eq!(*locked.borrow(), vec![Why::Asked]);
    assert_eq!(view.read_with(cx, |v, _| v.state.store().list_drafts().unwrap().len()), drafts_before + 1);
}

/// Review finding: mouse moves in a one-mail window did not count, so reading there with the
/// mouse only could lock Rustle where Windows cannot say how long the user was away.
#[gpui::test]
fn the_mouse_in_a_mail_window_counts_as_being_here(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail_and_trash());
    view.update(cx, |v, cx| {
        v.settings.lock_after_minutes = 5;
        v.away.away.probes = crate::away::Probes::NONE;
        v.use_security(Some(security_with_password()), cx);
    });
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(first, RAW_WITH_ATTACHMENT).unwrap());
    double_click(cx, "message-0");
    let (_, _, mut own) = own_windows(&view, cx).remove(0);
    let long_ago = Instant::now() - Duration::from_secs(3600);
    view.update(cx, |v, _| v.away.away.last_key = long_ago);
    own.simulate_mouse_move(gpui::point(px(200.), px(200.)), None, Modifiers::none());
    own.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.away.away.last_key > long_ago));
}

/// Review finding: a short read error of the key slot at start counted as "password set" for
/// the whole session, so Rustle could lock without a password. The slot is read again first.
#[gpui::test]
fn no_lock_when_the_slot_turns_out_to_have_no_password(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| {
        v.away.away.probes = crate::away::Probes::NONE;
        v.use_security(Some(security_without_password()), cx);
        // As if the first read had failed.
        v.away.away.password_set = true;
    });
    let locked = locks(&view, cx);
    view.update(cx, |v, cx| v.lock_now(Why::Asked, cx));
    cx.run_until_parked();
    assert!(locked.borrow().is_empty());
    assert!(!view.read_with(cx, |v, _| v.away.away.password_set));
}

#[gpui::test]
fn lock_now_closes_text_and_popped_compose_windows_and_blanks_view(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| {
        v.away.away.probes = crate::away::Probes::NONE;
        v.use_security(Some(security_with_password()), cx);
    });
    let _locked = locks(&view, cx);

    open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
    cx.simulate_keystrokes("ctrl-u");
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("popped@example.net");
    view.update(cx, |v, cx| v.pop_out_compose(cx));
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 3, "main window + source TextWindow + popped ComposeWindow");

    let drafts_before = view.read_with(cx, |v, _| v.state.store().list_drafts().unwrap().len());
    view.update(cx, |v, cx| v.lock_now(Why::Asked, cx));
    cx.run_until_parked();

    assert_eq!(cx.windows().len(), 1, "source and popped compose windows closed");
    assert!(view.read_with(cx, |v, _| v.popped_windows().is_empty()));
    let drafts_after = view.read_with(cx, |v, _| v.state.store().list_drafts().unwrap().len());
    assert_eq!(drafts_after, drafts_before + 1, "popped compose kept as a draft");
}

#[gpui::test]
fn lock_now_flushes_held_delete_and_clears_own_clipboard(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    cx.simulate_keystrokes("down");
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    rec.take();
    view.update(cx, |v, cx| {
        v.away.away.probes = crate::away::Probes::NONE;
        v.use_security(Some(security_with_password()), cx);
        crate::view::write_clipboard("secret from mail".to_string(), cx);
    });
    let _locked = locks(&view, cx);

    // Press Delete: the delete is held for 5s undo, not yet sent to the engine.
    cx.simulate_keystrokes("delete");
    cx.run_until_parked();
    assert_eq!(moves_and_deletes(&rec), vec![], "delete starts held for undo");
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("secret from mail"));

    // Locking immediately flushes the held delete and clears Rustle's clipboard text.
    view.update(cx, |v, cx| v.lock_now(Why::Asked, cx));
    cx.run_until_parked();
    assert_eq!(
        moves_and_deletes(&rec),
        vec![Command::Delete(vec![first])],
        "lock_now flushed the held delete before shutting down the engine"
    );
    assert!(
        cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default().is_empty(),
        "clipboard cleared on lock"
    );
}

#[gpui::test]
fn a_failed_save_keeps_the_editor_and_lock_recovers_the_latest_version(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let security = security_with_password();
    view.update(cx, |v, cx| v.use_security(Some(security.clone()), cx));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let into = seen.clone();
    cx.update(|_, cx| cx.subscribe(&view, move |_, l: &Locked, _| into.borrow_mut().push(l.clone())).detach());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let editor = compose_of(&view, cx).unwrap();
    assert!(editor.update(cx, |c, cx| c.save_draft(cx)));
    editor.update(cx, |c, cx| {
        c.disconnect_store();
        c.set_body_for_test("Unsaved text", cx);
    });
    cx.simulate_keystrokes("escape");
    assert!(compose_of(&view, cx).is_some());
    assert!(rec.take().is_empty());
    assert!(!view.update(cx, |v, cx| v.keep_drafts_before_closing(cx)));
    view.update(cx, |v, cx| v.lock_now(Why::Asked, cx));
    cx.run_until_parked();
    let locked = seen.borrow();
    let (_, _, draft) = security.key.unlock_draft(&locked[0].drafts[0]).unwrap();
    assert_eq!(draft.body, "Unsaved text");
}

#[gpui::test]
fn an_unconfirmed_group_name_survives_lock_until_enter(cx: &mut TestAppContext) {
    recover_group_input(cx, false);
}

#[gpui::test]
fn an_unconfirmed_member_survives_lock_in_the_original_group(cx: &mut TestAppContext) {
    recover_group_input(cx, true);
}

fn recover_group_input(app: &mut TestAppContext, member: bool) {
    let security = security_with_password();
    let (view, store, _rec, cx) = open_contacts(app);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let into = seen.clone();
    cx.update(|_, cx| cx.subscribe(&view, move |_, l: &Locked, _| into.borrow_mut().push(l.clone())).detach());
    view.update(cx, |v, cx| {
        v.away.away.probes = crate::away::Probes::NONE;
        v.use_security(Some(security.clone()), cx);
    });
    click(cx, "contacts-new-group");
    cx.simulate_input("Family");
    if member {
        cx.simulate_keystrokes("enter");
        cx.simulate_input("alex@example.org");
    }
    let before = store.groups().unwrap();
    view.update(cx, |v, cx| v.lock_now(Why::Idle, cx));
    cx.run_until_parked();
    let locked = seen.borrow()[0].clone();
    assert!(!format!("{locked:?}").contains("Family"));
    assert!(!format!("{locked:?}").contains("alex@example.org"));
    let edits = locked.contact.as_ref().expect("group input held over the lock");
    assert_eq!(store.groups().unwrap(), before);
    drop(view);
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();

    // The original group need no longer be the first one.
    store.add_group("Colleagues").unwrap().unwrap();
    let (view, _rec, cx) = open_with(app, store.clone());
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.use_security(Some(security), cx);
            v.recover_contact(edits, window, cx);
        });
    });
    cx.run_until_parked();
    let groups = store.groups().unwrap();
    assert_eq!(groups.len(), before.len() + 1);
    assert!(groups.iter().all(|g| g.members.is_empty()));
    assert!(cx.debug_bounds(if member { "group-add" } else { "group-new" }).is_some());
    view.update(cx, |v, cx| {
        assert!(!v.prepare_main_close(cx));
        v.quit_app(cx);
        assert!(!v.has_quit);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("groups-error").is_some());
    assert_eq!(store.groups().unwrap(), groups);
    click(cx, if member { "group-add" } else { "group-new" });
    cx.simulate_keystrokes("enter");
    let groups = store.groups().unwrap();
    assert_eq!(groups.len(), 2);
    assert!(groups[0].members.is_empty());
    assert_eq!(groups[1].name, "Family");
    if member {
        assert_eq!(groups[1].members[0].1, "alex@example.org");
    }
    assert!(view.update(cx, |v, cx| v.keep_drafts_before_closing(cx)));
}
