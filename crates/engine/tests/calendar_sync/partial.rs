//! One bad event file, or one calendar that stays broken, must not stop the rest.
//! Review of 22 December 2026: C2, C5 and E4.

use rustle_engine::calendar::INCOMPLETE_HOLD_SECS;

use super::*;

const PERSONAL: &str = "https://dav.example.org/cal/me/personal/";

fn file(calendar: &str, name: &str) -> String {
    format!("{calendar}{name}.ics")
}

fn wrapped(body: &str) -> String {
    format!("BEGIN:VCALENDAR\n{body}\nEND:VCALENDAR\n")
}

impl Setup {
    fn id_of(&self, url: &str) -> rustle_domain::CalendarId {
        self.store.list_calendars(self.account.id).unwrap().into_iter().find(|c| c.url == url).unwrap().id
    }

    fn stored(&self, calendar: &str, name: &str) -> Option<String> {
        self.store.calendar_object(self.id_of(calendar), &file(calendar, name)).unwrap().map(|(_, ics)| ics)
    }

    fn kept_copies(&self, calendar: &str) -> usize {
        self.store.pending_calendar_removals(self.id_of(calendar)).unwrap().len()
    }
}

/// C2 and E4: the old tests changed only the bad file, so they never showed
/// that its good neighbours in the same download were thrown away with it.
#[tokio::test]
async fn an_unreadable_event_is_skipped_and_the_rest_of_the_calendar_still_syncs() {
    for body in [
        "BEGIN:VEVENT\nUID:1\nEND:VEVENT",
        "BEGIN:VEVENT\nDTSTART:20261214T090000Z\nEND:VEVENT",
        "BEGIN:VEVENT\nUID:1\nBEGIN:VALARM\nDTSTART:20261214T090000Z\nEND:VALARM\nEND:VEVENT",
        "BEGIN:VEVENT\nUID:1\nDTSTART:20260230T090000Z\nEND:VEVENT",
        "BEGIN:VEVENT\nUID:1\nDTSTART:20261214T090000Z\nRRULE:FREQ=DAILY\nEND:VEVENT\n\
         BEGIN:VEVENT\nUID:1\nRECURRENCE-ID:20261215T090000Z\nDTSTART:bad\nEND:VEVENT",
        // What other calendar programs really write now and then.
        "BEGIN:VEVENT\nUID:1\nDTSTART:20261214T090000Z\nEXDATE:\nEND:VEVENT",
        "BEGIN:VEVENT\nUID:1\nDTSTART:20261214T090000Z\nDTEND:\nEND:VEVENT",
        "BEGIN:VEVENT\nUID:1\nDTSTART:20261214T090000Z\nRRULE:FREQ=DAILY;INTERVAL=0\nEND:VEVENT",
        "BEGIN:VEVENT\nUID:1\nDTSTART:20261214T0900\nEND:VEVENT",
    ] {
        let s = setup();
        s.server.serve_calendars(HOME);
        s.server.add_calendar(WORK, "Work");
        s.server.put_event(WORK, &file(WORK, "1"), &ics("1", "Standup"));
        s.server.put_event(WORK, &file(WORK, "gone"), &ics("gone", "Cancelled"));
        s.sync_at(1000).await;

        s.server.put_event(WORK, &file(WORK, "1"), &wrapped(body));
        s.server.put_event(WORK, &file(WORK, "2"), &ics("2", "Review"));
        s.server.delete_event(WORK, &file(WORK, "gone"));
        let report = s.sync_at(1100).await.unwrap();
        assert_eq!((report.failed, report.unreadable, report.fetched, report.removed), (0, 1, 1, 1), "{body}");
        assert_eq!(s.stored(WORK, "1"), Some(ics("1", "Standup")), "the last good copy stays");
        assert_eq!(s.stored(WORK, "2"), Some(ics("2", "Review")), "the new meeting arrives");
        assert_eq!(s.stored(WORK, "gone"), None, "the deleted meeting goes");
        assert_eq!(s.kept_copies(WORK), 0);

        // The server's file is what it is: nothing is asked again until the calendar changes.
        let traffic = s.server.calendar_traffic();
        assert!(!s.sync_at(1200).await.unwrap().changed());
        assert_eq!(s.server.calendar_traffic(), traffic);

        let fixed = ics("1", "Rescheduled");
        s.server.put_event(WORK, &file(WORK, "1"), &fixed);
        let report = s.sync_at(1300).await.unwrap();
        assert_eq!((report.unreadable, report.fetched), (0, 1));
        assert_eq!(s.stored(WORK, "1"), Some(fixed));
    }
}

