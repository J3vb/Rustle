//! One-click unsubscribe through the engine (see `engine/src/unsubscribe.rs`).

use super::*;

#[test]
fn engine_unsubscribes_with_one_request_and_reports_it() {
    let s = setup();
    s.server.deliver("INBOX", "News", "x@y.be", 1);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(s.sync());
    let m = s.first_inbox_message();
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
    handle.send(Command::Unsubscribe { message: m.id, url: "https://list.x.be/u/1".into() });
    let ev = rt
        .block_on(async { tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.unwrap().unwrap() });
    assert_eq!(ev, Event::Unsubscribed { message: m.id, error: None });
    assert_eq!(s.server.unsubscribed(), vec!["https://list.x.be/u/1"]);
    handle.shutdown();
}
