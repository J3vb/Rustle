//! Queued and delivered calendar replies, including distinct guest addresses.

use super::*;

#[tokio::test]
async fn an_accept_checks_every_calendar_with_the_same_uid_for_the_invited_guest() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::{AnswerWritten, event_url, write_invite_answer};

    const PERSONAL: &str = "https://dav.example.org/cal/me/personal/";
    let uid = "shared";
    let request = invite(uid);
    let stored = request.replace("METHOD:REQUEST\r\n", "");
    let other = event_url(WORK, uid);
    let target = event_url(PERSONAL, uid);
    for different in [ics(uid, "Different meeting"), stored.replace("me@example.org", "other@example.org")] {
        let s = setup();
        s.server.serve_calendars(HOME);
        s.server.add_calendar(WORK, "Work");
        s.server.put_event(WORK, &other, &different);
        s.sync_at(1000).await.unwrap(); // Give Work the lower id.
        s.server.add_calendar(PERSONAL, "Personal");
        s.server.put_event(PERSONAL, &target, &stored);
        s.sync_at(1100).await.unwrap();

        let result = write_invite_answer(&s.store, &s.server, s.creds.as_ref(), s.account.id, &request, Answer::Accept);
        assert_eq!(result.await.unwrap(), AnswerWritten::Updated);
        assert_eq!(s.server.event_file(WORK, &other), Some(different));
        assert!(s.server.event_file(PERSONAL, &target).unwrap().contains("PARTSTAT=ACCEPTED"));
        assert_eq!(s.server.calendar_writes(), 1);
    }
}

#[tokio::test]
async fn an_unusable_uid_match_never_adds_another_meeting() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::{AnswerWritten, write_invite_answer};

    let s = setup();
    let request = invite("shared");
    let other = ics("shared", "Different meeting");
    let another_guest = request.replace("METHOD:REQUEST\r\n", "").replace("me@example.org", "other@example.org");
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.server.put_event(WORK, &format!("{WORK}a.ics"), &other);
    let accept = || write_invite_answer(&s.store, &s.server, s.creds.as_ref(), s.account.id, &request, Answer::Accept);
    s.sync_at(1000).await.unwrap();
    assert_eq!(accept().await.unwrap(), AnswerWritten::NotMatching);

    s.server.put_event(WORK, &format!("{WORK}b.ics"), &another_guest);
    s.sync_at(1100).await.unwrap();
    assert_eq!(accept().await.unwrap(), AnswerWritten::Skipped);
    assert_eq!(s.server.calendar_writes(), 0);
}

#[tokio::test]
async fn an_alias_answer_leaves_the_primary_guest_line_alone() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::{AnswerWritten, write_invite_answer};
    let s = setup();
    let alias = rustle_domain::Address { name: None, email: "other@example.org".into() };
    s.store.set_aliases(s.account.id, &[alias]).unwrap();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    let file = "https://dav.example.org/cal/me/work/both.ics";
    let request = invite("both").replace("mailto:me@example.org", "mailto:other@example.org");
    let primary = "ATTENDEE;PARTSTAT=ACCEPTED:mailto:me@example.org";
    let stored = request.replace("METHOD:REQUEST\r\n", "");
    let stored = stored.replace("BEGIN:VALARM", &format!("{primary}\r\nBEGIN:VALARM"));
    s.server.put_event(WORK, file, &stored);
    s.sync_at(1000).await.unwrap();
    let done = write_invite_answer(&s.store, &s.server, s.creds.as_ref(), s.account.id, &request, Answer::Decline)
        .await
        .unwrap();
    assert_eq!(done, AnswerWritten::Updated);
    let updated = s.server.event_file(WORK, file).unwrap();
    assert!(updated.contains(primary));
    assert!(updated.contains("PARTSTAT=DECLINED:mailto:other@example.org"));
}

#[test]
fn a_reply_queued_from_the_alias_updates_only_that_guest_when_both_are_invited() {
    use rustle_calendar::{Answer, Person, read_invite, reply_ics};
    use rustle_domain::{Address, CalendarPart, OutgoingDraft};
    use rustle_engine::calendar::AnswerWritten;

    let s = setup();
    let account = s.account.id;
    let alias = Address { name: None, email: "other@example.org".into() };
    s.store.set_aliases(account, std::slice::from_ref(&alias)).unwrap();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    let file = "https://dav.example.org/cal/me/work/both.ics";
    let primary = "ATTENDEE;PARTSTAT=ACCEPTED:mailto:me@example.org";
    let invite = invite("both").replace("mailto:me@example.org", &format!("mailto:other@example.org\r\n{primary}"));
    s.server.put_event(WORK, file, &invite.replace("METHOD:REQUEST\r\n", ""));
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    rt.block_on(s.sync_at(1000));

    let handle = calendar_engine(&s);
    let me = Person { name: "Other".into(), email: alias.email.clone() };
    let answer = Answer::Decline;
    let ics = reply_ics(&read_invite(&invite).unwrap().event, &me, answer, chrono::Utc::now());
    let draft = OutgoingDraft {
        from: Some(alias),
        to: vec!["ann@example.org".into()],
        calendar: Some(CalendarPart { method: "REPLY".into(), ics }),
        send_at: Some(chrono::Utc::now().timestamp_millis() + 60_000),
        ..Default::default()
    };
    handle.send(Command::WriteInviteAnswer { account, draft: Box::new(draft), invite, answer });
    let next = || {
        rt.block_on(async { tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await })
            .expect("event in time")
            .unwrap()
    };
    let Event::SendQueued { id, .. } = next() else { panic!("reply not queued") };
    handle.shutdown();
    assert_eq!(s.server.calendar_writes(), 0);
    assert!(s.server.sent().is_empty());

    assert!(s.store.outbox_retry_now(id).unwrap());
    let handle = calendar_engine(&s);
    let result = rt.block_on(calendar_result(&handle));
    assert_eq!(result, Event::InviteAnswerWritten { account, written: AnswerWritten::Updated });
    handle.shutdown();
    assert_eq!(s.server.sent().len(), 1);
    assert_eq!(s.server.calendar_writes(), 1);

    let updated = s.server.event_file(WORK, file).unwrap();
    assert!(updated.contains(primary));
    assert!(updated.contains("PARTSTAT=DECLINED:mailto:other@example.org"));
}

