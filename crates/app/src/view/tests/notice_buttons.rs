//! Buttons on the new-mail notice (Thunderbird comparison, Dec 2026).

use super::*;
use crate::notify::{ACTION_DELETE, ACTION_READ};

fn press(view: &Entity<MailView>, tag: &str, button: &str, cx: &mut VisualTestContext) {
    cx.update(|window, cx| view.update(cx, |v, cx| v.open_from_notice(tag, Some(button), window, cx)));
    cx.run_until_parked();
}

#[gpui::test]
fn mark_as_read_on_the_notice_marks_every_mail_it_names(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    rec.take();
    let more = vec![deliver_new(&store, 31, "Anna", "Lunch?"), deliver_new(&store, 32, "Shop", "Your order")];
    let ids: Vec<MessageId> = more.iter().map(|m| m.message).collect();
    rec.events.try_send(Event::NewMail { account, mail: more }).unwrap();
    cx.run_until_parked();
    let shown = cx.shown_system_notifications();
    let buttons: Vec<String> = shown[0].actions.iter().map(|a| a.id.to_string()).collect();
    assert_eq!(buttons.len(), 1, "two mails: no Delete");
    assert!(buttons[0].starts_with(ACTION_READ));
    let tag = shown[0].tag.to_string();

    press(&view, &tag, &buttons[0], cx);
    let sent = rec.take();
    assert!(
        sent.iter().any(
            |c| matches!(c, Command::SetFlagsMany { messages, change } if *messages == ids && change.seen == Some(true))
        ),
        "{sent:?}"
    );
    // The notice's buttons work once.
    press(&view, &tag, &buttons[0], cx);
    assert!(rec.take().is_empty());
}

/// Review finding: a press on a notice that a newer one of the same account just replaced
/// must not act on the newer mail, which the user never saw.
#[gpui::test]
fn a_press_on_a_replaced_notice_does_nothing(cx: &mut TestAppContext) {
    let store = store_with_mail_and_trash();
    let account = store.list_accounts().unwrap()[0].id;
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    rec.take();
    let first = deliver_new(&store, 31, "Bart", "Quote");
    rec.events.try_send(Event::NewMail { account, mail: vec![first] }).unwrap();
    cx.run_until_parked();
    let old = cx.shown_system_notifications()[0].clone();
    let second = deliver_new(&store, 32, "Anna", "Private");
    rec.events.try_send(Event::NewMail { account, mail: vec![second.clone()] }).unwrap();
    cx.run_until_parked();
    let new = cx.shown_system_notifications()[1].clone();
    assert_ne!(old.tag, new.tag, "body clicks must distinguish successive notices");
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    cx.update(|window, cx| view.update(cx, |v, cx| v.open_from_notice(&old.tag, None, window, cx)));
    view.read_with(cx, |v, _| {
        assert_ne!(v.state.selected().map(|m| m.id), Some(second.message));
        assert!(v.noticed.contains_key(new.tag.as_ref()));
    });

    let old_delete = old.actions.iter().find(|a| a.id.starts_with(ACTION_DELETE)).unwrap().id.to_string();
    press(&view, old.tag.as_ref(), &old_delete, cx);
    assert!(rec.take().is_empty(), "nothing is deleted");
    view.read_with(cx, |v, _| assert!(v.notice_mail.contains_key(new.tag.as_ref()), "the new notice still works"));
    cx.update(|window, cx| view.update(cx, |v, cx| v.open_from_notice(&new.tag, None, window, cx)));
    view.read_with(cx, |v, _| assert_eq!(v.state.selected().map(|m| m.id), Some(second.message)));
}

#[gpui::test]
fn delete_on_the_notice_moves_that_one_mail_to_trash(cx: &mut TestAppContext) {
    let store = store_with_mail_and_trash();
    let account = store.list_accounts().unwrap()[0].id;
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    rec.take();
    let mail = deliver_new(&store, 31, "Bart", "Quote");
    rec.events.try_send(Event::NewMail { account, mail: vec![mail.clone()] }).unwrap();
    cx.run_until_parked();
    let shown = cx.shown_system_notifications();
    let buttons: Vec<String> = shown[0].actions.iter().map(|a| a.id.to_string()).collect();
    assert!(buttons[0].starts_with(ACTION_READ) && buttons[1].starts_with(ACTION_DELETE), "{buttons:?}");

    press(&view, shown[0].tag.as_ref(), &buttons[1], cx);
    assert!(rec.take().contains(&Command::Delete(vec![mail.message])));
    view.read_with(cx, |v, _| assert!(v.state.messages.iter().all(|m| m.id != mail.message)));
}

#[gpui::test]
fn a_single_visible_message_without_trash_has_no_delete(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    cx.update(crate::notify::identify);
    let (_view, rec, cx) = open_with(cx, store.clone());
    let mail = deliver_new(&store, 31, "Bart", "Quote");
    rec.events.try_send(Event::NewMail { account, mail: vec![mail] }).unwrap();
    cx.run_until_parked();
    let shown = cx.shown_system_notifications();
    assert_eq!(shown[0].title.as_ref(), "Bart");
    assert_eq!(shown[0].actions.len(), 1);
    assert!(shown[0].actions[0].id.starts_with(ACTION_READ));
}

/// With hidden details the user can't see which mail it is, so there is no Delete.
#[gpui::test]
fn a_notice_without_details_has_no_delete(cx: &mut TestAppContext) {
    let store = store_with_mail_and_trash();
    let account = store.list_accounts().unwrap()[0].id;
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    view.update(cx, |v, cx| {
        let settings = Settings { notice_details: crate::settings::NoticeDetails::Hide, ..v.settings.clone() };
        v.apply_settings(settings, cx);
    });
    let mail = deliver_new(&store, 31, "Bart", "Quote");
    rec.events.try_send(Event::NewMail { account, mail: vec![mail] }).unwrap();
    cx.run_until_parked();
    let shown = cx.shown_system_notifications();
    assert_eq!(shown[0].actions.len(), 1);
    assert!(shown[0].actions[0].id.starts_with(ACTION_READ));
}

#[gpui::test]
fn deleting_open_mail_from_a_notice_opens_the_new_selection_immediately(cx: &mut TestAppContext) {
    let store = store_with_mail_and_trash();
    let account = store.list_accounts().unwrap()[0].id;
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    let mail = deliver_new(&store, 31, "Bart", "Quote");
    rec.events.try_send(Event::NewMail { account, mail: vec![mail.clone()] }).unwrap();
    cx.run_until_parked();
    let shown = cx.shown_system_notifications();
    let notice = &shown[0];
    let button = notice.actions.iter().find(|a| a.id.starts_with(ACTION_DELETE)).unwrap();
    view.update(cx, |v, cx| {
        v.state.reload();
        v.state.select_message(0);
        v.after_selection(Some(0), cx);
        assert_eq!(v.state.selected().unwrap().id, mail.message);
        let next = v.state.messages[1].id;
        rec.take();
        assert!(v.mail_notice_button(notice.tag.as_ref(), Some(button.id.as_ref()), cx));
        assert_eq!(v.state.selected().unwrap().id, next);
        assert_eq!(v.state.body, BodyView::Loading(next));
        assert_eq!(rec.take(), vec![Command::Delete(vec![mail.message]), Command::FetchBody(next)]);
    });
}
