//! Security review, finding 11: an invitation's answer goes to the ORGANIZER
//! in the calendar text, which whoever sent the mail can set to any address.

use super::*;

#[gpui::test]
fn an_invitation_from_someone_else_than_the_organizer_asks_before_answering(cx: &mut TestAppContext) {
    // The mail is from anna@example.be; the calendar text names ann@example.org.
    let (view, rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, &invite_mail("REQUEST", ""));
    assert!(cx.debug_bounds("invite-organizer").is_some(), "the card says where an answer goes");
    assert!(cx.debug_bounds("invite-other-sender").is_some());
    rec.take();

    let accept = center(cx, "invite-accept");
    cx.simulate_click(accept, Modifiers::none());
    assert!(rec.take().is_empty(), "nothing is sent before the user agrees");
    assert!(cx.debug_bounds("invite-confirm").is_some());
    cx.simulate_click(accept, Modifiers::none());
    assert!(rec.take().is_empty(), "a second press (double-click) still only asks");

    // Review: a calendar change empties the card's cache; the click still asks.
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    view.update(cx, |v, _| v.invite_sees(&rustle_engine::Event::CalendarSynced { account, changed: true }));
    cx.simulate_click(accept, Modifiers::none());
    assert!(rec.take().is_empty(), "an emptied cache does not let the answer through");

    let cancel = center(cx, "invite-cancel");
    cx.simulate_click(cancel, Modifiers::none());
    assert!(cx.debug_bounds("invite-confirm").is_none());
    assert!(rec.take().is_empty());

    cx.simulate_click(accept, Modifiers::none());
    let confirm = center(cx, "invite-confirm");
    cx.simulate_click(confirm, Modifiers::none());
    match &rec.take()[..] {
        [Command::Send { draft, .. }, Command::WriteInviteAnswer { .. }] => {
            assert_eq!(draft.to, vec!["ann@example.org".to_string()])
        }
        other => panic!("expected the answer mail and the calendar change, got {other:?}"),
    }
}

#[gpui::test]
fn an_invitation_from_the_organizer_answers_at_once_and_shows_no_warning(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_invites());
    open_first_with_body(&view, cx, &invite_mail("REQUEST", ""));
    assert!(cx.debug_bounds("invite-organizer").is_some());
    assert!(cx.debug_bounds("invite-other-sender").is_none());
    rec.take();
    let accept = center(cx, "invite-accept");
    cx.simulate_click(accept, Modifiers::none());
    assert!(matches!(&rec.take()[..], [Command::Send { .. }, Command::WriteInviteAnswer { .. }]));
    assert!(cx.debug_bounds("invite-confirm").is_none());
}

/// Review: the sender was looked up only in the visible list, so a mail
/// folded into a conversation (or gone from the list) said "(unknown)".
#[gpui::test]
fn the_sender_is_found_when_the_mail_is_not_in_the_visible_list(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_invites());
    let id = open_first_with_body(&view, cx, &invite_mail("REQUEST", ""));
    assert!(cx.debug_bounds("invite-other-sender").is_none());
    view.update(cx, |v, cx| {
        v.state.messages.retain(|m| m.id != id);
        let ics = crate::invite::tests::invite_ics("REQUEST", "");
        let card = crate::invite::card(&ics, &v.calendar.read(cx).state.zone(), "me@telenet.be").unwrap();
        assert_eq!(v.other_sender(id, &card), None, "the organizer sent it");
        assert!(v.account_of_message(id).is_some());
    });
}

/// Review: a "Send anyway?" left open came back when the mail was opened again.
#[gpui::test]
fn an_unanswered_question_is_gone_after_opening_another_mail(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, &invite_mail("REQUEST", ""));
    let accept = center(cx, "invite-accept");
    cx.simulate_click(accept, Modifiers::none());
    assert!(cx.debug_bounds("invite-confirm").is_some());

    let other = center(cx, "message-1");
    cx.simulate_click(other, Modifiers::none());
    cx.run_until_parked();
    let first = center(cx, "message-0");
    cx.simulate_click(first, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("invite-card").is_some());
    assert!(cx.debug_bounds("invite-confirm").is_none(), "the old question does not come back");
    rec.take();
    let accept = center(cx, "invite-accept");
    cx.simulate_click(accept, Modifiers::none());
    assert!(rec.take().is_empty(), "the warning still asks first");
    assert!(cx.debug_bounds("invite-confirm").is_some());
}

/// Review: the question also came back after a view that shows no mail
/// (several selected, nothing selected) or another screen.
#[gpui::test]
fn an_unanswered_question_is_gone_after_a_view_without_the_mail(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, &invite_mail("REQUEST", ""));
    let accept = center(cx, "invite-accept");
    cx.simulate_click(accept, Modifiers::none());
    assert!(cx.debug_bounds("invite-confirm").is_some());
    let other = center(cx, "message-1");
    cx.simulate_click(other, Modifiers::control());
    cx.run_until_parked();
    assert!(cx.debug_bounds("invite-card").is_none(), "two mails selected: no mail shown");
    let first = center(cx, "message-0");
    cx.simulate_click(first, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("invite-card").is_some());
    assert!(cx.debug_bounds("invite-confirm").is_none(), "the old question does not come back");

    let accept = center(cx, "invite-accept");
    cx.simulate_click(accept, Modifiers::none());
    assert!(cx.debug_bounds("invite-confirm").is_some());
    view.update(cx, |v, cx| v.show_screen(Screen::Calendar, cx));
    cx.run_until_parked();
    view.update(cx, |v, cx| v.show_screen(Screen::Mail, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("invite-card").is_some());
    assert!(cx.debug_bounds("invite-confirm").is_none(), "another screen also drops it");
}
