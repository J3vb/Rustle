//! Exercise the real CalDAV parser before calendar reconciliation touches the store.

use rustle_engine::{EngineError, ImapBackend};
use tokio::net::TcpListener;

use super::*;

#[path = "../support/dav.rs"]
mod dav;

fn successful(properties: &str) -> String {
    format!("<propstat><prop>{properties}</prop><status>HTTP/1.1 200 OK</status></propstat>")
}

async fn listing(server: &TcpListener, statuses: &str) {
    let discovery = r#"<multistatus xmlns="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
        <response><href>/discovery/</href><propstat><prop>
         <c:calendar-home-set><href>/empty/</href><href>/home/</href></c:calendar-home-set>
        </prop><status>HTTP/1.1 200 OK</status></propstat></response>
    </multistatus>"#;
    dav::reply(server, "PROPFIND /discovery/ ", "calendar-home-set", discovery).await;
    let empty = r#"<multistatus xmlns="DAV:"><response><href>/empty/</href>
        <propstat><prop><resourcetype><collection/></resourcetype></prop>
         <status>HTTP/1.1 200 OK</status></propstat></response></multistatus>"#;
    dav::reply(server, "PROPFIND /empty/ ", "resourcetype", empty).await;
    home_listing(server, statuses).await;
}

async fn home_listing(server: &TcpListener, statuses: &str) {
    let xml = format!(
        r#"<multistatus xmlns="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
      <response><href>/home/</href><propstat><prop>
       <resourcetype><collection/></resourcetype>
       <c:supported-calendar-component-set> <!-- empty --> </c:supported-calendar-component-set>
      </prop><status>HTTP/1.1 200 OK</status></propstat></response>
      <response><href>/home/work/</href>{statuses}</response>
    </multistatus>"#
    );
    dav::reply(server, "PROPFIND /home/ ", "supported-calendar-component-set", &xml).await;
}

#[tokio::test]
async fn incomplete_component_set_preserves_the_calendar_and_its_events() {
    let calendar = "<resourcetype><collection/><c:calendar/></resourcetype>";
    for malformed in ["<c:comp/>", r#"<c:comp c:name="VEVENT"/>"#] {
        let properties = format!(
            r#"{calendar}<c:supported-calendar-component-set>
                <c:comp name="VTODO"/>{malformed}
            </c:supported-calendar-component-set>"#
        );
        check_preserved(&properties).await;
    }
    // Reading only the first prop would turn an existing calendar into an ordinary collection.
    let split = format!("<resourcetype><collection/></resourcetype></prop><prop>{calendar}");
    check_preserved(&split).await;
}

#[tokio::test]
async fn contradictory_resource_types_cannot_remove_an_existing_calendar() {
    let events = r#"<c:supported-calendar-component-set><c:comp name="VEVENT"/></c:supported-calendar-component-set>"#;
    for marker in ["<calendar/>", "<c:Calendar/>", "<collection><c:calendar/></collection>", ""] {
        let properties = format!("<resourcetype><collection/>{marker}</resourcetype>{events}");
        check_preserved(&properties).await;
    }
    check_preserved("<resourcetype><collection/><calendar/></resourcetype>").await;
    let text = "<c:supported-calendar-component-set> VEVENT </c:supported-calendar-component-set>";
    check_preserved(&format!("<resourcetype><collection/></resourcetype>{text}")).await;
}

#[tokio::test]
async fn conflicting_component_statuses_preserve_the_calendar_and_allow_an_update() {
    let tasks = r#"<resourcetype><collection/><c:calendar/></resourcetype>
        <c:supported-calendar-component-set><c:comp name="VTODO"/></c:supported-calendar-component-set>"#;
    let todo = successful(tasks);
    let failed = "<propstat><prop><c:supported-calendar-component-set/></prop>
        <status>HTTP/1.1 500 Error</status></propstat>";
    check_statuses(&format!("{todo}{failed}")).await;
    check_statuses(&format!("{failed}{todo}")).await;
}

async fn check_preserved(properties: &str) {
    check_statuses(&successful(properties)).await;
}

