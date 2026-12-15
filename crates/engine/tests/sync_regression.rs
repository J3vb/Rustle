//! Regression tests for sync, run against the in-memory fake server.
//! Every bug found in sync should get a test here.

use std::sync::Arc;
use std::time::Duration;

use rustle_accounts::{MemorySecrets, OAuthClients, SecretKind, SecretStore, StoredCredentials, preset};
use rustle_domain::{Account, Flags, FolderRole, Provider};
use rustle_engine::fake::FakeBackend;
use rustle_engine::{Command, Engine, EngineConfig, Event, SyncOptions, sync_account};
use rustle_storage::Store;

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

// ---- Skipping folders where nothing changed ----

const MAIL_WITH_FILE: &[u8] = b"From: billing@example.com\r\nSubject: Invoice\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nSee attached\r\n--b\r\nContent-Type: application/pdf; name=\"inv.pdf\"\r\nContent-Disposition: attachment; filename=\"inv.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n--b--\r\n";

fn paperclips(s: &Setup) -> Vec<(String, bool)> {
    s.store.list_messages(s.inbox().id, 10, 0).unwrap().into_iter().map(|m| (m.subject, m.has_attachments)).collect()
}

/// Review finding: the message list did not show which mail has a file attached.
#[tokio::test]
async fn mail_with_a_file_gets_a_paperclip_from_its_headers_alone() {
    let s = setup();
    s.server.deliver("INBOX", "Plain", "a@example.com", 100);
    s.server.deliver_with_raw("INBOX", "Invoice", "billing@example.com", 200, MAIL_WITH_FILE.to_vec());
    s.sync().await;
    assert_eq!(paperclips(&s), [("Invoice".to_string(), true), ("Plain".to_string(), false)]);
    assert_eq!(s.server.raw_fetch_count(), 0, "no message was downloaded for it");
}

/// Mail stored by a version without paperclips gets its marks on the next sync:
/// one look at the headers per folder, and never again.
#[tokio::test]
async fn mail_stored_before_paperclips_existed_is_marked_once() {
    let s = setup();
    s.server.deliver("INBOX", "Plain", "a@example.com", 100);
    s.server.deliver_with_raw("INBOX", "Invoice", "billing@example.com", 200, MAIL_WITH_FILE.to_vec());
    // The store as the older version left it: the mail is there, without marks.
    let inbox = s.store.upsert_folder(s.account.id, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let old = |uid, subject: &str, date| rustle_domain::MessageHeaders {
        uid,
        subject: subject.into(),
        from: None,
        to: vec![],
        date,
        flags: Flags::default(),
        size: 1,
        message_id_header: None,
        has_attachments: false,
        references: Vec::new(),
    };
    s.store.upsert_messages(inbox, &[old(1, "Plain", 100), old(2, "Invoice", 200)]).unwrap();
    assert_eq!(paperclips(&s), [("Invoice".to_string(), false), ("Plain".to_string(), false)]);

    s.sync().await;
    assert_eq!(paperclips(&s), [("Invoice".to_string(), true), ("Plain".to_string(), false)]);
    assert_eq!(s.server.take_headers_fetched(), 2, "the two stored messages, once");

    // The marks are our own notes: the folder still counts as unchanged, and nothing is asked again.
    let again = s.sync().await;
    assert_eq!(again.unchanged_folders, 2);
    assert_eq!(s.server.take_headers_fetched(), 0);

    // New mail only costs its own headers.
    s.server.deliver("INBOX", "New", "a@example.com", 300);
    s.sync().await;
    assert_eq!(s.server.take_headers_fetched(), 1);
}

fn reply_raw(subject: &str, own: &str, answers: &str) -> Vec<u8> {
    let links = if answers.is_empty() { String::new() } else { format!("References: {answers}\r\n") };
    format!("From: a@example.com\r\nSubject: {subject}\r\nMessage-ID: {own}\r\n{links}\r\nHello\r\n").into_bytes()
}

/// (subject, conversation number) of the Inbox mail, oldest first.
fn conversations(s: &Setup) -> Vec<(String, i64)> {
    let mut all = s.store.list_messages(s.inbox().id, 50, 0).unwrap();
    all.sort_by_key(|m| m.uid);
    all.into_iter().map(|m| (m.subject, m.thread)).collect()
}

/// Review: no conversation view. Mail that answers each other gets the same
/// conversation number, from the headers the sync reads anyway.
#[tokio::test]
async fn replies_end_up_in_the_conversation_of_the_mail_they_answer() {
    let s = setup();
    s.server.deliver_with_raw("INBOX", "Offerte", "a@example.com", 100, reply_raw("Offerte", "<a@x>", ""));
    s.server.deliver("INBOX", "Other", "b@example.com", 150);
    s.server.deliver_with_raw("INBOX", "Re: Offerte", "a@example.com", 200, reply_raw("Re: Offerte", "<b@x>", "<a@x>"));
    s.sync().await;
    let c = conversations(&s);
    assert_eq!(c[0].1, c[2].1, "{c:?}");
    assert_ne!(c[1].1, c[0].1);

    // A later answer joins on the next sync.
    s.server.deliver_with_raw(
        "INBOX",
        "RE: Offerte",
        "a@example.com",
        300,
        reply_raw("RE: Offerte", "<c@x>", "<a@x> <b@x>"),
    );
    s.sync().await;
    let c = conversations(&s);
    assert_eq!(c[3].1, c[0].1);
}

/// Mail stored by a version without conversations is linked on the next sync, with
/// the same single look at the headers that adds the paperclip marks.
#[tokio::test]
async fn mail_stored_before_conversations_existed_is_linked_once() {
    let s = setup();
    s.server.deliver_with_raw("INBOX", "Plan", "a@example.com", 100, reply_raw("Plan", "<a@x>", ""));
    s.server.deliver_with_raw("INBOX", "Re: Plan", "a@example.com", 200, reply_raw("Re: Plan", "<b@x>", "<a@x>"));
    // The store as the older version left it: the mail is there, nothing known about replies.
    let inbox = s.store.upsert_folder(s.account.id, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let old = |uid, subject: &str, date| rustle_domain::MessageHeaders {
        uid,
        subject: subject.into(),
        from: None,
        to: vec![],
        date,
        flags: Flags::default(),
        size: 1,
        message_id_header: None,
        has_attachments: false,
        references: Vec::new(),
    };
    s.store.upsert_messages(inbox, &[old(1, "Plan", 100), old(2, "Re: Plan", 200)]).unwrap();
    let before = conversations(&s);
    assert_ne!(before[0].1, before[1].1);

    s.sync().await;
    let after = conversations(&s);
    assert_eq!(after[0].1, after[1].1);
    assert_eq!(s.server.take_headers_fetched(), 2, "the two stored messages, once, for paperclips and links together");

    let again = s.sync().await;
    assert_eq!(again.unchanged_folders, 2, "linking is no change on the server");
    assert_eq!(s.server.take_headers_fetched(), 0);
    assert_eq!(conversations(&s), after);
}

/// Review finding: every sync asked the server for all UIDs and all flags of
/// every folder, also when nothing had changed.
#[tokio::test]
async fn a_folder_where_nothing_changed_is_not_read_again() {
    let s = setup();
    for i in 0..3 {
        s.server.deliver("INBOX", "Hello", "a@example.com", 100 + i);
    }
    let first = s.sync().await;
    assert_eq!((first.folders, first.unchanged_folders, first.new_messages), (2, 0, 3));
    s.server.take_sync_work();

    let second = s.sync().await;
    assert_eq!((second.folders, second.unchanged_folders), (2, 2));
    assert_eq!(s.server.take_sync_work(), (0, 0, 0), "no UID list, no flags, no searches");

    // New mail in one folder: only that folder is read.
    s.server.deliver("INBOX", "New", "a@example.com", 500);
    let third = s.sync().await;
    assert_eq!((third.unchanged_folders, third.new_messages), (1, 1));
    assert_eq!(s.server.take_sync_work(), (1, 1, 0));
    assert_eq!(s.store.count_messages(s.inbox().id).unwrap(), 4);

    // Mail deleted on the server is noticed too.
    let gone = s.server.uids("INBOX")[0];
    s.server.expunge("INBOX", gone);
    assert_eq!(s.sync().await.removed_messages, 1);
}

#[tokio::test]
async fn a_flag_changed_on_another_device_is_still_picked_up() {
    let s = setup();
    let uid = s.server.deliver("INBOX", "Hello", "a@example.com", 100);
    s.sync().await;
    s.sync().await;
    s.server.set_flags("INBOX", uid, Flags { seen: true, ..Default::default() });
    let r = s.sync().await;
    assert_eq!((r.flag_changes, r.unchanged_folders), (1, 1), "INBOX is read again, Sent is skipped");
    assert_eq!(s.inbox().unread, 0);
}

/// Servers without CONDSTORE (Outlook) cannot say whether flags changed. The
/// sync then asks which mail is unread and which is flagged instead of
/// fetching the flags of every message.
#[tokio::test]
async fn without_modseq_read_and_flagged_follow_the_server_cheaply() {
    let s = setup();
    s.server.without_modseq(true);
    let a = s.server.deliver("INBOX", "A", "a@example.com", 100);
    let b = s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    s.server.take_sync_work();

    s.server.set_flags("INBOX", a, Flags { seen: true, ..Default::default() });
    s.server.set_flags("INBOX", b, Flags { flagged: true, ..Default::default() });
    let r = s.sync().await;
    assert_eq!((r.unchanged_folders, r.flag_changes), (2, 2));
    assert_eq!(s.server.take_sync_work(), (0, 1, 0), "one flags question for INBOX, nothing for the empty Sent");
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let flags = |subject: &str| msgs.iter().find(|m| m.subject == subject).unwrap().flags;
    assert!(flags("A").seen && !flags("A").flagged);
    assert!(!flags("B").seen && flags("B").flagged);

    // And back again.
    s.server.set_flags("INBOX", a, Flags::default());
    assert_eq!(s.sync().await.flag_changes, 1);
    assert_eq!(s.inbox().unread, 2);
    // Nothing changed: nothing is written.
    assert_eq!(s.sync().await.flag_changes, 0);
}

/// First real test: Gmail counts changes for the whole account, so one mail read in the
/// Inbox made the next sync read every folder in full (15 folders, about 8 seconds).
#[tokio::test]
async fn a_change_counter_for_the_whole_account_does_not_make_every_folder_be_read_in_full() {
    let s = setup();
    s.server.with_account_wide_modseq(true);
    let uid = s.server.deliver("INBOX", "Hello", "a@example.com", 100);
    s.server.deliver("Sent", "Sent one", "me@example.com", 50);
    s.sync().await;
    s.server.take_sync_work();
    assert_eq!(s.sync().await.unchanged_folders, 2);
    assert_eq!(s.server.take_changed_since_asks(), 0, "nothing moved: nothing is asked");

    s.server.set_flags("INBOX", uid, Flags { seen: true, ..Default::default() });
    let r = s.sync().await;
    assert_eq!((r.flag_changes, r.unchanged_folders), (1, 1), "the read mail is seen, Sent had nothing");
    assert_eq!(s.inbox().unread, 0);
    assert_eq!(s.server.take_sync_work(), (0, 0, 0), "no UID list, no fetch of all flags, no searches");
    assert_eq!(s.server.take_changed_since_asks(), 2, "one short question for each folder");
    assert_eq!(s.sync().await.unchanged_folders, 2, "and the next sync skips both again");

    // New mail is still a full look at that folder, and only a short question for the other.
    s.server.deliver("INBOX", "New", "a@example.com", 500);
    let r = s.sync().await;
    assert_eq!((r.new_messages, r.unchanged_folders), (1, 1));
    assert_eq!(s.server.take_sync_work(), (1, 1, 0));
    assert_eq!(s.server.take_changed_since_asks(), 1);
}

#[tokio::test]
async fn a_server_that_cannot_say_what_changed_gets_the_full_look_as_before() {
    let s = setup();
    s.server.without_changed_since(true);
    let uid = s.server.deliver("INBOX", "Hello", "a@example.com", 100);
    s.sync().await;
    s.server.take_sync_work();
    s.server.set_flags("INBOX", uid, Flags { flagged: true, ..Default::default() });
    let r = s.sync().await;
    assert_eq!(r.flag_changes, 1);
    assert_eq!(s.server.take_sync_work(), (1, 1, 0), "UID list and flags of INBOX, as before");
    assert!(s.first_inbox_message().flags.flagged);
}

/// First real test: Outlook has no change counter. 25 folders took 5.5 seconds with nothing
/// changed: three questions a folder, also for the ten empty ones.
#[tokio::test]
async fn without_a_change_counter_a_big_folder_gets_two_searches_and_an_empty_one_nothing() {
    let s = setup();
    s.server.without_modseq(true);
    for i in 0..501 {
        s.server.deliver("INBOX", "Bulk", "a@example.com", 100 + i);
    }
    s.sync().await;
    s.server.take_sync_work();
    let first = s.server.uids("INBOX")[0];
    s.server.set_flags("INBOX", first, Flags { seen: true, ..Default::default() });
    let r = s.sync().await;
    assert_eq!((r.unchanged_folders, r.flag_changes), (2, 1));
    assert_eq!(s.server.take_sync_work(), (0, 0, 2), "above 500 mails: unread and flagged searches only");
}

/// The mark only holds while this computer's copy is untouched. A change made
/// here (for example a delete that the server then refused) must be checked
/// against the server on the next sync, even if the server itself did not change.
#[tokio::test]
async fn a_change_made_here_makes_the_next_sync_look_again() {
    let s = setup();
    let uid = s.server.deliver("INBOX", "Hello", "a@example.com", 100);
    s.sync().await;
    assert_eq!(s.sync().await.unchanged_folders, 2);

    s.store.delete_uids(s.inbox().id, &[uid]).unwrap();
    let r = s.sync().await;
    assert_eq!((r.unchanged_folders, r.new_messages), (1, 1), "the message comes back");

    let id = s.first_inbox_message().id;
    s.store.set_message_flags(id, Flags { seen: true, ..Default::default() }).unwrap();
    let r = s.sync().await;
    assert_eq!(r.flag_changes, 1, "the server still says unread");
    assert_eq!(s.inbox().unread, 1);
}

#[tokio::test]
async fn skipping_unchanged_folders_can_be_turned_off() {
    let s = setup();
    s.server.deliver("INBOX", "Hello", "a@example.com", 100);
    let opts = SyncOptions { skip_unchanged: false, ..Default::default() };
    s.sync_with(&opts).await;
    s.server.take_sync_work();
    let r = s.sync_with(&opts).await;
    assert_eq!(r.unchanged_folders, 0);
    assert_eq!(s.server.take_sync_work(), (2, 1, 0), "both folders listed, INBOX flags fetched");
    // Turning it on later starts with one full look, then skips.
    assert_eq!(s.sync().await.unchanged_folders, 0);
    assert_eq!(s.sync().await.unchanged_folders, 2);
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

/// First real test: 12 deletes made 12 extra logins, because the look at Trash after each
/// delete opened a connection of its own.
#[tokio::test]
async fn a_run_of_deletes_and_the_look_at_trash_after_each_use_one_connection() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    for (date, subject) in ["one", "two", "three"].into_iter().enumerate() {
        s.server.deliver("INBOX", subject, "x@y.be", date as i64 + 1);
    }
    s.sync().await;
    let pool = s.pool();
    let trash = folder_id(&s, "Trash");
    let before = s.server.connect_count();
    let opts = SyncOptions::default();
    for m in s.store.list_messages(s.inbox().id, 10, 0).unwrap() {
        pool.delete_messages(&[m.id]).await.unwrap();
        let report = pool.refresh_folders(s.account.id, &[trash], &opts).await.unwrap();
        assert_eq!(report.new_messages, 1, "the deleted mail shows up in Trash");
    }
    assert_eq!(s.server.connect_count(), before + 1, "one login for all of it");
    assert_eq!(s.store.list_messages(trash, 10, 0).unwrap().len(), 3);
}

/// Review of the fix above: quick deletes overlap. The look at Trash still had the
/// connection when the next delete came, and that delete logged in again. Now there are
/// two connections for an account at most, and who comes third waits.
#[tokio::test]
async fn deletes_that_overlap_wait_for_the_connection_and_do_not_log_in_again() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    for (date, subject) in ["one", "two", "three", "four"].into_iter().enumerate() {
        s.server.deliver("INBOX", subject, "x@y.be", date as i64 + 1);
    }
    s.sync().await;
    let pool = s.pool();
    let trash = folder_id(&s, "Trash");
    let opts = SyncOptions::default();
    s.server.slow_open(Some(Duration::from_millis(15)));
    let before = s.server.connect_count();
    let all = s.store.list_messages(s.inbox().id, 10, 0).unwrap().into_iter().map(|m| {
        let (pool, opts) = (&pool, &opts);
        let account = s.account.id;
        async move {
            let (ids, folders) = ([m.id], [trash]);
            let delete = pool.delete_messages(&ids);
            let look = pool.refresh_folders(account, &folders, opts);
            let (deleted, looked) = tokio::join!(delete, look);
            deleted.unwrap();
            looked.unwrap();
        }
    });
    futures::future::join_all(all).await;
    assert_eq!(s.server.connect_count(), before + 2, "two logins at most, however much overlaps");
    pool.refresh_folders(s.account.id, &[trash], &opts).await.unwrap();
    assert_eq!(s.store.list_messages(trash, 10, 0).unwrap().len(), 4);
}

/// Review: a change counter that went down (a mailbox that was restored) made "what
/// changed since" answer nothing, and wrong flags stayed for good.
#[tokio::test]
async fn a_change_counter_that_went_down_gets_a_full_look() {
    let s = setup();
    let uid = s.server.deliver("INBOX", "one", "x@y.be", 1);
    s.sync().await;
    for seen in [true, false, true] {
        s.server.set_flags("INBOX", uid, Flags { seen, ..Default::default() });
        s.sync().await;
    }
    s.server.reset_change_counter();
    s.server.set_flags("INBOX", uid, Flags { flagged: true, ..Default::default() });
    s.server.take_changed_since_asks();
    let report = s.sync().await;
    assert_eq!(s.server.take_changed_since_asks(), 0, "the old number means nothing now");
    assert_eq!(report.flag_changes, 1);
    let m = s.first_inbox_message();
    assert!(m.flags.flagged && !m.flags.seen);
}

/// Review: with two connections in the pool, both closed by the server after a quiet
/// spell, the second try took the other dead one and the action failed.
#[tokio::test]
async fn when_every_pooled_connection_is_dead_one_new_login_does_the_job() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.server.deliver("INBOX", "C", "a@example.com", 300);
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(15)));
    let (a, b) = tokio::join!(pool.fetch_body(msgs[0].id), pool.fetch_body(msgs[1].id));
    a.unwrap();
    b.unwrap();
    s.server.slow_open(None);
    let before = s.server.connect_count();
    s.server.drop_connections();
    pool.fetch_body(msgs[2].id).await.unwrap();
    assert!(s.store.get_body(msgs[2].id).unwrap().is_some());
    assert_eq!(s.server.connect_count(), before + 1);
}

