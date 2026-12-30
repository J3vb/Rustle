//! Regression tests for search.

use super::*;

#[tokio::test]
async fn opened_message_text_and_attachment_names_are_searchable() {
    let s = setup();
    let raw = b"Subject: Order\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nYour parcel code is QX77\r\n--b\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"label-print.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERg==\r\n--b--\r\n".to_vec();
    s.server.deliver_with_raw("INBOX", "Order", "shop@x.be", 1, raw);
    s.sync().await;
    assert!(s.store.search("qx77", 10).unwrap().is_empty(), "not downloaded yet");
    let m = s.first_inbox_message();
    s.pool().fetch_body(m.id).await.unwrap();
    assert_eq!(s.store.search("parcel qx77", 10).unwrap().len(), 1);
    assert_eq!(s.store.search("label", 10).unwrap().len(), 1, "attachment names count");
    assert!(s.store.unindexed_bodies(10).unwrap().is_empty());
}

#[tokio::test]
async fn bodies_cached_before_search_get_indexed() {
    let s = setup();
    s.server.deliver("INBOX", "Old", "x@y.be", 1);
    s.sync().await;
    let m = s.first_inbox_message();
    s.store.save_body(m.id, b"Subject: Old\r\n\r\nremember the zebra\r\n").unwrap();
    assert_eq!(rustle_engine::search::index_pending(&s.store, &Default::default()).unwrap(), 1);
    assert_eq!(s.store.search("zebra", 10).unwrap().len(), 1);
    assert_eq!(rustle_engine::search::index_pending(&s.store, &Default::default()).unwrap(), 0, "only once");
}

/// Review finding (lock when away): indexing kept the database (and its key) open after the
/// engine stopped. Once stopping is set it indexes nothing more.
#[tokio::test]
async fn indexing_stops_when_the_engine_closes() {
    let s = setup();
    s.server.deliver("INBOX", "Old", "x@y.be", 1);
    s.sync().await;
    let m = s.first_inbox_message();
    s.store.save_body(m.id, b"Subject: Old\r\n\r\nremember the zebra\r\n").unwrap();
    let stop = std::sync::atomic::AtomicBool::new(true);
    assert_eq!(rustle_engine::search::index_pending(&s.store, &stop).unwrap(), 0);
    assert_eq!(s.store.unindexed_bodies(10).unwrap().len(), 1, "left for the next start");
}

/// Review 22 Dec 2026 (A1): a mail that ended the program while it was read for search was
/// read again at every start, because its body was saved first and only marked as indexed
/// after the reading. Now a note says which mails are being read.
#[tokio::test]
async fn a_mail_that_stopped_the_program_is_not_read_again_at_the_next_start() {
    let s = setup();
    for (uid, subject) in [(1, "One"), (2, "Two"), (3, "Three")] {
        s.server.deliver("INBOX", subject, "x@y.be", uid);
    }
    s.sync().await;
    let ids: Vec<_> = s.store.list_messages(s.inbox().id, 10, 0).unwrap().iter().map(|m| m.id).collect();
    for (id, word) in ids.iter().zip(["zebra", "kangaroo", "walrus"]) {
        s.store.save_body(*id, format!("Subject: x\r\n\r\nremember the {word}\r\n").as_bytes()).unwrap();
    }
    // The program stopped while these three were read as one batch: the notes are still there.
    s.store.note_bodies_reading(&ids, false).unwrap();
    assert_eq!(rustle_engine::search::index_pending(&s.store, &Default::default()).unwrap(), 3);
    assert!(s.store.bodies_left_reading().unwrap().is_empty());
    assert_eq!(s.store.search("kangaroo", 10).unwrap().len(), 1);

    // It stopped again while one of them was read on its own: that one is left alone from now on.
    for id in &ids {
        s.store.save_body(*id, b"Subject: x\r\n\r\nnew text with a heron\r\n").unwrap();
    }
    s.store.note_bodies_reading(&ids[1..2], true).unwrap();
    assert_eq!(rustle_engine::search::index_pending(&s.store, &Default::default()).unwrap(), 2);
    assert_eq!(s.store.search("heron", 10).unwrap().len(), 2, "the other two are searchable");
    assert!(s.store.unindexed_bodies(10).unwrap().is_empty() && s.store.bodies_left_reading().unwrap().is_empty());
    assert_eq!(
        rustle_engine::search::index_pending(&s.store, &Default::default()).unwrap(),
        0,
        "and it stays that way"
    );
}

#[test]
fn engine_indexes_old_bodies_on_start() {
    let s = setup();
    s.server.deliver("INBOX", "Old", "x@y.be", 1);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(s.sync());
    let m = s.first_inbox_message();
    s.store.save_body(m.id, b"Subject: Old\r\n\r\nkangaroo\r\n").unwrap();
    let handle = Engine::start(EngineConfig {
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
    });
    let mut found = false;
    for _ in 0..100 {
        if !s.store.search("kangaroo", 10).unwrap().is_empty() {
            found = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    handle.shutdown();
    assert!(found, "old body was never indexed");
}

/// Mail text was only downloaded when a mail was opened: it could not be read offline,
/// and search did not know its words.
#[test]
fn mail_is_downloaded_after_a_sync_and_found_by_its_text() {
    let s = setup();
    let mail = |word: &str| format!("Subject: x\r\n\r\nremember the {word}\r\n").into_bytes();
    s.server.deliver_with_raw("INBOX", "Small", "x@y.be", 1, mail("zebra"));
    let big = s.server.deliver_with_raw("INBOX", "Big", "x@y.be", 2, mail("walrus"));
    s.server.set_size("INBOX", big, 100_000);
    s.server.add_folder("Junk", Some(FolderRole::Junk));
    s.server.deliver_with_raw("Junk", "Spam", "x@y.be", 1, mail("heron"));
    let handle = Engine::start(EngineConfig {
        store: s.store.clone(),
        backend: Arc::new(s.server.clone()),
        credentials: s.creds.clone(),
        secrets: Arc::new(MemorySecrets::default()),
        authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
        sync_interval: None,
        sync_options: SyncOptions { fetch_ahead: Some(2000), ..Default::default() },
        updates: None,
        outbox: Default::default(),
        watch: None,
    });
    handle.send(Command::SyncAll);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        match handle.events.try_recv() {
            Ok(Event::FetchedAhead) => break,
            _ => std::thread::sleep(std::time::Duration::from_millis(10)),
        }
        assert!(std::time::Instant::now() < deadline, "nothing was fetched ahead");
    }
    assert_eq!(s.store.search("zebra", 10).unwrap().len(), 1);
    assert!(s.store.search("walrus", 10).unwrap().is_empty(), "too big: waits until opened");
    assert!(s.store.search("heron", 10).unwrap().is_empty(), "junk waits until opened");
    handle.shutdown();
}
