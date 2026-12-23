//! A message written in a window of its own (see `view/compose_window.rs`).

use super::*;
use crate::view::compose_window::ComposeWindow;

/// The popped-out message and a context to type in its window.
fn popped(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Vec<(Entity<ComposeView>, VisualTestContext)> {
    let open = view.read_with(cx, |v, _| v.popped_windows());
    open.into_iter()
        .filter_map(|(compose, window)| {
            let window: gpui::WindowHandle<ComposeWindow> = window?;
            Some((compose, VisualTestContext::from_window(window.into(), cx)))
        })
        .collect()
}

/// Feature list: "Compose in its own window".
#[gpui::test]
fn a_message_moves_to_its_own_window_and_is_sent_from_there(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| c.set_body_for_test("See you at 3.", cx));
    assert_eq!(cx.windows().len(), 1);

    let pop = center(cx, "compose-pop-out");
    cx.simulate_click(pop, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2, "a window of its own");
    assert!(compose_of(&view, cx).is_none(), "the main window is free to read mail");
    cx.simulate_keystrokes("down");
    view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(0)));
    rec.take();

    let mut windows = popped(&view, cx);
    let (own, own_cx) = &mut windows[0];
    assert_eq!(own, &compose);
    assert!(own.read_with(own_cx, |c, _| c.is_popped()));
    assert!(own_cx.debug_bounds("compose-pop-out").is_none(), "already in its own window");
    assert_eq!(own.read_with(own_cx, |c, cx| c.fields(cx).3), "See you at 3.");

    own_cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => {
            assert_eq!(draft.body, "See you at 3.");
            assert!(draft.send_at.is_some(), "the Undo send wait counts in its own window too");
        }
        other => panic!("{other:?}"),
    }
    // Once it is in the Outbox its window closes.
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(1) }).unwrap();
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.popped_windows()).is_empty());
    assert_eq!(cx.windows().len(), 1);
}

#[gpui::test]
fn closing_its_window_keeps_a_draft(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("bart@example.be");
    let pop = center(cx, "compose-pop-out");
    cx.simulate_click(pop, Modifiers::none());
    cx.run_until_parked();

    // Esc in its window: kept as a draft, the window closes.
    let mut windows = popped(&view, cx);
    let (_, own_cx) = &mut windows[0];
    own_cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    let sent = rec.take();
    assert!(matches!(&sent[..], [Command::SaveDraftOnServer { .. }]), "nothing sent, only a draft copy: {sent:?}");
    assert_eq!(cx.windows().len(), 1);
    assert_eq!(stored_drafts(&view, cx).len(), 1);
    assert!(view.read_with(cx, |v, _| v.popped_windows()).is_empty());

    // Two at once, and the main window closing keeps both as drafts.
    for to in ["c@example.be", "d@example.be"] {
        cx.simulate_keystrokes("ctrl-n");
        cx.simulate_input(to);
        let pop = center(cx, "compose-pop-out");
        cx.simulate_click(pop, Modifiers::none());
        cx.run_until_parked();
    }
    assert_eq!(cx.windows().len(), 3);
    view.update(cx, |v, cx| v.close_popped_all(cx));
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
    assert_eq!(stored_drafts(&view, cx).len(), 3);
}

/// Review: with two messages open, one is sent at a time, so the answer reaches the right one.
#[gpui::test]
fn one_message_is_sent_at_a_time(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let pop = center(cx, "compose-pop-out");
    cx.simulate_click(pop, Modifiers::none());
    cx.run_until_parked();
    let mut windows = popped(&view, cx);
    let (first, first_cx) = &mut windows[0];
    first_cx.simulate_keystrokes("ctrl-enter");
    assert_eq!(rec.take().len(), 1);
    assert!(first.read_with(first_cx, |c, _| c.busy));

    // Closing it with the X while it goes to the Outbox: the window stays.
    assert!(!first_cx.simulate_close());

    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("bart@example.be");
    cx.simulate_keystrokes("ctrl-enter");
    assert!(rec.take().is_empty(), "waits for the first one");
    let second = compose_of(&view, cx).unwrap();
    assert!(second.read_with(cx, |c, _| c.error.clone()).unwrap().contains("Another message"));

    // The answer goes to the one that was sent.
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(1) }).unwrap();
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.popped_windows()).is_empty());
    assert_eq!(compose_of(&view, cx), Some(second));
}

/// Review: a draft that is open in its own window is not opened a second time.
#[gpui::test]
fn its_draft_brings_the_window_to_the_front(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let pop = center(cx, "compose-pop-out");
    cx.simulate_click(pop, Modifiers::none());
    cx.run_until_parked();
    let compose = view.read_with(cx, |v, _| v.popped_windows())[0].0.clone();
    assert!(compose.update(cx, |c, cx| c.save_draft(cx)));
    view.update(cx, |v, cx| v.refresh_drafts(cx));
    let draft = stored_drafts(&view, cx).remove(0);
    view.update(cx, |v, cx| v.resume_draft(draft.id, cx));
    cx.run_until_parked();
    assert!(compose_of(&view, cx).is_none(), "not opened twice");
    assert_eq!(view.read_with(cx, |v, _| v.popped_windows()).len(), 1);
}

