//! Regression tests for sync, run against the in-memory fake server.
//! Every bug found in sync should get a test here.

#![expect(clippy::unwrap_used, reason = "test helpers: a panic is the failure message")]

use std::sync::Arc;
use std::time::Duration;

use rustle_accounts::{MemorySecrets, OAuthClients, SecretKind, SecretStore, StoredCredentials, preset};
use rustle_domain::{Account, Flags, FolderRole, Provider};
use rustle_engine::fake::FakeBackend;
use rustle_engine::{Command, Engine, EngineConfig, Event, SyncOptions, SyncReport, sync_account};
use rustle_storage::Store;

#[path = "sync_regression/account_setup.rs"]
mod account_setup;
#[path = "sync_regression/flag_queue.rs"]
mod flag_queue;
#[path = "sync_regression/flags.rs"]
mod flags;
#[path = "sync_regression/folder_returns.rs"]
mod folder_returns;
#[path = "sync_regression/folders.rs"]
mod folders;
#[path = "sync_regression/pool.rs"]
mod pool;
#[path = "sync_regression/relocate.rs"]
mod relocate;
#[path = "sync_regression/sending.rs"]
mod sending;
#[path = "sync_regression/skipped.rs"]
mod skipped;
mod slow_servers;
#[path = "sync_regression/snooze_recovery.rs"]
mod snooze_recovery;
#[path = "sync_regression/stopping.rs"]
mod stopping;
#[path = "sync_regression/watch.rs"]
mod watch;

pub(crate) use folders::folder_id;
pub(crate) use watch::{new_mail_subjects, watching_engine};

struct Setup {
    store: Store,
    server: FakeBackend,
    creds: Arc<StoredCredentials>,
    account: Account,
}

fn setup() -> Setup {
    let _ = tracing_subscriber::fmt().with_test_writer().with_env_filter("debug").try_init();
    let store = Store::open_in_memory().unwrap();
    let cfg = preset(Provider::Telenet, "me@telenet.be", "Me");
    let id = store.insert_account(&cfg).unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    secrets.set(id, SecretKind::Password, "pw").unwrap();
    let server = FakeBackend::new();
    server.add_folder("INBOX", Some(FolderRole::Inbox));
    server.add_folder("Sent", Some(FolderRole::Sent));
    Setup {
        account: store.get_account(id).unwrap(),
        store,
        server,
        creds: Arc::new(StoredCredentials::new(secrets, OAuthClients::default())),
    }
}

impl Setup {
    async fn sync(&self) -> rustle_engine::SyncReport {
        self.sync_with(&SyncOptions::default()).await
    }

    async fn sync_with(&self, opts: &SyncOptions) -> rustle_engine::SyncReport {
        sync_account(&self.store, &self.server, self.creds.as_ref(), &self.account, opts).await.unwrap()
    }

    fn inbox(&self) -> rustle_domain::Folder {
        self.store.list_folders(self.account.id).unwrap().into_iter().find(|f| f.path == "INBOX").unwrap()
    }
}

#[tokio::test]
async fn first_sync_creates_folders_and_messages() {
    let s = setup();
    s.server.deliver("INBOX", "Hello", "a@example.com", 100);
    s.server.deliver("INBOX", "World", "b@example.com", 200);
    let r = s.sync().await;
    assert_eq!(r.folders, 2);
    assert_eq!(r.new_messages, 2);
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    assert_eq!(msgs[0].subject, "World");
    assert_eq!(s.inbox().unread, 2);
}

#[tokio::test]
async fn second_sync_only_fetches_new_mail() {
    let s = setup();
    s.server.deliver("INBOX", "One", "a@example.com", 100);
    s.sync().await;
    s.server.deliver("INBOX", "Two", "a@example.com", 200);
    let r = s.sync().await;
    assert_eq!(r.new_messages, 1);
    assert_eq!(s.store.count_messages(s.inbox().id).unwrap(), 2);
}

#[tokio::test]
async fn sync_with_no_changes_is_a_noop() {
    let s = setup();
    s.server.deliver("INBOX", "One", "a@example.com", 100);
    s.sync().await;
    let r = s.sync().await;
    assert_eq!((r.new_messages, r.flag_changes, r.removed_messages), (0, 0, 0));
}

#[tokio::test]
async fn flag_changes_on_server_reach_local_store() {
    let s = setup();
    let uid = s.server.deliver("INBOX", "One", "a@example.com", 100);
    s.sync().await;
    s.server.set_flags("INBOX", uid, Flags { seen: true, flagged: true, ..Default::default() });
    let r = s.sync().await;
    assert_eq!(r.flag_changes, 1);
    let m = &s.store.list_messages(s.inbox().id, 10, 0).unwrap()[0];
    assert!(m.flags.seen && m.flags.flagged);
    assert_eq!(s.inbox().unread, 0);
}