#[test]
fn deleting_a_queued_reply_while_sync_is_blocked_prevents_the_calendar_write() {
    use rustle_calendar::{Answer, Person, read_invite, reply_ics};
    use rustle_domain::{CalendarPart, OutgoingDraft};

    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    let (started, wait) = std::sync::mpsc::channel();
    let (release, blocked) = std::sync::mpsc::channel();
    s.server.during_calendar_list(move || {
        started.send(()).unwrap();
        let _ = blocked.recv_timeout(Duration::from_secs(10));
    });
    let handle = calendar_engine(&s);
    let account = s.account.id;
    handle.send(Command::SyncAccount(account));
    wait.recv_timeout(Duration::from_secs(5)).unwrap();
    let invite = invite("cancelled");
    let me = Person { name: "Me".into(), email: "me@example.org".into() };
    let answer = Answer::Accept;
    let ics = reply_ics(&read_invite(&invite).unwrap().event, &me, answer, chrono::Utc::now());
    let draft = OutgoingDraft {
        to: vec!["ann@example.org".into()],
        calendar: Some(CalendarPart { method: "REPLY".into(), ics }),
        send_at: Some(chrono::Utc::now().timestamp_millis() + 60_000),
        ..Default::default()
    };
    handle.send(Command::WriteInviteAnswer { account, draft: Box::new(draft), invite, answer });
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    let id = rt.block_on(async {
        let queued = async {
            loop {
                if let Event::SendQueued { id, .. } = handle.events.recv().await.unwrap() {
                    break id;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(5), queued).await.expect("queued while sync is blocked")
    });
    assert!(s.store.outbox_take(id).unwrap().is_some());
    assert_eq!(s.store.invite_answer(account, &answer_key("cancelled")).unwrap(), None);
    release.send(()).unwrap();
    handle.shutdown();
    assert_eq!(s.server.calendar_writes(), 0);
}

async fn next_event(handle: &rustle_engine::EngineHandle) -> Event {
    tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.expect("event in time").unwrap()
}

async fn calendar_result(handle: &rustle_engine::EngineHandle) -> Event {
    loop {
        match next_event(handle).await {
            Event::OutboxChanged | Event::MessageSent { .. } => {}
            other => return other,
        }
    }
}

async fn queue(
    s: &Setup,
    handle: &rustle_engine::EngineHandle,
    uid: &str,
    answer: rustle_calendar::Answer,
) -> rustle_domain::OutboxId {
    queue_invite(s, handle, invite(uid), answer).await
}

/// Queue the answer to this invitation, addressed to its organizer.
async fn queue_invite(
    s: &Setup,
    handle: &rustle_engine::EngineHandle,
    invite: String,
    answer: rustle_calendar::Answer,
) -> rustle_domain::OutboxId {
    use rustle_calendar::{Person, read_invite, reply_ics};
    use rustle_domain::{CalendarPart, OutgoingDraft};

    let account = s.account.id;
    let request = read_invite(&invite).unwrap().event;
    let me = Person { name: "Me".into(), email: "me@example.org".into() };
    let ics = reply_ics(&request, &me, answer, chrono::Utc::now());
    let draft = OutgoingDraft {
        to: vec![request.organizer.as_ref().unwrap().email.clone()],
        calendar: Some(CalendarPart { method: "REPLY".into(), ics }),
        send_at: Some(chrono::Utc::now().timestamp_millis() + 60_000),
        ..Default::default()
    };
    handle.send(Command::WriteInviteAnswer { account, draft: Box::new(draft), invite, answer });
    match next_event(handle).await {
        Event::SendQueued { id, .. } => id,
        other => panic!("reply not queued: {other:?}"),
    }
}

/// Review of 22 December 2026, C11: someone who knows a meeting's UID sends
/// an invitation with it and the highest SEQUENCE there is. Once the user
/// answered that one, answers to the real organizer were refused as out of date.
#[tokio::test]
async fn an_invitation_from_someone_else_with_the_same_id_cannot_block_the_real_one() {
    use rustle_calendar::{Answer, read_invite};

    let s = setup();
    let account = s.account.id;
    let handle = calendar_engine(&s);
    let real = invite("shared");
    let forged =
        real.replace("ann@example.org", "eve@example.net").replace("SUMMARY:", "SEQUENCE:4294967295\r\nSUMMARY:");
    let first = queue_invite(&s, &handle, forged.clone(), Answer::Accept).await;
    let second = queue_invite(&s, &handle, real.clone(), Answer::Decline).await;
    handle.shutdown();
    assert_ne!(first, second);
    assert_eq!(s.store.outbox_list().unwrap().len(), 2, "both answers wait in the Outbox");
    let answer_to = |text: &str| {
        let key = rustle_calendar::answer_key(&read_invite(text).unwrap().event);
        s.store.invite_answer(account, &key).unwrap().unwrap().answer
    };
    assert_eq!((answer_to(&forged).as_str(), answer_to(&real).as_str()), ("accepted", "declined"));
}

#[tokio::test]
async fn cancelling_after_smtp_failure_leaves_the_server_and_the_card_as_they_were() {
    use rustle_calendar::Answer;

    for existing in [false, true] {
        let s = setup();
        let account = s.account.id;
        let file = "https://dav.example.org/cal/me/work/offline.ics";
        s.server.serve_calendars(HOME);
        s.server.add_calendar(WORK, "Work");
        if existing {
            let old = invite("offline").replace("METHOD:REQUEST\r\n", "").replace("NEEDS-ACTION;RSVP=TRUE", "DECLINED");
            s.server.put_event(WORK, file, &old);
            s.store.set_invite_answer(account, &answer_key("offline"), 0, "declined", 1).unwrap();
        }
        s.sync_at(1000).await.unwrap();
        let before = s.server.event_file(WORK, file);
        let previous = s.store.invite_answer(account, &answer_key("offline")).unwrap();
        s.server.fail_send(true);
        let handle = calendar_engine(&s);
        let id = queue(&s, &handle, "offline", Answer::Accept).await;
        assert!(s.store.outbox_retry_now(id).unwrap());
        handle.send(Command::SendOutbox);
        assert!(matches!(next_event(&handle).await, Event::OutboxChanged));
        assert!(matches!(next_event(&handle).await, Event::SendFailed { .. }));
        // Allow any writes that started at queue time to finish before cancelling.
        handle.shutdown();
        assert_eq!(s.server.calendar_writes(), 0);
        assert!(s.store.invite_answer_status(account, &answer_key("offline")).unwrap().unwrap().1);
        assert!(s.store.outbox_take(id).unwrap().is_some());
        s.sync_at(1100).await.unwrap();
        assert_eq!(s.store.invite_answer(account, &answer_key("offline")).unwrap(), previous);
        assert_eq!(s.server.event_file(WORK, file), before);
        assert_eq!(s.store.event_by_uid(account, "offline").unwrap().map(|row| row.3), before);
        assert!(s.store.outbox_list().unwrap().is_empty());
        assert!(s.store.delivered_calendar_replies().unwrap().is_empty());
        assert!(s.server.sent().is_empty());
    }
}

#[tokio::test]
async fn a_reply_cannot_be_cancelled_during_or_after_its_calendar_put() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::{AnswerWritten, event_url};

    let s = setup();
    let account = s.account.id;
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.sync_at(1000).await.unwrap();
    let (arrived, accept) = s.server.hold_next_send();
    let (written, resume) = s.server.hold_next_calendar_put();
    let handle = calendar_engine(&s);
    let id = queue(&s, &handle, "held", Answer::Accept).await;
    assert!(s.store.outbox_retry_now(id).unwrap());
    handle.send(Command::SendOutbox);
    tokio::time::timeout(Duration::from_secs(5), arrived).await.unwrap().unwrap();
    assert_eq!(s.server.calendar_writes(), 0);
    assert!(s.store.outbox_take(id).unwrap().is_none());
    accept.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), written).await.unwrap().unwrap();
    assert!(matches!(next_event(&handle).await, Event::OutboxChanged));
    assert!(matches!(next_event(&handle).await, Event::MessageSent { .. }));
    assert_eq!(s.server.sent().len(), 1);
    assert!(s.store.outbox_take(id).unwrap().is_none());
    // Deleting an unsent replacement while the first PUT is in flight restores the sent answer.
    let replacement = queue(&s, &handle, "held", Answer::Decline).await;
    assert!(s.store.outbox_take(replacement).unwrap().is_some());
    resume.send(()).unwrap();
    assert_eq!(calendar_result(&handle).await, Event::InviteAnswerWritten { account, written: AnswerWritten::Added });
    assert!(s.store.outbox_take(id).unwrap().is_none());
    handle.shutdown();
    s.sync_at(1100).await.unwrap();
    let file = s.server.event_file(WORK, &event_url(WORK, "held")).unwrap();
    assert!(!file.contains("SCHEDULE-AGENT=CLIENT"), "keep the calendar’s default for other clients");
    assert!(file.contains("PARTSTAT=ACCEPTED"));
    let (choice, queued) = s.store.invite_answer_status(account, &answer_key("held")).unwrap().unwrap();
    assert!(!queued);
    assert_eq!(choice.answer, "accepted");
    assert!(s.store.outbox_list().unwrap().is_empty());
    assert!(s.store.delivered_calendar_replies().unwrap().is_empty());
    assert_eq!(s.server.calendar_writes(), 1);
    assert_eq!(s.server.sent().len(), 1);
}