/// Review: a send in any window (a one-mail window too) makes the others wait for its answer.
#[gpui::test]
fn a_send_in_another_window_makes_this_one_wait(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    // As if a reply in a one-mail window was just handed over.
    cx.update(|_, cx| crate::view::compose_window::set_sending(true, cx));
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("ctrl-enter");
    assert!(rec.take().is_empty());
    let compose = compose_of(&view, cx).unwrap();
    assert!(compose.read_with(cx, |c, _| c.error.clone()).unwrap().contains("Another message"));

    // Its answer came: now it goes.
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(7) }).unwrap();
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-enter");
    assert_eq!(rec.take().len(), 1);
}

/// Review: a draft open in its own window is not deleted from the Drafts list under it.
#[gpui::test]
fn a_draft_open_in_its_own_window_is_not_deleted_from_the_list(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let pop = center(cx, "compose-pop-out");
    cx.simulate_click(pop, Modifiers::none());
    cx.run_until_parked();
    let compose = view.read_with(cx, |v, _| v.popped_windows())[0].0.clone();
    assert!(compose.update(cx, |c, cx| c.save_draft(cx)));
    view.update(cx, |v, cx| v.refresh_drafts(cx));
    let draft = stored_drafts(&view, cx).remove(0);
    view.update(cx, |v, cx| {
        v.delete_draft(draft.id, cx);
        v.delete_draft(draft.id, cx);
    });
    assert_eq!(stored_drafts(&view, cx).len(), 1, "still there");
}

/// Audit H17: an invitation answer sent while a message in its own window waited for the
/// engine took that message's answer: its draft was thrown away and the window closed.
#[gpui::test]
fn an_invitation_answer_waits_while_a_message_is_being_sent(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_invites());
    open_first_with_body(&view, cx, &invite_mail("REQUEST", ""));
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let pop = center(cx, "compose-pop-out");
    cx.simulate_click(pop, Modifiers::none());
    cx.run_until_parked();
    let mut windows = popped(&view, cx);
    let (own, own_cx) = &mut windows[0];
    own.update(own_cx, |c, cx| c.set_body_for_test("See you at 3.", cx));
    rec.take();
    own_cx.simulate_keystrokes("ctrl-enter");
    assert!(matches!(&rec.take()[..], [Command::Send { .. }]));

    let accept = center(cx, "invite-accept");
    cx.simulate_click(accept, Modifiers::none());
    assert!(rec.take().is_empty(), "the answer is not sent while the message waits");
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.status, Status::Error("Another message is being sent. Try again in a moment.".into()))
    });
    // The engine's answer is the message's: its window closes, as it should.
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(1) }).unwrap();
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.popped_windows()).is_empty());
    // Now the answer goes.
    cx.simulate_click(accept, Modifiers::none());
    assert!(matches!(&rec.take()[..], [Command::WriteInviteAnswer { .. }]));
}

#[gpui::test]
fn an_answer_only_finishes_the_editor_that_started_the_send(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let editor = compose_of(&view, cx).unwrap();
    editor.update(cx, |c, cx| {
        assert!(c.save_draft(cx));
        c.busy = true;
    });
    // The global send belongs to another action. A busy flag is not an ownership token.
    cx.update(|_, cx| crate::view::compose_window::set_sending(true, cx));
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(12) }).unwrap();
    cx.run_until_parked();
    assert_eq!(compose_of(&view, cx), Some(editor));
    assert_eq!(stored_drafts(&view, cx).len(), 1);
}

#[gpui::test]
fn failed_windows_keep_every_unsaved_editor_until_it_can_return(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    let mut waiting = Vec::new();
    for body in ["One", "Two"] {
        cx.simulate_keystrokes("ctrl-n");
        let editor = compose_of(&view, cx).unwrap();
        editor.update(cx, |c, cx| {
            c.disconnect_store();
            c.set_body_for_test(body, cx);
        });
        let detached = view.update(cx, |v, cx| v.detach_compose(cx)).unwrap();
        assert_eq!(detached, editor);
        waiting.push(detached);
        cx.run_until_parked();
    }
    cx.simulate_keystrokes("ctrl-n");
    let current = compose_of(&view, cx).unwrap();
    view.update(cx, |v, cx| {
        for editor in &waiting {
            v.pop_out_failed(editor, "No window".into(), cx);
        }
        assert!(!v.keep_drafts_before_closing(cx));
        assert_eq!(v.draft_editors(cx).len(), 3);
    });
    assert_eq!(compose_of(&view, cx), Some(current));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    for editor in waiting {
        assert_eq!(compose_of(&view, cx), Some(editor.clone()));
        assert!(!editor.read_with(cx, |c, _| c.is_popped()));
        cx.simulate_keystrokes("escape");
        assert_eq!(compose_of(&view, cx), Some(editor));
        click(cx, "compose-discard");
        click(cx, "compose-discard");
    }
    assert!(compose_of(&view, cx).is_none());
}

/// APP-2 (pick 5A): the own window can be made narrow too; Send stays whole in it.
#[gpui::test]
fn app2_send_stays_in_a_narrow_own_window(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let pop = center(cx, "compose-pop-out");
    cx.simulate_click(pop, Modifiers::none());
    cx.run_until_parked();
    let mut windows = popped(&view, cx);
    let (compose, own) = &mut windows[0];
    compose.update(own, |c, cx| assert!(c.save_draft(cx)));
    own.simulate_resize(gpui::size(px(280.), px(400.)));
    own.run_until_parked();
    let send = own.debug_bounds("compose-send").expect("send");
    let later = own.debug_bounds("compose-later").expect("later");
    let discard = own.debug_bounds("compose-discard").expect("discard");
    assert!(send.left() >= px(0.) && later.right() <= px(280.), "{send:?} {later:?}");
    assert!(later.right() <= discard.left(), "Send first");
}
