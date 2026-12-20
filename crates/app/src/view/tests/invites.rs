//! Meeting invitations in a mail: the card, answers, changed and cancelled meetings.

use super::*;

const MEETING: &str = "meet-1@example.org";

#[gpui::test]
fn the_invited_alias_is_the_attendee_and_the_sender(cx: &mut TestAppContext) {
    let store = store_with_invites();
    let account = store.list_accounts().unwrap()[0].id;
    let alias = rustle_domain::Address { name: Some("Jo".into()), email: "jo@example.org".into() };
    store.set_aliases(account, std::slice::from_ref(&alias)).unwrap();
    store.set_invite_answer(account, MEETING, 1, "declined", 1).unwrap();
    let (view, rec, cx) = open_with(cx, store.clone());
    open_first_with_body(&view, cx, &invite_mail("REQUEST", ""));
    rec.take();
    let accept = center(cx, "invite-accept");
    cx.simulate_click(accept, Modifiers::none());
    let commands = rec.take();
    let [Command::WriteInviteAnswer { draft, .. }] = commands.as_slice() else { panic!("no reply") };
    assert!(cx.debug_bounds("invite-decline-chosen").is_none(), "primary address declined, alias has not");
    let key = rustle_storage::InviteAnswer::key_for(MEETING, Some(&alias));
    store.set_invite_answer(account, &key, 1, "accepted", 2).unwrap();
    rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(1) }).unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("invite-accept-chosen").is_some());
    assert_eq!(draft.from.as_ref(), Some(&alias));
    assert!(draft.calendar.as_ref().unwrap().ics.contains("mailto:jo@example.org"));
}

#[gpui::test]
fn copies_of_one_invitation_use_their_own_to_address_and_queue_both_replies(cx: &mut TestAppContext) {
    check_invited_copies(cx, false);
}

#[gpui::test]
fn an_invited_alias_only_in_cc_keeps_its_own_reply_and_queue_entry(cx: &mut TestAppContext) {
    check_invited_copies(cx, true);
}

