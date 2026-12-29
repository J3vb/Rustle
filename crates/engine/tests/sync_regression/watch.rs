//! Regression tests for the IMAP IDLE inbox watch and new mail notifications.

use super::*;

/// An engine that watches inboxes, with short waits so the tests are quick.
pub(super) fn watching_engine(s: &Setup) -> rustle_engine::EngineHandle {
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
        watch: Some(rustle_engine::WatchOptions {
            idle_for: Duration::from_millis(200),
            retry: Duration::from_millis(20),
            max_retry: Duration::from_millis(40),
        }),
    })
}

pub(super) fn new_mail_subjects(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::NewMail { mail, .. } => Some(mail.iter().map(|m| m.subject.clone())),
            _ => None,
        })
        .flatten()
        .collect()
}

/// Review finding: new mail only showed up at the next timed sync, up to five minutes late.
#[test]
fn new_mail_shows_up_by_itself_without_a_sync() {
    let s = setup();
    s.server.deliver("INBOX", "Already there", "a@example.com", 100);
    let handle = watching_engine(&s);
    handle.send(Command::SyncAccount(s.account.id));
    let events = events_until(&handle, |e| matches!(e, Event::MailAnnounced { .. }));
    assert!(new_mail_subjects(&events).is_empty(), "mail from before the first sync is not news: {events:?}");
    wait_until("the inbox is being watched", || s.server.idle_counts().1 == 1);

    let uid = s.server.deliver("INBOX", "Just in", "Anna <anna@example.com>", 200);
    let events = events_until(&handle, |e| matches!(e, Event::NewMail { .. }));
    assert_eq!(events[0], Event::FoldersRefreshed { account: s.account.id }, "{events:?}");
    let Some(Event::NewMail { account, mail }) = events.last() else { unreachable!() };
    assert_eq!(*account, s.account.id);
    assert_eq!(mail.len(), 1);
    assert_eq!((mail[0].subject.as_str(), mail[0].from.as_str()), ("Just in", "Anna <anna@example.com>"));
    let stored = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    assert_eq!(stored[0].id, mail[0].message, "the notice points at the stored message");
    assert_eq!(stored.len(), 2);

    // Read on the phone: the list follows, but that is not new mail.
    s.server.set_flags("INBOX", uid, Flags { seen: true, ..Default::default() });
    let events = events_until(&handle, |e| matches!(e, Event::FoldersRefreshed { .. }));
    assert!(new_mail_subjects(&events).is_empty(), "{events:?}");
    assert_eq!(s.inbox().unread, 1);
    assert_quiet(&handle);
    handle.shutdown();
}

/// A quiet wait is ended and started again all the time (routers drop silent connections).
/// That must not cost a new login each time, and must not miss mail.
#[test]
fn the_watch_keeps_one_connection_through_many_quiet_waits() {
    let s = setup();
    let handle = watching_engine(&s);
    handle.send(Command::SyncAccount(s.account.id));
    events_until(&handle, |e| matches!(e, Event::MailAnnounced { .. }));
    wait_until("several waits have passed", || s.server.idle_counts().0 >= 3);
    assert_eq!(s.server.connect_count(), 2, "one login for the sync, one for the watch");

    s.server.deliver("INBOX", "After a long quiet time", "a@example.com", 300);
    let events = events_until(&handle, |e| matches!(e, Event::NewMail { .. }));
    assert_eq!(new_mail_subjects(&events), vec!["After a long quiet time"]);
    handle.shutdown();
}