/// Review: a line that broke without saying so (the error looks like a plain no). The
/// connection is asked whether it is still there, and a new one does the work.
#[tokio::test]
async fn a_connection_that_died_without_saying_so_is_found_out_and_replaced() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Archive", None);
    s.server.deliver("INBOX", "one", "x@y.be", 1);
    s.sync().await;
    let pool = s.pool();
    let (trash, archive) = (folder_id(&s, "Trash"), folder_id(&s, "Archive"));
    let opts = SyncOptions::default();
    pool.refresh_folders(s.account.id, &[trash], &opts).await.unwrap();
    let before = s.server.connect_count();
    s.server.drop_connections_quietly();
    let report = pool.refresh_folders(s.account.id, &[trash, archive], &opts).await.unwrap();
    assert_eq!((report.folders, report.folder_errors.len()), (2, 0));
    assert_eq!(s.server.connect_count(), before + 1);
}

/// Review: a server "no" on a pooled connection threw the good connection away and
/// logged in again, only to hear the same no.
#[tokio::test]
async fn a_no_from_the_server_keeps_the_connection_and_costs_no_login() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let pool = s.pool();
    pool.fetch_body(msgs[0].id).await.unwrap();
    let before = s.server.connect_count();
    s.server.fail_actions(true);
    assert!(pool.fetch_body(msgs[1].id).await.is_err());
    s.server.fail_actions(false);
    pool.fetch_body(msgs[1].id).await.unwrap();
    assert_eq!(s.server.connect_count(), before, "the same connection all along");
}

/// Review: a session can stay half alive on the server: it answers "are you there" but
/// does not understand any real command (BAD). After two of those in a row it is replaced.
#[tokio::test]
async fn a_connection_that_keeps_failing_is_replaced_after_two_in_a_row() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let pool = s.pool();
    pool.fetch_body(msgs[0].id).await.unwrap();
    let before = s.server.connect_count();
    s.server.fail_actions(true);
    s.server.fail_as_not_understood(true);
    assert!(pool.fetch_body(msgs[1].id).await.is_err());
    assert!(pool.fetch_body(msgs[1].id).await.is_err());
    assert_eq!(s.server.connect_count(), before, "no login while it fails");
    s.server.fail_actions(false);
    pool.fetch_body(msgs[1].id).await.unwrap();
    assert_eq!(s.server.connect_count(), before + 1, "the connection that failed twice was not kept");
}

/// Review: a plain "no" is about the request (a mail that is gone, a full mailbox), not
/// about the connection. However often the server says it, the connection is kept. And
/// one "not understood" costs no login either: it used to be taken for a lost connection.
#[tokio::test]
async fn a_no_said_many_times_and_one_not_understood_keep_the_connection() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let pool = s.pool();
    pool.fetch_body(msgs[0].id).await.unwrap();
    let before = s.server.connect_count();
    s.server.fail_actions(true);
    for _ in 0..4 {
        assert!(pool.fetch_body(msgs[1].id).await.is_err());
    }
    s.server.fail_as_not_understood(true);
    let error = pool.fetch_body(msgs[1].id).await.unwrap_err();
    assert!(matches!(error, rustle_engine::EngineError::NotUnderstood(_)), "{error:?}");
    s.server.fail_actions(false);
    pool.fetch_body(msgs[1].id).await.unwrap();
    assert_eq!(s.server.connect_count(), before, "the same connection all along");
}

/// Review: a look at a folder that the server answered with "not understood" gave the
/// connection a clean record again, so a half-alive one was never replaced.
#[tokio::test]
async fn a_folder_look_that_is_not_understood_counts_against_the_connection() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    let pool = s.pool();
    let trash = folder_id(&s, "Trash");
    pool.fetch_body(m.id).await.unwrap();
    let before = s.server.connect_count();
    s.server.fail_as_not_understood(true);
    s.server.fail_actions(true);
    s.server.fail_folder(Some("Trash"));
    assert!(pool.set_flags(m.id, rustle_engine::FlagChange { seen: Some(true), ..Default::default() }).await.is_err());
    assert!(pool.refresh_folders(s.account.id, &[trash], &SyncOptions::default()).await.is_err());
    assert_eq!(s.server.connect_count(), before, "no login while it fails");
    s.server.fail_actions(false);
    s.server.fail_folder(None);
    let report = pool.refresh_folders(s.account.id, &[trash], &SyncOptions::default()).await.unwrap();
    assert_eq!(report.folders, 1);
    assert_eq!(s.server.connect_count(), before + 1, "the connection that failed twice was not kept");
}

/// Review: over two connections "read" and then "unread" could reach the server the
/// other way round, and the mail ended up read.
#[tokio::test]
async fn flag_changes_reach_the_server_in_the_order_they_were_asked_for() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let m = msgs.iter().find(|m| m.subject == "A").unwrap();
    let pool = s.pool();
    // Two connections in the pool.
    s.server.slow_open(Some(Duration::from_millis(15)));
    let (a, b) = tokio::join!(pool.fetch_body(msgs[0].id), pool.fetch_body(msgs[1].id));
    a.unwrap();
    b.unwrap();
    // "Read" is slow on its connection, "unread" right after it would be fast on the other.
    s.server.slow_open(Some(Duration::from_millis(40)));
    let read = pool.set_flags(m.id, rustle_engine::FlagChange { seen: Some(true), ..Default::default() });
    let unread = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        s.server.slow_open(None);
        pool.set_flags(m.id, rustle_engine::FlagChange { seen: Some(false), ..Default::default() }).await
    };
    let (read, unread) = tokio::join!(read, unread);
    read.unwrap();
    unread.unwrap();
    let uid = s.store.message_location(m.id).unwrap().uid;
    assert!(!s.server.flags("INBOX", uid).unwrap().seen, "the last click was unread");
    assert!(!s.store.message_flags(m.id).unwrap().seen);
}

/// Review: "mark all read" over two folders gave its turn back between the folders, so
/// a later click on one of the mails went to the server first and was overruled.
#[tokio::test]
async fn a_click_after_a_bulk_flag_change_over_two_folders_has_the_last_word() {
    let s = setup();
    s.server.add_folder("Archive", None);
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("Archive", "X", "a@example.com", 200);
    s.sync().await;
    let a = s.first_inbox_message().id;
    let x = s.store.list_messages(folder_id(&s, "Archive"), 10, 0).unwrap()[0].id;
    let pool = s.pool();
    let read = rustle_engine::FlagChange { seen: Some(true), ..Default::default() };
    s.server.slow_open(Some(Duration::from_millis(20)));
    let ids = [a, x];
    let unread = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        pool.set_flags(x, rustle_engine::FlagChange { seen: Some(false), ..Default::default() }).await
    };
    let (bulk, unread) = tokio::join!(pool.set_flags_many(&ids, read), unread);
    assert_eq!(bulk.changed, 2);
    unread.unwrap();
    let uid = s.store.message_location(x).unwrap().uid;
    assert!(!s.server.flags("Archive", uid).unwrap().seen, "the last click was unread");
    assert!(!s.store.message_flags(x).unwrap().seen);
}

