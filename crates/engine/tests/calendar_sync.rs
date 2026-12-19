//! Calendar sync against the in-memory fake server.

#![expect(clippy::unwrap_used, reason = "test helpers: a panic is the failure message")]

use std::sync::Arc;
use std::time::Duration;

use rustle_accounts::{MemorySecrets, OAuthClients, SecretKind, SecretStore, StoredCredentials, preset};
use rustle_domain::{Account, AuthKind, FolderRole, Provider};
use rustle_engine::calendar::{
    CALDAV, EventDraft, EventTarget, RETRY_MISSING_SECS, delete_event, save_event, start_url, sync_calendars_at,
};
use rustle_engine::fake::FakeBackend;
use rustle_engine::{Command, Engine, EngineConfig, Event, SyncOptions};
use rustle_storage::Store;

const HOME: &str = "https://dav.example.org/cal/me/";
const WORK: &str = "https://dav.example.org/cal/me/work/";

fn ics(uid: &str, summary: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nSUMMARY:{summary}\r\nDTSTART:20261214T090000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    )
}

struct Setup {
    store: Store,
    server: FakeBackend,
    creds: Arc<StoredCredentials>,
    account: Account,
}

fn setup() -> Setup {
    let _ = tracing_subscriber::fmt().with_test_writer().with_env_filter("debug").try_init();
    let store = Store::open_in_memory().unwrap();
    let id = store.insert_account(&preset(Provider::Custom, "me@example.org", "Me")).unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    // Any value works with the fake server; made at run time so no password sits in the code.
    secrets.set(id, SecretKind::Password, &std::process::id().to_string()).unwrap();
    let server = FakeBackend::new();
    server.add_folder("INBOX", Some(FolderRole::Inbox));
    Setup {
        account: store.get_account(id).unwrap(),
        store,
        server,
        creds: Arc::new(StoredCredentials::new(secrets, OAuthClients::default())),
    }
}

impl Setup {
    async fn sync_at(&self, now: i64) -> Option<rustle_engine::calendar::CalendarReport> {
        sync_calendars_at(&self.store, &self.server, self.creds.as_ref(), &self.account, now).await.unwrap()
    }

    fn work_events(&self) -> Vec<String> {
        let cal = self.store.list_calendars(self.account.id).unwrap().into_iter().find(|c| c.url == WORK).unwrap();
        self.store.calendar_objects(cal.id).unwrap()
    }
}

#[tokio::test]
async fn a_partial_download_keeps_existing_events_and_the_last_good_ctag() {
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    let old = "https://dav.example.org/cal/me/work/1.ics";
    s.server.put_event(WORK, old, &ics("1", "Standup"));
    s.sync_at(1000).await;
    let previous = s.work_events();
    let tag = s.store.calendar_ctag(s.work_id()).unwrap();
    s.server.delete_event(WORK, old);
    let new = "https://dav.example.org/cal/me/work/2.ics";
    for broken in [
        "",
        "<html>Unavailable</html>",
        "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:2\nDTSTART:20261214T090000Z\nEND:VEVENT",
        "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:2\nEND:VCALENDAR",
        "BEGIN:VCALENDAR\nEND:VCALENDAR",
    ] {
        s.server.put_event(WORK, new, broken);
        assert_eq!(s.sync_at(1100).await.unwrap().failed, 1);
        assert_eq!(s.work_events(), previous);
        assert_eq!(s.store.calendar_ctag(s.work_id()).unwrap(), tag);
    }
    s.server.put_event(WORK, new, &ics("2", "Review"));
    let report = s.sync_at(1200).await.unwrap();
    assert_eq!((report.fetched, report.removed), (1, 1));
    assert_eq!(s.work_events(), vec![ics("2", "Review")]);
}

#[tokio::test]
async fn an_unreadable_event_keeps_the_last_good_file_and_tags_until_retry() {
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    let url = "https://dav.example.org/cal/me/work/1.ics";
    s.server.put_event(WORK, url, &ics("1", "Standup"));
    s.sync_at(1000).await;
    let id = s.work_id();
    let previous = s.store.calendar_object(id, url).unwrap().unwrap();
    let tag = s.store.calendar_ctag(id).unwrap();
    for body in [
        "BEGIN:VEVENT\nUID:1\nEND:VEVENT",
        "BEGIN:VEVENT\nDTSTART:20261214T090000Z\nEND:VEVENT",
        "BEGIN:VEVENT\nUID:1\nBEGIN:VALARM\nDTSTART:20261214T090000Z\nEND:VALARM\nEND:VEVENT",
        "BEGIN:VEVENT\nUID:1\nDTSTART:20260230T090000Z\nEND:VEVENT",
        "BEGIN:VEVENT\nUID:1\nDTSTART:20261214T090000Z\nRRULE:FREQ=DAILY\nEND:VEVENT\n\
         BEGIN:VEVENT\nUID:1\nRECURRENCE-ID:20261215T090000Z\nDTSTART:bad\nEND:VEVENT",
    ] {
        s.server.put_event(WORK, url, &format!("BEGIN:VCALENDAR\n{body}\nEND:VCALENDAR\n"));
        assert_eq!(s.sync_at(1100).await.unwrap().failed, 1);
        assert_eq!(s.store.calendar_object(id, url).unwrap().unwrap(), previous);
        assert_eq!(s.store.calendar_ctag(id).unwrap(), tag);
    }
    let fixed = ics("1", "Rescheduled");
    s.server.put_event(WORK, url, &fixed);
    assert_eq!(s.sync_at(1200).await.unwrap().fetched, 1);
    assert_eq!(s.work_events(), vec![fixed]);
}

