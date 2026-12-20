//! Keys of the main window.

use super::*;

/// The keys known from Gmail: j/k were there; r, e and c are new.
#[gpui::test]
fn gmail_style_letters_reply_archive_and_start_a_new_mail_but_not_while_typing(cx: &mut TestAppContext) {
    let (store, _, _, _) = store_with_archive_and_junk();
    let (view, rec, cx) = open_with(cx, store);
    cache_for_reading(&view, cx, 0);
    cx.simulate_keystrokes("down");
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    rec.take();

    cx.simulate_keystrokes("r");
    assert!(view.read_with(cx, |v, _| v.compose.is_some()), "r opens a reply");
    // In the reply, the same letters are just text.
    cx.simulate_keystrokes("e c r");
    assert!(view.read_with(cx, |v, _| v.compose.is_some()));
    assert_eq!(moves_and_deletes(&rec), vec![], "typing e in a reply archives nothing");
    view.update(cx, |v, cx| v.close_compose(cx));
    cx.run_until_parked();

    cx.simulate_keystrokes("c");
    assert!(view.read_with(cx, |v, _| v.compose.is_some()), "c starts a new mail");
    view.update(cx, |v, cx| v.close_compose(cx));
    cx.run_until_parked();

    cx.simulate_keystrokes("e");
    let moved = moves_and_deletes(&rec);
    assert!(matches!(&moved[..], [Command::Move { messages, .. }] if messages == &vec![first]), "{moved:?}");
}

