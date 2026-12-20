//! Deleting mail: undo for a few seconds, and the question before a delete for good.

use super::*;

/// First real test: Jeroen deletes fast and often. A delete waits five seconds before
/// it goes to the mail server; Undo in that time brings the mail back.
#[gpui::test]
fn a_delete_can_be_undone_for_a_few_seconds_with_ctrl_z_or_the_button(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    cx.simulate_keystrokes("down");
    let (first, second, third) =
        view.read_with(cx, |v, _| (v.state.messages[0].id, v.state.messages[1].id, v.state.messages[2].id));
    rec.take();
    assert!(cx.debug_bounds("undo-delete").is_none());

    // Delete, then Ctrl+Z: the mail is back and selected, and the engine never heard of it.
    cx.simulate_keystrokes("delete");
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), 29, "out of the list at once");
        assert_eq!(v.state.status, Status::Ok("Deleted 1 message".into()));
    });
    assert!(cx.debug_bounds("undo-delete").is_some(), "the status bar offers Undo");
    // A sync that reloads the list meanwhile does not bring it back.
    view.update(cx, |v, _| v.state.reload());
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 29));
    cx.simulate_keystrokes("ctrl-z");
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), 30);
        assert_eq!(v.state.selected().unwrap().id, first);
        assert_eq!(v.state.status, Status::Ok("1 message is back".into()));
    });
    assert!(cx.debug_bounds("undo-delete").is_none());
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec), vec![], "an undone delete never reaches the mail server");

    // The button does the same.
    cx.simulate_keystrokes("delete");
    click(cx, "undo-delete");
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 30));
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec), vec![]);

    // Two deletes in a row: the first goes out when the second starts; only the second can be undone.
    cx.simulate_keystrokes("delete");
    assert_eq!(moves_and_deletes(&rec), vec![], "still waiting");
    cx.simulate_keystrokes("delete");
    assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(vec![first])]);
    cx.simulate_keystrokes("ctrl-z");
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), 29, "the second is back, the first stays gone");
        assert_eq!(v.state.messages[0].id, second);
        assert_eq!(v.state.messages[1].id, third);
    });

    // Not undone in time: it goes out, and Ctrl+Z does nothing any more.
    cx.simulate_keystrokes("delete");
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(vec![second])]);
    assert!(cx.debug_bounds("undo-delete").is_none());
    cx.simulate_keystrokes("ctrl-z");
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 28));
}

#[gpui::test]
fn a_delete_that_waits_for_an_undo_is_sent_when_the_window_closes(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    cx.simulate_keystrokes("down");
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    rec.take();
    cx.simulate_keystrokes("delete");
    assert_eq!(moves_and_deletes(&rec), vec![]);
    view.update(cx, |v, _| v.send_held_delete());
    assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(vec![first])]);
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec), vec![], "and it is not sent a second time");
}

/// A delete for good used to ask in the status line ("press Delete again"), easy to miss
/// and easy to confirm by pressing Delete twice in a hurry. Now a question is on screen.
#[gpui::test]
fn a_delete_for_good_asks_with_a_question_that_enter_and_escape_answer(cx: &mut TestAppContext) {
    // This account has no Trash folder: every delete is for good.
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("down");
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    rec.take();
    assert!(cx.debug_bounds("delete-question").is_none());

    cx.simulate_keystrokes("delete");
    assert!(cx.debug_bounds("delete-question").is_some(), "the question is on screen");
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.delete_question(), Some("Delete this message for good?"));
        assert_eq!(v.state.messages.len(), 30, "nothing left the list yet");
    });

    // Delete again is not an answer: a hurried second press deletes nothing.
    cx.simulate_keystrokes("delete delete");
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec), vec![]);
    assert!(cx.debug_bounds("delete-question").is_some());

    // Escape: no.
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("delete-question").is_none());
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), 30);
        assert_eq!(v.state.status, Status::Ok("Nothing deleted".into()));
    });
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec), vec![]);

    // Enter: yes. It can still be undone for a few seconds, like every delete.
    cx.simulate_keystrokes("delete enter");
    assert!(cx.debug_bounds("delete-question").is_none());
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 29));
    assert!(cx.debug_bounds("undo-delete").is_some());
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec), vec![Command::Expunge(vec![first])]);
}