/// Review finding (14 Dec 2026): a flag set here flipped back when a sync read
/// the server's flags before the change had reached the server.
#[tokio::test]
async fn a_flag_set_here_is_not_flipped_back_by_a_sync_that_read_the_old_flags() {
    let s = setup();
    s.server.deliver("INBOX", "One", "a@example.com", 100);
    s.sync().await;
    let id = s.store.list_messages(s.inbox().id, 10, 0).unwrap()[0].id;
    // Flagged here; the change is on its way to the server but not there yet.
    s.store.set_message_flags(id, Flags { flagged: true, ..Default::default() }).unwrap();
    s.server.deliver("INBOX", "Two", "b@example.com", 200);
    let r = s.sync().await;
    assert_eq!(r.new_messages, 1, "the sync did read the folder again");
    assert!(s.store.message_flags(id).unwrap().flagged, "the user's flag stays");

    s.server.without_modseq(true);
    s.sync().await;
    assert!(s.store.message_flags(id).unwrap().flagged, "also on servers without CONDSTORE");
}

#[tokio::test]
async fn expunged_messages_are_removed_locally() {
    let s = setup();
    let a = s.server.deliver("INBOX", "Keep", "a@example.com", 100);
    let b = s.server.deliver("INBOX", "Delete", "a@example.com", 200);
    s.sync().await;
    s.server.expunge("INBOX", b);
    let r = s.sync().await;
    assert_eq!(r.removed_messages, 1);
    assert_eq!(s.store.list_uids(s.inbox().id).unwrap(), vec![a]);
}

#[tokio::test]
async fn uid_validity_change_refetches_folder() {
    let s = setup();
    s.server.deliver("INBOX", "One", "a@example.com", 100);
    s.server.deliver("INBOX", "Two", "a@example.com", 200);
    s.sync().await;
    s.server.expunge("INBOX", 1);
    s.server.reset_uid_validity("INBOX");
    let r = s.sync().await;
    assert_eq!(r.new_messages, 1);
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    assert_eq!(msgs.len(), 1);
    assert_eq!((msgs[0].uid, msgs[0].subject.as_str()), (1, "Two"));
}

#[tokio::test]
async fn folders_deleted_on_server_are_removed() {
    let s = setup();
    s.server.add_folder("Old", None);
    s.sync().await;
    assert_eq!(s.store.list_folders(s.account.id).unwrap().len(), 3);
    s.server.remove_folder("Old");
    s.sync().await;
    let paths: Vec<_> = s.store.list_folders(s.account.id).unwrap().into_iter().map(|f| f.path).collect();
    assert_eq!(paths, ["INBOX", "Sent"]);
}

/// Test report: "[Gmail]" can't be opened (\\Noselect) but showed up as a normal folder.
#[tokio::test]
async fn container_folders_are_stored_but_not_selectable() {
    let s = setup();
    s.server.add_container("[Gmail]");
    s.server.add_folder("[Gmail]/Trash", Some(FolderRole::Trash));
    s.sync().await;
    let folders = s.store.list_folders(s.account.id).unwrap();
    let state: Vec<_> = folders.iter().map(|f| (f.path.as_str(), f.selectable)).collect();
    assert_eq!(state, [("INBOX", true), ("Sent", true), ("[Gmail]", false), ("[Gmail]/Trash", true)]);
}

#[tokio::test]
async fn first_sync_respects_initial_window() {
    let s = setup();
    for i in 0..10 {
        s.server.deliver("INBOX", &format!("m{i}"), "a@example.com", i);
    }
    let r = s.sync_with(&SyncOptions { initial_window: 3, ..Default::default() }).await;
    assert_eq!(r.new_messages, 3);
    assert_eq!(s.store.list_uids(s.inbox().id).unwrap(), vec![8, 9, 10]);

    // Old messages skipped on purpose must not come back on the next sync.
    s.server.deliver("INBOX", "new", "a@example.com", 100);
    let r = s.sync_with(&SyncOptions { initial_window: 3, ..Default::default() }).await;
    assert_eq!(r.new_messages, 1);
    assert_eq!(s.store.list_uids(s.inbox().id).unwrap(), vec![8, 9, 10, 11]);
}

// ---- Older mail: beyond the first window ----

impl Setup {
    async fn load_older(&self, window: usize) -> rustle_engine::OlderReport {
        let opts = SyncOptions { initial_window: window, ..Default::default() };
        rustle_engine::load_older(&self.store, &self.server, self.creds.as_ref(), &self.account, self.inbox().id, &opts)
            .await
            .unwrap()
    }
}