/// A file that did not arrive whole may be a download gone wrong: the good
/// files are stored, removals wait, and the calendar is asked again.
#[tokio::test]
async fn a_damaged_download_stores_the_good_files_and_is_asked_again() {
    for damaged in [
        "",
        "<html>Unavailable</html>",
        "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:2\nDTSTART:20261214T090000Z\nEND:VEVENT",
        "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:2\nEND:VCALENDAR",
        "BEGIN:VCALENDAR\nEND:VCALENDAR",
    ] {
        let s = setup();
        s.server.serve_calendars(HOME);
        s.server.add_calendar(WORK, "Work");
        s.server.put_event(WORK, &file(WORK, "gone"), &ics("gone", "Cancelled"));
        s.sync_at(1000).await;
        let tag = s.store.calendar_ctag(s.work_id()).unwrap();

        s.server.put_event(WORK, &file(WORK, "2"), damaged);
        s.server.put_event(WORK, &file(WORK, "3"), &ics("3", "Review"));
        s.server.delete_event(WORK, &file(WORK, "gone"));
        let report = s.sync_at(1100).await.unwrap();
        assert_eq!((report.failed, report.unreadable, report.fetched, report.removed), (1, 0, 1, 0), "{damaged}");
        assert_eq!(s.stored(WORK, "3"), Some(ics("3", "Review")), "the good neighbour is stored");
        assert_eq!(s.stored(WORK, "2"), None);
        assert!(s.stored(WORK, "gone").is_some(), "nothing is removed on a damaged download");
        assert_eq!(s.store.calendar_ctag(s.work_id()).unwrap(), tag, "so the next round asks again");

        s.server.put_event(WORK, &file(WORK, "2"), &ics("2", "Planning"));
        let report = s.sync_at(1200).await.unwrap();
        assert_eq!((report.failed, report.fetched, report.removed), (0, 1, 1));
        assert_eq!(s.work_events().len(), 2);
    }
}

#[tokio::test]
async fn a_listed_file_that_never_arrives_does_not_stop_the_rest() {
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.server.put_event(WORK, &file(WORK, "1"), &ics("1", "Standup"));
    s.server.put_event(WORK, &file(WORK, "lost"), &ics("lost", "Never downloaded"));
    s.server.withhold_event(&file(WORK, "lost"));

    let report = s.sync_at(1000).await.unwrap();
    assert_eq!((report.failed, report.fetched), (1, 1));
    assert_eq!(s.work_events(), vec![ics("1", "Standup")], "a first sync is not left empty");

    s.server.put_event(WORK, &file(WORK, "2"), &ics("2", "Review"));
    let report = s.sync_at(1100).await.unwrap();
    assert_eq!((report.failed, report.fetched), (1, 1), "only the new file and the lost one are asked for");
    assert_eq!(s.work_events().len(), 2);
}

/// C5: a calendar that stays broken kept every meeting deleted elsewhere as a
/// read-only copy (with its reminder) for ever.
#[tokio::test]
async fn a_calendar_that_stays_broken_holds_removals_back_for_a_week_at_most() {
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.server.add_calendar(PERSONAL, "Personal");
    for name in ["a", "b", "c"] {
        s.server.put_event(WORK, &file(WORK, name), &ics(name, name));
    }
    s.sync_at(1000).await;

    let start = 10_000;
    s.server.put_event(PERSONAL, &file(PERSONAL, "new"), &ics("new", "Unavailable"));
    s.server.break_calendar(PERSONAL, true);
    s.server.delete_event(WORK, &file(WORK, "a"));
    let report = s.sync_at(start).await.unwrap();
    assert_eq!((report.failed, report.removed), (1, 1));
    assert_eq!(s.kept_copies(WORK), 1, "it may have moved into the calendar that cannot be read");

    s.server.delete_event(WORK, &file(WORK, "b"));
    s.sync_at(start + INCOMPLETE_HOLD_SECS - 1).await.unwrap();
    assert_eq!(s.kept_copies(WORK), 2, "still within the week");

    s.server.delete_event(WORK, &file(WORK, "c"));
    let report = s.sync_at(start + INCOMPLETE_HOLD_SECS).await.unwrap();
    assert_eq!(report.failed, 1, "the broken calendar is still reported");
    assert!(report.calendars_changed);
    assert_eq!(s.kept_copies(WORK), 0, "the copies are let go, and the new removal keeps none");
    assert!(s.work_events().is_empty());

    // One complete round ends the run: the next trouble gets a full week again.
    s.server.break_calendar(PERSONAL, false);
    assert_eq!(s.sync_at(start + INCOMPLETE_HOLD_SECS + 100).await.unwrap().failed, 0);
    s.server.put_event(WORK, &file(WORK, "d"), &ics("d", "d"));
    s.sync_at(start + INCOMPLETE_HOLD_SECS + 200).await.unwrap();
    s.server.put_event(PERSONAL, &file(PERSONAL, "newer"), &ics("newer", "Unavailable"));
    s.server.break_calendar(PERSONAL, true);
    s.server.delete_event(WORK, &file(WORK, "d"));
    s.sync_at(start + INCOMPLETE_HOLD_SECS + 300).await.unwrap();
    assert_eq!(s.kept_copies(WORK), 1);
}