#[test]
fn the_watch_comes_back_after_its_connection_is_lost() {
    let s = setup();
    let handle = watching_engine(&s);
    handle.send(Command::SyncAccount(s.account.id));
    events_until(&handle, |e| matches!(e, Event::MailAnnounced { .. }));
    wait_until("the inbox is being watched", || s.server.idle_counts().1 == 1);

    let waits = s.server.idle_counts().0;
    s.server.drop_connections();
    // Mail that arrives while the watch is reconnecting is found when it is back.
    s.server.deliver("INBOX", "While you were away", "a@example.com", 300);
    let events = events_until(&handle, |e| matches!(e, Event::NewMail { .. }));
    assert_eq!(new_mail_subjects(&events), vec!["While you were away"]);
    wait_until("the inbox is being watched again", || {
        let (started, now) = s.server.idle_counts();
        started > waits && now == 1
    });
    handle.shutdown();
}

/// Not every server has IDLE. There the timed sync still brings (and announces) new mail,
/// and nothing keeps knocking on the server's door.
#[test]
fn a_server_without_idle_is_left_alone_and_the_sync_announces_new_mail() {
    let s = setup();
    s.server.without_idle(true);
    let handle = watching_engine(&s);
    handle.send(Command::SyncAccount(s.account.id));
    events_until(&handle, |e| matches!(e, Event::MailAnnounced { .. }));
    wait_until("the watch has asked the server once", || s.server.connect_count() == 2);

    s.server.deliver("INBOX", "Found by the timed sync", "a@example.com", 300);
    assert_quiet(&handle);
    assert_eq!(s.server.idle_counts(), (0, 0));

    handle.send(Command::SyncAccount(s.account.id));
    let events = events_until(&handle, |e| matches!(e, Event::MailAnnounced { .. }));
    assert!(matches!(&events[events.len() - 3], Event::SyncFinished { report, .. } if report.new_messages == 1));
    assert_eq!(new_mail_subjects(&events), vec!["Found by the timed sync"]);
    assert_quiet(&handle);
    // 2: the second sync reuses the first one's connection and starts no other watch.
    assert_eq!(s.server.connect_count(), 2, "the second sync must not start another watch");
    handle.shutdown();
}

/// A changed password must not make the watch try to log in over and over
/// (servers lock accounts for that). The next sync that works starts it again.
#[test]
fn a_refused_login_stops_the_watch_until_a_sync_works_again() {
    let s = setup();
    let handle = watching_engine(&s);
    handle.send(Command::SyncAccount(s.account.id));
    events_until(&handle, |e| matches!(e, Event::MailAnnounced { .. }));
    wait_until("the inbox is being watched", || s.server.idle_counts().1 == 1);

    s.server.reject_login(true);
    s.server.drop_connections();
    wait_until("the watch has given up", || s.server.connect_count() == 4);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(s.server.connect_count(), 4, "two refused logins, then no more tries");
    assert_eq!(s.server.idle_counts().1, 0);

    s.server.reject_login(false);
    handle.send(Command::SyncAccount(s.account.id));
    events_until(&handle, |e| matches!(e, Event::MailAnnounced { .. }));
    wait_until("the inbox is being watched again", || s.server.idle_counts().1 == 1);
    s.server.deliver("INBOX", "Back in business", "a@example.com", 300);
    let events = events_until(&handle, |e| matches!(e, Event::NewMail { .. }));
    assert_eq!(new_mail_subjects(&events), vec!["Back in business"]);
    handle.shutdown();
}

#[test]
fn removing_an_account_ends_its_watch() {
    let s = setup();
    let handle = watching_engine(&s);
    handle.send(Command::SyncAccount(s.account.id));
    events_until(&handle, |e| matches!(e, Event::MailAnnounced { .. }));
    wait_until("the inbox is being watched", || s.server.idle_counts().1 == 1);

    handle.send(Command::RemoveAccount(s.account.id));
    events_until(&handle, |e| matches!(e, Event::AccountRemoved { .. }));
    wait_until("the watch has ended", || s.server.idle_counts().1 == 0);
    let connects = s.server.connect_count();
    s.server.deliver("INBOX", "Nobody home", "a@example.com", 300);
    assert_quiet(&handle);
    assert_eq!(s.server.connect_count(), connects);
    handle.shutdown();
}