#[tokio::test]
async fn complete_calendar_files_need_not_contain_a_dated_event() {
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    for (index, body) in [
        "BEGIN:VTODO\nUID:task\nSUMMARY:Call\nEND:VTODO",
        "METHOD:CANCEL\nBEGIN:VEVENT\nUID:cancel\nSTATUS:CANCELLED\nEND:VEVENT",
        "BEGIN:VEVENT\nUID:daily\nRECURRENCE-ID:20261215T090000Z\nSTATUS:CANCELLED\nEND:VEVENT",
        "BEGIN:VTIMEZONE\nTZID:Europe/Brussels\nBEGIN:STANDARD\nTZOFFSETTO:+0100\nEND:STANDARD\nEND:VTIMEZONE\n\
         BEGIN:VEVENT\nUID:local\nDTSTART;TZID=Europe/Brussels:20261214T100000\nEND:VEVENT",
    ]
    .iter()
    .enumerate()
    {
        let file = format!("BEGIN:VCALENDAR\nVERSION:2.0\n{body}\nEND:VCALENDAR\n");
        s.server.put_event(WORK, &format!("{WORK}{index}.ics"), &file);
    }
    let report = s.sync_at(1000).await.unwrap();
    assert_eq!((report.fetched, report.failed), (4, 0));
}

#[tokio::test]
async fn first_sync_finds_calendars_and_downloads_events() {
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.server.put_event(WORK, "https://dav.example.org/cal/me/work/1.ics", &ics("1", "Standup"));
    s.server.put_event(WORK, "https://dav.example.org/cal/me/work/2.ics", &ics("2", "Review"));
    let r = s.sync_at(1000).await.expect("has a calendar server");
    assert_eq!((r.calendars, r.fetched, r.removed), (1, 2, 0));
    assert_eq!(s.server.calendar_starts(), vec!["https://example.org/.well-known/caldav"]);
    assert_eq!(s.work_events().len(), 2);
    assert_eq!(s.store.dav_endpoint(s.account.id, CALDAV).unwrap().unwrap().url.as_deref(), Some(HOME));
}

#[tokio::test]
async fn unchanged_calendar_is_skipped_and_changes_are_picked_up() {
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    let one = "https://dav.example.org/cal/me/work/1.ics";
    let two = "https://dav.example.org/cal/me/work/2.ics";
    s.server.put_event(WORK, one, &ics("1", "Standup"));
    s.server.put_event(WORK, two, &ics("2", "Review"));
    s.sync_at(1000).await;
    let (lists, fetched) = s.server.calendar_traffic();

    let r = s.sync_at(1100).await.unwrap();
    assert!(!r.changed());
    assert_eq!(s.server.calendar_traffic(), (lists, fetched), "same ctag: nothing listed or downloaded");

    s.server.put_event(WORK, one, &ics("1", "Standup (moved)"));
    s.server.delete_event(WORK, two);
    let r = s.sync_at(1200).await.unwrap();
    assert_eq!((r.fetched, r.removed), (1, 1), "only the changed file is downloaded");
    let events = s.work_events();
    assert_eq!(events.len(), 1);
    assert!(events[0].contains("Standup (moved)"));
}

#[tokio::test]
async fn removed_calendar_is_forgotten() {
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.server.add_calendar("https://dav.example.org/cal/me/home/", "Home");
    assert!(s.sync_at(1000).await.unwrap().changed(), "new empty calendars count");
    assert_eq!(s.store.list_calendars(s.account.id).unwrap().len(), 2);
    assert!(!s.sync_at(1050).await.unwrap().changed());
    s.server.remove_calendar(WORK);
    assert!(s.sync_at(1100).await.unwrap().changed(), "removing an empty calendar counts");
    let names: Vec<String> = s.store.list_calendars(s.account.id).unwrap().into_iter().map(|c| c.name).collect();
    assert_eq!(names, vec!["Home"]);
}

#[tokio::test]
async fn no_calendar_server_is_remembered_for_a_week() {
    let s = setup();
    assert_eq!(s.sync_at(1000).await, None);
    assert_eq!(s.server.calendar_starts().len(), 1);
    assert_eq!(s.sync_at(1000 + 3600).await, None);
    assert_eq!(s.server.calendar_starts().len(), 1, "not asked again within the week");
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    assert!(s.sync_at(1000 + RETRY_MISSING_SECS + 1).await.is_some(), "asked again after a week");
}

#[tokio::test]
async fn gmail_without_calendar_access_is_an_auth_error_but_others_just_have_no_calendar() {
    let mut s = setup();
    s.server.serve_calendars(HOME);
    s.server.reject_calendar_login(true);
    // A random domain refusing us is not our calendar server.
    assert_eq!(s.sync_at(1000).await, None);

    let mut gmail = preset(Provider::Gmail, "me@gmail.com", "Me");
    gmail.auth = AuthKind::Password; // stored creds are a password in this test
    let id = s.store.insert_account(&gmail).unwrap();
    s.account = s.store.get_account(id).unwrap();
    assert_eq!(start_url(&s.account), None, "Google refuses app passwords for calendars");

    let mut oauth = s.account.clone();
    oauth.config.auth = AuthKind::OAuth2;
    assert_eq!(start_url(&oauth).as_deref(), Some("https://apidata.googleusercontent.com/caldav/v2/me@gmail.com/user"));
    let outlook = preset(Provider::Microsoft, "me@outlook.com", "Me");
    let outlook = Account { id: s.account.id, config: outlook };
    assert_eq!(outlook.config.auth, AuthKind::OAuth2);
    assert_eq!(
        start_url(&outlook).as_deref(),
        Some("https://graph.microsoft.com/v1.0/me"),
        "Outlook calendars come through Microsoft Graph"
    );
    let mut outlook_pw = outlook.clone();
    outlook_pw.config.auth = AuthKind::Password;
    assert_eq!(start_url(&outlook_pw), None);
}

