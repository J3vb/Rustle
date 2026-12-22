//! A mail in its own window: open, delete, reply, flags, closing with the main window.

use super::*;

/// Jeroen, Dec 2026: "We should also be able to pop out mails separately by double clicking on them."
#[gpui::test]
fn a_double_click_opens_the_mail_in_its_own_window(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    let (first, second) = view.read_with(cx, |v, _| (v.state.messages[0].id, v.state.messages[1].id));
    view.read_with(cx, |v, _| v.state.store().save_body(first, RAW_WITH_ATTACHMENT).unwrap());
    assert_eq!(cx.windows().len(), 1);
    // One click only shows the mail in the reading pane, as before.
    click(cx, "message-0");
    assert_eq!(cx.windows().len(), 1);
    assert!(own_windows(&view, cx).is_empty());

    double_click(cx, "message-0");
    assert_eq!(cx.windows().len(), 2, "the mail has a window of its own");
    let mut windows = own_windows(&view, cx);
    let (id, reader, own) = &mut windows[0];
    assert_eq!(*id, first);
    reader.read_with(own, |r, _| {
        assert_eq!(r.state.messages.len(), 1, "only this mail");
        assert_eq!(r.state.selected().unwrap().id, first);
        assert!(matches!(&r.state.body, BodyView::Ready(i, b) if *i == first && b.text.contains("See attached.")));
    });
    assert_eq!(drawn(own, &["reader", "reading", "reply", "delete"]), vec!["reader", "reading", "reply", "delete"]);
    assert!(drawn(own, &["sidebar", "message-0", "screen-calendar", "new-message"]).is_empty(), "no lists, no tabs");

    own.simulate_keystrokes("b");
    assert!(reader.read_with(own, |r, _| r.snooze_menu));
    own.simulate_keystrokes("escape");
    assert!(!reader.read_with(own, |r, _| r.snooze_menu));

    // The main window is free to go to another mail; the own window keeps its mail.
    cx.simulate_keystrokes("down");
    view.read_with(cx, |v, _| assert_eq!(v.state.selected().unwrap().id, second));
    reader.read_with(own, |r, _| assert_eq!(r.state.selected().unwrap().id, first));

    // Ctrl+double-click is choosing rows, not opening: the mail that stays chosen gets no window.
    let row = center(cx, "message-3");
    cx.simulate_click(row, Modifiers::control());
    cx.simulate_event(gpui::MouseDownEvent {
        position: row,
        modifiers: Modifiers::control(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(gpui::MouseUpEvent {
        position: row,
        modifiers: Modifiers::control(),
        button: MouseButton::Left,
        click_count: 2,
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2);
    cx.simulate_keystrokes("escape");

    // The same mail again: no second window for it.
    double_click(cx, "message-0");
    assert_eq!(cx.windows().len(), 2);
    // The right-click menu has it too. This mail is not downloaded yet: the own window asks
    // for it, and the answer reaches it through the main window.
    rec.take();
    right_click(cx, "message-1");
    click(cx, "menu-open-window");
    assert_eq!(cx.windows().len(), 3);
    let mut windows = own_windows(&view, cx);
    let (id, reader, own) = &mut windows[1];
    assert_eq!(*id, second);
    assert!(rec.take().contains(&Command::FetchBody(second)));
    reader.read_with(own, |r, _| assert_eq!(r.state.body, BodyView::Loading(second)));
    view.read_with(cx, |v, _| v.state.store().save_body(second, RAW_WITH_ATTACHMENT).unwrap());
    rec.events.try_send(Event::BodyReady { message: second }).unwrap();
    cx.run_until_parked();
    reader.read_with(own, |r, _| assert!(matches!(&r.state.body, BodyView::Ready(i, _) if *i == second)));
    view.read_with(cx, |v, _| assert!(matches!(&v.state.body, BodyView::Ready(i, _) if *i == second)));
}

#[gpui::test]
fn source_and_zoom_keys_act_on_the_mail_in_its_own_window(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (_, reader, own) = &mut windows[0];
    cx.simulate_keystrokes("down");

    for (key, percent) in [("ctrl-=", 110), ("ctrl-+", 120), ("ctrl--", 110), ("ctrl-0", 100)] {
        own.simulate_keystrokes(key);
        assert_eq!(reader.read_with(own, |r, _| r.zoom.percent()), percent, "{key}");
        assert_eq!(view.read_with(cx, |v, _| v.zoom.percent()), 100);
    }

    own.simulate_keystrokes("ctrl-u");
    own.run_until_parked();
    let source = reader.read_with(own, |r, _| r.text_windows[0]);
    let text = source.read_with(own, |t, cx| t.text(cx)).unwrap();
    assert_eq!(text, crate::view::mail_file::source_text(RAW_WITH_ATTACHMENT));
    assert!(view.read_with(cx, |v, _| v.text_windows.is_empty()));
}

#[gpui::test]
fn delete_in_the_own_window_closes_it_and_the_mail_leaves_the_list(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    let (first, second) = view.read_with(cx, |v, _| (v.state.messages[0].id, v.state.messages[1].id));
    double_click(cx, "message-0");
    rec.take();
    let mut windows = own_windows(&view, cx);
    let (_, _, own) = &mut windows[0];
    own.simulate_keystrokes("delete");
    own.run_until_parked();
    assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(vec![first])]);
    assert_eq!(cx.windows().len(), 1, "the window of a deleted mail closes");
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), 29, "the row is gone from the list at once");
        assert_eq!(v.state.selected().unwrap().id, second, "the next mail is selected");
        assert!(v.state.messages.iter().all(|m| m.id != first));
    });

    // Move does the same, from the own window's button.
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (id, _, own) = windows.last_mut().unwrap();
    assert_eq!(*id, second);
    let archive =
        view.read_with(cx, |v, _| v.state.accounts[0].folders.iter().find(|f| f.path == "Archive/2026").unwrap().id);
    click(own, "move");
    click(own, "move-to-Archive/2026");
    assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: vec![second], to: archive }]);
    assert_eq!(cx.windows().len(), 1);
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 28));
}

