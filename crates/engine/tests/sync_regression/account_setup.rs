//! Regression tests for adding accounts, signing in, and removing accounts.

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
        matches!(w.creds.credentials(&acc).await.unwrap(), rustle_accounts::Credentials::Password(ref p) if p == "old")
    );
    w.setup().sign_in(id, Some(Secret::new("new")), None).await.unwrap();
    assert!(
        matches!(w.creds.credentials(&acc).await.unwrap(), rustle_accounts::Credentials::Password(ref p) if p == "new")
    );
    // A rejected new password keeps the old one.
    w.server.reject_login(true);
    assert!(w.setup().sign_in(id, Some(Secret::new("bad")), None).await.is_err());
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