#[tokio::test]
async fn a_restart_recovers_an_accepted_reply_without_resending_or_replaying_an_uncertain_put() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::AnswerWritten;

    for interrupted in [false, true] {
        let s = setup();
        let account = s.account.id;
        s.server.serve_calendars(HOME);
        s.server.add_calendar(WORK, "Work");
        s.sync_at(1000).await.unwrap();
        let handle = calendar_engine(&s);
        let id = queue(&s, &handle, "restart", Answer::Accept).await;
        handle.shutdown();
        // Simulate process exit after the SMTP acknowledgement transaction.
        assert!(s.store.outbox_claim(id).unwrap());
        s.store.outbox_sent(id).unwrap();
        if interrupted {
            assert!(s.store.start_calendar_reply(account, &answer_key("restart"), id).unwrap());
        }
        let handle = calendar_engine(&s);
        let result = calendar_result(&handle).await;
        if interrupted {
            assert!(matches!(result, Event::InviteAnswerNotWritten { .. }));
            assert_eq!(s.server.calendar_writes(), 0);
        } else {
            assert_eq!(result, Event::InviteAnswerWritten { account, written: AnswerWritten::Added });
            assert_eq!(s.server.calendar_writes(), 1);
        }
        handle.shutdown();
        assert!(s.server.sent().is_empty());
        assert!(s.store.delivered_calendar_replies().unwrap().is_empty());
    }
}