#[gpui::test]
fn the_buttons_of_the_question_answer_it_and_it_counts_the_mail(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("down shift-down shift-down");
    let chosen: Vec<MessageId> = view.read_with(cx, |v, _| v.state.messages[..3].iter().map(|m| m.id).collect());
    rec.take();

    cx.simulate_keystrokes("delete");
    view.read_with(cx, |v, _| assert_eq!(v.state.delete_question(), Some("Delete 3 messages for good?")));
    click(cx, "delete-question-no");
    assert!(cx.debug_bounds("delete-question").is_none());
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 30));

    cx.simulate_keystrokes("delete");
    // What lies under the question cannot be clicked.
    click(cx, "delete");
    assert!(cx.debug_bounds("delete-question").is_some());
    click(cx, "delete-question-yes");
    assert!(cx.debug_bounds("delete-question").is_none());
    undo_time_passes(cx);
    let sent = moves_and_deletes(&rec);
    assert!(
        matches!(&sent[..], [Command::Expunge(ids)] if ids.len() == 3 && chosen.iter().all(|c| ids.contains(c))),
        "{sent:?}"
    );
}

/// With a Trash folder, a plain delete only moves the mail there: no question.
#[gpui::test]
fn a_delete_that_goes_to_trash_does_not_ask(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail_and_trash());
    cx.simulate_keystrokes("down delete");
    assert!(cx.debug_bounds("delete-question").is_none());
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 29));
}

/// A mail in a window of its own asks the same question, in that window.
#[gpui::test]
fn the_own_window_of_a_mail_asks_before_a_delete_for_good_too(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    double_click(cx, "message-0");
    rec.take();
    let mut windows = own_windows(&view, cx);
    let (_, _, own) = &mut windows[0];
    own.simulate_keystrokes("delete");
    own.run_until_parked();
    assert!(own.debug_bounds("delete-question").is_some());
    assert_eq!(moves_and_deletes(&rec), vec![]);

    own.simulate_keystrokes("escape");
    own.run_until_parked();
    assert!(own.debug_bounds("delete-question").is_none());
    assert_eq!(cx.windows().len(), 2, "Escape answered the question and did not close the window");

    own.simulate_keystrokes("delete enter");
    own.run_until_parked();
    assert_eq!(moves_and_deletes(&rec), vec![Command::Expunge(vec![first])]);
    assert_eq!(cx.windows().len(), 1, "the window of a deleted mail closes");
}

#[gpui::test]
fn delete_key_and_button_remove_the_message(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    cx.simulate_keystrokes("down");
    let (first, second) = view.read_with(cx, |v, _| (v.state.messages[0].id, v.state.messages[1].id));
    cx.simulate_keystrokes("delete");
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(vec![first])]);
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), 29);
        assert_eq!(v.state.selected().unwrap().id, second, "next message is selected");
    });
    let button = center(cx, "delete");
    cx.simulate_click(button, Modifiers::none());
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(vec![second])]);
    cx.simulate_keystrokes("ctrl-d");
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec).len(), 1);
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 27));
}

#[gpui::test]
fn delete_key_while_typing_does_not_delete_mail(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("down ctrl-n");
    cx.run_until_parked();
    cx.simulate_input("abc");
    cx.simulate_keystrokes("left delete m");
    assert!(moves_and_deletes(&rec).is_empty());
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), 30);
        assert!(!v.move_menu);
    });
}

#[gpui::test]
fn search_results_can_be_deleted(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("Subject 30");
    cx.simulate_keystrokes("enter delete");
    undo_time_passes(cx);
    assert!(matches!(moves_and_deletes(&rec)[..], [Command::Delete(_)]));
    view.read_with(cx, |v, _| assert!(v.state.messages.is_empty()));
}