#[tokio::test]
async fn outlook_without_a_calendar_token_asks_to_sign_in_again() {
    let mut s = setup();
    let id = s.store.insert_account(&preset(Provider::Microsoft, "me@outlook.com", "Me")).unwrap();
    s.account = s.store.get_account(id).unwrap();
    // No refresh token stored: no calendar token can be had.
    let err = sync_calendars_at(&s.store, &s.server, s.creds.as_ref(), &s.account, 1000).await.unwrap_err();
    assert!(err.is_auth(), "{err}");
    assert_eq!(s.store.dav_endpoint(id, CALDAV).unwrap(), None, "not remembered as 'no calendar'");
}

fn calendar_engine(s: &Setup) -> rustle_engine::EngineHandle {
    Engine::start(EngineConfig {
        store: s.store.clone(),
        backend: Arc::new(s.server.clone()),
        credentials: s.creds.clone(),
        secrets: Arc::new(MemorySecrets::default()),
        authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
        sync_interval: None,
        sync_options: SyncOptions::default(),
        updates: None,
        outbox: Default::default(),
        watch: None,
    })
}

#[test]
fn engine_syncs_calendars_after_mail() {
    check_calendar_round(false, false);
    check_calendar_round(true, false);
    check_calendar_round(false, true);
}

fn check_calendar_round(mail_offline: bool, calendar_broken: bool) {
    let s = setup();
    s.server.unreachable(mail_offline);
    s.server.break_calendar(WORK, calendar_broken);
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.server.put_event(WORK, "https://dav.example.org/cal/me/work/1.ics", &ics("1", "Standup"));
    let handle = calendar_engine(&s);
    handle.send(Command::SyncAll);
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    let mut seen = Vec::new();
    while !seen.iter().any(|e| matches!(e, Event::CalendarSynced { .. } | Event::CalendarFailed { .. })) {
        let ev = rt
            .block_on(async { tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await })
            .expect("calendar event in time")
            .unwrap();
        seen.push(ev);
    }
    assert_eq!(matches!(seen[1], Event::SyncFailed { .. }), mail_offline, "mail first: {seen:?}");
    if calendar_broken {
        assert!(matches!(seen.last(), Some(Event::CalendarFailed { .. })));
    } else {
        assert_eq!(seen.last(), Some(&Event::CalendarSynced { account: s.account.id, changed: true }));
    }
    handle.shutdown();
}

fn lunch(hour: u32) -> rustle_calendar::EventFields {
    use chrono::TimeZone;
    rustle_calendar::EventFields {
        summary: "Lunch".into(),
        location: "Cafe".into(),
        description: "".into(),
        when: rustle_calendar::When::Timed {
            start: chrono::Utc.with_ymd_and_hms(2026, 12, 15, hour, 0, 0).unwrap(),
            end: chrono::Utc.with_ymd_and_hms(2026, 12, 15, hour + 1, 0, 0).unwrap(),
        },
        reminder: rustle_calendar::ReminderChoice::Keep,
    }
}

impl Setup {
    fn work_id(&self) -> rustle_domain::CalendarId {
        self.store.list_calendars(self.account.id).unwrap().into_iter().find(|c| c.url == WORK).unwrap().id
    }

    fn target(&self, url: &str) -> EventTarget {
        let (etag, ics) = self.store.calendar_object(self.work_id(), url).unwrap().unwrap();
        EventTarget { url: url.into(), etag, uid: rustle_calendar::parse(&ics)[0].uid.clone(), recurrence_id: None }
    }

    async fn save(&self, draft: &EventDraft) -> Result<rustle_domain::AccountId, rustle_engine::EngineError> {
        save_event(&self.store, &self.server, self.creds.as_ref(), draft).await
    }
}

#[tokio::test]
async fn replacing_a_calendar_cannot_redirect_a_form_that_is_still_open() {
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.sync_at(1000).await;
    let draft = EventDraft { calendar: s.work_id(), target: None, fields: lunch(11), change_times: true, request: 1 };
    s.server.remove_calendar(WORK);
    let home = "https://dav.example.org/cal/me/home/";
    s.server.add_calendar(home, "Personal");
    s.sync_at(1100).await;
    assert!(s.save(&draft).await.is_err());
    assert!(s.server.event_files(home).is_empty());
}

#[tokio::test]
async fn new_event_goes_to_the_server_and_the_store() {
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.sync_at(1000).await;
    let draft = EventDraft { calendar: s.work_id(), target: None, fields: lunch(11), change_times: true, request: 1 };
    assert_eq!(s.save(&draft).await.unwrap(), s.account.id);

    let files = s.server.event_files(WORK);
    assert_eq!(files.len(), 1);
    assert!(files[0].starts_with(WORK) && files[0].ends_with(".ics"), "{files:?}");
    let on_server = s.server.event_file(WORK, &files[0]).unwrap();
    assert!(on_server.contains("SUMMARY:Lunch") && on_server.contains("DTSTART:20261215T110000Z"), "{on_server}");
    assert_eq!(s.work_events(), vec![on_server], "stored right away, no sync needed");

    // The next sync sees the server's copy is the one we have: nothing to download.
    let r = s.sync_at(1100).await.unwrap();
    assert_eq!((r.fetched, r.removed), (0, 0));
}