/// Review finding: mail older than the first 2000 per folder could never be reached.
#[tokio::test]
async fn older_mail_is_counted_and_loads_in_batches_newest_first() {
    let s = setup();
    for i in 0..10 {
        s.server.deliver("INBOX", &format!("m{i}"), "a@example.com", i);
    }
    s.sync_with(&SyncOptions { initial_window: 3, ..Default::default() }).await;
    let inbox = s.inbox().id;
    assert_eq!(s.store.older_on_server(inbox).unwrap(), 7);

    let r = s.load_older(3).await;
    assert_eq!((r.loaded, r.remaining), (3, 4));
    assert_eq!(s.store.list_uids(inbox).unwrap(), vec![5, 6, 7, 8, 9, 10]);
    assert_eq!(s.store.older_on_server(inbox).unwrap(), 4);

    // The next sync keeps what was loaded and still knows how much is left.
    let r = s.sync_with(&SyncOptions { initial_window: 3, ..Default::default() }).await;
    assert_eq!(r.new_messages, 0);
    assert_eq!(s.store.list_uids(inbox).unwrap(), vec![5, 6, 7, 8, 9, 10]);
    assert_eq!(s.store.older_on_server(inbox).unwrap(), 4);

    let r = s.load_older(100).await;
    assert_eq!((r.loaded, r.remaining), (4, 0));
    assert_eq!(s.store.list_uids(inbox).unwrap(), (1..=10).collect::<Vec<u32>>());

    let r = s.load_older(100).await;
    assert_eq!((r.loaded, r.remaining), (0, 0), "asking again when nothing is left is harmless");
}

#[tokio::test]
async fn a_folder_that_fits_in_the_window_has_no_older_mail() {
    let s = setup();
    s.server.deliver("INBOX", "one", "a@example.com", 1);
    s.server.deliver("INBOX", "two", "a@example.com", 2);
    s.sync().await;
    assert_eq!(s.store.older_on_server(s.inbox().id).unwrap(), 0);
    let r = s.load_older(100).await;
    assert_eq!((r.loaded, r.remaining), (0, 0));
}

#[tokio::test]
async fn loading_older_mail_after_the_server_renumbered_rebuilds_the_folder() {
    let s = setup();
    for i in 0..6 {
        s.server.deliver("INBOX", &format!("m{i}"), "a@example.com", i);
    }
    s.sync_with(&SyncOptions { initial_window: 2, ..Default::default() }).await;
    s.server.reset_uid_validity("INBOX");
    let r = s.load_older(2).await;
    assert_eq!((r.loaded, r.remaining), (2, 4));
    assert_eq!(s.store.list_uids(s.inbox().id).unwrap(), vec![5, 6]);
}

#[test]
fn engine_loads_older_mail_on_command() {
    let s = setup();
    for i in 0..5 {
        s.server.deliver("INBOX", &format!("m{i}"), "a@example.com", i);
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    rt.block_on(s.sync_with(&SyncOptions { initial_window: 2, ..Default::default() }));
    let inbox = s.inbox().id;
    let handle = Engine::start(EngineConfig {
        store: s.store.clone(),
        backend: Arc::new(s.server.clone()),
        credentials: s.creds.clone(),
        secrets: Arc::new(MemorySecrets::default()),
        authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
        sync_interval: None,
        sync_options: SyncOptions { initial_window: 2, ..Default::default() },
        updates: None,
        outbox: Default::default(),
        watch: None,
    });
    handle.send(Command::LoadOlder(inbox));
    assert_eq!(next_events(&handle, 1), vec![Event::OlderLoaded { folder: inbox, loaded: 2, remaining: 1 }]);

    s.server.reject_login(true);
    handle.send(Command::LoadOlder(inbox));
    let events = next_events(&handle, 1);
    assert!(matches!(&events[0], Event::OlderFailed { folder, .. } if *folder == inbox), "{events:?}");
    handle.shutdown();
}

#[tokio::test]
async fn one_broken_folder_does_not_stop_the_rest() {
    let s = setup();
    s.server.deliver("INBOX", "One", "a@example.com", 100);
    s.server.fail_folder(Some("Sent"));
    let r = s.sync().await;
    assert_eq!(r.folders, 1);
    assert_eq!(r.new_messages, 1);
    assert_eq!(r.folder_errors.len(), 1);
    assert_eq!(r.folder_errors[0].0, "Sent");
}

#[tokio::test]
async fn rejected_login_is_an_auth_error() {
    let s = setup();
    s.server.reject_login(true);
    let err =
        sync_account(&s.store, &s.server, s.creds.as_ref(), &s.account, &SyncOptions::default()).await.unwrap_err();
    assert!(err.is_auth());
}

#[tokio::test]
async fn missing_password_fails_before_connecting() {
    let s = setup();
    let creds = StoredCredentials::new(Arc::new(MemorySecrets::default()), OAuthClients::default());
    let err = sync_account(&s.store, &s.server, &creds, &s.account, &SyncOptions::default()).await.unwrap_err();
    assert!(err.to_string().contains("no Password stored"), "{err}");
    assert_eq!(s.server.connect_count(), 0);
}

#[test]
fn engine_runs_sync_on_command_and_reports_events() {
    let s = setup();
    s.server.deliver("INBOX", "Hello", "a@example.com", 100);
    let secrets = Arc::new(MemorySecrets::default());
    secrets.set(s.account.id, SecretKind::Password, "pw").unwrap();
    let handle = Engine::start(EngineConfig {
        store: s.store.clone(),
        backend: Arc::new(s.server.clone()),
        credentials: Arc::new(StoredCredentials::new(secrets, OAuthClients::default())),
        secrets: Arc::new(MemorySecrets::default()),
        authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
        sync_interval: None,
        sync_options: SyncOptions::default(),
        updates: None,
        outbox: Default::default(),
        watch: None,
    });
    handle.send(Command::SyncAll);

    let recv = |h: &rustle_engine::EngineHandle| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        rt.block_on(async { tokio::time::timeout(Duration::from_secs(5), h.events.recv()).await.unwrap().unwrap() })
    };
    assert_eq!(recv(&handle), Event::SyncStarted { account: s.account.id });
    match recv(&handle) {
        Event::SyncFinished { account, report } => {
            assert_eq!(account, s.account.id);
            assert_eq!(report.new_messages, 1);
        }
        other => panic!("unexpected event {other:?}"),
    }
    handle.shutdown();
}

