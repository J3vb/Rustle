//! A double-click is one decision. Its second click must not answer "click again"
//! (APPFLOWS-1), and must not act on what moved under the mouse (APPFLOWS-2). Archive,
//! Spam and Delete above the mail are the exception: fast clicking there is triage.

use rustle_domain::DraftContent;

use super::*;

fn store_with_full_trash() -> (Store, rustle_domain::FolderId) {
    let store = store_with_mail_and_trash();
    let acc = store.list_accounts().unwrap()[0].id;
    let trash = store.list_folders(acc).unwrap().into_iter().find(|f| f.role == Some(FolderRole::Trash)).unwrap().id;
    store.upsert_messages(trash, &store_headers(3)).unwrap();
    (store, trash)
}

fn open_folder(view: &Entity<MailView>, cx: &mut VisualTestContext, folder: rustle_domain::FolderId) {
    view.update(cx, |v, cx| {
        v.state.select_folder(folder);
        cx.notify();
    });
    cx.run_until_parked();
}

#[gpui::test]
fn a_double_click_on_empty_only_asks(cx: &mut TestAppContext) {
    let (store, trash) = store_with_full_trash();
    let empty = Command::EmptyFolder(store.folder(trash).unwrap());
    let (view, rec, cx) = open_with(cx, store);
    open_folder(&view, cx, trash);
    rec.take();
    double_click(cx, "empty-folder");
    assert!(!rec.take().contains(&empty), "the Trash was emptied without a real confirm");
    click(cx, "empty-folder");
    assert!(rec.take().contains(&empty), "a click of its own still confirms");
}

#[gpui::test]
fn a_double_click_on_delete_draft_only_asks(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    for subject in ["First", "Second"] {
        store.save_draft(None, account, &DraftContent { subject: subject.into(), ..Default::default() }).unwrap();
    }
    let (view, _rec, cx) = open_with(cx, store);
    click(cx, "drafts-button");
    double_click(cx, "draft-delete-0");
    assert_eq!(stored_drafts(&view, cx).len(), 2);
    assert!(compose_of(&view, cx).is_none(), "and the row under the button does not take the click");
    click(cx, "draft-delete-0");
    assert_eq!(stored_drafts(&view, cx).len(), 1);
}

fn store_with_outbox() -> Store {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    for subject in ["One", "Two"] {
        let to = vec!["anna@example.be".into()];
        let mail = rustle_domain::OutgoingDraft { to, subject: subject.into(), ..Default::default() };
        store.outbox_add(account, &mail, None).unwrap();
    }
    store
}

#[gpui::test]
fn a_double_click_on_delete_in_the_outbox_only_asks(cx: &mut TestAppContext) {
    let store = store_with_outbox();
    let (_view, _rec, cx) = open_with(cx, store.clone());
    click(cx, "outbox-button");
    double_click(cx, "outbox-delete-0");
    assert_eq!(store.outbox_list().unwrap().len(), 2);
}

#[gpui::test]
fn a_double_click_on_discard_only_asks(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    double_click(cx, "compose-discard");
    assert!(compose_of(&view, cx).is_some(), "the text was thrown away");
}

#[gpui::test]
fn a_double_click_on_send_does_not_skip_the_missing_attachment_warning(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("tab tab");
    cx.simulate_input("Plans");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("See the attachment.");
    rec.take();
    double_click(cx, "compose-send");
    let sent = rec.take().into_iter().any(|c| matches!(c, Command::Send { .. }));
    assert!(!sent && compose_of(&view, cx).is_some(), "sent without the attachment");
    // Nor do the other ways to send: they stop at the same warning.
    click(cx, "compose-later");
    second_click(cx, "compose-later-go");
    assert!(!rec.take().into_iter().any(|c| matches!(c, Command::Send { .. })));
}

#[gpui::test]
fn a_double_click_on_a_templates_cross_only_asks(cx: &mut TestAppContext) {
    let store = store_with_mail();
    store.save_template("Address", "Kerkstraat 1, Gent").unwrap();
    store.save_template("Bank", "BE00 0000 0000 0000").unwrap();
    let (_view, _rec, cx) = open_with(cx, store.clone());
    cx.simulate_keystrokes("ctrl-n");
    click(cx, "compose-templates");
    double_click(cx, "template-delete-0");
    assert_eq!(store.list_templates().unwrap().len(), 2);
}