#[tokio::test]
async fn changing_an_event_keeps_what_the_form_does_not_show() {
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    let url = "https://dav.example.org/cal/me/work/1.ics";
    let original = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:1\r\nSUMMARY:Standup\r\nDTSTART:20261214T090000Z\r\n\
        DTEND:20261214T091500Z\r\nRRULE:FREQ=DAILY\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT5M\r\nEND:VALARM\r\n\
        END:VEVENT\r\nEND:VCALENDAR\r\n";
    s.server.put_event(WORK, url, original);
    s.sync_at(1000).await;
    let mut fields = lunch(11);
    fields.summary = "Daily standup".into();
    let draft = EventDraft {
        calendar: s.work_id(),
        target: Some(Box::new(s.target(url))),
        fields,
        change_times: false,
        request: 1,
    };
    s.save(&draft).await.unwrap();

    let on_server = s.server.event_file(WORK, url).unwrap();
    assert!(on_server.contains("SUMMARY:Daily standup"), "{on_server}");
    assert!(on_server.contains("RRULE:FREQ=DAILY") && on_server.contains("TRIGGER:-PT5M"), "{on_server}");
    assert!(on_server.contains("DTSTART:20261214T090000Z"), "times kept for a repeating event: {on_server}");
    assert_eq!(s.work_events(), vec![on_server]);
}

#[tokio::test]
async fn a_reminder_chosen_in_rustle_reaches_the_server_and_can_be_changed() {
    use rustle_calendar::{Alarm, ReminderChoice, parse};
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.sync_at(1000).await;
    let with = |reminder| rustle_calendar::EventFields { reminder, ..lunch(11) };
    let new = EventDraft {
        calendar: s.work_id(),
        target: None,
        fields: with(ReminderChoice::Before(30)),
        change_times: true,
        request: 1,
    };
    s.save(&new).await.unwrap();
    let url = s.server.event_files(WORK)[0].clone();
    let alarms = |s: &Setup| parse(&s.server.event_file(WORK, &url).unwrap())[0].alarms.clone();
    assert_eq!(alarms(&s), vec![Alarm::FromStart(-chrono::Duration::minutes(30))]);
    assert_eq!(s.work_events(), vec![s.server.event_file(WORK, &url).unwrap()]);

    let change = |reminder| EventDraft {
        calendar: s.work_id(),
        target: Some(Box::new(s.target(&url))),
        request: 2,
        fields: with(reminder),
        change_times: true,
    };
    s.save(&change(ReminderChoice::Keep)).await.unwrap();
    assert_eq!(alarms(&s).len(), 1, "saving other changes leaves the reminder");
    s.save(&change(ReminderChoice::Before(1440))).await.unwrap();
    let offset = rustle_calendar::IcsDuration { nominal_days: -1, exact_secs: 0 };
    assert_eq!(alarms(&s), vec![Alarm::CalendarDays { offset, from_end: false }]);
    s.save(&change(ReminderChoice::Off)).await.unwrap();
    assert!(alarms(&s).is_empty());
    assert_eq!(s.work_events(), vec![s.server.event_file(WORK, &url).unwrap()]);
}

#[tokio::test]
async fn an_event_changed_elsewhere_is_not_overwritten() {
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    let url = "https://dav.example.org/cal/me/work/1.ics";
    s.server.put_event(WORK, url, &ics("1", "Standup"));
    s.sync_at(1000).await;
    s.server.put_event(WORK, url, &ics("1", "Changed on the phone"));
    let target = s.target(url);
    let draft = EventDraft {
        calendar: s.work_id(),
        target: Some(Box::new(target.clone())),
        fields: lunch(11),
        change_times: true,
        request: 1,
    };
    let err = s.save(&draft).await.unwrap_err();
    assert!(err.to_string().contains("changed somewhere else"), "{err}");
    s.sync_at(1100).await;
    assert!(s.save(&draft).await.is_err(), "the form still has the old version after a sync");
    assert!(delete_event(&s.store, &s.server, s.creds.as_ref(), s.work_id(), &target, false).await.is_err());
    assert!(s.server.event_file(WORK, url).unwrap().contains("Changed on the phone"));
}

#[tokio::test]
async fn a_moved_instance_is_edited_in_place_and_cannot_delete_the_series() {
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    let url = "https://dav.example.org/cal/me/work/1.ics";
    let original = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:u\r\nDTSTART:20261214T090000Z\r\nSUMMARY:Daily\r\n\
        RRULE:FREQ=DAILY\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:u\r\nRECURRENCE-ID:20261215T090000Z\r\n\
        DTSTART:20261215T110000Z\r\nSUMMARY:Moved\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    s.server.put_event(WORK, url, original);
    s.sync_at(1000).await;
    let mut target = s.target(url);
    target.recurrence_id = rustle_calendar::parse(original)[1].recurrence_id.clone();
    assert!(delete_event(&s.store, &s.server, s.creds.as_ref(), s.work_id(), &target, true).await.is_err());
    let draft = EventDraft {
        calendar: s.work_id(),
        target: Some(Box::new(target)),
        fields: lunch(11),
        change_times: false,
        request: 1,
    };
    s.save(&draft).await.unwrap();
    let events = rustle_calendar::parse(&s.server.event_file(WORK, url).unwrap());
    assert_eq!(events[0].summary, "Daily");
    assert_eq!(events[1].summary, "Lunch");
    assert_eq!(events[1].recurrence_id, rustle_calendar::parse(original)[1].recurrence_id);
    let master = s.target(url);
    assert!(delete_event(&s.store, &s.server, s.creds.as_ref(), s.work_id(), &master, false).await.is_err());
    delete_event(&s.store, &s.server, s.creds.as_ref(), s.work_id(), &master, true).await.unwrap();
    assert!(s.server.event_files(WORK).is_empty());
}