#[gpui::test]
fn a_mail_deleted_in_the_main_window_closes_its_own_window(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    double_click(cx, "message-0");
    assert_eq!(cx.windows().len(), 2);
    cx.simulate_keystrokes("delete");
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(vec![first])]);
    // The engine does the work and says so; until then the window stays.
    assert_eq!(cx.windows().len(), 2);
    let (account, place) = view.read_with(cx, |v, _| {
        let place = v.state.store().message_location(first).unwrap();
        v.state.store().delete_uids(place.folder, &[place.uid]).unwrap();
        (v.state.accounts[0].account.id, place)
    });
    assert_eq!(place.account, account);
    rec.events.try_send(Event::Relocated { account, count: 1 }).unwrap();
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1, "its mail is gone, so the window closes");
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 29));
}

#[gpui::test]
fn reply_and_flags_work_in_the_own_window_and_escape_closes_it(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(first, RAW_WITH_ATTACHMENT).unwrap());
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (_, reader, own) = &mut windows[0];
    rec.take();

    // A flag set in the own window shows in the list of the main window, through the engine's answer.
    own.simulate_keystrokes("f");
    assert!(rec.take().iter().any(|c| matches!(c, Command::SetFlags { message, change }
            if *message == first && change.flagged == Some(true))));
    let flags = Flags { seen: true, flagged: true, ..Default::default() };
    rec.events.try_send(Event::FlagsUpdated { message: first, flags }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(v.state.messages[0].flags.flagged));
    reader.read_with(own, |r, _| assert!(r.state.selected().unwrap().flags.flagged));

    // Reply is written in the own window; the main window stays as it is.
    own.simulate_keystrokes("ctrl-r");
    let compose = compose_of(reader, own).expect("reply opened in the own window");
    assert!(compose_of(&view, cx).is_none());
    own.simulate_input("Thanks!");
    own.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => {
            assert_eq!(draft.replying_to, Some(first));
            assert!(draft.body.starts_with("Thanks!"));
        }
        other => panic!("{other:?}"),
    }
    assert!(compose.read_with(own, |c, _| c.busy));
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(1) }).unwrap();
    cx.run_until_parked();
    assert!(compose_of(reader, own).is_none(), "sent: the mail is shown again");
    assert_eq!(cx.windows().len(), 2);

    own.simulate_keystrokes("escape");
    own.run_until_parked();
    assert_eq!(cx.windows().len(), 1, "Esc closes the own window");
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 30, "the mail itself stays"));
}