/// Review: Ctrl+Q within the five seconds lost the delete: the mail was back at the next start.
#[gpui::test]
fn a_delete_that_waits_for_an_undo_is_sent_when_the_app_quits(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    cx.simulate_keystrokes("down");
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    rec.take();
    cx.simulate_keystrokes("delete");
    assert_eq!(moves_and_deletes(&rec), vec![]);
    view.update(cx, |v, cx| v.quit_app(cx));
    assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(vec![first])]);
    assert!(view.read_with(cx, |v, _| v.has_quit));

    // The restart after an update goes through `before_quit`.
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    cx.simulate_keystrokes("down");
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    rec.take();
    cx.simulate_keystrokes("delete");
    view.update(cx, |v, cx| v.before_quit(cx));
    assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(vec![first])]);
}

/// Review: mail that was deleted another way during the five seconds made the engine
/// refuse the whole held delete, and the rest came back undeleted.
#[gpui::test]
fn mail_that_is_gone_already_is_left_out_of_a_delete_that_waited(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    cx.simulate_keystrokes("down shift-down");
    let (first, second) = view.read_with(cx, |v, _| (v.state.messages[0].id, v.state.messages[1].id));
    rec.take();
    cx.simulate_keystrokes("delete");
    // The first one is deleted elsewhere meanwhile.
    let gone = |view: &Entity<MailView>, cx: &mut VisualTestContext, id: MessageId| {
        view.read_with(cx, |v, _| {
            let at = v.state.store().message_location(id).unwrap();
            v.state.store().delete_uids(at.folder, &[at.uid]).unwrap();
        })
    };
    gone(&view, cx, first);
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(vec![second])]);

    // All of it gone: nothing is sent.
    let third = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    cx.simulate_keystrokes("delete");
    gone(&view, cx, third);
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec), vec![]);
}

/// Review: a deleted mail stayed on a hidden list for the whole session, so a new mail
/// that got the same row number in the store never showed.
#[gpui::test]
fn mail_is_not_kept_hidden_after_its_delete_is_done(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    cx.simulate_keystrokes("down");
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    cx.simulate_keystrokes("delete");
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec).len(), 1);
    // On its way: a reload in between does not show it again.
    view.update(cx, |v, _| v.state.reload());
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), 29);
        assert_eq!(v.state.hidden_for_a_delete(), 1);
    });
    // The engine takes the row away and says it is done.
    view.read_with(cx, |v, _| {
        let at = v.state.store().message_location(first).unwrap();
        v.state.store().delete_uids(at.folder, &[at.uid]).unwrap();
    });
    rec.events.try_send(Event::Relocated { account, count: 1 }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.state.hidden_for_a_delete(), 0));

    // Two deletes on their way, and the server refused the first: only that mail shows again.
    let refused = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    cx.simulate_keystrokes("delete");
    undo_time_passes(cx);
    let other = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    cx.simulate_keystrokes("delete");
    undo_time_passes(cx);
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 27));
    rec.events.try_send(Event::RelocateFailed { error: "offline".into(), messages: vec![refused] }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.hidden_for_a_delete(), 1, "the other delete is still on its way");
        assert_eq!(v.state.messages.len(), 28);
        assert!(v.state.messages.iter().any(|m| m.id == refused));
        assert!(v.state.messages.iter().all(|m| m.id != other));
    });
}

