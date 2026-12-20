//! Snooze (see `view/snooze.rs`): hide a mail until a time, then it comes back unread.

use super::*;

fn on_tuesday_morning(view: &Entity<MailView>, cx: &mut VisualTestContext) {
    // 15 Dec 2026, a Tuesday, 09:20.
    let now = chrono::NaiveDate::from_ymd_opt(2026, 12, 15).unwrap().and_hms_opt(9, 20, 0).unwrap();
    view.update(cx, |v, _| v.fixed_now = Some(now));
}

fn set_clock(view: &Entity<MailView>, cx: &mut VisualTestContext, day: u32, h: u32) {
    let now = chrono::NaiveDate::from_ymd_opt(2026, 12, day).unwrap().and_hms_opt(h, 0, 0).unwrap();
    view.update(cx, |v, _| v.fixed_now = Some(now));
}

/// Jeroen's list, item 15: "snooze (mail comes back later)".
#[gpui::test]
fn snoozed_mail_hides_and_comes_back_unread(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (view, rec, cx) = open_with(cx, store.clone());
    on_tuesday_morning(&view, cx);
    let row = center(cx, "message-0");
    cx.simulate_click(row, Modifiers::none());
    let first = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    let before = view.read_with(cx, |v, _| v.state.messages.len());
    assert!(cx.debug_bounds("snoozed-button").is_none(), "nothing snoozed yet");

    cx.simulate_keystrokes("b");
    assert!(cx.debug_bounds("snooze-menu").is_some());
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("snooze-menu").is_none(), "Esc closes the menu");
    let button = center(cx, "snooze");
    cx.simulate_click(button, Modifiers::none());
    // "Later today" is 13:00.
    let later = center(cx, "snooze-choice-0");
    cx.simulate_click(later, Modifiers::none());
    assert!(cx.debug_bounds("snooze-menu").is_none());
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), before - 1);
        assert!(v.state.messages.iter().all(|m| m.id != first));
    });
    assert!(cx.debug_bounds("snoozed-button").is_some());
    assert_eq!(store.snoozed().unwrap().len(), 1);

    // The clock passes 13:00: at the next beat the mail is back, unread.
    rec.take();
    set_clock(&view, cx, 15, 12);
    cx.executor().advance_clock(Duration::from_secs(21));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.state.messages.len()), before - 1, "not yet");
    set_clock(&view, cx, 15, 13);
    cx.executor().advance_clock(Duration::from_secs(21));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.state.messages.len()), before);
    assert!(rec.take().iter().any(|c| matches!(c, Command::SetFlagsMany { messages, change }
        if *messages == vec![first] && change.seen == Some(false))));
    assert!(store.snoozed().unwrap().is_empty());
    assert!(cx.debug_bounds("snoozed-button").is_none());
}

#[gpui::test]
fn the_snoozed_list_brings_mail_back_at_once(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (view, _rec, cx) = open_with(cx, store.clone());
    on_tuesday_morning(&view, cx);
    cx.simulate_keystrokes("shift-down");
    let row = center(cx, "message-0");
    cx.simulate_click(row, Modifiers::none());
    cx.simulate_keystrokes("shift-down");
    assert_eq!(view.read_with(cx, |v, _| v.state.selection().len()), 2);
    let button = center(cx, "snooze");
    cx.simulate_click(button, Modifiers::none());
    // Tomorrow 08:00.
    let tomorrow = center(cx, "snooze-choice-1");
    cx.simulate_click(tomorrow, Modifiers::none());
    assert_eq!(store.snoozed().unwrap().len(), 2);

    let open = center(cx, "snoozed-button");
    cx.simulate_click(open, Modifiers::none());
    assert!(cx.debug_bounds("snoozed-0").is_some() && cx.debug_bounds("snoozed-1").is_some());
    let back = center(cx, "snoozed-back-0");
    cx.simulate_click(back, Modifiers::none());
    assert_eq!(store.snoozed().unwrap().len(), 1);
    assert!(cx.debug_bounds("snoozed-1").is_none());
    let back = center(cx, "snoozed-back-0");
    cx.simulate_click(back, Modifiers::none());
    assert!(store.snoozed().unwrap().is_empty());
    assert!(cx.debug_bounds("snoozed").is_none(), "the empty list closes");
    assert_eq!(view.read_with(cx, |v, _| v.state.messages.len()), 30.min(crate::state::MESSAGE_PAGE as usize));
}

