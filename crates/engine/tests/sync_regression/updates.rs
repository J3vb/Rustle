//! The "Check for updates" button in Settings › About always gets an answer.

use super::*;

/// 18 Dec 2026: Settings got a Check for updates button. In a build without updates
/// (debug, or not Windows) the engine must still answer, or the button would say
/// "Checking…" for ever.
#[test]
fn check_for_updates_answers_in_a_build_without_updates() {
    let s = setup();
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
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    let wait =
        |ms: u64| rt.block_on(async { tokio::time::timeout(Duration::from_millis(ms), handle.events.recv()).await });
    handle.send(Command::SetUpdateCheck(false));
    handle.send(Command::CheckUpdate);
    assert_eq!(wait(5000).unwrap().unwrap(), Event::UpdateCheckFailed { error: rustle_engine::UPDATES_OFF.into() });
    handle.shutdown();
}