/// Review: read, then unread, and the server refuses both. The second one went back to
/// its own "before", which was the first one's change: the mail showed as read.
#[tokio::test]
async fn two_flag_changes_that_both_fail_leave_the_mail_as_the_server_has_it() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(20)));
    s.server.fail_actions(true);
    let read = pool.set_flags(m.id, rustle_engine::FlagChange { seen: Some(true), ..Default::default() });
    let unread = async {
        tokio::time::sleep(Duration::from_millis(5)).await;
        pool.set_flags(m.id, rustle_engine::FlagChange { seen: Some(false), ..Default::default() }).await
    };
    let (read, unread) = tokio::join!(read, unread);
    assert!(read.is_err() && unread.is_err());
    assert!(!s.store.message_flags(m.id).unwrap().seen, "unread, as on the server");
    assert_eq!(pool.flag_changes_on_their_way(m.id), 0);
}

/// Review: "two in a row" counted a "not understood" from long ago. A no that made sense
/// in between shows the connection is in step.
#[tokio::test]
async fn two_not_understood_with_a_plain_no_in_between_keep_the_connection() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let pool = s.pool();
    pool.fetch_body(msgs[0].id).await.unwrap();
    let before = s.server.connect_count();
    s.server.fail_actions(true);
    for not_understood in [true, false, true] {
        s.server.fail_as_not_understood(not_understood);
        assert!(pool.fetch_body(msgs[1].id).await.is_err());
    }
    s.server.fail_actions(false);
    pool.fetch_body(msgs[1].id).await.unwrap();
    assert_eq!(s.server.connect_count(), before, "the same connection all along");
}

/// Review: a folder delete whose first try never reached the server (dead connection)
/// took "the folder is not there" for its own work. It was renamed in another program.
#[tokio::test]
async fn a_folder_delete_that_was_never_sent_does_not_count_as_done() {
    let s = setup();
    s.server.add_folder("Old", None);
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let pool = s.pool();
    pool.fetch_body(s.first_inbox_message().id).await.unwrap();
    let old = folder_id(&s, "Old");
    s.server.remove_folder("Old");
    s.server.add_folder("Old2", None);
    s.server.drop_connections();
    assert!(pool.delete_folder(old).await.is_err());
    assert!(s.store.folder(old).is_ok(), "still here");
}

/// Review: a sync went on with a connection whose answer could not be read, because it
/// still said "yes, I am here". The rest of that answer may still be on the line.
#[tokio::test]
async fn a_sync_does_not_go_on_with_a_connection_that_is_out_of_step() {
    let s = setup();
    s.server.add_folder("Archive", None);
    s.server.add_folder("Work", None);
    s.server.deliver("Work", "W", "a@example.com", 100);
    s.sync().await;
    s.server.deliver("Work", "W2", "a@example.com", 200);
    let before = s.server.connect_count();
    s.server.half_read_answer_on("Archive");
    let report = s.sync().await;
    assert_eq!(report.folder_errors.len(), 1);
    assert_eq!(s.server.connect_count(), before + 2, "the sync's own login and one more for the rest");
    assert_eq!(s.store.count_messages(folder_id(&s, "Work")).unwrap(), 2, "the other folders were still read");
}

/// Review: two folders next to each other that each lose their connection (an answer
/// that cannot be read, every time) ended the sync, and the folders after them were
/// never read again.
#[tokio::test]
async fn two_folders_in_a_row_that_break_their_connection_do_not_stop_the_rest() {
    let s = setup();
    s.server.add_folder("Archive", None);
    s.server.add_folder("Brief", None);
    s.sync().await;
    s.server.deliver("INBOX", "New", "a@example.com", 100);
    s.server.lose_connection_on("Archive", 1);
    s.server.lose_connection_on("Brief", 1);
    let report = s.sync().await;
    assert_eq!(report.folder_errors.len(), 2);
    assert_eq!(s.store.count_messages(s.inbox().id).unwrap(), 1, "the inbox comes after them and was read");
}

/// And when a sync does give up (new connections keep getting lost), the folders it did
/// not get to are in the report.
#[tokio::test]
async fn folders_a_sync_did_not_get_to_are_in_its_report() {
    let s = setup();
    for path in ["A", "B", "C", "D"] {
        s.server.add_folder(path, None);
    }
    s.sync().await;
    for path in ["A", "B", "C", "D"] {
        s.server.lose_connection_on(path, 1);
    }
    let before = s.server.connect_count();
    let report = s.sync().await;
    assert_eq!(s.server.connect_count(), before + 4, "its own login and three more, then it stops");
    let not_read: Vec<_> = report.folder_errors.iter().filter(|(_, e)| e.starts_with("not read")).collect();
    assert_eq!(report.folder_errors.len() - not_read.len(), 4);
    assert!(not_read.iter().any(|(path, _)| path == "INBOX"), "{not_read:?}");
}

/// Review: the short "which flags changed" sync wrote its mark although a change was made
/// here while the server was asked. The next sync then took the folder for checked.
#[tokio::test]
async fn a_change_made_here_during_the_short_flags_question_keeps_the_folder_unchecked() {
    let s = setup();
    let uid = s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    assert!(s.store.sync_mark(s.inbox().id).unwrap().is_some());
    let b = s.store.list_messages(s.inbox().id, 10, 0).unwrap().into_iter().find(|m| m.subject == "B").unwrap();
    s.server.set_flags("INBOX", uid, Flags { seen: true, ..Default::default() });
    s.server.slow_changed_since(Some(Duration::from_millis(40)));
    let change_here = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        s.store.set_message_flags(b.id, Flags { flagged: true, ..Default::default() }).unwrap();
    };
    let (report, ()) = tokio::join!(s.sync(), change_here);
    assert_eq!(s.server.take_changed_since_asks(), 1, "the short question was the one asked");
    assert_eq!(report.flag_changes, 1);
    assert_eq!(s.store.sync_mark(s.inbox().id).unwrap(), None, "the next sync looks at the folder again");
}

/// Review: a session that went stale on the server while it sat in the pool (it answers
/// "are you there", and BAD to the rest) made the first two clicks fail.
#[tokio::test(start_paused = true)]
async fn a_session_gone_stale_while_it_waited_is_replaced_at_the_first_click() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let pool = s.pool();
    pool.fetch_body(msgs[0].id).await.unwrap();
    let before = s.server.connect_count();
    tokio::time::advance(Duration::from_secs(120)).await;
    s.server.sessions_go_stale();
    pool.fetch_body(msgs[1].id).await.unwrap();
    assert_eq!(s.server.connect_count(), before + 1, "one new login did the work");
}

/// Review: a sync logged in again after the last folder lost its connection, for nothing.
#[tokio::test]
async fn the_last_folder_losing_its_connection_costs_no_new_login() {
    let s = setup();
    s.server.add_folder("Zed", None);
    s.sync().await;
    s.server.lose_connection_on("Zed", 1);
    let before = s.server.connect_count();
    let report = s.sync().await;
    assert_eq!(report.folder_errors.len(), 1);
    assert_eq!(s.server.connect_count(), before + 1, "only the sync's own login");
}

/// Review: a rename whose first try never reached the server (dead connection) took a
/// folder with the new name, made elsewhere, for its own work.
#[tokio::test]
async fn a_rename_that_was_never_sent_does_not_count_as_done() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let pool = s.pool();
    pool.fetch_body(s.first_inbox_message().id).await.unwrap();
    let work = folder_id(&s, "Work");
    // Another program removed Work and made Projects; this one has not seen that yet.
    s.server.remove_folder("Work");
    s.server.add_folder("Projects", None);
    s.server.drop_connections();
    assert!(pool.rename_folder(work, "Projects").await.is_err());
    assert_eq!(s.store.folder(work).unwrap().path, "Work", "nothing renamed here");
}

/// Review: a change for many mails counted the mails it had nothing to do for (already
/// read) as "on their way" until the whole change was done.
#[tokio::test]
async fn a_bulk_flag_change_does_not_hold_on_to_mail_it_skips() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let ids: Vec<_> = s.store.list_messages(s.inbox().id, 10, 0).unwrap().iter().map(|m| m.id).collect();
    let pool = s.pool();
    let read = rustle_engine::FlagChange { seen: Some(true), ..Default::default() };
    pool.set_flags(ids[0], read).await.unwrap();
    s.server.slow_open(Some(Duration::from_millis(30)));
    let meanwhile = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        (pool.flag_changes_on_their_way(ids[0]), pool.flag_changes_on_their_way(ids[1]))
    };
    let (report, on_their_way) = tokio::join!(pool.set_flags_many(&ids, read), meanwhile);
    assert_eq!(report.changed, 1);
    assert_eq!(on_their_way, (0, 1), "only the mail that changes is on its way");
    assert_eq!(pool.flag_changes_on_their_way(ids[1]), 0, "and none when it is done");
}

/// Review: without a Trash folder the mail of a deleted folder is removed for good. When
/// the answer to the folder delete got lost, the second try said "0 messages".
#[tokio::test]
async fn a_folder_delete_without_trash_counts_its_mail_on_the_second_try_too() {
    let s = setup();
    s.server.add_folder("Old", None);
    for date in 1..=3 {
        s.server.deliver("Old", &format!("mail {date}"), "a@example.com", date);
    }
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let pool = s.pool();
    pool.fetch_body(s.first_inbox_message().id).await.unwrap();
    s.server.lose_answer_of_next_folder_delete();
    let (_, edit, _) = pool.delete_folder(folder_id(&s, "Old")).await.unwrap();
    assert!(matches!(edit, rustle_engine::FolderEdit::Deleted { messages: 3, .. }), "{edit:?}");
}

/// Review: a mail marked read flipped back to unread when a sync wrote the server's old
/// flags while the change still waited for a connection.
#[tokio::test]
async fn a_flag_change_that_had_to_wait_is_written_again_when_the_server_has_it() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(30)));
    let change = rustle_engine::FlagChange { seen: Some(true), ..Default::default() };
    let old_flags_arrive = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        s.store.set_message_flags(m.id, Flags::default()).unwrap();
    };
    let (after, ()) = tokio::join!(pool.set_flags(m.id, change), old_flags_arrive);
    assert!(after.unwrap().seen);
    assert!(s.store.message_flags(m.id).unwrap().seen, "read here too, not only on the server");
}

/// Review: read, then at once unread again. When the first change came back it wrote
/// "read" over the newer "unread", and the mail flipped for a moment.
#[tokio::test]
async fn an_older_flag_change_does_not_write_over_a_newer_one_that_is_on_its_way() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(20)));
    let read = rustle_engine::FlagChange { seen: Some(true), ..Default::default() };
    let unread = rustle_engine::FlagChange { seen: Some(false), ..Default::default() };
    let first = pool.set_flags(m.id, read);
    let second = async {
        tokio::time::sleep(Duration::from_millis(5)).await;
        // The second change is slower: it is still on its way when the first comes back.
        s.server.slow_open(Some(Duration::from_millis(60)));
        pool.set_flags(m.id, unread).await
    };
    let looks = async {
        tokio::time::sleep(Duration::from_millis(45)).await;
        s.store.message_flags(m.id).unwrap().seen
    };
    let (a, b, seen_in_between) = tokio::join!(first, second, looks);
    a.unwrap();
    b.unwrap();
    assert!(!seen_in_between, "no flip back to read while the newer change is on its way");
    assert!(!s.store.message_flags(m.id).unwrap().seen);
}

/// Review: a look at two folders where one loses its connection was "fine", so that one
/// was not tried again.
#[tokio::test]
async fn a_look_at_some_folders_says_which_ones_lost_their_connection() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Archive", None);
    s.sync().await;
    let pool = s.pool();
    let (trash, archive) = (folder_id(&s, "Trash"), folder_id(&s, "Archive"));
    s.server.lose_connection_on("Trash", 1);
    let report = pool.refresh_folders(s.account.id, &[trash, archive], &SyncOptions::default()).await.unwrap();
    assert_eq!(report.folders, 1, "Archive was read");
    assert_eq!(report.lost_folders, vec![trash], "Trash is worth another try");
}

