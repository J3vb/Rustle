//! Regression tests for closing the engine (lock when away): running changes finish, closing stays quick.

use super::slow_servers::SlowLogin;
use super::*;

fn with_trash() -> Setup {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s
}

/// Review finding (lock when away): stopping the engine cut off a delete that was still
/// running, so the mail came back after the next sync without a word. A running action
/// now gets time to finish, like a message that is going out.
#[test]
fn stopping_lets_a_running_delete_finish() {
    let s = with_trash();
    s.server.deliver("INBOX", "Gone", "x@y.be", 1);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(s.sync());
    let m = s.first_inbox_message();
    let handle = Engine::start(EngineConfig {
        store: s.store.clone(),
        backend: Arc::new(SlowLogin(s.server.clone(), false)),
        credentials: s.creds.clone(),
        secrets: Arc::new(MemorySecrets::default()),
        authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
        sync_interval: None,
        sync_options: SyncOptions::default(),
        updates: None,
        outbox: Default::default(),
        watch: None,
    });
    handle.send(Command::Delete(vec![m.id]));
    std::thread::sleep(Duration::from_millis(50));
    handle.shutdown();
    assert!(s.server.uids("INBOX").is_empty(), "the delete was done on the server");
    assert_eq!(s.server.uids("Trash").len(), 1);
}

/// Review finding (lock when away): after sleep the servers are gone, and closing waited
/// for each goodbye until the network timeout, so unlocking hung for minutes.
#[test]
fn closing_does_not_wait_long_for_a_server_that_never_says_goodbye() {
    let s = with_trash();
    s.server.deliver("INBOX", "Gone", "x@y.be", 1);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(s.sync());
    let m = s.first_inbox_message();
    let handle = Engine::start(EngineConfig {
        store: s.store.clone(),
        backend: Arc::new(SlowLogin(s.server.clone(), true)),
        credentials: s.creds.clone(),
        secrets: Arc::new(MemorySecrets::default()),
        authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
        sync_interval: None,
        sync_options: SyncOptions::default(),
        updates: None,
        outbox: Default::default(),
        watch: None,
    });
    // The delete leaves its session in the pool, to be said goodbye to at closing.
    handle.send(Command::Delete(vec![m.id]));
    rt.block_on(async {
        while !matches!(
            tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.unwrap().unwrap(),
            Event::Relocated { .. }
        ) {}
    });
    let started = std::time::Instant::now();
    handle.shutdown();
    assert!(started.elapsed() < Duration::from_secs(8), "closed in {:?}", started.elapsed());
}

#[test]
fn closing_aborts_in_flight_sync_promptly() {
    let s = with_trash();
    let handle = Engine::start(EngineConfig {
        store: s.store.clone(),
        backend: Arc::new(SlowLogin(s.server.clone(), true)),
        credentials: s.creds.clone(),
        secrets: Arc::new(MemorySecrets::default()),
        authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
        sync_interval: None,
        sync_options: SyncOptions::default(),
        updates: None,
        outbox: Default::default(),
        watch: None,
    });
    handle.send(Command::SyncAccount(s.account.id));
    std::thread::sleep(Duration::from_millis(50));
    let started = std::time::Instant::now();
    handle.shutdown();
    assert!(started.elapsed() < Duration::from_secs(5), "closed in {:?}", started.elapsed());
}