/// Security review finding 12 also holds for mail coming back from snooze.
#[gpui::test]
fn the_back_notice_hides_sender_and_subject_when_details_are_hidden(cx: &mut TestAppContext) {
    let store = store_with_mail();
    cx.update(crate::notify::identify);
    let (view, _rec, cx) = open_with(cx, store.clone());
    view.update(cx, |v, cx| {
        let settings = Settings { notice_details: crate::settings::NoticeDetails::Hide, ..v.settings.clone() };
        v.apply_settings(settings, cx);
    });
    on_tuesday_morning(&view, cx);
    let row = center(cx, "message-0");
    cx.simulate_click(row, Modifiers::none());
    let subject = view.read_with(cx, |v, _| v.state.selected().unwrap().subject.clone());
    cx.simulate_keystrokes("b");
    let later = center(cx, "snooze-choice-0");
    cx.simulate_click(later, Modifiers::none());

    // A sync can replace the cached id before the reminder fires.
    view.update(cx, |v, _| v.snoozed.clear());
    set_clock(&view, cx, 15, 13);
    cx.executor().advance_clock(Duration::from_secs(21));
    cx.run_until_parked();
    let shown = cx.shown_system_notifications();
    let back = shown.iter().find(|n| n.title.as_ref() == "Snoozed mail is back").expect("a notice");
    assert_eq!(back.body.as_ref(), "1 message");
    assert!(!back.body.contains(&subject));
}

#[gpui::test]
fn a_delayed_click_cannot_open_the_next_return_from_snooze(cx: &mut TestAppContext) {
    let store = store_with_mail();
    cx.update(crate::notify::identify);
    let (view, _rec, cx) = open_with(cx, store.clone());
    let [first, second] = view.read_with(cx, |v, _| [v.state.messages[0].id, v.state.messages[1].id]);
    for id in [first, second] {
        store.snooze(&[id], 1).unwrap();
        view.update(cx, |v, cx| v.wake_snoozed(cx));
        cx.run_until_parked();
    }
    let shown = cx.shown_system_notifications();
    assert_eq!(shown.len(), 2);
    assert_ne!(shown[0].tag, shown[1].tag);
    assert_eq!(cx.delivered_system_notifications().len(), 1);

    // The first click was already in flight when the second notification replaced it.
    cx.update(|window, cx| view.update(cx, |v, cx| v.open_from_notice(&shown[0].tag, None, window, cx)));
    view.read_with(cx, |v, _| {
        assert_ne!(v.state.selected().map(|m| m.id), Some(second));
        assert!(!v.noticed.contains_key(shown[0].tag.as_ref()));
    });
    cx.update(|window, cx| view.update(cx, |v, cx| v.open_from_notice(&shown[1].tag, None, window, cx)));
    view.read_with(cx, |v, _| assert_eq!(v.state.selected().map(|m| m.id), Some(second)));
}

#[gpui::test]
fn a_new_mail_notice_in_all_inboxes_recognizes_snoozed_mail(cx: &mut TestAppContext) {
    let store = store_with_folder_tree();
    let account = store.list_accounts().unwrap()[0].id;
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.update(|window, cx| crate::notify::open_on_click(window, &view, cx));
    click(cx, "all-inboxes");
    on_tuesday_morning(&view, cx);
    let mail = deliver_new(&store, 31, "Sender", "Later");
    let id = mail.message;
    rec.events.try_send(Event::NewMail { account, mail: vec![mail] }).unwrap();
    cx.run_until_parked();
    let tag = cx.shown_system_notifications()[0].tag.clone();
    click(cx, "message-0");
    cx.simulate_keystrokes("b");
    click(cx, "snooze-choice-0");
    assert_eq!(store.snoozed().unwrap()[0].0.id, id);

    cx.simulate_system_notification_response(gpui::SystemNotificationResponse { tag, action_id: None });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.state.all_inboxes);
        assert!(v.state.messages.iter().all(|m| m.id != id));
        assert_eq!(v.state.status, Status::Ok("That mail is snoozed. Open Snoozed to bring it back.".into()));
    });
    assert_eq!(store.snoozed().unwrap()[0].0.id, id);
}

