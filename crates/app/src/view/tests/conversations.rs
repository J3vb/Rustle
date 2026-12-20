//! Conversations in the list, and the paperclip on mail with a file.

use super::*;

/// Review finding: the list did not show which mail has a file attached.
#[gpui::test]
fn mail_with_a_file_shows_a_paperclip_in_the_list(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let mail = deliver_new(&store, 31, "Bart", "Invoice");
    store.set_has_attachments(mail.message, true).unwrap();
    let (view, _rec, cx) = open_with(cx, store.clone());
    assert!(cx.debug_bounds("clip-0").is_some(), "the newest mail has a file");
    assert!(cx.debug_bounds("clip-1").is_none());

    // The guess was wrong: opening the mail shows there is no file, and the paperclip goes.
    store.save_body(mail.message, b"Subject: Invoice\r\n\r\nNo file after all.\r\n").unwrap();
    let row = center(cx, "message-0");
    cx.simulate_click(row, Modifiers::none());
    assert!(cx.debug_bounds("clip-0").is_none());
    view.read_with(cx, |v, _| assert!(!v.state.messages[0].has_attachments));
    assert!(!store.list_messages(mail.folder, 1, 0).unwrap()[0].has_attachments, "stored too");
}

fn row_subjects(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext, rows: usize) -> Vec<String> {
    view.read_with(cx, |v, _| v.state.messages.iter().take(rows).map(|m| m.subject.clone()).collect())
}

/// Review: "Conversation view. Today: every mail is its own row."
#[gpui::test]
fn a_conversation_is_one_row_with_a_count_and_an_arrow_opens_it(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_conversation());
    assert_eq!(row_subjects(&view, cx, 2), ["Re: Plan", "Subject 30"]);
    assert!(cx.debug_bounds("thread-count-0").is_some(), "the row says how many mails it stands for");
    assert!(cx.debug_bounds("thread-arrow-0").is_some());
    assert!(cx.debug_bounds("thread-count-1").is_none() && cx.debug_bounds("thread-arrow-1").is_none());
    // Senders line up, with or without an arrow in front.
    assert_eq!(cx.debug_bounds("from-0").unwrap().left(), cx.debug_bounds("from-1").unwrap().left());
    // All mail counts, not only the rows.
    view.read_with(cx, |v, _| assert_eq!((v.state.messages.len(), v.state.loaded_len()), (31, 33)));

    // The arrow opens the conversation without selecting the row.
    pick(cx, "thread-arrow-0");
    assert_eq!(row_subjects(&view, cx, 4), ["Re: Plan", "Re: Plan", "Plan", "Subject 30"]);
    view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, None));
    // Older mails sit a step to the right of the newest.
    let (lead, member) = (cx.debug_bounds("date-0").unwrap(), cx.debug_bounds("date-1").unwrap());
    assert_eq!(lead.right(), member.right(), "dates stay in one column");
    assert!(cx.debug_bounds("from-1").unwrap().left() > cx.debug_bounds("from-0").unwrap().left());
    assert!(cx.debug_bounds("thread-arrow-1").is_none() && cx.debug_bounds("thread-count-1").is_none());
    pick(cx, "thread-arrow-0");
    assert_eq!(row_subjects(&view, cx, 2), ["Re: Plan", "Subject 30"]);

    // Keys: Right opens the selected conversation, Left closes it, also from inside.
    cx.simulate_keystrokes("down right");
    view.read_with(cx, |v, _| assert_eq!((v.state.messages.len(), v.state.selected_message), (33, Some(0))));
    cx.simulate_keystrokes("down down left");
    view.read_with(cx, |v, _| assert_eq!((v.state.messages.len(), v.state.selected_message), (31, Some(0))));
    // On a single mail the keys do nothing.
    cx.simulate_keystrokes("down right left");
    view.read_with(cx, |v, _| assert_eq!((v.state.messages.len(), v.state.selected_message), (31, Some(1))));
}