async fn check_statuses(statuses: &str) {
    let mut s = setup();
    s.account.config.imap.host = "127.0.0.1".into();
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let home = format!("http://{}/home/", server.local_addr().unwrap());
    let work = format!("{home}work/");
    let url = format!("{work}1.ics");
    let file = ics("1", "Standup");
    let account = s.account.id;
    let start = format!("http://{}/discovery/", server.local_addr().unwrap());
    let manual = rustle_engine::calendar::CALDAV_MANUAL;
    s.store.set_dav_endpoint(account, manual, Some(&start), 1000).unwrap();

    s.store.set_dav_endpoint(account, CALDAV, Some(&home), 1000).unwrap();
    let id = s.store.upsert_calendar(account, &work, "Work", None).unwrap();
    s.store.upsert_calendar_object(id, &url, "v1", &file).unwrap();
    s.store.set_calendar_ctag(id, Some("c1")).unwrap();
    let before = s.store.list_calendars(account).unwrap();

    let sync = sync_calendars_at(&s.store, &ImapBackend, s.creds.as_ref(), &s.account, 1100);
    let run = async { tokio::join!(sync, listing(&server, statuses)) };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(10), run).await.unwrap();
    assert!(matches!(result, Err(EngineError::Server(s)) if s.contains("incomplete calendar listing")));
    assert_eq!(s.store.list_calendars(account).unwrap(), before);
    assert_eq!(s.store.calendar_ctag(id).unwrap().as_deref(), Some("c1"));
    let previous = Some(("v1".into(), file));
    assert_eq!(s.store.calendar_object(id, &url).unwrap(), previous);

    let valid = r#"<resourcetype><collection/><c:calendar/></resourcetype>
        <displayname>Work</displayname><getctag xmlns="http://calendarserver.org/ns/">c1</getctag>
        <c:supported-calendar-component-set><c:comp name="VEVENT"/></c:supported-calendar-component-set>"#;
    let accepted = successful(valid);
    let retry = sync_calendars_at(&s.store, &ImapBackend, s.creds.as_ref(), &s.account, 1200);
    let run = async { tokio::join!(retry, listing(&server, &accepted)) };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(10), run).await.unwrap();
    let report = result.unwrap().unwrap();
    assert_eq!((report.calendars, report.failed, report.fetched), (1, 0, 0));
    assert_eq!(s.store.calendar_object(id, &url).unwrap(), previous);

    let changed = ics("1", "Rescheduled").replace("\r\n", "\n");
    let serve = async {
        listing(&server, &accepted.replace(">c1<", ">c2<")).await;
        for (request, data) in [
            ("calendar-query", String::new()),
            ("calendar-multiget", format!("<c:calendar-data>{changed}</c:calendar-data>")),
        ] {
            let xml = format!(
                r#"<multistatus xmlns="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
                <response><href>/home/work/1.ics</href><propstat><prop><getetag>v2</getetag>{data}</prop>
                <status>HTTP/1.1 200 OK</status></propstat></response></multistatus>"#
            );
            dav::reply(&server, "REPORT /home/work/ ", request, &xml).await;
        }
    };
    let update = sync_calendars_at(&s.store, &ImapBackend, s.creds.as_ref(), &s.account, 1300);
    let run = async { tokio::join!(update, serve) };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(10), run).await.unwrap();
    let report = result.unwrap().unwrap();
    assert_eq!((report.calendars, report.failed, report.fetched), (1, 0, 1));
    assert_eq!(s.store.calendar_ctag(id).unwrap().as_deref(), Some("c2"));
    assert_eq!(s.store.calendar_object(id, &url).unwrap(), Some(("v2".into(), changed)));
}

