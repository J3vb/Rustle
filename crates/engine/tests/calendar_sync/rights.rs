//! Which calendar can be changed and which is the default, as Outlook says.

use super::*;

/// EVERYDAY-1: an accepted invitation went into the first calendar by name, on Outlook
/// often the read-only holidays. It goes into the default calendar.
#[tokio::test]
async fn everyday1_an_accepted_invite_goes_into_the_default_calendar() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::{AnswerWritten, event_url, write_invite_answer};

    const HOLIDAYS: &str = "https://dav.example.org/cal/me/holidays/";
    const BIRTHDAYS: &str = "https://dav.example.org/cal/me/birthdays/";
    let s = setup();
    s.server.serve_calendars(HOME);
    // By name: the holidays first, then an extra calendar, then the default one.
    s.server.add_calendar(HOLIDAYS, "Belgium holidays");
    s.server.set_calendar_rights(HOLIDAYS, false, false);
    s.server.add_calendar(BIRTHDAYS, "Birthdays");
    s.server.add_calendar(WORK, "Calendar");
    s.server.set_calendar_rights(WORK, true, true);
    s.sync_at(1000).await.unwrap();

    let request = invite("party");
    let accept = write_invite_answer(&s.store, &s.server, s.creds.as_ref(), s.account.id, &request, Answer::Accept);
    assert_eq!(accept.await.unwrap(), AnswerWritten::Added);
    assert!(s.server.event_file(WORK, &event_url(WORK, "party")).is_some());

    // The rights are kept, and follow the server.
    let rights = |name: &str| {
        let all = s.store.list_calendars(s.account.id).unwrap();
        let cal = all.into_iter().find(|c| c.name == name).unwrap();
        (cal.can_edit, cal.is_default)
    };
    assert_eq!(rights("Belgium holidays"), (false, false));
    assert_eq!(rights("Calendar"), (true, true));
    s.server.set_calendar_rights(HOLIDAYS, true, false);
    let report = s.sync_at(2000).await.unwrap();
    assert!(report.calendars_changed, "the window reads the calendars again");
    assert_eq!(rights("Belgium holidays"), (true, false));
}

/// EVERYDAY-1: with only read-only calendars there is nowhere to add a meeting.
#[tokio::test]
async fn everyday1_an_accepted_invite_is_not_added_to_a_read_only_calendar() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::{AnswerWritten, write_invite_answer};

    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Belgium holidays");
    s.server.set_calendar_rights(WORK, false, false);
    s.sync_at(1000).await.unwrap();
    let request = invite("party");
    let accept = write_invite_answer(&s.store, &s.server, s.creds.as_ref(), s.account.id, &request, Answer::Accept);
    assert_eq!(accept.await.unwrap(), AnswerWritten::Skipped);
    assert_eq!(s.server.calendar_writes(), 0);
}