#[tokio::test]
async fn a_server_change_while_waiting_for_smtp_is_never_rolled_back() {
    use rustle_calendar::Answer;

    let s = setup();
    let file = "https://dav.example.org/cal/me/work/changed.ics";
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    let stored = invite("changed").replace("METHOD:REQUEST\r\n", "");
    s.server.put_event(WORK, file, &stored);
    s.sync_at(1000).await.unwrap();
    let handle = calendar_engine(&s);
    let id = queue(&s, &handle, "changed", Answer::Accept).await;
    let newer = stored.replace("SUMMARY:Planning", "SEQUENCE:2\r\nSUMMARY:Rescheduled");
    s.server.put_event(WORK, file, &newer);
    assert!(s.store.outbox_retry_now(id).unwrap());
    handle.send(Command::SendOutbox);
    assert!(matches!(calendar_result(&handle).await, Event::InviteAnswerNotWritten { .. }));
    handle.shutdown();
    assert_eq!(s.server.event_file(WORK, file), Some(newer));
    assert_eq!(s.server.calendar_writes(), 0);
    assert_eq!(s.server.sent().len(), 1);
    assert!(s.store.outbox_list().unwrap().is_empty());
}

#[tokio::test]
async fn a_reply_does_not_change_scheduling_for_another_meeting_in_the_same_file() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::{AnswerWritten, write_invite_answer};

    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    let file = "https://dav.example.org/cal/me/work/bundle.ics";
    let request = invite("first");
    let second = invite("second");
    let event = second.split_once("BEGIN:VEVENT").unwrap().1;
    let stored = request.replace("METHOD:REQUEST\r\n", "").replace("END:VCALENDAR\r\n", "");
    let bundle = format!("{stored}BEGIN:VEVENT{event}");
    s.server.put_event(WORK, file, &bundle);
    s.sync_at(1000).await.unwrap();
    let done = write_invite_answer(&s.store, &s.server, s.creds.as_ref(), s.account.id, &request, Answer::Accept)
        .await
        .unwrap();
    assert_eq!(done, AnswerWritten::NotMatching);
    assert_eq!(s.server.event_file(WORK, file), Some(bundle));
    assert_eq!(s.server.calendar_writes(), 0);
}

#[tokio::test]
async fn a_second_delivered_reply_does_not_hide_a_lost_calendar_acknowledgement() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::event_url;

    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.sync_at(1000).await.unwrap();
    let (mut written, confirm) = s.server.hold_next_calendar_put();
    let handle = calendar_engine(&s);
    for answer in [Answer::Accept, Answer::Decline] {
        let id = queue(&s, &handle, "held", answer).await;
        assert!(s.store.outbox_retry_now(id).unwrap());
        handle.send(Command::SendOutbox);
        assert!(matches!(next_event(&handle).await, Event::OutboxChanged));
        assert!(matches!(next_event(&handle).await, Event::MessageSent { .. }));
        if answer == Answer::Accept {
            // Wait for the first PUT before sending the replacement.
            tokio::time::timeout(Duration::from_secs(5), &mut written).await.unwrap().unwrap();
        }
    }
    assert_eq!(s.server.sent().len(), 2);
    let file = s.server.event_file(WORK, &event_url(WORK, "held")).unwrap();
    assert!(file.contains("PARTSTAT=ACCEPTED"));
    drop(confirm);
    let mut results = vec![calendar_result(&handle).await];
    while !results.iter().any(|e| matches!(e, Event::InviteAnswerWritten { .. })) {
        results.push(next_event(&handle).await);
    }
    handle.shutdown();
    assert!(results.iter().any(|e| matches!(e, Event::InviteAnswerNotWritten { .. })), "{results:?}");
    let file = s.server.event_file(WORK, &event_url(WORK, "held")).unwrap();
    assert!(file.contains("PARTSTAT=DECLINED"));
    assert_eq!(s.store.event_by_uid(s.account.id, "held").unwrap().unwrap().3, file);
    assert_eq!(s.store.invite_answer(s.account.id, &answer_key("held")).unwrap().unwrap().answer, "declined");
    assert!(s.store.delivered_calendar_replies().unwrap().is_empty());
}

#[tokio::test]
async fn an_impossible_recurrence_id_cannot_decline_the_whole_series() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::write_invite_answer;

    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    let file = "https://dav.example.org/cal/me/work/series.ics";
    let request = invite("series");
    let stored = request.replace("METHOD:REQUEST\r\n", "");
    let stored = stored.replace("DTSTART:", "RRULE:FREQ=DAILY;COUNT=7\r\nDTSTART:");
    s.server.put_event(WORK, file, &stored);
    s.sync_at(1000).await.unwrap();
    let broken = request.replace("DTSTART:", "RECURRENCE-ID:20260230T090000Z\r\nDTSTART:");
    let account = s.account.id;
    let result = write_invite_answer(&s.store, &s.server, s.creds.as_ref(), account, &broken, Answer::Decline).await;
    assert_eq!(s.server.calendar_writes(), 0);
    assert_eq!(s.server.event_file(WORK, file), Some(stored));
    assert!(result.is_err());
    assert!(rustle_calendar::read_invite(&broken).is_none());
}