#[gpui::test]
fn own_windows_follow_the_settings_and_close_with_the_main_window(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let layout = dir.path().join("layout.json");
    let (view, _rec, cx) = open_with_layout(cx, store_with_mail_and_trash(), LayoutFile(Some(layout.clone())));
    double_click(cx, "message-0");
    double_click(cx, "message-2");
    assert_eq!(cx.windows().len(), 3);
    let mut windows = own_windows(&view, cx);
    view.update(cx, |v, cx| {
        let mut s = v.settings.clone();
        s.text_size = crate::settings::TextSize::Large;
        s.ask_before_web_pictures = false;
        v.apply_settings(s, cx);
    });
    cx.run_until_parked();
    for (_, reader, own) in &mut windows {
        reader.read_with(own, |r, _| {
            assert_eq!(r.settings.text_size, crate::settings::TextSize::Large);
            assert!(!r.state.ask_before_web_pictures);
        });
    }
    // An own window never writes the layout file: only the main window does.
    let (_, reader, own) = &mut windows[0];
    own.simulate_resize(gpui::size(px(640.), px(480.)));
    reader.read_with(own, |r, _| assert!(r.layout_file.0.is_none()));

    // Closed with its X, the mail can be opened again.
    own.update(|window, _| window.remove_window());
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2);
    double_click(cx, "message-0");
    assert_eq!(cx.windows().len(), 3);
    assert_eq!(own_windows(&view, cx).len(), 2, "the closed window is forgotten");

    view.update(cx, |v, cx| v.close_readers(cx));
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1, "they close together with the main window");
}

#[gpui::test]
fn snooze_in_a_reader_updates_the_main_window(cx: &mut TestAppContext) {
    let store = store_with_mail();
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.update(|window, cx| crate::notify::open_on_click(window, &view, cx));
    let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
    let at = |hour| day.and_hms_opt(hour, 0, 0).unwrap();
    view.update(cx, |v, _| v.fixed_now = Some(at(9)));
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (id, reader, own) = &mut windows[0];
    let id = *id;
    assert!(store.message_summary(id).unwrap().unwrap().flags.seen);
    reader.update(own, |r, _| r.fixed_now = Some(at(9)));
    own.simulate_keystrokes("b");
    let later = center(own, "snooze-choice-0");
    own.simulate_click(later, Modifiers::none());
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.snoozed[0].0.id, id);
        assert!(v.state.messages.iter().all(|m| m.id != id));
    });

    rec.take();
    view.update(cx, |v, _| v.fixed_now = Some(at(12)));
    cx.executor().advance_clock(Duration::from_secs(21));
    cx.run_until_parked();
    assert!(cx.shown_system_notifications().is_empty());
    view.update(cx, |v, _| v.fixed_now = Some(at(13)));
    cx.executor().advance_clock(Duration::from_secs(21));
    cx.run_until_parked();
    assert!(!store.message_summary(id).unwrap().unwrap().flags.seen);
    assert!(rec.take().iter().any(|c| matches!(c, Command::SetFlagsMany { messages, change }
        if messages.as_slice() == [id] && change.seen == Some(false))));
    view.read_with(cx, |v, _| {
        assert!(v.snoozed.is_empty());
        assert!(v.state.messages.iter().any(|m| m.id == id && !m.flags.seen));
        assert_ne!(v.state.selected().map(|m| m.id), Some(id));
    });
    let shown = cx.shown_system_notifications();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].title.as_ref(), "Snoozed mail is back");
    let tag = shown[0].tag.clone();
    cx.simulate_system_notification_response(gpui::SystemNotificationResponse { tag, action_id: None });
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.state.selected().map(|m| m.id), Some(id)));
}