fn check_invited_copies(cx: &mut TestAppContext, alias_in_cc: bool) {
    let store = Store::open_in_memory().unwrap();
    let account = store.insert_account(&preset(Provider::Telenet, "me@telenet.be", "Me")).unwrap();
    let inbox = store.upsert_folder(account, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let alias = Address { name: Some("Jo".into()), email: "jo@example.org".into() };
    store.set_aliases(account, std::slice::from_ref(&alias)).unwrap();
    let mut messages = store_headers(2);
    let recipient = if alias_in_cc { "other@example.org" } else { "JO@example.org" };
    for (mail, to) in messages.iter_mut().zip([recipient, "me@telenet.be"]) {
        mail.from = Some(Address { name: None, email: "ann@example.org".into() });
        mail.to = vec![Address { name: None, email: to.into() }];
    }
    store.upsert_messages(inbox, &messages).unwrap();
    let (view, rec, cx) = open_with(cx, store.clone());
    let raw = invite_mail("REQUEST", "ATTENDEE:mailto:me@telenet.be\r\n");
    let copied = [b"Cc: Jo <JO@example.org>\r\n".as_slice(), &raw].concat();
    view.read_with(cx, |v, _| {
        for mail in &v.state.messages {
            let cc = alias_in_cc && mail.to[0].email == recipient;
            store.save_body(mail.id, if cc { &copied } else { &raw }).unwrap();
        }
    });
    let copies = [("message-0", "invite-accept", None), ("message-1", "invite-decline", Some(&alias))];
    for (row, button, from) in copies {
        click(cx, row);
        assert!(cx.debug_bounds("invite-accept-chosen").is_none());
        rec.take();
        click(cx, button);
        let commands = rec.take();
        let [Command::WriteInviteAnswer { answer, draft, .. }] = commands.as_slice() else { panic!("no reply") };
        assert_eq!(draft.from.as_ref(), from);
        let choice = rustle_storage::InviteAnswer { answer: answer.as_str().into(), sequence: 1, answered_at: 1 };
        let id = store.queue_invite_answer(account, draft, MEETING, &choice).unwrap().unwrap();
        rec.events.try_send(Event::SendQueued { account, id }).unwrap();
        cx.run_until_parked();
    }
    assert_eq!(store.outbox_list().unwrap().len(), 2);
    assert!(cx.debug_bounds("invite-decline-chosen").is_some());
    click(cx, "message-0");
    assert!(cx.debug_bounds("invite-accept-chosen").is_some());
}

/// Review: "Meeting invites: the .ics in a mail is only an attachment."
#[gpui::test]
fn an_invitation_in_a_mail_shows_a_card_and_accept_sends_the_answer(cx: &mut TestAppContext) {
    use rustle_calendar::Answer;
    let store = store_with_invites();
    let account = store.list_accounts().unwrap()[0].id;
    let (view, rec, cx) = open_with(cx, store.clone());
    let id = open_first_with_body(&view, cx, &invite_mail("REQUEST", ""));
    for part in ["invite-card", "invite-accept", "invite-maybe", "invite-decline", "invite-answer"] {
        assert!(cx.debug_bounds(part).is_some(), "{part} not drawn");
    }
    assert!(cx.debug_bounds("invite-accept-chosen").is_none(), "nothing answered yet");
    assert!(cx.debug_bounds("invite-show").is_none(), "it is not in a calendar of this account");
    rec.take();

    let accept = center(cx, "invite-accept");
    cx.simulate_click(accept, Modifiers::none());
    match &rec.take()[..] {
        [Command::WriteInviteAnswer { account: from, invite, answer: Answer::Accept, draft }] => {
            assert_eq!(*from, account);
            assert!(invite.contains("METHOD:REQUEST") && invite.contains("UID:meet-1@example.org"));
            assert_eq!(draft.to, vec!["ann@example.org".to_string()]);
            assert_eq!(draft.subject, "Accepted: Budget, round 2");
            assert_eq!(draft.replying_to, Some(id));
            let part = draft.calendar.as_ref().expect("the calendar answer rides along");
            assert_eq!(part.method, "REPLY");
            assert!(part.ics.contains("ATTENDEE;PARTSTAT=ACCEPTED;CN=\"Me\":mailto:me@telenet.be"), "{}", part.ics);
        }
        other => panic!("expected a single reply command, got {other:?}"),
    }
    assert!(cx.debug_bounds("invite-accept-chosen").is_none());
    assert_eq!(store.invite_answer(account, MEETING).unwrap(), None, "still waiting for the Outbox");
    store.set_invite_answer(account, MEETING, 1, "accepted", 1).unwrap();

    // Changed your mind (once the first answer is in the Outbox): the new answer is sent
    // and replaces the old one.
    rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(1) }).unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("invite-accept-chosen").is_some());
    let decline = center(cx, "invite-decline");
    cx.simulate_click(decline, Modifiers::none());
    match &rec.take()[..] {
        [Command::WriteInviteAnswer { answer: Answer::Decline, draft, .. }] => {
            assert_eq!(draft.subject, "Declined: Budget, round 2");
            assert!(draft.calendar.as_ref().unwrap().ics.contains("PARTSTAT=DECLINED"));
        }
        other => panic!("expected one Send, got {other:?}"),
    }
    assert!(cx.debug_bounds("invite-accept-chosen").is_some());
    store.set_invite_answer(account, MEETING, 1, "declined", 2).unwrap();
    rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(2) }).unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("invite-accept-chosen").is_none());
    assert!(cx.debug_bounds("invite-decline-chosen").is_some());

    // The calendar part failed: the user hears the mail went, the calendar did not change.
    rec.events
        .try_send(Event::InviteAnswerNotWritten { error: "server said 500".into(), needs_sign_in: false })
        .unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        let note = "Your answer was sent. Check your calendar (server said 500).";
        assert_eq!(v.state.status, Status::Error(note.into()))
    });

    // In the outbox an answer can be sent now or deleted, but not opened in the writing
    // window: that would lose the calendar part. It is changed with the buttons on the card.
    let waiting = view.read_with(cx, |v, _| {
        let draft = rustle_domain::OutgoingDraft {
            to: vec!["ann@example.org".into()],
            subject: "Accepted: Budget, round 2".into(),
            calendar: Some(rustle_domain::CalendarPart { method: "REPLY".into(), ics: "BEGIN:VCALENDAR".into() }),
            ..Default::default()
        };
        v.state.store().outbox_add(account, &draft, None).unwrap()
    });
    rec.events.try_send(Event::SendQueued { account, id: waiting }).unwrap();
    cx.run_until_parked();
    let outbox = center(cx, "outbox-button");
    cx.simulate_click(outbox, Modifiers::none());
    assert!(cx.debug_bounds("outbox-send-0").is_some() && cx.debug_bounds("outbox-delete-0").is_some());
    assert!(cx.debug_bounds("outbox-edit-0").is_none());
    cx.simulate_click(outbox, Modifiers::none());

    // Another mail has no card; coming back, the answer is still shown.
    let other = center(cx, "message-1");
    cx.simulate_click(other, Modifiers::none());
    assert!(cx.debug_bounds("invite-card").is_none());
    let first = center(cx, "message-0");
    cx.simulate_click(first, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("invite-decline-chosen").is_some());
    let shown = view.read_with(cx, |v, _| v.invite_shown.borrow().clone().unwrap().1.unwrap());
    assert_eq!(shown.answered, Some((Answer::Decline, 1)));
    assert_eq!(shown.card.headline, "Invitation from Ann Peeters");
}