/// The settings screen changes how often mail is checked while the app runs.
#[test]
fn the_sync_interval_can_be_changed_and_turned_off_while_running() {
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
    assert!(wait(200).is_err(), "no timer: nothing syncs by itself");

    handle.send(Command::SetSyncInterval(Some(Duration::from_millis(100))));
    assert_eq!(wait(5000).unwrap().unwrap(), Event::SyncStarted { account: s.account.id });
    assert!(matches!(wait(5000).unwrap().unwrap(), Event::SyncFinished { .. }));
    assert_eq!(wait(5000).unwrap().unwrap(), Event::MailAnnounced { account: s.account.id });
    assert_eq!(wait(5000).unwrap().unwrap(), Event::SyncStarted { account: s.account.id }, "and it keeps going");

    handle.send(Command::SetSyncInterval(None));
    // A sync that was already on its way may still finish.
    while wait(400).is_ok() {}
    assert!(wait(400).is_err(), "timer off: nothing syncs by itself any more");
    handle.shutdown();
}

/// Test report: two full syncs right at startup (the app's own and the timer's first tick).
#[test]
fn sync_timer_does_not_fire_at_startup() {
    let s = setup();
    let handle = Engine::start(EngineConfig {
        store: s.store.clone(),
        backend: Arc::new(s.server.clone()),
        credentials: s.creds.clone(),
        secrets: Arc::new(MemorySecrets::default()),
        authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
        sync_interval: Some(Duration::from_millis(400)),
        sync_options: SyncOptions::default(),
        updates: None,
        outbox: Default::default(),
        watch: None,
    });
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    let early = rt.block_on(async { tokio::time::timeout(Duration::from_millis(150), handle.events.recv()).await });
    assert!(early.is_err(), "no sync before the first period: {early:?}");
    let later = rt
        .block_on(async { tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await })
        .unwrap()
        .unwrap();
    assert_eq!(later, Event::SyncStarted { account: s.account.id });
    handle.shutdown();
}

#[test]
fn engine_reports_auth_failure_as_needs_sign_in() {
    let s = setup();
    s.server.reject_login(true);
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
    handle.send(Command::SyncAccount(s.account.id));
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    let events: Vec<Event> = rt.block_on(async {
        let mut v = Vec::new();
        for _ in 0..2 {
            v.push(tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.unwrap().unwrap());
        }
        v
    });
    assert!(matches!(events[1], Event::SyncFailed { needs_sign_in: true, .. }), "{events:?}");
    handle.shutdown();
}

/// A browser sign-in that the user never finishes: it waits until released, then times out.
/// Later sign-ins are refused right away.
struct StuckThenRefused {
    calls: std::sync::atomic::AtomicUsize,
    release: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl rustle_accounts::Authorizer for StuckThenRefused {
    async fn sign_in(
        &self,
        _provider: Provider,
        _email: &str,
    ) -> Result<rustle_accounts::TokenSet, rustle_accounts::AccountsError> {
        use rustle_accounts::OAuthError;
        if self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            self.release.notified().await;
            return Err(OAuthError::Timeout.into());
        }
        Err(OAuthError::Denied("second try refused".into()).into())
    }
}