#[tokio::test]
async fn a_moved_calendar_keeps_cached_events_until_its_new_home_is_read() {
    const MOVED_HOME: &str = "https://dav.example.org/cal/moved/";
    const MOVED: &str = "https://dav.example.org/cal/moved/work/";
    let s = setup();
    let account = s.account.id;
    let old_event = format!("{WORK}1.ics");
    let moved_event = format!("{MOVED}1.ics");
    let original = ics("1", "Standup");
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.server.put_event(WORK, &old_event, &original);
    assert_eq!(s.sync_at(1000).await.unwrap().fetched, 1);
    assert_eq!(s.store.dav_endpoint(account, CALDAV).unwrap().unwrap().url.as_deref(), Some(HOME));
    let old_id = s.work_id();
    let previous = s.store.calendar_object(old_id, &old_event).unwrap();

    s.server.remove_calendar(WORK);
    s.server.serve_calendar_homes(&[HOME, MOVED_HOME]);
    s.server.add_calendar(MOVED, "Work");
    s.server.put_event(MOVED, &moved_event, &original);
    s.server.break_calendar_home(MOVED_HOME, true);
    let sync = |now| sync_calendars_at(&s.store, &s.server, s.creds.as_ref(), &s.account, now);
    let failed = sync(1100).await;
    assert_eq!(s.store.calendar_object(old_id, &old_event).unwrap(), previous);
    assert!(failed.is_err());

    s.server.break_calendar_home(MOVED_HOME, false);
    s.server.break_calendar(MOVED, true);
    assert_eq!(s.sync_at(1200).await.unwrap().failed, 1);
    assert_eq!(s.store.calendar_object(old_id, &old_event).unwrap(), previous);
    s.server.break_calendar(MOVED, false);
    assert_eq!(s.sync_at(1300).await.unwrap().fetched, 1);
    let calendars = s.store.list_calendars(account).unwrap();
    assert_eq!(calendars.len(), 1);
    assert_eq!(calendars[0].url, MOVED);
    let moved_id = calendars[0].id;
    assert_eq!(s.store.calendar_objects(moved_id).unwrap(), [original]);

    s.server.delete_event(MOVED, &moved_event);
    assert_eq!(s.sync_at(1400).await.unwrap().removed, 1);
    assert!(s.store.calendar_objects(moved_id).unwrap().is_empty());
}

#[tokio::test]
async fn the_old_calendar_keeps_its_events_when_the_destination_report_fails() {
    const HOME_B: &str = "https://dav.example.org/cal/other/";
    const MOVED: &str = "https://dav.example.org/cal/other/work/";
    let s = setup();
    let original = ics("1", "Standup");
    let file = format!("{WORK}1.ics");
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.server.put_event(WORK, &file, &original);
    s.sync_at(1000).await;
    let before = s.work_events();
    let tag = s.store.calendar_ctag(s.work_id()).unwrap();

    // The old collection is still listed, but the meeting now lives under the second home.
    s.server.serve_calendar_homes(&[HOME, HOME_B]);
    s.server.delete_event(WORK, &file);
    s.server.add_calendar(MOVED, "Work");
    s.server.put_event(MOVED, &format!("{MOVED}1.ics"), &original);
    s.server.break_calendar(MOVED, true);
    assert_eq!(s.sync_at(1100).await.unwrap().failed, 1);
    assert_eq!(s.work_events(), before);
    assert_eq!(s.store.calendar_ctag(s.work_id()).unwrap(), tag);
    s.server.break_calendar(MOVED, false);
    let report = s.sync_at(1200).await.unwrap();
    assert_eq!((report.fetched, report.removed), (1, 1));
    assert!(s.work_events().is_empty());
}