#[gpui::test]
fn sending_in_the_main_window_does_not_report_success_in_a_reader(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (_, reader, own) = &mut windows[0];
    click(cx, "message-1");
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    rec.events.try_send(Event::MessageSent { account, saved_copy: false, copy_failed: false }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("Sent".into())));
    reader.read_with(own, |r, _| assert!(!matches!(r.state.status, Status::Ok(_))));
    assert!(own.debug_bounds("reader-status").is_none());
}

#[gpui::test]
fn the_reader_finishes_its_own_reply_without_claiming_another_delivery(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(first, RAW_WITH_ATTACHMENT).unwrap());
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (_, reader, own) = &mut windows[0];
    reader.update(own, |r, _| r.settings.undo_send_seconds = 10);
    own.simulate_keystrokes("ctrl-r");
    own.simulate_input("Thanks!");
    own.simulate_keystrokes("ctrl-enter");
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(1) }).unwrap();
    cx.run_until_parked();
    assert!(own.debug_bounds("undo-send").is_some());
    cx.executor().advance_clock(Duration::from_secs(11));
    cx.run_until_parked();
    assert!(own.debug_bounds("undo-send").is_none());
    rec.events.try_send(Event::MessageSent { account, saved_copy: true, copy_failed: false }).unwrap();
    cx.run_until_parked();
    reader.read_with(own, |r, _| assert_eq!(r.state.status, Status::Ok("Your message was queued.".into())));
}

#[gpui::test]
fn a_reader_finishes_adding_its_own_invitation_answer(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_invites());
    open_first_with_body(&view, cx, &invite_mail("REQUEST", ""));
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (_, reader, own) = &mut windows[0];
    click(own, "invite-accept");
    reader.read_with(own, |r, _| assert!(matches!(&r.state.status, Status::Ok(s) if s.starts_with("Adding"))));
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(1) }).unwrap();
    rec.events.try_send(Event::MessageSent { account, saved_copy: false, copy_failed: false }).unwrap();
    cx.run_until_parked();
    reader.read_with(own, |r, _| assert_eq!(r.state.status, Status::Ok("Your answer was queued.".into())));
}

#[gpui::test]
fn refused_reader_reply_keeps_the_editor_and_the_earlier_undo_timer(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cache_for_reading(&view, cx, 0);
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (_, reader, own) = &mut windows[0];
    reader.update(own, |r, _| r.settings.undo_send_seconds = 10);
    own.simulate_keystrokes("ctrl-r");
    own.simulate_input("First reply");
    own.simulate_keystrokes("ctrl-enter");
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(1) }).unwrap();
    cx.run_until_parked();
    assert!(own.debug_bounds("undo-send").is_some());

    own.simulate_keystrokes("ctrl-r");
    own.simulate_input("Second reply");
    rec.refuse.store(true, std::sync::atomic::Ordering::SeqCst);
    own.simulate_keystrokes("ctrl-enter");
    compose_of(reader, own).unwrap().read_with(own, |c, cx| {
        assert!(!c.busy);
        assert!(c.error.as_deref().is_some_and(|e| e.contains("did not accept")));
        assert!(c.typed(cx).body.starts_with("Second reply"));
    });
    cx.update(|_, cx| assert!(!super::super::compose_window::sending_now(cx)));
    assert!(reader.read_with(own, |r, _| r.undo_send_showing()));
    cx.executor().advance_clock(Duration::from_secs(11));
    cx.run_until_parked();
    assert!(reader.read_with(own, |r, _| r.undo_send.is_none()));

    rec.take();
    rec.refuse.store(false, std::sync::atomic::Ordering::SeqCst);
    own.simulate_keystrokes("ctrl-enter");
    let commands = rec.take();
    let [Command::Send { draft, .. }] = commands.as_slice() else { panic!("no retry") };
    assert!(draft.body.starts_with("Second reply"));
}