#[gpui::test]
fn deleting_an_offline_reply_refreshes_the_open_invitation(cx: &mut TestAppContext) {
    let store = store_with_invites();
    let account = store.list_accounts().unwrap()[0].id;
    let (view, rec, cx) = open_with(cx, store.clone());
    open_first_with_body(&view, cx, &invite_mail("REQUEST", ""));
    rec.take();
    click(cx, "invite-accept");
    let commands = rec.take();
    let [Command::WriteInviteAnswer { invite, draft, .. }] = commands.as_slice() else { panic!("no reply") };
    let choice = rustle_storage::InviteAnswer { answer: "accepted".into(), sequence: 1, answered_at: 20 };
    let calendar = Some((invite.as_str(), "me@telenet.be"));
    let id = store.queue_invite_reply(account, draft, MEETING, &choice, calendar).unwrap().unwrap();
    rec.events.try_send(Event::SendQueued { account, id }).unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("invite-accept-chosen").is_some());
    view.read_with(cx, |v, _| assert!(v.invite_shown.borrow().as_ref().unwrap().1.as_ref().unwrap().pending));
    click(cx, "outbox-button");
    click(cx, "outbox-delete-0");
    click(cx, "outbox-delete-0");
    assert!(cx.debug_bounds("invite-accept").is_some());
    assert!(cx.debug_bounds("invite-accept-chosen").is_none());
    assert_eq!(store.invite_answer(account, MEETING).unwrap(), None);
    view.read_with(cx, |v, _| {
        let note = "Reply removed. Rustle did not update your calendar for this answer.";
        assert_eq!(v.state.status, Status::Ok(note.into()))
    });
}

#[gpui::test]
fn deleting_an_offline_answer_clears_the_receipt_in_its_reader(cx: &mut TestAppContext) {
    let store = store_with_invites();
    let account = store.list_accounts().unwrap()[0].id;
    let (view, rec, cx) = open_with(cx, store.clone());
    open_first_with_body(&view, cx, &invite_mail("REQUEST", ""));
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (_, reader, own) = &mut windows[0];
    rec.take();
    click(own, "invite-accept");
    let commands = rec.take();
    let [Command::WriteInviteAnswer { draft, .. }] = commands.as_slice() else { panic!("no reply") };
    let choice = rustle_storage::InviteAnswer { answer: "accepted".into(), sequence: 1, answered_at: 20 };
    let id = store.queue_invite_answer(account, draft, MEETING, &choice).unwrap().unwrap();
    rec.events.try_send(Event::SendQueued { account, id }).unwrap();
    cx.run_until_parked();
    reader.read_with(own, |r, _| assert_eq!(r.state.status, Status::Ok("Your answer was queued.".into())));
    click(cx, "outbox-button");
    click(cx, "outbox-delete-0");
    click(cx, "outbox-delete-0");
    reader.read_with(own, |r, _| assert_eq!(r.state.status, Status::Idle));
    // A reply queued before deferred writes were introduced may already have changed the calendar.
    view.read_with(cx, |v, _| {
        let note = "Reply removed. Check your calendar. An earlier version may already have updated it.";
        assert_eq!(v.state.status, Status::Ok(note.into()))
    });
    assert!(own.debug_bounds("invite-accept").is_some());
}