#[gpui::test]
fn a_snooze_due_during_uidvalidity_reset_notifies_once_for_the_new_row(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let inbox = store.list_folders(account).unwrap().into_iter().find(|f| f.role == Some(FolderRole::Inbox)).unwrap();
    store.set_uid_validity(inbox.id, 1).unwrap();
    let mut header = store_headers(1).pop().unwrap();
    header.uid = 31;
    header.subject = "Renumbered".into();
    header.message_id_header = Some("<renumbered@example.org>".into());
    let old = store.upsert_messages(inbox.id, std::slice::from_ref(&header)).unwrap()[0].1;
    store.mark_folder_synced(inbox.id).unwrap();
    store.snooze(&[old], 5_000).unwrap();
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    assert!(store.set_uid_validity(inbox.id, 2).unwrap());
    view.update(cx, |v, _| v.fixed_now = Some(crate::snooze::from_unix(5_000)));
    cx.executor().advance_clock(Duration::from_secs(21));
    cx.run_until_parked();
    assert!(cx.shown_system_notifications().is_empty());
    assert!(store.message_summary(old).unwrap().is_none());

    header.uid = 101;
    let new = store.save_sync_headers(&inbox, 2, &[header]).unwrap()[0].1;
    store.mark_folder_synced(inbox.id).unwrap();
    assert_ne!(old, new);
    assert!(store.message_summary(new).unwrap().unwrap().flags.seen);
    rec.take();
    for _ in 0..2 {
        cx.executor().advance_clock(Duration::from_secs(21));
        cx.run_until_parked();
    }
    assert!(store.snoozed().unwrap().is_empty());
    assert!(store.has_pending_wake(new).unwrap());
    assert!(!store.message_summary(new).unwrap().unwrap().flags.seen);
    assert!(rec.take().iter().any(|c| matches!(c, Command::SetFlagsMany { messages, change }
        if messages.as_slice() == [new] && change.seen == Some(false))));
    let shown = cx.shown_system_notifications();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].title.as_ref(), "Snoozed mail is back");
    cx.update(|window, cx| view.update(cx, |v, cx| v.open_from_notice(&shown[0].tag, None, window, cx)));
    view.read_with(cx, |v, _| assert_eq!(v.state.selected().map(|m| m.id), Some(new)));
}

#[gpui::test]
fn back_now_uses_the_restored_snooze_after_uidvalidity_changes(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let inbox = store.list_folders(account).unwrap().into_iter().find(|f| f.role == Some(FolderRole::Inbox)).unwrap();
    store.set_uid_validity(inbox.id, 1).unwrap();
    let mut header = store_headers(1).pop().unwrap();
    header.uid = 31;
    header.message_id_header = Some("<back-now@example.org>".into());
    let old = store.upsert_messages(inbox.id, std::slice::from_ref(&header)).unwrap()[0].1;
    store.mark_folder_synced(inbox.id).unwrap();
    store.snooze(&[old], 4_102_444_800).unwrap();
    let (view, rec, cx) = open_with(cx, store.clone());
    click(cx, "snoozed-button");

    // Sync has rebuilt the folder, but the button on screen still points to the old row.
    assert!(store.set_uid_validity(inbox.id, 2).unwrap());
    header.uid = 101;
    let new = store.save_sync_headers(&inbox, 2, &[header]).unwrap()[0].1;
    store.mark_folder_synced(inbox.id).unwrap();
    assert_ne!(old, new);
    assert_eq!(store.snoozed().unwrap()[0].0.id, new);
    view.read_with(cx, |v, _| assert_eq!(v.snoozed[0].0.id, old));
    rec.take();
    click(cx, "snoozed-back-0");

    assert!(store.snoozed().unwrap().is_empty());
    assert!(store.has_pending_wake(new).unwrap());
    assert!(rec.take().iter().any(|c| matches!(c, Command::SetFlagsMany { messages, change }
        if messages.as_slice() == [new] && change.seen == Some(false))));
    assert!(cx.debug_bounds("snoozed").is_none());
}

#[gpui::test]
fn restored_snooze_shows_back_now_after_starting_with_an_empty_list(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let folders = store.list_folders(account).unwrap();
    let inbox = folders.into_iter().find(|f| f.role == Some(FolderRole::Inbox)).unwrap().id;
    store.set_uid_validity(inbox, 1).unwrap();
    let mut header = store_headers(1).remove(0);
    header.uid = 31;
    header.message_id_header = Some("<snoozed@example.org>".into());
    let original = store.upsert_messages(inbox, &[header.clone()]).unwrap()[0].1;
    let until = chrono::Utc::now().timestamp() + 3_600;
    store.snooze(&[original], until).unwrap();

    // The failed download after renumbering leaves a timer with no cached mail.
    store.set_uid_validity(inbox, 2).unwrap();
    assert!(store.snoozed().unwrap().is_empty());
    let (view, rec, cx) = open_with(cx, store.clone());
    assert!(cx.debug_bounds("snoozed-button").is_none());

    header.uid = 100;
    let restored = store.upsert_messages(inbox, &[header]).unwrap()[0].1;
    assert_ne!(restored, original);
    store.mark_folder_synced(inbox).unwrap();
    assert_eq!(store.snoozed().unwrap()[0].0.id, restored);
    assert!(store.list_messages(inbox, 30, 0).unwrap().is_empty());
    rec.events.try_send(Event::SyncFinished { account, report: Default::default() }).unwrap();
    cx.run_until_parked();

    let snoozed = center(cx, "snoozed-button");
    cx.simulate_click(snoozed, Modifiers::none());
    let back = center(cx, "snoozed-back-0");
    cx.simulate_click(back, Modifiers::none());
    assert!(store.snoozed().unwrap().is_empty());
    assert_eq!(store.list_messages(inbox, 30, 0).unwrap()[0].id, restored);
    assert!(view.read_with(cx, |v, _| !v.show_snoozed));
}