#[gpui::test]
fn refused_reader_invitation_answer_can_be_retried(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_invites());
    open_first_with_body(&view, cx, &invite_mail("REQUEST", ""));
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (_, reader, own) = &mut windows[0];
    rec.take();
    rec.refuse.store(true, std::sync::atomic::Ordering::SeqCst);
    click(own, "invite-accept");
    reader.read_with(own, |r, _| assert!(matches!(&r.state.status, Status::Error(s) if s.contains("did not accept"))));
    rec.refuse.store(false, std::sync::atomic::Ordering::SeqCst);
    click(own, "invite-accept");
    assert!(matches!(rec.take().as_slice(), [Command::WriteInviteAnswer { .. }]));
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(1) }).unwrap();
    cx.run_until_parked();
    reader.read_with(own, |r, _| assert_eq!(r.state.status, Status::Ok("Your answer was queued.".into())));
}

#[gpui::test]
fn retrying_a_rejected_reply_updates_only_its_reader(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cache_for_reading(&view, cx, 0);
    cache_for_reading(&view, cx, 2);
    double_click(cx, "message-0");
    double_click(cx, "message-2");
    let mut windows = own_windows(&view, cx);
    let [(_, reader, own), (_, other, second)] = windows.as_mut_slice() else { panic!("expected two readers") };
    let untouched = Status::Ok("Different mail".into());
    other.update(second, |v, _| v.state.status = untouched.clone());

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.txt");
    std::fs::write(&path, "notes").unwrap();
    own.simulate_keystrokes("ctrl-r");
    own.simulate_input("Thanks!");
    let editor = compose_of(reader, own).unwrap();
    editor.update(own, |c, cx| c.add_files([path.clone()], cx));
    std::fs::remove_file(&path).unwrap();
    rec.take();
    own.simulate_keystrokes("ctrl-enter");
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    assert!(matches!(rec.take().as_slice(), [Command::Send { draft, .. }] if draft.files == [path]));
    let kept = rustle_engine::Kept::No;
    rec.events.try_send(Event::SendFailed { account, kept, error: "missing file".into() }).unwrap();
    cx.run_until_parked();
    reader.read_with(own, |r, _| assert_eq!(r.state.status, Status::Error("Not sent: missing file".into())));
    other.read_with(second, |r, _| assert_eq!(r.state.status, untouched));

    click(own, "compose-remove-file-0");
    own.simulate_keystrokes("ctrl-enter");
    assert!(matches!(rec.take().as_slice(), [Command::Send { draft, .. }] if draft.files.is_empty()));
    rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(1) }).unwrap();
    cx.run_until_parked();
    assert!(compose_of(reader, own).is_none());
    reader.read_with(own, |r, _| assert_eq!(r.state.status, Status::Ok("Your message was queued.".into())));
    other.read_with(second, |r, _| assert_eq!(r.state.status, untouched));
}

