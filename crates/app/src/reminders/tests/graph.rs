//! Graph reminder identity across syncs, restarts and the repeated autumn hour.

use super::*;

pub(crate) fn graph_url(id: &str) -> String {
    format!("https://graph.microsoft.com/v1.0/me/events/{id}")
}

pub(crate) fn save_graph(store: &Store, cal: CalendarId, id: &str, uid: &str, minutes: u32) {
    let event = serde_json::json!({
        "id": id, "iCalUId": uid, "subject": "Dentist", "isReminderOn": true,
        "reminderMinutesBeforeStart": minutes,
        "start": {"dateTime": "2026-12-14T09:00:00", "timeZone": "UTC"},
        "end": {"dateTime": "2026-12-14T09:30:00", "timeZone": "UTC"}
    });
    let ics = rustle_protocol::graph::event_to_ics(&event).unwrap();
    store.upsert_calendar_object(cal, &graph_url(id), "etag", &ics).unwrap();
}

#[test]
fn successive_graph_identity_changes_keep_dismissal_and_snooze_after_restart() {
    for snooze in [false, true] {
        let (store, cal, _) = crate::calendar_state::tests::store_with_events();
        let save = |id, uid, minutes| save_graph(&store, cal, id, uid, minutes);
        let mut state = Reminders::default();
        let now = utc_at(14, 9, 45);
        let plan = |state: &mut Reminders, t| {
            state.plan_saved(find(&store, &BRUSSELS, BRUSSELS.show(t)), &store, t);
            state.tick_at(BRUSSELS.show(t), Some(t))
        };
        save("old", "meeting", 15);
        let first = plan(&mut state, now);
        assert_eq!(titles(&first), ["Dentist"]);
        let until = now + Duration::minutes(SNOOZE_MINUTES);
        if snooze {
            state.snooze(&first[0].event, now.naive_utc());
            let ids: Vec<_> = first[0].identities().collect();
            store.snooze_reminders(&ids, until.timestamp()).unwrap();
        } else {
            let keys = state.dismiss(&first[0].event);
            store.reminders_mark_done(&keys, now.timestamp()).unwrap();
        }

        store.delete_calendar_objects(cal, &[graph_url("old")]).unwrap();
        save("new", "meeting", 15);
        assert!(plan(&mut state, now + Duration::minutes(1)).is_empty());
        save("new", "", 15);
        let mut restarted = Reminders::with_done(store.reminders_done().unwrap());
        restarted.restore_snoozes(store.reminder_snoozes().unwrap());
        assert!(plan(&mut restarted, until - Duration::seconds(1)).is_empty());
        if !snooze {
            assert!(plan(&mut restarted, until).is_empty());
            save("new", "", 5);
        }
        assert_eq!(titles(&plan(&mut restarted, until)), ["Dentist"]);
    }
}