#[tokio::test]
async fn a_decline_delivered_after_a_lost_accept_acknowledgement_updates_the_meeting() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::event_url;

    let s = setup();
    let account = s.account.id;
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.sync_at(1000).await.unwrap();
    let (written, confirm) = s.server.hold_next_calendar_put();
    let handle = calendar_engine(&s);
    let first = queue(&s, &handle, "late", Answer::Accept).await;
    assert!(s.store.outbox_retry_now(first).unwrap());
    handle.send(Command::SendOutbox);
    tokio::time::timeout(Duration::from_secs(5), written).await.unwrap().unwrap();
    assert!(matches!(next_event(&handle).await, Event::OutboxChanged));
    assert!(matches!(next_event(&handle).await, Event::MessageSent { .. }));
    let url = event_url(WORK, "late");
    assert!(s.server.event_file(WORK, &url).unwrap().contains("PARTSTAT=ACCEPTED"));

    // The second reply is still awaiting SMTP acceptance when the first PUT times out.
    let (arrived, deliver) = s.server.hold_next_send();
    let second = queue(&s, &handle, "late", Answer::Decline).await;
    assert!(s.store.outbox_retry_now(second).unwrap());
    handle.send(Command::SendOutbox);
    tokio::time::timeout(Duration::from_secs(5), arrived).await.unwrap().unwrap();
    drop(confirm);
    assert!(matches!(calendar_result(&handle).await, Event::InviteAnswerNotWritten { .. }));
    deliver.send(()).unwrap();
    loop {
        match calendar_result(&handle).await {
            Event::InviteAnswerWritten { .. } => break,
            Event::InviteAnswerNotWritten { error, .. } => panic!("{error}"),
            _ => {}
        }
    }
    handle.shutdown();
    s.sync_at(1100).await.unwrap();
    assert_eq!(s.server.sent().len(), 2);
    assert_eq!(s.store.invite_answer(account, &answer_key("late")).unwrap().unwrap().answer, "declined");
    let file = s.server.event_file(WORK, &url).unwrap();
    assert!(file.contains("PARTSTAT=DECLINED"));
    assert_eq!(s.store.event_by_uid(account, "late").unwrap().unwrap().3, file);
}

#[tokio::test]
async fn a_broken_calendar_does_not_block_a_mailed_decline_for_a_known_meeting() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::{AnswerWritten, event_url};

    const PERSONAL: &str = "https://dav.example.org/cal/me/personal/";
    for retry in [false, true] {
        let s = setup();
        let account = s.account.id;
        let uid = "known";
        let url = event_url(WORK, uid);
        let stored = invite(uid).replace("METHOD:REQUEST\r\n", "");
        s.server.serve_calendars(HOME);
        s.server.add_calendar(WORK, "Work");
        s.server.add_calendar(PERSONAL, "Personal");
        s.server.put_event(WORK, &url, &stored);
        s.sync_at(1000).await.unwrap();
        s.server.put_event(PERSONAL, &format!("{PERSONAL}new.ics"), &ics("new", "Unavailable"));
        s.server.break_calendar(PERSONAL, true);
        if retry {
            s.server.put_event(WORK, &url, &stored.replace("SUMMARY:Planning", "SUMMARY:Updated"));
            s.server.break_calendar(WORK, true);
        }

        let handle = calendar_engine(&s);
        let id = queue(&s, &handle, uid, Answer::Decline).await;
        assert!(s.store.outbox_retry_now(id).unwrap());
        handle.send(Command::SendOutbox);
        if retry {
            assert!(matches!(calendar_result(&handle).await, Event::InviteAnswerNotWritten { .. }));
            assert_eq!(s.store.delivered_calendar_replies().unwrap(), [id]);
            assert_eq!(s.server.calendar_writes(), 0);
            s.server.break_calendar(WORK, false);
            handle.send(Command::SyncAccount(account));
        }

        loop {
            match next_event(&handle).await {
                Event::InviteAnswerWritten { account: owner, written } => {
                    assert_eq!((owner, written), (account, AnswerWritten::Updated));
                    break;
                }
                Event::CalendarFailed { error, .. } | Event::InviteAnswerNotWritten { error, .. } => {
                    panic!("{error}")
                }
                _ => {}
            }
        }
        handle.shutdown();
        let saved = s.server.event_file(WORK, &url).unwrap();
        assert!(saved.contains("PARTSTAT=DECLINED"));
        if retry {
            assert!(saved.contains("SUMMARY:Updated"));
        }
        assert_eq!(s.server.calendar_writes(), 1);
        assert_eq!(s.server.sent().len(), 1);
        assert!(s.store.delivered_calendar_replies().unwrap().is_empty());
    }
}

