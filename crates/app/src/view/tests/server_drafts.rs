//! Feature list: "Drafts saved to the server Drafts folder" (see `compose/server_copy.rs`).

use super::*;

fn server_token(cmds: &[Command]) -> (AccountId, String) {
    match cmds {
        [Command::SaveDraftOnServer { account, token, .. }] => (*account, token.clone()),
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn a_kept_draft_goes_to_the_server_and_its_copy_goes_when_sent(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    rec.take();
    cx.simulate_keystrokes("escape");
    let cmds = rec.take();
    let (account, token) = server_token(&cmds);
    match &cmds[..] {
        [Command::SaveDraftOnServer { draft, .. }] => {
            assert_eq!(draft.to, ["anna@example.be"], "unfinished parts stay out")
        }
        other => panic!("{other:?}"),
    }
    let saved = stored_drafts(&view, cx).remove(0);
    assert_eq!(saved.content.server_token.as_deref(), Some(token.as_str()), "the local draft remembers its copy");
    assert_eq!(saved.content.server_account, Some(account), "and where it is");

    // Opened again and closed: the same mark, so the new copy replaces the old one.
    view.update(cx, |v, cx| v.resume_draft(saved.id, cx));
    cx.run_until_parked();
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| c.set_body_for_test("More text", cx));
    cx.simulate_keystrokes("escape");
    assert_eq!(server_token(&rec.take()), (account, token.clone()));

    // Sent: once it is in the outbox, the copy on the server goes.
    view.update(cx, |v, cx| v.resume_draft(saved.id, cx));
    cx.run_until_parked();
    compose_of(&view, cx).unwrap().update(cx, |c, cx| c.set_body_for_test("Done", cx));
    cx.simulate_keystrokes("ctrl-enter");
    assert!(matches!(&rec.take()[..], [Command::Send { .. }]));
    rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(1) }).unwrap();
    cx.run_until_parked();
    match &rec.take()[..] {
        [Command::DeleteDraftOnServer { account: a, token: t }] => assert_eq!((a, t), (&account, &token)),
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn a_failed_server_copy_shows_how_to_retry_in_drafts(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("escape");
    let (account, token) = server_token(&rec.take());
    view.read_with(cx, |v, _| v.state.store().cancel_server_upload(account, &token).unwrap());
    rec.events.try_send(Event::DraftCopyFailed).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(matches!(&v.state.status, Status::Error(m) if m.contains("Reopen") && m.contains("retry")));
    });
    click(cx, "drafts-button");
    assert!(cx.debug_bounds("draft-copy-warning").is_some());
    click(cx, "draft-0");
    cx.simulate_keystrokes("escape");
    assert_eq!(server_token(&rec.take()), (account, token));
}

#[gpui::test]
fn discarding_or_deleting_a_draft_removes_its_server_copy(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    for to in ["anna@example.be", "bart@example.be"] {
        cx.simulate_keystrokes("ctrl-n");
        cx.simulate_input(to);
        cx.simulate_keystrokes("escape");
    }
    let tokens: Vec<_> = rec
        .take()
        .into_iter()
        .filter_map(|c| match c {
            Command::SaveDraftOnServer { token, .. } => Some(token),
            _ => None,
        })
        .collect();
    assert_eq!(tokens.len(), 2);
    assert_ne!(tokens[0], tokens[1], "each draft has a mark of its own");

    // Thrown away while open.
    let drafts = stored_drafts(&view, cx);
    let anna = drafts.iter().find(|d| d.content.to == "anna@example.be").unwrap();
    view.update(cx, |v, cx| v.resume_draft(anna.id, cx));
    cx.run_until_parked();
    let discard = center(cx, "compose-discard");
    cx.simulate_click(discard, Modifiers::none());
    cx.simulate_click(discard, Modifiers::none());
    match &rec.take()[..] {
        [Command::DeleteDraftOnServer { token, .. }] => assert_eq!(token, &tokens[0]),
        other => panic!("{other:?}"),
    }

    // Deleted from the Drafts list.
    let button = center(cx, "drafts-button");
    cx.simulate_click(button, Modifiers::none());
    let delete = center(cx, "draft-delete-0");
    cx.simulate_click(delete, Modifiers::none());
    cx.simulate_click(delete, Modifiers::none());
    assert!(stored_drafts(&view, cx).is_empty());
    match &rec.take()[..] {
        [Command::DeleteDraftOnServer { token, .. }] => assert_eq!(token, &tokens[1]),
        other => panic!("{other:?}"),
    }
}

/// Review finding: the copy's account was taken from the draft's current sender. A
/// draft saved here under another account (the sender changed, Rustle closed before the
/// message was) left its copy behind on the first account.
#[gpui::test]
fn the_copy_is_removed_from_the_account_that_has_it(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("escape");
    let (account, token) = server_token(&rec.take());
    let mut saved = stored_drafts(&view, cx).remove(0);
    let elsewhere = AccountId(account.0 + 40);
    saved.content.server_account = Some(elsewhere);
    view.update(cx, |v, cx| {
        v.state.store().save_draft(Some(saved.id), account, &saved.content).unwrap();
        v.refresh_drafts(cx);
    });

    // Opened and closed again: the copy moves from where it is to the sender's account.
    view.update(cx, |v, cx| v.resume_draft(saved.id, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    match &rec.take()[..] {
        [Command::DeleteDraftOnServer { account: old, .. }, Command::SaveDraftOnServer { account: new, .. }] => {
            assert_eq!((*old, *new), (elsewhere, account))
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(stored_drafts(&view, cx)[0].content.server_account, Some(account));

    // Deleted from the Drafts list: from the account that has the copy.
    let mut saved = stored_drafts(&view, cx).remove(0);
    saved.content.server_account = Some(elsewhere);
    view.update(cx, |v, cx| {
        v.state.store().save_draft(Some(saved.id), account, &saved.content).unwrap();
        v.refresh_drafts(cx);
    });
    let button = center(cx, "drafts-button");
    cx.simulate_click(button, Modifiers::none());
    let delete = center(cx, "draft-delete-0");
    cx.simulate_click(delete, Modifiers::none());
    cx.simulate_click(delete, Modifiers::none());
    match &rec.take()[..] {
        [Command::DeleteDraftOnServer { account: a, token: t }] => assert_eq!((a, t), (&elsewhere, &token)),
        other => panic!("{other:?}"),
    }
}