/// Review: two changes on their way and a sync that wrote the server's old flags over
/// both: each change puts its own flag back when the server has it.
#[tokio::test]
async fn two_flag_changes_on_their_way_each_put_their_own_flag_back() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(30)));
    let read = rustle_engine::FlagChange { seen: Some(true), ..Default::default() };
    let star = rustle_engine::FlagChange { flagged: Some(true), ..Default::default() };
    let old_flags_arrive = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        s.store.set_message_flags(m.id, Flags::default()).unwrap();
    };
    let (a, b, ()) = tokio::join!(pool.set_flags(m.id, read), pool.set_flags(m.id, star), old_flags_arrive);
    a.unwrap();
    b.unwrap();
    let flags = s.store.message_flags(m.id).unwrap();
    assert!(flags.seen && flags.flagged, "{flags:?}");
}

/// Review: renaming a folder that is gone on the server onto a name that exists there
/// said "renamed" without asking the server.
#[tokio::test]
async fn a_rename_asks_the_server_on_the_first_try() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.sync().await;
    let work = folder_id(&s, "Work");
    s.server.remove_folder("Work");
    s.server.add_folder("Projects", None);
    assert!(s.pool().rename_folder(work, "Projects").await.is_err());
}

/// Review: a folder was removed on the server but the answer got lost. The second try
/// said "no such folder" although the work was done.
#[tokio::test]
async fn a_folder_delete_whose_answer_got_lost_still_counts_as_done() {
    let s = setup();
    s.server.add_folder("Old", None);
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let pool = s.pool();
    pool.fetch_body(s.first_inbox_message().id).await.unwrap();
    s.server.lose_answer_of_next_folder_delete();
    let old = folder_id(&s, "Old");
    pool.delete_folder(old).await.unwrap();
    assert!(s.store.folder(old).is_err(), "gone here too");
}

/// Review: a flag change that failed put back its whole old picture of the flags and so
/// took away a star that was set in the meantime.
#[tokio::test]
async fn a_failed_flag_change_takes_back_only_its_own_flag() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(30)));
    s.server.fail_actions(true);
    let read = rustle_engine::FlagChange { seen: Some(true), ..Default::default() };
    let star_arrives = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        let now = s.store.message_flags(m.id).unwrap();
        s.store.set_message_flags(m.id, Flags { flagged: true, ..now }).unwrap();
    };
    let (failed, ()) = tokio::join!(pool.set_flags(m.id, read), star_arrives);
    assert!(failed.is_err());
    let flags = s.store.message_flags(m.id).unwrap();
    assert!(!flags.seen && flags.flagged, "unread again, the star stays: {flags:?}");
}

/// Review: a connection lost halfway through a sync threw away the whole round, and new
/// mail that was already stored was never announced. One folder whose answer cannot be
/// read must not stop the others either.
#[tokio::test]
async fn a_sync_that_loses_its_connection_keeps_what_it_read_and_goes_on() {
    let s = setup();
    s.server.add_folder("Archive", None);
    s.server.add_folder("Zebra", None);
    s.sync().await;
    s.server.deliver("INBOX", "new", "a@example.com", 100);
    s.server.deliver("Zebra", "also new", "a@example.com", 200);

    // Once: the other folders are read over a new connection.
    let before = s.server.connect_count();
    s.server.lose_connection_on("Archive", 1);
    let report = s.sync().await;
    assert_eq!((report.new_messages, report.folder_errors.len()), (2, 1));
    assert_eq!(s.server.connect_count(), before + 2, "the sync's own login and one more");

    // Again and again: the round ends, with the new mail it had read.
    s.server.deliver("INBOX", "newer", "a@example.com", 300);
    s.server.lose_connection_on("Archive", 5);
    s.server.lose_connection_on("Zebra", 5);
    let report = s.sync().await;
    assert_eq!(report.new_messages, 1, "the inbox mail is in the report");
    assert_eq!(report.new_mail.len(), 1, "and is announced");
}

/// Review: read and star, one right after the other. The first change to finish last
/// wrote its own picture of the flags and the star was gone on screen.
#[tokio::test]
async fn two_quick_flag_changes_on_one_mail_both_stay() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(20)));
    let read = rustle_engine::FlagChange { seen: Some(true), ..Default::default() };
    let star = rustle_engine::FlagChange { flagged: Some(true), ..Default::default() };
    let (a, b) = tokio::join!(pool.set_flags(m.id, read), pool.set_flags(m.id, star));
    a.unwrap();
    b.unwrap();
    let flags = s.store.message_flags(m.id).unwrap();
    assert!(flags.seen && flags.flagged, "{flags:?}");
}

/// Review: a folder delete that lost its connection halfway and was done again on a new
/// one said "0 messages", because the mail had been moved on the first try.
#[tokio::test]
async fn a_folder_delete_that_needs_a_second_connection_still_counts_its_mail() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Old", None);
    for date in 1..=3 {
        s.server.deliver("Old", &format!("mail {date}"), "a@example.com", date);
    }
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let pool = s.pool();
    pool.fetch_body(s.first_inbox_message().id).await.unwrap();
    s.server.lose_connection_on("INBOX", 1);
    let (_, edit, trash) = pool.delete_folder(folder_id(&s, "Old")).await.unwrap();
    assert!(matches!(edit, rustle_engine::FolderEdit::Deleted { messages: 3, .. }), "{edit:?}");
    assert_eq!(trash, Some(folder_id(&s, "Trash")), "Trash is looked at afterwards");
}

/// Review: after the computer slept, a dead pooled connection held up a click until it
/// timed out. One that sat unused for a while is asked "are you there" first.
#[tokio::test(start_paused = true)]
async fn a_connection_that_sat_unused_is_asked_whether_it_is_still_there() {
    let s = setup();
    for (date, subject) in ["A", "B", "C", "D"].into_iter().enumerate() {
        s.server.deliver("INBOX", subject, "a@example.com", date as i64);
    }
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let pool = s.pool();
    pool.fetch_body(msgs[0].id).await.unwrap();
    pool.fetch_body(msgs[1].id).await.unwrap();
    assert_eq!(s.server.take_alive_asks(), 0, "used a moment ago: not asked");

    tokio::time::advance(Duration::from_secs(120)).await;
    let before = s.server.connect_count();
    pool.fetch_body(msgs[2].id).await.unwrap();
    assert_eq!((s.server.take_alive_asks(), s.server.connect_count()), (1, before), "asked, and still there");

    tokio::time::advance(Duration::from_secs(120)).await;
    s.server.drop_connections();
    pool.fetch_body(msgs[3].id).await.unwrap();
    assert_eq!((s.server.take_alive_asks(), s.server.connect_count()), (1, before + 1), "gone: one new login");
}

/// Review: the connection that renames a folder could itself still have it open (a mail
/// in it was read a moment ago). It opens the inbox first.
#[tokio::test]
async fn a_folder_that_was_just_read_can_be_renamed() {
    let s = setup();
    s.server.add_folder("Projects", None);
    s.server.deliver("Projects", "A", "a@example.com", 100);
    s.sync().await;
    let projects = folder_id(&s, "Projects");
    let mail = s.store.list_messages(projects, 10, 0).unwrap().remove(0);
    let pool = s.pool();
    pool.fetch_body(mail.id).await.unwrap();
    pool.rename_folder(projects, "Work").await.unwrap();
    assert!(s.store.list_folders(s.account.id).unwrap().iter().any(|f| f.path == "Work"));
}

/// Review: with two connections, the other one could still have a folder open while
/// it was removed. Removing or renaming a folder closes the other connection first.
#[tokio::test]
async fn a_folder_is_removed_with_no_other_connection_open() {
    let s = setup();
    s.server.add_folder("Old", None);
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(15)));
    let (a, b) = tokio::join!(pool.fetch_body(msgs[0].id), pool.fetch_body(msgs[1].id));
    a.unwrap();
    b.unwrap();
    s.server.slow_open(None);
    assert_eq!(s.server.open_connections(), 2);
    pool.delete_folder(folder_id(&s, "Old")).await.unwrap();
    assert_eq!(s.server.open_connections(), 1);
}

/// Review: a connection that was in use while the account signed in again went back
/// into the pool with its old sign-in.
#[tokio::test]
async fn a_connection_in_use_during_a_new_sign_in_is_not_kept() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(30)));
    let forget = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        pool.forget(s.account.id).await;
    };
    let (fetched, ()) = tokio::join!(pool.fetch_body(msgs[0].id), forget);
    fetched.unwrap();
    s.server.slow_open(None);
    let before = s.server.connect_count();
    pool.fetch_body(msgs[1].id).await.unwrap();
    assert_eq!(s.server.connect_count(), before + 1, "the old connection was not used again");
}

/// Review: an empty folder was asked "which flags changed" too. Some servers say no to
/// that, and there is nothing to ask.
#[tokio::test]
async fn an_empty_folder_is_not_asked_which_flags_changed() {
    let s = setup();
    s.server.with_account_wide_modseq(true);
    s.server.add_folder("Empty", None);
    let uid = s.server.deliver("INBOX", "one", "x@y.be", 1);
    s.sync().await;
    s.server.set_flags("INBOX", uid, Flags { seen: true, ..Default::default() });
    s.server.take_changed_since_asks();
    let report = s.sync().await;
    assert_eq!(report.flag_changes, 1);
    assert_eq!(s.server.take_changed_since_asks(), 1, "only the folder that holds mail is asked");
}

/// Review of the fix above: a Trash folder that is gone on the server made every delete
/// log in once more, and two folders on a dead connection were not tried again.
#[tokio::test]
async fn a_folder_the_server_refuses_costs_no_login_and_a_dead_connection_gets_a_new_one() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Archive", None);
    s.server.deliver("INBOX", "one", "x@y.be", 1);
    s.sync().await;
    let pool = s.pool();
    let (trash, archive) = (folder_id(&s, "Trash"), folder_id(&s, "Archive"));
    let opts = SyncOptions::default();
    pool.refresh_folders(s.account.id, &[trash], &opts).await.unwrap();
    let before = s.server.connect_count();

    // The server says no to Trash: that is in the report, on the same connection.
    s.server.fail_folder(Some("Trash"));
    let report = pool.refresh_folders(s.account.id, &[trash], &opts).await.unwrap();
    assert_eq!(report.folder_errors.len(), 1);
    assert_eq!(report.folder_errors[0].0, "Trash");
    let report = pool.refresh_folders(s.account.id, &[trash, archive], &opts).await.unwrap();
    assert_eq!((report.folders, report.folder_errors.len()), (1, 1), "the other folder is still read");
    // A folder that was removed here in the meantime is skipped, the rest is read.
    let gone = rustle_domain::FolderId(9_999);
    let report = pool.refresh_folders(s.account.id, &[gone, archive], &opts).await.unwrap();
    assert_eq!((report.folders, report.folder_errors.len()), (1, 1));
    assert_eq!(s.server.connect_count(), before, "no new login for a folder that fails");

    // The server closed the connection: both folders are read over a new one.
    s.server.fail_folder(None);
    s.server.drop_connections();
    s.server.take_examined();
    let report = pool.refresh_folders(s.account.id, &[trash, archive], &opts).await.unwrap();
    assert_eq!((report.folders, report.folder_errors.len()), (2, 0));
    assert_eq!(s.server.connect_count(), before + 1, "one new login");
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
        .set_flags(m.id, rustle_engine::FlagChange { seen: Some(true), flagged: Some(true), answered: None })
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
async fn emptying_trash_deletes_everything_also_mail_never_downloaded() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    for i in 0..6 {
        s.server.deliver("Trash", &format!("t{i}"), "a@example.com", i);
    }
    s.server.deliver("INBOX", "keep", "a@example.com", 1);
    s.sync_with(&SyncOptions { initial_window: 2, ..Default::default() }).await;
    let trash = s.store.list_folders(s.account.id).unwrap().into_iter().find(|f| f.path == "Trash").unwrap();
    assert_eq!((trash.total, s.store.older_on_server(trash.id).unwrap()), (2, 4));

    let (account, count) = s.pool().empty_folder(trash.id).await.unwrap();
    assert_eq!((account, count), (s.account.id, 6));
    assert_eq!(s.store.count_messages(trash.id).unwrap(), 0);
    assert_eq!(s.store.older_on_server(trash.id).unwrap(), 0);
    assert!(s.server.flags("Trash", 1).is_none() && s.server.flags("Trash", 6).is_none());
    assert!(s.server.flags("INBOX", 1).is_some(), "other folders are left alone");
    s.sync().await;
    assert_eq!(s.store.count_messages(trash.id).unwrap(), 0);
}

fn folder_paths(s: &Setup) -> Vec<String> {
    let mut paths: Vec<String> = s.store.list_folders(s.account.id).unwrap().into_iter().map(|f| f.path).collect();
    paths.sort();
    paths
}

fn folder_id(s: &Setup, path: &str) -> rustle_domain::FolderId {
    s.store.list_folders(s.account.id).unwrap().into_iter().find(|f| f.path == path).unwrap().id
}