#[tokio::test]
async fn a_mailed_decline_follows_a_move_when_the_old_calendar_is_unreadable() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::{AnswerWritten, event_url};

    const PERSONAL: &str = "https://dav.example.org/cal/me/personal/";
    let s = setup();
    let account = s.account.id;
    let uid = "moved";
    let old = event_url(WORK, uid);
    let new = event_url(PERSONAL, uid);
    let stored = invite(uid).replace("METHOD:REQUEST\r\n", "");
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.server.put_event(WORK, &old, &stored);
    s.sync_at(1000).await.unwrap();

    s.server.add_calendar(PERSONAL, "Personal");
    s.server.delete_event(WORK, &old);
    s.server.put_event(PERSONAL, &new, &stored);
    s.server.break_calendar(WORK, true);

    let handle = calendar_engine(&s);
    let id = queue(&s, &handle, uid, Answer::Decline).await;
    assert!(s.store.outbox_retry_now(id).unwrap());
    handle.send(Command::SendOutbox);
    assert_eq!(calendar_result(&handle).await, Event::InviteAnswerWritten { account, written: AnswerWritten::Updated });
    handle.shutdown();

    assert!(s.server.event_file(WORK, &old).is_none());
    assert!(s.server.event_file(PERSONAL, &new).unwrap().contains("PARTSTAT=DECLINED"));
    assert_eq!(s.server.calendar_writes(), 1);
    assert_eq!(s.server.sent().len(), 1);
    assert!(s.store.delivered_calendar_replies().unwrap().is_empty());
}

#[tokio::test]
async fn a_mailed_decline_stays_pending_if_the_only_readable_uid_does_not_match() {
    recover_decline(true).await;
}

#[tokio::test]
async fn a_decline_recovers_even_if_the_unrelated_meeting_with_the_same_uid_remains() {
    recover_decline(false).await;
}

async fn recover_decline(remove_other: bool) {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::{AnswerWritten, event_url};

    const PERSONAL: &str = "https://dav.example.org/cal/me/personal/";
    let s = setup();
    let account = s.account.id;
    let uid = "pending";
    let other = event_url(WORK, uid);
    let target = event_url(PERSONAL, uid);
    let stored = invite(uid).replace("METHOD:REQUEST\r\n", "");
    let different = ics(uid, "Different meeting");
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.server.put_event(WORK, &other, &different);
    s.sync_at(1000).await.unwrap();
    s.server.add_calendar(PERSONAL, "Personal");
    s.server.put_event(PERSONAL, &target, &stored);
    s.server.break_calendar(PERSONAL, true);

    let handle = calendar_engine(&s);
    let id = queue(&s, &handle, uid, Answer::Decline).await;
    assert!(s.store.outbox_retry_now(id).unwrap());
    handle.send(Command::SendOutbox);
    assert!(matches!(calendar_result(&handle).await, Event::InviteAnswerNotWritten { .. }));
    assert_eq!(s.store.delivered_calendar_replies().unwrap(), [id]);
    assert_eq!(s.server.event_file(WORK, &other), Some(different.clone()));
    assert_eq!(s.server.calendar_writes(), 0);

    if remove_other {
        s.server.delete_event(WORK, &other);
    }
    s.server.break_calendar(PERSONAL, false);
    handle.send(Command::SyncAccount(account));
    loop {
        if let Event::InviteAnswerWritten { written, .. } = next_event(&handle).await {
            assert_eq!(written, AnswerWritten::Updated);
            break;
        }
    }
    handle.shutdown();

    assert_eq!(s.server.event_file(WORK, &other), (!remove_other).then_some(different));
    assert!(s.server.event_file(PERSONAL, &target).unwrap().contains("PARTSTAT=DECLINED"));
    assert_eq!(s.server.calendar_writes(), 1);
    assert_eq!(s.server.sent().len(), 1);
    assert!(s.store.delivered_calendar_replies().unwrap().is_empty());
}

#[tokio::test]
async fn discovery_failure_cannot_confirm_that_a_declined_meeting_is_absent() {
    let s = setup();
    s.server.serve_calendars(HOME);
    s.sync_at(1000).await.unwrap();
    s.server.stop_serving_calendars();

    let handle = calendar_engine(&s);
    let id = queue(&s, &handle, "unconfirmed", rustle_calendar::Answer::Decline).await;
    assert!(s.store.outbox_retry_now(id).unwrap());
    handle.send(Command::SendOutbox);
    assert!(matches!(calendar_result(&handle).await, Event::InviteAnswerNotWritten { .. }));
    handle.shutdown();
    assert_eq!(s.store.delivered_calendar_replies().unwrap(), [id]);
    assert_eq!(s.server.calendar_writes(), 0);
}

#[tokio::test]
async fn a_mailed_decline_waits_for_a_meeting_in_an_unreadable_calendar() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::{AnswerWritten, event_url};

    const PERSONAL: &str = "https://dav.example.org/cal/me/personal/";
    let s = setup();
    let account = s.account.id;
    let uid = "unlocated";
    let url = event_url(PERSONAL, uid);
    let stored = invite(uid).replace("METHOD:REQUEST\r\n", "");
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.server.add_calendar(PERSONAL, "Personal");
    s.sync_at(1000).await.unwrap();
    s.server.put_event(PERSONAL, &url, &stored);
    s.server.break_calendar(PERSONAL, true);

    let handle = calendar_engine(&s);
    let id = queue(&s, &handle, uid, Answer::Decline).await;
    assert!(s.store.outbox_retry_now(id).unwrap());
    handle.send(Command::SendOutbox);
    assert!(matches!(calendar_result(&handle).await, Event::InviteAnswerNotWritten { .. }));
    assert_eq!(s.store.delivered_calendar_replies().unwrap(), [id]);
    assert_eq!(s.server.calendar_writes(), 0);

    s.server.break_calendar(PERSONAL, false);
    handle.send(Command::SyncAccount(account));
    while !matches!(next_event(&handle).await, Event::InviteAnswerWritten { written: AnswerWritten::Updated, .. }) {}
    handle.shutdown();
    assert!(s.server.event_file(PERSONAL, &url).unwrap().contains("PARTSTAT=DECLINED"));
    assert_eq!(s.server.calendar_writes(), 1);
    assert_eq!(s.server.sent().len(), 1);
    assert!(s.store.delivered_calendar_replies().unwrap().is_empty());
}