/// Review: on the Calendar and Contacts screens the mail list is not on screen, but E
/// still archived the mail that was chosen there, and R and C opened a mail to write.
#[gpui::test]
fn keys_that_change_mail_do_nothing_on_the_other_screens(cx: &mut TestAppContext) {
    let (store, ..) = store_with_archive_and_junk();
    let (view, rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("down");
    rec.take();
    for screen in [Screen::Calendar, Screen::Contacts] {
        view.update(cx, |v, cx| v.show_screen(screen, cx));
        cx.run_until_parked();
        rec.take();
        cx.simulate_keystrokes("u f shift-u n");
        let sent = rec.take();
        assert!(
            !sent.iter().any(|c| matches!(
                c,
                Command::SetFlags { .. } | Command::SetFlagsMany { .. } | Command::MarkFolderRead(_)
            )),
            "{screen:?}"
        );
        cx.simulate_keystrokes("e a r c m delete ctrl-d");
        assert_eq!(moves_and_deletes(&rec), vec![], "{screen:?}");
        view.read_with(cx, |v, _| {
            assert!(v.compose.is_none() && !v.move_menu, "{screen:?}");
            assert_eq!(v.state.delete_question(), None);
            assert_eq!(v.state.messages.len(), 30);
        });
    }
    view.update(cx, |v, cx| v.show_screen(Screen::Mail, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("e");
    assert!(matches!(&moves_and_deletes(&rec)[..], [Command::Move { .. }]), "back on Mail the key works");
}

/// Review: with the key list or Settings over the mail, E still archived the mail behind it.
#[gpui::test]
fn keys_that_change_mail_do_nothing_while_something_lies_over_the_mail(cx: &mut TestAppContext) {
    let (store, ..) = store_with_archive_and_junk();
    let (view, rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("down");
    rec.take();
    cx.simulate_keystrokes("?");
    assert!(view.read_with(cx, |v, _| v.keys_open));
    cx.simulate_keystrokes("e a r c m delete");
    assert_eq!(moves_and_deletes(&rec), vec![]);
    view.read_with(cx, |v, _| {
        assert!(v.compose.is_none() && !v.move_menu);
        assert_eq!(v.state.delete_question(), None);
    });
    cx.simulate_keystrokes("escape");
    assert!(!view.read_with(cx, |v, _| v.keys_open));
    cx.simulate_keystrokes("e");
    assert!(matches!(&moves_and_deletes(&rec)[..], [Command::Move { .. }]));
}

#[gpui::test]
fn mail_shortcuts_leave_the_inline_reply_and_its_focus_alone(cx: &mut TestAppContext) {
    let (store, ..) = store_with_archive_and_junk();
    let (view, _, cx) = open_with(cx, store);
    cache_for_reading(&view, cx, 0);
    cx.simulate_keystrokes("down r");
    let folder = view.read_with(cx, |v, _| v.state.selected_folder);
    let reply = compose_of(&view, cx).unwrap();
    let field = reply.read_with(cx, |c, cx| c.first_field(cx));
    cx.simulate_input("Thanks");
    for key in ["ctrl-r", "ctrl-f", "alt-down", "ctrl-shift-k", "ctrl-e"] {
        cx.simulate_keystrokes(key);
        assert_eq!(compose_of(&view, cx).as_ref(), Some(&reply), "{key}");
        assert_eq!(view.read_with(cx, |v, _| v.state.selected_folder), folder, "{key}");
        assert!(cx.update(|window, _| field.is_focused(window)), "{key}");
    }
}

fn check_hidden_mail(view: &Entity<MailView>, rec: &crate::link::Recorder, cx: &mut VisualTestContext) {
    let selected = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    let editor = compose_of(view, cx);
    rec.take();
    cx.simulate_keystrokes("u f m b e a delete r");
    assert_eq!(rec.take(), vec![]);
    assert_eq!(compose_of(view, cx), editor);
    view.read_with(cx, |v, _| {
        assert!(!v.move_menu && !v.snooze_menu && v.held_delete.is_none());
        assert_eq!(v.state.delete_question(), None);
        assert_eq!(v.state.selected().unwrap().id, selected);
    });
}

#[gpui::test]
fn mail_shortcuts_stay_off_when_the_editor_field_loses_focus(cx: &mut TestAppContext) {
    let (store, ..) = store_with_archive_and_junk();
    let (view, rec, cx) = open_with(cx, store);
    cache_for_reading(&view, cx, 0);
    cx.simulate_keystrokes("down c");
    assert!(compose_of(&view, cx).is_some());
    let list = view.read_with(cx, |v, _| v.focus.clone());
    cx.update(|window, cx| window.focus(&list, cx));
    cx.run_until_parked();
    check_hidden_mail(&view, &rec, cx);
}

#[gpui::test]
fn mail_shortcuts_stay_off_during_a_reply_in_a_reader(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cache_for_reading(&view, cx, 0);
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (_, reader, own) = &mut windows[0];
    own.simulate_keystrokes("r");
    assert!(compose_of(reader, own).is_some());
    let focus = reader.read_with(own, |v, _| v.focus.clone());
    own.update(|window, cx| window.focus(&focus, cx));
    own.run_until_parked();
    check_hidden_mail(reader, &rec, own);
}

#[gpui::test]
fn mail_shortcuts_wait_for_the_drafts_outbox_or_snoozed_pane_to_close(cx: &mut TestAppContext) {
    let (store, ..) = store_with_archive_and_junk();
    let account = store.list_accounts().unwrap()[0].id;
    store.save_draft(None, account, &rustle_domain::DraftContent::default()).unwrap();
    store.outbox_add(account, &rustle_domain::OutgoingDraft::default(), None).unwrap();
    let later = deliver_new(&store, 31, "Test", "Later");
    store.snooze(&[later.message], 4_102_444_800).unwrap();
    let (view, rec, cx) = open_with(cx, store);
    cache_for_reading(&view, cx, 0);
    cx.simulate_keystrokes("down");
    for button in ["drafts-button", "outbox-button", "snoozed-button"] {
        click(cx, button);
        assert!(cx.debug_bounds("reading").is_none(), "{button}");
        check_hidden_mail(&view, &rec, cx);
        let list = view.read_with(cx, |v, _| v.focus.clone());
        cx.simulate_keystrokes("ctrl-shift-k ctrl-e");
        assert!(cx.update(|window, _| list.is_focused(window)), "{button}");
        click(cx, button);
        assert!(cx.debug_bounds("reading").is_some(), "{button}");
    }
    cx.simulate_keystrokes("e");
    assert!(matches!(&moves_and_deletes(&rec)[..], [Command::Move { .. }]));
}

#[gpui::test]
fn escape_closes_the_key_list_without_clearing_search(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("Subject");
    cx.simulate_keystrokes("f1");
    assert!(view.read_with(cx, |v, _| v.keys_open));
    cx.simulate_keystrokes("escape");
    assert!(!view.read_with(cx, |v, _| v.keys_open));
    assert_eq!(search_text(&view, cx), "Subject");
}

/// The problems list leaves the message pane in use.
#[gpui::test]
fn the_keys_work_while_the_problems_list_is_open(cx: &mut TestAppContext) {
    let (store, ..) = store_with_archive_and_junk();
    let (view, rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("down");
    rec.take();
    view.update(cx, |v, cx| {
        v.notices_open = true;
        cx.notify();
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("e");
    assert!(matches!(&moves_and_deletes(&rec)[..], [Command::Move { .. }]));
}