/// What counts as "new mail" worth a notice: unread, in the Inbox, arrived since the last sync.
#[tokio::test]
async fn only_unread_mail_that_just_arrived_in_the_inbox_is_announced() {
    let s = setup();
    s.server.deliver("INBOX", "Old one", "a@example.com", 100);
    assert!(s.sync().await.new_mail.is_empty(), "a first sync announces nothing");

    s.server.deliver("INBOX", "Fresh", "Bart <bart@example.com>", 200);
    let read = s.server.deliver("INBOX", "Read on the phone already", "a@example.com", 210);
    s.server.set_flags("INBOX", read, Flags { seen: true, ..Default::default() });
    s.server.deliver("Sent", "My own mail", "me@example.com", 220);
    let report = s.sync().await;
    assert_eq!(report.new_messages, 3);
    let subjects: Vec<&str> = report.new_mail.iter().map(|m| m.subject.as_str()).collect();
    assert_eq!(subjects, vec!["Fresh"]);
    assert_eq!(report.new_mail[0].folder, s.inbox().id);

    assert!(s.sync().await.new_mail.is_empty(), "announced once, not again");

    // The server renumbers the folder: everything is fetched again, nothing of it is news.
    s.server.reset_uid_validity("INBOX");
    let report = s.sync().await;
    assert_eq!(report.new_messages, 3);
    assert!(report.new_mail.is_empty(), "mail fetched again after a renumbering is not news");
}

/// A folder that was synced and is empty (inbox zero) still announces its next mail.
#[tokio::test]
async fn the_first_mail_in_an_empty_inbox_is_announced() {
    let s = setup();
    s.sync().await;
    s.server.deliver("INBOX", "First ever", "a@example.com", 100);
    let report = s.sync().await;
    assert_eq!(report.new_mail.len(), 1);
    assert_eq!(report.new_mail[0].subject, "First ever");
}

#[test]
fn idle_watches_inbox_again_after_a_rule_refreshes_another_folder() {
    use rustle_domain::{Rule, RuleAction, RuleField};
    let s = setup();
    s.server.add_folder("News", None);
    let handle = watching_engine(&s);
    handle.send(Command::SyncAccount(s.account.id));
    events_until(&handle, |e| matches!(e, Event::MailAnnounced { .. }));
    let news = s.store.list_folders(s.account.id).unwrap().into_iter().find(|f| f.path == "News").unwrap().id;
    s.store
        .save_rule(&Rule {
            id: None,
            account: s.account.id,
            field: RuleField::From,
            contains: "shop.example".into(),
            action: RuleAction::Move(news),
            enabled: true,
        })
        .unwrap();
    wait_until("the inbox is being watched", || s.server.idle_counts().1 == 1);

    s.server.deliver("INBOX", "Moved by rule", "news@shop.example", 200);
    wait_until("News refreshed from the rule move", || s.store.list_messages(news, 10, 0).unwrap().len() == 1);

    s.server.deliver("INBOX", "Still watched", "friend@example.com", 300);
    let events = events_until(&handle, |e| matches!(e, Event::NewMail { .. }));
    assert_eq!(new_mail_subjects(&events), vec!["Still watched"]);
    handle.shutdown();
}

#[tokio::test]
async fn backfill_after_emptying_the_local_window_is_not_new_mail() {
    let s = setup();
    for date in 1..=4 {
        s.server.deliver("INBOX", "old", "x@example.com", date);
    }
    let opts = SyncOptions { initial_window: 2, ..Default::default() };
    s.sync_with(&opts).await;
    let ids: Vec<_> = s.store.list_messages(s.inbox().id, 2, 0).unwrap().into_iter().map(|m| m.id).collect();
    s.pool().move_messages(&ids, folder_id(&s, "Sent")).await.unwrap();
    s.server.deliver("INBOX", "new", "x@example.com", 5);
    let report = s.sync_with(&opts).await;
    assert_eq!(report.new_messages, 4, "two in Inbox and the two moved to Sent");
    assert_eq!(s.store.list_uids(s.inbox().id).unwrap(), [2, 5]);
    assert_eq!(s.store.list_uids(folder_id(&s, "Sent")).unwrap(), [1, 2]);
    assert_eq!(report.new_mail.len(), 1);
    assert_eq!(report.new_mail[0].subject, "new");
}