/// C5: with one calendar broken, a calendar removed on the server never went away.
#[tokio::test]
async fn a_removed_calendar_goes_after_a_week_when_another_stays_broken() {
    const OLD: &str = "https://dav.example.org/cal/me/old/";
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.server.add_calendar(PERSONAL, "Personal");
    s.server.add_calendar(OLD, "Old");
    s.server.put_event(OLD, &file(OLD, "a"), &ics("a", "a"));
    s.sync_at(1000).await;
    let names =
        || -> Vec<String> { s.store.list_calendars(s.account.id).unwrap().into_iter().map(|c| c.name).collect() };

    let start = 10_000;
    s.server.put_event(PERSONAL, &file(PERSONAL, "new"), &ics("new", "Unavailable"));
    s.server.break_calendar(PERSONAL, true);
    s.server.remove_calendar(OLD);
    s.sync_at(start).await.unwrap();
    s.sync_at(start + INCOMPLETE_HOLD_SECS - 1).await.unwrap();
    assert_eq!(names(), ["Old", "Personal", "Work"], "its events may have moved into the broken calendar");

    let report = s.sync_at(start + INCOMPLETE_HOLD_SECS).await.unwrap();
    assert!(report.calendars_changed);
    assert_eq!(names(), ["Personal", "Work"], "the removed calendar is gone, the broken one stays");
}

#[tokio::test]
async fn a_file_that_stays_damaged_holds_its_calendars_removals_back_for_a_week_at_most() {
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.server.put_event(WORK, &file(WORK, "a"), &ics("a", "a"));
    s.sync_at(1000).await;

    let start = 10_000;
    s.server.put_event(WORK, &file(WORK, "bad"), "<html>Unavailable</html>");
    s.server.delete_event(WORK, &file(WORK, "a"));
    assert_eq!(s.sync_at(start).await.unwrap().removed, 0);
    assert_eq!(s.sync_at(start + INCOMPLETE_HOLD_SECS - 1).await.unwrap().removed, 0);
    assert!(s.stored(WORK, "a").is_some());

    let report = s.sync_at(start + INCOMPLETE_HOLD_SECS).await.unwrap();
    assert_eq!((report.failed, report.removed), (1, 1));
    assert!(s.work_events().is_empty());
    assert_eq!(s.kept_copies(WORK), 0);
    assert_eq!(s.store.calendar_ctag(s.work_id()).unwrap(), None, "the damaged file is still asked for");
}

/// C5: when only finding the server failed, the saved address still answered,
/// but meetings deleted on the server stayed in Rustle as normal events.
#[tokio::test]
async fn a_saved_home_that_lists_every_known_calendar_confirms_removed_events() {
    let s = setup();
    s.server.serve_calendars(HOME);
    s.server.add_calendar(WORK, "Work");
    s.server.put_event(WORK, &file(WORK, "a"), &ics("a", "a"));
    s.server.put_event(WORK, &file(WORK, "b"), &ics("b", "b"));
    s.sync_at(1000).await;

    s.server.stop_serving_calendars();
    s.server.delete_event(WORK, &file(WORK, "a"));
    let report = s.sync_at(1100).await.unwrap();
    assert!(report.discovery_failed, "still told: other calendars may be missing");
    assert_eq!(report.removed, 1);
    assert_eq!(s.work_events(), vec![ics("b", "b")]);
    assert_eq!(s.kept_copies(WORK), 0);
    assert_eq!(s.store.list_calendars(s.account.id).unwrap().len(), 1);
}
