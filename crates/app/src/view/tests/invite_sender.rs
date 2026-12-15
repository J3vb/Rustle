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
        [Command::Send { draft, .. }] => assert_eq!(draft.to, vec!["ann@example.org".to_string()]),
        other => panic!("expected one Send, got {other:?}"),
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
    assert!(matches!(&rec.take()[..], [Command::Send { .. }]));
    assert!(cx.debug_bounds("invite-confirm").is_none());
}
