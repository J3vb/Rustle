//! A double-click is one decision. Its second click must not answer "click again"
//! (APPFLOWS-1).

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