/// Review: with the question on screen, E archived the mail behind it (no undo for that).
#[gpui::test]
fn no_key_reaches_the_mail_behind_the_question(cx: &mut TestAppContext) {
    let (store, ..) = store_with_archive_and_junk();
    let (view, rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("down");
    let first = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    rec.take();
    cx.simulate_keystrokes("delete");
    assert!(cx.debug_bounds("delete-question").is_some(), "this account has no Trash");
    cx.simulate_keystrokes("e a m r c u f j down ctrl-r");
    assert_eq!(rec.take(), vec![], "nothing was archived, moved, marked or opened");
    view.read_with(cx, |v, _| {
        assert!(v.compose.is_none() && !v.move_menu);
        assert_eq!(v.state.selected().unwrap().id, first, "the same mail is still chosen");
    });
    assert!(cx.debug_bounds("delete-question").is_some(), "and the question still waits");
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("delete-question").is_none());
    // The keys are back.
    cx.simulate_keystrokes("e");
    assert!(matches!(&moves_and_deletes(&rec)[..], [Command::Move { .. }]));
}

/// Review: when the engine did not take the delete, no answer ever came and the mail
/// stayed hidden until Rustle was started again.
#[gpui::test]
fn a_delete_the_engine_did_not_take_shows_the_mail_again(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    cx.simulate_keystrokes("down delete");
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 29));
    rec.refuse.store(true, std::sync::atomic::Ordering::SeqCst);
    undo_time_passes(cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), 30, "back in the list");
        assert_eq!(v.state.hidden_for_a_delete(), 0);
        assert!(matches!(&v.state.status, Status::Error(m) if m.contains("Could not delete")), "{:?}", v.state.status);
    });
}

/// Review: Ctrl+Z said "1 message is back" for mail that had gone another way meanwhile.
#[gpui::test]
fn undo_does_not_say_mail_is_back_when_it_is_gone(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail_and_trash());
    cx.simulate_keystrokes("down");
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    cx.simulate_keystrokes("delete");
    view.read_with(cx, |v, _| {
        let at = v.state.store().message_location(first).unwrap();
        v.state.store().delete_uids(at.folder, &[at.uid]).unwrap();
    });
    cx.simulate_keystrokes("ctrl-z");
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), 29);
        assert!(
            matches!(&v.state.status, Status::Error(m) if m.contains("Nothing to bring back")),
            "{:?}",
            v.state.status
        );
    });
}

/// The keys cannot choose another mail while the question waits, but the list can change
/// under it (a sync, a click in another window). Then the question is over: it does not
/// come back with the mail (review), and the status bar forgets it too (review).
#[gpui::test]
fn the_question_is_over_when_other_mail_is_chosen_and_does_not_come_back(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("down");
    rec.take();
    cx.simulate_keystrokes("delete");
    assert!(cx.debug_bounds("delete-question").is_some());
    view.read_with(cx, |v, _| assert!(matches!(&v.state.status, Status::Ok(m) if m.contains("for good"))));

    view.update(cx, |v, cx| {
        v.state.select_message(1);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("delete-question").is_none(), "the question was about the other mail");
    view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Idle));

    cx.simulate_keystrokes("up");
    assert!(cx.debug_bounds("delete-question").is_none(), "back on the mail: no question without a Delete press");
    cx.simulate_keystrokes("enter");
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec), vec![]);
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 30));
}

/// Review: the web view that shows a mail in its original look lies over everything GPUI
/// draws. It has to step aside for the question, or the question is not seen.
#[gpui::test]
fn the_web_view_steps_aside_for_the_question(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("down");
    let first = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    assert!(!view.read_with(cx, |v, _| v.page_is_covered(first)));
    cx.simulate_keystrokes("delete");
    assert!(view.read_with(cx, |v, _| v.page_is_covered(first)));
    cx.simulate_keystrokes("escape");
    assert!(!view.read_with(cx, |v, _| v.page_is_covered(first)));
}

/// Review: after an undo the rows marked meanwhile stayed marked, so the next Delete
/// took those and not the mail that had come back and was on screen.
#[gpui::test]
fn after_an_undo_the_mail_that_came_back_is_the_only_one_chosen(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    cx.simulate_keystrokes("down");
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    cx.simulate_keystrokes("delete");
    let (a, b) = (center(cx, "message-1"), center(cx, "message-3"));
    cx.simulate_click(a, Modifiers::none());
    cx.simulate_click(b, Modifiers::control());
    view.read_with(cx, |v, _| assert_eq!(v.state.selection_len(), 2));
    cx.simulate_keystrokes("ctrl-z");
    view.read_with(cx, |v, _| assert_eq!(v.state.selection(), vec![first]));
    rec.take();
    cx.simulate_keystrokes("delete");
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(vec![first])]);
}