#[gpui::test]
fn sending_later_after_undo_replaces_the_readers_not_sent_status(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cache_for_reading(&view, cx, 0);
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (_, reader, own) = &mut windows[0];
    rec.take();
    own.simulate_keystrokes("ctrl-r");
    own.simulate_input("Thanks!");
    own.simulate_keystrokes("ctrl-enter");
    let Some(Command::Send { account, draft, source }) = rec.take().pop() else { panic!("no reply") };
    let store = view.read_with(cx, |v, _| v.state.store().clone());
    let id = store.outbox_add(account, &draft, source.as_deref()).unwrap();
    rec.events.try_send(Event::SendQueued { account, id }).unwrap();
    cx.run_until_parked();
    click(cx, "outbox-button");
    assert!(cx.debug_bounds("outbox-0").is_some());
    click(own, "undo-send-button");
    assert!(own.debug_bounds("undo-send").is_none());
    assert_eq!(store.outbox_count().unwrap(), 0);
    assert!(cx.debug_bounds("outbox-button").is_none());
    assert!(cx.debug_bounds("outbox-0").is_none());
    view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("Ready".into())));
    reader.read_with(own, |r, _| assert!(matches!(&r.state.status, Status::Ok(s) if s.starts_with("Not sent"))));
    click(own, "compose-later");
    click(own, "compose-later-1");
    let Some(Command::Send { account, draft, source }) = rec.take().pop() else { panic!("no scheduled reply") };
    let at = draft.send_at.unwrap();
    let id = store.outbox_add(account, &draft, source.as_deref()).unwrap();
    rec.events.try_send(Event::SendQueued { account, id }).unwrap();
    cx.run_until_parked();
    let when = crate::compose_logic::local_time(at);
    reader.read_with(own, |r, _| assert_eq!(r.state.status, Status::Ok(format!("In the Outbox, sends {when}"))));
    assert!(own.debug_bounds("undo-send").is_none());

    // A failed list refresh alone must not clear the promise. A successful
    // removal still identifies the retired row when the same read fails.
    view.update(cx, |v, cx| v.update_schedules(None, None, cx));
    reader.read_with(own, |r, _| assert_eq!(r.state.status, Status::Ok(format!("In the Outbox, sends {when}"))));
    assert!(store.outbox_take(id).unwrap().is_some());
    view.update(cx, |v, cx| v.update_schedules(None, Some(id), cx));
    reader.read_with(own, |r, _| assert_eq!(r.state.status, Status::Idle));
}

fn reader_marks_first(cx: &mut TestAppContext, search: bool) {
    let store = store_with_mail();
    let (view, rec, cx) = open_with(cx, store.clone());
    if search {
        cx.simulate_keystrokes("ctrl-e");
        cx.simulate_input("is:unread");
        cx.executor().advance_clock(SEARCH_DELAY);
        cx.run_until_parked();
    } else {
        click(cx, "quick-unread");
    }
    cache_for_reading(&view, cx, 0);
    cache_for_reading(&view, cx, 1);
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (message, reader, own) = &mut windows[0];
    let message = *message;

    // Restart only the main window's read timer. The reader keeps its head start.
    cx.executor().advance_clock(READ_DELAY / 2);
    click(cx, "message-1");
    click(cx, "message-0");
    rec.take();
    cx.executor().advance_clock(READ_DELAY / 2);
    cx.run_until_parked();
    let flags = reader.read_with(own, |r, _| r.state.selected().unwrap().flags);
    assert!(flags.seen);
    view.read_with(cx, |v, _| assert!(!v.state.selected().unwrap().flags.seen));
    assert!(matches!(rec.take().as_slice(), [Command::SetFlags { message: id, .. }] if *id == message));
    store.set_message_flags(message, flags).unwrap();
    // The local store changes before the server answers the flag request.
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    rec.events.try_send(Event::FoldersRefreshed { account }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.state.selection().is_empty());
        assert_eq!(v.state.read_later, None);
        assert_eq!(v.state.reading().map(|m| (m.id, m.flags.seen)), Some((message, true)));
        assert!(matches!(&v.state.body, BodyView::Ready(id, b) if *id == message && b.text.contains("Hello")));
    });
    rec.events.try_send(Event::FlagsUpdated { message, flags }).unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(READ_DELAY);
    cx.run_until_parked();
    assert!(rec.take().iter().all(|cmd| !matches!(cmd, Command::SetFlags { .. })));
    assert!(cx.debug_bounds("body").is_some());
    view.read_with(cx, |v, _| {
        assert!(v.state.messages.iter().all(|m| m.id != message));
        assert!(v.state.selection().is_empty());
        assert_eq!(v.state.reading().map(|m| (m.id, m.flags.seen)), Some((message, true)));
        assert!(matches!(&v.state.body, BodyView::Ready(id, b) if *id == message && b.text.contains("Hello")));
    });

    if search {
        view.update(cx, |v, cx| {
            v.state.set_search("is:unread other");
            cx.notify();
        });
    } else {
        let place = store.message_location(message).unwrap();
        store.delete_uids(place.folder, &[place.uid]).unwrap();
        rec.events.try_send(Event::Relocated { account: place.account, count: 1 }).unwrap();
    }
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.state.body, BodyView::Nothing));
}

