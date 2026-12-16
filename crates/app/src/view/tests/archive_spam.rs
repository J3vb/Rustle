//! Archive and spam buttons, and saving an attachment.

use super::*;

/// Review finding: no quick way to archive a message.
#[gpui::test]
fn the_archive_button_and_the_a_key_move_mail_to_the_archive_folder(cx: &mut TestAppContext) {
    let (store, _, archive, _) = store_with_archive_and_junk();
    let (view, rec, cx) = open_with(cx, store);
    assert!(cx.debug_bounds("archive").is_none(), "nothing selected yet");
    let row = center(cx, "message-0");
    cx.simulate_click(row, Modifiers::none());
    rec.take();
    let first = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    let button = center(cx, "archive");
    cx.simulate_click(button, Modifiers::none());
    assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: vec![first], to: archive }]);

    // The next message is selected; A archives that one. Several at once work too.
    let second = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    cx.simulate_keystrokes("a");
    assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: vec![second], to: archive }]);
    cx.simulate_keystrokes("shift-down shift-down");
    let three = view.read_with(cx, |v, _| v.state.selection());
    assert_eq!(three.len(), 3);
    let button = center(cx, "archive");
    cx.simulate_click(button, Modifiers::none());
    assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: three, to: archive }]);
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 25));
}

#[gpui::test]
fn without_an_archive_folder_there_is_no_archive_button(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let row = center(cx, "message-0");
    cx.simulate_click(row, Modifiers::none());
    assert!(cx.debug_bounds("archive").is_none());
    assert!(cx.debug_bounds("spam").is_none(), "and no Junk folder, so no spam button");
    cx.simulate_keystrokes("a");
    assert!(moves_and_deletes(&rec).is_empty());
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 30));
}

/// Review finding: no way to mark mail as spam, or to rescue mail from Junk.
#[gpui::test]
fn the_spam_button_moves_to_junk_and_in_junk_it_moves_back_to_the_inbox(cx: &mut TestAppContext) {
    let (store, inbox, _, junk) = store_with_archive_and_junk();
    let (view, rec, cx) = open_with(cx, store);
    let row = center(cx, "message-0");
    cx.simulate_click(row, Modifiers::none());
    rec.take();
    let id = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    view.read_with(cx, |v, _| assert_eq!(v.state.spam_action(), Some(SpamAction::Spam(junk))));
    let button = center(cx, "spam");
    cx.simulate_click(button, Modifiers::none());
    assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: vec![id], to: junk }]);

    view.update(cx, |v, cx| {
        v.state.select_folder(junk);
        cx.notify();
    });
    cx.run_until_parked();
    let row = center(cx, "message-0");
    cx.simulate_click(row, Modifiers::none());
    rec.take();
    let id = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    view.read_with(cx, |v, _| assert_eq!(v.state.spam_action(), Some(SpamAction::NotSpam(inbox))));
    let button = center(cx, "spam");
    cx.simulate_click(button, Modifiers::none());
    assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: vec![id], to: inbox }]);
}

/// Review finding: an attachment could only be saved to Downloads and was opened at once.
#[gpui::test]
fn save_as_writes_the_attachment_where_the_user_chose_and_does_not_open_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, cx) = open(cx);
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(id, RAW_WITH_ATTACHMENT).unwrap());
    let row = center(cx, "message-0");
    cx.simulate_click(row, Modifiers::none());
    let status_before = view.read_with(cx, |v, _| v.state.status.clone());

    // Closing the save window without picking a place changes nothing.
    let save_as = center(cx, "attachment-save-0");
    cx.simulate_click(save_as, Modifiers::none());
    assert!(cx.did_prompt_for_new_path());
    cx.simulate_new_path_selection(|_| None);
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.state.status, status_before, "the click did not also open the file"));

    let target = dir.path().join("my invoice.pdf");
    cx.simulate_click(save_as, Modifiers::none());
    cx.simulate_new_path_selection({
        let target = target.clone();
        move |_| Some(target)
    });
    cx.run_until_parked();
    assert_eq!(std::fs::read(&target).unwrap(), b"%PDF-1.4\n");
    view.read_with(cx, |v, _| {
        // A PC (or CI runner) with no virus scanner answering adds a note after the path.
        let saved = format!("Saved {}", target.display());
        assert!(
            matches!(&v.state.status, Status::Ok(s) if *s == saved || *s == crate::scan::saved_status(&target, false)),
            "{:?}",
            v.state.status
        );
    });
}