/// Review: a delete that waited, of mail that was gone by then, sent nothing, so no
/// answer came, and its row number stayed on the hidden list.
#[gpui::test]
fn mail_that_was_gone_before_its_delete_went_out_is_forgotten(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    cx.simulate_keystrokes("down");
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    cx.simulate_keystrokes("delete");
    view.read_with(cx, |v, _| {
        let at = v.state.store().message_location(first).unwrap();
        v.state.store().delete_uids(at.folder, &[at.uid]).unwrap();
    });
    rec.take();
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec), vec![]);
    view.read_with(cx, |v, _| assert_eq!(v.state.hidden_for_a_delete(), 0));
}

/// Review: the engine refused the delete that waited; the next delete then showed its own
/// mail again and said "Deleted" over the error.
#[gpui::test]
fn a_refused_delete_does_not_undo_or_hide_the_next_one(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    cx.simulate_keystrokes("down delete");
    rec.refuse.store(true, std::sync::atomic::Ordering::SeqCst);
    cx.simulate_keystrokes("delete");
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), 29, "the first is back, the second is held");
        assert_eq!(v.state.hidden_for_a_delete(), 1);
        assert!(matches!(&v.state.status, Status::Error(m) if m.contains("Could not delete")), "{:?}", v.state.status);
    });
}

/// Jeroen's test: clicking Delete fast, the line jumped on but the mail before it was
/// there again. Its delete was still waiting for its turn at the mail server when the
/// answer for an earlier delete made the list be read again from the store.
#[gpui::test]
fn fast_deletes_do_not_bring_back_mail_whose_delete_is_still_on_its_way(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    cx.simulate_keystrokes("down");
    let ids: Vec<MessageId> = view.read_with(cx, |v, _| v.state.messages[..3].iter().map(|m| m.id).collect());
    // Three quick clicks on the button.
    for _ in 0..3 {
        click(cx, "delete");
    }
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec).len(), 3);
    // The first delete is done: its row is gone, the engine says so, and the folders are read again.
    view.read_with(cx, |v, _| {
        let at = v.state.store().message_location(ids[0]).unwrap();
        v.state.store().delete_uids(at.folder, &[at.uid]).unwrap();
    });
    rec.events.try_send(Event::Relocated { account, count: 1 }).unwrap();
    rec.events.try_send(Event::FoldersRefreshed { account }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), 27, "the other two are still in the store, and still out of the list");
        assert!(v.state.messages.iter().all(|m| !ids.contains(&m.id)));
        assert!(!ids.contains(&v.state.selected().unwrap().id), "and the open mail is not a deleted one");
    });
}