#[tokio::test]
async fn deleting_an_event_removes_it_everywhere() {
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    let url = "https://dav.example.org/cal/me/work/1.ics";
    s.server.put_event(WORK, url, &ics("1", "Standup"));
    s.sync_at(1000).await;
    delete_event(&s.store, &s.server, s.creds.as_ref(), s.work_id(), &s.target(url), false).await.unwrap();
    assert!(s.server.event_files(WORK).is_empty());
    assert!(s.work_events().is_empty());
}

#[tokio::test]
async fn a_failed_save_changes_nothing_locally() {
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.sync_at(1000).await;
    s.server.fail_calendar_writes(true);
    let draft = EventDraft { calendar: s.work_id(), target: None, fields: lunch(11), change_times: true, request: 1 };
    assert!(s.save(&draft).await.is_err());
    assert!(s.work_events().is_empty());
    assert!(s.server.event_files(WORK).is_empty());
}

#[test]
fn engine_saves_an_event_then_syncs_the_calendar() {
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    rt.block_on(s.sync_at(1000));
    let handle = calendar_engine(&s);
    let next = || {
        rt.block_on(async { tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await })
            .expect("event in time")
            .unwrap()
    };
    handle.send(Command::SaveEvent(EventDraft {
        calendar: s.work_id(),
        target: None,
        request: 1,
        fields: lunch(11),
        change_times: true,
    }));
    assert_eq!(next(), Event::EventSaved { account: s.account.id, deleted: false, request: 1 });
    assert!(matches!(next(), Event::CalendarSynced { .. }));

    s.server.fail_calendar_writes(true);
    let url = s.server.event_files(WORK).remove(0);
    handle.send(Command::DeleteEvent { calendar: s.work_id(), target: s.target(&url), series: false, request: 2 });
    match next() {
        Event::EventFailed { error, needs_sign_in, request: 2 } => {
            assert!(error.contains("500"), "{error}");
            assert!(!needs_sign_in);
        }
        other => panic!("expected EventFailed, got {other:?}"),
    }
    assert_eq!(s.work_events().len(), 1, "still there after a failed delete");

    // A reply rejected before queueing cannot update the card or write to CalDAV.
    s.server.fail_calendar_writes(false);
    let writes = s.server.calendar_writes();
    handle.send(Command::WriteInviteAnswer {
        account: s.account.id,
        draft: Box::default(),
        invite: invite("no-recipient"),
        answer: rustle_calendar::Answer::Accept,
    });
    assert!(matches!(next(), Event::SendFailed { kept: rustle_engine::Kept::No, .. }));
    assert!(s.store.invite_answer(s.account.id, "no-recipient").unwrap().is_none());
    assert_eq!(s.server.calendar_writes(), writes);
    handle.shutdown();
}

/// A slow calendar sync holds the calendar lock past the next two commands.
#[test]
fn closing_during_calendar_sync_keeps_the_last_reply_in_the_outbox() {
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
    let invite = invite("while-syncing");
    let event = read_invite(&invite).unwrap().event;
    let me = Person { name: "Me".into(), email: "me@example.org".into() };
    for answer in [Answer::Accept, Answer::Decline] {
        let ics = reply_ics(&event, &me, answer, chrono::Utc::now());
        let draft = OutgoingDraft {
            to: vec!["ann@example.org".into()],
            calendar: Some(CalendarPart { method: "REPLY".into(), ics }),
            // Keep SMTP from claiming the first answer before we can replace it.
            send_at: Some(chrono::Utc::now().timestamp_millis() + 60_000),
            ..Default::default()
        };
        handle.send(Command::WriteInviteAnswer { account, draft: Box::new(draft), invite: invite.clone(), answer });
    }
    handle.send(Command::Shutdown);
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    rt.block_on(async {
        let queued = async {
            for _ in 0..2 {
                while !matches!(handle.events.recv().await.unwrap(), Event::SendQueued { .. }) {}
            }
        };
        tokio::time::timeout(Duration::from_secs(5), queued).await.expect("queued while sync is blocked");
    });
    assert_eq!(s.store.invite_answer(account, "while-syncing").unwrap().unwrap().answer, "declined");
    release.send(()).unwrap();
    handle.shutdown();
    let waiting = s.store.outbox_list().unwrap();
    assert_eq!(waiting.len(), 1);
    assert!(waiting[0].draft.calendar.as_ref().unwrap().ics.contains("PARTSTAT=DECLINED"));
    assert_eq!(s.server.calendar_writes(), 0, "the old acceptance must not add the meeting");
}

fn invite(uid: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nSUMMARY:Planning\r\n\
         DTSTART:20261216T090000Z\r\nDTEND:20261216T100000Z\r\nORGANIZER:mailto:ann@example.org\r\n\
         ATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:me@example.org\r\n\
         BEGIN:VALARM\r\nACTION:EMAIL\r\nTRIGGER:-PT5M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    )
}

