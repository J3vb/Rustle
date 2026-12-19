//! Replies for different guest addresses of the same account.

use super::*;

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
    assert!(matches!(next(), Event::SendQueued { .. }));
    assert_eq!(next(), Event::InviteAnswerWritten { account, written: AnswerWritten::Updated });
    handle.shutdown();

    let updated = s.server.event_file(WORK, file).unwrap();
    assert!(updated.contains(primary));
    assert!(updated.contains("PARTSTAT=DECLINED:mailto:other@example.org"));
}
