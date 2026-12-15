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