#[tokio::test]
async fn an_invitation_answer_changes_the_meeting_already_in_the_calendar() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::{AnswerWritten, write_invite_answer};
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    let file = "https://dav.example.org/cal/me/work/m1.ics";
    let stored = invite("m-1@example.org").replace("METHOD:REQUEST\r\n", "");
    s.server.put_event(WORK, file, &stored);
    s.sync_at(1000).await.unwrap();

    let done = write_invite_answer(
        &s.store,
        &s.server,
        s.creds.as_ref(),
        s.account.id,
        &invite("m-1@example.org"),
        Answer::Accept,
    )
    .await
    .unwrap();
    assert_eq!(done, AnswerWritten::Updated);
    let on_server = s.server.event_file(WORK, file).unwrap();
    assert!(on_server.contains("PARTSTAT=ACCEPTED:mailto:me@example.org"), "{on_server}");
    assert!(!on_server.contains("RSVP"));
    assert!(s.store.event_by_uid(s.account.id, "m-1@example.org").unwrap().unwrap().3.contains("PARTSTAT=ACCEPTED"));

    // Changed again: the stored etag is the new one, so the write is allowed.
    write_invite_answer(
        &s.store,
        &s.server,
        s.creds.as_ref(),
        s.account.id,
        &invite("m-1@example.org"),
        Answer::Decline,
    )
    .await
    .unwrap();
    assert!(s.server.event_file(WORK, file).unwrap().contains("PARTSTAT=DECLINED"));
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

#[tokio::test]
async fn an_accepted_invitation_that_is_not_in_the_calendar_is_added_without_its_alarms() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::{AnswerWritten, event_url, write_invite_answer};
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.sync_at(1000).await.unwrap();

    let declined = write_invite_answer(
        &s.store,
        &s.server,
        s.creds.as_ref(),
        s.account.id,
        &invite("m-2@example.org"),
        Answer::Decline,
    )
    .await
    .unwrap();
    assert_eq!(declined, AnswerWritten::Skipped, "a declined meeting is not added");
    assert!(s.server.event_files(WORK).is_empty());

    let done = write_invite_answer(
        &s.store,
        &s.server,
        s.creds.as_ref(),
        s.account.id,
        &invite("m-2@example.org"),
        Answer::Maybe,
    )
    .await
    .unwrap();
    assert_eq!(done, AnswerWritten::Added);
    let on_server = s.server.event_file(WORK, &event_url(WORK, "m-2@example.org")).unwrap();
    assert!(on_server.contains("PARTSTAT=TENTATIVE") && !on_server.contains("METHOD") && !on_server.contains("VALARM"));
    assert!(s.store.calendar_has_uid(s.account.id, "m-2@example.org").unwrap());

    // An invitation for somebody else is left alone.
    let other = invite("m-3@example.org").replace("mailto:me@example.org", "mailto:bob@example.org");
    let skipped =
        write_invite_answer(&s.store, &s.server, s.creds.as_ref(), s.account.id, &other, Answer::Accept).await.unwrap();
    assert_eq!(skipped, AnswerWritten::Skipped);
}

#[tokio::test]
async fn gmail_adds_invitations_itself_so_rustle_does_not() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::{AnswerWritten, write_invite_answer};
    let mut s = setup();
    let id = s.store.insert_account(&preset(Provider::Gmail, "me@gmail.com", "Me")).unwrap();
    s.account = s.store.get_account(id).unwrap();
    let text = invite("m-4@example.org").replace("me@example.org", "me@gmail.com");
    let done = write_invite_answer(&s.store, &s.server, s.creds.as_ref(), id, &text, Answer::Accept).await.unwrap();
    assert_eq!(done, AnswerWritten::Skipped);
}

const FEED: &str = "https://holidays.example.org/be.ics";