#[gpui::test]
fn the_readers_timer_keeps_the_unread_filter_body_open_until_deletion(cx: &mut TestAppContext) {
    reader_marks_first(cx, false);
}

#[gpui::test]
fn the_readers_timer_keeps_the_unread_search_body_open_until_the_query_changes(cx: &mut TestAppContext) {
    reader_marks_first(cx, true);
}

#[gpui::test]
fn deleting_or_changing_a_scheduled_reply_clears_only_its_readers_status(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (view, rec, cx) = open_with(cx, store.clone());
    for row in [0, 2] {
        cache_for_reading(&view, cx, row);
    }
    double_click(cx, "message-0");
    double_click(cx, "message-2");
    let mut windows = own_windows(&view, cx);
    for (_, reader, own) in &mut windows {
        rec.take();
        own.simulate_keystrokes("ctrl-r");
        own.simulate_input("Thanks!");
        click(own, "compose-later");
        click(own, "compose-later-1");
        let Some(Command::Send { account, draft, source }) = rec.take().pop() else { panic!("no scheduled reply") };
        let when = crate::compose_logic::local_time(draft.send_at.unwrap());
        let id = store.outbox_add(account, &draft, source.as_deref()).unwrap();
        rec.events.try_send(Event::SendQueued { account, id }).unwrap();
        cx.run_until_parked();
        let scheduled = Status::Ok(format!("In the Outbox, sends {when}"));
        reader.read_with(own, |r, _| assert_eq!(r.state.status, scheduled));
    }

    let [(_, first, a), (_, second, b)] = windows.as_mut_slice() else { panic!("expected two readers") };
    let other = second.read_with(b, |r, _| r.state.status.clone());
    click(cx, "outbox-button");
    click(cx, "outbox-delete-0");
    assert!(a.debug_bounds("reader-status").is_some(), "still awaiting confirmation");
    click(cx, "outbox-delete-0");
    assert_eq!(store.outbox_count().unwrap(), 1);
    view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("Deleted. It was not sent.".into())));
    first.read_with(a, |r, _| assert_eq!(r.state.status, Status::Idle));
    assert!(a.debug_bounds("reader-status").is_none());
    second.read_with(b, |r, _| assert_eq!(r.state.status, other));

    click(cx, "outbox-edit-0");
    assert_eq!(store.outbox_count().unwrap(), 0);
    assert!(compose_of(&view, cx).is_some());
    assert!(cx.debug_bounds("compose-scheduled").is_some(), "keep an explicit Send later choice");
    second.read_with(b, |r, _| assert_eq!(r.state.status, Status::Idle));
    assert!(b.debug_bounds("reader-status").is_none());
}

