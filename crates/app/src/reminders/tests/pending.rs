//! Reminders for events between calendars during a partial sync.

use super::*;

#[test]
fn pending_files_prefer_the_newest_revision_of_the_same_event() {
    let store = store_with_dentist();
    let cal = store.all_calendars().unwrap()[0].id;
    let url = "https://x/work/dentist.ics";
    let (_, ics) = store.calendar_object(cal, url).unwrap().unwrap();
    store.finish_calendar_snapshot(cal, None, &[url.into()], true).unwrap();
    let revised = ics.replace("SUMMARY:Dentist", "SUMMARY:Checkup\r\nSEQUENCE:2");
    store.upsert_calendar_object(cal, url, "v2", &revised).unwrap();
    store.finish_calendar_snapshot(cal, None, &[url.into()], true).unwrap();
    assert_eq!(titles(&find(&store, &BRUSSELS, at(14, 8, 0))), ["Checkup"]);
}

#[test]
fn pending_files_retain_graph_reminder_identities() {
    let (store, cal, _) = crate::calendar_state::tests::store_with_events();
    graph::save_graph(&store, cal, "old", "meeting", 15);
    let plan = || find(&store, &BRUSSELS, at(14, 8, 0));
    let before = plan();
    assert_eq!(before[0].identities().count(), 2);
    store.finish_calendar_snapshot(cal, None, &[graph::graph_url("old")], true).unwrap();
    assert_eq!(plan(), before);
}

#[test]
fn pending_files_keep_reminding_once_until_reconciled() {
    let store = store_with_dentist();
    let calendars = store.all_calendars().unwrap();
    let (source, destination) = (calendars[0].id, calendars[1].id);
    let url = "https://x/work/dentist.ics";
    let (_, ics) = store.calendar_object(source, url).unwrap().unwrap();
    let plan = || find(&store, &BRUSSELS, at(14, 8, 0));
    let original = plan();
    assert_eq!(titles(&original), ["Dentist"]);
    store.finish_calendar_snapshot(source, None, &[url.into()], true).unwrap();
    assert_eq!(plan(), original);

    let moved = "https://x/home/dentist.ics";
    store.upsert_calendar_object(destination, moved, "e2", &ics.replace("Dentist", "Moved")).unwrap();
    assert_eq!(titles(&plan()), ["Moved"]);
    store.finish_calendar_snapshot(destination, None, &[moved.into()], true).unwrap();
    assert_eq!(plan().len(), 1);
    store.clear_calendar_pending_removals(calendars[0].account_id).unwrap();
    assert!(plan().is_empty());
}