fn feed(summary: &str) -> Vec<u8> {
    format!(
        "BEGIN:VCALENDAR\r\nX-WR-CALNAME:Feestdagen\r\nBEGIN:VEVENT\r\nUID:h1\r\nSUMMARY:{summary}\r\nDTSTART;VALUE=DATE:20261225\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    )
    .into_bytes()
}

#[test]
fn web_subscriptions_do_not_report_a_successful_server_sync() {
    let s = setup();
    s.server.serve_web(FEED, "text/calendar", &feed("Kerstmis"));
    let account = s.account.id;
    let handle = calendar_engine(&s);
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    let next = || {
        rt.block_on(async { tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await })
            .expect("event in time")
            .unwrap()
    };
    handle.send(Command::SubscribeCalendar { account, url: FEED.into(), request: 1 });
    assert_eq!(next(), Event::WebCalendarAdded { account, request: 1, name: "Feestdagen".into() });
    let web = s.store.web_calendars(account).unwrap()[0].0.id;
    handle.send(Command::RemoveWebCalendar(web));
    assert_eq!(next(), Event::WebCalendarsChanged { account });
    handle.shutdown();
}

#[tokio::test]
async fn a_web_calendar_is_added_refreshed_and_kept_apart_from_the_server() {
    use rustle_engine::webcal::{REFRESH_SECS, refresh, subscribe};
    let s = setup();
    s.server.serve_web(FEED, "text/calendar", &feed("Kerstmis"));
    let (id, name) =
        subscribe(&s.store, &s.server, s.account.id, "webcal://holidays.example.org/be.ics", 1000).await.unwrap();
    assert_eq!(name, "Feestdagen");
    let cal = s.store.calendar(id).unwrap().unwrap();
    assert!(cal.web, "read-only web calendar");
    assert!(s.store.calendar_objects(id).unwrap()[0].contains("Kerstmis"));
    assert!(subscribe(&s.store, &s.server, s.account.id, FEED, 1000).await.is_err(), "no double subscription");

    // A server sync does not remove it, and a too-early refresh downloads nothing.
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.sync_at(1100).await;
    assert!(s.store.calendar(id).unwrap().is_some());
    let fetches = s.server.web_fetch_count();
    assert!(!refresh(&s.store, &s.server, s.account.id, 1200).await.unwrap());
    assert_eq!(s.server.web_fetch_count(), fetches);

    s.server.serve_web(FEED, "text/calendar", &feed("Kerstdag"));
    assert!(refresh(&s.store, &s.server, s.account.id, 1000 + REFRESH_SECS).await.unwrap());
    let files = s.store.calendar_objects(id).unwrap();
    assert_eq!(files.len(), 1);
    assert!(files[0].contains("Kerstdag"));

    // Something that is no calendar keeps the old events.
    s.server.serve_web(FEED, "text/html", b"<html>Sign in</html>");
    assert!(!refresh(&s.store, &s.server, s.account.id, 1000 + 2 * REFRESH_SECS).await.unwrap());
    assert!(s.store.calendar_objects(id).unwrap()[0].contains("Kerstdag"));

    assert!(s.store.remove_web_calendar(id).unwrap());
    assert!(s.store.calendar(id).unwrap().is_none());
    let work = s.store.list_calendars(s.account.id).unwrap()[0].id;
    assert!(!s.store.remove_web_calendar(work).unwrap(), "server calendars are not removed this way");
}

#[test]
fn the_download_of_a_removed_feed_cannot_replace_or_delay_a_new_feed() {
    let s = setup();
    let old = s.store.add_web_calendar(s.account.id, FEED, "Old").unwrap();
    let in_flight = String::from_utf8(feed("Old")).unwrap();
    assert!(s.store.remove_web_calendar(old).unwrap());
    let new = s.store.add_web_calendar(s.account.id, "https://example.org/new.ics", "New").unwrap();
    assert!(s.store.replace_web_calendar(old, &in_flight, 1000).is_err());
    s.store.web_calendar_tried(old, 1100).unwrap();
    assert!(s.store.calendar_objects(new).unwrap().is_empty());
    assert_eq!(s.store.web_calendars(s.account.id).unwrap()[0].1, None);
}

#[tokio::test]
async fn a_link_that_is_no_calendar_is_not_added() {
    use rustle_engine::webcal::subscribe;
    let s = setup();
    s.server.serve_web(FEED, "text/html", b"<html>Sign in</html>");
    assert!(subscribe(&s.store, &s.server, s.account.id, FEED, 1000).await.is_err());
    assert!(subscribe(&s.store, &s.server, s.account.id, "http://holidays.example.org/be.ics", 1000).await.is_err());
    assert!(s.store.all_calendars().unwrap().is_empty());
}

/// Review: an event change for a web calendar would have gone to the feed's
/// web server with the account's login.
#[tokio::test]
async fn web_calendars_never_get_changes_or_the_login() {
    let s = setup();
    s.server.serve_calendars(HOME);
    let web = s.store.add_web_calendar(s.account.id, FEED, "Feestdagen").unwrap();
    s.store.replace_web_calendar(web, &String::from_utf8(feed("Kerstmis")).unwrap(), 1).unwrap();
    let draft = EventDraft { calendar: web, target: None, fields: lunch(12), change_times: true, request: 1 };
    assert!(save_event(&s.store, &s.server, s.creds.as_ref(), &draft).await.is_err());
    let target = EventTarget { url: FEED.into(), uid: "web".into(), etag: "e".into(), recurrence_id: None };
    assert!(delete_event(&s.store, &s.server, s.creds.as_ref(), web, &target, false).await.is_err());
    assert_eq!(s.server.calendar_writes(), 0);
}

#[tokio::test]
async fn a_failed_calendar_write_is_reported_and_changes_nothing() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::write_invite_answer;
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    let file = "https://dav.example.org/cal/me/work/m5.ics";
    s.server.put_event(WORK, file, &invite("m-5@example.org").replace("METHOD:REQUEST\r\n", ""));
    s.sync_at(1000).await.unwrap();
    s.server.fail_calendar_writes(true);
    let err = write_invite_answer(
        &s.store,
        &s.server,
        s.creds.as_ref(),
        s.account.id,
        &invite("m-5@example.org"),
        Answer::Accept,
    )
    .await;
    assert!(err.is_err());
    assert!(s.store.event_by_uid(s.account.id, "m-5@example.org").unwrap().unwrap().3.contains("NEEDS-ACTION"));
}

