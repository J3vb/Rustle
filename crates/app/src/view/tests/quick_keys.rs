//! Keys of the main window.

use super::*;

/// The keys known from Gmail: j/k were there; r, e and c are new.
#[gpui::test]
fn gmail_style_letters_reply_archive_and_start_a_new_mail_but_not_while_typing(cx: &mut TestAppContext) {
    let (store, _, _, _) = store_with_archive_and_junk();
    let (view, rec, cx) = open_with(cx, store);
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