#[tokio::test]
async fn a_broken_calendar_does_not_block_deletions_in_an_independent_calendar() {
    const PERSONAL: &str = "https://dav.example.org/cal/me/personal/";
    let s = setup();
    let deleted = format!("{WORK}deleted.ics");
    let kept = format!("{WORK}kept.ics");
    let private = format!("{PERSONAL}private.ics");
    let private_event = ics("private", "Private");
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.server.add_calendar(PERSONAL, "Personal");
    s.server.put_event(WORK, &deleted, &ics("deleted", "Deleted"));
    s.server.put_event(WORK, &kept, &ics("kept", "Before"));
    s.server.put_event(PERSONAL, &private, &private_event);
    s.sync_at(1000).await.unwrap();
    let personal = s.store.event_by_uid(s.account.id, "private").unwrap().unwrap().0;
    let personal_tag = s.store.calendar_ctag(personal).unwrap();

    let updated = ics("kept", "After");
    s.server.delete_event(WORK, &deleted);
    s.server.put_event(WORK, &kept, &updated);
    s.server.put_event(PERSONAL, &private, &ics("private", "Unavailable"));
    s.server.break_calendar(PERSONAL, true);
    let partial = s.sync_at(1100).await.unwrap();
    assert_eq!((partial.failed, partial.fetched, partial.removed), (1, 1, 1));
    assert_eq!(s.work_events(), [updated]);
    assert_eq!(s.store.calendar_objects(personal).unwrap(), [private_event]);
    assert_eq!(s.store.calendar_ctag(personal).unwrap(), personal_tag);
    let retry = s.sync_at(1200).await.unwrap();
    assert_eq!((retry.failed, retry.fetched, retry.removed), (1, 0, 0));
}

#[tokio::test]
async fn a_calendar_with_no_readable_snapshot_does_not_block_deletion_in_its_home() {
    const PERSONAL: &str = "https://dav.example.org/cal/me/personal/";
    let s = setup();
    let deleted = format!("{WORK}deleted.ics");
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.server.add_calendar(PERSONAL, "Personal");
    s.server.put_event(WORK, &deleted, &ics("deleted", "Deleted"));
    s.server.break_calendar(PERSONAL, true);
    assert_eq!(s.sync_at(1000).await.unwrap().failed, 1);

    s.server.delete_event(WORK, &deleted);
    let partial = s.sync_at(1100).await.unwrap();
    assert_eq!((partial.failed, partial.removed), (1, 1));
    assert!(s.work_events().is_empty());
}

#[tokio::test]
async fn clearing_the_last_retained_event_refreshes_the_calendar_even_without_new_files() {
    const PERSONAL: &str = "https://dav.example.org/cal/me/personal/";
    let s = setup();
    let deleted = format!("{WORK}deleted.ics");
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.server.put_event(WORK, &deleted, &ics("deleted", "Deleted"));
    s.sync_at(1000).await.unwrap();

    s.server.add_calendar(PERSONAL, "Personal");
    s.server.break_calendar(PERSONAL, true);
    s.server.delete_event(WORK, &deleted);
    let partial = s.sync_at(1100).await.unwrap();
    assert_eq!((partial.failed, partial.removed), (1, 1));

    s.server.break_calendar(PERSONAL, false);
    let complete = s.sync_at(1200).await.unwrap();
    assert_eq!((complete.failed, complete.fetched, complete.removed), (0, 0, 0));
    assert!(complete.changed(), "drop the retained copy from the view");
    assert!(!s.sync_at(1300).await.unwrap().changed());
}

#[tokio::test]
async fn an_event_can_reappear_after_a_partial_sync_removed_its_old_location() {
    const PERSONAL: &str = "https://dav.example.org/cal/me/personal/";
    for returns in [false, true] {
        let s = setup();
        let original = ics("move", "Standup");
        let from = format!("{WORK}move.ics");
        let to = format!("{PERSONAL}move.ics");
        s.server.serve_calendars(HOME);
        s.server.add_calendar(WORK, "Work");
        s.server.add_calendar(PERSONAL, "Personal");
        s.server.put_event(WORK, &from, &original);
        s.sync_at(1000).await.unwrap();

        s.server.delete_event(WORK, &from);
        s.server.put_event(PERSONAL, &to, &original);
        s.server.break_calendar(PERSONAL, true);
        let partial = s.sync_at(1100).await.unwrap();
        assert_eq!((partial.failed, partial.removed), (1, 1));
        assert!(s.work_events().is_empty());
        assert!(!s.store.calendar_has_uid(s.account.id, "move").unwrap());

        let replacement = ics("replacement", "Review");
        if returns {
            s.server.delete_event(PERSONAL, &to);
            s.server.put_event(WORK, &from, &original);
        } else {
            s.server.put_event(WORK, &from, &replacement);
        }
        let partial = s.sync_at(1200).await.unwrap();
        assert_eq!((partial.failed, partial.fetched, partial.removed), (1, 1, 0));
        s.server.break_calendar(PERSONAL, false);
        let complete = s.sync_at(1300).await.unwrap();
        assert_eq!((complete.failed, complete.fetched, complete.removed), (0, usize::from(!returns), 0));

        let (id, url, _, file) = s.store.event_by_uid(s.account.id, "move").unwrap().unwrap();
        assert_eq!(file, original);
        if returns {
            assert_eq!(id, s.work_id());
            assert_eq!(url, from);
        } else {
            assert_ne!(id, s.work_id());
            assert_eq!(url, to);
            assert_eq!(s.work_events(), [replacement]);
        }
    }
}