/// Review finding: folders could not be made, renamed or deleted from Rustle.
#[tokio::test]
async fn a_new_folder_is_made_on_the_server_at_the_top_or_inside_another() {
    use rustle_engine::FolderEdit;
    let s = setup();
    s.sync().await;
    let pool = s.pool();

    let made = pool.create_folder(s.account.id, None, "  Invoices ").await.unwrap();
    let FolderEdit::Created { folder: invoices, name } = made else { panic!("{made:?}") };
    assert_eq!(name, "Invoices", "spaces around the name are dropped");
    assert!(s.server.has_folder("Invoices"));
    assert_eq!(folder_paths(&s), ["INBOX", "Invoices", "Sent"], "shown at once, before any sync");

    // Inside another folder, with letters IMAP has to pack.
    pool.create_folder(s.account.id, Some(invoices), "Privé & werk").await.unwrap();
    assert!(s.server.has_folder("Invoices/Priv&AOk- &- werk"));
    let inside = s.store.folder(folder_id(&s, "Invoices/Priv&AOk- &- werk")).unwrap();
    assert_eq!((inside.display_name().as_str(), inside.depth()), ("Privé & werk", 1));

    // A sync afterwards agrees with what was stored.
    s.sync().await;
    assert_eq!(folder_paths(&s), ["INBOX", "Invoices", "Invoices/Priv&AOk- &- werk", "Sent"]);
    assert_eq!(folder_id(&s, "Invoices"), invoices, "still the same folder");
}

#[tokio::test]
async fn folder_names_that_cannot_work_are_refused_before_the_server_is_asked() {
    let s = setup();
    s.sync().await;
    let pool = s.pool();
    let connects = s.server.connect_count();
    for (name, why) in [
        ("", "Type a name"),
        ("   ", "Type a name"),
        ("a/b", "cannot contain \"/\""),
        ("50%", "cannot contain % or *"),
        ("Sent", "already a folder"),
        ("inbox", "already a folder"),
    ] {
        let error = pool.create_folder(s.account.id, None, name).await.unwrap_err().to_string();
        assert!(error.contains(why), "{name:?} gave: {error}");
    }
    let long = "x".repeat(81);
    assert!(pool.create_folder(s.account.id, None, &long).await.unwrap_err().to_string().contains("too long"));
    assert_eq!(s.server.connect_count(), connects, "the server was never asked");
    assert_eq!(folder_paths(&s), ["INBOX", "Sent"]);

    // The server saying no changes nothing here either.
    s.server.fail_actions(true);
    assert!(pool.create_folder(s.account.id, None, "Work").await.is_err());
    assert_eq!(folder_paths(&s), ["INBOX", "Sent"]);
}

/// Some servers keep all folders inside the Inbox; a new "top" folder has to go there too.
#[tokio::test]
async fn on_a_server_with_everything_inside_the_inbox_new_folders_go_there() {
    let s = setup();
    s.server.remove_folder("Sent");
    s.server.add_folder("INBOX/Sent", Some(FolderRole::Sent));
    s.sync().await;
    s.pool().create_folder(s.account.id, None, "Work").await.unwrap();
    assert!(s.server.has_folder("INBOX/Work"));
    assert_eq!(folder_paths(&s), ["INBOX", "INBOX/Sent", "INBOX/Work"]);
}

#[tokio::test]
async fn renaming_a_folder_keeps_its_mail_and_moves_its_subfolders_along() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.server.add_folder("Work/2026", None);
    s.server.add_folder("Workshop", None);
    s.server.deliver("Work", "Plan", "a@example.com", 100);
    s.server.deliver("Work/2026", "Budget", "a@example.com", 200);
    s.sync().await;
    let (work, sub) = (folder_id(&s, "Work"), folder_id(&s, "Work/2026"));
    let plan = s.store.list_messages(work, 10, 0).unwrap().remove(0);
    s.store.save_body(plan.id, b"downloaded").unwrap();
    s.server.take_headers_fetched();

    let (account, edit) = s.pool().rename_folder(work, "Clients").await.unwrap();
    assert_eq!(account, s.account.id);
    assert_eq!(edit, rustle_engine::FolderEdit::Renamed { folder: work, name: "Clients".into() });
    assert!(s.server.has_folder("Clients") && s.server.has_folder("Clients/2026") && !s.server.has_folder("Work"));
    assert_eq!(folder_paths(&s), ["Clients", "Clients/2026", "INBOX", "Sent", "Workshop"], "Workshop only looks alike");
    assert_eq!((folder_id(&s, "Clients"), folder_id(&s, "Clients/2026")), (work, sub), "the same folders, renamed");

    // Nothing is downloaded again: the mail and its text are still here.
    s.sync().await;
    assert_eq!(s.server.take_headers_fetched(), 0);
    assert_eq!(s.store.list_messages(work, 10, 0).unwrap()[0].id, plan.id);
    assert!(s.store.get_body(plan.id).unwrap().is_some());
    assert_eq!(s.store.count_messages(sub).unwrap(), 1);

    // A subfolder keeps its place when renamed.
    s.pool().rename_folder(sub, "Last year").await.unwrap();
    assert!(s.server.has_folder("Clients/Last year"));
    // The same name again is fine and asks nothing.
    s.pool().rename_folder(sub, "Last year").await.unwrap();
}

#[tokio::test]
async fn folders_of_the_mail_account_and_taken_names_cannot_be_renamed_to() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.server.add_folder("Home", None);
    s.sync().await;
    let pool = s.pool();
    let inbox = pool.rename_folder(s.inbox().id, "Mail").await.unwrap_err().to_string();
    assert!(inbox.contains("cannot be renamed"), "{inbox}");
    let taken = pool.rename_folder(folder_id(&s, "Work"), "Home").await.unwrap_err().to_string();
    assert!(taken.contains("already a folder"), "{taken}");
    assert!(pool.rename_folder(folder_id(&s, "Work"), " ").await.is_err());
    assert_eq!(folder_paths(&s), ["Home", "INBOX", "Sent", "Work"]);
    assert!(s.server.has_folder("Work") && s.server.has_folder("INBOX"));
}

#[tokio::test]
async fn deleting_a_folder_puts_its_mail_in_trash_first() {
    use rustle_engine::FolderEdit;
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Old", None);
    for i in 0..5 {
        s.server.deliver("Old", &format!("o{i}"), "a@example.com", i);
    }
    // Only the newest two are stored here; the folder on the server holds five.
    s.sync_with(&SyncOptions { initial_window: 2, ..Default::default() }).await;
    let (old, trash) = (folder_id(&s, "Old"), folder_id(&s, "Trash"));

    let (account, edit, landed) = s.pool().delete_folder(old).await.unwrap();
    assert_eq!(account, s.account.id);
    assert_eq!(edit, FolderEdit::Deleted { name: "Old".into(), messages: 5, to_trash: true });
    assert_eq!(landed, Some(trash), "Trash needs a look");
    assert!(!s.server.has_folder("Old"));
    assert_eq!(s.server.uids("Trash").len(), 5, "all of it, also mail never downloaded");
    assert_eq!(folder_paths(&s), ["INBOX", "Sent", "Trash"]);
    s.sync().await;
    assert_eq!(s.store.count_messages(trash).unwrap(), 5);
}

#[tokio::test]
async fn deleting_a_folder_without_a_trash_deletes_its_mail_for_good() {
    use rustle_engine::FolderEdit;
    let s = setup();
    s.server.add_folder("Old", None);
    s.server.add_folder("Empty", None);
    s.server.deliver("Old", "bye", "a@example.com", 1);
    s.sync().await;
    let (_, edit, landed) = s.pool().delete_folder(folder_id(&s, "Old")).await.unwrap();
    assert_eq!(edit, FolderEdit::Deleted { name: "Old".into(), messages: 1, to_trash: false });
    assert_eq!(landed, None);
    let (_, edit, landed) = s.pool().delete_folder(folder_id(&s, "Empty")).await.unwrap();
    assert_eq!(edit, FolderEdit::Deleted { name: "Empty".into(), messages: 0, to_trash: false });
    assert_eq!(landed, None);
    assert_eq!(folder_paths(&s), ["INBOX", "Sent"]);
}

#[tokio::test]
async fn folders_that_must_stay_are_not_deleted() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Work", None);
    s.server.add_folder("Work/2026", None);
    s.server.add_folder("Gone", None);
    s.server.deliver("Gone", "still here", "a@example.com", 1);
    s.sync().await;
    let pool = s.pool();
    for path in ["INBOX", "Sent", "Trash"] {
        let error = pool.delete_folder(folder_id(&s, path)).await.unwrap_err().to_string();
        assert!(error.contains("cannot be deleted"), "{path}: {error}");
    }
    let parent = pool.delete_folder(folder_id(&s, "Work")).await.unwrap_err().to_string();
    assert!(parent.contains("folders inside it first"), "{parent}");

    // The server refusing leaves the folder and its mail where they were.
    s.server.fail_actions(true);
    assert!(pool.delete_folder(folder_id(&s, "Gone")).await.is_err());
    s.server.fail_actions(false);
    assert_eq!(folder_paths(&s), ["Gone", "INBOX", "Sent", "Trash", "Work", "Work/2026"]);
    assert_eq!(s.server.uids("Gone").len(), 1);
    assert!(s.server.uids("Trash").is_empty());
}

#[test]
fn engine_makes_renames_and_deletes_folders_on_command() {
    use rustle_engine::FolderEdit;
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    rt.block_on(s.sync());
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
    let account = s.account.id;

    handle.send(Command::CreateFolder { account, parent: None, name: "Work".into() });
    let work = folder_id_when_there(&s, "Work");
    assert_eq!(
        next_events(&handle, 1),
        vec![Event::FolderEdited { account, edit: FolderEdit::Created { folder: work, name: "Work".into() } }]
    );
    handle.send(Command::RenameFolder { folder: work, name: "Clients".into() });
    assert_eq!(
        next_events(&handle, 1),
        vec![Event::FolderEdited { account, edit: FolderEdit::Renamed { folder: work, name: "Clients".into() } }]
    );
    handle.send(Command::RenameFolder { folder: s.inbox().id, name: "Mail".into() });
    let events = next_events(&handle, 1);
    assert!(
        matches!(&events[0], Event::FolderEditFailed { error } if error.contains("cannot be renamed")),
        "{events:?}"
    );

    // Deleting a folder with mail: the mail shows up in Trash without a manual sync.
    s.server.deliver("Clients", "Offer", "a@example.com", 100);
    handle.send(Command::DeleteFolder(work));
    let events = events_until(&handle, |e| matches!(e, Event::FoldersRefreshed { .. }));
    let deleted = FolderEdit::Deleted { name: "Clients".into(), messages: 1, to_trash: true };
    assert!(events.contains(&Event::FolderEdited { account, edit: deleted }), "{events:?}");
    assert_eq!(s.store.count_messages(folder_id(&s, "Trash")).unwrap(), 1);
    assert!(!s.server.has_folder("Clients"));
    handle.shutdown();
}

/// The id of a folder the engine is about to store.
fn folder_id_when_there(s: &Setup, path: &str) -> rustle_domain::FolderId {
    wait_until("the folder is stored", || s.store.list_folders(s.account.id).unwrap().iter().any(|f| f.path == path));
    folder_id(s, path)
}