#[tokio::test]
async fn a_decline_recovers_when_refresh_after_a_lost_accept_acknowledgement_also_fails() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::{AnswerWritten, event_url};

    for retry in ["delivery", "sync", "restart"] {
        let s = setup();
        let account = s.account.id;
        let unrelated_url = format!("{WORK}unrelated.ics");
        let unrelated = ics("unrelated", "Do not touch");
        s.server.serve_calendars(HOME);
        s.server.add_calendar(WORK, "Work");
        s.server.put_event(WORK, &unrelated_url, &unrelated);
        s.sync_at(1000).await.unwrap();
        let (written, confirm) = s.server.hold_next_calendar_put();
        let handle = calendar_engine(&s);
        let first = queue(&s, &handle, "late", Answer::Accept).await;
        assert!(s.store.outbox_retry_now(first).unwrap());
        handle.send(Command::SendOutbox);
        tokio::time::timeout(Duration::from_secs(5), written).await.unwrap().unwrap();
        assert!(matches!(next_event(&handle).await, Event::OutboxChanged));
        assert!(matches!(next_event(&handle).await, Event::MessageSent { .. }));
        let url = event_url(WORK, "late");
        assert!(s.server.event_file(WORK, &url).unwrap().contains("PARTSTAT=ACCEPTED"));

        let (arrived, deliver) = s.server.hold_next_send();
        let second = queue(&s, &handle, "late", Answer::Decline).await;
        assert!(s.store.outbox_retry_now(second).unwrap());
        handle.send(Command::SendOutbox);
        tokio::time::timeout(Duration::from_secs(5), arrived).await.unwrap().unwrap();
        s.server.break_calendar_home(HOME, true);
        drop(confirm);
        assert!(matches!(calendar_result(&handle).await, Event::InviteAnswerNotWritten { .. }));
        assert!(matches!(calendar_result(&handle).await, Event::CalendarFailed { .. }));
        assert!(s.store.event_by_uid(account, "late").unwrap().is_none());

        if retry == "delivery" {
            s.server.break_calendar_home(HOME, false);
        }
        deliver.send(()).unwrap();
        let result = calendar_result(&handle).await;
        let handle = if retry == "delivery" {
            assert_eq!(result, Event::InviteAnswerWritten { account, written: AnswerWritten::Updated });
            handle
        } else {
            assert!(matches!(result, Event::InviteAnswerNotWritten { .. }));
            assert_eq!(s.store.delivered_calendar_replies().unwrap(), [second]);
            let (choice, queued) = s.store.invite_answer_status(account, &answer_key("late")).unwrap().unwrap();
            assert_eq!((choice.answer.as_str(), queued), ("declined", false));
            s.server.break_calendar_home(HOME, false);
            let recovered = if retry == "restart" {
                handle.shutdown();
                calendar_engine(&s)
            } else {
                handle.send(Command::SyncAccount(account));
                handle
            };
            while !matches!(next_event(&recovered).await, Event::InviteAnswerWritten { .. }) {}
            recovered
        };

        // A normal decline without any server event is complete and never creates one.
        handle.shutdown();
        let handle = calendar_engine(&s);
        let absent = queue(&s, &handle, "absent", Answer::Decline).await;
        assert!(s.store.outbox_retry_now(absent).unwrap());
        handle.send(Command::SendOutbox);
        loop {
            match next_event(&handle).await {
                Event::InviteAnswerWritten { written, .. } => {
                    assert_eq!(written, AnswerWritten::Skipped);
                    break;
                }
                Event::InviteAnswerNotWritten { error, .. } => panic!("{error}"),
                _ => {}
            }
        }
        handle.shutdown();
        assert_eq!(s.server.sent().len(), 3);
        assert_eq!(s.server.calendar_writes(), 2);
        let (choice, queued) = s.store.invite_answer_status(account, &answer_key("late")).unwrap().unwrap();
        assert_eq!((choice.answer.as_str(), queued), ("declined", false));
        let file = s.server.event_file(WORK, &url).unwrap();
        assert!(file.contains("PARTSTAT=DECLINED"));
        assert_eq!(s.store.event_by_uid(account, "late").unwrap().unwrap().3, file);
        assert_eq!(s.server.event_file(WORK, &unrelated_url), Some(unrelated));
        assert!(s.server.event_file(WORK, &event_url(WORK, "absent")).is_none());
        assert!(s.store.delivered_calendar_replies().unwrap().is_empty());
    }
}