/// PR 90 leftover: the unread number (and the taskbar badge) still counted a deleted
/// mail during the five seconds it could be undone.
#[gpui::test]
fn the_unread_count_leaves_out_a_deleted_mail_at_once(cx: &mut TestAppContext) {
    let store = store_with_mail_and_trash();
    let inbox =
        store.list_folders(store.list_accounts().unwrap()[0].id).unwrap().into_iter().find(|f| f.path == "INBOX");
    for m in store.list_messages(inbox.unwrap().id, 100, 0).unwrap() {
        store.set_message_flags(m.id, Flags { seen: false, ..m.flags }).unwrap();
    }
    let (view, rec, cx) = open_with(cx, store);
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    cx.simulate_keystrokes("down");
    let counts = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |v, _| {
            (v.state.total_unread(), v.state.folder(v.state.selected_folder.unwrap()).unwrap().total)
        })
    };
    let (unread, total) = counts(cx);
    let first = view.read_with(cx, |v, _| v.state.selected().unwrap().clone());
    assert!(!first.flags.seen, "an unread mail is deleted");

    cx.simulate_keystrokes("delete");
    assert_eq!(counts(cx), (unread - 1, total - 1), "left out at once");
    view.update(cx, |v, _| v.state.reload());
    assert_eq!(counts(cx), (unread - 1, total - 1), "also after the list is read again");
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(counts(cx), (unread, total), "and counted again after Undo");

    // Sent, then done: the store loses the row, and the mail is not taken off twice.
    view.update(cx, |v, _| v.state.select_message(0));
    cx.simulate_keystrokes("delete");
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec).len(), 1);
    let left = counts(cx);
    view.read_with(cx, |v, _| {
        let at = v.state.store().message_location(first.id).unwrap();
        v.state.store().delete_uids(at.folder, &[at.uid]).unwrap();
    });
    rec.events.try_send(Event::Relocated { account, count: 1 }).unwrap();
    cx.run_until_parked();
    let in_store = view.read_with(cx, |v, _| {
        let inbox = v.state.folder(v.state.selected_folder.unwrap()).unwrap().id;
        let f = v.state.store().folder(inbox).unwrap();
        (f.unread, f.total)
    });
    assert_eq!(counts(cx).1, left.1, "the total is not taken down twice");
    assert_eq!(counts(cx), in_store, "the counts are the store's again");
}

/// Review: the store gives the row number of a deleted newest mail to the next new mail.
/// A delete that was still held by row number hid that new mail and took it off the counts.
#[gpui::test]
fn a_new_mail_that_gets_the_row_number_of_a_deleted_one_shows(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    cx.simulate_keystrokes("down");
    let (newest, inbox) = view.read_with(cx, |v, _| (v.state.messages[0].clone(), v.state.selected_folder.unwrap()));
    cx.simulate_keystrokes("delete");
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec).len(), 1);
    let total = view.read_with(cx, |v, _| v.state.folder(inbox).unwrap().total);
    // The engine takes the row out; before its answer, a sync adds a new mail.
    let new = view.read_with(cx, |v, _| {
        let store = v.state.store();
        store.delete_uids(inbox, &[newest.uid]).unwrap();
        let headers = MessageHeaders {
            uid: 999,
            subject: "Brand new".into(),
            from: None,
            to: vec![],
            cc: Vec::new(),
            date: newest.date + 1,
            flags: Flags::default(),
            size: 1,
            message_id_header: None,
            has_attachments: false,
            references: Vec::new(),
        };
        store.upsert_messages(inbox, &[headers]).unwrap()[0].1
    });
    // The store no longer gives out a deleted mail's row number (audit C2); the rest still holds.
    assert_ne!(new, newest.id, "a new mail gets a new row number");
    view.update(cx, |v, _| v.state.reload());
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages[0].subject, "Brand new", "the new mail shows");
        assert_eq!(v.state.folder(inbox).unwrap().total, total + 1, "and is counted; the deleted one stays out");
    });
}

