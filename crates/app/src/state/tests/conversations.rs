//! Conversations in the list: one row, opening, acting on all mail, paging.

use super::*;

/// Review finding: N also finds unread mail folded inside a closed conversation.
#[test]
fn n_finds_unread_mail_inside_a_closed_conversation() {
    let (store, _, _) = store_with_conversation();
    let mut s = MailState::new(store);
    for m in s.messages.iter_mut() {
        m.flags.seen = true;
    }
    for rest in s.folded.values_mut() {
        for m in rest.iter_mut() {
            m.flags.seen = m.subject != "Plan";
        }
    }
    s.select_message(2);
    let plan = s.select_next_unread().expect("the unread mail inside is found");
    assert_eq!(s.messages[plan].subject, "Plan", "the conversation opened at its unread mail");
    assert_eq!(
        s.thread_row(0),
        ThreadRow::Lead { count: 3, unread: 0, open: true, flagged: false, files: false, size: 1 }
    );
    assert_eq!(s.select_next_unread(), None, "nothing else is unread");

    // Selected while closed: N opens that one, too.
    s.set_thread_open(0, false);
    s.select_message(0);
    let plan = s.select_next_unread().unwrap();
    assert_eq!(s.messages[plan].subject, "Plan");
}

/// Review: "Conversation view. Today: every mail is its own row."
#[test]
fn a_conversation_is_one_row_that_opens_and_closes() {
    let (store, _, _) = store_with_conversation();
    let mut s = MailState::new(store);
    assert_eq!(subjects(&s), [("Re: Plan", 50), ("s2", 20), ("s1", 10)]);
    assert_eq!(s.loaded_len(), 5);
    assert_eq!(
        s.thread_row(0),
        ThreadRow::Lead { count: 3, unread: 3, open: false, flagged: false, files: false, size: 3 },
        "closed: the row stands for all three mails, also for their size"
    );
    assert_eq!(s.thread_row(1), ThreadRow::Single);
    assert_eq!(s.thread_row(9), ThreadRow::Single);

    // Opened: every mail on its own row, right under the newest.
    s.select_message(1);
    assert!(s.set_thread_open(0, true));
    assert_eq!(subjects(&s), [("Re: Plan", 50), ("Re: Plan", 40), ("Plan", 30), ("s2", 20), ("s1", 10)]);
    assert_eq!(
        s.thread_row(0),
        ThreadRow::Lead { count: 3, unread: 1, open: true, flagged: false, files: false, size: 1 },
        "opened: the row stands for its own mail"
    );
    assert_eq!(
        (s.thread_row(1), s.thread_row(2), s.thread_row(3)),
        (ThreadRow::Member, ThreadRow::Member, ThreadRow::Single)
    );
    assert_eq!(s.selected().unwrap().subject, "s2", "the selected mail stays selected");
    assert!(!s.set_thread_open(0, true), "already open");
    assert!(!s.set_thread_open(3, true), "a mail on its own has nothing to open");

    // Closed from one of its older mails: the selection goes to the row that is left.
    s.select_message(2);
    assert!(s.set_thread_open(2, false));
    assert_eq!(subjects(&s), [("Re: Plan", 50), ("s2", 20), ("s1", 10)]);
    assert_eq!(s.selected_message, Some(0));
    assert!(s.toggle_thread(0) && s.messages.len() == 5);
    assert!(s.toggle_thread(0) && s.messages.len() == 3);
    assert!(!s.toggle_thread(1));

    // Another folder and back: conversations start closed again.
    s.toggle_thread(0);
    let (inbox, sent) =
        (s.selected_folder.unwrap(), s.accounts[0].folders.iter().find(|f| f.path == "Sent").unwrap().id);
    s.select_folder(sent);
    s.select_folder(inbox);
    assert_eq!(s.messages.len(), 3);
}