#[test]
fn graph_identity_changes_keep_the_notice_actions_and_saved_decisions() {
    for (resource, uid) in [("old", ""), ("new", "meeting")] {
        let (store, cal, _) = crate::calendar_state::tests::store_with_events();
        let save = |id, uid, minutes| save_graph(&store, cal, id, uid, minutes);
        save("old", "meeting", 15);
        let now = at(14, 9, 45);
        let mut live = Reminders::default();
        let mut done = Reminders::default();
        let mut asleep = Reminders::default();
        for state in [&mut live, &mut done, &mut asleep] {
            state.plan(find(&store, &BRUSSELS, now));
            assert_eq!(titles(&state.tick(now)), ["Dentist"]);
        }
        let shown = &live.showing[0];
        let tag = shown.tag();
        let mut unlocked = Reminders::default();
        unlocked.restore(live.keep_over_lock());
        let keys = done.dismiss(&shown.event);
        store.reminders_mark_done(&keys, now.and_utc().timestamp()).unwrap();
        let mut restarted = Reminders::with_done(store.reminders_done().unwrap());
        asleep.snooze(&shown.event, now);
        let ids: Vec<_> = shown.identities().collect();
        let until = now + Duration::minutes(SNOOZE_MINUTES);
        store.snooze_reminders(&ids, until.and_utc().timestamp()).unwrap();
        let mut snoozed = Reminders::default();
        snoozed.restore_snoozes(store.reminder_snoozes().unwrap());

        store.delete_calendar_objects(cal, &[graph_url("old")]).unwrap();
        save(resource, uid, 15);
        let later = at(14, 9, 47);
        let found = find(&store, &BRUSSELS, later);
        for state in [&mut live, &mut unlocked] {
            state.plan(found.clone());
            assert!(state.tick(later).is_empty());
            let current = state.by_tag(&tag).unwrap().event.clone();
            assert_eq!(current, found[0].event);
            assert!(!state.dismiss(&current).is_empty());
        }
        for state in [&mut asleep, &mut snoozed] {
            state.plan(found.clone());
            assert!(state.tick(later).is_empty());
            assert_eq!(titles(&state.tick(until)), ["Dentist"]);
        }
        save(resource, uid, 5);
        for state in [&mut done, &mut restarted] {
            state.plan(found.clone());
            assert!(state.tick(later).is_empty());
            state.plan(find(&store, &BRUSSELS, until));
            assert_eq!(titles(&state.tick(until)), ["Dentist"]);
        }
    }
}

#[test]
fn a_visible_graph_notice_keeps_its_actions_when_sync_supplies_an_ical_uid() {
    let (store, cal, _) = crate::calendar_state::tests::store_with_events();
    let file = "https://graph.microsoft.com/v1.0/me/events/A+b%2Fc=";
    let mut appointment = serde_json::json!({
        "id": "A+b/c=", "subject": "Dentist", "isReminderOn": true, "reminderMinutesBeforeStart": 15,
        "start": {"dateTime": "2026-12-14T09:00:00", "timeZone": "UTC"},
        "end": {"dateTime": "2026-12-14T09:30:00", "timeZone": "UTC"}
    });
    let save = |event: &serde_json::Value, tag: &str| {
        let ics = rustle_protocol::graph::event_to_ics(event).unwrap();
        store.upsert_calendar_object(cal, file, tag, &ics).unwrap();
    };
    save(&appointment, "cached");
    let mut live = Reminders::default();
    live.plan(find(&store, &BRUSSELS, at(14, 9, 45)));
    let first = live.tick_at(at(14, 9, 45), Some(utc_at(14, 9, 45)));
    assert_eq!(titles(&first), ["Dentist"]);
    let tag = first[0].tag();
    let mut unlocked = Reminders::default();
    unlocked.restore(live.keep_over_lock());

    appointment["iCalUId"] = "meeting@example.org".into();
    appointment["subject"] = "Dentist upstairs".into();
    save(&appointment, "synced");
    for reminders in [&mut live, &mut unlocked] {
        for minute in [46, 47] {
            reminders.plan(find(&store, &BRUSSELS, at(14, 9, minute)));
            assert!(reminders.tick_at(at(14, 9, minute), Some(utc_at(14, 9, minute))).is_empty());
            assert_eq!(titles(&reminders.showing), ["Dentist upstairs"]);
        }
        let event = reminders.by_tag(&tag).unwrap().event.clone();
        assert!(event.contains("|meeting@example.org|"));
        let dismissed = reminders.dismiss(&event);
        assert!(dismissed.contains(&reminders.planned[0].key()));
        assert!(dismissed.contains(&first[0].key()));
        assert!(reminders.tick(at(14, 9, 48)).is_empty());
    }

    appointment["reminderMinutesBeforeStart"] = 5.into();
    save(&appointment, "changed");
    live.plan(find(&store, &BRUSSELS, at(14, 9, 55)));
    assert_eq!(titles(&live.tick(at(14, 9, 55))), ["Dentist upstairs"]);
}