#[gpui::test]
fn a_double_click_on_delete_event_only_asks(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_calendar(cx);
    view.update(cx, |v, cx| {
        v.calendar.update(cx, |c, cx| {
            c.state.select(chrono::NaiveDate::from_ymd_opt(2026, 12, 24).unwrap());
            cx.notify();
        })
    });
    cx.run_until_parked();
    click(cx, "day-event-0");
    rec.take();
    double_click(cx, "event-delete");
    assert!(rec.take().is_empty(), "the event was deleted without a real confirm");
}

#[gpui::test]
fn a_second_click_does_not_remove_an_account(cx: &mut TestAppContext) {
    let (_view, rec, cx) = open_with(cx, store_with_mail());
    click(cx, "account-settings-1");
    click(cx, "form-remove");
    second_click(cx, "form-remove");
    assert!(rec.take().is_empty());
}

#[gpui::test]
fn a_second_click_does_not_confirm_a_delete_for_good_or_of_a_folder(cx: &mut TestAppContext) {
    let (store, trash) = store_with_full_trash();
    let acc = store.list_accounts().unwrap()[0].id;
    store.upsert_folder(acc, "Bills", Some("/"), None).unwrap();
    let (view, rec, cx) = open_with(cx, store);
    open_folder(&view, cx, trash);
    click(cx, "message-0");
    rec.take();
    cx.simulate_keystrokes("delete");
    second_click(cx, "delete-question-yes");
    assert!(moves_and_deletes(&rec).is_empty());
    assert!(cx.debug_bounds("delete-question").is_some(), "still asked");
    cx.simulate_keystrokes("escape");

    right_click(cx, "folder-Bills");
    click(cx, "menu-delete-folder");
    second_click(cx, "folder-dialog-ok");
    assert!(asked(&view, cx).is_some() && rec.take().is_empty());
}

#[gpui::test]
fn a_double_click_on_a_junk_mark_moves_one_mail(cx: &mut TestAppContext) {
    let (store, _inbox, _archive, junk) = store_with_archive_and_junk();
    let (view, rec, cx) = open_with(cx, store);
    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    view.update(cx, |v, cx| {
        v.layout.columns.junk = true;
        cx.notify();
    });
    cx.run_until_parked();
    rec.take();
    double_click(cx, "junk-0");
    let moves = moves_and_deletes(&rec);
    assert!(matches!(&moves[..], [Command::Move { to, .. }] if *to == junk), "{moves:?}");
}

/// These buttons are clicked fast on purpose to clear mail after mail: every click counts.
#[gpui::test]
fn quick_repeat_clicks_above_the_mail_each_take_a_mail(cx: &mut TestAppContext) {
    for button in ["archive", "spam"] {
        let (store, ..) = store_with_archive_and_junk();
        let (view, rec, cx) = open_with(cx, store);
        cx.simulate_resize(gpui::size(px(1400.), px(800.)));
        click(cx, "message-0");
        rec.take();
        double_click(cx, button);
        let moves = moves_and_deletes(&rec);
        assert_eq!(moves.len(), 2, "{button}: {moves:?}");
        assert_eq!(view.read_with(cx, |v, _| v.state.messages.len()), 28, "{button}");
    }
}

#[gpui::test]
fn quick_repeat_clicks_on_delete_each_delete_a_mail(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    click(cx, "message-0");
    rec.take();
    double_click(cx, "delete");
    assert_eq!(view.read_with(cx, |v, _| v.state.messages.len()), 28);
    let sent = moves_and_deletes(&rec);
    assert!(matches!(&sent[..], [Command::Delete(ids)] if ids.len() == 1), "the last one can be undone: {sent:?}");
}

/// Delete for good still needs an answer of its own.
#[gpui::test]
fn a_double_click_on_delete_in_the_trash_only_asks(cx: &mut TestAppContext) {
    let (store, trash) = store_with_full_trash();
    let (view, rec, cx) = open_with(cx, store);
    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    open_folder(&view, cx, trash);
    click(cx, "message-0");
    rec.take();
    double_click(cx, "delete");
    assert!(moves_and_deletes(&rec).is_empty());
    assert!(cx.debug_bounds("delete-question").is_some(), "still asked");
}

#[gpui::test]
fn a_double_click_on_back_now_brings_back_one_mail(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (_view, _rec, cx) = open_with(cx, store.clone());
    click(cx, "message-0");
    cx.simulate_keystrokes("shift-down b");
    click(cx, "snooze-choice-1");
    assert_eq!(store.snoozed().unwrap().len(), 2);
    click(cx, "snoozed-button");
    double_click(cx, "snoozed-back-0");
    assert_eq!(store.snoozed().unwrap().len(), 1);
}