/// The browser showed an error page, so the first sign-in kept waiting. The
/// user tried again; minutes later the first one timed out and its "timed out"
/// replaced what the dialog was showing for the second try.
#[test]
fn an_older_sign_in_that_ends_later_does_not_report_over_a_newer_one() {
    let s = setup();
    let authorizer = Arc::new(StuckThenRefused { calls: Default::default(), release: Default::default() });
    let handle = Engine::start(EngineConfig {
        store: s.store.clone(),
        backend: Arc::new(s.server.clone()),
        credentials: s.creds.clone(),
        secrets: Arc::new(MemorySecrets::default()),
        authorizer: authorizer.clone(),
        sync_interval: None,
        sync_options: SyncOptions::default(),
        updates: None,
        outbox: Default::default(),
        watch: None,
    });
    let outlook =
        || Command::AddAccount { config: preset(Provider::Microsoft, "me@outlook.com", "Me"), password: None };
    handle.send(outlook());
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    let wait =
        |ms: u64| rt.block_on(async { tokio::time::timeout(Duration::from_millis(ms), handle.events.recv()).await });
    assert!(wait(200).is_err(), "the first sign-in is still waiting for the browser");

    handle.send(outlook());
    match wait(5000).unwrap().unwrap() {
        Event::AccountSetupFailed { error, .. } => assert!(error.contains("second try refused"), "{error}"),
        other => panic!("{other:?}"),
    }

    authorizer.release.notify_one();
    assert!(wait(400).is_err(), "the first attempt's time-out is not shown over the newer result");
    assert_eq!(authorizer.calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    handle.shutdown();
}

/// Credentials whose OAuth sign-in the provider no longer accepts.
struct ExpiredSignIn;

#[async_trait::async_trait]
impl rustle_accounts::CredentialSource for ExpiredSignIn {
    async fn credentials(
        &self,
        _account: &Account,
    ) -> Result<rustle_accounts::Credentials, rustle_accounts::AccountsError> {
        Err(rustle_accounts::oauth::OAuthError::Expired("invalid_grant".into()).into())
    }
    fn invalidate(&self, _account: rustle_domain::AccountId) {}
}

fn next_events(handle: &rustle_engine::EngineHandle, count: usize) -> Vec<Event> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    rt.block_on(async {
        let mut v = Vec::new();
        for _ in 0..count {
            v.push(tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.unwrap().unwrap());
        }
        v
    })
}

/// Review finding: when Google or Microsoft stops accepting the stored sign-in
/// (Google test apps: after 7 days), sync showed a vague error and no way to fix it.
#[test]
fn engine_reports_an_expired_oauth_sign_in_as_needs_sign_in() {
    let s = setup();
    let handle = Engine::start(EngineConfig {
        store: s.store.clone(),
        backend: Arc::new(s.server.clone()),
        credentials: Arc::new(ExpiredSignIn),
        secrets: Arc::new(MemorySecrets::default()),
        authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
        sync_interval: None,
        sync_options: SyncOptions::default(),
        updates: None,
        outbox: Default::default(),
        watch: None,
    });
    handle.send(Command::SyncAccount(s.account.id));
    let events = next_events(&handle, 2);
    assert!(matches!(events[1], Event::SyncFailed { needs_sign_in: true, .. }), "{events:?}");
    assert_eq!(s.server.connect_count(), 0, "no login attempt without a token");
    handle.shutdown();
}

/// Review finding: the "sync is running" mark was only cleared at the very end of
/// a sync. A sync that died halfway left the account unable to sync until restart.
#[test]
fn a_crashed_sync_reports_failure_and_does_not_block_the_next_one() {
    let s = setup();
    s.server.deliver("INBOX", "Hello", "a@example.com", 100);
    s.server.panic_on_connect(true);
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
    handle.send(Command::SyncAccount(s.account.id));
    let events = next_events(&handle, 2);
    assert_eq!(events[0], Event::SyncStarted { account: s.account.id });
    assert!(matches!(events[1], Event::SyncFailed { needs_sign_in: false, .. }), "{events:?}");

    s.server.panic_on_connect(false);
    handle.send(Command::SyncAccount(s.account.id));
    let events = next_events(&handle, 2);
    assert_eq!(events[0], Event::SyncStarted { account: s.account.id });
    assert!(matches!(&events[1], Event::SyncFinished { report, .. } if report.new_messages == 1), "{events:?}");
    handle.shutdown();
}

// ---- Reading messages: bodies and flags ----

impl Setup {
    fn pool(&self) -> rustle_engine::SessionPool {
        rustle_engine::SessionPool::new(self.store.clone(), Arc::new(self.server.clone()), self.creds.clone())
    }

    fn first_inbox_message(&self) -> rustle_domain::MessageSummary {
        self.store.list_messages(self.inbox().id, 10, 0).unwrap().remove(0)
    }
}