#[tokio::test]
async fn only_trash_and_junk_can_be_emptied() {
    let s = setup();
    s.server.deliver("INBOX", "keep", "a@example.com", 1);
    s.sync().await;
    let err = s.pool().empty_folder(s.inbox().id).await.unwrap_err();
    assert!(err.to_string().contains("Only Trash and Junk"), "{err}");
    assert_eq!(s.store.count_messages(s.inbox().id).unwrap(), 1);
    assert!(s.server.flags("INBOX", 1).is_some());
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

// ---- Adding accounts and signing in ----

mod account_setup {
    use super::*;
    use rustle_accounts::{CredentialSource, FakeAuthorizer};
    use rustle_domain::{AccountConfig, Secret};
    use rustle_engine::setup::{AccountSetup, validate};

    struct World {
        store: Store,
        server: FakeBackend,
        secrets: Arc<MemorySecrets>,
        creds: StoredCredentials,
        auth: FakeAuthorizer,
    }

    fn world() -> World {
        let _ = tracing_subscriber::fmt().with_test_writer().with_env_filter("debug").try_init();
        let secrets = Arc::new(MemorySecrets::default());
        let server = FakeBackend::new();
        server.add_folder("INBOX", Some(FolderRole::Inbox));
        World {
            store: Store::open_in_memory().unwrap(),
            server,
            creds: StoredCredentials::new(secrets.clone(), OAuthClients::default()),
            secrets,
            auth: FakeAuthorizer { refuse: false },
        }
    }

    impl World {
        fn setup(&self) -> AccountSetup<'_> {
            AccountSetup {
                store: &self.store,
                backend: &self.server,
                secrets: self.secrets.as_ref(),
                authorizer: &self.auth,
                credentials: &self.creds,
            }
        }
    }

    fn telenet() -> AccountConfig {
        preset(Provider::Telenet, "me@telenet.be", "Me")
    }

    #[tokio::test]
    async fn password_account_is_saved_after_login_works() {
        let w = world();
        let id = w.setup().add(telenet(), Some(Secret::new("pw"))).await.unwrap();
        assert_eq!(w.store.get_account(id).unwrap().config.email, "me@telenet.be");
        assert_eq!(w.secrets.get(id, SecretKind::Password).unwrap().as_deref(), Some("pw"));
        // And it can sync right away.
        let acc = w.store.get_account(id).unwrap();
        sync_account(&w.store, &w.server, &w.creds, &acc, &SyncOptions::default()).await.unwrap();
    }

    #[tokio::test]
    async fn wrong_password_leaves_nothing_behind() {
        let w = world();
        w.server.reject_login(true);
        let err = w.setup().add(telenet(), Some(Secret::new("typo"))).await.unwrap_err();
        assert!(err.is_auth(), "{err}");
        assert!(w.store.list_accounts().unwrap().is_empty());
    }

    #[tokio::test]
    async fn same_address_twice_is_refused() {
        let w = world();
        w.setup().add(telenet(), Some(Secret::new("pw"))).await.unwrap();
        let mut again = telenet();
        again.email = "ME@telenet.be".into();
        let err = w.setup().add(again, Some(Secret::new("pw"))).await.unwrap_err();
        assert!(err.to_string().contains("already added"), "{err}");
        assert_eq!(w.store.list_accounts().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn form_mistakes_are_caught_before_connecting() {
        let w = world();
        let err = w.setup().add(telenet(), Some(Secret::new(""))).await.unwrap_err();
        assert!(err.to_string().contains("password"), "{err}");
        let mut bad = telenet();
        bad.email = "not-an-address".into();
        assert!(w.setup().add(bad, Some(Secret::new("pw"))).await.is_err());
        assert_eq!(w.server.connect_count(), 0);
    }

    #[test]
    fn validate_rules() {
        let ok = telenet();
        assert!(validate(&ok, Some(&Secret::new("x"))).is_ok());
        let mut home = telenet();
        home.email = "me@localhost".into();
        assert!(validate(&home, Some(&Secret::new("x"))).is_ok(), "home and test servers have no dot");
        let gmail = preset(Provider::Gmail, "me@gmail.com", "Me");
        assert!(validate(&gmail, None).is_ok(), "OAuth accounts need no password");
        let mut no_host = preset(Provider::Custom, "me@example.org", "Me");
        no_host.smtp.host = "smtp.example.org".into();
        assert!(validate(&no_host, Some(&Secret::new("x"))).unwrap_err().contains("IMAP"));
        for bad in ["@x.be", "me@", "me@x.", "me @x.be"] {
            let mut c = telenet();
            c.email = bad.into();
            assert!(validate(&c, Some(&Secret::new("x"))).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn oauth_account_stores_refresh_token() {
        let w = world();
        let id = w.setup().add(preset(Provider::Gmail, "me@gmail.com", "Me"), None).await.unwrap();
        assert_eq!(w.secrets.get(id, SecretKind::RefreshToken).unwrap().as_deref(), Some("fake-refresh"));
        assert_eq!(w.secrets.get(id, SecretKind::Password).unwrap(), None);
    }

    #[tokio::test]
    async fn closing_the_sign_in_page_adds_nothing() {
        let mut w = world();
        w.auth = FakeAuthorizer { refuse: true };
        assert!(w.setup().add(preset(Provider::Microsoft, "me@outlook.com", "Me"), None).await.is_err());
        assert!(w.store.list_accounts().unwrap().is_empty());
        assert_eq!(w.server.connect_count(), 0);
    }

    #[tokio::test]
    async fn sign_in_again_replaces_the_password() {
        let w = world();
        let id = w.setup().add(telenet(), Some(Secret::new("old"))).await.unwrap();
        let acc = w.store.get_account(id).unwrap();
        assert!(
            matches!(w.creds.credentials(&acc).await.unwrap(), rustle_accounts::Credentials::Password(p) if p == "old")
        );
        w.setup().sign_in(id, Some(Secret::new("new"))).await.unwrap();
        assert!(
            matches!(w.creds.credentials(&acc).await.unwrap(), rustle_accounts::Credentials::Password(p) if p == "new")
        );
        // A rejected new password keeps the old one.
        w.server.reject_login(true);
        assert!(w.setup().sign_in(id, Some(Secret::new("bad"))).await.is_err());
        assert_eq!(w.secrets.get(id, SecretKind::Password).unwrap().as_deref(), Some("new"));
    }

    #[tokio::test]
    async fn remove_deletes_account_mail_and_secrets() {
        let w = world();
        w.server.deliver("INBOX", "Hi", "a@b.be", 1);
        let id = w.setup().add(telenet(), Some(Secret::new("pw"))).await.unwrap();
        let acc = w.store.get_account(id).unwrap();
        sync_account(&w.store, &w.server, &w.creds, &acc, &SyncOptions::default()).await.unwrap();
        w.setup().remove(id).unwrap();
        assert!(w.store.list_accounts().unwrap().is_empty());
        assert!(w.store.list_folders(id).unwrap().is_empty());
        assert_eq!(w.secrets.get(id, SecretKind::Password).unwrap(), None);
    }

    #[test]
    fn passwords_never_show_in_command_logs() {
        let cmd = Command::AddAccount { config: telenet(), password: Some(Secret::new("hunter2")) };
        assert!(!format!("{cmd:?}").contains("hunter2"));
    }

    #[test]
    fn engine_adds_account_then_syncs_it() {
        let w = world();
        w.server.deliver("INBOX", "Welcome", "a@b.be", 1);
        let handle = Engine::start(EngineConfig {
            store: w.store.clone(),
            backend: Arc::new(w.server.clone()),
            credentials: Arc::new(StoredCredentials::new(w.secrets.clone(), OAuthClients::default())),
            secrets: w.secrets.clone(),
            authorizer: Arc::new(FakeAuthorizer { refuse: false }),
            sync_interval: None,
            sync_options: SyncOptions::default(),
            updates: None,
            outbox: Default::default(),
            watch: None,
        });
        handle.send(Command::AddAccount { config: telenet(), password: Some(Secret::new("pw")) });
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let mut events = Vec::new();
        rt.block_on(async {
            while !matches!(events.last(), Some(Event::SyncFinished { .. } | Event::SyncFailed { .. })) {
                events.push(tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.unwrap().unwrap());
            }
        });
        assert!(matches!(events[0], Event::AccountAdded { .. }), "{events:?}");
        match events.last().unwrap() {
            Event::SyncFinished { report, .. } => assert_eq!(report.new_messages, 1),
            other => panic!("{other:?}"),
        }
        handle.shutdown();
    }
}

// ---- Sending ----

mod sending {
    use super::*;
    use rustle_domain::OutgoingDraft;

    fn draft(to: &str) -> OutgoingDraft {
        OutgoingDraft { to: vec![to.into()], subject: "Hello".into(), body: "Hi there".into(), ..Default::default() }
    }

    /// Review: the outbox heard "sent" only after the copy was in Sent, and that copy can
    /// wait for a connection that is busy. Closing the app then left a mail that had gone
    /// out as "may not have been sent", to be sent a second time.
    #[tokio::test]
    async fn the_outbox_hears_that_a_mail_went_out_before_the_copy_in_sent_is_made() {
        let s = setup();
        s.sync().await;
        let seen = std::sync::Mutex::new(None);
        let gone_out = || *seen.lock().unwrap() = Some((s.server.sent().len(), s.server.uids("Sent").len()));
        let report = s.pool().send_then(s.account.id, draft("anna@example.be"), gone_out).await.unwrap();
        assert!(report.saved_copy);
        assert_eq!(*seen.lock().unwrap(), Some((1, 0)), "told when the server had it, with no copy yet");
        // A mail the server refused is never reported as gone.
        s.server.fail_send(true);
        let told = std::sync::atomic::AtomicBool::new(false);
        let gone_out = || told.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(s.pool().send_then(s.account.id, draft("anna@example.be"), gone_out).await.is_err());
        assert!(!told.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn sent_mail_goes_out_and_a_copy_lands_in_sent() {
        let s = setup();
        s.sync().await;
        let report = s.pool().send(s.account.id, draft("anna@example.be")).await.unwrap();
        assert!(report.saved_copy);
        let sent = s.server.sent();
        assert_eq!(sent.len(), 1);
        let raw = String::from_utf8_lossy(&sent[0]);
        assert!(raw.contains("To: anna@example.be") && raw.contains("From: Me <me@telenet.be>"), "{raw}");
        let copies = s.server.uids("Sent");
        assert_eq!(copies.len(), 1);
        assert!(s.server.flags("Sent", copies[0]).unwrap().seen);
        assert_eq!(s.server.raw("Sent", copies[0]).unwrap(), sent[0], "the copy is the exact message sent");
    }

    /// Review finding: there was no Bcc. The people in Bcc must get the mail,
    /// nobody else may see them, and our own copy in Sent keeps the list.
    #[tokio::test]
    async fn bcc_is_delivered_hidden_from_others_and_kept_in_our_sent_copy() {
        let s = setup();
        s.sync().await;
        let mut d = draft("anna@example.be");
        d.bcc = vec!["Boss <boss@example.com>".into()];
        let report = s.pool().send(s.account.id, d).await.unwrap();
        assert!(report.saved_copy);
        assert_eq!(s.server.sent_to(), vec![vec!["anna@example.be".to_string(), "boss@example.com".to_string()]]);
        let wire = String::from_utf8_lossy(&s.server.sent()[0]).to_string();
        assert!(!wire.contains("boss@example.com"), "{wire}");
        let copies = s.server.uids("Sent");
        let copy = String::from_utf8_lossy(&s.server.raw("Sent", copies[0]).unwrap()).to_string();
        assert!(copy.contains("Bcc: Boss <boss@example.com>"), "{copy}");
    }

    #[tokio::test]
    async fn reply_threads_and_marks_original_answered() {
        let s = setup();
        let uid = s.server.deliver("INBOX", "Question", "anna@example.be", 100);
        s.sync().await;
        let original = s.first_inbox_message();
        let mut d = draft("anna@example.be");
        d.subject = "Re: Question".into();
        d.in_reply_to = Some(format!("<{uid}.100@fake>"));
        d.replying_to = Some(original.id);
        s.pool().send(s.account.id, d).await.unwrap();
        let raw = String::from_utf8_lossy(&s.server.sent()[0]).into_owned();
        assert!(raw.contains(&format!("In-Reply-To: <{uid}.100@fake>")), "{raw}");
        assert!(s.server.flags("INBOX", uid).unwrap().answered);
        assert!(s.store.message_flags(original.id).unwrap().answered);
    }

    #[tokio::test]
    async fn forward_carries_the_attachments() {
        let s = setup();
        let raw = b"From: billing@example.com\r\nSubject: Invoice\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nSee attached\r\n--b\r\nContent-Type: application/pdf; name=\"inv.pdf\"\r\nContent-Disposition: attachment; filename=\"inv.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n--b--\r\n";
        s.server.deliver_with_raw("INBOX", "Invoice", "billing@example.com", 100, raw.to_vec());
        s.sync().await;
        let original = s.first_inbox_message();
        let mut d = draft("bookkeeper@example.be");
        d.subject = "Fwd: Invoice".into();
        d.attachments_from = Some(original.id);
        s.pool().send(s.account.id, d).await.unwrap();
        let out = rustle_protocol::mime::all_attachments(&s.server.sent()[0]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].filename, "inv.pdf");
        assert_eq!(out[0].data, b"%PDF-1.4\n");
    }

    /// Test report: there was no way to attach a file to a new message.
    #[tokio::test]
    async fn files_from_disk_are_attached() {
        let s = setup();
        s.sync().await;
        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("Offerte 2027.pdf");
        std::fs::write(&pdf, b"%PDF-1.4\n").unwrap();
        let part = dir.path().join("bracket.3mf");
        std::fs::write(&part, [0u8, 1, 2, 3]).unwrap();
        let mut d = draft("anna@example.be");
        d.files = vec![pdf, part];
        s.pool().send(s.account.id, d).await.unwrap();
        let out = rustle_protocol::mime::all_attachments(&s.server.sent()[0]);
        let got: Vec<_> = out.iter().map(|a| (a.filename.as_str(), a.mime.as_str(), a.data.len())).collect();
        assert_eq!(got, [("Offerte 2027.pdf", "application/pdf", 9), ("bracket.3mf", "model/3mf", 4)]);
    }

    #[tokio::test]
    async fn missing_or_huge_files_stop_the_send_with_a_clear_reason() {
        let s = setup();
        s.sync().await;
        let dir = tempfile::tempdir().unwrap();
        let mut d = draft("anna@example.be");
        d.files = vec![dir.path().join("gone.pdf")];
        let err = s.pool().send(s.account.id, d).await.unwrap_err().to_string();
        assert!(err.contains("Could not read gone.pdf"), "{err}");

        let big = dir.path().join("video.mp4");
        std::fs::write(&big, vec![0u8; rustle_engine::MAX_ATTACHMENTS + 1]).unwrap();
        let mut d = draft("anna@example.be");
        d.files = vec![big];
        let err = s.pool().send(s.account.id, d).await.unwrap_err().to_string();
        assert!(err.contains("25 MB"), "{err}");
        assert!(s.server.sent().is_empty(), "nothing went out");
    }

    #[tokio::test]
    async fn refused_message_saves_no_copy() {
        let s = setup();
        s.sync().await;
        s.server.fail_send(true);
        assert!(s.pool().send(s.account.id, draft("anna@example.be")).await.is_err());
        assert!(s.server.uids("Sent").is_empty());
    }

    #[tokio::test]
    async fn bad_recipient_is_caught_before_sending() {
        let s = setup();
        s.sync().await;
        let err = s.pool().send(s.account.id, draft("not an address")).await.unwrap_err();
        assert!(matches!(err, rustle_engine::EngineError::Invalid(_)), "{err:?}");
        assert!(s.server.sent().is_empty());
        let mut none = draft("x@y.be");
        none.to.clear();
        assert!(s.pool().send(s.account.id, none).await.is_err());
    }

    #[tokio::test]
    async fn sent_copy_failure_still_counts_as_sent() {
        let s = setup();
        s.sync().await;
        s.server.fail_actions(true);
        let report = s.pool().send(s.account.id, draft("anna@example.be")).await.unwrap();
        assert!(!report.saved_copy);
        assert_eq!(s.server.sent().len(), 1);
    }

    #[test]
    fn engine_send_reports_and_refreshes_sent() {
        let s = setup();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(s.sync());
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
        s.server.take_examined();
        handle.send(Command::Send { account: s.account.id, draft: draft("anna@example.be"), source: None });
        let mut events = Vec::new();
        rt.block_on(async {
            while !matches!(events.last(), Some(Event::FoldersRefreshed { .. } | Event::SendFailed { .. })) {
                events.push(tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.unwrap().unwrap());
            }
        });
        // Into the outbox first, then out of it.
        assert!(matches!(events[0], Event::SendQueued { .. }), "{events:?}");
        assert!(events.contains(&Event::MessageSent { account: s.account.id, saved_copy: true }), "{events:?}");
        assert!(s.store.outbox_list().unwrap().is_empty(), "sent mail leaves the outbox");
        let sent_folder = s.store.list_folders(s.account.id).unwrap().into_iter().find(|f| f.path == "Sent").unwrap();
        assert_eq!(sent_folder.total, 1, "the copy shows up after the refresh");
        assert_eq!(s.server.take_examined(), ["Sent"], "only Sent is synced, not every folder");
        handle.shutdown();
    }

    /// An engine whose outbox tries again after `retry_ms`.
    fn outbox_engine(s: &Setup, retry_ms: u64) -> rustle_engine::EngineHandle {
        Engine::start(EngineConfig {
            store: s.store.clone(),
            backend: Arc::new(s.server.clone()),
            credentials: s.creds.clone(),
            secrets: Arc::new(MemorySecrets::default()),
            authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
            sync_interval: None,
            sync_options: SyncOptions::default(),
            updates: None,
            outbox: rustle_engine::OutboxOptions {
                retry: vec![Duration::from_millis(retry_ms)],
                finish_on_close: Duration::from_secs(5),
            },
            watch: None,
        })
    }

    /// Read events until one fits. Gives up after five seconds.
    fn wait_for(handle: &rustle_engine::EngineHandle, fits: impl Fn(&Event) -> bool) -> Vec<Event> {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let mut events = Vec::new();
        rt.block_on(async {
            while !events.last().is_some_and(&fits) {
                let next = tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await;
                events.push(next.expect("the event did not come").unwrap());
            }
        });
        events
    }

    fn synced() -> Setup {
        let s = setup();
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(s.sync());
        s
    }

    /// Review: "Outbox. Today: when the server cannot be reached the mail stays in the compose screen."
    #[test]
    fn mail_that_cannot_go_out_waits_in_the_outbox_and_is_sent_later_by_itself() {
        use rustle_domain::OutboxState;
        use rustle_engine::Kept;
        let s = synced();
        s.server.fail_send(true);
        let handle = outbox_engine(&s, 40);
        handle.send(Command::Send { account: s.account.id, draft: draft("anna@example.be"), source: None });
        let events = wait_for(&handle, |e| matches!(e, Event::SendFailed { .. }));
        assert!(matches!(events[0], Event::SendQueued { .. }), "{events:?}");
        assert!(matches!(events.last(), Some(Event::SendFailed { kept: Kept::WillRetry, .. })), "{events:?}");
        let waiting = s.store.outbox_list().unwrap();
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].draft.subject, "Hello");
        assert!(matches!(waiting[0].state, OutboxState::Waiting | OutboxState::Sending));
        assert!(waiting[0].last_error.as_deref().is_some_and(|e| e.contains("refused")));
        assert!(s.server.sent().is_empty());

        // The server is back: nobody has to press anything.
        s.server.fail_send(false);
        wait_for(&handle, |e| matches!(e, Event::MessageSent { .. }));
        assert!(s.store.outbox_list().unwrap().is_empty());
        assert_eq!(s.server.sent().len(), 1, "sent once, not once per try");
        handle.shutdown();
    }

    #[test]
    fn a_message_that_fails_the_checks_never_enters_the_outbox() {
        use rustle_engine::Kept;
        let s = synced();
        let handle = outbox_engine(&s, 40);
        let mut with_file = draft("anna@example.be");
        with_file.files = vec![std::env::temp_dir().join("rustle-test-no-such-file.pdf")];
        handle.send(Command::Send { account: s.account.id, draft: with_file, source: None });
        let events = wait_for(&handle, |e| matches!(e, Event::SendFailed { .. }));
        match events.last() {
            Some(Event::SendFailed { kept: Kept::No, error, .. }) => {
                assert!(error.contains("Could not read rustle-test-no-such-file.pdf"), "the reason is for the user")
            }
            other => panic!("{other:?}"),
        }
        assert!(s.store.outbox_list().unwrap().is_empty());
        assert!(s.server.sent().is_empty());
        handle.shutdown();
    }

    #[test]
    fn a_refused_sign_in_parks_the_mail_until_send_now_is_pressed() {
        use rustle_domain::OutboxState;
        use rustle_engine::Kept;
        let s = synced();
        s.server.reject_login(true);
        let handle = outbox_engine(&s, 20);
        handle.send(Command::Send { account: s.account.id, draft: draft("anna@example.be"), source: None });
        let events = wait_for(&handle, |e| matches!(e, Event::SendFailed { .. }));
        assert!(matches!(events.last(), Some(Event::SendFailed { kept: Kept::Stopped, .. })), "{events:?}");
        // Trying again and again with a wrong password can lock the account: it waits.
        std::thread::sleep(Duration::from_millis(150));
        let parked = s.store.outbox_list().unwrap();
        assert_eq!((parked[0].state, parked[0].attempts), (OutboxState::SignIn, 1));

        s.server.reject_login(false);
        assert!(s.store.outbox_retry_now(parked[0].id).unwrap());
        handle.send(Command::SendOutbox);
        wait_for(&handle, |e| matches!(e, Event::MessageSent { .. }));
        assert!(s.store.outbox_list().unwrap().is_empty());
        assert_eq!(s.server.sent().len(), 1);
        handle.shutdown();
    }

    #[test]
    fn signing_in_again_sends_the_mail_that_waited_for_it() {
        use rustle_engine::Kept;
        let s = synced();
        s.server.reject_login(true);
        // A pause of a minute: only the sign-in can make it go out in time.
        let handle = outbox_engine(&s, 60_000);
        handle.send(Command::Send { account: s.account.id, draft: draft("anna@example.be"), source: None });
        let events = wait_for(&handle, |e| matches!(e, Event::SendFailed { .. }));
        assert!(matches!(events.last(), Some(Event::SendFailed { kept: Kept::Stopped, .. })), "{events:?}");

        s.server.reject_login(false);
        let again = Command::SignIn { account: s.account.id, password: Some(rustle_domain::Secret::new("pw")) };
        handle.send(again);
        let events = wait_for(&handle, |e| matches!(e, Event::MessageSent { .. }));
        assert!(events.contains(&Event::SignedIn { account: s.account.id }), "{events:?}");
        assert!(s.store.outbox_list().unwrap().is_empty());
        assert_eq!(s.server.sent().len(), 1);
        handle.shutdown();
    }

    #[test]
    fn the_outbox_is_picked_up_again_when_the_program_starts() {
        use rustle_domain::OutboxState;
        let s = synced();
        // Left behind by the last run: one that waited, one that was cut off in the middle.
        s.store.outbox_add(s.account.id, &draft("anna@example.be"), None).unwrap();
        let cut_off = s.store.outbox_add(s.account.id, &draft("bart@example.be"), None).unwrap();
        assert!(s.store.outbox_claim(cut_off).unwrap());

        let handle = outbox_engine(&s, 40);
        let events = wait_for(&handle, |e| matches!(e, Event::MessageSent { .. }));
        assert!(events.contains(&Event::OutboxChanged), "{events:?}");
        assert_eq!(s.server.sent_to(), vec![vec!["anna@example.be".to_string()]]);
        std::thread::sleep(Duration::from_millis(150));
        let left = s.store.outbox_list().unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!((left[0].id, left[0].state), (cut_off, OutboxState::Stopped));
        assert!(left[0].last_error.as_deref().is_some_and(|e| e.contains("look in Sent")));
        assert_eq!(s.server.sent().len(), 1, "a mail that may have gone out is not sent twice by itself");
        handle.shutdown();
    }

    /// Send, then close the program at once: the mail still goes out.
    #[test]
    fn closing_right_after_send_lets_the_mail_go_out_first() {
        let s = synced();
        s.server.slow_send(Some(Duration::from_millis(300)));
        let handle = outbox_engine(&s, 40);
        handle.send(Command::Send { account: s.account.id, draft: draft("anna@example.be"), source: None });
        // Wait until it is on its way, then close.
        wait_for(&handle, |e| matches!(e, Event::OutboxChanged));
        assert!(s.server.sent().is_empty(), "still going out");
        handle.shutdown();
        assert_eq!(s.server.sent().len(), 1);
        assert!(s.store.outbox_list().unwrap().is_empty(), "nothing is left half-sent");
    }

    #[test]
    fn a_working_sync_sends_waiting_mail_without_waiting_for_its_turn() {
        let s = synced();
        s.server.fail_send(true);
        // A pause of a minute: only the sync can make it go out in time.
        let handle = outbox_engine(&s, 60_000);
        handle.send(Command::Send { account: s.account.id, draft: draft("anna@example.be"), source: None });
        wait_for(&handle, |e| matches!(e, Event::SendFailed { .. }));
        s.server.fail_send(false);
        handle.send(Command::SyncAccount(s.account.id));
        wait_for(&handle, |e| matches!(e, Event::MessageSent { .. }));
        assert!(s.store.outbox_list().unwrap().is_empty());
        handle.shutdown();
    }
}

// ---- Delete and move ----

mod relocate {
    use super::*;

    fn with_trash() -> Setup {
        let s = setup();
        s.server.add_folder("Trash", Some(FolderRole::Trash));
        s.server.add_folder("Archive", None);
        s
    }

    fn folder(s: &Setup, path: &str) -> rustle_domain::Folder {
        s.store.list_folders(s.account.id).unwrap().into_iter().find(|f| f.path == path).unwrap()
    }

    #[tokio::test]
    async fn delete_moves_to_trash() {
        let s = with_trash();
        s.server.deliver("INBOX", "Spam-ish", "x@y.be", 1);
        s.server.deliver("INBOX", "Keep", "x@y.be", 2);
        s.sync().await;
        let victim =
            s.store.list_messages(s.inbox().id, 10, 0).unwrap().into_iter().find(|m| m.subject == "Spam-ish").unwrap();
        s.pool().delete_messages(&[victim.id]).await.unwrap();
        assert_eq!(s.store.count_messages(s.inbox().id).unwrap(), 1, "gone from the list right away");
        assert_eq!(s.server.uids("INBOX").len(), 1);
        assert_eq!(s.server.uids("Trash").len(), 1);
        s.sync().await;
        assert_eq!(folder(&s, "Trash").total, 1);
    }

    #[tokio::test]
    async fn delete_in_trash_is_for_good() {
        let s = with_trash();
        s.server.deliver("Trash", "Old", "x@y.be", 1);
        s.sync().await;
        let m = s.store.list_messages(folder(&s, "Trash").id, 10, 0).unwrap().remove(0);
        s.pool().delete_messages(&[m.id]).await.unwrap();
        assert!(s.server.uids("Trash").is_empty());
        s.sync().await;
        assert_eq!(folder(&s, "Trash").total, 0);
    }

    #[tokio::test]
    async fn no_trash_folder_means_delete_for_good() {
        let s = setup();
        s.server.deliver("INBOX", "Bye", "x@y.be", 1);
        s.sync().await;
        let m = s.first_inbox_message();
        s.pool().delete_messages(&[m.id]).await.unwrap();
        assert!(s.server.uids("INBOX").is_empty());
    }

    #[tokio::test]
    async fn move_to_another_folder() {
        let s = with_trash();
        s.server.deliver("INBOX", "Invoice", "x@y.be", 1);
        s.server.deliver("INBOX", "Receipt", "x@y.be", 2);
        s.sync().await;
        let ids: Vec<_> = s.store.list_messages(s.inbox().id, 10, 0).unwrap().iter().map(|m| m.id).collect();
        s.pool().move_messages(&ids, folder(&s, "Archive").id).await.unwrap();
        assert_eq!(s.store.count_messages(s.inbox().id).unwrap(), 0);
        assert_eq!(s.server.uids("Archive").len(), 2);
        s.sync().await;
        let archived = s.store.list_messages(folder(&s, "Archive").id, 10, 0).unwrap();
        assert_eq!(archived.len(), 2);
        // The cached body is not lost on the server: it can be opened again.
        s.pool().fetch_body(archived[0].id).await.unwrap();
    }

    #[tokio::test]
    async fn moving_into_the_same_folder_does_nothing() {
        let s = with_trash();
        s.server.deliver("INBOX", "Stay", "x@y.be", 1);
        s.sync().await;
        let m = s.first_inbox_message();
        s.pool().move_messages(&[m.id], s.inbox().id).await.unwrap();
        assert_eq!(s.store.count_messages(s.inbox().id).unwrap(), 1);
        assert_eq!(s.server.uids("INBOX").len(), 1);
    }

    #[tokio::test]
    async fn failed_move_comes_back_after_sync() {
        let s = with_trash();
        s.server.deliver("INBOX", "Important", "x@y.be", 1);
        s.sync().await;
        let m = s.first_inbox_message();
        s.server.fail_actions(true);
        assert!(s.pool().move_messages(&[m.id], folder(&s, "Archive").id).await.is_err());
        s.server.fail_actions(false);
        s.sync().await;
        let back = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].subject, "Important");
    }

    #[tokio::test]
    async fn moving_between_accounts_is_refused() {
        let s = with_trash();
        s.server.deliver("INBOX", "Mine", "x@y.be", 1);
        s.sync().await;
        let other = s.store.insert_account(&preset(Provider::Telenet, "other@telenet.be", "Other")).unwrap();
        let elsewhere = s.store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let m = s.first_inbox_message();
        let err = s.pool().move_messages(&[m.id], elsewhere).await.unwrap_err();
        assert!(err.to_string().contains("one account"), "{err}");
        assert_eq!(s.store.count_messages(s.inbox().id).unwrap(), 1, "nothing removed locally");
    }

    /// Review: the look at a folder after a move must not announce "new mail". What is
    /// new there is the mail the user moved himself.
    #[test]
    fn mail_moved_into_the_inbox_is_not_announced_as_new() {
        let s = with_trash();
        s.server.deliver("INBOX", "Stays", "x@y.be", 1);
        s.server.deliver("Trash", "Comes back", "x@y.be", 2);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(s.sync());
        let back = s.store.list_messages(folder(&s, "Trash").id, 10, 0).unwrap()[0].id;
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
        handle.send(Command::Move { messages: vec![back], to: s.inbox().id });
        let mut events = Vec::new();
        rt.block_on(async {
            while !matches!(events.last(), Some(Event::FoldersRefreshed { .. })) {
                events.push(tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.unwrap().unwrap());
            }
            // Nothing may follow the refresh.
            let more = tokio::time::timeout(Duration::from_millis(150), handle.events.recv()).await;
            assert!(more.is_err(), "{more:?}");
        });
        assert!(!events.iter().any(|e| matches!(e, Event::NewMail { .. })), "{events:?}");
        assert_eq!(s.inbox().total, 2, "the mail is in the inbox");
        handle.shutdown();
    }

    #[test]
    /// Test report: every action started a full sync of all folders.
    fn engine_delete_reports_and_refreshes_only_trash() {
        let s = with_trash();
        s.server.deliver("INBOX", "Gone", "x@y.be", 1);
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
        s.server.take_examined();
        handle.send(Command::Delete(vec![m.id]));
        let mut events = Vec::new();
        rt.block_on(async {
            while !matches!(events.last(), Some(Event::FoldersRefreshed { .. })) {
                events.push(tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.unwrap().unwrap());
            }
        });
        assert_eq!(
            events,
            [Event::Relocated { account: s.account.id, count: 1 }, Event::FoldersRefreshed { account: s.account.id }]
        );
        assert_eq!(folder(&s, "Trash").total, 1, "Trash shows the mail right away");
        // INBOX is opened for the move itself; Sent is never looked at.
        assert_eq!(s.server.take_examined(), ["INBOX", "Trash"]);
        handle.shutdown();
    }

    /// Review: several deletes can count on one look at Trash. When that look loses its
    /// connection for good, it is tried once more a little later.
    #[test]
    fn a_look_at_trash_that_lost_its_connection_is_tried_once_more() {
        let s = with_trash();
        s.server.deliver("INBOX", "Gone", "x@y.be", 1);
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
        // Both tries of the first look lose their connection; the look after it gets through.
        s.server.lose_connection_on("Trash", 2);
        handle.send(Command::Delete(vec![m.id]));
        let events: Vec<Event> = rt.block_on(async {
            let mut events = Vec::new();
            while events.len() < 3 {
                events.push(tokio::time::timeout(Duration::from_secs(8), handle.events.recv()).await.unwrap().unwrap());
            }
            events
        });
        let looked = Event::FoldersRefreshed { account: s.account.id };
        assert_eq!(events, [Event::Relocated { account: s.account.id, count: 1 }, looked.clone(), looked]);
        assert_eq!(folder(&s, "Trash").total, 1, "Trash shows the mail after all");
        handle.shutdown();
    }

    /// Review: every delete queued its own look at Trash on the connections that clicks
    /// use too. A folder that already waits for its look is not queued again.
    #[test]
    fn many_quick_deletes_are_a_few_looks_at_trash_not_one_each() {
        let s = with_trash();
        for date in 1..=8 {
            s.server.deliver("INBOX", &format!("mail {date}"), "x@y.be", date);
        }
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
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
        s.server.slow_open(Some(Duration::from_millis(20)));
        s.server.take_examined();
        for id in &ids {
            handle.send(Command::Delete(vec![*id]));
        }
        rt.block_on(async {
            let mut deleted = 0;
            while deleted < ids.len() {
                let event = tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.unwrap().unwrap();
                deleted += usize::from(matches!(event, Event::Relocated { .. }));
            }
            // The last look at Trash ends with this event; then it stays quiet.
            while tokio::time::timeout(Duration::from_millis(400), handle.events.recv()).await.is_ok() {}
        });
        let looks = s.server.take_examined().iter().filter(|path| *path == "Trash").count();
        assert!((1..=4).contains(&looks), "{looks} looks at Trash for {} deletes", ids.len());
        assert_eq!(folder(&s, "Trash").total, 8, "and Trash still shows every mail");
        handle.shutdown();
    }
}

// ---- Search ----

mod search {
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
        assert_eq!(rustle_engine::search::index_pending(&s.store).unwrap(), 1);
        assert_eq!(s.store.search("zebra", 10).unwrap().len(), 1);
        assert_eq!(rustle_engine::search::index_pending(&s.store).unwrap(), 0, "only once");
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
}

// ---- Pictures in mail ----

mod pictures {
    use super::*;

    /// Just enough of a PNG for its size to be read.
    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut v = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        v
    }

    #[tokio::test]
    async fn pictures_are_downloaded_once_and_pixels_are_dropped() {
        let s = setup();
        s.server.serve_web("https://img.x.be/banner.png", "image/png", &png(600, 200));
        s.server.serve_web("https://t.x.be/open.png", "image/png", &png(1, 1));
        s.server.serve_web("https://x.be/page.html", "text/html", b"<html></html>");
        let urls: Vec<String> = [
            "https://img.x.be/banner.png",
            "https://t.x.be/open.png",
            "https://x.be/page.html",
            "https://img.x.be/missing.png",
            "cid:logo@x",
        ]
        .iter()
        .map(|u| u.to_string())
        .collect();
        let backend = s.server.clone();
        let shown = rustle_engine::images::fetch_all(&s.store, &backend, &urls).await;
        assert_eq!(shown, 1);
        assert_eq!(s.server.web_fetch_count(), 4, "cid pictures are not fetched from the web");
        let (mime, data) = s.store.web_image("https://img.x.be/banner.png").unwrap().unwrap();
        assert_eq!((mime.as_str(), data.len()), ("image/png", png(600, 200).len()));
        for hidden in ["https://t.x.be/open.png", "https://x.be/page.html", "https://img.x.be/missing.png"] {
            assert_eq!(s.store.web_image(hidden).unwrap(), Some((String::new(), Vec::new())), "{hidden}");
        }
        rustle_engine::images::fetch_all(&s.store, &backend, &urls).await;
        assert_eq!(s.server.web_fetch_count(), 4, "nothing is downloaded twice");
    }

    #[test]
    fn engine_reports_when_pictures_are_ready() {
        let s = setup();
        s.server.deliver("INBOX", "News", "x@y.be", 1);
        s.server.serve_web("https://img.x.be/a.png", "image/png", &png(50, 50));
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
        handle.send(Command::FetchImages { message: m.id, urls: vec!["https://img.x.be/a.png".into()] });
        let ev = rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.unwrap().unwrap()
        });
        assert_eq!(ev, Event::ImagesReady { message: m.id });
        assert!(s.store.web_image("https://img.x.be/a.png").unwrap().is_some_and(|(_, d)| !d.is_empty()));
        handle.shutdown();
    }
}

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
}