/// Review of 22 December 2026, C11: a decline the calendar refused was tried
/// again with every sync, for ever, and showed its message every time.
#[tokio::test]
async fn a_decline_a_read_only_calendar_refuses_is_not_tried_again() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::event_url;

    let s = setup();
    let account = s.account.id;
    let uid = "fixed";
    let url = event_url(WORK, uid);
    let stored = invite(uid).replace("METHOD:REQUEST\r\n", "");
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.server.put_event(WORK, &url, &stored);
    s.sync_at(1000).await.unwrap();
    s.server.make_calendars_read_only(true);

    let handle = calendar_engine(&s);
    let id = queue(&s, &handle, uid, Answer::Decline).await;
    assert!(s.store.outbox_retry_now(id).unwrap());
    handle.send(Command::SendOutbox);
    let Event::InviteAnswerNotWritten { error, .. } = calendar_result(&handle).await else { panic!("no message") };
    assert!(error.contains("read-only"), "{error}");
    assert!(s.store.delivered_calendar_replies().unwrap().is_empty(), "no retry makes the calendar writable");
    handle.shutdown();
    assert_eq!(s.server.sent().len(), 1);
    assert_eq!(s.server.calendar_writes(), 0);
    assert_eq!(s.store.invite_answer(account, &answer_key(uid)).unwrap().unwrap().answer, "declined");
}

/// A decline that was mailed in an earlier run, as the store holds it then.
fn delivered_decline(s: &Setup, uid: &str, answered_at: i64) -> rustle_domain::OutboxId {
    delivered_decline_as(s, uid, &answer_key(uid), answered_at)
}

fn delivered_decline_as(s: &Setup, uid: &str, key: &str, answered_at: i64) -> rustle_domain::OutboxId {
    use rustle_calendar::{Answer, Person, read_invite, reply_ics};
    use rustle_domain::{CalendarPart, OutgoingDraft};

    let invite = invite(uid);
    let request = read_invite(&invite).unwrap().event;
    let me = Person { name: "Me".into(), email: "me@example.org".into() };
    let ics = reply_ics(&request, &me, Answer::Decline, chrono::Utc::now());
    let draft = OutgoingDraft {
        to: vec!["ann@example.org".into()],
        calendar: Some(CalendarPart { method: "REPLY".into(), ics }),
        ..Default::default()
    };
    let choice = rustle_storage::InviteAnswer { answer: "declined".into(), sequence: request.sequence, answered_at };
    let calendar = Some((invite.as_str(), "me@example.org"));
    let id = s.store.queue_invite_reply(s.account.id, &draft, key, &choice, calendar).unwrap().unwrap();
    assert!(s.store.outbox_claim(id).unwrap());
    s.store.outbox_sent(id).unwrap();
    id
}

/// The first failure says "check your calendar". The retries with each sync
/// are quiet, and stop a week after the answer.
#[tokio::test]
async fn a_decline_that_keeps_failing_says_so_once_and_stops_after_a_week() {
    use rustle_engine::calendar::{INCOMPLETE_HOLD_SECS, event_url};

    for old in [false, true] {
        let s = setup();
        let account = s.account.id;
        let uid = "stuck";
        let stored = invite(uid).replace("METHOD:REQUEST\r\n", "");
        s.server.serve_calendars(HOME);
        s.server.add_calendar(WORK, "Work");
        s.server.put_event(WORK, &event_url(WORK, uid), &stored);
        s.sync_at(1000).await.unwrap();
        s.server.fail_calendar_writes(true);
        let age = if old { INCOMPLETE_HOLD_SECS + 60 } else { 60 };
        let id = delivered_decline(&s, uid, chrono::Utc::now().timestamp() - age);

        let handle = calendar_engine(&s);
        assert!(matches!(calendar_result(&handle).await, Event::InviteAnswerNotWritten { .. }), "said once");
        assert_eq!(s.store.delivered_calendar_replies().unwrap(), [id]);
        for _ in 0..2 {
            handle.send(Command::SyncAccount(account));
            loop {
                match next_event(&handle).await {
                    Event::CalendarSynced { .. } => break,
                    Event::InviteAnswerNotWritten { error, .. } => panic!("said again: {error}"),
                    _ => {}
                }
            }
        }
        handle.shutdown();
        let waiting = s.store.delivered_calendar_replies().unwrap();
        assert_eq!(waiting.is_empty(), old, "a week after the answer the retries stop: {waiting:?}");
        assert_eq!(s.server.calendar_writes(), 0);
    }
}

/// 0.3.2 saved an answer without the organizer in its key. A decline from then that still
/// waits for the calendar must not undo an accept given after the update.
#[tokio::test]
async fn a_decline_from_before_the_update_does_not_undo_a_later_accept() {
    use rustle_engine::calendar::event_url;

    for accepted_later in [true, false] {
        let s = setup();
        let account = s.account.id;
        let uid = "changed-my-mind";
        let url = event_url(WORK, uid);
        let stored = invite(uid).replace("METHOD:REQUEST\r\n", "");
        s.server.serve_calendars(HOME);
        s.server.add_calendar(WORK, "Work");
        s.server.put_event(WORK, &url, &stored);
        s.sync_at(1000).await.unwrap();
        let now = chrono::Utc::now().timestamp();
        delivered_decline_as(&s, uid, uid, now - 60);
        if accepted_later {
            s.store.set_invite_answer(account, &answer_key(uid), 0, "accepted", now).unwrap();
        }

        let handle = calendar_engine(&s);
        handle.send(Command::SyncAccount(account));
        while !matches!(next_event(&handle).await, Event::CalendarSynced { .. }) {}
        for _ in 0..500 {
            if s.store.delivered_calendar_replies().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        handle.shutdown();
        assert!(s.store.delivered_calendar_replies().unwrap().is_empty(), "the old decline is settled");
        let declined = s.server.event_file(WORK, &url).unwrap().contains("PARTSTAT=DECLINED");
        assert_eq!(declined, !accepted_later);
    }
}