#[test]
fn outlook_dismissal_survives_the_switch_to_ical_uid_but_a_new_alarm_can_ring() {
    use rustle_protocol::graph::event_to_ics;
    let (store, cal, _) = crate::calendar_state::tests::store_with_events();
    let file = "https://graph.microsoft.com/v1.0/me/events/A+b%2Fc=";
    let mut appointment = serde_json::json!({
        "id": "A+b/c=", "subject": "Dentist", "isReminderOn": true, "reminderMinutesBeforeStart": 15,
        "start": {"dateTime": "2026-12-14T09:00:00", "timeZone": "UTC"},
        "end": {"dateTime": "2026-12-14T09:30:00", "timeZone": "UTC"}
    });
    let old = event_to_ics(&appointment).unwrap();
    store.upsert_calendar_object(cal, file, "1", &old).unwrap();
    let now = at(14, 9, 45);
    let mut before = Reminders::default();
    before.plan(find(&store, &BRUSSELS, now));
    let event = before.tick(now)[0].event.clone();
    let keys = before.dismiss(&event);
    assert!(keys[0].contains("|A+b/c=|"));
    store.reminders_mark_done(&keys, now.and_utc().timestamp()).unwrap();

    appointment["iCalUId"] = "meeting@example.org".into();
    let new = event_to_ics(&appointment).unwrap();
    store.upsert_calendar_object(cal, file, "2", &new).unwrap();
    let later = at(14, 10, 5);
    let mut after = Reminders::with_done(store.reminders_done().unwrap());
    for r in [&mut before, &mut after] {
        r.plan(find(&store, &BRUSSELS, later));
        assert!(r.planned[0].event.contains("|meeting@example.org|"));
        assert!(r.tick(later).is_empty());
    }
    appointment["reminderMinutesBeforeStart"] = 5.into();
    let changed = event_to_ics(&appointment).unwrap();
    store.upsert_calendar_object(cal, file, "3", &changed).unwrap();
    after.plan(find(&store, &BRUSSELS, later));
    assert_eq!(titles(&after.tick(later)), vec!["Dentist"]);
}

#[test]
fn legacy_graph_dismissal_survives_the_second_autumn_hour_only_for_the_old_id() {
    use chrono::TimeZone;
    let (store, cal, _) = crate::calendar_state::tests::store_with_events();
    let file = "https://graph.microsoft.com/v1.0/me/events/old";
    let appointment = serde_json::json!({
        "id": "old", "iCalUId": "meeting", "subject": "Late", "isReminderOn": true,
        "reminderMinutesBeforeStart": 15,
        "start": {"dateTime": "2026-10-25T01:30:00", "timeZone": "UTC"},
        "end": {"dateTime": "2026-10-25T01:45:00", "timeZone": "UTC"}
    });
    let ics = rustle_protocol::graph::event_to_ics(&appointment).unwrap();
    store.upsert_calendar_object(cal, file, "1", &ics).unwrap();
    let second = Utc.with_ymd_and_hms(2026, 10, 25, 1, 15, 0).unwrap();
    let now = BRUSSELS.show(second);
    let found = find(&store, &BRUSSELS, now);
    assert_eq!(found[0].key(), format!("{}|meeting|20261025T0230#2|20261025T0215#2", cal.0));

    let key = |id: &str| format!("{}|{id}|20261025T0230|20261025T0215", cal.0);
    let mut upgraded = Reminders::with_done(HashSet::from([key("old")]));
    upgraded.plan(found.clone());
    assert!(upgraded.tick_at(now, Some(second)).is_empty());

    let mut current = Reminders::with_done(HashSet::from([key("meeting")]));
    current.plan(found);
    assert_eq!(titles(&current.tick_at(now, Some(second))), vec!["Late"]);
}