#[tokio::test]
async fn loading_older_after_moving_the_whole_window_leaves_deliveries_for_sync() {
    let s = setup();
    for date in 1..=4 {
        s.server.deliver("INBOX", "old", "x@example.com", date);
    }
    let opts = SyncOptions { initial_window: 2, ..Default::default() };
    s.sync_with(&opts).await;
    let inbox = s.inbox().id;
    let ids: Vec<_> = s.store.list_messages(inbox, 2, 0).unwrap().into_iter().map(|m| m.id).collect();
    s.pool().move_messages(&ids, folder_id(&s, "Sent")).await.unwrap();
    s.server.deliver("INBOX", "new", "x@example.com", 5);

    let older = s.load_older(2).await;
    assert_eq!((older.loaded, older.remaining), (2, 0));
    assert_eq!(s.store.list_uids(inbox).unwrap(), [1, 2]);
    assert_eq!(s.store.highest_seen_uid(inbox).unwrap(), Some(4));
    let report = s.sync_with(&opts).await;
    assert_eq!(report.new_mail.len(), 1);
    assert_eq!(report.new_mail[0].subject, "new");
    assert!(s.sync_with(&opts).await.new_mail.is_empty());
}

#[tokio::test]
async fn changing_the_incoming_server_drops_only_that_mail_cache() {
    let s = setup();
    s.server.deliver("INBOX", "old", "x@example.com", 1);
    s.sync().await;
    let mail = s.first_inbox_message();
    let mut cfg = s.account.config.clone();
    cfg.smtp.host = "new-smtp.example.com".into();
    s.store.set_servers(s.account.id, &cfg.imap, &cfg.smtp).unwrap();
    assert!(s.store.message_location(mail.id).is_ok());
    cfg.imap.host = "new-imap.example.com".into();
    s.store.set_servers(s.account.id, &cfg.imap, &cfg.smtp).unwrap();
    assert!(s.store.message_location(mail.id).is_err());
    assert!(s.store.list_folders(s.account.id).unwrap().is_empty());
    let stale = sync_account(&s.store, &s.server, s.creds.as_ref(), &s.account, &SyncOptions::default()).await;
    assert!(stale.is_err());
    assert!(s.store.list_folders(s.account.id).unwrap().is_empty());
}

#[tokio::test]
async fn a_late_header_batch_cannot_write_into_a_renamed_folder() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.sync().await;
    s.server.deliver("Work", "old", "x@example.com", 1);
    let store = s.store.clone();
    let account = s.account.id;
    let work = folder_id(&s, "Work");
    s.server.after_next_uid_list(move || {
        store.rename_folder(account, "Work", "New", "/").unwrap();
    });
    let report = s.sync().await;
    assert!(!report.folder_errors.is_empty());
    assert_eq!(s.store.count_messages(work).unwrap(), 0);
}

#[tokio::test]
async fn a_failed_flag_fetch_does_not_consume_new_mail() {
    let s = setup();
    s.server.deliver("INBOX", "old", "x@example.com", 1);
    s.sync().await;
    s.server.deliver("INBOX", "new", "x@example.com", 2);
    s.server.refuse_next_flag_fetch();
    assert_eq!(s.sync().await.folder_errors.len(), 1);
    let next = s.sync().await;
    assert_eq!(next.new_mail.len(), 1);
    assert_eq!(next.new_mail[0].subject, "new");
}