#[tokio::test]
async fn body_is_fetched_once_then_cached() {
    let s = setup();
    s.server.deliver("INBOX", "Hello", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    let pool = s.pool();
    pool.fetch_body(m.id).await.unwrap();
    pool.fetch_body(m.id).await.unwrap();
    assert_eq!(s.server.raw_fetch_count(), 1);
    let raw = s.store.get_body(m.id).unwrap().unwrap();
    assert!(String::from_utf8_lossy(&raw).contains("Body of Hello"));
}

#[tokio::test]
async fn pool_reuses_one_connection() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let before = s.server.connect_count();
    let pool = s.pool();
    for m in s.store.list_messages(s.inbox().id, 10, 0).unwrap() {
        pool.fetch_body(m.id).await.unwrap();
    }
    assert_eq!(s.server.connect_count() - before, 1);
}

#[tokio::test]
async fn closed_pooled_connection_is_replaced() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let pool = s.pool();
    pool.fetch_body(msgs[0].id).await.unwrap();
    s.server.drop_connections();
    pool.fetch_body(msgs[1].id).await.unwrap();
    assert!(s.store.get_body(msgs[1].id).unwrap().is_some());
}

/// Test report: reading a Gmail mail left its All Mail copy unread until much later.
#[tokio::test]
async fn mark_read_also_marks_gmail_label_copies() {
    let s = setup();
    s.server.add_folder("[Gmail]/All Mail", Some(FolderRole::All));
    s.server.deliver("INBOX", "Hello", "a@example.com", 100);
    s.server.deliver("[Gmail]/All Mail", "Hello", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    s.pool().set_flags(m.id, rustle_engine::FlagChange { seen: Some(true), ..Default::default() }).await.unwrap();
    let all =
        s.store.list_folders(s.account.id).unwrap().into_iter().find(|f| f.role == Some(FolderRole::All)).unwrap();
    assert_eq!(all.unread, 0, "All Mail copy is read too");
}

#[tokio::test]
async fn mark_read_reaches_server() {
    let s = setup();
    let uid = s.server.deliver("INBOX", "Hello", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    let flags = s
        .pool()
        .set_flags(m.id, rustle_engine::FlagChange { seen: Some(true), flagged: Some(true), answered: None, tag: None })
        .await
        .unwrap();
    assert!(flags.seen && flags.flagged);
    let server = s.server.flags("INBOX", uid).unwrap();
    assert!(server.seen && server.flagged);
    assert_eq!(s.inbox().unread, 0);
    // The next sync must not undo it.
    s.sync().await;
    assert!(s.store.message_flags(m.id).unwrap().seen);
}

#[tokio::test]
async fn failed_flag_change_is_undone_locally() {
    let s = setup();
    let uid = s.server.deliver("INBOX", "Hello", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    s.server.fail_actions(true);
    let r = s.pool().set_flags(m.id, rustle_engine::FlagChange { seen: Some(true), ..Default::default() }).await;
    assert!(r.is_err());
    assert!(!s.store.message_flags(m.id).unwrap().seen);
    assert!(!s.server.flags("INBOX", uid).unwrap().seen);
}

#[tokio::test]
async fn many_messages_are_marked_read_in_one_go_across_folders() {
    let s = setup();
    let a = s.server.deliver("INBOX", "A", "a@example.com", 100);
    let b = s.server.deliver("INBOX", "B", "a@example.com", 200);
    let c = s.server.deliver("Sent", "C", "a@example.com", 300);
    let read_before = s.server.deliver("INBOX", "D", "a@example.com", 400);
    s.sync().await;
    let sent = s.store.list_folders(s.account.id).unwrap().into_iter().find(|f| f.path == "Sent").unwrap();
    let mut ids: Vec<_> = s.store.list_messages(s.inbox().id, 10, 0).unwrap().iter().map(|m| m.id).collect();
    ids.extend(s.store.list_messages(sent.id, 10, 0).unwrap().iter().map(|m| m.id));
    let d = *ids.first().unwrap();
    s.pool().set_flags(d, rustle_engine::FlagChange { seen: Some(true), ..Default::default() }).await.unwrap();

    let change = rustle_engine::FlagChange { seen: Some(true), ..Default::default() };
    let r = s.pool().set_flags_many(&ids, change).await;
    assert!(r.error.is_none(), "{:?}", r.error);
    assert_eq!(r.changed, 3, "the one that was read already does not count");
    assert_eq!(r.accounts, vec![s.account.id]);
    for (folder, uid, subject) in [("INBOX", a, "A"), ("INBOX", b, "B"), ("Sent", c, "C"), ("INBOX", read_before, "D")]
    {
        assert!(s.server.flags(folder, uid).unwrap().seen, "message {subject} in {folder}");
    }
    assert_eq!(s.inbox().unread, 0);
    s.sync().await;
    assert_eq!(s.inbox().unread, 0, "the next sync must not undo it");
}

#[test]
fn engine_changes_flags_on_many_messages_and_reports_once() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    rt.block_on(s.sync());
    let ids: Vec<_> = s.store.list_messages(s.inbox().id, 10, 0).unwrap().iter().map(|m| m.id).collect();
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
    let change = rustle_engine::FlagChange { flagged: Some(true), ..Default::default() };
    handle.send(Command::SetFlagsMany { messages: ids.clone(), change });
    assert_eq!(next_events(&handle, 1), vec![Event::FlagsChanged { changed: 2, error: None }]);

    s.server.fail_actions(true);
    let change = rustle_engine::FlagChange { seen: Some(true), ..Default::default() };
    handle.send(Command::SetFlagsMany { messages: ids, change });
    let events = next_events(&handle, 1);
    assert!(matches!(&events[0], Event::FlagsChanged { changed: 0, error: Some(_) }), "{events:?}");
    assert_eq!(s.inbox().unread, 2);
    handle.shutdown();
}

#[tokio::test]
async fn mark_folder_read_covers_every_unread_message() {
    let s = setup();
    for i in 0..5 {
        s.server.deliver("INBOX", &format!("m{i}"), "a@example.com", i);
    }
    s.server.deliver("Sent", "other folder", "a@example.com", 9);
    s.sync().await;
    let r = s.pool().mark_folder_read(s.inbox().id).await;
    assert!(r.error.is_none());
    assert_eq!(r.changed, 5);
    assert_eq!(s.inbox().unread, 0);
    for uid in 1..=5 {
        assert!(s.server.flags("INBOX", uid).unwrap().seen);
    }
    assert!(!s.server.flags("Sent", 1).unwrap().seen, "other folders are left alone");
    assert_eq!(s.pool().mark_folder_read(s.inbox().id).await.changed, 0);
}

#[tokio::test]
async fn a_failed_bulk_flag_change_is_undone_locally() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let ids: Vec<_> = s.store.list_messages(s.inbox().id, 10, 0).unwrap().iter().map(|m| m.id).collect();
    s.server.fail_actions(true);
    let r = s.pool().set_flags_many(&ids, rustle_engine::FlagChange { seen: Some(true), ..Default::default() }).await;
    assert!(r.error.is_some());
    assert_eq!(r.changed, 0);
    assert_eq!(s.inbox().unread, 2);
}

#[tokio::test]
async fn failed_body_fetch_caches_nothing() {
    let s = setup();
    s.server.deliver("INBOX", "Hello", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    s.server.fail_actions(true);
    assert!(s.pool().fetch_body(m.id).await.is_err());
    assert!(s.store.get_body(m.id).unwrap().is_none());
}

/// A server that says a mail is bigger than Rustle opens: nothing is downloaded, and
/// the error says why in plain words.
#[tokio::test]
async fn a_mail_bigger_than_the_limit_is_not_downloaded() {
    let s = setup();
    let uid = s.server.deliver("INBOX", "Huge", "a@example.com", 100);
    s.server.set_size("INBOX", uid, rustle_engine::actions::MAX_MESSAGE + 1);
    s.sync().await;
    let m = s.first_inbox_message();
    let err = s.pool().fetch_body(m.id).await.unwrap_err();
    assert!(err.to_string().contains("101 MB"), "{err}");
    assert_eq!(s.server.raw_fetch_count(), 0);
    assert!(s.store.get_body(m.id).unwrap().is_none());
}

#[tokio::test]
async fn body_fetch_refuses_after_uid_validity_change() {
    let s = setup();
    s.server.deliver("INBOX", "Hello", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    s.server.reset_uid_validity("INBOX");
    let err = s.pool().fetch_body(m.id).await.unwrap_err();
    assert!(err.to_string().contains("sync"), "{err}");
    assert_eq!(s.server.raw_fetch_count(), 0);
}

#[test]
fn engine_fetch_body_and_set_flags_send_events() {
    let s = setup();
    let uid = s.server.deliver("INBOX", "Hello", "a@example.com", 100);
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
    let next = || {
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.unwrap().unwrap()
        })
    };
    handle.send(Command::FetchBody(m.id));
    assert_eq!(next(), Event::BodyReady { message: m.id });
    handle.send(Command::SetFlags {
        message: m.id,
        change: rustle_engine::FlagChange { seen: Some(true), ..Default::default() },
    });
    match next() {
        Event::FlagsUpdated { message, flags } => assert!(message == m.id && flags.seen),
        other => panic!("unexpected {other:?}"),
    }
    assert!(s.server.flags("INBOX", uid).unwrap().seen);
    handle.shutdown();
}

// ---- Search ----

#[path = "sync_regression/search.rs"]
mod search;

// ---- Pictures in mail ----

#[path = "sync_regression/colour_tags.rs"]
mod colour_tags;
#[path = "sync_regression/gone_connections.rs"]
mod gone_connections;
#[path = "sync_regression/leaving.rs"]
mod leaving;
#[path = "sync_regression/mail_rules.rs"]
mod mail_rules;
#[path = "sync_regression/pictures.rs"]
mod pictures;
#[path = "sync_regression/rule_retries.rs"]
mod rule_retries;
#[path = "sync_regression/unsubscribe.rs"]
mod unsubscribe;
#[path = "sync_regression/updates.rs"]
mod updates;

/// Test report: the log held the full text of every sent mail.
#[test]
fn command_log_lines_hold_no_mail_text_or_web_addresses() {
    let send = Command::Send {
        account: rustle_domain::AccountId(1),
        draft: rustle_domain::OutgoingDraft {
            to: vec!["anna@x.be".into()],
            subject: "Private subject".into(),
            body: "Private body text".into(),
            ..Default::default()
        },
        source: Some(Box::new(rustle_domain::DraftContent { body: "Private body text".into(), ..Default::default() })),
    };
    let line = send.summary();
    for secret in ["Private", "anna@x.be"] {
        // The message names no data: a failing test must not print the line either.
        assert!(!line.contains(secret), "the Send log line holds mail text or an address");
    }
    let fetch =
        Command::FetchImages { message: rustle_domain::MessageId(3), urls: vec!["https://track.x.be/?user=me".into()] };
    assert!(!fetch.summary().contains("track.x.be"), "the FetchImages log line holds a web address");
    let leave = Command::Unsubscribe { message: rustle_domain::MessageId(3), url: "https://list.x.be/u?me=1".into() };
    assert!(!leave.summary().contains("list.x.be"), "the Unsubscribe log line holds a web address");
}

// ---- New mail arrives by itself (inbox watch) ----

/// Wait (up to 10 s) until `ready` says yes.
fn wait_until(what: &str, ready: impl Fn() -> bool) {
    let started = std::time::Instant::now();
    while !ready() {
        assert!(started.elapsed() < Duration::from_secs(10), "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Events until one matches, within 10 s. Returns everything seen, the match last.
fn events_until(handle: &rustle_engine::EngineHandle, wanted: impl Fn(&Event) -> bool) -> Vec<Event> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    rt.block_on(async {
        let mut seen = Vec::new();
        loop {
            match tokio::time::timeout(Duration::from_secs(10), handle.events.recv()).await {
                Ok(Ok(ev)) => {
                    let done = wanted(&ev);
                    seen.push(ev);
                    if done {
                        return seen;
                    }
                }
                other => panic!("no matching event ({other:?}); saw {seen:?}"),
            }
        }
    })
}

/// No events at all for a short while.
fn assert_quiet(handle: &rustle_engine::EngineHandle) {
    std::thread::sleep(Duration::from_millis(300));
    if let Ok(ev) = handle.events.try_recv() {
        panic!("expected no event, got {ev:?}");
    }
}

/// One calendar that fails (a 500 on listing) used to end the whole round with
/// `?`, so the account's other calendars never synced again.
#[tokio::test]
async fn one_broken_calendar_does_not_stop_the_others() {
    use rustle_engine::calendar::sync_calendars_at;
    let s = setup();
    let home = "https://dav.telenet.be/cal/me/";
    let (broken, work) = ("https://dav.telenet.be/cal/me/a-broken/", "https://dav.telenet.be/cal/me/work/");
    let ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:1\r\nSUMMARY:Standup\r\nDTSTART:20261214T090000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    s.server.serve_calendars(home);
    s.server.add_calendar(broken, "Broken");
    s.server.add_calendar(work, "Work");
    s.server.put_event(broken, &format!("{broken}1.ics"), ics);
    s.server.put_event(work, &format!("{work}1.ics"), ics);
    s.server.break_calendar(broken, true);

    let r = sync_calendars_at(&s.store, &s.server, s.creds.as_ref(), &s.account, 1000).await.unwrap().unwrap();
    assert_eq!((r.calendars, r.fetched, r.failed), (2, 1, 1));
    let cals = s.store.list_calendars(s.account.id).unwrap();
    let id = |url: &str| cals.iter().find(|c| c.url == url).unwrap().id;
    assert_eq!(s.store.calendar_objects(id(work)).unwrap().len(), 1, "the good calendar synced");
    assert_eq!(s.store.calendar_ctag(id(broken)).unwrap(), None, "no ctag kept: looked at again next time");

    s.server.break_calendar(broken, false);
    let r = sync_calendars_at(&s.store, &s.server, s.creds.as_ref(), &s.account, 1100).await.unwrap().unwrap();
    assert_eq!((r.fetched, r.failed), (1, 0), "the healed calendar catches up");
}
