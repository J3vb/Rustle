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
    creds: StoredCredentials,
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
        creds: StoredCredentials::new(secrets, OAuthClients::default()),
    }
}

impl Setup {
    async fn sync(&self) -> rustle_engine::SyncReport {
        self.sync_with(&SyncOptions::default()).await
    }

    async fn sync_with(&self, opts: &SyncOptions) -> rustle_engine::SyncReport {
        sync_account(&self.store, &self.server, &self.creds, &self.account, opts).await.unwrap()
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

#[tokio::test]
async fn first_sync_respects_initial_window() {
    let s = setup();
    for i in 0..10 {
        s.server.deliver("INBOX", &format!("m{i}"), "a@example.com", i);
    }
    let r = s.sync_with(&SyncOptions { initial_window: 3 }).await;
    assert_eq!(r.new_messages, 3);
    assert_eq!(s.store.list_uids(s.inbox().id).unwrap(), vec![8, 9, 10]);

    // Old messages skipped on purpose must not come back on the next sync.
    s.server.deliver("INBOX", "new", "a@example.com", 100);
    let r = s.sync_with(&SyncOptions { initial_window: 3 }).await;
    assert_eq!(r.new_messages, 1);
    assert_eq!(s.store.list_uids(s.inbox().id).unwrap(), vec![8, 9, 10, 11]);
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
    let err = sync_account(&s.store, &s.server, &s.creds, &s.account, &SyncOptions::default()).await.unwrap_err();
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
        sync_interval: None,
        sync_options: SyncOptions::default(),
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

#[test]
fn engine_reports_auth_failure_as_needs_sign_in() {
    let s = setup();
    s.server.reject_login(true);
    let handle = Engine::start(EngineConfig {
        store: s.store.clone(),
        backend: Arc::new(s.server.clone()),
        credentials: Arc::new(s.creds),
        sync_interval: None,
        sync_options: SyncOptions::default(),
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
