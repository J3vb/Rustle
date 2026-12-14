//! Security review, Dec 2026 (finding 12): notices can hide who wrote and what about.

use super::*;
use crate::settings::NoticeDetails;

#[gpui::test]
fn hidden_details_leave_sender_subject_and_account_out_of_the_notice(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    view.update(cx, |v, cx| {
        let settings = Settings { notice_details: NoticeDetails::Hide, ..v.settings.clone() };
        v.apply_settings(settings, cx);
    });

    let mail = deliver_new(&store, 31, "Bart", "Quote for the new shelves");
    rec.events.try_send(Event::NewMail { account, mail: vec![mail.clone()] }).unwrap();
    cx.run_until_parked();
    let shown = cx.shown_system_notifications();
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(shown[0].title.as_ref(), "New mail");
    let text = format!("{}{}", shown[0].title, shown[0].body);
    assert!(!text.contains("Bart") && !text.contains("Quote") && !text.contains('@'), "{text}");

    // A click on it still opens the mail.
    let tag = shown[0].tag.to_string();
    cx.update(|window, cx| view.update(cx, |v, cx| v.open_from_notice(&tag, None, window, cx)));
    view.read_with(cx, |v, _| assert_eq!(v.state.selected().map(|m| m.id), Some(mail.message)));
}

#[gpui::test]
fn without_an_unlock_password_the_standard_choice_shows_details(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    view.read_with(cx, |v, _| assert_eq!(v.settings.notice_details, NoticeDetails::HideWhenLocked));
    let mail = deliver_new(&store, 31, "Bart", "Quote for the new shelves");
    rec.events.try_send(Event::NewMail { account, mail: vec![mail] }).unwrap();
    cx.run_until_parked();
    assert_eq!(cx.shown_system_notifications()[0].title.as_ref(), "Bart");
}