/// Review: a mail from someone else must not change a real meeting by reusing its id.
#[tokio::test]
async fn an_invitation_that_reuses_the_id_of_another_organizers_meeting_changes_nothing() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::{AnswerWritten, write_invite_answer};
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    let file = "https://dav.example.org/cal/me/work/board.ics";
    let real = invite("board@example.org").replace("METHOD:REQUEST\r\n", "");
    s.server.put_event(WORK, file, &real);
    s.sync_at(1000).await.unwrap();

    let fake =
        invite("board@example.org").replace("ORGANIZER:mailto:ann@example.org", "ORGANIZER:mailto:mallory@example.net");
    let done =
        write_invite_answer(&s.store, &s.server, s.creds.as_ref(), s.account.id, &fake, Answer::Decline).await.unwrap();
    assert_eq!(done, AnswerWritten::NotMatching);
    assert_eq!(s.server.event_file(WORK, file).unwrap(), real);
    assert_eq!(s.server.calendar_writes(), 0);

    // The same organizer, but another start: not the stored meeting either.
    let moved = invite("board@example.org").replace("DTSTART:20261216T090000Z", "DTSTART:20261218T090000Z");
    let done = write_invite_answer(&s.store, &s.server, s.creds.as_ref(), s.account.id, &moved, Answer::Decline)
        .await
        .unwrap();
    assert_eq!(done, AnswerWritten::NotMatching);
    assert_eq!(s.server.calendar_writes(), 0);

    // One day of a repeating meeting is left to the answer mail.
    let one_day = invite("board@example.org").replace("SUMMARY:", "RECURRENCE-ID:20261216T090000Z\r\nSUMMARY:");
    let done = write_invite_answer(&s.store, &s.server, s.creds.as_ref(), s.account.id, &one_day, Answer::Decline)
        .await
        .unwrap();
    assert_eq!(done, AnswerWritten::Skipped);
    assert_eq!(s.server.calendar_writes(), 0);
}

#[tokio::test]
async fn a_typed_calendar_address_is_used_and_its_domain_trusted() {
    use rustle_engine::calendar::{calendar_address, set_calendar_address};
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.sync_at(1000).await;
    assert_eq!(s.server.calendar_starts(), vec!["https://example.org/.well-known/caldav"]);
    assert_eq!(s.server.calendar_trusted(), rustle_engine::calendar::trusted_hosts(&s.account));

    assert!(set_calendar_address(&s.store, s.account.id, "http://caldav.icloud.com").is_err());
    assert_eq!(calendar_address(&s.store, s.account.id).unwrap(), None, "a refused address is not kept");

    let saved = set_calendar_address(&s.store, s.account.id, "caldav.icloud.com").unwrap();
    assert_eq!(saved.as_deref(), Some("https://caldav.icloud.com/"));
    assert!(s.store.list_calendars(s.account.id).unwrap().is_empty(), "the old server's calendars are gone");
    s.sync_at(1100).await.expect("found again from the typed address");
    assert_eq!(s.server.calendar_starts().last().map(String::as_str), Some("https://caldav.icloud.com/"));
    assert!(s.server.calendar_trusted().contains(&"*.icloud.com".to_string()));

    // Nothing found at a typed address is an error the user sees, and no week-long wait.
    set_calendar_address(&s.store, s.account.id, "https://dav.wrong.example/").unwrap();
    s.server.stop_serving_calendars();
    let err = sync_calendars_at(&s.store, &s.server, s.creds.as_ref(), &s.account, 1150).await.unwrap_err();
    assert!(err.to_string().contains("calendar address"), "{err}");
    assert_eq!(s.store.dav_endpoint(s.account.id, CALDAV).unwrap(), None, "not remembered as 'no calendar'");
    s.server.serve_calendars(HOME);

    set_calendar_address(&s.store, s.account.id, "").unwrap();
    s.sync_at(1200).await;
    assert_eq!(s.server.calendar_starts().last().map(String::as_str), Some("https://example.org/.well-known/caldav"));
    assert!(!s.server.calendar_trusted().contains(&"*.icloud.com".to_string()));
}

/// Review: a sync that was running when the user saved another address
/// stored the old server again, and the new address was never used.
#[tokio::test]
async fn a_calendar_address_saved_during_a_sync_wins() {
    use rustle_engine::calendar::{calendar_address, set_calendar_address};
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    let (store, account) = (s.store.clone(), s.account.id);
    s.server.during_calendar_list(move || {
        set_calendar_address(&store, account, "caldav.icloud.com").unwrap();
    });
    s.sync_at(1000).await.expect("synced from the new address");
    assert_eq!(calendar_address(&s.store, account).unwrap().as_deref(), Some("https://caldav.icloud.com/"));
    assert_eq!(s.server.calendar_starts().last().map(String::as_str), Some("https://caldav.icloud.com/"));
    assert!(s.server.calendar_trusted().contains(&"*.icloud.com".to_string()));
    assert_eq!(s.store.list_calendars(account).unwrap().len(), 1, "the calendars of the round that counted");
}

/// Web calendars are read-only copies of someone else's feed: an invitation
/// answer never changes one, and a meeting there does not count as "in your calendar".
#[tokio::test]
async fn an_invitation_answer_skips_web_calendars() {
    use rustle_calendar::Answer;
    use rustle_engine::calendar::{AnswerWritten, event_url, write_invite_answer};
    let s = setup();
    let web = s.store.add_web_calendar(s.account.id, FEED, "Feestdagen").unwrap();
    let in_feed = invite("m-5@example.org").replace("METHOD:REQUEST\r\n", "");
    s.store.replace_web_calendar(web, &in_feed, 1).unwrap();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.sync_at(1000).await.unwrap();
    assert_eq!(s.store.event_by_uid(s.account.id, "m-5@example.org").unwrap(), None);

    let done = write_invite_answer(
        &s.store,
        &s.server,
        s.creds.as_ref(),
        s.account.id,
        &invite("m-5@example.org"),
        Answer::Accept,
    )
    .await
    .unwrap();
    assert_eq!(done, AnswerWritten::Added, "added to the server calendar, not the web one");
    assert!(s.server.event_file(WORK, &event_url(WORK, "m-5@example.org")).is_some());
    assert_eq!(s.store.calendar_objects(web).unwrap(), vec![in_feed], "the web calendar is unchanged");
}