#[gpui::test]
fn a_double_click_on_a_cross_while_writing_removes_one_thing(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let files = [dir.path().join("a.txt"), dir.path().join("b.txt")];
    for file in &files {
        std::fs::write(file, "x").unwrap();
    }
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be, bert@example.be, cas@example.be");
    cx.simulate_keystrokes("tab");
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| c.add_files(files.clone(), cx));
    cx.run_until_parked();
    second_click(cx, "chip-to-0");
    second_click(cx, "compose-remove-file-0");
    let to = compose.read_with(cx, |c, cx| c.fields(cx).0);
    assert!(to.contains("anna@") && cx.debug_bounds("compose-file-1").is_some(), "{to}");
}

#[gpui::test]
fn a_second_click_on_a_cross_in_the_folder_list_or_search_panel_removes_nothing(cx: &mut TestAppContext) {
    let store = store_with_mail();
    store.save_search("Subject 2").unwrap();
    store.remember_search("Subject 3", 1).unwrap();
    let (view, _rec, cx) = open_with(cx, store.clone());
    second_click(cx, "saved-search-remove-0");
    assert_eq!(store.list_saved_searches().unwrap().len(), 1);
    view.read_with(cx, |v, _| assert_eq!(v.state.search, None, "and the row does not take the click"));
    cx.simulate_keystrokes("ctrl-e");
    cx.run_until_parked();
    second_click(cx, "search-recent-forget-0");
    assert_eq!(store.recent_searches().unwrap(), ["Subject 3"]);
}

#[gpui::test]
fn a_second_click_on_a_web_calendars_cross_removes_nothing(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    store.add_web_calendar(account, "https://holidays.example.org/be.ics", "Feestdagen").unwrap();
    let (view, rec, cx) = open_with(cx, store);
    view.update(cx, |v, cx| v.show_screen(Screen::Calendar, cx));
    cx.run_until_parked();
    rec.take();
    second_click(cx, "calendar-remove-0");
    assert!(rec.take().is_empty());
}

#[gpui::test]
fn a_second_click_does_not_delete_a_mail_rule(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let rule = rustle_domain::Rule {
        id: None,
        account,
        field: rustle_domain::RuleField::Subject,
        contains: "sale".into(),
        action: rustle_domain::RuleAction::MarkRead,
        enabled: true,
    };
    store.save_rule(&rule).unwrap();
    let (_view, _rec, cx) = open_with(cx, store.clone());
    right_click(cx, Box::leak(format!("account-{}", account.0).into_boxed_str()));
    click(cx, "menu-rules");
    second_click(cx, "rule-delete-0");
    assert_eq!(store.rules(account).unwrap().len(), 1);
}

#[gpui::test]
fn a_second_click_on_move_to_junk_in_a_warning_moves_nothing(cx: &mut TestAppContext) {
    let (store, ..) = store_with_archive_and_junk();
    let (view, rec, cx) = open_with(cx, store);
    let mail = b"From: Bank <help@bank.example>\r\nSubject: Urgent\r\n\
        Authentication-Results: mx.example.org; spf=fail smtp.mailfrom=evil.example; dkim=none; dmarc=fail header.from=bank.example\r\n\
        Content-Type: text/html\r\n\r\n<p><a href=\"https://bank-login.example/x\">www.bank.example</a></p>\r\n";
    open_first_with_body(&view, cx, mail);
    rec.take();
    second_click(cx, "scam-junk");
    assert!(moves_and_deletes(&rec).is_empty());
}

#[gpui::test]
fn a_second_click_does_not_dismiss_or_snooze_a_reminder(cx: &mut TestAppContext) {
    let store = crate::reminders::tests::store_with_dentist();
    cx.update(crate::notify::identify);
    let (view, _rec, cx) = open_with(cx, store.clone());
    view.update(cx, |v, cx| {
        v.fixed_now = Some(crate::reminders::tests::at(14, 9, 45));
        v.plan_reminders(cx);
        v.check_reminders(cx);
    });
    cx.run_until_parked();
    second_click(cx, "reminder-dismiss-0");
    second_click(cx, "reminder-snooze-0");
    assert!(cx.debug_bounds("reminder-0").is_some());
    assert!(store.reminders_done().unwrap().is_empty());
}

#[gpui::test]
fn a_second_click_does_not_send_an_outbox_mail(cx: &mut TestAppContext) {
    let (_view, rec, cx) = open_with(cx, store_with_outbox());
    click(cx, "outbox-button");
    rec.take();
    second_click(cx, "outbox-send-0");
    assert!(rec.take().is_empty(), "the row under the mouse can be the next mail");
}