#[test]
fn what_you_do_to_a_closed_conversation_is_done_to_all_its_mail() {
    let (store, inbox, sent) = store_with_conversation();
    let all_ids = |s: &MailState| -> Vec<MessageId> {
        let mut v: Vec<&MessageSummary> = s.loaded().filter(|m| m.subject.contains("Plan")).collect();
        v.sort_by_key(|m| std::cmp::Reverse(m.date));
        v.into_iter().map(|m| m.id).collect()
    };
    let unread = |s: &MailState| s.folder(inbox).unwrap().unread;

    // Mark read: all three, and the folder count follows.
    let mut s = MailState::new(store.clone());
    let plan = all_ids(&s);
    s.select_message(0);
    assert_eq!(s.selection(), plan);
    assert_eq!(s.selection_len(), 1, "one row: the reading pane shows its newest mail");
    assert_eq!(unread(&s), 5);
    assert_eq!(
        s.toggle_read(),
        vec![Command::SetFlagsMany {
            messages: plan.clone(),
            change: FlagChange { seen: Some(true), ..Default::default() }
        }]
    );
    assert_eq!(unread(&s), 2);
    assert!(matches!(s.thread_row(0), ThreadRow::Lead { unread: 0, .. }));
    // Flag: all three; the row shows the flag.
    assert!(matches!(&s.toggle_flag()[..], [Command::SetFlagsMany { messages, .. }] if *messages == plan));
    assert!(matches!(s.thread_row(0), ThreadRow::Lead { flagged: true, .. }));
    // The server answers for an older, folded mail: the row follows.
    s.apply_event(&Event::FlagsUpdated { message: plan[2], flags: Flags::default() });
    assert!(matches!(s.thread_row(0), ThreadRow::Lead { unread: 1, flagged: true, .. }));

    // Move and drag take the whole conversation.
    assert_eq!(s.drag_ids(0), plan);
    assert_eq!(s.drag_ids(1).len(), 1);
    assert_eq!(s.move_selected(sent), vec![Command::Move { messages: plan.clone(), to: sent }]);
    assert_eq!(subjects(&s), [("s2", 20), ("s1", 10)]);
    assert_eq!(s.loaded_len(), 2);

    // Delete: one command with all three, and the next row is selected. There is
    // no Trash here, so it asks first, and says how many mails it is about.
    let mut s = MailState::new(store.clone());
    s.select_message(0);
    assert!(s.delete_selected().is_empty());
    assert_eq!(s.status, Status::Ok("Delete 3 messages for good?".into()));
    assert_eq!(s.delete_selected(), vec![Command::Expunge(plan.clone())]);
    assert_eq!(subjects(&s), [("s2", 20), ("s1", 10)]);
    assert_eq!(s.selected_message, Some(0));

    // Picked together with another row: both rows, four messages.
    let mut s = MailState::new(store.clone());
    s.select_message(0);
    s.toggle_marked(1);
    assert_eq!((s.selection_len(), s.selection().len()), (2, 4));

    // An opened conversation: each row is one mail again.
    let mut s = MailState::new(store);
    s.set_thread_open(0, true);
    s.select_message(1);
    assert_eq!(s.selection(), vec![plan[1]]);
    assert!(s.delete_selected().is_empty());
    assert_eq!(s.delete_selected(), vec![Command::Expunge(vec![plan[1]])]);
    assert_eq!(subjects(&s), [("Re: Plan", 50), ("Plan", 30), ("s2", 20), ("s1", 10)]);
    assert!(matches!(s.thread_row(0), ThreadRow::Lead { count: 2, open: true, .. }));
}

#[test]
fn the_newest_mail_of_a_conversation_opens_and_only_that_one_becomes_read() {
    let (store, _, _) = store_with_conversation();
    let mut s = MailState::new(store);
    s.select_message(0);
    let newest = s.selected().unwrap().id;
    assert_eq!(s.selected().unwrap().date, 50);
    assert_eq!(s.open_selected(), vec![Command::FetchBody(newest)]);
    assert!(s.mark_read_if_still_open(newest).is_empty());
    s.store().save_body(newest, b"Subject: Plan\r\n\r\nThe reply").unwrap();
    s.apply_event(&Event::BodyReady { message: newest });
    assert!(
        matches!(&s.mark_read_if_still_open(newest)[..], [Command::SetFlags { message, .. }] if *message == newest)
    );
    assert!(matches!(s.thread_row(0), ThreadRow::Lead { unread: 2, .. }), "the older two are still unread");
}

#[test]
fn a_conversation_that_loses_its_newest_mail_is_led_by_the_next() {
    let (store, _, sent) = store_with_conversation();
    let mut s = MailState::new(store);
    let newest = s.messages[0].id;
    s.select_message(1);
    // Only the newest is moved away (as a rule or another device would).
    assert_eq!(s.move_messages(&[newest], sent).len(), 1);
    assert_eq!(subjects(&s), [("Re: Plan", 40), ("s2", 20), ("s1", 10)]);
    assert!(matches!(s.thread_row(0), ThreadRow::Lead { count: 2, open: false, .. }));
    assert_eq!(s.selected().unwrap().subject, "s2");
}

#[test]
fn new_mail_in_the_conversation_you_are_reading_does_not_take_it_away() {
    let (store, inbox, _) = store_with_conversation();
    let mut s = MailState::new(store.clone());
    s.select_message(0);
    let reading = s.selected().unwrap().id;
    store.upsert_messages(inbox, &[talk(6, 60, "RE: Plan", "<d@x>", &["<c@x>"])]).unwrap();
    s.reload();
    // The conversation is shown opened: the new mail on top, the one being read still selected.
    assert_eq!(s.messages[0].date, 60);
    assert_eq!(s.selected().unwrap().id, reading);
    assert_eq!(s.selected_message, Some(1));
    assert!(matches!(s.thread_row(0), ThreadRow::Lead { count: 4, open: true, .. }));

    // A notification click on a mail that sits folded opens its conversation too.
    let mut s = MailState::new(store.clone());
    let oldest = s.loaded().find(|m| m.date == 30).unwrap().id;
    assert!(s.show_message(inbox, oldest));
    assert_eq!(s.selected().unwrap().id, oldest);
    assert_eq!(s.thread_row(s.selected_message.unwrap()), ThreadRow::Member);
}