#[test]
fn a_cached_graph_dismissal_survives_the_second_autumn_hour_before_sync() {
    use chrono::TimeZone;
    let (store, cal, _) = crate::calendar_state::tests::store_with_events();
    let file = "https://graph.microsoft.com/v1.0/me/events/old";
    let mut appointment = serde_json::json!({
        "id": "old", "subject": "Late", "isReminderOn": true, "reminderMinutesBeforeStart": 15,
        "start": {"dateTime": "2026-10-25T01:30:00", "timeZone": "UTC"},
        "end": {"dateTime": "2026-10-25T01:45:00", "timeZone": "UTC"}
    });
    let cached = rustle_protocol::graph::event_to_ics(&appointment).unwrap();
    store.upsert_calendar_object(cal, file, "1", &cached).unwrap();
    let second = Utc.with_ymd_and_hms(2026, 10, 25, 1, 15, 0).unwrap();
    let now = BRUSSELS.show(second);
    let key = format!("{}|old|20261025T0230|20261025T0215", cal.0);
    store.reminders_mark_done(&[key], second.timestamp()).unwrap();
    let mut upgraded = Reminders::with_done(store.reminders_done().unwrap());
    upgraded.plan(find(&store, &BRUSSELS, now));
    assert_eq!(upgraded.planned[0].key(), format!("{}|old|20261025T0230#2|20261025T0215#2", cal.0));
    assert!(upgraded.tick_at(now, Some(second)).is_empty());

    appointment["reminderMinutesBeforeStart"] = 5.into();
    let changed = rustle_protocol::graph::event_to_ics(&appointment).unwrap();
    store.upsert_calendar_object(cal, file, "2", &changed).unwrap();
    let later = second + Duration::minutes(10);
    upgraded.plan(find(&store, &BRUSSELS, BRUSSELS.show(later)));
    assert_eq!(titles(&upgraded.tick_at(BRUSSELS.show(later), Some(later))), vec!["Late"]);
}

#[test]
fn a_changed_graph_alarm_rings_at_the_same_clock_minute_in_the_second_autumn_hour() {
    use chrono::TimeZone;
    let (store, cal, _) = crate::calendar_state::tests::store_with_events();
    let file = "https://graph.microsoft.com/v1.0/me/events/old";
    let mut appointment = serde_json::json!({
        "id": "old", "subject": "Late", "isReminderOn": true, "reminderMinutesBeforeStart": 120,
        "start": {"dateTime": "2026-10-25T02:30:00", "timeZone": "UTC"},
        "end": {"dateTime": "2026-10-25T03:00:00", "timeZone": "UTC"}
    });
    let save = |event: &serde_json::Value, tag: &str| {
        let ics = rustle_protocol::graph::event_to_ics(event).unwrap();
        store.upsert_calendar_object(cal, file, tag, &ics).unwrap();
    };
    save(&appointment, "1");
    let first = Utc.with_ymd_and_hms(2026, 10, 25, 0, 30, 0).unwrap();
    let second = first + Duration::hours(1);
    let now = BRUSSELS.show(first);
    assert_eq!(now, BRUSSELS.show(second));
    let mut live = Reminders::default();
    live.plan(find(&store, &BRUSSELS, now));
    let event = live.tick_at(now, Some(first))[0].event.clone();
    let keys = live.dismiss(&event);
    store.reminders_mark_done(&keys, first.timestamp()).unwrap();
    let mut restarted = Reminders::with_done(store.reminders_done().unwrap());
    restarted.plan(find(&store, &BRUSSELS, now));
    assert!(restarted.tick_at(now, Some(first)).is_empty());

    appointment["reminderMinutesBeforeStart"] = 60.into();
    save(&appointment, "2");
    for reminders in [&mut live, &mut restarted] {
        reminders.plan(find(&store, &BRUSSELS, now));
        assert!(reminders.tick_at(now, Some(first)).is_empty());
        assert_eq!(titles(&reminders.tick_at(now, Some(second))), vec!["Late"]);
    }
}