#[gpui::test]
fn a_changed_meeting_asks_again_and_cancelled_or_answer_mails_have_no_buttons(cx: &mut TestAppContext) {
    let store = store_with_invites();
    let account = store.list_accounts().unwrap()[0].id;
    store.set_invite_answer(account, MEETING, 1, "accepted", 100).unwrap();
    let (view, _rec, cx) = open_with(cx, store.clone());

    // The organizer moved the meeting (a higher SEQUENCE): the old yes no longer counts.
    open_first_with_body(&view, cx, &invite_mail("REQUEST", "SEQUENCE:2\r\n"));
    assert!(cx.debug_bounds("invite-accept").is_some());
    assert!(cx.debug_bounds("invite-accept-chosen").is_none());

    let open_other = |view: &Entity<MailView>, cx: &mut VisualTestContext, row: &'static str, raw: &[u8]| {
        let ix: usize = row.trim_start_matches("message-").parse().unwrap();
        let id = view.read_with(cx, |v, _| v.state.messages[ix].id);
        view.read_with(cx, |v, _| v.state.store().save_body(id, raw).unwrap());
        let at = center(cx, row);
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
    };
    // The same version as answered: the yes is shown.
    open_other(&view, cx, "message-1", &invite_mail("REQUEST", ""));
    assert!(cx.debug_bounds("invite-accept-chosen").is_some());

    open_other(&view, cx, "message-2", &invite_mail("CANCEL", "STATUS:CANCELLED\r\n"));
    assert!(cx.debug_bounds("invite-card").is_some(), "the card says it was cancelled");
    assert!(cx.debug_bounds("invite-accept").is_none(), "nothing to answer");

    // Somebody's answer to a meeting of yours: no buttons, but the day can be shown.
    open_other(&view, cx, "message-3", &invite_mail("REPLY", ""));
    assert!(cx.debug_bounds("invite-card").is_some());
    assert!(cx.debug_bounds("invite-accept").is_none());
    let headline = view.read_with(cx, |v, _| v.invite_shown.borrow().clone().unwrap().1.unwrap().card.headline);
    assert_eq!(headline, "Jo has not decided yet");
    let show = center(cx, "invite-show");
    cx.simulate_click(show, Modifiers::none());
    assert_eq!(view.read_with(cx, |v, _| v.screen), Screen::Calendar);
}

#[gpui::test]
fn a_meeting_that_is_in_the_calendar_can_be_shown_from_the_mail(cx: &mut TestAppContext) {
    let store = store_with_invites();
    let account = store.list_accounts().unwrap()[0].id;
    let (view, rec, cx) = open_with(cx, store.clone());
    open_first_with_body(&view, cx, &invite_mail("REQUEST", ""));
    assert!(cx.debug_bounds("invite-show").is_none());

    // The mail server put the meeting in the calendar; the next sync brings it in.
    let cal = store.upsert_calendar(account, "https://x/cal/", "Work", None).unwrap();
    let ics = crate::invite::tests::invite_ics("REQUEST", "").replace("METHOD:REQUEST\r\n", "");
    store.upsert_calendar_object(cal, "https://x/cal/1.ics", "e", &ics).unwrap();
    let written = rustle_engine::calendar::AnswerWritten::Added;
    rec.events.try_send(Event::InviteAnswerWritten { account, written }).unwrap();
    rec.events.try_send(Event::CalendarSynced { account, changed: false }).unwrap();
    cx.run_until_parked();
    let show = center(cx, "invite-show");
    cx.simulate_click(show, Modifiers::none());
    view.read_with(cx, |v, cx| {
        assert_eq!(v.screen, Screen::Calendar);
        let day = v.invite_shown.borrow().clone().unwrap().1.unwrap().card.day.unwrap();
        assert_eq!(v.calendar.read(cx).state.selected, day);
        assert_eq!(v.calendar.read(cx).state.day(day).len(), 1, "the meeting is listed on that day");
    });
}

#[gpui::test]
fn outlook_event_matches_its_invitation_by_ical_uid_in_the_open_reader(cx: &mut TestAppContext) {
    let store = store_with_invites();
    let account = store.list_accounts().unwrap()[0].id;
    let (view, rec, cx) = open_with(cx, store.clone());
    open_first_with_body(&view, cx, &invite_mail("REQUEST", ""));
    assert!(cx.debug_bounds("invite-show").is_none());
    let cal = store.upsert_calendar(account, "https://graph.example.org/calendar/", "Work", None).unwrap();
    let event = serde_json::json!({
        "id": "AAMk1=", "iCalUId": "meet-1@example.org", "changeKey": "ck", "subject": "Budget, round 2",
        "start": {"dateTime": "2026-12-14T09:00:00", "timeZone": "UTC"},
        "end": {"dateTime": "2026-12-14T10:00:00", "timeZone": "UTC"}
    });
    let ics = rustle_protocol::graph::event_to_ics(&event).unwrap();
    store.upsert_calendar_object(cal, "https://graph.example.org/events/AAMk1=", "ck", &ics).unwrap();
    assert!(!store.calendar_has_uid(account, "AAMk1=").unwrap());
    assert!(store.calendar_has_uid(account, "meet-1@example.org").unwrap());
    rec.events.try_send(Event::CalendarSynced { account, changed: true }).unwrap();
    cx.run_until_parked();
    let show = center(cx, "invite-show");
    cx.simulate_click(show, Modifiers::none());
    view.read_with(cx, |v, cx| {
        assert_eq!(v.screen, Screen::Calendar);
        let day = v.invite_shown.borrow().clone().unwrap().1.unwrap().card.day.unwrap();
        assert_eq!(v.calendar.read(cx).state.day(day).len(), 1);
    });
}