#[gpui::test]
fn a_closed_conversation_shows_its_newest_mail_and_delete_takes_all_of_it(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_conversation());
    assert!(cx.debug_bounds("thread-note").is_none());
    pick(cx, "message-0");
    assert!(cx.debug_bounds("thread-note").is_some(), "the reading pane says the buttons act on all three");
    // "Show all" opens it; then the note is gone, each row is one mail.
    pick(cx, "thread-show-all");
    assert_eq!(row_subjects(&view, cx, 3), ["Re: Plan", "Re: Plan", "Plan"]);
    assert!(cx.debug_bounds("thread-note").is_none());
    cx.simulate_keystrokes("left");
    assert!(cx.debug_bounds("thread-note").is_some());

    rec.take();
    cx.simulate_keystrokes("delete");
    undo_time_passes(cx);
    let deleted: Vec<Command> = moves_and_deletes(&rec);
    assert!(matches!(&deleted[..], [Command::Delete(ids)] if ids.len() == 3), "{deleted:?}");
    assert_eq!(row_subjects(&view, cx, 2), ["Subject 30", "Subject 29"]);
}

#[gpui::test]
fn the_thread_note_counts_my_sent_reply_but_excludes_it_from_actions(cx: &mut TestAppContext) {
    let store = store_with_conversation();
    let account = store.list_accounts().unwrap()[0].id;
    let sent = store.upsert_folder(account, "Sent", Some("/"), Some(FolderRole::Sent)).unwrap();
    let reply = MessageHeaders {
        subject: "Re: Plan".into(),
        from: Some(Address { name: None, email: "me@telenet.be".into() }),
        date: 1_797_000_134,
        message_id_header: Some("<me@x>".into()),
        references: vec!["<a@x>".into(), "<b@x>".into()],
        ..store_headers(1).pop().unwrap()
    };
    let reply_id = store.upsert_messages(sent, &[reply]).unwrap()[0].1;
    let (view, _rec, cx) = open_with(cx, store);
    pick(cx, "message-0");
    let note = "thread-note-This conversation has 4 messages. Delete, Move, Flag and Mark read affect 3 in this list.";
    assert!(cx.debug_bounds(note).is_some());
    view.read_with(cx, |v, _| {
        let targets = v.state.selection();
        assert_eq!(targets.len(), 3);
        assert!(!targets.contains(&reply_id));
    });
    pick(cx, "thread-show-all");
    assert!(cx.debug_bounds(note).is_none());
}

#[gpui::test]
fn the_setting_one_row_per_mail_turns_conversations_off_and_is_saved(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = SettingsFile(Some(dir.path().join("settings.json")));
    let (view, _rec, cx) = open_with(cx, store_with_conversation());
    view.update(cx, |v, cx| v.use_settings(file.clone(), cx));
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 31));

    open_settings_dialog(&view, cx);
    pick(cx, "conversations-off");
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 33));
    assert!(cx.debug_bounds("thread-arrow-0").is_none() && cx.debug_bounds("thread-count-0").is_none());
    assert!(!file.load().conversations);

    // The saved choice is used at the next start.
    view.update(cx, |v, cx| {
        v.state.set_conversations(true);
        v.use_settings(file.clone(), cx);
    });
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 33));
    open_settings_dialog(&view, cx);
    pick(cx, "conversations-on");
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 31));
    assert!(file.load().conversations);
}

#[gpui::test]
fn next_unread_skips_the_selected_unread_head_of_a_closed_conversation(cx: &mut TestAppContext) {
    let store = store_with_conversation();
    let account = store.list_accounts().unwrap()[0].id;
    let inbox = store.list_folders(account).unwrap().into_iter().find(|f| f.role == Some(FolderRole::Inbox)).unwrap();
    let messages = store.list_messages(inbox.id, 2, 0).unwrap();
    let (head, next) = (messages[0].id, messages[1].id);
    store.set_messages_flags(&[(head, Flags::default())]).unwrap();
    store.save_body(head, b"Subject: Re: Plan\r\n\r\nNewest").unwrap();
    let (view, _rec, cx) = open_with(cx, store);
    click(cx, "message-0");
    assert!(cx.debug_bounds("thread-note").is_some());
    view.read_with(cx, |v, _| assert_eq!(v.state.read_later, Some(head)));

    // Press N before the 1.5 second read timer has marked the head read.
    cx.simulate_keystrokes("n");
    view.read_with(cx, |v, _| assert_eq!(v.state.selected().unwrap().id, next));
    assert!(cx.debug_bounds("thread-note").is_none());
}