/// Review: a delete re-read the counts from the store and undid "Mark all read" on
/// screen before the engine had written it.
#[gpui::test]
fn a_delete_keeps_counts_that_changed_on_screen_a_moment_ago(cx: &mut TestAppContext) {
    let store = store_with_mail_and_trash();
    let inbox =
        store.list_folders(store.list_accounts().unwrap()[0].id).unwrap().into_iter().find(|f| f.path == "INBOX");
    for m in store.list_messages(inbox.unwrap().id, 100, 0).unwrap() {
        store.set_message_flags(m.id, Flags { seen: false, ..m.flags }).unwrap();
    }
    let (view, _rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("down");
    view.update(cx, |v, _| {
        let cmds = v.state.mark_all_read();
        assert!(!cmds.is_empty());
    });
    assert_eq!(view.read_with(cx, |v, _| v.state.total_unread()), 0);
    cx.simulate_keystrokes("delete");
    assert_eq!(view.read_with(cx, |v, _| v.state.total_unread()), 0, "still 0, not the store's 30");
}

/// Review: a mail read on screen a moment ago (the store not told yet) was taken off
/// the unread number a second time when it was deleted.
#[gpui::test]
fn deleting_a_mail_just_read_on_screen_lowers_the_unread_number_once(cx: &mut TestAppContext) {
    let store = store_with_mail_and_trash();
    let inbox =
        store.list_folders(store.list_accounts().unwrap()[0].id).unwrap().into_iter().find(|f| f.path == "INBOX");
    for m in store.list_messages(inbox.unwrap().id, 100, 0).unwrap() {
        store.set_message_flags(m.id, Flags { seen: false, ..m.flags }).unwrap();
    }
    let (view, _rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("down");
    view.update(cx, |v, _| {
        v.state.toggle_read();
    });
    let unread = view.read_with(cx, |v, _| v.state.total_unread());
    cx.simulate_keystrokes("delete");
    assert_eq!(view.read_with(cx, |v, _| v.state.total_unread()), unread, "it was read already");
}

/// Review: when the store gave a held mail's row number to a new mail, the held delete
/// sent that number when its time was up, and the new mail went to Trash unasked.
/// Deleting the new mail did not hide it either.
#[gpui::test]
fn a_held_delete_does_not_take_a_new_mail_with_the_same_row_number(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    cx.simulate_keystrokes("down");
    let (newest, inbox) = view.read_with(cx, |v, _| (v.state.messages[0].clone(), v.state.selected_folder.unwrap()));
    rec.take();
    cx.simulate_keystrokes("delete");
    // Within the undo time a sync finds it deleted elsewhere, and a new mail comes in.
    let new = view.read_with(cx, |v, _| {
        let store = v.state.store();
        store.delete_uids(inbox, &[newest.uid]).unwrap();
        let headers = MessageHeaders {
            uid: 999,
            subject: "Brand new".into(),
            from: None,
            to: vec![],
            cc: Vec::new(),
            date: newest.date + 1,
            flags: Flags::default(),
            size: 1,
            message_id_header: None,
            has_attachments: false,
            references: Vec::new(),
        };
        store.upsert_messages(inbox, &[headers]).unwrap()[0].1
    });
    assert_ne!(new, newest.id, "a new mail gets a new row number");
    view.update(cx, |v, _| v.state.reload());
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec), vec![], "nothing left to delete");

    view.update(cx, |v, _| v.state.select_message(0));
    assert_eq!(view.read_with(cx, |v, _| v.state.selected().unwrap().subject.clone()), "Brand new");
    cx.simulate_keystrokes("delete");
    view.read_with(cx, |v, _| assert!(v.state.messages.iter().all(|m| m.subject != "Brand new"), "hidden at once"));
    undo_time_passes(cx);
    assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(vec![new])]);
}

#[gpui::test]
fn a_draft_that_vetoes_quit_leaves_delete_undoable(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    cx.update(|_, cx| set_main_window(&view, cx));
    cx.simulate_keystrokes("ctrl-n");
    let editor = compose_of(&view, cx).unwrap();
    click(cx, "compose-pop-out");
    editor.update(cx, |c, cx| {
        c.disconnect_store();
        c.set_body_for_test("Unsaved text", cx);
    });
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    cx.simulate_keystrokes("down delete");
    assert!(cx.debug_bounds("undo-delete").is_some());
    cx.update(|_, cx| quit_from_anywhere(cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(!v.has_quit && !v.quit_wanted);
        assert!(matches!(&v.state.status, Status::Error(s) if s.contains("draft")));
    });
    assert!(moves_and_deletes(&rec).is_empty());
    click(cx, "undo-delete");
    undo_time_passes(cx);
    assert!(moves_and_deletes(&rec).is_empty());
    view.read_with(cx, |v, _| assert_eq!(v.state.selected().unwrap().id, first));
}