#[tokio::test]
async fn discovery_failure_is_never_counted_as_a_failed_calendar() {
    for (broken, expected) in [
        (false, "Could not refresh the calendar list. Will retry."),
        (true, "Could not sync 1 of 1 calendars. Will retry."),
    ] {
        let s = setup();
        let account = s.account.id;
        s.server.serve_calendars(HOME);
        s.server.add_calendar(WORK, "Work");
        s.sync_at(1000).await.unwrap();
        let work = s.work_id();
        s.server.stop_serving_calendars();
        s.server.remove_calendar(WORK);
        if broken {
            let other = "https://dav.example.org/cal/me/other/";
            s.server.add_calendar(other, "Other");
            s.server.break_calendar(other, true);
        }

        let handle = calendar_engine(&s);
        handle.send(Command::SyncAccount(account));
        loop {
            let event = tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.unwrap().unwrap();
            match event {
                Event::CalendarSynced { .. } => panic!("missing discovery failure"),
                Event::CalendarFailed { error, .. } => {
                    assert_eq!(error, expected);
                    break;
                }
                _ => {}
            }
        }
        handle.shutdown();
        assert_eq!(s.work_id(), work, "a cached home cannot confirm calendar removals");
    }
}

#[tokio::test]
async fn incomplete_discovery_can_refresh_a_known_calendar_without_pruning_other_homes() {
    refresh_after_partial_discovery(false, false).await;
}

#[tokio::test]
async fn calendar_updates_continue_when_only_discovery_requires_a_different_login() {
    refresh_after_partial_discovery(true, false).await;
}

#[tokio::test]
async fn calendar_sync_reports_auth_when_the_cached_home_also_rejects_the_login() {
    refresh_after_partial_discovery(true, true).await;
}

async fn refresh_after_partial_discovery(unauthorized: bool, home_rejects: bool) {
    let mut s = setup();
    s.account.config.imap.host = "127.0.0.1".into();
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", server.local_addr().unwrap());
    let account = s.account.id;
    let manual = rustle_engine::calendar::CALDAV_MANUAL;
    s.store.set_dav_endpoint(account, manual, Some(&format!("{origin}/discovery/")), 1000).unwrap();
    s.store.set_dav_endpoint(account, CALDAV, Some(&format!("{origin}/home/")), 1000).unwrap();
    let id = s.store.upsert_calendar(account, &format!("{origin}/home/work/"), "Before", None).unwrap();
    s.store.set_calendar_ctag(id, Some("c1")).unwrap();
    let other = s.store.upsert_calendar(account, &format!("{origin}/other/work/"), "Other", None).unwrap();
    let replies = tokio::spawn(async move {
        let discovery = r#"<multistatus xmlns="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
         <response><href>/discovery/</href><propstat><prop>
          <c:calendar-home-set><href>/home/</href><href/></c:calendar-home-set>
         </prop><status>HTTP/1.1 200 OK</status></propstat></response></multistatus>"#;
        if unauthorized {
            dav::reject(&server, "PROPFIND /discovery/ ", "calendar-home-set").await;
        } else {
            dav::reply(&server, "PROPFIND /discovery/ ", "calendar-home-set", discovery).await;
        }
        if home_rejects {
            dav::reject(&server, "PROPFIND /home/ ", "supported-calendar-component-set").await;
            return;
        }
        let props = r#"<resourcetype><collection/><c:calendar/></resourcetype>
          <displayname>Updated</displayname><getctag xmlns="http://calendarserver.org/ns/">c1</getctag>
          <c:supported-calendar-component-set><c:comp name="VEVENT"/></c:supported-calendar-component-set>"#;
        home_listing(&server, &successful(props)).await;
    });
    let sync = sync_calendars_at(&s.store, &ImapBackend, s.creds.as_ref(), &s.account, 1100);
    let result = tokio::time::timeout(Duration::from_secs(10), sync).await.unwrap();
    if home_rejects {
        assert!(result.unwrap_err().is_auth());
        tokio::time::timeout(Duration::from_secs(10), replies).await.unwrap().unwrap();
        return;
    }
    let calendars = s.store.list_calendars(account).unwrap();
    assert!(calendars.iter().any(|c| c.id == id && c.name == "Updated"));
    assert!(calendars.iter().any(|c| c.id == other));
    let report = result.unwrap().unwrap();
    assert!(report.discovery_failed);
    assert_eq!((report.failed, report.calendars), (0, 1));
    replies.await.unwrap();
}

