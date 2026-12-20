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

/// Review: the problems, drafts and outbox lists leave the mail list in use, so its keys
/// keep working while one of them is open.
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