#[test]
fn search_results_and_the_setting_off_show_one_row_per_mail() {
    let (store, _, _) = store_with_conversation();
    let mut s = MailState::new(store);
    s.set_search("plan");
    assert_eq!(s.messages.len(), 3);
    assert!((0..3).all(|ix| s.thread_row(ix) == ThreadRow::Single));
    s.set_search("");
    assert_eq!(s.messages.len(), 3, "back in the folder: one row for the conversation, two single mails");
    assert!(matches!(s.thread_row(0), ThreadRow::Lead { .. }));

    // The setting: one row per mail. What was selected stays selected, both ways.
    s.select_message(1);
    s.set_conversations(false);
    assert_eq!(s.messages.len(), 5);
    assert_eq!(s.selected().unwrap().subject, "s2");
    assert!((0..5).all(|ix| s.thread_row(ix) == ThreadRow::Single));
    s.select_message(2);
    let oldest = s.selected().unwrap().id;
    assert_eq!(s.selection(), vec![oldest], "no mail rides along when rows are not grouped");
    s.set_conversations(true);
    assert_eq!(s.selected().unwrap().id, oldest, "its conversation opens so it stays in view");
    assert_eq!(s.messages.len(), 5);
    assert_eq!(s.thread_row(2), ThreadRow::Member);
}

#[test]
fn typing_a_filter_excludes_folded_mail_even_past_the_page_boundary() {
    let (store, _, _) = store_with_conversation();
    let mut s = MailState::new(store);
    s.limit = 1;
    s.reload_messages();
    s.select_message(0);
    let lead = s.messages[0].id;
    assert_eq!(s.selection().len(), 3, "the other two are past the page boundary");

    s.set_quick_filter_text_pending("plan".into());
    assert_eq!(s.thread_row(0), ThreadRow::Single);
    assert_eq!(s.selection(), vec![lead]);
    assert_eq!(s.drag_ids(0), vec![lead]);
    assert!(matches!(&s.toggle_flag_at(0)[..], [Command::SetFlags { message, .. }] if *message == lead));
    assert!(s.delete_selected().is_empty());
    assert_eq!(s.delete_selected(), vec![Command::Expunge(vec![lead])]);
    assert!(s.messages.is_empty(), "removing the lead must not bring hidden rows back");
}

#[test]
fn clearing_filter_text_waits_for_fresh_rows_before_grouping_again() {
    let (store, _, _) = store_with_conversation();
    let mut s = MailState::new(store);
    s.set_quick_filter(rustle_storage::QuickFilter { text: "plan".into(), ..Default::default() });
    s.select_message(0);
    let lead = s.messages[0].id;
    assert_eq!(s.messages.len(), 3);

    s.set_quick_filter_text_pending(String::new());
    assert!((0..3).all(|i| s.thread_row(i) == ThreadRow::Single));
    assert_eq!(s.selection(), vec![lead]);

    // An explicit Clear can arrive before the text query and cancel its timer.
    s.set_quick_filter(Default::default());
    assert!(matches!(s.thread_row(0), ThreadRow::Lead { count: 3, open: false, .. }));
    assert_eq!(s.selection().len(), 3);
}

#[test]
fn folded_actions_include_mail_past_the_page_boundary() {
    let (store, inbox, _) = store_with_conversation();
    // A page and a bit more mails in the same conversation, older than everything else.
    let extra = MESSAGE_PAGE + 100;
    let many: Vec<MessageHeaders> =
        (10..10 + extra).map(|uid| talk(uid, -(uid as i64), "Re: Plan", &format!("<m{uid}@x>"), &["<a@x>"])).collect();
    store.upsert_messages(inbox, &many).unwrap();
    let mut s = MailState::new(store);
    s.select_message(0);
    assert_eq!(s.selection().len(), extra as usize + 3);
    assert_eq!(s.messages.len(), 3);
    s.show_more();
    assert_eq!(s.selection().len(), extra as usize + 3);
    assert_eq!(s.messages.len(), 3);
    assert_eq!(s.loaded_len(), extra as usize + 5);
    assert!(matches!(s.thread_row(0), ThreadRow::Lead { count, .. } if count == extra as usize + 3));
    assert_eq!(s.footer(), ListFooter::None);
}