// ---- New mail arrives by itself (inbox watch) ----

/// An engine that watches inboxes, with short waits so the tests are quick.
fn watching_engine(s: &Setup) -> rustle_engine::EngineHandle {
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

fn new_mail_subjects(events: &[Event]) -> Vec<String> {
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
    let events = events_until(&handle, |e| matches!(e, Event::SyncFinished { .. }));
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
    events_until(&handle, |e| matches!(e, Event::SyncFinished { .. }));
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
    events_until(&handle, |e| matches!(e, Event::SyncFinished { .. }));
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
    events_until(&handle, |e| matches!(e, Event::SyncFinished { .. }));
    wait_until("the watch has asked the server once", || s.server.connect_count() == 2);

    s.server.deliver("INBOX", "Found by the timed sync", "a@example.com", 300);
    assert_quiet(&handle);
    assert_eq!(s.server.idle_counts(), (0, 0));

    handle.send(Command::SyncAccount(s.account.id));
    let events = events_until(&handle, |e| matches!(e, Event::NewMail { .. }));
    assert!(matches!(&events[events.len() - 2], Event::SyncFinished { report, .. } if report.new_messages == 1));
    assert_eq!(new_mail_subjects(&events), vec!["Found by the timed sync"]);
    assert_quiet(&handle);
    assert_eq!(s.server.connect_count(), 3, "the second sync must not start another watch");
    handle.shutdown();
}

/// A changed password must not make the watch try to log in over and over
/// (servers lock accounts for that). The next sync that works starts it again.
#[test]
fn a_refused_login_stops_the_watch_until_a_sync_works_again() {
    let s = setup();
    let handle = watching_engine(&s);
    handle.send(Command::SyncAccount(s.account.id));
    events_until(&handle, |e| matches!(e, Event::SyncFinished { .. }));
    wait_until("the inbox is being watched", || s.server.idle_counts().1 == 1);

    s.server.reject_login(true);
    s.server.drop_connections();
    wait_until("the watch has given up", || s.server.connect_count() == 4);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(s.server.connect_count(), 4, "two refused logins, then no more tries");
    assert_eq!(s.server.idle_counts().1, 0);

    s.server.reject_login(false);
    handle.send(Command::SyncAccount(s.account.id));
    events_until(&handle, |e| matches!(e, Event::SyncFinished { .. }));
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
    events_until(&handle, |e| matches!(e, Event::SyncFinished { .. }));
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