#[gpui::test]
fn deleting_a_reply_in_the_outbox_retires_only_its_readers_undo_button(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (view, rec, cx) = open_with(cx, store.clone());
    for row in [0, 2] {
        cache_for_reading(&view, cx, row);
    }
    double_click(cx, "message-0");
    double_click(cx, "message-2");
    let mut windows = own_windows(&view, cx);
    for (_, _, own) in &mut windows {
        rec.take();
        own.simulate_keystrokes("ctrl-r");
        own.simulate_input("Thanks!");
        own.simulate_keystrokes("ctrl-enter");
        let Some(Command::Send { account, draft, source }) = rec.take().pop() else { panic!("no reply") };
        let id = store.outbox_add(account, &draft, source.as_deref()).unwrap();
        rec.events.try_send(Event::SendQueued { account, id }).unwrap();
        cx.run_until_parked();
        assert!(own.debug_bounds("undo-send").is_some());
    }
    let [(_, a, first), (_, b, second)] = windows.as_mut_slice() else { panic!("expected two readers") };
    let queued = Status::Ok("Your message was queued.".into());
    a.read_with(first, |r, _| assert_eq!(r.state.status, queued));
    b.read_with(second, |r, _| assert_eq!(r.state.status, queued));
    click(cx, "outbox-button");
    click(cx, "outbox-delete-0");
    assert!(first.debug_bounds("undo-send").is_some(), "still awaiting confirmation");
    click(cx, "outbox-delete-0");
    assert_eq!(store.outbox_count().unwrap(), 1);
    assert!(first.debug_bounds("undo-send").is_none());
    assert!(second.debug_bounds("undo-send").is_some());
    a.read_with(first, |r, _| assert_eq!(r.state.status, Status::Idle));
    b.read_with(second, |r, _| assert_eq!(r.state.status, queued));
    click(second, "undo-send-button");
    assert_eq!(store.outbox_count().unwrap(), 0);
    assert!(cx.debug_bounds("outbox-button").is_none());
}

#[gpui::test]
fn the_undo_button_outlives_the_original_of_a_reader_reply(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (view, rec, cx) = open_with(cx, store.clone());
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    store.save_body(first, RAW_WITH_ATTACHMENT).unwrap();
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (_, reader, own) = &mut windows[0];
    reader.update(own, |r, _| r.settings.undo_send_seconds = 10);
    own.simulate_keystrokes("ctrl-r");
    own.simulate_input("Thanks!");
    let place = store.message_location(first).unwrap();
    let account = place.account;
    store.delete_uids(place.folder, &[place.uid]).unwrap();
    rec.events.try_send(Event::Relocated { account, count: 1 }).unwrap();
    cx.run_until_parked();
    assert!(compose_of(reader, own).is_some());
    own.simulate_keystrokes("ctrl-enter");
    rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(1) }).unwrap();
    cx.run_until_parked();
    let in_reader = cx.windows().len() == 2 && own.debug_bounds("undo-send").is_some();
    assert!(in_reader || cx.debug_bounds("undo-send").is_some());
    cx.executor().advance_clock(Duration::from_secs(11));
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
    assert!(cx.debug_bounds("undo-send").is_none());
}

/// Review D5: closing the window a reply was sent from took the Undo button with it.
#[gpui::test]
fn closing_a_reader_moves_its_undo_button_to_the_main_window(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cache_for_reading(&view, cx, 0);
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (_, reader, own) = &mut windows[0];
    reader.update(own, |r, _| r.settings.undo_send_seconds = 30);
    own.simulate_keystrokes("ctrl-r");
    own.simulate_input("On my way");
    own.simulate_keystrokes("ctrl-enter");
    let (account, draft) = match rec.take().into_iter().rev().find(|c| matches!(c, Command::Send { .. })) {
        Some(Command::Send { account, draft, .. }) => (account, draft),
        other => panic!("{other:?}"),
    };
    // What the engine does: put it in the outbox, then say so.
    let store = view.read_with(cx, |v, _| v.state.store().clone());
    let id = store.outbox_add(account, &draft, None).unwrap();
    rec.events.try_send(Event::SendQueued { account, id }).unwrap();
    cx.run_until_parked();
    assert!(own.debug_bounds("undo-send").is_some());
    assert!(cx.debug_bounds("undo-send").is_none());

    own.simulate_keystrokes("escape");
    // The test's own handle would keep the closed window's view alive.
    drop(windows);
    cx.run_until_parked();
    // Released views are let go at the next update.
    view.update(cx, |_, _| ());
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.undo_send_showing()), "the main window has the button now");
    assert!(cx.debug_bounds("undo-send").is_some());
    click(cx, "undo-send-button");
    assert!(store.outbox_list().unwrap().is_empty(), "taken back from the outbox");
    view.read_with(cx, |v, _| assert!(v.compose.is_some()));
}