#[tokio::test]
async fn a_large_valid_interval_does_not_block_independent_caldav_changes() {
    use rustle_calendar::{DisplayZone, expand_for_reminders, expand_with_status, parse};

    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    let series_url = format!("{WORK}series.ics");
    let meeting_url = format!("{WORK}meeting.ics");
    let removed_url = format!("{WORK}removed.ics");
    let weekly = |interval| {
        ics("weekly", "Weekly check").replace(
            "END:VEVENT",
            &format!(
                "RRULE:FREQ=MINUTELY;INTERVAL={interval};COUNT=2\r\n\
                 BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VEVENT"
            ),
        )
    };
    s.server.put_event(WORK, &series_url, &weekly(1));
    s.server.put_event(WORK, &meeting_url, &ics("meeting", "Before"));
    s.server.put_event(WORK, &removed_url, &ics("removed", "Cancelled"));
    assert_eq!(s.sync_at(1000).await.unwrap().fetched, 3);

    let revised = ics("meeting", "After");
    s.server.put_event(WORK, &series_url, &weekly(10080));
    s.server.put_event(WORK, &meeting_url, &revised);
    s.server.delete_event(WORK, &removed_url);
    let report = s.sync_at(1100).await.unwrap();
    assert_eq!((report.failed, report.fetched, report.removed), (0, 2, 1));
    let id = s.work_id();
    assert_eq!(s.store.calendar_object(id, &meeting_url).unwrap().unwrap().1, revised);
    let (_, stored) = s.store.calendar_object(id, &series_url).unwrap().unwrap();
    assert_eq!(stored, weekly(10080));
    assert!(s.store.calendar_object(id, &removed_url).unwrap().is_none());

    let events = parse(&stored);
    let at = |day, hour, minute| {
        chrono::NaiveDate::from_ymd_opt(2026, 12, day).unwrap().and_hms_opt(hour, minute, 0).unwrap()
    };
    let zone = DisplayZone::Zone("UTC".parse().unwrap());
    let full = expand_with_status(&events, at(14, 0, 0), at(31, 0, 0), &zone);
    assert!(!full.truncated);
    let times: Vec<_> = full.occurrences.iter().map(|event| (event.start, event.reminders.as_slice())).collect();
    assert_eq!(times, [(at(14, 9, 0), [at(14, 8, 45)].as_slice()), (at(21, 9, 0), [at(21, 8, 45)].as_slice())]);

    let later = expand_with_status(&events, at(21, 8, 40), at(21, 10, 0), &zone);
    assert!(!later.truncated);
    assert_eq!(later.occurrences, full.occurrences[1..]);

    let reminders = expand_for_reminders(&events, at(21, 8, 40), at(21, 10, 0), &zone);
    assert!(!reminders.truncated);
    assert_eq!(reminders.occurrences, full.occurrences[1..]);
}