#[test]
fn manual_sync_requested_during_a_sync_runs_afterwards() {
    let s = setup();
    s.server.slow_open(Some(Duration::from_millis(50)));
    let handle = watching_engine(&s);
    handle.send(Command::SyncAccount(s.account.id));
    events_until(&handle, |e| matches!(e, Event::SyncStarted { .. }));
    handle.send(Command::SyncAll);
    events_until(&handle, |e| matches!(e, Event::MailAnnounced { .. }));
    events_until(&handle, |e| matches!(e, Event::SyncStarted { .. }));
    handle.shutdown();
}

#[test]
fn a_server_that_refuses_idle_gets_growing_pauses_between_attempts() {
    let s = setup();
    s.server.refuse_idle();
    let handle = watching_engine(&s);
    let start = std::time::Instant::now();
    handle.send(Command::SyncAccount(s.account.id));
    wait_until("four refused IDLEs", || s.server.idle_counts().0 >= 4);
    // A retry starts at 20 ms, then 40, then another 40 (the test watcher's cap).
    assert!(start.elapsed() >= Duration::from_millis(95));
    handle.shutdown();
}

#[test]
fn mail_read_on_a_phone_still_runs_rules_without_a_notification() {
    use rustle_domain::{Rule, RuleAction, RuleField};
    let s = setup();
    s.server.add_folder("Bills", None);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(s.sync());
    let bills = folder_id(&s, "Bills");
    s.store
        .save_rule(&Rule {
            id: None,
            account: s.account.id,
            field: RuleField::From,
            contains: "shop.example".into(),
            action: RuleAction::Move(bills),
            enabled: true,
        })
        .unwrap();
    let uid = s.server.deliver("INBOX", "read elsewhere", "news@shop.example", 200);
    s.server.set_flags("INBOX", uid, Flags { seen: true, ..Default::default() });
    let handle = watching_engine(&s);
    handle.send(Command::SyncAccount(s.account.id));
    wait_until("mail already read was filed", || s.store.count_messages(bills).unwrap() == 1);
    let receiver = handle.events.clone();
    handle.shutdown();
    let mut events = Vec::new();
    while let Ok(event) = receiver.try_recv() {
        events.push(event);
    }
    assert!(new_mail_subjects(&events).is_empty());
}

#[tokio::test]
async fn late_examine_and_uid_list_preserve_a_renamed_mailbox_and_its_pending_wake() {
    for late_examine in [true, false] {
        let s = setup();
        s.server.add_folder("Work", None);
        let uid = s.server.deliver("Work", "keep me", "x@example.com", 1);
        s.sync().await;
        let work = folder_id(&s, "Work");
        let id = s.store.list_messages(work, 1, 0).unwrap()[0].id;
        let validity = s.store.folder_sync_state(work).unwrap().uid_validity;
        s.store.snooze(&[id], 100).unwrap();
        s.store.unsnooze(&[id]).unwrap();
        let store = s.store.clone();
        let account = s.account.id;
        let rename = move || {
            store.rename_folder(account, "Work", "New", "/").unwrap();
            store.upsert_folder(account, "Work", Some("/"), None).unwrap();
        };
        if late_examine {
            s.server.reset_uid_validity("Work");
            s.server.before_next_examine(rename);
            let result = rustle_engine::load_older(
                &s.store,
                &s.server,
                s.creds.as_ref(),
                &s.account,
                work,
                &SyncOptions::default(),
            )
            .await;
            assert!(result.is_err());
        } else {
            s.server.expunge("Work", uid);
            s.server.after_next_uid_list(rename);
            assert!(!s.sync().await.folder_errors.is_empty());
        }
        assert_eq!(s.store.folder(work).unwrap().path, "New");
        assert_eq!(s.store.folder_sync_state(work).unwrap().uid_validity, validity);
        assert_eq!(s.store.message_location(id).unwrap().uid, uid);
        assert!(s.store.has_pending_wake(id).unwrap());
    }
}
